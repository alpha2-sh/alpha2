import test from "node:test";
import assert from "node:assert/strict";
import { createDocument } from "../dist/index.js";
import { ProjectLoads } from "../dist/browser/runtime/project-loads.js";
import {
  clip,
  constant,
  cpuPreview,
  fill,
  settings,
  skip,
  solid,
} from "./support/cpu-preview.mjs";

const drawing = (red) => ({
  type: "shapes",
  items: [
    ...Array.from({ length: 60 }, (_, index) => ({
      type: "path",
      path: constant({
        subpaths: [
          {
            closed: true,
            vertices: [
              { point: { x: (index % 10) / 10, y: 0 } },
              { point: { x: (index % 10) / 10 + 0.05, y: 0 } },
              { point: { x: (index % 10) / 10, y: 0.9 } },
            ],
          },
        ],
      }),
    })),
    { type: "fill", paint: constant(solid(red)) },
  ],
});

const project = (red = 0.9, id = "p") => ({
  schema_version: 1,
  id,
  name: "P",
  settings,
  sources: [
    { id: "large", kind: "generated", generator: drawing(red) },
    { id: "light", kind: "generated", generator: fill(0.4) },
  ],
  compositions: [
    {
      id: "look",
      nodes: [
        { id: "clip", op: { type: "clip" } },
        { id: "other", op: { type: "generator", generator: fill(0.1) } },
      ],
      output: "clip",
    },
  ],
  timeline: {
    tracks: [
      {
        id: "below",
        name: "Below",
        kind: "video",
        clips: [clip("back", "light", 0, 300)],
      },
      {
        id: "above",
        name: "Above",
        kind: "video",
        clips: [
          clip("front", "large", 0, 300, {
            composition: { id: "look" },
          }),
        ],
      },
    ],
  },
});

const moved = (x) => ({
  type: "clip.update",
  id: "front",
  patch: { visual: { position: constant({ x, y: 0.5 }) } },
});
const ok = (result) => assert.ok(result.ok, result.error?.message);

async function showsItsDocument({ editor, bridge, canvas }, output = null) {
  const fresh = await cpuPreview(editor.document);
  try {
    if (output) fresh.bridge.setPreviewOutput(output);
    assert.equal(await fresh.bridge.seek(bridge.tick), true);
    assert.equal(await bridge.seek(bridge.tick), true);
    assert.ok(canvas.pixels?.length > 0);
    assert.deepEqual(canvas.pixels, fresh.canvas.pixels);
  } finally {
    await fresh.close();
  }
  return canvas.pixels;
}

async function preview() {
  const opened = await cpuPreview(createDocument(project()));
  return {
    ...opened,
    async close() {
      assert.deepEqual(opened.reported, []);
      await opened.close();
    },
  };
}

test("undo and redo show the project they return to", { skip }, async () => {
  const shown = await preview();
  const first = await showsItsDocument(shown);
  ok(shown.editor.dispatch(moved(0.8)));
  const second = await showsItsDocument(shown);
  assert.notDeepEqual(second, first);
  assert.ok(shown.editor.undo());
  assert.deepEqual(await showsItsDocument(shown), first);
  assert.ok(shown.editor.redo());
  assert.deepEqual(await showsItsDocument(shown), second);
  await shown.close();
});

test(
  "another project opened in the session replaces every part",
  { skip },
  async () => {
    const shown = await preview();
    const first = await showsItsDocument(shown);
    shown.editor.open(createDocument(project(0.1, "q")));
    assert.notDeepEqual(await showsItsDocument(shown), first);
    shown.editor.open(createDocument(project()));
    assert.deepEqual(await showsItsDocument(shown), first);
    await shown.close();
  },
);

test("an edit during playback shows", { skip }, async () => {
  const shown = await preview();
  await shown.bridge.play(1, { loop: true });
  ok(shown.editor.dispatch(moved(0.2)));
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.equal(shown.bridge.playing, true);
  shown.bridge.pause();
  await showsItsDocument(shown);
  await shown.close();
});

