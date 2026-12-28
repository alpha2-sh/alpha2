import type {
  ClipEffect,
  Composition,
  CompositionNode,
  DataSet,
  EffectResource,
  MediaSource,
  Project,
} from "alpha2/project";
import { dataReferences } from "alpha2/project";
import { type Command, executeCommand } from "./commands.js";
import { findComposition, freeCompositionId } from "./compositions.js";
import type { EditorDocument } from "./document.js";
import { generatorEffect, nodeEffect } from "./effects.js";

/**
 * A data set a preset reads, without its samples: they belong to one recording, so the target
 * project brings its own set under the same id.
 */
export interface PresetDataSet {
  readonly id: string;
  readonly kind: DataSet["kind"];
  readonly anchor: DataSet["anchor"];
  /** Channel names; absent for kinds without channels. */
  readonly channels?: readonly string[];
  readonly made_by?: DataSet["made_by"];
}

/**
 * A reusable group: the composition a group node draws, the compositions it uses, and what it needs
 * from the target project. Saved outside any project, as JSON.
 */
export interface GraphPreset {
  readonly format: "alpha2-graph-preset";
  readonly version: 1;
  readonly name: string;
  /** The group's composition first, then those its group nodes and composition sources use. */
  readonly compositions: readonly Composition[];
  /** What its nodes and the generated sources they show read. */
  readonly requires: {
    readonly sources: readonly MediaSource[];
    readonly resources: readonly EffectResource[];
    readonly effects: readonly {
      readonly id: string;
      readonly version: number;
    }[];
    readonly data: readonly PresetDataSet[];
  };
}

/** What a preset needs that a project lacks. */
export interface PresetShortfall {
  /** Ids of sources its media nodes read that the project lacks. */
  readonly sources: readonly string[];
  /** Ids of effect resources (LUTs) its effects use that the project lacks. */
  readonly resources: readonly string[];
  /** Effects the engine does not run, as `id@version`. */
  readonly effects: readonly string[];
  /** Ids of data sets that the project lacks. */
  readonly data: readonly string[];
}

/** The preset of composition `id`: it, every composition it uses, and what they read. */
export function graphPreset(
  project: Project,
  id: string,
  name: string,
): GraphPreset {
  const compositions: Composition[] = [];
  const sources = new Map<string, MediaSource>();
  const resources = new Map<string, EffectResource>();
  const effects = new Map<string, { id: string; version: number }>();
  const uses = (effect: ClipEffect | undefined) => {
    if (!effect) return;
    effects.set(`${effect.id}@${effect.version}`, {
      id: effect.id,
      version: effect.version,
    });
    for (const resource of Object.values(effect.resources ?? {})) {
      const found = (project.effect_resources ?? []).find(
        (r) => r.id === resource,
      );
      if (found) resources.set(found.id, found);
    }
  };
  const pending = [id];
  while (pending.length) {
    const current = findComposition(project, pending.shift()!);
    if (!current || compositions.some((c) => c.id === current.id)) continue;
    compositions.push(current);
    for (const node of current.nodes ?? []) {
      const op = node.op;
      if (op.type === "group") pending.push(op.composition);
      if (op.type === "media") {
        const source = project.sources.find((s) => s.id === op.source_id);
        if (source?.composition) pending.push(source.composition);
        else if (source) sources.set(source.id, source);
      }
      uses(nodeEffect(op));
    }
  }
  // Composition sources the preset's compositions read travel with it.
  for (const composition of compositions)
    for (const node of composition.nodes ?? [])
      if (node.op.type === "media") {
        const source = project.sources.find(
          (s) => s.id === (node.op as { source_id: string }).source_id,
        );
        if (source?.composition) sources.set(source.id, source);
      }
  for (const source of sources.values())
    uses(generatorEffect(source.generator));
  return {
    format: "alpha2-graph-preset",
    version: 1,
    name,
    compositions,
    requires: {
      sources: [...sources.values()],
      resources: [...resources.values()],
      effects: [...effects.values()],
      data: presetData(project, compositions, sources),
    },
  };
}

