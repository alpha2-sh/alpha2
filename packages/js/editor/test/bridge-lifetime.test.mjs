import {
  FakeCanvas,
  resetPageGpuLosses,
  workingWorker,
} from "./support/preview-stubs.mjs";
import { register } from "node:module";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { createEditor, createEmptyDocument } from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const RECIPE = "now";

register("./support/gated-wasm-hook.mjs", import.meta.url);
const skip = wasmSkip(import.meta.url);
// Loaded after the module hooks are registered, which a static import would precede.
const { createBrowserBridge } = skip
  ? {}
  : await import("../dist/browser/index.js");

let wasm = null;
async function engineWasm() {
  if (wasm) return wasm;
  wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const settle = (ms = 0) => new Promise((r) => setTimeout(r, ms));
const hash = (digit) => digit.repeat(64);
const fingerprint = (digit) => ({
  content_sha256: hash(digit),
  byte_length: 10,
});

/** Makes the next engine-wasm load of a bridge without `assetDecisions` wait for `open()`. */
async function gateWasm() {
  const binding = await engineWasm();
  let open, requested;
  const asked = new Promise((r) => (requested = r));
  globalThis.gatedWasm = {
    requested,
    gate: new Promise((r) => (open = r)),
    binding,
  };
  return {
    asked,
    open() {
      open();
      delete globalThis.gatedWasm;
    },
  };
}

const videoAdapter = {
  async stage(file) {
    return {
      runtime: { id: file.name, kind: "video", file, width: 64, height: 36 },
      description: {},
      fingerprint: file.fingerprint,
      dispose() {},
    };
  },
};

test(
  "a relink whose engine load ends after another project opened changes nothing",
  { skip },
  async () => {
    const editor = createEditor();
    // No `assetDecisions`: the bridge loads the engine wasm on first use.
    const bridge = createBrowserBridge({
      editor,
      audio: false,
      mediaAdapter: videoAdapter,
    });
    await bridge.importFiles([{ name: "clip", fingerprint: fingerprint("a") }]);
    const gate = await gateWasm();
    const relinking = bridge.relink("clip", {
      name: "clip",
      fingerprint: fingerprint("a"),
    });
    relinking.catch(() => {});
    await gate.asked;
    editor.open(createEmptyDocument({ width: 64, height: 36 }));
    const opened = editor.document;
    gate.open();
    await assert.rejects(relinking, (error) => error.code === "stale_import");
    assert.equal(editor.document, opened);
    assert.deepEqual(Object.keys(editor.document.assets), []);
    assert.equal(editor.getSnapshot().canUndo, false);
    await settle();
    assert.equal(bridge.resourceCount, 0);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a caption import whose engine load ends after another project opened changes nothing",
  { skip },
  async () => {
    const editor = createEditor();
    const bridge = createBrowserBridge({ editor, audio: false });
    const gate = await gateWasm();
    const importing = bridge.importCaptions(
      new File(["1\n00:00:00,000 --> 00:00:01,000\nHello\n"], "words.srt"),
    );
    importing.catch(() => {});
    await gate.asked;
    editor.open(createEmptyDocument({ width: 64, height: 36 }));
    const opened = editor.document;
    gate.open();
    await assert.rejects(
      importing,
      (error) => error.name === "EditorError" && error.code === "stale_import",
    );
    assert.equal(editor.document, opened);
    await bridge.dispose();
    await assert.rejects(
      bridge.importCaptions(new File([""], "late.srt")),
      (error) => error.code === "disposed",
    );
    editor.dispose();
  },
);

/**
 * A bridge whose proxy store holds each conversion until the test finishes it or its signal
 * aborts, and counts proxy stagings, holds and releases.
 */
async function proxySession() {
  const editor = createEditor();
  const seen = { conversions: [], proxyStages: 0, holds: 0, released: 0 };
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions: await engineWasm(),
    mediaAdapter: {
      async stage(file, signal, options) {
        if (options?.fingerprint === false) seen.proxyStages += 1;
        return videoAdapter.stage(file);
      },
    },
    proxyStore: {
      recipe: RECIPE,
      async hold() {
        seen.holds += 1;
        return {
          release: async () => {
            seen.released += 1;
          },
        };
      },
      find: async () => null,
      generate(file, madeFrom, { signal }) {
        return new Promise((resolve, reject) => {
          const conversion = {
            signal,
            finish: () =>
              resolve({
                record: {
                  made_from: madeFrom,
                  recipe: RECIPE,
                  width: 32,
                  height: 18,
                },
                file: { name: `${file.name}.proxy`, fingerprint: {} },
              }),
          };
          seen.conversions.push(conversion);
          signal.addEventListener("abort", () => reject(signal.reason), {
            once: true,
          });
        });
      },
    },
  });
  await bridge.importFiles([{ name: "clip", fingerprint: fingerprint("a") }]);
  return { editor, bridge, seen };
}

const started = async (seen, count = 1) => {
  for (let i = 0; i < 200 && seen.conversions.length < count; i++)
    await settle(2);
  assert.equal(seen.conversions.length, count, "the conversion started");
  return seen.conversions.at(-1);
};

