import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import {
  ALL_FORMATS,
  BufferTarget,
  EncodedPacket,
  EncodedPacketSink,
  EncodedVideoPacketSource,
  Input,
  Mp4OutputFormat,
  Output,
} from "mediabunny";
import { sha256Blob } from "alpha2/assets";
import { createEditor } from "../dist/index.js";
import {
  DEFAULT_RANGE_CACHE_BYTES,
  dropRangeBlocks,
  keepRangeBlocks,
  mediaSource,
  RangeFile,
  rangeBlocksOf,
  rangeKeyOf,
  rangeCacheBytes,
  reviveRangeFile,
  setRangeCacheBytes,
  takeRangeBlocksOf,
} from "../dist/browser/runtime/range-file.js";
import { openMediaReference } from "../dist/browser/runtime/media-reference.js";
import {
  runInWorker,
  installExtractWorker,
} from "../dist/browser/extract-worker.js";
import { probeEvidence } from "../dist/browser/runtime/fingerprint.js";
import { FakeLocks } from "./support/fake-locks.mjs";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
if (!skip) {
  const wasm = await import("alpha2/wasm");
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
}
const { createBrowserBridge } = skip
  ? {}
  : await import("../dist/browser/index.js");

const video = new Uint8Array(
  readFileSync(
    join(import.meta.dirname, "../../../../tests/corpus/h264-bt709-copy.mp4"),
  ),
);

