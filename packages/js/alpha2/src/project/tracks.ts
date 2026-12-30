import {
  MAX_KEYFRAMES,
  MAX_LOOP_PASSES,
  type Clip,
  type ClipTransition,
  type Track,
} from "../generated/project-schema.js";
import type { ShiftedClipRead } from "./compositions.js";
import {
  immutable,
  isRecord,
  MAX_U64,
  positiveInteger,
  rangeStart,
  safeInteger,
  text,
  validCurve,
  validRange,
  sourceKind,
} from "./primitives.js";
import { captionsProblem } from "./text.js";
import { audioProblems, validTrackAudio } from "./audio.js";
import { builtinEffectProblem, validClipEffect } from "./effects.js";
import {
  masksIssue,
  shapeProblem,
  validMaskCount,
  validVisual,
} from "./shapes.js";

/** Project-wide lookups the track checks read. */
export interface Catalog {
  readonly problems: readonly string[];
  readonly sources: ReadonlyMap<string, unknown>;
  readonly effectResources: ReadonlySet<string>;
  readonly compositions: ReadonlySet<string>;
  readonly inlined?: ReadonlyMap<string, number>;
  readonly shiftedClipReads: ReadonlyMap<string, ShiftedClipRead>;
}

/**
 * Problems of one track that depend on the rest of the project only through `catalog`. Adds the
 * track's clip ids to `clipIds`. With `reuse`, clips that passed before are skipped while what their
 * check read of `catalog` is the same.
 */
export function trackProblems(
  track: Record<string, unknown>,
  catalog: Catalog,
  clipIds: Set<string>,
  reuse: boolean,
): string[] {
  const problems: string[] = [];
  const trackId = text(track.id);
  const trackKind = track.kind;
  const list = <T>(value: unknown, what: string): readonly T[] => {
    if (Array.isArray(value)) return value as readonly T[];
    if (value !== undefined) problems.push(`${what} must be an array`);
    return [];
  };
  const clips = list<Clip>(track.clips, `track ${trackId} clips`);
  const transitions = list<ClipTransition>(
    track.transitions,
    `track ${trackId} transitions`,
  );
  const captions = captionsProblem(track, clips, transitions, trackId);
  if (captions !== undefined) problems.push(captions);
  const overlap = uncoveredOverlap(trackId, trackKind, clips, transitions);
  if (overlap !== undefined) problems.push(overlap);
  for (const clip of clips) {
    if (!isRecord(clip)) {
      problems.push(`track ${trackId} has a clip that is not an object`);
      continue;
    }
    const clipId = text(clip.id);
    if (clipIds.has(clipId)) problems.push(`duplicate clip id ${clipId}`);
    clipIds.add(clipId);
    if (reuse) {
      const known = checkedClips.get(clip);
      if (
        known !== undefined &&
        readsStillHold(known, clip, trackKind, catalog)
      )
        continue;
    }
    const found = clipProblems(clip, trackKind, catalog);
    for (const problem of found) problems.push(problem);
    if (reuse && found.length === 0 && immutable.has(clip))
      checkedClips.set(clip, clipReads(clip, trackKind, catalog));
  }
  if (!validTrackAudio(track.audio)) {
    problems.push(`track ${trackId} has invalid audio bus settings`);
  }
  for (const problem of transitionProblems(
    trackId,
    trackKind,
    clips,
    transitions,
  ))
    problems.push(problem);
  for (const problem of adjustmentTransitionProblems(
    trackId,
    clips,
    transitions,
    catalog.sources,
  ))
    problems.push(problem);
  for (const transition of transitions) {
    if (!isRecord(transition) || !isRecord(transition.effect)) continue;
    const resources = transition.effect.resources;
    if (!isRecord(resources)) continue;
    for (const id of Object.values(resources)) {
      if (!catalog.effectResources.has(text(id))) {
        problems.push(
          `track ${trackId} transition refers to unknown effect resource ${text(id)}`,
        );
      }
    }
  }
  return problems;
}

