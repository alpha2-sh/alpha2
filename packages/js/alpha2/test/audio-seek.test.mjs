// The native equivalent in `crates/native/src/tests.rs` reads the same files.
import test from "node:test";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import {
  ALL_FORMATS,
  AudioSample,
  BufferSource,
  CustomAudioDecoder,
  EncodedPacketSink,
  Input,
  registerDecoder,
} from "mediabunny";

import { MediabunnyAudioDecoder } from "../dist/mediabunny.js";
import { withOneByteTrackNumbers } from "./matroska-tracks.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const binding = existsSync(join(wasmDirectory, "alpha2_wasm.js"))
  ? await (async () => {
      const wasm = await import(
        pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
      );
      await wasm.default({
        module_or_path: await readFile(
          join(wasmDirectory, "alpha2_wasm_bg.wasm"),
        ),
      });
      return wasm;
    })()
  : null;
const needsWasm = binding === null && "the wasm package is not built";

const RATE = 48_000;
const FRAMES = { aac: 1_024, opus: 960 };

const nameOf = (packet) =>
  packet.data.reduce((hash, byte) => (hash * 31 + byte) % 7_919, 7) / 7_919;

/**
 * Samples name their packet and position. Like WebCodecs Opus, it drops the `OpusHead` pre-skip
 * from the first frame after configure.
 */
class PacketNamingDecoder extends CustomAudioDecoder {
  static supports(codec) {
    return codec in FRAMES;
  }
  init() {
    const description = this.config.description;
    const head =
      this.codec !== "opus" || description === undefined
        ? null
        : ArrayBuffer.isView(description)
          ? new Uint8Array(
              description.buffer,
              description.byteOffset,
              description.byteLength,
            )
          : new Uint8Array(description);
    this.skip = head === null ? 0 : head[10] | (head[11] << 8);
  }
  decode(packet) {
    const frames = FRAMES[this.codec];
    const name = nameOf(packet);
    const data = new Float32Array(frames - this.skip);
    for (let index = this.skip; index < frames; index += 1)
      data[index - this.skip] = (name + index / frames) / 2;
    this.skip = 0;
    this.onSample(
      new AudioSample({
        data,
        format: "f32-planar",
        numberOfChannels: 1,
        sampleRate: RATE,
        timestamp: packet.timestamp,
      }),
    );
  }
  flush() {}
  close() {}
}
registerDecoder(PacketNamingDecoder);

const corpus = (name) =>
  readFile(new URL(`../../../../tests/corpus/${name}`, import.meta.url)).then(
    (bytes) => new Uint8Array(bytes),
  );

async function packets(bytes) {
  const input = new Input({
    source: new BufferSource(bytes),
    formats: ALL_FORMATS,
  });
  try {
    const sink = new EncodedPacketSink(await input.getPrimaryAudioTrack());
    return await Array.fromAsync(sink.packets());
  } finally {
    input.dispose();
  }
}

async function window(decoder, startMs, endMs) {
  const block = await decoder.refill(
    {
      sourceId: "audio",
      startMediaTimeTicks: BigInt(startMs * 120),
      endMediaTimeTicks: BigInt(endMs * 120),
      generation: 1,
    },
    RATE,
  );
  return { start: Number(block.startSample), samples: block.channels[0] };
}

for (const name of [
  "audio-seek-aac.mkv",
  "audio-seek-aac.mp4",
  "audio-seek-aac-remux.mp4",
  "audio-seek-opus.webm",
  "audio-seek-opus.mp4",
  "audio-seek-libopus.webm",
]) {
  test(
    `${name}: a window holds the samples a window from the start does`,
    { skip: needsWasm },
    async () => {
      const decoder = await MediabunnyAudioDecoder.open(
        "audio",
        await corpus(name),
        binding,
      );
      try {
        const whole = await window(decoder, 0, 1_500);
        for (const ms of [150, 250, 333, 500, 777, 1_000, 1_234]) {
          const part = await window(decoder, ms, ms + 100);
          const from = part.start - whole.start;
          // The two edge samples each side are the resampler's margin.
          for (let index = 4; index < part.samples.length - 4; index += 1)
            assert.equal(
              part.samples[index],
              whole.samples[from + index],
              `${name} window at ${ms} ms, sample ${part.start + index}`,
            );
        }
      } finally {
        decoder.close();
      }
    },
  );
}

test(
  "sample 0 is the first one after the encoder delay, wherever the container says it",
  { skip: needsWasm },
  async () => {
    const matroska = await corpus("audio-seek-aac.mkv");
    for (const [name, bytes] of [
      ["Matroska", matroska],
      [
        "Matroska with other track numbers",
        withOneByteTrackNumbers(matroska, (number) => number + 6),
      ],
      ["MP4", await corpus("audio-seek-aac.mp4")],
    ]) {
      const [, first] = await packets(bytes);
      const decoder = await MediabunnyAudioDecoder.open(
        "audio",
        bytes,
        binding,
      );
      try {
        const { start, samples } = await window(decoder, 0, 100);
        for (const sample of [0, 1, 500, 1_023])
          assert.equal(
            samples[sample - start],
            Math.fround((nameOf(first) + sample / 1_024) / 2),
            `${name}, sample ${sample}`,
          );
      } finally {
        decoder.close();
      }
    }
  },
);

test("the CodecDelay a Matroska or WebM track declares", async () => {
  const { readMatroskaCodecDelay } = await import("../dist/media.js");
  const delays = {};
  for (const name of [
    "audio-seek-aac.mkv",
    "audio-seek-aac-44100.mkv",
    "audio-seek-opus.webm",
    "audio-seek-libopus.webm",
    "audio-seek-aac.mp4",
  ])
    delays[name] = await readMatroskaCodecDelay(await corpus(name), 1);
  assert.deepEqual(delays, {
    "audio-seek-aac.mkv": 21_333_333,
    "audio-seek-aac-44100.mkv": 23_219_955,
    "audio-seek-opus.webm": 2_500_000,
    "audio-seek-libopus.webm": 6_500_000,
    "audio-seek-aac.mp4": 0,
  });
  assert.equal(
    await readMatroskaCodecDelay(await corpus("audio-seek-aac.mkv"), 2),
    0,
  );
});
