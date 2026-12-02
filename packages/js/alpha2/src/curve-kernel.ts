// Mirrors `alpha2_model::easing` and the scalar keyframe sampler of `alpha2_eval`.

import { shortestFloat32 } from "./float32.js";
import type { Interpolation, Keyframe } from "./generated/project-schema.js";

/** The control points of a `cubic_bezier` timing curve. */
export interface TimingCurve {
  readonly x1: number;
  readonly y1: number;
  readonly x2: number;
  readonly y2: number;
}

/** The handles of a `value_bezier` curve; without `x1` and `x2` they sit at the thirds. */
export interface ValueCurve {
  readonly x1?: number | null;
  readonly leave: number;
  readonly x2?: number | null;
  readonly arrive: number;
}

const NEWTON_STEPS = 8;
const BISECTION_STEPS = 64;
const TOLERANCE = 1e-12;
const MIN_SLOPE = 1e-9;
const F32_MAX = 3.4028234663852886e38;

/**
 * Whether a curve with inner time coordinates `x1`, `x2` (read as 32-bit floats) never runs
 * backwards in time, the engine's rule for a `cubic_bezier` or `value_bezier`. It holds for the
 * CSS range `0..=1` and reaches 4/3 and -1/3.
 */
export function timeHandlesValid(x1: number, x2: number): boolean {
  const first = Math.fround(x1);
  const second = Math.fround(x2);
  if (!Number.isFinite(first) || !Number.isFinite(second)) return false;
  const last = 1 - second;
  const middle = second - first;
  return (
    first >= 0 && last >= 0 && (middle >= 0 || middle * middle <= first * last)
  );
}

function component(t: number, p1: number, p2: number): number {
  const c = 3 * p1;
  const b = 3 * (p2 - p1) - c;
  const a = 1 - c - b;
  return ((a * t + b) * t + c) * t;
}

function slope(t: number, p1: number, p2: number): number {
  const c = 3 * p1;
  const b = 3 * (p2 - p1) - c;
  const a = 1 - c - b;
  return (3 * a * t + 2 * b) * t + c;
}

function parameterAt(x: number, x1: number, x2: number): number {
  let parameter = x;
  for (let step = 0; step < NEWTON_STEPS; step += 1) {
    const error = component(parameter, x1, x2) - x;
    if (Math.abs(error) < TOLERANCE) {
      if (parameter >= 0 && parameter <= 1) return parameter;
      break;
    }
    const steepness = slope(parameter, x1, x2);
    if (Math.abs(steepness) < MIN_SLOPE) break;
    parameter -= error / steepness;
  }
  let low = 0;
  let high = 1;
  parameter = x;
  for (let step = 0; step < BISECTION_STEPS; step += 1) {
    const value = component(parameter, x1, x2);
    if (Math.abs(value - x) < TOLERANCE) break;
    if (value < x) low = parameter;
    else high = parameter;
    parameter = low + (high - low) * 0.5;
  }
  return parameter;
}

/**
 * A `cubic_bezier` curve's output at linear `progress` (clamped to `0..=1`), bit for bit as the
 * engine's: handles as 32-bit floats, Newton from `t = progress` while it stays on the curve,
 * then bisection. Displays of keyframed values should use this so they match the render.
 */
export function cubicBezierAt(curve: TimingCurve, progress: number): number {
  const x = Math.min(1, Math.max(0, progress));
  if (x <= 0) return 0;
  if (x >= 1) return 1;
  const parameter = parameterAt(
    x,
    Math.fround(curve.x1),
    Math.fround(curve.x2),
  );
  return component(parameter, Math.fround(curve.y1), Math.fround(curve.y2));
}

/**
 * A `value_bezier` curve's value at linear `progress` of the segment from `from` to `to`, bit for
 * bit as the engine's, before it is rounded to a 32-bit float: `from` at 0 and before, `to` at 1
 * and after.
 */
export function valueCurveAt(
  from: number,
  to: number,
  curve: ValueCurve,
  progress: number,
): number {
  const start = Math.fround(from);
  const end = Math.fround(to);
  if (progress <= 0) return start;
  if (progress >= 1) return end;
  const u =
    curve.x1 == null || curve.x2 == null
      ? progress
      : parameterAt(progress, Math.fround(curve.x1), Math.fround(curve.x2));
  const leave = Math.fround(curve.leave);
  const change = end - start;
  const c = 3 * leave;
  const b = 3 * (change + Math.fround(curve.arrive) - leave) - c;
  const a = change - c - b;
  return start + ((a * u + b) * u + c) * u;
}

function finiteFloat32(value: number): number {
  return Number.isNaN(value)
    ? 0
    : Math.fround(Math.min(F32_MAX, Math.max(-F32_MAX, value)));
}

