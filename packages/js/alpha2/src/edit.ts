/**
 * Pure document editing operations from one valid project to another.
 * - Never mutates input; returns a {@link validateProject}-valid project or typed error (use
 *   {@link deferValidation} for multi-step batches).
 * - Times/durations are whole ticks (`invalid_time`); edits stay within source bounds
 *   (`outside_source`).
 * - Ripple edits shift later content and track/bus keyframes on edited and `syncTracks`
 *   (`sync_conflict` on overlap); full-timeline ripples also update master keys and
 *   timeline-anchored data sets, reporting changes in `timeline`.
 */

import {
  MAX_ID_BYTES,
  type Clip,
  type Extrapolation,
  type ClipComposition,
  type ClipEffect,
  type ClipTransition,
  type Composition,
  type Project,
  type TimeRange,
  type Track,
} from "./generated/project-schema.js";
import { MAX_GAIN, MAX_KEYFRAMES, validateProject } from "./project.js";
import { projectEnd } from "./project/extent.js";
import { exceedsBytes, utf8Bytes } from "./project/primitives.js";
import { withEffectParams } from "./project/audio.js";
import {
  dataReferences,
  type DataOwner,
  type DataReference,
} from "./project-data.js";
export { mapVia } from "./edit-data.js";
import { cutData, openData, renameVia, withTimelineData } from "./edit-data.js";
import {
  closeKeys,
  openKeys,
  TOO_MANY_KEYS,
  type MovedKeys,
} from "./edit-keys.js";
import {
  closedBefore,
  commonRanges,
  joinedRanges,
  rangeAfter,
  type Removal,
} from "./edit-ranges.js";

/** Why an edit was refused. */
export type EditErrorCode =
  /** No clip or track has the given id. */
  | "unknown_clip"
  | "unknown_track"
  /** The new id is already a clip's. */
  | "duplicate_id"
  /** The time is not strictly inside the clip, or the edit empties it. */
  | "outside_clip"
  /** A time, delta, or duration is not a whole number of ticks. */
  | "invalid_time"
  /** The edit would change a transition's overlap. */
  | "in_transition"
  /** No transition joins the two clips. */
  | "unknown_transition"
  /** A split would start or end a half part way through a fade. */
  | "in_fade"
  /** Another clip uses this one as its matte. */
  | "matte_source"
  /** A data binding of another clip reads through this one (`via`). */
  | "read_through"
  /** A loop cannot start part way through a pass. */
  | "unsupported_time_map"
  /** A shorter clip would give two keyframes of its time curve the same tick. */
  | "collapsed_time_map"
  /** The clip's source kind does not belong on that track. */
  | "incompatible_track"
  /** Two clips do not meet at one cut, so there is nothing to roll. */
  | "not_adjacent"
  /** A track has content across the edit point, or would collide after the edit. */
  | "sync_conflict"
  /** The edit splits a clip without an id for the new part, or splits more than one clip. */
  | "needs_id"
  /** The edit would read the source before its start or past its recorded end. */
  | "outside_source"
  /**
   * A bus value that repeats would be written out as more keyframes than a value holds
   * (`MAX_KEYFRAMES`).
   */
  | "result_too_large"
  /** The edited document breaks a model rule; `problems` says which. */
  | "invalid_result";

/** A refused edit. Branch on `code`; `message` is human-readable. */
export interface EditError {
  readonly code: EditErrorCode;
  readonly message: string;
  /** For `invalid_result`, what {@link validateProject} reported. */
  readonly problems?: readonly string[];
}

/** What a ripple did to timeline time. Ticks are the old timeline's. */
export interface TimelineChange {
  /**
   * The ranges of time the ripple closed, sorted and apart: with `everyTrack` those closed on every
   * track, otherwise those closed on the edited tracks.
   */
  readonly removed?: readonly TimeRange[];
  /** The time the ripple opened: `length` ticks at `at`. */
  readonly opened?: { readonly at: number; readonly length: number };
  /**
   * Whether the ripple reached every track, so the master bus keys and timeline data moved and a
   * host's own timeline items should too.
   */
  readonly everyTrack: boolean;
}

/**
 * The new project, or why the edit was refused. The input is never modified. A ripple that moved
 * time reports how in `timeline`.
 */
export type EditResult =
  | {
      readonly ok: true;
      readonly project: Project;
      readonly timeline?: TimelineChange;
    }
  | { readonly ok: false; readonly error: EditError };

export type ClipEdge = "start" | "end";

/**
 * How a ripple edit reaches other tracks. An edit that closes time is refused (`sync_conflict`)
 * when a track that closes it, the edited one or a sync track, still has a clip, transition or
 * cue in that time.
 */
export interface RippleOptions {
  /**
   * Sync-locked tracks whose content after the edit point moves with the edited track. An id that
   * names no track is refused (`unknown_track`).
   */
  readonly syncTracks?: readonly string[];
}

/** Options for placing a clip where another must be split. */
export interface PlaceOptions extends RippleOptions {
  /** Id for the split-off part of an existing clip. */
  readonly splitId?: string;
}

/**
 * Splits a clip at `at`. The left part keeps the id and fade in; the right part becomes `newId`
 * with the fade out and its own copy of the composition ({@link copyComposition}). A transition
 * of the clip goes to the part that covers it. The right part's bindings that read through the
 * clip read through `newId`, and so does every other clip or transition that reads through the
 * clip within the right part only. Refused inside a transition or fade, for a matte source, for a
 * loop, and (`read_through`) when another owner reads through the clip in both parts or neither.
 */
export function split(
  project: Project,
  clipId: string,
  at: number,
  newId: string,
): EditResult {
  const time = notTicks(at, "the split time");
  if (time) return time;
  const found = locate(project, clipId);
  if (!found.ok) return found;
  const { track, clip } = found;
  if (clipIds(project).has(newId)) {
    return failure("duplicate_id", `clip ${newId} already exists`);
  }
  const range = clip.timeline_range;
  if (!(at > range.start && at < range.end)) {
    return failure("outside_clip", `${at} is not inside clip ${clipId}`);
  }
  if (
    transitionsOf(track, clipId).some(
      (transition) =>
        at > transition.timeline_range.start &&
        at < transition.timeline_range.end,
    )
  ) {
    return failure("in_transition", `${at} is inside a transition`);
  }
  if (isMatteSource(project, clipId)) {
    return failure("matte_source", `clip ${clipId} is another clip's matte`);
  }
  if (
    (clip.audio?.fade_in ?? 0) > at - range.start ||
    (clip.audio?.fade_out ?? 0) > range.end - at
  ) {
    return failure("in_fade", `${at} is inside a fade of clip ${clipId}`);
  }
  const sources = splitSource(clip, at);
  if (sources === undefined) {
    return failure("unsupported_time_map", `a loop cannot be split`);
  }
  const retargeted = new Set<string>();
  for (const reader of readersThrough(project, clipId)) {
    const span = ownerSpan(project, reader.owner);
    const inLeft = span.start < at && range.start < span.end;
    const inRight = span.start < range.end && at < span.end;
    if (inLeft === inRight) return readThroughFailure(reader, clipId);
    if (inRight) retargeted.add(ownerKey(reader.owner));
  }
  const audio = clip.audio;
  const left: Clip = {
    ...clip,
    timeline_range: { start: range.start, end: at },
    source_range: sources.left,
    ...timeCurveWithin(clip, range.start, at),
    ...(audio?.fade_out === undefined
      ? {}
      : { audio: { ...audio, fade_out: 0 } }),
  };
  let edited = project;
  let rightComposition: ClipComposition | undefined;
  if (clip.composition != null) {
    const copy = copyComposition(project, clip.composition.id, newId);
    edited = copy.project;
    rightComposition = {
      ...advance(clip.composition, at - range.start),
      id: copy.id,
    };
  }
  const right: Clip = withClipId(
    {
      ...clip,
      timeline_range: { start: at, end: range.end },
      source_range: sources.right,
      ...timeCurveWithin(clip, at, range.end),
      ...(audio?.fade_in === undefined
        ? {}
        : { audio: { ...audio, fade_in: 0 } }),
      ...(rightComposition === undefined
        ? {}
        : { composition: rightComposition }),
    },
    newId,
  );
  const covers = (transition: ClipTransition) =>
    transition.timeline_range.start >= at &&
    transition.timeline_range.end <= range.end;
  const reads = (owner: DataOwner) => retargeted.has(ownerKey(owner));
  const toRight = (id: string) => (id === clipId ? newId : undefined);
  const tracks = edited.timeline.tracks.map((candidate) => {
    const own = candidate.id === track.id;
    const readsTransition = (transition: ClipTransition) =>
      reads({
        kind: "transition",
        track: candidate.id,
        from: transition.from_clip,
        to: transition.to_clip,
      });
    if (
      !own &&
      !candidate.clips?.some((c) => reads({ kind: "clip", clip: c.id })) &&
      !candidate.transitions?.some(readsTransition)
    )
      return candidate;
    const clips = (candidate.clips ?? []).flatMap((c) =>
      own && c.id === clipId
        ? [left, right]
        : [reads({ kind: "clip", clip: c.id }) ? renameVia(c, toRight) : c],
    );
    const transitions = (
      own ? (candidate.transitions ?? []) : candidate.transitions
    )?.map((transition) => {
      let next = readsTransition(transition)
        ? renameVia(transition, toRight)
        : transition;
      if (own && covers(transition)) {
        if (next.from_clip === clipId) next = { ...next, from_clip: newId };
        if (next.to_clip === clipId) next = { ...next, to_clip: newId };
      }
      return next;
    });
    return { ...candidate, clips, ...(transitions ? { transitions } : {}) };
  });
  return finish({ ...edited, timeline: { ...edited.timeline, tracks } });
}

