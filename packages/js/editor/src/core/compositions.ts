import type {
  Clip,
  ClipComposition,
  ClipEffect,
  Composition,
  CompositionNode,
  Project,
} from "alpha2/project";
import { MAX_COMPOSITION_DEPTH, MAX_INLINED_NODES } from "alpha2/project";
import { copyCompositionTree, mapVia } from "alpha2/edit";
import { EditorError } from "./document.js";
import { generatorEffect, nodeEffect } from "./effects.js";

/** One entry of a clip's effect stack, an effect node of its composition. */
export interface StackEntry {
  /** The effect node's id, stable across edits. */
  readonly id: string;
  readonly effect: ClipEffect;
  readonly bypass: boolean;
}

/**
 * A composition of `P`, canonical when `P` is a `CanonicalProject`. The helpers below return parts
 * in their input's form; what they add holds no color or paint, so canonical projects stay
 * canonical.
 */
export type CompositionOf<P extends Project> = NonNullable<
  P["compositions"]
>[number];
/** A clip of `P`, in the form `P` holds it (see {@link CompositionOf}). */
export type ClipOf<P extends Project> = NonNullable<
  P["timeline"]["tracks"][number]["clips"]
>[number];

const compositionIndexes = new WeakMap<
  readonly Composition[],
  Map<string, number>
>();

/**
 * The composition `id` names in `project`. Uses an index cached per compositions array so walks
 * that find many compositions stay linear; a stale index is rebuilt.
 */
export function findComposition<P extends Project>(
  project: P,
  id: string,
): CompositionOf<P> | undefined {
  const compositions: readonly CompositionOf<P>[] = project.compositions ?? [];
  let index = compositionIndexes.get(compositions);
  if (!index) {
    index = new Map(compositions.map((c, i) => [c.id, i]));
    compositionIndexes.set(compositions, index);
  }
  const at = index.get(id);
  if (at !== undefined && compositions[at]?.id === id) return compositions[at];
  if (at !== undefined) compositionIndexes.delete(compositions);
  return compositions.find((c) => c.id === id);
}

/**
 * A clip's effects as a stack, bottom first, when its composition is just a chain of effect nodes
 * over the clip's picture. A clip without a composition has an empty stack. `undefined` when the
 * composition is a graph a stack cannot show (it branches, merges, reads other sources, has
 * loose nodes, or a cycle).
 */
export function effectStack(
  project: Project,
  clip: Clip,
): readonly StackEntry[] | undefined {
  if (clip.composition == null) return [];
  const composition = findComposition(project, clip.composition.id);
  if (!composition) return undefined;
  const nodes = new Map((composition.nodes ?? []).map((n) => [n.id, n]));
  const stack: StackEntry[] = [];
  const seen = new Set<string>();
  let at = composition.output ?? undefined;
  while (at !== undefined) {
    const node = nodes.get(at);
    if (!node || seen.has(at)) return undefined;
    seen.add(at);
    if (node.op.type === "clip") {
      return stack.length + 1 === nodes.size ? stack.reverse() : undefined;
    }
    // Named inputs read another branch, which a stack cannot show.
    if (
      node.op.type !== "effect" ||
      node.op.input == null ||
      Object.keys(node.op.inputs ?? {}).length > 0
    )
      return undefined;
    stack.push({ id: node.id, effect: node.op.effect, bypass: !!node.bypass });
    at = node.op.input;
  }
  return undefined;
}

/** An id based on `base` that no composition in `project` has. */
export function freeCompositionId(project: Project, base: string): string {
  const taken = new Set((project.compositions ?? []).map((c) => c.id));
  let id = base;
  for (let n = 2; taken.has(id); n += 1) id = `${base}~${n}`;
  return id;
}

/**
 * `project` with clip `clipId` showing its picture through `stack`, bottom first. Its composition
 * is rewritten as that chain, or removed with the reference when the stack is empty. It keeps its
 * id and the clip its time mapping; a clip without one gets `<clip id>-fx`. Throws when `clipId`
 * names no clip.
 */
export function withEffectStack<P extends Project>(
  project: P,
  clipId: string,
  stack: readonly StackEntry[],
): P {
  const clip = project.timeline.tracks
    .flatMap((t) => t.clips ?? [])
    .find((c) => c.id === clipId);
  if (!clip) throw new Error(`Unknown clip ${clipId}`);
  // The orphaned composition is removed when the command ends (`executeCommand`).
  if (stack.length === 0) {
    if (clip.composition == null) return project;
    return setClipComposition(project, clipId, undefined) as P;
  }
  const reference: ClipComposition = clip.composition ?? {
    id: freeCompositionId(project, `${clipId}-fx`),
  };
  const previous = findComposition(project, reference.id);
  const taken = new Set(stack.map((entry) => entry.id));
  const kept = previous?.nodes?.find((n) => n.op.type === "clip")?.id;
  let pictureId = kept && !taken.has(kept) ? kept : "clip";
  for (let n = 2; taken.has(pictureId); n += 1) pictureId = `clip~${n}`;
  const nodes: CompositionNode[] = [{ id: pictureId, op: { type: "clip" } }];
  let input = pictureId;
  for (const entry of stack) {
    nodes.push({
      id: entry.id,
      ...(entry.bypass ? { bypass: true } : {}),
      op: { type: "effect", input, effect: entry.effect },
    });
    input = entry.id;
  }
  const controls = previous?.controls?.filter((control) =>
    keepsParam(previous, stack, control),
  );
  const composition: Composition = {
    ...previous,
    id: reference.id,
    nodes,
    output: input,
    ...(controls && controls.length !== previous?.controls?.length
      ? { controls }
      : {}),
  };
  const compositions = project.compositions ?? [];
  return setClipComposition(
    {
      ...project,
      compositions: previous
        ? compositions.map((c) => (c.id === reference.id ? composition : c))
        : [...compositions, composition],
    },
    clipId,
    reference,
  ) as P;
}

