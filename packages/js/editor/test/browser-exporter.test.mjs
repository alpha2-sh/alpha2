// Exporter pipeline with a scripted engine schedule, readbacks and muxer; the real encode and mux
// run in Chrome (`npm run test:editor:package`).
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { decideRetry, isRetryableFailure } from "alpha2/export-retry";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);

globalThis.VideoFrame ??= class VideoFrame {
  constructor(data, init) {
    this.data = data;
    Object.assign(this, init);
    this.closed = false;
  }
  close() {
    this.closed = true;
  }
};

let encodes = null;
globalThis.VideoEncoder = class VideoEncoder {
  static async isConfigSupported(config) {
    return {
      supported:
        encodes === null || encodes.some((p) => config.codec.startsWith(p)),
      config,
    };
  }
};

let exportTimeline;
let estimatedStagingBytes;
let probeEncoders;
if (!skip) {
  const wasm = await import("alpha2/wasm");
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  ({ exportTimeline, probeEncoders } =
    await import("../dist/browser/runtime/exporter.js"));
  ({ estimatedStagingBytes } =
    await import("../dist/browser/runtime/staging.js"));
}

const WIDTH = 64;
const HEIGHT = 36;
const settings = {
  width: WIDTH,
  height: HEIGHT,
  fpsNum: 30,
  fpsDen: 1,
  sampleRate: 48_000,
};

function step(index, layout) {
  return {
    index,
    timeTicks: BigInt(index * 4_000),
    format: "I420",
    width: WIDTH,
    height: HEIGHT,
    pixels: new Uint8Array((WIDTH * HEIGHT * 3) / 2),
    layout: layout ?? [
      { offset: 0, stride: WIDTH },
      { offset: WIDTH * HEIGHT, stride: WIDTH / 2 },
      { offset: (WIDTH * HEIGHT * 5) / 4, stride: WIDTH / 2 },
    ],
    colorSpace: { matrix: "bt709", primaries: "bt709", transfer: "bt709" },
  };
}

const loudnessReport = (integratedLufs) => ({
  integratedLufs,
  loudnessRangeLu: 1,
  truePeakDbtp: -9,
  samplePeakDbfs: -9.5,
  momentaryMaxLufs: integratedLufs,
  shortTermMaxLufs: integratedLufs,
  frames: 1,
  limiterThreshold: null,
});

const voice = {
  project: { sources: [{ id: "voice", kind: "audio" }] },
  library: { get: () => ({ hasAudio: true }) },
  audioSupplier: { supply: async () => {} },
};