async function serve(files, { ranges = true } = {}) {
  const requests = [];
  const server = createServer((request, response) => {
    requests.push(request.headers.range ?? "whole");
    const bytes = files[request.url];
    if (!bytes) return void response.writeHead(404).end();
    const range = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range ?? "");
    if (!ranges || !range)
      return void response
        .writeHead(200, { "content-type": "video/mp4" })
        .end(bytes);
    const first = Number(range[1]);
    const last = Math.min(Number(range[2]), bytes.length - 1);
    response
      .writeHead(206, {
        "content-type": "video/mp4",
        "content-range": `bytes ${first}-${last}/${bytes.length}`,
        "last-modified": "Tue, 24 Nov 2026 10:00:00 GMT",
      })
      .end(bytes.subarray(first, last + 1));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    url: (path) => `http://127.0.0.1:${server.address().port}${path}`,
    requests,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

test(
  "a range file reads, slices and streams the bytes its URL serves",
  { skip },
  async () => {
    const server = await serve({ "/a.mp4": video });
    try {
      const file = await openMediaReference({
        url: server.url("/a.mp4"),
        name: "a.mp4",
      });
      assert.equal(file.size, video.length);
      assert.equal(file.type, "video/mp4");
      assert.equal(file.lastModified, Date.parse("2026-11-24T10:00:00Z"));
      assert.deepEqual(await file.read(10, 20), video.subarray(10, 20));
      const middle = file.slice(100, 300).slice(50, -50);
      assert.equal(middle.size, 100);
      assert.deepEqual(await middle.bytes(), video.subarray(150, 250));
      assert.deepEqual(
        new Uint8Array(await new Response(file.stream()).arrayBuffer()),
        video,
      );
      assert.equal((await file.blob()).size, video.length);
      const cloned = reviveRangeFile(structuredClone(middle));
      assert.ok(cloned instanceof RangeFile);
      assert.deepEqual(await cloned.bytes(), video.subarray(150, 250));
      assert.equal(
        await sha256Blob(file),
        await sha256Blob(new Blob([video])),
        "hashed as its bytes",
      );
      assert.deepEqual(
        await probeEvidence(file),
        await probeEvidence(new Blob([video])),
        "demuxed as its bytes",
      );
    } finally {
      await server.close();
    }
  },
);

const AUDIO_DESCRIPTOR = {
  id: "alpha2.test.blocks",
  version: 1,
  input: { media: "audio", from: ["source"], format: "f32" },
  params_schema: { type: "object" },
  outputs: [{ name: "blocks", kind: "scalars", channels: ["frames"] }],
};

const VIDEO_DESCRIPTOR = {
  ...AUDIO_DESCRIPTOR,
  id: "alpha2.test.frames",
  input: { media: "video", from: ["source"], format: "luma8" },
};

const TIMELINE_DESCRIPTOR = {
  ...AUDIO_DESCRIPTOR,
  id: "alpha2.test.pictures",
  input: { media: "video", from: ["timeline"], format: "luma8" },
};

async function testPluginFiles(descriptor, resources = {}) {
  const binaryen = (await import("binaryen")).default;
  const json = JSON.stringify(descriptor);
  const packed = (BigInt(json.length) << 32n).toString();
  const module = binaryen.parseText(`(module
    (import "alpha2" "emit" (func $emit (param i32 i32) (result i32)))
    (memory (export "memory") 128)
    (data (i32.const 0) "${json.replaceAll('"', "\\22")}")
    (func (export "alpha2_abi") (result i32) i32.const 1)
    (func (export "alpha2_describe") (result i64) i64.const ${packed})
    (func (export "alpha2_alloc") (param i32 i32) (result i32) i32.const 65536)
    (func (export "alpha2_free") (param i32 i32 i32))
    (func (export "alpha2_begin") (param i32 i32) (result i32) i32.const 0)
    (func (export "alpha2_pass") (param i32 i32) (result i32) i32.const 0)
    (func (export "alpha2_video") (param i64 i32 i32 i32 i32 i32) (result i32) i32.const 0)
    (func (export "alpha2_audio") (param i64 i64 i32 i32 i32 i32 i32) (result i32)
      (i32.store8 (i32.const 4096) (i32.const 1))
      (i32.store16 (i32.const 4098) (i32.const 0))
      (i32.store (i32.const 4100) (i32.const 20))
      (i64.store (i32.const 4104) (local.get 0))
      (i32.store (i32.const 4112) (i32.const 1))
      (i32.store (i32.const 4116) (i32.const 0))
      (f32.store (i32.const 4120) (f32.convert_i32_s (local.get 2)))
      (call $emit (i32.const 4096) (i32.const 28)))
    (func (export "alpha2_end") (result i32) i32.const 0))`);
  const artifact = module.emitBinary();
  module.dispose();
  const hex = async (bytes) =>
    Buffer.from(await crypto.subtle.digest("SHA-256", bytes)).toString("hex");
  const pinned = async (url, bytes) => ({
    url,
    sha256: await hex(bytes),
    bytes: bytes.byteLength,
  });
  const manifest = new TextEncoder().encode(
    JSON.stringify({
      id: descriptor.id,
      version: "0.1.0",
      abi: "alpha2-plugin/1",
      kind: "extractor",
      artifacts: [
        {
          target: "wasm32",
          type: "wasm",
          ...(await pinned("m.wasm", artifact)),
        },
      ],
      resources: await Promise.all(
        Object.entries(resources).map(async ([name, bytes]) => ({
          name,
          lazy: true,
          ...(await pinned(name, bytes)),
        })),
      ),
      descriptor,
    }),
  );
  return {
    sha256: await hex(manifest),
    files: { "manifest.json": manifest, "m.wasm": artifact, ...resources },
  };
}

async function testPlugin(wasm, descriptor = AUDIO_DESCRIPTOR) {
  const { loadPlugin } = await import("alpha2/plugins");
  const { sha256, files } = await testPluginFiles(descriptor);
  return loadPlugin(wasm, "https://plugins.test/manifest.json", sha256, {
    fetch: async (url) => new Response(files[new URL(url).pathname.slice(1)]),
  });
}

function fakeExtractWorker() {
  const worker = {
    terminated: false,
    lifeLock: null,
    onmessage: null,
    onerror: null,
    terminate() {
      worker.terminated = true;
    },
    postMessage(message) {
      const data = structuredClone(message);
      worker.lifeLock ??= data.lifeLock;
      setTimeout(() => scope.onmessage({ data }));
    },
  };
  const scope = {
    onmessage: null,
    postMessage(message) {
      if (worker.terminated) return;
      const data = structuredClone(message);
      setTimeout(() => worker.onmessage?.({ data }));
    },
  };
  installExtractWorker(scope);
  return worker;
}

test(
  "the extraction worker reads a referenced source over range requests",
  { skip },
  async () => {
    const wav = new Uint8Array(
      readFileSync(
        join(import.meta.dirname, "../../../../tests/corpus/audio-3.0.wav"),
      ),
    );
    const server = await serve({ "/a.wav": wav });
    try {
      const wasm = await import("alpha2/wasm");
      wasm.initSync({
        module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
      });
      const file = await openMediaReference({
        url: server.url("/a.wav"),
        name: "a.wav",
      });
      const plugin = await testPlugin(wasm);
      const result = await runInWorker(fakeExtractWorker, {
        kind: "extractor",
        plugin,
        project: {
          schema_version: 1,
          id: "p",
          name: "P",
          settings: {
            width: 320,
            height: 180,
            frame_rate: { num: 30, den: 1 },
            sample_rate: 48000,
          },
          sources: [{ id: "a", kind: "audio", locator: "a.wav" }],
          timeline: { tracks: [] },
        },
        request: {
          extractor: AUDIO_DESCRIPTOR.id,
          version: 1,
          input: {
            from: "source",
            source_id: "a",
            range: { start: 0, end: 24000 },
          },
          outputs: { blocks: "blocks" },
        },
        media: { a: file },
        signal: new AbortController().signal,
      });
      assert.ok(result, "ran in the worker");
      const [set] = result.dataSets;
      assert.equal(set.id, "blocks");
      assert.ok(set.times.length > 0);
      assert.ok(server.requests.some((range) => range.startsWith("bytes=")));
    } finally {
      await server.close();
    }
  },
);

test(
  "a decode refusal keeps its facts across the extraction worker",
  { skip },
  async () => {
    const wasm = await import("alpha2/wasm");
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const plugin = await testPlugin(wasm, VIDEO_DESCRIPTOR);
    await assert.rejects(
      runInWorker(fakeExtractWorker, {
        kind: "extractor",
        plugin,
        project: {
          schema_version: 1,
          id: "p",
          name: "P",
          settings: {
            width: 320,
            height: 180,
            frame_rate: { num: 30, den: 1 },
            sample_rate: 48000,
          },
          sources: [{ id: "v", kind: "video", locator: "v.mp4" }],
          timeline: { tracks: [] },
        },
        request: {
          extractor: VIDEO_DESCRIPTOR.id,
          version: 1,
          input: {
            from: "source",
            source_id: "v",
            range: { start: 0, end: 40000 },
          },
          outputs: { blocks: "blocks" },
        },
        media: { v: new Blob([video], { type: "video/mp4" }) },
        signal: new AbortController().signal,
      }),
      (error) => {
        assert.equal(error.code, "DECODE_UNAVAILABLE");
        assert.equal(error.facts.kind, "video");
        assert.match(error.facts.codec, /^avc1/);
        return true;
      },
    );
  },
);

const stillAdapter = {
  async stage(file) {
    const id = `src-${crypto.randomUUID()}`;
    return {
      runtime: { id, kind: "image", name: file.name, file },
      description: { id, kind: "image", name: file.name },
      dispose() {},
    };
  },
};

async function session() {
  const engine = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  engine.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  const editor = createEditor();
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions: engine,
    mediaAdapter: stillAdapter,
  });
  return { editor, bridge };
}

