// OPFS is a directory on disk here, so memory measured while a proxy is made is the store's own.
// Fake coders: the decoder makes a blank picture per packet, the encoder a large packet each.
import assert from "node:assert/strict";
import {
  closeSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openAsBlob,
  openSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  statSync,
  unlinkSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import v8 from "node:v8";
import { FakeLocks } from "./support/fake-locks.mjs";
import vm from "node:vm";
import {
  ALL_FORMATS,
  BlobSource,
  BufferTarget,
  CustomVideoDecoder,
  CustomVideoEncoder,
  EncodedAudioPacketSource,
  EncodedPacket,
  EncodedPacketSink,
  EncodedVideoPacketSource,
  Input,
  Mp4OutputFormat,
  Output,
  VideoSample,
  registerDecoder,
  registerEncoder,
  registerVideoSampleTransformer,
} from "mediabunny";
import { testUnless, wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);
if (!skip) {
  const wasm = await import("alpha2/wasm");
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
}

v8.setFlagsFromString("--expose-gc");
const gc = vm.runInNewContext("gc");

const MiB = 1024 * 1024;
const WIDTH = 64;
const HEIGHT = 36;
const FRAMES = 480;
/** 480 of these make a 120 MiB proxy. */
const PACKET_BYTES = 256 * 1024;
const VP9 = { codec: "vp09.00.31.08", codedWidth: WIDTH, codedHeight: HEIGHT };

const encoder = {
  encoded: 0,
  peak: 0,
  base: 0,
  onEncode: () => {},
  hang: () => false,
};
const measure = () => {
  gc();
  encoder.peak = Math.max(
    encoder.peak,
    process.memoryUsage().arrayBuffers - encoder.base,
  );
};

class BlankDecoder extends CustomVideoDecoder {
  static supports(codec) {
    return codec === "vp9";
  }
  init() {}
  decode(packet) {
    this.onSample(
      new VideoSample(new Uint8Array(WIDTH * HEIGHT * 4), {
        format: "RGBX",
        codedWidth: WIDTH,
        codedHeight: HEIGHT,
        timestamp: packet.timestamp,
        duration: packet.duration,
      }),
    );
  }
  flush() {}
  close() {}
}
class LargeEncoder extends CustomVideoEncoder {
  static supports(codec) {
    return codec === "vp9";
  }
  init() {
    this.first = true;
  }
  encode(sample, { keyFrame }) {
    encoder.encoded++;
    // Stands in for a browser encoder that stops emitting chunks without an error.
    if (encoder.hang()) return new Promise(() => {});
    if (encoder.encoded % 16 === 0) measure();
    encoder.onEncode();
    this.onPacket(
      new EncodedPacket(
        new Uint8Array(PACKET_BYTES).fill(encoder.encoded & 255),
        keyFrame ? "key" : "delta",
        sample.timestamp,
        sample.duration,
      ),
      this.first
        ? {
            decoderConfig: {
              ...VP9,
              codedWidth: this.config.width,
              codedHeight: this.config.height,
            },
          }
        : undefined,
    );
    this.first = false;
  }
  flush() {}
  close() {}
}
registerDecoder(BlankDecoder);
registerEncoder(LargeEncoder);
registerVideoSampleTransformer(
  (sample, { width, height }) =>
    new VideoSample(new Uint8Array(width * height * 4), {
      format: "RGBX",
      codedWidth: width,
      codedHeight: height,
      timestamp: sample.timestamp,
      duration: sample.duration,
    }),
);

/**
 * A small MP4 of `frames` tiny VP9 packets at 30 fps from `start` seconds; with `opus`, an Opus
 * track no decoder here reads.
 */
async function original(
  frames = FRAMES,
  name = "clip.mp4",
  start = 0,
  { opus = false, packetBytes = 16 } = {},
) {
  const target = new BufferTarget();
  const output = new Output({
    format: new Mp4OutputFormat({ fastStart: "in-memory" }),
    target,
  });
  const source = new EncodedVideoPacketSource("vp9");
  output.addVideoTrack(source, { frameRate: 30 });
  const sound = opus ? new EncodedAudioPacketSource("opus") : null;
  if (sound) output.addAudioTrack(sound);
  await output.start();
  for (let i = 0; sound && i < frames / 30 / 0.02; i++)
    await sound.add(
      new EncodedPacket(new Uint8Array(8), "key", start + i * 0.02, 0.02),
      i === 0
        ? {
            decoderConfig: {
              codec: "opus",
              numberOfChannels: 2,
              sampleRate: 48_000,
            },
          }
        : undefined,
    );
  for (let i = 0; i < frames; i++)
    await source.add(
      new EncodedPacket(
        new Uint8Array(packetBytes).fill(i & 255),
        i % 30 === 0 ? "key" : "delta",
        start + i / 30,
        1 / 30,
      ),
      i === 0 ? { decoderConfig: VP9 } : undefined,
    );
  await output.finalize();
  return new File([target.buffer], name, { type: "video/mp4" });
}

const diskFiles = new WeakSet();
const writes = [];

let swaps = 0;

/**
 * OPFS on disk; `createWritable` writes aside and swaps the file in on close, as browsers do. With
 * `move`, file handles can move within the directory, as in Chrome and Firefox. `refuse(name, step)`
 * may throw to refuse a file's `"write"` or `"close"`.
 */
function diskDirectory(path, { writable = true, move = true, refuse } = {}) {
  const fileHandle = (name) => {
    let file = join(path, name);
    const handle = {
      kind: "file",
      name,
      async getFile() {
        const read = new File([await openAsBlob(file)], name);
        diskFiles.add(read);
        return read;
      },
    };
    if (writable)
      handle.createWritable = async () => {
        const aside = `${file}.${++swaps}.crswap`;
        const fd = openSync(aside, "w");
        let open = true;
        const finish = () => {
          if (open) closeSync(fd);
          open = false;
        };
        return {
          async write(chunk) {
            refuse?.(name, "write");
            let data;
            let position = null;
            if (typeof chunk === "string") data = Buffer.from(chunk);
            else if (chunk?.type === "write") {
              data = chunk.data;
              position = chunk.position;
            } else if (chunk instanceof Blob)
              data = new Uint8Array(await chunk.arrayBuffer());
            else data = chunk;
            writes.push({
              name,
              bytes: data.byteLength,
              encoded: encoder.encoded,
            });
            writeSync(fd, data, 0, data.byteLength, position);
          },
          async close() {
            refuse?.(name, "close");
            finish();
            renameSync(aside, file);
          },
          async abort() {
            finish();
            unlinkSync(aside);
          },
        };
      };
    if (typeof move === "function") handle.move = move;
    else if (move)
      handle.move = async (_directory, to) => {
        renameSync(file, join(path, to));
        file = join(path, to);
      };
    return handle;
  };
  return {
    kind: "directory",
    async getFileHandle(name, { create = false } = {}) {
      const file = join(path, name);
      if (!existsSync(file)) {
        if (!create)
          throw Object.assign(Error(`${name} not found`), {
            name: "NotFoundError",
          });
        closeSync(openSync(file, "w"));
      }
      return fileHandle(name);
    },
    async removeEntry(name) {
      const file = join(path, name);
      if (!existsSync(file))
        throw Object.assign(Error(`${name} not found`), {
          name: "NotFoundError",
        });
      unlinkSync(file);
    },
    async *entries() {
      for (const name of readdirSync(path))
        if (!name.endsWith(".crswap")) yield [name, fileHandle(name)];
    },
  };
}

function origin(options) {
  const path = mkdtempSync(join(tmpdir(), "alpha2-opfs-"));
  const proxies = join(path, "alpha2-proxies");
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      locks: new FakeLocks(),
      storage: {
        async getDirectory() {
          return {
            async getDirectoryHandle(name, { create = false } = {}) {
              assert.equal(name, "alpha2-proxies");
              if (!existsSync(proxies)) {
                if (!create)
                  throw Object.assign(Error("no directory"), {
                    name: "NotFoundError",
                  });
                mkdirSync(proxies);
              }
              return diskDirectory(proxies, options);
            },
          };
        },
      },
    },
  });
  return {
    proxies,
    files: () => (existsSync(proxies) ? readdirSync(proxies).sort() : []),
    close: () => rmSync(path, { recursive: true, force: true }),
  };
}