function scripted({
  frames = 12,
  frameBytes = estimatedStagingBytes(WIDTH, HEIGHT),
  writeMs = 1,
  ticket = (_index, made) => made,
  readback = (index) => step(index),
  onWrite = () => {},
  holdWrites = false,
  diagnostics,
  audioStart = "0",
  audioFrames = 0,
} = {}) {
  const log = {
    order: [],
    written: [],
    audio: [],
    supplied: [],
    released: 0,
    submitted: 0,
  };
  let next = 0;
  const engine = {
    beginExport() {
      log.order.push("beginExport");
    },
    exportProgress: () =>
      JSON.stringify({
        total: frames,
        audioWindow: { startSample: audioStart, frames: audioFrames },
      }),
    endExport() {
      log.order.push("endExport");
    },
    audioMaxBlock: 4_096,
    renderAudio(_start, blockFrames) {
      log.order.push("renderAudio");
      return new Float32Array(blockFrames * 2);
    },
    audioChannels: () => 2,
    audioMissingSources: () => "[]",
    setLoudnessMetering(enabled) {
      log.order.push(`setLoudnessMetering ${enabled}`);
    },
    loudnessReport: () => JSON.stringify(loudnessReport(-30)),
    resetAudio() {
      log.order.push("resetAudio");
    },
    setNormalizationGainDb(gainDb) {
      log.order.push(`setNormalizationGainDb ${gainDb}`);
    },
    setOutputLoudnessMetering(enabled) {
      log.order.push(`setOutputLoudnessMetering ${enabled}`);
    },
    outputLoudnessReport: () => JSON.stringify(loudnessReport(-16)),
    releaseIdleMemory() {
      log.released += 1;
      return 1_000;
    },
    ...(diagnostics
      ? { diagnostics: () => JSON.stringify(diagnostics()) }
      : {}),
  };
  const renderFrame = () => {
    log.firstFrameAt ??= log.order.length;
    if (next >= frames) return { kind: "complete" };
    const index = next;
    const made = {
      kind: "frame",
      retainedBytes: frameBytes,
      readback: new Promise((done) => setTimeout(() => done(readback(index)))),
    };
    const answer = ticket(index, made);
    if (answer.kind === "frame") {
      next += 1;
      log.submitted += 1;
    }
    return answer;
  };
  const sink = {
    appliedVideoRateControl: null,
    bytesWritten: 0,
    output: null,
    async writeVideo(output) {
      if (holdWrites) return new Promise(() => {});
      await new Promise((done) => setTimeout(done, writeMs));
      log.written.push(Number(output.index));
      output.frame.close();
      onWrite(log);
    },
    async writeAudio(block) {
      log.audio.push(block);
    },
    async finish() {
      this.bytesWritten = 1_000;
      this.output = { kind: "stream", bytes: 1_000 };
      log.order.push("sink.finish");
    },
    async abort() {
      log.order.push("sink.abort");
    },
  };
  const openOutput = async (request) => {
    log.outputRequest = request;
    return opened();
  };
  const opened = () => ({
    mode: "memory",
    estimatedBytes: 1_000,
    storageEstimate: null,
    destination: { kind: "memory", maxBytes: 1e9 },
    stats: () => null,
    abort: async () => {
      log.order.push("output.abort");
    },
  });
  const run = ({
    inFlightBytes,
    signal,
    options = {},
    exporter = {},
    audio = {},
  } = {}) =>
    exportTimeline({
      ...exporter,
      supplyFrame: async (seconds, missing) => {
        log.supplied.push([seconds, missing]);
      },
      renderFrame,
      engine,
      project: null,
      doc: { settings },
      library: null,
      audioSupplier: null,
      ...audio,
      range: { start: 0, end: frames / 30 },
      options: {
        includeAudio: false,
        ...(inFlightBytes ? { memory: { inFlightBytes } } : {}),
        ...options,
      },
      openOutput,
      createSink: (sinkOptions) => {
        log.sinkOptions = sinkOptions;
        return sink;
      },
      signal,
    });
  return { log, run };
}

const quiet = async (body) => {
  const log = console.log;
  console.log = () => {};
  try {
    return await body();
  } finally {
    console.log = log;
  }
};

test(
  "frames in flight stay within the budget, and the renderer's idle memory is given back once per pressure episode",
  { skip },
  async () => {
    const frameBytes = estimatedStagingBytes(WIDTH, HEIGHT);
    const { log, run } = scripted({ frames: 40, frameBytes, writeMs: 2 });
    const { result } = await quiet(() =>
      run({ inFlightBytes: Math.floor(frameBytes * 2.5) }),
    );
    assert.deepEqual(
      log.written,
      Array.from({ length: 40 }, (_, index) => index),
    );
    const memory = result.performance.memory;
    assert.ok(memory.budgetWaits > 10, `${memory.budgetWaits} budget waits`);
    assert.ok(
      memory.peakInFlightBytes <= Math.floor(frameBytes * 2.5),
      `${memory.peakInFlightBytes} bytes in flight at most`,
    );
    // Under budget pressure the export releases idle memory once, not per frame.
    assert.equal(log.released, 1);
    assert.equal(memory.idleBytesReleased, 1_000);
    assert.deepEqual(log.order, ["beginExport", "endExport", "sink.finish"]);
  },
);

test(
  "a container's defaults fill the codecs left out, and the result names the container",
  { skip },
  async () => {
    for (const [container, videoCodec] of [
      [undefined, "avc"],
      ["mov", "avc"],
      ["mkv", "avc"],
      ["webm", "vp9"],
    ]) {
      const { log, run } = scripted({ frames: 2 });
      const { result } = await quiet(() =>
        run({ options: container === undefined ? {} : { container } }),
      );
      const expected = container ?? "mp4";
      assert.equal(log.sinkOptions.container, expected);
      assert.equal(log.sinkOptions.videoCodec, videoCodec);
      assert.equal(log.outputRequest.container, expected);
      assert.equal(result.container, expected);
      assert.equal(result.videoCodec, videoCodec);
    }
  },
);