function clipProblems(
  clip: Clip & Record<string, unknown>,
  trackKind: unknown,
  catalog: Catalog,
): string[] {
  const problems: string[] = [];
  const clipId = text(clip.id);
  if (clipId.length === 0) problems.push("clip id must not be empty");
  if (!validRange(clip.timeline_range)) {
    problems.push(`clip ${clipId} has an empty timeline_range`);
  }
  if (!validRange(clip.source_range)) {
    problems.push(`clip ${clipId} has an empty source_range`);
  }
  if (
    rangeStart(clip.timeline_range) < 0 ||
    rangeStart(clip.source_range) < 0
  ) {
    problems.push(`clip ${clipId} starts before the timeline origin`);
  }
  const timeMapProblem = timeMapProblemOf(clip, clipId);
  if (timeMapProblem !== undefined) problems.push(timeMapProblem);
  const passes = loopPasses(clip);
  if (passes > BigInt(MAX_LOOP_PASSES)) {
    problems.push(
      `clip ${clipId} loops ${passes} times; the maximum is ${MAX_LOOP_PASSES}`,
    );
  }
  const sourceId = text(clip.source_id);
  const source = catalog.sources.get(sourceId);
  if (source === undefined || !isRecord(source)) {
    problems.push(`clip ${clipId} refers to unknown source ${sourceId}`);
  } else if ((trackKind === "audio") !== (source.kind === "audio")) {
    problems.push(`clip ${clipId} cannot sit on a ${text(trackKind)} track`);
  }
  if (!validVisual(clip.visual)) {
    problems.push(`clip ${clipId} has invalid visual properties`);
  }
  const reference = clip.composition;
  if (reference != null) {
    const scale = isRecord(reference.scale) ? reference.scale : undefined;
    if (
      trackKind !== "video" ||
      (scale !== undefined &&
        !(positiveInteger(scale.num) && positiveInteger(scale.den))) ||
      !compositionTimeHeld(clip, reference, scale)
    ) {
      problems.push(`clip ${clipId} has an invalid composition reference`);
    }
    if (!catalog.compositions.has(text(reference.id))) {
      problems.push(
        `clip ${clipId} refers to unknown composition ${text(reference.id)}`,
      );
    }
    const shifting = catalog.shiftedClipReads.get(text(reference.id));
    const unshiftable = !isRecord(source)
      ? undefined
      : source.kind === "adjustment"
        ? `the scene beneath adjustment clip ${clipId}`
        : source.kind === "composition"
          ? `the composition source of clip ${clipId}`
          : undefined;
    if (shifting !== undefined && unshiftable !== undefined)
      problems.push(
        `time offset node ${shifting.node} of composition ${shifting.composition} shifts ${unshiftable}`,
      );
  }
  for (const problem of audioProblems(clipId, clip.audio))
    problems.push(problem);
  if (!validMaskCount(clip.masks, trackKind)) {
    problems.push(`clip ${clipId} has an invalid mask`);
  } else {
    const issue = masksIssue(clip.masks);
    if (issue) problems.push(shapeProblem(`clip ${clipId}`, issue));
  }
  if (clip.matte != null && (trackKind !== "video" || isAdjustment(source))) {
    problems.push(`clip ${clipId} has an invalid matte`);
  }
  if (
    trackKind !== "video" &&
    clip.frame_interpolation != null &&
    clip.frame_interpolation !== "hold"
  ) {
    problems.push(
      `clip ${clipId} sets a frame interpolation outside a video track`,
    );
  }
  return problems;
}

const ADJUSTMENT_TRANSITION_ID = "alpha2.transition.fade";

export function isAdjustment(source: unknown): boolean {
  return isRecord(source) && source.kind === "adjustment";
}

