import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { createEditor, createEmptyDocument } from "../dist/index.js";
import { FakeLocks } from "./support/fake-locks.mjs";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const RECIPE = "now";

const skip = wasmSkip(import.meta.url);
const { createBrowserBridge, ExportJob } = skip
  ? {}
  : await import("../dist/browser/index.js");

globalThis.VideoFrame ??= class {};
globalThis.OffscreenCanvasRenderingContext2D ??= class {};
globalThis.OffscreenCanvas ??= class {
  #context = new globalThis.OffscreenCanvasRenderingContext2D();
  constructor(width, height) {
    this.width = width;
    this.height = height;
  }
  getContext(kind) {
    return kind === "2d" ? this.#context : null;
  }
};

let uncaught = 0;
const { queueMicrotask } = globalThis;
globalThis.queueMicrotask = (task) =>
  queueMicrotask(() => {
    try {
      task();
    } catch (error) {
      if (error.message !== "listener") throw error;
      uncaught += 1;
    }
  });

const settle = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));
const outcomeOf = (promise) =>
  promise.then(
    (value) => ({ value }),
    (error) => ({ error: error.code ?? error.message }),
  );
const listeners = [
  ["(control: a listener that does not fail)", false],
  ["", true],
];
const fails = (throwing, when) => (progress) => {
  if (throwing && when(progress)) throw new Error("listener");
};

function job(backend) {
  const editor = createEditor();
  return new ExportJob(editor.revision, editor.document, backend, () => {}, {
    retry: { backoffMs: () => 0 },
  });
}

for (const [control, throwing] of listeners) {
  test(`a job's listener that fails at "completed" does not take the finished export away ${control}`, async () => {
    const artifact = { kind: "blob", name: "a.mp4", blob: new Blob(["mp4"]) };
    const exported = job({ run: async () => artifact });
    exported.subscribe(fails(throwing, (p) => p.phase === "completed"));
    uncaught = 0;
    assert.equal(await exported.result, artifact);
    await settle();
    assert.equal(uncaught, throwing ? 1 : 0);
  });

  test(`a job's listener that fails at "cancelling" does not keep the export running ${control}`, async () => {
    let signal = null;
    const exported = job({
      run: (_document, given) => {
        signal = given;
        return new Promise((_, reject) => {
          given.addEventListener("abort", () => reject(given.reason));
        });
      },
    });
    exported.subscribe(fails(throwing, (p) => p.phase === "cancelling"));
    await settle();
    await exported.cancel();
    assert.equal(signal.aborted, true);
    assert.equal((await outcomeOf(exported.result)).error, "cancelled");
  });

  test(`a job's listener that fails at a report of the frames does not fail the export ${control}`, async () => {
    let runs = 0;
    const artifact = { kind: "blob", name: "a.mp4", blob: new Blob(["mp4"]) };
    const exported = job({
      async run(_document, _signal, progress) {
        runs += 1;
        progress({ phase: "rendering", fraction: 0.5 });
        return artifact;
      },
    });
    exported.subscribe(fails(throwing, (p) => p.phase === "rendering"));
    assert.equal(await exported.result, artifact);
    assert.equal(runs, 1);
  });
}

