/**
 * Keyframe curves for editors.
 *
 * The curve arithmetic (`cubicBezierAt`, `valueCurveAt`, `curveValueAt`, `timeHandlesValid`,
 * `timingCurveBetween`, `valueCurveBetween`, `stepsAt`, `pointsAt`) runs in JavaScript and gives
 * the engine's bits. The services below it are computed in wasm by the evaluator's own code, so a
 * graph editor draws and edits exactly what is rendered: control points, speed, range, keyframes
 * inserted without changing the curve, conversions between timing curves and value curves,
 * computed tangents, and extrapolation written out as keyframes.
 *
 * Times are in ticks, velocities in value per second. Every service throws an `INVALID_INPUT`
 * error for a value a project cannot hold (keyframes out of order, an invalid interpolation, a
 * number that is not finite) and for a time that is not a whole number of ticks.
 */

import type { PictureSize } from "./geometry.js";
import type {
  Animated,
  AnimatedPoint,
  Easing,
  Interpolation,
  Ticks,
} from "./project.js";

export {
  cubicBezierAt,
  curveValueAt,
  pointsAt,
  pointsSlope,
  stepsAt,
  timeHandlesValid,
  timingCurveBetween,
  timingEndSlope,
  valueCurveAt,
  valueCurveBetween,
  wideValueCurveAt,
  wideValueEndSlope,
  type StepsCurve,
  type TimingCurve,
  type ValueCurve,
  type ValueCurvePart,
} from "./curve-kernel.js";

/** The `alpha2/wasm` functions these wrappers use. */
export interface CurvesBinding {
  curveSegments(animationJson: string): string;
  sampleCurve(animationJson: string, times: BigInt64Array): string;
  curveRange(animationJson: string, start: number, end: number): string;
  insertKey(animationJson: string, time: number): string;
  insertPointKey(
    pointJson: string,
    time: number,
    width: number,
    height: number,
  ): string;
  toValueCurves(animationJson: string): string;
  toTimingCurves(animationJson: string): string;
  autoTangents(
    animationJson: string,
    mode: string,
    keys?: BigInt64Array | null,
  ): string;
  curveFromSpeedInfluence(
    seconds: number,
    leaveSpeed: number,
    leaveInfluence: number,
    arriveSpeed: number,
    arriveInfluence: number,
  ): string;
  curveFromSlopes(seconds: number, leave: number, arrive: number): string;
  curveFromHandlePoints(points: Float64Array): string;
  containCurve(interpolationJson: string): string;
  pathAngle(
    pointJson: string,
    time: number,
    width: number,
    height: number,
  ): number;
  easingPreset(name: string): string;
  springEasing(
    mass: number,
    stiffness: number,
    damping: number,
    velocity: number,
    tolerance: number,
    maxPoints: number,
  ): string;
  materializeCurve(animationJson: string, start: number, end: number): string;
}

/** A point of a curve. The time of a control point may fall between ticks. */
export interface CurvePoint {
  readonly time: number;
  readonly value: number;
}

/** One segment of an animated number, from a keyframe to the next. */
export interface CurveSegment {
  /**
   * What draws the segment: the left keyframe's value then a step, a straight line, a
   * `cubic_bezier` timing curve, a `value_bezier` value curve, a `steps` staircase, or a `points`
   * table of straight lines.
   */
  readonly kind: "hold" | "linear" | "timing" | "value" | "steps" | "points";
  readonly start: CurvePoint;
  readonly end: CurvePoint;
  /**
   * The two inner control points of a `timing` or `value` segment, the same for a timing curve
   * and for the value curve that draws the same line; `null` for the other kinds.
   */
  readonly controls: readonly [CurvePoint, CurvePoint] | null;
}

/** An animated number at one time. */
export interface CurveSample {
  /** The value the engine evaluates, before any property's own range is applied. */
  readonly value: number;
  /**
   * Change per second. On a keyframe, at a wrap and at a turn of `ping_pong` it is the velocity
   * the curve arrives with. A vertical tangent gives `Number.MAX_VALUE` with its sign.
   */
  readonly velocity: number;
}

/** A half-open range of ticks, `start` included and `end` not. */
export interface TickRange {
  readonly start: Ticks;
  readonly end: Ticks;
}

/** How {@link autoTangents} chooses the slope at a keyframe. */
export type AutoTangent = "smooth" | "monotone" | "flat" | "linear";

/** A `value_bezier` interpolation. */
export type ValueBezier = Extract<
  Interpolation,
  { readonly type: "value_bezier" }
>;

/** The segments of an animated number, for drawing its curve and handles. Empty when not keyed. */
export function curveSegments(
  binding: CurvesBinding,
  animation: Animated<number>,
): CurveSegment[] {
  return JSON.parse(
    binding.curveSegments(JSON.stringify(animation)),
  ) as CurveSegment[];
}

