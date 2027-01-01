import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { compareFingerprints } from "alpha2/assets";
import { validateProject } from "alpha2/project";

import {
  fingerprintFile,
  probeEvidence,
  rationalRate,
} from "../dist/browser/runtime/fingerprint.js";
import { RangeFile } from "../dist/browser/runtime/range-file.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const wasm = skip ? null : await import("alpha2/wasm");
if (wasm)
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
const engine = async () => wasm;

const corpusPath = (name) =>
  new URL(`../../../../tests/corpus/${name}`, import.meta.url);
const corpusFile = (name) => new File([readFileSync(corpusPath(name))], name);

test("a measured rate is the rational a stream declares", () => {
  assert.deepEqual(rationalRate(29.97003), { num: 30000, den: 1001 });
  assert.deepEqual(rationalRate(25.001), { num: 25, den: 1 });
  assert.deepEqual(rationalRate(12.5), { num: 12500, den: 1000 });
  assert.deepEqual(rationalRate(120000), { num: 120000, den: 1 });
});

test("a measure no project holds records no rate", () => {
  for (const rate of [1_200_000, 120_000.6, 120_001, 0.0004, 0, -30, NaN]) {
    assert.equal(rationalRate(rate), null, String(rate));
  }
  for (const rate of [0.006, 1, 23.976, 59.94, 1000.5, 119_999.6]) {
    const frame_rate = rationalRate(rate);
    assert.ok(frame_rate, String(rate));
    const document = {
      schema_version: 1,
      id: "rate",
      name: "Rate",
      settings: { width: 64, height: 64, frame_rate, sample_rate: 48000 },
      sources: [],
      timeline: { tracks: [] },
    };
    assert.deepEqual(validateProject(document), [], String(rate));
  }
});

const evidence = JSON.parse(
  readFileSync(
    new URL(
      "../../../../tests/cases/media-evidence-corpus.json",
      import.meta.url,
    ),
    "utf8",
  ),
);

test("a measured rate rounds as the engine rounds it", () => {
  for (const [measured, expected] of evidence.rational)
    assert.deepEqual(rationalRate(measured), expected, String(measured));
});

const UNLIKE_THE_ENGINE = {
  "audio-adts-rate-change.aac":
    "mediabunny ends an ADTS stream where its sample rate changes",
  "audio-chained.oga": "mediabunny reads the first stream of an Ogg file",
  "audio-flac-pages.ogg": "mediabunny does not read FLAC in Ogg",
  "audio-flac-sweep-loud.ogg": "mediabunny does not read FLAC in Ogg",
  "audio-flac-sweep-quiet.ogg": "mediabunny does not read FLAC in Ogg",
  "audio-flac.ogg": "mediabunny does not read FLAC in Ogg",
  "joined-alac-rates.m4a": "mediabunny keeps the last sample entry of a track",
  "joined-alac-stereo-mono.m4a":
    "mediabunny keeps the last sample entry of a track",
};

test("an import records what every host measures", { skip }, async () => {
  const differing = [];
  for (const { file, ...recorded } of evidence.files) {
    const found = await probeEvidence(corpusFile(file), { engine });
    const match = compareFingerprints(wasm, recorded, found);
    const measured =
      (found.duration_ticks === undefined) ===
      (recorded.duration_ticks === undefined);
    if (match.kind !== "consistent" || !measured) differing.push(file);
  }
  assert.deepEqual(differing.sort(), Object.keys(UNLIKE_THE_ENGINE));
});

test(
  "a file without a stated end is as long as its packets",
  { skip },
  async () => {
    const end = async (file) =>
      (await probeEvidence(file, { engine })).duration_ticks;
    assert.equal(await end(corpusFile("audio-mp3-lame.mp3")), 63_007);
    assert.equal(await end(corpusFile("audio-opus-pages.ogg")), 72_000);
    assert.equal(await end(corpusFile("audio-flac-4.0.mkv")), 36_000);
    const lame = corpusFile("audio-mp3-lame.mp3");
    const cut = lame.slice(0, lame.size / 2);
    assert.ok((await end(new File([cut], "cut.mp3"))) < 40_000);
  },
);

