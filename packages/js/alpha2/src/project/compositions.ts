import {
  MAX_COMPOSITION_CONTROLS,
  MAX_COMPOSITION_DEPTH,
  MAX_FRAME_INLINED_NODES,
  MAX_GENERATOR_INPUTS,
  MAX_GROUP_INPUTS,
  MAX_INLINED_NODES,
  MAX_KEYFRAMES,
  MAX_MERGE_LAYERS,
  MAX_ID_BYTES,
} from "../generated/project-schema.js";
import {
  immutable,
  isRecord,
  safeInteger,
  sameReads,
  sourceKind,
  text,
  validCurve,
  validRange,
  validScalarAnimation,
  type Canvas,
  exceedsBytes,
} from "./primitives.js";
import {
  acceptsBuiltinParam,
  builtinEffectProblem,
  builtinParamRule,
  builtinRules,
  validClipEffect,
  validEffectInputs,
  validEffectParam,
  validNamedInputs,
  type BuiltinControl,
  type BuiltinEffectRules,
} from "./effects.js";
import {
  generatorShapeIssue,
  masksIssue,
  shapeProblem,
  validMaskCount,
  validVisual,
} from "./shapes.js";
import {
  generatorImageIssue,
  generatorLayoutIssue,
  layoutProblem,
} from "./layout.js";
import {
  generatorEffect,
  generatorRunIssue,
  validGenerator,
} from "./generators.js";

function nodeTimeMapProblem(
  op: Record<string, unknown>,
  nodeId: string,
  compositionId: string,
): string | undefined {
  const map = op.time_map as Record<string, unknown>;
  if (!Array.isArray(map.keyframes)) return undefined;
  const node = `node ${nodeId} of composition ${compositionId}`;
  const of = `the time map of node ${nodeId} in composition ${compositionId}`;
  if (op.start !== undefined && op.start !== 0) {
    return `${node} sets both start and time_map`;
  }
  const keys = map.keyframes as readonly unknown[];
  if (keys.length < 1 || keys.length > MAX_KEYFRAMES) {
    return `${of} takes 1 to ${MAX_KEYFRAMES} keyframes, not ${keys.length}`;
  }
  let previous: number | undefined;
  for (const [index, key] of keys.entries()) {
    if (!isRecord(key) || !safeInteger(key.time)) return undefined;
    if (previous !== undefined && previous >= key.time) {
      return `keyframe ${index} of ${of} is not after the one before it`;
    }
    previous = key.time;
    if (!safeInteger(key.source_time)) return undefined;
    if (key.source_time < 0) {
      return `keyframe ${index} of ${of} has a negative source time`;
    }
    if (!validCurve(key.interpolation)) {
      return `keyframe ${index} of ${of} has an invalid interpolation`;
    }
  }
  return undefined;
}

function nodeInputs(op: Record<string, unknown>): [string, unknown][] {
  switch (op.type) {
    case "effect": {
      // The model's map sorts by bytes; names are ASCII, so default string order matches.
      const named = isRecord(op.inputs) ? op.inputs : {};
      return [
        ["input", op.input],
        ...Object.keys(named)
          .sort()
          .map((name): [string, unknown] => [`inputs.${name}`, named[name]]),
      ];
    }
    case "generator": {
      const named = isRecord(op.inputs) ? op.inputs : {};
      return Object.keys(named)
        .sort()
        .map((name): [string, unknown] => [`inputs.${name}`, named[name]]);
    }
    case "transform":
    case "shape_mask":
    case "time_offset":
      return [["input", op.input]];
    case "transition":
      return [
        ["from", op.from],
        ["to", op.to],
      ];
    case "matte":
      return [
        ["input", op.input],
        ["matte", op.matte],
      ];
    case "key_mix":
      return [
        ["backdrop", op.backdrop],
        ["input", op.input],
        ["mask", op.mask],
      ];
    case "merge":
      return (Array.isArray(op.layers) ? op.layers : []).map(
        (layer: unknown, index) => [
          `layers[${index}]`,
          isRecord(layer) ? layer.input : undefined,
        ],
      );
    case "group":
      return (Array.isArray(op.inputs) ? op.inputs : []).map(
        (input: unknown, index) => [`inputs[${index}]`, input],
      );
    default:
      return [];
  }
}

