// Checks packaged wasm against native fixtures; run `npm run build` first.

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const packageRoot = join(root, "packages", "js", "alpha2");
const wasm = await import("../packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default({
  module_or_path: await readFile(
    join(packageRoot, "wasm", "alpha2_wasm_bg.wasm"),
  ),
});
const { WasmTextRasterizer } = await import("alpha2/text");

const golden = JSON.parse(
  await readFile(join(root, "tests", "golden", "text_raster.json"), "utf8"),
);
const rasterizer = new WasmTextRasterizer(wasm);
for (const font of golden.fonts) {
  rasterizer.addFont(font.family, await readFile(join(root, font.path)));
}

function fnv1a(bytes) {
  let hash = 0xcbf29ce484222325n;
  for (const byte of bytes) {
    hash = ((hash ^ BigInt(byte)) * 0x100000001b3n) & 0xffffffffffffffffn;
  }
  return hash.toString(16).padStart(16, "0");
}

for (const fixture of golden.cases) {
  const raster = rasterizer.rasterize({
    ...fixture.request,
    contentVersion: BigInt(fixture.contentVersion),
  });
  const actual = {
    width: raster.texture.width,
    height: raster.texture.height,
    layoutX: raster.layoutX,
    layoutY: raster.layoutY,
    layoutWidth: raster.layoutWidth,
    layoutHeight: raster.layoutHeight,
    firstBaseline: raster.firstBaseline,
    ascent: raster.ascent,
    descent: raster.descent,
    lineCount: raster.lineCount,
    pixelsFnv1a: fnv1a(raster.rgba8),
    ...(raster.background ? { backgroundFnv1a: fnv1a(raster.background) } : {}),
  };
  assert.deepEqual(actual, fixture.expected, fixture.name);
  assert.equal(raster.texture.premultiplication, "premultiplied");
}
assert.equal(rasterizer.cacheSize, golden.cases.length);
rasterizer.close();
console.log(
  `verified ${golden.cases.length} text rasters are identical in wasm and natively`,
);

const pair = await readFile(
  join(root, "tests", "fonts", "Alpha2FixturePair.ttc"),
);
assert.equal(wasm.fontFaceCount(pair), 2);
const whole = new WasmTextRasterizer(wasm);
whole.addFontFile("Alpha2FixturePair", pair);
const boldOnly = new WasmTextRasterizer(wasm);
boldOnly.addFont("Alpha2FixturePair", pair, 1);
const bold = (host) =>
  fnv1a(
    host.rasterize({
      text: "HI",
      fontSize: 50,
      fill: [255, 255, 255, 255],
      fontWeight: 700,
      contentVersion: 1n,
    }).rgba8,
  );
assert.equal(bold(whole), bold(boldOnly));
whole.close();
boldOnly.close();
console.log("verified a font collection registers every face in wasm");

const { summarizeWaveform } = await import("alpha2/waveform");
const frames = 48_000 + 123;
const planes = [0, 1].map((channel) =>
  Float32Array.from({ length: frames }, (_, index) =>
    Math.fround(
      Math.sin((index / (37 + channel * 54)) * 2 * Math.PI) *
        (index % 11 === 0 ? -0.9 : 0.6),
    ),
  ),
);
const waveform = summarizeWaveform(wasm, planes, {
  bucketSamples: 480,
  levels: 3,
  blockFrames: 1_000,
});
assert.equal(waveform.frames, frames);
assert.deepEqual(
  waveform.levels.map((level) => level.bucketSamples),
  [480, 1_920, 7_680],
);
for (const level of waveform.levels) {
  planes.forEach((plane, channel) => {
    const buckets = level.channels[channel];
    assert.equal(buckets.length / 3, Math.ceil(frames / level.bucketSamples));
    for (let bucket = 0; bucket < buckets.length / 3; bucket += 1) {
      const run = plane.subarray(
        bucket * level.bucketSamples,
        (bucket + 1) * level.bucketSamples,
      );
      const squares = run.reduce((sum, sample) => sum + sample * sample, 0);
      assert.equal(buckets[bucket * 3], Math.min(...run));
      assert.equal(buckets[bucket * 3 + 1], Math.max(...run));
      assert.ok(
        Math.abs(buckets[bucket * 3 + 2] - Math.sqrt(squares / run.length)) <
          1e-6,
      );
    }
  });
}
console.log(
  `verified the wasm waveform summary over ${waveform.levels.length} levels`,
);

