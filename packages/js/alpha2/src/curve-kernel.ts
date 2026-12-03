// Mirrors `alpha2_model::easing` and the scalar keyframe sampler of `alpha2_eval`.

import { shortestFloat32 } from "./float32.js";
import type {
  EasingPoint,
  Interpolation,
  Keyframe,
  StepPosition,
} from "./generated/project-schema.js";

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
  return wideValueCurveAt(Math.fround(from), Math.fround(to), curve, progress);
}

/**
 * {@link valueCurveAt} between ends of any size, such as times in ticks, which are not read as
 * 32-bit floats. Mirrors `ValueBezier::value_between`.
 */
export function wideValueCurveAt(
  from: number,
  to: number,
  curve: ValueCurve,
  progress: number,
): number {
  if (progress <= 0) return from;
  if (progress >= 1) return to;
  const u =
    curve.x1 == null || curve.x2 == null
      ? progress
      : parameterAt(progress, Math.fround(curve.x1), Math.fround(curve.x2));
  const leave = Math.fround(curve.leave);
  const change = to - from;
  const c = 3 * leave;
  const b = 3 * (change + Math.fround(curve.arrive) - leave) - c;
  const a = change - c - b;
  return from + ((a * u + b) * u + c) * u;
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
    case "points":
      return mix(from, to, pointsAt(curve.points, progress));
    case "steps": {
      const length = right.time - left.time;
      const elapsed = Math.round(progress * length);
      return mix(
        from,
        to,
        elapsed / length === progress
          ? stepsAt(curve, elapsed, length)
          : stepsAtProgress(curve, progress),
      );
    }
  }
}

/** A `steps` curve: its count and where it rises (`end` when left out). */
export interface StepsCurve {
  readonly count: number;
  readonly position?: StepPosition | null;
}

function wholeQuotient(
  a: number,
  b: number,
  add: number,
  divisor: number,
): number {
  const product = a * b + add;
  if (Number.isSafeInteger(product))
    return (product - (product % divisor)) / divisor;
  return Number((BigInt(a) * BigInt(b) + BigInt(add)) / BigInt(divisor));
}

function stepIndex(steps: StepsCurve, elapsed: number, length: number): number {
  if (elapsed <= 0) return 0;
  return Math.min(
    steps.count - 1,
    wholeQuotient(elapsed, steps.count, 0, length),
  );
}

function stepAmount(steps: StepsCurve, index: number): number {
  switch (steps.position ?? "end") {
    case "end":
      return index / steps.count;
    case "start":
      return (index + 1) / steps.count;
    case "none":
      return index / (steps.count - 1);
    case "both":
      return (index + 1) / (steps.count + 1);
  }
}

/**
 * The output of a `steps` curve on the step that `elapsed` of `length` falls on (whole numbers
 * of one unit, `length` positive), as the engine places a stepped keyframe segment by ticks: a
 * step starts on the first tick at or after its exact time.
 */
export function stepsAt(
  steps: StepsCurve,
  elapsed: number,
  length: number,
): number {
  return stepAmount(steps, stepIndex(steps, elapsed, length));
}

/** Mirrors `Steps::apply`. */
function stepsAtProgress(steps: StepsCurve, progress: number): number {
  if (progress >= 1) return 1;
  if (!(progress >= 0)) return 0;
  return stepAmount(
    steps,
    Math.min(steps.count - 1, Math.floor(progress * steps.count)),
  );
}

function tablePiece(
  points: readonly EasingPoint[],
  progress: number,
): [number, number, number, number] {
  let next = 0;
  for (let high = points.length; next < high;) {
    const middle = (next + high) >> 1;
    if (Math.fround(points[middle].x) <= progress) next = middle + 1;
    else high = middle;
  }
  const before = points[next - 1];
  const after = points[next];
  return [
    before ? Math.fround(before.x) : 0,
    before ? Math.fround(before.y) : 0,
    after ? Math.fround(after.x) : 1,
    after ? Math.fround(after.y) : 1,
  ];
}

/**
 * The output of a `points` curve at linear `progress` (clamped to `0..=1`), bit for bit as the
 * engine's: the straight line between its two neighbours among `(0, 0)`, the points and `(1, 1)`.
 */
export function pointsAt(
  points: readonly EasingPoint[],
  progress: number,
): number {
  if (!(progress > 0)) return 0;
  if (progress >= 1) return 1;
  const [xa, ya, xb, yb] = tablePiece(points, progress);
  return ya + (yb - ya) * ((progress - xa) / (xb - xa));
}

