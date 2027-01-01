import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { ALL_FORMATS, BlobSource, EncodedPacketSink, Input } from "mediabunny";

import {
  DEFAULT_MAX_AUDIO_CHANNELS,
  DEFAULT_MAX_AUDIO_FRAMES,
  DEFAULT_MAX_MASK_PIXELS,
  MASK_FORMAT_LUMA8,
  decodeRecords,
  loadPlugin,
  restorePlugin,
  transferablePlugin,
} from "../dist/plugins.js";
import {
  AudioWavWriter,
  MATTE_KEYFRAME_INTERVAL,
  MatteVideoWriter,
  encodeFloat32WavBlob,
  matteVideoFrameInit,
  packLuma8ToI420,
  runProcessor,
  sourceMadeBy,
} from "../dist/process.js";
import { validateProject } from "../dist/project.js";
import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";
import { prepackedPlugin } from "../../../../scripts/lib/prepacked-plugins.mjs";

const root = resolve(import.meta.dirname, "..", "..", "..", "..");
const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");

let cachedWasm;

async function packagedWasmOrNull() {
  if (cachedWasm !== undefined) return cachedWasm;
  if (!existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"))) {
    cachedWasm = null;
    return null;
  }
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  cachedWasm = wasm;
  return wasm;
}

const skipWithoutWasm = (t) =>
  t.skip(
    recordSkip({
      suite: suiteOf(import.meta.url),
      test: t.name,
      capability: "wasm",
      reason: "the packaged wasm is not built",
    }),
  );

function packedFixtureOrNull(name) {
  const fromEnv = prepackedPlugin(`fixtures/${name}`, { native: false });
  if (fromEnv !== undefined) return fromEnv;
  const fallbackDir = join(
    root,
    "plugins",
    "target",
    "browser-fixtures",
    "fixtures",
    name,
  );
  const manifest = join(fallbackDir, "manifest.json");
  if (!existsSync(manifest)) return undefined;
  return prepackedPlugin(`fixtures/${name}`, {
    native: false,
    env: {
      ALPHA2_PLUGINS_DIR: join(root, "plugins", "target", "browser-fixtures"),
    },
  });
}

async function loadPackedFixture(name) {
  const packed = packedFixtureOrNull(name);
  if (packed === undefined) return null;
  const baseUrl = `https://fixtures.test/${name}/`;
  const wasm = await packagedWasmOrNull();
  const plugin = await loadPlugin(
    wasm,
    `${baseUrl}manifest.json`,
    packed.sha256,
    {
      fetch: async (url) => {
        const relative = new URL(url).pathname.slice(`/${name}/`.length);
        const filePath = join(packed.dir, relative);
        if (!existsSync(filePath)) return new Response(null, { status: 404 });
        return new Response(readFileSync(filePath));
      },
    },
  );
  return { plugin, packed };
}

function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

function record(tag, output, body) {
  const header = new DataView(new ArrayBuffer(8));
  header.setUint8(0, tag);
  header.setUint16(2, output, true);
  header.setUint32(4, body.byteLength, true);
  return [...new Uint8Array(header.buffer), ...body];
}

function fields(write) {
  const parts = [];
  const add = (size, set) => {
    const view = new DataView(new ArrayBuffer(size));
    set(view);
    parts.push(...new Uint8Array(view.buffer));
  };
  write({
    i64: (value) => add(8, (view) => view.setBigInt64(0, BigInt(value), true)),
    u32: (value) => add(4, (view) => view.setUint32(0, value, true)),
    f32: (value) => add(4, (view) => view.setFloat32(0, value, true)),
    bytes: (value) => parts.push(...value),
  });
  return new Uint8Array(parts);
}

const CONTEXT = {
  range: { start: 0, end: 120_000 },
  passes: [{ start: 0, direction: "forward" }],
  from: "source",
  video: null,
  audio: null,
};

const BASE_PROJECT = {
  schema_version: 1,
  id: "process-test",
  name: "Process Test",
  settings: {
    width: 320,
    height: 180,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48_000,
  },
  sources: [
    {
      id: "clip",
      kind: "video",
      locator: "clip.mp4",
      has_audio: true,
    },
  ],
  timeline: { tracks: [] },
};

function installFakeWebCodecs({
  acceptCodec = (codec) => codec.startsWith("vp09"),
} = {}) {
  const prevEncoder = globalThis.VideoEncoder;
  const prevFrame = globalThis.VideoFrame;
  const encodedCalls = [];
  const probedCodecs = [];
  const createdFrames = [];

  class FakeVideoFrame {
    constructor(data, init) {
      this.data = data;
      this.init = init;
      this.closed = false;
      createdFrames.push(this);
    }
    close() {
      this.closed = true;
    }
  }

  class FakeVideoEncoder {
    constructor({ output }) {
      this.#output = output;
      this.state = "unconfigured";
      this.encodeQueueSize = 0;
    }
    #output;
    static async isConfigSupported(config) {
      probedCodecs.push(config.codec);
      if (acceptCodec(config.codec)) return { supported: true, config };
      return { supported: false };
    }
    configure(config) {
      this.config = config;
      this.state = "configured";
    }
    encode(frame, options) {
      encodedCalls.push({
        timestamp: frame.init.timestamp,
        duration: frame.init.duration,
        fullRange: frame.init.colorSpace.fullRange,
        keyFrame: options?.keyFrame === true,
      });
      const isAvc = this.config.codec.startsWith("avc1");
      const payload = isAvc
        ? new Uint8Array([0x00, 0x00, 0x00, 0x04, 0x65, 0x88, 0x84, 0x21])
        : new Uint8Array([0x82, 0x49, 0x83, 0x42, 0x00, 0x00, 0x00, 0x00]);
      const description = isAvc
        ? new Uint8Array([
            0x01, 0x64, 0x00, 0x1f, 0xff, 0xe1, 0x00, 0x04, 0x67, 0x64, 0x00,
            0x1f, 0x01, 0x00, 0x02, 0x68, 0xee,
          ])
        : undefined;
      const chunk = {
        type: options?.keyFrame ? "key" : "delta",
        timestamp: frame.init.timestamp,
        duration: frame.init.duration ?? 33_333,
        byteLength: payload.byteLength,
        copyTo(dest) {
          new Uint8Array(
            dest.buffer ?? dest,
            dest.byteOffset ?? 0,
            payload.byteLength,
          ).set(payload);
        },
      };
      this.#output(chunk, {
        decoderConfig: {
          codec: this.config.codec,
          codedWidth: this.config.width,
          codedHeight: this.config.height,
          ...(description === undefined ? {} : { description }),
        },
      });
    }
    async flush() {}
    close() {
      this.state = "closed";
    }
  }

  globalThis.VideoFrame = FakeVideoFrame;
  globalThis.VideoEncoder = FakeVideoEncoder;
  return {
    encodedCalls,
    probedCodecs,
    createdFrames,
    restore() {
      globalThis.VideoEncoder = prevEncoder;
      globalThis.VideoFrame = prevFrame;
    },
  };
}

