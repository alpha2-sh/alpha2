import {
  cubicBezierAt,
  pointsAt,
  pointsSlope,
  timingEndSlope,
  wideValueCurveAt,
  wideValueEndSlope,
} from "alpha2/curves";
import type { Clip, TimeKeyframe, TimeMap } from "alpha2/project";
import { TICKS_PER_SECOND } from "alpha2/project";

/** A frame rate as the document holds it. */
export interface FrameRateValue {
  readonly num: number;
  readonly den: number;
}

/**
 * The source instant `clip`'s picture shows at timeline tick `tick`, as the engine draws it
 * (`picture_source_time` in alpha2-eval). With `e` the ticks since the clip starts, `T` its
 * timeline length, `S` its source length, and `F` one frame at `frameRate`:
 *
 * - forward: `floor(e*S/T)` past the source start;
 * - reverse: the forward instant as long after the clip's start as the next project frame starts
 *   before its end, less the time into the frame (clamped to the source start). A reversed clip of
 *   whole frames shows the forward clip's frames in opposite order at the same instants;
 * - freeze: its instant;
 * - a repeating loop: `e mod S` past the source start;
 * - a ping-pong loop: the same on even passes, mirrored by frame on odd ones;
 * - a curve: the source time its keyframes name at the tick (`TimeCurve::shown` in alpha2-eval),
 *   rounded down to a tick and held inside the source range.
 *
 * A clip with an empty range reads its source start, and so does a curve whose value there is
 * too large to be a tick.
 */
export function clipSourceTime(
  clip: Clip,
  tick: number,
  frameRate: FrameRateValue,
): number {
  const { timeline, source, span, length, per, frame } = parts(clip, frameRate);
  const map = clip.time_map ?? { type: "forward" };
  if (map.type === "freeze") return map.source_time;
  if (span <= 0n || length <= 0n) return Number(source);
  if (map.type === "curve") {
    const shown = curveTick(map, BigInt(Math.floor(tick)));
    if (shown === undefined) return Number(source);
    const last = source + span - 1n;
    return Number(shown < source ? source : shown > last ? last : shown);
  }
  const elapsed = BigInt(Math.floor(tick)) - timeline;
  let offset: bigint;
  if (map.type === "reverse")
    offset = mirrored(timeline, length, elapsed, span, frame, per);
  else if (map.type === "loop") {
    const within = euclid(elapsed, span);
    const pass = floorDiv(elapsed, span);
    offset =
      map.mode === "ping_pong" && euclid(pass, 2n) === 1n
        ? mirrored(timeline + pass * span, span, within, span, frame, per)
        : within;
  } else offset = floorDiv(elapsed * span, length);
  return Number(source + offset);
}

/**
 * The first timeline tick at which `clip`'s picture shows source time `time` (rounded up), or
 * where it never shows exactly that, the first that passes it in the direction of play. The
 * inverse of {@link clipSourceTime} on a clip's first pass. A freeze shows its instant from its
 * start.
 *
 * `undefined` for a curve, which may show a source time in several stretches or in none;
 * `clipTimelineTimes` in `alpha2/curves` answers for each stretch.
 */
export function clipTimelineTime(
  clip: Clip,
  time: number,
  frameRate: FrameRateValue,
): number | undefined {
  const { timeline, source, span, length, per, frame } = parts(clip, frameRate);
  const map = clip.time_map ?? { type: "forward" };
  if (map.type === "curve") return undefined;
  if (map.type === "freeze" || span <= 0n || length <= 0n)
    return Number(timeline);
  const k = BigInt(Math.ceil(time)) - source;
  let elapsed: bigint;
  if (map.type === "loop") elapsed = k;
  else if (map.type === "reverse") {
    // The mirrored instant never rises with `e`; binary-search the first `e` showing `k` or before.
    let low = 0n;
    let high = length;
    while (low < high) {
      const middle = (low + high) / 2n;
      if (mirrored(timeline, length, middle, span, frame, per) <= k)
        high = middle;
      else low = middle + 1n;
    }
    elapsed = low;
  } else elapsed = ceilDiv(k * length, span);
  return Number(timeline + elapsed);
}

type TimeCurveMap = Extract<TimeMap, { type: "curve" }>;

const I64_MIN = -(2n ** 63n);
const I64_MAX = 2n ** 63n - 1n;

function curveTick(map: TimeCurveMap, at: bigint): bigint | undefined {
  const keys = map.keyframes;
  if (keys.length === 0) return undefined;
  const first = keys[0];
  const last = keys[keys.length - 1];
  const start = BigInt(first.time);
  const end = BigInt(last.time);
  const period = end - start;
  const after = map.after ?? "hold";
  const wraps = after === "repeat" || after === "repeat_offset";
  const side =
    at < start
      ? (map.before ?? "hold")
      : at > end || (at === end && wraps)
        ? after
        : undefined;
  let time = at;
  let passes = 0n;
  if (side !== undefined) {
    if (period <= 0n || side === "hold") time = at < start ? start : end;
    else if (side === "linear")
      return inTicks(continuedTick(keys, at - (at < start ? start : end)));
    else if (side === "ping_pong") {
      const offset = euclid(at - start, 2n * period);
      time = start + (offset <= period ? offset : 2n * period - offset);
    } else {
      time = start + euclid(at - start, period);
      if (side === "repeat_offset") passes = floorDiv(at - start, period);
    }
  }
  let next = 0;
  for (let high = keys.length; next < high;) {
    const middle = (next + high) >> 1;
    if (BigInt(keys[middle].time) <= time) next = middle + 1;
    else high = middle;
  }
  const rise = BigInt(last.source_time) - BigInt(first.source_time);
  if (next >= keys.length)
    return inTicks(BigInt(last.source_time) + passes * rise);
  const left = keys[Math.max(0, next - 1)];
  const value = segmentTick(left, keys[next], time - BigInt(left.time));
  return value === undefined ? undefined : inTicks(value + passes * rise);
}

