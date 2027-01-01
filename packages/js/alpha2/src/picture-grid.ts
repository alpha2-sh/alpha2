import { TICKS_PER_SECOND } from "./generated/project-schema.js";

/** The part of `alpha2/wasm` that finds the frame grid of a stream with rounded times. */
export interface PictureGridBinding {
  pictureGrid(
    timestamps: BigInt64Array,
    num: bigint,
    den: bigint,
  ): BigInt64Array | undefined;
}

/** Frame starts of a stream whose container rounds its picture times. Mirrors `PictureGrid`. */
export interface PictureGrid {
  readonly rate: { readonly num: bigint; readonly den: bigint };
  readonly phase: bigint;
  readonly halfUnit: bigint;
  readonly lead: bigint;
  readonly reach: bigint;
}

/** What replaces the presentation slack for times placed on a grid. Mirrors the engine. */
export const PLACED_SLACK_TICKS = 2n;

/**
 * The frame grid that a stream's first picture `timestamps`, in units of `1 / timeResolution`
 * seconds, show; `undefined` for none.
 */
export function pictureGrid(
  binding: PictureGridBinding,
  timestamps: readonly number[],
  timeResolution: number,
): PictureGrid | undefined {
  if (
    !Number.isSafeInteger(timeResolution) ||
    timeResolution <= 0 ||
    !timestamps.every(Number.isSafeInteger)
  )
    return undefined;
  const found = binding.pictureGrid(
    BigInt64Array.from(timestamps, BigInt),
    1n,
    BigInt(timeResolution),
  );
  if (found === undefined) return undefined;
  const [num, den, phase, halfUnit, lead, reach] =
    found as unknown as readonly [
      bigint,
      bigint,
      bigint,
      bigint,
      bigint,
      bigint,
    ];
  return { rate: { num, den }, phase, halfUnit, lead, reach };
}

function floorDivide(numerator: bigint, denominator: bigint): bigint {
  const quotient = numerator / denominator;
  return numerator % denominator < 0n ? quotient - 1n : quotient;
}

/** The time of a picture stored at `ticks`. Mirrors the engine's `PictureGrid::place`. */
export function placeOnPictureGrid(grid: PictureGrid, ticks: bigint): bigint {
  const center = ticks + grid.lead;
  const { num, den } = grid.rate;
  const period = BigInt(TICKS_PER_SECOND) * den;
  const line = (frame: bigint) => grid.phase + floorDivide(frame * period, num);
  const frame = floorDivide((center - grid.phase) * num, period);
  const [before, after] = [line(frame), line(frame + 1n)];
  const nearest = after - center < center - before ? after : before;
  const distance = nearest < center ? center - nearest : nearest - center;
  return distance <= grid.reach ? nearest : center - grid.halfUnit + 1n;
}

export function storedUntilOnPictureGrid(
  grid: PictureGrid,
  ticks: bigint,
): bigint {
  let shown = ticks - grid.lead - grid.reach;
  let later = ticks - grid.lead + grid.reach + 1n;
  while (later - shown > 1n) {
    const middle = (shown + later) / 2n;
    if (placeOnPictureGrid(grid, middle) <= ticks) shown = middle;
    else later = middle;
  }
  return shown;
}

/**
 * When the last picture of a stream, stored from `start` to `end`, stops being shown. Mirrors the
 * engine's `PictureGrid::last_end`.
 */
export function lastEndOnPictureGrid(
  grid: PictureGrid,
  start: bigint,
  end: bigint,
): bigint {
  const { num, den } = grid.rate;
  const period = BigInt(TICKS_PER_SECOND) * den;
  const line = (frame: bigint) => floorDivide(frame * period, num);
  const shown = placeOnPictureGrid(grid, start);
  const frame = -floorDivide(-(shown - grid.phase + 1n) * num, period) - 1n;
  const periodEnd = shown + line(frame + 1n) - line(frame);
  const off = end < periodEnd ? periodEnd - end : end - periodEnd;
  const explained = 3n * grid.halfUnit + PLACED_SLACK_TICKS;
  return end > start && off > explained ? end : periodEnd;
}