async function readMp4FirstPacketTimestamp(blob) {
  const input = new Input({
    source: new BlobSource(blob),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryVideoTrack();
    assert.ok(track !== null);
    const sink = new EncodedPacketSink(track);
    const first = await sink.getFirstPacket();
    assert.ok(first !== null);
    return first.timestamp;
  } finally {
    input.dispose();
  }
}

async function buildWasmPlugin({
  kind = "extractor",
  descriptor,
  begin = "i32.const 0",
  video = "i32.const 0",
  audio = "i32.const 0",
  end = "i32.const 0",
  fieldsWat = "",
  extraResources = [],
  files = {},
}) {
  const binaryen = (await import("binaryen")).default;
  const json = JSON.stringify(descriptor);
  const packed = (BigInt(json.length) << 32n).toString();
  const module = binaryen.parseText(`(module
    (import "alpha2" "fail" (func $fail (param i32 i32)))
    (import "alpha2" "log" (func $log (param i32 i32 i32)))
    (import "alpha2" "emit" (func $emit (param i32 i32) (result i32)))
    (import "alpha2" "resource_size" (func $size (param i32 i32) (result i64)))
    (import "alpha2" "resource_read" (func $read (param i32 i32 i32 i32) (result i32)))
    (memory (export "memory") 16)
    ${fieldsWat}
    (data (i32.const 0) "${json.replaceAll('"', "\\22")}")
    (func (export "alpha2_abi") (result i32) i32.const 1)
    (func (export "alpha2_describe") (result i64) i64.const ${packed})
    (func (export "alpha2_alloc") (param i32 i32) (result i32) i32.const 65536)
    (func (export "alpha2_free") (param i32 i32 i32))
    (func (export "alpha2_begin") (param i32 i32) (result i32) (local $n i64) ${begin})
    (func (export "alpha2_pass") (param i32 i32) (result i32) i32.const 0)
    (func (export "alpha2_video") (param i64 i32 i32 i32 i32 i32) (result i32) (local $n i64) ${video})
    (func (export "alpha2_audio") (param i64 i64 i32 i32 i32 i32 i32) (result i32) (local $n i64) ${audio})
    (func (export "alpha2_end") (result i32) (local $n i64) ${end}))`);
  const wasm = module.emitBinary();
  module.dispose();
  const manifestBytes = new TextEncoder().encode(
    JSON.stringify({
      id: descriptor.id,
      version: "1.0.0",
      abi: "alpha2-plugin/1",
      kind,
      artifacts: [
        {
          target: "wasm32",
          type: "wasm",
          url: "plugin.wasm",
          sha256: sha256(wasm),
          bytes: wasm.byteLength,
        },
      ],
      ...(extraResources.length === 0 ? {} : { resources: extraResources }),
      descriptor,
    }),
  );
  const manifestSha = sha256(manifestBytes);
  const allFiles = {
    "manifest.json": manifestBytes,
    "plugin.wasm": wasm,
    ...files,
  };
  return { manifestSha, allFiles };
}

test("decodeRecords reads tag 4 audio_block and tag 5 mask_frame and refuses invalid bounds", () => {
  const audioBody = fields((w) => {
    w.i64(480);
    w.u32(2);
    w.u32(48_000);
    w.u32(2);
    w.f32(0.25);
    w.f32(-0.5);
    w.f32(0.75);
    w.f32(1.0);
  });
  const maskBody = fields((w) => {
    w.i64(4000);
    w.u32(2);
    w.u32(2);
    w.u32(MASK_FORMAT_LUMA8);
    w.bytes([0, 128, 255, 64]);
  });
  const batch = new Uint8Array([
    ...record(4, 0, audioBody),
    ...record(5, 1, maskBody),
  ]);
  const decoded = decodeRecords(batch);
  assert.equal(decoded.length, 2);
  assert.equal(decoded[0].kind, "audio_block");
  assert.equal(decoded[0].output, 0);
  assert.equal(decoded[0].startSample, 480);
  assert.equal(decoded[0].frames, 2);
  assert.equal(decoded[0].rate, 48_000);
  assert.equal(decoded[0].channels, 2);
  assert.deepEqual([...decoded[0].samples], [0.25, -0.5, 0.75, 1.0]);
  assert.equal(decoded[1].kind, "mask_frame");
  assert.equal(decoded[1].output, 1);
  assert.equal(decoded[1].time, 4000);
  assert.equal(decoded[1].width, 2);
  assert.equal(decoded[1].height, 2);
  assert.equal(decoded[1].format, MASK_FORMAT_LUMA8);
  assert.deepEqual([...decoded[1].data], [0, 128, 255, 64]);

  const tooManyFrames = fields((w) => {
    w.i64(0);
    w.u32(DEFAULT_MAX_AUDIO_FRAMES + 1);
    w.u32(48_000);
    w.u32(1);
  });
  assert.throws(
    () => decodeRecords(new Uint8Array(record(4, 0, tooManyFrames))),
    { code: "INVALID_EMIT", message: /more frames/ },
  );

  const tooManyChannels = fields((w) => {
    w.i64(0);
    w.u32(1);
    w.u32(48_000);
    w.u32(DEFAULT_MAX_AUDIO_CHANNELS + 1);
  });
  assert.throws(
    () => decodeRecords(new Uint8Array(record(4, 0, tooManyChannels))),
    { code: "INVALID_EMIT", message: /more channels/ },
  );

  const audioOverflow = fields((w) => {
    w.i64(0);
    w.u32(1024);
    w.u32(48_000);
    w.u32(2);
  });
  assert.throws(
    () => decodeRecords(new Uint8Array(record(4, 0, audioOverflow))),
    { code: "INVALID_EMIT", message: /fields end early/ },
  );

  const badMaskFormat = fields((w) => {
    w.i64(0);
    w.u32(1);
    w.u32(1);
    w.u32(1);
    w.bytes([255]);
  });
  assert.throws(
    () => decodeRecords(new Uint8Array(record(5, 0, badMaskFormat))),
    { code: "INVALID_EMIT", message: /unknown mask frame format/ },
  );

  const hugeMask = fields((w) => {
    w.i64(0);
    w.u32(0xffff_ffff);
    w.u32(0xffff_ffff);
    w.u32(MASK_FORMAT_LUMA8);
  });
  assert.throws(() => decodeRecords(new Uint8Array(record(5, 0, hugeMask))), {
    code: "INVALID_EMIT",
    message: /more pixels/,
  });

  const overMaskCap = fields((w) => {
    w.i64(0);
    w.u32(2049);
    w.u32(2048);
    w.u32(MASK_FORMAT_LUMA8);
  });
  assert.ok(2049 * 2048 > DEFAULT_MAX_MASK_PIXELS);
  assert.throws(
    () => decodeRecords(new Uint8Array(record(5, 0, overMaskCap))),
    { code: "INVALID_EMIT", message: /more pixels/ },
  );

  const truncatedMask = fields((w) => {
    w.i64(0);
    w.u32(4);
    w.u32(4);
    w.u32(MASK_FORMAT_LUMA8);
    w.bytes([1, 2, 3]);
  });
  assert.throws(
    () => decodeRecords(new Uint8Array(record(5, 0, truncatedMask))),
    { code: "INVALID_EMIT", message: /fields end early/ },
  );
});

test("lazy resources are skipped at loadPlugin, resolved per run, cached, and absent when unmatched", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  const eagerBytes = new TextEncoder().encode("EAGER");
  const modelABytes = new TextEncoder().encode("MODEL_A_DATA");
  const modelBBytes = new TextEncoder().encode("MODEL_B_LONGER");

  const descriptor = {
    id: "alpha2.test.lazy",
    version: 1,
    input: { media: "video", from: ["source"], format: "rgba8", max_size: 64 },
    params_schema: {
      type: "object",
      properties: {
        mode: { type: "string", enum: ["a", "b"], default: "a" },
      },
    },
    outputs: [
      { name: "probe", kind: "scalars", channels: ["eager", "a", "b"] },
    ],
  };

  const watEmitSizes = `
    (i32.store (i32.const 131072) (i32.const 1))
    (i32.store (i32.const 131076) (i32.const 28))
    (i64.store (i32.const 131080) (i64.const 0))
    (i32.store (i32.const 131088) (i32.const 3))
    (i32.store (i32.const 131092) (i32.const 0))
    (f32.store (i32.const 131096) (f32.convert_i64_s (call $size (i32.const 50000) (i32.const 9))))
    (f32.store (i32.const 131100) (f32.convert_i64_s (call $size (i32.const 50100) (i32.const 11))))
    (f32.store (i32.const 131104) (f32.convert_i64_s (call $size (i32.const 50200) (i32.const 11))))
    (drop (call $emit (i32.const 131072) (i32.const 36)))
    i32.const 0`;

  const { manifestSha, allFiles } = await buildWasmPlugin({
    kind: "extractor",
    descriptor,
    fieldsWat: `
      (data (i32.const 50000) "eager.bin")
      (data (i32.const 50100) "model_a.bin")
      (data (i32.const 50200) "model_b.bin")`,
    end: watEmitSizes,
    extraResources: [
      {
        name: "eager.bin",
        url: "resources/eager.bin",
        sha256: sha256(eagerBytes),
        bytes: eagerBytes.byteLength,
      },
      {
        name: "model_a.bin",
        url: "resources/model_a.bin",
        sha256: sha256(modelABytes),
        bytes: modelABytes.byteLength,
        lazy: true,
        when: { mode: ["a"] },
      },
      {
        name: "model_b.bin",
        url: "resources/model_b.bin",
        sha256: sha256(modelBBytes),
        bytes: modelBBytes.byteLength,
        lazy: true,
        when: { mode: ["b"] },
      },
    ],
    files: {
      "resources/eager.bin": eagerBytes,
      "resources/model_a.bin": modelABytes,
      "resources/model_b.bin": modelBBytes,
    },
  });

  const fetches = new Map();
  const countingFetch = async (url) => {
    const path = new URL(url).pathname.slice(1);
    fetches.set(path, (fetches.get(path) ?? 0) + 1);
    const body = allFiles[path];
    if (body === undefined) return new Response(null, { status: 404 });
    return new Response(body);
  };

  const plugin = await loadPlugin(
    wasm,
    "https://plugins.test/manifest.json",
    manifestSha,
    { fetch: countingFetch },
  );
  assert.equal(plugin.kind, "extractor");
  assert.equal(fetches.get("manifest.json"), 1);
  assert.equal(fetches.get("plugin.wasm"), 1);
  assert.equal(fetches.get("resources/eager.bin"), 1);
  assert.equal(fetches.get("resources/model_a.bin") ?? 0, 0);
  assert.equal(fetches.get("resources/model_b.bin") ?? 0, 0);

  const probe = async (target, params) => {
    const ext = target.extractor(params);
    await ext.begin(CONTEXT);
    let captured;
    ext.end({
      sample: (_out, _time, values) => {
        captured = values;
      },
    });
    return captured;
  };

  assert.deepEqual(await probe(plugin, undefined), [
    eagerBytes.byteLength,
    modelABytes.byteLength,
    -1,
  ]);
  assert.equal(fetches.get("resources/model_a.bin"), 1);
  assert.equal(fetches.get("resources/model_b.bin") ?? 0, 0);

  assert.deepEqual(await probe(plugin, { mode: "b" }), [
    eagerBytes.byteLength,
    -1,
    modelBBytes.byteLength,
  ]);
  assert.equal(fetches.get("resources/model_a.bin"), 1);
  assert.equal(fetches.get("resources/model_b.bin"), 1);

  assert.deepEqual(await probe(plugin, { mode: "a" }), [
    eagerBytes.byteLength,
    modelABytes.byteLength,
    -1,
  ]);
  assert.equal(fetches.get("resources/model_a.bin"), 1);
  assert.equal(fetches.get("resources/model_b.bin"), 1);

  const progress = [];
  const fresh = await loadPlugin(
    wasm,
    "https://plugins.test/manifest.json",
    manifestSha,
    { fetch: countingFetch },
  );
  await fresh.prefetch(
    { mode: "b" },
    { onProgress: (report) => progress.push(report) },
  );
  assert.ok(progress.some((p) => p.file === "resources/model_b.bin"));
  const transferred = structuredClone(transferablePlugin(fresh));
  const restored = restorePlugin(transferred);
  const offlineFetch = async () => {
    throw new Error("network must not be called after prefetch");
  };
  const extOffline = restored.extractor({ mode: "b" }, { fetch: offlineFetch });
  await extOffline.begin(CONTEXT);
  let offlineSizes;
  extOffline.end({
    sample: (_out, _time, values) => {
      offlineSizes = values;
    },
  });
  assert.deepEqual(offlineSizes, [
    eagerBytes.byteLength,
    -1,
    modelBBytes.byteLength,
  ]);
});

