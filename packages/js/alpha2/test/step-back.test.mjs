import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import {
  BufferTarget,
  CustomVideoDecoder,
  EncodedPacket,
  EncodedVideoPacketSource,
  Mp4OutputFormat,
  Output,
  VideoSample,
  registerDecoder,
} from "mediabunny";

import { FrameSupply } from "../dist/frame-supply.js";
import { MediabunnyVideoDecoder } from "../dist/mediabunny.js";
import * as wasm from "../wasm/alpha2_wasm.js";
import { noHeaders } from "./support/no-headers.mjs";

wasm.initSync({
  module: readFileSync(new URL("../wasm/alpha2_wasm_bg.wasm", import.meta.url)),
});

const WIDTH = 16;
const HEIGHT = 16;
let decoded = 0;

class Picture {
  constructor(source, init = {}) {
    this.index = source.index ?? 0;
    this.timestamp = init.timestamp ?? source.timestamp;
    this.duration = init.duration ?? source.duration ?? null;
    this.format = "RGBA";
    this.codedWidth = this.displayWidth = WIDTH;
    this.codedHeight = this.displayHeight = HEIGHT;
    this.visibleRect = { x: 0, y: 0, width: WIDTH, height: HEIGHT };
    this.colorSpace = { toJSON: () => ({}) };
  }
  clone() {
    return new Picture(this);
  }
  allocationSize() {
    return WIDTH * HEIGHT * 4;
  }
  async copyTo(destination) {
    new Uint32Array(destination.buffer ?? destination).fill(this.index);
    return [{ offset: 0, stride: WIDTH * 4 }];
  }
  close() {}
}
globalThis.VideoFrame = class extends Picture {
  constructor(source, init) {
    super(
      source instanceof Picture
        ? source
        : { index: new Uint32Array(source.buffer ?? source, 0, 1)[0] },
      init,
    );
  }
};

class TaskDecoder extends CustomVideoDecoder {
  static supports(codec) {
    return codec === "vp8";
  }
  #closed = false;
  init() {}
  async decode(packet) {
    await new Promise((resolve) => setImmediate(resolve));
    if (this.#closed) return;
    decoded += 1;
    this.onSample(
      new VideoSample(
        new globalThis.VideoFrame(
          new Picture({ index: packet.data[1] | (packet.data[2] << 8) }),
          {
            timestamp: Math.round(packet.timestamp * 1e6),
            duration: Math.round(packet.duration * 1e6),
          },
        ),
      ),
    );
  }
  flush() {}
  close() {
    this.#closed = true;
  }
}
registerDecoder(TaskDecoder);

async function file(fps, gop, frames) {
  const output = new Output({
    format: new Mp4OutputFormat(),
    target: new BufferTarget(),
  });
  const source = new EncodedVideoPacketSource("vp8");
  output.addVideoTrack(source, { frameRate: fps });
  await output.start();
  for (let index = 0; index < frames; index += 1) {
    const key = index % gop === 0;
    // RFC 6386, section 9.1: the low bit of a frame's first byte is 0 in a key frame.
    await source.add(
      new EncodedPacket(
        new Uint8Array([key ? 0 : 1, index & 0xff, index >> 8, 0]),
        key ? "key" : "delta",
        index / fps,
        1 / fps,
      ),
      index === 0
        ? {
            decoderConfig: {
              codec: "vp8",
              codedWidth: WIDTH,
              codedHeight: HEIGHT,
            },
          }
        : undefined,
    );
  }
  await output.finalize();
  return new Blob([output.target.buffer], { type: "video/mp4" });
}

async function settle() {
  let last;
  do {
    last = decoded;
    await new Promise((resolve) => setTimeout(resolve, 10));
  } while (decoded !== last);
}

async function preview(fps, gop, frames) {
  const engine = wasm.WebEffectRegistry.createCpu(undefined);
  const span = { start: 0, end: (frames * 120_000) / fps };
  engine.loadProject(
    JSON.stringify({
      schema_version: 1,
      id: "p",
      name: "P",
      settings: {
        width: WIDTH,
        height: HEIGHT,
        frame_rate: { num: fps, den: 1 },
        sample_rate: 48_000,
      },
      sources: [{ id: "s", kind: "video", locator: "clip.mp4" }],
      timeline: {
        tracks: [
          {
            id: "v",
            name: "V",
            kind: "video",
            clips: [
              {
                id: "c",
                source_id: "s",
                timeline_range: span,
                source_range: span,
              },
            ],
          },
        ],
      },
    }),
  );
  const video = await MediabunnyVideoDecoder.open(
    "s",
    await file(fps, gop, frames),
    noHeaders,
  );
  const supply = new FrameSupply(engine);
  const at = (frame) => BigInt((frame * 120_000) / fps);
  let asked = 0;
  return {
    holds: (frame) => engine.aliasVideoFrame("s", at(frame), at(frame)),
    async show(frame) {
      const before = { asked, decoded };
      const shown = await supply.render(at(frame), {
        width: WIDTH,
        height: HEIGHT,
        contentOf: () => "file",
        liveSourceIds: new Set(["s"]),
        getLayer: (id) => ({ id, kind: "video" }),
        pixelsFor: async (_layer, seconds) => {
          asked += 1;
          const answer = await video.refill({
            sourceId: "s",
            mediaTimeTicks: BigInt(Math.round(seconds * 120_000)),
            reason: "prefetch",
            generation: 0,
          });
          assert.equal(answer.frame.index, frame);
          return {
            kind: "rgba-frame",
            pixels: new Uint8Array(WIDTH * HEIGHT * 4).fill(frame & 0xff),
            physicalTimeMicroseconds: answer.frame.timestamp,
            sourceWidth: WIDTH,
            sourceHeight: HEIGHT,
          };
        },
        isCurrent: () => true,
      });
      assert.deepEqual(shown.missingSources, []);
      return { asked: asked - before.asked, decoded: decoded - before.decoded };
    },
    close() {
      video.close();
      engine.free();
    },
  };
}

test("stepping back over frames that the engine holds decodes nothing", async () => {
  const player = await preview(30, 250, 260);
  try {
    for (let frame = 0; frame <= 200; frame += 1) await player.show(frame);
    await settle();
    const steps = [];
    for (const frame of [199, 198, 197, 196, 195]) {
      assert.equal(player.holds(frame), true, `the engine holds ${frame}`);
      steps.push(await player.show(frame));
      await settle();
    }
    assert.deepEqual(
      steps.map(({ decoded }) => decoded),
      [0, 0, 0, 0, 0],
    );
  } finally {
    player.close();
  }
});

test("control: a frame that was never shown is not held and is decoded", async () => {
  const player = await preview(30, 30, 90);
  try {
    await player.show(40);
    await settle();
    assert.equal(player.holds(40), true);
    assert.equal(player.holds(10), false);
    const back = await player.show(10);
    assert.deepEqual([back.asked, back.decoded > 0], [1, true]);
  } finally {
    player.close();
  }
});
