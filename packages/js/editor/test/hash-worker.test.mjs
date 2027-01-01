// Workers are faked here: the entry's handler runs in this thread, with messages crossing as tasks.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { sha256Blob } from "alpha2/assets";

import { FakeLocks } from "./support/fake-locks.mjs";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const root = resolve(import.meta.dirname, "..", "..", "..", "..");
const skip = wasmSkip(import.meta.url);
const { createMediaAdapter, hashInWorker, installHashWorker } = skip
  ? {}
  : await import("../dist/browser/index.js");

/** A fake hash worker; `broken` never loads its script, `answer` replaces what it posts back. */
function fakeWorker({ broken = false, answer } = {}) {
  const worker = {
    posted: [],
    lifeLock: null,
    terminated: false,
    onmessage: null,
    onerror: null,
    terminate() {
      worker.terminated = true;
    },
    postMessage(message) {
      worker.posted.push(message.type);
      worker.lifeLock = message.lifeLock;
      if (broken) {
        setTimeout(() =>
          worker.onerror?.({ preventDefault() {}, message: undefined }),
        );
        return;
      }
      setTimeout(() => scope.onmessage({ data: message }));
    },
  };
  const scope = {
    onmessage: null,
    postMessage(message) {
      if (worker.terminated) return;
      setTimeout(() =>
        worker.onmessage?.({ data: answer?.(message) ?? message }),
      );
    },
  };
  installHashWorker(scope);
  return worker;
}

const bytes = new Uint8Array(3 * 1024 * 1024).map((_, index) => index * 7);
const file = new File([bytes], "clip.mov");

test(
  "a file is hashed in the worker the factory makes, and the worker ends with the hash",
  { skip },
  async () => {
    const expected = await sha256Blob(file);
    const workers = [];
    const progress = [];
    const sha256 = await hashInWorker(
      () => {
        const worker = fakeWorker();
        workers.push(worker);
        return worker;
      },
      file,
      { onProgress: (read) => progress.push(read) },
    );
    assert.equal(sha256, expected);
    assert.equal(workers.length, 1);
    assert.deepEqual(workers[0].posted, ["hash"]);
    assert.equal(workers[0].terminated, true);
    assert.equal(progress.at(-1), file.size);
  },
);

test(
  "a cancelled hash terminates its worker and rejects with the reason",
  { skip },
  async () => {
    const controller = new AbortController();
    let worker;
    const pending = hashInWorker(
      () =>
        (worker = fakeWorker({
          answer: () => ({ type: "progress", bytes: 1 }),
        })),
      file,
      { signal: controller.signal },
    );
    controller.abort(new Error("import cancelled"));
    await assert.rejects(pending, { message: "import cancelled" });
    assert.equal(worker.terminated, true);
  },
);

test(
  "a worker that cannot start leaves the hash to the page's thread",
  { skip },
  async () => {
    assert.equal(
      await hashInWorker(() => fakeWorker({ broken: true }), file),
      await sha256Blob(file),
    );
  },
);

test(
  "the default adapter hashes an imported file in the worker the host provides",
  { skip },
  async () => {
    const wasm = await import("alpha2/wasm");
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const fromWorker = "f".repeat(64);
    let made = 0;
    const adapter = createMediaAdapter({
      hashWorkerFactory: () => {
        made += 1;
        return fakeWorker({
          answer: (message) =>
            message.type === "hashed"
              ? { type: "hashed", sha256: fromWorker }
              : message,
        });
      },
    });
    const grade = readFileSync(
      join(root, "tests", "corpus", "parity-grade.cube"),
    );
    const staged = await adapter.stage(
      new File([grade], "Grade.cube"),
      new AbortController().signal,
    );
    assert.equal(made, 1);
    assert.equal(staged.fingerprint.content_sha256, fromWorker);
    staged.dispose();
  },
);

function withLocks(t) {
  const locks = new FakeLocks();
  const own = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { locks },
  });
  t.after(() => Object.defineProperty(globalThis, "navigator", own));
  return locks;
}

const passed = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

test("a hash whose worker dies is made on the page", { skip }, async (t) => {
  const locks = withLocks(t);
  const reading = Promise.withResolvers();
  let worker;
  const pending = hashInWorker(
    () =>
      (worker = fakeWorker({
        answer: (message) =>
          message.type === "hashed" ? { type: "progress", bytes: 1 } : message,
      })),
    file,
    { onProgress: () => reading.resolve() },
  );
  await reading.promise;
  await passed(50);
  assert.equal(worker.terminated, false);
  locks.endHolderOf(worker.lifeLock);
  assert.equal(await pending, await sha256Blob(file));
  assert.equal(worker.terminated, true);
});

test(
  "a hash that ends stops waiting for its worker's death",
  { skip },
  async (t) => {
    const locks = withLocks(t);
    assert.equal(
      await hashInWorker(() => fakeWorker(), file),
      await sha256Blob(file),
    );
    assert.equal(locks.waiting, 0);
  },
);

test(
  "a worker that never starts leaves the hash to the page after 30 s, one that started does not",
  { skip },
  async (t) => {
    t.mock.timers.enable({ apis: ["setInterval"] });
    let now = 0;
    t.mock.method(performance, "now", () => now);
    const wait = (ms) => {
      for (let waited = 0; waited < ms; waited += 250) {
        now += 250;
        t.mock.timers.tick(250);
      }
    };
    const silentWorker = () => {
      const worker = {
        terminated: false,
        postMessage() {},
        terminate() {
          worker.terminated = true;
        },
      };
      return worker;
    };
    const silent = silentWorker();
    const pending = hashInWorker(() => silent, file);
    wait(29_000);
    assert.equal(silent.terminated, false);
    wait(2_000);
    assert.equal(silent.terminated, true);
    assert.equal(await pending, await sha256Blob(file));

    const controller = new AbortController();
    const started = silentWorker();
    const running = hashInWorker(() => started, file, {
      signal: controller.signal,
    });
    started.onmessage({ data: { type: "started", held: false } });
    wait(60_000);
    assert.equal(started.terminated, false);
    controller.abort(new Error("stopped"));
    await assert.rejects(running, { message: "stopped" });
  },
);

test(
  "a request that cannot be sent ends the worker and the listening for an abort",
  { skip },
  async () => {
    let terminated = 0;
    const controller = new AbortController();
    const removed = [];
    const { removeEventListener } = controller.signal;
    controller.signal.removeEventListener = function (type, ...rest) {
      removed.push(type);
      return removeEventListener.call(this, type, ...rest);
    };
    await assert.rejects(
      hashInWorker(
        () => ({
          postMessage() {
            throw new DOMException("no clone", "DataCloneError");
          },
          terminate() {
            terminated += 1;
          },
        }),
        file,
        { signal: controller.signal },
      ),
      { name: "DataCloneError" },
    );
    assert.equal(terminated, 1);
    assert.deepEqual(removed, ["abort"]);
  },
);