/** The value and velocity of an animated number at each of `times`, with its extrapolation. */
export function sampleCurve(
  binding: CurvesBinding,
  animation: Animated<number>,
  times: readonly Ticks[],
): CurveSample[] {
  const pairs = JSON.parse(
    binding.sampleCurve(
      JSON.stringify(animation),
      BigInt64Array.from(times, (time) => BigInt(time)),
    ),
  ) as [number, number][];
  return pairs.map(([value, velocity]) => ({ value, velocity }));
}

/**
 * The least and greatest value of an animated number over `range`, with its extrapolation and
 * with what a curve shows between its keyframes.
 */
export function curveRange(
  binding: CurvesBinding,
  animation: Animated<number>,
  range: TickRange,
): [low: number, high: number] {
  return JSON.parse(
    binding.curveRange(JSON.stringify(animation), range.start, range.end),
  ) as [number, number];
}

/**
 * Adds a keyframe at `time` without changing the curve: the segment is cut in two and the new
 * keyframe takes the curve's value there. A `steps` segment becomes `hold` keyframes, one where
 * each value starts.
 *
 * @throws When `time` is on a keyframe or outside the keyframes (a time past an end needs a
 * keyframe of its own), or the value is not keyed or already holds the most keyframes it can.
 */
export function insertKey(
  binding: CurvesBinding,
  animation: Animated<number>,
  time: Ticks,
): Animated<number> {
  return JSON.parse(
    binding.insertKey(JSON.stringify(animation), time),
  ) as Animated<number>;
}

/**
 * Adds a keyframe at `time` to a position without changing its path or its speed along it, in a
 * picture of `size`.
 *
 * @throws As {@link insertKey}, and when the timing curve overshoots at `time` (the position is
 * then off the path between the two keyframes) or a part of it has no timing curve.
 */
export function insertPointKey(
  binding: CurvesBinding,
  position: AnimatedPoint,
  time: Ticks,
  size: PictureSize,
): AnimatedPoint {
  return JSON.parse(
    binding.insertPointKey(
      JSON.stringify(position),
      time,
      size.width,
      size.height,
    ),
  ) as AnimatedPoint;
}

/**
 * Rewrites every `cubic_bezier` and `linear` segment of an animated number as the `value_bezier`
 * that draws the same line. `hold`, `steps` and `points` segments stay.
 */
export function toValueCurves(
  binding: CurvesBinding,
  animation: Animated<number>,
): Animated<number> {
  return JSON.parse(
    binding.toValueCurves(JSON.stringify(animation)),
  ) as Animated<number>;
}

/**
 * Rewrites every `value_bezier` segment of an animated number as the `cubic_bezier` that draws
 * the same line.
 *
 * @throws When a value curve lies between two equal keyframes, which no timing curve can draw.
 */
export function toTimingCurves(
  binding: CurvesBinding,
  animation: Animated<number>,
): Animated<number> {
  return JSON.parse(
    binding.toTimingCurves(JSON.stringify(animation)),
  ) as Animated<number>;
}

/**
 * Writes handles at the keyframes at `keys` (every keyframe when omitted), computed from their
 * neighbours:
 *
 * - `smooth`: the slope from the previous keyframe to the next (Catmull-Rom).
 * - `monotone`: the steepest slope that keeps the curve inside the range of each pair of
 *   neighbouring keyframes.
 * - `flat`: no slope.
 * - `linear`: each side's own straight line.
 *
 * Each segment beside a chosen keyframe becomes an unweighted `value_bezier` that keeps the slope
 * at its other end. `hold` segments stay.
 */
export function autoTangents(
  binding: CurvesBinding,
  animation: Animated<number>,
  mode: AutoTangent,
  keys?: readonly Ticks[],
): Animated<number> {
  return JSON.parse(
    binding.autoTangents(
      JSON.stringify(animation),
      mode,
      keys && BigInt64Array.from(keys, (time) => BigInt(time)),
    ),
  ) as Animated<number>;
}

/** One end of a segment as After Effects shows it. */
export interface SpeedInfluence {
  /** Value per second. */
  readonly speed: number;
  /** Percent of the segment's length. */
  readonly influence: number;
}

/**
 * The value curve of a segment `seconds` long from the speed and influence at each end, by the
 * formula the After Effects scripting community documents: a handle's time is its influence and
 * its value is `speed * influence * seconds`. Not checked against the application.
 *
 * @throws When `seconds` is not positive or a number is not finite.
 */
export function curveFromSpeedInfluence(
  binding: CurvesBinding,
  seconds: number,
  leave: SpeedInfluence,
  arrive: SpeedInfluence,
): ValueBezier {
  return JSON.parse(
    binding.curveFromSpeedInfluence(
      seconds,
      leave.speed,
      leave.influence,
      arrive.speed,
      arrive.influence,
    ),
  ) as ValueBezier;
}

/**
 * The value curve of a segment `seconds` long that leaves at slope `leave` and arrives at slope
 * `arrive`, both in value per second: a cubic Hermite segment, as glTF cubic spline tangents and
 * the unweighted tangents of other tools describe.
 *
 * @throws When `seconds` is not positive or a number is not finite.
 */