const hashA = "a".repeat(64);
const hashB = "b".repeat(64);
const made_from = (hash) => ({ content_sha256: hash, byte_length: 10 });

const storeModule = () => import("../dist/browser/runtime/proxies.js");
const storageModule = () => import("../dist/browser/runtime/proxy-storage.js");

test("a proxy is written to its file as it is encoded, and read from that file", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const input = await original();
    writes.length = 0;
    encoder.encoded = 0;
    encoder.peak = 0;
    let written = 0;
    let writtenBeforeLast = 0;
    encoder.onEncode = () => {
      written = writes
        .filter((write) => write.name.startsWith(`${hashA}.`))
        .reduce((sum, write) => sum + write.bytes, 0);
      writtenBeforeLast = written;
    };
    gc();
    encoder.base = process.memoryUsage().arrayBuffers;
    const store = new ProxyStore();
    const found = await store.generate(input, made_from(hashA));
    measure();
    encoder.onEncode = () => {};
    const size = found.file.size;
    assert.ok(
      size > FRAMES * PACKET_BYTES,
      `the proxy holds every picture (${size} bytes)`,
    );
    assert.ok(
      writtenBeforeLast > size / 2,
      `the file had taken ${writtenBeforeLast} of ${size} bytes before the last picture was encoded`,
    );
    const largest = Math.max(
      ...writes
        .filter((write) => write.name.startsWith(`${hashA}.`))
        .map((write) => write.bytes),
    );
    assert.ok(
      largest <= 16 * MiB,
      `no write holds much of the proxy (the largest is ${largest} bytes)`,
    );
    assert.ok(
      encoder.peak < size / 4,
      `making a ${Math.round(size / MiB)} MiB proxy held at most ${Math.round(encoder.peak / MiB)} MiB`,
    );
    assert.ok(diskFiles.has(found.file), "the proxy handed out is its file");
    assert.deepEqual(opfs.files(), [`${hashA}.json`, `${hashA}.mp4`]);
    assert.equal(statSync(join(opfs.proxies, `${hashA}.mp4`)).size, size);
    assert.equal(found.record.width, WIDTH);
    assert.equal(found.record.frame_rate.num, 30);

    const again = await new ProxyStore().find(hashA);
    assert.ok(diskFiles.has(again.file));
    assert.deepEqual(again.record, found.record);
    const encoded = encoder.encoded;
    const kept = await store.generate(input, made_from(hashA));
    assert.equal(encoder.encoded, encoded);
    assert.ok(diskFiles.has(kept.file));
  } finally {
    opfs.close();
  }
});