// Loudness: a -23 dBFS stereo 1 kHz sine is -23 LUFS (EBU Tech 3341 case 1).
const { measureLoudness, planLoudnessNormalization } =
  await import("alpha2/loudness");
const rate = 48_000;
const tone = Float32Array.from({ length: rate * 20 }, (_, index) =>
  Math.fround(
    10 ** (-23 / 20) * Math.sin((2 * Math.PI * 1_000 * index) / rate),
  ),
);
const report = measureLoudness(wasm, [tone, tone], rate, 4_096);
assert.ok(
  report.integratedLufs !== null && Math.abs(report.integratedLufs + 23) < 0.1,
  JSON.stringify(report),
);
assert.equal(report.frames, tone.length);
const plan = planLoudnessNormalization(wasm, report, -14, -1);
assert.ok(
  plan !== null &&
    Math.abs(plan.integratedLufs + 14) < 1e-9 &&
    !plan.peakLimited &&
    !plan.limiterLimited,
);
// Under a -20 dBFS master limiter the -23 dBFS sine can gain 2.99 dB, not 9.
const limited = planLoudnessNormalization(
  wasm,
  { ...report, limiterThreshold: 0.1 },
  -14,
  -1,
);
assert.ok(
  limited !== null &&
    limited.limiterLimited &&
    report.samplePeakDbfs !== null &&
    report.samplePeakDbfs + limited.gainDb < -20,
);
assert.equal(
  planLoudnessNormalization(
    wasm,
    measureLoudness(wasm, [new Float32Array(rate)], rate),
    -14,
  ),
  null,
);
console.log(
  `verified the wasm loudness meter: ${report.integratedLufs.toFixed(3)} LUFS for EBU Tech 3341 case 1`,
);

const { parseCaptions, captionTrack } = await import("alpha2/captions");
const imported = parseCaptions(
  wasm,
  "1\n00:00:01,000 --> 00:00:03,000\n<i>One</i>\n\n2\n00:00:02,000 --> 00:00:04,500\nTwo\n\nbroken\n",
  "srt",
);
assert.deepEqual(imported, {
  rows: [
    [
      {
        timeline_range: { start: 120_000, end: 360_000 },
        text: [{ text: "One", class: ["i"], style: { font_style: "italic" } }],
      },
    ],
    [{ timeline_range: { start: 240_000, end: 540_000 }, text: "Two" }],
  ],
  skipped: 1,
  notes: {
    extraVoices: 0,
    droppedTimestamps: 0,
    droppedClasses: 0,
    flattened: 0,
  },
});
assert.throws(() => parseCaptions(wasm, "no header", "webvtt"), /WEBVTT/);
assert.equal(captionTrack("subs", "Subs", imported.rows[0]).kind, "caption");
console.log(
  "verified the wasm caption parser splits overlapping cues onto rows",
);

const { lintProject } = await import("alpha2/project");
const lintCorpus = JSON.parse(
  await readFile(join(root, "tests", "cases", "lint-corpus.json"), "utf8"),
);
for (const fixture of lintCorpus) {
  assert.deepEqual(
    lintProject(wasm, fixture.project),
    fixture.issues,
    fixture.name,
  );
}
console.log(`verified ${lintCorpus.length} lint cases through the wasm engine`);

