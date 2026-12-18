import type { ClipEffect, ClipTransition, Track } from "alpha2/project";
import { shiftClip, shiftTransition } from "alpha2/edit";
import { EditorError } from "./document.js";
const fail = (message: string): never => {
  throw new EditorError("invalid_transition", message, "transition");
};
/**
 * `track` with clip `id` starting at `start`, and the clips chained after it through transitions
 * moved by the same amount, so every overlap stays exact. Collisions are left to validation.
 */
function moveChain(track: Track, id: string, start: number): Track {
  const clip = track.clips!.find((c) => c.id === id)!;
  const delta = start - clip.timeline_range.start;
  if (delta === 0) return track;
  const chain = new Set<string>();
  for (let at: string | undefined = id; at !== undefined && !chain.has(at);) {
    chain.add(at);
    const from: string = at;
    at = track.transitions?.find((t) => t.from_clip === from)?.to_clip;
  }
  return {
    ...track,
    clips: track.clips!.map((c) => (chain.has(c.id) ? shiftClip(c, delta) : c)),
    transitions: track.transitions?.map((t) =>
      chain.has(t.from_clip) ? shiftTransition(t, delta) : t,
    ),
  };
}
/**
 * `track` with a transition of `duration` ticks from clip `fromId` into `toId`, ending where
 * `fromId` ends. `toId` and the clips chained after it move earlier so it overlaps `fromId` by
 * `duration`.
 *
 * Throws an `EditorError` (`invalid_transition`) when the clips are missing or the same, either
 * edge already has a transition, or `duration` is not positive and shorter than both clips.
 */
export function addTransition(
  track: Track,
  fromId: string,
  toId: string,
  duration: number,
  effect: ClipEffect,
): Track {
  const from = track.clips?.find((c) => c.id === fromId),
    to = track.clips?.find((c) => c.id === toId);
  if (!from || !to || fromId === toId)
    fail("Select two different clips on the same track");
  if (
    (track.transitions ?? []).some(
      (t) => t.from_clip === fromId || t.to_clip === toId,
    )
  )
    fail("This clip edge already has a transition");
  const transition: ClipTransition = {
    from_clip: fromId,
    to_clip: toId,
    timeline_range: {
      start: from!.timeline_range.end - duration,
      end: from!.timeline_range.end,
    },
    effect,
    easing: { type: "linear" },
  };
  return resizeTransition(
    { ...track, transitions: [...(track.transitions ?? []), transition] },
    (track.transitions ?? []).length,
    duration,
  );
}
/**
 * `track` with transition `index` given `duration` ticks, keeping its end at the outgoing clip's
 * end and moving the incoming clip's chain to match. Throws like {@link addTransition}.
 */
export function resizeTransition(
  track: Track,
  index: number,
  duration: number,
): Track {
  const transition = track.transitions?.[index];
  if (!transition) fail("Unknown transition");
  const from = track.clips!.find((c) => c.id === transition!.from_clip)!,
    to = track.clips!.find((c) => c.id === transition!.to_clip)!;
  if (
    !Number.isSafeInteger(duration) ||
    duration <= 0 ||
    duration >=
      Math.min(
        from.timeline_range.end - from.timeline_range.start,
        to.timeline_range.end - to.timeline_range.start,
      )
  )
    fail("Transition duration must be positive and shorter than both clips");
  const start = from.timeline_range.end - duration;
  const moved = moveChain(track, to.id, start);
  return {
    ...moved,
    transitions: moved.transitions!.map((t, i) =>
      i === index
        ? { ...t, timeline_range: { start, end: from.timeline_range.end } }
        : t,
    ),
  };
}
/**
 * `track` without transition `index`. The incoming clip and its chain move later so it starts
 * where the outgoing clip ends. Throws an `EditorError` for an unknown index.
 */
export function removeTransition(track: Track, index: number): Track {
  const transition = track.transitions?.[index];
  if (!transition) fail("Unknown transition");
  const from = track.clips!.find((c) => c.id === transition!.from_clip)!;
  const moved = moveChain(track, transition!.to_clip, from.timeline_range.end);
  return {
    ...moved,
    transitions: moved.transitions!.filter((_, i) => i !== index),
  };
}
