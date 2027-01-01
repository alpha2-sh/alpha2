import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  createDocument,
  createEditor,
  graphIssues,
  graphLayout,
  effectStack,
  executeCommand,
} from "../dist/index.js";

const document = () =>
  createDocument({
    schema_version: 1,
    id: "p",
    name: "Graph",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      { id: "s", kind: "video", locator: "test://s" },
      { id: "i", kind: "image", locator: "test://i.png" },
    ],
    timeline: {
      tracks: [
        {
          id: "t",
          name: "Video",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "s",
              timeline_range: { start: 0, end: 120000 },
              source_range: { start: 0, end: 120000 },
            },
          ],
        },
      ],
    },
  });
const blur = { id: "alpha2.effect.gaussian-blur", version: 1 };
const nodes = (e) =>
  Object.fromEntries(
    e.document.project.compositions[0].nodes.map((n) => [n.id, n]),
  );

test("a clip gets a composition, then a graph built node by node", () => {
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  ok({ type: "graph.create", clipId: "c" });
  const id = e.query().clips.get("c").clip.composition.id;
  assert.equal(id, "c-fx");
  assert.deepEqual(
    graphIssues(e.document.project.compositions[0], "clip", e.document.project),
    [],
  );
  for (const name of ["soft", "sharp"])
    ok({
      type: "graph.node.add",
      compositionId: id,
      node: { id: name, op: { type: "effect", input: null, effect: blur } },
      position: { x: 10, y: 20 },
    });
  ok({
    type: "graph.connect",
    compositionId: id,
    from: "clip",
    to: "soft",
    input: "input",
  });
  ok({
    type: "graph.connect",
    compositionId: id,
    from: "clip",
    to: "sharp",
    input: "input",
  });
  ok({
    type: "graph.node.add",
    compositionId: id,
    node: { id: "mix", op: { type: "merge", layers: [] } },
  });
  ok({
    type: "graph.connect",
    compositionId: id,
    from: "soft",
    to: "mix",
    input: "layer",
  });
  ok({
    type: "graph.connect",
    compositionId: id,
    from: "sharp",
    to: "mix",
    input: "layer",
  });
  ok({ type: "graph.output", compositionId: id, nodeId: "mix" });
  assert.deepEqual(
    nodes(e).mix.op.layers.map((l) => l.input),
    ["soft", "sharp"],
  );
  assert.deepEqual(
    graphIssues(e.document.project.compositions[0], "clip", e.document.project),
    [],
  );
  assert.equal(
    effectStack(e.document.project, e.query().clips.get("c").clip),
    undefined,
  );
  assert.deepEqual(graphLayout(e.document)[id].soft, { x: 10, y: 20 });

  const before = e.document;
  const cycle = e.dispatch({
    type: "graph.connect",
    compositionId: id,
    from: "mix",
    to: "soft",
    input: "input",
  });
  assert.equal(cycle.ok, false);
  assert.match(cycle.error.message, /cycle/);
  assert.equal(e.document, before);

  ok({ type: "graph.disconnect", compositionId: id, to: "mix", input: 0 });
  assert.deepEqual(
    nodes(e).mix.op.layers.map((l) => l.input),
    ["sharp"],
  );
  ok({
    type: "graph.disconnect",
    compositionId: id,
    to: "sharp",
    input: "input",
  });
  assert.deepEqual(
    graphIssues(e.document.project.compositions[0], "clip", e.document.project),
    [{ kind: "missing_input", node: "sharp", input: "input" }],
  );
  ok({
    type: "graph.node.update",
    compositionId: id,
    node: { ...nodes(e).sharp, bypass: true },
  });
  assert.equal(
    graphIssues(e.document.project.compositions[0], "clip", e.document.project)
      .length,
    1,
  );

  ok({ type: "graph.node.remove", compositionId: id, ids: ["mix"] });
  assert.equal(e.document.project.compositions[0].output, null);
  assert.deepEqual(
    graphIssues(e.document.project.compositions[0], "clip", e.document.project),
    [{ kind: "no_output" }],
  );
  ok({
    type: "graph.connect",
    compositionId: id,
    from: "clip",
    to: "soft",
    input: "input",
  });
  ok({ type: "graph.node.remove", compositionId: id, ids: ["clip"] });
  assert.equal(nodes(e).soft.op.input, null);

  const project = e.document.project;
  ok({
    type: "graph.layout",
    compositionId: id,
    positions: { soft: { x: 300, y: 40 } },
  });
  assert.equal(e.document.project, project);
  assert.deepEqual(graphLayout(e.document)[id].soft, { x: 300, y: 40 });
  e.undo();
  assert.deepEqual(graphLayout(e.document)[id].soft, { x: 10, y: 20 });
});

test("refusals name what is wrong", () => {
  const e = createEditor({ document: document() });
  e.dispatch({ type: "graph.create", clipId: "c" });
  const refuse = (command, pattern) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, false);
    assert.match(result.error.message, pattern);
  };
  refuse({ type: "graph.create", clipId: "c" }, /already has a composition/);
  refuse(
    {
      type: "graph.connect",
      compositionId: "c-fx",
      from: "clip",
      to: "clip",
      input: "input",
    },
    /own picture/,
  );
  refuse(
    {
      type: "graph.node.add",
      compositionId: "c-fx",
      node: { id: "clip", op: { type: "clip" } },
    },
    /Duplicate node/,
  );
  refuse(
    {
      type: "graph.node.add",
      compositionId: "c-fx",
      node: { id: "m", op: { type: "media", source_id: "nowhere" } },
    },
    /cannot show source/,
  );
  refuse(
    { type: "graph.output", compositionId: "c-fx", nodeId: "gone" },
    /Unknown node/,
  );
  refuse(
    { type: "graph.output", compositionId: "nope", nodeId: null },
    /Unknown composition/,
  );
  e.dispatch({ type: "track.metadata", id: "t", patch: { locked: true } });
  const locked = e.dispatch({
    type: "graph.output",
    compositionId: "c-fx",
    nodeId: null,
  });
  assert.equal(locked.error.code, "locked");
});

test("nodes fold into a group and back without changing the graph's meaning", () => {
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
    return result;
  };
  ok({ type: "graph.create", clipId: "c" });
  const id = "c-fx";
  const effect = (node, input, radius) => ({
    type: "graph.node.add",
    compositionId: id,
    node: {
      id: node,
      op: {
        type: "effect",
        input,
        effect: {
          ...blur,
          params: {
            radius: {
              mode: "constant",
              value: { type: "float", value: radius },
            },
          },
        },
      },
    },
    position: { x: radius * 1000, y: 0 },
  });
  ok(effect("soft", "clip", 0.1));
  ok(effect("sharp", "soft", 0.2));
  ok({
    type: "graph.node.add",
    compositionId: id,
    node: {
      id: "mix",
      op: { type: "merge", layers: [{ input: "sharp" }, { input: "clip" }] },
    },
  });
  ok({ type: "graph.output", compositionId: id, nodeId: "mix" });
  const before = e.document;
  const refused = e.dispatch({
    type: "graph.group",
    compositionId: id,
    ids: ["clip", "soft"],
  });
  assert.equal(refused.ok, false);
  ok({
    type: "graph.group",
    compositionId: id,
    ids: ["soft", "sharp"],
    groupId: "look",
    definitionId: "look-def",
  });
  const compositions = Object.fromEntries(
    e.document.project.compositions.map((c) => [c.id, c]),
  );
  const parent = Object.fromEntries(
    compositions[id].nodes.map((n) => [n.id, n]),
  );
  assert.deepEqual(parent.look.op, {
    type: "group",
    composition: "look-def",
    inputs: ["clip"],
  });
  assert.deepEqual(
    parent.mix.op.layers.map((l) => l.input),
    ["look", "clip"],
  );
  const definition = compositions["look-def"];
  assert.deepEqual(definition.inputs, ["Input 1"]);
  assert.equal(definition.output, "sharp");
  assert.deepEqual(
    definition.nodes.map((n) => [n.id, n.op.type, n.op.input ?? n.op.index]),
    [
      ["input-1", "group_input", 0],
      ["soft", "effect", "input-1"],
      ["sharp", "effect", "soft"],
    ],
  );
  assert.ok(graphLayout(e.document)["look-def"]["input-1"]);
  ok({
    type: "graph.control.add",
    compositionId: "look-def",
    control: { name: "softness", node: "soft", param: "radius" },
  });
  ok({
    type: "graph.node.update",
    compositionId: id,
    node: {
      ...parent.look,
      op: {
        ...parent.look.op,
        controls: {
          softness: { mode: "constant", value: { type: "float", value: 0.7 } },
        },
      },
    },
  });
  ok({ type: "graph.ungroup", compositionId: id, nodeId: "look" });
  const flat = Object.fromEntries(
    e.document.project.compositions
      .find((c) => c.id === id)
      .nodes.map((n) => [n.id, n]),
  );
  assert.equal(flat["look-soft"].op.input, "clip");
  assert.equal(flat["look-sharp"].op.input, "look-soft");
  assert.equal(
    flat["look-soft"].op.effect.params.radius.value.value,
    0.7,
    "the group node's control value",
  );
  assert.deepEqual(
    flat.mix.op.layers.map((l) => l.input),
    ["look-sharp", "clip"],
  );
  assert.equal(
    e.document.project.compositions.some((c) => c.id === "look-def"),
    false,
  );
  for (let i = 0; i < 4; i++) e.undo();
  assert.equal(e.document, before);
});