const { diagnoseProject } = await import("alpha2/project");
const { diagnoseSpec, diagnoseTemplate } = await import("alpha2/compose");
const compose = await import("../packages/js/alpha2/wasm/alpha2_compose.js");
compose.initSync({
  module: await readFile(join(packageRoot, "wasm", "alpha2_compose_bg.wasm")),
});
const surfaceCases = JSON.parse(
  await readFile(
    join(root, "tests", "cases", "diagnose-surface-cases.json"),
    "utf8",
  ),
);
for (const entry of surfaceCases) {
  const diagnose = {
    project: (text, options) => diagnoseProject(wasm, text, options),
    spec: (text, options) => diagnoseSpec(compose, text, options),
    template: (text, options) => diagnoseTemplate(compose, text, options),
  }[entry.document];
  assert.deepEqual(
    diagnose(entry.text, entry.options),
    entry.report,
    entry.name,
  );
}
console.log(
  `verified ${surfaceCases.length} diagnostics reports are identical in wasm and natively`,
);

const vectorGolden = JSON.parse(
  await readFile(join(root, "tests", "golden", "vector_coverage.json"), "utf8"),
);
assert.deepEqual(JSON.parse(wasm.vectorParityHashes()), vectorGolden);
console.log(
  `verified ${vectorGolden.coverage.length} coverage and ${vectorGolden.trees.length} scene hashes are identical in wasm and natively`,
);

const geometryGolden = JSON.parse(
  await readFile(
    join(root, "tests", "golden", "geometry_queries.json"),
    "utf8",
  ),
);
assert.deepEqual(JSON.parse(wasm.geometryParityAnswers()), geometryGolden);
const { pathLength, trimPath, hitTest, hitTestAll } =
  await import("alpha2/geometry");
const curve = {
  subpaths: [
    {
      closed: false,
      vertices: [
        { point: { x: 0.1, y: 0.8 }, out_tangent: { x: 0.2, y: -0.6 } },
        { point: { x: 0.9, y: 0.2 }, in_tangent: { x: -0.3, y: 0.1 } },
      ],
    },
  ],
};
const size = { width: 320, height: 180 };
assert.deepEqual(
  pathLength(wasm, curve, size),
  JSON.parse(geometryGolden.pathLength),
);
assert.deepEqual(
  trimPath(wasm, curve, size, 0.25, 0.75, 0.1),
  JSON.parse(geometryGolden.trimPath),
);
const square = {
  subpaths: [
    {
      closed: true,
      vertices: [
        { point: { x: 0.25, y: 0.25 } },
        { point: { x: 0.75, y: 0.25 } },
        { point: { x: 0.75, y: 0.75 } },
        { point: { x: 0.25, y: 0.75 } },
      ],
    },
  ],
};
/** @type {import("alpha2/project").ShapeItem[]} */
const filled = [
  { type: "path", path: { mode: "constant", value: square } },
  {
    type: "fill",
    paint: {
      mode: "constant",
      value: { type: "solid", color: { red: 1, green: 0, blue: 0, alpha: 1 } },
    },
  },
];
assert.equal(hitTest(wasm, filled, 0, size, { x: 0.5, y: 0.5 }), "items[1]");
assert.equal(hitTest(wasm, filled, 0, size, { x: 0.1, y: 0.5 }), undefined);
/** @type {import("alpha2/project").ShapeItem[]} */
const stacked = [{ type: "group", items: filled }, ...filled];
assert.deepEqual(hitTestAll(wasm, stacked, 0, size, { x: 0.5, y: 0.5 }), [
  "items[0].items[1]",
  "items[2]",
]);
assert.deepEqual(hitTestAll(wasm, stacked, 0, size, { x: 0.1, y: 0.5 }), []);
console.log(
  `verified ${Object.keys(geometryGolden).length} geometry queries answer the same in wasm and natively`,
);

