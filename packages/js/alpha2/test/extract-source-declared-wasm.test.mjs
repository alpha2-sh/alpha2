import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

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

import { runExtractor } from "../dist/extract.js";
import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");

async function packagedWasmOrNull() {
  if (!existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"))) return null;
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const skipWithoutWasm = (t) =>
  t.skip(
    recordSkip({
      suite: suiteOf(import.meta.url),
      test: t.name,
      capability: "wasm",
      reason: "the packaged wasm is not built",
    }),
  );

const FPS = 25;
const FRAMES = 3;
const WIDTH = 16;
const HEIGHT = 8;
const LUMA = 64;
const LUMA_BYTES = WIDTH * HEIGHT;
const CHROMA_BYTES = LUMA_BYTES / 4;

const tags = { fullRange: false };

class GrayVideoFrame {
  constructor(init) {
    this.format = "I420";
    this.codedWidth = WIDTH;
    this.codedHeight = HEIGHT;
    this.displayWidth = WIDTH;
    this.displayHeight = HEIGHT;
    this.timestamp = init.timestamp;
    this.duration = init.duration ?? null;
    this.visibleRect = { x: 0, y: 0, width: WIDTH, height: HEIGHT };
    this.colorSpace = {
      primaries: "bt709",
      transfer: "bt709",
      matrix: "bt709",
      fullRange: tags.fullRange,
      toJSON() {
        return { ...this };
      },
    };
  }

  clone() {
    return new GrayVideoFrame(this);
  }

  allocationSize() {
    return LUMA_BYTES + 2 * CHROMA_BYTES;
  }

  async copyTo(dest) {
    dest.fill(LUMA, 0, LUMA_BYTES);
    dest.fill(128, LUMA_BYTES, LUMA_BYTES + 2 * CHROMA_BYTES);
    return [
      { offset: 0, stride: WIDTH },
      { offset: LUMA_BYTES, stride: WIDTH / 2 },
      { offset: LUMA_BYTES + CHROMA_BYTES, stride: WIDTH / 2 },
    ];
  }

  close() {}
}

class GrayDecoder extends CustomVideoDecoder {
  static supports(codec) {
    return codec === "vp8";
  }
  init() {}
  decode(packet) {
    this.onSample(
      new VideoSample(
        new GrayVideoFrame({
          timestamp: Math.round(packet.timestamp * 1e6),
          duration: Math.round(packet.duration * 1e6),
        }),
      ),
    );
  }
  flush() {}
  close() {}
}

globalThis.VideoFrame = GrayVideoFrame;
globalThis.VideoDecoder = {
  isConfigSupported: async (config) => ({ supported: true, config }),
};
registerDecoder(GrayDecoder);

async function stream() {
  const output = new Output({
    format: new WebMOutputFormat(),
    target: new BufferTarget(),
  });
  const source = new EncodedVideoPacketSource("vp8");
  output.addVideoTrack(source, { frameRate: FPS });
  await output.start();
  for (let index = 0; index < FRAMES; index += 1) {
    const key = index === 0;
    await source.add(
      new EncodedPacket(
        new Uint8Array([key ? 0 : 1, index, 0, 0]),
        key ? "key" : "delta",
        index / FPS,
        1 / FPS,
      ),
      key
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
  return new Blob([output.target.buffer], { type: "video/webm" });
}

const blob = await stream();

const descriptor = {
  id: "alpha2.test.luma",
  version: 1,
  input: { media: "video", from: ["source"], format: "luma8" },
  params_schema: { type: "object" },
  outputs: [
    { name: "luma", kind: "scalars", channels: ["y"], interpolation: "hold" },
  ],
};

function project(color) {
  return {
    id: "p",
    name: "P",
    schema_version: 1,
    settings: {
      frame_rate: { num: FPS, den: 1 },
      width: WIDTH,
      height: HEIGHT,
      sample_rate: 48_000,
    },
    sources: [
      {
        id: "v",
        kind: "video",
        locator: "v.webm",
        ...(color === undefined ? {} : { color_metadata: color }),
      },
    ],
    timeline: { tracks: [] },
  };
}

async function deliveredLuma(wasm, { declared, fullRangeTags = false }) {
  tags.fullRange = fullRangeTags;
  const frames = [];
  await runExtractor(
    {
      binding: wasm,
      project: project(declared),
      media: { v: blob },
      request: {
        extractor: descriptor.id,
        version: 1,
        input: {
          from: "source",
          source_id: "v",
          range: { start: 0, end: (FRAMES * 120_000) / FPS },
        },
        outputs: { luma: "luma" },
      },
    },
    {
      describe: () => descriptor,
      video(frame, out) {
        frames.push(Array.from(frame.data));
        out.sample("luma", frame.time, [frame.data[0]]);
      },
    },
  );
  assert.equal(frames.length, FRAMES);
  return frames;
}

test("source frames are read with the color the project declares for a video source", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);

  const fullRange = {
    primaries: "bt709",
    transfer: "bt709",
    matrix: "bt709",
    range: "full",
    dynamic_range: "sdr",
  };
  const undeclared = await deliveredLuma(wasm, {});
  const declared = await deliveredLuma(wasm, { declared: fullRange });
  const taggedFull = await deliveredLuma(wasm, { fullRangeTags: true });
  assert.ok(
    undeclared.flat().every((value) => value < LUMA - 4),
    `limited range stretches the gray down: ${undeclared[0][0]}`,
  );
  assert.notDeepEqual(declared, undeclared);
  assert.deepEqual(declared, taggedFull);
});