function tone(seconds, rate = 48_000) {
  const frames = seconds * rate;
  const view = new DataView(new ArrayBuffer(44 + frames * 4));
  const text = (at, value) =>
    [...value].forEach((c, i) => view.setUint8(at + i, c.charCodeAt(0)));
  text(0, "RIFF");
  view.setUint32(4, 36 + frames * 4, true);
  text(8, "WAVEfmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 2, true);
  view.setUint32(24, rate, true);
  view.setUint32(28, rate * 4, true);
  view.setUint16(32, 4, true);
  view.setUint16(34, 16, true);
  text(36, "data");
  view.setUint32(40, frames * 4, true);
  for (let i = 0; i < frames; i++) {
    const sample = Math.round(8000 * Math.sin((2 * Math.PI * 440 * i) / rate));
    view.setInt16(44 + i * 4, sample, true);
    view.setInt16(46 + i * 4, sample, true);
  }
  return new File([view.buffer], "tone.wav", { type: "audio/wav" });
}

function privateStorage() {
  const files = new Map();
  const handle = (name) => ({
    kind: "file",
    name,
    getFile: async () => new File([files.get(name)], name),
    async createWritable() {
      let aside = new Uint8Array();
      return {
        async write({ data, position }) {
          const end = position + data.byteLength;
          if (end > aside.byteLength) {
            const grown = new Uint8Array(Math.max(end, aside.byteLength * 2));
            grown.set(aside);
            aside = grown;
          }
          aside.set(data, position);
          this.end = Math.max(this.end ?? 0, end);
        },
        async close() {
          files.set(name, aside.slice(0, this.end));
        },
        async abort() {},
      };
    },
  });
  const directory = {
    async getFileHandle(name, { create = false } = {}) {
      if (!files.has(name)) {
        if (!create) throw new DOMException(name, "NotFoundError");
        files.set(name, new Uint8Array());
      }
      return handle(name);
    },
    async removeEntry(name) {
      if (!files.delete(name)) throw new DOMException(name, "NotFoundError");
    },
    async *entries() {
      for (const name of [...files.keys()]) yield [name, handle(name)];
    },
  };
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      locks: new FakeLocks(),
      storage: {
        getDirectory: async () => ({
          getDirectoryHandle: async () => directory,
        }),
      },
    },
  });
  return files;
}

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

async function soundSession(seconds) {
  const editor = createEditor({
    document: createEmptyDocument({ width: 64, height: 36 }),
  });
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    waveforms: false,
    assetDecisions: await engineWasm(),
  });
  const { assetIds } = await bridge.importFiles([tone(seconds)]);
  const range = { start: 0, end: seconds * 120_000 };
  const placed = editor.dispatch({
    type: "track.add",
    track: {
      id: "a",
      name: "A",
      kind: "audio",
      clips: [
        {
          id: "c",
          source_id: assetIds[0],
          timeline_range: range,
          source_range: range,
        },
      ],
    },
  });
  assert.ok(placed.ok, placed.error?.message);
  await bridge.conform("export_original");
  return { editor, bridge };
}
const reaches = (exported, fraction) =>
  new Promise((resolve) => {
    exported.subscribe((p) => {
      if (p.phase === "rendering" && p.fraction >= fraction) resolve();
    });
  });
const sound = { video: false, container: "wav" };

for (const [control, throwing] of listeners) {
  test(
    `an export whose listener fails at every report writes its file in one attempt ${control}`,
    { skip },
    async () => {
      const files = privateStorage();
      const { editor, bridge } = await soundSession(2);
      const exported = bridge.startExport(sound);
      exported.subscribe(fails(throwing, (p) => p.phase !== "preparing"));
      const artifact = await exported.result;
      assert.equal(exported.attempts.length, 1);
      assert.deepEqual(
        [...files.values()].map((bytes) => bytes.byteLength),
        [artifact.file.size],
      );
      assert.ok(artifact.file.size > 2 * 48_000 * 4);
      await artifact.release();
      await bridge.dispose();
      editor.dispose();
    },
  );

  test(
    `an asset listener that fails once does not block the asset's proxy ${control}`,
    { skip },
    async () => {
      const editor = createEditor();
      const bridge = createBrowserBridge({
        editor,
        audio: false,
        assetDecisions: await engineWasm(),
        mediaAdapter: {
          async stage(file) {
            return {
              runtime: { id: "clip", kind: "video", name: file.name, file },
              description: {},
              fingerprint: { content_sha256: "a".repeat(64), byte_length: 10 },
              dispose() {},
            };
          },
        },
        proxyStore: {
          recipe: RECIPE,
          hold: async () => ({ release: async () => {} }),
          find: async () => null,
          generate: async (_file, made_from) => ({
            record: { made_from, recipe: RECIPE, width: 32, height: 18 },
            file: new File(["proxy"], "clip.proxy.mp4"),
          }),
        },
      });
      await bridge.importFiles([new File(["video"], "clip.mp4")]);
      let calls = 0;
      bridge.subscribeAssets(() => {
        calls += 1;
        if (throwing && calls === 1) throw new Error("listener");
      });
      await bridge.generateProxy("clip");
      assert.deepEqual(bridge.proxyStatus("clip"), {
        available: true,
        outdated: false,
        generating: null,
        reading: "original",
      });
      await bridge.dispose();
      editor.dispose();
    },
  );

  test(
    `an export's listener that fails at "cancelling" does not stop dispose() ${control}`,
    { skip },
    async () => {
      privateStorage();
      const { editor, bridge } = await soundSession(60);
      const exported = bridge.startExport(sound);
      exported.subscribe(fails(throwing, (p) => p.phase === "cancelling"));
      await reaches(exported, 0.1);
      const { result } = exported;
      const ended = outcomeOf(result);
      await bridge.dispose();
      assert.equal((await ended).error, "cancelled");
      assert.equal(bridge.resourceCount, 0);
      editor.dispose();
    },
  );
}

