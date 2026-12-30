import assert from "node:assert/strict";
import "./support/preview-stubs.mjs";
import { testUnless, wasmSkip } from "./support/wasm.mjs";

import {
  RangeFile,
  rangeBlocksOf,
} from "../dist/browser/runtime/range-file.js";

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);
const { createWorkerPreview, installEditorWorker } = skip
  ? {}
  : await import("../dist/browser/worker.js");

function channel() {
  const scope = { onmessage: null, postMessage: null };
  const worker = {
    onmessage: null,
    onerror: null,
    terminated: false,
    postMessage(data) {
      queueMicrotask(() => scope.onmessage?.({ data }));
    },
    terminate() {
      worker.terminated = true;
    },
  };
  scope.postMessage = (data) =>
    queueMicrotask(() => worker.onmessage?.({ data }));
  return { scope, worker };
}

const project = (name) => ({
  schema_version: 1,
  id: "p",
  name,
  settings: {
    width: 16,
    height: 16,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48000,
  },
  sources: [],
  timeline: {
    tracks: [
      {
        id: "t",
        name: "Captions",
        kind: "caption",
        clips: [],
        captions: {
          cues: [{ timeline_range: { start: 0, end: 120000 }, text: name }],
        },
      },
    ],
  },
});

const json = (name) => JSON.stringify(project(name));

test("the worker's engine is given the text it was sent and the project it holds", async () => {
  const { scope, worker } = channel();
  const installed = installEditorWorker(scope);
  const preview = createWorkerPreview(worker);
  await preview.ready;
  const [engine] = globalThis.stubEngine.engines.slice(-1);
  const text = JSON.stringify(project("first"), null, 2);
  await preview.replaceProject(text, 1);
  assert.equal(engine.loadedText, text);
  assert.deepEqual(engine.loads, [project("first")]);
  await preview.dispose();
  await installed.dispose();
});

test("a seek sent after a project replacement renders the new project, however long it waited in the queue", async () => {
  const { scope, worker } = channel();
  const installed = installEditorWorker(scope);
  const preview = createWorkerPreview(worker);
  await preview.ready;
  const [engine] = globalThis.stubEngine.engines.slice(-1);
  await preview.replaceProject(json("first"), 1);
  let release;
  const held = new Promise((resolve) => {
    release = resolve;
  });
  globalThis.stubEngine.render = async () => {
    globalThis.stubEngine.render = null;
    await held;
  };
  const first = preview.seek(0);
  await new Promise((resolve) => setTimeout(resolve, 0));
  const replaced = preview.replaceProject(json("second"), 2);
  const second = preview.seek(60000);
  await new Promise((resolve) => setTimeout(resolve, 0));
  release();
  await replaced;
  assert.equal((await first).rendered, true);
  assert.equal((await second).rendered, true);
  assert.equal(engine.renders.at(-1).project.name, "second");
  globalThis.stubEngine.render = async () => {
    globalThis.stubEngine.render = null;
    await new Promise((resolve) => setTimeout(resolve, 5));
  };
  const busy = preview.seek(0);
  const dropped = preview.seek(1);
  await new Promise((resolve) => setTimeout(resolve, 0));
  await preview.cancel();
  const after = preview.seek(2);
  await busy;
  assert.equal((await dropped).rendered, false);
  assert.equal((await after).rendered, true);
  await preview.dispose();
  await installed.dispose();
});

test("only a worker that answers with bitmaps asks for finished pictures", async () => {
  for (const bitmapOutput of [true, false]) {
    const { scope, worker } = channel();
    const installed = installEditorWorker(scope);
    const preview = createWorkerPreview(worker, { bitmapOutput });
    await preview.ready;
    await preview.replaceProject(json("first"), 1);
    let asked;
    globalThis.stubEngine.render = (_engine, _seconds, options) => {
      asked = options.capture;
    };
    await preview.seek(0);
    globalThis.stubEngine.render = null;
    assert.equal(asked, bitmapOutput);
    await preview.dispose();
    await installed.dispose();
  }
});