function keepsParam(
  previous: Composition,
  stack: readonly StackEntry[],
  { node, param }: { readonly node: string; readonly param: string },
): boolean {
  const now = stack.find((entry) => entry.id === node)?.effect;
  if (!now) return false;
  const op = previous.nodes?.find((n) => n.id === node)?.op;
  const before = op?.type === "effect" ? op.effect : undefined;
  return (
    (before?.id === now.id && before.version === now.version) ||
    Object.hasOwn(now.params ?? {}, param)
  );
}

function setClipComposition(
  project: Project,
  clipId: string,
  reference: ClipComposition | undefined,
): Project {
  return {
    ...project,
    timeline: {
      ...project.timeline,
      tracks: project.timeline.tracks.map((track) =>
        (track.clips ?? []).some((c) => c.id === clipId)
          ? {
              ...track,
              clips: (track.clips ?? []).map((c) => {
                if (c.id !== clipId) return c;
                if (reference) return { ...c, composition: reference };
                const { composition: _removed, ...rest } = c;
                return rest;
              }),
            }
          : track,
      ),
    },
  };
}

/** The compositions `id` draws: itself and the group definitions it uses, each once. */
export function compositionTree<P extends Project>(
  project: P,
  id: string,
): CompositionOf<P>[] {
  const tree: CompositionOf<P>[] = [];
  const seen = new Set<string>();
  const pending = [id];
  while (pending.length) {
    const next = pending.pop()!;
    if (seen.has(next)) continue;
    seen.add(next);
    const composition = findComposition(project, next);
    if (!composition) continue;
    tree.push(composition);
    for (const node of composition.nodes ?? [])
      if (node.op.type === "group") pending.push(node.op.composition);
  }
  return tree;
}

/**
 * Ids of the compositions `project` draws: those clips and composition sources (Library items)
 * show, and transitively those they use through group nodes and composition sources.
 */
export function drawnCompositions(project: Project): Set<string> {
  const roots: string[] = project.sources.flatMap((s) =>
    s.composition ? [s.composition] : [],
  );
  for (const track of project.timeline.tracks)
    for (const clip of track.clips ?? [])
      if (clip.composition != null) roots.push(clip.composition.id);
  return reachedCompositions(project, roots);
}

function reachedCompositions(
  project: Project,
  roots: readonly string[],
): Set<string> {
  const sources = new Map(project.sources.map((s) => [s.id, s]));
  const pending = [...roots];
  const reached = new Set<string>();
  while (pending.length) {
    const id = pending.pop()!;
    if (reached.has(id)) continue;
    reached.add(id);
    for (const node of findComposition(project, id)?.nodes ?? []) {
      if (node.op.type === "group") pending.push(node.op.composition);
      if (node.op.type === "media") {
        const shown = sources.get(node.op.source_id)?.composition;
        if (shown) pending.push(shown);
      }
    }
  }
  return reached;
}

/**
 * `after` without the compositions `before` drew and `after` no longer does, plus group definitions
 * only they drew. A clip owns the composition it shows, so the edit that stops its last use removes
 * it. Compositions `before` did not draw stay, with those they use, so one added for a later edit (a
 * macro's definition) survives. Returns the removed ids.
 */
export function withoutUndrawn<P extends Project>(
  before: Project,
  after: P,
): { readonly project: P; readonly removed: ReadonlySet<string> } {
  const compositions = after.compositions ?? [];
  if (!compositions.length) return { project: after, removed: new Set() };
  const was = drawnCompositions(before);
  const is = drawnCompositions(after);
  const removed = new Set(
    compositions.filter((c) => was.has(c.id) && !is.has(c.id)).map((c) => c.id),
  );
  if (!removed.size) return { project: after, removed };
  const unplaced = compositions.filter((c) => !was.has(c.id));
  for (const id of reachedCompositions(
    after,
    unplaced.map((c) => c.id),
  ))
    removed.delete(id);
  if (!removed.size) return { project: after, removed };
  const kept = compositions.filter((c) => !removed.has(c.id));
  if (kept.length)
    return { project: { ...after, compositions: kept }, removed };
  const { compositions: _removed, ...rest } = after;
  return { project: rest as P, removed };
}

/** What {@link ownCompositions} is given for one clip. */
export interface ClipToOwn<P extends Project> {
  readonly clip: ClipOf<P>;
  /** The compositions the clip drew when it was copied. */
  readonly compositions?: readonly CompositionOf<P>[] | undefined;
}

/**
 * `project` with compositions no other clip draws for each of `entries`, the clips one command puts
 * down (a paste, a duplicate, a copied track); `project` does not hold them yet. A clip with
 * `compositions` shows copies of those. Any other shows a copy of its composition when the project
 * or an earlier entry draws it or a group definition in it, and the composition itself when nothing
 * does. Copies take free ids based on `<root>~<clip id>` ({@link copyComposition}). Returns the
 * clips in the order given and each copy as an `[original id, copy id]` pair.
 */
