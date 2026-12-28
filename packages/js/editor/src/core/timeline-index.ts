import { textOf } from "alpha2/project";
import { transitionInstanceId } from "./document.js";
import type { EditorDocument, Marker } from "./document.js";

/**
 * One row of a timeline index: something placed in time the user can find and go to. `id` is the one
 * the commands for it take.
 */
export type IndexEntry =
  | {
      readonly kind: "clip";
      readonly id: string;
      /** The clip's own name, else its source's. */
      readonly name: string;
      readonly trackId: string;
      readonly start: number;
      readonly end: number;
    }
  | {
      readonly kind: "transition";
      readonly id: string;
      /** The clip it leaves. */
      readonly from: string;
      /** The clip it enters. */
      readonly to: string;
      /** The transition effect's id. */
      readonly name: string;
      readonly trackId: string;
      readonly start: number;
      readonly end: number;
    }
  | {
      readonly kind: "caption";
      readonly id: string;
      /** The cue's text. */
      readonly name: string;
      readonly trackId: string;
      readonly start: number;
      readonly end: number;
    }
  | {
      readonly kind: "marker";
      readonly id: string;
      readonly name: string;
      readonly trackId: null;
      readonly start: number;
      /** A range marker's end, or its start for an instant. */
      readonly end: number;
      readonly marker: Marker;
    };

const indexes = new WeakMap<EditorDocument, readonly IndexEntry[]>();

/**
 * Every clip, transition, caption cue and marker of a document in timeline order (then by kind,
 * then id). Cached per document, so only edits rebuild it.
 */
export function timelineIndex(document: EditorDocument): readonly IndexEntry[] {
  const cached = indexes.get(document);
  if (cached) return cached;
  const names = new Map(
    Object.values(document.assets).map((asset) => [asset.id, asset.name]),
  );
  // A Map, because keyed reads of thousands of distinct ids from an object get slower per read as
  // the object grows.
  const clipNames = new Map(
    Object.entries(document.metadata.clips).map(([id, clip]) => [
      id,
      clip.name,
    ]),
  );
  const entries: IndexEntry[] = [];
  for (const track of document.project.timeline.tracks) {
    for (const clip of track.clips ?? [])
      entries.push({
        kind: "clip",
        id: clip.id,
        name:
          clipNames.get(clip.id) ?? names.get(clip.source_id) ?? clip.source_id,
        trackId: track.id,
        start: clip.timeline_range.start,
        end: clip.timeline_range.end,
      });
    for (const transition of track.transitions ?? [])
      entries.push({
        kind: "transition",
        id: transitionInstanceId(track.id, transition),
        from: transition.from_clip,
        to: transition.to_clip,
        name: transition.effect.id,
        trackId: track.id,
        start: transition.timeline_range.start,
        end: transition.timeline_range.end,
      });
    const cueIds = document.metadata.instanceIds[`${track.id}/cues`] ?? [];
    (track.captions?.cues ?? []).forEach((cue, index) =>
      entries.push({
        kind: "caption",
        id: cueIds[index],
        name: textOf(cue.text),
        trackId: track.id,
        start: cue.timeline_range.start,
        end: cue.timeline_range.end,
      }),
    );
  }
  for (const marker of document.metadata.markers)
    entries.push({
      kind: "marker",
      id: marker.id,
      name: marker.name,
      trackId: null,
      start: marker.time,
      end: marker.end ?? marker.time,
      marker,
    });
  const order = { marker: 0, clip: 1, transition: 2, caption: 3 } as const;
  entries.sort(
    (a, b) =>
      a.start - b.start ||
      order[a.kind] - order[b.kind] ||
      (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
  );
  indexes.set(document, entries);
  return entries;
}