/**
 * Moves one edge of a clip to `to`, keeping its speed. Refused for an edge in a transition, before
 * the timeline start, past the source (`outside_source`), or at a loop's start. A source that shows
 * one picture (a still, an adjustment, a generator without animation) has no edge to pass.
 */
export function trim(
  project: Project,
  clipId: string,
  edge: ClipEdge,
  to: number,
): EditResult {
  const time = notTicks(to, "the trim time");
  if (time) return time;
  const trimmed = trimmedClip(project, clipId, edge, to);
  if (!trimmed.ok) return trimmed;
  return finish(replaceClip(project, trimmed.track, trimmed.clip));
}

/**
 * Trims like {@link trim} and shifts later clips on the track by the same amount. A start trim
 * keeps the clip's start in place, so `to` may be before the timeline start. The clip's own track,
 * sync tracks and timeline data close or open time at the same place: the trimmed edge, which for
 * a start trim is the clip's start, and for a start trim that shortens the clip the span from its
 * start to `to`. Refused for content in the time that closes ({@link RippleOptions}) or across the
 * place where time opens (`sync_conflict`).
 */
export function rippleTrim(
  project: Project,
  clipId: string,
  edge: ClipEdge,
  to: number,
  options: RippleOptions = {},
): EditResult {
  const time = notTicks(to, "the trim time");
  if (time) return time;
  const unknown = unknownSyncTrack(project, options.syncTracks);
  if (unknown) return unknown;
  const trimmed = trimmedClip(project, clipId, edge, to, true);
  if (!trimmed.ok) return trimmed;
  const { track, clip } = trimmed;
  const before = trimmed.original.timeline_range;
  let edited = clip;
  let delta: number;
  let pivot = before.end;
  if (edge === "end") {
    delta = to - before.end;
  } else {
    // Trim the head, then slide the clip back to its original start.
    delta = before.start - to;
    edited = shiftClip(clip, delta);
    pivot = before.start;
  }
  const ownPivot = edge === "end" ? before.end : delta < 0 ? to : before.start;
  const conflict = ownConflict(track, clipId, ownPivot, delta, "trim");
  if (conflict) return conflict;
  const shifted = (track.clips ?? []).map((candidate) => {
    if (candidate.id === clipId) return edited;
    return candidate.timeline_range.start >= ownPivot
      ? shiftClip(candidate, delta)
      : candidate;
  });
  return rippled(
    replaceTrack(project, {
      ...track,
      clips: shifted,
      transitions: shiftTransitions(track, ownPivot, delta),
    }),
    track.id,
    options.syncTracks,
    delta < 0
      ? { removed: [ownPivot + delta, ownPivot], by: "trim" }
      : { opened: { at: pivot, length: delta } },
    projectEnd(project),
  );
}

/** Options for {@link deleteClips}. */
export interface DeleteOptions extends RippleOptions {
  /** Whether the time the clips leave closes. */
  readonly ripple?: boolean;
}

/**
 * Removes clips and their transitions. With `ripple`, each of their tracks closes the spans they
 * leave ({@link rippleDeleteSpan}, by the clips that stay), and `syncTracks`, those tracks among
 * them or not, close the spans of all. Refused when content that stays lies in a span its track
 * closes and, outside {@link deferValidation}, for a clip that is the matte of one that stays or
 * that a binding of one reads through.
 */
export function deleteClips(
  project: Project,
  clipIds: readonly string[],
  options: DeleteOptions = {},
): EditResult {
  const unknown = unknownSyncTrack(project, options.syncTracks);
  if (unknown) return unknown;
  const deleted = new Set(clipIds);
  if (!deleted.size) return { ok: true, project };
  const missing = new Set(deleted);
  const left = new Map<string, Removal>();
  const tracks = project.timeline.tracks.map((track): Track => {
    const gone = (track.clips ?? []).filter((c) => deleted.has(c.id));
    if (!gone.length) return track;
    for (const clip of gone) missing.delete(clip.id);
    const clips = (track.clips ?? []).filter((c) => !deleted.has(c.id));
    const spanOf = aloneSpans(clips);
    left.set(track.id, joinedRanges(gone.map(spanOf)));
    const transitions = (track.transitions ?? []).filter(
      (t) => !deleted.has(t.from_clip) && !deleted.has(t.to_clip),
    );
    return { ...track, clips, transitions };
  });
  const [unfound] = missing;
  if (unfound !== undefined)
    return failure("unknown_clip", `no clip ${unfound}`);
  const used = usedByOthers(project, deleted);
  if (used) return used;
  const kept = { ...project, timeline: { ...project.timeline, tracks } };
  const everySpan = joinedRanges([...left.values()].flatMap(timeRanges));
  if (!options.ripple || !everySpan.length) return finish(kept);
  const synced = new Set(options.syncTracks);
  const closed = new Map<string, Removal>();
  for (const track of tracks) {
    const removal = synced.has(track.id) ? everySpan : left.get(track.id);
    if (!removal?.length) continue;
    closed.set(track.id, removal);
  }
  const moved = closeTracks(kept, closed, "delete");
  if (!moved.ok) return moved;
  return withMovedTime(moved.project, { closed }, projectEnd(project));
}

/** {@link deleteClips} with `ripple` for one clip. */
export function rippleDelete(
  project: Project,
  clipId: string,
  options: RippleOptions = {},
): EditResult {
  return deleteClips(project, [clipId], { ...options, ripple: true });
}

/**
 * The span {@link rippleDelete} closes: the part of the clip's span no other clip on its track
 * shares. Empty when fully covered; `undefined` for an unknown clip. Hosts can use it to move their
 * own timeline items, such as markers.
 */
export function rippleDeleteSpan(
  project: Project,
  clipId: string,
): TimeRange | undefined {
  const found = locate(project, clipId);
  if (!found.ok) return undefined;
  const { track, clip } = found;
  return aloneSpans((track.clips ?? []).filter((c) => c !== clip))(clip);
}

function aloneSpans(others: readonly Clip[]): (clip: Clip) => TimeRange {
  const spans = others
    .map((other) => other.timeline_range)
    .sort((a, b) => a.start - b.start);
  let latest = 0;
  const endBefore = [
    0,
    ...spans.map(({ end }) => (latest = Math.max(latest, end))),
  ];
  return (clip) => {
    const range = clip.timeline_range;
    let index = 0;
    for (let high = spans.length; index < high;) {
      const middle = (index + high) >> 1;
      if (spans[middle].start < range.start) index = middle + 1;
      else high = middle;
    }
    const start = Math.max(range.start, Math.min(endBefore[index], range.end));
    const end = Math.min(range.end, spans[index]?.start ?? range.end);
    return { start, end: Math.max(start, end) };
  };
}

const timeRanges = (removal: Removal): readonly TimeRange[] =>
  removal.map(([start, end]) => ({ start, end }));

/**
 * Moves the cut between adjacent clips `leftId` and `rightId` to `at`, each keeping its speed.
 * Refused unless they meet, when a transition joins them, or when either would become empty.
 */
export function rollTrim(
  project: Project,
  leftId: string,
  rightId: string,
  at: number,
): EditResult {
  const time = notTicks(at, "the cut");
  if (time) return time;
  const left = locate(project, leftId);
  if (!left.ok) return left;
  const right = locate(project, rightId);
  if (!right.ok) return right;
  const cut = left.clip.timeline_range.end;
  if (
    left.track.id !== right.track.id ||
    right.clip.timeline_range.start !== cut
  )
    return failure(
      "not_adjacent",
      `clips ${leftId} and ${rightId} do not meet at a cut`,
    );
  if (!(
    at > left.clip.timeline_range.start && at < right.clip.timeline_range.end
  ))
    return failure("outside_clip", `${at} would empty a clip`);
  if (at === cut) return finish(project);
  const ended = trimmedClip(project, leftId, "end", at);
  if (!ended.ok) return ended;
  const started = trimmedClip(project, rightId, "start", at);
  if (!started.ok) return started;
  return finish(
    replaceTrack(project, {
      ...left.track,
      clips: (left.track.clips ?? []).map((candidate) =>
        candidate.id === leftId
          ? ended.clip
          : candidate.id === rightId
            ? started.clip
            : candidate,
      ),
    }),
  );
}

/**
 * Joins clips `fromId` and `toId`, which meet at a cut of a video track, with a transition over the
 * last `duration` ticks of `fromId`. `toId` starts that much earlier, showing its trimmed head as
 * {@link trim} would, and nothing else moves. Refused as `trim` refuses (`outside_source` when the
 * head is too short, `unsupported_time_map` for a loop), for a matte, and when either edge already
 * has a transition or the overlap would reach the one before it.
 */
export function addTransition(
  project: Project,
  fromId: string,
  toId: string,
  duration: number,
  effect: ClipEffect,
): EditResult {
  const from = locate(project, fromId);
  if (!from.ok) return from;
  const to = locate(project, toId);
  if (!to.ok) return to;
  const { track } = from;
  const cut = from.clip.timeline_range.end;
  if (
    track.id !== to.track.id ||
    fromId === toId ||
    to.clip.timeline_range.start !== cut
  )
    return failure(
      "not_adjacent",
      `clips ${fromId} and ${toId} do not meet at a cut`,
    );
  if (track.kind !== "video")
    return failure(
      "incompatible_track",
      `${track.kind} track ${track.id} takes no transition`,
    );
  if (
    track.transitions?.some((t) => t.from_clip === fromId || t.to_clip === toId)
  )
    return failure(
      "in_transition",
      `the cut between clips ${fromId} and ${toId} already has a transition`,
    );
  const transition: ClipTransition = {
    from_clip: fromId,
    to_clip: toId,
    timeline_range: { start: cut, end: cut },
    effect,
    easing: { type: "linear" },
  };
  return overlapped(project, track, from.clip, to.clip, transition, duration);
}