function presetData(
  project: Project,
  compositions: readonly Composition[],
  sources: ReadonlyMap<string, MediaSource>,
): PresetDataSet[] {
  const drawn = new Set(compositions.map((composition) => composition.id));
  const read = new Set(
    dataReferences(project)
      .filter(
        ({ owner }) =>
          (owner.kind === "node" && drawn.has(owner.composition)) ||
          (owner.kind === "source" && sources.has(owner.source)),
      )
      .map((reference) => reference.data),
  );
  return (project.data ?? [])
    .filter((set) => read.has(set.id))
    .map((set) => ({
      id: set.id,
      kind: set.kind,
      anchor: set.anchor,
      ...("channels" in set ? { channels: set.channels } : {}),
      ...(set.made_by == null ? {} : { made_by: set.made_by }),
    }));
}

/**
 * What `preset` needs that `document`'s project lacks: file-backed sources, effect resources and
 * data sets by id (composition sources it brings are not missing), and effects `runs` says the
 * engine lacks.
 */
export function presetShortfall(
  document: EditorDocument,
  preset: GraphPreset,
  runs: (id: string, version: number) => boolean,
): PresetShortfall {
  const project = document.project;
  return {
    sources: preset.requires.sources
      .filter(
        (source) =>
          source.kind !== "composition" &&
          !project.sources.some((s) => s.id === source.id),
      )
      .map((source) => source.id),
    resources: preset.requires.resources
      .filter(
        (resource) =>
          !(project.effect_resources ?? []).some((r) => r.id === resource.id),
      )
      .map((resource) => resource.id),
    effects: preset.requires.effects
      .filter((effect) => !runs(effect.id, effect.version))
      .map((effect) => `${effect.id}@${effect.version}`),
    data: preset.requires.data
      .filter((set) => !(project.data ?? []).some((d) => d.id === set.id))
      .map((set) => set.id),
  };
}

/**
 * Commands adding `preset`'s compositions (and the composition sources they read) to `document`
 * under free ids, and the id its group composition got.
 */
function presetAdditions(
  document: EditorDocument,
  preset: GraphPreset,
): {
  readonly commands: Command[];
  readonly root: string;
  readonly taken: Project;
} {
  const project = document.project;
  let taken: Project = project;
  const renamed = new Map<string, string>();
  for (const composition of preset.compositions) {
    const id = freeCompositionId(taken, composition.id);
    renamed.set(composition.id, id);
    taken = {
      ...taken,
      compositions: [...(taken.compositions ?? []), { id, nodes: [] }],
    };
  }
  // Ids unique among sources, bin assets and earlier additions, since two preset sources may share
  // a base id (`card`, and `card~2` from an earlier rename).
  const sourceIds = new Map<string, string>();
  const takenSources = new Set([
    ...project.sources.map((s) => s.id),
    ...Object.keys(document.assets),
  ]);
  for (const source of preset.requires.sources) {
    if (source.kind !== "composition" || !source.composition) continue;
    let id = source.id;
    for (let n = 2; takenSources.has(id); n += 1) id = `${source.id}~${n}`;
    takenSources.add(id);
    sourceIds.set(source.id, id);
  }
  const rename = (node: CompositionNode): CompositionNode => {
    const op = node.op;
    if (op.type === "group")
      return {
        ...node,
        op: {
          ...op,
          composition: renamed.get(op.composition) ?? op.composition,
        },
      };
    if (op.type === "media" && sourceIds.has(op.source_id))
      return {
        ...node,
        op: { ...op, source_id: sourceIds.get(op.source_id)! },
      };
    return node;
  };
  const commands: Command[] = preset.compositions.map((composition) => ({
    type: "composition.add",
    composition: {
      ...structuredClone(composition),
      id: renamed.get(composition.id)!,
      nodes: (composition.nodes ?? []).map(rename),
    },
  }));
  for (const source of preset.requires.sources) {
    const id = sourceIds.get(source.id);
    if (!id) continue;
    commands.push({
      type: "asset.put",
      asset: { id, kind: "composition", name: preset.name, contentRevision: 0 },
      source: {
        ...source,
        id,
        composition: renamed.get(source.composition!) ?? source.composition!,
      },
    });
  }
  const root = renamed.get(preset.compositions[0].id)!;
  commands.push({
    type: "metadata.update",
    patch: {
      graphNames: {
        ...document.metadata.graphNames,
        [root]: preset.name,
      },
    },
  });
  return { commands, root, taken };
}