export function ownCompositions<P extends Project>(
  project: P,
  entries: readonly ClipToOwn<P>[],
): {
  readonly project: P;
  readonly clips: readonly ClipOf<P>[];
  readonly copies: readonly (readonly [string, string])[];
} {
  if (!entries.some(({ clip }) => clip.composition != null))
    return { project, clips: entries.map(({ clip }) => clip), copies: [] };
  const byId = (compositions: readonly CompositionOf<P>[]) =>
    new Map(compositions.map((c) => [c.id, c]));
  const held = byId(project.compositions ?? []);
  const taken = new Set(held.keys());
  const drawn = drawnCompositions(project);
  const added: CompositionOf<P>[] = [];
  const copies: (readonly [string, string])[] = [];
  const clips = entries.map(({ clip, compositions }): ClipOf<P> => {
    const reference = clip.composition;
    if (reference == null) return clip;
    if (!compositions) {
      const tree = compositionTree(project, reference.id);
      if (!tree.some((c) => drawn.has(c.id))) {
        for (const c of tree) drawn.add(c.id);
        return clip;
      }
    }
    const made = copyCompositionTree(
      compositions ? byId(compositions) : held,
      taken,
      reference.id,
      clip.id,
    );
    const id = made.copies.get(reference.id);
    if (id === undefined) return clip;
    added.push(...made.copied);
    copies.push(...made.copies);
    return { ...clip, composition: { ...reference, id } };
  });
  if (!added.length) return { project, clips, copies };
  const compositions = [...(project.compositions ?? []), ...added];
  return { project: { ...project, compositions }, clips, copies };
}

/** {@link ownCompositions} for one clip. */
export function ownComposition<P extends Project>(
  project: P,
  clip: ClipOf<P>,
  compositions?: readonly CompositionOf<P>[],
): {
  readonly project: P;
  readonly clip: ClipOf<P>;
  readonly copies: readonly (readonly [string, string])[];
} {
  const owned = ownCompositions(project, [{ clip, compositions }]);
  return { ...owned, clip: owned.clips[0] };
}

/** What draws composition `id` directly: clips that show it, sources, and group nodes. */
export interface CompositionUsers {
  /** Ids of clips that show it. */
  readonly clips: readonly string[];
  /** Ids of composition sources (Library items) that show it. */
  readonly sources: readonly string[];
  /** Group nodes that draw it, by composition and node id. */
  readonly groups: readonly {
    readonly composition: string;
    readonly node: string;
  }[];
}

/**
 * What draws composition `id` directly. Clips may share a composition (an engine edit gives every
 * part of a cut clip the clip's own), and a graph command changes every clip that shows it; a view
 * can use this to say so, and `clip.detachComposition` gives one clip its own copy.
 */
export function compositionUsers(
  project: Project,
  id: string,
): CompositionUsers {
  const clips: string[] = [];
  for (const track of project.timeline.tracks)
    for (const clip of track.clips ?? [])
      if (clip.composition?.id === id) clips.push(clip.id);
  const sources = project.sources
    .filter((source) => source.composition === id)
    .map((source) => source.id);
  const groups: { composition: string; node: string }[] = [];
  for (const composition of project.compositions ?? [])
    for (const node of composition.nodes ?? [])
      if (node.op.type === "group" && node.op.composition === id)
        groups.push({ composition: composition.id, node: node.id });
  return { clips, sources, groups };
}

/**
 * `project` with clip `clipId` showing its own copy of its composition tree when anything else
 * draws a member of it, which is copy on write for a clip-addressed edit. Returns each copy as an
 * `[original id, copy id]` pair (none when the clip already owns its tree).
 */
export function detachComposition<P extends Project>(
  project: P,
  clipId: string,
): {
  readonly project: P;
  readonly copies: readonly (readonly [string, string])[];
} {
  const unchanged = { project, copies: [] };
  let clip: ClipOf<P> | undefined;
  for (const track of project.timeline.tracks)
    clip ??= (track.clips ?? []).find((c) => c.id === clipId) as
      ClipOf<P> | undefined;
  if (clip?.composition == null) return unchanged;
  // Drops this clip's own use, so `ownComposition` sees only the other users.
  const without = setClipComposition(project, clipId, undefined) as P;
  const owned = ownComposition(without, clip);
  if (!owned.copies.length) return unchanged;
  return {
    project: setClipComposition(
      owned.project,
      clipId,
      owned.clip.composition ?? undefined,
    ) as P,
    copies: owned.copies,
  };
}

/**
 * The compositions `copy` draws for those `original` draws, by id: the two roots and, recursively,
 * the definitions of same-id group nodes. Compositions copied for a split or paste correspond this
 * way.
 */
export function correspondingCompositions(
  project: Project,
  original: string,
  copy: string,
): Map<string, string> {
  const pairs = new Map<string, string>();
  const pending: [string, string][] = [[original, copy]];
  while (pending.length) {
    const [from, to] = pending.pop()!;
    if (pairs.has(from)) continue;
    pairs.set(from, to);
    const copied = new Map(
      (findComposition(project, to)?.nodes ?? []).map((n) => [n.id, n]),
    );
    for (const node of findComposition(project, from)?.nodes ?? []) {
      const other = copied.get(node.id);
      if (node.op.type === "group" && other?.op.type === "group")
        pending.push([node.op.composition, other.op.composition]);
    }
  }
  return pairs;
}

/**
 * Composition time at timeline time `tick` for `clip`: `offset + (tick - start) * scale`, rounded
 * down as the engine does. Timeline time without a composition. A fractional tick reads as the tick
 * it falls in.
 */
export function compositionTime(clip: Clip, tick: number): number {
  tick = Math.floor(finiteTime(tick));
  const reference = clip.composition;
  if (reference == null) return tick;
  const { num, den } = reference.scale ?? { num: 1, den: 1 };
  return (
    (reference.offset ?? 0) +
    divide(tick - clip.timeline_range.start, num, den, "floor")
  );
}

/**
 * The timeline time at which a `time_offset` node shifting by `shift` ticks of composition time
 * reads `clip` when the frame is at timeline time `tick`: `tick + shift * den / num`, rounded
 * toward zero as the engine does. Outside the clip's timeline range the node draws nothing.
 */
export function shiftedTimelineTime(
  clip: Clip,
  tick: number,
  shift: number,
): number {
  tick = Math.floor(finiteTime(tick));
  const { num, den } = clip.composition?.scale ?? { num: 1, den: 1 };
  return tick + Number((BigInt(finiteTime(shift)) * BigInt(den)) / BigInt(num));
}

