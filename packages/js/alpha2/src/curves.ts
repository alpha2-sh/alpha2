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
 * The time services at the end do the same for a clip's time map: a time curve made from speeds,
 * its source time and speed at a time, its control points, a keyframe inserted, computed
 * tangents, and where a clip shows a source time.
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
  FrameRate,
  Interpolation,
  Ticks,
  TimeMap,
  TimeRange,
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
  pathToKeys(
    pointJson: string,
    start: number,
    end: number,
    width: number,
    height: number,
  ): string;
  timeCurveFromSpeeds(sourceStart: number, pointsJson: string): string;
  sampleTimeCurve(
    clipJson: string,
    frameRateNum: number,
    frameRateDen: number,
    times: BigInt64Array,
  ): string;
  timeCurveSegments(timeMapJson: string): string;
  clipStretches(
    clipJson: string,
    frameRateNum: number,
    frameRateDen: number,
  ): string;
  insertTimeKey(timeMapJson: string, time: number): string;
  timeAutoTangents(
    timeMapJson: string,
    mode: string,
    keys?: BigInt64Array | null,
  ): string;
  clipSourceTimes(
    clipJson: string,
    frameRateNum: number,
    frameRateDen: number,
    times: BigInt64Array,
  ): string;
  clipTimelineRanges(
    clipJson: string,
    frameRateNum: number,
    frameRateDen: number,
    ranges: BigInt64Array,
  ): string;
  clipTimelineTimes(
    clipJson: string,
    frameRateNum: number,
    frameRateDen: number,
    instants: BigInt64Array,
  ): string;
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
 * Position keyframes that show what a position on a path (`mode: "path"`) shows over `range`, in a
 * picture of `size`: the same path at the same speed, as an editor's "convert to keyframes".
 *
 * Next to a cut, where the distance turns back or passes a vertex between two ticks, the result is
 * off by at most the travel of one tick. Both sides of the result hold. A keyed position points the
 * way it travels, so where the distance backs up, `orient: "path"` turns half a turn from what the
 * path position shows. A constant distance gives a constant position.
 *
 * @throws When `position` is not on a path, its distance is bound to data, or the result would hold
 * more than `MAX_KEYFRAMES` keyframes.
 */
