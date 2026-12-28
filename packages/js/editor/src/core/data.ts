import { dataReferences, describeDataReference } from "alpha2/project";
import type {
  Animated,
  DataMeasure,
  DataRemap,
  DataReference,
  DataSpace,
  DataVia,
  Project,
  Track,
} from "alpha2/project";
import { EditorError } from "./document.js";

/** A value that follows a data channel at render time instead of holding its own. */
export type DataBoundValue = Extract<Animated<unknown>, { mode: "data" }>;

/** What {@link dataValue} binds to. */
export interface DataValueOptions {
  readonly data: string;
  readonly channel: string;
  /** The clip or media node whose time map reads a source-anchored set; omit for the timeline. */
  readonly via?: DataVia;
  /** Whether a point read through `via` lands in the clip's `picture` or on the `canvas`. */
  readonly space?: DataSpace;
  /** Whether a point is mapped as a `position` (default) or an `extent` (width and height). */
  readonly measure?: DataMeasure;
  /** `[x, y]` added to a point after the space mapping. */
  readonly offset?: readonly [number, number];
  /** A linear map of a scalar. */
  readonly remap?: DataRemap;
}

/**
 * A value bound to a data channel, for a `clip.update`, `track.update` or `graph.node.update`
 * patch. Only the given options are written; validation of the command checks them against the
 * set (kind, channel, `via`, `space`, `measure`).
 */
export function dataValue(options: DataValueOptions): DataBoundValue {
  return {
    mode: "data",
    data: options.data,
    channel: options.channel,
    ...(options.via === undefined ? {} : { via: options.via }),
    ...(options.space === undefined ? {} : { space: options.space }),
    ...(options.measure === undefined ? {} : { measure: options.measure }),
    ...(options.offset === undefined ? {} : { offset: options.offset }),
    ...(options.remap === undefined ? {} : { remap: options.remap }),
  };
}

/** Whether `value` follows a data channel (`mode: "data"`). */
export function isDataBound(value: unknown): value is DataBoundValue {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as { mode?: unknown }).mode === "data"
  );
}

/**
 * Refuses `after`, the project an edit made of `before`, when it still reads a data set, clip or
 * source the edit removed.
 */
export function assertRemovedUnread(
  before: Project,
  after: Project,
  operation: string,
): void {
  const clips = removedClips(before, after);
  const sets = removedIds(before.data ?? [], after.data ?? []);
  const sources = removedIds(before.sources, after.sources);
  if (sets.size || (clips.size && before.data?.length))
    assertReferencesKept(dataReferences(after), sets, clips, operation);
  if (sources.size) assertSourcesUnanchored(after, sources, operation);
  if (clips.size) assertMattesKept(after, clips, operation);
}

function removedIds(
  before: readonly { readonly id: string }[],
  after: readonly { readonly id: string }[],
): ReadonlySet<string> {
  if (before === after) return new Set();
  let start = 0;
  while (start < before.length && before[start] === after[start]) start += 1;
  let same = 0;
  while (
    same < Math.min(before.length, after.length) - start &&
    before.at(-1 - same) === after.at(-1 - same)
  )
    same += 1;
  const changed = (items: typeof before) =>
    items.slice(start, items.length - same).map((item) => item.id);
  const kept = new Set(changed(after));
  return new Set(changed(before).filter((id) => !kept.has(id)));
}

function removedClips(before: Project, after: Project): ReadonlySet<string> {
  const now = new Set(after.timeline.tracks);
  const was = new Set(before.timeline.tracks);
  const clipsOf = (tracks: readonly Track[]) =>
    tracks.flatMap((track) => track.clips ?? []);
  return removedIds(
    clipsOf(before.timeline.tracks.filter((track) => !now.has(track))),
    clipsOf(after.timeline.tracks.filter((track) => !was.has(track))),
  );
}

function assertReferencesKept(
  all: readonly DataReference[],
  sets: ReadonlySet<string>,
  clips: ReadonlySet<string>,
  operation: string,
): void {
  const refuse = (
    what: string,
    id: string,
    references: readonly DataReference[],
  ) => {
    throw new EditorError(
      "data_referenced",
      `${what} by ${references.map(describeDataReference).join(", ")}`,
      operation,
      id,
      true,
      { details: { references } },
    );
  };
  const lost = all.find((r) => sets.has(r.data))?.data;
  if (lost !== undefined)
    refuse(
      `Data set ${lost} is read`,
      lost,
      all.filter((r) => r.data === lost),
    );
  const readThrough = all.flatMap((r) =>
    r.via !== undefined && "clip" in r.via && clips.has(r.via.clip)
      ? [{ clip: r.via.clip, reference: r }]
      : [],
  );
  if (readThrough.length)
    refuse(
      `Clip ${readThrough[0].clip} is read through`,
      readThrough[0].clip,
      readThrough.map((read) => read.reference),
    );
}

function assertSourcesUnanchored(
  after: Project,
  removed: ReadonlySet<string>,
  operation: string,
): void {
  const anchored = (after.data ?? []).flatMap((set) =>
    set.anchor.type === "source" && removed.has(set.anchor.source_id)
      ? [{ set: set.id, source: set.anchor.source_id }]
      : [],
  );
  if (!anchored.length) return;
  const { source } = anchored[0];
  const dataSets = anchored
    .filter((entry) => entry.source === source)
    .map((entry) => entry.set);
  throw new EditorError(
    "data_referenced",
    `Data sets ${dataSets.join(", ")} are anchored to source ${source}`,
    operation,
    source,
    true,
    { details: { dataSets } },
  );
}

function assertMattesKept(
  after: Project,
  removed: ReadonlySet<string>,
  operation: string,
): void {
  for (const track of after.timeline.tracks)
    for (const { matte } of track.clips ?? [])
      if (matte != null && removed.has(matte.source))
        throw new EditorError(
          "matte_source",
          `clip ${matte.source} is another clip's matte`,
          operation,
          matte.source,
        );
}

/** Ids of the data sets whose object differs between `before` and `after`, or that only one has. */
export function changedDataSets(
  before: Project,
  after: Project,
): ReadonlySet<string> {
  const changed = new Set<string>();
  if (before.data === after.data) return changed;
  const was = new Map((before.data ?? []).map((set) => [set.id, set]));
  const is = new Map((after.data ?? []).map((set) => [set.id, set]));
  for (const [id, set] of was) if (is.get(id) !== set) changed.add(id);
  for (const id of is.keys()) if (!was.has(id)) changed.add(id);
  return changed;
}