test("a proxy of media read by URL reads ahead, and leaves the page's cached bytes", async (t) => {
  const opfs = origin();
  t.after(opfs.close);
  const { ProxyStore } = await storeModule();
  const { RangeFile, dropRangeBlocks, mediaSource, rangeBlocksOf } =
    await import("../dist/browser/runtime/range-file.js");
  const media = new Uint8Array(
    await (
      await original(60, "clip.mp4", 0, { packetBytes: 100_000 })
    ).arrayBuffer(),
  );
  let requests = 0;
  t.mock.method(globalThis, "fetch", async (_url, { headers }) => {
    requests += 1;
    const [first, last] = /(\d+)-(\d+)/
      .exec(headers.range)
      .slice(1)
      .map(Number);
    await new Promise((resolve) => setTimeout(resolve, 5));
    return new Response(media.subarray(first, last + 1), {
      status: 206,
      headers: { "content-range": `bytes ${first}-${last}/${media.length}` },
    });
  });
  const file = new RangeFile({
    url: "https://media.test/clip.mp4",
    name: "clip.mp4",
    size: media.length,
  });
  t.after(() => dropRangeBlocks(file));
  const input = new Input({
    source: mediaSource(file, { cache: false }),
    formats: ALL_FORMATS,
  });
  const track = await input.getPrimaryVideoTrack();
  for await (const _packet of new EncodedPacketSink(track).packets());
  input.dispose();
  const uncached = requests;
  await file.read(0, 1);
  const kept = rangeBlocksOf(file).map(({ index }) => index);
  requests = 0;
  await new ProxyStore().generate(file, made_from(hashA));
  assert.ok(
    requests <= uncached + 3,
    `${requests} requests, ${uncached} to read the packets`,
  );
  assert.deepEqual(
    rangeBlocksOf(file).map(({ index }) => index),
    kept,
  );
});

test("a cancelled proxy leaves nothing behind", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const input = await original();
    const controller = new AbortController();
    encoder.encoded = 0;
    encoder.onEncode = () => {
      if (encoder.encoded === 100) controller.abort();
    };
    const store = new ProxyStore();
    await assert.rejects(
      store.generate(input, made_from(hashA), { signal: controller.signal }),
    );
    encoder.onEncode = () => {};
    assert.deepEqual(opfs.files(), []);
    assert.equal(await store.find(hashA), null);
  } finally {
    opfs.close();
  }
});

test("a proxy whose encoder stops making progress fails as stalled and leaves nothing behind", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const input = await original();
    encoder.encoded = 0;
    encoder.hang = () => encoder.encoded > 8;
    const store = new ProxyStore({ stallMs: 200 });
    await assert.rejects(store.generate(input, made_from(hashA)), {
      code: "proxy_stalled",
    });
    assert.deepEqual(opfs.files(), []);
    assert.equal(await store.find(hashA), null);
  } finally {
    encoder.hang = () => false;
    opfs.close();
  }
});

test("without a writable origin-private file system a proxy is kept in memory, within a limit", async () => {
  const opfs = origin({ writable: false });
  try {
    const { ProxyStore } = await storeModule();
    const small = new ProxyStore({ memoryLimit: 256 * MiB });
    const found = await small.generate(await original(60), made_from(hashA));
    assert.ok(found.file.size > 60 * PACKET_BYTES);
    assert.ok(!diskFiles.has(found.file));
    assert.equal((await small.find(hashA)).file, found.file);
    assert.deepEqual(opfs.files(), []);
    assert.deepEqual(await small.list(), [
      { hash: hashA, bytes: found.file.size },
    ]);

    // Past a quarter of the limit (the copies an in-memory output can take): refused, nothing kept.
    const limited = new ProxyStore({ memoryLimit: 64 * MiB });
    await assert.rejects(
      limited.generate(await original(), made_from(hashB)),
      (error) => error.code === "resource_limit",
    );
    assert.equal(await limited.find(hashB), null);
  } finally {
    opfs.close();
  }
});

function refusedOrigin() {
  const opfs = origin();
  globalThis.navigator.storage.getDirectory = async () => {
    throw new DOMException("The operation is insecure.", "SecurityError");
  };
  return opfs;
}

for (const [page, open] of [
  ["without files it can write", () => origin({ writable: false })],
  ["whose private storage is refused", refusedOrigin],
])
  test(`the proxies kept in the memory of a page ${page} stay within the limit together, and a removal frees room`, async () => {
    const opfs = open();
    try {
      const { ProxyStore } = await storeModule();
      const memoryLimit = 64 * MiB;
      const store = new ProxyStore({ memoryLimit });
      const make = async (digit) =>
        store.generate(await original(30), made_from(digit.repeat(64))).then(
          () => "made",
          (error) => error.code,
        );
      const answers = [];
      for (const digit of "0123456789") answers.push(await make(digit));
      const kept = await store.list();
      const bytes = kept.reduce((sum, proxy) => sum + proxy.bytes, 0);
      assert.deepEqual(opfs.files(), []);
      assert.ok(kept.length > 1);
      assert.ok(bytes <= memoryLimit, `${bytes} bytes are kept in memory`);
      assert.deepEqual(
        answers,
        [..."0123456789"].map((_, at) =>
          at < kept.length ? "made" : "resource_limit",
        ),
      );
      await store.remove(["0".repeat(64)]);
      assert.equal(await make("9"), "made");
      assert.equal(await make("0"), "resource_limit");
    } finally {
      opfs.close();
    }
  });