test(
  "the node shown instead of a composition's output shows, also after an edit",
  { skip },
  async () => {
    const shown = await preview();
    const first = await showsItsDocument(shown);
    const output = { compositionId: "look", nodeId: "other" };
    shown.bridge.setPreviewOutput(output);
    assert.notDeepEqual(await showsItsDocument(shown, output), first);
    ok(shown.editor.dispatch(moved(0.7)));
    await showsItsDocument(shown, output);
    shown.bridge.setPreviewOutput(null);
    await showsItsDocument(shown);
    await shown.close();
  },
);

test("a hidden track goes and comes back", { skip }, async () => {
  const shown = await preview();
  const first = await showsItsDocument(shown);
  for (const enabled of [false, true]) {
    ok(
      shown.editor.dispatch({
        type: "track.metadata",
        id: "above",
        patch: { enabled },
      }),
    );
    const pixels = await showsItsDocument(shown);
    assert.equal(pixels.equals(first), enabled);
  }
  await shown.close();
});

test(
  "a renderer made again after a crash is sent the whole project",
  { skip },
  async () => {
    const { WebEffectRegistry } = await import("alpha2/wasm");
    const { renderAt } = WebEffectRegistry.prototype;
    const shown = await preview();
    let crashes = 1;
    WebEffectRegistry.prototype.renderAt = function (...args) {
      if (crashes-- > 0) throw new WebAssembly.RuntimeError("unreachable");
      return renderAt.apply(this, args);
    };
    try {
      ok(shown.editor.dispatch(moved(0.3)));
      await showsItsDocument(shown);
      assert.ok(crashes < 0);
      ok(shown.editor.dispatch(moved(0.6)));
      await showsItsDocument(shown);
    } finally {
      WebEffectRegistry.prototype.renderAt = renderAt;
    }
    await shown.close();
  },
);

function recordingRegistry() {
  const calls = [];
  return {
    calls,
    refusal: undefined,
    syncProject(update) {
      calls.push(["parts", update.parts.length]);
      if (this.refusal) throw this.refusal;
    },
    loadProject(text) {
      calls.push(["whole", text]);
    },
  };
}

test("a refused update is loaded whole once, and the next one sends every part", () => {
  const { project: loaded } = createDocument(project());
  const registry = recordingRegistry();
  const loads = new ProjectLoads(registry);
  loads.load(loaded);
  loads.load(loaded);
  registry.refusal = new Error("the parts do not fit");
  loads.load(loaded);
  registry.refusal = undefined;
  loads.load(loaded);
  assert.deepEqual(registry.calls, [
    ["parts", 1],
    ["parts", 0],
    ["parts", 0],
    ["whole", JSON.stringify(loaded)],
    ["parts", 1],
  ]);
  const { projectLoads, projectFullLoads, projectPartsSent } = loads.counts;
  assert.deepEqual(
    [projectLoads, projectFullLoads, projectPartsSent],
    [4, 1, 2],
  );
});

test("a crash is not answered with a second load", () => {
  const { project: loaded } = createDocument(project());
  const registry = recordingRegistry();
  registry.refusal = new WebAssembly.RuntimeError("unreachable");
  assert.throws(
    () => new ProjectLoads(registry).load(loaded),
    registry.refusal,
  );
  assert.deepEqual(registry.calls, [["parts", 1]]);
});

test("a project loaded from its text leaves no part held", () => {
  const { project: loaded } = createDocument(project());
  const registry = recordingRegistry();
  const loads = new ProjectLoads(registry);
  loads.load(loaded);
  loads.load(loaded, "{}");
  loads.load(loaded);
  assert.deepEqual(registry.calls, [
    ["parts", 1],
    ["whole", "{}"],
    ["parts", 1],
  ]);
});