function show(editor, sourceId) {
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
          source_id: sourceId,
          timeline_range: { start: 0, end: 120000 },
          source_range: { start: 0, end: 120000 },
          time_map: { type: "forward" },
        },
      },
    ],
  });
  assert.ok(result.ok, result.error?.message);
}

test(
  "a referenced file imports and relinks by URL, and a native export sends its path",
  { skip },
  async () => {
    const server = await serve({ "/a.mp4": video, "/b.mp4": video });
    const { editor, bridge } = await session();
    try {
      const {
        assetIds: [id],
      } = await bridge.importFiles([
        { url: server.url("/a.mp4"), name: "a.mp4", path: "/media/a.mp4" },
      ]);
      const held = bridge.getAsset(id).file;
      assert.ok(held instanceof RangeFile);
      assert.equal(held.size, video.length);
      show(editor, id);
      await bridge.conform("export_original");
      assert.deepEqual(await bridge.nativeAssets(), [
        { id, kind: "assets", path: "/media/a.mp4", name: "a.mp4" },
      ]);

      await bridge.relink(id, { url: server.url("/b.mp4"), name: "b.mp4" });
      assert.equal(bridge.getAsset(id).file.url, server.url("/b.mp4"));
      const [uploaded] = await bridge.nativeAssets();
      assert.equal(uploaded.path, undefined);
      assert.deepEqual(
        new Uint8Array(await uploaded.blob.arrayBuffer()),
        video,
      );
    } finally {
      await bridge.dispose();
      editor.dispose();
      await server.close();
    }
  },
);

test(
  "a URL that does not answer range requests is refused and nothing is added",
  { skip },
  async () => {
    const server = await serve({ "/a.mp4": video }, { ranges: false });
    const { editor, bridge } = await session();
    try {
      await assert.rejects(
        bridge.importFiles([{ url: server.url("/a.mp4"), name: "a.mp4" }]),
        { code: "unreadable_media", message: /does not answer range/ },
      );
      await assert.rejects(
        bridge.importFiles([{ url: server.url("/gone.mp4"), name: "x.mp4" }]),
        { code: "unreadable_media", message: /answered 404/ },
      );
      assert.equal(Object.keys(editor.document.assets).length, 0);
    } finally {
      await bridge.dispose();
      editor.dispose();
      await server.close();
    }
  },
);

test(
  "cancelling an import of a URL whose range reads stall rejects at once",
  { skip },
  async () => {
    const engine = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    engine.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const editor = createEditor();
    const bridge = createBrowserBridge({
      editor,
      audio: false,
      assetDecisions: engine,
    });
    const realFetch = globalThis.fetch;
    let reads = 0;
    globalThis.fetch = async (_url, init) => {
      if (init?.headers?.range === "bytes=0-0")
        return new Response(new Uint8Array(1), {
          status: 206,
          headers: {
            "content-type": "video/mp4",
            "content-range": "bytes 0-0/1000000",
          },
        });
      reads += 1;
      return new Promise(() => {});
    };
    try {
      const controller = new AbortController();
      const reason = new Error("import cancelled");
      const importing = bridge.importFiles(
        [{ url: "https://media.invalid/clip.mp4", name: "clip.mp4" }],
        { signal: controller.signal },
      );
      importing.catch(() => {});
      await new Promise((resolve) => setTimeout(resolve, 50));
      assert.ok(reads > 0, "a range read is pending");
      controller.abort(reason);
      let timer;
      const outcome = await Promise.race([
        importing.then(
          () => "resolved",
          (error) => error,
        ),
        new Promise((resolve) => {
          timer = setTimeout(() => resolve("still pending"), 1000);
        }),
      ]);
      clearTimeout(timer);
      assert.equal(outcome, reason);
    } finally {
      globalThis.fetch = realFetch;
      await bridge.dispose();
      editor.dispose();
    }
  },
);

test("a range file bound to a signal stops its reads on abort, and its slices keep the signal", async () => {
  const server = await serve({ "/a.mp4": video });
  try {
    const opened = await openMediaReference({
      url: server.url("/a.mp4"),
      name: "a.mp4",
    });
    const controller = new AbortController();
    const bound = opened.withSignal(controller.signal);
    assert.deepEqual(await bound.read(0, 10), video.subarray(0, 10));
    const reason = new Error("stopped");
    controller.abort(reason);
    await assert.rejects(bound.read(0, 10), (error) => error === reason);
    await assert.rejects(bound.slice(5).bytes(), (error) => error === reason);
    assert.deepEqual(
      await bound.withSignal(undefined).read(0, 10),
      video.subarray(0, 10),
    );
    assert.deepEqual(
      await reviveRangeFile(structuredClone(bound)).read(0, 10),
      video.subarray(0, 10),
    );
  } finally {
    await server.close();
  }
});

test(
  "a URL import keeps reading its file after the import's signal aborts",
  { skip },
  async () => {
    const server = await serve({ "/a.mp4": video });
    const { editor, bridge } = await session();
    try {
      const controller = new AbortController();
      const {
        assetIds: [id],
      } = await bridge.importFiles(
        [{ url: server.url("/a.mp4"), name: "a.mp4" }],
        { signal: controller.signal },
      );
      controller.abort(new Error("too late"));
      const held = bridge.getAsset(id).file;
      assert.ok(held instanceof RangeFile);
      assert.deepEqual(await held.read(0, 10), video.subarray(0, 10));
    } finally {
      await bridge.dispose();
      editor.dispose();
      await server.close();
    }
  },
);

