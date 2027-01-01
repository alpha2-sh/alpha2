import { splitCue, trimCue } from "alpha2/captions";
import * as edit from "alpha2/edit";
import {
  drawnEffectResources,
  effectStack,
  findComposition,
  freeCompositionId,
  freeNodeId,
  groupNodes,
  ungroupNode,
  acceptsInput,
  correspondingCompositions,
  ownComposition,
  ownCompositions,
  detachComposition,
  withEffectStack,
  withoutUndrawn,
  withInput,
  withoutNodes,
  shownSources,
} from "./compositions.js";
import type { InputKey, StackEntry } from "./compositions.js";
import type {
  Project,
  Clip,
  Track,
  ClipEffect,
  ClipTransition,
  CaptionCue,
  Composition,
  CompositionNode,
  MediaSource,
  EffectResource,
  DataSet,
  DataReference,
  TimeRange,
} from "alpha2/project";
import {
  dataReferences,
  frozenCopy,
  parseFrozenJson,
  shareUnchangedParts,
} from "alpha2/project";
import type { AppliedEdit, EditRequest } from "alpha2/apply-edit";
import { assertRemovedUnread, changedDataSets } from "./data.js";
import { carryIndex, withCarriedIndex } from "./document-index.js";
import {
  EditorError,
  freeze,
  validateDocument,
  validateDocumentShape,
  canonicalDocument,
  assertProjection,
  indexDocument,
  transitionInstanceId,
  withInstanceIds,
} from "./document.js";
import type {
  EditorDocument,
  TrackMetadata,
  ClipMetadata,
  AssetDescriptor,
  Marker,
  Result,
  GraphLayout,
  GraphPosition,
} from "./document.js";
/**
 * A document while a command applies: its project may hold input as written (a CSS hex color, say)
 * until {@link executeCommand} canonicalizes the result ({@link canonicalDocument}).
 */
type DraftDocument = Omit<EditorDocument, "project"> & {
  readonly project: Project;
};
/** A clip `clips.insert` adds to a track. */
export interface ClipToInsert {
  readonly trackId: string;
  readonly clip: Clip;
  readonly name?: string;
  /** Those the clip drew when it was copied, as in `clip.insert`. */
  readonly compositions?: readonly Composition[];
}
/** A transition `clips.insert` adds to a track. */
export interface TransitionToInsert {
  readonly trackId: string;
  readonly transition: ClipTransition;
}
/**
 * An edit of an {@link EditorDocument}, run by {@link executeCommand} or
 * `EditorSession.dispatch`. Times are timeline ticks unless a variant says otherwise. Ids that
 * name an entity the document lacks are refused, and so is any change to a locked track. In every
 * `patch`, `undefined` removes an optional field (`exportRange` becomes `null`).
 */