test(
  "a codec the container does not offer is refused before the output opens",
  { skip },
  async () => {
    for (const options of [
      { container: "webm", videoCodec: "avc" },
      { container: "mov", videoCodec: "av1" },
      { container: "mov", audioCodec: "opus" },
      { container: "avi" },
    ]) {
      const { log, run } = scripted({ frames: 2 });
      await assert.rejects(
        run({ options }),
        (error) =>
          error.failure?.code === "INVALID_INPUT" &&
          error.failure.phase === "prepare" &&
          !isRetryableFailure(error.failure),
        JSON.stringify(options),
      );
      assert.equal(log.outputRequest, undefined);
      assert.deepEqual(log.order, []);
    }
  },
);

test(
  "a frame no budget holds is refused before anything renders, and its output discarded",
  { skip },
  async () => {
    const { log, run } = scripted();
    await assert.rejects(
      run({ inFlightBytes: estimatedStagingBytes(WIDTH, HEIGHT) }),
      (error) =>
        error.failure?.code === "RESOURCE_LIMIT" &&
        error.failure.phase === "prepare",
    );
    assert.equal(log.submitted, 0);
    assert.deepEqual(log.order, ["output.abort"]);
  },
);

test(
  "a source that is still missing after four uploads stalls the export at its time",
  { skip },
  async () => {
    const { log, run } = scripted({
      ticket: (index, made) =>
        index === 3
          ? { kind: "waiting", timeTicks: 12_000n, missingSources: ["clip-a"] }
          : made,
    });
    let failure;
    await assert.rejects(quiet(run), (error) => {
      failure = error.failure;
      return /export stalled at 0\.100s waiting for clip-a/.test(
        failure?.message,
      );
    });
    assert.equal(failure.code, "RESOURCE_LIMIT");
    assert.equal(failure.phase, "upload");
    assert.equal(failure.stage, "sources-not-held");
    assert.equal(failure.timeTicks, "12000");
    assert.equal(
      decideRetry([
        {
          failure,
          profile: { name: "default", memoryScale: 1 },
          renderer: "gpu",
          videoEncoder: "default",
        },
      ]).retry,
      false,
    );
    assert.equal(log.supplied.length, 4);
    assert.deepEqual(log.supplied[0], [0.1, ["clip-a"]]);
  },
);

test(
  "an I420 frame whose planes do not fit its buffer fails the export before it is encoded",
  { skip },
  async () => {
    const { log, run } = scripted({
      readback: (index) =>
        step(
          index,
          index === 2
            ? [
                { offset: 0, stride: WIDTH },
                { offset: WIDTH * HEIGHT, stride: WIDTH },
                { offset: (WIDTH * HEIGHT * 5) / 4, stride: WIDTH },
              ]
            : undefined,
        ),
    });
    await assert.rejects(quiet(run), (error) =>
      /invalid I420 plane layout/.test(error.failure?.message),
    );
    assert.deepEqual(log.written, [0, 1]);
    // The file is discarded before the muxer is aborted, so it cannot commit a partial file.
    assert.deepEqual(log.order, [
      "beginExport",
      "endExport",
      "output.abort",
      "sink.abort",
    ]);
  },
);

test("stems of an export with video need its audio", { skip }, async () => {
  const { log, run } = scripted();
  await assert.rejects(
    run({
      options: { stems: [{ node: { track: "dialogue" }, container: "wav" }] },
    }),
    (error) =>
      error.failure.code === "INVALID_INPUT" &&
      /Stems are written from the export's audio/.test(error.message),
  );
  assert.equal(log.order.includes("beginExport"), false);
  assert.ok(log.order.includes("output.abort"));
});

test("abort during a pending write cancels", { skip }, async () => {
  const controller = new AbortController();
  const { log, run } = scripted({ frames: 30, holdWrites: true });
  const done = quiet(() => run({ signal: controller.signal }));
  await new Promise((resolve) => setTimeout(resolve, 20));
  const started = performance.now();
  controller.abort(new Error("user"));
  await assert.rejects(done, { message: "user" });
  assert.ok(
    performance.now() - started < 1_000,
    "the cancel did not wait for the held write",
  );
  assert.deepEqual(log.order, [
    "beginExport",
    "endExport",
    "output.abort",
    "sink.abort",
  ]);
});