test(
  "cancelling a local file import during staging rejects with the reason",
  { skip },
  async () => {
    const editor = createEditor();
    let entered;
    const staging = new Promise((resolve) => (entered = resolve));
    const bridge = createBrowserBridge({
      editor,
      audio: false,
      mediaAdapter: {
        async stage() {
          entered();
          return new Promise(() => {});
        },
      },
    });
    try {
      const controller = new AbortController();
      const importing = bridge.importFiles(
        [new File([video], "clip.mp4", { type: "video/mp4" })],
        { signal: controller.signal },
      );
      importing.catch(() => {});
      await staging;
      const reason = new Error("import cancelled");
      controller.abort(reason);
      await assert.rejects(importing, (error) => error === reason);
      assert.equal(Object.keys(editor.document.assets).length, 0);
    } finally {
      await bridge.dispose();
      editor.dispose();
    }
  },
);

const BLOCK = 256 * 1024;
const settle = () => new Promise((resolve) => setTimeout(resolve, 5));

function fakeRanges(t, { blocks, held = false, lateAborts = false }) {
  const size = blocks * BLOCK;
  const requests = [];
  t.mock.method(globalThis, "fetch", (url, { headers, signal }) => {
    const [first, last] = /(\d+)-(\d+)/
      .exec(headers.range)
      .slice(1)
      .map(Number);
    return new Promise((resolve, reject) => {
      const fail = () => reject(signal.reason);
      const request = {
        url,
        blocks: [Math.floor(first / BLOCK), Math.floor(last / BLOCK)],
        bytes: last - first + 1,
        aborted: false,
        fail,
        reject,
        answer() {
          const bytes = new Uint8Array(last - first + 1);
          for (let at = 0; at < bytes.length; at += 1)
            bytes[at] = Math.floor((first + at) / BLOCK);
          resolve(
            new Response(bytes, {
              status: 206,
              headers: { "content-range": `bytes ${first}-${last}/${size}` },
            }),
          );
        },
      };
      signal?.addEventListener("abort", () => {
        request.aborted = true;
        if (!lateAborts) fail();
      });
      requests.push(request);
      if (!held) request.answer();
    });
  });
  const file = new RangeFile({
    url: `https://media.test/${crypto.randomUUID()}.mp4`,
    name: "long.mp4",
    size,
    lastModified: 1,
  });
  t.after(() => {
    dropRangeBlocks(file);
    setRangeCacheBytes(DEFAULT_RANGE_CACHE_BYTES);
  });
  return { file, requests, read: () => requests.map(({ blocks }) => blocks) };
}

test("a range file keeps the blocks it read, up to the cache's limit, and drops them when told", async (t) => {
  const { file, read } = fakeRanges(t, { blocks: 8 });
  const across = await file.read(BLOCK - 2, BLOCK + 2);
  assert.deepEqual([...across], [0, 0, 1, 1]);
  assert.deepEqual(read(), [[0, 1]]);
  await file.read(10, 20);
  await file
    .withSignal(undefined)
    .slice(BLOCK, 3 * BLOCK)
    .read(0, 10);
  assert.deepEqual(read(), [[0, 1]]);
  setRangeCacheBytes(2 * BLOCK);
  await file.read(0, 1);
  await file.read(5 * BLOCK, 5 * BLOCK + 1);
  assert.equal(rangeCacheBytes(), 2 * BLOCK);
  assert.deepEqual(
    rangeBlocksOf(file).map(({ index }) => index),
    [0, 5],
  );
  await file.read(0, 2 * BLOCK);
  assert.deepEqual(read(), [
    [0, 1],
    [5, 5],
    [1, 1],
  ]);
  dropRangeBlocks(file);
  assert.equal(rangeCacheBytes(), 0);
});

test("a source without the cache reads what it is asked for and keeps nothing", async (t) => {
  const { file, requests } = fakeRanges(t, { blocks: 4 });
  const source = mediaSource(file, { cache: false });
  await source._read(100, 200, 0, file.size);
  assert.equal(rangeCacheBytes(), 0);
  assert.ok(requests.length > 0);
  await mediaSource(file)._read(100, 200, 0, file.size);
  assert.ok(rangeCacheBytes() > 0);
});

test("a file changed at its URL shares no blocks with the one before", async (t) => {
  const { file, read } = fakeRanges(t, { blocks: 2 });
  await file.read(0, 10);
  const changed = new RangeFile({ ...file, version: '"2"' });
  t.after(() => dropRangeBlocks(changed));
  await changed.read(0, 10);
  assert.equal(read().length, 2);
});

test("blocks handed to another realm are read there without a request", async (t) => {
  const { file, read } = fakeRanges(t, { blocks: 2 });
  await file.read(0, 2 * BLOCK);
  const blocks = takeRangeBlocksOf(file);
  assert.equal(rangeCacheBytes(), 0);
  const sent = structuredClone({ file, blocks });
  const received = reviveRangeFile(sent.file);
  keepRangeBlocks(received, sent.blocks);
  assert.equal((await received.read(BLOCK, 2 * BLOCK))[0], 1);
  assert.equal(read().length, 1);
});

test("each import of a URL reads its bytes anew, unless a strong ETag names the same version", async (t) => {
  let served;
  t.mock.method(
    globalThis,
    "fetch",
    async () =>
      new Response(new Uint8Array(1), {
        status: 206,
        headers: {
          "content-range": "bytes 0-0/9",
          ...(served && { etag: served }),
        },
      }),
  );
  const imported = async (etag) => {
    served = etag;
    const url = "https://media.test/clip.mp4";
    const file = await openMediaReference({ url, lastModified: 1 });
    assert.equal(rangeKeyOf(file.withSignal(undefined)), rangeKeyOf(file));
    assert.equal(
      rangeKeyOf(reviveRangeFile(structuredClone(file.slice(2, 4)))),
      rangeKeyOf(file),
    );
    return rangeKeyOf(file);
  };
  for (const etag of [undefined, 'W/"1"'])
    assert.notEqual(await imported(etag), await imported(etag));
  assert.equal(await imported('"1"'), await imported('"1"'));
  assert.notEqual(await imported('"1"'), await imported('"2"'));
});