/**
 * Gives the transition from `fromId` to `toId` a new `duration`. It keeps its end, at the end of
 * `fromId`; the start of `toId` moves with its start, and nothing else moves. Refused as
 * {@link addTransition} refuses.
 */
export function resizeTransition(
  project: Project,
  fromId: string,
  toId: string,
  duration: number,
): EditResult {
  const found = joined(project, fromId, toId);
  if (!found.ok) return found;
  const { track, from, to, transition } = found;
  return overlapped(project, track, from, to, transition, duration);
}

/**
 * Removes the transition from `fromId` to `toId`. `toId` starts at the end of `fromId`, its head
 * trimmed by the overlap, and nothing else moves.
 */
export function removeTransition(
  project: Project,
  fromId: string,
  toId: string,
): EditResult {
  const found = joined(project, fromId, toId);
  if (!found.ok) return found;
  const { track, from, to, transition } = found;
  const started = withEdge(
    project,
    track,
    to,
    "start",
    from.timeline_range.end,
  );
  if (!started.ok) return started;
  return finish(
    replaceClip(
      project,
      {
        ...track,
        transitions: track.transitions?.filter((t) => t !== transition),
      },
      started.clip,
    ),
  );
}

type Joined =
  | {
      readonly ok: true;
      readonly track: Track;
      readonly from: Clip;
      readonly to: Clip;
      readonly transition: ClipTransition;
    }
  | { readonly ok: false; readonly error: EditError };

function joined(project: Project, fromId: string, toId: string): Joined {
  const from = locate(project, fromId);
  if (!from.ok) return from;
  const to = locate(project, toId);
  if (!to.ok) return to;
  const { track } = from;
  const transition = track.transitions?.find(
    (t) => t.from_clip === fromId && t.to_clip === toId,
  );
  if (!transition)
    return failure(
      "unknown_transition",
      `no transition from clip ${fromId} to clip ${toId}`,
    );
  return { ok: true, track, from: from.clip, to: to.clip, transition };
}

function overlapped(
  project: Project,
  track: Track,
  from: Clip,
  to: Clip,
  transition: ClipTransition,
  duration: number,
): EditResult {
  const { start: earliest, end } = from.timeline_range;
  const start = end - duration;
  if (
    track.transitions?.some(
      (t) => t.to_clip === from.id && start < t.timeline_range.end,
    )
  )
    return failure(
      "in_transition",
      `a transition of ${duration} ticks reaches the one before clip ${from.id}`,
    );
  const time = notTicks(duration, "the transition's duration");
  if (time) return time;
  if (!(duration > 0 && start > earliest))
    return failure(
      "outside_clip",
      `a transition of ${duration} ticks does not fit inside clip ${from.id}`,
    );
  const matte = [from, to].find((clip) => isMatteSource(project, clip.id));
  if (matte)
    return failure("matte_source", `clip ${matte.id} is another clip's matte`);
  const started = withEdge(project, track, to, "start", start);
  if (!started.ok) return started;
  const placed = { ...transition, timeline_range: { start, end } };
  const others = track.transitions ?? [];
  return finish(
    replaceClip(
      project,
      {
        ...track,
        transitions: others.includes(transition)
          ? others.map((t) => (t === transition ? placed : t))
          : [...others, placed],
      },
      started.clip,
    ),
  );
}

/** Allowed deltas, `min` to `max` inclusive, or why there are none. */
export type EditLimits =
  | { readonly ok: true; readonly min: number; readonly max: number }
  | { readonly ok: false; readonly error: EditError };

/**
 * Source-tick range {@link slip} allows, bounded by the source's recorded start and end; a clip
 * already past one of them may come closer to it. For a clip on a time curve, bounded by its
 * source range around the values of its keyframes.
 */
export function slipLimits(project: Project, clipId: string): EditLimits {
  const found = locate(project, clipId);
  if (!found.ok) return found;
  const { clip } = found;
  if (clip.time_map?.type === "curve") {
    const values = clip.time_map.keyframes.map((key) => key.source_time);
    return {
      ok: true,
      min: clip.source_range.start - Math.min(...values),
      max: clip.source_range.end - Math.max(...values),
    };
  }
  const length = sourceLength(project, clip.source_id);
  const start = sourceStart(project, clip.source_id);
  return {
    ok: true,
    min: Math.min(0, start - clip.source_range.start),
    max:
      length === undefined
        ? Number.MAX_SAFE_INTEGER
        : Math.max(0, length - clip.source_range.end),
  };
}

/**
 * Moves a clip's source window (or a frozen clip's instant) by `delta` source ticks, leaving its
 * timeline placement unchanged. Refused past the source's recorded start or end. A time curve's
 * keyframes move inside the clip's source range, which stays; refused where one would leave it.
 */
export function slip(
  project: Project,
  clipId: string,
  delta: number,
): EditResult {
  const time = notTicks(delta, "the slip");
  if (time) return time;
  const found = locate(project, clipId);
  if (!found.ok) return found;
  const { track, clip } = found;
  if (delta === 0) return finish(project);
  const map = clip.time_map ?? { type: "forward" };
  if (map.type === "curve") {
    const limits = slipLimits(project, clipId);
    if (!limits.ok) return limits;
    if (delta < limits.min || delta > limits.max)
      return failure(
        "outside_source",
        `the time curve of clip ${clipId} would leave its source range`,
      );
    return finish(
      replaceClip(project, track, {
        ...clip,
        time_map: {
          ...map,
          keyframes: map.keyframes.map((key) => ({
            ...key,
            source_time: key.source_time + delta,
          })),
        },
      }),
    );
  }
  const source = offset(clip.source_range, delta);
  const outside = outsideSource(
    project,
    clip.source_id,
    source,
    clip.source_range,
  );
  if (outside) return outside;
  return finish(
    replaceClip(project, track, {
      ...clip,
      source_range: source,
      ...(map.type === "freeze"
        ? { time_map: { ...map, source_time: map.source_time + delta } }
        : {}),
    }),
  );
}

/**
 * Timeline-tick range {@link slide} allows, limited by neighbors becoming empty, reading outside
 * their source (see {@link trim}) or uncovering a transition, and by content across a gap. Only 0 when a neighbor's
 * edge cannot move; refused (`in_transition`) for a clip in a transition.
 */
export function slideLimits(project: Project, clipId: string): EditLimits {
  const found = locate(project, clipId);
  if (!found.ok) return found;
  const { track, clip } = found;
  if (transitionsOf(track, clipId).length > 0)
    return failure("in_transition", `clip ${clipId} is in a transition`);
  const { left, right, before, after } = neighbours(track, clip);
  const range = clip.timeline_range;
  let min = before - range.start;
  let max = after - range.end;
  if (left) {
    const edges = transitionsOf(track, left.id).map((t) => t.timeline_range);
    if (edges.some((t) => t.end >= left.timeline_range.end))
      return { ok: true, min: 0, max: 0 };
    // The left neighbour's end may not pass back over its transitions.
    min = Math.max(
      min,
      left.timeline_range.start + 1 - range.start,
      ...edges.map((t) => t.end - range.start),
    );
    const room = extensionRoom(project, left, "end");
    if (room !== undefined) max = Math.min(max, room);
  }
  if (right) {
    const edges = transitionsOf(track, right.id).map((t) => t.timeline_range);
    if (
      edges.some((t) => t.start <= right.timeline_range.start) ||
      right.time_map?.type === "loop"
    )
      return { ok: true, min: 0, max: 0 };
    max = Math.min(
      max,
      right.timeline_range.end - 1 - range.end,
      ...edges.map((t) => t.start - range.end),
    );
    const room = extensionRoom(project, right, "start");
    if (room !== undefined) min = Math.max(min, -room);
  }
  return { ok: true, min, max };
}

/**
 * Moves a clip by `delta`, trimming the adjacent neighbours so the total span is unchanged; a side
 * without an adjacent clip is a gap. The clip keeps its source window and composition. Refused
 * within the limits described by {@link slideLimits}.
 */
export function slide(
  project: Project,
  clipId: string,
  delta: number,
): EditResult {
  const time = notTicks(delta, "the slide");
  if (time) return time;
  const found = locate(project, clipId);
  if (!found.ok) return found;
  const { track, clip } = found;
  if (transitionsOf(track, clipId).length > 0)
    return failure("in_transition", `clip ${clipId} is in a transition`);
  if (delta === 0) return finish(project);
  const { left, right, before, after } = neighbours(track, clip);
  const range = clip.timeline_range;
  if (range.start + delta < before || range.end + delta > after)
    return failure(
      "outside_clip",
      `clip ${clipId} would overlap the content beside it`,
    );
  const replaced = new Map<string, Clip>([[clipId, shiftClip(clip, delta)]]);
  for (const [neighbour, edge, to] of [
    [left, "end", range.start + delta],
    [right, "start", range.end + delta],
  ] as const) {
    if (!neighbour) continue;
    const trimmed = trimmedClip(project, neighbour.id, edge, to);
    if (!trimmed.ok) return trimmed;
    replaced.set(neighbour.id, trimmed.clip);
  }
  return finish(
    replaceTrack(project, {
      ...track,
      clips: (track.clips ?? []).map(
        (candidate) => replaced.get(candidate.id) ?? candidate,
      ),
    }),
  );
}

/** Options for {@link retime}. */
export interface RetimeOptions extends RippleOptions {
  /** Whether later content on the track and `syncTracks` moves with the clip's end. */
  readonly ripple?: boolean;
  /**
   * `keep` leaves keyframes, fades and composition time unchanged; `stretch` scales them with the
   * clip from its start.
   */
  readonly keyframes?: "keep" | "stretch";
  /** Sets playback direction; unchanged when absent. Only for forward or reversed clips. */
  readonly reverse?: boolean;
}

