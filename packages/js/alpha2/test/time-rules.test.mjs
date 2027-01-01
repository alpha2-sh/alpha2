// Shared corpus with `crates/engine/tests/time_rules.rs`.
import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { Alpha2Exporter } from "../dist/exporter.js";
import { samplesToTicks, secondsToTicks } from "../dist/project.js";
import {
  cubicBezierAt,
  curveValueAt,
  pointsAt,
  stepsAt,
  timeHandlesValid,
  timingCurveBetween,
  valueCurveAt,
} from "../dist/curve-kernel.js";
import {
  audioFrameGrid,
  placeOnAudioFrameGrid,
  presentationSlackTicks,
  roundingQuantum,
} from "../dist/media.js";
import {
  PLACED_SLACK_TICKS,
  lastEndOnPictureGrid,
  pictureGrid,
  storedUntilOnPictureGrid,
  placeOnPictureGrid,
} from "../dist/picture-grid.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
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

const corpus = JSON.parse(
  await readFile(
    new URL("../../../../tests/golden/time-rules-corpus.json", import.meta.url),
    "utf8",
  ),
);

const backend = {
  begin: async () => ({
    kind: "waiting",
    missingSources: [],
    missingFrames: [],
  }),
  isDeviceLost: () => false,
  abort: () => {},
};
const rational = ({ num, den }) => ({ num: BigInt(num), den: BigInt(den) });

test("an export starts at the frame the engine says holds its start", () => {
  for (const { rate, cases } of corpus.frames)
    for (const { tick, frameStart } of cases) {
      const exporter = new Alpha2Exporter(
        backend,
        rational(rate),
        BigInt(tick),
        BigInt(tick) + 1n,
      );
      assert.equal(
        exporter.effectiveRange.startTicks,
        BigInt(frameStart),
        `${rate.num}/${rate.den} at tick ${tick}`,
      );
    }
});

test("an export covers the range, frames, and audio samples the engine's does", () => {
  for (const c of corpus.exports) {
    const exporter = new Alpha2Exporter(
      backend,
      rational(c.rate),
      BigInt(c.start),
      BigInt(c.end),
    );
    const label = `${c.rate.num}/${c.rate.den} [${c.start}, ${c.end}) at ${c.sampleRate} Hz`;
    assert.deepEqual(
      exporter.effectiveRange,
      {
        startTicks: BigInt(c.effectiveStart),
        endTicks: BigInt(c.effectiveEnd),
      },
      label,
    );
    assert.equal(exporter.progress.total, BigInt(c.total), label);
    assert.deepEqual(
      exporter.audioWindow(c.sampleRate),
      {
        startSample: BigInt(c.audioStartSample),
        frames: BigInt(c.audioFrames),
      },
      label,
    );
  }
});

test("a sample is the tick at or before it, negative samples included", () => {
  for (const [sample, sampleRate, ticks] of corpus.samplesToTicks)
    assert.equal(
      samplesToTicks(sample, sampleRate),
      ticks,
      `${sample} at ${sampleRate} Hz`,
    );
});

test("seconds read as the tick nearest them, so an exact time keeps its own tick", () => {
  for (const [seconds, ticks] of corpus.secondsToTicks)
    assert.equal(secondsToTicks(seconds), ticks, `${seconds} s`);
});

test("a stream's first timestamps show the rounding, and give the slack, the engine's do", () => {
  for (const {
    timeBase,
    timestamps,
    quantum,
    slackTicks,
  } of corpus.presentationSlack) {
    const label = `${timeBase.num}/${timeBase.den} [${timestamps.slice(0, 4)}...]`;
    assert.equal(roundingQuantum(timestamps), quantum, label);
    const resolution =
      timeBase.num > 0 && timeBase.den > 0
        ? timeBase.den / timeBase.num
        : undefined;
    assert.equal(
      presentationSlackTicks(resolution, quantum),
      BigInt(slackTicks),
      label,
    );
  }
});

