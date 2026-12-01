import type { Animated } from "alpha2/project";
import { EditorError } from "./document.js";

export { cubicBezierAt, curveValueAt, valueCurveAt } from "alpha2/curves";

type Keyframes<T> = Extract<Animated<T>, { mode: "keyframes" }>;
type Keyframe<T> = Keyframes<T>["keyframes"][number];
/** How a keyframe eases to the next one. */
export type Interpolation = Keyframe<unknown>["interpolation"];

/** Common easing curves, as CSS names them. */
export const EASINGS = {
  ease_in: { type: "cubic_bezier", x1: 0.42, y1: 0, x2: 1, y2: 1 },
  ease_out: { type: "cubic_bezier", x1: 0, y1: 0, x2: 0.58, y2: 1 },
  ease_in_out: { type: "cubic_bezier", x1: 0.42, y1: 0, x2: 0.58, y2: 1 },
} as const satisfies Record<string, Interpolation>;

function keyed<T>(value: Animated<T>): Keyframes<T> {
  if (value.mode === "data")
    throw new EditorError(
      "data_bound",
      `The value follows data set ${value.data}; bake it to edit its keyframes`,
      "keyframes",
      value.data,
    );
  if (value.mode !== "keyframes") throw new Error("the value has no keyframes");
  return value;
}

function keyframesOf<T>(value: Animated<T>): Keyframe<T>[] {
  return [...keyed(value).keyframes];
}

function indexAt<T>(keys: readonly Keyframe<T>[], time: number): number {
  const index = keys.findIndex((key) => key.time === time);
  if (index < 0) throw new Error(`no keyframe at ${time}`);
  return index;
}

/**
 * The keyframe at `from` moved to `to`, clamped a tick inside its neighbours so keyframe order
 * never changes. Returns the value and where the keyframe landed. Like the other
 * keyframe-editing functions below, it keeps the value's `before` and `after`.
 *
 * Throws when `value` is not keyframed or has no keyframe at `from`, an `EditorError`
 * (`data_bound`) when it follows a data set; the other keyframe-editing functions below throw in
 * the same cases.
 */
export function moveKeyframe<T>(
  value: Animated<T>,
  from: number,
  to: number,
): { readonly value: Animated<T>; readonly time: number } {
  const keys = keyframesOf(value);
  const index = indexAt(keys, from);
  const low = index > 0 ? keys[index - 1].time + 1 : -Infinity;
  const high = index + 1 < keys.length ? keys[index + 1].time - 1 : Infinity;
  const time = Math.round(Math.min(high, Math.max(low, to)));
  keys[index] = { ...keys[index], time };
  return { value: { ...keyed(value), keyframes: keys }, time };
}

/** The keyframe at `time` removed; removing the last one leaves its value as a constant. */
export function removeKeyframe<T>(
  value: Animated<T>,
  time: number,
): Animated<T> {
  const keys = keyframesOf(value);
  const [removed] = keys.splice(indexAt(keys, time), 1);
  return keys.length
    ? { ...keyed(value), keyframes: keys }
    : { mode: "constant", value: removed.value };
}

/** How the keyframe at `time` eases to the next. */
export function setInterpolation<T>(
  value: Animated<T>,
  time: number,
  interpolation: Interpolation,
): Animated<T> {
  const keys = keyframesOf(value);
  const index = indexAt(keys, time);
  keys[index] = { ...keys[index], interpolation };
  return { ...keyed(value), keyframes: keys };
}

/**
 * The timing curve from the keyframe at `time` to the next, as two Bezier handles: `x` in `0..=1`
 * of the time, `y` any fraction of the value change (beyond `0..=1` overshoots).
 */
export function setHandles<T>(
  value: Animated<T>,
  time: number,
  handles: { x1: number; y1: number; x2: number; y2: number },
): Animated<T> {
  const clampX = (x: number) => Math.min(1, Math.max(0, x));
  return setInterpolation(value, time, {
    type: "cubic_bezier",
    x1: clampX(handles.x1),
    y1: handles.y1,
    x2: clampX(handles.x2),
    y2: handles.y2,
  });
}

/** The keyframe at `time` given `next` as its value. */
export function setKeyframeValue<T>(
  value: Animated<T>,
  time: number,
  next: T,
): Animated<T> {
  const keys = keyframesOf(value);
  const index = indexAt(keys, time);
  keys[index] = { ...keys[index], value: next };
  return { ...keyed(value), keyframes: keys };
}

/**
 * A timing curve's handles for a curve editor: a Bezier's own, or for a linear segment the
 * straight line's (at one and two thirds). A held segment has none.
 */
export function handlesOf(
  interpolation: Interpolation,
): { x1: number; y1: number; x2: number; y2: number } | null {
  if (interpolation.type === "cubic_bezier")
    return {
      x1: interpolation.x1,
      y1: interpolation.y1,
      x2: interpolation.x2,
      y2: interpolation.y2,
    };
  if (interpolation.type === "linear")
    return { x1: 1 / 3, y1: 1 / 3, x2: 2 / 3, y2: 2 / 3 };
  return null;
}
