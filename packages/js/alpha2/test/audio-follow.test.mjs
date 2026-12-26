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

const engineTest = (name, body) =>
  test(name, async (t) => {
    const wasm = await packagedEngineOrNull();
    if (wasm === null)
      return t.skip(
        recordSkip({
          suite: suiteOf(import.meta.url),
          test: t.name,
          capability: "wasm",
          reason: "the packaged wasm is not built",
        }),
      );
    return body(wasm.WebEffectRegistry.createCpu(undefined));
  });

const RATE = 48_000;
const SECOND = 120_000;
const FRAMES = 1024;
const NEXT = 4 * RATE - ((4 * RATE) % FRAMES);
const constant = (value) => ({ mode: "constant", value });
const reverb = {
  type: "reverb",
  room_size: 0.9,
  damping: 0.2,
  mix: constant(0.5),
};
const compressor = {
  type: "compressor",
  threshold_db: constant(-18),
  ratio: constant(4),
  attack_ms: 50,
  release_ms: 100,
  lookahead_ms: 10,
};

function projectWith({
  seconds = 8,
  gain = 1,
  effects = [reverb, compressor],
  limiter = { threshold: 0.9, release_ms: 50 },
  locator = "fixture://tone",
  buses = [],
} = {}) {
  return JSON.stringify({
    schema_version: 1,
    id: "follow",
    name: "Follow",
    settings: {
      width: 16,
      height: 16,
      frame_rate: { num: 30, den: 1 },
      sample_rate: RATE,
    },
    sources: [{ id: "tone", kind: "audio", locator }],
    timeline: {
      tracks: [
        {
          id: "track",
          name: "Track",
          kind: "audio",
          clips: [
            {
              id: "clip",
              source_id: "tone",
              timeline_range: { start: 0, end: seconds * SECOND },
              source_range: { start: 0, end: seconds * SECOND },
            },
          ],
          audio: { gain: constant(gain), effects },
        },
      ],
    },
    audio: { limiter, ...(buses.length > 0 ? { buses } : {}) },
  });
}

function upload(engine) {
  const frames = 10 * RATE;
  const samples = new Float32Array(2 * frames);
  for (let frame = 0; frame < frames; frame += 1) {
    const value = 0.4 * Math.sin((2 * Math.PI * 440 * frame) / RATE);
    samples[frame] = value;
    samples[frames + frame] = value;
  }
  engine.uploadAudioBlock("tone", 0n, RATE, 2, samples, true);
}

function playTo(engine, end) {
  let last;
  for (let start = 0; start < end; start += FRAMES)
    last = engine.renderAudio(BigInt(start), FRAMES, true);
  return last;
}

const needsAt = (engine, start) =>
  JSON.parse(engine.audioNeeds(BigInt(start), FRAMES)).map((need) => ({
    start: (Number(need.startTicks) / SECOND) * RATE,
    end: (Number(need.endTicks) / SECOND) * RATE,
  }));

const peak = (samples) =>
  samples.reduce((most, sample) => Math.max(most, Math.abs(sample)), 0);

function playing(engine, project = projectWith()) {
  engine.setAudioContinuity("continue-small-gaps");
  engine.loadProject(project);
  upload(engine);
  return playTo(engine, NEXT);
}

function assertPlaysOn(needs) {
  assert.equal(needs.length, 1);
  assert.ok(
    needs[0].start >= NEXT - 16 && needs[0].end <= NEXT + 2 * FRAMES,
    `reads ${needs[0].start}..${needs[0].end} for ${NEXT}`,
  );
}

function assertReplays(needs) {
  assert.ok(
    needs[0].start < NEXT - RATE / 2,
    `reads from ${needs[0].start} for ${NEXT}`,
  );
}

engineTest(
  "a live preview's mix plays on across a load that keeps the audio graph",
  (engine) => {
    const before = peak(playing(engine));
    engine.loadProject(projectWith({ seconds: 6, gain: 0.25 }));
    assertPlaysOn(needsAt(engine, NEXT));
    const after = peak(engine.renderAudio(BigInt(NEXT), FRAMES, true));
    assert.deepEqual(JSON.parse(engine.audioMissingSources()), []);
    assert.ok(
      before > 0.01 && Math.abs(after / before - 0.25) < 0.05,
      `the new fader value is heard: ${before} then ${after}`,
    );
  },
);