/**
 * Sets a clip's timeline length to `duration`. Forward and reversed clips change speed to fit the
 * same source window; frozen clips hold longer or shorter; loops play more or fewer passes. A
 * time curve's keyframes are scaled from the clip's start whatever `keyframes` says, so the clip
 * plays the same source in its new length (`collapsed_time_map` when two would share a tick).
 * Refused when the clip's end is in a transition, and with `ripple` for other content of the track in
 * the time that closes or across the place where time opens (`sync_conflict`).
 */
export function retime(
  project: Project,
  clipId: string,
  duration: number,
  options: RetimeOptions = {},
): EditResult {
  const unknown = unknownSyncTrack(project, options.syncTracks);
  if (unknown) return unknown;
  const found = locate(project, clipId);
  if (!found.ok) return found;
  const { track, clip } = found;
  const range = clip.timeline_range;
  const length = range.end - range.start;
  const time = notTicks(duration, "the duration");
  if (time) return time;
  if (duration <= 0)
    return failure("outside_clip", `a clip cannot last ${duration} ticks`);
  const map = clip.time_map ?? { type: "forward" };
  let timeMap = clip.time_map;
  if (options.reverse !== undefined) {
    if (map.type !== "forward" && map.type !== "reverse")
      return failure(
        "unsupported_time_map",
        `a ${map.type} clip cannot play in reverse`,
      );
    timeMap = { type: options.reverse ? "reverse" : "forward" };
  }
  if (map.type === "curve" && duration !== length) {
    const keyframes = map.keyframes.map((key) => ({
      ...key,
      time: range.start + stretched(key.time - range.start, duration, length),
    }));
    if (keyframes.some((key, index) => key.time <= keyframes[index - 1]?.time))
      return failure(
        "collapsed_time_map",
        `${duration} ticks would give two keyframes of clip ${clipId}'s time curve one tick`,
      );
    timeMap = { ...map, keyframes };
  }
  const end = range.start + duration;
  const delta = end - range.end;
  if (
    delta !== 0 &&
    transitionsOf(track, clipId).some(
      (transition) =>
        transition.timeline_range.end >= range.end &&
        transition.timeline_range.start < range.end,
    )
  )
    return failure(
      "in_transition",
      `the end of clip ${clipId} is in a transition`,
    );
  const stretch = options.keyframes === "stretch" && duration !== length;
  let edited: Clip = {
    ...(stretch ? stretchKeyframes(clip, range.start, duration, length) : clip),
    timeline_range: { start: range.start, end },
    ...(timeMap === undefined ? {} : { time_map: timeMap }),
  };
  if (stretch) {
    if (clip.audio)
      edited = {
        ...edited,
        audio: {
          ...edited.audio,
          ...(clip.audio.fade_in == null
            ? {}
            : { fade_in: stretched(clip.audio.fade_in, duration, length) }),
          ...(clip.audio.fade_out == null
            ? {}
            : { fade_out: stretched(clip.audio.fade_out, duration, length) }),
        },
      };
    if (clip.composition)
      edited = {
        ...edited,
        composition: {
          ...clip.composition,
          scale: rescaled(
            clip.composition.scale ?? { num: 1, den: 1 },
            length,
            duration,
          ),
        },
      };
  }
  if (!options.ripple || delta === 0)
    return finish(replaceClip(project, track, edited));
  const conflict = ownConflict(track, clipId, range.end, delta, "retime");
  if (conflict) return conflict;
  const clips = (track.clips ?? []).map((candidate) =>
    candidate.id === clipId
      ? edited
      : candidate.timeline_range.start >= range.end
        ? shiftClip(candidate, delta)
        : candidate,
  );
  return rippled(
    replaceTrack(project, {
      ...track,
      clips,
      transitions: shiftTransitions(track, range.end, delta),
    }),
    track.id,
    options.syncTracks,
    delta < 0
      ? { removed: [end, range.end], by: "retime" }
      : { opened: { at: range.end, length: delta } },
    projectEnd(project),
  );
}

/**
 * Inserts `clip` at `at`, pushing later content on the track and `syncTracks` by its length. A clip
 * across `at` is split first, its right part becoming `splitId`; `needs_id` when more than one is.
 */
export function insert(
  project: Project,
  trackId: string,
  clip: Clip,
  at: number,
  options: PlaceOptions = {},
): EditResult {
  const unknown = unknownSyncTrack(project, options.syncTracks);
  if (unknown) return unknown;
  const placed = placeAt(project, trackId, clip, at);
  if (!placed.ok) return placed;
  let edited = project;
  let track = placed.track;
  const crossing = (track.clips ?? []).filter(
    (c) => c.timeline_range.start < at && c.timeline_range.end > at,
  );
  if (crossing.length > 1)
    return failure(
      "needs_id",
      `inserting at ${at} splits clips ${crossing.map((c) => c.id).join(", ")}; one split id names one part`,
    );
  const across = crossing[0];
  if (across) {
    if (options.splitId === undefined)
      return failure("needs_id", `inserting at ${at} splits clip ${across.id}`);
    const cut = split(edited, across.id, at, options.splitId);
    if (!cut.ok) return cut;
    edited = cut.project;
    track = edited.timeline.tracks.find((t) => t.id === trackId)!;
  }
  const length = placed.clip.timeline_range.end - at;
  return rippled(
    replaceTrack(edited, {
      ...track,
      clips: [
        ...(track.clips ?? []).map((c) =>
          c.timeline_range.start >= at ? shiftClip(c, length) : c,
        ),
        placed.clip,
      ],
      transitions: shiftTransitions(track, at, length),
    }),
    trackId,
    options.syncTracks,
    { opened: { at, length } },
    projectEnd(project),
  );
}

/**
 * Places `clip` at `at`, replacing whatever the track shows there. Clips inside are removed, clips
 * across an edge are trimmed, and a clip across both is split (right part `splitId`). Refused where
 * a transition, matte source or clip a binding reads through would be cut or, outside
 * {@link deferValidation}, removed, and (`needs_id`) when more than one clip spans both edges.
 */
export function overwrite(
  project: Project,
  trackId: string,
  clip: Clip,
  at: number,
  options: PlaceOptions = {},
): EditResult {
  const placed = placeAt(project, trackId, clip, at);
  if (!placed.ok) return placed;
  const range = placed.clip.timeline_range;
  let edited = project;
  let track = placed.track;
  if (
    (track.transitions ?? []).some(
      (t) =>
        t.timeline_range.start < range.end &&
        t.timeline_range.end > range.start,
    )
  )
    return failure("in_transition", `the range meets a transition`);
  const covering = (track.clips ?? []).filter(
    (c) =>
      c.timeline_range.start < range.start && c.timeline_range.end > range.end,
  );
  if (covering.length > 1)
    return failure(
      "needs_id",
      `overwriting splits clips ${covering.map((c) => c.id).join(", ")}; one split id names one part`,
    );
  const across = covering[0];
  if (across) {
    if (options.splitId === undefined)
      return failure(
        "needs_id",
        `overwriting inside clip ${across.id} splits it`,
      );
    const cut = split(edited, across.id, range.end, options.splitId);
    if (!cut.ok) return cut;
    edited = cut.project;
    track = edited.timeline.tracks.find((t) => t.id === trackId)!;
  }
  const clips: Clip[] = [];
  for (const candidate of track.clips ?? []) {
    const { start, end } = candidate.timeline_range;
    if (end <= range.start || start >= range.end) {
      clips.push(candidate);
      continue;
    }
    if (start >= range.start && end <= range.end) {
      const used = usedByOthers(edited, new Set([candidate.id]));
      if (used) return used;
      continue;
    }
    const edge: ClipEdge = start < range.start ? "end" : "start";
    const trimmed = trimmedClip(
      edited,
      candidate.id,
      edge,
      edge === "end" ? range.start : range.end,
    );
    if (!trimmed.ok) return trimmed;
    clips.push(trimmed.clip);
  }
  clips.push(placed.clip);
  return finish(replaceTrack(edited, { ...track, clips }));
}

/** Places `clip` after the track's last clip, or at 0. */
export function append(
  project: Project,
  trackId: string,
  clip: Clip,
): EditResult {
  const track = project.timeline.tracks.find((t) => t.id === trackId);
  if (!track) return failure("unknown_track", `no track ${trackId}`);
  const end = Math.max(
    0,
    ...(track.clips ?? []).map((c) => c.timeline_range.end),
  );
  return overwrite(project, trackId, clip, end);
}

/** Places `clip` at `at` after the checks every placement makes. */
function placeAt(
  project: Project,
  trackId: string,
  clip: Clip,
  at: number,
):
  | { readonly ok: true; readonly track: Track; readonly clip: Clip }
  | { readonly ok: false; readonly error: EditError } {
  const track = project.timeline.tracks.find((t) => t.id === trackId);
  if (!track) return failure("unknown_track", `no track ${trackId}`);
  if (clipIds(project).has(clip.id))
    return failure("duplicate_id", `clip ${clip.id} already exists`);
  const source = project.sources.find((s) => s.id === clip.source_id);
  if (
    track.kind === "caption" ||
    (source !== undefined &&
      (track.kind === "audio") !== (source.kind === "audio"))
  )
    return failure(
      "incompatible_track",
      `clip ${clip.id} cannot sit on ${track.kind} track ${trackId}`,
    );
  const time = notTicks(at, "the time");
  if (time) return time;
  if (at < 0) return failure("outside_clip", `${at} is before the timeline`);
  return {
    ok: true,
    track,
    clip: shiftClip(clip, at - clip.timeline_range.start),
  };
}

function unknownSyncTrack(
  project: Project,
  ids: readonly string[] | undefined,
): EditResult | undefined {
  const missing = (ids ?? []).find(
    (id) => !project.timeline.tracks.some((track) => track.id === id),
  );
  return missing === undefined
    ? undefined
    : failure("unknown_track", `no track ${missing}`);
}

