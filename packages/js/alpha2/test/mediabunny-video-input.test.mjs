import test from "node:test";
import assert from "node:assert/strict";
import { openAsBlob } from "node:fs";
import { fileURLToPath } from "node:url";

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

import {
  MediabunnyVideoDecoder,
  MediabunnyVideoInput,
} from "../dist/mediabunny.js";
import { noHeaders } from "./support/no-headers.mjs";
import { wasm, wasmTestOf } from "./support/wasm.mjs";

const wasmTest = wasmTestOf(import.meta.url);

const FPS = 25;
const FRAMES = 60;
const GOP = 30;
const TICKS_PER_FRAME = 120_000n / BigInt(FPS);
const WIDTH = 16;
const HEIGHT = 8;

class IndexFrame {
  constructor(source, init = {}) {
    this.index =
      source instanceof IndexFrame
        ? source.index
        : source[0] | (source[1] << 8);
    this.format = "RGBA";
    this.timestamp = init.timestamp ?? source.timestamp;
    this.duration = init.duration ?? source.duration ?? null;
    this.codedWidth = this.displayWidth = WIDTH;
    this.codedHeight = this.displayHeight = HEIGHT;
    this.visibleRect = { x: 0, y: 0, width: WIDTH, height: HEIGHT };
    this.colorSpace = { toJSON: () => ({}) };
  }
  clone() {
    return new IndexFrame(this);
  }
  allocationSize() {
    return WIDTH * HEIGHT * 4;
  }
  close() {}
}
globalThis.VideoFrame = IndexFrame;

const decoders = { open: 0 };

class IndexDecoder extends CustomVideoDecoder {
  static supports(codec) {
    return codec === "vp8" || codec === "avc";
  }
  init() {
    decoders.open += 1;
  }
  decode(packet) {
    const frame = new IndexFrame(packet.data.subarray(1, 3), {
      timestamp: Math.round(packet.timestamp * 1e6),
      duration: Math.round(packet.duration * 1e6),
    });
    this.onSample(new VideoSample(frame));
  }
  flush() {}
  close() {
    decoders.open -= 1;
  }
}
registerDecoder(IndexDecoder);

async function clip() {
  const output = new Output({
    format: new WebMOutputFormat(),
    target: new BufferTarget(),
  });
  const source = new EncodedVideoPacketSource("vp8");
  output.addVideoTrack(source, { frameRate: FPS });
  await output.start();
  for (let index = 0; index < FRAMES; index += 1) {
    const key = index % GOP === 0;
    await source.add(
      new EncodedPacket(
        new Uint8Array([key ? 0 : 1, index, 0, 0]),
        key ? "key" : "delta",
        index / FPS,
        1 / FPS,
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
  return new Uint8Array(output.target.buffer);
}

const bytes = await clip();

function countingReader() {
  const reader = {
    size: bytes.length,
    headerReads: 0,
    failing: false,
    hold: null,
    async read(start, end) {
      if (start === 0) reader.headerReads += 1;
      await reader.hold;
      if (reader.failing) throw new Error("the reader is offline");
      return bytes.slice(start, end);
    },
  };
  return reader;
}

async function indexAt(video, frame) {
  const decoded = await video.refill({
    sourceId: "clip",
    mediaTimeTicks: BigInt(frame) * TICKS_PER_FRAME,
    reason: "prefetch",
    generation: 0,
  });
  decoded.frame.close();
  return decoded.frame.index;
}

const settled = () => new Promise((resolve) => setTimeout(resolve, 20));

test("decoders of one video input read its header once and keep their own positions", async () => {
  const reader = countingReader();
  const input = new MediabunnyVideoInput(reader);
  await input.open(noHeaders);
  const headerReads = reader.headerReads;
  const first = await MediabunnyVideoDecoder.open("clip", input, noHeaders);
  const second = await MediabunnyVideoDecoder.open("clip", input, noHeaders);
  assert.equal(reader.headerReads, headerReads);
  assert.equal(await indexAt(first, 5), 5);
  assert.equal(await indexAt(second, 40), 40);
  assert.equal(await indexAt(first, 6), 6);
  first.close();
  second.close();
  input.dispose();
});

test("a disposed video input serves the decoders reading it and opens no other", async () => {
  const input = new MediabunnyVideoInput(countingReader());
  const first = await MediabunnyVideoDecoder.open("clip", input, noHeaders);
  const second = await MediabunnyVideoDecoder.open("clip", input, noHeaders);
  input.dispose();
  first.close();
  first.close();
  assert.equal(await indexAt(second, 35), 35);
  await assert.rejects(
    MediabunnyVideoDecoder.open("clip", input, noHeaders),
    /disposed/,
  );
  second.close();
  await settled();
  assert.equal(decoders.open, 0);
});

test("a video input whose container failed to open reads it again for the next decoder", async () => {
  const reader = countingReader();
  const input = new MediabunnyVideoInput(reader);
  reader.failing = true;
  await assert.rejects(input.open(noHeaders), /offline/);
  await assert.rejects(
    MediabunnyVideoDecoder.open("clip", input, noHeaders),
    /offline/,
  );
  reader.failing = false;
  const video = await MediabunnyVideoDecoder.open("clip", input, noHeaders);
  assert.equal(await indexAt(video, 3), 3);
  video.close();
  input.dispose();
});

test("a decoder closed while it seeks a shared video input opens no codec", async () => {
  const reader = countingReader();
  const input = new MediabunnyVideoInput(reader);
  const video = await MediabunnyVideoDecoder.open("clip", input, noHeaders);
  const reading = indexAt(video, 40);
  video.close();
  await assert.rejects(reading, /closed/);
  await settled();
  assert.equal(decoders.open, 0);
  const next = await MediabunnyVideoDecoder.open("clip", input, noHeaders);
  assert.equal(await indexAt(next, 40), 40);
  next.close();
  input.dispose();
});

wasmTest(
  "an opaque picture has the pixel aspect its frames are shown with, whoever states it",
  async () => {
    for (const name of ["h264-bt709-pasp.mp4", "h264-bt709-vui-sar.mp4"]) {
      const url = new URL(`../../../../tests/corpus/${name}`, import.meta.url);
      const decoder = await MediabunnyVideoDecoder.open(
        name,
        await openAsBlob(fileURLToPath(url)),
        wasm,
      );
      const { width, height, pixelAspect } = decoder.opaquePicture;
      const [num, den] = pixelAspect;
      assert.equal(Math.round((width * num) / den), 171, name);
      assert.equal(height, 96, name);
      await decoder.close();
    }
  },
);

wasmTest(
  "a picture is as large as its container's crop leaves it",
  async () => {
    for (const [name, shown] of [
      ["h264-clap.mp4", { width: 98, height: 72, pixelAspect: [1, 1] }],
      ["h264-pixel-crop.mkv", { width: 98, height: 72, pixelAspect: [1, 1] }],
      ["h264-clap-turned.mp4", { width: 72, height: 90, pixelAspect: [3, 4] }],
    ]) {
      const url = new URL(`../../../../tests/corpus/${name}`, import.meta.url);
      const decoder = await MediabunnyVideoDecoder.open(
        name,
        await openAsBlob(fileURLToPath(url)),
        wasm,
      );
      assert.deepEqual(decoder.opaquePicture, shown, name);
      await decoder.close();
    }
  },
);
