import type { FrameNeed } from "./frame-supply.js";
import { decoderConsumerId } from "./media.js";

/** The longest step between two presentations that counts as playback, 0.25 s. */
export const MAX_PLAYBACK_STEP_TICKS = 30_000n;
/** The longest step between two reads that counts as reading on, 1/30 s. */
const MAX_CONTINUED_STEP_TICKS = 4_000n;

/** A source read that starts later on the timeline; see {@link upcomingNeeds}. */
export interface UpcomingNeed {
  /** The first timeline tick that reads it. */
  readonly timeTicks: bigint;
  /** What the engine needs at that tick. */
  readonly need: FrameNeed;
  /** The decoder cursor that will read it, and the consumer half of its key. */
  readonly cursor: string;
  readonly consumerId: string;
  /**
   * The cursor whose last read, one tick before, stops where this one starts: a clip split without
   * cutting anything out. Its decoder can read on for this one.
   */
  readonly continues?: string;
}

/**
 * Keys the decoder cursor of one clip reading one asset. Clips sharing a source need separate
 * cursors, or one decoder would seek back and forth every frame.
 */
export function decoderCursorKey(assetId: string, consumerId: string): string {
  return `${assetId}\u0000${consumerId}`;
}

/**
 * The sequential reader of a source: the clip or a composition step. Readers at different times
 * need separate cursors to avoid constant seeking.
 */
export function consumerOf(need: FrameNeed): string {
  return decoderConsumerId(need.clipId ?? need.sourceId, need.readerId);
}

/**
 * The reads that `untilTicks` needs and `timeTicks` does not, each at the tick it starts. A read
 * whose cursor (see {@link decoderCursorKey}) `known` accepts is left out. One that starts and ends
 * between the two ticks is not found.
 */
export function upcomingNeeds(
  frameNeeds: (ticks: bigint) => readonly FrameNeed[],
  timeTicks: bigint,
  untilTicks: bigint,
  known: (cursor: string) => boolean = () => false,
): UpcomingNeed[] {
  if (untilTicks <= timeTicks) return [];
  const sampled = new Map<bigint, Map<string, FrameNeed>>();
  const needsAt = (ticks: bigint): Map<string, FrameNeed> => {
    let needs = sampled.get(ticks);
    if (needs === undefined) {
      needs = new Map(
        frameNeeds(ticks).map((need) => [
          decoderCursorKey(need.sourceId, consumerOf(need)),
          need,
        ]),
      );
      sampled.set(ticks, needs);
    }
    return needs;
  };
  const shown = needsAt(timeTicks);
  const continued = new Set<string>();
  const upcoming: UpcomingNeed[] = [];
  for (const [cursor, last] of needsAt(untilTicks)) {
    if (shown.has(cursor) || known(cursor)) continue;
    let before = timeTicks;
    let entry = { timeTicks: untilTicks, need: last };
    while (entry.timeTicks - before > 1n) {
      const middle = before + (entry.timeTicks - before) / 2n;
      const need = needsAt(middle).get(cursor);
      if (need === undefined) before = middle;
      else entry = { timeTicks: middle, need };
    }
    const reads = needsAt(entry.timeTicks);
    const continues = [...needsAt(before)].find(([ending, need]) => {
      const step =
        BigInt(entry.need.mediaTimeTicks) - BigInt(need.mediaTimeTicks);
      return (
        need.sourceId === entry.need.sourceId &&
        step >= 0n &&
        step <= MAX_CONTINUED_STEP_TICKS &&
        !reads.has(ending) &&
        !continued.has(ending)
      );
    })?.[0];
    if (continues !== undefined) continued.add(continues);
    upcoming.push({
      ...entry,
      cursor,
      consumerId: consumerOf(last),
      ...(continues === undefined ? {} : { continues }),
    });
  }
  return upcoming;
}