const curveGolden = JSON.parse(
  await readFile(join(root, "tests", "golden", "curve_services.json"), "utf8"),
);
assert.deepEqual(JSON.parse(wasm.curveParityAnswers()), curveGolden);
const curves = await import("alpha2/curves");
/** @type {import("alpha2/project").Animated<number>} */
const ramp = {
  mode: "keyframes",
  after: "repeat",
  keyframes: [
    {
      time: 0,
      value: 0,
      interpolation: { type: "cubic_bezier", x1: 0.42, y1: 0, x2: 0.58, y2: 1 },
    },
    { time: 100, value: 1, interpolation: { type: "linear" } },
  ],
};
assert.deepEqual(
  curves.curveSegments(wasm, ramp).map((segment) => segment.kind),
  ["timing"],
);
const [inside, wrapped] = curves.sampleCurve(wasm, ramp, [50, 150]);
assert.equal(inside.value, wrapped.value);
assert.equal(inside.velocity, wrapped.velocity);
assert.ok(inside.velocity > 1200);
assert.deepEqual(curves.curveRange(wasm, ramp, { start: 0, end: 300 }), [
  0,
  curves.curveValueAt(ramp.keyframes[0], ramp.keyframes[1], 0.99),
]);
const withKey = curves.insertKey(wasm, ramp, 25);
assert.ok(withKey.mode === "keyframes");
assert.equal(withKey.keyframes.length, 3);
assert.equal(
  Math.fround(withKey.keyframes[1].value),
  curves.curveValueAt(ramp.keyframes[0], ramp.keyframes[1], 0.25),
);
const valued = curves.toValueCurves(wasm, ramp);
assert.ok(valued.mode === "keyframes");
assert.equal(valued.keyframes[0].interpolation.type, "value_bezier");
assert.deepEqual(curves.toTimingCurves(wasm, valued), ramp);
const flat = curves.autoTangents(wasm, ramp, "flat", [0]);
assert.ok(flat.mode === "keyframes");
assert.deepEqual(flat.keyframes[0].interpolation, {
  type: "value_bezier",
  leave: 0,
  arrive: 0,
});
const spelled = curves.materializeCurve(wasm, ramp, { start: 0, end: 250 });
assert.ok(spelled.mode === "keyframes");
assert.equal(spelled.after, undefined);
assert.deepEqual(
  spelled.keyframes.map((keyframe) => keyframe.time),
  [0, 99, 100, 199, 200, 299],
);
assert.deepEqual(
  curves.containCurve(
    wasm,
    curves.curveFromHandlePoints(
      wasm,
      { time: 0, value: 0 },
      { time: 200, value: 4 },
      { time: 50, value: 1 },
      { time: 100, value: 1 },
    ),
  ),
  { type: "value_bezier", x1: 1, leave: 2, x2: 0.5, arrive: 0 },
);
assert.deepEqual(curves.curveFromSlopes(wasm, 3, 1, 0), {
  type: "value_bezier",
  leave: 1,
  arrive: 0,
});
assert.deepEqual(
  curves.curveFromSpeedInfluence(
    wasm,
    2,
    { speed: 0, influence: 25 },
    { speed: 0, influence: 50 },
  ),
  { type: "value_bezier", x1: 0.25, leave: 0, x2: 0.5, arrive: 0 },
);
assert.throws(() => curves.insertKey(wasm, ramp, 100), {
  code: "INVALID_INPUT",
});
/** @type {import("alpha2/project").Animated<number>} */
const overshooting = {
  mode: "keyframes",
  keyframes: [
    {
      time: 0,
      value: 0,
      interpolation: {
        type: "cubic_bezier",
        x1: 0.25,
        y1: 0,
        x2: 0.75,
        y2: 1.5,
      },
    },
    { time: 120000, value: 1, interpolation: { type: "linear" } },
  ],
};
assert.throws(
  () => curves.insertKey(wasm, overshooting, 99000, { min: 0, max: 1 }),
  { code: "INVALID_INPUT", message: /outside the accepted range/ },
);
for (const { time, range } of [
  { time: 99000, range: { min: 0 } },
  { time: 60000, range: { min: 0, max: 1 } },
]) {
  const cut = curves.insertKey(wasm, overshooting, time, range);
  assert.ok(cut.mode === "keyframes");
  assert.equal(cut.keyframes.length, 3);
}
for (const range of [
  { min: 1, max: 0 },
  { min: Number.NaN },
  { max: Number.POSITIVE_INFINITY },
  { min: -1e40 },
  { max: 1e40 },
])
  assert.throws(() => curves.insertKey(wasm, ramp, 50, range), {
    code: "INVALID_INPUT",
  });
