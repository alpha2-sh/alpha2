// Mirrors `alpha2_eval::keyed`, the scalar keyframe sampler, and `alpha2_eval::curves::materialize`.

import {
  cubicBezierAt,
  partKeysBetween,
  pointsAt,
  pointsSlope,
  reversedPoints,
  reversedTimingCurve,
  reversedValueCurve,
  segmentValueAt,
  steppedKeys,
  stepsAt,
  timingEndSlope,
  valueCurveAt,
  valueEndSlope,
} from "./curve-kernel.js";
import { shortestFloat32 } from "./float32.js";
import {
  MAX_KEYFRAMES,
  type Extrapolation,
  type Interpolation,
  type Keyframe,
} from "./generated/project-schema.js";

type Keys = readonly Keyframe<number>[];

const F32_MAX = 3.4028234663852886e38;

function finiteFloat32(value: number): number {
  return Number.isNaN(value)
    ? 0
    : Math.fround(Math.min(F32_MAX, Math.max(-F32_MAX, value)));
}

const euclid = (value: number, modulus: number) =>
  ((value % modulus) + modulus) % modulus;

/** Mirrors `placed`: where `at` reads inside the keys, or how far beyond a `linear` end. */
function placed(
  start: number,
  end: number,
  at: number,
  before: Extrapolation,
  after: Extrapolation,
): { time: number; passes: number } | { beyond: number } {
  const period = end - start;
  const wraps = after === "repeat" || after === "repeat_offset";
  let side: Extrapolation;
  if (at < start) side = before;
  else if (at > end || (at === end && wraps)) side = after;
  else return { time: at, passes: 0 };
  if (period <= 0) return { time: at < start ? start : end, passes: 0 };
  const offset = euclid(at - start, period);
  switch (side) {
    case "hold":
      return { time: at < start ? start : end, passes: 0 };
    case "linear":
      return { beyond: at - (at < start ? start : end) };
    case "repeat":
      return { time: start + offset, passes: 0 };
    case "repeat_offset":
      return {
        time: start + offset,
        passes: (at - start - offset) / period,
      };
    case "ping_pong": {
      const double = euclid(at - start, 2 * period);
      return {
        time: start + (double <= period ? double : 2 * period - double),
        passes: 0,
      };
    }
  }
}

/** The value inside the keys at `time`, before it is rounded; `exact` on a held or keyed value. */
function inside(keys: Keys, time: number): { wide: number; exact: boolean } {
  let next = 0;
  for (let high = keys.length; next < high;) {
    const middle = (next + high) >> 1;
    if (keys[middle].time <= time) next = middle + 1;
    else high = middle;
  }
  const held = (key: Keyframe<number>) => ({
    wide: Math.fround(key.value),
    exact: true,
  });
  if (next === 0) return held(keys[0]);
  const left = keys[next - 1];
  const right = keys[next];
  if (!right || time === left.time || left.interpolation.type === "hold")
    return held(left);
  const progress = (time - left.time) / (right.time - left.time);
  const [from, to] = [Math.fround(left.value), Math.fround(right.value)];
  const curve = left.interpolation;
  switch (curve.type) {
    case "value_bezier":
      return { wide: valueCurveAt(from, to, curve, progress), exact: false };
    case "linear":
      return { wide: from + (to - from) * progress, exact: false };
    case "cubic_bezier":
      return {
        wide: from + (to - from) * cubicBezierAt(curve, progress),
        exact: false,
      };
    case "steps":
      return {
        wide:
          from +
          (to - from) *
            stepsAt(curve, time - left.time, right.time - left.time),
        exact: false,
      };
    case "points":
      return {
        wide: from + (to - from) * pointsAt(curve.points, progress),
        exact: false,
      };
  }
}