test("a proxy in memory made again does not count the one it replaces", async () => {
  const opfs = origin({ writable: false });
  try {
    const { ProxyStore } = await storeModule();
    const store = new ProxyStore({ memoryLimit: 64 * MiB });
    const file = await original(60);
    const media = made_from("a".repeat(64));
    for (const longEdge of [320, 160, 320, 160]) {
      await store.generate(file, media, { longEdge });
      assert.equal((await store.list()).length, 1);
    }
  } finally {
    opfs.close();
  }
});

test("kept proxies are listed and removed, except one a page holds in use", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const { keptProxies, removeKeptProxies, holdProxy } = await storageModule();
    const store = new ProxyStore();
    const a = await store.generate(await original(30), made_from(hashA));
    const b = await store.generate(await original(30), made_from(hashB));
    const listed = await keptProxies();
    const bytes = (found, hash) =>
      found.file.size + statSync(join(opfs.proxies, `${hash}.json`)).size;
    assert.deepEqual(
      listed.sort((x, y) => x.hash.localeCompare(y.hash)),
      [
        { hash: hashA, bytes: bytes(a, hashA) },
        { hash: hashB, bytes: bytes(b, hashB) },
      ],
    );

    // Another page reads A: removing both removes B only.
    const held = await holdProxy(hashA);
    assert.deepEqual(await removeKeptProxies([hashA, hashB]), {
      removed: [hashB],
      inUse: [hashA],
    });
    assert.deepEqual(opfs.files(), [`${hashA}.json`, `${hashA}.mp4`]);
    assert.equal(await store.find(hashB), null);
    await held.release();
    assert.deepEqual(await removeKeptProxies([hashA]), {
      removed: [hashA],
      inUse: [],
    });
    assert.deepEqual(opfs.files(), []);
    assert.deepEqual(await keptProxies(), []);
  } finally {
    opfs.close();
  }
});

test("pages making the same proxy take turns, and one that gives up never removes another's", async () => {
  // Two pages make the same proxy at once; the first keeps and reads it, the second is cancelled.
  for (const options of [{}, { move: false }]) {
    const opfs = origin(options);
    try {
      const { ProxyStore } = await storeModule();
      const pageA = new ProxyStore();
      const pageB = new ProxyStore();
      const inputA = await original(120);
      const inputB = await original(480);
      encoder.encoded = 0;
      const cancelB = new AbortController();
      const makingA = pageA.generate(inputA, made_from(hashA));
      const makingB = pageB.generate(inputB, made_from(hashA), {
        signal: cancelB.signal,
      });
      const madeA = await makingA;
      cancelB.abort(new Error("page B gave way"));
      const outcomeB = await makingB.then(
        (found) => (found.file.size === madeA.file.size ? "found A's" : "made"),
        (error) => error.message,
      );
      assert.ok(
        ["found A's", "page B gave way"].includes(outcomeB),
        `page B: ${outcomeB}`,
      );
      assert.ok(
        encoder.encoded <= 121,
        `page B encoded nothing (${encoder.encoded} pictures)`,
      );
      assert.deepEqual(opfs.files(), [`${hashA}.json`, `${hashA}.mp4`]);
      const read = await madeA.file.arrayBuffer();
      assert.equal(read.byteLength, madeA.file.size);
      const found = await new ProxyStore().find(hashA);
      assert.equal(found.file.size, madeA.file.size);
    } finally {
      opfs.close();
    }
  }
});

test("a proxy is written under a name of its own and what a stopped page left is cleared", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    // A page stopped mid-make, and one stopped after moving the video in but before writing the
    // record: neither is found, and the next make replaces both.
    mkdirSync(opfs.proxies, { recursive: true });
    writeFileSync(join(opfs.proxies, `${hashA}.0f1e2d.part`), "unfinished");
    writeFileSync(join(opfs.proxies, `${hashA}.mp4`), "unrecorded");
    writeFileSync(join(opfs.proxies, `${hashB}.0f1e2d.part`), "another hash");
    const store = new ProxyStore();
    assert.equal(await store.find(hashA), null);
    const names = [];
    writes.length = 0;
    const made = await store.generate(await original(30), made_from(hashA));
    for (const write of writes) names.push(write.name);
    assert.ok(
      names.some((name) => /^a{64}\.[0-9a-f-]+\.part$/.test(name)),
      `the video was written aside (${[...new Set(names)]})`,
    );
    assert.ok(!names.includes(`${hashA}.mp4`));
    assert.deepEqual(opfs.files(), [
      `${hashA}.json`,
      `${hashA}.mp4`,
      `${hashB}.0f1e2d.part`,
    ]);
    assert.equal((await store.find(hashA)).file.size, made.file.size);
    assert.ok(made.file.size > 30 * PACKET_BYTES);
  } finally {
    opfs.close();
  }
});

const sizeOf = ({ record }) => [record.width, record.height];
const bytesOf = (opfs, hash) =>
  [`${hash}.json`, `${hash}.mp4`].map((name) =>
    readFileSync(join(opfs.proxies, name)),
  );

