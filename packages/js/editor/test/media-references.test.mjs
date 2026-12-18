import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { sha256Blob } from "alpha2/assets";
import { createEditor } from "../dist/index.js";
import { createNativeClient } from "../dist/native-client/index.js";
import {
  RangeFile,
  SMALL_FILE_BYTES,
  keepRangeBlocks,
  rangeBlocksOf,
  reviveRangeFile,
} from "../dist/browser/runtime/range-file.js";
import { openMediaReference } from "../dist/browser/runtime/media-reference.js";
import {
  extractInWorker,
  installExtractWorker,
} from "../dist/browser/extract-worker.js";
import { probeEvidence } from "../dist/browser/runtime/fingerprint.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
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

test("a range file reads, slices and streams the bytes its URL serves", async () => {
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
});

/** Bytes whose every position reads differently, `length` long. */
function patterned(length) {
  return Uint8Array.from(
    { length },
    (_, index) => (index * 7 + (index >> 8)) & 255,
  );
}

const BLOCK = 256 * 1024;

test("reads of one URL share its bytes: read again, or by another file of the URL, they are not fetched again", async () => {
  const data = patterned(3 * BLOCK + 1000);
  const server = await serve({ "/shared.bin": data });
  try {
    const fields = {
      url: server.url("/shared.bin"),
      name: "shared.bin",
      size: data.length,
    };
    const file = new RangeFile(fields);
    assert.deepEqual(
      await file.read(10, BLOCK + 10),
      data.subarray(10, BLOCK + 10),
    );
    assert.deepEqual(
      await new RangeFile(fields).read(20, 30),
      data.subarray(20, 30),
    );
    assert.deepEqual(
      await file.read(BLOCK, 2 * BLOCK + 5),
      data.subarray(BLOCK, 2 * BLOCK + 5),
    );
    assert.deepEqual(server.requests, [
      `bytes=0-${2 * BLOCK - 1}`,
      `bytes=${2 * BLOCK}-${3 * BLOCK - 1}`,
    ]);
  } finally {
    await server.close();
  }
});

test("a slice that stops inside a block leaves the rest of it to be fetched by a read that goes on", async () => {
  const data = patterned(2 * BLOCK);
  const server = await serve({ "/sliced.bin": data });
  try {
    const file = new RangeFile({
      url: server.url("/sliced.bin"),
      name: "sliced.bin",
      size: data.length,
    });
    const head = file.slice(100, BLOCK + 50);
    assert.deepEqual(await head.bytes(), data.subarray(100, BLOCK + 50));
    assert.deepEqual(await file.read(BLOCK, 2 * BLOCK), data.subarray(BLOCK));
    assert.deepEqual(server.requests, [
      `bytes=0-${BLOCK + 49}`,
      `bytes=${BLOCK}-${2 * BLOCK - 1}`,
    ]);
  } finally {
    await server.close();
  }
});

test("a playback reader fetches what follows its read in the background, which the next read waits for instead of fetching", async () => {
  const data = patterned(5 * BLOCK);
  const server = await serve({ "/ahead.bin": data });
  try {
    const file = new RangeFile({
      url: server.url("/ahead.bin"),
      name: "ahead.bin",
      size: data.length,
    });
    const reader = file.playbackReader();
    assert.equal(reader.size, data.length);
    // Before `play()` (while a decoder reads the container) it reads only what it is asked for.
    await reader.read(0, 100);
    await settled(server.requests);
    assert.deepEqual(server.requests, [`bytes=0-${BLOCK - 1}`]);
    reader.play();
    assert.deepEqual(await reader.read(0, 100), data.subarray(0, 100));
    assert.deepEqual(
      await reader.read(4 * BLOCK, 4 * BLOCK + 100),
      data.subarray(4 * BLOCK, 4 * BLOCK + 100),
    );
    // The file is smaller than a read-ahead: the rest of it comes in one request.
    assert.deepEqual(server.requests, [
      `bytes=0-${BLOCK - 1}`,
      `bytes=${BLOCK}-${5 * BLOCK - 1}`,
    ]);
    // A plain read reads no further than it asks.
    await new RangeFile({
      url: server.url("/ahead.bin"),
      name: "ahead.bin",
      size: data.length,
    }).read(10, 20);
    assert.equal(server.requests.length, 2);
  } finally {
    await server.close();
  }
});