test("shared lazy resource download survives one caller aborting and aborts only when all callers abort", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  const modelBytes = new TextEncoder().encode("SHARED_LAZY_MODEL");
  const descriptor = {
    id: "alpha2.test.lazy_abort",
    version: 1,
    input: {
      media: "audio",
      from: ["timeline"],
      format: "f32",
      sample_rate: 48_000,
      channels: "source",
      block_frames: 480,
    },
    params_schema: {
      type: "object",
      properties: {
        quality: { type: "string", enum: ["fast", "high"], default: "high" },
      },
    },
    outputs: [
      {
        name: "audio",
        kind: "audio",
        format: "f32",
        sample_rate: 48_000,
        channels: "source",
      },
    ],
  };

  const { manifestSha, allFiles } = await buildWasmPlugin({
    kind: "processor",
    descriptor,
    extraResources: [
      {
        name: "high.bin",
        url: "resources/high.bin",
        sha256: sha256(modelBytes),
        bytes: modelBytes.byteLength,
        lazy: true,
        when: { quality: ["high"] },
      },
    ],
    files: {
      "resources/high.bin": modelBytes,
    },
  });

  const makeDeferredFetch = () => {
    let fetchCount = 0;
    const signals = [];
    const gates = [];
    const fetcher = async (url, init) => {
      const path = new URL(url).pathname.slice(1);
      if (path !== "resources/high.bin") return new Response(allFiles[path]);
      fetchCount += 1;
      const signal = init?.signal;
      signals.push(signal);
      return await new Promise((resolve, reject) => {
        const onAbort = () =>
          reject(
            signal.reason ??
              new DOMException("The operation was aborted.", "AbortError"),
          );
        if (signal?.aborted) {
          onAbort();
          return;
        }
        signal?.addEventListener("abort", onAbort, { once: true });
        gates.push(() => {
          signal?.removeEventListener("abort", onAbort);
          resolve(new Response(modelBytes));
        });
      });
    };
    return {
      fetcher,
      get fetchCount() {
        return fetchCount;
      },
      signals,
      gates,
    };
  };

  const one = makeDeferredFetch();
  const plugin1 = await loadPlugin(
    wasm,
    "https://plugins.test/manifest.json",
    manifestSha,
    { fetch: one.fetcher },
  );
  const firstAbort = new AbortController();
  const secondAbort = new AbortController();
  const p1 = plugin1.prefetch(
    { quality: "high" },
    { signal: firstAbort.signal },
  );
  const p2 = plugin1.prefetch(
    { quality: "high" },
    { signal: secondAbort.signal },
  );
  assert.equal(one.fetchCount, 1);
  assert.equal(one.signals[0]?.aborted, false);

  firstAbort.abort();
  await assert.rejects(p1, (error) => error?.name === "AbortError");
  assert.equal(one.signals[0]?.aborted, false);

  one.gates[0]();
  await p2;
  assert.equal(one.fetchCount, 1);

  const two = makeDeferredFetch();
  const plugin2 = await loadPlugin(
    wasm,
    "https://plugins.test/manifest.json",
    manifestSha,
    { fetch: two.fetcher },
  );
  const a1 = new AbortController();
  const a2 = new AbortController();
  const q1 = plugin2.prefetch({ quality: "high" }, { signal: a1.signal });
  const q2 = plugin2.prefetch({ quality: "high" }, { signal: a2.signal });
  assert.equal(two.fetchCount, 1);
  a1.abort();
  await assert.rejects(q1, (error) => error?.name === "AbortError");
  assert.equal(two.signals[0]?.aborted, false);
  a2.abort();
  await assert.rejects(q2, (error) => error?.name === "AbortError");
  assert.equal(two.signals[0]?.aborted, true);

  const retry = plugin2.prefetch({ quality: "high" });
  assert.equal(two.fetchCount, 2);
  two.gates[1]();
  await retry;

  const three = makeDeferredFetch();
  const plugin3 = await loadPlugin(
    wasm,
    "https://plugins.test/manifest.json",
    manifestSha,
    { fetch: three.fetcher },
  );
  const runAbort = new AbortController();
  const runPromise = runProcessor(
    {
      binding: wasm,
      project: BASE_PROJECT,
      request: {
        params: { quality: "high" },
        input: {
          from: "timeline",
          range: { start: 0, end: 12_000 },
        },
      },
      timelineAudio: (_start, frames) => ({
        left: new Float32Array(frames),
        right: new Float32Array(frames),
      }),
      signal: runAbort.signal,
    },
    plugin3,
  );
  await Promise.resolve();
  assert.equal(three.fetchCount, 1);
  assert.equal(three.signals[0]?.aborted, false);
  runAbort.abort();
  await assert.rejects(runPromise, { code: "ABORTED" });
  assert.equal(three.signals[0]?.aborted, true);
});