test("a group input added to a definition appears on every group node, and a removed control leaves them", () => {
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  ok({ type: "graph.create", clipId: "c" });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: { id: "fx", op: { type: "effect", input: "clip", effect: blur } },
  });
  ok({ type: "graph.output", compositionId: "c-fx", nodeId: "fx" });
  ok({ type: "graph.group", compositionId: "c-fx", ids: ["fx"] });
  const group = () =>
    e.document.project.compositions
      .find((c) => c.id === "c-fx")
      .nodes.find((n) => n.op.type === "group");
  const definition = group().op.composition;
  ok({ type: "graph.port.add", compositionId: definition, name: "Matte" });
  assert.deepEqual(group().op.inputs, ["clip", null]);
  ok({
    type: "graph.control.add",
    compositionId: definition,
    control: { name: "amount", node: "fx", param: "radius" },
  });
  ok({
    type: "graph.node.update",
    compositionId: "c-fx",
    node: {
      ...group(),
      op: {
        ...group().op,
        controls: {
          amount: { mode: "constant", value: { type: "float", value: 0.3 } },
        },
      },
    },
  });
  ok({
    type: "graph.control.remove",
    compositionId: definition,
    name: "amount",
  });
  assert.deepEqual(group().op.controls, {});
});

test("a group input can be removed and renamed, renumbering the inputs after it on every group node", () => {
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  ok({ type: "graph.create", clipId: "c" });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: { id: "fx", op: { type: "effect", input: "clip", effect: blur } },
  });
  ok({ type: "graph.output", compositionId: "c-fx", nodeId: "fx" });
  ok({ type: "graph.group", compositionId: "c-fx", ids: ["fx"] });
  const group = () =>
    e.document.project.compositions
      .find((c) => c.id === "c-fx")
      .nodes.find((n) => n.op.type === "group");
  const definitionId = group().op.composition;
  const definition = () =>
    e.document.project.compositions.find((c) => c.id === definitionId);
  const ports = definition().inputs ?? [];
  ok({ type: "graph.port.add", compositionId: definitionId, name: "Matte" });
  ok({ type: "graph.port.add", compositionId: definitionId, name: "Key" });
  ok({
    type: "graph.node.add",
    compositionId: definitionId,
    node: {
      id: "key-in",
      op: { type: "group_input", index: ports.length + 1 },
    },
  });
  ok({
    type: "graph.port.remove",
    compositionId: definitionId,
    name: "Matte",
  });
  assert.deepEqual(definition().inputs, [...ports, "Key"]);
  assert.equal(group().op.inputs.length, ports.length + 1);
  assert.equal(
    definition().nodes.find((n) => n.id === "key-in").op.index,
    ports.length,
  );
  ok({
    type: "graph.port.rename",
    compositionId: definitionId,
    name: "Key",
    newName: "Holdout",
  });
  assert.deepEqual(definition().inputs, [...ports, "Holdout"]);
});

test("a group input a node reads is not removed, and renames keep names apart", () => {
  const e = createEditor({ document: document() });
  const run = (command) => e.dispatch(command);
  const ok = (command) => {
    const result = run(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  ok({ type: "graph.create", clipId: "c" });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: { id: "fx", op: { type: "effect", input: "clip", effect: blur } },
  });
  ok({ type: "graph.output", compositionId: "c-fx", nodeId: "fx" });
  ok({ type: "graph.group", compositionId: "c-fx", ids: ["fx"] });
  const definitionId = e.document.project.compositions
    .find((c) => c.id === "c-fx")
    .nodes.find((n) => n.op.type === "group").op.composition;
  const definition = () =>
    e.document.project.compositions.find((c) => c.id === definitionId);
  const ports = definition().inputs ?? [];
  ok({ type: "graph.port.add", compositionId: definitionId, name: "Matte" });
  ok({ type: "graph.port.add", compositionId: definitionId, name: "Key" });
  ok({
    type: "graph.node.add",
    compositionId: definitionId,
    node: { id: "matte-in", op: { type: "group_input", index: ports.length } },
  });
  const removed = run({
    type: "graph.port.remove",
    compositionId: definitionId,
    name: "Matte",
  });
  assert.equal(removed.ok, false);
  assert.equal(removed.error.code, "invalid_command");
  const clash = run({
    type: "graph.port.rename",
    compositionId: definitionId,
    name: "Key",
    newName: " Matte ",
  });
  assert.equal(clash.ok, false);
  assert.equal(clash.error.code, "invalid_command");
  const before = e.document;
  ok({
    type: "graph.port.rename",
    compositionId: definitionId,
    name: "Key",
    newName: "Key ",
  });
  assert.equal(e.document, before);
  assert.deepEqual(definition().inputs, [...ports, "Matte", "Key"]);
});

test("a group input or control edit leaves compositions without that group as they were, so a locked track elsewhere allows it", () => {
  // Only edited compositions are rebuilt, or a locked clip would look changed and refuse the edit.
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  ok({ type: "graph.create", clipId: "c" });
  ok({
    type: "composition.create",
    compositionId: "lib",
    sourceId: "lib-source",
    name: "Lib",
  });
  ok({
    type: "graph.node.add",
    compositionId: "lib",
    node: { id: "fx", op: { type: "effect", input: null, effect: blur } },
  });
  ok({ type: "graph.output", compositionId: "lib", nodeId: "fx" });
  ok({ type: "graph.group", compositionId: "lib", ids: ["fx"] });
  const definition = e.document.project.compositions
    .find((c) => c.id === "lib")
    .nodes.find((n) => n.op.type === "group").op.composition;
  ok({
    type: "graph.control.add",
    compositionId: definition,
    control: { name: "amount", node: "fx", param: "radius" },
  });
  ok({ type: "track.metadata", id: "t", patch: { locked: true } });
  const locked = e.document.project.compositions.find((c) => c.id === "c-fx");
  ok({ type: "graph.port.add", compositionId: definition, name: "Matte" });
  ok({
    type: "graph.control.remove",
    compositionId: definition,
    name: "amount",
  });
  assert.equal(
    e.document.project.compositions.find((c) => c.id === "c-fx"),
    locked,
  );
});

test("a standalone composition is a Library item clips place like media", () => {
  const e = createEditor({ document: document() });
  const result = e.dispatch({
    type: "composition.create",
    compositionId: "title",
    sourceId: "title-source",
    name: "Title card",
  });
  assert.equal(result.ok, true, result.error?.message);
  assert.deepEqual(e.document.assets["title-source"], {
    id: "title-source",
    kind: "composition",
    name: "Title card",
    contentRevision: 0,
  });
  assert.deepEqual(
    e.document.project.sources.find((s) => s.id === "title-source"),
    { id: "title-source", kind: "composition", composition: "title" },
  );
  const placed = e.dispatch({
    type: "clip.insert",
    trackId: "t",
    clip: {
      id: "card",
      source_id: "title-source",
      timeline_range: { start: 120000, end: 240000 },
      source_range: { start: 0, end: 120000 },
    },
  });
  assert.equal(placed.ok, true, placed.error?.message);
  assert.equal(e.dispatch({ type: "clip.delete", id: "card" }).ok, true);
  assert.ok(e.document.project.compositions.some((c) => c.id === "title"));
});

