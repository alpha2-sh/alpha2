// Mirrors the model's `audio_routing`.

/** An effect's key, as the routing reads it. */
export interface RoutedKey {
  readonly kind: "track" | "bus";
  readonly id: string;
  /** The lookahead of the keyed effect and of those after it in its chain, in ticks. */
  readonly lookaheadFromEffect: number;
}

/** One track or bus as the routing reads it. */
export interface RoutedNode {
  /** `track <id>` or `bus <id>`. */
  readonly label: string;
  /** The bus its output names; `undefined` is the master. */
  readonly output: string | undefined;
  /** The bus each of its sends names, in order. */
  readonly sends: readonly string[];
  /** The lookahead of its effect chain, in ticks. */
  readonly lookahead: number;
  readonly keys: readonly RoutedKey[];
}

export interface RoutedAudio {
  /** Repeated bus ids, unknown buses, unknown keys and cycles, in that order. */
  readonly problems: readonly string[];
  /**
   * How far ahead of the output each track's chain output sits, in ticks. The master's lookahead
   * for every track when the routing does not resolve.
   */
  readonly trackLeads: readonly number[];
  /** The ticks every edge that waits for a longer path holds; zero when unresolved. */
  readonly edgeDelay: number;
}

type NodeIndex = number;

interface Edge {
  readonly from: NodeIndex;
  readonly to: NodeIndex | "master";
  readonly lookaheadFromWhereItEnters: number;
}

export function routeAudio(
  tracks: readonly RoutedNode[],
  trackIds: readonly string[],
  buses: readonly RoutedNode[],
  busIds: readonly string[],
  master: { readonly lookahead: number; readonly keys: readonly RoutedKey[] },
): RoutedAudio {
  const problems: string[] = [];
  const nodes = [...tracks, ...buses];
  const busPositions = new Map<string, NodeIndex>();
  busIds.forEach((id, position) => {
    if (busPositions.has(id)) problems.push(`duplicate bus id ${id}`);
    else busPositions.set(id, tracks.length + position);
  });
  const trackPositions = new Map<string, NodeIndex>();
  trackIds.forEach((id, position) => {
    if (!trackPositions.has(id)) trackPositions.set(id, position);
  });

  const edges: Edge[] = [];
  let resolved = problems.length === 0;
  nodes.forEach((node, from) => {
    const targets = [node.output, ...node.sends];
    targets.forEach((bus, index) => {
      if (bus === undefined) {
        if (index === 0)
          edges.push({
            from,
            to: "master",
            lookaheadFromWhereItEnters: master.lookahead,
          });
        return;
      }
      const to = busPositions.get(bus);
      if (to === undefined) {
        problems.push(`${node.label} routes to unknown bus ${bus}`);
        resolved = false;
      } else
        edges.push({
          from,
          to,
          lookaheadFromWhereItEnters: nodes[to].lookahead,
        });
    });
  });
  const keyed: [string, NodeIndex | "master", readonly RoutedKey[]][] = [
    ...nodes.map((node, index): [string, NodeIndex, readonly RoutedKey[]] => [
      node.label,
      index,
      node.keys,
    ]),
    ["the master bus", "master", master.keys],
  ];
  for (const [label, to, keys] of keyed)
    for (const key of keys) {
      const positions = key.kind === "track" ? trackPositions : busPositions;
      const from = positions.get(key.id);
      if (from === undefined) {
        problems.push(
          `${label} keys an effect from unknown ${key.kind} ${key.id}`,
        );
        resolved = false;
      } else
        edges.push({
          from,
          to,
          lookaheadFromWhereItEnters: key.lookaheadFromEffect,
        });
    }

  const consumers: NodeIndex[][] = nodes.map(() => []);
  const waiting = nodes.map(() => 0);
  for (const { from, to } of edges) {
    if (to === "master") continue;
    consumers[from].push(to);
    waiting[to] += 1;
  }
  const order: NodeIndex[] = [];
  const ready = nodes.flatMap((_, node) => (waiting[node] === 0 ? [node] : []));
  for (let next = ready.pop(); next !== undefined; next = ready.pop()) {
    order.push(next);
    for (const consumer of consumers[next]) {
      waiting[consumer] -= 1;
      if (waiting[consumer] === 0) ready.push(consumer);
    }
  }
  if (order.length < nodes.length) {
    for (const node of nodesOnCycles(waiting, consumers))
      problems.push(`${nodes[node].label} is on an audio routing cycle`);
    resolved = false;
  }
  if (!resolved)
    return {
      problems,
      trackLeads: tracks.map(() => master.lookahead),
      edgeDelay: 0,
    };

  const edgesFrom: Edge[][] = nodes.map(() => []);
  for (const edge of edges) edgesFrom[edge.from].push(edge);
  const leads = nodes.map(() => 0);
  let edgeDelay = 0;
  for (const node of order.reverse()) {
    const needs = edgesFrom[node].map(
      (edge) =>
        (edge.to === "master" ? 0 : leads[edge.to]) +
        edge.lookaheadFromWhereItEnters,
    );
    const lead = Math.max(0, ...needs);
    leads[node] = lead;
    for (const need of needs) edgeDelay += lead - need;
  }
  return { problems, trackLeads: leads.slice(0, tracks.length), edgeDelay };
}