function adjustmentTransitionProblems(
  trackId: string,
  clips: readonly Clip[],
  transitions: readonly ClipTransition[],
  sources: ReadonlyMap<string, unknown>,
): string[] {
  const adjustments = new Set<string>();
  for (const clip of clips)
    if (isRecord(clip) && isAdjustment(sources.get(text(clip.source_id))))
      adjustments.add(text(clip.id));
  if (adjustments.size === 0) return [];
  const problems: string[] = [];
  for (const transition of transitions) {
    if (
      !isRecord(transition) ||
      (isRecord(transition.effect) &&
        transition.effect.id === ADJUSTMENT_TRANSITION_ID)
    )
      continue;
    const clip = [text(transition.from_clip), text(transition.to_clip)].find(
      (id) => adjustments.has(id),
    );
    if (clip !== undefined)
      problems.push(
        `a transition on track ${trackId} names adjustment clip ${clip}, which only fades`,
      );
  }
  return problems;
}

interface ClipReads {
  readonly trackKind: unknown;
  readonly source: string | undefined;
  readonly composed: boolean;
  readonly shifted: boolean;
}

const checkedClips = new WeakMap<object, ClipReads>();

function clipReads(
  clip: Clip & Record<string, unknown>,
  trackKind: unknown,
  { sources, compositions, shiftedClipReads }: Catalog,
): ClipReads {
  const id = isRecord(clip.composition) ? text(clip.composition.id) : undefined;
  return {
    trackKind,
    source: sourceKind(sources, text(clip.source_id)),
    composed: id !== undefined && compositions.has(id),
    shifted: id !== undefined && shiftedClipReads.has(id),
  };
}

function readsStillHold(
  known: ClipReads,
  clip: Clip & Record<string, unknown>,
  trackKind: unknown,
  catalog: Catalog,
): boolean {
  const now = clipReads(clip, trackKind, catalog);
  return (
    known.trackKind === now.trackKind &&
    known.source === now.source &&
    known.composed === now.composed &&
    known.shifted === now.shifted
  );
}

// The first video overlap no transition covers, as the engine reports it. Audio tracks may
// overlap freely because the mixer sums them.
function uncoveredOverlap(
  trackId: string,
  trackKind: unknown,
  clips: readonly Clip[],
  transitions: readonly ClipTransition[],
): string | undefined {
  if (trackKind !== "video") return undefined;
  const transitionKeys = new Set<string>();
  const directed = new Set<string>();
  for (const transition of transitions) {
    if (!isRecord(transition) || !validRange(transition.timeline_range))
      continue;
    const range = transition.timeline_range;
    const from = text(transition.from_clip);
    const to = text(transition.to_clip);
    transitionKeys.add(transitionKey(from, to, range.start, range.end));
    transitionKeys.add(transitionKey(to, from, range.start, range.end));
    directed.add(`${from}\u0000${to}`);
  }
  const byTime = (a: Clip, b: Clip) =>
    a.timeline_range.start - b.timeline_range.start ||
    a.timeline_range.end - b.timeline_range.end;
  const ordered = clips.filter(
    (clip): clip is Clip => isRecord(clip) && validRange(clip.timeline_range),
  );
  if (ordered.some((clip, at) => at > 0 && byTime(ordered[at - 1], clip) > 0))
    ordered.sort(byTime);
  const active: Clip[] = [];
  for (const b of ordered) {
    // Keep only clips still active when `b` starts, in place.
    let kept = 0;
    for (const a of active)
      if (a.timeline_range.end > b.timeline_range.start) active[kept++] = a;
    active.length = kept;
    for (const a of active) {
      const start = Math.max(a.timeline_range.start, b.timeline_range.start);
      const end = Math.min(a.timeline_range.end, b.timeline_range.end);
      if (end <= start) continue;
      if (
        !transitionKeys.has(transitionKey(text(a.id), text(b.id), start, end))
      ) {
        return `clips ${text(a.id)} and ${text(b.id)} overlap without a transition`;
      }
    }
    active.push(b);
    // Transitions among simultaneously active clips must not form a cycle. A tournament is
    // acyclic exactly when its out-degrees are 0, 1, ..., k - 1.
    if (active.length >= 3) {
      const leads = active
        .map(
          (from) =>
            active.filter((to) =>
              directed.has(`${text(from.id)}\u0000${text(to.id)}`),
            ).length,
        )
        .sort((x, y) => x - y);
      if (leads.some((lead, rank) => lead !== rank))
        return `transitions on track ${trackId} active at ${b.timeline_range.start} ticks lead from clip to clip in a circle`;
    }
  }
  return undefined;
}