test("media read in order off a URL takes as few requests with the block cache as without", async (t) => {
  const { mediaSource: sourceOf } = await import(
    new URL("./media-source.js", import.meta.resolve("alpha2"))
  );
  const output = new Output({
    format: new Mp4OutputFormat({ fastStart: "in-memory" }),
    target: new BufferTarget(),
  });
  const packets = new EncodedVideoPacketSource("vp8");
  output.addVideoTrack(packets, { frameRate: 30 });
  await output.start();
  for (let i = 0; i < 120; i += 1)
    await packets.add(
      new EncodedPacket(
        new Uint8Array(170_000),
        i % 30 === 0 ? "key" : "delta",
        i / 30,
        1 / 30,
      ),
      i === 0
        ? { decoderConfig: { codec: "vp8", codedWidth: 16, codedHeight: 16 } }
        : undefined,
    );
  await output.finalize();
  const media = new Uint8Array(output.target.buffer);
  let requests = 0;
  t.mock.method(globalThis, "fetch", async (_url, { headers }) => {
    requests += 1;
    const [first, last] = /(\d+)-(\d+)/
      .exec(headers.range)
      .slice(1)
      .map(Number);
    await settle();
    return new Response(media.subarray(first, last + 1), {
      status: 206,
      headers: { "content-range": `bytes ${first}-${last}/${media.length}` },
    });
  });
  const readAll = async (make) => {
    const file = new RangeFile({
      url: "https://media.test/long.mp4",
      name: "long.mp4",
      size: media.length,
    });
    requests = 0;
    const input = new Input({ source: make(file), formats: ALL_FORMATS });
    const track = await input.getPrimaryVideoTrack();
    let read = 0;
    for await (const _packet of new EncodedPacketSink(track).packets())
      read += 1;
    input.dispose();
    dropRangeBlocks(file);
    assert.equal(read, 120);
    return requests;
  };
  const uncached = await readAll((file) => mediaSource(file, { cache: false }));
  for (const make of [mediaSource, sourceOf]) {
    const cached = await readAll((file) => make(file));
    assert.ok(cached <= uncached, `${cached} requests, ${uncached} uncached`);
  }
});

test("a read that is given up leaves the request to the others waiting for it, and cancels it as the last", async (t) => {
  const { file, requests } = fakeRanges(t, { blocks: 4, held: true });
  const [a, b] = [new AbortController(), new AbortController()];
  const first = file.withSignal(a.signal).read(0, 10);
  const second = file.withSignal(b.signal).read(20, 30);
  a.abort(new Error("a gave up"));
  await assert.rejects(first, /a gave up/);
  assert.equal(requests.length, 1);
  assert.equal(requests[0].aborted, false);
  requests[0].answer();
  assert.equal((await second).length, 10);

  const alone = file.withSignal(b.signal).read(BLOCK, BLOCK + 1);
  b.abort(new Error("b gave up"));
  await assert.rejects(alone, /b gave up/);
  assert.equal(requests[1].aborted, true);
  await assert.rejects(
    file.withSignal(b.signal).read(0, 1),
    /b gave up/,
    "cached bytes are not read past an abort either",
  );
});

test("a request dropped with its file keeps nothing when it answers", async (t) => {
  const { file, requests } = fakeRanges(t, { blocks: 4, held: true });
  const reading = file.read(0, 10);
  dropRangeBlocks(file);
  requests[0].answer();
  assert.equal((await reading).length, 10);
  assert.equal(rangeCacheBytes(), 0);
});

test("a playback reader reads ahead only once it plays, further the longer it reads in order", async (t) => {
  const { file, read } = fakeRanges(t, { blocks: 64 });
  const reader = file.playbackReader();
  await reader.read(0, 10);
  await settle();
  assert.deepEqual(read(), [[0, 0]]);
  reader.play();
  for (let block = 0; block < 5; block += 1) {
    await reader.read(block * BLOCK, block * BLOCK + 10);
    await settle();
  }
  assert.deepEqual(read(), [
    [0, 0],
    [1, 4],
    [5, 9],
    [10, 18],
    [19, 35],
  ]);
});

test("two playback readers of one file read ahead without giving up each other's requests", async (t) => {
  const { file, requests } = fakeRanges(t, { blocks: 256, held: true });
  const readers = [file.playbackReader(), file.playbackReader()];
  for (const [index, reader] of readers.entries()) {
    reader.play();
    void reader.read(index * 100 * BLOCK, index * 100 * BLOCK + 1);
  }
  assert.deepEqual(
    requests.map(({ blocks }) => blocks),
    [
      [0, 0],
      [1, 4],
      [100, 100],
      [101, 104],
    ],
  );
  readers[0].stop();
  assert.deepEqual(
    requests.map(({ aborted }) => aborted),
    [false, true, false, false],
  );
  for (const { answer } of requests) answer();
});