function syncTracksOf(
  project: Project,
  ids: readonly string[] | undefined,
  edited: string,
): Track[] {
  const wanted = new Set(ids ?? []);
  wanted.delete(edited);
  return project.timeline.tracks.filter((t) => wanted.has(t.id));
}

type ClosingEdit = "delete" | "retime" | "trim";

function closedOver(track: Track, edit: ClosingEdit) {
  return failure(
    "sync_conflict",
    `track ${track.id} has content in the time the ${edit} closes`,
  );
}

function ownConflict(
  track: Track,
  clipId: string,
  pivot: number,
  delta: number,
  edit: ClosingEdit,
): { readonly ok: false; readonly error: EditError } | undefined {
  const others = {
    ...track,
    clips: (track.clips ?? []).filter((c) => c.id !== clipId),
  };
  if (delta < 0) {
    const removal = [[pivot + delta, pivot]] as const;
    if (occupies(others, removal)) return closedOver(track, edit);
    return pullsOnto(others, removal) ? pulledOnto(track) : undefined;
  }
  return delta > 0 &&
    spansOf(others).some((r) => r.start < pivot && r.end > pivot)
    ? acrossFailure(track, pivot)
    : undefined;
}

function spansOf(track: Track): TimeRange[] {
  return [
    ...(track.clips ?? []),
    ...(track.transitions ?? []),
    ...(track.captions?.cues ?? []),
  ].map((item) => item.timeline_range);
}

function occupies(track: Track, ranges: Removal): boolean {
  return spansOf(track).some(
    (r) => ranges[rangeAfter(r.start, ranges)]?.[0] < r.end,
  );
}

type MovedTracks =
  | { readonly ok: true; readonly project: Project }
  | { readonly ok: false; readonly error: EditError };

function acrossFailure(track: Track, pivot: number) {
  return failure(
    "sync_conflict",
    `track ${track.id} has content across ${pivot}`,
  );
}

function closeTracks(
  project: Project,
  closed: ReadonlyMap<string, Removal>,
  edit: ClosingEdit,
): MovedTracks {
  const tracks: Track[] = [];
  for (const track of project.timeline.tracks) {
    const removal = closed.get(track.id);
    if (!removal) {
      tracks.push(track);
      continue;
    }
    if (occupies(track, removal)) return closedOver(track, edit);
    if (pullsOnto(track, removal)) return pulledOnto(track);
    tracks.push(shiftedTrack(track, (start) => -closedBefore(start, removal)));
  }
  return {
    ok: true,
    project: { ...project, timeline: { ...project.timeline, tracks } },
  };
}

function openTracks(
  project: Project,
  ids: ReadonlySet<string>,
  at: number,
  length: number,
): MovedTracks {
  const tracks: Track[] = [];
  for (const track of project.timeline.tracks) {
    if (!ids.has(track.id)) {
      tracks.push(track);
      continue;
    }
    if (spansOf(track).some((r) => r.start < at && r.end > at))
      return acrossFailure(track, at);
    tracks.push(shiftedTrack(track, (start) => (start >= at ? length : 0)));
  }
  return {
    ok: true,
    project: { ...project, timeline: { ...project.timeline, tracks } },
  };
}

function shiftedTrack(track: Track, by: (start: number) => number): Track {
  const moved =
    <T extends { readonly timeline_range: TimeRange }>(
      shift: (item: T, delta: number) => T,
    ) =>
    (item: T): T => {
      const delta = by(item.timeline_range.start);
      return delta === 0 ? item : shift(item, delta);
    };
  return {
    ...track,
    clips: (track.clips ?? []).map(moved(shiftClip)),
    transitions: (track.transitions ?? []).map(moved(shiftTransition)),
    ...(track.captions
      ? {
          captions: {
            ...track.captions,
            cues: (track.captions.cues ?? []).map(
              moved((cue, delta) => ({
                ...cue,
                timeline_range: offset(cue.timeline_range, delta),
              })),
            ),
          },
        }
      : {}),
  };
}

function pullsOnto(track: Track, removal: Removal): boolean {
  const spans = spansOf(track);
  const moved = (span: TimeRange, tick: number) =>
    tick - closedBefore(span.start, removal);
  const byEnd = [...spans].sort((a, b) => a.end - b.end);
  let next = 0;
  let latest = Number.NEGATIVE_INFINITY;
  return spans
    .sort((a, b) => a.start - b.start)
    .some((span) => {
      for (; byEnd[next]?.end <= span.start; next += 1)
        latest = Math.max(latest, moved(byEnd[next], byEnd[next].end));
      return latest > moved(span, span.start);
    });
}

function pulledOnto(track: Track): {
  readonly ok: false;
  readonly error: EditError;
} {
  return failure(
    "sync_conflict",
    `track ${track.id} has content the edit would pull onto content that stays`,
  );
}

/** Moves a clip to start at `to`. Refused while in a transition. */
export function move(project: Project, clipId: string, to: number): EditResult {
  return moveClips(project, [{ clip: clipId, to }]);
}

/**
 * Moves a clip to another track, at `to` or its current start. Refused while in a transition or
 * onto an incompatible track.
 */
export function moveToTrack(
  project: Project,
  clipId: string,
  trackId: string,
  to?: number,
): EditResult {
  return moveClips(project, [{ clip: clipId, track: trackId, to }]);
}

export interface ClipMove {
  readonly clip: string;
  /** Defaults to the current start. */
  readonly to?: number;
  /** Defaults to the current track. */
  readonly track?: string;
}

/**
 * Moves several clips at once. Only the final result is checked, so the order of moves does not
 * matter. Refused for a clip listed twice (`duplicate_id`) or wherever a single move would be.
 */
export function moveClips(
  project: Project,
  moves: readonly ClipMove[],
): EditResult {
  const { tracks } = project.timeline;
  const targets = new Map(tracks.map((track) => [track.id, track]));
  const kinds = new Map(project.sources.map(({ id, kind }) => [id, kind]));
  const named = new Set(moves.map(({ clip }) => clip));
  const places = new Map<string, { track: Track; clip: Clip }>();
  const joined = new Set<string>();
  for (const track of tracks) {
    for (const clip of track.clips ?? [])
      if (named.has(clip.id) && !places.has(clip.id))
        places.set(clip.id, { track, clip });
    for (const { from_clip, to_clip } of track.transitions ?? [])
      joined.add(from_clip).add(to_clip);
  }
  const moved = new Map<string, Clip>();
  const changed = new Set<Track>();
  const left = new Set<string>();
  const arrivals = new Map<string, Clip[]>();
  for (const { clip: clipId, to, track: trackId } of moves) {
    if (moved.has(clipId))
      return failure("duplicate_id", `clip ${clipId} is moved twice`);
    const time = notTicks(to, "the move target");
    if (time) return time;
    const place = places.get(clipId);
    if (!place) return failure("unknown_clip", `no clip ${clipId}`);
    if (joined.has(clipId))
      return failure("in_transition", `clip ${clipId} is in a transition`);
    const { track, clip } = place;
    const start = clip.timeline_range.start;
    const shifted = shiftClip(clip, (to ?? start) - start);
    moved.set(clipId, shifted);
    changed.add(track);
    if (trackId === undefined || trackId === track.id) continue;
    const target = targets.get(trackId);
    if (!target) return failure("unknown_track", `no track ${trackId}`);
    const sound = kinds.get(clip.source_id) === "audio";
    if (target.kind === "caption" || (target.kind === "audio") !== sound)
      return failure(
        "incompatible_track",
        `clip ${clipId} cannot sit on ${target.kind} track ${trackId}`,
      );
    left.add(clipId);
    const arriving = arrivals.get(trackId) ?? [];
    arriving.push(shifted);
    arrivals.set(trackId, arriving);
  }
  return finish({
    ...project,
    timeline: {
      ...project.timeline,
      tracks: tracks.map((track) => {
        const clips = track.clips ?? [];
        const arriving = arrivals.get(track.id) ?? [];
        if (!arriving.length && !changed.has(track)) return track;
        const stay = left.size ? clips.filter((c) => !left.has(c.id)) : clips;
        return {
          ...track,
          clips: [...stay.map((c) => moved.get(c.id) ?? c), ...arriving],
        };
      }),
    },
  });
}

type Located =
  | { readonly ok: true; readonly track: Track; readonly clip: Clip }
  | { readonly ok: false; readonly error: EditError };

function locate(project: Project, clipId: string): Located {
  for (const track of project.timeline.tracks) {
    const clip = (track.clips ?? []).find(
      (candidate) => candidate.id === clipId,
    );
    if (clip !== undefined) return { ok: true, track, clip };
  }
  return failure("unknown_clip", `no clip ${clipId}`);
}

function failure(
  code: EditErrorCode,
  message: string,
): { readonly ok: false; readonly error: EditError } {
  return { ok: false, error: { code, message } };
}

/** Refuses a provided time argument that is not whole ticks. */
function notTicks(
  value: number | undefined,
  what: string,
): { readonly ok: false; readonly error: EditError } | undefined {
  if (value === undefined || Number.isSafeInteger(value)) return undefined;
  return failure(
    "invalid_time",
    `${what} ${value} is not a whole number of ticks`,
  );
}

/** Nesting depth of {@link deferValidation}. */
let deferring = 0;

/**
 * Runs `run` with what a later edit can cure left unchecked after each edit: {@link validateProject}
 * and whether something still needs a removed clip (as its matte, or to read data through). Edits
 * still apply their other checks (`sync_conflict`, `outside_source`, ...); the caller validates the
 * final project. `run` is synchronous and may nest.
 */
export function deferValidation<T>(run: () => T): T {
  deferring += 1;
  try {
    return run();
  } finally {
    deferring -= 1;
  }
}

function finish(project: Project): EditResult {
  if (deferring > 0) return { ok: true, project };
  const problems = validateProject(project);
  if (problems.length > 0) {
    return {
      ok: false,
      error: {
        code: "invalid_result",
        message: `the edit breaks the document: ${problems.join("; ")}`,
        problems,
      },
    };
  }
  return { ok: true, project };
}

