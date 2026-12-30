import test from "node:test";
import assert from "node:assert/strict";
import { createDocument } from "../dist/index.js";
import { ProjectLoads } from "../dist/browser/runtime/project-loads.js";
import {
  WASM_URL,
  clip,
  constant,
  cpuPreview,
  fill,
  inProcessWorker,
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

async function preview(inWorker) {
  const opened = await cpuPreview(createDocument(project()), {
    requests: inWorker ? [] : undefined,
  });
  return {
    ...opened,
    async close() {
      assert.deepEqual(opened.reported, []);
      await opened.close();
    },
  };
}

for (const [where, inWorker] of [
  ["on the page", false],
  ["in the preview worker", true],
]) {
  test(
    `undo and redo show the project they return to, ${where}`,
    { skip },
    async () => {
      const shown = await preview(inWorker);
      const first = await showsItsDocument(shown);
      ok(shown.editor.dispatch(moved(0.8)));
      const second = await showsItsDocument(shown);
      assert.notDeepEqual(second, first);
      assert.ok(shown.editor.undo());
      assert.deepEqual(await showsItsDocument(shown), first);
      assert.ok(shown.editor.redo());
      assert.deepEqual(await showsItsDocument(shown), second);
      await shown.close();
    },
  );

  test(
    `another project opened in the session replaces every part, ${where}`,
    { skip },
    async () => {
      const shown = await preview(inWorker);
      const first = await showsItsDocument(shown);
      shown.editor.open(createDocument(project(0.1, "q")));
      assert.notDeepEqual(await showsItsDocument(shown), first);
      shown.editor.open(createDocument(project()));
      assert.deepEqual(await showsItsDocument(shown), first);
      await shown.close();
    },
  );

  test(`an edit during playback shows, ${where}`, { skip }, async () => {
    const shown = await preview(inWorker);
    await shown.bridge.play(1, { loop: true });
    ok(shown.editor.dispatch(moved(0.2)));
    await new Promise((resolve) => setTimeout(resolve, 100));
    assert.equal(shown.bridge.playing, true);
    shown.bridge.pause();
    await showsItsDocument(shown);
    await shown.close();
  });

  test(
    `the node shown instead of a composition's output shows, also after an edit, ${where}`,
    { skip },
    async () => {
      const shown = await preview(inWorker);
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

  test(`a hidden track goes and comes back, ${where}`, { skip }, async () => {
    const shown = await preview(inWorker);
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
    `a renderer made again after a crash is sent the whole project, ${where}`,
    { skip },
    async () => {
      const { WebEffectRegistry } = await import("alpha2/wasm");
      const { renderAt } = WebEffectRegistry.prototype;
      const shown = await preview(inWorker);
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
}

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

function answeringWorker(answer) {
  const requests = [];
  const worker = {
    requests,
    postMessage(request) {
      requests.push(request);
      void Promise.resolve(
        request.type === "replace-project" ? answer(request) : { ok: true },
      ).then((reply) =>
        worker.onmessage({
          data: {
            sessionId: request.sessionId,
            requestId: request.requestId,
            ...reply,
          },
        }),
      );
    },
    terminate() {},
  };
  return worker;
}

const kindsOf = ({ requests }) =>
  requests
    .filter(({ type }) => type === "replace-project")
    .map(({ sent: { update } }) => (update ? update.parts.length : "whole"));

test("a worker that refuses the parts is sent the whole project once, with the same media and fonts", async () => {
  const { createWorkerPreview } = await import("../dist/browser/worker.js");
  const { project: loaded } = createDocument(project());
  let refuses = true;
  const worker = answeringWorker(({ sent }) => ({
    ok: true,
    value:
      sent.update && refuses
        ? { partsRefused: true }
        : { renderSize: [64, 36] },
  }));
  const preview = createWorkerPreview(worker);
  const media = [{ id: "a", kind: "image" }];
  const fonts = [{ family: "F" }];
  assert.deepEqual(
    await preview.replaceProject(loaded, 3, media, fonts, ["b"]),
    { renderSize: [64, 36] },
  );
  assert.deepEqual(kindsOf(worker), [1, "whole"]);
  const [first, second] = worker.requests.slice(-2);
  for (const field of ["project", "revision", "assets", "fonts", "keep"])
    assert.deepEqual(second[field], first[field], field);
  assert.deepEqual(JSON.parse(second.sent.text), loaded);
  refuses = false;
  await preview.replaceProject(loaded, 4);
  await preview.replaceProject(loaded, 5);
  assert.deepEqual(kindsOf(worker), [1, "whole", 1, 0]);
});

test("a worker whose engine crashed is not sent the project again, and one that failed is sent its parts again", async () => {
  const { createWorkerPreview } = await import("../dist/browser/worker.js");
  const { project: loaded } = createDocument(project());
  let error = { code: "wasm_trap", message: "unreachable", fatal: true };
  const worker = answeringWorker(() =>
    error ? { ok: false, error } : { ok: true, value: {} },
  );
  const preview = createWorkerPreview(worker);
  await assert.rejects(preview.replaceProject(loaded, 1), {
    code: "wasm_trap",
  });
  assert.deepEqual(kindsOf(worker), [1]);
  error = null;
  await preview.replaceProject(loaded, 2);
  assert.deepEqual(kindsOf(worker), [1, 1]);
});

test(
  "a project older than the one a worker holds changes nothing there",
  { skip },
  async () => {
    const { createWorkerPreview } = await import("../dist/browser/worker.js");
    const worker = (await inProcessWorker())();
    const preview = createWorkerPreview(worker, {
      renderer: "cpu",
      bitmapOutput: true,
      runtimeAssets: { wasmUrl: WASM_URL },
    });
    const [first, second] = [project(), project(0.1)].map(
      (made) => createDocument(made).project,
    );
    await preview.replaceProject(second, 2);
    const { bitmap: shown } = await preview.seek(0);
    await assert.rejects(
      preview.replaceProject(first, 1),
      /Stale worker revision/,
    );
    const { rendered, unchanged } = await preview.seek(0);
    assert.deepEqual([rendered, unchanged], [true, true]);
    await preview.replaceProject(first, 3);
    const { bitmap: next } = await preview.seek(0);
    assert.notDeepEqual(next.pixels, shown.pixels);
    await preview.dispose();
  },
);

test(
  "a worker draws nothing between the refused parts and the whole project, which a newer project makes stale",
  { skip },
  async () => {
    const { createWorkerPreview } = await import("../dist/browser/worker.js");
    const { WebEffectRegistry } = await import("alpha2/wasm");
    const { syncProject } = WebEffectRegistry.prototype;
    let refusals = 0;
    WebEffectRegistry.prototype.syncProject = function (update) {
      if (refusals-- > 0) throw new Error("the parts do not fit");
      return syncProject.call(this, update);
    };
    const preview = createWorkerPreview((await inProcessWorker())(), {
      renderer: "cpu",
      bitmapOutput: true,
      runtimeAssets: { wasmUrl: WASM_URL },
    });
    try {
      const [first, second, third] = [0.9, 0.5, 0.1].map(
        (red) => createDocument(project(red)).project,
      );
      await preview.replaceProject(first, 1);
      refusals = 1;
      const sentWhole = preview.replaceProject(second, 2);
      const between = preview.seek(0);
      assert.ok((await sentWhole).renderSize);
      assert.equal((await between).rendered, false);
      assert.equal((await preview.seek(0)).rendered, true);
      refusals = 1;
      const stale = preview.replaceProject(second, 3);
      const newer = preview.replaceProject(third, 4);
      await assert.rejects(stale, /Stale worker revision/);
      await newer;
      assert.equal((await preview.seek(0)).rendered, true);
    } finally {
      WebEffectRegistry.prototype.syncProject = syncProject;
      await preview.dispose();
    }
  },
);