/** Mirrors `easing_points_slope`. */
export function pointsSlope(
  points: readonly EasingPoint[],
  progress: number,
): number {
  const [xa, ya, xb, yb] = tablePiece(
    points,
    progress > 1 ? 1 : progress < 0 ? 0 : progress,
  );
  return (yb - ya) / (xb - xa);
}

function risingPoints(points: readonly (readonly [number, number])[]) {
  const rising: EasingPoint[] = [];
  let previous = 0;
  for (const [x, y] of points) {
    const narrow = Math.fround(x);
    if (!(narrow > previous && narrow < 1)) continue;
    previous = narrow;
    rising.push({
      x: shortestFloat32(narrow),
      y: shortestFloat32(narrowed(y)),
    });
  }
  return rising;
}

/** Mirrors `easing_points_reversed`. */
export function reversedPoints(points: readonly EasingPoint[]): EasingPoint[] {
  return risingPoints(
    [...points]
      .reverse()
      .map((point) => [1 - Math.fround(point.x), 1 - Math.fround(point.y)]),
  );
}

/** Mirrors `easing_points_between`. */
function pointsBetween(
  points: readonly EasingPoint[],
  start: number,
  end: number,
  output: (y: number) => number,
): EasingPoint[] | undefined {
  const inside = points
    .map((point) => [Math.fround(point.x), output(Math.fround(point.y))])
    .filter(([x]) => x > start && x < end)
    .map(([x, y]): [number, number] => [(x - start) / (end - start), y]);
  return inside.every(([, y]) => Number.isFinite(y))
    ? risingPoints(inside)
    : undefined;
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

function narrowed(value: number): number {
  return Math.fround(Math.min(F32_MAX, Math.max(-F32_MAX, value)));
}

function parameterWithin(progress: number, x1: number, x2: number): number {
  return progress <= 0 ? 0 : progress >= 1 ? 1 : parameterAt(progress, x1, x2);
}

/** A part of a `value_bezier` segment: the values at its two ends and the curve between them. */
export interface ValueCurvePart {
  readonly from: number;
  readonly to: number;
  readonly curve: ValueCurve;
}

/**
 * The part of the `value_bezier` segment from `from` to `to` between linear progress `start` and
 * `end`, as the engine cuts it: the values at its two ends as 32-bit floats and the curve between
 * them. An unweighted curve gives an unweighted part. Mirrors `ValueBezier::between`.
 */
export function valueCurveBetween(
  from: number,
  to: number,
  curve: ValueCurve,
  start: number,
  end: number,
): ValueCurvePart {
  const weighted = curve.x1 != null && curve.x2 != null;
  const x1 = weighted ? Math.fround(curve.x1) : 0;
  const x2 = weighted ? Math.fround(curve.x2) : 0;
  const at = (progress: number) =>
    weighted
      ? parameterWithin(progress, x1, x2)
      : progress > 1
        ? 1
        : progress < 0
          ? 0
          : progress;
  const [u, v] = [at(start), at(end)];
  const part = (points: readonly number[]) => [
    blossom(points, u, u, u),
    blossom(points, u, u, v),
    blossom(points, u, v, v),
    blossom(points, v, v, v),
  ];
  const low = narrowed(valueCurveAt(from, to, curve, start));
  const high = narrowed(valueCurveAt(from, to, curve, end));
  const first = Math.fround(from);
  const last = Math.fround(to);
  const y = part([
    first,
    first + Math.fround(curve.leave),
    last + Math.fround(curve.arrive),
    last,
  ]);
  let weights: [number, number] | undefined;
  if (weighted) {
    const x = part([0, x1, x2, 1]);
    const width = x[3] - x[0];
    if (width > 0)
      weights = settleTimeHandles((x[1] - x[0]) / width, (x[2] - x[0]) / width);
  }
  return {
    from: low,
    to: high,
    curve: {
      ...(weights ? { x1: shortestFloat32(weights[0]) } : {}),
      leave: shortestFloat32(narrowed(y[1] - low)),
      ...(weights ? { x2: shortestFloat32(weights[1]) } : {}),
      arrive: shortestFloat32(narrowed(y[2] - high)),
    },
  };
}

/** Mirrors `CubicBezier::reversed`. */
export function reversedTimingCurve(curve: TimingCurve): TimingCurve {
  const [x1, x2] = settleTimeHandles(
    1 - Math.fround(curve.x2),
    1 - Math.fround(curve.x1),
  );
  return {
    x1: shortestFloat32(x1),
    y1: shortestFloat32(1 - Math.fround(curve.y2)),
    x2: shortestFloat32(x2),
    y2: shortestFloat32(1 - Math.fround(curve.y1)),
  };
}

/** Mirrors `ValueBezier::reversed`. */
export function reversedValueCurve(curve: ValueCurve): ValueCurve {
  const weights =
    curve.x1 != null && curve.x2 != null
      ? settleTimeHandles(1 - Math.fround(curve.x2), 1 - Math.fround(curve.x1))
      : undefined;
  return {
    ...(weights ? { x1: shortestFloat32(weights[0]) } : {}),
    leave: curve.arrive,
    ...(weights ? { x2: shortestFloat32(weights[1]) } : {}),
    arrive: curve.leave,
  };
}

function firstLegSlope(
  legs: readonly (readonly [number, number])[],
): number | undefined {
  for (const [run, rise] of legs) if (run > 0) return rise / run;
  return undefined;
}

/** Mirrors `CubicBezier::end_slope`. */
export function timingEndSlope(curve: TimingCurve, atEnd: boolean): number {
  const [x1, y1] = [Math.fround(curve.x1), Math.fround(curve.y1)];
  const [x2, y2] = [Math.fround(curve.x2), Math.fround(curve.y2)];
  return (
    firstLegSlope(
      atEnd
        ? [
            [1 - x2, 1 - y2],
            [1 - x1, 1 - y1],
          ]
        : [
            [x1, y1],
            [x2, y2],
          ],
    ) ?? 1
  );
}

/** Mirrors `ValueBezier::end_slope`. */
export function valueEndSlope(
  from: number,
  to: number,
  curve: ValueCurve,
  atEnd: boolean,
): number {
  return wideValueEndSlope(Math.fround(from), Math.fround(to), curve, atEnd);
}

/** Mirrors `ValueBezier::end_slope_between`. */
export function wideValueEndSlope(
  from: number,
  to: number,
  curve: ValueCurve,
  atEnd: boolean,
): number {
  const weighted = curve.x1 != null && curve.x2 != null;
  const x1 = weighted ? Math.fround(curve.x1) : 1 / 3;
  const x2 = weighted ? Math.fround(curve.x2) : 2 / 3;
  const change = to - from;
  const [leave, arrive] = [Math.fround(curve.leave), Math.fround(curve.arrive)];
  return (
    firstLegSlope(
      atEnd
        ? [
            [1 - x2, -arrive],
            [1 - x1, change - leave],
          ]
        : [
            [x1, leave],
            [x2, change + arrive],
          ],
    ) ?? change
  );
}

/** A part of a segment: the values at its two ends and the interpolation between them. */
export interface SegmentPart {
  readonly from: number;
  readonly to: number;
  readonly interpolation: Interpolation;
}

/**
 * The part of the segment from `from` to `to` between linear progress `start` and `end`: the
 * values the engine samples at its two ends and the interpolation that shows the same curve
 * between them. A timing curve whose part has no rescaled form becomes a value curve. Mirrors
 * `alpha2_eval::curves::part`.
 */
export function segmentPartBetween(
  interpolation: Interpolation,
  from: number,
  to: number,
  start: number,
  end: number,
): SegmentPart {
  const first = Math.fround(from);
  const last = Math.fround(to);
  const eased = (progress: number, amount: (progress: number) => number) =>
    progress <= 0
      ? first
      : progress >= 1
        ? last
        : finiteFloat32(first + (last - first) * amount(progress));
  switch (interpolation.type) {
    case "steps":
    case "points":
      throw new TypeError("a staircase or a table has no single part");
    case "hold":
      return { from: first, to: first, interpolation };
    case "linear":
      return {
        from: eased(start, (progress) => progress),
        to: eased(end, (progress) => progress),
        interpolation,
      };
    case "value_bezier": {
      const part = valueCurveBetween(first, last, interpolation, start, end);
      return {
        from: part.from,
        to: part.to,
        interpolation: { type: "value_bezier", ...part.curve },
      };
    }
    case "cubic_bezier": {
      const amount = (progress: number) =>
        cubicBezierAt(interpolation, progress);
      const [low, high] = [eased(start, amount), eased(end, amount)];
      const cut = timingCurveBetween(interpolation, start, end);
      if (cut && !Object.is(low, high))
        return { from: low, to: high, interpolation: cut };
      const change = last - first;
      const own = valueCurveBetween(
        first,
        last,
        {
          x1: Math.fround(interpolation.x1),
          leave: finiteFloat32(Math.fround(interpolation.y1) * change),
          x2: Math.fround(interpolation.x2),
          arrive: finiteFloat32((Math.fround(interpolation.y2) - 1) * change),
        },
        start,
        end,
      );
      return {
        from: low,
        to: high,
        interpolation: {
          type: "value_bezier",
          ...own.curve,
          leave: shortestFloat32(
            narrowed(own.from + Math.fround(own.curve.leave) - low),
          ),
          arrive: shortestFloat32(
            narrowed(own.to + Math.fround(own.curve.arrive) - high),
          ),
        },
      };
    }
  }
}

/** Mirrors `segment_value`: the number the engine samples at `tick` of the segment. */
export function segmentValueAt(
  left: Keyframe<number>,
  right: Keyframe<number>,
  tick: number,
): number {
  if (tick <= left.time) return Math.fround(left.value);
  if (tick >= right.time) return Math.fround(right.value);
  const curve = left.interpolation;
  if (curve.type !== "steps")
    return curveValueAt(
      left,
      right,
      (tick - left.time) / (right.time - left.time),
    );
  const [from, to] = [Math.fround(left.value), Math.fround(right.value)];
  return finiteFloat32(
    from +
      (to - from) * stepsAt(curve, tick - left.time, right.time - left.time),
  );
}

const HOLD: Interpolation = { type: "hold" };

/** Mirrors `stepped`: the ticks from `from` up to `to` where a staircase shows a new value. */
export function steppedKeys(
  left: Keyframe<number>,
  right: Keyframe<number>,
  steps: StepsCurve,
  from: number,
  to: number,
): Keyframe<number>[] {
  const start = left.time;
  const length = right.time - start;
  const ticks = [from];
  if (from === start && to > start + 1) ticks.push(start + 1);
  const first = stepIndex(steps, from - start, length);
  const last = stepIndex(steps, to - 1 - start, length);
  for (let index = first + 1; index <= last; index += 1) {
    const tick =
      start + wholeQuotient(index, length, steps.count - 1, steps.count);
    if (tick > from && tick < to) ticks.push(tick);
  }
  ticks.sort((a, b) => a - b);
  const keys: Keyframe<number>[] = [];
  let previous: number | undefined;
  let shown: number | undefined;
  for (const tick of ticks) {
    if (tick === previous) continue;
    previous = tick;
    const value = segmentValueAt(left, right, tick);
    if (shown !== undefined && Object.is(shown, value)) continue;
    shown = value;
    keys.push({
      time: tick,
      value: shortestFloat32(value),
      interpolation: HOLD,
    });
  }
  return keys;
}

function tablePart(
  left: Keyframe<number>,
  right: Keyframe<number>,
  points: readonly EasingPoint[],
  from: number,
  to: number,
): Keyframe<number>[] {
  const length = right.time - left.time;
  const progress = (tick: number) => (tick - left.time) / length;
  const low = segmentValueAt(left, right, from);
  const high = segmentValueAt(left, right, to);
  const key = (tick: number, interpolation: Interpolation) => ({
    time: tick,
    value: shortestFloat32(segmentValueAt(left, right, tick)),
    interpolation,
  });
  const first = Math.fround(left.value);
  const change = Math.fround(right.value) - first;
  const rise = high - low;
  const table = Object.is(low, high)
    ? undefined
    : pointsBetween(
        points,
        progress(from),
        progress(to),
        (y) => (first + change * y - low) / rise,
      );
  if (table) return [key(from, { type: "points", points: table })];
  const ticks = [from];
  for (const point of points) {
    const tick = Math.floor(left.time + Math.fround(point.x) * length);
    for (const near of [tick, tick + 1])
      if (near > from && near < to) ticks.push(near);
  }
  ticks.sort((a, b) => a - b);
  return ticks
    .filter((tick, index) => index === 0 || ticks[index - 1] !== tick)
    .map((tick) => key(tick, { type: "linear" }));
}

/**
 * The keyframes that show the segment from `left` to `right` from tick `from` up to tick `to`:
 * one at `from`, and those a `steps` or level `points` part needs after it (mirrors
 * `part_keys`).
 */
export function partKeysBetween(
  left: Keyframe<number>,
  right: Keyframe<number>,
  from: number,
  to: number,
): Keyframe<number>[] {
  if (from === left.time && to === right.time) return [left];
  const curve = left.interpolation;
  if (curve.type === "steps") return steppedKeys(left, right, curve, from, to);
  if (curve.type === "points")
    return tablePart(left, right, curve.points, from, to);
  const span = right.time - left.time;
  const part = segmentPartBetween(
    curve,
    left.value,
    right.value,
    (from - left.time) / span,
    (to - left.time) / span,
  );
  return [
    {
      time: from,
      value: shortestFloat32(part.from),
      interpolation: part.interpolation,
    },
  ];
}