/**
 * The command placing `preset` in composition `compositionId` as one undoable edit: its
 * compositions under free ids and an unconnected group node `groupId` drawing the first, at
 * `position`. Returns `null` when the preset has no composition or `compositionId` does not exist;
 * the command may still be refused when executed.
 */
export function placeGraphPreset(
  document: EditorDocument,
  preset: GraphPreset,
  compositionId: string,
  groupId: string,
  position?: { readonly x: number; readonly y: number },
): Command | null {
  const root = preset.compositions[0];
  if (!root || !findComposition(document.project, compositionId)) return null;
  const added = presetAdditions(document, preset);
  return {
    type: "transaction",
    commands: [
      ...added.commands,
      {
        type: "graph.node.add",
        compositionId,
        node: {
          id: groupId,
          op: {
            type: "group",
            composition: added.root,
            inputs: (root.inputs ?? []).map(() => null),
          },
        },
        ...(position ? { position } : {}),
      },
    ],
  };
}

/**
 * The command applying `preset` to clip `clipId` as one undoable edit: its compositions under free
 * ids, and a group node drawing the first placed after the clip composition's output (reading it
 * if the group has an input) and made the output. A clip without a composition gets one; a clip
 * with one first gets its own copy (`clip.detachComposition`), so other clips sharing it are left
 * as they were, and the edit fails with `locked` when that copy is refused. Returns `null` for an
 * unknown clip or a preset with more than one input.
 */
export function applyGraphPreset(
  document: EditorDocument,
  preset: GraphPreset,
  clipId: string,
  ids: { readonly groupId: string },
): Command | null {
  const root = preset.compositions[0];
  if (!root || (root.inputs ?? []).length > 1) return null;
  const clipIn = (project: EditorDocument["project"]) =>
    project.timeline.tracks
      .flatMap((track) => track.clips ?? [])
      .find((c) => c.id === clipId);
  const original = clipIn(document.project);
  if (!original) return null;
  const commands: Command[] = [];
  let base = document;
  if (original.composition) {
    const detach: Command = { type: "clip.detachComposition", id: clipId };
    commands.push(detach);
    const detached = executeCommand(document, detach);
    if (detached.ok) base = detached.value;
  }
  const project = base.project;
  const clip = clipIn(project) ?? original;
  const added = presetAdditions(base, preset);
  commands.push(...added.commands);
  const target =
    clip.composition?.id ?? freeCompositionId(added.taken, `${clipId}-fx`);
  if (!clip.composition)
    commands.push({ type: "graph.create", clipId, compositionId: target });
  const existing = clip.composition
    ? findComposition(project, clip.composition.id)
    : undefined;
  // A new composition's output is its clip node.
  const output = existing ? (existing.output ?? null) : "clip";
  commands.push({
    type: "graph.node.add",
    compositionId: target,
    node: {
      id: ids.groupId,
      op: {
        type: "group",
        composition: added.root,
        inputs: (root.inputs ?? []).length === 1 ? [output] : [],
      },
    },
  });
  commands.push({
    type: "graph.output",
    compositionId: target,
    nodeId: ids.groupId,
  });
  return { type: "transaction", commands };
}