test("a group saved as a macro applies to another clip in one undoable edit", async () => {
  const { graphPreset, presetShortfall, applyGraphPreset } =
    await import("../dist/index.js");
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  ok({
    type: "clip.insert",
    trackId: "t",
    clip: {
      id: "d",
      source_id: "s",
      timeline_range: { start: 120000, end: 240000 },
      source_range: { start: 0, end: 120000 },
    },
  });
  ok({ type: "graph.create", clipId: "c" });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: { id: "fx", op: { type: "effect", input: "clip", effect: blur } },
  });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: { id: "still", op: { type: "media", source_id: "i" } },
  });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: {
      id: "mix",
      op: { type: "merge", layers: [{ input: "fx" }, { input: "still" }] },
    },
  });
  ok({ type: "graph.output", compositionId: "c-fx", nodeId: "mix" });
  ok({
    type: "graph.group",
    compositionId: "c-fx",
    ids: ["fx", "still", "mix"],
    definitionId: "soft",
    name: "Soft overlay",
  });
  const preset = graphPreset(e.document.project, "soft", "Soft overlay");
  assert.deepEqual(
    preset.compositions.map((c) => c.id),
    ["soft"],
  );
  assert.deepEqual(
    preset.requires.sources.map((s) => s.id),
    ["i"],
  );
  assert.deepEqual(preset.requires.effects, [blur]);
  const runs = () => true;
  assert.deepEqual(presetShortfall(e.document, preset, runs), {
    sources: [],
    resources: [],
    effects: [],
    data: [],
  });
  assert.deepEqual(presetShortfall(e.document, preset, () => false).effects, [
    "alpha2.effect.gaussian-blur@1",
  ]);
  const bare = createEditor({
    document: createDocument({
      ...document().project,
      sources: [{ id: "s", kind: "video", locator: "test://s" }],
    }),
  });
  assert.deepEqual(presetShortfall(bare.document, preset, runs).sources, ["i"]);

  const before = e.document;
  const command = applyGraphPreset(e.document, preset, "d", {
    groupId: "overlay",
  });
  ok(command);
  const d = e.query().clips.get("d").clip;
  const composition = e.document.project.compositions.find(
    (c) => c.id === d.composition.id,
  );
  const group = composition.nodes.find((n) => n.id === "overlay");
  assert.equal(composition.output, "overlay");
  assert.deepEqual(group.op.inputs, ["clip"]);
  assert.notEqual(group.op.composition, "soft", "a copy under a free id");
  assert.ok(
    e.document.project.compositions.some((c) => c.id === group.op.composition),
  );
  e.undo();
  assert.equal(e.document, before);
});