const moved = curves.insertPointKey(
  wasm,
  {
    mode: "keyframes",
    keyframes: [
      {
        time: 0,
        value: { x: 0.2, y: 0.5 },
        interpolation: { type: "linear" },
        out_tangent: { x: 0.1, y: -0.3 },
      },
      {
        time: 1000,
        value: { x: 0.8, y: 0.5 },
        interpolation: { type: "hold" },
        in_tangent: { x: -0.1, y: -0.3 },
      },
    ],
  },
  400,
  { width: 320, height: 180 },
);
assert.ok(moved.mode === "keyframes");
assert.equal(moved.keyframes.length, 3);
const { EASING_PRESETS } = await import("alpha2/project");
const presetNames = Object.keys(EASING_PRESETS);
assert.equal(presetNames.length, 37);
for (const key of presetNames) {
  const name = key.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`);
  assert.deepEqual(
    curves.easingPreset(wasm, name),
    EASING_PRESETS[key],
    `${name} is the same table in wasm as the native build wrote`,
  );
}
assert.throws(() => curves.easingPreset(wasm, "easeIn"), {
  code: "INVALID_INPUT",
});
/** @type {import("alpha2/project").AnimatedPoint} */
const onAPath = {
  mode: "path",
  path: {
    subpaths: [
      {
        closed: false,
        vertices: [
          { point: { x: 0.25, y: 0.25 }, out_tangent: { x: 0.15, y: 0 } },
          { point: { x: 0.75, y: 0.75 }, in_tangent: { x: 0, y: -0.3 } },
        ],
      },
    ],
  },
  distance: {
    mode: "keyframes",
    after: "ping_pong",
    keyframes: [
      {
        time: 0,
        value: 0,
        interpolation: {
          type: "cubic_bezier",
          x1: 0.42,
          y1: 0,
          x2: 0.58,
          y2: 1,
        },
      },
      { time: 1000, value: 1, interpolation: { type: "linear" } },
    ],
  },
};
assert.deepEqual(
  [0, 250, 500, 1000, 1400].map((time) =>
    curves.pathAngle(wasm, onAPath, time, size),
  ),
  JSON.parse(geometryGolden.pathAngle),
);
const keyedPath = curves.pathToKeys(
  wasm,
  onAPath,
  { start: 0, end: 1400 },
  size,
);
assert.ok(keyedPath.mode === "keyframes");
assert.deepEqual(
  [keyedPath.before, keyedPath.after],
  [undefined, undefined],
  "both sides hold",
);
assert.deepEqual(keyedPath.keyframes[0].value, { x: 0.25, y: 0.25 });
assert.ok((keyedPath.keyframes.at(-1)?.time ?? 0) >= 1399);
assert.throws(
  () =>
    curves.pathToKeys(
      wasm,
      { mode: "constant", value: { x: 0, y: 0 } },
      { start: 0, end: 10 },
      size,
    ),
  { code: "INVALID_INPUT" },
);
const { motionPath } = await import("alpha2/geometry");
assert.deepEqual(
  motionPath(wasm, onAPath, size),
  JSON.parse(geometryGolden.motionPathOnAPath),
);
const sprung = curves.springEasing(wasm, { stiffness: 100, damping: 10 });
assert.equal(sprung.easing.type, "points");
assert.ok(sprung.settleSeconds > 0.5 && sprung.settleSeconds < 2);
assert.throws(() => curves.springEasing(wasm, { stiffness: 0, damping: 10 }), {
  code: "INVALID_INPUT",
});
console.log(
  `verified ${Object.keys(curveGolden).length} curve services answer the same in wasm and natively`,
);

const timeCurveGolden = JSON.parse(
  await readFile(
    join(root, "tests", "golden", "time_curve_services.json"),
    "utf8",
  ),
);
assert.deepEqual(JSON.parse(wasm.timeCurveParityAnswers()), timeCurveGolden);
/** @type {import("alpha2/curves").TimeCurve} */
const line = {
  type: "curve",
  keyframes: [
    { time: 0, source_time: 1000, interpolation: { type: "linear" } },
    { time: 100, source_time: 1300, interpolation: { type: "linear" } },
  ],
};
const timed = {
  timeline_range: { start: 0, end: 100 },
  source_range: { start: 1000, end: 1300 },
  time_map: line,
};
const fps = { num: 30, den: 1 };
assert.deepEqual(curves.sampleTimeCurve(wasm, timed, fps, [0, 50, 100]), [
  { sourceTime: 1000, speed: 0 },
  { sourceTime: 1150, speed: 3 },
  { sourceTime: 1300, speed: 3 },
]);
assert.deepEqual(
  curves.clipSourceTimes(wasm, timed, fps, [-5, 50, 99, 400]),
  [1000, 1150, 1297, 1299],
);
assert.deepEqual(curves.clipStretches(wasm, timed, fps), [
  { direction: "rising", from: 0, high: 1297, low: 1000, to: 100 },
]);
assert.deepEqual(
  curves.clipTimelineRanges(wasm, timed, fps, [
    { start: 1150, end: 1180 },
    { start: 2000, end: 3000 },
  ]),
  [[{ start: 50, end: 60 }], []],
);
assert.deepEqual(curves.clipTimelineTimes(wasm, timed, fps, [1150, 1299]), [
  [50],
  [],
]);
assert.deepEqual(
  curves.timeCurveSegments(wasm, line).map((segment) => segment.kind),
  ["linear"],
);
assert.deepEqual(curves.timeCurveSegments(wasm, { type: "reverse" }), []);
assert.deepEqual(
  curves
    .insertTimeKey(wasm, line, 25, timed.source_range)
    .keyframes.map((key) => [key.time, key.source_time]),
  [
    [0, 1000],
    [25, 1075],
    [100, 1300],
  ],
);
assert.deepEqual(
  curves.insertTimeKey(wasm, line, 100, timed.source_range),
  line,
);
assert.throws(() => curves.insertTimeKey(wasm, line, 101, timed.source_range), {
  code: "INVALID_INPUT",
});
assert.throws(
  () => curves.insertTimeKey(wasm, line, 50, { start: 1300, end: 1000 }),
  { code: "INVALID_INPUT" },
);
/** @type {import("alpha2/curves").TimeCurve} */
const overshootingMap = {
  type: "curve",
  keyframes: [
    {
      time: 0,
      source_time: 0,
      interpolation: {
        type: "cubic_bezier",
        x1: 0.25,
        y1: 0,
        x2: 0.75,
        y2: 1.5,
      },
    },
    { time: 120000, source_time: 239999, interpolation: { type: "linear" } },
  ],
};
assert.throws(
  () =>
    curves.insertTimeKey(wasm, overshootingMap, 99000, {
      start: 0,
      end: 240000,
    }),
  { code: "INVALID_INPUT", message: /outside the accepted range/ },
);
assert.equal(
  curves.insertTimeKey(wasm, overshootingMap, 60000, { start: 0, end: 240000 })
    .keyframes.length,
  3,
);
assert.deepEqual(
  curves.timeAutoTangents(wasm, line, "flat", [0]).keyframes[0].interpolation,
  { type: "value_bezier", leave: 0, arrive: -100 },
);
assert.deepEqual(
  curves.timeCurveFromSpeeds(wasm, 1000, [
    { time: 0, speed: 3 },
    { time: 100, speed: 3 },
  ]),
  {
    timeMap: { ...line, before: "linear", after: "linear" },
    reach: [1000, 1300],
  },
);
assert.throws(
  () =>
    curves.clipStretches(
      wasm,
      { ...timed, source_range: { start: 1000, end: 1200 } },
      fps,
    ),
  { code: "INVALID_INPUT" },
);
console.log(
  `verified ${Object.keys(timeCurveGolden).length} time curve services answer the same in wasm and natively`,
);

const layoutGolden = JSON.parse(
  await readFile(join(root, "tests", "golden", "layout_measure.json"), "utf8"),
);
const { measureLayout } = await import("alpha2/layout");
const measurer = new wasm.WasmTextMeasurer();
measurer.addFont(
  "Alpha2 Fixture",
  await readFile(join(root, layoutGolden.font)),
  0,
);
for (const layoutCase of layoutGolden.cases) {
  const picture = { width: layoutCase.width, height: layoutCase.height };
  const [canvasWidth, canvasHeight] = layoutCase.canvas ?? [];
  assert.equal(
    measurer.measureLayout(
      JSON.stringify(layoutCase.generator),
      picture.width,
      picture.height,
      layoutCase.time,
      canvasWidth,
      canvasHeight,
    ),
    layoutCase.expected,
    layoutCase.name,
  );
  const canvas = layoutCase.canvas
    ? { width: canvasWidth, height: canvasHeight }
    : undefined;
  assert.deepEqual(
    measureLayout(
      measurer,
      layoutCase.generator,
      picture,
      layoutCase.time,
      canvas,
    ),
    JSON.parse(layoutCase.expected),
    layoutCase.name,
  );
}
measurer.free();
console.log(
  `verified ${layoutGolden.cases.length} layouts measure the same in wasm and natively`,
);

// The Python package registers the font file by its stem.
const textGolden = JSON.parse(
  await readFile(join(root, "tests", "golden", "text_measure.json"), "utf8"),
);
const textMeasurer = new wasm.WasmTextMeasurer();
textMeasurer.addFontFile(
  "Alpha2Fixture",
  await readFile(join(root, textGolden.font)),
);
for (const textCase of textGolden.cases) {
  assert.equal(
    textMeasurer.measure(
      JSON.stringify(textCase.generator),
      textCase.width,
      textCase.height,
    ),
    textCase.expected,
    textCase.name,
  );
}
textMeasurer.free();
console.log(
  `verified ${textGolden.cases.length} texts measure the same in wasm and natively`,
);

const layoutReports = JSON.parse(
  await readFile(join(root, "tests", "golden", "text_layout.json"), "utf8"),
);
const reporter = new wasm.WasmTextMeasurer();
reporter.addFontFile(
  "Alpha2Fixture",
  await readFile(join(root, layoutReports.font)),
);
for (const reportCase of layoutReports.cases) {
  assert.equal(
    reporter.layoutText(
      JSON.stringify(reportCase.generator),
      reportCase.width,
      reportCase.height,
    ),
    reportCase.expected,
    reportCase.name,
  );
}
reporter.free();
console.log(
  `verified ${layoutReports.cases.length} text layouts report the same in wasm and natively`,
);

const layersGolden = JSON.parse(
  await readFile(
    join(root, "tests", "golden", "evaluated_layers.json"),
    "utf8",
  ),
);
const { evaluateLayers } = await import("alpha2/layers");
for (const layersCase of layersGolden.cases) {
  const projectJson = await readFile(join(root, layersCase.project), "utf8");
  assert.equal(
    wasm.evaluateLayers(projectJson, layersCase.time),
    layersCase.expected,
    layersCase.name,
  );
  assert.deepEqual(
    evaluateLayers(wasm, JSON.parse(projectJson), layersCase.time),
    JSON.parse(layersCase.expected),
    layersCase.name,
  );
}
console.log(
  `verified ${layersGolden.cases.length} frames place the same layers in wasm and natively`,
);