function nodesOnCycles(
  suppliersNotOrdered: readonly number[],
  consumers: readonly (readonly NodeIndex[])[],
): NodeIndex[] {
  const left = suppliersNotOrdered.map((count) => count > 0);
  const feeds = consumers.map(
    (fed) => fed.filter((consumer) => left[consumer]).length,
  );
  const suppliers: NodeIndex[][] = consumers.map(() => []);
  consumers.forEach((fed, node) => {
    for (const consumer of fed) suppliers[consumer].push(node);
  });
  const feedingNothing = left.flatMap((on, node) =>
    on && feeds[node] === 0 ? [node] : [],
  );
  for (
    let node = feedingNothing.pop();
    node !== undefined;
    node = feedingNothing.pop()
  ) {
    left[node] = false;
    for (const supplier of suppliers[node]) {
      if (!left[supplier]) continue;
      feeds[supplier] -= 1;
      if (feeds[supplier] === 0) feedingNothing.push(supplier);
    }
  }
  return left.flatMap((on, node) => (on ? [node] : []));
}

/** A track or a bus, by its position in `timeline.tracks` or in `audio.buses`. */
export type AudioRoutingNode =
  { readonly track: number } | { readonly bus: number };

/**
 * What an edge feeds: the master sum, the input sum of a bus, or the key of the effect at position
 * `effect` in the chain of `node` (the master's for `null`).
 */
export type AudioRoutingSink =
  | "master"
  | { readonly bus: number }
  | {
      readonly key: {
        readonly node: AudioRoutingNode | null;
        readonly effect: number;
      };
    };

/**
 * Which signal of its source an edge carries: its output after its fader and pan, the send at
 * position `send` of its `sends`, or its signal after its effects and before its fader and pan as
 * an effect's key.
 */
export type AudioRoutingEdgeKind = "output" | { readonly send: number } | "key";

export interface AudioRoutingEdge {
  readonly from: AudioRoutingNode;
  readonly to: AudioRoutingSink;
  readonly kind: AudioRoutingEdgeKind;
  /** Whether it carries signal under mute and solo. */
  readonly live: boolean;
}

/** How mute and solo leave one track or bus. */
export interface AudioNodeLiveness {
  /** It reaches the master over live outputs and sends. */
  readonly heard: boolean;
  /** The mix runs it: it is heard, or it forms the key of an effect that runs. */
  readonly mixed: boolean;
}