export type Command =
  /**
   * Adds a transition over the last `duration` ticks of clip `fromId` into the clip that starts
   * where it ends. The incoming clip shows its trimmed head earlier by as much and nothing else
   * moves; one with less head than that is refused (`outside_source`).
   */
  | {
      readonly type: "transition.add";
      readonly trackId: string;
      readonly fromId: string;
      readonly toId: string;
      readonly duration: number;
      readonly effect: ClipEffect;
    }
  /**
   * Gives a transition, by instance id, a new duration. Its end stays; the incoming clip's start
   * moves with its start, as for `transition.add`.
   */
  | {
      readonly type: "transition.resize";
      readonly trackId: string;
      readonly instanceId: string;
      readonly duration: number;
    }
  /** Removes a transition and trims the incoming clip's head to the outgoing clip's end. */
  | {
      readonly type: "transition.remove";
      readonly trackId: string;
      readonly instanceId: string;
    }
  /** Runs `commands` in order as one edit: all apply, or none does. */
  | { readonly type: "transaction"; readonly commands: readonly Command[] }
  /** Replaces the project's name, settings or master audio with the patch's fields. */
  | {
      readonly type: "project.update";
      readonly patch: Partial<Pick<Project, "name" | "settings" | "audio">>;
    }
  /** Adds a track on top. As in `clip.insert`, shared compositions are copied per clip. */
  | { readonly type: "track.add"; readonly track: Track }
  | { readonly type: "track.remove"; readonly id: string }
  /** Puts the tracks in the order `ids` lists them; `ids` must name every track once. */
  | { readonly type: "track.reorder"; readonly ids: readonly string[] }
  /** Replaces the track's fields the patch has. */
  | {
      readonly type: "track.update";
      readonly id: string;
      readonly patch: Partial<
        Pick<Track, "name" | "audio" | "captions" | "transitions">
      >;
    }
  /** Merges `patch` into the track's editor metadata. Unlocking is allowed on a locked track. */
  | {
      readonly type: "track.metadata";
      readonly id: string;
      readonly patch: TrackMetadata;
    }
  /** Merges `patch` into the clip's editor metadata. */
  | {
      readonly type: "clip.metadata";
      readonly id: string;
      readonly patch: ClipMetadata;
    }
  /**
   * Adds a clip to a track as is, without making room. A clip whose composition something else
   * draws gets its own copy of it (and its group definitions), so a duplicate edits independently.
   * `compositions` are those the clip drew when copied; it shows copies of them even if the
   * document no longer has them.
   */
  | ({ readonly type: "clip.insert" } & ClipToInsert)
  /**
   * Adds clips, each as `clip.insert` does, and the transitions between them, all at their final
   * times, on any tracks. `graphs` gives the node positions and names of the compositions in
   * `compositions`, by their ids there, when the document may no longer hold them.
   */
  | {
      readonly type: "clips.insert";
      readonly clips: readonly ClipToInsert[];
      readonly transitions?: readonly TransitionToInsert[];
      readonly graphs?: {
        readonly layout: GraphLayout;
        readonly names: Readonly<Record<string, string>>;
      };
    }
  /**
   * Puts a clip down at `at`: `insert` makes room by moving later content (on sync-locked tracks
   * too), `overwrite` replaces what is there, `append` goes after the track's last clip. A clip the
   * new one cuts in two keeps its id on the left; the right part is `splitId`. Shared compositions
   * are copied as in `clip.insert`.
   */
  | {
      readonly type: "clip.place";
      readonly mode: "insert" | "overwrite" | "append";
      readonly trackId: string;
      readonly clip: Clip;
      readonly at: number;
      readonly splitId?: string;
      readonly name?: string;
    }
  /** Shows another part of a clip's source in the same place, `delta` source ticks later. */
  | { readonly type: "clip.slip"; readonly id: string; readonly delta: number }
  /** Moves a clip `delta` ticks between its neighbours, which give and take the time. */
  | { readonly type: "clip.slide"; readonly id: string; readonly delta: number }
  /**
   * Gives a clip a new length from its start by changing its speed (forward or reversed). `ripple`
   * moves what follows (on sync-locked tracks too); `keyframes` keeps or stretches its keyframes,
   * fades and composition time.
   */
  | {
      readonly type: "clip.retime";
      readonly id: string;
      readonly duration: number;
      readonly reverse?: boolean;
      readonly ripple?: boolean;
      readonly keyframes?: "keep" | "stretch";
    }
  /** Adds a marker; its id must be new. */
  | { readonly type: "marker.add"; readonly marker: Marker }
  /** Applies `patch` to a marker. */
  | {
      readonly type: "marker.update";
      readonly id: string;
      readonly patch: Partial<Omit<Marker, "id">>;
    }
  | { readonly type: "marker.remove"; readonly id: string }
  /** Moves the cut between two clips that meet, keeping their total length. */
  | {
      readonly type: "clip.roll";
      readonly leftId: string;
      readonly rightId: string;
      readonly at: number;
    }
  /** Moves a clip to start at `at`, onto track `trackId` when given. */
  | {
      readonly type: "clip.move";
      readonly id: string;
      readonly at: number;
      readonly trackId?: string;
    }
  /** Moves several clips as one; only the final positions must be valid, whatever the order. */
  | {
      readonly type: "clips.move";
      readonly moves: readonly {
        readonly id: string;
        readonly at: number;
        readonly trackId?: string;
      }[];
    }
  /**
   * Moves a clip's `edge` to `at`, showing more or less of its source. `ripple` moves what follows
   * by the same amount (on sync-locked tracks too).
   */
  | {
      readonly type: "clip.trim";
      readonly id: string;
      readonly edge: "start" | "end";
      readonly at: number;
      readonly ripple?: boolean;
    }
  /** Cuts a clip in two at `at`: the left part keeps its id, the right part is `newId`. */
  | {
      readonly type: "clip.split";
      readonly id: string;
      readonly at: number;
      readonly newId: string;
    }
  /**
   * Removes a clip and its transitions. `ripple` closes the gap by moving what follows (on
   * sync-locked tracks too).
   */
  | {
      readonly type: "clip.delete";
      readonly id: string;
      readonly ripple?: boolean;
    }
  /**
   * Removes clips and their transitions, on any tracks. With `ripple` each of their tracks closes
   * the time they leave, and sync-locked tracks close the time of all, so linked picture and sound
   * go together. An empty list changes nothing.
   */
  | {
      readonly type: "clips.delete";
      readonly ids: readonly string[];
      readonly ripple?: boolean;
    }
  /**
   * Replaces the clip's fields the patch has. A `cache` of `auto`, a `motion_blur` of `false` or a
   * `frame_interpolation` of `hold` removes the field.
   */
  | {
      readonly type: "clip.update";
      readonly id: string;
      readonly patch: Partial<
        Pick<
          Clip,
          | "visual"
          | "audio"
          | "blend_mode"
          | "masks"
          | "matte"
          | "time_map"
          | "source_range"
          | "cache"
          | "motion_blur"
          | "frame_interpolation"
        >
      >;
    }
  /**
   * Replaces clip `clip.id` with `clip` in place, every field included. A composition something
   * else draws is copied for it, as in `clip.insert`; the clip's editor metadata stays.
   */
  | { readonly type: "clip.replace"; readonly clip: Clip }
  /**
   * Adds an effect on top of clip `id`'s effect stack as `instanceId`. The `effect.*` commands are
   * refused when the clip's composition is a graph rather than a stack (see `effectStack`).
   */
  | {
      readonly type: "effect.add";
      readonly id: string;
      readonly instanceId: string;
      readonly effect: ClipEffect;
    }
  /** Replaces an effect of clip `id`'s stack. */
  | {
      readonly type: "effect.update";
      readonly id: string;
      readonly instanceId: string;
      readonly effect: ClipEffect;
      /** Whether the effect is switched off; unchanged when omitted. */
      readonly bypass?: boolean;
    }
  /** Removes an effect from clip `id`'s stack; an empty stack removes the clip's composition. */
  | {
      readonly type: "effect.remove";
      readonly id: string;
      readonly instanceId: string;
    }
  /** Orders clip `id`'s effects as `ids` lists them, bottom first; `ids` names each once. */
  | {
      readonly type: "effect.reorder";
      readonly id: string;
      readonly ids: readonly string[];
    }
  /**
   * Gives clip `id` its own copy of its composition tree when another clip, source or group draws
   * part of it, so a graph command on it changes only this clip. Effect commands do this
   * themselves; graph commands name a composition and change every clip that shows it.
   */
  | { readonly type: "clip.detachComposition"; readonly id: string }
  /** Gives a clip without one a composition that shows its picture. */
  | {
      readonly type: "graph.create";
      readonly clipId: string;
      /** The new composition's id; a free one based on `<clip>-fx` when omitted. */
      readonly compositionId?: string;
    }
  /** Adds a node to a composition; its id must be new there. */
  | {
      readonly type: "graph.node.add";
      readonly compositionId: string;
      readonly node: CompositionNode;
      /** Where the node editor draws it. */
      readonly position?: GraphPosition;
    }
  /** Replaces a node's operation and bypass; its id stays. */
  | {
      readonly type: "graph.node.update";
      readonly compositionId: string;
      readonly node: CompositionNode;
    }
  /** Removes nodes, disconnecting every input that read them. */
  | {
      readonly type: "graph.node.remove";
      readonly compositionId: string;
      readonly ids: readonly string[];
    }
  /** Connects node `from`'s picture to input `input` of node `to`; `"layer"` adds a merge layer. */
  | {
      readonly type: "graph.connect";
      readonly compositionId: string;
      readonly from: string;
      readonly to: string;
      readonly input: InputKey | "layer";
    }
  /** Disconnects input `input` of node `to`; a merge layer's slot is removed with its wire. */
  | {
      readonly type: "graph.disconnect";
      readonly compositionId: string;
      readonly to: string;
      readonly input: InputKey;
    }
  /** Makes node `nodeId` the composition's output; `null` leaves it without one. */
  | {
      readonly type: "graph.output";
      readonly compositionId: string;
      readonly nodeId: string | null;
    }
  /**
   * Folds nodes into a group node that draws a new composition of them; the picture does not
   * change. Ids are free ones based on `group` and `<composition>-group` when omitted.
   */
  | {
      readonly type: "graph.group";
      readonly compositionId: string;
      readonly ids: readonly string[];
      readonly groupId?: string;
      readonly definitionId?: string;
      /** What the group is called in the node editor. */
      readonly name?: string;
    }
  /** Adds a composition, such as a group definition a macro brings. */
  | { readonly type: "composition.add"; readonly composition: Composition }
  /** Replaces a group node with the nodes it draws; the picture does not change. */
  | {
      readonly type: "graph.ungroup";
      readonly compositionId: string;
      readonly nodeId: string;
    }
  /** Gives a composition another group input, unconnected on every group node that uses it. */
  | {
      readonly type: "graph.port.add";
      readonly compositionId: string;
      readonly name: string;
    }
  /**
   * Removes a group input and its slot on every group node that uses the composition; the inputs
   * after it move down one. Refused while a `group_input` node of the composition reads it.
   */
  | {
      readonly type: "graph.port.remove";
      readonly compositionId: string;
      readonly name: string;
    }
  /**
   * Renames a group input. Refused for an empty name or one another input has; the same name
   * changes nothing.
   */
  | {
      readonly type: "graph.port.rename";
      readonly compositionId: string;
      readonly name: string;
      readonly newName: string;
    }
  /** Exposes a node's effect parameter to the group nodes that use its composition. */
  | {
      readonly type: "graph.control.add";
      readonly compositionId: string;
      readonly control: {
        readonly name: string;
        readonly node: string;
        readonly param: string;
      };
    }
  /** Stops exposing a control, dropping the values group nodes set for it. */
  | {
      readonly type: "graph.control.remove";
      readonly compositionId: string;
      readonly name: string;
    }
  /**
   * Makes a composition a Library item (a composition source clips place like media), starting with
   * a background to build on.
   */
  | {
      readonly type: "composition.create";
      readonly compositionId: string;
      readonly sourceId: string;
      readonly name: string;
    }
  /** Moves nodes in the node editor; the picture does not change. */
  | {
      readonly type: "graph.layout";
      readonly compositionId: string;
      readonly positions: Readonly<Record<string, GraphPosition>>;
    }
  /** Adds a cue to a caption track under a new `instanceId`, in its place by time. */
  | {
      readonly type: "cue.add";
      readonly trackId: string;
      readonly instanceId: string;
      readonly cue: CaptionCue;
    }
  /** Replaces the cue `instanceId` names; a cue given another time moves to its place by it. */
  | {
      readonly type: "cue.update";
      readonly trackId: string;
      readonly instanceId: string;
      readonly cue: CaptionCue;
    }
  | {
      readonly type: "cue.remove";
      readonly trackId: string;
      readonly instanceId: string;
    }
  /**
   * Cuts cue `instanceId` in two at timeline tick `at`, the second half as `newInstanceId`. Timed
   * runs are rebased to each half's start, and a run spanning the cut is kept in both (`splitCue`).
   */
  | {
      readonly type: "cue.split";
      readonly trackId: string;
      readonly instanceId: string;
      readonly newInstanceId: string;
      readonly at: number;
    }
  /**
   * Shows cue `instanceId` from `start` to `end` within its range; runs said outside keep their
   * text untimed, and the rest are clipped and rebased (`trimCue`).
   */
  | {
      readonly type: "cue.trim";
      readonly trackId: string;
      readonly instanceId: string;
      readonly start: number;
      readonly end: number;
    }
  /**
   * Adds or replaces a bin asset, with the project source or effect resource of the same id when
   * given. `contentRevision` may not go below the replaced asset's, and a `source` or `resource`
   * with another id than the asset's is refused.
   */
  | {
      readonly type: "asset.put";
      readonly asset: AssetDescriptor;
      readonly source?: MediaSource;
      readonly resource?: EffectResource;
    }
  /**
   * Removes a bin asset and its source or effect resource; refused while a clip reads it, and
   * (`data_referenced`, with the set ids as `details.dataSets`) while data sets are anchored to it.
   */
  | { readonly type: "asset.remove"; readonly id: string }
  /**
   * Adds a data set, or replaces the set with its id in place. Undo history keeps a replaced set
   * whole, about its JSON size, so one put of a set near `MAX_DATA_VALUES` (tens of MB) can evict
   * most or all earlier steps under the default `historyByteLimit`.
   */
  | { readonly type: "data.put"; readonly dataSet: DataSet }
  /**
   * Removes a data set. Refused (`data_referenced`, with the places as `details.references`) while
   * a binding, correction or caption track reads it. To keep what they show, apply a `bake` with
   * this command in its `then` (`EditorSession.applyEdit`).
   */
  | { readonly type: "data.remove"; readonly id: string }
  /** Replaces the document metadata fields the patch has. */
  | {
      readonly type: "metadata.update";
      readonly patch: Partial<
        Pick<
          EditorDocument["metadata"],
          "markers" | "exportRange" | "graphLayout" | "graphNames"
        >
      >;
    };