test(
  "a cancel ends an export at once while the frame supply does not answer",
  { skip },
  async () => {
    const waiting = { kind: "waiting", timeTicks: "0", missingSources: ["s"] };
    const controller = new AbortController();
    const reason = new Error("user");
    let asked = 0;
    const { log, run } = scripted({ frames: 3, ticket: () => waiting });
    const done = quiet(() =>
      run({
        signal: controller.signal,
        audio: {
          supplyFrame: () => {
            asked += 1;
            return new Promise(() => {});
          },
        },
      }),
    );
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.equal(asked, 1);
    controller.abort(reason);
    const settled = await Promise.race([
      done.then(
        () => "resolved",
        (error) => error,
      ),
      new Promise((resolve) => setTimeout(resolve, 2_000, "still pending")),
    ]);
    assert.equal(settled, reason);
    assert.deepEqual(log.order, [
      "beginExport",
      "endExport",
      "output.abort",
      "sink.abort",
    ]);
  },
);

test(
  "a cancel rejects with its reason and discards the output before the muxer",
  { skip },
  async () => {
    const controller = new AbortController();
    const { log, run } = scripted({
      frames: 30,
      onWrite: (log) => {
        if (log.written.length === 5) controller.abort(new Error("user"));
      },
    });
    await assert.rejects(
      quiet(() => run({ signal: controller.signal })),
      {
        message: "user",
      },
    );
    assert.ok(log.written.length < 30);
    assert.deepEqual(log.order, [
      "beginExport",
      "endExport",
      "output.abort",
      "sink.abort",
    ]);
  },
);

test(
  "an H.264 export where the browser refuses High opens Main and reports High as a fallback",
  { skip },
  async () => {
    encodes = ["avc1.4d", "vp09"];
    try {
      // mediabunny caches each answer by configuration, so use a rate of its own.
      const { log, run } = scripted({ frames: 2 });
      const { result } = await quiet(() =>
        run({ options: { videoQuality: { bitrate: 777_000 } } }),
      );
      assert.equal(log.sinkOptions.videoCodecString, "avc1.4d0014");
      assert.equal(result.videoCodec, "avc");
      assert.equal(result.videoCodecString, "avc1.4d0014");
      assert.equal(result.videoCodecProfile, "Main");
      assert.deepEqual(result.videoEncoderFallbacks, [
        {
          encoder: "avc1.640014",
          profile: "High",
          reason: "unsupported",
          detail: `this browser does not encode H.264 High profile at ${WIDTH}x${HEIGHT}`,
        },
      ]);

      const webm = scripted({ frames: 2 });
      const { result: vp9 } = await quiet(() =>
        webm.run({
          options: { container: "webm", videoQuality: { bitrate: 777_000 } },
        }),
      );
      assert.equal("videoCodecString" in webm.log.sinkOptions, false);
      assert.equal(vp9.videoCodecProfile, null);
      assert.deepEqual(vp9.videoEncoderFallbacks, []);
    } finally {
      encodes = null;
    }
  },
);

test(
  "an H.264 export the browser encodes in no profile is refused with the profiles it tried",
  { skip },
  async () => {
    encodes = ["vp09", "av01"];
    try {
      assert.equal(
        (
          await probeEncoders(WIDTH * 3, HEIGHT * 3, {
            frameRate: { num: 30, den: 1 },
          })
        ).avc,
        false,
      );
      const { run } = scripted({ frames: 2 });
      await assert.rejects(
        quiet(() => run({ options: { videoQuality: { bitrate: 555_000 } } })),
        (error) =>
          error.failure?.code === "INVALID_INPUT" &&
          error.failure.phase === "prepare" &&
          error.failure.message ===
            `This browser cannot encode H.264 (AVC) video at ${WIDTH}x${HEIGHT} in any profile (tried High avc1.64000d, Main avc1.4d000d, Constrained Baseline avc1.42e00d). Choose another video codec, or use the native exporter.` &&
          !isRetryableFailure(error.failure),
      );
    } finally {
      encodes = null;
    }
  },
);