test("graphIssues finds what the engine's planner refuses, for all four reasons", () => {
  // The same corpus drives alpha2-eval's planner test.
  const corpus = JSON.parse(
    readFileSync(
      new URL(
        "../../../../tests/cases/composition-issues-corpus.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  const kinds = new Set();
  for (const c of corpus.cases) {
    const composition = c.compositions.find((x) => x.id === c.composition);
    const issues = graphIssues(composition, c.use, {
      compositions: c.compositions,
      sources: c.sources,
    });
    assert.deepEqual(issues, c.issues, c.name);
    for (const issue of issues) kinds.add(issue.kind);
  }
  assert.deepEqual([...kinds].sort(), [
    "clip_without_clip",
    "missing_input",
    "no_output",
    "unbound_group_input",
  ]);
});

test("a group's definition opened on its own reads its group node's inputs", () => {
  const definition = {
    id: "soften",
    inputs: ["Image"],
    nodes: [
      { id: "in", op: { type: "group_input", index: 0 } },
      { id: "clip", op: { type: "clip" } },
      {
        id: "mix",
        op: { type: "merge", layers: [{ input: "in" }, { input: "clip" }] },
      },
    ],
    output: "mix",
  };
  assert.deepEqual(graphIssues(definition, "group"), []);
  assert.deepEqual(graphIssues(definition, "clip"), [
    { kind: "unbound_group_input", node: "in" },
  ]);
  assert.deepEqual(graphIssues(definition, "source"), [
    { kind: "clip_without_clip", node: "clip" },
    { kind: "unbound_group_input", node: "in" },
  ]);
});

const drawing = (compositions) => {
  const base = document();
  const project = structuredClone(base.project);
  project.sources.push({
    id: "gen",
    kind: "generated",
    generator: {
      type: "fill",
      paint: {
        type: "solid",
        color: { red: 1, green: 0, blue: 0, alpha: 1 },
      },
    },
  });
  project.compositions = compositions;
  project.timeline.tracks[0].clips[0].composition = { id: "main" };
  return createDocument(project);
};
const nodesOf = (doc, id) =>
  Object.fromEntries(
    doc.project.compositions
      .find((c) => c.id === id)
      .nodes.map((n) => [n.id, n.op]),
  );

test("a group made inside a definition leaves its group inputs where they are, and draws the same", () => {
  const e = createEditor({
    document: drawing([
      {
        id: "main",
        nodes: [
          { id: "clip", op: { type: "clip" } },
          { id: "gen", op: { type: "media", source_id: "gen" } },
          {
            id: "g",
            op: { type: "group", composition: "D", inputs: ["clip", "gen"] },
          },
        ],
        output: "g",
      },
      {
        id: "D",
        inputs: ["A", "B"],
        nodes: [
          { id: "in1", op: { type: "group_input", index: 0 } },
          { id: "in2", op: { type: "group_input", index: 1 } },
          { id: "fxA", op: { type: "effect", input: "in1", effect: blur } },
          {
            id: "mix",
            op: { type: "merge", layers: [{ input: "fxA" }, { input: "in2" }] },
          },
        ],
        output: "mix",
      },
    ]),
  });
  const result = e.dispatch({
    type: "graph.group",
    compositionId: "D",
    ids: ["in1", "fxA", "mix"],
    groupId: "inner",
    definitionId: "D2",
  });
  assert.equal(result.ok, true, result.error?.message);
  const outer = nodesOf(e.document, "D");
  assert.deepEqual(Object.keys(outer).sort(), ["in1", "in2", "inner"]);
  assert.deepEqual(outer.inner.inputs, ["in1", "in2"]);
  const inner = nodesOf(e.document, "D2");
  assert.deepEqual(inner["input-1"], { type: "group_input", index: 0 });
  assert.deepEqual(inner["input-2"], { type: "group_input", index: 1 });
  assert.equal(inner.fxA.input, "input-1");
  assert.deepEqual(
    inner.mix.layers.map((l) => l.input),
    ["fxA", "input-2"],
  );
  assert.equal(inner.in1, undefined);
  e.undo();
  const one = e.dispatch({
    type: "graph.group",
    compositionId: "D",
    ids: ["in1", "fxA"],
  });
  assert.equal(one.ok, true, one.error?.message);
  e.undo();
  const alone = e.canExecute({
    type: "graph.group",
    compositionId: "D",
    ids: ["in1", "in2"],
  });
  assert.equal(alone.ok, false);
  assert.match(alone.error.message, /group input stays where it is/);
});

test("a bypassed group is refused ungrouping, since its nodes would draw", () => {
  const e = createEditor({
    document: drawing([
      {
        id: "main",
        nodes: [
          { id: "clip", op: { type: "clip" } },
          {
            id: "g",
            bypass: true,
            op: { type: "group", composition: "look", inputs: ["clip"] },
          },
        ],
        output: "g",
      },
      {
        id: "look",
        inputs: ["In"],
        nodes: [
          { id: "in", op: { type: "group_input", index: 0 } },
          { id: "fx", op: { type: "effect", input: "in", effect: blur } },
        ],
        output: "fx",
      },
    ]),
  });
  const refused = e.dispatch({
    type: "graph.ungroup",
    compositionId: "main",
    nodeId: "g",
  });
  assert.equal(refused.ok, false);
  assert.equal(refused.error.code, "invalid_command");
  assert.match(refused.error.message, /Turn group g on/);
  const on = e.dispatch({
    type: "graph.node.update",
    compositionId: "main",
    node: {
      id: "g",
      op: { type: "group", composition: "look", inputs: ["clip"] },
    },
  });
  assert.equal(on.ok, true, on.error?.message);
  const ungrouped = e.dispatch({
    type: "graph.ungroup",
    compositionId: "main",
    nodeId: "g",
  });
  assert.equal(ungrouped.ok, true, ungrouped.error?.message);
});

test("removing a node a control exposes removes the control and its values; grouping it says which", () => {
  const softness = { mode: "constant", value: { type: "float", value: 0.4 } };
  const e = createEditor({
    document: drawing([
      {
        id: "main",
        nodes: [
          { id: "clip", op: { type: "clip" } },
          {
            id: "g",
            op: {
              type: "group",
              composition: "look",
              inputs: ["clip"],
              controls: { softness, sharpness: softness },
            },
          },
        ],
        output: "g",
      },
      {
        id: "look",
        inputs: ["In"],
        controls: [
          { name: "softness", node: "soft", param: "radius" },
          { name: "sharpness", node: "sharp", param: "radius" },
        ],
        nodes: [
          { id: "in", op: { type: "group_input", index: 0 } },
          { id: "soft", op: { type: "effect", input: "in", effect: blur } },
          { id: "sharp", op: { type: "effect", input: "soft", effect: blur } },
        ],
        output: "sharp",
      },
    ]),
  });
  const grouped = e.canExecute({
    type: "graph.group",
    compositionId: "look",
    ids: ["soft"],
  });
  assert.equal(grouped.ok, false);
  assert.match(grouped.error.message, /control softness/);
  const removed = e.dispatch({
    type: "graph.node.remove",
    compositionId: "look",
    ids: ["soft"],
  });
  assert.equal(removed.ok, true, removed.error?.message);
  const look = e.document.project.compositions.find((c) => c.id === "look");
  assert.deepEqual(
    look.controls.map((c) => c.name),
    ["sharpness"],
  );
  assert.deepEqual(Object.keys(nodesOf(e.document, "main").g.controls), [
    "sharpness",
  ]);
});

test("a preset's composition sources get ids apart from the project's and from each other", async () => {
  const { applyGraphPreset } = await import("../dist/index.js");
  const fill = (id) => ({
    id,
    nodes: [{ id: "bg", op: { type: "media", source_id: "gen" } }],
    output: "bg",
  });
  const card = (id, composition) => ({ id, kind: "composition", composition });
  const base = drawing([
    {
      id: "main",
      nodes: [{ id: "clip", op: { type: "clip" } }],
      output: "clip",
    },
    fill("cardc"),
  ]);
  const project = structuredClone(base.project);
  project.sources.push(card("card", "cardc"));
  const e = createEditor({ document: createDocument(project) });
  const preset = {
    format: "alpha2-graph-preset",
    version: 2,
    name: "Cards",
    compositions: [
      {
        id: "root",
        inputs: ["In"],
        nodes: [
          { id: "in", op: { type: "group_input", index: 0 } },
          { id: "m1", op: { type: "media", source_id: "card" } },
          { id: "m2", op: { type: "media", source_id: "card~2" } },
          {
            id: "mix",
            op: {
              type: "merge",
              layers: [{ input: "in" }, { input: "m1" }, { input: "m2" }],
            },
          },
        ],
        output: "mix",
      },
      fill("red"),
      fill("blue"),
    ],
    requires: {
      sources: [card("card", "red"), card("card~2", "blue")],
      resources: [],
      effects: [],
      data: [],
    },
  };
  const result = e.dispatch(
    applyGraphPreset(e.document, preset, "c", { groupId: "cards" }),
  );
  assert.equal(result.ok, true, result.error?.message);
  const sources = Object.fromEntries(
    e.document.project.sources.map((s) => [s.id, s.composition]),
  );
  assert.equal(sources.card, "cardc");
  const root = e.document.project.compositions.find((c) =>
    c.nodes.some((n) => n.id === "m1"),
  );
  const read = Object.fromEntries(
    root.nodes
      .filter((n) => n.op.type === "media")
      .map((n) => [n.id, n.op.source_id]),
  );
  assert.notEqual(read.m1, read.m2);
  assert.notEqual(read.m1, "card");
  assert.notEqual(sources[read.m1], sources[read.m2]);
  assert.ok(sources[read.m1].startsWith("red"));
  assert.ok(sources[read.m2].startsWith("blue"));
});

const glow = { id: "test.add-glow", version: 1 };

test("an effect's named inputs are graph inputs: listed in name order, connected, kept or removed", async () => {
  const { inputKeys, inputOf, withInput, withoutEffectInput, acceptsInput } =
    await import("../dist/index.js");
  const op = {
    type: "effect",
    input: "clip",
    inputs: { map: "noise", glow: null },
    effect: glow,
  };
  assert.deepEqual(inputKeys(op), ["input", "inputs.glow", "inputs.map"]);
  assert.equal(inputOf(op, "inputs.map"), "noise");
  assert.equal(inputOf(op, "inputs.glow"), undefined);
  assert.equal(inputOf(op, "inputs.mask"), undefined);
  const masked = withInput(op, "inputs.mask", "clip");
  assert.deepEqual(masked.inputs, { map: "noise", glow: null, mask: "clip" });
  assert.deepEqual(withInput(op, "inputs.map", null).inputs, {
    map: null,
    glow: null,
  });
  assert.equal(acceptsInput(op, "inputs.2map"), false);
  assert.throws(() => withInput(op, "inputs.a-b", "clip"), /no input/);
  assert.throws(
    () =>
      withInput(
        { type: "transform", input: "clip", transform: {} },
        "inputs.map",
        "clip",
      ),
    /no input/,
  );
  const plain = withoutEffectInput(withoutEffectInput(op, "glow"), "map");
  assert.deepEqual(plain, { type: "effect", input: "clip", effect: glow });
  assert.equal(withoutEffectInput(op, "absent"), op);
});

test("graph commands connect, disconnect, remove, group, and ungroup through named inputs", () => {
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  ok({ type: "graph.create", clipId: "c" });
  const id = "c-fx";
  ok({
    type: "graph.node.add",
    compositionId: id,
    node: { id: "still", op: { type: "media", source_id: "i" } },
  });
  ok({
    type: "graph.node.add",
    compositionId: id,
    node: { id: "soft", op: { type: "effect", input: "still", effect: blur } },
  });
  ok({
    type: "graph.node.add",
    compositionId: id,
    node: { id: "fx", op: { type: "effect", input: "clip", effect: glow } },
  });
  ok({
    type: "graph.connect",
    compositionId: id,
    from: "soft",
    to: "fx",
    input: "inputs.glow",
  });
  ok({ type: "graph.output", compositionId: id, nodeId: "fx" });
  assert.deepEqual(nodes(e).fx.op.inputs, { glow: "soft" });
  const project = () => e.document.project;
  const composition = () => project().compositions.find((c) => c.id === id);
  assert.deepEqual(graphIssues(composition(), "clip", project()), []);
  assert.equal(
    effectStack(project(), e.query().clips.get("c").clip),
    undefined,
  );
  const refused = e.dispatch({
    type: "graph.connect",
    compositionId: id,
    from: "soft",
    to: "fx",
    input: "inputs.not-a-name",
  });
  assert.equal(refused.ok, false);

  ok({
    type: "graph.group",
    compositionId: id,
    ids: ["still", "soft"],
    groupId: "glow-source",
    definitionId: "glow-source-def",
  });
  assert.deepEqual(nodes(e).fx.op.inputs, { glow: "glow-source" });
  ok({ type: "graph.ungroup", compositionId: id, nodeId: "glow-source" });
  assert.deepEqual(nodes(e).fx.op.inputs, { glow: "glow-source-soft" });
  assert.deepEqual(graphIssues(composition(), "clip", project()), []);

  ok({
    type: "graph.group",
    compositionId: id,
    ids: ["fx"],
    groupId: "look",
    definitionId: "look-def",
  });
  assert.deepEqual(nodes(e).look.op.inputs, ["clip", "glow-source-soft"]);
  const definition = project().compositions.find((c) => c.id === "look-def");
  const inner = Object.fromEntries(definition.nodes.map((n) => [n.id, n]));
  assert.equal(inner.fx.op.input, "input-1");
  assert.deepEqual(inner.fx.op.inputs, { glow: "input-2" });
  ok({ type: "graph.ungroup", compositionId: id, nodeId: "look" });
  assert.deepEqual(nodes(e)["look-fx"].op.inputs, { glow: "glow-source-soft" });

  ok({
    type: "graph.node.remove",
    compositionId: id,
    ids: ["glow-source-soft"],
  });
  assert.deepEqual(nodes(e)["look-fx"].op.inputs, { glow: null });
  assert.deepEqual(graphIssues(composition(), "clip", project()), [
    { kind: "missing_input", node: "look-fx", input: "inputs.glow" },
  ]);
  ok({
    type: "graph.disconnect",
    compositionId: id,
    to: "look-fx",
    input: "inputs.glow",
  });
  assert.deepEqual(nodes(e)["look-fx"].op.inputs, { glow: null });
});

test("an effect chain whose effect reads a named input is no stack, even of the clip", () => {
  const e = createEditor({ document: document() });
  e.dispatch({ type: "graph.create", clipId: "c" });
  const result = e.dispatch({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: {
      id: "fx",
      op: {
        type: "effect",
        input: "clip",
        inputs: { glow: "clip" },
        effect: glow,
      },
    },
  });
  assert.equal(result.ok, true, result.error?.message);
  e.dispatch({ type: "graph.output", compositionId: "c-fx", nodeId: "fx" });
  const clip = e.query().clips.get("c").clip;
  assert.equal(effectStack(e.document.project, clip), undefined);
});

test("multi-pass groups save as presets with the images and effects their passes read", async () => {
  const { graphPreset, presetShortfall, applyGraphPreset } =
    await import("../dist/index.js");
  const { validateProject } = await import("alpha2/project");
  const constant = (value) => ({
    mode: "constant",
    value: { type: "float", value },
  });
  const bright = { id: "test.bright-pass", version: 1 };
  const displace = { id: "test.displace", version: 1 };
  const base = document().project;
  const project = {
    ...base,
    compositions: [
      {
        id: "bloom",
        inputs: ["Source"],
        controls: [
          { name: "threshold", node: "bright", param: "threshold" },
          { name: "radius", node: "blur", param: "radius" },
          { name: "intensity", node: "combine", param: "intensity" },
        ],
        nodes: [
          { id: "source", op: { type: "group_input", index: 0 } },
          {
            id: "bright",
            op: { type: "effect", input: "source", effect: bright },
          },
          { id: "blur", op: { type: "effect", input: "bright", effect: blur } },
          {
            id: "combine",
            op: {
              type: "effect",
              input: "source",
              inputs: { glow: "blur" },
              effect: glow,
            },
          },
        ],
        output: "combine",
      },
      {
        id: "warp",
        inputs: ["Source"],
        nodes: [
          { id: "source", op: { type: "group_input", index: 0 } },
          { id: "noise", op: { type: "media", source_id: "i" } },
          {
            id: "bloomed",
            op: {
              type: "group",
              composition: "bloom",
              inputs: ["source"],
              controls: { intensity: constant(2) },
            },
          },
          {
            id: "warped",
            op: {
              type: "effect",
              input: "bloomed",
              inputs: { map: "noise" },
              effect: displace,
            },
          },
        ],
        output: "warped",
      },
    ],
  };
  assert.deepEqual(validateProject(project), []);
  const preset = graphPreset(project, "warp", "Bloom and warp");
  assert.deepEqual(
    preset.compositions.map((c) => c.id),
    ["warp", "bloom"],
  );
  assert.deepEqual(
    preset.requires.sources.map((s) => s.id),
    ["i"],
  );
  assert.deepEqual(
    preset.requires.effects
      .map((effect) => `${effect.id}@${effect.version}`)
      .sort(),
    [
      "alpha2.effect.gaussian-blur@1",
      "test.add-glow@1",
      "test.bright-pass@1",
      "test.displace@1",
    ],
  );
  const bare = createDocument({ ...base, sources: [base.sources[0]] });
  assert.deepEqual(presetShortfall(bare, preset, () => true).sources, ["i"]);
  const e = createEditor({ document: createDocument(base) });
  assert.deepEqual(
    presetShortfall(e.document, preset, () => true),
    {
      sources: [],
      resources: [],
      effects: [],
      data: [],
    },
  );
  const command = applyGraphPreset(e.document, preset, "c", {
    groupId: "look",
  });
  const result = e.dispatch(command);
  assert.equal(result.ok, true, result.error?.message);
  const applied = e.document.project;
  assert.deepEqual(validateProject(applied), []);
  const own = applied.compositions.find(
    (c) => c.id === e.query().clips.get("c").clip.composition.id,
  );
  assert.deepEqual(graphIssues(own, "clip", applied), []);
});

test("a time offset node reads one input, drawn again where the node shifts it", async () => {
  const { inputKeys, neededInputs, inputOf, withInput, compositionReads } =
    await import("../dist/index.js");
  const op = { type: "time_offset", input: "clip", offset: -8000 };
  assert.deepEqual(inputKeys(op), ["input"]);
  assert.deepEqual(neededInputs({ id: "earlier", bypass: true, op }), [
    "input",
  ]);
  assert.equal(inputOf(op, "input"), "clip");
  assert.deepEqual(withInput(op, "input", null), { ...op, input: null });
  const look = {
    id: "look",
    nodes: [
      { id: "clip", op: { type: "clip" } },
      { id: "earlier", op },
    ],
    output: "earlier",
  };
  assert.equal(compositionReads([look]).drawsClip("look"), true);

  const e = createEditor({ document: document() });
  e.dispatch({ type: "graph.create", clipId: "c" });
  const added = e.dispatch({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: { id: "earlier", op: { type: "time_offset", offset: -8000 } },
  });
  assert.equal(added.ok, true);
  for (const command of [
    {
      type: "graph.connect",
      compositionId: "c-fx",
      from: "clip",
      to: "earlier",
      input: "input",
    },
    { type: "graph.output", compositionId: "c-fx", nodeId: "earlier" },
  ])
    assert.equal(e.dispatch(command).ok, true);
  assert.deepEqual(nodes(e).earlier.op, op);
  assert.deepEqual(
    graphIssues(e.document.project.compositions[0], "clip", e.document.project),
    [],
  );
  const grouped = e.dispatch({
    type: "graph.group",
    compositionId: "c-fx",
    ids: ["earlier"],
  });
  assert.equal(grouped.ok, false);
  assert.match(grouped.error.message, /shifts a group input/);
});

test("a draft whose time offsets double what they draw is walked within what a project draws", () => {
  const nodes = [{ id: "both0", op: { type: "clip" } }];
  for (let level = 1; level <= 60; level += 1) {
    const below = `both${level - 1}`;
    nodes.push(
      {
        id: `left${level}`,
        op: { type: "time_offset", input: below, offset: 4000 },
      },
      {
        id: `right${level}`,
        op: { type: "time_offset", input: below, offset: -4000 },
      },
      {
        id: `both${level}`,
        op: {
          type: "merge",
          layers: [{ input: `left${level}` }, { input: `right${level}` }],
        },
      },
    );
  }
  assert.deepEqual(
    graphIssues({ id: "ladder", nodes, output: "both60" }, "clip"),
    [],
  );
});

const layoutGenerator = (...names) => ({
  type: "layout",
  root: {
    children: names.map((input) => ({ image: { input } })),
  },
});

test("a generator node's named inputs follow model rules for keys, reads, and bypass", async () => {
  const {
    inputKeys,
    inputOf,
    acceptsInput,
    withInput,
    withoutEffectInput,
    neededInputs,
    compositionReads,
    shownSources,
  } = await import("../dist/index.js");
  const op = {
    type: "generator",
    generator: {
      type: "layout",
      root: {
        children: [
          { image: { input: "photo" } },
          { children: [{ image: { input: "badge" } }] },
        ],
      },
    },
    inputs: { spare: "unused", photo: "clip", badge: null },
  };
  assert.deepEqual(inputKeys(op), [
    "inputs.badge",
    "inputs.photo",
    "inputs.spare",
  ]);
  assert.equal(inputOf(op, "inputs.photo"), "clip");
  assert.equal(inputOf(op, "inputs.badge"), undefined);
  assert.equal(inputOf(op, "inputs.missing"), undefined);
  assert.equal(inputOf(op, "input"), undefined);
  assert.equal(acceptsInput(op, "inputs.photo"), true);
  assert.equal(acceptsInput(op, "inputs._extra"), true);
  assert.equal(acceptsInput(op, "inputs.2bad"), false);
  assert.equal(acceptsInput(op, "input"), false);
  assert.deepEqual(withInput(op, "inputs.badge", "still").inputs, {
    spare: "unused",
    photo: "clip",
    badge: "still",
  });
  assert.deepEqual(withInput(op, "inputs.photo", null).inputs, {
    spare: "unused",
    photo: null,
    badge: null,
  });
  assert.throws(() => withInput(op, "input", "clip"), /no input/);
  assert.throws(() => withInput(op, "inputs.a-b", "clip"), /no input/);
  const dropped = withoutEffectInput(
    withoutEffectInput(withoutEffectInput(op, "spare"), "photo"),
    "badge",
  );
  assert.equal("inputs" in dropped, false);
  assert.equal(withoutEffectInput(op, "absent"), op);

  assert.deepEqual(neededInputs({ id: "card", op }), [
    "inputs.badge",
    "inputs.photo",
  ]);
  assert.deepEqual(neededInputs({ id: "card", bypass: true, op }), []);
  assert.deepEqual(
    neededInputs({
      id: "solid",
      op: {
        type: "generator",
        generator: {
          type: "fill",
          paint: {
            type: "solid",
            color: { red: 1, green: 1, blue: 1, alpha: 1 },
          },
        },
        inputs: { spare: "clip" },
      },
    }),
    [],
  );

  const compositions = [
    {
      id: "shown-clip",
      nodes: [
        { id: "clip", op: { type: "clip" } },
        {
          id: "card",
          op: {
            type: "generator",
            generator: layoutGenerator("photo"),
            inputs: { photo: "clip" },
          },
        },
      ],
      output: "card",
    },
    {
      id: "unused-clip",
      nodes: [
        { id: "clip", op: { type: "clip" } },
        {
          id: "card",
          op: {
            type: "generator",
            generator: layoutGenerator("photo"),
            inputs: { photo: null, spare: "clip" },
          },
        },
      ],
      output: "card",
    },
    {
      id: "group-def",
      inputs: ["Shown", "Unused"],
      nodes: [
        { id: "in0", op: { type: "group_input", index: 0 } },
        { id: "in1", op: { type: "group_input", index: 1 } },
        {
          id: "card",
          op: {
            type: "generator",
            generator: layoutGenerator("photo"),
            inputs: { photo: "in0", spare: "in1" },
          },
        },
      ],
      output: "card",
    },
  ];
  const reads = compositionReads(compositions);
  assert.equal(reads.drawsClip("shown-clip"), true);
  assert.equal(reads.drawsClip("unused-clip"), false);
  assert.equal(reads.readsPort("group-def", 0), true);
  assert.equal(reads.readsPort("group-def", 1), false);

  const project = {
    ...document().project,
    sources: [
      ...document().project.sources,
      { id: "unused-img", kind: "image", locator: "test://unused.png" },
    ],
    compositions: [
      {
        id: "card-comp",
        nodes: [
          { id: "shown-media", op: { type: "media", source_id: "i" } },
          { id: "spare-media", op: { type: "media", source_id: "unused-img" } },
          {
            id: "card",
            op: {
              type: "generator",
              generator: layoutGenerator("photo"),
              inputs: { photo: "shown-media", spare: "spare-media" },
            },
          },
        ],
        output: "card",
      },
    ],
    timeline: {
      tracks: [
        {
          ...document().project.timeline.tracks[0],
          clips: [
            {
              ...document().project.timeline.tracks[0].clips[0],
              composition: { id: "card-comp" },
            },
          ],
        },
      ],
    },
  };
  assert.deepEqual([...shownSources(project)].sort(), ["i", "s"]);
});

test("graph commands connect, disconnect, remove, group, and ungroup through generator inputs", () => {
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  ok({ type: "graph.create", clipId: "c" });
  const id = "c-fx";
  ok({
    type: "graph.node.add",
    compositionId: id,
    node: { id: "still", op: { type: "media", source_id: "i" } },
  });
  ok({
    type: "graph.node.add",
    compositionId: id,
    node: { id: "soft", op: { type: "effect", input: "still", effect: blur } },
  });
  ok({
    type: "graph.node.add",
    compositionId: id,
    node: {
      id: "card",
      op: {
        type: "generator",
        generator: layoutGenerator("photo"),
        inputs: { photo: null, spare: null },
      },
    },
  });
  ok({ type: "graph.output", compositionId: id, nodeId: "card" });
  const project = () => e.document.project;
  const composition = () => project().compositions.find((c) => c.id === id);
  assert.deepEqual(graphIssues(composition(), "clip", project()), [
    { kind: "missing_input", node: "card", input: "inputs.photo" },
  ]);

  ok({
    type: "graph.connect",
    compositionId: id,
    from: "soft",
    to: "card",
    input: "inputs.photo",
  });
  assert.deepEqual(nodes(e).card.op.inputs, { photo: "soft", spare: null });
  assert.deepEqual(graphIssues(composition(), "clip", project()), []);
  assert.equal(
    e.dispatch({
      type: "graph.connect",
      compositionId: id,
      from: "soft",
      to: "card",
      input: "input",
    }).ok,
    false,
  );
  assert.equal(
    e.dispatch({
      type: "graph.connect",
      compositionId: id,
      from: "soft",
      to: "card",
      input: "inputs.not-a-name",
    }).ok,
    false,
  );

  ok({
    type: "graph.group",
    compositionId: id,
    ids: ["still", "soft"],
    groupId: "photo-source",
    definitionId: "photo-source-def",
  });
  assert.deepEqual(nodes(e).card.op.inputs, {
    photo: "photo-source",
    spare: null,
  });
  ok({ type: "graph.ungroup", compositionId: id, nodeId: "photo-source" });
  assert.deepEqual(nodes(e).card.op.inputs, {
    photo: "photo-source-soft",
    spare: null,
  });
  assert.deepEqual(graphIssues(composition(), "clip", project()), []);

  ok({
    type: "graph.group",
    compositionId: id,
    ids: ["card"],
    groupId: "framed",
    definitionId: "framed-def",
  });
  assert.deepEqual(nodes(e).framed.op.inputs, ["photo-source-soft"]);
  const definition = project().compositions.find((c) => c.id === "framed-def");
  const inner = Object.fromEntries(definition.nodes.map((n) => [n.id, n]));
  assert.deepEqual(inner.card.op.inputs, { photo: "input-1", spare: null });
  ok({ type: "graph.ungroup", compositionId: id, nodeId: "framed" });
  assert.deepEqual(nodes(e)["framed-card"].op.inputs, {
    photo: "photo-source-soft",
    spare: null,
  });

  ok({
    type: "graph.node.remove",
    compositionId: id,
    ids: ["photo-source-soft"],
  });
  assert.deepEqual(nodes(e)["framed-card"].op.inputs, {
    photo: null,
    spare: null,
  });
  assert.deepEqual(graphIssues(composition(), "clip", project()), [
    { kind: "missing_input", node: "framed-card", input: "inputs.photo" },
  ]);

  ok({
    type: "graph.connect",
    compositionId: id,
    from: "clip",
    to: "framed-card",
    input: "inputs.photo",
  });
  assert.deepEqual(nodes(e)["framed-card"].op.inputs, {
    photo: "clip",
    spare: null,
  });
  ok({
    type: "graph.disconnect",
    compositionId: id,
    to: "framed-card",
    input: "inputs.photo",
  });
  assert.deepEqual(nodes(e)["framed-card"].op.inputs, {
    photo: null,
    spare: null,
  });
});

test("a preset applied to one clip of a shared composition leaves the other clip as it was", async () => {
  const { applyGraphPreset } = await import("../dist/index.js");
  const base = drawing([
    {
      id: "main",
      nodes: [
        { id: "clip", op: { type: "clip" } },
        { id: "soft", op: { type: "effect", input: "clip", effect: blur } },
      ],
      output: "soft",
    },
  ]);
  const project = structuredClone(base.project);
  const [a] = project.timeline.tracks[0].clips;
  a.id = "a";
  project.timeline.tracks[0].clips.push({
    ...structuredClone(a),
    id: "b",
    timeline_range: { start: 120000, end: 240000 },
  });
  const e = createEditor({ document: createDocument(project) });
  const shared = structuredClone(
    e.document.project.compositions.find((c) => c.id === "main"),
  );
  const preset = {
    format: "alpha2-graph-preset",
    version: 2,
    name: "Look",
    compositions: [
      {
        id: "root",
        inputs: ["In"],
        nodes: [
          { id: "in", op: { type: "group_input", index: 0 } },
          { id: "blur", op: { type: "effect", input: "in", effect: blur } },
        ],
        output: "blur",
      },
    ],
    requires: { sources: [], resources: [], effects: [blur], data: [] },
  };
  const result = e.dispatch(
    applyGraphPreset(e.document, preset, "b", { groupId: "look" }),
  );
  assert.equal(result.ok, true, result.error?.message);
  const clips = e.query().clips;
  const compositionOf = (id) =>
    e.document.project.compositions.find(
      (c) => c.id === clips.get(id).clip.composition.id,
    );
  assert.equal(clips.get("a").clip.composition.id, "main");
  assert.deepEqual(compositionOf("a"), shared);
  assert.notEqual(clips.get("b").clip.composition.id, "main");
  assert.equal(compositionOf("b").output, "look");
});

const lookPreset = {
  format: "alpha2-graph-preset",
  version: 2,
  name: "Look",
  compositions: [
    {
      id: "root",
      inputs: ["In"],
      nodes: [
        { id: "in", op: { type: "group_input", index: 0 } },
        { id: "blur", op: { type: "effect", input: "in", effect: blur } },
      ],
      output: "blur",
    },
  ],
  requires: { sources: [], resources: [], effects: [blur], data: [] },
};

const mainComposition = {
  id: "main",
  nodes: [
    { id: "clip", op: { type: "clip" } },
    { id: "soft", op: { type: "effect", input: "clip", effect: blur } },
  ],
  output: "soft",
};

function sharedAcrossTracks(locked) {
  const project = structuredClone(drawing([mainComposition]).project);
  const [a] = project.timeline.tracks[0].clips;
  a.id = "a";
  project.timeline.tracks.push({
    id: "t2",
    name: "Video 2",
    kind: "video",
    clips: [{ ...structuredClone(a), id: "b" }],
  });
  const e = createEditor({ document: createDocument(project) });
  if (locked)
    assert.ok(
      e.dispatch({ type: "track.metadata", id: "t", patch: { locked: true } })
        .ok,
    );
  return e;
}

test("a preset on a clip that owns its composition detaches nothing and edits it", async () => {
  const { applyGraphPreset } = await import("../dist/index.js");
  const e = createEditor({ document: drawing([mainComposition]) });
  const command = applyGraphPreset(e.document, lookPreset, "c", {
    groupId: "look",
  });
  assert.deepEqual(command.commands[0], {
    type: "clip.detachComposition",
    id: "c",
  });
  const result = e.dispatch(command);
  assert.equal(result.ok, true, result.error?.message);
  const clip = e.query().clips.get("c").clip;
  assert.equal(clip.composition.id, "main");
  assert.equal(
    e.document.project.compositions.find((c) => c.id === "main").output,
    "look",
  );
});

test("a preset on a clip sharing a composition with a locked track changes that clip only", async () => {
  const { applyGraphPreset } = await import("../dist/index.js");
  const e = sharedAcrossTracks(true);
  const shared = structuredClone(
    e.document.project.compositions.find((c) => c.id === "main"),
  );
  const result = e.dispatch(
    applyGraphPreset(e.document, lookPreset, "b", { groupId: "look" }),
  );
  assert.equal(result.ok, true, result.error?.message);
  const clips = e.query().clips;
  assert.equal(clips.get("a").clip.composition.id, "main");
  assert.deepEqual(
    e.document.project.compositions.find((c) => c.id === "main"),
    shared,
  );
  assert.notEqual(clips.get("b").clip.composition.id, "main");
});

test("a preset on a locked track's shared clip fails as locked", async () => {
  const { applyGraphPreset } = await import("../dist/index.js");
  const e = sharedAcrossTracks(true);
  const command = applyGraphPreset(e.document, lookPreset, "a", {
    groupId: "look",
  });
  assert.equal(command.type, "transaction");
  assert.deepEqual(command.commands[0], {
    type: "clip.detachComposition",
    id: "a",
  });
  const result = e.dispatch(command);
  assert.equal(result.ok, false);
  assert.equal(result.error.code, "locked");
});

function projectReadingEveryKind() {
  const base = structuredClone(document().project);
  const constant = (value) => ({ mode: "constant", value });
  base.effect_resources = [
    { id: "lut-chain", kind: "lut3d", locator: "test://chain.cube" },
    { id: "lut-paint", kind: "lut3d", locator: "test://paint.cube" },
  ];
  base.data = [
    {
      id: "loud",
      kind: "scalars",
      anchor: { type: "source", source_id: "s" },
      interpolation: "linear",
      channels: ["rms"],
      times: [0, 60000, 120000],
      values: [0, 4, 8],
    },
  ];
  base.compositions = [
    {
      id: "look",
      nodes: [
        { id: "take", op: { type: "media", source_id: "s", start: 0 } },
        {
          id: "graded",
          op: {
            type: "effect",
            input: "take",
            effect: {
              id: "alpha2.effect.lut-3d",
              version: 1,
              resources: { lut: "lut-chain" },
            },
          },
        },
        {
          id: "soft",
          op: {
            type: "effect",
            input: "graded",
            effect: {
              ...blur,
              params: {
                radius: {
                  mode: "data",
                  data: "loud",
                  channel: "rms",
                  via: { node: "take" },
                },
              },
            },
          },
        },
        {
          id: "wash",
          op: {
            type: "generator",
            generator: {
              type: "effect",
              effect: {
                id: "test.paint",
                version: 1,
                resources: { look: "lut-paint" },
              },
            },
          },
        },
        {
          id: "both",
          op: {
            type: "merge",
            layers: [
              { input: "soft" },
              { input: "wash", opacity: constant(0.5) },
            ],
          },
        },
      ],
      output: "both",
    },
  ];
  return base;
}

test("a preset names everything its compositions read", async () => {
  const { graphPreset, presetShortfall, applyGraphPreset } =
    await import("../dist/index.js");
  const { validateProject } = await import("alpha2/project");
  const project = projectReadingEveryKind();
  assert.deepEqual(validateProject(project), []);
  const preset = graphPreset(project, "look", "Look");
  const bare = createDocument(document().project);
  const missing = presetShortfall(
    bare,
    preset,
    (id) => !id.startsWith("test."),
  );
  assert.ok(missing.resources.includes("lut-chain"));
  const seen = {
    resources: preset.requires.resources.map((r) => r.id).sort(),
    effects: preset.requires.effects.map((x) => x.id).sort(),
    data: preset.requires.data,
    missing: missing.data,
  };
  const relinked = createDocument({
    ...document().project,
    effect_resources: project.effect_resources.filter((r) =>
      missing.resources.includes(r.id),
    ),
    data: project.data.filter((set) => missing.data.includes(set.id)),
  });
  const e = createEditor({ document: relinked });
  const nothing = presetShortfall(relinked, preset, () => true);
  const placed = e.dispatch(
    applyGraphPreset(relinked, preset, "c", { groupId: "g" }),
  );
  assert.deepEqual(
    { ...seen, nothing, placed: placed.ok || placed.error.message },
    {
      resources: ["lut-chain", "lut-paint"],
      effects: [
        "alpha2.effect.gaussian-blur",
        "alpha2.effect.lut-3d",
        "test.paint",
      ],
      data: [
        {
          id: "loud",
          kind: "scalars",
          anchor: { type: "source", source_id: "s" },
          channels: ["rms"],
        },
      ],
      missing: ["loud"],
      nothing: { sources: [], resources: [], effects: [], data: [] },
      placed: true,
    },
  );
});

function sharedLook(clips) {
  const S = 120000;
  const node = (id, op) => ({ id, op });
  const blur = { id: "alpha2.effect.gaussian-blur", version: 1 };
  const raw = structuredClone(document().project);
  raw.compositions = [
    {
      id: "glow",
      output: "soft",
      inputs: ["in"],
      nodes: [
        node("in", { type: "group_input", index: 0 }),
        node("soft", { type: "effect", input: "in", effect: blur }),
      ],
    },
    {
      id: "look",
      output: "g",
      nodes: [
        node("clip", { type: "clip" }),
        node("g", { type: "group", composition: "glow", inputs: ["clip"] }),
      ],
    },
  ];
  raw.timeline.tracks[0].clips = clips.map((id, i) => ({
    id,
    source_id: "s",
    timeline_range: { start: i * S, end: (i + 1) * S },
    source_range: { start: 0, end: S },
    composition: { id: "look" },
  }));
  const e = createEditor({ document: createDocument(raw) });
  for (const [compositionId, positions] of [
    ["look", { clip: { x: 1, y: 2 }, g: { x: 3, y: 4 } }],
    ["glow", { in: { x: 5, y: 6 }, soft: { x: 7, y: 8 } }],
  ]) {
    const result = e.dispatch({
      type: "graph.layout",
      compositionId,
      positions,
    });
    assert.equal(result.ok, true, result.error?.message);
  }
  return e;
}
function unplacedAfterDuplicate(e) {
  const [track] = e.document.project.timeline.tracks;
  const before = new Set(e.document.project.compositions.map((c) => c.id));
  const result = e.dispatch({
    type: "track.add",
    track: {
      ...track,
      id: "copy",
      clips: track.clips.map((c) => ({ ...c, id: `${c.id}2` })),
    },
  });
  assert.equal(result.ok, true, result.error?.message);
  const added = e.document.project.compositions
    .map((c) => c.id)
    .filter((id) => !before.has(id));
  assert.equal(added.length, 2 * track.clips.length);
  return added.filter((id) => !graphLayout(e.document)[id]);
}

test("a duplicated track of one clip keeps its graphs' node positions", () => {
  assert.deepEqual(unplacedAfterDuplicate(sharedLook(["a"])), []);
});

test("a duplicated track whose clips share a composition keeps every copy's node positions", () => {
  assert.deepEqual(unplacedAfterDuplicate(sharedLook(["a", "b"])), []);
});

function driven() {
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, `${command.type}: ${result.error?.message}`);
  };
  ok({
    type: "data.put",
    dataSet: {
      id: "loud",
      kind: "scalars",
      anchor: { type: "source", source_id: "s" },
      interpolation: "linear",
      channels: ["rms"],
      times: [0, 60000, 120000],
      values: [0, 4, 8],
    },
  });
  ok({ type: "graph.create", clipId: "c" });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: { id: "take", op: { type: "media", source_id: "s", start: 0 } },
  });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: {
      id: "soft",
      op: {
        type: "effect",
        input: "take",
        effect: {
          ...blur,
          params: {
            radius: {
              mode: "data",
              data: "loud",
              channel: "rms",
              via: { node: "take" },
            },
          },
        },
      },
    },
  });
  ok({ type: "graph.output", compositionId: "c-fx", nodeId: "soft" });
  const composition = (id) =>
    e.document.project.compositions.find((c) => c.id === id);
  const node = (id, inside = "c-fx") =>
    composition(inside).nodes.find((n) => n.id === id);
  const via = (n) => n.op.effect.params.radius.via.node;
  return { e, ok, node, via };
}