// Mirrors the model's `Graph`.
interface NodeGraph {
  readonly ops: readonly Record<string, unknown>[];
  readonly ids: readonly string[];
  readonly positions: ReadonlyMap<string, number>;
  readonly inputs: readonly (readonly number[])[];
  readonly order: readonly number[];
}

function nodeGraph(composition: Record<string, unknown>): NodeGraph {
  const nodes = (
    Array.isArray(composition.nodes) ? (composition.nodes as unknown[]) : []
  ).map((node) => (isRecord(node) ? node : {}));
  const ops = nodes.map((node) => (isRecord(node.op) ? node.op : {}));
  const ids = nodes.map((node) => text(node.id));
  const positions = new Map<string, number>();
  ids.forEach((id, position) => {
    if (!positions.has(id)) positions.set(id, position);
  });
  const inputs = ops.map((op) =>
    nodeInputs(op).flatMap(([, target]) => {
      const position = target == null ? undefined : positions.get(text(target));
      return position === undefined ? [] : [position];
    }),
  );
  const order: number[] = [];
  const entered = ops.map(() => false);
  for (let root = 0; root < ops.length; root += 1) {
    if (entered[root]) continue;
    entered[root] = true;
    const stack: [number, number][] = [[root, 0]];
    while (stack.length > 0) {
      const top = stack[stack.length - 1];
      if (top[1] === inputs[top[0]].length) {
        order.push(top[0]);
        stack.pop();
        continue;
      }
      const input = inputs[top[0]][top[1]++];
      if (!entered[input]) {
        entered[input] = true;
        stack.push([input, 0]);
      }
    }
  }
  return { ops, ids, positions, inputs, order };
}

function nodeResources(op: Record<string, unknown>): Record<string, unknown> {
  const effect =
    op.type === "generator" ? generatorEffect(op.generator) : op.effect;
  return isRecord(effect) && isRecord(effect.resources) ? effect.resources : {};
}

interface CompositionOutline {
  readonly timeOffsets: boolean;
  readonly drawsByNode: readonly (
    { readonly group: string } | { readonly source: string } | undefined
  )[];
  readonly resources: readonly string[];
}

const outlines = new WeakMap<object, CompositionOutline>();

function outlineOf(composition: Record<string, unknown>): CompositionOutline {
  const known = outlines.get(composition);
  if (known !== undefined) return known;
  let timeOffsets = false;
  const resources: string[] = [];
  const drawsByNode = (
    Array.isArray(composition.nodes) ? composition.nodes : []
  ).map((node: unknown) => {
    if (!isRecord(node) || !isRecord(node.op)) return undefined;
    const { op } = node;
    for (const id of Object.values(nodeResources(op))) resources.push(text(id));
    if (op.type === "time_offset") timeOffsets = true;
    if (op.type === "group") return { group: text(op.composition) };
    if (op.type === "media") return { source: text(op.source_id) };
    return undefined;
  });
  const outline = { timeOffsets, drawsByNode, resources };
  if (immutable.has(composition)) outlines.set(composition, outline);
  return outline;
}

function hasTimeOffsets(composition: Record<string, unknown>): boolean {
  return outlineOf(composition).timeOffsets;
}

// Mirrors the model's `Graph::reaching`.
function nodesReaching(
  graph: NodeGraph,
  found: (op: Record<string, unknown>) => boolean,
): boolean[] {
  const reaches = graph.ops.map(() => false);
  for (const position of graph.order)
    reaches[position] =
      found(graph.ops[position]) ||
      graph.inputs[position].some((input) => reaches[input]);
  return reaches;
}

// Mirrors the model's `ensure_no_group_input_is_shifted`.
function offsetOverGroupInput(
  composition: Record<string, unknown>,
): string | undefined {
  if (!hasTimeOffsets(composition)) return undefined;
  const graph = nodeGraph(composition);
  const reaches = nodesReaching(graph, (op) => op.type === "group_input");
  const position = graph.ops.findIndex(
    (op, at) =>
      op.type === "time_offset" &&
      graph.inputs[at].some((input) => reaches[input]),
  );
  return position < 0 ? undefined : graph.ids[position];
}