/** The value a `linear` end continues to, `ticks` beyond it. */
function beyond(keys: Keys, ticks: number): { wide: number; exact: boolean } {
  const atEnd = ticks > 0;
  const left = atEnd ? keys[keys.length - 2] : keys[0];
  const right = atEnd ? keys[keys.length - 1] : keys[1];
  const outside = ticks / (right.time - left.time);
  const [from, to] = [Math.fround(left.value), Math.fround(right.value)];
  const edge = atEnd ? to : from;
  const curve = left.interpolation;
  if (curve.type === "value_bezier")
    return {
      wide: edge + valueEndSlope(from, to, curve, atEnd) * outside,
      exact: false,
    };
  const slope =
    curve.type === "hold" || curve.type === "steps"
      ? 0
      : curve.type === "linear"
        ? 1
        : curve.type === "points"
          ? pointsSlope(curve.points, atEnd ? 1 : 0)
          : timingEndSlope(curve, atEnd);
  return slope !== 0
    ? {
        wide: from + (to - from) * ((atEnd ? 1 : 0) + slope * outside),
        exact: false,
      }
    : { wide: edge, exact: true };
}

/**
 * The number the engine samples from `keys` at `tick`, with their extrapolation, as a 32-bit
 * float.
 */
export function keyedValueAt(
  keys: Keys,
  before: Extrapolation,
  after: Extrapolation,
  tick: number,
): number {
  const first = keys[0];
  const last = keys[keys.length - 1];
  if (keys.length < 2) return Math.fround(first.value);
  const place = placed(first.time, last.time, tick, before, after);
  const passes = "beyond" in place ? 0 : place.passes;
  const read =
    "beyond" in place ? beyond(keys, place.beyond) : inside(keys, place.time);
  if (read.exact && passes === 0) return read.wide;
  return finiteFloat32(
    passes === 0
      ? read.wide
      : read.wide +
          passes * (Math.fround(last.value) - Math.fround(first.value)),
  );
}

/** A keyed number with its extrapolation. */
export interface KeyedNumber {
  readonly keyframes: Keys;
  readonly before: Extrapolation;
  readonly after: Extrapolation;
}

type Spelled = [time: number, interpolation: Interpolation, value?: number][];

const HOLD: Interpolation = { type: "hold" };
const LINEAR: Interpolation = { type: "linear" };

function forward(
  spelled: Spelled,
  keys: Keys,
  shift: number,
  wraps: boolean,
): void {
  const count = keys.length;
  keys.slice(0, count - 1).forEach((key, index) => {
    const time = key.time + shift;
    if (!wraps || index + 2 < count) {
      spelled.push([time, key.interpolation]);
      return;
    }
    const last = keys[count - 1];
    const length = last.time - key.time;
    if (length === 1) {
      spelled.push([time, HOLD]);
      return;
    }
    for (const part of partKeysBetween(key, last, key.time, last.time - 1))
      spelled.push([part.time + shift, part.interpolation]);
    spelled.push([time + length - 1, HOLD]);
  });
}

function mirrored(spelled: Spelled, keys: Keys, base: number): void {
  const end = keys[keys.length - 1].time;
  for (let index = keys.length - 1; index > 0; index -= 1) {
    const [left, right] = [keys[index - 1], keys[index]];
    const time = base + end - right.time;
    const curve = left.interpolation;
    switch (curve.type) {
      case "hold":
        spelled.push([time, HOLD]);
        if (right.time - left.time > 1) spelled.push([time + 1, HOLD]);
        break;
      case "steps": {
        spelled.push([time, HOLD]);
        const risers = steppedKeys(left, right, curve, left.time, right.time);
        let next = right.time;
        for (const riser of risers.reverse()) {
          const shown = base + end - next + 1;
          if (shown < base + end - left.time) spelled.push([shown, HOLD]);
          next = riser.time;
        }
        break;
      }
      case "points":
        spelled.push([
          time,
          { type: "points", points: reversedPoints(curve.points) },
        ]);
        break;
      case "linear":
        spelled.push([time, LINEAR]);
        break;
      case "cubic_bezier":
        spelled.push([
          time,
          { type: "cubic_bezier", ...reversedTimingCurve(curve) },
        ]);
        break;
      case "value_bezier":
        spelled.push([
          time,
          { type: "value_bezier", ...reversedValueCurve(curve) },
        ]);
        break;
    }
  }
}