test("grouping keeps the node a parameter reads its data through", () => {
  const { e, ok, node, via } = driven();
  ok({
    type: "graph.group",
    compositionId: "c-fx",
    ids: ["take", "soft"],
    groupId: "g",
    definitionId: "g-def",
  });
  assert.equal(node("take", "g-def").op.type, "media");
  assert.equal(via(node("soft", "g-def")), "take");
  assert.ok(e.undo());
  assert.equal(via(node("soft")), "take");
});

test("ungrouping keeps a parameter reading its data through the renamed node", () => {
  const { e, node, via } = driven();
  const send = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, `${command.type}: ${result.error?.message}`);
  };
  send({
    type: "graph.group",
    compositionId: "c-fx",
    ids: ["take", "soft"],
    groupId: "g",
    definitionId: "g-def",
  });
  send({ type: "graph.ungroup", compositionId: "c-fx", nodeId: "g" });
  assert.equal(node("g-take").op.type, "media");
  assert.equal(via(node("g-soft")), "g-take");
});

test("an outer node with the inner one's id does not take over its data binding", () => {
  const { ok, node, via } = driven();
  ok({
    type: "graph.group",
    compositionId: "c-fx",
    ids: ["take", "soft"],
    groupId: "g",
    definitionId: "g-def",
  });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: { id: "take", op: { type: "media", source_id: "s", start: 60000 } },
  });
  ok({ type: "graph.ungroup", compositionId: "c-fx", nodeId: "g" });
  const through = node(via(node("g-soft")));
  assert.equal(through.op.start, 0, `the blur reads through ${through.id}`);
});

