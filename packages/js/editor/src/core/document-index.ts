import type { Canonical, Clip, Project, Track } from "alpha2/project";

/** A document's tracks and clips by id, in the engine's canonical forms by default. */
export interface EntityIndex<T extends Track = Canonical<Track>> {
  readonly tracks: ReadonlyMap<string, T>;
  readonly clips: ReadonlyMap<
    string,
    { readonly clip: NonNullable<T["clips"]>[number]; readonly trackId: string }
  >;
}
interface OwnIndex {
  readonly tracks: Map<string, Track>;
  readonly clips: Map<string, { clip: Clip; trackId: string }>;
}
type Indexed = { readonly project: Project };

const indexes = new WeakMap<object, EntityIndex<Track>>();
const own = new WeakMap<object, OwnIndex>();

/** The {@link EntityIndex} of `document`, built once per document object and cached. */
export function indexDocument<D extends Indexed>(
  document: D,
): EntityIndex<D["project"]["timeline"]["tracks"][number]> {
  const known = own.get(document) ?? indexes.get(document);
  if (known) return known;
  const index: OwnIndex = { tracks: new Map(), clips: new Map() };
  for (const track of document.project.timeline.tracks) {
    index.tracks.set(track.id, track);
    for (const clip of track.clips ?? [])
      index.clips.set(clip.id, { clip, trackId: track.id });
  }
  indexes.set(document, index);
  return index;
}

function copied(index: EntityIndex<Track>): OwnIndex {
  return { tracks: new Map(index.tracks), clips: new Map(index.clips) };
}

function namesEach(index: OwnIndex, tracks: readonly Track[]): boolean {
  const clips = tracks.reduce((sum, t) => sum + (t.clips?.length ?? 0), 0);
  return index.tracks.size === tracks.length && index.clips.size === clips;
}

function update(index: OwnIndex, before: Project, after: Project): void {
  if (before.timeline === after.timeline) return;
  const incoming = after.timeline.tracks.filter(
    (track) => index.tracks.get(track.id) !== track,
  );
  const replacing = new Map(incoming.map((track) => [track.id, track]));
  const kept = new Set(after.timeline.tracks);
  const arrived: { clip: Clip; trackId: string }[] = [];
  for (const old of before.timeline.tracks) {
    if (kept.has(old)) continue;
    const next = replacing.get(old.id);
    const was = old.clips ?? [];
    const is = next?.clips ?? [];
    let first = 0;
    while (first < was.length && was[first] === is[first]) first += 1;
    let last = 0;
    while (
      last < Math.min(was.length, is.length) - first &&
      was[was.length - 1 - last] === is[is.length - 1 - last]
    )
      last += 1;
    for (const clip of was.slice(first, was.length - last))
      index.clips.delete(clip.id);
    for (const clip of is.slice(first, is.length - last))
      arrived.push({ clip, trackId: old.id });
    if (next) index.tracks.set(old.id, next);
    else index.tracks.delete(old.id);
    replacing.delete(old.id);
  }
  for (const track of replacing.values()) {
    index.tracks.set(track.id, track);
    for (const clip of track.clips ?? [])
      arrived.push({ clip, trackId: track.id });
  }
  for (const entry of arrived) index.clips.set(entry.clip.id, entry);
}

/**
 * Runs `edit` on `document` so that what it makes in steps can take over the index step by step
 * ({@link carryIndex}). `document` and its own index stay as they are.
 */
export function withCarriedIndex<D extends Indexed>(
  document: D,
  edit: (working: D) => D,
): D {
  if (own.has(document)) return edit(document);
  const working = { ...document };
  own.set(working, copied(indexDocument(document)));
  const result = edit(working);
  if (result === working) return document;
  const index = own.get(result);
  if (index) {
    own.delete(result);
    indexes.set(result, index);
  }
  return result;
}

/**
 * Hands the index of `from` to the document `to` a step made of it, changing only what differs. Does
 * nothing outside {@link withCarriedIndex}.
 */
export function carryIndex(from: Indexed, to: Indexed): void {
  const index = own.get(from);
  if (!index || from === to) return;
  own.delete(from);
  const known = namesEach(index, from.project.timeline.tracks);
  if (known) update(index, from.project, to.project);
  own.set(
    to,
    known && namesEach(index, to.project.timeline.tracks)
      ? index
      : copied(indexDocument(to)),
  );
}

/**
 * Seeds the {@link indexDocument} cache of `next` from `previous`, rebuilding only changed parts.
 * Does nothing when `previous` has no index.
 */
export function inheritDocumentIndex(previous: Indexed, next: Indexed): void {
  const prior = own.get(previous) ?? indexes.get(previous);
  if (!prior || previous === next) return;
  if (previous.project.timeline === next.project.timeline) {
    indexes.set(next, prior);
    return;
  }
  const index = copied(prior);
  update(index, previous.project, next.project);
  indexes.set(next, index);
}