test("extractors refuse media emits and processor plugins refuse extractor handles", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  const extractorDesc = {
    id: "alpha2.test.bad-emit",
    version: 1,
    input: { media: "video", from: ["source"], format: "rgba8", max_size: 64 },
    params_schema: { type: "object" },
    outputs: [{ name: "levels", kind: "scalars", channels: ["a"] }],
  };
  const maskRecord = new Uint8Array(
    record(
      5,
      0,
      fields((w) => {
        w.i64(0);
        w.u32(1);
        w.u32(1);
        w.u32(0);
        w.bytes([255]);
      }),
    ),
  );
  const maskEscaped = [...maskRecord]
    .map((b) => `\\${b.toString(16).padStart(2, "0")}`)
    .join("");
  const { manifestSha: extSha, allFiles: extFiles } = await buildWasmPlugin({
    kind: "extractor",
    descriptor: extractorDesc,
    fieldsWat: `(data (i32.const 131072) "${maskEscaped}")`,
    end: `(drop (call $emit (i32.const 131072) (i32.const ${maskRecord.byteLength}))) i32.const 0`,
  });
  const loadedExt = await loadPlugin(
    wasm,
    "https://plugins.test/manifest.json",
    extSha,
    {
      fetch: async (url) =>
        new Response(extFiles[new URL(url).pathname.slice(1)]),
    },
  );
  assert.throws(() => loadedExt.processor(), { code: "PLUGIN_LOAD_FAILED" });
  const ext = loadedExt.extractor();
  await ext.begin(CONTEXT);
  assert.throws(() => ext.end({ sample() {}, word() {}, interval() {} }), {
    code: "INVALID_EMIT",
    message: /incompatible record to sample output levels/,
  });

  const processorDesc = {
    id: "alpha2.test.proc",
    version: 1,
    input: {
      media: "audio",
      from: ["source"],
      format: "f32",
      sample_rate: 48_000,
      channels: "source",
      block_frames: 480,
    },
    params_schema: { type: "object" },
    outputs: [
      {
        name: "audio",
        kind: "audio",
        format: "f32",
        sample_rate: 48_000,
        channels: "source",
      },
    ],
  };
  const sampleRecord = new Uint8Array(
    record(
      1,
      0,
      fields((w) => {
        w.i64(0);
        w.u32(1);
        w.u32(0);
        w.f32(1.0);
      }),
    ),
  );
  const sampleEscaped = [...sampleRecord]
    .map((b) => `\\${b.toString(16).padStart(2, "0")}`)
    .join("");
  const { manifestSha: procSha, allFiles: procFiles } = await buildWasmPlugin({
    kind: "processor",
    descriptor: processorDesc,
    fieldsWat: `(data (i32.const 131072) "${sampleEscaped}")`,
    end: `(drop (call $emit (i32.const 131072) (i32.const ${sampleRecord.byteLength}))) i32.const 0`,
  });
  const loadedProc = await loadPlugin(
    wasm,
    "https://plugins.test/manifest.json",
    procSha,
    {
      fetch: async (url) =>
        new Response(procFiles[new URL(url).pathname.slice(1)]),
    },
  );
  assert.equal(loadedProc.kind, "processor");
  assert.throws(() => loadedProc.extractor(), { code: "PLUGIN_LOAD_FAILED" });
  const proc = loadedProc.processor();
  await proc.begin(CONTEXT);
  assert.throws(() => proc.end({ audioBlock() {}, maskFrame() {} }), {
    code: "INVALID_EMIT",
    message: /incompatible record to audio output audio/,
  });
});

test("AudioWavWriter writes a channel mask and orders its planes", async () => {
  const result = encodeFloat32WavBlob(
    [
      {
        startSample: 1,
        frames: 2,
        rate: 48_000,
        channels: 3,
        samples: new Float32Array([1, 2, 3, 4, 5, 6]),
      },
    ],
    { originSample: 0, channelMask: 0x103, planeOrder: [2, 0, 1] },
  );
  const bytes = new Uint8Array(await result.blob.arrayBuffer());
  const view = new DataView(bytes.buffer);
  assert.equal(bytes.byteLength, 68 + 36);
  assert.equal(result.bytes, 68 + 36);
  assert.equal(view.getUint32(4, true), bytes.byteLength - 8);
  assert.equal(view.getUint32(16, true), 40);
  assert.equal(view.getUint16(20, true), 0xfffe);
  assert.equal(view.getUint16(36, true), 22);
  assert.equal(view.getUint16(38, true), 32);
  assert.equal(view.getUint32(40, true), 0x103);
  assert.equal(
    Buffer.from(bytes.subarray(44, 60)).toString("hex"),
    "0300000000001000800000aa00389b71",
  );
  assert.equal(new TextDecoder().decode(bytes.subarray(60, 64)), "data");
  assert.equal(view.getUint32(64, true), 36);
  assert.deepEqual(
    [...new Float32Array(bytes.buffer.slice(68))],
    [0, 0, 0, 5, 1, 3, 6, 2, 4],
  );
  assert.throws(
    () =>
      encodeFloat32WavBlob(
        [
          {
            startSample: 0,
            frames: 1,
            rate: 48_000,
            channels: 1,
            samples: new Float32Array(1),
          },
        ],
        { channelMask: 4, maxBytes: 71 },
      ),
    { code: "RESOURCE_LIMIT" },
  );
});