// Mirrors the model's `depth_and_inlined_nodes`.
function depthAndInlinedNodes(
  composition: Record<string, unknown>,
  drawn: readonly { depth: number; nodes: number }[],
): { depth: number; nodes: number } {
  const graph = nodeGraph(composition);
  const over = MAX_INLINED_NODES + 1;
  const cost = graph.ops.map(() => 0);
  const nesting = graph.ops.map(() => 0);
  const walkedFor = graph.ops.map(() => -1);
  let total = 0;
  for (const position of graph.order) {
    const below = Math.max(
      0,
      ...graph.inputs[position].map((input) => nesting[input]),
    );
    if (graph.ops[position].type !== "time_offset") {
      nesting[position] = Math.max(below, drawn[position].depth);
      cost[position] = drawn[position].nodes;
    } else {
      nesting[position] = below + 1;
      let again = 0;
      const pending = [...graph.inputs[position]];
      while (pending.length > 0 && total + again < over) {
        const read = pending.pop()!;
        if (walkedFor[read] === position) continue;
        walkedFor[read] = position;
        again += cost[read];
        if (graph.ops[read].type !== "time_offset")
          pending.push(...graph.inputs[read]);
      }
      cost[position] = drawn[position].nodes + again;
    }
    total = Math.min(total + cost[position], over);
  }
  return { depth: Math.max(0, ...nesting) + 1, nodes: total };
}

export interface ShiftedClipRead {
  readonly composition: string;
  readonly node: string;
}

// Mirrors the model's `shifted_clip_reads`.
export function shiftedClipReads(
  compositions: ReadonlyMap<string, Record<string, unknown>>,
): ReadonlyMap<string, ShiftedClipRead> {
  const shifted = new Map<string, ShiftedClipRead>();
  if (![...compositions.values()].some(hasTimeOffsets)) return shifted;
  const groups = (composition: Record<string, unknown>): string[] =>
    (Array.isArray(composition.nodes) ? composition.nodes : []).flatMap(
      (node: unknown) =>
        isRecord(node) &&
        isRecord(node.op) &&
        node.op.type === "group" &&
        compositions.has(text(node.op.composition))
          ? [text(node.op.composition)]
          : [],
    );
  const drawsClip = new Map<string, boolean>();
  const walking = new Set<string>();
  for (const root of compositions.keys()) {
    const stack: [string, boolean][] = [[root, false]];
    while (stack.length > 0) {
      const [id, expanded] = stack.pop()!;
      if (drawsClip.has(id)) continue;
      const composition = compositions.get(id)!;
      if (!expanded) {
        if (walking.has(id)) continue;
        walking.add(id);
        stack.push([id, true]);
        for (const inner of groups(composition))
          if (!drawsClip.has(inner)) stack.push([inner, false]);
        continue;
      }
      const graph = nodeGraph(composition);
      const reaches = nodesReaching(
        graph,
        (op) =>
          op.type === "clip" ||
          (op.type === "group" && drawsClip.get(text(op.composition)) === true),
      );
      const output =
        composition.output == null
          ? undefined
          : graph.positions.get(text(composition.output));
      drawsClip.set(id, output !== undefined && reaches[output]);
      for (let position = 0; position < graph.ops.length; position += 1) {
        const op = graph.ops[position];
        let read: ShiftedClipRead | undefined;
        if (op.type === "time_offset") {
          if (graph.inputs[position].some((input) => reaches[input]))
            read = { composition: id, node: graph.ids[position] };
        } else if (op.type === "group")
          read = shifted.get(text(op.composition));
        if (read !== undefined) {
          shifted.set(id, read);
          break;
        }
      }
    }
  }
  return shifted;
}

// One entry per node: the composition it draws through a group or composition source, if any.
function drawnCompositions(
  composition: Record<string, unknown>,
  compositions: ReadonlyMap<string, Record<string, unknown>>,
  sources: ReadonlyMap<string, unknown>,
): (string | undefined)[] {
  return outlineOf(composition).drawsByNode.map((draw) => {
    if (draw === undefined) return undefined;
    let target: string | undefined;
    if ("group" in draw) target = draw.group;
    else {
      const source = sources.get(draw.source);
      if (isRecord(source) && source.composition != null)
        target = text(source.composition);
    }
    return target !== undefined && compositions.has(target)
      ? target
      : undefined;
  });
}