engineTest("a followed load keeps the reverb's tail", (engine) => {
  playing(engine);
  engine.loadProject(projectWith({ seconds: (NEXT - FRAMES) / RATE }));
  assert.deepEqual(needsAt(engine, NEXT), []);
  const tail = engine.renderAudio(BigInt(NEXT), FRAMES, true);
  assert.ok(peak(tail) > 0.001, `peak ${peak(tail)}`);
});

engineTest("a load that changes the audio graph replays", (engine) => {
  const delay = {
    type: "delay",
    time_ms: 20,
    feedback: constant(0.2),
    mix: constant(0.2),
  };
  for (const changed of [
    projectWith({ effects: [reverb, compressor, delay] }),
    projectWith({ buses: [{ id: "room" }] }),
  ]) {
    playing(engine);
    engine.loadProject(changed);
    assertReplays(needsAt(engine, NEXT));
  }
});

engineTest(
  "a relinked source is read again from the next block on",
  (engine) => {
    playing(engine);
    assert.notDeepEqual(JSON.parse(engine.audioRetainedWindows("tone")), []);
    engine.loadProject(projectWith({ locator: "fixture://other" }));
    assert.deepEqual(JSON.parse(engine.audioRetainedWindows("tone")), []);
    assertPlaysOn(needsAt(engine, NEXT));
    engine.renderAudio(BigInt(NEXT), FRAMES, true);
    assert.deepEqual(JSON.parse(engine.audioMissingSources()), ["tone"]);
  },
);

engineTest(
  "a load during an export ends it and builds a fresh mix",
  (engine) => {
    playing(engine);
    engine.beginExport(0n, BigInt(SECOND), 30, 1, "h264");
    playTo(engine, NEXT);
    engine.loadProject(projectWith({ locator: "fixture://other" }));
    assert.throws(() => engine.beginExportFrame(), /no export is running/);
    assertReplays(needsAt(engine, NEXT));
    playTo(engine, 2 * FRAMES);
    assert.ok(
      JSON.parse(engine.audioNeeds(BigInt(2 * FRAMES + 1), FRAMES))[0]
        .startTicks !== "0",
      "small gaps continue and a missing source holds nothing back",
    );
  },
);

engineTest("an exact mix starts fresh on every load", (engine) => {
  const edited = projectWith({ seconds: 6, gain: 0.25 });
  engine.loadProject(projectWith());
  upload(engine);
  playTo(engine, NEXT);
  engine.loadProject(edited);
  assertReplays(needsAt(engine, NEXT));
  const reloaded = engine.renderAudio(BigInt(NEXT), FRAMES, true);
  engine.resetAudio();
  playTo(engine, 2 * FRAMES);
  engine.loadProject(edited);
  assert.deepEqual(
    engine.renderAudio(BigInt(NEXT), FRAMES, true),
    reloaded,
    "nothing of what played before is heard",
  );
});

engineTest("taps and levels stay on across a followed load", (engine) => {
  engine.setAudioLevels(true);
  engine.setAudioContinuity("continue-small-gaps");
  engine.loadProject(projectWith());
  upload(engine);
  engine.setAudioTaps(
    JSON.stringify([{ node: { track: "track" }, tap: "pre_fader" }]),
  );
  playTo(engine, NEXT);
  engine.loadProject(projectWith({ seconds: 6, gain: 0.25 }));
  assertPlaysOn(needsAt(engine, NEXT));
  engine.renderAudio(BigInt(NEXT), FRAMES, true);
  const tap = engine.audioTapChannel(0, 0);
  assert.equal(tap.length, FRAMES);
  assert.ok(peak(tap) > 0.001);
  assert.deepEqual(
    JSON.parse(engine.audioLevels()).map(({ node }) => node),
    [{ track: "track" }, null],
  );
});

engineTest("a load drops loudness metering and normalization", (engine) => {
  for (const [configure, report] of [
    [() => engine.setLoudnessMetering(true), () => engine.loudnessReport()],
    [
      () => engine.setOutputLoudnessMetering(true),
      () => engine.outputLoudnessReport(),
    ],
    [() => engine.setNormalizationGainDb(-6), () => "null"],
  ]) {
    playing(engine);
    configure();
    engine.loadProject(projectWith({ gain: 0.5 }));
    assert.equal(report(), "null");
    assertReplays(needsAt(engine, NEXT));
    playTo(engine, NEXT);
    engine.loadProject(projectWith());
    assertPlaysOn(needsAt(engine, NEXT));
  }
});
