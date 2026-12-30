import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import {
  hitTest,
  hitTestAll,
  nearestPoint,
  pathLength,
  resamplePath,
  shapeBounds,
} from "../dist/geometry.js";
import { clipStretches, sampleTimeCurve } from "../dist/curves.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const packaged = existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"));
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

async function binding() {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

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
const items = [
  { type: "path", path: { mode: "constant", value: square } },
  {
    type: "fill",
    paint: {
      mode: "constant",
      value: {
        type: "solid",
        color: { red: 1, green: 0, blue: 0, alpha: 1 },
      },
    },
  },
];
const invalidInput = (error) => error.code === "INVALID_INPUT";

test("geometry queries answer for a whole picture size", { skip }, async () => {
  const wasm = await binding();
  assert.equal(
    shapeBounds(wasm, items, 0, { width: 320, height: 180 }).length,
    2,
  );
  assert.deepEqual(
    pathLength(wasm, square, { width: 200, height: 100 }),
    [300],
  );
});

test(
  "geometry queries refuse a picture size that is not a whole number of pixels in range",
  { skip },
  async () => {
    const wasm = await binding();
    for (const size of [
      { width: 320.5, height: 180 },
      { width: 2 ** 32 + 320, height: 180 },
      { width: Number.NaN, height: 180 },
      { width: -1, height: 180 },
    ]) {
      assert.throws(
        () => shapeBounds(wasm, items, 0, size),
        invalidInput,
        JSON.stringify(size),
      );
      assert.throws(
        () => pathLength(wasm, square, size),
        invalidInput,
        JSON.stringify(size),
      );
    }
  },
);

test(
  "resamplePath refuses a vertex count that is not a whole number",
  { skip },
  async () => {
    const wasm = await binding();
    for (const counts of [[2.9], [-1]]) {
      assert.throws(
        () => resamplePath(wasm, square, { width: 200, height: 100 }, counts),
        invalidInput,
        JSON.stringify(counts),
      );
    }
  },
);

test(
  "hitTestAll lists every paint under a point, hitTest's answer first",
  { skip },
  async () => {
    const wasm = await binding();
    const size = { width: 320, height: 180 };
    const stacked = [{ type: "group", items }, ...items];
    const at = (x) => hitTestAll(wasm, stacked, 0, size, { x, y: 0.5 });
    assert.deepEqual(at(0.5), ["items[0].items[1]", "items[2]"]);
    assert.equal(
      hitTest(wasm, stacked, 0, size, { x: 0.5, y: 0.5 }),
      "items[0].items[1]",
    );
    assert.deepEqual(at(0.1), []);
    assert.throws(() => at(Number.NaN), invalidInput);
    assert.throws(
      () => hitTestAll(wasm, [{ type: "fill" }], 0, size, { x: 0.5, y: 0.5 }),
      invalidInput,
    );
  },
);

test("nearestPoint refuses a non-finite query point", { skip }, async () => {
  const wasm = await binding();
  assert.throws(
    () =>
      nearestPoint(
        wasm,
        square,
        { width: 200, height: 100 },
        { x: Number.NaN, y: 0.5 },
      ),
    invalidInput,
  );
});

test(
  "time curve queries refuse a frame rate term that is not a whole u32 number",
  { skip },
  async () => {
    const wasm = await binding();
    const clip = {
      timeline_range: { start: 0, end: 120_000 },
      source_range: { start: 0, end: 120_000 },
      time_map: { type: "forward" },
    };
    for (const num of [30.5, 2 ** 32 + 30, -1]) {
      const frameRate = { num, den: 1 };
      assert.throws(
        () => sampleTimeCurve(wasm, clip, frameRate, [0]),
        invalidInput,
        String(num),
      );
      assert.throws(
        () => clipStretches(wasm, clip, frameRate),
        invalidInput,
        String(num),
      );
    }
    assert.equal(
      sampleTimeCurve(wasm, clip, { num: 30, den: 1 }, [0, 60_000]).length,
      2,
    );
  },
);