/**
 * The first timeline time at which `clip` shows composition time `time`: the inverse of
 * {@link compositionTime}, rounded up. A fractional `time` is rounded up first.
 */
export function timelineTime(clip: Clip, time: number): number {
  time = Math.ceil(finiteTime(time));
  const reference = clip.composition;
  if (reference == null) return time;
  const { num, den } = reference.scale ?? { num: 1, den: 1 };
  return (
    clip.timeline_range.start +
    divide(time - (reference.offset ?? 0), den, num, "ceil")
  );
}

function finiteTime(time: number): number {
  if (!Number.isFinite(time))
    throw new EditorError("invalid_time", `Time ${time} is not finite`, "time");
  return time;
}

/** `value * num / den` rounded as asked, exact at any size. */
function divide(
  value: number,
  num: number,
  den: number,
  rounding: "floor" | "ceil",
): number {
  const product = BigInt(value) * BigInt(num);
  const divisor = BigInt(den);
  const quotient = product / divisor;
  const remainder = product % divisor;
  if (remainder === 0n) return Number(quotient);
  // BigInt division truncates toward zero.
  if (rounding === "floor")
    return Number(product < 0n ? quotient - 1n : quotient);
  return Number(product > 0n ? quotient + 1n : quotient);
}

/** The node ids an operation takes its inputs from. */
function inputsOf(op: CompositionNode["op"]): string[] {
  switch (op.type) {
    case "effect":
      return [
        op.input,
        ...namedInputNames(op).map((name) => op.inputs![name]),
      ].filter((id): id is string => id != null);
    case "generator":
      return namedInputNames(op)
        .map((name) => op.inputs![name])
        .filter((id): id is string => id != null);
    case "transform":
    case "shape_mask":
    case "time_offset":
      return op.input != null ? [op.input] : [];
    case "transition":
      return [op.from, op.to].filter((id): id is string => id != null);
    case "matte":
      return [op.input, op.matte].filter((id): id is string => id != null);
    case "key_mix":
      return [op.backdrop, op.input, op.mask].filter(
        (id): id is string => id != null,
      );
    case "merge":
      return (op.layers ?? [])
        .map((layer) => layer.input)
        .filter((id): id is string => id != null);
    case "group":
      return (op.inputs ?? []).filter((id): id is string => id != null);
    default:
      return [];
  }
}

/**
 * Ids of the sources `tracks`' clips draw: each clip's own, and those read by media nodes their
 * compositions' outputs need ({@link CompositionReads.neededInputs}), through group nodes and
 * composition sources. A clip's own source counts only where its composition draws the clip.
 * Matches the engine's `Project::used_sources`; `tests/cases/used-sources-corpus.json` checks both.
 */
export function shownSources(
  project: Project,
  tracks: Project["timeline"]["tracks"] = project.timeline.tracks,
): Set<string> {
  return drawn(project, tracks).sources;
}

/**
 * Ids of the effect resources read by what `tracks` draw: those named by evaluated (not bypassed)
 * effect, transition and generator nodes, by drawn generated sources, and by the tracks'
 * transitions. Only these must be registered for a render.
 */
export function drawnEffectResources(
  project: Project,
  tracks: Project["timeline"]["tracks"] = project.timeline.tracks,
): Set<string> {
  return drawn(project, tracks).resources;
}

/** What {@link shownSources} and {@link drawnEffectResources} walk once. */
function drawn(
  project: Project,
  tracks: Project["timeline"]["tracks"],
): { sources: Set<string>; resources: Set<string> } {
  const used = new Set<string>();
  const resources = new Set<string>();
  const named = (effect: ClipEffect | undefined) => {
    for (const id of Object.values(effect?.resources ?? {})) resources.add(id);
  };
  const walked = new Set<string>();
  const sources = new Map(project.sources.map((s) => [s.id, s]));
  const walkSource = (id: string) => {
    const source = sources.get(id);
    named(generatorEffect(source?.generator));
    walk(source?.composition);
  };
  const reads = compositionReads(project.compositions ?? []);
  const walk = (id: string | null | undefined) => {
    if (id == null || walked.has(id)) return;
    walked.add(id);
    const composition = findComposition(project, id);
    const nodes = new Map((composition?.nodes ?? []).map((n) => [n.id, n]));
    const pending = composition?.output != null ? [composition.output] : [];
    const seen = new Set<string>();
    while (pending.length) {
      const node = nodes.get(pending.pop()!);
      if (!node || seen.has(node.id)) continue;
      seen.add(node.id);
      if (node.op.type === "media") {
        used.add(node.op.source_id);
        walkSource(node.op.source_id);
      }
      if (node.op.type === "group") walk(node.op.composition);
      if (!node.bypass) named(nodeEffect(node.op));
      for (const key of reads.neededInputs(node)) {
        const input = inputOf(node.op, key);
        if (input !== undefined) pending.push(input);
      }
    }
  };
  for (const track of tracks) {
    for (const transition of track.transitions ?? []) named(transition.effect);
    for (const clip of track.clips ?? []) {
      used.add(clip.source_id);
      // A composition source is drawn only where the clip's own composition draws the clip.
      if (clip.composition == null || reads.drawsClip(clip.composition.id))
        walkSource(clip.source_id);
      walk(clip.composition?.id);
    }
  }
  return { sources: used, resources };
}

/**
 * A node input as graph commands name it: `input`, `from`, `to`, `matte`, an effect or
 * generator's named input as `inputs.<name>`, or a merge layer's or group port's index.
 */
export type InputKey =
  | "input"
  | "from"
  | "to"
  | "matte"
  | "backdrop"
  | "mask"
  | `inputs.${string}`
  | number;