// Mirrors the model's self-use check. An explicit stack keeps long chains off the call stack.
export function compositionUsingItself(
  compositions: ReadonlyMap<string, Record<string, unknown>>,
  sources: ReadonlyMap<string, unknown>,
): string | undefined {
  const uses = (id: string): string[] => {
    const composition = compositions.get(id);
    return composition
      ? drawnCompositions(composition, compositions, sources).filter(
          (target): target is string => target !== undefined,
        )
      : [];
  };
  const state = new Map<string, "open" | "done">();
  for (const root of compositions.keys()) {
    if (state.has(root)) continue;
    state.set(root, "open");
    const stack: { id: string; next: string[]; at: number }[] = [
      { id: root, next: uses(root), at: 0 },
    ];
    while (stack.length > 0) {
      const top = stack[stack.length - 1];
      if (top.at === top.next.length) {
        state.set(top.id, "done");
        stack.pop();
        continue;
      }
      const target = top.next[top.at++];
      const mark = state.get(target);
      if (mark === "open") return target;
      if (mark === undefined) {
        state.set(target, "open");
        stack.push({ id: target, next: uses(target), at: 0 });
      }
    }
  }
  return undefined;
}

// Mirrors the model's inlined depth and node bounds. References must be acyclic. Within bounds,
// `nodes` is what each composition draws.
export function compositionExpansion(
  compositions: ReadonlyMap<string, Record<string, unknown>>,
  sources: ReadonlyMap<string, unknown>,
): { problem?: string; nodes?: ReadonlyMap<string, number> } {
  const walked = new Map<string, { depth: number; nodes: number }>();
  let total = 0;
  for (const root of compositions.keys()) {
    const stack: [string, boolean][] = [[root, false]];
    while (stack.length > 0) {
      const [id, expanded] = stack.pop()!;
      if (walked.has(id)) continue;
      const drawn = drawnCompositions(
        compositions.get(id)!,
        compositions,
        sources,
      );
      if (!expanded) {
        stack.push([id, true]);
        for (const target of drawn)
          if (target !== undefined && !walked.has(target))
            stack.push([target, false]);
        continue;
      }
      let depth = 1;
      let nodes = 0;
      const inners = drawn.map((target) =>
        target === undefined ? { depth: 0, nodes: 1 } : walked.get(target)!,
      );
      for (const inner of inners) {
        depth = Math.max(depth, inner.depth + 1);
        // Clamp so repeated doubling cannot reach Infinity.
        nodes = Math.min(nodes + inner.nodes, MAX_INLINED_NODES + 1);
      }
      const composition = compositions.get(id)!;
      if (hasTimeOffsets(composition))
        ({ depth, nodes } = depthAndInlinedNodes(composition, inners));
      walked.set(id, { depth, nodes });
    }
    const { depth, nodes } = walked.get(root)!;
    if (depth > MAX_COMPOSITION_DEPTH)
      return {
        problem: `composition ${root} nests compositions and time offsets more than ${MAX_COMPOSITION_DEPTH} deep`,
      };
    total += nodes;
    if (total > MAX_INLINED_NODES)
      return {
        problem: `compositions draw more than ${MAX_INLINED_NODES} nodes, counting each group and composition source as the nodes it draws and each time offset as the nodes it draws again`,
      };
  }
  return {
    nodes: new Map([...walked].map(([id, { nodes }]) => [id, nodes])),
  };
}

export function frameEdges(
  track: unknown,
  sources: ReadonlyMap<string, unknown>,
  inlined: ReadonlyMap<string, number>,
): FrameEdge[] {
  const nodes = (id: unknown): number =>
    typeof id === "string" ? (inlined.get(id) ?? 0) : 0;
  const edges: FrameEdge[] = [];
  if (inlined.size === 0 || !isRecord(track) || !Array.isArray(track.clips))
    return edges;
  for (const clip of track.clips as unknown[]) {
    if (!isRecord(clip) || !validRange(clip.timeline_range)) continue;
    const source = sources.get(text(clip.source_id));
    const drawn =
      nodes(isRecord(clip.composition) ? clip.composition.id : undefined) +
      nodes(isRecord(source) ? source.composition : undefined);
    if (drawn === 0) continue;
    const range = clip.timeline_range as { start: number; end: number };
    const id = text(clip.id);
    edges.push({ time: range.start, starts: true, nodes: drawn, clip: id });
    edges.push({ time: range.end, starts: false, nodes: drawn, clip: id });
  }
  return edges;
}

