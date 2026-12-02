// Bus automation under timeline edits, mirroring `shift_keys` in `alpha2_eval::edit`.

import { segmentPartBetween } from "./curve-kernel.js";
import {
  keyedValueAt,
  keysWithin,
  materializedKeys,
  type KeyedNumber,
} from "./curve-keys.js";
import { shortestFloat32 } from "./float32.js";
import {
  MAX_KEYFRAMES,
  type Animated,
  type Extrapolation,
  type Interpolation,
  type Keyframe,
} from "./generated/project-schema.js";

type Keys = readonly Keyframe<number>[];
type KeyedAnimation = Extract<Animated<number>, { readonly mode: "keyframes" }>;

/** The edit would write more keyframes than a value holds. */
export const TOO_MANY_KEYS = "too_many_keys";

/** Bus keyframes after an edit, or {@link TOO_MANY_KEYS}. */
export type MovedKeys = Animated<number> | undefined | typeof TOO_MANY_KEYS;

const HOLD: Interpolation = { type: "hold" };
const LINEAR: Interpolation = { type: "linear" };

/**
 * The keys that show the old curve from `from` to `to`, which lie in one segment; none outside
 * every segment (mirrors `part_keys`).
 */
function partKeys(keys: Keys, from: number, to: number): Keyframe<number>[] {
  let next = 0;
  while (next < keys.length && keys[next].time <= from) next += 1;
  const start = keys[next - 1];
  const end = keys[next];
  if (!start || !end) return [];
  if (from === start.time && to === end.time) return [start];
  const span = end.time - start.time;
  const part = segmentPartBetween(
    start.interpolation,
    start.value,
    end.value,
    (from - start.time) / span,
    (to - start.time) / span,
  );
  return [
    {
      time: from,
      value: shortestFloat32(part.from),
      interpolation: part.interpolation,
    },
  ];
}

/** Sorted, disjoint, non-empty `[start, end)` tick ranges. */
type Removal = readonly (readonly [number, number])[];

/** The least and greatest value a property takes; its curve is cut off there. */
type Range = readonly [min: number, max: number];

function shiftOf(tick: number, removal: Removal): number {
  let shift = 0;
  for (const [from, to] of removal)
    shift += to <= tick ? to - from : from < tick ? tick - from : 0;
  return shift;
}

const repeats = (side: Extrapolation) =>
  side === "repeat" || side === "repeat_offset" || side === "ping_pong";

/**
 * The keys an edit works on. A side that repeats, and a `linear` side the edit reaches
 * (`cutBefore`, `cutAfter`), is first written out as keyframes over `0..end`: an edit changes the
 * keyed range a repetition is measured by and leaves no segment to continue a slope from.
 */
function spelledOut(
  animation: KeyedAnimation,
  cutBefore: boolean,
  cutAfter: boolean,
  end: number,
): KeyedNumber | undefined {
  const keyed: KeyedNumber = {
    keyframes: animation.keyframes,
    before: animation.before ?? "hold",
    after: animation.after ?? "hold",
  };
  const reached = (side: Extrapolation, cut: boolean) =>
    repeats(side) || (side === "linear" && cut);
  return (reached(keyed.before, cutBefore) || reached(keyed.after, cutAfter)) &&
    end >= 0
    ? materializedKeys(keyed, 0, end)
    : keyed;
}

function withKeys(
  animation: KeyedAnimation,
  keyed: KeyedNumber,
  moved: Keyframe<number>[],
  [min, max]: Range,
): MovedKeys {
  const keyframes = keysWithin(moved, min, max);
  if (keyframes.length > MAX_KEYFRAMES) return TOO_MANY_KEYS;
  const sides = (name: "before" | "after") =>
    (animation[name] ?? "hold") === keyed[name]
      ? animation[name] === undefined
        ? {}
        : { [name]: animation[name] }
      : keyed[name] === "hold"
        ? {}
        : { [name]: keyed[name] };
  return {
    mode: "keyframes",
    keyframes,
    ...sides("before"),
    ...sides("after"),
  };
}

/**
 * Bus keyframes after `removal` leaves a rippled timeline that ended at `end`: keys inside go,
 * the rest move, the value at each cut is keyed on both sides, and every key takes the part of
 * the old curve up to the next key, with its value inside `range` (mirrors `shift_keys`).
 */