const NAMED_INPUT_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

function namedInputName(key: InputKey): string | undefined {
  return typeof key === "string" && key.startsWith("inputs.")
    ? key.slice("inputs.".length)
    : undefined;
}

function namedInputNames(
  op: Extract<CompositionNode["op"], { type: "effect" | "generator" }>,
): string[] {
  return Object.keys(op.inputs ?? {}).sort();
}

function generatorImageInputs(
  generator: Extract<CompositionNode["op"], { type: "generator" }>["generator"],
): Set<string> {
  const shown = new Set<string>();
  if (generator.type !== "layout") return shown;
  const pending = [generator.root];
  while (pending.length) {
    const box = pending.pop()!;
    if (box.image != null) shown.add(box.image.input);
    for (const child of box.children ?? []) pending.push(child);
  }
  return shown;
}

/** The input keys of a node's operation, in order. */
export function inputKeys(op: CompositionNode["op"]): InputKey[] {
  switch (op.type) {
    case "effect":
      return [
        "input",
        ...namedInputNames(op).map((name) => `inputs.${name}` as const),
      ];
    case "generator":
      return namedInputNames(op).map((name) => `inputs.${name}` as const);
    case "transform":
    case "shape_mask":
    case "time_offset":
      return ["input"];
    case "transition":
      return ["from", "to"];
    case "matte":
      return ["input", "matte"];
    case "key_mix":
      return ["backdrop", "input", "mask"];
    case "merge":
      return (op.layers ?? []).map((_, index) => index);
    case "group":
      return (op.inputs ?? []).map((_, index) => index);
    default:
      return [];
  }
}

/**
 * The inputs drawing `node` reads: only its pass-through input when bypassed (none for a
 * generator), and not a key mix's unconnected mask or a generator's inputs no image box shows.
 */
export function neededInputs(node: CompositionNode): InputKey[] {
  const keys = inputKeys(node.op);
  if (node.bypass) return node.op.type === "generator" ? [] : keys.slice(0, 1);
  if (node.op.type === "key_mix" && node.op.mask == null)
    return keys.filter((key) => key !== "mask");
  if (node.op.type === "generator") {
    const shown = generatorImageInputs(node.op.generator);
    return keys.filter((key) => {
      const name = namedInputName(key);
      return name === undefined || shown.has(name);
    });
  }
  return keys;
}

/** What each composition's output reads, as alpha2-model's `CompositionReads`. */
export interface CompositionReads {
  /** Whether composition `id`'s output reads group input `port`; true if `id` is unknown. */
  readsPort(id: string, port: number): boolean;
  /**
   * Whether composition `id` draws its clip's picture (its output reaches a clip node, directly or
   * in a group). True for an unknown composition.
   */
  drawsClip(id: string): boolean;
  /** The inputs drawing `node` reads: {@link neededInputs}, limited to read ports for groups. */
  neededInputs(node: CompositionNode): InputKey[];
}

/**
 * What each composition's output reaches along needed inputs, into the compositions its group nodes
 * draw. A group draws what its nodes would inline, so a group node needs only the ports its
 * composition reads; an unread port may stay unconnected and what a connected one reads is not
 * drawn. A self-referencing composition (refused by validation) reads all ports and draws the clip.
 */
export function compositionReads(
  compositions: readonly Composition[],
): CompositionReads {
  const byId = new Map(compositions.map((c) => [c.id, c]));
  const known = new Map<string, { ports: boolean[]; clip: boolean }>();
  const reads: CompositionReads = {
    readsPort: (id, port) => {
      const read = known.get(id);
      return read === undefined || (read.ports[port] ?? false);
    },
    drawsClip: (id) => known.get(id)?.clip ?? true,
    neededInputs: (node) =>
      !node.bypass && node.op.type === "group"
        ? neededInputs(node).filter(
            (key) =>
              typeof key !== "number" ||
              reads.readsPort(
                (node.op as { composition: string }).composition,
                key,
              ),
          )
        : neededInputs(node),
  };
  const walk = (composition: Composition) => {
    const nodes = new Map((composition.nodes ?? []).map((n) => [n.id, n]));
    const read = {
      ports: (composition.inputs ?? []).map(() => false),
      clip: false,
    };
    const reached = new Set<string>();
    const pending = composition.output != null ? [composition.output] : [];
    while (pending.length) {
      const node = nodes.get(pending.pop()!);
      if (!node || reached.has(node.id)) continue;
      reached.add(node.id);
      if (!node.bypass) {
        if (node.op.type === "group_input" && node.op.index < read.ports.length)
          read.ports[node.op.index] = true;
        if (node.op.type === "clip") read.clip = true;
        if (node.op.type === "group" && reads.drawsClip(node.op.composition))
          read.clip = true;
      }
      for (const key of reads.neededInputs(node)) {
        const input = inputOf(node.op, key);
        if (input !== undefined) pending.push(input);
      }
    }
    return read;
  };
  // Iterative, in dependency order: a composition is walked once its group nodes' are known.
  const walking = new Set<string>();
  for (const root of compositions) {
    const stack: [Composition, boolean][] = [[root, false]];
    while (stack.length) {
      const [composition, expanded] = stack.pop()!;
      if (known.has(composition.id)) continue;
      if (!expanded) {
        if (walking.has(composition.id)) continue;
        walking.add(composition.id);
        stack.push([composition, true]);
        for (const node of composition.nodes ?? []) {
          const inner =
            node.op.type === "group"
              ? byId.get(node.op.composition)
              : undefined;
          if (inner && !known.has(inner.id) && !walking.has(inner.id))
            stack.push([inner, false]);
        }
        continue;
      }
      walking.delete(composition.id);
      known.set(composition.id, walk(composition));
    }
  }
  return reads;
}

