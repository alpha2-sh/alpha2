// Ranges of timeline time an edit removes, mirroring `alpha2_eval::edit`.

/** Sorted, disjoint, non-empty `[start, end)` tick ranges. */
export type Removal = readonly (readonly [start: number, end: number])[];

const lengths = new WeakMap<Removal, readonly number[]>();

function lengthsBefore(removal: Removal): readonly number[] {
  let known = lengths.get(removal);
  if (!known) {
    let total = 0;
    known = [
      0,
      ...removal.map(([start, end]) => {
        total += end - start;
        return total;
      }),
    ];
    lengths.set(removal, known);
  }
  return known;
}

/** Index of the first range that ends after `tick`; the number of ranges when none does. */
export function rangeAfter(tick: number, removal: Removal): number {
  let low = 0;
  let high = removal.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (removal[middle][1] <= tick) low = middle + 1;
    else high = middle;
  }
  return low;
}

export function isRemoved(tick: number, removal: Removal): boolean {
  const range = removal[rangeAfter(tick, removal)];
  return range !== undefined && range[0] <= tick;
}

/** The removed length before `tick` (mirrors `shift_of`). */
export function shiftOf(tick: number, removal: Removal): number {
  const index = rangeAfter(tick, removal);
  const range = removal[index];
  const inside = range && range[0] < tick ? tick - range[0] : 0;
  return lengthsBefore(removal)[index] + inside;
}

/** Any `ranges` as a {@link Removal}: sorted, those that meet joined, empty ones left out. */
export function joinedRanges(
  ranges: readonly { readonly start: number; readonly end: number }[],
): Removal {
  const joined: [number, number][] = [];
  for (const { start, end } of [...ranges].sort((a, b) => a.start - b.start)) {
    if (end <= start) continue;
    const last = joined.at(-1);
    if (last && start <= last[1]) last[1] = Math.max(last[1], end);
    else joined.push([start, end]);
  }
  return joined;
}

/** The time both `a` and `b` remove. */
export function commonRanges(a: Removal, b: Removal): Removal {
  if (a === b) return a;
  const common: [number, number][] = [];
  for (let i = 0, j = 0; i < a.length && j < b.length;) {
    const start = Math.max(a[i][0], b[j][0]);
    const end = Math.min(a[i][1], b[j][1]);
    if (start < end) common.push([start, end]);
    if (a[i][1] < b[j][1]) i += 1;
    else j += 1;
  }
  return common;
}

/** The length of the ranges that end at or before `tick`. */
export function closedBefore(tick: number, removal: Removal): number {
  return lengthsBefore(removal)[rangeAfter(tick, removal)];
}
