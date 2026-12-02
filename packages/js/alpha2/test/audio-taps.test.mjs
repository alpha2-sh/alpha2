import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");

async function packagedEngineOrNull() {
  if (!existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"))) return null;
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const RATE = 48000;
const SECOND = 120_000;
const FRAMES = 1024;
const constant = (value) => ({ mode: "constant", value });

const clip = (id, source) => ({
  id,
  source_id: source,
  timeline_range: { start: 0, end: SECOND },
  source_range: { start: 0, end: SECOND },
});

const project = {
  schema_version: 1,
  id: "taps",
  name: "Taps",
  settings: {
    width: 16,
    height: 16,
    frame_rate: { num: 30, den: 1 },
    sample_rate: RATE,
  },
  sources: [
    { id: "voice", kind: "audio", locator: "fixture://voice" },
    { id: "music", kind: "audio", locator: "fixture://music" },
  ],
  timeline: {
    tracks: [
      {
        id: "voice",
        name: "Voice",
        kind: "audio",
        clips: [clip("line", "voice")],
        audio: { output: "dialogue", gain: constant(0.5) },
      },
      {
        id: "music",
        name: "Music",
        kind: "audio",
        clips: [clip("bed", "music")],
        audio: { muted: true },
      },
    ],
  },
  audio: { limiter: null, buses: [{ id: "dialogue", gain: constant(0.5) }] },
};

function engineWith(wasm) {
  const engine = wasm.WebEffectRegistry.createCpu(undefined);
  engine.loadProject(JSON.stringify(project));
  const ramp = Float32Array.from(
    { length: RATE * 2 },
    (_, index) => ((index % RATE) % 200) / 400 - 0.25,
  );
  engine.uploadAudioBlock("voice", 0n, RATE, 2, ramp, true);
  engine.uploadAudioBlock("music", 0n, RATE, 2, ramp, true);
  return engine;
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

test("the packaged engine hands out taps in line with the mix", async (t) => {
  const wasm = await packagedEngineOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  const engine = engineWith(wasm);
  const untapped = engine.renderAudio(0n, FRAMES, true);
  assert.equal(engine.audioTapChannel(0, 0).length, 0, "no tap yet");

  engine.setAudioTaps(
    JSON.stringify([
      { node: { bus: "dialogue" } },
      { node: { track: "voice" }, tap: "pre_fader" },
      { node: { track: "voice" }, tap: "post_fader" },
      { node: { track: "music" } },
    ]),
  );
  const mix = engine.renderAudio(0n, FRAMES, true);
  assert.deepEqual(mix, untapped, "taps do not change the mix");
  const left = mix.subarray(0, FRAMES);
  const tap = (index) => engine.audioTapChannel(index, 0);
  assert.equal(tap(0).length, FRAMES);
  assert.deepEqual(tap(0), left, "the only bus on the master is the mix");
  assert.ok(left.some((sample) => sample !== 0));
  assert.deepEqual(
    tap(2),
    tap(1).map((sample) => Math.fround(sample * 0.5)),
    "the fader lies between the two taps of the track",
  );
  assert.ok(
    tap(3).every((sample) => sample === 0),
    "a muted track taps silence",
  );
  assert.equal(engine.audioTapChannel(4, 0).length, 0);
  assert.equal(engine.audioTapChannel(0, 2).length, 0);

  engine.renderAudio(BigInt(FRAMES), 100, true);
  assert.equal(tap(0).length, 100, "a tap is as long as the last block");

  for (const refused of [
    '[{"node":{"track":"absent"}}]',
    '[{"node":{"bus":"voice"}}]',
    '[{"node":{"track":"voice"},"tap":"sideways"}]',
    '{"node":{"track":"voice"}}',
    JSON.stringify(
      Array.from({ length: 33 }, () => ({ node: { track: "voice" } })),
    ),
  ])
    assert.throws(
      () => engine.setAudioTaps(refused),
      (error) => error.code === "INVALID_INPUT" && error.fatal === false,
      refused.slice(0, 40),
    );
  engine.renderAudio(0n, FRAMES, true);
  assert.deepEqual(tap(0), left, "a refusal keeps the taps");
  engine.free();
});

test("the packaged engine measures the levels of every mixed node", async (t) => {
  const wasm = await packagedEngineOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  const engine = engineWith(wasm);
  assert.deepEqual(JSON.parse(engine.audioLevels()), []);
  engine.setAudioLevels(true);
  assert.deepEqual(JSON.parse(engine.audioLevels()), [], "before a block");
  const start = 4800;
  const mix = engine.renderAudio(BigInt(start), FRAMES, true);
  const levels = JSON.parse(engine.audioLevels());
  assert.deepEqual(
    levels.map((entry) => entry.node),
    [{ track: "voice" }, { bus: "dialogue" }, null],
    "the muted track is not mixed",
  );
  for (const entry of levels) {
    assert.equal(entry.startSample, start);
    assert.equal(entry.frames, FRAMES);
  }
  const peakAndRmsInSixteenLanesJoinedInPairs = (plane) => {
    let peak = 0;
    const sums = new Float32Array(16);
    plane.forEach((sample, index) => {
      peak = Math.max(peak, Math.abs(sample));
      sums[index % 16] += Math.fround(sample * sample);
    });
    for (const width of [8, 4, 2, 1])
      for (let lane = 0; lane < width; lane += 1)
        sums[lane] = sums[2 * lane] + sums[2 * lane + 1];
    return [peak, Math.fround(Math.sqrt(Math.fround(sums[0] / FRAMES)))];
  };
  const master = levels.at(-1);
  for (const channel of [0, 1]) {
    const [peak, rms] = peakAndRmsInSixteenLanesJoinedInPairs(
      mix.subarray(channel * FRAMES, (channel + 1) * FRAMES),
    );
    assert.equal(Math.fround(master.peak[channel]), peak);
    assert.equal(Math.fround(master.rms[channel]), rms);
  }
  assert.ok(master.peak[0] > 0);
  assert.equal(
    Math.fround(levels[0].peak[0]),
    Math.fround(Math.fround(master.peak[0]) * 2),
  );

  engine.setAudioLevels(false);
  engine.renderAudio(BigInt(start + FRAMES), FRAMES, true);
  assert.deepEqual(JSON.parse(engine.audioLevels()), []);
  engine.free();
});

test("taps and levels stay through a project load that keeps their nodes", async (t) => {
  const wasm = await packagedEngineOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  const engine = engineWith(wasm);
  engine.setAudioLevels(true);
  engine.setAudioTaps(JSON.stringify([{ node: { bus: "dialogue" } }]));
  engine.loadProject(JSON.stringify({ ...project, name: "Renamed" }));
  engine.renderAudio(0n, FRAMES, true);
  assert.equal(engine.audioTapChannel(0, 0).length, FRAMES);
  assert.equal(JSON.parse(engine.audioLevels()).length, 3);

  engine.loadProject(
    JSON.stringify({
      ...project,
      audio: { limiter: null },
      timeline: {
        tracks: project.timeline.tracks.map((track) => ({
          ...track,
          audio: {},
        })),
      },
    }),
  );
  engine.renderAudio(0n, FRAMES, true);
  assert.equal(
    engine.audioTapChannel(0, 0).length,
    0,
    "a project without the tapped bus has no taps",
  );
  assert.equal(JSON.parse(engine.audioLevels()).length, 3);
  engine.free();
});