test(
  "an export whose video codec the browser does not encode is refused before it renders, and not retried",
  {
    skip,
  },
  async () => {
    // Chrome on Linux: H.264, VP9 and AV1, no HEVC. Each case uses its own size since mediabunny
    // caches answers by configuration.
    encodes = ["avc1", "vp09", "av01"];
    try {
      assert.deepEqual(
        await probeEncoders(WIDTH * 2, HEIGHT * 2, {
          frameRate: { num: 30, den: 1 },
        }),
        { avc: true, hevc: false, vp9: true, av1: true },
      );
      let opened = false;
      let rendered = false;
      await assert.rejects(
        exportTimeline({
          supplyFrame: async () => {},
          renderFrame: () => {
            rendered = true;
            return { kind: "complete" };
          },
          engine: {},
          project: null,
          doc: {
            settings: { ...settings, width: WIDTH * 4, height: HEIGHT * 4 },
          },
          library: null,
          audioSupplier: null,
          range: { start: 0, end: 1 },
          options: { includeAudio: false, videoCodec: "hevc" },
          openOutput: async () => {
            opened = true;
            throw new Error("opened the output");
          },
        }),
        (error) =>
          error.failure?.code === "INVALID_INPUT" &&
          error.failure.phase === "prepare" &&
          /cannot encode H\.265 \(HEVC\) video at 256x144/.test(
            error.failure.message,
          ) &&
          !isRetryableFailure(error.failure),
      );
      assert.equal(opened, false);
      assert.equal(rendered, false);
    } finally {
      encodes = null;
    }
  },
);

test(
  "an odd-sized export reaches the engine's even-size refusal, not a browser encoder refusal",
  { skip },
  async () => {
    const width = WIDTH * 5 + 1;
    const height = HEIGHT * 5;
    const refusal = `4:2:0 video export must have even dimensions, but the output is ${width}x${height}; the nearest even size is ${width - 1}x${height}`;
    encodes = null;
    assert.deepEqual(
      await probeEncoders(width, height, { frameRate: { num: 30, den: 1 } }),
      { avc: true, hevc: true, vp9: true, av1: true },
    );
    for (const videoCodec of ["avc", "hevc", "vp9"]) {
      let begun = false;
      await assert.rejects(
        quiet(() =>
          exportTimeline({
            supplyFrame: async () => {},
            renderFrame: () => ({ kind: "complete" }),
            engine: {
              beginExport() {
                begun = true;
                throw new Error(refusal);
              },
            },
            project: null,
            doc: { settings: { ...settings, width, height } },
            library: null,
            audioSupplier: null,
            range: { start: 0, end: 1 },
            options: { includeAudio: false, videoCodec },
            openOutput: async () => ({
              mode: "memory",
              estimatedBytes: 1_000,
              storageEstimate: null,
              destination: { kind: "memory", maxBytes: 1e9 },
              stats: () => null,
              abort: async () => {},
            }),
            createSink: () => ({ abort: async () => {} }),
          }),
        ),
        (error) => {
          assert.equal(error.failure?.message, refusal, videoCodec);
          return true;
        },
      );
      assert.equal(begun, true, videoCodec);
    }
  },
);

test(
  "the renderer's pool and bind group counters are reported as the export's deltas",
  { skip },
  async () => {
    const samples = [
      {
        uniformBuffers: { created: 2, reused: 5, highWaterBytes: 256 },
        bindGroups: { created: 4, reused: 10, kept: 4 },
      },
      {
        uniformBuffers: { created: 3, reused: 9, highWaterBytes: 512 },
        bindGroups: { created: 6, reused: 40, kept: 5 },
      },
    ];
    let taken = 0;
    const { run } = scripted({
      frames: 2,
      diagnostics: () => samples[Math.min(taken++, 1)],
    });
    const { result } = await quiet(() => run());
    const { performance } = result;
    assert.equal(performance.uniformBuffersCreated, 1);
    assert.equal(performance.uniformBuffersReused, 4);
    assert.equal(performance.uniformBufferHighWaterBytes, 512);
    assert.equal(performance.bindGroupsCreated, 2);
    assert.equal(performance.bindGroupsReused, 30);
    assert.ok(!("bindGroupsKept" in performance));
    assert.ok(!("bindGroupHighWaterBytes" in performance));
  },
);

