// Mirrors `alpha2_model::easing`.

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