/** The node an input reads, or `undefined` when it is unconnected or absent. */
export function inputOf(
  op: CompositionNode["op"],
  key: InputKey,
): string | undefined {
  if (typeof key === "number")
    return op.type === "merge"
      ? (op.layers?.[key]?.input ?? undefined)
      : op.type === "group"
        ? (op.inputs?.[key] ?? undefined)
        : undefined;
  const name = namedInputName(key);
  if (name !== undefined)
    return op.type === "effect" || op.type === "generator"
      ? Object.hasOwn(op.inputs ?? {}, name)
        ? (op.inputs![name] ?? undefined)
        : undefined
      : undefined;
  const value = (op as Record<string, unknown>)[key];
  return typeof value === "string" ? value : undefined;
}

/**
 * Whether `op` has or can take input `key`; effect and generator nodes take any well-formed
 * `inputs.<name>`.
 */
export function acceptsInput(
  op: CompositionNode["op"],
  key: InputKey,
): boolean {
  const name = namedInputName(key);
  if (name !== undefined)
    return (
      (op.type === "effect" || op.type === "generator") &&
      NAMED_INPUT_NAME.test(name)
    );
  return inputKeys(op).includes(key);
}

/**
 * `op` with input `key` reading `node` (`null` disconnects it, keeping a named input, which is
 * added if absent). Throws when `op` cannot take input `key`.
 */
export function withInput<O extends CompositionNode["op"]>(
  op: O,
  key: InputKey,
  node: string | null,
): O {
  return opWithInput(op, key, node) as O;
}

function opWithInput(
  op: CompositionNode["op"],
  key: InputKey,
  node: string | null,
): CompositionNode["op"] {
  if (!acceptsInput(op, key))
    throw new Error(`A ${op.type} node has no input ${String(key)}`);
  const name = namedInputName(key);
  if (name !== undefined && (op.type === "effect" || op.type === "generator"))
    return { ...op, inputs: { ...(op.inputs ?? {}), [name]: node } };
  if (typeof key === "number" && op.type === "merge")
    return {
      ...op,
      layers: (op.layers ?? []).map((layer, index) =>
        index === key ? { ...layer, input: node } : layer,
      ),
    };
  if (typeof key === "number" && op.type === "group")
    return {
      ...op,
      inputs: (op.inputs ?? []).map((input, index) =>
        index === key ? node : input,
      ),
    };
  return { ...op, [key]: node };
}

/**
 * `op` without its named input `name`, dropping `inputs` when none remain. Other operations are
 * returned unchanged.
 */
export function withoutEffectInput<O extends CompositionNode["op"]>(
  op: O,
  name: string,
): O {
  if (
    (op.type !== "effect" && op.type !== "generator") ||
    !Object.hasOwn(op.inputs ?? {}, name)
  )
    return op;
  const { [name]: _removed, ...rest } = op.inputs!;
  const { inputs: _inputs, ...without } = op;
  return (
    Object.keys(rest).length > 0 ? { ...without, inputs: rest } : without
  ) as O;
}

/**
 * How a composition is drawn, which decides what its clip nodes and group inputs read, as the
 * engine plans it.
 *
 * - `clip`: a clip's own composition. Clip nodes draw the clip; nothing feeds group inputs.
 * - `source`: a composition source, drawn by a clip or a media node. Nothing feeds clip nodes or
 *   group inputs.
 * - `group`: a group definition opened on its own. Group inputs read the group node's inputs and
 *   clip nodes depend on where the group is drawn, so neither is an issue.
 */
export type GraphUse = "clip" | "source" | "group";

/**
 * Why a composition's output cannot be drawn: the engine's reasons for `INCOMPLETE_COMPOSITION`.
 * Issues inside a composition a group or media node draws name the node as the engine does,
 * prefixed by the drawing node's id and `/` (`group/blur`); `no_output` there names the drawing
 * node.
 */
export type GraphIssue =
  | { readonly kind: "no_output"; readonly node?: string }
  | {
      readonly kind: "missing_input";
      readonly node: string;
      readonly input: InputKey;
    }
  /** A group input no group node feeds: in a clip's composition or a composition source. */
  | { readonly kind: "unbound_group_input"; readonly node: string }
  /** A clip node in a composition source, which shows no clip. */
  | { readonly kind: "clip_without_clip"; readonly node: string };

/** What {@link graphIssues} reads to follow group and media nodes into what they draw. */
export interface GraphProject {
  readonly compositions?: readonly Composition[] | null;
  readonly sources: readonly {
    readonly id: string;
    readonly composition?: string | null;
  }[];
}

/**
 * What stops `composition`'s output from rendering when drawn as `use`: no output, an unconnected
 * needed input, a group input nothing feeds, or a clip node without a clip. The engine refuses the
 * same frames with `INCOMPLETE_COMPOSITION`; this lets an editor mark the nodes first.
 *
 * With `project`, issues of compositions drawn by group and media nodes are included, as the engine
 * plans them inline; without it those nodes count as drawn.
 */