const NO_NAMES: Readonly<Record<string, string>> = Object.freeze({});
/** The names the node editor shows for group compositions, by composition id. */
export function graphNames(
  document: DraftDocument,
): Readonly<Record<string, string>> {
  return document.metadata.graphNames ?? NO_NAMES;
}
function withGraphName(
  document: DraftDocument,
  id: string,
  name: string | undefined,
): DraftDocument {
  if (!name) return document;
  return {
    ...document,
    metadata: {
      ...document.metadata,
      graphNames: {
        ...graphNames(document),
        [id]: name,
      },
    },
  };
}
/** The node editor positions a document stores. */
export function graphLayout(document: DraftDocument): GraphLayout {
  return document.metadata.graphLayout ?? {};
}
function withLayout(
  document: DraftDocument,
  compositionId: string,
  positions: Readonly<Record<string, GraphPosition>>,
): DraftDocument {
  for (const position of Object.values(positions))
    if (!Number.isFinite(position.x) || !Number.isFinite(position.y))
      fail("Node positions must be finite");
  const layout = graphLayout(document);
  return {
    ...document,
    metadata: {
      ...document.metadata,
      graphLayout: {
        ...layout,
        [compositionId]: { ...layout[compositionId], ...positions },
      },
    },
  };
}
function changeComposition(
  document: DraftDocument,
  id: string,
  update: (composition: Composition) => Composition,
): DraftDocument {
  const composition = findComposition(document.project, id);
  if (!composition) fail("Unknown composition", id);
  const next = update(composition);
  return {
    ...document,
    project: {
      ...document.project,
      compositions: (document.project.compositions ?? []).map((c) =>
        c.id === id ? next : c,
      ),
    },
  };
}
/**
 * `document` with `update` applied to every group node drawing composition `id`. Unaffected
 * compositions keep their identity, since the track lock detects changes by identity.
 */
function mapGroupNodes(
  document: DraftDocument,
  id: string,
  update: (
    op: Extract<CompositionNode["op"], { type: "group" }>,
  ) => CompositionNode["op"],
): DraftDocument {
  const draws = (node: CompositionNode) =>
    node.op.type === "group" && node.op.composition === id;
  return {
    ...document,
    project: {
      ...document.project,
      compositions: (document.project.compositions ?? []).map((c) =>
        (c.nodes ?? []).some(draws)
          ? {
              ...c,
              nodes: (c.nodes ?? []).map((node) =>
                node.op.type === "group" && node.op.composition === id
                  ? { ...node, op: update(node.op) }
                  : node,
              ),
            }
          : c,
      ),
    },
  };
}
function nodeIn(composition: Composition, id: string): CompositionNode {
  const node = (composition.nodes ?? []).find((n) => n.id === id);
  if (!node) fail("Unknown node", id);
  return node;
}
function syncLockedIds(document: DraftDocument): string[] {
  return document.project.timeline.tracks
    .filter((t) => document.metadata.tracks[t.id]?.syncLock)
    .map((t) => t.id);
}
/**
 * The other sync-locked tracks a ripple edit on `trackId` also moves. A locked one among them still
 * refuses the edit.
 */
function syncTrackIds(document: DraftDocument, trackId: string): string[] {
  return syncLockedIds(document).filter((id) => id !== trackId);
}
/** `value` with `patch` applied; a field patched to `undefined` is removed. */
function patched<T extends object>(
  value: T,
  patch: { readonly [K in keyof T]?: T[K] | undefined },
): { -readonly [K in keyof T]: T[K] } {
  const next: Record<string, unknown> = { ...value, ...patch };
  for (const [key, field] of Object.entries(patch))
    if (field === undefined) delete next[key];
  return next as { -readonly [K in keyof T]: T[K] };
}
function withEntry<T extends object>(
  entries: Readonly<Record<string, T>>,
  id: string,
  entry: T,
): Readonly<Record<string, T>> {
  if (Object.keys(entry).length) return { ...entries, [id]: entry };
  const { [id]: _empty, ...rest } = entries;
  return rest;
}
type TimeMove = Omit<edit.TimelineChange, "everyTrack">;
function movedTick(
  tick: number,
  { removed = [], opened }: TimeMove,
  follows: boolean,
): number {
  return removed.reduce(
    (at, { start, end }) => at - Math.max(0, Math.min(tick, end) - start),
    opened && follows ? tick + opened.length : tick,
  );
}
function movedRange(
  { start, end }: TimeRange,
  move: TimeMove,
): { start: number; end: number } {
  const openedAt = move.opened?.at ?? 0;
  return {
    start: movedTick(start, move, start >= openedAt),
    end: movedTick(end, move, end > openedAt),
  };
}
function movedExportRange(
  range: TimeRange | null,
  move: TimeMove,
): TimeRange | null {
  if (!range) return null;
  const moved = movedRange(range, move);
  const start = Math.max(0, moved.start);
  if (moved.end <= start) return null;
  return start === range.start && moved.end === range.end
    ? range
    : { start, end: moved.end };
}
function movedMarkers(
  markers: readonly Marker[],
  move: TimeMove,
): readonly Marker[] {
  const inside = markers.find((m) =>
    (move.removed ?? []).some(({ start, end }) =>
      m.end === undefined
        ? m.time >= start && m.time < end
        : m.time < end && m.end > start,
    ),
  );
  if (inside)
    throw new EditorError(
      "sync_conflict",
      `Marker ${inside.name || inside.id} is in the time the edit closes`,
      "dispatch",
      inside.id,
    );
  const moved = markers.map((m) => {
    const { start: time, end } = movedRange(
      { start: m.time, end: m.end ?? m.time },
      move,
    );
    if (m.end === undefined) return time === m.time ? m : { ...m, time };
    return time === m.time && end === m.end ? m : { ...m, time, end };
  });
  if (moved.some((m) => m.time < 0))
    fail("The edit would move a marker before the timeline start");
  return moved;
}
function moveTimeMetadata(
  document: DraftDocument,
  move: TimeMove,
): DraftDocument {
  const { markers, exportRange } = document.metadata;
  if (!move.removed?.length && !move.opened?.length) return document;
  return {
    ...document,
    metadata: {
      ...document.metadata,
      markers: movedMarkers(markers, move),
      exportRange: movedExportRange(exportRange, move),
    },
  };
}
/**
 * `document` with its markers and export range moved as `result`'s ripple moved time. Like
 * timeline-anchored data, they move only when the ripple reached every track.
 */
function followTimeline(
  document: DraftDocument,
  result: edit.EditResult,
): DraftDocument {
  const change = result.ok ? result.timeline : undefined;
  return change?.everyTrack ? moveTimeMetadata(document, change) : document;
}
const clipsOn =
  ({ project }: DraftDocument, trackId: string) =>
  (id: string): Clip | undefined =>
    project.timeline.tracks
      .find((t) => t.id === trackId)
      ?.clips?.find((c) => c.id === id);
