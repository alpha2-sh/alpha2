import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  FRAMES,
  HEIGHT,
  WIDTH,
  diskFiles,
  encoder,
  hashA,
  made_from,
  origin,
  original,
} from "./support/proxy-media.mjs";
import { testUnless, wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);
const { createBrowserBridge } = skip
  ? {}
  : await import("../dist/browser/index.js");
const { installProxyWorker } = await import("../dist/browser/proxy-worker.js");
const wasm = skip ? null : await import("alpha2/wasm");
wasm?.initSync({
  module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
});
const { ProxyStore } = skip
  ? {}
  : await import("../dist/browser/runtime/proxies.js");

function fakeWorkers({ handle = () => true } = {}) {
  const made = [];
  const factory = () => {
    const worker = {
      posted: [],
      lifeLock: null,
      answered: [],
      terminated: false,
      onmessage: null,
      onerror: null,
      terminate() {
        worker.terminated = true;
        scope.onmessage({ data: { type: "cancel" } });
      },
      postMessage(message) {
        worker.posted.push(message.type);
        worker.lifeLock ??= message.lifeLock;
        if (handle(message, worker) === false) return;
        setTimeout(() => {
          if (!worker.terminated) scope.onmessage({ data: message });
        });
      },
    };
    const scope = {
      onmessage: null,
      postMessage(message) {
        if (worker.terminated) return;
        worker.answered.push(message.type);
        setTimeout(() => worker.onmessage?.({ data: message }));
      },
    };
    installProxyWorker(scope);
    made.push(worker);
    return worker;
  };
  return { made, factory };
}

function atPicture(t, count, run) {
  encoder.encoded = 0;
  encoder.onEncode = () => {
    if (encoder.encoded === count) run();
    return new Promise((resolve) => setImmediate(resolve));
  };
  t.after(() => {
    encoder.onEncode = () => {};
  });
}

test("a proxy is converted in the worker the factory makes, and the page keeps it", async (t) => {
  const opfs = origin();
  t.after(opfs.close);
  const { made, factory } = fakeWorkers();
  const store = new ProxyStore({ workerFactory: factory });
  const progress = [];
  const found = await store.generate(await original(60), made_from(hashA), {
    onProgress: (fraction) => progress.push(fraction),
  });
  assert.equal(made.length, 1);
  assert.deepEqual(made[0].posted, ["convert"]);
  assert.equal(made[0].answered.at(-1), "converted");
  assert.equal(made[0].terminated, true);
  assert.equal(progress.at(-1), 1);
  assert.deepEqual(opfs.files(), [`${hashA}.json`, `${hashA}.mp4`]);
  assert.ok(diskFiles.has(found.file));
  assert.deepEqual([found.record.width, found.record.height], [WIDTH, HEIGHT]);

  await store.generate(await original(60), made_from(hashA));
  assert.equal(made.length, 1);
});

test("a proxy a worker made in memory is kept by the page", async (t) => {
  const opfs = origin({ writable: false });
  t.after(opfs.close);
  const { made, factory } = fakeWorkers();
  const store = new ProxyStore({ workerFactory: factory });
  const found = await store.generate(await original(30), made_from(hashA));
  assert.equal(made[0].answered.at(-1), "converted");
  assert.equal((await store.find(hashA)).file, found.file);
  assert.deepEqual(opfs.files(), []);
});

test("a cancelled proxy ends its worker with the signal's reason and leaves nothing behind", async (t) => {
  const opfs = origin();
  t.after(opfs.close);
  const { made, factory } = fakeWorkers();
  const controller = new AbortController();
  atPicture(t, 100, () => controller.abort(new Error("panel closed")));
  await assert.rejects(
    new ProxyStore({ workerFactory: factory }).generate(
      await original(),
      made_from(hashA),
      { signal: controller.signal },
    ),
    { message: "panel closed" },
  );
  assert.deepEqual(made[0].posted, ["convert", "cancel"]);
  assert.equal(made[0].terminated, true);
  assert.ok(encoder.encoded < FRAMES);
  assert.deepEqual(opfs.files(), []);
});

test("a worker that does not answer a cancel is terminated and its file removed once unlocked", async (t) => {
  const opfs = origin();
  t.after(opfs.close);
  const { made, factory } = fakeWorkers({
    handle: ({ type }) => type !== "cancel",
  });
  let locked = 2;
  const { storage } = globalThis.navigator;
  const getDirectory = storage.getDirectory;
  storage.getDirectory = async () => {
    const root = await getDirectory();
    return {
      async getDirectoryHandle(...args) {
        const directory = await root.getDirectoryHandle(...args);
        const { removeEntry } = directory;
        directory.removeEntry = async (name) => {
          if (name.endsWith(".part") && made[0]?.terminated && locked-- > 0)
            throw new DOMException("locked", "NoModificationAllowedError");
          return removeEntry(name);
        };
        return directory;
      },
    };
  };
  const controller = new AbortController();
  atPicture(t, 10, () => controller.abort(new Error("panel closed")));
  encoder.hang = () => encoder.encoded > 10;
  t.after(() => {
    encoder.hang = () => false;
  });
  await assert.rejects(
    new ProxyStore({ workerFactory: factory, stallMs: 3000 }).generate(
      await original(60),
      made_from(hashA),
      { signal: controller.signal },
    ),
    { message: "panel closed" },
  );
  assert.equal(made[0].terminated, true);
  assert.ok(locked < 0);
  assert.deepEqual(
    opfs.files().filter((name) => !name.endsWith(".crswap")),
    [],
  );
});