test("a proxy's size keeps its original's shape, is even, and is never past the original's", async () => {
  const { proxyTargetSize, resolveProxyLongEdge } = await storeModule();
  const size = (width, height, longEdge) =>
    Object.values(proxyTargetSize({ width, height }, longEdge));
  assert.deepEqual(size(3840, 2160), [960, 540]);
  assert.deepEqual(size(3840, 2160, 1920), [1920, 1080]);
  assert.deepEqual(size(1080, 1920, 1280), [720, 1280]);
  assert.deepEqual(size(640, 360, 1920), [640, 360]);
  assert.deepEqual(size(4000, 10, 2), [2, 2]);
  assert.equal(resolveProxyLongEdge(), 960);
  assert.equal(resolveProxyLongEdge(16_384), 16_384);
});

test("a kept proxy is used for every long edge that gives its size", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const input = await original(30);
    const store = new ProxyStore();
    const made = await store.generate(input, made_from(hashA));
    assert.deepEqual(sizeOf(made), [WIDTH, HEIGHT]);
    encoder.encoded = 0;
    for (const longEdge of [undefined, 960, WIDTH, 1920]) {
      const again = await store.generate(input, made_from(hashA), { longEdge });
      assert.deepEqual(again.record, made.record);
    }
    assert.equal(encoder.encoded, 0, "nothing was encoded again");
  } finally {
    opfs.close();
  }
});

test("a proxy asked for in another size replaces the kept one", async () => {
  for (const options of [{}, { move: false }, { writable: false }]) {
    const opfs = origin(options);
    try {
      const { ProxyStore } = await storeModule();
      const input = await original(30);
      const store = new ProxyStore();
      await store.generate(input, made_from(hashA));
      const smaller = await store.generate(input, made_from(hashA), {
        longEdge: 32,
      });
      assert.deepEqual(sizeOf(smaller), [32, 18]);
      const found = await store.find(hashA);
      assert.deepEqual(found.record, smaller.record);
      assert.equal(found.file.size, smaller.file.size);
      assert.equal((await store.list()).length, 1);
      assert.deepEqual(
        opfs.files(),
        options.writable === false ? [] : [`${hashA}.json`, `${hashA}.mp4`],
      );
    } finally {
      opfs.close();
    }
  }
});

test("a proxy handed out held is held at once, replaced or not", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const { removeKeptProxies } = await storageModule();
    const input = await original(30);
    const store = new ProxyStore();
    for (const longEdge of [64, 64, 32]) {
      const found = await store.generate(input, made_from(hashA), {
        longEdge,
        hold: true,
      });
      assert.deepEqual(await removeKeptProxies([hashA]), {
        removed: [],
        inUse: [hashA],
      });
      await found.hold.release();
    }
    assert.deepEqual((await removeKeptProxies([hashA])).removed, [hashA]);
  } finally {
    opfs.close();
  }
});

test("a proxy another page reads is not replaced, and nothing is encoded for it", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const { holdProxy } = await storageModule();
    const input = await original(30);
    const store = new ProxyStore();
    await store.generate(input, made_from(hashA));
    const before = bytesOf(opfs, hashA);
    const reading = await holdProxy(hashA);
    encoder.encoded = 0;
    await assert.rejects(
      store.generate(input, made_from(hashA), { longEdge: 32 }),
      { code: "proxy_in_use" },
    );
    assert.equal(encoder.encoded, 0);
    assert.deepEqual(bytesOf(opfs, hashA), before);
    await reading.release();
    const replaced = await store.generate(input, made_from(hashA), {
      longEdge: 32,
    });
    assert.deepEqual(sizeOf(replaced), [32, 18]);
  } finally {
    opfs.close();
  }
});

test("a proxy another page starts to read while its replacement is made stays as it was", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const { holdProxy } = await storageModule();
    const input = await original(30);
    const store = new ProxyStore();
    await store.generate(input, made_from(hashA));
    const before = bytesOf(opfs, hashA);
    let reading = null;
    encoder.encoded = 0;
    encoder.onEncode = () => {
      if (encoder.encoded === 10) reading = holdProxy(hashA);
    };
    await assert.rejects(
      store.generate(input, made_from(hashA), { longEdge: 32 }),
      { code: "proxy_in_use" },
    );
    assert.ok(encoder.encoded >= 30, "the replacement had been made");
    assert.deepEqual(opfs.files(), [`${hashA}.json`, `${hashA}.mp4`]);
    assert.deepEqual(bytesOf(opfs, hashA), before);
    await (await reading).release();
  } finally {
    encoder.onEncode = () => {};
    opfs.close();
  }
});

test("a cancelled replacement leaves the kept proxy as it was", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const input = await original(30);
    const store = new ProxyStore();
    await store.generate(input, made_from(hashA));
    const before = bytesOf(opfs, hashA);
    const controller = new AbortController();
    encoder.encoded = 0;
    encoder.onEncode = () => {
      if (encoder.encoded === 10) controller.abort(new Error("panel closed"));
    };
    await assert.rejects(
      store.generate(input, made_from(hashA), {
        longEdge: 32,
        signal: controller.signal,
      }),
      { message: "panel closed" },
    );
    assert.deepEqual(opfs.files(), [`${hashA}.json`, `${hashA}.mp4`]);
    assert.deepEqual(bytesOf(opfs, hashA), before);
  } finally {
    encoder.onEncode = () => {};
    opfs.close();
  }
});