/**
 * What `keyed` shows over the ticks `start..end` before its first and after its last keyframe,
 * written out as keyframes, with each side the range reaches set to `hold`. `undefined` when
 * the result would hold more than `MAX_KEYFRAMES` keyframes.
 */
export function materializedKeys(
  keyed: KeyedNumber,
  start: number,
  end: number,
): KeyedNumber | undefined {
  const { keyframes: keys, before, after } = keyed;
  if (keys.length < 2) return keyed;
  const first = keys[0].time;
  const last = keys[keys.length - 1].time;
  const period = last - first;
  const [from, to] = [start, end - 1];
  if (to < from) return keyed;
  const wraps = after === "repeat" || after === "repeat_offset";
  const reachesBefore = from < first && before !== "hold";
  const reachesAfter =
    after !== "hold" && (to > last || (to === last && wraps));
  const passOf = (tick: number) =>
    (tick - first - euclid(tick - first, period)) / period;
  const spelled: Spelled = [];
  const pass = (mode: Extrapolation, index: number) => {
    if (mode === "ping_pong" && euclid(index, 2) === 1)
      mirrored(spelled, keys, first + index * period);
    else forward(spelled, keys, index * period, mode === "repeat");
  };
  const full = () => spelled.length > MAX_KEYFRAMES;
  if (reachesBefore) {
    if (before === "linear") spelled.push([from, LINEAR]);
    else
      for (let index = passOf(from); index < 0 && !full(); index += 1)
        pass(before, index);
  }
  if (reachesAfter && after !== "linear") {
    for (let index = 0; index <= passOf(to) && !full(); index += 1)
      pass(after, index);
    if (after !== "repeat")
      spelled.push([first + (passOf(to) + 1) * period, LINEAR]);
  } else {
    for (const key of keys.slice(0, -1))
      spelled.push([key.time, key.interpolation]);
    if (reachesAfter) spelled.push([last, LINEAR], [to + 1, LINEAR]);
    else {
      const own = keys[keys.length - 1];
      spelled.push([last, own.interpolation, own.value]);
    }
  }
  if (full()) return undefined;
  return {
    keyframes: spelled
      .filter(([time]) => Number.isSafeInteger(time))
      .map(([time, interpolation, value]) => ({
        time,
        value: shortestFloat32(
          value ?? keyedValueAt(keys, before, after, time),
        ),
        interpolation,
      })),
    before: reachesBefore ? "hold" : before,
    after: reachesAfter ? "hold" : after,
  };
}

/** A Bezier segment as a cubic in (progress, value); mirrors `Cubic`. */
interface Cubic {
  readonly x1: number;
  readonly x2: number;
  readonly from: number;
  readonly leave: number;
  readonly arrive: number;
  readonly to: number;
}

function cubicOf(
  left: Keyframe<number>,
  right: Keyframe<number>,
): Cubic | undefined {
  const [from, to] = [Math.fround(left.value), Math.fround(right.value)];
  const curve = left.interpolation;
  if (curve.type === "cubic_bezier")
    return {
      x1: Math.fround(curve.x1),
      x2: Math.fround(curve.x2),
      from,
      leave: Math.fround(curve.y1) * (to - from),
      arrive: (Math.fround(curve.y2) - 1) * (to - from),
      to,
    };
  if (curve.type !== "value_bezier") return undefined;
  const weighted = curve.x1 != null && curve.x2 != null;
  return {
    x1: weighted ? Math.fround(curve.x1) : 1 / 3,
    x2: weighted ? Math.fround(curve.x2) : 2 / 3,
    from,
    leave: Math.fround(curve.leave),
    arrive: Math.fround(curve.arrive),
    to,
  };
}