function afterSplit(
  document: DraftDocument,
  clipOf: (id: string) => Clip | undefined,
  newId: string,
  leftId: string,
): DraftDocument {
  const part = clipOf(newId);
  if (!part) return document;
  let next: DraftDocument = {
    ...document,
    metadata: {
      ...document.metadata,
      clips: {
        ...document.metadata.clips,
        [newId]: document.metadata.clips[leftId] ?? {},
      },
    },
  };
  next = ids(
    next,
    `${newId}/masks`,
    (next.metadata.instanceIds[`${leftId}/masks`] ?? []).map(
      (_, i) => `${newId}/masks/${i}`,
    ),
  );
  const left = clipOf(leftId)?.composition?.id;
  const right = part.composition?.id;
  return left && right && left !== right
    ? withCopiedGraphs(
        next,
        correspondingCompositions(next.project, left, right),
      )
    : next;
}
function withCopiedGraphs(
  document: DraftDocument,
  copies: Iterable<readonly [string, string]>,
  graphs?: Extract<Command, { type: "clips.insert" }>["graphs"],
): DraftDocument {
  const layout = graphLayout(document);
  const names = graphNames(document);
  const layouts = { ...layout, ...graphs?.layout };
  const known = { ...names, ...graphs?.names };
  const positions: Record<string, GraphLayout[string]> = {};
  const named: Record<string, string> = {};
  for (const [original, copy] of copies) {
    if (original === copy) continue;
    if (layouts[original]) positions[copy] = layouts[original];
    if (known[original]) named[copy] = known[original];
  }
  if (!Object.keys(positions).length && !Object.keys(named).length)
    return document;
  return {
    ...document,
    metadata: {
      ...document.metadata,
      graphLayout: {
        ...layout,
        ...positions,
      },
      graphNames: { ...names, ...named },
    },
  };
}
/** `document` without the node editor's positions and names of compositions `removed`. */
function withoutGraphs(
  document: DraftDocument,
  removed: ReadonlySet<string>,
): DraftDocument {
  const layout = graphLayout(document);
  const names = graphNames(document);
  if (
    ![...removed].some(
      (id) => Object.hasOwn(layout, id) || Object.hasOwn(names, id),
    )
  )
    return document;
  const without = <T>(map: Readonly<Record<string, T>>) =>
    Object.fromEntries(Object.entries(map).filter(([id]) => !removed.has(id)));
  return {
    ...document,
    metadata: {
      ...document.metadata,
      graphLayout: without(layout),
      graphNames: without(names),
    },
  };
}
function edited(
  result: edit.EditResult,
  command: Command,
  id: string | undefined,
): Project {
  if (!result.ok)
    throw new EditorError(
      result.error.code,
      result.error.message,
      command.type,
      id,
    );
  return result.project;
}
function fail(message: string, id?: string): never {
  throw new EditorError("invalid_command", message, "dispatch", id);
}
function replaceTrack(project: Project, track: Track): Project {
  return {
    ...project,
    timeline: {
      ...project.timeline,
      tracks: project.timeline.tracks.map((t) =>
        t.id === track.id ? track : t,
      ),
    },
  };
}
function changeClip(
  document: DraftDocument,
  id: string,
  update: (clip: Clip) => Clip,
): DraftDocument {
  const found = indexDocument(document).clips.get(id);
  if (!found) fail("Unknown clip", id);
  const track = indexDocument(document).tracks.get(found.trackId)!;
  return {
    ...document,
    project: replaceTrack(document.project, {
      ...track,
      clips: (track.clips ?? []).map((c) => (c.id === id ? update(c) : c)),
    }),
  };
}
function ids(
  document: DraftDocument,
  key: string,
  values: readonly string[],
): DraftDocument {
  return {
    ...document,
    metadata: {
      ...document.metadata,
      instanceIds: { ...document.metadata.instanceIds, [key]: values },
    },
  };
}
function deleteClips(
  document: DraftDocument,
  ids: readonly string[],
  command: Extract<Command, { type: "clip.delete" | "clips.delete" }>,
): DraftDocument {
  const { clips } = indexDocument(document);
  const unknown = ids.find((id) => !clips.has(id));
  if (unknown !== undefined) fail("Unknown clip", unknown);
  const result = edit.deleteClips(document.project, ids, {
    ripple: command.ripple ?? false,
    syncTracks: syncLockedIds(document),
  });
  const project = edited(result, command, ids[0]);
  return followTimeline({ ...document, project }, result);
}
function insertClips(
  document: DraftDocument,
  entries: readonly ClipToInsert[],
  transitions: readonly TransitionToInsert[] = [],
  graphs?: Extract<Command, { type: "clips.insert" }>["graphs"],
): DraftDocument {
  const { tracks } = indexDocument(document);
  for (const { trackId } of [...entries, ...transitions])
    if (!tracks.has(trackId)) fail("Unknown track", trackId);
  const owned = ownCompositions<Project>(document.project, entries);
  const added = new Map<
    string,
    { clips: Clip[]; transitions: ClipTransition[] }
  >();
  const addedTo = (trackId: string) => {
    const known = added.get(trackId) ?? { clips: [], transitions: [] };
    added.set(trackId, known);
    return known;
  };
  entries.forEach(({ trackId }, index) =>
    addedTo(trackId).clips.push(owned.clips[index]),
  );
  for (const { trackId, transition } of transitions)
    addedTo(trackId).transitions.push(transition);
  const { timeline } = owned.project;
  return withCopiedGraphs(
    {
      ...document,
      project: {
        ...owned.project,
        timeline: {
          ...timeline,
          tracks: timeline.tracks.map((track) => {
            const more = added.get(track.id);
            if (!more) return track;
            return {
              ...track,
              clips: [...(track.clips ?? []), ...more.clips],
              ...(more.transitions.length
                ? {
                    transitions: [
                      ...(track.transitions ?? []),
                      ...more.transitions,
                    ],
                  }
                : {}),
            };
          }),
        },
      },
      metadata: {
        ...document.metadata,
        clips: {
          ...document.metadata.clips,
          ...Object.fromEntries(
            entries.map(({ clip, name }) => [clip.id, name ? { name } : {}]),
          ),
        },
      },
    },
    owned.copies,
    graphs,
  );
}
function sameSet(a: readonly string[], b: readonly string[]): boolean {
  return (
    a.length === b.length &&
    new Set(b).size === b.length &&
    a.every((x) => b.includes(x))
  );
}
function reduce(
  document: DraftDocument,
  command: Exclude<Command, { type: "transaction" }>,
): DraftDocument {
  const project = document.project;
  const trackId =
    "trackId" in command
      ? command.trackId
      : command.type.startsWith("track.") && "id" in command
        ? command.id
        : undefined;
  const track = trackId
    ? indexDocument(document).tracks.get(trackId)
    : undefined;
  if (trackId && !track) fail("Unknown track", trackId);
  switch (command.type) {
    case "transition.add": {
      const { fromId, toId, duration, effect } = command;
      for (const id of [fromId, toId])
        if (!track!.clips?.some((c) => c.id === id))
          fail(`Track ${track!.id} has no such clip`, id);
      const result = edit.addTransition(
        project,
        fromId,
        toId,
        duration,
        effect,
      );
      return { ...document, project: edited(result, command, toId) };
    }
    case "transition.resize":
    case "transition.remove": {
      const { instanceId } = command;
      const transition = track!.transitions?.find(
        (t) => transitionInstanceId(track!.id, t) === instanceId,
      );
      if (!transition) fail("Unknown transition", instanceId);
      const { from_clip: from, to_clip: to } = transition;
      const result =
        command.type === "transition.resize"
          ? edit.resizeTransition(project, from, to, command.duration)
          : edit.removeTransition(project, from, to);
      return { ...document, project: edited(result, command, instanceId) };
    }

    case "project.update":
      return { ...document, project: patched(project, command.patch) };
    case "metadata.update":
      return {
        ...document,
        metadata: {
          ...patched(document.metadata, command.patch),
          ...("exportRange" in command.patch
            ? { exportRange: command.patch.exportRange ?? null }
            : {}),
        },
      };
    case "track.add": {
      const { clips } = command.track;
      const owned = ownCompositions<Project>(
        project,
        (clips ?? []).map((clip) => ({ clip })),
      );
      const track = clips
        ? { ...command.track, clips: [...owned.clips] }
        : command.track;
      const { timeline } = owned.project;
      return withCopiedGraphs(
        {
          ...document,
          project: {
            ...owned.project,
            timeline: { ...timeline, tracks: [...timeline.tracks, track] },
          },
        },
        owned.copies,
      );
    }
    case "track.remove":
      return {
        ...document,
        project: {
          ...project,
          timeline: {
            ...project.timeline,
            tracks: project.timeline.tracks.filter((t) => t.id !== command.id),
          },
        },
      };
    case "track.reorder": {
      if (
        !sameSet(
          project.timeline.tracks.map((t) => t.id),
          command.ids,
        )
      )
        fail("Track order must be a permutation");
      return {
        ...document,
        project: {
          ...project,
          timeline: {
            ...project.timeline,
            tracks: command.ids.map((id) =>
              indexDocument(document).tracks.get(id)!,
            ),
          },
        },
      };
    }
    case "track.update":
      return {
        ...document,
        project: replaceTrack(project, patched(track!, command.patch)),
      };
    case "track.metadata":
      return {
        ...document,
        metadata: {
          ...document.metadata,
          tracks: withEntry(
            document.metadata.tracks,
            command.id,
            patched(document.metadata.tracks[command.id] ?? {}, command.patch),
          ),
        },
      };
    case "clip.metadata":
      if (!indexDocument(document).clips.has(command.id))
        fail("Unknown clip", command.id);
      return {
        ...document,
        metadata: {
          ...document.metadata,
          clips: withEntry(
            document.metadata.clips,
            command.id,
            patched(document.metadata.clips[command.id] ?? {}, command.patch),
          ),
        },
      };
    case "clip.insert": {
      const { type: _type, ...clip } = command;
      return insertClips(document, [clip]);
    }
    case "clips.insert":
      return insertClips(
        document,
        command.clips,
        command.transitions,
        command.graphs,
      );
    case "clip.place": {
      const syncTracks = syncTrackIds(document, command.trackId);
      const options = { splitId: command.splitId, syncTracks };
      const owned = ownComposition(project, command.clip);
      const result =
        command.mode === "insert"
          ? edit.insert(
              owned.project,
              command.trackId,
              owned.clip,
              command.at,
              options,
            )
          : command.mode === "overwrite"
            ? edit.overwrite(
                owned.project,
                command.trackId,
                owned.clip,
                command.at,
                options,
              )
            : edit.append(owned.project, command.trackId, owned.clip);
      const made = edited(result, command, command.clip.id);
      let next: DraftDocument = {
        ...document,
        project: made,
        metadata: {
          ...document.metadata,
          clips: {
            ...document.metadata.clips,
            [command.clip.id]: command.name ? { name: command.name } : {},
          },
        },
      };
      if (command.splitId) {
        const cut = (
          indexDocument(document).tracks.get(command.trackId)?.clips ?? []
        ).find(
          (c) =>
            c.timeline_range.start < command.at &&
            c.timeline_range.end > command.at,
        );
        if (cut)
          next = afterSplit(
            next,
            clipsOn(next, command.trackId),
            command.splitId,
            cut.id,
          );
      }
      next = followTimeline(next, result);
      return withCopiedGraphs(next, owned.copies);
    }
    case "clip.slip":
    case "clip.slide": {
      const result =
        command.type === "clip.slip"
          ? edit.slip(project, command.id, command.delta)
          : edit.slide(project, command.id, command.delta);
      const made = edited(result, command, command.id);
      return { ...document, project: made };
    }
    case "clip.retime": {
      const found = indexDocument(document).clips.get(command.id);
      if (!found) fail("Unknown clip", command.id);
      const syncTracks = command.ripple
        ? syncTrackIds(document, found.trackId)
        : [];
      const result = edit.retime(project, command.id, command.duration, {
        ...(command.reverse === undefined ? {} : { reverse: command.reverse }),
        ...(command.ripple ? { ripple: true, syncTracks } : {}),
        ...(command.keyframes ? { keyframes: command.keyframes } : {}),
      });
      const made = edited(result, command, command.id);
      return followTimeline({ ...document, project: made }, result);
    }
    case "marker.add":
      if (document.metadata.markers.some((m) => m.id === command.marker.id))
        fail("A marker already has this id", command.marker.id);
      return {
        ...document,
        metadata: {
          ...document.metadata,
          markers: [...document.metadata.markers, command.marker],
        },
      };
    case "marker.update":
    case "marker.remove": {
      if (!document.metadata.markers.some((m) => m.id === command.id))
        fail("Unknown marker", command.id);
      return {
        ...document,
        metadata: {
          ...document.metadata,
          markers:
            command.type === "marker.remove"
              ? document.metadata.markers.filter((m) => m.id !== command.id)
              : document.metadata.markers.map((m) =>
                  m.id === command.id ? patched(m, command.patch) : m,
                ),
        },
      };
    }
    case "clip.roll": {
      const result = edit.rollTrim(
        project,
        command.leftId,
        command.rightId,
        command.at,
      );
      const made = edited(result, command, command.leftId);
      return { ...document, project: made };
    }
    case "clips.move": {
      const result = edit.moveClips(
        project,
        command.moves.map((m) => ({ clip: m.id, to: m.at, track: m.trackId })),
      );
      const made = edited(result, command, command.moves[0]?.id);
      return { ...document, project: made };
    }
    case "clip.move":
    case "clip.trim":
    case "clip.split": {
      let result: edit.EditResult;
      const found = indexDocument(document).clips.get(command.id);
      const syncTracks =
        "ripple" in command && command.ripple && found
          ? syncTrackIds(document, found.trackId)
          : [];
      if (command.type === "clip.move")
        result = command.trackId
          ? edit.moveToTrack(project, command.id, command.trackId, command.at)
          : edit.move(project, command.id, command.at);
      else if (command.type === "clip.trim")
        result = command.ripple
          ? edit.rippleTrim(project, command.id, command.edge, command.at, {
              syncTracks,
            })
          : edit.trim(project, command.id, command.edge, command.at);
      else result = edit.split(project, command.id, command.at, command.newId);
      const made = edited(result, command, command.id);
      let next = followTimeline({ ...document, project: made }, result);
      if (command.type === "clip.split" && found)
        next = afterSplit(
          next,
          clipsOn(next, found.trackId),
          command.newId,
          command.id,
        );
      return next;
    }
    case "clip.delete":
      return deleteClips(document, [command.id], command);
    case "clips.delete":
      return deleteClips(document, command.ids, command);
    case "clip.update":
      return changeClip(document, command.id, (c) => {
        const next = patched(c, command.patch);
        if (next.cache === "auto") delete next.cache;
        if (next.motion_blur === false) delete next.motion_blur;
        if (next.frame_interpolation === "hold")
          delete next.frame_interpolation;
        return next;
      });
    case "clip.replace": {
      const index = indexDocument(document);
      const found = index.clips.get(command.clip.id);
      if (!found) fail("Unknown clip", command.clip.id);
      const held = index.tracks.get(found.trackId)!;
      const clips = held.clips ?? [];
      const at = clips.findIndex((c) => c.id === command.clip.id);
      const owned = ownComposition(
        replaceTrack(project, {
          ...held,
          clips: clips.filter((_, i) => i !== at),
        }),
        command.clip,
      );
      return withCopiedGraphs(
        {
          ...document,
          project: replaceTrack(owned.project, {
            ...held,
            clips: clips.map((c, i) => (i === at ? owned.clip : c)),
          }),
        },
        owned.copies,
      );
    }
    case "effect.add":
    case "effect.remove":
    case "effect.update":
    case "effect.reorder": {
      const found = indexDocument(document).clips.get(command.id);
      if (!found) fail("Unknown clip", command.id);
      // Another clip may show the same composition; the edit is this clip's alone.
      const detached = detachComposition(project, command.id);
      const current = effectStack(detached.project, found.clip);
      if (!current)
        fail(
          "The clip's composition is a graph, not an effect stack; edit it as a graph",
          command.id,
        );
      const order = current.map((entry) => entry.id);
      let stack: StackEntry[] = [...current];
      if (command.type === "effect.add") {
        if (order.includes(command.instanceId)) fail("Duplicate instance ID");
        stack.push({
          id: command.instanceId,
          effect: command.effect,
          bypass: false,
        });
      } else if (command.type === "effect.reorder") {
        if (!sameSet(order, command.ids))
          fail("Effect order must be a permutation");
        stack = command.ids.map((id) => current[order.indexOf(id)]);
      } else {
        const i = order.indexOf(command.instanceId);
        if (i < 0) fail("Unknown effect instance");
        if (command.type === "effect.remove") stack.splice(i, 1);
        else
          stack[i] = {
            id: command.instanceId,
            effect: command.effect,
            bypass: command.bypass ?? stack[i].bypass,
          };
      }
      return withCopiedGraphs(
        {
          ...document,
          project: withEffectStack(detached.project, command.id, stack),
        },
        detached.copies,
      );
    }
    case "clip.detachComposition": {
      if (!indexDocument(document).clips.has(command.id))
        fail("Unknown clip", command.id);
      const detached = detachComposition(project, command.id);
      return withCopiedGraphs(
        { ...document, project: detached.project },
        detached.copies,
      );
    }
    case "graph.create": {
      const found = indexDocument(document).clips.get(command.clipId);
      if (!found) fail("Unknown clip", command.clipId);
      if (found.clip.composition != null)
        fail("The clip already has a composition", command.clipId);
      const id =
        command.compositionId ??
        freeCompositionId(project, `${command.clipId}-fx`);
      if (findComposition(project, id)) fail("Duplicate composition", id);
      const created: Composition = {
        id,
        nodes: [{ id: "clip", op: { type: "clip" } }],
        output: "clip",
      };
      return changeClip(
        {
          ...document,
          project: {
            ...project,
            compositions: [...(project.compositions ?? []), created],
          },
        },
        command.clipId,
        (c) => ({ ...c, composition: { id } }),
      );
    }
    case "graph.node.add": {
      const next = changeComposition(document, command.compositionId, (c) => {
        if ((c.nodes ?? []).some((n) => n.id === command.node.id))
          fail("Duplicate node", command.node.id);
        return { ...c, nodes: [...(c.nodes ?? []), command.node] };
      });
      return command.position
        ? withLayout(next, command.compositionId, {
            [command.node.id]: command.position,
          })
        : next;
    }
    case "graph.node.update":
      return changeComposition(document, command.compositionId, (c) => {
        nodeIn(c, command.node.id);
        return {
          ...c,
          nodes: (c.nodes ?? []).map((n) =>
            n.id === command.node.id ? command.node : n,
          ),
        };
      });
    case "graph.node.remove": {
      // A control goes with the node it exposes, as do the values group nodes set for it.
      let dropped: string[] = [];
      const next = changeComposition(document, command.compositionId, (c) => {
        for (const id of command.ids) nodeIn(c, id);
        const kept = withoutNodes(c, command.ids);
        const names = new Set((kept.controls ?? []).map((k) => k.name));
        dropped = (c.controls ?? [])
          .map((k) => k.name)
          .filter((name) => !names.has(name));
        return kept;
      });
      if (!dropped.length) return next;
      return mapGroupNodes(next, command.compositionId, (op) => ({
        ...op,
        controls: Object.fromEntries(
          Object.entries(op.controls ?? {}).filter(
            ([name]) => !dropped.includes(name),
          ),
        ),
      }));
    }
    case "graph.connect":
    case "graph.disconnect":
      return changeComposition(document, command.compositionId, (c) => {
        const target = nodeIn(c, command.to);
        let op = target.op;
        let key = command.input;
        if (command.type === "graph.connect") {
          nodeIn(c, command.from);
          if (command.from === command.to)
            fail("A node cannot read its own picture", command.to);
          if (key === "layer") {
            if (op.type !== "merge")
              fail("Only a merge has layers", command.to);
            op = { ...op, layers: [...(op.layers ?? []), { input: null }] };
            key = (op.layers ?? []).length - 1;
          }
        } else if (op.type === "merge" && typeof key === "number") {
          return {
            ...c,
            nodes: (c.nodes ?? []).map((n) =>
              n.id === command.to && op.type === "merge"
                ? {
                    ...n,
                    op: {
                      ...op,
                      layers: (op.layers ?? []).filter((_, i) => i !== key),
                    },
                  }
                : n,
            ),
          };
        }
        if (!acceptsInput(op, key as InputKey))
          fail(`No input ${String(key)} on node ${command.to}`, command.to);
        const connected = withInput(
          op,
          key as InputKey,
          command.type === "graph.connect" ? command.from : null,
        );
        return {
          ...c,
          nodes: (c.nodes ?? []).map((n) =>
            n.id === command.to ? { ...n, op: connected } : n,
          ),
        };
      });
    case "graph.output":
      return changeComposition(document, command.compositionId, (c) => {
        if (command.nodeId !== null) nodeIn(c, command.nodeId);
        return { ...c, output: command.nodeId };
      });
    case "graph.group": {
      const composition = findComposition(project, command.compositionId);
      if (!composition) fail("Unknown composition", command.compositionId);
      const groupId = command.groupId ?? freeNodeId(composition, "group");
      const definitionId =
        command.definitionId ??
        freeCompositionId(project, `${command.compositionId}-group`);
      if (findComposition(project, definitionId))
        fail("A composition already has this id", definitionId);
      let grouped: ReturnType<typeof groupNodes>;
      try {
        grouped = groupNodes(composition, command.ids, groupId, definitionId);
      } catch (error) {
        fail((error as Error).message, command.compositionId);
      }
      const layout = graphLayout(document)[command.compositionId] ?? {};
      // What moved into the definition; selected group inputs stay.
      const moved = new Set(
        (grouped.definition.nodes ?? []).map((node) => node.id),
      );
      const grouping = command.ids.filter((id) => moved.has(id));
      const placed = grouping
        .map((id) => layout[id])
        .filter((p): p is GraphPosition => p !== undefined);
      const centre = placed.length
        ? {
            x: placed.reduce((sum, p) => sum + p.x, 0) / placed.length,
            y: placed.reduce((sum, p) => sum + p.y, 0) / placed.length,
          }
        : { x: 0, y: 0 };
      const inner: Record<string, GraphPosition> = {};
      for (const id of grouping) if (layout[id]) inner[id] = layout[id];
      const left = Math.min(...placed.map((p) => p.x), centre.x) - 220;
      (grouped.definition.nodes ?? [])
        .filter((node) => node.op.type === "group_input")
        .forEach((node, index) => {
          inner[node.id] = { x: left, y: centre.y + index * 110 };
        });
      let next: DraftDocument = {
        ...document,
        project: {
          ...project,
          compositions: [
            ...(project.compositions ?? []).map((c) =>
              c.id === command.compositionId ? grouped.parent : c,
            ),
            grouped.definition,
          ],
        },
      };
      next = withLayout(next, command.compositionId, { [groupId]: centre });
      next = withGraphName(next, definitionId, command.name);
      return withLayout(next, definitionId, inner);
    }
    case "graph.ungroup": {
      const composition = findComposition(project, command.compositionId);
      if (!composition) fail("Unknown composition", command.compositionId);
      const group = nodeIn(composition, command.nodeId);
      if (group.op.type !== "group")
        fail("Only a group node ungroups", command.nodeId);
      // A bypassed group passes its first input through, which inlined nodes cannot express.
      if (group.bypass)
        fail(
          `Turn group ${command.nodeId} on before ungrouping it: ungrouped, its nodes would draw`,
          command.nodeId,
        );
      const definition = findComposition(project, group.op.composition);
      if (!definition) fail("Unknown composition", group.op.composition);
      const { parent, ids } = ungroupNode(
        composition,
        command.nodeId,
        definition,
      );
      let next: DraftDocument = {
        ...document,
        project: {
          ...project,
          compositions: (project.compositions ?? []).map((c) =>
            c.id === command.compositionId ? parent : c,
          ),
        },
      };
      const layout = graphLayout(document);
      const at = layout[command.compositionId]?.[command.nodeId] ?? {
        x: 0,
        y: 0,
      };
      const inner = layout[definition.id] ?? {};
      const placed = [...ids].filter(([id]) => inner[id]);
      const cx =
        placed.reduce((sum, [id]) => sum + inner[id].x, 0) /
        Math.max(1, placed.length);
      const cy =
        placed.reduce((sum, [id]) => sum + inner[id].y, 0) /
        Math.max(1, placed.length);
      next = withLayout(
        next,
        command.compositionId,
        Object.fromEntries(
          [...ids].map(([id, outer], index) => [
            outer,
            inner[id]
              ? { x: at.x + inner[id].x - cx, y: at.y + inner[id].y - cy }
              : { x: at.x + index * 40, y: at.y + 120 },
          ]),
        ),
      );
      return next;
    }
    case "composition.add":
      if (findComposition(project, command.composition.id))
        fail("A composition already has this id", command.composition.id);
      return {
        ...document,
        project: {
          ...project,
          compositions: [...(project.compositions ?? []), command.composition],
        },
      };
    case "graph.port.add": {
      const name = command.name.trim();
      if (!name) fail("A group input needs a name", command.compositionId);
      const next = changeComposition(document, command.compositionId, (c) => {
        if ((c.inputs ?? []).includes(name))
          fail("A group input already has this name", command.compositionId);
        return { ...c, inputs: [...(c.inputs ?? []), name] };
      });
      return mapGroupNodes(next, command.compositionId, (op) => ({
        ...op,
        inputs: [...(op.inputs ?? []), null],
      }));
    }
    case "graph.port.remove": {
      let index = -1;
      const next = changeComposition(document, command.compositionId, (c) => {
        const inputs = c.inputs ?? [];
        index = inputs.indexOf(command.name);
        if (index < 0) fail("Unknown group input", command.name);
        const nodes = c.nodes ?? [];
        if (
          nodes.some(
            (node) => node.op.type === "group_input" && node.op.index === index,
          )
        )
          fail("A node reads this group input", command.name);
        return {
          ...c,
          inputs: inputs.filter((_, at) => at !== index),
          nodes: nodes.map((node) =>
            node.op.type === "group_input" && node.op.index > index
              ? { ...node, op: { ...node.op, index: node.op.index - 1 } }
              : node,
          ),
        };
      });
      return mapGroupNodes(next, command.compositionId, (op) => ({
        ...op,
        inputs: (op.inputs ?? []).filter((_, at) => at !== index),
      }));
    }
    case "graph.port.rename": {
      const name = command.newName.trim();
      if (!name) fail("A group input needs a name", command.compositionId);
      const composition = findComposition(project, command.compositionId);
      if (!composition) fail("Unknown composition", command.compositionId);
      const inputs = composition.inputs ?? [];
      if (!inputs.includes(command.name))
        fail("Unknown group input", command.name);
      if (name === command.name) return document;
      if (inputs.includes(name))
        fail("A group input already has this name", command.compositionId);
      return changeComposition(document, command.compositionId, (c) => ({
        ...c,
        inputs: inputs.map((input) => (input === command.name ? name : input)),
      }));
    }
    case "graph.control.add":
      return changeComposition(document, command.compositionId, (c) => {
        const target = nodeIn(c, command.control.node);
        if (target.op.type !== "effect" && target.op.type !== "transition")
          fail("Only an effect's settings are controls", command.control.node);
        const controls = c.controls ?? [];
        if (controls.some((control) => control.name === command.control.name))
          fail("A control already has this name", command.compositionId);
        return { ...c, controls: [...controls, { ...command.control }] };
      });
    case "graph.control.remove": {
      const next = changeComposition(document, command.compositionId, (c) => {
        const controls = (c.controls ?? []).filter(
          (control) => control.name !== command.name,
        );
        if (controls.length === (c.controls ?? []).length)
          fail("Unknown control", command.name);
        return { ...c, controls };
      });
      return mapGroupNodes(next, command.compositionId, (op) => {
        const { [command.name]: _dropped, ...controls } = op.controls ?? {};
        return { ...op, controls };
      });
    }
    case "composition.create": {
      if (findComposition(project, command.compositionId))
        fail("A composition already has this id", command.compositionId);
      if (
        project.sources.some((s) => s.id === command.sourceId) ||
        document.assets[command.sourceId]
      )
        fail("A source already has this id", command.sourceId);
      const composition: Composition = {
        id: command.compositionId,
        nodes: [
          {
            id: "background",
            op: {
              type: "generator",
              generator: {
                type: "fill",
                paint: {
                  type: "solid",
                  color: { red: 0.12, green: 0.12, blue: 0.14, alpha: 1 },
                },
              },
            },
          },
        ],
        output: "background",
      };
      return withLayout(
        {
          ...document,
          assets: {
            ...document.assets,
            [command.sourceId]: {
              id: command.sourceId,
              kind: "composition",
              name: command.name,
              contentRevision: 0,
            },
          },
          project: {
            ...project,
            sources: [
              ...project.sources,
              {
                id: command.sourceId,
                kind: "composition",
                composition: command.compositionId,
              },
            ],
            compositions: [...(project.compositions ?? []), composition],
          },
        },
        command.compositionId,
        { background: { x: 0, y: 0 } },
      );
    }
    case "graph.layout":
      if (!findComposition(project, command.compositionId))
        fail("Unknown composition", command.compositionId);
      return withLayout(document, command.compositionId, command.positions);
    case "cue.add":
    case "cue.update":
    case "cue.remove":
    case "cue.split":
    case "cue.trim": {
      if (!track?.captions) fail("Not a caption track", command.trackId);
      const key = `${track.id}/cues`;
      const nextIds = [...(document.metadata.instanceIds[key] ?? [])];
      const cues = [...(track.captions.cues ?? [])];
      // Cues stay in start order; overlaps are for validation to report.
      const place = (instanceId: string, cue: CaptionCue) => {
        const at = cues.findIndex(
          (c) => c.timeline_range.start > cue.timeline_range.start,
        );
        const index = at < 0 ? cues.length : at;
        cues.splice(index, 0, cue);
        nextIds.splice(index, 0, instanceId);
      };
      if (command.type === "cue.add") {
        if (nextIds.includes(command.instanceId)) fail("Duplicate cue");
        place(command.instanceId, command.cue);
      } else {
        const i = nextIds.indexOf(command.instanceId);
        if (i < 0) fail("Unknown cue");
        const [held] = cues.splice(i, 1);
        nextIds.splice(i, 1);
        if (command.type === "cue.update")
          place(command.instanceId, command.cue);
        if (command.type === "cue.split") {
          if (nextIds.includes(command.newInstanceId)) fail("Duplicate cue");
          const [first, second] = splitCue(held, command.at);
          place(command.instanceId, first);
          place(command.newInstanceId, second);
        }
        if (command.type === "cue.trim")
          place(command.instanceId, trimCue(held, command.start, command.end));
      }
      return ids(
        {
          ...document,
          project: replaceTrack(project, {
            ...track,
            captions: { ...track.captions, cues },
          }),
        },
        key,
        nextIds,
      );
    }
    case "data.put": {
      const sets = project.data ?? [];
      const at = sets.findIndex((set) => set.id === command.dataSet.id);
      return {
        ...document,
        project: {
          ...project,
          data:
            at < 0
              ? [...sets, command.dataSet]
              : sets.map((set, index) =>
                  index === at ? command.dataSet : set,
                ),
        },
      };
    }
    case "data.remove": {
      const sets = project.data ?? [];
      if (!sets.some((set) => set.id === command.id))
        fail("Unknown data set", command.id);
      const data = sets.filter((set) => set.id !== command.id);
      // The engine writes no data list when it is empty.
      const { data: _removed, ...rest } = project;
      return {
        ...document,
        project: data.length ? { ...rest, data } : rest,
      };
    }
    case "asset.put": {
      for (const part of [command.source, command.resource])
        if (part && part.id !== command.asset.id)
          fail("A source or resource must have its asset's id", part.id);
      const previous = document.assets[command.asset.id];
      if (previous && command.asset.contentRevision < previous.contentRevision)
        fail("Asset revision cannot go backwards");
      const sources = command.source
        ? [
            ...project.sources.filter((s) => s.id !== command.source!.id),
            command.source,
          ]
        : project.sources;
      const resources = command.resource
        ? [
            ...(project.effect_resources ?? []).filter(
              (r) => r.id !== command.resource!.id,
            ),
            command.resource,
          ]
        : project.effect_resources;
      return {
        ...document,
        assets: { ...document.assets, [command.asset.id]: command.asset },
        project: {
          ...project,
          sources,
          ...(resources ? { effect_resources: resources } : {}),
        },
      };
    }
    case "asset.remove": {
      const assets = { ...document.assets };
      delete assets[command.id];
      return {
        ...document,
        assets,
        project: {
          ...project,
          sources: project.sources.filter((s) => s.id !== command.id),
          effect_resources: (project.effect_resources ?? []).filter(
            (s) => s.id !== command.id,
          ),
        },
      };
    }
    default: {
      const exhaustive: never = command;
      return fail(
        `Unknown command type ${String((exhaustive as { type?: unknown }).type)}`,
      );
    }
  }
}
/** Ids of the compositions `clips` draw, their sources', and transitively what those use. */
function reachedCompositions(
  project: Project,
  clips: readonly Clip[],
): Set<string> {
  const sources = new Map(project.sources.map((s) => [s.id, s]));
  const reached = new Set<string>();
  const pending: string[] = [];
  for (const clip of clips) {
    if (clip.composition) pending.push(clip.composition.id);
    const source = sources.get(clip.source_id)?.composition;
    if (source) pending.push(source);
  }
  while (pending.length) {
    const id = pending.pop()!;
    if (reached.has(id)) continue;
    reached.add(id);
    for (const node of findComposition(project, id)?.nodes ?? []) {
      if (node.op.type === "group") pending.push(node.op.composition);
      if (node.op.type === "media") {
        const used = sources.get(node.op.source_id)?.composition;
        if (used) pending.push(used);
      }
    }
  }
  return reached;
}
function apply(document: DraftDocument, command: Command): DraftDocument {
  if (command.type === "transaction") {
    const run = (start: DraftDocument) => command.commands.reduce(apply, start);
    return command.commands.length > 1
      ? withCarriedIndex(document, run)
      : run(document);
  }
  const next = reduce(document, command);
  assertLocksKept(document, next, command);
  carryIndex(document, next);
  return next;
}
function assertLocksKept(
  document: DraftDocument,
  next: DraftDocument,
  command: Command | { readonly type: "edit" },
): void {
  const locked = document.project.timeline.tracks.filter(
    (t) => document.metadata.tracks[t.id]?.locked,
  );
  if (!locked.length) return;
  const before = document.project;
  const after = next.project;
  const assetsSame = next.assets === document.assets;
  const sourcesSame = assetsSame && after.sources === before.sources;
  const resourcesSame =
    assetsSame && after.effect_resources === before.effect_resources;
  const compositionsSame = after.compositions === before.compositions;
  const dataChanged = changedDataSets(before, after);
  let references: readonly DataReference[] | null = null;
  const tracksAfter =
    after.timeline.tracks === before.timeline.tracks
      ? null
      : new Map(after.timeline.tracks.map((t) => [t.id, t]));
  const byId = <T extends { readonly id: string }>(items: readonly T[]) =>
    new Map(items.map((item) => [item.id, item]));
  let sources: [Map<string, MediaSource>, Map<string, MediaSource>] | null =
    null;
  let resources:
    [Map<string, EffectResource>, Map<string, EffectResource>] | null = null;
  const assetChanged = (id: string) => next.assets[id] !== document.assets[id];
  for (const track of locked) {
    const metadataChanged =
      (next.metadata.tracks[track.id]?.enabled ?? true) !==
        (document.metadata.tracks[track.id]?.enabled ?? true) ||
      (next.metadata.clips !== document.metadata.clips &&
        (track.clips ?? []).some(
          (c) => next.metadata.clips[c.id] !== document.metadata.clips[c.id],
        ));
    const changed = () => {
      if (tracksAfter && tracksAfter.get(track.id) !== track) return true;
      if (
        !compositionsSame &&
        [...reachedCompositions(before, track.clips ?? [])].some(
          (id) => findComposition(after, id) !== findComposition(before, id),
        )
      )
        return true;
      if (!sourcesSame) {
        sources ??= [byId(before.sources), byId(after.sources)];
        const [was, is] = sources;
        if (
          [...shownSources(before, [track])].some(
            (id) => is.get(id) !== was.get(id) || assetChanged(id),
          )
        )
          return true;
      }
      if (dataChanged.size) {
        references ??= dataReferences(before);
        const clips = new Set((track.clips ?? []).map((c) => c.id));
        const compositions = reachedCompositions(before, track.clips ?? []);
        const sources = shownSources(before, [track]);
        const reads = (r: DataReference) => {
          const owner = r.owner;
          switch (owner.kind) {
            case "clip":
              return clips.has(owner.clip);
            case "track":
            case "transition":
              return owner.track === track.id;
            case "node":
              return compositions.has(owner.composition);
            case "source":
              return sources.has(owner.source);
            case "master":
            case "bus":
              return false;
          }
        };
        if (references.some((r) => dataChanged.has(r.data) && reads(r)))
          return true;
      }
      if (!resourcesSame) {
        resources ??= [
          byId(before.effect_resources ?? []),
          byId(after.effect_resources ?? []),
        ];
        const [was, is] = resources;
        if (
          [...drawnEffectResources(before, [track])].some(
            (id) => is.get(id) !== was.get(id) || assetChanged(id),
          )
        )
          return true;
      }
      return false;
    };
    if (metadataChanged || changed())
      throw new EditorError(
        "locked",
        "Track is locked",
        command.type,
        track.id,
      );
  }
}
/**
 * `next` without the editor metadata (entries, instance id lists and node positions) of the clips,
 * tracks and nodes `before` has and `next` lost, or that came and went on the way to `next`. A clip
 * that moved keeps its id and its metadata. Only tracks and compositions that are not the same
 * objects in both are walked.
 */