test("AudioWavWriter writes valid 32-bit IEEE float RIFF WAV, pads from originSample, and enforces bounds", async () => {
  const result = encodeFloat32WavBlob([
    {
      startSample: 0,
      frames: 2,
      rate: 48_000,
      channels: 2,
      samples: new Float32Array([0.5, -0.5, 1.25, -1.25]),
    },
    {
      startSample: 2,
      frames: 1,
      rate: 48_000,
      channels: 2,
      samples: new Float32Array([0.25, -0.75]),
    },
  ]);

  assert.equal(result.sampleRate, 48_000);
  assert.equal(result.channels, 2);
  assert.equal(result.frames, 3);
  assert.equal(result.bytes, 44 + 3 * 2 * 4);
  const bytes = new Uint8Array(await result.blob.arrayBuffer());
  assert.equal(bytes.byteLength, result.bytes);
  assert.equal(result.sha256, sha256(bytes));

  const view = new DataView(bytes.buffer);
  assert.equal(new TextDecoder().decode(bytes.subarray(0, 4)), "RIFF");
  assert.equal(view.getUint32(4, true), 36 + 24);
  assert.equal(new TextDecoder().decode(bytes.subarray(8, 16)), "WAVEfmt ");
  assert.equal(view.getUint32(16, true), 16);
  assert.equal(view.getUint16(20, true), 3);
  assert.equal(view.getUint16(22, true), 2);
  assert.equal(view.getUint32(24, true), 48_000);
  assert.equal(view.getUint32(28, true), 48_000 * 8);
  assert.equal(view.getUint16(32, true), 8);
  assert.equal(view.getUint16(34, true), 32);
  assert.equal(new TextDecoder().decode(bytes.subarray(36, 40)), "data");
  assert.equal(view.getUint32(40, true), 24);

  const interleaved = Array.from({ length: 6 }, (_, i) =>
    view.getFloat32(44 + i * 4, true),
  );
  assert.deepEqual(interleaved, [0.5, 1.25, -0.5, -1.25, 0.25, -0.75]);

  const padded = encodeFloat32WavBlob(
    [
      {
        startSample: 480_002,
        frames: 2,
        rate: 48_000,
        channels: 1,
        samples: new Float32Array([0.5, -0.25]),
      },
    ],
    { originSample: 480_000, maxFrames: 4 },
  );
  assert.equal(padded.frames, 4);
  const paddedBytes = new Uint8Array(await padded.blob.arrayBuffer());
  const paddedView = new DataView(paddedBytes.buffer);
  assert.deepEqual(
    Array.from({ length: 4 }, (_, i) =>
      paddedView.getFloat32(44 + i * 4, true),
    ),
    [0, 0, 0.5, -0.25],
  );

  const overlap = new AudioWavWriter();
  overlap.writeBlock({
    startSample: 0,
    frames: 4,
    rate: 48_000,
    channels: 1,
    samples: new Float32Array(4),
  });
  assert.throws(
    () =>
      overlap.writeBlock({
        startSample: 3,
        frames: 2,
        rate: 48_000,
        channels: 1,
        samples: new Float32Array(2),
      }),
    { code: "INVALID_EMIT", message: /overlaps/ },
  );

  assert.throws(
    () =>
      encodeFloat32WavBlob(
        [
          {
            startSample: 500_000_000,
            frames: 1,
            rate: 48_000,
            channels: 1,
            samples: new Float32Array([0.5]),
          },
        ],
        { originSample: 0, maxFrames: 48_000 },
      ),
    { code: "RESOURCE_LIMIT" },
  );

  assert.throws(
    () =>
      encodeFloat32WavBlob(
        [
          {
            startSample: 0,
            frames: 4,
            rate: 48_000,
            channels: 1,
            samples: new Float32Array(4),
          },
        ],
        { maxBytes: 52 },
      ),
    { code: "RESOURCE_LIMIT" },
  );

  assert.throws(() => new AudioWavWriter().finish(), {
    code: "EXTRACTOR_FAILED",
  });
});

test("packLuma8ToI420 and matteVideoFrameInit pack full-range luma8 with neutral chroma", () => {
  const evenLuma = new Uint8Array([
    0, 64, 128, 255, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 255,
  ]);
  const even = packLuma8ToI420(evenLuma, 4, 4);
  assert.equal(even.codedWidth, 4);
  assert.equal(even.codedHeight, 4);
  assert.equal(even.data.byteLength, 16 + 4 + 4);
  assert.deepEqual([...even.data.subarray(0, 16)], [...evenLuma]);
  assert.deepEqual([...even.data.subarray(16)], new Array(8).fill(128));

  const evenInit = matteVideoFrameInit(4, 4, 1000, 33_333);
  assert.deepEqual(evenInit, {
    format: "I420",
    codedWidth: 4,
    codedHeight: 4,
    timestamp: 1000,
    duration: 33_333,
    colorSpace: {
      primaries: "bt709",
      transfer: "iec61966-2-1",
      matrix: "bt709",
      fullRange: true,
    },
  });

  const oddLuma = new Uint8Array([0, 128, 255, 10, 20, 30, 40, 50, 60]);
  const odd = packLuma8ToI420(oddLuma, 3, 3);
  assert.equal(odd.codedWidth, 4);
  assert.equal(odd.codedHeight, 4);
  assert.deepEqual(
    [...odd.data.subarray(0, 16)],
    [0, 128, 255, 255, 10, 20, 30, 30, 40, 50, 60, 60, 40, 50, 60, 60],
  );
  assert.deepEqual([...odd.data.subarray(16)], new Array(8).fill(128));

  const oddInit = matteVideoFrameInit(3, 3, 0);
  assert.deepEqual(oddInit.visibleRect, { x: 0, y: 0, width: 3, height: 3 });
  assert.equal(oddInit.colorSpace?.fullRange, true);
});

test("MatteVideoWriter rebases timestamps from rangeStart, reports codec, enforces keyint 15, and muxes MP4", async () => {
  const fake = installFakeWebCodecs({
    acceptCodec: (codec) => codec.startsWith("vp09"),
  });
  try {
    const rangeStart = 1_200_000;
    const writer = new MatteVideoWriter({
      frameRate: { num: 30, den: 1 },
      rangeStart,
    });
    const luma = new Uint8Array(16).fill(255);
    for (let index = 0; index < MATTE_KEYFRAME_INTERVAL + 1; index += 1) {
      await writer.writeFrame({
        time: rangeStart + index * 4000,
        width: 4,
        height: 4,
        format: MASK_FORMAT_LUMA8,
        data: luma,
      });
    }
    const result = await writer.finish();
    assert.equal(result.width, 4);
    assert.equal(result.height, 4);
    assert.equal(result.frames, MATTE_KEYFRAME_INTERVAL + 1);
    assert.equal(result.codec, "vp9");
    assert.ok(fake.probedCodecs.some((c) => c.startsWith("avc1")));
    assert.ok(fake.probedCodecs.at(-1)?.startsWith("vp09"));
    assert.equal(fake.encodedCalls[0].timestamp, 0);
    assert.equal(fake.encodedCalls[1].timestamp, 33_333);
    assert.equal(fake.encodedCalls[0].keyFrame, true);
    assert.equal(fake.encodedCalls[1].keyFrame, false);
    assert.equal(fake.encodedCalls[MATTE_KEYFRAME_INTERVAL].keyFrame, true);
    assert.ok(fake.encodedCalls.every((c) => c.fullRange === true));
    assert.ok(fake.createdFrames.every((f) => f.closed));
    const mp4 = new Uint8Array(await result.blob.arrayBuffer());
    assert.equal(mp4.byteLength, result.bytes);
    assert.equal(result.sha256, sha256(mp4));
    assert.equal(new TextDecoder().decode(mp4.subarray(4, 8)), "ftyp");
    assert.equal(await readMp4FirstPacketTimestamp(result.blob), 0);
    const file = Buffer.from(await result.blob.arrayBuffer());
    assert.notEqual(file.indexOf("moov"), -1);
    assert.ok(file.indexOf("moov") < file.indexOf("mdat"));

    await assert.rejects(() => new MatteVideoWriter().finish(), {
      code: "EXTRACTOR_FAILED",
    });
  } finally {
    fake.restore();
  }
});