test("sdk and editor loops report the same fields", { skip }, async () => {
  const { BROWSER_EXPORT_PERFORMANCE_FIELDS } =
    await import("alpha2/export-metrics");
  const { Alpha2Exporter, exportToSink } = await import("alpha2/exporter");
  const { run } = scripted({ frames: 3 });
  const { result: editor } = await quiet(() => run());
  const backend = {
    begin: async () => ({
      kind: "rendered",
      retainedBytes: 1_024,
      readback: Promise.resolve({
        close() {},
        codedWidth: 16,
        codedHeight: 16,
        format: "I420",
        allocationSize: () => 384,
      }),
    }),
    isDeviceLost: () => false,
    abort() {},
  };
  const sdk = await exportToSink(
    new Alpha2Exporter(backend, { num: 30n, den: 1n }, 0n, 12_000n),
    {
      async writeVideo(output) {
        output.frame.close();
      },
      async finish() {},
      abort() {},
      videoEncodeLatencyMs: { mean: 2, max: 3, count: 3 },
    },
    async () => {},
  );
  for (const field of BROWSER_EXPORT_PERFORMANCE_FIELDS) {
    assert.ok(field in editor.performance, `editor reports ${field}`);
    assert.ok(field in sdk.performance, `sdk reports ${field}`);
  }
  assert.deepEqual(sdk.performance.videoEncodeLatencyMs, {
    mean: 2,
    max: 3,
    count: 3,
  });
  assert.equal(sdk.performance.maxInFlightReadbacks, 3);
  assert.ok(editor.performance.maxInFlightReadbacks > 0);
  assert.ok(editor.performance.maxPendingVideoWrites > 0);
  for (const old of [
    "videoEncodeMs",
    "sourceConvertUploadMs",
    "muxFinishMs",
    "inFlightDepth",
    "encodeChannelDepth",
  ]) {
    assert.ok(!(old in editor.performance), `editor dropped ${old}`);
    assert.ok(!(old in sdk.performance), `sdk dropped ${old}`);
  }
});

test(
  "an attempt after an encode failure asks the sink for the software encoder",
  { skip },
  async () => {
    for (const videoEncoder of ["default", "software"]) {
      const { log, run } = scripted({ frames: 2 });
      const heard = [];
      const { result } = await quiet(() =>
        run({
          exporter: {
            videoEncoder,
            onSoftwareEncoder: (available) => heard.push(available),
          },
        }),
      );
      assert.equal(result.frames, 2);
      assert.deepEqual(heard, [true]);
      assert.equal(
        log.sinkOptions.videoHardwareAcceleration,
        videoEncoder === "software" ? "prefer-software" : undefined,
      );
    }
  },
);

test(
  "an export refuses a loudness target it cannot meet before it opens an output",
  { skip },
  async () => {
    for (const [options, audio, message] of [
      [
        { loudness: { targetLufs: -14, truePeakCeilingDbtp: 0.5 } },
        voice,
        /^loudness\.truePeakCeilingDbtp must be within -20\.\.=0/,
      ],
      [
        { loudness: "loud" },
        voice,
        /^loudness must be an object \{ targetLufs, truePeakCeilingDbtp\? \}/,
      ],
      [
        { loudness: { targetLufs: -14 }, includeAudio: false },
        voice,
        /^loudness normalizes the export's audio and needs includeAudio: true$/,
      ],
      [
        { loudness: { targetLufs: -14 }, includeAudio: true },
        {},
        /^loudness normalization needs the export's audio, and no source the project uses is audible$/,
      ],
    ]) {
      const { log, run } = scripted();
      await assert.rejects(
        run({ options, audio }),
        (error) =>
          error.failure?.code === "INVALID_INPUT" &&
          error.failure.phase === "prepare" &&
          !isRetryableFailure(error.failure) &&
          message.test(error.message),
      );
      assert.equal(log.outputRequest, undefined);
      assert.deepEqual(log.order, []);
    }
  },
);