test("a group control that reads through a node of the parent keeps reading through it", () => {
  const { e } = driven();
  const project = structuredClone(e.document.project);
  const outer = project.compositions.find((c) => c.id === "c-fx");
  const soft = outer.nodes.find((n) => n.id === "soft");
  const { radius } = soft.op.effect.params;
  soft.op.effect.params.radius = {
    mode: "constant",
    value: { type: "float", value: 0 },
  };
  outer.nodes = [
    ...outer.nodes.filter((n) => n !== soft),
    {
      id: "g",
      op: {
        type: "group",
        composition: "g-def",
        inputs: [],
        controls: { amount: radius },
      },
    },
  ];
  outer.output = "g";
  project.compositions.push({
    id: "g-def",
    controls: [{ name: "amount", node: "soft", param: "radius" }],
    nodes: [
      { id: "take", op: { type: "media", source_id: "s", start: 60000 } },
      soft,
    ],
    output: "soft",
  });
  const edited = executeCommand(createDocument(project), {
    type: "graph.ungroup",
    compositionId: "c-fx",
    nodeId: "g",
  });
  assert.equal(edited.ok, true, edited.error?.message);
  const { nodes } = edited.value.project.compositions.find(
    (c) => c.id === "c-fx",
  );
  const op = (id) => nodes.find((n) => n.id === id).op;
  assert.equal(op("g-take").start, 60000);
  assert.equal(op("g-soft").effect.params.radius.via.node, "take");
});

