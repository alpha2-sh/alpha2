import test from "node:test";
import assert from "node:assert/strict";

import {
  BufferTarget,
  CustomVideoDecoder,
  EncodedPacket,
  EncodedVideoPacketSource,
  Output,
  VideoSample,
  WebMOutputFormat,
  registerDecoder,
} from "mediabunny";

import { WebCodecsVideoDecoder } from "../dist/media.js";
import { MediabunnyVideoDecoder } from "../dist/mediabunny.js";
import { noHeaders } from "./support/no-headers.mjs";

const SIZE = 16;
let newest = { decoded: 0 };

class Picture {
  constructor(source, init = {}) {
    this.index = source.index ?? 0;
    this.timestamp = init.timestamp ?? source.timestamp;
    this.duration = init.duration ?? source.duration ?? null;
    this.format = "RGBA";
    this.codedWidth = this.displayWidth = SIZE;
    this.codedHeight = this.displayHeight = SIZE;
    this.visibleRect = { x: 0, y: 0, width: SIZE, height: SIZE };
    this.colorSpace = { toJSON: () => ({}) };
  }
  clone() {
    return new Picture(this);
  }
  allocationSize() {
    return SIZE * SIZE * 4;
  }
  async copyTo() {
    return [{ offset: 0, stride: SIZE * 4 }];
  }
  close() {}
}
globalThis.VideoFrame = Picture;

class TaskDecoder extends CustomVideoDecoder {
  static supports(codec) {
    return codec === "vp8";
  }
  #closed = false;
  #tally = { decoded: 0 };
  init() {
    newest = this.#tally;
  }
  async decode(packet) {
    await new Promise((resolve) => setImmediate(resolve));
    if (this.#closed) return;
    this.#tally.decoded += 1;
    this.onSample(
      new VideoSample(
        new Picture(
          { index: packet.data[1] | (packet.data[2] << 8) },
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

const files = new Map();
async function file(fps, gop, seconds) {
  const name = `${fps}/${gop}/${seconds}`;
  if (files.has(name)) return files.get(name);
  const output = new Output({
    format: new WebMOutputFormat(),
    target: new BufferTarget(),
  });
  const source = new EncodedVideoPacketSource("vp8");
  output.addVideoTrack(source, { frameRate: fps });
  await output.start();
  for (let index = 0; index < fps * seconds; index += 1) {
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
              codedWidth: SIZE,
              codedHeight: SIZE,
            },
          }
        : undefined,
    );
  }
  await output.finalize();
  const blob = new Blob([output.target.buffer], { type: "video/webm" });
  files.set(name, blob);
  return blob;
}

async function reader(fps, gop, seconds) {
  const video = await MediabunnyVideoDecoder.open(
    "clip",
    await file(fps, gop, seconds),
    noHeaders,
  );
  return {
    video,
    async show(index, reason = "prefetch") {
      const before = newest;
      const already = before.decoded;
      let nearest = null;
      const answer = await video.refill(
        {
          sourceId: "clip",
          mediaTimeTicks: BigInt(Math.floor((index * 120_000) / fps)),
          reason,
          generation: 0,
        },
        undefined,
        (early) => {
          nearest = early.frame.index;
          early.frame.close();
        },
      );
      assert.equal(answer.frame.index, index);
      answer.frame.close();
      return {
        decoded: newest.decoded - (newest === before ? already : 0),
        restarted: newest !== before,
        nearest,
      };
    },
  };
}

async function settle() {
  let last;
  do {
    last = newest.decoded;
    await new Promise((resolve) => setTimeout(resolve, 10));
  } while (newest.decoded !== last);
  return last;
}

test("a jump over nearer keyframes starts at the last of them", async () => {
  const { video, show } = await reader(100, 50, 6);
  try {
    await show(40);
    await settle();
    const jump = await show(239);
    assert.ok(jump.decoded <= 90, `${jump.decoded} frames decoded`);
  } finally {
    video.close();
  }
});

test("a long jump inside one keyframe interval goes on from the cursor", async () => {
  const { video, show } = await reader(100, 600, 6);
  try {
    await show(300);
    await settle();
    const jump = await show(510);
    assert.ok(jump.decoded <= 220, `${jump.decoded} frames decoded`);
  } finally {
    video.close();
  }
});

test("a jump back and a jump past a keyframe over 2 s start at the keyframe", async () => {
  const { video, show } = await reader(100, 50, 6);
  try {
    await show(300);
    await settle();
    for (const index of [120, 420]) {
      const jump = await show(index);
      assert.ok(jump.decoded <= 90, `${jump.decoded} frames decoded`);
      await settle();
    }
  } finally {
    video.close();
  }
});

async function chunksFed(gop, from, to, keyframesKnown = true) {
  const original = globalThis.VideoDecoder;
  let fed = 0;
  globalThis.VideoDecoder = class extends EventTarget {
    decodeQueueSize = 0;
    #output;
    constructor({ output }) {
      super();
      this.#output = output;
    }
    configure() {}
    decode(chunk) {
      fed += 1;
      queueMicrotask(() => this.#output(new Picture(chunk)));
    }
    async flush() {}
    close() {}
  };
  const decoder = new WebCodecsVideoDecoder(
    "clip",
    {
      config: { codec: "fake" },
      chunksFrom: (ticks) =>
        (async function* chunks() {
          const index = Number(ticks / 1_200n);
          for (let at = index - (index % gop); at < 600; at += 1)
            yield { index: at, timestamp: at * 10_000, duration: 10_000 };
        })(),
      ...(keyframesKnown && {
        keyframeBefore: async (ticks) => {
          const index = Number(ticks / 1_200n);
          return BigInt(index - (index % gop)) * 1_200n;
        },
      }),
    },
    noHeaders,
  );
  try {
    let before = 0;
    for (const index of [from, to]) {
      before = fed;
      const answer = await decoder.refill({
        sourceId: "clip",
        mediaTimeTicks: BigInt(index) * 1_200n,
        reason: "prefetch",
        generation: 0,
      });
      assert.equal(answer.frame.index, index);
      answer.frame.close();
    }
    return fed - before;
  } finally {
    decoder.close();
    globalThis.VideoDecoder = original;
  }
}

test("the decoder without a demuxer takes the shorter way too", async () => {
  const overKeyframes = await chunksFed(50, 40, 239);
  const insideOne = await chunksFed(600, 300, 510);
  assert.ok(overKeyframes <= 90 && insideOne <= 220);
});

test("a source that does not name its keyframes is decoded on for two seconds", async () => {
  assert.ok((await chunksFed(50, 40, 239, false)) >= 199);
  assert.ok((await chunksFed(600, 300, 510, false)) >= 510);
});