test(
  "an export with a loudness target meters its audio before it renders the first frame",
  { skip },
  async () => {
    const encoder = globalThis.AudioEncoder;
    globalThis.AudioEncoder = class {
      static async isConfigSupported(config) {
        return { supported: true, config };
      }
      close() {}
    };
    try {
      for (const loudness of [undefined, { targetLufs: -16 }]) {
        const { log, run } = scripted({ frames: 3, audioFrames: 6_000 });
        const { result } = await quiet(() =>
          run({
            options: {
              includeAudio: true,
              ...(loudness === undefined ? {} : { loudness }),
            },
            audio: voice,
            exporter: {
              loudnessBinding: {
                LoudnessMeter: class {},
                planLoudnessNormalization: () =>
                  JSON.stringify({
                    gainDb: 14,
                    expectedLufs: -16,
                    limitedBy: "target",
                  }),
              },
            },
          }),
        );
        const loudnessCalls = log.order.filter((entry) =>
          /Loudness|resetAudio|Gain/.test(entry),
        );
        if (loudness === undefined) {
          assert.deepEqual(loudnessCalls, []);
          assert.equal(result.loudness, null);
          continue;
        }
        assert.deepEqual(log.order.slice(0, 8), [
          "beginExport",
          "setLoudnessMetering true",
          "renderAudio",
          "renderAudio",
          "setLoudnessMetering false",
          "resetAudio",
          "setNormalizationGainDb 14",
          "setOutputLoudnessMetering true",
        ]);
        assert.equal(log.firstFrameAt, 8);
        assert.ok(
          log.order.indexOf("setOutputLoudnessMetering false") <
            log.order.indexOf("sink.finish"),
        );
        assert.equal(result.loudness.applied.gainDb, 14);
        assert.equal(result.loudness.measured.integratedLufs, -30);
        assert.equal(result.loudness.output.integratedLufs, -16);
      }
    } finally {
      if (encoder === undefined) delete globalThis.AudioEncoder;
      else globalThis.AudioEncoder = encoder;
    }
  },
);

const withAudioEncoder = async (body) => {
  const encoder = globalThis.AudioEncoder;
  globalThis.AudioEncoder = class {
    static async isConfigSupported(config) {
      return { supported: true, config };
    }
    close() {}
  };
  try {
    return await body();
  } finally {
    if (encoder === undefined) delete globalThis.AudioEncoder;
    else globalThis.AudioEncoder = encoder;
  }
};

function hostMix({ sampleRate = 48_000, answer = (block) => block } = {}) {
  const calls = { opened: [], reads: [], closed: 0 };
  const hostAudio = {
    sampleRate,
    open(startSample) {
      calls.opened.push(startSample);
      let at = startSample;
      return {
        async read(frames, signal) {
          calls.reads.push(frames);
          const left = Float32Array.from({ length: frames }, (_, i) => at + i);
          at += frames;
          return answer([left, left.map((v) => -v)], frames, signal);
        },
        close() {
          calls.closed += 1;
        },
      };
    },
  };
  return { hostAudio, calls };
}

test(
  "an export with the host's own mix writes it over the export's window and mixes nothing",
  { skip },
  () =>
    withAudioEncoder(async () => {
      const { log, run } = scripted({
        frames: 6,
        audioStart: "24000",
        audioFrames: 9_600,
      });
      const { hostAudio, calls } = hostMix();
      const { result } = await quiet(() =>
        run({ options: { includeAudio: true, hostAudio } }),
      );
      assert.equal(result.audio, true);
      assert.deepEqual(calls.opened, [24_000]);
      assert.deepEqual(calls.reads, [4_096, 4_096, 1_408]);
      assert.equal(calls.closed, 1);
      assert.deepEqual(
        log.audio.map((block) => Number(block.startSample)),
        [0, 4_096, 8_192],
      );
      const left = log.audio.flatMap((block) => [...block.channels[0]]);
      assert.equal(left.length, 9_600);
      assert.ok(left.every((value, index) => value === 24_000 + index));
      assert.equal(log.audio[2].channels[1][0], -(24_000 + 8_192));
      assert.equal(log.order.includes("renderAudio"), false);
      assert.equal(result.performance.audioBlocksInterleaved, 3);
    }),
);