test(
  "a remote file only its frames measure is read up to 64 MiB",
  { skip },
  async (t) => {
    const limit = 64 * 1024 * 1024;
    const frames = readFileSync(corpusPath("audio-adts.aac"));
    const adts = (copies) =>
      new Blob(Array.from({ length: copies }, () => frames));
    const over = Math.floor(limit / frames.length) + 1;
    for (const [blob, ticks] of [
      [adts(3), 3 * 51_200],
      [adts(over), undefined],
    ]) {
      let read = 0;
      t.mock.method(globalThis, "fetch", async (_url, { headers }) => {
        const [first, last] = headers.range.match(/\d+/g).map(Number);
        read += last - first + 1;
        return new Response(blob.slice(first, last + 1), {
          status: 206,
          headers: { "content-range": `bytes ${first}-${last}/${blob.size}` },
        });
      });
      const file = new RangeFile({
        url: `https://media.test/${blob.size}.aac`,
        name: "sound.aac",
        size: blob.size,
      });
      const found = await probeEvidence(file, { engine });
      assert.deepEqual(found.streams?.audio, {
        channels: 1,
        sample_rate: 48_000,
      });
      assert.equal(found.duration_ticks, ticks);
      if (ticks === undefined)
        assert.ok(read < limit / 8, `${read} bytes read`);
    }
  },
);

function remoteFileRefusedOnce(t, blob) {
  let failed = false;
  t.mock.method(globalThis, "fetch", async (_url, { headers }) => {
    const [first, last] = headers.range.match(/\d+/g).map(Number);
    if (!failed && last === blob.size - 1) {
      failed = true;
      return new Response(null, { status: 404 });
    }
    return new Response(blob.slice(first, last + 1), {
      status: 206,
      headers: { "content-range": `bytes ${first}-${last}/${blob.size}` },
    });
  });
  return new RangeFile({
    url: "https://media.test/failing.mp3",
    name: blob.name,
    size: blob.size,
  });
}

function localFileFailingOnce(blob) {
  let failed = false;
  return new (class extends File {
    slice(first, last = this.size) {
      const part = super.slice(first, last);
      if (failed || last !== this.size || this.size - first > 1024) return part;
      failed = true;
      return Object.assign(part, {
        arrayBuffer: () =>
          Promise.reject(
            new DOMException("The file changed", "NotReadableError"),
          ),
      });
    }
  })([blob], blob.name);
}

test(
  "a failed read of a file's end is an error, and the next probe measures it",
  { skip },
  async (t) => {
    const bytes = readFileSync(corpusPath("audio-mp3-mpeg2-id3v1.mp3"));
    const mp3 = new File(Array(600).fill(bytes), "sound.mp3");
    const measured = async (file) =>
      (await probeEvidence(file, { engine })).duration_ticks;
    const whole = await measured(mp3);
    assert.ok(whole > 0);
    for (const file of [
      localFileFailingOnce(mp3),
      remoteFileRefusedOnce(t, mp3),
    ]) {
      await assert.rejects(measured(file), /The file changed|status 404/);
      assert.equal(await measured(file), whole);
    }
  },
);

test(
  "a fingerprint records the sound an import decoded",
  { skip },
  async () => {
    const file = corpusFile("audio-he-aac-v2.aac");
    const record = async (audio) =>
      (await fingerprintFile(file, "audio", { hash: null, audio, engine }))
        .streams.audio;
    assert.deepEqual(await record(undefined), {
      channels: 1,
      sample_rate: 24_000,
    });
    assert.deepEqual(await record({ channels: 2, sample_rate: 48_000 }), {
      channels: 2,
      sample_rate: 48_000,
    });
  },
);

test("a fingerprint without a hash records the file's size and date and reads none of it", async () => {
  const file = new File([new Uint8Array(8)], "still.bin", {
    lastModified: 1234,
  });
  let hashed = 0;
  const hash = async () => {
    hashed += 1;
    return "0".repeat(64);
  };
  assert.deepEqual(await fingerprintFile(file, "font", { hash: null }), {
    byte_length: 8,
    modified_ms: 1234,
  });
  assert.equal(hashed, 0);
  assert.equal(
    (await fingerprintFile(file, "font", { hash })).content_sha256,
    "0".repeat(64),
  );
  assert.equal(hashed, 1);
});