export function pathToKeys(
  binding: CurvesBinding,
  position: AnimatedPoint,
  range: TickRange,
  size: PictureSize,
): AnimatedPoint {
  return JSON.parse(
    binding.pathToKeys(
      JSON.stringify(position),
      range.start,
      range.end,
      size.width,
      size.height,
    ),
  ) as AnimatedPoint;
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

/** A `curve` time map: source time keyed over timeline time. */
export type TimeCurve = Extract<TimeMap, { type: "curve" }>;

/** The parts of a clip the time services read. `time_map` is `forward` when left out. */
export interface ClipTime {
  readonly timeline_range: TimeRange;
  readonly source_range: TimeRange;
  readonly time_map?: TimeMap;
}

/** A playback speed at a timeline time: 1 is the source's own speed, 0 holds, below 0 is backward. */
export interface SpeedPoint {
  readonly time: Ticks;
  readonly speed: number;
}

/** A time curve made from speeds. */
export interface SpeedCurve {
  /** The curve, with `linear` ends: the first and last speeds go on outside the points. */
  readonly timeMap: TimeCurve;
  /** The least and greatest source time the curve names between its points. */
  readonly reach: readonly [least: Ticks, greatest: Ticks];
}

/** A clip's time map at one timeline time. */
export interface TimeCurveSample {
  /**
   * The source time the map names, in ticks. A curve's and a forward clip's are not rounded to a
   * tick, and a curve's is not held inside the source range.
   */
  readonly sourceTime: number;
  /**
   * Source ticks per timeline tick: 1 is the source's own speed. Where the map has a corner it is
   * the speed the map arrives with. A vertical tangent gives `Number.MAX_VALUE` with its sign.
   */
  readonly speed: number;
}

/** A span of a clip's timeline over which its picture's source time moves one way. */
export interface ClipStretch {
  /** Its first tick. */
  readonly from: Ticks;
  /** One past its last tick. */
  readonly to: Ticks;
  readonly direction: "rising" | "falling" | "still";
  /** The least source tick shown in it. */
  readonly low: Ticks;
  /** The greatest source tick shown in it. */
  readonly high: Ticks;
}

function clipJson(clip: ClipTime): string {
  return JSON.stringify({
    timeline_range: clip.timeline_range,
    source_range: clip.source_range,
    time_map: clip.time_map ?? { type: "forward" },
  });
}

function tickArray(times: readonly Ticks[]): BigInt64Array {
  return BigInt64Array.from(times, (time) => BigInt(time));
}

/**
 * The time curve of a speed that is linear between `points`, playing `sourceStart` at the first
 * point's time. Two points at one time are a jump in speed. Each keyframe holds the integral of
 * the speed from the first point, rounded down to a tick, and between keyframes the curve stays
 * within one tick of that integral. A ramp is one unweighted `value_bezier` segment; a ramp over
 * very long source times is cut into several.
 *
 * @throws When the points lie at fewer than two times or are out of order, or the curve reaches
 * a source time beyond ticks.
 */
export function timeCurveFromSpeeds(
  binding: CurvesBinding,
  sourceStart: Ticks,
  points: readonly SpeedPoint[],
): SpeedCurve {
  return JSON.parse(
    binding.timeCurveFromSpeeds(
      sourceStart,
      JSON.stringify(points.map(({ time, speed }) => ({ time, speed }))),
    ),
  ) as SpeedCurve;
}

/**
 * The source time and speed of a clip at each of `times`, for any time map: a forward clip
 * reports the ratio of its two lengths, a reversed clip that ratio below zero, a freeze 0, a loop
 * 1 (-1 on the returning passes of a ping-pong) and a curve its slope.
 *
 * @throws When the clip's time map is not valid on its ranges.
 */
export function sampleTimeCurve(
  binding: CurvesBinding,
  clip: ClipTime,
  frameRate: FrameRate,
  times: readonly Ticks[],
): TimeCurveSample[] {
  const pairs = JSON.parse(
    binding.sampleTimeCurve(
      clipJson(clip),
      frameRate.num,
      frameRate.den,
      tickArray(times),
    ),
  ) as [number, number][];
  return pairs.map(([sourceTime, speed]) => ({ sourceTime, speed }));
}

/**
 * The segments of a time curve, for drawing it and its handles: values are source times in
 * ticks. Empty for a time map that is not a curve.
 */
export function timeCurveSegments(
  binding: CurvesBinding,
  timeMap: TimeMap,
): CurveSegment[] {
  return JSON.parse(
    binding.timeCurveSegments(JSON.stringify(timeMap)),
  ) as CurveSegment[];
}

/**
 * The stretches of a clip in timeline order; together they cover the clip. Pictures of a
 * reversed clip are mirrored by project frames at `frameRate`.
 *
 * @throws When the clip's time map is not valid on its ranges.
 */
export function clipStretches(
  binding: CurvesBinding,
  clip: ClipTime,
  frameRate: FrameRate,
): ClipStretch[] {
  return JSON.parse(
    binding.clipStretches(clipJson(clip), frameRate.num, frameRate.den),
  ) as ClipStretch[];
}

/**
 * Adds a keyframe at `time` to a time curve, cutting the segment it falls in as
 * {@link insertKey} cuts a number's. The new keyframe holds the source tick the curve shows at
 * `time`, so between the keyframes the curve names source times within one tick of those it
 * named. A `time` that already has a keyframe changes nothing.
 *
 * @throws When `time` is before the first keyframe or after the last, whatever the curve does
 * there, or the curve already holds the most keyframes it can.
 */
export function insertTimeKey(
  binding: CurvesBinding,
  timeMap: TimeCurve,
  time: Ticks,
): TimeCurve {
  return JSON.parse(
    binding.insertTimeKey(JSON.stringify(timeMap), time),
  ) as TimeCurve;
}

/**
 * Writes `value_bezier` handles, in source ticks, at the chosen keyframes of a time curve (every
 * keyframe when `keys` is left out) from their neighbours, by the modes of {@link autoTangents}.
 * `monotone` keeps a run of rising keyframes rising, so a ramp between them does not play
 * backward at any time.
 */
export function timeAutoTangents(
  binding: CurvesBinding,
  timeMap: TimeCurve,
  mode: AutoTangent,
  keys?: readonly Ticks[],
): TimeCurve {
  return JSON.parse(
    binding.timeAutoTangents(
      JSON.stringify(timeMap),
      mode,
      keys && tickArray(keys),
    ),
  ) as TimeCurve;
}

/**
 * The source tick a clip's picture shows at each of `times`; `null` for a time that maps
 * beyond what ticks hold.
 *
 * @throws When the clip's time map is not valid on its ranges.
 */
export function clipSourceTimes(
  binding: CurvesBinding,
  clip: ClipTime,
  frameRate: FrameRate,
  times: readonly Ticks[],
): (Ticks | null)[] {
  return JSON.parse(
    binding.clipSourceTimes(
      clipJson(clip),
      frameRate.num,
      frameRate.den,
      tickArray(times),
    ),
  ) as (Ticks | null)[];
}

/**
 * For each of `ranges` of source time, the timeline ranges at which a clip's picture shows a
 * source time inside it, in timeline order and disjoint; `null` for a range beyond ticks.
 *
 * @throws When the clip's time map is not valid on its ranges.
 */
export function clipTimelineRanges(
  binding: CurvesBinding,
  clip: ClipTime,
  frameRate: FrameRate,
  ranges: readonly TickRange[],
): (TickRange[] | null)[] {
  return JSON.parse(
    binding.clipTimelineRanges(
      clipJson(clip),
      frameRate.num,
      frameRate.den,
      tickArray(ranges.flatMap((range) => [range.start, range.end])),
    ),
  ) as (TickRange[] | null)[];
}

/**
 * For each of `instants` of source time, the timeline times at which a clip's picture reaches
 * it: per stretch that passes it, the first tick at which the shown time has reached it in that
 * stretch's direction. A freeze reaches nothing.
 *
 * @throws When the clip's time map is not valid on its ranges.
 */
export function clipTimelineTimes(
  binding: CurvesBinding,
  clip: ClipTime,
  frameRate: FrameRate,
  instants: readonly Ticks[],
): Ticks[][] {
  return JSON.parse(
    binding.clipTimelineTimes(
      clipJson(clip),
      frameRate.num,
      frameRate.den,
      tickArray(instants),
    ),
  ) as Ticks[][];
}