test(
  "a host mix that fails or answers a block of another shape fails the export and is closed once",
  { skip },
  () =>
    withAudioEncoder(async () => {
      const cases = {
        "the mixer stopped": () => {
          throw new Error("the mixer stopped");
        },
        short: ([left, right], frames) => [
          left.subarray(0, frames - 1),
          right.subarray(0, frames - 1),
        ],
        long: (_block, frames) => [
          new Float32Array(frames + 1),
          new Float32Array(frames + 1),
        ],
        mono: ([left]) => [left],
        surround: ([left, right]) => [left, right, left],
        "another sample type": ([left, right]) => [
          Float64Array.from(left),
          Float64Array.from(right),
        ],
        nothing: () => undefined,
        NaN: ([left, right]) => [left, right.fill(Number.NaN, 7, 8)],
        Infinity: ([left, right]) => [left.fill(Infinity, 7, 8), right],
      };
      for (const [name, broken] of Object.entries(cases)) {
        const { log, run } = scripted({ frames: 6, audioFrames: 9_600 });
        let reads = 0;
        const { hostAudio, calls } = hostMix({
          answer: (block, frames) =>
            ++reads === 2 ? broken(block, frames) : block,
        });
        await assert.rejects(
          quiet(() => run({ options: { includeAudio: true, hostAudio } })),
          (error) =>
            (name === "the mixer stopped"
              ? /the mixer stopped/
              : /hostAudio (must answer|answered)/
            ).test(error.message),
          name,
        );
        assert.equal(calls.closed, 1, name);
        assert.equal(log.audio.length, 1, name);
        assert.ok(log.order.includes("output.abort"), name);
      }
    }),
);

test(
  "a host mix that opens no reader fails the export instead of writing the engine's mix",
  { skip },
  () =>
    withAudioEncoder(async () => {
      for (const reader of [undefined, null, {}, { read() {} }]) {
        const { log, run } = scripted({ frames: 6, audioFrames: 9_600 });
        const hostAudio = { sampleRate: 48_000, open: () => reader };
        await assert.rejects(
          quiet(() => run({ options: { includeAudio: true, hostAudio } })),
          (error) =>
            error.code === "INVALID_INPUT" &&
            /open\(startSample\) must return/.test(error.message),
        );
        assert.equal(log.audio.length, 0);
        assert.equal(log.order.includes("renderAudio"), false);
      }
    }),
);

test(
  "a host mix an export cannot take is refused before its output opens",
  { skip },
  () =>
    withAudioEncoder(async () => {
      const loudness = { targetLufs: -14 };
      const stems = [{ node: { track: "dialogue" }, container: "wav" }];
      for (const [options, audio, message] of [
        [{ hostAudio: hostMix({ sampleRate: 44_100 }).hostAudio }, {}, /48000/],
        [{ hostAudio: { sampleRate: 48_000 } }, {}, /open\(startSample\)/],
        [{ hostAudio: null }, {}, /open\(startSample\)/],
        [{ hostAudio: hostMix().hostAudio, loudness }, {}, /^loudness /],
        [{ hostAudio: hostMix().hostAudio, loudness }, voice, /^loudness /],
        [{ hostAudio: hostMix().hostAudio, stems }, voice, /^stems /],
      ]) {
        const { log, run } = scripted();
        await assert.rejects(
          run({ options: { includeAudio: true, ...options }, audio }),
          (error) =>
            error.failure?.code === "INVALID_INPUT" &&
            error.failure.phase === "prepare" &&
            !isRetryableFailure(error.failure) &&
            message.test(error.message),
        );
        assert.equal(log.outputRequest, undefined);
        assert.deepEqual(log.order, []);
      }
    }),
);

test("an export without sound does not open the host's mix", { skip }, () =>
  withAudioEncoder(async () => {
    const { log, run } = scripted({ frames: 3, audioFrames: 4_800 });
    const { hostAudio, calls } = hostMix();
    const { result } = await quiet(() =>
      run({ options: { includeAudio: false, hostAudio } }),
    );
    assert.equal(result.audio, false);
    assert.deepEqual(calls, { opened: [], reads: [], closed: 0 });
    assert.deepEqual(log.audio, []);
  }),
);

test(
  "a cancel ends an export at once while the host's mix does not answer",
  { skip },
  () =>
    withAudioEncoder(async () => {
      const { run } = scripted({ frames: 3, audioFrames: 4_800 });
      const controller = new AbortController();
      const reason = new DOMException("cancelled", "AbortError");
      const { hostAudio, calls } = hostMix({
        answer: () => {
          setTimeout(() => controller.abort(reason));
          return new Promise(() => {});
        },
      });
      await assert.rejects(
        quiet(() =>
          run({
            signal: controller.signal,
            options: { includeAudio: true, hostAudio },
          }),
        ),
        (error) => error === reason,
      );
      assert.equal(calls.closed, 1);
    }),
);