/** Where the source ends in ticks from its fingerprint, if recorded. */
function sourceLength(project: Project, sourceId: string): number | undefined {
  const source = project.sources.find((candidate) => candidate.id === sourceId);
  return source?.fingerprint?.duration_ticks ?? undefined;
}

/** Where the source's first picture or sound is, in ticks: 0 unless its fingerprint says later. */
function sourceStart(project: Project, sourceId: string): number {
  const source = project.sources.find((candidate) => candidate.id === sourceId);
  return source?.fingerprint?.start_ticks ?? 0;
}

function holdsTime(generator: object): boolean {
  const pending: unknown[] = [generator];
  while (pending.length > 0) {
    const value = pending.pop();
    if (typeof value !== "object" || value === null) continue;
    const { mode, time, animators, text_animators } = value as Record<
      string,
      unknown
    >;
    if (
      mode === "keyframes" ||
      mode === "data" ||
      time != null ||
      [animators, text_animators].some(
        (list) => Array.isArray(list) && list.length > 0,
      )
    )
      return true;
    for (const item of Object.values(value)) pending.push(item);
  }
  return false;
}

function readsSourceTime(project: Project, sourceId: string): boolean {
  const source = project.sources.find((candidate) => candidate.id === sourceId);
  const anchored = project.data?.some(
    ({ anchor }) => anchor.type === "source" && anchor.source_id === sourceId,
  );
  if (!source || anchored) return true;
  switch (source.kind) {
    case "adjustment":
    case "image":
      return false;
    case "generated":
      return (
        source.generator == null ||
        source.generator.type === "effect" ||
        holdsTime(source.generator)
      );
    default:
      return true;
  }
}

/**
 * Refuses a `range` outside the source. With `before`, only an edge that moves further outside is
 * refused, so a clip already past a shorter source can still be shortened.
 */
function outsideSource(
  project: Project,
  sourceId: string,
  range: TimeRange,
  before?: TimeRange,
): { readonly ok: false; readonly error: EditError } | undefined {
  const length = sourceLength(project, sourceId);
  const start = sourceStart(project, sourceId);
  const early = range.start < start && range.start < (before?.start ?? start);
  const late =
    length !== undefined &&
    range.end > length &&
    range.end > (before?.end ?? length);
  if (early || late)
    return failure(
      "outside_source",
      `source ${sourceId} has nothing at ${early ? range.start : range.end}`,
    );
  return undefined;
}

/**
 * Adjacent clips (`left`, `right`) and the nearest content edges on either side (`before`,
 * `after`).
 */
function neighbours(
  track: Track,
  clip: Clip,
): {
  readonly left?: Clip;
  readonly right?: Clip;
  readonly before: number;
  readonly after: number;
} {
  const range = clip.timeline_range;
  const others = (track.clips ?? []).filter(
    (candidate) => candidate.id !== clip.id,
  );
  const left = others.find(
    (candidate) => candidate.timeline_range.end === range.start,
  );
  const right = others.find(
    (candidate) => candidate.timeline_range.start === range.end,
  );
  const before = left
    ? left.timeline_range.start
    : Math.max(
        0,
        ...others
          .filter((candidate) => candidate.timeline_range.end <= range.start)
          .map((candidate) => candidate.timeline_range.end),
      );
  const after = right
    ? right.timeline_range.end
    : Math.min(
        Number.MAX_SAFE_INTEGER,
        ...others
          .filter((candidate) => candidate.timeline_range.start >= range.end)
          .map((candidate) => candidate.timeline_range.start),
      );
  return {
    ...(left ? { left } : {}),
    ...(right ? { right } : {}),
    before,
    after,
  };
}

/** Timeline ticks `clip` can grow at `edge` before leaving its source; `undefined` if unbounded. */
function extensionRoom(
  project: Project,
  clip: Clip,
  edge: ClipEdge,
): number | undefined {
  const map = clip.time_map ?? { type: "forward" };
  if (map.type !== "forward" && map.type !== "reverse") return undefined;
  if (!readsSourceTime(project, clip.source_id)) return undefined;
  const source = clip.source_range;
  const timeline = clip.timeline_range;
  // A reversed clip's end reads its source start.
  const readsStart = (edge === "start") === (map.type === "forward");
  const available = readsStart
    ? source.start - sourceStart(project, clip.source_id)
    : (() => {
        const length = sourceLength(project, clip.source_id);
        return length === undefined ? undefined : length - source.end;
      })();
  if (available === undefined) return undefined;
  if (available <= 0) return 0;
  const length = BigInt(timeline.end - timeline.start);
  const span = BigInt(source.end - source.start);
  if (!readsStart) return Number((BigInt(available) * length) / span);
  return Number(((BigInt(available) + 1n) * length - 1n) / span);
}

/** Maps every keyframe time `t` to `start + floor((t - start) * to / from)`. */
function stretchKeyframes<T>(
  value: T,
  start: number,
  to: number,
  from: number,
): T {
  if (Array.isArray(value))
    return value.map((item: unknown) =>
      stretchKeyframes(item, start, to, from),
    ) as T;
  if (typeof value !== "object" || value === null) return value;
  const record = value as Record<string, unknown>;
  if (record.mode === "keyframes" && Array.isArray(record.keyframes))
    return {
      ...record,
      keyframes: record.keyframes.map((keyframe: unknown) => {
        const frame = keyframe as Record<string, unknown>;
        return {
          ...frame,
          time: start + stretched((frame.time as number) - start, to, from),
        };
      }),
    } as T;
  return Object.fromEntries(
    Object.entries(record).map(([key, field]) => [
      key,
      stretchKeyframes(field, start, to, from),
    ]),
  ) as T;
}

/** Largest term a composition time scale may hold. */
const MAX_SCALE_TERM = 0xffff_ffff;

/**
 * `scale * from / to` in lowest terms, or the closest convergent whose terms fit
 * {@link MAX_SCALE_TERM}. A ratio past the range of every convergent clamps to
 * `MAX_SCALE_TERM / 1` above it or `1 / MAX_SCALE_TERM` below it.
 */
function rescaled(
  scale: { readonly num: number; readonly den: number },
  from: number,
  to: number,
): { num: number; den: number } {
  let num = BigInt(scale.num) * BigInt(from);
  let den = BigInt(scale.den) * BigInt(to);
  const divisor = gcd(num, den);
  num /= divisor;
  den /= divisor;
  const limit = BigInt(MAX_SCALE_TERM);
  if (num <= limit && den <= limit)
    return { num: Number(num), den: Number(den) };
  // Continued-fraction convergents of num/den, the last whose terms fit.
  let [p0, q0, p1, q1] = [0n, 1n, 1n, 0n];
  let [n, d] = [num, den];
  while (d !== 0n) {
    const a = n / d;
    const [p2, q2] = [a * p1 + p0, a * q1 + q0];
    if (p2 > limit || q2 > limit) break;
    [p0, q0, p1, q1] = [p1, q1, p2, q2];
    [n, d] = [d, n - a * d];
  }
  if (p1 === 0n || q1 === 0n)
    return num > den
      ? { num: MAX_SCALE_TERM, den: 1 }
      : { num: 1, den: MAX_SCALE_TERM };
  return { num: Number(p1), den: Number(q1) };
}

function gcd(a: bigint, b: bigint): bigint {
  while (b !== 0n) [a, b] = [b, a % b];
  return a;
}

function clipIds(project: Project): Set<string> {
  return new Set(
    project.timeline.tracks.flatMap((track) =>
      (track.clips ?? []).map((clip) => clip.id),
    ),
  );
}

function transitionsOf(track: Track, clipId: string): ClipTransition[] {
  return (track.transitions ?? []).filter(
    (transition) =>
      transition.from_clip === clipId || transition.to_clip === clipId,
  );
}

function isMatteSource(project: Project, clipId: string): boolean {
  return project.timeline.tracks.some((track) =>
    (track.clips ?? []).some((clip) => clip.matte?.source === clipId),
  );
}

function usedByOthers(
  project: Project,
  ids: ReadonlySet<string>,
): { readonly ok: false; readonly error: EditError } | undefined {
  if (deferring > 0) return undefined;
  for (const track of project.timeline.tracks)
    for (const { id, matte } of track.clips ?? [])
      if (matte && ids.has(matte.source) && !ids.has(id))
        return failure(
          "matte_source",
          `clip ${matte.source} is another clip's matte`,
        );
  if (!project.data?.length) return undefined;
  for (const reader of dataReferences(project)) {
    const { owner, via } = reader;
    if (!via || !("clip" in via) || !ids.has(via.clip)) continue;
    const goes =
      owner.kind === "clip"
        ? ids.has(owner.clip)
        : owner.kind === "transition" &&
          (ids.has(owner.from) || ids.has(owner.to));
    if (!goes) return readThroughFailure(reader, via.clip);
  }
  return undefined;
}

function readersThrough(
  project: Project,
  clipId: string,
): readonly DataReference[] {
  if (!project.data?.length) return [];
  return dataReferences(project).filter(
    (reference) =>
      reference.via !== undefined &&
      "clip" in reference.via &&
      reference.via.clip === clipId &&
      !(reference.owner.kind === "clip" && reference.owner.clip === clipId),
  );
}

function readThroughFailure(
  reader: DataReference,
  clipId: string,
): { readonly ok: false; readonly error: EditError } {
  const owner =
    reader.owner.kind === "clip" ? `clip ${reader.owner.clip} ` : "";
  return failure(
    "read_through",
    `${owner}${reader.property} reads data through clip ${clipId}`,
  );
}