function transitionKey(
  from: string,
  to: string,
  start: number,
  end: number,
): string {
  return JSON.stringify([from, to, start, end]);
}

// Composition time is largest at the clip's last instant: `offset + floor((end - 1 - start) *
// num / den)`, which must fit a safe integer.
function compositionTimeHeld(
  clip: Record<string, unknown>,
  reference: { readonly offset?: unknown },
  scale: Record<string, unknown> | undefined,
): boolean {
  const range = clip.timeline_range as { start: number; end: number };
  const num = scale === undefined ? 1 : scale.num;
  const den = scale === undefined ? 1 : scale.den;
  const offset = reference.offset ?? 0;
  if (
    !validRange(range) ||
    !positiveInteger(num) ||
    !positiveInteger(den) ||
    !Number.isSafeInteger(offset)
  )
    return true;
  // The range is non-empty, so BigInt division here rounds down.
  const elapsed = BigInt(range.end) - 1n - BigInt(range.start);
  const local =
    BigInt(offset as number) + (elapsed * BigInt(num)) / BigInt(den);
  return local <= BigInt(Number.MAX_SAFE_INTEGER);
}

function timeMapProblemOf(
  clip: Record<string, unknown>,
  clipId: string,
): string | undefined {
  const map = clip.time_map;
  if (!isRecord(map)) return undefined;
  if (map.type === "freeze") {
    const instant = map.source_time;
    const source = clip.source_range;
    const inside =
      isRecord(source) &&
      safeInteger(instant) &&
      safeInteger(source.start) &&
      safeInteger(source.end) &&
      instant >= source.start &&
      instant < source.end;
    return inside
      ? undefined
      : `clip ${clipId} freezes outside its source range`;
  }
  if (map.type !== "curve" || !Array.isArray(map.keyframes)) return undefined;
  if (!validRange(clip.timeline_range) || !validRange(clip.source_range))
    return undefined;
  const timeline = clip.timeline_range as { start: number; end: number };
  const source = clip.source_range as { start: number; end: number };
  const keys = map.keyframes as readonly unknown[];
  if (keys.length < 2 || keys.length > MAX_KEYFRAMES) {
    return `the time curve of clip ${clipId} takes 2 to ${MAX_KEYFRAMES} keyframes, not ${keys.length}`;
  }
  let previous: number | undefined;
  for (const [index, key] of keys.entries()) {
    if (!isRecord(key) || !safeInteger(key.time)) return undefined;
    if (previous !== undefined && previous >= key.time) {
      return `keyframe ${index} of clip ${clipId}'s time curve is not after the one before it`;
    }
    previous = key.time;
    const value = key.source_time;
    if (!safeInteger(value)) return undefined;
    if (value < source.start || value > source.end) {
      return `keyframe ${index} of clip ${clipId}'s time curve is outside its source range`;
    }
    if (!validCurve(key.interpolation)) {
      return `keyframe ${index} of clip ${clipId}'s time curve has an invalid interpolation`;
    }
  }
  const first = BigInt((keys[0] as { time: number }).time);
  const last = BigInt((keys[keys.length - 1] as { time: number }).time);
  const period = last - first;
  const passes = (extrapolation: unknown, ticks: bigint): bigint =>
    extrapolation === undefined ||
    extrapolation === "hold" ||
    extrapolation === "linear" ||
    ticks <= 0n
      ? 0n
      : (ticks + period - 1n) / period;
  const found =
    (passes(map.before, first - BigInt(timeline.start)) +
      passes(map.after, BigInt(timeline.end) - last) +
      1n) *
    BigInt(keys.length - 1);
  if (found <= BigInt(MAX_KEYFRAMES)) return undefined;
  const reported = found > MAX_U64 ? MAX_U64 : found;
  return `clip ${clipId}'s time curve plays ${reported} segments; the maximum is ${MAX_KEYFRAMES}`;
}