test("a proxy kept in this page's memory is replaced whatever another page keeps in its own", async () => {
  const opfs = origin({ writable: false });
  try {
    const { ProxyStore } = await storeModule();
    const input = await original(30);
    const pageA = new ProxyStore();
    const pageB = new ProxyStore();
    const reading = await pageA.generate(input, made_from(hashA), {
      hold: true,
    });
    await pageB.generate(input, made_from(hashA));
    const replaced = await pageB.generate(input, made_from(hashA), {
      longEdge: 32,
    });
    assert.deepEqual(sizeOf(replaced), [32, 18]);
    assert.deepEqual(sizeOf(await pageA.find(hashA)), [WIDTH, HEIGHT]);
    await reading.hold.release();
  } finally {
    opfs.close();
  }
});

test("a browser that refuses Web Locks replaces proxies as one without them", async () => {
  const opfs = origin();
  try {
    globalThis.navigator.locks.request = async () => {
      throw new DOMException("opaque origin", "SecurityError");
    };
    const { ProxyStore } = await storeModule();
    const { whenProxyUnheld } = await storageModule();
    const input = await original(30);
    const store = new ProxyStore();
    await store.generate(input, made_from(hashA));
    const replaced = await store.generate(input, made_from(hashA), {
      longEdge: 32,
    });
    assert.deepEqual(sizeOf(replaced), [32, 18]);

    for (const manager of [globalThis.navigator.locks, new FakeLocks()]) {
      globalThis.navigator.locks = manager;
      let runs = 0;
      await assert.rejects(
        whenProxyUnheld(hashA, async () => {
          runs += 1;
          throw new Error("the body failed");
        }),
        /the body failed/,
      );
      assert.equal(runs, 1);
    }
  } finally {
    opfs.close();
  }
});

test("a replacement that does not fit in storage leaves the kept proxy, whether or not files move", async () => {
  const refusedMove = async () => {
    throw new DOMException("not here", "InvalidModificationError");
  };
  for (const [move, step] of [
    [false, "write"],
    [false, "close"],
    [refusedMove, "write"],
    [refusedMove, "close"],
  ]) {
    let full = false;
    const opfs = origin({
      move,
      refuse(name, at) {
        if (full && name === `${hashA}.mp4` && at === step)
          throw new DOMException("no space left", "QuotaExceededError");
      },
    });
    try {
      const { ProxyStore } = await storeModule();
      const input = await original(30);
      const store = new ProxyStore();
      await store.generate(input, made_from(hashA));
      const before = bytesOf(opfs, hashA);
      full = true;
      await assert.rejects(
        store.generate(input, made_from(hashA), { longEdge: 32 }),
        { code: "storage_quota_exceeded", operation: "proxy" },
      );
      assert.deepEqual(bytesOf(opfs, hashA), before);
      assert.deepEqual(opfs.files(), [`${hashA}.json`, `${hashA}.mp4`]);
      full = false;
      const replaced = await store.generate(input, made_from(hashA), {
        longEdge: 32,
      });
      assert.deepEqual(sizeOf(replaced), [32, 18]);
    } finally {
      opfs.close();
    }
  }
});

test("a proxy whose record does not fit in storage is not kept", async () => {
  const opfs = origin({
    refuse(name) {
      if (name === `${hashA}.json`)
        throw new DOMException("no space left", "QuotaExceededError");
    },
  });
  try {
    const { ProxyStore } = await storeModule();
    await assert.rejects(
      new ProxyStore().generate(await original(30), made_from(hashA)),
      { code: "storage_quota_exceeded" },
    );
    assert.deepEqual(opfs.files(), []);
  } finally {
    opfs.close();
  }
});

async function clipSession() {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  const { createEditor } = await import("../dist/index.js");
  const { createBrowserBridge } = await import("../dist/browser/index.js");
  const editor = createEditor();
  const staged = [];
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions: wasm,
    mediaAdapter: {
      async stage(file) {
        const entry = { file, disposed: false };
        staged.push(entry);
        return {
          runtime: {
            id: file.name,
            kind: "video",
            file,
            width: WIDTH,
            height: HEIGHT,
          },
          description: {},
          fingerprint: file.fingerprint ?? {},
          dispose() {
            entry.disposed = true;
          },
        };
      },
    },
  });
  const clip = await original(30);
  clip.fingerprint = made_from(hashA);
  const {
    assetIds: [id],
  } = await bridge.importFiles([clip]);
  return {
    id,
    editor,
    bridge,
    staged,
    async close() {
      await bridge.dispose();
      editor.dispose();
    },
  };
}

for (const [page, open, onDisk] of [
  ["whose private storage is refused", refusedOrigin, false],
  ["that can write files (control)", () => origin(), true],
])
  test(
    `a bridge making a proxy of every import in a page ${page} holds at most 512 MiB of them in memory`,
    { skip },
    async () => {
      const opfs = open();
      try {
        const { bridge, close } = await clipSession();
        for (const digit of "bcdef") {
          const clip = await original(FRAMES, `${digit}.mp4`);
          clip.fingerprint = made_from(digit.repeat(64));
          const {
            assetIds: [id],
          } = await bridge.importFiles([clip]);
          await bridge.generateProxy(id).catch((error) => {
            assert.equal(error.code, "resource_limit");
          });
        }
        const listed = await bridge.listProxies();
        const bytes = listed.reduce((sum, proxy) => sum + proxy.bytes, 0);
        assert.equal(opfs.files().length > 0, onDisk);
        assert.ok(listed.length === 5 || !onDisk);
        assert.ok(onDisk || bytes <= 512 * MiB, `${bytes} bytes in memory`);
        await close();
      } finally {
        opfs.close();
      }
    },
  );