function ownerSpan(project: Project, owner: DataOwner): TimeRange {
  const everything = {
    start: Number.NEGATIVE_INFINITY,
    end: Number.POSITIVE_INFINITY,
  };
  for (const track of project.timeline.tracks) {
    if (owner.kind === "clip") {
      const clip = track.clips?.find((c) => c.id === owner.clip);
      if (clip) return clip.timeline_range;
    } else if (owner.kind === "transition" && owner.track === track.id) {
      const transition = track.transitions?.find(
        (t) => t.from_clip === owner.from && t.to_clip === owner.to,
      );
      if (transition) return transition.timeline_range;
    }
  }
  return everything;
}

function ownerKey(owner: DataOwner): string {
  return JSON.stringify(owner, Object.keys(owner).sort());
}

/**
 * Gives `clip` the id `id`, for a paste or a duplicate. Its bindings that read through itself
 * read through `id`, and those through other clips stay.
 */
export function withClipId(clip: Clip, id: string): Clip {
  return withClipIds(clip, new Map([[clip.id, id]]));
}

/**
 * Gives `clip` the id `ids` holds for its own, for clips pasted together. Its matte, and the clips
 * its bindings read through, become those of `ids` when it holds them and stay otherwise.
 */
export function withClipIds(
  clip: Clip,
  ids: ReadonlyMap<string, string>,
): Clip {
  const { matte } = clip;
  const source = matte ? ids.get(matte.source) : undefined;
  return {
    ...renameVia(clip, (id) => ids.get(id)),
    id: ids.get(clip.id) ?? clip.id,
    ...(matte && source !== undefined ? { matte: { ...matte, source } } : {}),
  };
}

/** {@link withClipIds} for a transition: the clips it joins and those its bindings read through. */
export function withTransitionClipIds(
  transition: ClipTransition,
  ids: ReadonlyMap<string, string>,
): ClipTransition {
  return {
    ...renameVia(transition, (id) => ids.get(id)),
    from_clip: ids.get(transition.from_clip) ?? transition.from_clip,
    to_clip: ids.get(transition.to_clip) ?? transition.to_clip,
  };
}

interface TimeOpening {
  readonly at: number;
  readonly length: number;
}

type TimeShift =
  | { readonly closed: ReadonlyMap<string, Removal> }
  | { readonly opened: TimeOpening; readonly tracks: ReadonlySet<string> };

function rippled(
  project: Project,
  trackId: string,
  syncTracks: readonly string[] | undefined,
  change:
    | { readonly removed: Removal[number]; readonly by: ClosingEdit }
    | { readonly opened: TimeOpening },
  end: number,
): EditResult {
  const synced = new Set(
    syncTracksOf(project, syncTracks, trackId).map((track) => track.id),
  );
  if ("removed" in change) {
    const removal = [change.removed];
    const closed = new Map([...synced].map((id) => [id, removal]));
    const moved = closeTracks(project, closed, change.by);
    if (!moved.ok) return moved;
    closed.set(trackId, removal);
    return withMovedTime(moved.project, { closed }, end);
  }
  const { opened } = change;
  if (opened.length === 0) return finish(project);
  const moved = openTracks(project, synced, opened.at, opened.length);
  if (!moved.ok) return moved;
  const tracks = synced.add(trackId);
  return withMovedTime(moved.project, { opened, tracks }, end);
}

function withMovedTime(
  project: Project,
  change: TimeShift,
  end: number,
): EditResult {
  type MoveKeys = (value: never, range: readonly [number, number]) => MovedKeys;
  const closing =
    (removal: Removal): MoveKeys =>
    (value, range) =>
      closeKeys(value, removal, end, range);
  const opening: MoveKeys | undefined =
    "opened" in change
      ? (value, range) =>
          openKeys(value, change.opened.at, change.opened.length, end, range)
      : undefined;
  const { tracks } = project.timeline;
  let everywhere: Removal | undefined;
  if ("closed" in change) {
    const [first, ...others] = tracks.map((t) => change.closed.get(t.id) ?? []);
    everywhere = others.reduce(commonRanges, first ?? []);
  }
  const everyTrack =
    "opened" in change
      ? tracks.every((track) => change.tracks.has(track.id))
      : everywhere !== undefined && everywhere.length > 0;
  let tooMany: string | undefined;
  const gain = [0, MAX_GAIN] as const;
  const pan = [-1, 1] as const;
  type Bus = Record<string, unknown>;
  const busValues = (
    bus: Bus,
    prefix: string,
    owner: string,
    move: MoveKeys,
  ): Bus => {
    const keys = <T>(
      value: T,
      range: readonly [number, number],
      place: string,
    ): T => {
      const moved = move(value as never, range);
      if (moved !== TOO_MANY_KEYS) return moved as T;
      tooMany ??= `${place} of ${owner}`;
      return value;
    };
    const next: Bus = { ...bus };
    const value = (name: string, range: readonly [number, number]) => {
      if (bus[name] !== undefined)
        next[name] = keys(bus[name], range, `${prefix}.${name}`);
    };
    value("gain", gain);
    if (prefix !== "MasterAudio") value("pan", pan);
    if (Array.isArray(bus.sends))
      next.sends = (bus.sends as Bus[]).map((send) =>
        send.gain === undefined
          ? send
          : { ...send, gain: keys(send.gain, gain, "AudioSend.gain") },
      );
    if (Array.isArray(bus.effects))
      next.effects = (bus.effects as Bus[]).map((effect) =>
        withEffectParams(effect, keys),
      );
    return next;
  };
  const moverOf = (trackId: string): MoveKeys | undefined => {
    if ("opened" in change)
      return change.tracks.has(trackId) ? opening : undefined;
    const removal = change.closed.get(trackId);
    return removal && closing(removal);
  };
  let result: Project = {
    ...project,
    timeline: {
      ...project.timeline,
      tracks: tracks.map((track) => {
        const move = moverOf(track.id);
        if (!move || !track.audio) return track;
        const owner = `track ${track.id}`;
        const audio = busValues(track.audio as Bus, "TrackAudio", owner, move);
        return { ...track, audio };
      }),
    },
  };
  if (everyTrack) {
    const move = opening ?? closing(everywhere!);
    if (result.audio) {
      const master = "the master bus";
      const audio = busValues(result.audio as Bus, "MasterAudio", master, move);
      if (Array.isArray(audio.buses))
        audio.buses = (audio.buses as Bus[]).map((bus) =>
          busValues(bus, "AudioBus", `bus ${String(bus.id)}`, move),
        );
      result = { ...result, audio: audio };
    }
    result = withTimelineData(result, (set) =>
      "opened" in change
        ? openData(set, change.opened.at, change.opened.length)
        : cutData(set, everywhere!),
    );
  }
  if (tooMany !== undefined)
    return failure(
      "result_too_large",
      `the edit writes the repetition of the ${tooMany} out as more than ${MAX_KEYFRAMES} keyframes`,
    );
  const finished = finish(result);
  if (!finished.ok) return finished;
  if ("opened" in change)
    return { ...finished, timeline: { opened: change.opened, everyTrack } };
  const removed = timeRanges(
    everyTrack
      ? everywhere!
      : joinedRanges([...change.closed.values()].flatMap(timeRanges)),
  );
  return { ...finished, timeline: { removed, everyTrack } };
}

function replaceTrack(project: Project, track: Track): Project {
  return {
    ...project,
    timeline: {
      ...project.timeline,
      tracks: project.timeline.tracks.map((candidate) =>
        candidate.id === track.id ? track : candidate,
      ),
    },
  };
}

function replaceClip(project: Project, track: Track, clip: Clip): Project {
  return replaceTrack(project, {
    ...track,
    clips: (track.clips ?? []).map((candidate) =>
      candidate.id === clip.id ? clip : candidate,
    ),
  });
}

function offset(range: TimeRange, delta: number): TimeRange {
  return { start: range.start + delta, end: range.end + delta };
}

/**
 * Moves a clip, its keyframes and its time curve by `delta`; the composition keeps its own time.
 */
export function shiftClip(clip: Clip, delta: number): Clip {
  const map = clip.time_map;
  return {
    ...shiftKeyframes(clip, delta),
    timeline_range: offset(clip.timeline_range, delta),
    ...(map?.type === "curve"
      ? {
          time_map: {
            ...map,
            keyframes: map.keyframes.map((key) => ({
              ...key,
              time: key.time + delta,
            })),
          },
        }
      : {}),
  };
}

/** Moves a transition and its keyframes by `delta`. */
export function shiftTransition(
  transition: ClipTransition,
  delta: number,
): ClipTransition {
  return {
    ...shiftKeyframes(transition, delta),
    timeline_range: offset(transition.timeline_range, delta),
  };
}

/** Moves every keyframe time in `value` by `delta`, whatever fields are animated. */
function shiftKeyframes<T>(value: T, delta: number): T {
  if (delta === 0) return value;
  if (Array.isArray(value)) {
    return value.map((item: unknown) => shiftKeyframes(item, delta)) as T;
  }
  if (typeof value !== "object" || value === null) return value;
  const record = value as Record<string, unknown>;
  if (record.mode === "keyframes" && Array.isArray(record.keyframes)) {
    return {
      ...record,
      keyframes: record.keyframes.map((keyframe: unknown) => {
        const frame = keyframe as Record<string, unknown>;
        return {
          ...frame,
          time: (frame.time as number) + delta,
          value: shiftKeyframes(frame.value, delta),
        };
      }),
    } as T;
  }
  return Object.fromEntries(
    Object.entries(record).map(([key, field]) => [
      key,
      shiftKeyframes(field, delta),
    ]),
  ) as T;
}

function shiftTransitions(
  track: Track,
  from: number,
  delta: number,
): ClipTransition[] {
  return (track.transitions ?? []).map((transition) =>
    transition.timeline_range.start >= from
      ? shiftTransition(transition, delta)
      : transition,
  );
}