test("ExtractSession and ProcessSession produce identical delivery sequences for video and audio", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);

  const stepBoth = (kind, input, makeExtractDesc, makeProcessDesc) => {
    const projectJson = JSON.stringify(BASE_PROJECT);
    const extractSession = new wasm.ExtractSession(
      projectJson,
      JSON.stringify(makeExtractDesc()),
      JSON.stringify({
        extractor: "alpha2.test.parity",
        version: 1,
        input,
        outputs: { out: "out" },
      }),
    );
    const processSession = new wasm.ProcessSession(
      projectJson,
      JSON.stringify(makeProcessDesc()),
      JSON.stringify({
        processor: "alpha2.test.parity",
        version: 1,
        input,
        outputs: ["out"],
      }),
    );
    try {
      const extractCtx = JSON.parse(extractSession.context());
      const processCtx = JSON.parse(processSession.context());
      assert.deepEqual(processCtx, extractCtx);

      const collect = (session, isExtract) => {
        const events = [JSON.parse(session.progress())];
        for (;;) {
          const step = JSON.parse(session.next());
          if (step.step === "done") {
            events.push({
              step: "done",
              progress: JSON.parse(session.progress()),
            });
            break;
          }
          if (step.step === "need") {
            events.push({ step: "need", need: step.need });
            if (step.need.need === "timeline_frame") {
              const rgba = new Uint8Array(
                step.need.width * step.need.height * 4,
              );
              rgba.fill((step.need.time / 4000) & 0xff);
              session.supplyRgbaFrame(
                BigInt(step.need.time),
                step.need.width,
                step.need.height,
                rgba,
              );
            } else if (step.need.need === "timeline_audio") {
              for (;;) {
                const wanted = JSON.parse(session.timelineMixWanted());
                if (wanted === null) break;
                const left = new Float32Array(wanted.frames).fill(0.25);
                const right = new Float32Array(wanted.frames).fill(-0.25);
                session.supplyTimelineMix(left, right);
              }
              session.supplyTimelineAudio();
            }
            continue;
          }
          if (step.step === "pass") {
            events.push({ step, progress: JSON.parse(session.progress()) });
          } else if (step.step === "video") {
            const bytes = session.videoBytes();
            events.push({
              step,
              bytesSha: sha256(bytes),
              progress: JSON.parse(session.progress()),
            });
          } else if (step.step === "audio") {
            const samples = session.audioSamples();
            events.push({
              step,
              samplesSha: sha256(
                new Uint8Array(
                  samples.buffer,
                  samples.byteOffset,
                  samples.byteLength,
                ),
              ),
              progress: JSON.parse(session.progress()),
            });
          }
          if (isExtract) session.emit("[]");
        }
        return events;
      };

      const extractEvents = collect(extractSession, true);
      const processEvents = collect(processSession, false);
      assert.deepEqual(processEvents, extractEvents, kind);
    } finally {
      extractSession.free();
      processSession.free();
    }
  };

  stepBoth(
    "timeline-video",
    {
      from: "timeline",
      range: { start: 1_200_000, end: 1_220_000 },
      size: 64,
      frame_rate: { num: 30, den: 1 },
    },
    () => ({
      id: "alpha2.test.parity",
      version: 1,
      input: {
        media: "video",
        from: ["timeline"],
        format: "rgba8",
        max_size: 128,
      },
      params_schema: { type: "object" },
      outputs: [{ name: "out", kind: "scalars", channels: ["a"] }],
    }),
    () => ({
      id: "alpha2.test.parity",
      version: 1,
      input: {
        media: "video",
        from: ["timeline"],
        format: "rgba8",
        max_size: 128,
      },
      params_schema: { type: "object" },
      outputs: [
        { name: "out", kind: "video_matte", format: "luma8", max_size: 128 },
      ],
    }),
  );

  stepBoth(
    "timeline-audio",
    {
      from: "timeline",
      range: { start: 1_200_000, end: 1_212_000 },
    },
    () => ({
      id: "alpha2.test.parity",
      version: 1,
      input: {
        media: "audio",
        from: ["timeline"],
        format: "f32",
        sample_rate: 48_000,
        channels: "source",
        block_frames: 1024,
      },
      params_schema: { type: "object" },
      outputs: [{ name: "out", kind: "scalars", channels: ["a"] }],
    }),
    () => ({
      id: "alpha2.test.parity",
      version: 1,
      input: {
        media: "audio",
        from: ["timeline"],
        format: "f32",
        sample_rate: 48_000,
        channels: "source",
        block_frames: 1024,
      },
      params_schema: { type: "object" },
      outputs: [
        {
          name: "out",
          kind: "audio",
          format: "f32",
          sample_rate: 48_000,
          channels: "source",
        },
      ],
    }),
  );
});

test("a processor result names its input and the fingerprint of its source", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  const file = new Blob([
    readFileSync(join(root, "tests", "corpus", "audio-3.0.wav")),
  ]);
  const fingerprint = { byte_length: file.size, duration_ticks: 360_000 };
  const project = {
    ...BASE_PROJECT,
    sources: [{ id: "clip", kind: "audio", locator: "clip.wav", fingerprint }],
  };
  const range = { start: 0, end: 12_000 };
  const sound = { format: "f32", sample_rate: 48_000, channels: "source" };
  const processor = {
    describe: () => ({
      id: "com.example.copy",
      version: 3,
      input: {
        media: "audio",
        from: ["source", "timeline"],
        ...sound,
        block_frames: 1024,
      },
      params_schema: { type: "object" },
      outputs: [{ name: "audio", kind: "audio", ...sound }],
    }),
    audio: (block, out) =>
      out.audioBlock(
        "audio",
        block.startSample,
        block.frames,
        block.rate,
        block.channels,
        block.samples,
      ),
  };
  for (const [input, expected, made] of [
    [
      {
        from: "source",
        source_id: "clip",
        range,
        passes: [{ start: 0, direction: "forward" }],
      },
      fingerprint,
      { source_id: "clip", range, input_fingerprint: fingerprint },
    ],
    [{ from: "timeline", range }, null, { range }],
  ]) {
    const { madeBy } = await runProcessor(
      {
        binding: wasm,
        audioBinding: wasm,
        project,
        request: { input },
        media: {
          clip: file,
        },
        timelineAudio: (_start, frames) => ({
          left: new Float32Array(frames),
          right: new Float32Array(frames),
        }),
      },
      processor,
    );
    assert.deepEqual(madeBy.input, input);
    assert.deepEqual(madeBy.input_fingerprint, expected);
    const made_by = sourceMadeBy(madeBy, "audio");
    assert.deepEqual(made_by, {
      processor: "com.example.copy",
      version: 3,
      output: "audio",
      params: {},
      ...made,
    });
    assert.deepEqual(
      validateProject({
        ...project,
        sources: [
          ...project.sources,
          { id: "made", kind: "audio", locator: "made.wav", made_by },
        ],
      }),
      [],
    );
  }
});