test("a playback reader keeps one place read ahead per active stream, three at most", async (t) => {
  const { file, requests } = fakeRanges(t, { blocks: 256, held: true });
  const reader = file.playbackReader();
  reader.play();
  const ahead = () =>
    requests
      .filter(({ blocks: [first, last] }) => last > first)
      .map(({ blocks, aborted }) => [blocks[0], aborted]);
  const readAt = (block) =>
    void reader.read(block * BLOCK, block * BLOCK + 1).catch(() => {});
  reader.setActiveStreams(2);
  for (const block of [0, 100, 0, 100]) readAt(block);
  assert.deepEqual(ahead(), [
    [1, false],
    [101, false],
  ]);
  readAt(200);
  assert.deepEqual(ahead(), [
    [1, true],
    [101, false],
    [201, false],
  ]);
  reader.setActiveStreams(9);
  readAt(20);
  readAt(40);
  assert.equal(ahead().filter(([, aborted]) => !aborted).length, 3);
  reader.setActiveStreams(1);
  assert.deepEqual(
    ahead().filter(([, aborted]) => !aborted),
    [[41, false]],
  );
  reader.stop();
  assert.ok(ahead().every(([, aborted]) => aborted));
  for (const { answer } of requests) answer();
});

test("blocks of a read-ahead given up are fetched again at once, however late its request fails", async (t) => {
  const { file, requests } = fakeRanges(t, {
    blocks: 256,
    held: true,
    lateAborts: true,
  });
  const reader = file.playbackReader();
  reader.play();
  void reader.read(0, 1);
  void reader.read(100 * BLOCK, 100 * BLOCK + 1);
  assert.equal(requests[1].aborted, true);
  void reader.read(BLOCK / 2, BLOCK / 2 + 1);
  const demanded = file.read(2 * BLOCK, 2 * BLOCK + 1);
  assert.deepEqual(requests.at(-1).blocks, [1, 4]);
  assert.equal(requests.at(-1).aborted, false);
  requests[1].fail();
  await settle();
  requests.at(-1).answer();
  assert.equal((await demanded)[0], 2);
  reader.stop();
  for (const { answer } of requests) answer();
});

test("a read waiting for read-ahead that is given up or fails still gets its bytes", async (t) => {
  const { file, requests } = fakeRanges(t, { blocks: 256, held: true });
  const reader = file.playbackReader();
  reader.play();
  void reader.read(0, 1);
  const waiting = file.read(BLOCK, BLOCK + 1);
  reader.stop();
  assert.equal(requests[1].aborted, false);
  requests[1].answer();
  assert.equal((await waiting)[0], 1);

  reader.play();
  void reader.read(100 * BLOCK, 100 * BLOCK + 1);
  const retried = file.read(101 * BLOCK, 101 * BLOCK + 1);
  const ahead = requests.at(-1);
  assert.deepEqual(ahead.blocks, [101, 104]);
  ahead.reject(new TypeError("network changed"));
  await settle();
  assert.deepEqual(requests.at(-1).blocks, [101, 101]);
  requests.at(-1).answer();
  assert.equal((await retried)[0], 101);
  reader.stop();
  for (const { answer } of requests) answer();
});

async function serveVersions(t) {
  let held = { bytes: new Uint8Array(0), etag: undefined };
  const server = createServer((request, response) => {
    const range = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range ?? "");
    const [first, last] = [Number(range[1]), Number(range[2])];
    response
      .writeHead(206, {
        "content-type": "video/mp4",
        "content-range": `bytes ${first}-${last}/${held.bytes.length}`,
        ...(held.etag && { etag: held.etag }),
      })
      .end(held.bytes.subarray(first, last + 1));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections();
    return new Promise((resolve) => server.close(resolve));
  });
  return {
    url: `http://127.0.0.1:${server.address().port}/clip.mp4`,
    put: (bytes, etag) => (held = { bytes, etag }),
  };
}

for (const [what, tag, size, etag, changed] of [
  ["left alone", '"v1"', 600_000, '"v1"', false],
  ["replaced by a longer one", '"v1"', 700_000, '"v2"', true],
  ["replaced by a shorter one", '"v1"', 280_000, '"v2"', true],
  ["replaced by one of the same length", '"v1"', 600_000, '"v2"', true],
  ["left alone, with no ETag,", undefined, 600_000, undefined, false],
  [
    "replaced by a longer one, with no ETag,",
    undefined,
    700_000,
    undefined,
    true,
  ],
])
  test(`a file at its URL ${what} after the import reads as ${changed ? "changed, not as a mix of both" : "before"}`, async (t) => {
    const server = await serveVersions(t);
    server.put(new Uint8Array(600_000).fill(1), tag);
    const file = await openMediaReference({
      url: server.url,
      name: "clip.mp4",
    });
    assert.deepEqual([...(await file.read(0, 3))], [1, 1, 1]);
    server.put(new Uint8Array(size).fill(changed ? 2 : 1), etag);
    const reads = {
      "later bytes": () => file.read(300_000, 300_003),
      header: () => file.read(0, 3),
      uncached: () => file.uncached().read(300_000, 300_003),
      stream: () => file.slice(300_000, 300_003).stream().getReader().read(),
    };
    for (const [name, read] of Object.entries(reads))
      if (changed)
        await assert.rejects(
          read(),
          (error) =>
            error.code === "media_changed" &&
            error.message.includes(server.url) &&
            /import it again/i.test(error.message),
          name,
        );
      else {
        const answer = await read();
        assert.deepEqual([...(answer.value ?? answer)], [1, 1, 1], name);
      }
  });

const ranged = (first, last, total, body = undefined) =>
  new Response(body ?? new Uint8Array(last - first + 1).fill(7), {
    status: 206,
    headers: { "content-range": `bytes ${first}-${last}/${total}` },
  });

const breaking = (bytes) => {
  let sent = false;
  return new ReadableStream({
    pull(controller) {
      if (sent) return controller.error(new TypeError("network error"));
      sent = true;
      controller.enqueue(new Uint8Array(bytes).fill(7));
    },
  });
};

const ending = (bytes) => new Blob([new Uint8Array(bytes).fill(7)]).stream();