test(
  "the bridge replaces the proxy it reads itself when asked for another size",
  { skip },
  async () => {
    const opfs = origin();
    try {
      const { bridge, id, staged, close } = await clipSession();
      await bridge.generateProxy(id);
      const [, first] = staged;
      encoder.encoded = 0;
      await bridge.generateProxy(id, { longEdge: 1920 });
      assert.equal(encoder.encoded, 0, "the adopted proxy has that size");
      assert.equal(first.disposed, false);

      await bridge.generateProxy(id, { longEdge: 32 });
      assert.equal(first.disposed, true);
      assert.equal(bridge.proxyStatus(id).available, true);
      assert.equal(staged.length, 3);
      const { ProxyStore } = await storeModule();
      assert.deepEqual(sizeOf(await new ProxyStore().find(hashA)), [32, 18]);
      assert.equal((await bridge.listProxies()).length, 1);
      const { removeKeptProxies } = await storageModule();
      assert.deepEqual((await removeKeptProxies([hashA])).inUse, [hashA]);
      await close();
      assert.deepEqual((await removeKeptProxies([hashA])).removed, [hashA]);
    } finally {
      opfs.close();
    }
  },
);

test(
  "a proxy another page reads keeps serving the bridge that failed to replace it",
  { skip },
  async () => {
    const opfs = origin();
    try {
      const { holdProxy } = await storageModule();
      const { bridge, id, close } = await clipSession();
      await bridge.generateProxy(id);
      const before = bytesOf(opfs, hashA);
      const reading = await holdProxy(hashA);
      await assert.rejects(bridge.generateProxy(id, { longEdge: 32 }), {
        code: "proxy_in_use",
      });
      assert.deepEqual(bridge.proxyStatus(id), {
        available: true,
        generating: null,
        reading: "original",
      });
      assert.deepEqual(bytesOf(opfs, hashA), before);
      await reading.release();
      await bridge.generateProxy(id, { longEdge: 32 });
      await close();
    } finally {
      opfs.close();
    }
  },
);

test(
  "a long edge no proxy can have is refused before anything is made",
  { skip },
  async () => {
    const opfs = origin();
    try {
      const { bridge, id, close } = await clipSession();
      encoder.encoded = 0;
      for (const longEdge of [0, 1, -4, 1.5, Number.NaN, 16_385, null, "960"])
        await assert.rejects(
          bridge.generateProxy(id, { longEdge }),
          { code: "invalid_proxy_long_edge", entityId: id },
          String(longEdge),
        );
      assert.equal(encoder.encoded, 0);
      assert.equal(bridge.proxyStatus(id).generating, null);
      await close();
    } finally {
      opfs.close();
    }
  },
);

test(
  "the bridge holds the proxies it reads, lists them, and lets them go to remove them",
  { skip },
  async () => {
    const opfs = origin();
    try {
      const wasm = await import(
        pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
      );
      wasm.initSync({
        module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
      });
      const { createEditor } = await import("../dist/index.js");
      const { createBrowserBridge } = await import("../dist/browser/index.js");
      const { removeKeptProxies } = await storageModule();
      const editor = createEditor();
      const staged = [];
      const bridge = createBrowserBridge({
        editor,
        audio: false,
        assetDecisions: wasm,
        mediaAdapter: {
          async stage(file) {
            const entry = { file, disposed: false };
            staged.push(entry);
            return {
              runtime: { id: file.name, kind: "video", file, width: 64 },
              description: {},
              fingerprint: file.fingerprint ?? {},
              dispose() {
                entry.disposed = true;
              },
            };
          },
        },
      });
      const clip = await original(30);
      clip.fingerprint = made_from(hashA);
      const { assetIds } = await bridge.importFiles([clip]);
      await bridge.generateProxy(assetIds[0]);
      assert.equal(bridge.proxyStatus(assetIds[0]).available, true);
      const proxy = staged.find((entry) => diskFiles.has(entry.file));
      assert.ok(proxy, "the bridge reads the proxy from its file");

      assert.deepEqual(
        (await bridge.listProxies()).map(({ hash }) => hash),
        [hashA],
      );
      assert.deepEqual(await removeKeptProxies([hashA]), {
        removed: [],
        inUse: [hashA],
      });
      assert.deepEqual(await bridge.removeProxies([hashA]), {
        removed: [hashA],
        inUse: [],
      });
      assert.equal(proxy.disposed, true);
      assert.equal(bridge.proxyStatus(assetIds[0]).available, false);
      assert.deepEqual(opfs.files(), []);
      assert.deepEqual(await bridge.listProxies(), []);
      await bridge.dispose();
      editor.dispose();
    } finally {
      opfs.close();
    }
  },
);