test("runProcessor drives fixture audio-gain and matte-box through wasm ProcessSession over a 10 s range", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);

  const audioFixture = await loadPackedFixture("audio-gain");
  const matteFixture = await loadPackedFixture("matte-box");
  if (audioFixture === null || matteFixture === null) {
    return t.skip(
      recordSkip({
        suite: suiteOf(import.meta.url),
        test: t.name,
        capability: "packed-plugins",
        reason: "packed fixture plugins are not available",
      }),
    );
  }

  const audioProgress = [];
  const audioResult = await runProcessor(
    {
      binding: wasm,
      project: BASE_PROJECT,
      request: {
        params: { gain: 0.5, skip_leading_samples: 480 },
        input: {
          from: "timeline",
          range: { start: 1_200_000, end: 1_212_000 },
        },
      },
      timelineAudio: (_start, frames) => ({
        left: new Float32Array(frames).fill(0.8),
        right: new Float32Array(frames).fill(-0.4),
      }),
      onProgress: (p) => audioProgress.push(p),
    },
    audioFixture.plugin,
  );
  assert.ok(audioProgress.length >= 2);
  assert.ok(audioProgress.every((p) => p.phase === "process"));
  assert.equal(audioResult.madeBy.processor, "alpha2.test.audio_gain");
  assert.equal(
    audioResult.madeBy.plugin?.manifest_sha256,
    audioFixture.packed.sha256,
  );
  assert.match(
    audioResult.madeBy.plugin?.artifact_sha256 ?? "",
    /^[0-9a-f]{64}$/,
  );
  const audioOut = audioResult.outputs.audio;
  assert.equal(audioOut.kind, "audio");
  assert.equal(audioOut.sampleRate, 48_000);
  assert.equal(audioOut.channels, 2);
  assert.equal(audioOut.frames, 4800);
  const wavBytes = new Uint8Array(await audioOut.blob.arrayBuffer());
  assert.equal(audioOut.sha256, sha256(wavBytes));
  const wavView = new DataView(wavBytes.buffer);
  for (let frame = 0; frame < 480; frame += 1) {
    assert.equal(wavView.getFloat32(44 + frame * 8, true), 0);
    assert.equal(wavView.getFloat32(44 + frame * 8 + 4, true), 0);
  }
  assert.ok(Math.abs(wavView.getFloat32(44 + 480 * 8, true) - 0.4) < 1e-5);
  assert.ok(Math.abs(wavView.getFloat32(44 + 480 * 8 + 4, true) + 0.2) < 1e-5);

  await assert.rejects(
    runProcessor(
      {
        binding: wasm,
        project: BASE_PROJECT,
        request: {
          params: { emit_nothing: true },
          input: {
            from: "timeline",
            range: { start: 1_200_000, end: 1_212_000 },
          },
        },
        timelineAudio: (_start, frames) => ({
          left: new Float32Array(frames).fill(0.5),
          right: new Float32Array(frames).fill(0.5),
        }),
      },
      audioFixture.plugin,
    ),
    { code: "EXTRACTOR_FAILED" },
  );

  const fake = installFakeWebCodecs({
    acceptCodec: (codec) => codec.startsWith("avc1"),
  });
  try {
    const matteResult = await runProcessor(
      {
        binding: wasm,
        project: BASE_PROJECT,
        request: {
          input: {
            from: "timeline",
            range: { start: 1_200_000, end: 1_220_000 },
            size: 64,
            frame_rate: { num: 30, den: 1 },
          },
        },
        timelineFrame: (_time, width, height) => ({
          width,
          height,
          rgba: new Uint8Array(width * height * 4),
        }),
      },
      matteFixture.plugin,
    );
    assert.equal(matteResult.madeBy.processor, "alpha2.test.matte_box");
    assert.equal(
      matteResult.madeBy.plugin?.manifest_sha256,
      matteFixture.packed.sha256,
    );
    const matteOut = matteResult.outputs.matte;
    assert.equal(matteOut.kind, "video_matte");
    assert.equal(matteOut.codec, "h264");
    assert.equal(matteOut.width, 256);
    assert.equal(matteOut.height, 256);
    assert.equal(matteOut.frames, 5);
    assert.equal(fake.encodedCalls[0].timestamp, 0);
    assert.equal(fake.encodedCalls[1].timestamp, 33_333);
    assert.equal(await readMp4FirstPacketTimestamp(matteOut.blob), 0);

    await assert.rejects(
      runProcessor(
        {
          binding: wasm,
          project: BASE_PROJECT,
          request: {
            params: { width: 255, height: 256 },
            input: {
              from: "timeline",
              range: { start: 1_200_000, end: 1_208_000 },
              size: 64,
              frame_rate: { num: 30, den: 1 },
            },
          },
          timelineFrame: (_time, width, height) => ({
            width,
            height,
            rgba: new Uint8Array(width * height * 4),
          }),
        },
        matteFixture.plugin,
      ),
      { code: "INVALID_EMIT" },
    );

    await assert.rejects(
      runProcessor(
        {
          binding: wasm,
          project: BASE_PROJECT,
          request: {
            params: { emit_nothing: true },
            input: {
              from: "timeline",
              range: { start: 1_200_000, end: 1_208_000 },
              size: 64,
              frame_rate: { num: 30, den: 1 },
            },
          },
          timelineFrame: (_time, width, height) => ({
            width,
            height,
            rgba: new Uint8Array(width * height * 4),
          }),
        },
        matteFixture.plugin,
      ),
      { code: "EXTRACTOR_FAILED" },
    );
  } finally {
    fake.restore();
  }
});

