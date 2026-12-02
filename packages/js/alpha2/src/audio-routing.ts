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