test(
  "disposing the bridge stops a running proxy conversion and refuses new ones",
  { skip },
  async () => {
    const { editor, bridge, seen } = await proxySession();
    const making = bridge.generateProxy("clip");
    making.catch(() => {});
    const conversion = await started(seen);
    await bridge.dispose();
    assert.equal(conversion.signal.aborted, true);
    await assert.rejects(making);
    assert.equal(seen.proxyStages, 0);
    assert.equal(seen.released, seen.holds);
    await assert.rejects(
      bridge.generateProxy("clip"),
      (error) => error.code === "disposed",
    );
    editor.dispose();
  },
);

test(
  "a proxy conversion outlives a project switch and is adopted only for a document with its media",
  { skip },
  async () => {
    const { editor, bridge, seen } = await proxySession();
    const first = bridge.generateProxy("clip");
    const conversion = await started(seen);
    editor.open(createEmptyDocument({ width: 64, height: 36 }));
    await settle(20);
    assert.equal(conversion.signal.aborted, false);
    conversion.finish();
    await first;
    assert.equal(seen.proxyStages, 0, "not adopted for a project without it");
    assert.equal(seen.released, seen.holds);

    editor.open(createEmptyDocument({ width: 64, height: 36 }));
    await bridge.importFiles([{ name: "clip", fingerprint: fingerprint("a") }]);
    const second = bridge.generateProxy("clip");
    const next = await started(seen, 2);
    const document = editor.document;
    editor.open(createEmptyDocument({ width: 64, height: 36 }));
    assert.ok(
      editor.dispatch({
        type: "asset.put",
        asset: { ...document.assets.clip, missing: true },
        source: document.project.sources.find((s) => s.id === "clip"),
      }).ok,
    );
    next.finish();
    await second;
    assert.equal(seen.proxyStages, 1, "adopted for a document with its media");
    assert.equal(bridge.proxyStatus("clip").available, true);
    await bridge.dispose();
    editor.dispose();
  },
);

function addColor(editor) {
  const id = crypto.randomUUID();
  const trackId = crypto.randomUUID();
  const result = editor.dispatch({
    type: "transaction",
    commands: [
      {
        type: "asset.put",
        asset: { id, kind: "generated", name: "Color", contentRevision: 0 },
        source: {
          id,
          kind: "generated",
          generator: {
            type: "fill",
            paint: {
              type: "solid",
              color: { red: 0.8, green: 0.3, blue: 0.2, alpha: 1 },
            },
          },
        },
      },
      {
        type: "track.add",
        track: { id: trackId, kind: "video", name: "V1", clips: [] },
      },
      {
        type: "clip.insert",
        trackId,
        clip: {
          id: crypto.randomUUID(),
          source_id: id,
          timeline_range: { start: 0, end: 120000 },
          source_range: { start: 0, end: 120000 },
          time_map: { type: "forward" },
        },
      },
    ],
  });
  assert.ok(result.ok, result.error?.message);
}

async function previewSession({ workerFactory, workerRequestTimeoutMs }) {
  resetPageGpuLosses();
  const reported = [];
  const editor = createEditor({
    document: createEmptyDocument({ width: 64, height: 36 }),
  });
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions: await engineWasm(),
    runtimeAssets: { workerFactory },
    ...(workerRequestTimeoutMs === undefined ? {} : { workerRequestTimeoutMs }),
    onError: (error) => reported.push(error),
  });
  addColor(editor);
  return { editor, bridge, reported };
}

/** A working preview worker that never answers the request types in `mute`. */
function muteWorker(mute) {
  const inner = workingWorker();
  const worker = {
    requests: [],
    terminated: false,
    onmessage: null,
    onerror: null,
    postMessage(message) {
      worker.requests.push(message.type);
      if (mute.has(message.type)) return;
      inner.onmessage = (event) => worker.onmessage?.(event);
      inner.postMessage(message);
    },
    terminate() {
      worker.terminated = true;
    },
  };
  return worker;
}

/** What `promise` did within `ms`: `{ state, value | error }`, or `{ state: "pending" }`. */
const within = (promise, ms) =>
  Promise.race([
    promise.then(
      (value) => ({ state: "resolved", value }),
      (error) => ({ state: "rejected", error }),
    ),
    settle(ms).then(() => ({ state: "pending" })),
  ]);

test(
  "a worker factory that throws leaves the preview on the main thread",
  { skip },
  async () => {
    const { editor, bridge, reported } = await previewSession({
      workerFactory: () => {
        throw new DOMException("blocked worker script", "SecurityError");
      },
    });
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(bridge.previewBackend, "main-thread");
    assert.equal(await bridge.seek(0), true);
    assert.deepEqual(
      reported.map((e) => e.code),
      ["preview_worker_failed"],
    );
    assert.equal(reported[0].cause.name, "SecurityError");
    await bridge.dispose();
    editor.dispose();
  },
);