for (const [name, factory] of [
  [
    "whose factory throws",
    () => {
      throw new Error("no workers here");
    },
  ],
  [
    "whose script does not load",
    fakeWorkers({
      handle: (_message, worker) => {
        setTimeout(() => worker.onerror?.({ preventDefault() {} }));
        return false;
      },
    }).factory,
  ],
])
  test(`a worker ${name} leaves the proxy to the page's thread`, async (t) => {
    const opfs = origin();
    t.after(opfs.close);
    const found = await new ProxyStore({ workerFactory: factory }).generate(
      await original(30),
      made_from(hashA),
    );
    assert.equal(found.record.width, WIDTH);
    assert.deepEqual(opfs.files(), [`${hashA}.json`, `${hashA}.mp4`]);
  });

test("a worker that ends while it converts fails the proxy and leaves nothing behind", async (t) => {
  const opfs = origin();
  t.after(opfs.close);
  const { made, factory } = fakeWorkers();
  atPicture(t, 10, () => {
    setTimeout(() =>
      made[0].onerror({ preventDefault() {}, message: "out of memory" }),
    );
  });
  encoder.hang = () => encoder.encoded > 10;
  t.after(() => {
    encoder.hang = () => false;
  });
  await assert.rejects(
    new ProxyStore({ workerFactory: factory, stallMs: 300 }).generate(
      await original(60),
      made_from(hashA),
    ),
    { code: "proxy_worker_failed", message: /out of memory/ },
  );
  assert.equal(made.length, 1);
  assert.equal(made[0].terminated, true);
  assert.deepEqual(
    opfs.files().filter((name) => !name.endsWith(".crswap")),
    [],
  );
});

test("a worker that dies without a word fails the proxy, and the next one is made", async (t) => {
  const opfs = origin();
  t.after(opfs.close);
  const { made, factory } = fakeWorkers();
  atPicture(t, 10, () =>
    setTimeout(() => globalThis.navigator.locks.endHolderOf(made[0].lifeLock)),
  );
  encoder.hang = () => made.length === 1 && encoder.encoded > 10;
  t.after(() => {
    encoder.hang = () => false;
  });
  const store = new ProxyStore({ workerFactory: factory, stallMs: 1_000 });
  await assert.rejects(store.generate(await original(60), made_from(hashA)), {
    code: "proxy_worker_failed",
    message: /it ended/,
  });
  assert.equal(made[0].terminated, true);
  await store.generate(await original(30), made_from(hashA));
  assert.equal(made.length, 2);
  assert.equal(globalThis.navigator.locks.waiting, 0);
});

test("a refusal in the worker keeps its code and comes once its file is removed", async (t) => {
  const opfs = origin();
  t.after(opfs.close);
  const { factory } = fakeWorkers();
  const { storage } = globalThis.navigator;
  const getDirectory = storage.getDirectory;
  storage.getDirectory = async () => {
    const root = await getDirectory();
    return {
      async getDirectoryHandle(...args) {
        const directory = await root.getDirectoryHandle(...args);
        const { removeEntry } = directory;
        directory.removeEntry = async (name) => {
          await new Promise((resolve) => setTimeout(resolve, 50));
          return removeEntry(name);
        };
        return directory;
      },
    };
  };
  encoder.encoded = 0;
  encoder.hang = () => encoder.encoded > 8;
  t.after(() => {
    encoder.hang = () => false;
  });
  await assert.rejects(
    new ProxyStore({ workerFactory: factory, stallMs: 200 }).generate(
      await original(60),
      made_from(hashA),
    ),
    (error) => error.code === "proxy_stalled" && error.operation === "proxy",
  );
  assert.deepEqual(opfs.files(), []);
});

test("a proxy the engine would not read in place of its original is refused and not kept", async (t) => {
  const opfs = origin();
  t.after(opfs.close);
  const { factory } = fakeWorkers();
  const store = new ProxyStore({ workerFactory: factory });
  const unlike = {
    ...made_from(hashA),
    duration_ticks: 360_000,
    streams: {
      video: {
        width: WIDTH * 2,
        height: HEIGHT,
        frame_rate: { num: 25, den: 1 },
      },
    },
  };
  await assert.rejects(store.generate(await original(30), unlike), (error) => {
    assert.equal(error.code, "unsupported_media");
    assert.match(error.message, /frame rate, duration, aspect/);
    assert.deepEqual(error.details, {
      mismatches: ["frame_rate", "duration", "aspect"],
    });
    return true;
  });
  assert.deepEqual(opfs.files(), []);
  assert.equal(await store.find(hashA), null);
});

test("disposing the bridge ends the worker its proxy is made in and leaves nothing behind", async (t) => {
  const opfs = origin();
  t.after(opfs.close);
  const { createEditor } = await import("../dist/index.js");
  const { made, factory } = fakeWorkers();
  const editor = createEditor();
  t.after(() => editor.dispose());
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions: wasm,
    runtimeAssets: { proxyWorkerFactory: factory },
    mediaAdapter: {
      stage: async (file) => ({
        runtime: {
          id: file.name,
          kind: "video",
          file,
          width: WIDTH,
          height: HEIGHT,
        },
        description: {},
        fingerprint: made_from(hashA),
        dispose() {},
      }),
    },
  });
  const {
    assetIds: [id],
  } = await bridge.importFiles([await original()]);
  let disposed;
  atPicture(t, 50, () => {
    disposed = bridge.dispose();
  });
  await assert.rejects(bridge.generateProxy(id));
  await disposed;
  assert.equal(made.length, 1);
  assert.equal(made[0].terminated, true);
  assert.deepEqual(opfs.files(), []);
});
