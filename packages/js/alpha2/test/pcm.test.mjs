import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test from "node:test";

import { interleavePcm, pcmInteger, pcmSampleBytes } from "../dist/pcm.js";

const corpus = JSON.parse(
  readFileSync(
    resolve(
      import.meta.dirname,
      "../../../../tests/cases/pcm-integer-corpus.json",
    ),
    "utf8",
  ),
);

function sampleOf(entry) {
  const view = new DataView(new ArrayBuffer(4));
  view.setUint32(0, Number.parseInt(entry.sampleBits, 16));
  return view.getFloat32(0);
}

test("integer PCM matches the shared corpus", () => {
  assert.ok(corpus.cases.length > 100);
  for (const entry of corpus.cases) {
    const sample = sampleOf(entry);
    assert.equal(pcmInteger(sample, 16), entry.s16, JSON.stringify(entry));
    assert.equal(pcmInteger(sample, 24), entry.s24, JSON.stringify(entry));
  }
});

test("integer PCM rounds to nearest even and clips", () => {
  assert.equal(pcmInteger(0.5 / 32768, 16), 0);
  assert.equal(pcmInteger(1.5 / 32768, 16), 2);
  assert.equal(pcmInteger(2.5 / 32768, 16), 2);
  assert.equal(pcmInteger(-0.5 / 32768, 16), 0);
  assert.equal(pcmInteger(-1.5 / 32768, 16), -2);
  assert.equal(pcmInteger(1, 16), 32767);
  assert.equal(pcmInteger(-1, 16), -32768);
  assert.equal(pcmInteger(2, 24), 8388607);
  assert.equal(pcmInteger(-2, 24), -8388608);
  assert.equal(pcmInteger(Number.NaN, 24), 0);
  assert.equal(pcmInteger(Infinity, 16), 32767);
});

test("samples interleave little-endian at the codec's width", () => {
  const left = new Float32Array([0.25, -1]);
  const right = new Float32Array([1, 0.5 / 32768]);
  assert.deepEqual(
    [...interleavePcm("pcm-s16", [right, left], 2)],
    [0xff, 0x7f, 0x00, 0x20, 0x00, 0x00, 0x00, 0x80],
  );
  assert.deepEqual(
    [...interleavePcm("pcm-s24", [left], 2)],
    [0x00, 0x00, 0x20, 0x00, 0x00, 0x80],
  );
  const float = interleavePcm("pcm-f32", [left, right], 2);
  assert.deepEqual(
    [...new Float32Array(float.buffer)],
    [0.25, 1, -1, Math.fround(0.5 / 32768)],
  );
  assert.deepEqual(
    ["pcm-f32", "pcm-s24", "pcm-s16"].map(pcmSampleBytes),
    [4, 3, 2],
  );
  assert.throws(() => interleavePcm("pcm-s16", [left], 3), RangeError);
});