function inTicks(value: bigint | undefined): bigint | undefined {
  return value !== undefined && value >= I64_MIN && value <= I64_MAX
    ? value
    : undefined;
}

function whole(value: number): bigint | undefined {
  return Number.isFinite(value) ? BigInt(Math.floor(value)) : undefined;
}

function segmentTick(
  left: TimeKeyframe,
  right: TimeKeyframe,
  elapsed: bigint,
): bigint | undefined {
  const from = BigInt(left.source_time);
  if (elapsed === 0n) return from;
  const change = BigInt(right.source_time) - from;
  const length = BigInt(right.time) - BigInt(left.time);
  const curve = left.interpolation;
  const progress = Number(elapsed) / Number(length);
  const amount = (amount: number) =>
    whole(Number(from) + Number(change) * amount);
  switch (curve.type) {
    case "hold":
      return from;
    case "linear":
      return from + floorDiv(elapsed * change, length);
    case "steps": {
      const count = BigInt(curve.count);
      const reached = floorDiv(elapsed * count, length);
      const index =
        reached < 0n ? 0n : reached > count - 1n ? count - 1n : reached;
      const position = curve.position ?? "end";
      const rises =
        position === "end" || position === "none" ? index : index + 1n;
      const of =
        position === "none"
          ? count - 1n
          : position === "both"
            ? count + 1n
            : count;
      return from + floorDiv(rises * change, of);
    }
    case "cubic_bezier":
      return amount(cubicBezierAt(curve, progress));
    case "points":
      return amount(pointsAt(curve.points, progress));
    case "value_bezier":
      return whole(
        wideValueCurveAt(Number(from), Number(from + change), curve, progress),
      );
  }
}

function continuedTick(
  keys: readonly TimeKeyframe[],
  ticks: bigint,
): bigint | undefined {
  const atEnd = ticks > 0n;
  const count = keys.length;
  const [left, right] =
    atEnd && count >= 2
      ? [keys[count - 2], keys[count - 1]]
      : [keys[0], keys[Math.min(1, count - 1)]];
  const from = left.source_time;
  const to = right.source_time;
  const edge = atEnd ? to : from;
  const length = BigInt(right.time) - BigInt(left.time);
  if (length <= 0n) return BigInt(edge);
  const curve = left.interpolation;
  if (curve.type === "linear")
    return BigInt(edge) + floorDiv(ticks * (BigInt(to) - BigInt(from)), length);
  const outside = Number(ticks) / Number(length);
  if (curve.type === "value_bezier")
    return whole(edge + wideValueEndSlope(from, to, curve, atEnd) * outside);
  const slope =
    curve.type === "cubic_bezier"
      ? timingEndSlope(curve, atEnd)
      : curve.type === "points"
        ? pointsSlope(curve.points, atEnd ? 1 : 0)
        : 0;
  return whole(
    slope !== 0
      ? from + (to - from) * ((atEnd ? 1 : 0) + slope * outside)
      : edge,
  );
}

function parts(clip: Clip, frameRate: FrameRateValue) {
  const timeline = BigInt(clip.timeline_range.start);
  const source = BigInt(clip.source_range.start);
  return {
    timeline,
    source,
    length: BigInt(clip.timeline_range.end) - timeline,
    span: BigInt(clip.source_range.end) - source,
    frame: BigInt(TICKS_PER_SECOND) * BigInt(frameRate.den),
    per: BigInt(frameRate.num),
  };
}

/**
 * The forward offset `floor(e' * scale / length)` the mirror of `elapsed` shows within `length`
 * ticks from timeline tick `start`, by project frames of `frame / per` ticks (alpha2-eval's
 * `Mirror::offset`), clamped at zero. Before the window it is that of its first tick. `e'` is the
 * time from the start of the next frame to the end less the time into the frame; in a window of
 * whole frames, the start of the mirrored frame less that time.
 */
function mirrored(
  start: bigint,
  length: bigint,
  elapsed: bigint,
  scale: bigint,
  frame: bigint,
  per: bigint,
): bigint {
  const startOf = (k: bigint) => floorDiv(k * frame, per);
  const frameOf = (tick: bigint) => floorDiv((tick + 1n) * per - 1n, frame);
  const end = start + length;
  const tick = start + (elapsed < 0n ? 0n : elapsed);
  const k = frameOf(tick);
  const first = frameOf(start);
  const afterLast = frameOf(end);
  const wholeFrames = startOf(first) === start && startOf(afterLast) === end;
  const frameStart = wholeFrames
    ? startOf(first + afterLast - k - 1n) - start
    : end - startOf(k + 1n);
  const position = frameStart - (tick - startOf(k));
  if (position <= 0n) return 0n;
  return floorDiv(position * scale, length);
}

function floorDiv(value: bigint, divisor: bigint): bigint {
  const quotient = value / divisor;
  return value % divisor !== 0n && value < 0n !== divisor < 0n
    ? quotient - 1n
    : quotient;
}

function ceilDiv(value: bigint, divisor: bigint): bigint {
  return -floorDiv(-value, divisor);
}

function euclid(value: bigint, divisor: bigint): bigint {
  const remainder = value % divisor;
  return remainder < 0n ? remainder + divisor : remainder;
}