export function graphIssues(
  composition: Composition,
  use: GraphUse,
  project?: GraphProject,
): GraphIssue[] {
  const issues: GraphIssue[] = [];
  const compositions = new Map(
    (project?.compositions ?? []).map((c) => [c.id, c]),
  );
  // Without the project every group port counts as read.
  const reads = compositionReads(project?.compositions ?? []);
  const sourceCompositions = new Map(
    (project?.sources ?? []).flatMap((s) =>
      s.composition != null ? [[s.id, s.composition] as const] : [],
    ),
  );
  let walked = 0;
  const visit = (
    drawn: Composition,
    scope: {
      readonly prefix: string;
      /** Group inputs the drawing group node feeds; `Infinity` when unknown, `0` when none. */
      readonly bound: number;
      readonly clipAllowed: boolean;
      /** The compositions being drawn around it, outermost first. */
      readonly within: readonly string[];
      readonly depth: number;
      readonly from?: string;
    },
  ) => {
    const named = (id: string) => scope.prefix + id;
    const from = scope.from ?? drawn.output;
    if (from == null) {
      issues.push(
        scope.prefix
          ? { kind: "no_output", node: scope.prefix.slice(0, -1) }
          : { kind: "no_output" },
      );
      return;
    }
    const nodes = new Map((drawn.nodes ?? []).map((n) => [n.id, n]));
    const seen = new Set<string>();
    const pending = [from];
    while (pending.length) {
      const node = nodes.get(pending.pop()!);
      if (!node || seen.has(node.id)) continue;
      seen.add(node.id);
      walked += 1;
      if (walked > MAX_INLINED_NODES) return;
      const needed = reads.neededInputs(node);
      if (node.bypass && needed.length === 0 && node.op.type === "merge")
        issues.push({ kind: "missing_input", node: named(node.id), input: 0 });
      const shifting = !node.bypass && node.op.type === "time_offset";
      for (const key of needed) {
        const input = inputOf(node.op, key);
        if (input === undefined)
          issues.push({
            kind: "missing_input",
            node: named(node.id),
            input: key,
          });
        else if (!shifting) pending.push(input);
      }
      if (node.bypass) continue;
      const within = [...scope.within, drawn.id];
      // Validation bounds nesting and forbids cycles; stop here for an unvalidated draft.
      const nest = (id: string | undefined) => {
        const inner = id === undefined ? undefined : compositions.get(id);
        return inner &&
          scope.depth < MAX_COMPOSITION_DEPTH &&
          !within.includes(inner.id)
          ? inner
          : undefined;
      };
      switch (node.op.type) {
        case "clip":
          if (!scope.clipAllowed)
            issues.push({ kind: "clip_without_clip", node: named(node.id) });
          break;
        case "group_input":
          if (!(node.op.index < scope.bound))
            issues.push({ kind: "unbound_group_input", node: named(node.id) });
          break;
        case "group": {
          const inner = nest(node.op.composition);
          if (inner)
            visit(inner, {
              prefix: `${named(node.id)}/`,
              bound: (node.op.inputs ?? []).length,
              clipAllowed: scope.clipAllowed,
              within,
              depth: scope.depth + 1,
            });
          break;
        }
        case "media": {
          const inner = nest(sourceCompositions.get(node.op.source_id));
          if (inner)
            visit(inner, {
              prefix: `${named(node.id)}/`,
              bound: 0,
              clipAllowed: false,
              within,
              depth: scope.depth + 1,
            });
          break;
        }
        case "time_offset":
          if (node.op.input != null && scope.depth < MAX_COMPOSITION_DEPTH)
            visit(drawn, {
              prefix: `${named(node.id)}/`,
              bound: 0,
              clipAllowed: scope.clipAllowed,
              within: scope.within,
              depth: scope.depth + 1,
              from: node.op.input,
            });
          break;
        default:
          break;
      }
    }
  };
  visit(composition, {
    prefix: "",
    bound: use === "group" ? Infinity : 0,
    clipAllowed: use !== "source",
    within: [],
    depth: 1,
  });
  return issues;
}

/** An id based on `base` that no node of `composition` has. */
export function freeNodeId(composition: Composition, base: string): string {
  const taken = new Set((composition.nodes ?? []).map((n) => n.id));
  let id = base;
  for (let n = 2; taken.has(id); n += 1) id = `${base}-${n}`;
  return id;
}

/**
 * `composition` without nodes `ids`, disconnecting inputs that read them and dropping the output
 * and controls that refer to them.
 */
export function withoutNodes<C extends Composition>(
  composition: C,
  ids: readonly string[],
): C {
  const drop = new Set(ids);
  const nodes = (composition.nodes ?? [])
    .filter((node) => !drop.has(node.id))
    .map((node) => {
      let op = node.op;
      for (const key of inputKeys(op)) {
        const input = inputOf(op, key);
        if (input !== undefined && drop.has(input))
          op = withInput(op, key, null);
      }
      return op === node.op ? node : { ...node, op };
    });
  const output =
    composition.output != null && drop.has(composition.output)
      ? null
      : (composition.output ?? null);
  const controls = composition.controls?.filter((c) => !drop.has(c.node));
  return {
    ...composition,
    nodes,
    output,
    ...(controls && controls.length !== composition.controls?.length
      ? { controls }
      : {}),
  };
}

/**
 * `composition` with nodes `ids` folded into a group node `groupId` drawing a new composition
 * `definitionId`. Outside nodes that selected nodes read become group inputs in first-read order,
 * and the one selected node read from outside (or the output) becomes its output. Selected group
 * inputs stay in `composition` and are read through a port like any outside node. The picture does
 * not change.
 *
 * @throws When the selection is empty or only group inputs, names an absent node, `groupId` names
 * an unselected node, or not exactly one selected node's picture leaves the selection.
 */
