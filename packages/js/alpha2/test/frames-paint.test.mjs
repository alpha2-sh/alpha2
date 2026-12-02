import assert from "node:assert/strict";
import test from "node:test";

import { frames } from "../dist/frames.js";
import { linearGradient, radialGradient } from "../dist/paint.js";
import {
  constant,
  EASING_PRESETS,
  easingPoints,
  HOLD,
  keyed,
  secondsToTicks,
  split,
  steps,
  validateProject,
  valueBezier,
} from "../dist/project.js";

test("frames snap to the engine's floored frame starts", () => {
  const ntsc = frames({ num: 30000, den: 1001 });
  assert.equal(ntsc.startTicks(1), 4004);
  assert.equal(ntsc.index(0.05), 1);
  assert.equal(secondsToTicks(ntsc.snap(0.05)), 4004);
  assert.equal(secondsToTicks(ntsc.last(1)), ntsc.startTicks(29));
  assert.ok(Math.abs(frames(30).last(6) - (6 - 1 / 30)) < 1e-9);
  assert.throws(() => frames(0), RangeError);
});

test("gradients are plain paints the engine accepts", () => {
  const paint = linearGradient(
    ["#000", [0.8, "#fff"]],
    { x: 0, y: 0 },
    { x: 1, y: 0 },
  );
  assert.deepEqual(paint, {
    type: "linear_gradient",
    start: { x: 0, y: 0 },
    end: { x: 1, y: 0 },
    stops: [
      { offset: 0, color: "#000" },
      { offset: 0.8, color: "#fff" },
    ],
  });
  const radial = radialGradient(["#f00", "#00f", "#0f0"], undefined, 0.7);
  assert.deepEqual(
    radial.stops.map((stop) => stop.offset),
    [0, 0.5, 1],
  );
  assert.throws(() => linearGradient(["#fff"]), RangeError);
  const project = {
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      width: 16,
      height: 16,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      {
        id: "g",
        kind: "generated",
        generator: { type: "fill", paint: radial },
      },
    ],
    timeline: { tracks: [] },
  };
  assert.deepEqual(validateProject(project), []);
  assert.equal(EASING_PRESETS.easeOut.x2, 0.58);
});

test("curve constructors write the document's forms", () => {
  assert.deepEqual(valueBezier(0.5, -0.25), {
    type: "value_bezier",
    leave: 0.5,
    arrive: -0.25,
  });
  assert.deepEqual(valueBezier(0.5, -0.25, 0.1, 0.9), {
    type: "value_bezier",
    x1: 0.1,
    leave: 0.5,
    x2: 0.9,
    arrive: -0.25,
  });
  assert.throws(() => valueBezier(0.5, -0.25, 0.1), TypeError);
  assert.deepEqual(steps(4), { type: "steps", count: 4 });
  assert.deepEqual(steps(3, "both"), {
    type: "steps",
    count: 3,
    position: "both",
  });
  assert.deepEqual(easingPoints([[0.25, 0.5], { x: 0.75, y: 1.25 }]), {
    type: "points",
    points: [
      { x: 0.25, y: 0.5 },
      { x: 0.75, y: 1.25 },
    ],
  });
  const breathing = keyed(
    [
      { time: 0, value: 1, interpolation: valueBezier(0.2, 0.2) },
      { time: 60000, value: 1, interpolation: steps(1) },
    ],
    { before: "hold", after: "ping_pong" },
  );
  assert.deepEqual(Object.keys(breathing), ["mode", "keyframes", "after"]);
  const project = {
    schema_version: 1,
    id: "p",
    name: "Curves",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "s", kind: "video", locator: "test://s" }],
    timeline: {
      tracks: [
        {
          id: "v",
          name: "V",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "s",
              timeline_range: { start: 0, end: 120000 },
              source_range: { start: 0, end: 120000 },
              visual: {
                rotation_degrees: breathing,
                scale: split(constant(1), breathing),
                position: split(
                  keyed(
                    [
                      {
                        time: 0,
                        value: 0.2,
                        interpolation: easingPoints([[0.5, 0.9]]),
                      },
                      { time: 60000, value: 0.8, interpolation: HOLD },
                    ],
                    { after: "repeat" },
                  ),
                  constant(0.5),
                ),
              },
            },
          ],
        },
      ],
    },
  };
  assert.deepEqual(validateProject(project), []);
});