test("a seek reply carries a new renderer diagnostics sample only, and no bitmap for an unchanged frame", async () => {
  const { scope, worker } = channel();
  const installed = installEditorWorker(scope);
  const preview = createWorkerPreview(worker, { bitmapOutput: true });
  await preview.ready;
  const [engine] = globalThis.stubEngine.engines.slice(-1);
  const loaded = await preview.replaceProject(json("first"), 1);
  // The canvas takes the render size: half the 16x16 document by default.
  assert.deepEqual(loaded.renderSize, [8, 8]);
  assert.deepEqual([engine.canvas.width, engine.canvas.height], [8, 8]);
  engine.lastDiagnostics = { host: { renders: 1 } };
  const first = await preview.seek(0);
  assert.deepEqual(first.engineDiagnostics, { host: { renders: 1 } });
  assert.equal(first.unchanged, false);
  assert.ok(first.bitmap, "a drawn frame comes as a bitmap");
  const second = await preview.seek(4000);
  assert.equal(
    second.engineDiagnostics,
    undefined,
    "the same sample is not sent again",
  );
  globalThis.stubEngine.unchanged = () => true;
  try {
    const same = await preview.seek(8000);
    assert.deepEqual([same.rendered, same.unchanged], [true, true]);
    assert.equal(same.bitmap, undefined);
  } finally {
    globalThis.stubEngine.unchanged = null;
  }
  const scaled = await preview.setPreviewScale(1);
  assert.deepEqual(scaled.renderSize, [16, 16]);
  assert.deepEqual([engine.canvas.width, engine.canvas.height], [16, 16]);
  await preview.setPreviewShutterSamples(2);
  assert.equal(engine.previewShutterSamples, 2);
  await preview.setPreviewShutterSamples(null);
  assert.equal(engine.previewShutterSamples, null);
  await preview.setTracing({ passTiming: true, traceUploads: true });
  assert.equal(engine.passTiming, true);
  assert.equal(engine.traceUploads, true);
  await preview.setTracing({ passTiming: false });
  assert.deepEqual([engine.passTiming, engine.traceUploads], [false, true]);
  await preview.dispose();
  await installed.dispose();
});

test("a worker entry evaluated again while init loads the engine keeps the first handler", async () => {
  const { scope, worker } = channel();
  const installed = installEditorWorker(scope);
  let again;
  globalThis.stubEngine.start = async () => {
    globalThis.stubEngine.start = null;
    again = installEditorWorker(scope);
  };
  const preview = createWorkerPreview(worker);
  await preview.ready;
  assert.equal(again, installed);
  const reply = await preview.replaceProject(json("after"), 1);
  assert.deepEqual(reply.renderSize, [8, 8]);
  await preview.dispose();
  await installed.dispose();
  assert.notEqual(installEditorWorker(scope), installed);
});

test("an error reply that cannot be posted is replaced by a plain one and later requests are still answered", async () => {
  const posted = [];
  let failNextError = true;
  const scope = {
    onmessage: null,
    postMessage(message) {
      if (!message.ok && failNextError) {
        failNextError = false;
        throw new DOMException(
          "the reply could not be cloned",
          "DataCloneError",
        );
      }
      posted.push([message.requestId, message.ok, message.error?.code]);
    },
  };
  const installed = installEditorWorker(scope);
  const send = (type, requestId) =>
    scope.onmessage({
      data: {
        type,
        sessionId: "s",
        revision: 0,
        requestId,
        runtimeAssets: {},
        width: 16,
        height: 16,
      },
    });
  send("init", 1);
  send("no-such-request", 2);
  send("cancel", 3);
  send("set-preview-scale", 4);
  for (let i = 0; i < 100 && posted.length < 4; i++)
    await new Promise((resolve) => setTimeout(resolve, 2));
  assert.deepEqual(posted, [
    [1, true, undefined],
    [2, false, "worker_error"],
    [3, true, undefined],
    [4, true, undefined],
  ]);
  await installed.dispose();
});

/** A worker that answers nothing, recording what it was sent. */
function silentWorker() {
  const worker = {
    requests: [],
    onmessage: null,
    onerror: null,
    onmessageerror: null,
    terminated: false,
    postMessage(message) {
      worker.requests.push(message.type);
    },
    terminate() {
      worker.terminated = true;
    },
  };
  return worker;
}

test("disposing a preview whose worker never answers terminates it within a second", async () => {
  const worker = silentWorker();
  const preview = createWorkerPreview(worker);
  preview.ready.catch(() => {});
  const seeking = preview.seek(0);
  seeking.catch(() => {});
  const started = performance.now();
  await preview.dispose();
  assert.ok(performance.now() - started < 1500);
  assert.ok(worker.terminated);
  assert.deepEqual(worker.requests, ["init", "dispose"]);
  await assert.rejects(seeking);
  await assert.rejects(preview.seek(0));
});

test("a worker error fails pending and later calls at once", async () => {
  for (const event of ["onerror", "onmessageerror"]) {
    const worker = silentWorker();
    const preview = createWorkerPreview(worker);
    preview.ready.catch(() => {});
    worker[event]({ message: "the worker script failed" });
    await assert.rejects(preview.ready);
    const before = worker.requests.length;
    await assert.rejects(
      preview.cancel(),
      /the worker script failed|could not/,
    );
    assert.equal(worker.requests.length, before, event);
    await preview.dispose();
  }
});

