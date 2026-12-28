import test from "node:test";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { AudioSample, CustomAudioDecoder, registerDecoder } from "mediabunny";

import { MediabunnyAudioDecoder } from "../dist/mediabunny.js";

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
const skip = binding === null && "the wasm package is not built";

const RATE = 48_000;
const runs = [];
let failFrom = Infinity;

class CountingDecoder extends CustomAudioDecoder {
  static supports(codec) {
    return codec === "aac" || codec === "mp3";
  }
  init() {
    this.packets = 0;
    this.run = { from: undefined, closed: false };
    runs.push(this.run);
  }
  decode(packet) {
    this.run.from ??= packet.timestamp;
    if (packet.timestamp >= failFrom) {
      this.onError(new DOMException("damaged", "EncodingError"));
      return;
    }
    this.packets += 1;
    const { sampleRate, numberOfChannels } = this.config;
    const frames = Math.round(packet.duration * sampleRate);
    this.onSample(
      new AudioSample({
        data: new Float32Array(frames * numberOfChannels).fill(
          this.packets / 1_024,
        ),
        format: "f32-planar",
        numberOfChannels,
        sampleRate,
        timestamp: packet.timestamp,
      }),
    );
  }
  flush() {}
  close() {
    this.run.closed = true;
  }
}
registerDecoder(CountingDecoder);

async function open(t, name) {
  failFrom = Infinity;
  const bytes = new Uint8Array(
    await readFile(
      new URL(`../../../../tests/corpus/${name}`, import.meta.url),
    ),
  );
  const decoder = await MediabunnyAudioDecoder.open("audio", bytes, binding);
  t.after(() => decoder.close());
  runs.length = 0;
  const read = async (startMs, endMs, { signal, generation = 1 } = {}) => {
    const block = await decoder.refill(
      {
        sourceId: "audio",
        startMediaTimeTicks: BigInt(startMs * 120),
        endMediaTimeTicks: BigInt(endMs * 120),
        generation,
      },
      RATE,
      signal,
    );
    return { start: Number(block.startSample), samples: block.channels[0] };
  };
  return { decoder, read };
}

const settled = () => new Promise((done) => setImmediate(done));

for (const [name, endMs] of [
  ["audio-mp3-lame.mp3", 400],
  ["audio-mp3-mpeg25-info.mp3", 400],
  ["audio-he-aac-v2.m4a", 1_500],
  ["audio-seek-aac.mp4", 1_500],
])
  test(
    `${name}: windows read one after the other equal one straight decode`,
    { skip },
    async (t) => {
      const straight = await (await open(t, name)).read(0, endMs);
      const { read } = await open(t, name);
      for (let at = 0; at < endMs; at += 80) {
        const window = await read(at, Math.min(at + 100, endMs), {
          generation: at,
        });
        const from = window.start - straight.start;
        for (let index = 4; index < window.samples.length - 4; index += 1)
          assert.ok(
            Math.abs(window.samples[index] - straight.samples[from + index]) <
              1e-6,
            `sample ${window.start + index}: ${window.samples[index]} for ${straight.samples[from + index]}`,
          );
      }
      assert.equal(runs.length, 1);
    },
  );

test(
  "a jump, a step back and an aborted window start again before the asked time",
  { skip },
  async (t) => {
    const { read } = await open(t, "audio-seek-aac.mp4");
    const startsBefore = (count, ms) => {
      assert.equal(runs.length, count);
      const { from } = runs.at(-1);
      assert.ok(from < ms / 1_000 && from > ms / 1_000 - 0.5, `${from}`);
    };
    await read(200, 300);
    startsBefore(1, 200);
    await read(1_200, 1_300);
    startsBefore(2, 1_200);
    await read(600, 700);
    startsBefore(3, 600);
    const aborted = new AbortController();
    const reading = read(700, 1_400, { signal: aborted.signal });
    aborted.abort(new Error("no longer needed"));
    await assert.rejects(reading, /no longer needed/);
    await read(700, 800);
    startsBefore(4, 700);
    await settled();
    assert.deepEqual(
      runs.map(({ closed }) => closed),
      [true, true, true, false],
    );
  },
);

test("a decoder left alone closes its run", { skip }, async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { read } = await open(t, "audio-seek-aac.mp4");
  await read(0, 100);
  t.mock.timers.tick(9_000);
  await read(100, 200);
  t.mock.timers.tick(9_000);
  await settled();
  assert.deepEqual(
    runs.map(({ closed }) => closed),
    [false],
  );
  t.mock.timers.tick(1_000);
  await settled();
  assert.deepEqual(
    runs.map(({ closed }) => closed),
    [true],
  );
  await read(200, 300);
  assert.equal(runs.length, 2);
});

test("closing the decoder closes its run", { skip }, async (t) => {
  const { decoder, read } = await open(t, "audio-seek-aac.mp4");
  await read(0, 100);
  decoder.close();
  await settled();
  assert.equal(runs[0].closed, true);
});

test("damage after a window does not fail the window", { skip }, async (t) => {
  const { read } = await open(t, "audio-seek-aac.mp4");
  await read(0, 100);
  failFrom = 0.8;
  for (let at = 100; at < 750; at += 50) {
    await read(at, at + 40);
    await settled();
  }
  await assert.rejects(read(750, 900), { name: "EncodingError" });
});