function answeredRanges(t, answers, size = 3 * BLOCK) {
  const asked = [];
  const waits = [];
  t.mock.method(globalThis, "setTimeout", (done, ms) => {
    waits.push(ms);
    queueMicrotask(done);
    return 0;
  });
  t.mock.method(globalThis, "fetch", async (_url, { headers }) => {
    const [first, last] = /(\d+)-(\d+)/
      .exec(headers.range)
      .slice(1)
      .map(Number);
    asked.push([first, last]);
    const answer = answers[asked.length - 1] ?? answers.at(-1);
    return answer(first, last, size);
  });
  const file = new RangeFile({
    url: `https://user:word@media.test/${crypto.randomUUID()}.mp4?key=secret`,
    name: "clip.mp4",
    size,
    lastModified: 1,
  });
  t.after(() => dropRangeBlocks(file));
  return { file, asked, waits };
}

const status =
  (code, headers = {}) =>
  () =>
    new Response(null, { status: code, headers });

test("a range is asked for again after a busy server or a lost connection", async (t) => {
  const { file, asked, waits } = answeredRanges(t, [
    status(503),
    () => Promise.reject(new TypeError("Failed to fetch")),
    status(429, { "retry-after": "1" }),
    ranged,
  ]);
  const bytes = await file.read(0, 10);
  assert.deepEqual([...bytes], new Array(10).fill(7));
  assert.equal(asked.length, 4);
  assert.deepEqual(waits, [250, 500, 1_000]);
});

test("a server that stays busy fails the read after four tries, with the address but not its secrets", async (t) => {
  const { file, asked, waits } = answeredRanges(t, [
    status(503, { "retry-after": "3600" }),
  ]);
  await assert.rejects(file.read(0, 10), (error) => {
    assert.equal(error.code, "unreadable_media");
    assert.match(error.message, /https:\/\/media\.test\/.*503/);
    assert.doesNotMatch(error.message, /secret|word/);
    return true;
  });
  assert.equal(asked.length, 4);
  assert.equal(
    waits.reduce((sum, ms) => sum + ms, 0),
    1_750,
  );
});

test("a range refused with 404 is asked for once", async (t) => {
  const { file, asked } = answeredRanges(t, [status(404)]);
  await assert.rejects(file.read(0, 10), { code: "unreadable_media" });
  assert.equal(asked.length, 1);
});

for (const [end, body] of [
  ["ends early", ending],
  ["breaks", breaking],
])
  test(`a body that ${end} goes on at the byte that did not come`, async (t) => {
    const answers = [
      (first, last, total) =>
        ranged(first, last, total, body(BLOCK + BLOCK / 2)),
      ranged,
    ];
    const cached = answeredRanges(t, answers);
    const bytes = await cached.file.read(0, 3 * BLOCK);
    assert.ok(bytes.every((value) => value === 7));
    assert.deepEqual(cached.asked, [
      [0, 3 * BLOCK - 1],
      [BLOCK + BLOCK / 2, 3 * BLOCK - 1],
    ]);
    t.mock.restoreAll();
    for (const read of [
      async (file) => file.uncached().read(0, 3 * BLOCK),
      async (file) => new Uint8Array(await (await file.blob()).arrayBuffer()),
      async (file) =>
        new Uint8Array(await new Response(file.stream()).arrayBuffer()),
    ]) {
      const whole = answeredRanges(t, answers);
      const bytes = await read(whole.file);
      assert.equal(bytes.length, 3 * BLOCK);
      assert.ok(bytes.every((value) => value === 7));
      assert.equal(whole.asked.length, 2);
      t.mock.restoreAll();
    }
  });

test("an aborted read does not wait for its next try", async (t) => {
  const asked = [];
  t.mock.method(globalThis, "fetch", async () => {
    asked.push(0);
    return new Response(null, { status: 503 });
  });
  const cleared = t.mock.method(globalThis, "clearTimeout");
  const stop = new AbortController();
  const file = new RangeFile({
    url: "https://media.test/clip.mp4",
    name: "clip.mp4",
    size: BLOCK,
    lastModified: 1,
  }).withSignal(stop.signal);
  const read = file.uncached().read(0, 10);
  await settle();
  const before = cleared.mock.callCount();
  stop.abort(new Error("no longer needed"));
  await assert.rejects(read, /no longer needed/);
  await settle();
  assert.equal(asked.length, 1);
  assert.ok(cleared.mock.callCount() > before);
});

test("a read without a byte for ten seconds of active time fails", async (t) => {
  let now = 0;
  const ticks = new Set();
  t.mock.method(performance, "now", () => now);
  t.mock.method(globalThis, "setInterval", (tick) => {
    ticks.add(tick);
    return tick;
  });
  t.mock.method(globalThis, "clearInterval", (tick) => ticks.delete(tick));
  const signals = [];
  t.mock.method(globalThis, "fetch", (_url, { signal }) => {
    signals.push(signal);
    return new Promise(() => {});
  });
  const file = new RangeFile({
    url: "https://media.test/silent.mp4",
    name: "silent.mp4",
    size: BLOCK,
    lastModified: 1,
  });
  t.after(() => dropRangeBlocks(file));
  const pass = async (ms) => {
    now += ms;
    for (const tick of [...ticks]) tick();
    await settle();
  };
  let failed = null;
  const read = file.read(0, 10).catch((error) => {
    failed = error;
  });
  await pass(60_000);
  for (let second = 0; second < 8; second += 1) await pass(1_000);
  assert.equal(failed, null);
  for (let second = 0; second < 3; second += 1) await pass(1_000);
  await read;
  assert.equal(failed.code, "unreadable_media");
  assert.equal(signals.length, 1);
  assert.equal(signals[0].aborted, true);
  assert.equal(ticks.size, 0);
});