test("a request's deadline starts when the requests before it are answered", async () => {
  const worker = silentWorker();
  const sent = [];
  worker.postMessage = (message) => sent.push(message);
  const answer = ({ requestId, sessionId, revision }) =>
    worker.onmessage({ data: { requestId, sessionId, revision, ok: true } });
  const after = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const preview = createWorkerPreview(worker, { requestTimeoutMs: 1000 });
  const behind = preview.cancel();
  await after(600);
  answer(sent[0]);
  await preview.ready;
  await after(600);
  answer(sent[1]);
  await behind;
  await preview.dispose();
});

test("a request unanswered past its active-time deadline fails the worker with a fatal timeout", async () => {
  const worker = silentWorker();
  const preview = createWorkerPreview(worker, { requestTimeoutMs: 300 });
  await assert.rejects(
    preview.ready,
    (error) => error.code === "worker_timeout" && error.fatal === true,
  );
  const before = worker.requests.length;
  await assert.rejects(
    preview.cancel(),
    (error) => error.code === "worker_timeout",
  );
  assert.equal(worker.requests.length, before);
  await preview.dispose();
  assert.ok(worker.terminated);
});

test(
  "a caption track whose cues come from words loads in the worker",
  { skip },
  async () => {
    const { scope, worker } = channel();
    const installed = installEditorWorker(scope);
    const preview = createWorkerPreview(worker);
    await preview.ready;
    const words = project("words");
    words.data = [
      {
        id: "w",
        kind: "words",
        anchor: { type: "timeline" },
        words: [{ start: 0, end: 120000, text: "Hello" }],
      },
    ];
    words.timeline.tracks.unshift({
      id: "c",
      name: "Words",
      kind: "caption",
      clips: [],
      captions: { from_words: { data: "w", max_chars: 32 } },
    });
    await preview.replaceProject(JSON.stringify(words), 1);
    await preview.dispose();
    await installed.dispose();
  },
);

test("a file's blocks stay readable in the page that warms the worker with them, and go in both once it is removed", async () => {
  const { scope, worker } = channel();
  const post = worker.postMessage;
  const sent = [];
  worker.postMessage = (data, transfer = []) => {
    sent.push(transfer);
    post(structuredClone(data, { transfer }));
  };
  const installed = installEditorWorker(scope);
  const preview = createWorkerPreview(worker);
  await preview.ready;
  const file = new RangeFile({
    url: "https://media.test/clip.mp4",
    name: "clip.mp4",
    size: 1_000,
  });
  const bytes = new Uint8Array(1_000);
  await preview.warmFile(file, { blocks: [{ index: 0, bytes }] });
  assert.equal(bytes.length, 1_000);
  assert.deepEqual(
    rangeBlocksOf(file).map(({ index }) => index),
    [0],
  );
  await preview.dropFile(file);
  assert.deepEqual(rangeBlocksOf(file), []);
  await preview.dispose();
  await installed.dispose();
});

test("a seek that asks for it hears of the frame drawn before its own, unless a later seek was sent", async () => {
  const { scope, worker } = channel();
  const installed = installEditorWorker(scope);
  const preview = createWorkerPreview(worker, { bitmapOutput: true });
  await preview.ready;
  await preview.replaceProject(json("first"), 1);
  const asked = [];
  const closed = [];
  const posted = scope.postMessage;
  scope.postMessage = (data, transfer) => {
    if (data.type === "provisional-frame")
      data.bitmap = { close: () => closed.push(data.requestId) };
    posted(data, transfer);
  };
  globalThis.stubEngine.render = async (_engine, seconds, options) => {
    asked.push([seconds, options.onProvisional !== undefined]);
    options.onProvisional?.({});
    await new Promise((resolve) => setTimeout(resolve, 5));
  };
  try {
    const shown = [];
    const seek = (tick) =>
      preview.seek(tick, { onProvisional: (b) => shown.push([tick, !!b]) });
    await preview.seek(0);
    await seek(120000);
    assert.deepEqual(asked, [
      [0, false],
      [1, true],
    ]);
    assert.deepEqual(shown, [[120000, true]]);
    await Promise.all([seek(0), seek(240000)]);
    assert.deepEqual(shown, [
      [120000, true],
      [240000, true],
    ]);
    assert.equal(closed.length, 1);
  } finally {
    globalThis.stubEngine.render = null;
  }
  await preview.dispose();
  await installed.dispose();
});