/** The parameters strictly inside the segment where the value turns. */
function turnsOf(cubic: Cubic): number[] {
  const change = cubic.to - cubic.from;
  const c = 3 * cubic.leave;
  const b = 3 * (change + cubic.arrive - cubic.leave) - c;
  const a = change - c - b;
  const [qa, qb, qc] = [3 * a, 2 * b, c];
  const roots: number[] = [];
  if (Math.abs(qa) <= Number.EPSILON) {
    if (Math.abs(qb) > Number.EPSILON) roots.push(-qc / qb);
  } else {
    const discriminant = qb * qb - 4 * qa * qc;
    if (discriminant >= 0) {
      const root = Math.sqrt(discriminant);
      roots.push((-qb + root) / (2 * qa), (-qb - root) / (2 * qa));
    }
  }
  return roots.filter((u) => u > 0 && u < 1);
}

function progressAt(cubic: Cubic, u: number): number {
  const c = 3 * cubic.x1;
  const b = 3 * (cubic.x2 - cubic.x1) - c;
  const a = 1 - c - b;
  return ((a * u + b) * u + c) * u;
}

type Side = "below" | "inside" | "above";

/**
 * `keys` with every value inside `min..=max`, showing at every tick what `keys` show there once
 * that range is applied: a segment that ends outside is keyed where it crosses an edge and held
 * at the edge beyond (mirrors `keys_within`).
 */
export function keysWithin(
  keys: Keys,
  min: number,
  max: number,
): Keyframe<number>[] {
  const within = (value: number) =>
    value < min ? min : value > max ? max : value;
  const inside = (value: number) => value >= min && value <= max;
  const key = (
    time: number,
    value: number,
    interpolation: Interpolation,
  ): Keyframe<number> => ({
    time,
    value: shortestFloat32(within(Math.fround(value))),
    interpolation,
  });
  const out: Keyframe<number>[] = [];
  keys.forEach((left, index) => {
    const right = keys[index + 1];
    if (
      !right ||
      left.interpolation.type === "hold" ||
      (inside(Math.fround(left.value)) && inside(Math.fround(right.value)))
    ) {
      out.push(key(left.time, left.value, left.interpolation));
      return;
    }
    const [start, end] = [left.time, right.time];
    const value = (tick: number) => segmentValueAt(left, right, tick);
    const cubic = cubicOf(left, right);
    const corners =
      left.interpolation.type === "points" ? left.interpolation.points : [];
    const turns = (cubic ? turnsOf(cubic) : [])
      .map((u) => start + progressAt(cubic!, u) * (end - start))
      .concat(
        corners.map((point) => start + Math.fround(point.x) * (end - start)),
      )
      .map((time) => Math.min(end, Math.max(start, Math.floor(time))))
      .concat(end)
      .sort((a, b) => a - b);
    const stretches: [number, Side][] = [];
    let from = start;
    for (const turn of turns) {
      if (from > turn) continue;
      const first = (passed: (value: number) => boolean) => {
        let [low, high] = [from, turn + 1];
        while (low < high) {
          const middle = low + Math.floor((high - low) / 2);
          if (passed(value(middle))) high = middle;
          else low = middle + 1;
        }
        return low;
      };
      const rising = value(from) <= value(turn);
      const enters = rising
        ? first((value) => value >= min)
        : first((value) => value <= max);
      const leaves = rising
        ? first((value) => value > max)
        : first((value) => value < min);
      const [before, after]: [Side, Side] = rising
        ? ["below", "above"]
        : ["above", "below"];
      const parts: [number, number, Side][] = [
        [from, enters, before],
        [enters, leaves, "inside"],
        [leaves, turn + 1, after],
      ];
      for (const [first, last, side] of parts)
        if (first < last && stretches[stretches.length - 1]?.[1] !== side)
          stretches.push([first, side]);
      from = turn + 1;
    }
    stretches.forEach(([first, side], position) => {
      const next = stretches[position + 1];
      const last = next ? next[0] - 1 : end;
      if (first === end) return;
      if (side !== "inside" || first === last) {
        out.push(key(first, value(first), HOLD));
        return;
      }
      for (const part of partKeysBetween(left, right, first, last))
        out.push(key(part.time, part.value, part.interpolation));
      if (last !== end) out.push(key(last, value(last), HOLD));
    });
  });
  return out;
}