/** Passes of a valid looping clip, rounded up, as `loop_passes`; else 0. */
function loopPasses(clip: Record<string, unknown>): bigint {
  const map = clip.time_map;
  if (!isRecord(map) || map.type !== "loop") return 0n;
  if (!validRange(clip.timeline_range) || !validRange(clip.source_range))
    return 0n;
  const length = (range: unknown): bigint => {
    const { start, end } = range as { start: number; end: number };
    return BigInt(end) - BigInt(start);
  };
  const source = length(clip.source_range);
  return (length(clip.timeline_range) + source - 1n) / source;
}

// A matte names another visual clip that has no matte and is in no transition.
export function matteProblems(
  tracks: readonly Track[],
  sources: ReadonlyMap<string, unknown>,
): string[] {
  const visual = new Map<string, Record<string, unknown>>();
  const inTransition = new Set<string>();
  for (const track of tracks) {
    if (!isRecord(track) || track.kind !== "video") continue;
    for (const clip of Array.isArray(track.clips) ? track.clips : []) {
      if (isRecord(clip)) visual.set(text(clip.id), clip);
    }
    for (const transition of Array.isArray(track.transitions)
      ? track.transitions
      : []) {
      if (!isRecord(transition)) continue;
      inTransition.add(text(transition.from_clip));
      inTransition.add(text(transition.to_clip));
    }
  }
  const problems: string[] = [];
  for (const [id, clip] of visual) {
    if (clip.matte == null) continue;
    const source = isRecord(clip.matte) ? text(clip.matte.source) : "";
    const matteClip = visual.get(source);
    if (
      source === id ||
      matteClip === undefined ||
      matteClip.matte != null ||
      isAdjustment(sources.get(text(matteClip.source_id))) ||
      inTransition.has(source)
    ) {
      problems.push(`clip ${id} has an invalid matte`);
    }
  }
  return problems;
}

function transitionProblems(
  trackId: string,
  trackKind: unknown,
  clips: readonly Clip[],
  transitions: readonly ClipTransition[],
): string[] {
  const problems: string[] = [];
  if (transitions.length === 0) return problems;
  // The engine's track index keeps the first clip of each id.
  const byId = new Map<string, Clip>();
  for (const clip of clips)
    if (isRecord(clip) && !byId.has(text(clip.id)))
      byId.set(text(clip.id), clip);
  const findClip = (id: unknown): Clip | undefined => byId.get(text(id));
  const pairs = new Set<string>();
  for (const transition of transitions) {
    if (!isRecord(transition)) {
      problems.push(`track ${trackId} has an invalid clip transition`);
      continue;
    }
    const from = findClip(transition.from_clip);
    const to = findClip(transition.to_clip);
    const range = transition.timeline_range;
    const coveredBy = (clip: Clip | undefined): boolean =>
      clip !== undefined &&
      validRange(clip.timeline_range) &&
      isRecord(range) &&
      clip.timeline_range.start <= range.start &&
      clip.timeline_range.end >= range.end;
    if (
      trackKind !== "video" ||
      text(transition.from_clip) === text(transition.to_clip) ||
      !validRange(range) ||
      !validCurve(transition.easing) ||
      !validClipEffect(transition.effect) ||
      !coveredBy(from) ||
      !coveredBy(to)
    ) {
      problems.push(`track ${trackId} has an invalid clip transition`);
      continue;
    }
    const builtin = builtinEffectProblem(
      transition.effect,
      "transition",
      undefined,
    );
    if (builtin !== undefined) {
      problems.push(
        `effect ${text(transition.effect.id)} in the transition from ${text(transition.from_clip)} to ${text(transition.to_clip)} on track ${trackId} ${builtin}`,
      );
    }
    // At most one transition per pair of clips, in either direction.
    const ends = [text(transition.from_clip), text(transition.to_clip)].sort();
    const pair = JSON.stringify(ends);
    if (pairs.has(pair)) {
      problems.push(
        `clips ${text(transition.from_clip)} and ${text(transition.to_clip)} have more than one transition on track ${trackId}`,
      );
    }
    pairs.add(pair);
  }
  return problems;
}