function withoutRemovedMetadata(
  before: DraftDocument,
  next: DraftDocument,
): DraftDocument {
  return withoutLostPositions(
    before,
    withoutPassingMetadata(before, withoutLostMetadata(before, next)),
  );
}
function withoutLostPositions(
  before: DraftDocument,
  next: DraftDocument,
): DraftDocument {
  const layout = next.metadata.graphLayout;
  const { compositions } = next.project;
  if (
    !layout ||
    (layout === before.metadata.graphLayout &&
      compositions === before.project.compositions)
  )
    return next;
  const left: Record<string, GraphLayout[string]> = { ...layout };
  let lost = false;
  for (const composition of compositions ?? []) {
    const positions = layout[composition.id];
    if (
      !positions ||
      (positions === before.metadata.graphLayout?.[composition.id] &&
        composition === findComposition(before.project, composition.id))
    )
      continue;
    const nodes = new Set((composition.nodes ?? []).map((node) => node.id));
    const entries = Object.entries(positions);
    const kept = entries.filter(([id]) => nodes.has(id));
    if (kept.length === entries.length) continue;
    lost = true;
    if (kept.length) left[composition.id] = Object.fromEntries(kept);
    else delete left[composition.id];
  }
  return lost
    ? { ...next, metadata: { ...next.metadata, graphLayout: left } }
    : next;
}
function withoutPassingMetadata(
  before: DraftDocument,
  next: DraftDocument,
): DraftDocument {
  const added = <K extends "clips" | "tracks" | "instanceIds">(field: K) => {
    const [was, is] = [before.metadata[field], next.metadata[field]];
    return was === is
      ? []
      : Object.keys(is).filter((key) => !Object.hasOwn(was, key));
  };
  const keys = {
    clips: added("clips"),
    tracks: added("tracks"),
    instanceIds: added("instanceIds"),
  };
  if (!keys.clips.length && !keys.tracks.length && !keys.instanceIds.length)
    return next;
  const { tracks } = next.project.timeline;
  const trackIds = new Set(tracks.map((track) => track.id));
  const clipIds = new Set(
    tracks.flatMap((track) => (track.clips ?? []).map((clip) => clip.id)),
  );
  const ownerless = {
    clips: keys.clips.filter((id) => !clipIds.has(id)),
    tracks: keys.tracks.filter((id) => !trackIds.has(id)),
    instanceIds: keys.instanceIds.filter((key) => {
      const at = key.lastIndexOf("/");
      const owners = key.slice(at) === "/masks" ? clipIds : trackIds;
      return !owners.has(key.slice(0, at));
    }),
  };
  return withoutEntries(next, ownerless);
}
function withoutEntries(
  document: DraftDocument,
  gone: {
    readonly clips: readonly string[];
    readonly tracks: readonly string[];
    readonly instanceIds: readonly string[];
  },
): DraftDocument {
  if (!gone.clips.length && !gone.tracks.length && !gone.instanceIds.length)
    return document;
  const without = <T>(
    entries: Readonly<Record<string, T>>,
    ids: readonly string[],
  ) => {
    const left = { ...entries };
    for (const id of ids) delete left[id];
    return left;
  };
  const { metadata } = document;
  return {
    ...document,
    metadata: {
      ...metadata,
      clips: without(metadata.clips, gone.clips),
      tracks: without(metadata.tracks, gone.tracks),
      instanceIds: without(metadata.instanceIds, gone.instanceIds),
    },
  };
}
function withoutLostMetadata(
  before: DraftDocument,
  next: DraftDocument,
): DraftDocument {
  const old = before.project.timeline.tracks;
  const now = next.project.timeline.tracks;
  if (old === now) return next;
  const kept = new Set<Track>(now);
  const changed = old.filter((track) => !kept.has(track));
  if (!changed.length) return next;
  const unchanged = new Set<Track>(old);
  const added = now.filter((track) => !unchanged.has(track));
  const byId = new Map(added.map((track) => [track.id, track]));
  // A track whose clips keep their ids in place (a move or trim) loses no clip.
  const sameIds = (before: Track) => {
    const track = byId.get(before.id);
    const after = track?.clips ?? [];
    const clips = before.clips ?? [];
    return (
      track !== undefined &&
      clips.length === after.length &&
      clips.every((clip, index) => clip.id === after[index].id)
    );
  };
  const losing = changed.filter((track) => !sameIds(track));
  if (!losing.length) return next;
  const present = new Set<string>();
  for (const track of added)
    for (const clip of track.clips ?? []) present.add(clip.id);
  const trackIds = new Set(now.map((track) => track.id));
  const clips = losing
    .flatMap((track) => (track.clips ?? []).map((clip) => clip.id))
    .filter((id) => !present.has(id));
  const tracks = losing
    .map((track) => track.id)
    .filter((id) => !trackIds.has(id));
  const { metadata } = next;
  const stale = [
    ...clips.map((id) => `${id}/masks`),
    ...tracks.flatMap((id) => [`${id}/cues`, `${id}/transitions`]),
  ].filter((key) => key in metadata.instanceIds);
  return withoutEntries(next, {
    clips: clips.filter((id) => id in metadata.clips),
    tracks: tracks.filter((id) => id in metadata.tracks),
    instanceIds: stale,
  });
}
/**
 * Puts an engine edit result (`alpha2/apply-edit` `AppliedEdit`, computed from `document`'s
 * project) in `document`, then runs `then` on it as one transaction. Clips the edit created get the
 * editor metadata of the clip each was cut from (`report.created[].from`); removed clips lose
 * theirs, and so do the caption cues it removed (`report.cues`). Every part the edit left equal
 * to `document`'s keeps `document`'s object, so a locked track the edit did not touch passes the
 * lock check; the rest is the engine's project as written. A `remove_ranges` that ripples the
 * timeline (`request.ripple` `"timeline"`, the default) moves the markers after each removed range
 * back with the time, as it moves timeline-anchored data.
 *
 * Never throws. A refusal is `{ ok: false }` with an `EditorError`, `locked` for a change to a
 * locked track, `sync_conflict` for a marker in a removed range, `invalid_result` for a result that
 * does not validate (an engine defect), or the refusal of a `then` command. `document` is not
 * modified, and the result is deep-frozen.
 */