/** One track or bus as {@link resolveAudioRouting} reads it. */
export interface RoutingInput {
  readonly output: string | undefined;
  readonly sends: readonly string[];
  /** The effects that take a key, by position in the chain. */
  readonly keys: readonly {
    readonly effect: number;
    readonly kind: "track" | "bus";
    readonly id: string;
  }[];
  readonly muted: boolean;
  readonly solo: boolean;
}

export interface ResolvedAudioRouting {
  readonly order: readonly AudioRoutingNode[];
  readonly edges: readonly AudioRoutingEdge[];
  readonly tracks: readonly AudioNodeLiveness[];
  readonly buses: readonly AudioNodeLiveness[];
}

interface GraphEdge {
  readonly from: NodeIndex;
  readonly to:
    | { readonly sum: NodeIndex | "master" }
    | { readonly keyOf: NodeIndex | "master"; readonly effect: number };
  readonly kind: number | "output" | "key";
}

// Mirrors `Project::audio_routing` and `AudioRouting::liveness`.
export function resolveAudioRouting(
  tracks: readonly RoutingInput[],
  trackIds: readonly string[],
  buses: readonly RoutingInput[],
  busIds: readonly string[],
  masterKeys: RoutingInput["keys"],
): ResolvedAudioRouting {
  const nodes = [...tracks, ...buses];
  const busAt = new Map<string, NodeIndex>();
  busIds.forEach((id, position) => busAt.set(id, tracks.length + position));
  const trackAt = new Map<string, NodeIndex>();
  trackIds.forEach((id, position) => {
    if (!trackAt.has(id)) trackAt.set(id, position);
  });
  const resolveBus = (id: string): NodeIndex => {
    const at = busAt.get(id);
    if (at === undefined) throw new RangeError(`unknown bus ${id}`);
    return at;
  };

  const edges: GraphEdge[] = [];
  nodes.forEach((node, from) => {
    edges.push({
      from,
      to: {
        sum: node.output === undefined ? "master" : resolveBus(node.output),
      },
      kind: "output",
    });
    node.sends.forEach((bus, send) =>
      edges.push({ from, to: { sum: resolveBus(bus) }, kind: send }),
    );
  });
  const keyed: [NodeIndex | "master", RoutingInput["keys"]][] = [
    ...nodes.map((node, index): [NodeIndex, RoutingInput["keys"]] => [
      index,
      node.keys,
    ]),
    ["master", masterKeys],
  ];
  for (const [keyOf, keys] of keyed)
    for (const { effect, kind, id } of keys) {
      const from = (kind === "track" ? trackAt : busAt).get(id);
      if (from === undefined) throw new RangeError(`unknown ${kind} ${id}`);
      edges.push({ from, to: { keyOf, effect }, kind: "key" });
    }

  const consumerOf = (edge: GraphEdge): NodeIndex | "master" =>
    "sum" in edge.to ? edge.to.sum : edge.to.keyOf;
  const rank = (node: NodeIndex | "master"): number =>
    node === "master" ? nodes.length : node;
  const withinConsumer = (edge: GraphEdge): [number, number, number] =>
    edge.kind === "key"
      ? [1, "effect" in edge.to ? edge.to.effect : 0, 0]
      : [0, edge.from, edge.kind === "output" ? 0 : 1 + edge.kind];
  const sortKey = (edge: GraphEdge): number[] => [
    rank(consumerOf(edge)),
    ...withinConsumer(edge),
  ];
  edges.sort((left, right) => {
    const [a, b] = [sortKey(left), sortKey(right)];
    const differs = a.findIndex((value, index) => value !== b[index]);
    return differs < 0 ? 0 : a[differs] - b[differs];
  });

  const order = topologicalOrder(nodes.length, edges, consumerOf);
  const live = liveEdges(nodes, order, edges);
  const node = (index: NodeIndex): AudioRoutingNode =>
    index < tracks.length ? { track: index } : { bus: index - tracks.length };
  const target = (index: NodeIndex | "master"): AudioRoutingNode | null =>
    index === "master" ? null : node(index);
  return {
    order: order.map(node),
    edges: edges.map((edge, index) => ({
      from: node(edge.from),
      to:
        "sum" in edge.to
          ? edge.to.sum === "master"
            ? "master"
            : { bus: edge.to.sum - tracks.length }
          : { key: { node: target(edge.to.keyOf), effect: edge.to.effect } },
      kind:
        edge.kind === "output" || edge.kind === "key"
          ? edge.kind
          : { send: edge.kind },
      live: live.edges[index],
    })),
    tracks: tracks.map((_, index) => ({
      heard: live.heard[index],
      mixed: live.mixed[index],
    })),
    buses: buses.map((_, index) => ({
      heard: live.heard[tracks.length + index],
      mixed: live.mixed[tracks.length + index],
    })),
  };
}

