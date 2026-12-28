import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { registerHooks } from "node:module";

import { AudioSample, CustomAudioDecoder, registerDecoder } from "mediabunny";

import { DEFAULT_STALL_TIMEOUT_MS } from "../dist/mediabunny/shared.js";
import * as binding from "../wasm/alpha2_wasm.js";

binding.initSync({
  module: readFileSync(new URL("../wasm/alpha2_wasm_bg.wasm", import.meta.url)),
});

const RATE = 48_000;
const failsOnNextImport = new Set();
registerHooks({
  resolve(specifier, context, next) {
    for (const name of failsOnNextImport)
      if (specifier.includes(name)) {
        failsOnNextImport.delete(name);
        throw new TypeError(`Failed to fetch dynamically imported module`);
      }
    return next(specifier, context);
  },
});
const { MediabunnyAudioDecoder } = await import("../dist/mediabunny.js");

function power(samples, frequency) {
  const coefficient = 2 * Math.cos((2 * Math.PI * frequency) / RATE);
  let previous = 0;
  let before = 0;
  for (const sample of samples) {
    const current = sample + coefficient * previous - before;
    before = previous;
    previous = current;
  }
  return (
    previous * previous + before * before - coefficient * previous * before
  );
}

class ModelDecoder extends CustomAudioDecoder {
  static stream;
  static made = 0;
  static faults = {};
  static supports(codec) {
    return ["aac", "opus", "vorbis"].includes(codec);
  }
  init() {
    ModelDecoder.made += 1;
    this.fault = ModelDecoder.faults[ModelDecoder.made];
  }
  decode(packet) {
    if (this.fault === "error") {
      this.onError(new DOMException("No decoder left.", "OperationError"));
      return;
    }
    if (this.fault === "silent") return new Promise(() => {});
    const { tones, planes } = ModelDecoder.stream;
    const start = Math.round(packet.timestamp * RATE);
    const frames = Math.round(packet.duration * RATE);
    const data = new Float32Array(planes.length * frames);
    planes.forEach((plane, index) => {
      for (let at = 0; at < frames; at += 1)
        data[index * frames + at] =
          0.25 * Math.sin((2 * Math.PI * tones[plane] * (start + at)) / RATE);
    });
    this.onSample(
      new AudioSample({
        data,
        format: "f32-planar",
        numberOfChannels: planes.length,
        sampleRate: RATE,
        timestamp: packet.timestamp,
      }),
    );
  }
  flush() {}
  close() {}
}
registerDecoder(ModelDecoder);

const tone = (index) => 375 * (index + 1);

async function speakersHearing(file, planes, faults = {}) {
  const speakers = planes.length;
  const tones = Array.from({ length: speakers }, (_, index) => tone(index));
  if (speakers === 6) tones[3] = 93.75;
  Object.assign(ModelDecoder, { stream: { tones, planes }, made: 0, faults });
  const bytes = new Uint8Array(
    await readFile(
      new URL(`../../../../tests/corpus/${file}`, import.meta.url),
    ),
  );
  const decoder = await MediabunnyAudioDecoder.open("audio", bytes, binding);
  try {
    const block = await decoder.refill(
      {
        sourceId: "audio",
        startMediaTimeTicks: 0n,
        endMediaTimeTicks: 48_000n,
        generation: 1,
      },
      RATE,
    );
    return Object.fromEntries(
      tones.map((frequency, index) => {
        const powers = block.channels.map((plane) =>
          power(plane.subarray(4_800, 5_824), frequency),
        );
        return [
          block.speakers[index],
          block.speakers[powers.indexOf(Math.max(...powers))],
        ];
      }),
    );
  } finally {
    decoder.close();
  }
}

const right = (speakers) =>
  Object.fromEntries(speakers.map((name) => [name, name]));
const SURROUND = ["FL", "FR", "FC", "LFE", "BL", "BR"];

test("control: a decoder that gives another order has its planes put in the speakers' order", async () => {
  assert.deepEqual(
    await speakersHearing("audio-opus-5.1.webm", [0, 2, 1, 4, 5, 3]),
    right(SURROUND),
  );
});

test("a measuring decode that failed is done again for the next source", async () => {
  const measuringDecoder = 2;
  await speakersHearing("audio-aac-3.0.mp4", [2, 0, 1], {
    [measuringDecoder]: "error",
  });
  const second = await speakersHearing("audio-aac-3.0.mp4", [2, 0, 1]);
  assert.deepEqual(second, right(["FL", "FR", "FC"]));
});

test("test tones that could not be loaded once are loaded for the next source", async () => {
  failsOnNextImport.add("vorbis-order-fixtures");
  await speakersHearing("audio-vorbis-5.1.ogg", [0, 2, 1, 4, 5, 3]);
  assert.equal(failsOnNextImport.size, 0);
  const second = await speakersHearing(
    "audio-vorbis-5.1.ogg",
    [0, 2, 1, 4, 5, 3],
  );
  assert.deepEqual(second, right(SURROUND));
});

test("a measuring decode that never answers ends within the stall limit", async () => {
  const opening = speakersHearing("audio-aac-5.1.mp4", [2, 0, 1, 4, 5, 3], {
    2: "silent",
  }).then(
    () => "settled",
    (error) => `rejected: ${error.message}`,
  );
  let timer;
  const outcome = await Promise.race([
    opening,
    new Promise((resolve) => {
      timer = setTimeout(
        () => resolve("pending"),
        3 * DEFAULT_STALL_TIMEOUT_MS,
      );
    }),
  ]);
  clearTimeout(timer);
  assert.notEqual(outcome, "pending");
});

test("control: a failed trial decode refuses the source and leaves the order to the next", async () => {
  await assert.rejects(
    speakersHearing("audio-aac-quad.mp4", [1, 0, 3, 2], { 1: "error" }),
    { code: "DECODE_UNAVAILABLE" },
  );
  const next = await speakersHearing("audio-aac-quad.mp4", [1, 0, 3, 2]);
  assert.deepEqual(next, right(["FL", "FR", "BL", "BR"]));
});

test("control: a trial decode that never answers refuses the source in time", async () => {
  await assert.rejects(
    speakersHearing("audio-aac-3.0.mp4", [2, 0, 1], { 1: "silent" }),
    {
      code: "DECODE_UNAVAILABLE",
    },
  );
});