export function groupNodes<C extends Composition>(
  composition: C,
  ids: readonly string[],
  groupId: string,
  definitionId: string,
): { readonly parent: C; readonly definition: C } {
  const nodes = composition.nodes ?? [];
  if (ids.length === 0) throw new Error("Choose the nodes to group");
  for (const id of ids)
    if (!nodes.some((node) => node.id === id))
      throw new Error(`Unknown node ${id}`);
  const selected = new Set(
    ids.filter(
      (id) => nodes.find((node) => node.id === id)?.op.type !== "group_input",
    ),
  );
  if (selected.size === 0)
    throw new Error(
      "A group input stays where it is: choose the nodes that read it",
    );
  if (nodes.some((node) => node.id === groupId && !selected.has(groupId)))
    throw new Error(`A node is already called ${groupId}`);
  const leaving = new Set<string>();
  for (const node of nodes)
    if (!selected.has(node.id))
      for (const input of inputsOf(node.op))
        if (selected.has(input)) leaving.add(input);
  if (composition.output != null && selected.has(composition.output))
    leaving.add(composition.output);
  if (leaving.size !== 1)
    throw new Error(
      leaving.size === 0
        ? "Nothing outside the group reads its picture"
        : "A group has one output: only one of its nodes may be read from outside it",
    );
  const [output] = [...leaving];
  // Controls expose nodes of this composition to the group nodes drawing it, never nested nodes.
  const exposed = composition.controls?.find((c) => selected.has(c.node));
  if (exposed)
    throw new Error(
      `Node ${exposed.node} is exposed as control ${exposed.name}: remove the control before grouping it`,
    );
  const ports: string[] = [];
  for (const node of nodes)
    if (selected.has(node.id))
      for (const input of inputsOf(node.op))
        if (!selected.has(input) && !ports.includes(input)) ports.push(input);
  const taken = new Set(selected);
  const portNode = ports.map((_, index) => {
    let id = `input-${index + 1}`;
    for (let n = 2; taken.has(id); n += 1) id = `input-${index + 1}~${n}`;
    taken.add(id);
    return id;
  });
  const inside = (op: CompositionNode["op"]) => {
    let next = op;
    for (const key of inputKeys(op)) {
      const input = inputOf(op, key);
      const port = input === undefined ? -1 : ports.indexOf(input);
      if (port >= 0) next = withInput(next, key, portNode[port]);
    }
    return next;
  };
  const definition: Composition = {
    id: definitionId,
    nodes: [
      ...portNode.map((id, index): CompositionNode => ({
        id,
        op: { type: "group_input", index },
      })),
      ...nodes
        .filter((node) => selected.has(node.id))
        .map((node) => ({ ...node, op: inside(node.op) })),
    ],
    output,
    ...(ports.length ? { inputs: ports.map((_, i) => `Input ${i + 1}`) } : {}),
  };
  const outside = (op: CompositionNode["op"]) => {
    let next = op;
    for (const key of inputKeys(op))
      if (inputOf(op, key) === output) next = withInput(next, key, groupId);
    return next;
  };
  const parent: Composition = {
    ...composition,
    nodes: [
      ...nodes
        .filter((node) => !selected.has(node.id))
        .map((node) => ({ ...node, op: outside(node.op) })),
      {
        id: groupId,
        op: { type: "group", composition: definitionId, inputs: ports },
      },
    ],
    output:
      composition.output === output ? groupId : (composition.output ?? null),
  };
  return { parent: parent as C, definition: definition as C };
}

/**
 * `composition` with group node `groupId` replaced by its definition's nodes, under ids based on
 * `<group>-<node>`, which their data bindings read through too. Group inputs read what the group
 * node's inputs read, controls keep the group node's values, and readers of the group read its
 * output. Returns new ids by inner id. The picture does not change. Throws when `groupId` is not a
 * group node of `composition`.
 */
export function ungroupNode<C extends Composition>(
  composition: C,
  groupId: string,
  definition: C,
): { readonly parent: C; readonly ids: ReadonlyMap<string, string> } {
  const nodes = composition.nodes ?? [];
  const group = nodes.find((node) => node.id === groupId);
  if (!group || group.op.type !== "group")
    throw new Error(`${groupId} is not a group node`);
  const op = group.op;
  const taken = new Set(nodes.map((node) => node.id));
  const ids = new Map<string, string>();
  // Group inputs are not inlined: they stand for what the group node reads.
  const bound = new Map<string, string | null>();
  for (const node of definition.nodes ?? []) {
    if (node.op.type === "group_input") {
      bound.set(node.id, op.inputs?.[node.op.index] ?? null);
      continue;
    }
    let id = `${groupId}-${node.id}`;
    for (let n = 2; taken.has(id); n += 1) id = `${groupId}-${node.id}~${n}`;
    taken.add(id);
    ids.set(node.id, id);
  }
  const resolve = (inner: string | undefined): string | null =>
    inner === undefined
      ? null
      : bound.has(inner)
        ? (bound.get(inner) ?? null)
        : (ids.get(inner) ?? null);
  const values = op.controls ?? {};
  const inlined = (definition.nodes ?? [])
    .filter((node) => ids.has(node.id))
    .map((node): CompositionNode => {
      let next = mapVia(node.op, (via) => {
        const through = "node" in via ? ids.get(via.node) : undefined;
        return through === undefined ? undefined : { node: through };
      });
      for (const key of inputKeys(next))
        next = withInput(next, key, resolve(inputOf(node.op, key)));
      for (const control of definition.controls ?? []) {
        const value = values[control.name];
        if (control.node !== node.id || value === undefined) continue;
        if (next.type === "effect" || next.type === "transition")
          next = {
            ...next,
            effect: {
              ...next.effect,
              params: { ...next.effect.params, [control.param]: value },
            },
          };
      }
      return { ...node, id: ids.get(node.id)!, op: next };
    });
  const output = resolve(definition.output ?? undefined);
  const reroute = (inner: CompositionNode["op"]) => {
    let next = inner;
    for (const key of inputKeys(inner))
      if (inputOf(inner, key) === groupId) next = withInput(next, key, output);
    return next;
  };
  return {
    parent: {
      ...composition,
      nodes: [
        ...nodes
          .filter((node) => node.id !== groupId)
          .map((node) => ({ ...node, op: reroute(node.op) })),
        ...inlined,
      ],
      output:
        composition.output === groupId ? output : (composition.output ?? null),
    },
    ids,
  };
}