test("a session listener that throws does not stop the others or the command", () => {
  const editor = createEditor();
  let heard = 0;
  editor.subscribe(() => {
    throw new Error("listener");
  });
  editor.subscribe(() => {
    heard += 1;
  });
  const renamed = editor.dispatch({
    type: "project.update",
    patch: { name: "Renamed" },
  });
  assert.equal(renamed.ok, true);
  assert.equal(heard, 1);
  assert.equal(editor.document.project.name, "Renamed");
  editor.dispose();
});

const marked = (editor, id) =>
  assert.ok(
    editor.dispatch({ type: "marker.add", marker: { id, time: 0, name: id } })
      .ok,
  );

test("each subscription of one listener is called, and ends on its own", async () => {
  const editor = createEditor();
  let calls = 0;
  const count = () => {
    calls += 1;
  };
  const [first, second] = [editor.subscribe(count), editor.subscribe(count)];
  marked(editor, "a");
  assert.equal(calls, 2);
  first();
  first();
  marked(editor, "b");
  assert.equal(calls, 3);
  second();
  marked(editor, "c");
  assert.equal(calls, 3);

  let reports = 0;
  const exported = job({
    run: async (_document, _signal, progress) => {
      progress({ phase: "rendering", fraction: 0.5 });
      return { kind: "blob" };
    },
  });
  const halves = (progress) => {
    if (progress.fraction === 0.5) reports += 1;
  };
  exported.subscribe(halves)();
  exported.subscribe(halves);
  exported.subscribe(halves);
  await exported.result;
  assert.equal(reports, 2);
});

test("a listener is not called after it unsubscribed or the session ended, and one added meanwhile waits for the next change", async () => {
  const editor = createEditor();
  const calls = [];
  const ending = editor.subscribe(() => {
    removed();
    ending();
    editor.subscribe(() => calls.push("added"));
  });
  const removed = editor.subscribe(() => calls.push("removed"));
  editor.subscribe(() => calls.push("kept"));
  marked(editor, "a");
  assert.deepEqual(calls, ["kept"]);
  marked(editor, "b");
  assert.deepEqual(calls, ["kept", "kept", "added"]);

  const ended = createEditor();
  let after = 0;
  ended.subscribe(() => void ended.dispose());
  ended.subscribe(() => {
    after += 1;
  });
  marked(ended, "a");
  assert.equal(after, 0);
});

test("a bridge's listeners are subscriptions too", { skip }, async () => {
  const editor = createEditor();
  const proxyStore = { find: async () => null, remove: async () => [] };
  const bridge = createBrowserBridge({ editor, audio: false, proxyStore });
  let calls = 0;
  const count = () => {
    calls += 1;
  };
  const first = bridge.subscribeAssets(count);
  const second = bridge.subscribeAssets(count);
  first();
  await bridge.removeProxies(["a".repeat(64)]);
  const once = calls;
  second();
  await bridge.removeProxies(["a".repeat(64)]);
  assert.ok(once > 0);
  assert.equal(calls, once);
  await bridge.dispose();
  await editor.dispose();
});