export interface FrameEdge {
  readonly time: number;
  readonly starts: boolean;
  readonly nodes: number;
  readonly clip: string;
}

// Mirrors the model's per-frame inlined node bound and reports the first clip at the first
// instant past it.
export function frameNodesOver(
  tracks: readonly (readonly FrameEdge[])[],
): string | undefined {
  const edges = tracks.flat();
  // Ends sort before starts at one instant (half-open ranges); stable sort keeps document order.
  edges.sort((a, b) => a.time - b.time || Number(a.starts) - Number(b.starts));
  let drawn = 0;
  for (let at = 0; at < edges.length;) {
    const edge = edges[at];
    if (!edge.starts) {
      drawn -= edge.nodes;
      at += 1;
      continue;
    }
    for (
      ;
      at < edges.length && edges[at].starts && edges[at].time === edge.time;
      at += 1
    )
      drawn += edges[at].nodes;
    if (drawn > MAX_FRAME_INLINED_NODES)
      return `the clips on the timeline where clip ${edge.clip} starts draw ${drawn} composition nodes; a frame draws at most ${MAX_FRAME_INLINED_NODES}`;
  }
  return undefined;
}

const checkedCompositions = new WeakMap<object, readonly unknown[]>();

function compositionReads(
  composition: Record<string, unknown>,
  { sources, effectResources, compositions, canvas }: CompositionContext,
): readonly unknown[] | undefined {
  const { drawsByNode, resources } = outlineOf(composition);
  const reads: unknown[] = [...canvas];
  for (const draw of drawsByNode) {
    if (draw === undefined) continue;
    if ("source" in draw) reads.push(sourceKind(sources, draw.source));
    else {
      const target = compositions.get(draw.group);
      if (target !== undefined && !immutable.has(target)) return undefined;
      reads.push(target);
    }
  }
  for (const id of resources) reads.push(effectResources.has(id));
  return reads;
}

export interface CompositionContext {
  readonly sources: ReadonlyMap<string, unknown>;
  readonly effectResources: ReadonlySet<string>;
  readonly compositions: ReadonlyMap<string, Record<string, unknown>>;
  readonly controlNamesOf: (
    target: Record<string, unknown>,
  ) => ReadonlySet<string>;
  readonly builtinControlsOf: (
    target: Record<string, unknown>,
  ) => ReadonlyMap<string, BuiltinControl>;
  readonly canvas: Canvas;
}

export function checkComposition(
  composition: unknown,
  context: CompositionContext,
): string[] {
  const reads =
    isRecord(composition) && immutable.has(composition)
      ? compositionReads(composition, context)
      : undefined;
  if (!isRecord(composition) || reads === undefined)
    return compositionProblems(composition, context);
  const known = checkedCompositions.get(composition);
  if (known !== undefined && sameReads(known, reads)) return [];
  const problems = compositionProblems(composition, context);
  if (problems.length === 0) checkedCompositions.set(composition, reads);
  return problems;
}

