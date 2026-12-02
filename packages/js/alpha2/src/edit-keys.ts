// Bus automation under timeline edits, mirroring `shift_keys` in `alpha2_eval::edit`.

import { curveValueAt, timingCurveBetween } from "./curve-kernel.js";
import { shortestFloat32 } from "./float32.js";
import type {
  Animated,
  Interpolation,
  Keyframe,
} from "./generated/project-schema.js";

type Keys = readonly Keyframe<number>[];

/** The value of keyframes `keys` at `tick` (mirrors the scalar keyframe sampler). */
function valueAt(keys: Keys, tick: number): number {
  let next = 0;
  for (let high = keys.length; next < high;) {
    const middle = (next + high) >> 1;
    if (keys[middle].time <= tick) next = middle + 1;
    else high = middle;
  }
  if (next === 0) return Math.fround(keys[0].value);
  const left = keys[next - 1];
  const right = keys[next];
  if (!right || tick === left.time) return Math.fround(left.value);
  return curveValueAt(
    left,
    right,
    (tick - left.time) / (right.time - left.time),
  );
}

/** The interpolation showing the old curve from `from` to `to` (mirrors `part_of_curve`). */
function partOfCurve(
  keys: Keys,
  from: number,
  to: number,
): Interpolation | undefined {
  let next = 0;
  while (next < keys.length && keys[next].time <= from) next += 1;
  const start = keys[next - 1];
  const end = keys[next];
  if (!start || !end) return undefined;
  const interpolation = start.interpolation;
  if (interpolation.type !== "cubic_bezier") return interpolation;
  if (from === start.time && to === end.time) return interpolation;
  const span = end.time - start.time;
  return (
    timingCurveBetween(
      interpolation,
      (from - start.time) / span,
      (to - start.time) / span,
    ) ?? {
      type: "linear",
    }
  );
}

/** Sorted, disjoint, non-empty `[start, end)` tick ranges. */
type Removal = readonly (readonly [number, number])[];

function shiftOf(tick: number, removal: Removal): number {
  let shift = 0;
  for (const [from, to] of removal)
    shift += to <= tick ? to - from : from < tick ? tick - from : 0;
  return shift;
}

/**
 * Bus keyframes after `removal` leaves a rippled timeline: keys inside go, the rest move, the
 * value at each cut is keyed on both sides, and every key takes the part of the old curve up to
 * the next key (mirrors `shift_keys`).
 */
export function closeKeys(
  animation: Animated<number> | undefined,
  removal: Removal,
): Animated<number> | undefined {
  if (animation?.mode !== "keyframes" || !removal.length) return animation;
  const old = animation.keyframes;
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
  const keyframes = unique.map(([tick, kept], position): Keyframe<number> => {
    const next = unique[position + 1]?.[0];
    const own = kept === undefined ? undefined : old[kept].interpolation;
    const interpolation: Interpolation =
      next === undefined
        ? (own ?? { type: "linear" })
        : removal.some(([from, to]) => tick < from && to <= next)
          ? { type: "hold" }
          : (partOfCurve(old, tick, next) ?? own ?? { type: "linear" });
    return {
      time: tick - shiftOf(tick, removal),
      value:
        kept === undefined
          ? shortestFloat32(valueAt(old, tick))
          : old[kept].value,
      interpolation,
    };
  });
  return { ...animation, keyframes };
}

/**
 * Bus keyframes after `length` ticks open at `pivot`: keys at or after it move right, and when
 * keys lie on both sides the value at `pivot` is held across the opening, so every moment outside
 * it reads as before.
 */
export function openKeys(
  animation: Animated<number> | undefined,
  pivot: number,
  length: number,
): Animated<number> | undefined {
  if (animation?.mode !== "keyframes" || !length) return animation;
  const old = animation.keyframes;
  const before = old.filter((key) => key.time < pivot);
  const after = old.filter((key) => key.time >= pivot);
  const moved = after.map((key) => ({ ...key, time: key.time + length }));
  if (!before.length || !after.length)
    return { ...animation, keyframes: [...before, ...moved] };
  const held = shortestFloat32(valueAt(old, pivot));
  const last = before[before.length - 1];
  const head = before.slice(0, -1);
  const keyframes: Keyframe<number>[] = [
    ...head,
    {
      ...last,
      interpolation: partOfCurve(old, last.time, pivot) ?? last.interpolation,
    },
    { time: pivot, value: held, interpolation: { type: "hold" } },
  ];
  if (after[0].time === pivot) keyframes.push(...moved);
  else
    keyframes.push(
      {
        time: pivot + length,
        value: held,
        interpolation: partOfCurve(old, pivot, after[0].time) ?? {
          type: "linear",
        },
      },
      ...moved,
    );
  return { ...animation, keyframes };
}