test("a picture is placed on the frame grid where the engine places it", () => {
  for (const {
    timeResolution,
    timestamps,
    grid,
    placements,
    lastEnds,
  } of corpus.pictureGrid) {
    const label = `1/${timeResolution} [${timestamps.slice(0, 4)}...]`;
    if (grid === null) {
      assert.deepEqual(placements, [], label);
      continue;
    }
    const { rate, phase, halfUnit, lead, reach, slack } = grid;
    assert.equal(BigInt(slack), PLACED_SLACK_TICKS, label);
    const ticks = {
      rate: { num: BigInt(rate.num), den: BigInt(rate.den) },
      phase: BigInt(phase),
      halfUnit: BigInt(halfUnit),
      lead: BigInt(lead),
      reach: BigInt(reach),
    };
    for (const [at, placed] of placements)
      assert.equal(
        placeOnPictureGrid(ticks, BigInt(at)),
        BigInt(placed),
        `${label} at ${at}`,
      );
    assert.equal(lastEnds.length, 7, label);
    for (const [start, end, shown] of lastEnds)
      assert.equal(
        lastEndOnPictureGrid(ticks, BigInt(start), BigInt(end)),
        BigInt(shown),
        `${label} from ${start} to ${end}`,
      );
    for (
      let shown = ticks.phase - 50n;
      shown < ticks.phase + 9_000n;
      shown += 7n
    ) {
      const until = storedUntilOnPictureGrid(ticks, shown);
      assert.ok(
        placeOnPictureGrid(ticks, until) <= shown,
        `${label}: ${shown}`,
      );
      assert.ok(
        placeOnPictureGrid(ticks, until + 1n) > shown,
        `${label}: ${shown}`,
      );
    }
  }
});

test(
  "the wasm module finds the picture grids of the table",
  { skip: needsWasm },
  () => {
    for (const { timeResolution, timestamps, grid } of corpus.pictureGrid) {
      const found = pictureGrid(binding, timestamps, timeResolution);
      const expected =
        grid === null
          ? undefined
          : {
              rate: { num: BigInt(grid.rate.num), den: BigInt(grid.rate.den) },
              phase: BigInt(grid.phase),
              halfUnit: BigInt(grid.halfUnit),
              lead: BigInt(grid.lead),
              reach: BigInt(grid.reach),
            };
      assert.deepEqual(
        found,
        expected,
        `1/${timeResolution} [${timestamps.slice(0, 4)}...]`,
      );
    }
  },
);

test("an audio stream's first timestamps give the frame grid the engine's do", () => {
  for (const {
    timeResolution,
    sampleRate,
    timestamps,
    grid,
    placements,
  } of corpus.audioFrameGrid) {
    const label = `1/${timeResolution} at ${sampleRate} Hz [${timestamps.slice(0, 4)}...]`;
    const found = audioFrameGrid(timestamps, timeResolution, sampleRate);
    assert.deepEqual(found ?? null, grid, label);
    for (const [at, frames, placed] of placements)
      assert.equal(
        placeOnAudioFrameGrid(found, at, frames),
        placed,
        `${label}: ${frames} samples at ${at}`,
      );
  }
});

test("time coordinates are valid exactly where the engine says a curve never runs backwards", () => {
  const { first, step, valid } = corpus.timeHandles;
  assert.equal(valid.length, 129);
  valid.forEach((row, i) => {
    assert.equal(row.length, 129);
    for (let j = 0; j < row.length; j += 1) {
      const [x1, x2] = [first + step * i, first + step * j];
      assert.equal(timeHandlesValid(x1, x2), row[j] === "1", `(${x1}, ${x2})`);
    }
  });
  assert.equal(timeHandlesValid(Number.NaN, 0.5), false);
  assert.equal(timeHandlesValid(0.5, Infinity), false);
});

test("a timing curve's output is the engine's, bit for bit, steep curves included", () => {
  for (const { curve, cases } of corpus.curves)
    for (const [progress, value] of cases)
      assert.equal(
        cubicBezierAt(curve, progress),
        value,
        `cubic-bezier(${curve.x1}, ${curve.y1}, ${curve.x2}, ${curve.y2}) at ${progress}`,
      );
});