function compositionProblems(
  composition: unknown,
  {
    sources,
    effectResources,
    compositions,
    controlNamesOf,
    builtinControlsOf,
    canvas,
  }: CompositionContext,
): string[] {
  if (!isRecord(composition)) return ["each composition must be an object"];
  const id = text(composition.id);
  const nodes = Array.isArray(composition.nodes)
    ? (composition.nodes as unknown[])
    : [];
  const problems: string[] = [];
  const byId = new Map<string, Record<string, unknown>>();
  for (const node of nodes) {
    if (!isRecord(node)) continue;
    const nodeId = text(node.id);
    if (byId.has(nodeId)) {
      problems.push(`composition ${id} has duplicate node id ${nodeId}`);
    }
    byId.set(nodeId, node);
  }
  const unit = (animation: unknown): boolean =>
    validScalarAnimation(animation, 0, 1);
  const ports = Array.isArray(composition.inputs) ? composition.inputs : [];
  const controls = Array.isArray(composition.controls)
    ? (composition.controls as unknown[])
    : [];
  const portNames = new Set(ports.map(text));
  const controlNames = new Set<string>();
  const settings = new Set<string>();
  const controlsValid = controls.every((control) => {
    if (!isRecord(control)) return false;
    const name = text(control.name);
    const param = text(control.param);
    const target = byId.get(text(control.node));
    const setting = `${text(control.node)}\u0000${param}`;
    const fresh = !controlNames.has(name) && !settings.has(setting);
    controlNames.add(name);
    settings.add(setting);
    return (
      name.length > 0 &&
      !exceedsBytes(name, MAX_ID_BYTES) &&
      param.length > 0 &&
      fresh &&
      isRecord(target) &&
      isRecord(target.op) &&
      (target.op.type === "effect" || target.op.type === "transition")
    );
  });
  if (
    ports.length > MAX_GROUP_INPUTS ||
    portNames.size !== ports.length ||
    [...portNames].some(
      (name) => name.length === 0 || exceedsBytes(name, MAX_ID_BYTES),
    ) ||
    controls.length > MAX_COMPOSITION_CONTROLS ||
    !controlsValid
  )
    problems.push(`composition ${id} has invalid group inputs or controls`);
  else {
    for (const control of controls.filter(isRecord)) {
      const target = byId.get(text(control.node));
      const effect =
        isRecord(target) && isRecord(target.op) ? target.op.effect : undefined;
      const param = text(control.param);
      if (
        isRecord(effect) &&
        builtinRules(text(effect.id)) !== undefined &&
        builtinParamRule(text(effect.id), param) === undefined
      ) {
        problems.push(
          `effect ${text(effect.id)} in composition ${id} node ${text(control.node)} has no parameter ${param}`,
        );
        break;
      }
    }
  }
  for (const node of nodes) {
    if (!isRecord(node) || !isRecord(node.op)) continue;
    const nodeId = text(node.id);
    const op = node.op;
    const invalid = (): void => {
      problems.push(
        `node ${nodeId} of composition ${id} has an invalid setting`,
      );
    };
    const builtinProblem = (
      effect: unknown,
      kind: BuiltinEffectRules["kind"],
      effectInputs: unknown,
    ): void => {
      const problem = builtinEffectProblem(effect, kind, effectInputs);
      if (problem !== undefined && isRecord(effect)) {
        problems.push(
          `effect ${text(effect.id)} in composition ${id} node ${nodeId} ${problem}`,
        );
      }
    };
    const inputs = nodeInputs(op);
    if (
      node.bypass === true &&
      (["clip", "media", "generator", "group_input"].includes(text(op.type)) ||
        (op.type === "group" && inputs.length === 0))
    ) {
      invalid();
    }
    switch (op.type) {
      case "media": {
        const source = sources.get(text(op.source_id));
        if (
          !isRecord(source) ||
          !["video", "image", "generated", "composition"].includes(
            text(source.kind),
          )
        ) {
          problems.push(
            `node ${nodeId} of composition ${id} cannot show source ${text(op.source_id)}`,
          );
        } else if (isRecord(op.time_map)) {
          const problem = nodeTimeMapProblem(op, nodeId, id);
          if (problem !== undefined) problems.push(problem);
        } else if (op.start !== undefined && (op.start as number) < 0) {
          invalid();
        }
        break;
      }
      case "generator": {
        const issue = generatorShapeIssue(op.generator);
        const layout = generatorLayoutIssue(op.generator, canvas);
        const image = generatorImageIssue(
          op.generator,
          isRecord(op.inputs) ? op.inputs : {},
        );
        if (issue) {
          problems.push(
            shapeProblem(`node ${nodeId} of composition ${id}`, issue),
          );
        } else if (layout) {
          problems.push(
            layoutProblem(`node ${nodeId} of composition ${id}`, layout),
          );
        } else if (generatorRunIssue(op.generator) !== undefined) {
          problems.push(
            `composition ${id} node ${nodeId} has text run ${generatorRunIssue(op.generator)} with a style out of range`,
          );
        } else if (image) {
          problems.push(
            layoutProblem(`node ${nodeId} of composition ${id}`, image),
          );
        } else if (
          !validGenerator(op.generator) ||
          !validNamedInputs(op.inputs, MAX_GENERATOR_INPUTS)
        ) {
          invalid();
        } else {
          builtinProblem(generatorEffect(op.generator), "generator", undefined);
        }
        break;
      }
      case "effect":
        if (!validClipEffect(op.effect) || !validEffectInputs(op.inputs)) {
          invalid();
        } else {
          builtinProblem(op.effect, "effect", op.inputs);
        }
        break;
      case "transition":
        if (!validClipEffect(op.effect) || !unit(op.progress)) invalid();
        else builtinProblem(op.effect, "transition", undefined);
        break;
      case "transform":
        if (!validVisual(op.transform)) invalid();
        break;
      case "key_mix":
        if (!unit(op.opacity)) invalid();
        break;
      case "merge": {
        const layers = Array.isArray(op.layers) ? op.layers : [];
        if (
          layers.length > MAX_MERGE_LAYERS ||
          !layers.every(
            (layer: unknown) => isRecord(layer) && unit(layer.opacity),
          )
        ) {
          invalid();
        }
        break;
      }
      case "shape_mask": {
        const issue = masksIssue(op.masks);
        if (issue) {
          problems.push(
            shapeProblem(`node ${nodeId} of composition ${id}`, issue),
          );
        } else if (!validMaskCount(op.masks, "video")) {
          invalid();
        }
        break;
      }
      case "group": {
        const target = compositions.get(text(op.composition));
        if (!target) {
          problems.push(
            `group node ${nodeId} of composition ${id} names unknown composition ${text(op.composition)}`,
          );
          break;
        }
        const targetPorts = Array.isArray(target.inputs) ? target.inputs : [];
        const targetControls = controlNamesOf(target);
        const values = op.controls ?? {};
        if (
          !Array.isArray(op.inputs ?? []) ||
          inputs.length !== targetPorts.length ||
          !isRecord(values) ||
          !Object.entries(values).every(
            ([name, value]) =>
              targetControls.has(name) && validEffectParam(value),
          )
        ) {
          invalid();
          break;
        }
        for (const [name, value] of Object.entries(values)) {
          const control = builtinControlsOf(target).get(name);
          if (control && !acceptsBuiltinParam(control.rule, value)) {
            problems.push(
              `effect ${control.effect} in composition ${id} node ${nodeId} has a parameter ${control.param} of the wrong type or out of range`,
            );
            break;
          }
        }
        break;
      }
      case "group_input":
        if (
          !Number.isInteger(op.index) ||
          (op.index as number) < 0 ||
          (op.index as number) >= ports.length
        )
          invalid();
        break;
    }
    for (const resource of Object.values(nodeResources(op))) {
      if (!effectResources.has(text(resource))) {
        problems.push(
          `node ${nodeId} of composition ${id} refers to unknown effect resource ${text(resource)}`,
        );
      }
    }
    for (const [name, target] of inputs) {
      if (target != null && !byId.has(text(target))) {
        problems.push(
          `input ${name} of node ${nodeId} in composition ${id} names unknown node ${text(target)}`,
        );
      }
    }
  }
  const output = composition.output;
  if (output != null && !byId.has(text(output))) {
    problems.push(`composition ${id} outputs unknown node ${text(output)}`);
  }
  const state = new Map<string, "open" | "done">();
  const visit = (nodeId: string): boolean => {
    const mark = state.get(nodeId);
    if (mark === "open") return true;
    if (mark === "done") return false;
    state.set(nodeId, "open");
    const node = byId.get(nodeId);
    const op = node && isRecord(node.op) ? node.op : {};
    for (const [, target] of nodeInputs(op)) {
      if (target != null && byId.has(text(target)) && visit(text(target))) {
        return true;
      }
    }
    state.set(nodeId, "done");
    return false;
  };
  for (const nodeId of byId.keys()) {
    if (visit(nodeId)) {
      problems.push(`composition ${id} has a cycle`);
      break;
    }
  }
  const shifting = offsetOverGroupInput(composition);
  if (shifting !== undefined)
    problems.push(
      `time offset node ${shifting} of composition ${id} shifts a group input`,
    );
  return problems;
}