function topologicalOrder(
  count: number,
  edges: readonly GraphEdge[],
  consumerOf: (edge: GraphEdge) => NodeIndex | "master",
): NodeIndex[] {
  const waiting = new Array<number>(count).fill(0);
  const consumers: NodeIndex[][] = Array.from({ length: count }, () => []);
  for (const edge of edges) {
    const consumer = consumerOf(edge);
    if (consumer === "master") continue;
    waiting[consumer] += 1;
    consumers[edge.from].push(consumer);
  }
  const ready = new Set<NodeIndex>();
  waiting.forEach((count, node) => {
    if (count === 0) ready.add(node);
  });
  const order: NodeIndex[] = [];
  while (ready.size > 0) {
    const next = Math.min(...ready);
    ready.delete(next);
    order.push(next);
    for (const consumer of consumers[next]) {
      waiting[consumer] -= 1;
      if (waiting[consumer] === 0) ready.add(consumer);
    }
  }
  if (order.length < count) throw new RangeError("audio routing cycle");
  return order;
}

function liveEdges(
  nodes: readonly RoutingInput[],
  order: readonly NodeIndex[],
  edges: readonly GraphEdge[],
): { edges: boolean[]; heard: boolean[]; mixed: boolean[] } {
  const muted = nodes.map((node) => node.muted);
  const soloed = nodes.map((node) => node.solo);
  const anySolo = soloed.includes(true);
  const edgesFrom: number[][] = nodes.map(() => []);
  edges.forEach((edge, index) => edgesFrom[edge.from].push(index));
  const summedBy = (edge: number): NodeIndex | undefined => {
    const to = edges[edge].to;
    return "sum" in to && to.sum !== "master" ? to.sum : undefined;
  };
  const busesFedBy = (node: NodeIndex): NodeIndex[] =>
    edgesFrom[node].flatMap((edge) => {
      const bus = summedBy(edge);
      return bus === undefined ? [] : [bus];
    });

  const fedBySolo = [...soloed];
  for (const node of order)
    if (fedBySolo[node])
      for (const bus of busesFedBy(node)) fedBySolo[bus] = true;
  const feedsSolo = [...soloed];
  const heard = nodes.map(() => false);
  const mixed = nodes.map(() => false);
  const live = edges.map(() => false);
  for (const node of [...order].reverse()) {
    if (busesFedBy(node).some((bus) => feedsSolo[bus])) feedsSolo[node] = true;
    for (const edge of edgesFrom[node]) {
      const to = edges[edge].to;
      if ("keyOf" in to) {
        live[edge] = !muted[node] && (to.keyOf === "master" || mixed[to.keyOf]);
      } else {
        const bus = to.sum === "master" ? undefined : to.sum;
        const inSolo =
          !anySolo || fedBySolo[node] || (bus !== undefined && feedsSolo[bus]);
        const audible = inSolo && (bus === undefined || heard[bus]);
        const formsAKey = bus !== undefined && mixed[bus] && !heard[bus];
        live[edge] = !muted[node] && (audible || formsAKey);
        heard[node] ||= !muted[node] && audible;
      }
      mixed[node] ||= live[edge];
    }
  }
  return { edges: live, heard, mixed };
}