const groupNode = (composition) => ({
  id: "g",
  op: { type: "group", composition, inputs: [] },
});
const shownAndSpare = (spare) => {
  const base = document().project;
  const clip = base.timeline.tracks[0].clips[0];
  return createDocument({
    ...base,
    compositions: [
      {
        id: "A",
        nodes: [{ id: "clip", op: { type: "clip" } }, groupNode("G")],
        output: "g",
      },
      ...(spare ? [{ id: "B", nodes: [groupNode("G")], output: "g" }] : []),
      {
        id: "G",
        nodes: [
          {
            id: "fill",
            op: {
              type: "generator",
              generator: {
                type: "fill",
                paint: {
                  type: "solid",
                  color: { red: 1, green: 0, blue: 0, alpha: 1 },
                },
              },
            },
          },
        ],
        output: "fill",
      },
    ],
    timeline: {
      tracks: [
        {
          ...base.timeline.tracks[0],
          clips: [{ ...clip, composition: { id: "A" } }],
        },
      ],
    },
  });
};

test("a group an unplaced composition uses too stays when its last shown user goes", () => {
  const clip = document().project.timeline.tracks[0].clips[0];
  const commands = {
    "clip.delete": { type: "clip.delete", id: "c" },
    "clips.delete": { type: "clips.delete", ids: ["c"], ripple: true },
    "track.remove": { type: "track.remove", id: "t" },
    "clip.replace": { type: "clip.replace", clip },
    "graph.node.remove": {
      type: "graph.node.remove",
      compositionId: "A",
      ids: ["g"],
    },
    "graph.ungroup": {
      type: "graph.ungroup",
      compositionId: "A",
      nodeId: "g",
    },
  };
  for (const [name, command] of Object.entries(commands)) {
    const shown = name.startsWith("graph.") ? ["A"] : [];
    for (const spare of [true, false]) {
      const e = createEditor({ document: shownAndSpare(spare) });
      const result = e.dispatch(command);
      assert.ok(result.ok, `${name}: ${result.error?.message}`);
      assert.deepEqual(
        (e.document.project.compositions ?? []).map(({ id }) => id),
        [...shown, ...(spare ? ["B", "G"] : [])],
        `${name}, ${spare ? "used by" : "without"} B`,
      );
    }
  }
});