export function executeEditResult(
  document: EditorDocument,
  applied: Pick<AppliedEdit, "projectJson" | "report">,
  {
    request,
    then = [],
  }: { readonly request: EditRequest; readonly then?: readonly Command[] },
): Result<EditorDocument> {
  let edited: EditorDocument;
  try {
    edited = editedDocument(document, applied, request);
  } catch (cause) {
    return { ok: false, error: asEditorError(cause) };
  }
  return then.length
    ? executeCommand(edited, { type: "transaction", commands: then })
    : { ok: true, value: edited };
}
function editedDocument(
  document: EditorDocument,
  applied: Pick<AppliedEdit, "projectJson" | "report">,
  request: EditRequest,
): EditorDocument {
  let next: DraftDocument = withoutRemovedMetadata(document, {
    ...document,
    project: shareUnchangedParts(
      document.project,
      parseFrozenJson(applied.projectJson) as Project,
    ),
  });
  const { clips } = indexDocument(next);
  const clipOf = (id: string) => clips.get(id)?.clip;
  for (const created of applied.report.created)
    next = afterSplit(next, clipOf, created.id, created.from);
  for (const { track, removed } of applied.report.cues ?? []) {
    const key = `${track}/cues`;
    const previous = next.metadata.instanceIds[key];
    if (!previous) continue;
    const gone = new Set(removed);
    next = ids(
      next,
      key,
      previous.filter((_, index) => !gone.has(index)),
    );
  }
  const undrawn = withoutUndrawn(document.project, next.project);
  if (undrawn.removed.size)
    next = withoutGraphs(
      { ...next, project: undrawn.project },
      undrawn.removed,
    );
  if (
    request.op === "remove_ranges" &&
    (request.ripple ?? "timeline") === "timeline"
  )
    next = moveTimeMetadata(next, { removed: applied.report.removed });
  assertLocksKept(document, next, { type: "edit" });
  const result = freeze(withInstanceIds(canonicalDocument(next)));
  try {
    validateDocument(result);
  } catch (cause) {
    throw new EditorError(
      "invalid_result",
      `The engine's edit result does not validate: ${cause instanceof Error ? cause.message : String(cause)}`,
      "edit",
      undefined,
      true,
      { cause },
    );
  }
  return result;
}
function asEditorError(cause: unknown): EditorError {
  return cause instanceof EditorError
    ? cause
    : new EditorError(
        "invalid_command",
        String(cause),
        "dispatch",
        undefined,
        true,
        { cause },
      );
}
/**
 * Applies `command` to `document` and checks the document it makes, once: a transaction may pass
 * through states no document may have. `gesture` checks only what a pointer move can change (see
 * `validateDocumentShape`); the gesture validates in full when it commits.
 *
 * Never throws: a refusal is `{ ok: false }` with an `EditorError`: `invalid_command`, `locked`, an
 * edit code from `alpha2/edit`, `data_referenced` or `matte_source` for something removed that the
 * result still reads, `invalid_result` for a result that breaks another rule of the model, or a
 * validation code about the editor's own data. `document` and `command` are not modified;
 * compositions the edit leaves undrawn are removed from the result, which is deep-frozen.
 */