async function pluginWithALazyFileBehindAToken() {
  const { sha256, files } = await testPluginFiles(
    {
      ...AUDIO_DESCRIPTOR,
      id: "alpha2.test.lazy_blocks",
      params_schema: { type: "object", additionalProperties: false },
    },
    { "model.bin": new Uint8Array(200_000).fill(7) },
  );
  const served = [];
  const store = async (url, init) => {
    init?.signal?.throwIfAborted();
    const name = new URL(String(url)).pathname.slice(1);
    if (new Headers(init?.headers).get("authorization") !== "Bearer t")
      return new Response(null, { status: 401 });
    served.push(name);
    return new Response(files[name]);
  };
  return {
    served,
    store,
    plugin: {
      manifest: "https://plugins.test/manifest.json",
      sha256,
      fetch: (url, init) =>
        store(url, { ...init, headers: { authorization: "Bearer t" } }),
    },
  };
}

async function lazyPluginEditor(t, worker) {
  const wasm = await import("alpha2/wasm");
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  const wav = readFileSync(
    join(import.meta.dirname, "../../../../tests/corpus/audio-3.0.wav"),
  );
  const { served, store, plugin } = await pluginWithALazyFileBehindAToken();
  t.mock.method(globalThis, "fetch", store);
  const editor = createEditor({ schema_version: 1, assets: {}, tracks: [] });
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    runtimeAssets: worker ? { extractWorkerFactory: fakeExtractWorker } : {},
  });
  t.after(async () => {
    await bridge.dispose();
    editor.dispose();
  });
  await bridge.importFiles([new File([wav], "a.wav", { type: "audio/wav" })]);
  const [source_id] = Object.keys(editor.document.assets);
  const run = {
    extractor: "alpha2.test.lazy_blocks",
    version: 1,
    input: { from: "source", source_id, range: { start: 0, end: 12000 } },
    outputs: { blocks: "blocks" },
  };
  return { bridge, run, plugin, served, wasm };
}

for (const worker of [false, true]) {
  const where = worker ? "in the worker" : "on the page";
  test(
    `a plugin's lazy file is read with the caller's fetch, ${where}`,
    { skip },
    async (t) => {
      const { bridge, run, plugin, served } = await lazyPluginEditor(t, worker);
      const loaded = [];
      const { result } = await bridge.extract(run, {
        plugin,
        onProgress: ({ phase, file }) =>
          phase === "load" && loaded.push(file ?? ""),
      });
      assert.ok(result.dataSets[0].times.length > 0);
      assert.deepEqual(served, ["manifest.json", "m.wasm", "model.bin"]);
      assert.ok(loaded.includes("model.bin"));
    },
  );

  test(
    `a preloaded plugin keeps its lazy file for the next run, ${where}`,
    { skip },
    async (t) => {
      const { bridge, run, plugin, served, wasm } = await lazyPluginEditor(
        t,
        worker,
      );
      const { loadPlugin } = await import("alpha2/plugins");
      const loaded = await loadPlugin(wasm, plugin.manifest, plugin.sha256, {
        fetch: plugin.fetch,
      });
      await bridge.extract(run, { plugin: loaded });
      await bridge.extract(run, { plugin: loaded });
      assert.deepEqual(served, ["manifest.json", "m.wasm", "model.bin"]);
    },
  );
}

test(
  "aborting while a lazy file is fetched cancels the run",
  { skip },
  async (t) => {
    const { bridge, run, plugin } = await lazyPluginEditor(t, true);
    const controller = new AbortController();
    const fetch = async (url, init) => {
      if (!String(url).endsWith("model.bin")) return plugin.fetch(url, init);
      controller.abort();
      return new Promise(() => {});
    };
    await assert.rejects(
      bridge.extract(run, {
        plugin: { ...plugin, fetch },
        signal: controller.signal,
      }),
      { code: "cancelled" },
    );
  },
);

test(
  "parameters the schema refuses fetch no lazy file",
  { skip },
  async (t) => {
    const { bridge, run, plugin, served } = await lazyPluginEditor(t, true);
    await assert.rejects(
      bridge.extract({ ...run, params: { unknown: 1 } }, { plugin }),
      { code: "INVALID_INPUT" },
    );
    assert.ok(!served.includes("model.bin"));
  },
);

test(
  "an extraction whose worker dies rejects with the worker's error",
  { skip },
  async (t) => {
    const locks = new FakeLocks();
    const own = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      value: { locks },
    });
    t.after(() => Object.defineProperty(globalThis, "navigator", own));
    const wasm = await import("alpha2/wasm");
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const plugin = await testPlugin(wasm, TIMELINE_DESCRIPTOR);
    const asked = Promise.withResolvers();
    let worker;
    const pending = runInWorker(() => (worker = fakeExtractWorker()), {
      kind: "extractor",
      plugin,
      project: {
        schema_version: 1,
        id: "p",
        name: "P",
        settings: {
          width: 320,
          height: 180,
          frame_rate: { num: 30, den: 1 },
          sample_rate: 48000,
        },
        sources: [],
        timeline: { tracks: [] },
      },
      request: {
        extractor: TIMELINE_DESCRIPTOR.id,
        version: 1,
        input: { from: "timeline", range: { start: 0, end: 24000 } },
        outputs: { blocks: "blocks" },
      },
      timelineFrame: () => {
        asked.resolve();
        return new Promise(() => {});
      },
      signal: new AbortController().signal,
    });
    await Promise.race([asked.promise, pending]);
    locks.endHolderOf(worker.lifeLock);
    await assert.rejects(pending, {
      message: "the plugin worker failed: it ended",
    });
    assert.equal(worker.terminated, true);
  },
);