/**
 * The number the engine samples at linear `progress` (inside `0..1`) of the segment from keyframe
 * `left` to `right`, for every interpolation kind, as a 32-bit float.
 */
export function curveValueAt(
  left: Keyframe<number>,
  right: Keyframe<number>,
  progress: number,
): number {
  const from = Math.fround(left.value);
  const to = Math.fround(right.value);
  const curve: Interpolation = left.interpolation;
  switch (curve.type) {
    case "hold":
      return from;
    case "value_bezier":
      return finiteFloat32(valueCurveAt(from, to, curve, progress));
    case "linear":
      return mix(from, to, Math.min(1, Math.max(0, progress)));
    case "cubic_bezier":
      return mix(from, to, cubicBezierAt(curve, progress));
  }
}

function mix(from: number, to: number, amount: number): number {
  return Math.fround(
    Math.min(F32_MAX, Math.max(-F32_MAX, from + (to - from) * amount)),
  );
}

function blossom(
  points: readonly number[],
  u: number,
  v: number,
  w: number,
): number {
  const lerp = (a: number, b: number, t: number) => a + (b - a) * t;
  const first = [
    lerp(points[0], points[1], u),
    lerp(points[1], points[2], u),
    lerp(points[2], points[3], u),
  ];
  return lerp(lerp(first[0], first[1], v), lerp(first[1], first[2], v), w);
}

const SETTLE_STEPS = 32;
const stepValue = new Float32Array(1);
const stepBits = new Uint32Array(stepValue.buffer);

/** Mirrors `f32::next_up` (`direction > 0`) and `f32::next_down` (`direction < 0`). */
function stepFloat32(value: number, direction: number): number {
  if (!(direction > 0 || direction < 0) || !Number.isFinite(value))
    return value;
  const up = direction > 0;
  stepValue[0] = value;
  const bits = stepBits[0];
  if ((bits & 0x7fffffff) === 0) stepBits[0] = up ? 1 : 0x80000001;
  else stepBits[0] = bits >>> 31 === (up ? 0 : 1) ? bits + 1 : bits - 1;
  return stepValue[0];
}

/** Mirrors `settle_time_handles`. */
function settleTimeHandles(x1: number, x2: number): [number, number] {
  const rounded: [number, number] = [
    Math.fround(x1 > 0 ? x1 : 0),
    Math.fround(x2 < 1 ? x2 : 1),
  ];
  let [first, second] = rounded;
  for (let step = 0; step < SETTLE_STEPS; step += 1) {
    if (timeHandlesValid(first, second)) return [first, second];
    const apart = 2 * (first - second);
    [first, second] = [
      stepFloat32(first, 1 - second - apart),
      stepFloat32(second, apart - first),
    ];
  }
  if (timeHandlesValid(first, second)) return [first, second];
  const unit = (value: number) => (value > 1 ? 1 : value < 0 ? 0 : value);
  return [unit(rounded[0]), unit(rounded[1])];
}

/**
 * The part of `curve` between linear progress `from` and `to`, rescaled to the unit square so it
 * shows the same output over that part of a segment, as the engine cuts it. Its time coordinates
 * may leave `0..=1`. `undefined` when the output is equal at both ends, which no rescaled curve
 * can show.
 */
export function timingCurveBetween(
  curve: TimingCurve,
  from: number,
  to: number,
): (TimingCurve & { readonly type: "cubic_bezier" }) | undefined {
  const x1 = Math.fround(curve.x1);
  const x2 = Math.fround(curve.x2);
  const at = (progress: number) =>
    progress <= 0 ? 0 : progress >= 1 ? 1 : parameterAt(progress, x1, x2);
  const [u, v] = [at(from), at(to)];
  const part = (p1: number, p2: number) => {
    const points = [0, p1, p2, 1];
    return [
      blossom(points, u, u, u),
      blossom(points, u, u, v),
      blossom(points, u, v, v),
      blossom(points, v, v, v),
    ];
  };
  const x = part(x1, x2);
  const y = part(Math.fround(curve.y1), Math.fround(curve.y2));
  const width = x[3] - x[0];
  const height = y[3] - y[0];
  if (!(width > 0) || height === 0) return undefined;
  const [first, second] = settleTimeHandles(
    (x[1] - x[0]) / width,
    (x[2] - x[0]) / width,
  );
  const result = {
    type: "cubic_bezier",
    x1: shortestFloat32(first),
    y1: shortestFloat32((y[1] - y[0]) / height),
    x2: shortestFloat32(second),
    y2: shortestFloat32((y[2] - y[0]) / height),
  } as const;
  return [result.x1, result.y1, result.x2, result.y2].every(Number.isFinite)
    ? result
    : undefined;
}