export function executeCommand(
  document: EditorDocument,
  command: Command,
  { gesture = false }: { gesture?: boolean } = {},
): Result<EditorDocument> {
  try {
    const reduced = withoutRemovedMetadata(
      document,
      edit.deferValidation(() => apply(document, frozenCopy(command))),
    );
    assertRemovedUnread(document.project, reduced.project, command.type);
    const undrawn = withoutUndrawn(document.project, reduced.project);
    const next = freeze(
      withInstanceIds(
        canonicalDocument(
          withoutGraphs(
            undrawn.removed.size
              ? { ...reduced, project: undrawn.project }
              : reduced,
            undrawn.removed,
          ),
        ),
      ),
    );
    validateResult(next, command, gesture);
    return { ok: true, value: next };
  } catch (cause) {
    return { ok: false, error: asEditorError(cause) };
  }
}
function validateResult(
  document: EditorDocument,
  command: Command,
  gesture: boolean,
): void {
  try {
    if (gesture) {
      validateDocumentShape(document);
      assertProjection(document);
    } else validateDocument(document);
  } catch (cause) {
    if (!(cause instanceof EditorError) || cause.code !== "invalid_project")
      throw cause;
    throw new EditorError(
      "invalid_result",
      cause.message,
      command.type,
      undefined,
      true,
      { cause },
    );
  }
}