for (const mute of ["seek", "init"])
  test(
    `disposing the bridge terminates a preview worker that never answers ${mute}`,
    { skip },
    async () => {
      let worker;
      const { editor, bridge } = await previewSession({
        workerFactory: () => (worker = muteWorker(new Set([mute]))),
      });
      const binding = bridge.bindPreview(new FakeCanvas(64, 36));
      binding.catch(() => {});
      await settle(20);
      const seeking = bridge.seek(0);
      seeking.catch(() => {});
      await settle(20);
      const disposed = await within(bridge.dispose(), 2000);
      assert.equal(disposed.state, "resolved");
      assert.ok(worker.terminated);
      assert.notEqual((await within(binding, 100)).state, "pending");
      assert.notEqual((await within(seeking, 100)).state, "pending");
      editor.dispose();
    },
  );

for (const mute of ["seek", "init"])
  test(
    `a preview worker that never answers ${mute} hands the surface to the main thread after its deadline`,
    { skip },
    async () => {
      let worker;
      const { editor, bridge, reported } = await previewSession({
        workerFactory: () => (worker = muteWorker(new Set([mute]))),
        workerRequestTimeoutMs: 300,
      });
      const bound = await within(
        bridge.bindPreview(new FakeCanvas(64, 36)),
        3000,
      );
      assert.equal(bound.state, "resolved");
      const seek = await within(bridge.seek(4000), 3000);
      assert.deepEqual(seek, { state: "resolved", value: true });
      assert.equal(bridge.previewBackend, "main-thread");
      assert.ok(worker.terminated);
      assert.deepEqual(
        reported.map((e) => e.code),
        ["preview_worker_failed"],
      );
      assert.equal(reported[0].cause.code, "worker_timeout");
      await bridge.dispose();
      editor.dispose();
    },
  );

test(
  "a bridge disposed while its preview is being bound leaves no listener on the document",
  { skip },
  async (t) => {
    const listeners = [];
    const before = globalThis.document;
    globalThis.document = {
      hidden: false,
      addEventListener: (type, listener) => listeners.push([type, listener]),
      removeEventListener: (type, listener) => {
        const at = listeners.findIndex(
          ([kind, held]) => kind === type && held === listener,
        );
        if (at >= 0) listeners.splice(at, 1);
      },
    };
    t.after(() => {
      globalThis.document = before;
      globalThis.stubEngine.start = null;
    });
    for (const during of ["bound", "being bound"]) {
      const { editor, bridge } = await previewSession({
        workerFactory: undefined,
      });
      let entered;
      const starting = new Promise((resolve) => (entered = resolve));
      let release;
      const held = new Promise((resolve) => (release = resolve));
      if (during === "being bound")
        globalThis.stubEngine.start = async () => {
          globalThis.stubEngine.start = null;
          entered();
          await held;
        };
      const binding = bridge.bindPreview(new FakeCanvas(64, 36));
      if (during === "being bound") await starting;
      else await binding;
      const disposing = bridge.dispose();
      release();
      await disposing;
      await (await binding).dispose();
      editor.dispose();
    }
    assert.deepEqual(
      listeners.map(([type]) => type),
      [],
    );
  },
);

test(
  "an editor session disposed while its preview is being bound can be collected",
  { skip },
  async (t) => {
    const { default: v8 } = await import("node:v8");
    const { default: vm } = await import("node:vm");
    v8.setFlagsFromString("--expose-gc");
    const gc = vm.runInNewContext("gc");
    const listeners = new Set();
    const before = globalThis.document;
    globalThis.document = {
      hidden: false,
      addEventListener: (type, listener) => listeners.add(listener),
      removeEventListener: (type, listener) => listeners.delete(listener),
    };
    t.after(() => {
      globalThis.document = before;
      globalThis.stubEngine.start = null;
    });
    const boundAndDisposed = async (during) => {
      const { editor, bridge } = await previewSession({
        workerFactory: undefined,
      });
      let release;
      const held = new Promise((resolve) => (release = resolve));
      let entered;
      const starting = new Promise((resolve) => (entered = resolve));
      if (during === "being bound")
        globalThis.stubEngine.start = async () => {
          globalThis.stubEngine.start = null;
          entered();
          await held;
        };
      const binding = bridge.bindPreview(new FakeCanvas(64, 36));
      if (during === "being bound") await starting;
      else await binding;
      const disposing = bridge.dispose();
      release();
      await disposing;
      await (await binding).dispose();
      editor.dispose();
      globalThis.stubEngine.engines.length = 0;
      globalThis.stubEngine.mixers.length = 0;
      return new WeakRef(editor);
    };
    const alive = {};
    for (const during of ["bound", "being bound"]) {
      const made = [];
      for (let turn = 0; turn < 6; turn += 1)
        made.push(await boundAndDisposed(during));
      for (let turn = 0; turn < 5; turn += 1) {
        await settle(5);
        gc();
      }
      alive[during] = made
        .slice(0, 5)
        .filter((ref) => ref.deref() !== undefined).length;
    }
    assert.deepEqual(alive, { bound: 0, "being bound": 0 });
  },
);