export function curveFromSlopes(
  binding: CurvesBinding,
  seconds: number,
  leave: number,
  arrive: number,
): ValueBezier {
  return JSON.parse(
    binding.curveFromSlopes(seconds, leave, arrive),
  ) as ValueBezier;
}

/**
 * The value curve whose four control points are given as (time, value), as tools with weighted
 * handles store them. A handle that reaches past the other keyframe gives a time coordinate the
 * engine does not take; pass the result through {@link containCurve}.
 *
 * @throws When `end` is not after `start` or a number is not finite.
 */
export function curveFromHandlePoints(
  binding: CurvesBinding,
  start: CurvePoint,
  leave: CurvePoint,
  arrive: CurvePoint,
  end: CurvePoint,
): ValueBezier {
  return JSON.parse(
    binding.curveFromHandlePoints(
      Float64Array.from(
        [start, leave, arrive, end].flatMap((point) => [
          point.time,
          point.value,
        ]),
      ),
    ),
  ) as ValueBezier;
}

/**
 * A `value_bezier` with each handle whose time lies outside its segment shortened along its own
 * direction until it lies on the segment's edge; a handle pointing backwards in time collapses
 * onto its keyframe. Any other interpolation is returned as it is.
 */
export function containCurve<T extends Interpolation>(
  binding: CurvesBinding,
  interpolation: T,
): T {
  return JSON.parse(binding.containCurve(JSON.stringify(interpolation))) as T;
}

/**
 * Writes out as keyframes what an animated number's `before` and `after` show over `range`, and
 * sets each side the range reaches to `hold`: copies of the keyframes for every pass of a
 * repeating mode, one keyframe at the range's edge for `linear`.
 *
 * The result shows the old curve inside `range` only: past it a written side holds, and a
 * repeating side the range does not reach repeats all the keyframes there now are.
 *
 * @throws When the result would hold more than `MAX_KEYFRAMES` keyframes.
 */
export function materializeCurve(
  binding: CurvesBinding,
  animation: Animated<number>,
  range: TickRange,
): Animated<number> {
  return JSON.parse(
    binding.materializeCurve(JSON.stringify(animation), range.start, range.end),
  ) as Animated<number>;
}

/**
 * The clockwise angle in degrees of a position's path where the position is at `time`, in a
 * picture of `size`: what `orient: "path"` adds to the rotation. The direction of the spatial
 * curve between keyframes, or of the path of a `path` position; 0 for a position that has no
 * path. It is the path's direction, not the travel's, so a value that backs up keeps pointing
 * forwards; while a keyed position holds, it is the direction the next move starts with.
 */
export function pathAngle(
  binding: CurvesBinding,
  position: AnimatedPoint,
  time: Ticks,
  size: PictureSize,
): number {
  return binding.pathAngle(
    JSON.stringify(position),
    time,
    size.width,
    size.height,
  );
}

/**
 * The easing a name stands for, made by the engine: `linear`, the CSS names (`ease`, `ease-in`,
 * `ease-out`, `ease-in-out`), `step-start`, `step-end`, and `ease-in-`, `ease-out-` or
 * `ease-in-out-` before `sine`, `quad`, `cubic`, `quart`, `quint`, `expo`, `circ`, `back`,
 * `elastic` or `bounce`. The same values as `EASING_PRESETS`, which holds them under camelCase
 * keys.
 *
 * @throws When no easing has the name.
 */
export function easingPreset(binding: CurvesBinding, name: string): Easing {
  return JSON.parse(binding.easingPreset(name)) as Easing;
}

/** A mass on a damped spring, released toward its target. */
export interface Spring {
  /** Above 0; 1 when left out. */
  readonly mass?: number;
  /** The spring constant, above 0. */
  readonly stiffness: number;
  /** The damping coefficient, above 0. */
  readonly damping: number;
  /** The velocity at the start, in distances to the target per second; 0 when left out. */
  readonly velocity?: number;
}

/** A spring's motion as an easing, and how long it lasts. */
export interface SpringEasing {
  /** The motion from 0 to 1 over `settleSeconds`, as a `points` table. */
  readonly easing: Easing;
  /** When the spring last is 0.001 or more from its target, in seconds. */
  readonly settleSeconds: number;
}

/**
 * A spring's motion as a `points` easing over the time it takes to stay within a thousandth of
 * its target; use `settleSeconds` as the length of the segment or transition it eases. The table
 * stays within `tolerance` (0.0005 when left out) of the motion with at most `maxPoints` points
 * (192 when left out, at most `MAX_EASING_POINTS`).
 *
 * @throws When the mass, stiffness or damping is not above 0, a number is not finite, or the
 * spring takes more than 60 seconds to settle.
 */
export function springEasing(
  binding: CurvesBinding,
  spring: Spring,
  options: { readonly tolerance?: number; readonly maxPoints?: number } = {},
): SpringEasing {
  return JSON.parse(
    binding.springEasing(
      spring.mass ?? 1,
      spring.stiffness,
      spring.damping,
      spring.velocity ?? 0,
      options.tolerance ?? 0.0005,
      options.maxPoints ?? 192,
    ),
  ) as SpringEasing;
}
