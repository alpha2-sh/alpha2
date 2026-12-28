import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import {
  finishExportLoudness,
  measureLoudness,
  normalizeExportLoudness,
  planLoudnessNormalization,
  validateLoudnessTarget,
} from "../dist/loudness.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");

// Null before `npm run build`; a skip that ALPHA2_REQUIRE=wasm turns into a failure.
async function loadBinding() {
  if (!existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"))) return null;
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}
const binding = await loadBinding();
const needsWasm =
  binding === null &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

/** Gives up after a thousand empty blocks so a loop that never advances fails, not hangs. */
function fakeBinding() {
  const pushed = [];
  return {
    pushed,
    LoudnessMeter: class {
      #channels;
      #frames = 0;
      #empty = 0;
      constructor(_rate, channels) {
        this.#channels = channels;
      }
      push(planar) {
        if (planar.length % this.#channels !== 0)
          throw new Error(
            "a planar block holds the same number of samples per channel",
          );
        if (planar.length === 0 && ++this.#empty > 1000)
          throw new Error("the measurement never advanced");
        pushed.push(planar.length / this.#channels);
        this.#frames += planar.length / this.#channels;
      }
      report() {
        return JSON.stringify({ frames: this.#frames, integratedLufs: null });
      }
    },
    planLoudnessNormalization: () => "null",
  };
}

test("a block size that is not a positive integer is refused before anything is measured", () => {
  const planes = [new Float32Array(10), new Float32Array(10)];
  for (const blockFrames of [
    0,
    Number.NaN,
    2.5,
    -5,
    Number.POSITIVE_INFINITY,
  ]) {
    const binding = fakeBinding();
    assert.throws(
      () => measureLoudness(binding, planes, 48_000, blockFrames),
      (error) =>
        error instanceof RangeError &&
        /loudness blockFrames must be a positive integer/.test(error.message),
      `blockFrames ${blockFrames}`,
    );
    assert.deepEqual(binding.pushed, []);
  }
  const binding = fakeBinding();
  assert.equal(measureLoudness(binding, planes, 48_000, 3).frames, 10);
  assert.deepEqual(binding.pushed, [3, 3, 3, 1]);
});

test("a report that is not an object is refused instead of planned as silence", () => {
  const planned = [];
  const recording = {
    ...fakeBinding(),
    planLoudnessNormalization: (json) => {
      planned.push(json);
      return "null";
    },
  };
  const parsed = { frames: 48_000, integratedLufs: -20 };
  for (const report of [JSON.stringify(parsed), null, "null"]) {
    assert.throws(
      () => planLoudnessNormalization(recording, report, -14),
      (error) =>
        error instanceof TypeError && /JSON\.parse/.test(error.message),
      String(report),
    );
  }
  assert.deepEqual(planned, []);
  planLoudnessNormalization(recording, parsed, -14);
  assert.deepEqual(planned, [JSON.stringify(parsed)]);
});

test(
  "the binding refuses a report that is not an object with its frames",
  { skip: needsWasm },
  () => {
    const tone = Float32Array.from(
      { length: 48_000 * 2 },
      (_, index) => 0.1 * Math.sin((2 * Math.PI * 1_000 * index) / 48_000),
    );
    const reportJson = JSON.stringify(
      measureLoudness(binding, [tone, tone], 48_000),
    );
    assert.notEqual(
      JSON.parse(binding.planLoudnessNormalization(reportJson, -14, -1)),
      null,
    );
    for (const json of [
      JSON.stringify(reportJson),
      "null",
      "[]",
      JSON.stringify({ integratedLufs: -20 }),
    ]) {
      assert.throws(
        () => binding.planLoudnessNormalization(json, -14, -1),
        /loudness report/,
        json,
      );
    }
  },
);

test(
  "a plan keeps the mix under the master limiter its report states",
  { skip: needsWasm },
  () => {
    // Would peak at -16 dBFS, over the -20 dBFS limiter.
    const tone = Float32Array.from(
      { length: 48_000 * 4 },
      (_, index) =>
        10 ** (-30 / 20) * Math.sin((2 * Math.PI * 1_000 * index) / 48_000),
    );
    const report = measureLoudness(binding, [tone, tone], 48_000);
    const free = planLoudnessNormalization(binding, report, -16);
    assert.equal(free.peakLimited, false);
    assert.equal(free.limiterLimited, false);
    assert.deepEqual(
      planLoudnessNormalization(
        binding,
        { ...report, limiterThreshold: null },
        -16,
      ),
      free,
    );
    const limited = planLoudnessNormalization(
      binding,
      { ...report, limiterThreshold: 0.1 },
      -16,
    );
    assert.equal(limited.peakLimited, true);
    assert.equal(limited.limiterLimited, true);
    assert.ok(report.samplePeakDbfs + limited.gainDb < -20, limited.gainDb);
    assert.ok(
      Math.abs(limited.integratedLufs + 20) < 0.1,
      limited.integratedLufs,
    );
    for (const limiterThreshold of [0, -1, "0.1"]) {
      assert.throws(
        () =>
          planLoudnessNormalization(
            binding,
            { ...report, limiterThreshold },
            -16,
          ),
        /limiterThreshold/,
        String(limiterThreshold),
      );
    }
  },
);

test(
  "a plan refuses a target or ceiling that is not a finite number",
  { skip: needsWasm },
  () => {
    const tone = Float32Array.from(
      { length: 48_000 },
      (_, index) => 0.1 * Math.sin((2 * Math.PI * 1_000 * index) / 48_000),
    );
    const report = measureLoudness(binding, [tone, tone], 48_000);
    for (const [target, ceiling] of [
      [Number.NaN, -1],
      [-14, Number.POSITIVE_INFINITY],
    ]) {
      assert.throws(
        () => planLoudnessNormalization(binding, report, target, ceiling),
        /finite/,
      );
    }
  },
);

test("a loudness target is checked as every host checks it", () => {
  assert.deepEqual(validateLoudnessTarget({ targetLufs: -60 }), {
    targetLufs: -60,
    truePeakCeilingDbtp: -1,
  });
  assert.deepEqual(
    validateLoudnessTarget({ targetLufs: 0, truePeakCeilingDbtp: -20 }),
    { targetLufs: 0, truePeakCeilingDbtp: -20 },
  );
  for (const [target, message] of [
    [{ targetLufs: -61 }, /targetLufs must be within -60\.\.=0/],
    [{ targetLufs: 1 }, /targetLufs must be within -60\.\.=0/],
    [
      { targetLufs: -14, truePeakCeilingDbtp: 1 },
      /truePeakCeilingDbtp must be within -20\.\.=0/,
    ],
    [{ targetLufs: Number.NaN }, /targetLufs must be within/],
    [{ targetLufs: Number.POSITIVE_INFINITY }, /targetLufs must be within/],
    [{ targetLufs: "-14" }, /loudness\.targetLufs must be a number/],
    [{}, /loudness\.targetLufs is required/],
    [{ targetLufs: -14, gain: 1 }, /unknown key "gain"/],
    [-14, /loudness must be an object/],
    [null, /loudness must be an object/],
    [[-14], /loudness must be an object/],
  ])
    assert.throws(() => validateLoudnessTarget(target), message);
});

function exportEngine({ report, output }) {
  const calls = [];
  return {
    calls,
    engine: {
      audioMaxBlock: 4_096,
      setLoudnessMetering: (enabled) => calls.push(["metering", enabled]),
      loudnessReport: () => {
        calls.push(["report"]);
        return JSON.stringify(report);
      },
      resetAudio: () => calls.push(["reset"]),
      setNormalizationGainDb: (gainDb) => calls.push(["gain", gainDb]),
      setOutputLoudnessMetering: (enabled) =>
        calls.push(["output metering", enabled]),
      outputLoudnessReport: () => {
        calls.push(["output report"]);
        return JSON.stringify(output);
      },
    },
  };
}

const fullReport = (integratedLufs) => ({
  integratedLufs,
  loudnessRangeLu: 2,
  truePeakDbtp: -6,
  samplePeakDbfs: -6.5,
  momentaryMaxLufs: integratedLufs + 1,
  shortTermMaxLufs: integratedLufs + 0.5,
  frames: 10_000,
});

const planningBinding = (plan) => ({
  LoudnessMeter: class {},
  planLoudnessNormalization: (reportJson, targetLufs, ceilingDbtp) =>
    JSON.stringify(plan(JSON.parse(reportJson), targetLufs, ceilingDbtp)),
});

test("a normalized export meters every block, then resets, applies the gain and meters the output", async () => {
  const { engine, calls } = exportEngine({
    report: { ...fullReport(-24), limiterThreshold: 0.9 },
    output: fullReport(-14.1),
  });
  const planned = [];
  const binding = planningBinding((report, targetLufs, ceilingDbtp) => {
    planned.push({ report, targetLufs, ceilingDbtp });
    return { gainDb: 10, expectedLufs: -14, limitedBy: "target" };
  });
  const loudness = await normalizeExportLoudness(
    binding,
    engine,
    { startSample: 100, frames: 10_000 },
    { targetLufs: -14, truePeakCeilingDbtp: -2 },
    async (startSample, frames) => {
      calls.push(["block", startSample, frames]);
    },
  );
  assert.deepEqual(calls, [
    ["metering", true],
    ["block", 100, 4_096],
    ["block", 4_196, 4_096],
    ["block", 8_292, 1_808],
    ["report"],
    ["metering", false],
    ["reset"],
    ["gain", 10],
    ["output metering", true],
  ]);
  assert.equal(planned.length, 1);
  assert.equal(planned[0].targetLufs, -14);
  assert.equal(planned[0].ceilingDbtp, -2);
  const summary = {
    loudnessRangeLu: 2,
    truePeakDbtp: -6,
    samplePeakDbfs: -6.5,
  };
  assert.deepEqual(loudness, {
    targetLufs: -14,
    truePeakCeilingDbtp: -2,
    limiterThreshold: 0.9,
    measured: { integratedLufs: -24, ...summary },
    applied: { gainDb: 10, expectedLufs: -14, limitedBy: "target" },
    output: null,
  });
  calls.length = 0;
  const finished = finishExportLoudness(engine, loudness);
  assert.deepEqual(calls, [
    ["output report"],
    ["output metering", false],
    ["gain", 0],
  ]);
  assert.deepEqual(finished, {
    ...loudness,
    output: { integratedLufs: -14.1, ...summary },
  });
});

test("a silent mix is normalized with no gain and its plan is null", async () => {
  const { engine, calls } = exportEngine({
    report: { ...fullReport(null), limiterThreshold: null },
    output: fullReport(null),
  });
  const loudness = await normalizeExportLoudness(
    planningBinding(() => null),
    engine,
    { startSample: 0, frames: 10 },
    { targetLufs: -14, truePeakCeilingDbtp: -1 },
    async () => {},
  );
  assert.equal(loudness.applied, null);
  assert.equal(loudness.limiterThreshold, null);
  assert.equal(
    calls.some(([name]) => name === "gain"),
    false,
  );
});

test("a block that cannot be supplied stops metering and fails the normalization", async () => {
  const { engine, calls } = exportEngine({
    report: fullReport(-20),
    output: fullReport(-20),
  });
  await assert.rejects(
    normalizeExportLoudness(
      planningBinding(() => null),
      engine,
      { startSample: 0, frames: 10_000 },
      { targetLufs: -14, truePeakCeilingDbtp: -1 },
      async (startSample) => {
        if (startSample > 0)
          throw new Error("export is missing audio for voice");
      },
    ),
    /missing audio for voice/,
  );
  assert.deepEqual(calls, [
    ["metering", true],
    ["metering", false],
  ]);
});

function quietEngine() {
  const rate = 48_000;
  const seconds = 3;
  const range = { start: 0, end: seconds * 120_000 };
  const engine = binding.WebEffectRegistry.createCpu(undefined);
  engine.setAudioContinuity("continue-small-gaps");
  engine.loadProject(
    JSON.stringify({
      schema_version: 1,
      id: "quiet",
      name: "Quiet",
      settings: {
        width: 16,
        height: 16,
        frame_rate: { num: 30, den: 1 },
        sample_rate: rate,
      },
      sources: [{ id: "tone", kind: "audio", locator: "fixture://tone" }],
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
                timeline_range: range,
                source_range: range,
              },
            ],
          },
        ],
      },
    }),
  );
  const frames = seconds * rate;
  const samples = Float32Array.from(
    { length: 2 * frames },
    (_, index) =>
      0.01 * Math.sin((2 * Math.PI * 440 * (index % frames)) / rate),
  );
  engine.uploadAudioBlock("tone", 0n, rate, 2, samples, true);
  return { engine, ticks: BigInt(range.end) };
}

function mixedPeak(engine) {
  let peak = 0;
  for (let start = 0; start < 96_000; start += 4_096)
    for (const sample of engine.renderAudio(BigInt(start), 4_096, true))
      peak = Math.max(peak, Math.abs(sample));
  return peak;
}

for (const outcome of ["finished", "failed"])
  test(
    `a ${outcome} normalized export leaves the engine's mix as it was`,
    { skip: needsWasm },
    async () => {
      const { engine, ticks } = quietEngine();
      const preview = mixedPeak(engine);
      engine.beginExport(0n, ticks, 30, 1, "h264");
      const { audioWindow } = JSON.parse(engine.exportProgress());
      const measured = [];
      const loudness = await normalizeExportLoudness(
        binding,
        engine,
        {
          startSample: Number(audioWindow.startSample),
          frames: audioWindow.frames,
        },
        validateLoudnessTarget({ targetLufs: -20 }),
        async (start, frames) => {
          engine.renderAudio(BigInt(start), frames, true);
        },
        undefined,
        (samples, total) => measured.push([samples, total]),
      );
      assert.deepEqual(measured.at(-1), [
        audioWindow.frames,
        audioWindow.frames,
      ]);
      assert.ok(mixedPeak(engine) > 3 * preview, "the target is applied");
      if (outcome === "finished") finishExportLoudness(engine, loudness);
      engine.endExport();
      const after = mixedPeak(engine);
      assert.ok(Math.abs(after - preview) < 1e-4, `${after} from ${preview}`);
    },
  );
