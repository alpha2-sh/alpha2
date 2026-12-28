import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { ALL_FORMATS, BlobSource, Input } from "mediabunny";

import { runExtractor } from "../dist/extract.js";
import { runProcessor } from "../dist/process.js";
import { defaultAudioTrack, defaultVideoTrack } from "../dist/mediabunny.js";
import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";
import {
  dataHash,
  digestValues,
} from "../../../../scripts/lib/surface-conformance.mjs";

const root = resolve(import.meta.dirname, "..", "..", "..", "..");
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

const RATE = 48_000;
const FRAMES = 2_048;
const PAIRS = [
  [16_384, -8_192],
  [8_192, 16_384],
  [-16_384, 8_192],
  [16_384, 0],
];
const EXPECTED_FOLD = PAIRS.map(([left, right]) => (left + right) / 65_536);

function writeAscii(bytes, offset, text) {
  for (let index = 0; index < text.length; index += 1) {
    bytes[offset + index] = text.charCodeAt(index);
  }
}

function buildStereoWav({ extensible = false } = {}) {
  const dataBytes = FRAMES * 4;
  const headerBytes = extensible ? 68 : 44;
  const buffer = new ArrayBuffer(headerBytes + dataBytes);
  const bytes = new Uint8Array(buffer);
  const view = new DataView(buffer);
  writeAscii(bytes, 0, "RIFF");
  view.setUint32(4, headerBytes - 8 + dataBytes, true);
  writeAscii(bytes, 8, "WAVE");
  writeAscii(bytes, 12, "fmt ");
  view.setUint32(16, extensible ? 40 : 16, true);
  view.setUint16(20, extensible ? 0xfffe : 1, true);
  view.setUint16(22, 2, true);
  view.setUint32(24, RATE, true);
  view.setUint32(28, RATE * 4, true);
  view.setUint16(32, 4, true);
  view.setUint16(34, 16, true);
  if (extensible) {
    view.setUint16(36, 22, true);
    view.setUint16(38, 16, true);
    view.setUint32(40, 0, true);
    bytes.set(
      [
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa,
        0x00, 0x38, 0x9b, 0x71,
      ],
      44,
    );
  }
  const dataOffset = extensible ? 60 : 36;
  writeAscii(bytes, dataOffset, "data");
  view.setUint32(dataOffset + 4, dataBytes, true);
  for (let frame = 0; frame < FRAMES; frame += 1) {
    const [left, right] = PAIRS[frame % PAIRS.length];
    view.setInt16(headerBytes + frame * 4, left, true);
    view.setInt16(headerBytes + frame * 4 + 2, right, true);
  }
  return new Blob([buffer], { type: "audio/wav" });
}

const project = {
  id: "p",
  name: "P",
  schema_version: 1,
  settings: {
    frame_rate: { num: 30, den: 1 },
    width: 320,
    height: 180,
    sample_rate: RATE,
  },
  sources: [{ id: "a", kind: "audio", locator: "stereo.wav" }],
  timeline: { tracks: [] },
};

const audioDescriptor = {
  id: "alpha2.test.audio",
  version: 1,
  input: {
    media: "audio",
    from: ["source"],
    format: "f32",
    block_frames: 1_024,
  },
  params_schema: { type: "object" },
  outputs: [
    {
      name: "count",
      kind: "scalars",
      channels: ["n"],
      interpolation: "hold",
    },
  ],
};

async function readMonoSamples(wasm, blob, { end = 5_120, stream } = {}) {
  const delivered = [];
  await runExtractor(
    {
      binding: wasm,
      audioBinding: wasm,
      project,
      media: { a: blob },
      request: {
        extractor: audioDescriptor.id,
        version: 1,
        input: {
          from: "source",
          source_id: "a",
          range: { start: 0, end },
          ...(stream === undefined ? {} : { stream }),
        },
        outputs: { count: "blocks" },
      },
    },
    {
      describe: () => audioDescriptor,
      audio(block, out) {
        assert.equal(block.channels, 1);
        delivered.push(new Float32Array(block.samples));
        out.sample("count", block.start, [block.frames]);
      },
    },
  );
  const total = delivered.reduce((sum, block) => sum + block.length, 0);
  const merged = new Float32Array(total);
  let at = 0;
  for (const block of delivered) {
    merged.set(block, at);
    at += block.length;
  }
  return merged;
}

test("mono source extraction folds stereo WAV without declared speakers using default layout", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);

  for (const options of [{ extensible: false }, { extensible: true }]) {
    const samples = await readMonoSamples(wasm, buildStereoWav(options));
    assert.equal(samples.length, FRAMES);
    for (let frame = 0; frame < FRAMES; frame += 1) {
      assert.equal(
        samples[frame],
        EXPECTED_FOLD[frame % EXPECTED_FOLD.length],
        `extensible=${options.extensible} frame=${frame}`,
      );
    }
  }
});

const corpusBlob = (name) =>
  new Blob([readFileSync(join(root, "tests/corpus", name))]);

function hertz(samples) {
  let changes = 0;
  let last = 0;
  for (const sample of samples) {
    if (sample === 0) continue;
    if (last !== 0 && sample > 0 !== last > 0) changes += 1;
    last = sample;
  }
  return Math.round((changes * RATE) / samples.length / 20) * 10;
}

test("an extraction without a stream reads the default one", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);

  const second = corpusBlob("audio-default-second.mov");
  const both = corpusBlob("audio-two-defaults.mov");
  const heard = async (blob, stream) =>
    hertz(await readMonoSamples(wasm, blob, { end: 60_000, stream }));
  assert.equal(await heard(second), 880);
  assert.equal(await heard(both), 440);
  assert.equal(await heard(second, 0), 440);
  assert.equal(await heard(both, 1), 880);
});

