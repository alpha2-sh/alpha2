import { FakeCanvas } from "./support/preview-stubs.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { createEditor, createEmptyDocument } from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const RECIPE = "now";

const skip = wasmSkip(import.meta.url);
const { createBrowserBridge, createProxyStore } = skip
  ? {}
  : await import("../dist/browser/index.js");
const { RangeFile } = await import("../dist/browser/runtime/range-file.js");

async function engineWasm() {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const HASH = "a".repeat(64);
const fingerprint = { content_sha256: HASH, byte_length: 10 };
const PROXY_BYTES = Uint8Array.from({ length: 5000 }, (_, i) => i & 255);

async function proxyServer() {
  const requests = [];
  const server = createServer((request, response) => {
    requests.push(request.url);
    const range = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range ?? "");
    if (request.url !== `/${HASH}.mp4` || !range)
      return void response.writeHead(404).end();
    const last = Math.min(Number(range[2]), PROXY_BYTES.length - 1);
    response
      .writeHead(206, {
        "content-type": "video/mp4",
        "content-range": `bytes ${range[1]}-${last}/${PROXY_BYTES.length}`,
      })
      .end(PROXY_BYTES.subarray(Number(range[1]), last + 1));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    requests,
    url: (name) => `http://127.0.0.1:${server.address().port}/${name}`,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

/** A store of an application, which keeps its proxies on disk and answers with `fileOf(hash)`. */
function applicationStore(fileOf) {
  const kept = new Map();
  const seen = { generated: [], removedWhileHeld: [], holds: 0, released: 0 };
  return {
    seen,
    kept,
    store: {
      recipe: RECIPE,
      async find(hash) {
        return kept.get(hash) ?? null;
      },
      async hold() {
        seen.holds += 1;
        return {
          release: () => {
            seen.released += 1;
          },
        };
      },
      async generate(file, madeFrom, options) {
        seen.generated.push({ file, madeFrom, options });
        options.onProgress?.(0.5);
        const proxy = {
          record: {
            made_from: madeFrom,
            recipe: RECIPE,
            width: 32,
            height: 18,
          },
          file: fileOf(madeFrom.content_sha256),
        };
        kept.set(madeFrom.content_sha256, proxy);
        return proxy;
      },
      async list() {
        return [...kept.keys()].map((hash) => ({
          hash,
          bytes: PROXY_BYTES.length,
        }));
      },
      async remove(hashes) {
        if (seen.holds !== seen.released) seen.removedWhileHeld.push(...hashes);
        for (const hash of hashes) kept.delete(hash);
        return { removed: [...hashes], inUse: [] };
      },
    },
  };
}

async function session(proxyStore, original) {
  const reported = [];
  const staged = [];
  const editor = createEditor({
    document: createEmptyDocument({ width: 64, height: 36 }),
  });
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions: await engineWasm(),
    proxyStore,
    onError: (error) => reported.push(error),
    mediaAdapter: {
      async stage(file, _signal, options) {
        if (options?.fingerprint === false) staged.push(file);
        return {
          runtime: { id: "clip", kind: "video", file, width: 64, height: 36 },
          description: {},
          ...(options?.fingerprint === false ? {} : { fingerprint }),
          dispose() {},
        };
      },
    },
  });
  await bridge.importFiles([original]);
  const result = editor.dispatch({
    type: "transaction",
    commands: [
      {
        type: "track.add",
        track: { id: "v", kind: "video", name: "V", clips: [] },
      },
      {
        type: "clip.insert",
        trackId: "v",
        clip: {
          id: "c",
          source_id: "clip",
          timeline_range: { start: 0, end: 120000 },
          source_range: { start: 0, end: 120000 },
          time_map: { type: "forward" },
        },
      },
    ],
  });
  assert.ok(result.ok, result.error?.message);
  return { editor, bridge, reported, staged };
}

for (const [given, fileOf] of [
  ["a media reference", (reference) => reference],
  [
    "a range file",
    ({ url, ...fields }) =>
      new RangeFile({ url, size: PROXY_BYTES.length, ...fields }),
  ],
])
  test(
    `an application's proxy store that gives ${given} serves preview, native exports and removal`,
    { skip },
    async () => {
      const server = await proxyServer();
      const { store, seen, kept } = applicationStore((hash) =>
        fileOf({
          url: server.url(`${hash}.mp4`),
          name: `${hash}.mp4`,
          path: `/proxies/${hash}.mp4`,
        }),
      );
      const { editor, bridge, reported, staged } = await session(
        store,
        new File(["original"], "clip.mp4"),
      );
      try {
        await bridge.bindPreview(new FakeCanvas(64, 36));
        await bridge.generateProxy("clip", { longEdge: 32 });
        assert.equal(seen.generated.length, 1);
        assert.equal(seen.generated[0].file.name, "clip.mp4");
        assert.equal(seen.generated[0].madeFrom.content_sha256, HASH);
        assert.equal(seen.generated[0].options.longEdge, 32);
        assert.ok(seen.generated[0].options.signal instanceof AbortSignal);
        assert.equal(seen.generated[0].options.hold, true);
        assert.deepEqual(bridge.proxyStatus("clip"), {
          available: true,
          outdated: false,
          generating: null,
          reading: "original",
        });
        assert.ok(staged[0] instanceof RangeFile);
        assert.equal(staged[0].size, PROXY_BYTES.length);
        assert.deepEqual(await staged[0].bytes(), PROXY_BYTES);

        bridge.setPreviewMedia("proxies");
        assert.equal(await bridge.seek(0), true);
        assert.equal(bridge.proxyStatus("clip").reading, "proxy");
        assert.deepEqual(await bridge.listProxies(), [
          { hash: HASH, bytes: PROXY_BYTES.length },
        ]);
        assert.deepEqual(
          await bridge.nativeAssets(editor.document, { media: "proxies" }),
          [
            {
              id: "clip",
              kind: "proxies",
              path: `/proxies/${HASH}.mp4`,
              name: "clip.proxy.mp4",
              madeFrom: fingerprint,
            },
          ],
        );

        assert.deepEqual(await bridge.removeProxies([HASH]), {
          removed: [HASH],
          inUse: [],
        });
        assert.deepEqual(seen.removedWhileHeld, []);
        assert.equal(kept.size, 0);
        assert.equal(bridge.proxyStatus("clip").available, false);
        assert.equal(bridge.proxyStatus("clip").reading, "original");

        await bridge.generateProxy("clip", { longEdge: 32 });
        assert.equal(seen.holds - seen.released, 1);
        await bridge.dispose();
        assert.equal(seen.holds, seen.released);
        assert.deepEqual(reported, []);
      } finally {
        await bridge.dispose();
        editor.dispose();
        await server.close();
      }
    },
  );

test(
  "a native export receives the bytes of a proxy given by a URL without a path",
  { skip },
  async () => {
    const server = await proxyServer();
    const { store } = applicationStore((hash) => ({
      url: server.url(`${hash}.mp4`),
      name: `${hash}.mp4`,
    }));
    const { editor, bridge } = await session(
      store,
      new File(["original"], "clip.mp4"),
    );
    try {
      await bridge.generateProxy("clip", { longEdge: 32 });
      const [asset] = await bridge.nativeAssets(editor.document, {
        media: "proxies",
      });
      assert.equal(asset.path, undefined);
      assert.deepEqual(
        new Uint8Array(await asset.blob.arrayBuffer()),
        PROXY_BYTES,
      );
    } finally {
      await bridge.dispose();
      editor.dispose();
      await server.close();
    }
  },
);

test(
  "a stored proxy whose URL does not answer is reported once, held by nobody, and preview reads the original",
  { skip },
  async () => {
    const server = await proxyServer();
    const { store, seen, kept } = applicationStore(() => null);
    kept.set(HASH, {
      record: { made_from: fingerprint, recipe: RECIPE, width: 32, height: 18 },
      file: { url: server.url("gone.mp4"), name: "gone.mp4" },
    });
    const { editor, bridge, reported } = await session(
      store,
      new File(["original"], "clip.mp4"),
    );
    try {
      await bridge.bindPreview(new FakeCanvas(64, 36));
      bridge.setPreviewMedia("proxies");
      assert.equal(await bridge.seek(0), true);
      assert.equal(await bridge.seek(60000), true);
      assert.equal(bridge.proxyStatus("clip").reading, "original");
      assert.deepEqual(
        reported.map((error) => [error.code, error.cause?.code]),
        [["proxy_unavailable", "unreadable_media"]],
      );
      assert.equal(seen.holds, seen.released);
    } finally {
      await bridge.dispose();
      editor.dispose();
      await server.close();
    }
  },
);

test(
  "an application can make the built-in store and fall back to it",
  { skip },
  async () => {
    const store = createProxyStore();
    for (const method of ["find", "hold", "generate", "list", "remove"])
      assert.equal(typeof store[method], "function", method);
    assert.equal(await store.find(HASH), null);
    assert.deepEqual(await store.list(), []);
  },
);
