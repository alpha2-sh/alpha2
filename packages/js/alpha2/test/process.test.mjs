import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";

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
} from "../dist/process.js";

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

test("lazy resources are skipped at loadPlugin, resolved per run, cached, and absent when unmatched", async () => {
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

test("extractors refuse media emits and processor plugins refuse extractor handles", async () => {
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
    message: /extractor plugins cannot emit mask_frame/,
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
    message: /processor plugins cannot emit sample/,
  });
});

test("AudioWavWriter writes valid 32-bit IEEE float RIFF WAV and enforces all invariants", async () => {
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

  for (const bad of [
    Number.NaN,
    Number.POSITIVE_INFINITY,
    Number.NEGATIVE_INFINITY,
  ]) {
    assert.throws(
      () =>
        encodeFloat32WavBlob([
          {
            startSample: 0,
            frames: 1,
            rate: 48_000,
            channels: 1,
            samples: new Float32Array([bad]),
          },
        ]),
      { code: "INVALID_EMIT", message: /not finite/ },
    );
  }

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

  assert.throws(
    () =>
      encodeFloat32WavBlob(
        [
          {
            startSample: 0,
            frames: 1,
            rate: 44_100,
            channels: 1,
            samples: new Float32Array(1),
          },
        ],
        { sampleRate: 48_000 },
      ),
    { code: "INVALID_EMIT", message: /differs from expected 48000/ },
  );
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

test("MatteVideoWriter tags fullRange, enforces keyint 15, falls back to VP9, and muxes MP4", async () => {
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
      if (config.codec.startsWith("vp09")) return { supported: true, config };
      return { supported: false };
    }
    configure(config) {
      this.config = config;
      this.state = "configured";
    }
    encode(frame, options) {
      encodedCalls.push({
        timestamp: frame.init.timestamp,
        fullRange: frame.init.colorSpace.fullRange,
        keyFrame: options?.keyFrame === true,
      });
      const payload = new Uint8Array([
        0x82, 0x49, 0x83, 0x42, 0x00, 0x00, 0x00, 0x00,
      ]);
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
  try {
    const writer = new MatteVideoWriter({ frameRate: { num: 30, den: 1 } });
    const luma = new Uint8Array(16).fill(255);
    for (let index = 0; index < MATTE_KEYFRAME_INTERVAL + 1; index += 1) {
      await writer.writeFrame({
        time: index * 4000,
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
    assert.ok(probedCodecs.some((c) => c.startsWith("avc1")));
    assert.ok(probedCodecs.at(-1)?.startsWith("vp09"));
    assert.equal(encodedCalls[0].keyFrame, true);
    assert.equal(encodedCalls[1].keyFrame, false);
    assert.equal(encodedCalls[MATTE_KEYFRAME_INTERVAL].keyFrame, true);
    assert.ok(encodedCalls.every((c) => c.fullRange === true));
    assert.ok(createdFrames.every((f) => f.closed));
    const mp4 = new Uint8Array(await result.blob.arrayBuffer());
    assert.equal(mp4.byteLength, result.bytes);
    assert.equal(result.sha256, sha256(mp4));
    assert.equal(new TextDecoder().decode(mp4.subarray(4, 8)), "ftyp");
  } finally {
    globalThis.VideoEncoder = prevEncoder;
    globalThis.VideoFrame = prevFrame;
  }
});

test("runProcessor drives a WASM audio processor and returns WAV blob and provenance", async () => {
  const descriptor = {
    id: "alpha2.test.gain",
    version: 1,
    input: {
      media: "audio",
      from: ["source"],
      format: "f32",
      sample_rate: 48_000,
      channels: "source",
      block_frames: 480,
    },
    params_schema: {
      type: "object",
      properties: { gain: { type: "number", default: 1.0 } },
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
  const audioBlockRecord = new Uint8Array(
    record(
      4,
      0,
      fields((w) => {
        w.i64(0);
        w.u32(2);
        w.u32(48_000);
        w.u32(1);
        w.f32(0.25);
        w.f32(0.75);
      }),
    ),
  );
  const escaped = [...audioBlockRecord]
    .map((b) => `\\${b.toString(16).padStart(2, "0")}`)
    .join("");
  const { manifestSha, allFiles } = await buildWasmPlugin({
    kind: "processor",
    descriptor,
    fieldsWat: `(data (i32.const 131072) "${escaped}")`,
    audio: `(drop (call $emit (i32.const 131072) (i32.const ${audioBlockRecord.byteLength}))) i32.const 0`,
  });
  const plugin = await loadPlugin(
    "https://plugins.test/manifest.json",
    manifestSha,
    {
      fetch: async (url) =>
        new Response(allFiles[new URL(url).pathname.slice(1)]),
    },
  );

  const steps = [
    { step: "pass", pass: 0, direction: "forward" },
    {
      step: "audio",
      start: 0,
      startSample: 0,
      frames: 2,
      rate: 48_000,
      channels: 1,
    },
    { step: "done" },
  ];
  const fakeBinding = {
    ExtractSession: class {
      #index = 0;
      context() {
        return JSON.stringify(CONTEXT);
      }
      next() {
        return JSON.stringify(steps[this.#index++] ?? { step: "done" });
      }
      audioSamples() {
        return new Float32Array([0.5, 1.5]);
      }
      videoBytes() {
        return new Uint8Array();
      }
      emit() {}
      progress() {
        return JSON.stringify({
          stage: this.#index === 0 ? "begin" : "pass",
          pass: 0,
          completed: this.#index,
          total: 1,
          covered: this.#index > 1 ? 120_000 : 0,
          span: 120_000,
        });
      }
      finish() {
        return "[]";
      }
      free() {}
    },
  };
  const progress = [];
  const result = await runProcessor(
    {
      binding: fakeBinding,
      project: { settings: { frame_rate: { num: 30, den: 1 } } },
      request: {
        params: { gain: 0.5 },
        input: {
          from: "source",
          source_id: "clip",
          range: { start: 0, end: 120_000 },
        },
      },
      onProgress: (p) => progress.push(p),
    },
    plugin,
  );
  assert.ok(progress.length >= 2);
  assert.ok(progress.every((p) => p.phase === "process"));
  assert.equal(result.madeBy.processor, "alpha2.test.gain");
  assert.equal(result.madeBy.version, 1);
  assert.deepEqual(result.madeBy.params, { gain: 0.5 });
  assert.equal(result.madeBy.plugin?.manifest_sha256, manifestSha);
  const out = result.outputs.audio;
  assert.equal(out.kind, "audio");
  assert.equal(out.frames, 2);
  assert.equal(out.sampleRate, 48_000);
  assert.equal(out.channels, 1);
  assert.equal(out.bytes, 44 + 8);
  const wavBytes = new Uint8Array(await out.blob.arrayBuffer());
  assert.equal(out.sha256, sha256(wavBytes));
  assert.equal(new DataView(wavBytes.buffer).getUint16(20, true), 3);
});