test("every host names the same default tracks", async () => {
  const table = JSON.parse(
    readFileSync(join(root, "tests/cases/media-evidence-corpus.json"), "utf8"),
  );
  for (const { file, video, audio } of table.default_tracks) {
    const input = new Input({
      source: new BlobSource(corpusBlob(file)),
      formats: ALL_FORMATS,
    });
    const at = (tracks, track) =>
      track === null ? null : tracks.indexOf(track);
    assert.deepEqual(
      {
        video: at(await input.getVideoTracks(), await defaultVideoTrack(input)),
        audio: at(await input.getAudioTracks(), await defaultAudioTrack(input)),
      },
      { video, audio },
      file,
    );
    input.dispose();
  }
});

test("ExtractSession.supplyAudio resolves all-UNK speakers and rejects invalid speaker lists", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);

  const request = {
    extractor: audioDescriptor.id,
    version: 1,
    input: {
      from: "source",
      source_id: "a",
      range: { start: 0, end: 2_560 },
    },
    outputs: { count: "blocks" },
  };
  const openNeed = () => {
    const session = new wasm.ExtractSession(
      JSON.stringify(project),
      JSON.stringify(audioDescriptor),
      JSON.stringify(request),
    );
    const pass = JSON.parse(session.next());
    assert.equal(pass.step, "pass");
    const step = JSON.parse(session.next());
    assert.equal(step.step, "need");
    assert.equal(step.need.need, "source_audio");
    return { session, frames: step.need.frames };
  };

  {
    const { session, frames } = openNeed();
    const samples = new Float32Array(frames * 2);
    samples.fill(0.5, 0, frames);
    samples.fill(-0.25, frames, frames * 2);
    session.supplyAudio(2, samples, JSON.stringify(["UNK", "UNK"]));
    const delivered = JSON.parse(session.next());
    assert.equal(delivered.step, "audio");
    assert.equal(delivered.channels, 1);
    const mono = session.audioSamples();
    assert.equal(mono.length, frames);
    assert.equal(mono[0], 0.125);
    assert.equal(mono[frames - 1], 0.125);
    session.free();
  }

  for (const [speakers, pattern] of [
    [[], /speakers do not match/],
    [["FL"], /speakers do not match/],
    [["FL", "FR", "FC"], /speakers do not match/],
    [["FL", "NOPE"], /unknown speaker/],
  ]) {
    const { session, frames } = openNeed();
    const samples = new Float32Array(frames * 2);
    assert.throws(
      () => session.supplyAudio(2, samples, JSON.stringify(speakers)),
      (error) => error.code === "INVALID_INPUT" && pattern.test(error.message),
    );
    session.free();
  }
});

test("packaged wasm matches native surface conformance for plain stereo WAV mono source audio", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);

  const table = JSON.parse(
    readFileSync(join(root, "tests/cases/surface-conformance.json"), "utf8"),
  );
  const fixture = table.extract.find(
    (entry) => entry.name === "digest-source-audio-stereo-pcm",
  );
  const media = Object.fromEntries(
    Object.entries(fixture.assets).map(([id, path]) => [
      id,
      new Blob([readFileSync(join(root, path))]),
    ]),
  );
  const result = await runExtractor(
    {
      binding: wasm,
      audioBinding: wasm,
      project: table.projects[fixture.project],
      media,
      request: fixture.request,
    },
    {
      describe: () => fixture.extractor.client,
      audio(block, out) {
        const bytes = new Uint8Array(
          block.samples.buffer,
          block.samples.byteOffset,
          block.samples.byteLength,
        );
        out.sample("digest", block.start, digestValues(bytes));
      },
    },
  );
  assert.equal(await dataHash(result.dataSets), fixture.sha256);
});

async function abortedRun(wasm, { abortIn, reason, processor = false }) {
  const controller = new AbortController();
  const blob = buildStereoWav();
  const slice = blob.slice.bind(blob);
  let armed = false;
  blob.slice = (...range) => {
    if (abortIn === "decode" && armed) controller.abort(reason);
    return slice(...range);
  };
  const run = {
    begin() {
      armed = true;
      if (abortIn !== "begin") return undefined;
      setImmediate(() => controller.abort(reason));
      return new Promise(() => {});
    },
    audio() {
      if (abortIn === "step") controller.abort(reason);
    },
  };
  const input = {
    from: "source",
    source_id: "a",
    range: { start: 0, end: 5_120 },
  };
  const request = {
    binding: wasm,
    audioBinding: wasm,
    project,
    media: { a: blob },
    signal: controller.signal,
  };
  const outcome = processor
    ? runProcessor(
        { ...request, request: { input } },
        {
          ...run,
          describe: () => ({
            ...audioDescriptor,
            outputs: [
              { name: "o", kind: "audio", format: "f32", channels: "source" },
            ],
          }),
        },
      )
    : runExtractor(
        {
          ...request,
          request: {
            extractor: audioDescriptor.id,
            version: 1,
            input,
            outputs: { count: "d" },
          },
        },
        { ...run, describe: () => audioDescriptor },
      );
  return outcome.then(
    () => "resolved",
    (error) => `${error.name} ${error.code}: ${error.message}`,
  );
}

test("an abort ends a run with ABORTED wherever it lands", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  assert.equal(await abortedRun(wasm, {}), "resolved");
  for (const [processor, message] of [
    [false, "Error ABORTED: the extraction was cancelled"],
    [true, "Error ABORTED: the processor run was cancelled"],
  ])
    for (const abortIn of ["begin", "decode", "step"])
      for (const reason of [undefined, new Error("closed")])
        assert.equal(
          await abortedRun(wasm, { abortIn, reason, processor }),
          message,
          abortIn,
        );
});