/** Resolves once `requests` has not grown for a while: the reads in the background are done. */
async function settled(requests) {
  for (let seen = -1; seen !== requests.length;) {
    seen = requests.length;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

/** Serves a file of `size` bytes, each byte as `patterned` has it, made for each range asked. */
async function serveLarge(size, hold = () => null) {
  const requests = [];
  /** Ranges whose client went away before the answer was sent. */
  const dropped = [];
  const server = createServer(async (request, response) => {
    requests.push(request.headers.range);
    response.on("close", () => {
      if (!response.writableFinished) dropped.push(request.headers.range);
    });
    await hold(request.headers.range);
    if (response.destroyed) return;
    const [, first, last] = /^bytes=(\d+)-(\d+)$/
      .exec(request.headers.range)
      .map(Number);
    const end = Math.min(last, size - 1);
    const bytes = Uint8Array.from({ length: end + 1 - first }, (_, at) => {
      const index = first + at;
      return (index * 7 + (index >> 8)) & 255;
    });
    response
      .writeHead(206, { "content-range": `bytes ${first}-${end}/${size}` })
      .end(bytes);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    requests,
    dropped,
    url: (path) => `http://127.0.0.1:${server.address().port}${path}`,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

test("a read-ahead grows while each read goes on from the last, a chunk at a time, and starts small again after a seek", async () => {
  // Larger than a small file: its read-ahead starts small after a seek.
  const size = SMALL_FILE_BYTES + BLOCK;
  const data = {
    subarray: (from, to) =>
      Uint8Array.from(
        { length: to - from },
        (_, at) => ((from + at) * 7 + ((from + at) >> 8)) & 255,
      ),
  };
  const server = await serveLarge(size);
  try {
    const reader = new RangeFile({
      url: server.url("/seek.bin"),
      name: "seek.bin",
      size,
    }).playbackReader();
    reader.play();
    const spans = () =>
      server.requests.map((range) =>
        /^bytes=(\d+)-(\d+)$/.exec(range).slice(1).map(Number),
      );
    const furthest = () =>
      Math.max(...spans().map(([, last]) => Math.floor(last / BLOCK)));
    // The first read reads one chunk (8 blocks) ahead.
    await reader.read(0, 100);
    await settled(server.requests);
    assert.equal(furthest(), 8);
    // A read that goes on from the last doubles it, up to a share of the file (here 4 MiB: 16 blocks).
    await reader.read(100, 2 * BLOCK);
    await settled(server.requests);
    assert.equal(furthest(), 2 + 16 - 1);
    // And again, to 8 MiB (32 blocks) past the next read.
    await reader.read(2 * BLOCK, 4 * BLOCK);
    await settled(server.requests);
    assert.equal(furthest(), 4 + 32 - 1);
    // A seek reads one chunk ahead of where it went, and nothing between.
    const before = server.requests.length;
    assert.deepEqual(
      await reader.read(60 * BLOCK, 60 * BLOCK + 10),
      data.subarray(60 * BLOCK, 60 * BLOCK + 10),
    );
    await settled(server.requests);
    assert.deepEqual(server.requests.slice(before), [
      `bytes=${60 * BLOCK}-${61 * BLOCK - 1}`,
      `bytes=${61 * BLOCK}-${69 * BLOCK - 1}`,
    ]);
    // No request of a read-ahead is larger than a chunk.
    assert.ok(
      spans().every(([first, last]) => last + 1 - first <= 8 * BLOCK),
      JSON.stringify(spans()),
    );
  } finally {
    await server.close();
  }
});

test("a seek stops the read-ahead it left and reads ahead of where it went at once; a block that read-ahead was bringing is fetched by the read that needs it", async () => {
  const size = SMALL_FILE_BYTES + BLOCK;
  let release;
  const held = new Promise((resolve) => (release = resolve));
  let holding = true;
  const server = await serveLarge(size, (range) => {
    if (!holding || !range.startsWith(`bytes=${BLOCK}-`)) return null;
    holding = false;
    return held;
  });
  try {
    const reader = new RangeFile({
      url: server.url("/far.bin"),
      name: "far.bin",
      size,
    }).playbackReader();
    reader.play();
    await reader.read(0, 100);
    while (server.requests.length < 2)
      await new Promise((resolve) => setTimeout(resolve, 10));
    // The read-ahead past the first read waits on the network; the reads go to block 60.
    await reader.read(60 * BLOCK, 60 * BLOCK + 10);
    await settled(server.requests);
    assert.deepEqual(server.requests, [
      `bytes=0-${BLOCK - 1}`,
      `bytes=${BLOCK}-${9 * BLOCK - 1}`,
      `bytes=${60 * BLOCK}-${61 * BLOCK - 1}`,
      `bytes=${61 * BLOCK}-${69 * BLOCK - 1}`,
    ]);
    // The read-ahead that was held stopped: block 1 comes with a read of its own.
    const before = server.requests.length;
    assert.deepEqual(
      await reader.read(BLOCK + 5, BLOCK + 15),
      Uint8Array.from(
        { length: 10 },
        (_, at) => ((BLOCK + 5 + at) * 7 + ((BLOCK + 5 + at) >> 8)) & 255,
      ),
    );
    assert.equal(server.requests[before], `bytes=${BLOCK}-${2 * BLOCK - 1}`);
  } finally {
    release();
    await server.close();
  }
});

/**
 * Serves `data`, answering 503 to the ranges `refuses` picks, each once `gate` (if it gives a
 * promise for that range) has settled.
 */
async function serveRefusing(data, refuses, gate = () => null) {
  const requests = [];
  const server = createServer(async (request, response) => {
    const range = request.headers.range;
    requests.push(range);
    await gate(range);
    if (refuses(range)) return void response.writeHead(503).end();
    const [, first, last] = /^bytes=(\d+)-(\d+)$/.exec(range).map(Number);
    response
      .writeHead(206, {
        "content-range": `bytes ${first}-${last}/${data.length}`,
      })
      .end(data.subarray(first, last + 1));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    requests,
    url: (path) => `http://127.0.0.1:${server.address().port}${path}`,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

test("a read waiting on a block a read-ahead fails to bring fetches it itself, once", async () => {
  const data = patterned(5 * BLOCK);
  const ahead = `bytes=${BLOCK}-${5 * BLOCK - 1}`;
  let fail;
  const failing = new Promise((resolve) => (fail = resolve));
  const server = await serveRefusing(
    data,
    (range) => range === ahead,
    (range) => (range === ahead ? failing : null),
  );
  try {
    const reader = new RangeFile({
      url: server.url("/ahead-fails.bin"),
      name: "ahead-fails.bin",
      size: data.length,
    }).playbackReader();
    reader.play();
    await reader.read(0, 100);
    while (!server.requests.includes(ahead))
      await new Promise((resolve) => setTimeout(resolve, 10));
    // The read waits on the read-ahead's block 4, which then fails.
    const reading = reader.read(4 * BLOCK, 4 * BLOCK + 100);
    await settled(server.requests);
    fail();
    assert.deepEqual(await reading, data.subarray(4 * BLOCK, 4 * BLOCK + 100));
    await settled(server.requests);
    assert.deepEqual(server.requests, [
      `bytes=0-${BLOCK - 1}`,
      ahead,
      `bytes=${4 * BLOCK}-${5 * BLOCK - 1}`,
    ]);
  } finally {
    fail();
    await server.close();
  }
});

test("a read whose own fetch fails rejects with that failure, also when it was fetching again what a failed read-ahead left", async () => {
  const data = patterned(5 * BLOCK);
  const ahead = `bytes=${BLOCK}-${5 * BLOCK - 1}`;
  let fail;
  const failing = new Promise((resolve) => (fail = resolve));
  const server = await serveRefusing(
    data,
    (range) => range !== `bytes=0-${BLOCK - 1}`,
    (range) => (range === ahead ? failing : null),
  );
  try {
    const reader = new RangeFile({
      url: server.url("/all-fail.bin"),
      name: "all-fail.bin",
      size: data.length,
    }).playbackReader();
    reader.play();
    await reader.read(0, 100);
    while (!server.requests.includes(ahead))
      await new Promise((resolve) => setTimeout(resolve, 10));
    const reading = reader.read(4 * BLOCK, 4 * BLOCK + 100);
    await settled(server.requests);
    fail();
    await assert.rejects(
      reading,
      new RegExp(`answered bytes ${4 * BLOCK}-${5 * BLOCK - 1} with 503`),
    );
    await settled(server.requests);
    assert.deepEqual(server.requests, [
      `bytes=0-${BLOCK - 1}`,
      ahead,
      `bytes=${4 * BLOCK}-${5 * BLOCK - 1}`,
    ]);
    // A read's own request that fails is not asked again: the read rejects with it.
    const file = new RangeFile({
      url: server.url("/own-fails.bin"),
      name: "own-fails.bin",
      size: data.length,
    });
    await assert.rejects(
      file.read(2 * BLOCK, 2 * BLOCK + 10),
      new RegExp(`answered bytes ${2 * BLOCK}-${3 * BLOCK - 1} with 503`),
    );
    assert.equal(server.requests.length, 4);
  } finally {
    fail();
    await server.close();
  }
});

test("a read the read-ahead has left stops that read-ahead as it is asked for, not once it has come", async () => {
  const size = SMALL_FILE_BYTES + BLOCK;
  const gates = new Map();
  const gate = (range) => {
    if (!gates.has(range)) {
      let open;
      const promise = new Promise((resolve) => (open = resolve));
      gates.set(range, { promise, open });
    }
    return gates.get(range);
  };
  const ahead = `bytes=${BLOCK}-${9 * BLOCK - 1}`;
  const far = `bytes=${60 * BLOCK}-${61 * BLOCK - 1}`;
  const server = await serveLarge(size, (range) =>
    range === ahead || range === far ? gate(range).promise : null,
  );
  try {
    const reader = new RangeFile({
      url: server.url("/far.bin"),
      name: "far.bin",
      size,
    }).playbackReader();
    reader.play();
    await reader.read(0, 100);
    while (!server.requests.includes(ahead))
      await new Promise((resolve) => setTimeout(resolve, 10));
    const reading = reader.read(60 * BLOCK, 60 * BLOCK + 10);
    while (!server.requests.includes(far))
      await new Promise((resolve) => setTimeout(resolve, 10));
    await settled(server.requests);
    // The far read has not come yet, and the read-ahead it left is already gone.
    assert.deepEqual(server.dropped, [ahead]);
    gate(far).open();
    assert.equal((await reading).length, 10);
  } finally {
    for (const { open } of gates.values()) open();
    await server.close();
  }
});

test("a small file is read its share ahead of every read, a seek's too", async () => {
  const data = patterned(20 * BLOCK);
  const server = await serve({ "/proxy.bin": data });
  try {
    const reader = new RangeFile({
      url: server.url("/proxy.bin"),
      name: "proxy.bin",
      size: data.length,
    }).playbackReader();
    reader.play();
    const asked = () =>
      server.requests.map((range) => {
        const [first, last] = /^bytes=(\d+)-(\d+)$/
          .exec(range)
          .slice(1)
          .map(Number);
        return [first / BLOCK, (last + 1) / BLOCK];
      });
    await reader.read(10 * BLOCK, 10 * BLOCK + 10);
    await settled(server.requests);
    // The read's block, then 4 MiB (16 blocks) past it, a chunk (8 blocks) at a time, to the file's end.
    assert.deepEqual(asked(), [
      [10, 11],
      [11, 19],
      [19, 20],
    ]);
    // A seek back reads as far ahead again, up to what is here.
    assert.deepEqual(
      await reader.read(2 * BLOCK, 2 * BLOCK + 10),
      data.subarray(2 * BLOCK, 2 * BLOCK + 10),
    );
    await settled(server.requests);
    assert.deepEqual(asked().slice(3), [
      [2, 3],
      [3, 10],
    ]);
  } finally {
    await server.close();
  }
});

test("the blocks one realm read are handed to another, which reads them without fetching them", async () => {
  const data = patterned(3 * BLOCK);
  const server = await serve({ "/read.bin": data, "/handed.bin": data });
  try {
    const size = data.length;
    await new RangeFile({
      url: server.url("/read.bin"),
      name: "read.bin",
      size,
    }).read(0, BLOCK + 10);
    const held = rangeBlocksOf(server.url("/read.bin"));
    assert.deepEqual(held.map(([index]) => index).sort(), [0, 1]);
    // Another realm's cache, stood in for by another URL of the same bytes.
    keepRangeBlocks(server.url("/handed.bin"), held);
    const handed = new RangeFile({
      url: server.url("/handed.bin"),
      name: "handed.bin",
      size,
    });
    assert.deepEqual(
      await handed.read(100, 2 * BLOCK),
      data.subarray(100, 2 * BLOCK),
    );
    assert.deepEqual(server.requests, [`bytes=0-${2 * BLOCK - 1}`]);
    assert.deepEqual(
      await handed.read(2 * BLOCK, 3 * BLOCK),
      data.subarray(2 * BLOCK),
    );
    assert.equal(server.requests.length, 2);
  } finally {
    await server.close();
  }
});

test("a fetch that fails rejects the read, and is not kept: the next read fetches again", async () => {
  const data = patterned(1000);
  let refuse = true;
  const requests = [];
  const server = createServer((request, response) => {
    requests.push(request.headers.range);
    if (refuse) return void response.writeHead(503).end();
    const [, first, last] = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range);
    response
      .writeHead(206, {
        "content-range": `bytes ${first}-${last}/${data.length}`,
      })
      .end(data.subarray(Number(first), Number(last) + 1));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const file = new RangeFile({
      url: `http://127.0.0.1:${server.address().port}/refused.bin`,
      name: "refused.bin",
      size: data.length,
    });
    await assert.rejects(file.read(0, 10), /answered bytes 0-999 with 503/);
    refuse = false;
    assert.deepEqual(await file.read(0, 10), data.subarray(0, 10));
    assert.deepEqual(requests, ["bytes=0-999", "bytes=0-999"]);
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});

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

async function testPlugin(descriptor = AUDIO_DESCRIPTOR) {
  const binaryen = (await import("binaryen")).default;
  const { loadPlugin } = await import("alpha2/plugins");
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
  const wasm = module.emitBinary();
  module.dispose();
  const hex = async (bytes) =>
    Buffer.from(await crypto.subtle.digest("SHA-256", bytes)).toString("hex");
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
          url: "m.wasm",
          sha256: await hex(wasm),
          bytes: wasm.byteLength,
        },
      ],
      descriptor,
    }),
  );
  const files = { "manifest.json": manifest, "m.wasm": wasm };
  return loadPlugin("https://plugins.test/manifest.json", await hex(manifest), {
    fetch: async (url) => new Response(files[new URL(url).pathname.slice(1)]),
  });
}

function fakeExtractWorker() {
  const worker = {
    terminated: false,
    onmessage: null,
    onerror: null,
    terminate() {
      worker.terminated = true;
    },
    postMessage(message) {
      const data = structuredClone(message);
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
      const plugin = await testPlugin();
      const result = await extractInWorker(fakeExtractWorker, {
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
    const plugin = await testPlugin(VIDEO_DESCRIPTOR);
    await assert.rejects(
      extractInWorker(fakeExtractWorker, {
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

test("a native export sends a file by its path instead of uploading it", async () => {
  const calls = [];
  let sent;
  const client = createNativeClient({
    baseUrl: "http://host",
    fetch: async (url, init) => {
      const method = init?.method ?? "GET";
      calls.push(`${method} ${new URL(url).pathname}`);
      if (method === "POST") sent = JSON.parse(init.body);
      return Response.json({
        phase: "completed",
        fraction: 1,
        artifact: { name: "a.mp4", bytes: 1, sha256: "", createdAt: 0 },
      });
    },
  });
  const editor = createEditor();
  const job = client.startExport(editor.getSnapshot(), [
    { id: "a", kind: "assets", path: "/media/a.mp4", name: "a.mp4" },
    { id: "b", kind: "assets", blob: new Blob(["b"]), name: "b.mp4" },
  ]);
  await job.result;
  assert.deepEqual(
    calls.filter((call) => call.startsWith("PUT")),
    [`PUT /jobs/${job.id}`, `PUT /jobs/${job.id}/assets/b`],
  );
  assert.deepEqual(sent.paths, { assets: { a: "/media/a.mp4" } });
  await client.dispose();
  editor.dispose();
});