test("effect commands keep the controls and inputs of the composition they edit", () => {
  const base = document().project;
  const clip = base.timeline.tracks[0].clips[0];
  const exposure = {
    mode: "constant",
    value: { type: "float", value: 0.5 },
  };
  const controls = { id: "alpha2.effect.color-controls", version: 1 };
  const graded = {
    id: "K",
    nodes: [
      { id: "clip", op: { type: "clip" } },
      {
        id: "fx",
        op: {
          type: "effect",
          input: "clip",
          effect: { ...controls, params: { exposure } },
        },
      },
      { id: "soft", op: { type: "effect", input: "fx", effect: blur } },
    ],
    output: "soft",
    inputs: ["backdrop"],
    controls: [
      { name: "Exposure", node: "fx", param: "exposure" },
      { name: "Contrast", node: "fx", param: "contrast" },
    ],
  };
  const project = {
    ...base,
    compositions: [graded],
    timeline: {
      tracks: [
        {
          ...base.timeline.tracks[0],
          clips: [{ ...clip, composition: { id: "K" } }],
        },
      ],
    },
  };
  const after = (command) => {
    const e = createEditor({ document: createDocument(project) });
    const result = e.dispatch({ id: "c", ...command });
    assert.ok(result.ok, `${command.type}: ${result.error?.message}`);
    const [composition] = e.document.project.compositions;
    assert.deepEqual(composition.inputs, graded.inputs, command.type);
    return composition.controls.map(({ name }) => name);
  };
  const both = ["Exposure", "Contrast"];
  const update = (effect) =>
    after({ type: "effect.update", instanceId: "fx", effect });
  assert.deepEqual(
    after({ type: "effect.add", instanceId: "more", effect: blur }),
    both,
  );
  assert.deepEqual(
    after({ type: "effect.reorder", ids: ["soft", "fx"] }),
    both,
  );
  assert.deepEqual(after({ type: "effect.remove", instanceId: "soft" }), both);
  assert.deepEqual(update(controls), both);
  assert.deepEqual(after({ type: "effect.remove", instanceId: "fx" }), []);
  assert.deepEqual(update(blur), []);
  assert.deepEqual(
    update({ id: "com.example.exposure", version: 1, params: { exposure } }),
    ["Exposure"],
  );
});

test("a node's place goes with the node, and comes back with undo", () => {
  const e = createEditor({ document: document() });
  const ok = (command) => {
    const result = e.dispatch({ compositionId: "K", ...command });
    assert.ok(result.ok, `${command.type}: ${result.error?.message}`);
  };
  const layout = (id = "K") => graphLayout(e.document)[id];
  const node = (id, input = "clip") => ({
    id,
    op: { type: "effect", input, effect: blur },
  });
  ok({ type: "graph.create", clipId: "c" });
  const place = { t: { x: 900, y: 700 } };
  ok({ type: "graph.node.add", node: node("t") });
  ok({ type: "graph.output", nodeId: "t" });
  ok({ type: "graph.layout", positions: place });
  ok({ type: "graph.node.remove", ids: ["t"] });
  assert.equal(layout()?.t, undefined);
  ok({ type: "graph.node.add", node: node("t") });
  assert.equal(layout()?.t, undefined);
  e.undo();
  e.undo();
  assert.deepEqual(layout().t, place.t);

  ok({ type: "effect.remove", id: "c", instanceId: "t" });
  assert.equal(layout(), undefined);
  e.undo();

  ok({
    type: "graph.group",
    ids: ["t"],
    groupId: "g",
    definitionId: "D",
  });
  assert.deepEqual(Object.keys(layout()), ["g"]);
  assert.deepEqual(layout("D").t, place.t);
  ok({ type: "graph.ungroup", nodeId: "g" });
  const nodes = e.document.project.compositions[0].nodes.map(({ id }) => id);
  assert.ok(Object.keys(layout()).every((id) => nodes.includes(id)));
  assert.equal(layout("D"), undefined);
});