test("runProcessor enforces ProcessSession emit rules with host error codes", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);

  const fake = installFakeWebCodecs();
  try {
    const videoDescriptor = {
      id: "alpha2.test.video_rules",
      version: 1,
      input: {
        media: "video",
        from: ["timeline"],
        format: "rgba8",
        max_size: 64,
      },
      params_schema: { type: "object" },
      outputs: [
        { name: "matte", kind: "video_matte", format: "luma8", max_size: 64 },
        { name: "extra", kind: "video_matte", format: "luma8", max_size: 64 },
      ],
    };
    const videoReq = (outputs = ["matte"]) => ({
      binding: wasm,
      project: BASE_PROJECT,
      request: {
        input: {
          from: "timeline",
          range: { start: 1_200_000, end: 1_208_000 },
          size: 64,
          frame_rate: { num: 30, den: 1 },
        },
        outputs,
      },
      timelineFrame: (_time, width, height) => ({
        width,
        height,
        rgba: new Uint8Array(width * height * 4),
      }),
    });

    await assert.rejects(
      runProcessor(videoReq(), {
        describe: () => videoDescriptor,
        video(frame, out) {
          out.maskFrame(
            "matte",
            frame.time,
            3,
            3,
            MASK_FORMAT_LUMA8,
            new Uint8Array(9),
          );
        },
      }),
      { code: "INVALID_EMIT" },
    );

    await assert.rejects(
      runProcessor(videoReq(), {
        describe: () => videoDescriptor,
        video(frame, out) {
          out.maskFrame(
            "matte",
            frame.time + 1000,
            4,
            4,
            MASK_FORMAT_LUMA8,
            new Uint8Array(16),
          );
        },
      }),
      { code: "INVALID_EMIT" },
    );

    await assert.rejects(
      runProcessor(videoReq(["matte"]), {
        describe: () => videoDescriptor,
        video(frame, out) {
          out.maskFrame(
            "matte",
            frame.time,
            4,
            4,
            MASK_FORMAT_LUMA8,
            new Uint8Array(16),
          );
          out.maskFrame(
            "extra",
            frame.time,
            3,
            3,
            MASK_FORMAT_LUMA8,
            new Uint8Array(9),
          );
        },
      }),
      { code: "INVALID_EMIT" },
    );

    const discardedValid = await runProcessor(videoReq(["matte"]), {
      describe: () => videoDescriptor,
      video(frame, out) {
        out.maskFrame(
          "matte",
          frame.time,
          4,
          4,
          MASK_FORMAT_LUMA8,
          new Uint8Array(16),
        );
        out.maskFrame(
          "extra",
          frame.time,
          4,
          4,
          MASK_FORMAT_LUMA8,
          new Uint8Array(16),
        );
      },
    });
    assert.deepEqual(Object.keys(discardedValid.outputs), ["matte"]);

    const audioDescriptor = {
      id: "alpha2.test.audio_rules",
      version: 1,
      input: {
        media: "audio",
        from: ["timeline"],
        format: "f32",
        sample_rate: 48_000,
        channels: "source",
        block_frames: 480,
      },
      params_schema: { type: "object" },
      outputs: [
        {
          name: "audio",
          kind: "audio",
          format: "f32",
          sample_rate: 48_000,
          channels: "source",
        },
      ],
    };
    const audioReq = {
      binding: wasm,
      project: BASE_PROJECT,
      request: {
        input: {
          from: "timeline",
          range: { start: 1_200_000, end: 1_202_400 },
        },
      },
      timelineAudio: (_start, frames) => ({
        left: new Float32Array(frames).fill(0.25),
        right: new Float32Array(frames).fill(-0.25),
      }),
    };

    await assert.rejects(
      runProcessor(audioReq, {
        describe: () => audioDescriptor,
        audio(block, out) {
          out.audioBlock(
            "audio",
            block.startSample - 1,
            block.frames,
            block.rate,
            block.channels,
            block.samples,
          );
        },
      }),
      { code: "INVALID_EMIT" },
    );

    await assert.rejects(
      runProcessor(audioReq, {
        describe: () => audioDescriptor,
        end(out) {
          out.audioBlock("audio", 480_950, 20, 48_000, 2, new Float32Array(40));
        },
      }),
      { code: "INVALID_EMIT" },
    );

    await assert.rejects(
      runProcessor(audioReq, {
        describe: () => audioDescriptor,
        audio(block, out) {
          out.audioBlock(
            "audio",
            block.startSample,
            block.frames,
            block.rate,
            1,
            new Float32Array(block.frames),
          );
        },
      }),
      { code: "INVALID_EMIT" },
    );

    await assert.rejects(
      runProcessor(audioReq, {
        describe: () => audioDescriptor,
        audio() {},
      }),
      { code: "EXTRACTOR_FAILED" },
    );
  } finally {
    fake.restore();
  }
});

async function writtenMatte(options, ticks) {
  const fake = installFakeWebCodecs();
  let blob;
  try {
    const writer = new MatteVideoWriter(options);
    const data = new Uint8Array(16).fill(255);
    for (const time of ticks)
      await writer.writeFrame({
        time,
        width: 4,
        height: 4,
        format: MASK_FORMAT_LUMA8,
        data,
      });
    ({ blob } = await writer.finish());
  } finally {
    fake.restore();
  }
  const input = new Input({
    source: new BlobSource(blob),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryVideoTrack();
    const times = [];
    for await (const packet of new EncodedPacketSink(track).packets())
      times.push(packet.timestamp * 120_000);
    return times.map((time) => Math.round(time * 1000) / 1000);
  } finally {
    input.dispose();
  }
}

for (const [name, sourceStep, num] of [
  ["30 in 30", 4000, 30],
  ["29.97 in 30", 4004, 30],
  ["23.976 in 30", 5005, 30],
  ["24 in 30", 5000, 30],
  ["25 in 30", 4800, 30],
  ["60 in 30", 2000, 30],
  ["30 in 24", 4000, 24],
])
  test(`a matte keeps its source's frame times, ${name}`, async () => {
    const ticks = Array.from(
      { length: Math.floor((33 * 120_000) / sourceStep) },
      (_, index) => index * sourceStep,
    );
    assert.deepEqual(
      await writtenMatte({ frameRate: { num, den: 1 } }, ticks),
      ticks,
    );
  });

test("masks one tick apart stay two times in a matte", async () => {
  const ticks = [0, 4000, 4001, 8000];
  assert.deepEqual(await writtenMatte({}, ticks), ticks);
});

test("a matte counts from the range start, also when the first frame begins before it", async () => {
  const from = (rangeStart, ticks) => writtenMatte({ rangeStart }, ticks);
  assert.deepEqual(await from(4000, [4000, 8000, 12000]), [0, 4000, 8000]);
  assert.deepEqual(await from(2000, [0, 4000, 8000]), [0, 2000, 6000]);
});

test("a processor run gives the plugin its request's params, whatever form it was passed in", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  const gain = await loadPackedFixture("audio-gain");
  if (gain === null)
    return t.skip(
      recordSkip({
        suite: suiteOf(import.meta.url),
        test: t.name,
        capability: "packed-plugins",
        reason: "packed fixture plugins are not available",
      }),
    );
  const run = (target, params) =>
    runProcessor(
      {
        binding: wasm,
        project: BASE_PROJECT,
        request: {
          ...(params === undefined ? {} : { params }),
          input: { from: "timeline", range: { start: 0, end: 12_000 } },
        },
        timelineAudio: (_start, frames) => ({
          left: new Float32Array(frames).fill(0.5),
          right: new Float32Array(frames).fill(0.5),
        }),
      },
      target,
    );
  const { plugin } = gain;
  for (const [target, params, sample] of [
    [plugin, { gain: 1 }, 0.5],
    [plugin.processor(), { gain: 1 }, 0.5],
    [plugin.processor({ gain: 1 }), { gain: 1 }, 0.5],
    [plugin.processor(), undefined, 0.25],
  ]) {
    const { outputs, madeBy } = await run(target, params);
    const wav = new DataView(await outputs.audio.blob.arrayBuffer());
    assert.equal(wav.getFloat32(44, true), sample);
    assert.deepEqual(madeBy.params, params ?? {});
  }
  for (const [target, params] of [
    [plugin.processor({ gain: 1 }), { gain: 2 }],
    [plugin.processor({ gain: 1 }), undefined],
    [plugin.processor({}), { gain: 1 }],
  ])
    await assert.rejects(run(target, params), {
      code: "INVALID_INPUT",
      message: /other params than the request's/,
    });
});