/**
 * `floor(elapsed * S / T)` in exact integer arithmetic, matching the engine. `elapsed` may be
 * negative for a trim that extends the clip.
 */
function stretched(elapsed: number, source: number, timeline: number): number {
  const numerator = BigInt(elapsed) * BigInt(source);
  const denominator = BigInt(timeline);
  const quotient = numerator / denominator;
  // BigInt division truncates toward zero; below zero, floor is one less.
  return Number(numerator % denominator < 0n ? quotient - 1n : quotient);
}

function stretchedUp(
  elapsed: number,
  source: number,
  timeline: number,
): number {
  return 0 - stretched(-elapsed, source, timeline);
}

function sourceSpan(start: number, end: number): TimeRange {
  return { start: Math.min(start, end - 1), end };
}

function timeCurveWithin(
  clip: Clip,
  start: number,
  end: number,
): Pick<Clip, "time_map"> {
  const map = clip.time_map;
  if (map?.type !== "curve") return {};
  const keys = map.keyframes;
  const holds = (side: Extrapolation | null | undefined) =>
    (side ?? "hold") === "hold";
  if (
    keys.length === 0 ||
    (!holds(map.before) && start < keys[0].time) ||
    (!holds(map.after) && end > keys[keys.length - 1].time)
  )
    return {};
  const before = keys.filter((key) => key.time <= start).length;
  const through = keys.filter((key) => key.time < end).length;
  const first = Math.max(0, before - 1);
  const last = Math.min(keys.length, Math.max(through + 1, first + 2));
  return {
    time_map: {
      ...map,
      keyframes: keys.slice(Math.min(first, Math.max(0, last - 2)), last),
    },
  };
}

/** Source ranges of a clip's two halves at `at`, or `undefined` for a loop. */
function splitSource(
  clip: Clip,
  at: number,
): { left: TimeRange; right: TimeRange } | undefined {
  const timeline = clip.timeline_range;
  const source = clip.source_range;
  const length = timeline.end - timeline.start;
  const sourceLength = source.end - source.start;
  const elapsed = at - timeline.start;
  const map = clip.time_map ?? { type: "forward" };
  switch (map.type) {
    case "forward": {
      const cut = source.start + stretchedUp(elapsed, sourceLength, length);
      return {
        left: sourceSpan(source.start, cut),
        right: sourceSpan(cut, source.end),
      };
    }
    case "reverse": {
      // The left half plays the end of the source.
      const cut =
        source.start + stretchedUp(length - elapsed, sourceLength, length);
      return {
        left: sourceSpan(cut, source.end),
        right: sourceSpan(source.start, cut),
      };
    }
    case "freeze":
    case "curve":
      return { left: source, right: source };
    case "loop":
      return undefined;
  }
}

type Trimmed =
  | {
      readonly ok: true;
      readonly track: Track;
      readonly clip: Clip;
      readonly original: Clip;
    }
  | { readonly ok: false; readonly error: EditError };

/**
 * Clip `clipId` with `edge` moved to `to` at its speed, or a refusal. With `ripple`, a start trim
 * slides back afterwards, so `to` may precede the timeline start.
 */
function trimmedClip(
  project: Project,
  clipId: string,
  edge: ClipEdge,
  to: number,
  ripple = false,
): Trimmed {
  const found = locate(project, clipId);
  if (!found.ok) return found;
  const { track, clip } = found;
  const range = clip.timeline_range;
  const inTransition = transitionsOf(track, clipId).some((transition) =>
    edge === "start"
      ? transition.timeline_range.start <= range.start &&
        transition.timeline_range.end > range.start
      : transition.timeline_range.end >= range.end &&
        transition.timeline_range.start < range.end,
  );
  if (inTransition) {
    return failure(
      "in_transition",
      `the ${edge} of clip ${clipId} is in a transition`,
    );
  }
  return withEdge(project, track, clip, edge, to, ripple);
}

function withEdge(
  project: Project,
  track: Track,
  clip: Clip,
  edge: ClipEdge,
  to: number,
  ripple = false,
): Trimmed {
  const range = clip.timeline_range;
  const start = edge === "start" ? to : range.start;
  const end = edge === "end" ? to : range.end;
  if (!(end > start)) {
    return failure("outside_clip", `clip ${clip.id} would be empty`);
  }
  if (start < 0 && !ripple) {
    return failure("outside_clip", `${start} is before the timeline`);
  }
  let source = trimmedSource(clip, start, end);
  if (source === undefined) {
    return failure("unsupported_time_map", `a loop's start cannot move`);
  }
  if (readsSourceTime(project, clip.source_id)) {
    const outside = outsideSource(
      project,
      clip.source_id,
      source,
      clip.source_range,
    );
    if (outside) return outside;
  } else if (source.start < 0) {
    source = { start: 0, end: source.end - source.start };
  }
  return {
    ok: true,
    track,
    original: clip,
    clip: {
      ...clip,
      timeline_range: { start, end },
      source_range: source,
      ...(clip.composition == null
        ? {}
        : { composition: advance(clip.composition, start - range.start) }),
    },
  };
}

function advance(reference: ClipComposition, delta: number): ClipComposition {
  if (delta === 0) return reference;
  const scale = reference.scale ?? { num: 1, den: 1 };
  const offset =
    (reference.offset ?? 0) + stretchedUp(delta, scale.num, scale.den);
  return { ...reference, offset };
}

function cutToBytes(id: string, maximum: number): string {
  if (!exceedsBytes(id, maximum)) return id;
  let end = 0;
  let bytes = 0;
  for (const character of id) {
    bytes += utf8Bytes(character);
    if (bytes > maximum) break;
    end += character.length;
  }
  return id.slice(0, end);
}

function copyId(root: string, clipId: string, copy: number): string {
  const suffix = copy === 1 ? "" : `~${copy}`;
  const room = MAX_ID_BYTES - 1 - suffix.length;
  const clip = cutToBytes(
    clipId,
    Math.max(room - utf8Bytes(root), Math.ceil(room / 2)),
  );
  return `${cutToBytes(root, room - utf8Bytes(clip))}~${clip}${suffix}`;
}

/**
 * Copies composition `id` and every group definition it draws (recursively) so clip `clipId` can
 * be edited independently. Copies take the first free id of `<root>~<clipId>`, `<root>~<clipId>~2`
 * and so on, where `<root>` is the original's id up to its first `~` after the first character, so
 * repeated splits do not grow ids; both parts are shortened where the copy's id would not fit. Composition sources stay shared. `from` supplies the
 * compositions to copy (default: the project's), for pasting a clip whose composition was removed.
 * Returns the copy's id and a map from original to copy ids.
 */
export function copyComposition(
  project: Project,
  id: string,
  clipId: string,
  from: readonly Composition[] = project.compositions ?? [],
): {
  readonly project: Project;
  readonly id: string;
  readonly copies: ReadonlyMap<string, string>;
} {
  const originals = new Map(
    from.map((composition) => [composition.id, composition]),
  );
  if (!originals.has(id)) return { project, id, copies: new Map() };
  const taken = new Set((project.compositions ?? []).map((c) => c.id));
  const { copies, copied } = copyCompositionTree(originals, taken, id, clipId);
  return {
    project: {
      ...project,
      compositions: [...(project.compositions ?? []), ...copied],
    },
    id: copies.get(id)!,
    copies,
  };
}

/**
 * The compositions {@link copyComposition} adds for `id`, taken from `originals` by id, without the
 * project around them, for many copies in one edit. Copies avoid the ids in `taken`, which gains
 * theirs. Empty when `originals` has no `id`.
 */
export function copyCompositionTree(
  originals: ReadonlyMap<string, Composition>,
  taken: Set<string>,
  id: string,
  clipId: string,
): {
  readonly copies: ReadonlyMap<string, string>;
  readonly copied: readonly Composition[];
} {
  const copies = new Map<string, string>();
  const pending = [id];
  while (pending.length > 0) {
    const original = pending.pop()!;
    if (copies.has(original) || !originals.has(original)) continue;
    const cut = original.indexOf("~", 1);
    const root = cut < 0 ? original : original.slice(0, cut);
    let copy = copyId(root, clipId, 1);
    for (let n = 2; taken.has(copy); n += 1) copy = copyId(root, clipId, n);
    taken.add(copy);
    copies.set(original, copy);
    for (const node of originals.get(original)!.nodes ?? []) {
      if (node.op.type === "group") pending.push(node.op.composition);
    }
  }
  const copied = [...copies].map(([original, copy]): Composition => {
    const composition = structuredClone(originals.get(original)!);
    if (composition.nodes === undefined) return { ...composition, id: copy };
    return {
      ...composition,
      id: copy,
      nodes: composition.nodes.map((node) =>
        node.op.type === "group" && copies.has(node.op.composition)
          ? {
              ...node,
              op: { ...node.op, composition: copies.get(node.op.composition)! },
            }
          : node,
      ),
    };
  });
  return { copies, copied };
}

/**
 * Source range of a clip trimmed to `start..end` at its own speed, or `undefined` when a loop's
 * start would move. Edges are mapped as a split maps them, so the untouched edge stays exact.
 */
function trimmedSource(
  clip: Clip,
  start: number,
  end: number,
): TimeRange | undefined {
  const timeline = clip.timeline_range;
  const source = clip.source_range;
  const length = timeline.end - timeline.start;
  const sourceLength = source.end - source.start;
  const map = clip.time_map ?? { type: "forward" };
  const at = (elapsed: number) =>
    source.start + stretchedUp(elapsed, sourceLength, length);
  switch (map.type) {
    case "forward":
      return sourceSpan(at(start - timeline.start), at(end - timeline.start));
    case "reverse":
      // Reversed: the timeline end plays the source start.
      return sourceSpan(at(timeline.end - end), at(timeline.end - start));
    case "freeze":
    case "curve":
      return source;
    case "loop":
      return start === timeline.start ? source : undefined;
  }
}