const F32_MAX = 3.4028234663852886e38;
const float32 = (value) =>
  Math.fround(Math.min(F32_MAX, Math.max(-F32_MAX, value)));

test("a value curve's value is the engine's, bit for bit, weighted or not", () => {
  assert.equal(corpus.valueCurves.length, 36);
  for (const { curve, from, to, cases } of corpus.valueCurves) {
    const label = `${JSON.stringify(curve)} from ${from} to ${to}`;
    const left = {
      time: 0,
      value: from,
      interpolation: { type: "value_bezier", ...curve },
    };
    const right = { time: 1, value: to, interpolation: { type: "hold" } };
    for (const [progress, value] of cases) {
      assert.equal(
        valueCurveAt(from, to, curve, progress),
        value,
        `${label} at ${progress}`,
      );
      if (progress > 0 && progress < 1)
        assert.equal(
          curveValueAt(left, right, progress),
          float32(value),
          `${label} sampled at ${progress}`,
        );
    }
  }
});

test("a part of a timing curve is the engine's, bit for bit, outside the box and where time stands still", () => {
  assert.equal(corpus.curveParts.length, 70);
  let outside = 0;
  for (const { curve, from, to, part } of corpus.curveParts) {
    const label = `cubic-bezier(${curve.x1}, ${curve.y1}, ${curve.x2}, ${curve.y2}) from ${from} to ${to}`;
    const cut = timingCurveBetween(curve, from, to);
    if (part === null) {
      assert.equal(cut, undefined, label);
      continue;
    }
    assert.equal(cut?.type, "cubic_bezier", label);
    for (const name of ["x1", "y1", "x2", "y2"])
      assert.equal(Math.fround(cut[name]), part[name], `${label}: ${name}`);
    assert.ok(timeHandlesValid(part.x1, part.x2), label);
    if (part.x1 > 1 || part.x2 < 0) outside += 1;
  }
  assert.ok(outside >= 10, `${outside} parts leave the box`);
});

const sampled = (interpolation, progress) =>
  curveValueAt(
    { time: 0, value: 0, interpolation },
    { time: 1, value: 1, interpolation: { type: "hold" } },
    progress,
  );

test("a staircase is on the engine's step at every tick and progress, past 2^53 too", () => {
  assert.equal(corpus.steps.length, 19);
  for (const { steps, progress, ticks } of corpus.steps) {
    const label = `steps(${steps.count}, ${steps.position ?? "end"})`;
    for (const { length, cases } of ticks)
      for (const [elapsed, amount] of cases)
        assert.equal(
          stepsAt(steps, elapsed, length),
          amount,
          `${label} at ${elapsed} of ${length}`,
        );
    for (const [at, amount] of progress)
      if (at > 0 && at < 1)
        assert.equal(
          sampled({ type: "steps", ...steps }, at),
          Math.fround(amount),
          `${label} at ${at}`,
        );
  }
});

test("a table's output is the engine's, bit for bit, on its points too", () => {
  assert.equal(corpus.points.length, 5);
  for (const { points, cases } of corpus.points)
    for (const [progress, output] of cases) {
      const label = `${JSON.stringify(points)} at ${progress}`;
      assert.equal(pointsAt(points, progress), output, label);
      if (progress > 0 && progress < 1)
        assert.equal(
          sampled({ type: "points", points }, progress),
          Math.fround(output),
          label,
        );
    }
});

test("a segment samples as the kind of its left keyframe says", () => {
  const key = (value, interpolation) => ({ time: 0, value, interpolation });
  const right = key(3, { type: "hold" });
  assert.equal(curveValueAt(key(1, { type: "hold" }), right, 0.5), 1);
  assert.equal(curveValueAt(key(1, { type: "linear" }), right, 0.25), 1.5);
  const ease = { type: "cubic_bezier", x1: 0.25, y1: 0.1, x2: 0.25, y2: 1 };
  assert.equal(
    curveValueAt(key(1, ease), right, 0.5),
    float32(1 + 2 * cubicBezierAt(ease, 0.5)),
  );
});