export function closeKeys(
  animation: Animated<number> | undefined,
  removal: Removal,
  end: number,
  range: Range,
): MovedKeys {
  if (animation?.mode !== "keyframes" || !removal.length) return animation;
  if (!animation.keyframes.length) return animation;
  const first = animation.keyframes[0].time;
  const last = animation.keyframes[animation.keyframes.length - 1].time;
  const keyed = spelledOut(
    animation,
    removal.some(([from]) => from <= first),
    removal.some(([, to]) => to > last),
    end,
  );
  if (!keyed) return TOO_MANY_KEYS;
  const old = keyed.keyframes;
  const removed = (tick: number) =>
    removal.some(([from, to]) => from <= tick && tick < to);
  const at: [number, number | undefined][] = [];
  old.forEach((key, index) => {
    if (!removed(key.time)) at.push([key.time, index]);
  });
  for (const [from, to] of removal) {
    if (from - 1 - shiftOf(from - 1, removal) >= 0)
      at.push([from - 1, undefined]);
    at.push([to, undefined]);
  }
  at.sort(
    (a, b) =>
      a[0] - b[0] || Number(a[1] === undefined) - Number(b[1] === undefined),
  );
  const unique = at.filter(
    (entry, index) => index === 0 || at[index - 1][0] !== entry[0],
  );
  const moved = (tick: number) => tick - shiftOf(tick, removal);
  const keyframes = unique.flatMap(([tick, kept], position) => {
    const next = unique[position + 1]?.[0];
    const own = kept === undefined ? undefined : old[kept];
    const acrossACut =
      next !== undefined &&
      removal.some(([from, to]) => tick < from && to <= next);
    const part =
      next === undefined || acrossACut ? [] : partKeys(old, tick, next);
    const interpolation: Interpolation = acrossACut
      ? HOLD
      : part.length
        ? part[0].interpolation
        : !own || own.interpolation.type === "value_bezier"
          ? LINEAR
          : own.interpolation;
    return [
      {
        time: moved(tick),
        value: own
          ? own.value
          : shortestFloat32(keyedValueAt(old, keyed.before, keyed.after, tick)),
        interpolation,
      },
      ...part.slice(1).map((key) => ({ ...key, time: moved(key.time) })),
    ];
  });
  return withKeys(animation, keyed, keyframes, range);
}

/**
 * Bus keyframes after `length` ticks open at `pivot` on a timeline that ended at `end`: keys at
 * or after it move right, and when keys lie on both sides the value at `pivot` is held across the
 * opening, so every moment outside it reads as before.
 */
export function openKeys(
  animation: Animated<number> | undefined,
  pivot: number,
  length: number,
  end: number,
  range: Range,
): MovedKeys {
  if (animation?.mode !== "keyframes" || !length) return animation;
  if (!animation.keyframes.length) return animation;
  const keyed = spelledOut(
    animation,
    pivot <= animation.keyframes[0].time,
    pivot > animation.keyframes[animation.keyframes.length - 1].time,
    end,
  );
  if (!keyed) return TOO_MANY_KEYS;
  const old = keyed.keyframes;
  const before = old.filter((key) => key.time < pivot);
  const after = old.filter((key) => key.time >= pivot);
  const later = (key: Keyframe<number>) => ({
    ...key,
    time: key.time + length,
  });
  const moved = after.map(later);
  if (!before.length || !after.length)
    return withKeys(animation, keyed, [...before, ...moved], range);
  const held = shortestFloat32(
    keyedValueAt(old, keyed.before, keyed.after, pivot),
  );
  const last = before[before.length - 1];
  const leading = partKeys(old, last.time, pivot);
  const keyframes: Keyframe<number>[] = [
    ...before.slice(0, -1),
    { ...last, interpolation: leading[0]?.interpolation ?? last.interpolation },
    ...leading.slice(1),
    { time: pivot, value: held, interpolation: HOLD },
  ];
  if (after[0].time !== pivot) {
    const trailing = partKeys(old, pivot, after[0].time);
    keyframes.push(
      {
        time: pivot + length,
        value: held,
        interpolation: trailing[0]?.interpolation ?? LINEAR,
      },
      ...trailing.slice(1).map(later),
    );
  }
  keyframes.push(...moved);
  return withKeys(animation, keyed, keyframes, range);
}