test("a proxy keeps its original's timestamps, so it is read for the original's source times", async () => {
  // First frame at 1.5 s: a proxy starting at zero would show each picture 1.5 s early.
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const { probeEvidence } =
      await import("../dist/browser/runtime/fingerprint.js");
    const late = await original(60, "late.mp4", 1.5);
    const recorded = await probeEvidence(late);
    assert.equal(recorded.duration_ticks, 3.5 * 120_000);
    const { record, file } = await new ProxyStore().generate(
      late,
      made_from(hashA),
    );
    assert.equal(record.duration_ticks, recorded.duration_ticks);
    const input = new Input({
      source: new BlobSource(file),
      formats: ALL_FORMATS,
    });
    try {
      assert.equal(await input.getFirstTimestamp(), 1.5);
    } finally {
      input.dispose();
    }
  } finally {
    opfs.close();
  }
});

test("a proxy that would lack audio its original records is refused before it is converted", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const { probeEvidence } =
      await import("../dist/browser/runtime/fingerprint.js");
    const clip = await original(60, "voice.mp4", 0, { opus: true });
    const recorded = await probeEvidence(clip);
    assert.ok(recorded.streams.audio, "the fingerprint records the audio");
    encoder.encoded = 0;
    await assert.rejects(
      new ProxyStore().generate(clip, { ...made_from(hashA), ...recorded }),
      (error) =>
        error.code === "unsupported_media" &&
        /cannot convert its audio \(undecodable_source_codec\)/.test(
          error.message,
        ),
    );
    // Setting the conversion up may encode one picture to configure the encoder.
    assert.ok(encoder.encoded <= 1, `${encoder.encoded} pictures encoded`);
    assert.deepEqual(opfs.files(), []);
    const found = await new ProxyStore().generate(clip, made_from(hashB));
    assert.equal(found.record.audio_sample_rate, undefined);
  } finally {
    opfs.close();
  }
});

test("a proxy cancelled while it is set up is never converted, and a cancel rejects with its reason", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await storeModule();
    const input = await original(120);
    const early = new AbortController();
    encoder.encoded = 0;
    const pending = new ProxyStore().generate(input, made_from(hashA), {
      signal: early.signal,
    });
    early.abort(new Error("panel closed"));
    await assert.rejects(pending, { message: "panel closed" });
    assert.equal(encoder.encoded, 0, "nothing was encoded");
    assert.deepEqual(opfs.files(), []);
    const late = new AbortController();
    encoder.onEncode = () => {
      if (encoder.encoded === 30) late.abort(new Error("export started"));
    };
    await assert.rejects(
      new ProxyStore().generate(input, made_from(hashA), {
        signal: late.signal,
      }),
      { message: "export started" },
    );
    encoder.onEncode = () => {};
    assert.deepEqual(opfs.files(), []);
  } finally {
    encoder.onEncode = () => {};
    opfs.close();
  }
});

function placeClip(editor, id) {
  const trackId = crypto.randomUUID();
  const span = { start: 0, end: 120000 };
  const placed = editor.dispatch({
    type: "transaction",
    commands: [
      {
        type: "track.add",
        track: { id: trackId, kind: "video", name: "V", clips: [] },
      },
      {
        type: "clip.insert",
        trackId,
        clip: {
          id: crypto.randomUUID(),
          source_id: id,
          timeline_range: span,
          source_range: span,
          time_map: { type: "forward" },
        },
      },
    ],
  });
  assert.ok(placed.ok, placed.error?.message);
}

for (const [what, media, offline] of [
  ["an online source's proxy the preview shows", "proxies", false],
  ["an online source's proxy the preview does not show", "original", false],
  ["the proxy that stands in for an offline source", "original", true],
])
  test(`removeProxies removes ${what}`, { skip }, async () => {
    const { FakeCanvas } = await import("./support/preview-stubs.mjs");
    const opfs = origin();
    try {
      const { editor, bridge, id, close } = await clipSession();
      placeClip(editor, id);
      await bridge.bindPreview(new FakeCanvas(WIDTH, HEIGHT));
      await bridge.generateProxy(id);
      if (offline) {
        const asset = editor.document.assets[id];
        const put = editor.dispatch({
          type: "asset.put",
          asset: { ...asset, missing: true },
        });
        assert.ok(put.ok, put.error?.message);
      }
      bridge.setPreviewMedia(media);
      assert.equal(await bridge.seek(0), true);
      assert.equal(
        bridge.proxyStatus(id).reading,
        offline || media === "proxies" ? "proxy" : "original",
      );
      assert.deepEqual(await bridge.removeProxies([hashA]), {
        removed: [hashA],
        inUse: [],
      });
      assert.deepEqual(opfs.files(), []);
      assert.equal(bridge.proxyStatus(id).available, false);
      await close();
    } finally {
      opfs.close();
    }
  });

test(
  "removing a proxy while it is being adopted removes it",
  { skip },
  async () => {
    const opfs = origin();
    try {
      const first = await clipSession();
      await first.bridge.generateProxy(first.id);
      await first.close();
      const { editor, bridge, id, close } = await clipSession();
      placeClip(editor, id);
      const conform = bridge.conform("preview_proxy");
      const removal = bridge.removeProxies([hashA]);
      await conform;
      assert.deepEqual(await removal, { removed: [hashA], inUse: [] });
      assert.deepEqual(opfs.files(), []);
      assert.equal(bridge.proxyStatus(id).available, false);
      await close();
    } finally {
      opfs.close();
    }
  },
);
