import assert from "node:assert/strict";
import test from "node:test";

import {
  ALL_FORMATS,
  BufferSource,
  CustomAudioEncoder,
  CustomVideoEncoder,
  EncodedPacket,
  Input,
  registerEncoder,
} from "mediabunny";

import { renderOfflineAudio } from "../dist/audio.js";
import { WritableFileDestination } from "../dist/export-destination.js";
import { Alpha2Exporter, exportToSink } from "../dist/exporter.js";
import { MediabunnySink } from "../dist/mediabunny.js";

class TestVideoFrame {
  format = "RGBX";
  codedWidth = 2;
  codedHeight = 2;
  displayWidth = 2;
  displayHeight = 2;
  timestamp = 0;
  duration = null;
  colorSpace = {};
  visibleRect = { x: 0, y: 0, width: 2, height: 2 };
  allocationSize() {
    return 16;
  }
  async copyTo() {
    return [{ offset: 0, stride: 8 }];
  }
  clone() {
    return new TestVideoFrame();
  }
  close() {}
}

const encoders = {
  failFlush: false,
  stall: null,
  delayMs: 0,
  flush: null,
  colorSpace: null,
  configs: [],
};
const STALL_MS = 500;

const AVC_CONFIG = new Uint8Array([
  1, 0x64, 0, 0x1e, 0xff, 0xe1, 0, 4, 0x67, 0x64, 0, 0x1e, 1, 0, 2, 0x68, 0xce,
]);

class StampEncoder extends CustomVideoEncoder {
  static supports() {
    return true;
  }
  init() {
    this.configured = false;
    encoders.configs.push(this.config);
  }
  encode(sample) {
    if (encoders.stall === "encode")
      return new Promise((resolve) => setTimeout(resolve, STALL_MS));
    if (encoders.stall === "flush") return;
    if (encoders.delayMs > 0) {
      const timestamp = sample.timestamp;
      const duration = sample.duration;
      return new Promise((resolve) =>
        setTimeout(() => {
          this.put(timestamp, duration);
          resolve();
        }, encoders.delayMs),
      );
    }
    this.put(sample.timestamp, sample.duration);
  }
  put(timestamp, duration) {
    const meta = this.configured
      ? undefined
      : {
          decoderConfig: {
            codec: this.config.codec,
            codedWidth: 2,
            codedHeight: 2,
            ...(encoders.colorSpace === null
              ? {}
              : { colorSpace: { ...encoders.colorSpace } }),
            // Without an AVCDecoderConfigurationRecord the muxer assumes Annex B.
            ...(this.codec === "avc" ? { description: AVC_CONFIG } : {}),
          },
        };
    this.configured = true;
    this.onPacket(
      new EncodedPacket(new Uint8Array([1, 2, 3]), "key", timestamp, duration),
      meta,
    );
  }
  flush() {
    if (encoders.flush !== null) return encoders.flush();
    if (encoders.failFlush) throw new Error("encoder flush failed");
    if (encoders.stall === "flush")
      return new Promise((resolve) => setTimeout(resolve, STALL_MS));
  }
  close() {}
}

class StampAudioEncoder extends CustomAudioEncoder {
  static supports() {
    return true;
  }
  init() {
    this.configured = false;
  }
  encode(sample) {
    const meta = this.configured
      ? undefined
      : {
          decoderConfig: {
            codec: this.config.codec,
            numberOfChannels: this.config.numberOfChannels,
            sampleRate: this.config.sampleRate,
            // Without an AudioSpecificConfig the muxer assumes ADTS. AAC-LC, 48 kHz, stereo.
            ...(this.codec === "aac"
              ? { description: new Uint8Array([0x11, 0x90]) }
              : {}),
          },
        };
    this.configured = true;
    this.onPacket(
      new EncodedPacket(
        new Uint8Array([4, 5, 6]),
        "key",
        sample.timestamp,
        sample.duration,
      ),
      meta,
    );
  }
  flush() {}
  close() {}
}

globalThis.VideoFrame = TestVideoFrame;
registerEncoder(StampEncoder);
registerEncoder(StampAudioEncoder);

function swapFile() {
  const file = {
    committed: null,
    aborted: false,
    swap: new Uint8Array(0),
    async write({ data, position }) {
      const end = position + data.byteLength;
      if (end > file.swap.byteLength) {
        const grown = new Uint8Array(end);
        grown.set(file.swap);
        file.swap = grown;
      }
      file.swap.set(data, position);
    },
    async close() {
      file.committed = file.swap;
    },
    async abort() {
      file.aborted = true;
    },
  };
  return file;
}

function exporter(frames, failAt, onBegin = () => {}) {
  let index = 0;
  return new Alpha2Exporter(
    {
      begin: async () => {
        const current = index++;
        onBegin(current);
        return {
          kind: "rendered",
          retainedBytes: 16,
          readback:
            current === failAt
              ? Promise.reject(new Error("GPU readback map failed"))
              : Promise.resolve(new TestVideoFrame()),
        };
      },
      isDeviceLost: () => false,
      abort() {},
    },
    { num: 30n, den: 1n },
    0n,
    BigInt(frames) * 4_000n,
  );
}

function streamSink(file, tracks = { video: true }, options = {}) {
  return new MediabunnySink({
    container: "mp4",
    durationSeconds: 10,
    ...(tracks.video
      ? {
          videoCodec: "vp9",
          videoRateControl: { bitrate: 1_000_000, bitrateMode: "variable" },
          frameRate: { num: 30, den: 1 },
        }
      : {}),
    ...(tracks.audio ? { audioCodec: "opus", audioBitrate: 128_000 } : {}),
    destination: {
      kind: "stream",
      writable: new WritableFileDestination(file).writable,
    },
    ...options,
  });
}

async function tracksOf(bytes) {
  const input = new Input({
    source: new BufferSource(bytes),
    formats: ALL_FORMATS,
  });
  try {
    const tracks = await input.getTracks();
    return Promise.all(
      tracks.map(async (track) => [
        track.type,
        Math.round((await track.computeDuration()) * 10) / 10,
      ]),
    );
  } finally {
    input.dispose();
  }
}

test("a finished export commits the file", async () => {
  const file = swapFile();
  const sink = streamSink(file);
  await exportToSink(exporter(30), sink, async () => {});
  assert.equal(file.aborted, false);
  assert.ok(file.committed !== null);
  assert.deepEqual(await tracksOf(file.committed), [["video", 1]]);
  assert.deepEqual(sink.output, {
    kind: "stream",
    bytes: file.committed.byteLength,
  });
});

test("an export that fails discards the file it was writing", async () => {
  const file = swapFile();
  await assert.rejects(
    exportToSink(exporter(30, 20), streamSink(file), async () => {}),
    /GPU readback map failed/,
  );
  assert.equal(file.committed, null, "nothing was committed");
  assert.equal(file.aborted, true);
});

test("a cancelled export discards the file it was writing", async () => {
  const file = swapFile();
  const controller = new AbortController();
  const cancelAt = (index) => {
    if (index === 10) controller.abort();
  };
  await assert.rejects(
    exportToSink(exporter(30, -1, cancelAt), streamSink(file), async () => {}, {
      signal: controller.signal,
    }),
    (error) => error.name === "ExportAbortedError",
  );
  assert.equal(file.committed, null);
  assert.equal(file.aborted, true);
});

test("a file whose finishing fails is discarded", async () => {
  const file = swapFile();
  encoders.failFlush = true;
  try {
    await assert.rejects(
      exportToSink(exporter(10), streamSink(file), async () => {}),
      /encoder flush failed/,
    );
  } finally {
    encoders.failFlush = false;
  }
  assert.equal(file.committed, null);
  assert.equal(file.aborted, true);
});

function audioRun(track, render = undefined) {
  return renderOfflineAudio(
    48_000n,
    [4_800],
    render ??
      (async (startSample, frames) => ({
        sourceId: "mix",
        startSample,
        generation: 0,
        sampleRate: 48_000,
        channels: [new Float32Array(frames), new Float32Array(frames)],
      })),
    track,
  );
}

test("two runners share one file through its tracks, at once or in turn", async () => {
  for (const order of ["together", "video first", "audio first"]) {
    const file = swapFile();
    const sink = streamSink(file, { video: true, audio: true });
    const video = () =>
      exportToSink(exporter(30), sink.videoTrack, async () => {});
    const audio = () => audioRun(sink.audioTrack);
    if (order === "together") await Promise.all([video(), audio()]);
    else if (order === "video first") {
      await video();
      assert.equal(file.committed, null, "the file waits for the audio");
      await audio();
    } else {
      await audio();
      await video();
    }
    assert.ok(file.committed !== null, order);
    assert.deepEqual(
      (await tracksOf(file.committed)).sort(),
      [
        ["audio", 1],
        ["video", 1],
      ],
      order,
    );
  }
});

test("a runner that fails discards the file the other runner shares", async () => {
  const file = swapFile();
  const sink = streamSink(file, { video: true, audio: true });
  let release;
  const held = new Promise((resolve) => (release = resolve));
  const results = await Promise.allSettled([
    exportToSink(exporter(30, 5), sink.videoTrack, async () => {}).finally(
      release,
    ),
    audioRun(sink.audioTrack, async (startSample, frames) => {
      if (startSample > 0n) await held;
      return {
        sourceId: "mix",
        startSample,
        generation: 0,
        sampleRate: 48_000,
        channels: [new Float32Array(frames), new Float32Array(frames)],
      };
    }),
  ]);
  assert.deepEqual(
    results.map(({ status }) => status),
    ["rejected", "rejected"],
  );
  assert.match(String(results[0].reason), /GPU readback map failed/);
  assert.equal(file.committed, null);
  assert.equal(file.aborted, true);
});

test("each container writes its own file through a stream destination", async () => {
  const cases = [
    { container: "mp4", video: "vp9", audio: "opus", format: "MP4" },
    {
      container: "mov",
      video: "avc",
      audio: "aac",
      format: "QuickTime File Format",
    },
    { container: "mkv", video: "avc", audio: "aac", format: "Matroska" },
    { container: "webm", video: "vp9", audio: "opus", format: "WebM" },
  ];
  for (const { container, video, audio, format } of cases) {
    const file = swapFile();
    const sink = new MediabunnySink({
      container,
      durationSeconds: 10,
      videoCodec: video,
      videoRateControl: { bitrate: 1_000_000, bitrateMode: "variable" },
      frameRate: { num: 30, den: 1 },
      audioCodec: audio,
      audioBitrate: 128_000,
      destination: {
        kind: "stream",
        writable: new WritableFileDestination(file).writable,
      },
    });
    await Promise.all([
      exportToSink(exporter(30), sink.videoTrack, async () => {}),
      audioRun(sink.audioTrack),
    ]);
    assert.ok(file.committed !== null, container);
    const input = new Input({
      source: new BufferSource(file.committed),
      formats: ALL_FORMATS,
    });
    try {
      assert.equal((await input.getFormat()).name, format, container);
      const codecs = (await input.getTracks()).map((track) => track.codec);
      assert.deepEqual(codecs.sort(), [audio, video].sort(), container);
    } finally {
      input.dispose();
    }
  }
});

test("a codec the container does not offer is refused before the destination is touched", () => {
  for (const [container, tracks, message] of [
    ["webm", { videoCodec: "avc" }, /webm does not offer video codec h264/],
    ["mov", { audioCodec: "opus" }, /mov does not offer audio codec opus/],
    ["mov", { videoCodec: "vp9" }, /mov does not offer video codec vp9/],
  ]) {
    const writable = new WritableFileDestination(swapFile()).writable;
    assert.throws(
      () =>
        new MediabunnySink({
          container,
          durationSeconds: 10,
          ...tracks,
          videoRateControl: { bitrate: 1_000_000, bitrateMode: "variable" },
          audioBitrate: 128_000,
          destination: { kind: "stream", writable },
        }),
      (error) =>
        error instanceof RangeError &&
        error.name === "ExportFormatError" &&
        message.test(error.message),
    );
    assert.equal(writable.locked, false, container);
  }
  assert.throws(
    () =>
      new MediabunnySink({
        container: "avi",
        audioCodec: "aac",
        audioBitrate: 128_000,
        destination: { kind: "memory", maxBytes: 1 << 20 },
      }),
    /unknown container "avi"/,
  );
});

test("a track that is not configured has no sink", () => {
  const sink = streamSink(swapFile(), { video: true });
  assert.throws(() => sink.audioTrack, RangeError);
  assert.equal(sink.videoTrack, sink.videoTrack);
});

function childBoxes(bytes, start = 0, end = bytes.byteLength) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const boxes = new Map();
  for (let at = start; at + 8 <= end;) {
    const size = view.getUint32(at);
    const type = String.fromCharCode(...bytes.subarray(at + 4, at + 8));
    assert.ok(size >= 8 && at + size <= end, `box ${type} fits its parent`);
    boxes.set(type, { start: at + 8, end: at + size });
    at += size;
  }
  return boxes;
}

function videoTiming(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const inside = (box, type) => {
    const child = childBoxes(bytes, box.start, box.end).get(type);
    assert.ok(child, `${type} is present`);
    return child;
  };
  const moov = childBoxes(bytes).get("moov");
  const mdia = inside(inside(moov, "trak"), "mdia");
  const mdhd = inside(mdia, "mdhd");
  const timescale = view.getUint32(
    mdhd.start + (bytes[mdhd.start] === 1 ? 20 : 12),
  );
  const stts = inside(inside(inside(mdia, "minf"), "stbl"), "stts");
  const entries = [];
  const count = view.getUint32(stts.start + 4);
  for (let index = 0; index < count; index += 1) {
    const at = stts.start + 8 + index * 8;
    entries.push([view.getUint32(at), view.getUint32(at + 4)]);
  }
  return { timescale, entries };
}

test("the sink's video track keeps one sample duration at every rate it declares, NTSC included", async () => {
  // Without the declared rate the muxer uses a 1/57600 s grid, where 29.97 fps judders.
  for (const { num, den } of [
    { num: 30000, den: 1001 },
    { num: 24000, den: 1001 },
    { num: 60000, den: 1001 },
    { num: 30, den: 1 },
  ]) {
    const frames = 600;
    const sink = new MediabunnySink({
      container: "mp4",
      durationSeconds: (frames * den) / num,
      videoCodec: "vp9",
      videoRateControl: { bitrate: 1_000_000, bitrateMode: "variable" },
      frameRate: { num, den },
      destination: { kind: "memory", maxBytes: 1 << 20 },
    });
    const exporter = new Alpha2Exporter(
      {
        begin: async () => ({
          kind: "rendered",
          retainedBytes: 16,
          readback: Promise.resolve(new TestVideoFrame()),
        }),
        isDeviceLost: () => false,
        abort() {},
      },
      { num: BigInt(num), den: BigInt(den) },
      0n,
      (BigInt(frames) * 120_000n * BigInt(den)) / BigInt(num),
    );
    await exportToSink(exporter, sink, async () => {});
    const { timescale, entries } = videoTiming(
      new Uint8Array(sink.output.buffer),
    );
    assert.equal(
      entries.length,
      1,
      `${num}/${den}: ${JSON.stringify(entries)}`,
    );
    const [[samples, delta]] = entries;
    assert.equal(samples, frames, `${num}/${den} holds every frame`);
    assert.equal(
      delta * num,
      timescale * den,
      `${num}/${den}: each sample lasts one frame (${delta}/${timescale} s)`,
    );
  }
});

async function withEncoders(settings, run) {
  Object.assign(encoders, settings);
  try {
    return await run();
  } finally {
    Object.assign(encoders, {
      failFlush: false,
      stall: null,
      delayMs: 0,
      flush: null,
      colorSpace: null,
    });
  }
}

test("a file's color tag is that of the YUV frames given, whatever the encoder answers", async () => {
  const bt709 = {
    primaries: "bt709",
    transfer: "bt709",
    matrix: "bt709",
    fullRange: false,
  };
  const answered = { ...bt709, transfer: "iec61966-2-1", fullRange: true };
  const bt601 = { ...bt709, matrix: "smpte170m" };
  const incomplete = { ...bt709, fullRange: null };
  for (const [format, colorSpace, expected] of [
    ["I420", bt709, bt709],
    ["NV12", bt601, bt601],
    ["I420", incomplete, answered],
    ["RGBX", bt709, answered],
  ])
    for (const container of ["mp4", "mkv"]) {
      const sink = new MediabunnySink({
        container,
        durationSeconds: 1,
        videoCodec: "avc",
        videoRateControl: { bitrate: 1_000_000, bitrateMode: "variable" },
        frameRate: { num: 30, den: 1 },
        destination: { kind: "memory", maxBytes: 1 << 20 },
      });
      await withEncoders({ colorSpace: answered }, async () => {
        for (let index = 0; index < 2; index += 1)
          await sink.writeVideo({
            index: BigInt(index),
            timeTicks: BigInt(index * 4_000),
            frame: Object.assign(new TestVideoFrame(), { format, colorSpace }),
          });
        await sink.finish();
      });
      const input = new Input({
        source: new BufferSource(sink.output.buffer),
        formats: ALL_FORMATS,
      });
      try {
        const track = await input.getPrimaryVideoTrack();
        assert.deepEqual(
          { ...(await track.getColorSpace()) },
          expected,
          `${format} ${JSON.stringify(colorSpace)} in ${container}`,
        );
      } finally {
        input.dispose();
      }
    }
});

test("an encoder that holds its frames without putting one out fails the write, not the export forever", async () => {
  const file = swapFile();
  const sink = streamSink(file, { video: true }, { stallTimeoutMs: 50 });
  const failure = await withEncoders({ stall: "encode" }, () =>
    exportToSink(exporter(30), sink, async () => {}).then(
      () => assert.fail("the export finished"),
      (error) => error,
    ),
  );
  assert.equal(
    failure.cause?.code ?? failure.code,
    "ENCODE_STALLED",
    String(failure),
  );
  assert.match(
    String(failure.cause ?? failure),
    /video encoder stalled: no output for \d+ ms with 4 frames queued/,
  );
  assert.equal(file.committed, null);
  assert.equal(file.aborted, true);
});

test("an encoder whose flush puts nothing out fails the finish", async () => {
  const file = swapFile();
  const sink = streamSink(file, { video: true }, { stallTimeoutMs: 50 });
  const failure = await withEncoders({ stall: "flush" }, () =>
    exportToSink(exporter(3), sink, async () => {}).then(
      () => assert.fail("the export finished"),
      (error) => error,
    ),
  );
  const stalled = failure.cause ?? failure;
  assert.equal(stalled.code, "ENCODE_STALLED", String(failure));
  assert.deepEqual(stalled.failure, {
    code: "GPU_TIMEOUT",
    phase: "encode",
    stage: "encoder-stalled",
    resource: "unknown",
  });
  assert.equal(file.committed, null);
  assert.equal(file.aborted, true);
});

test("a slow encoder that keeps putting frames out is not taken to be stalled", async () => {
  const file = swapFile();
  // The whole export outlasts the timeout while each output lands well inside it.
  const sink = streamSink(file, { video: true }, { stallTimeoutMs: 150 });
  await withEncoders({ delayMs: 30 }, () =>
    exportToSink(exporter(12), sink, async () => {}),
  );
  assert.ok(file.committed !== null);
  assert.deepEqual(await tracksOf(file.committed), [["video", 0.4]]);
});

test("the video encoder opens in the latency mode the sink is given, else in the measured one", async () => {
  for (const given of [undefined, "realtime", "quality"]) {
    encoders.configs = [];
    const sink = streamSink(
      swapFile(),
      { video: true },
      given === undefined ? {} : { videoLatencyMode: given },
    );
    await exportToSink(exporter(2), sink, async () => {});
    const mode = given ?? "quality";
    assert.equal(sink.videoLatencyMode, mode);
    assert.deepEqual(
      encoders.configs.map((config) => config.latencyMode),
      [mode],
    );
  }
});

test("a stall timeout out of range is refused at construction", () => {
  for (const stallTimeoutMs of [0, -1, 1.5, 2 ** 31])
    assert.throws(
      () => streamSink(swapFile(), { video: true }, { stallTimeoutMs }),
      RangeError,
    );
});

function settlesWithin(promise, ms) {
  return Promise.race([
    promise.then(
      (value) => ({ value }),
      (error) => ({ error }),
    ),
    new Promise((resolve) => setTimeout(() => resolve({ pending: true }), ms)),
  ]);
}

test("a cancel while the encoder flush never ends rejects at once and commits nothing", async () => {
  const file = swapFile();
  const controller = new AbortController();
  const sink = streamSink(file);
  const result = await withEncoders(
    {
      flush: () => {
        controller.abort();
        return new Promise(() => {});
      },
    },
    () =>
      settlesWithin(
        exportToSink(exporter(3), sink, async () => {}, {
          signal: controller.signal,
        }),
        2_000,
      ),
  );
  assert.equal(result.error?.name, "ExportAbortedError", String(result.error));
  assert.equal(result.error.code, "cancelled");
  assert.equal(file.committed, null);
  assert.equal(file.aborted, true);
  assert.equal(sink.output, null);
});

test("a cancel during finish discards the output even when finalizing completes later", async () => {
  for (const kind of ["stream", "memory"]) {
    const file = swapFile();
    const controller = new AbortController();
    const sink =
      kind === "stream"
        ? streamSink(file)
        : new MediabunnySink({
            container: "mp4",
            durationSeconds: 10,
            videoCodec: "vp9",
            videoRateControl: { bitrate: 1_000_000, bitrateMode: "variable" },
            frameRate: { num: 30, den: 1 },
            destination: { kind: "memory", maxBytes: 1 << 20 },
          });
    await cancelDuringFinish(sink, controller);
    if (kind === "stream") {
      assert.equal(file.committed, null, "a cancelled export commits nothing");
      assert.equal(file.aborted, true);
    }
    assert.equal(sink.output, null, kind);
  }
});

async function cancelDuringFinish(sink, controller) {
  let flushed;
  const finalized = new Promise((resolve) => (flushed = resolve));
  await withEncoders(
    {
      flush: () => {
        controller.abort();
        return new Promise((resolve) =>
          setTimeout(() => {
            resolve();
            flushed();
          }, 100),
        );
      },
    },
    async () => {
      await assert.rejects(
        exportToSink(exporter(3), sink, async () => {}, {
          signal: controller.signal,
        }),
        { name: "ExportAbortedError", code: "cancelled" },
      );
      await finalized;
      await new Promise((resolve) => setTimeout(resolve, 50));
    },
  );
}

test("a cancel that lands once finish has resolved leaves a finished export", async () => {
  const file = swapFile();
  const controller = new AbortController();
  const real = streamSink(file);
  const sink = {
    writeVideo: (frame) => real.writeVideo(frame),
    finish: () => {
      const done = real.finish();
      void done.then(() => controller.abort());
      return done;
    },
    abort: (reason) => real.abort(reason),
  };
  const result = await exportToSink(exporter(3), sink, async () => {}, {
    signal: controller.signal,
  });
  assert.equal(result.frames, 3);
  assert.equal(controller.signal.aborted, true);
  assert.ok(file.committed !== null);
  await real.abort(new Error("late"));
  assert.equal(file.aborted, false);
  assert.deepEqual(real.output, {
    kind: "stream",
    bytes: file.committed.byteLength,
  });
});

test("a file that stops taking writes while the export finishes fails it as stalled", async () => {
  const file = swapFile();
  const write = file.write;
  let finishing = false;
  file.write = (chunk) => (finishing ? new Promise(() => {}) : write(chunk));
  const real = streamSink(file, { video: true }, { stallTimeoutMs: 50 });
  const sink = {
    writeVideo: (frame) => real.writeVideo(frame),
    finish: () => {
      finishing = true;
      return real.finish();
    },
    abort: (reason) => real.abort(reason),
  };
  const result = await settlesWithin(
    exportToSink(exporter(3), sink, async () => {}),
    3_000,
  );
  const stalled = result.error?.cause ?? result.error;
  assert.equal(stalled?.code, "ENCODE_STALLED", JSON.stringify(result));
  assert.deepEqual(stalled.failure, {
    code: "GPU_TIMEOUT",
    phase: "mux",
    stage: "finalize-stalled",
    resource: "unknown",
  });
  assert.equal(file.committed, null);
});

function countedDestination(onWrite) {
  const counts = { writes: 0, aborts: 0, closes: 0 };
  const writable = new WritableStream({
    start(controller) {
      controller.signal.addEventListener("abort", () => (counts.aborts += 1));
    },
    write: () => onWrite((counts.writes += 1)),
    close: () => void (counts.closes += 1),
  });
  return { counts, destination: { kind: "stream", writable } };
}

const hangsAt = (at) => (write) =>
  write >= at ? new Promise(() => {}) : undefined;

const DESTINATION_STALLED = {
  code: "GPU_TIMEOUT",
  phase: "mux",
  stage: "destination-stalled",
  resource: "unknown",
};

const soundBlock = (index) => ({
  sourceId: "mix",
  startSample: BigInt(index * 4_800),
  generation: 0,
  sampleRate: 48_000,
  channels: [new Float32Array(4_800), new Float32Array(4_800)],
});

const pictureFrame = (index) => ({
  index: BigInt(index),
  timeTicks: BigInt(index) * 4_000n,
  frame: new TestVideoFrame(),
});

async function writeUntilRefused(write) {
  for (let index = 0; index < 280; index += 1) {
    const result = await settlesWithin(write(index), 3_000);
    if (result.pending) assert.fail(`write ${index} is pending`);
    if (result.error) return result.error;
  }
  return assert.fail("every write was taken");
}

test("a destination that takes no more data fails the write that waits for it", async () => {
  const wav = { container: "wav", audioCodec: "pcm-s16" };
  const cases = [
    ["video", { video: true }, {}, 6],
    ["opus", { audio: true }, {}, 6],
    ["pcm", {}, wav, 6],
    ["the first write", { video: true }, { container: "webm" }, 1],
  ];
  for (const [name, tracks, options, at] of cases) {
    const { counts, destination } = countedDestination(hangsAt(at));
    const sink = streamSink(null, tracks, {
      ...options,
      durationSeconds: 60,
      stallTimeoutMs: 50,
      destination,
    });
    const error = await writeUntilRefused((index) =>
      tracks.video
        ? sink.writeVideo(pictureFrame(index))
        : sink.writeAudio(soundBlock(index)),
    );
    assert.equal(error.code, "ENCODE_STALLED", `${name}: ${error}`);
    assert.deepEqual(error.failure, DESTINATION_STALLED, name);
    assert.match(
      error.message,
      /destination stalled: no write taken for \d+ ms/,
    );
    const aborted = await settlesWithin(sink.abort(error), 200);
    assert.ok("value" in aborted, `${name}: the abort waits`);
    assert.equal(counts.aborts, 1, name);
    assert.equal(counts.closes, 0, name);
  }
});

test("an export into a destination that hangs fails and discards once", async () => {
  const { counts, destination } = countedDestination(hangsAt(6));
  const sink = streamSink(
    null,
    { video: true },
    {
      stallTimeoutMs: 50,
      destination,
    },
  );
  const result = await settlesWithin(
    exportToSink(exporter(280), sink, async () => {}),
    3_000,
  );
  const stalled = result.error?.cause ?? result.error;
  assert.deepEqual(stalled?.failure, DESTINATION_STALLED);
  assert.equal(counts.aborts, 1);
  assert.equal(counts.closes, 0);
});

test("a cancel while the destination hangs waits no longer than the stall time", async () => {
  const { counts, destination } = countedDestination(hangsAt(6));
  const sink = streamSink(
    null,
    { video: true },
    {
      stallTimeoutMs: 400,
      destination,
    },
  );
  const controller = new AbortController();
  const running = exportToSink(exporter(280), sink, async () => {}, {
    signal: controller.signal,
  });
  while (counts.writes < 6) await new Promise((resolve) => setTimeout(resolve));
  controller.abort();
  const result = await settlesWithin(running, 3_000);
  assert.equal(result.error?.name, "ExportAbortedError");
  assert.equal(counts.aborts, 1);
});

test("a slow destination that keeps taking data is not taken to be stalled", async () => {
  const { counts, destination } = countedDestination(
    () => new Promise((resolve) => setTimeout(resolve, 40)),
  );
  const sink = streamSink(
    null,
    { video: true },
    {
      stallTimeoutMs: 50,
      destination,
    },
  );
  await exportToSink(exporter(280), sink, async () => {});
  assert.ok(counts.writes > 15, String(counts.writes));
  assert.equal(counts.aborts, 0);
  assert.equal(counts.closes, 1);
});

test("time a frozen page spends does not count against the destination", async () => {
  let taken;
  const { destination } = countedDestination((write) =>
    write === 6 ? new Promise((resolve) => (taken = resolve)) : undefined,
  );
  const sink = streamSink(
    null,
    { video: true },
    {
      stallTimeoutMs: 2_000,
      destination,
    },
  );
  const now = performance.now;
  let frozenMs = 0;
  performance.now = () => now.call(performance) + frozenMs;
  try {
    const running = exportToSink(exporter(280), sink, async () => {});
    while (taken === undefined)
      await new Promise((resolve) => setTimeout(resolve));
    frozenMs = 60_000;
    setTimeout(taken, 400);
    await running;
  } finally {
    performance.now = now;
  }
  assert.equal(sink.output?.kind, "stream");
});

test("time between writes does not count against an encoder that holds frames", async () => {
  const sink = streamSink(swapFile(), { video: true }, { stallTimeoutMs: 400 });
  await withEncoders({ stall: "flush" }, async () => {
    await sink.writeVideo(pictureFrame(0));
    await new Promise((resolve) => setTimeout(resolve, 600));
    encoders.stall = null;
    encoders.delayMs = 300;
    for (let index = 1; index <= 5; index += 1)
      await sink.writeVideo(pictureFrame(index));
  });
  await sink.abort(new Error("done"));
});

test("a 10-bit export asks for a codec level that holds its picture size", async () => {
  const levelOf = {
    vp9: (codec) => Number(codec.split(".")[2]) / 10,
    av1: (codec) => {
      const index = Number.parseInt(codec.split(".")[2], 10);
      return 2 + (index >> 2) + (index & 3) / 10;
    },
    hevc: (codec) => Number(codec.split(".")[3].slice(1)) / 30,
  };
  const asked = [];
  for (const [videoCodec, width, height, minimum] of [
    ["vp9", 3840, 2160, 5],
    ["av1", 1920, 1080, 4],
    ["av1", 3840, 2160, 5],
    ["hevc", 3840, 2160, 5],
  ]) {
    class SizedFrame extends TestVideoFrame {
      codedWidth = width;
      codedHeight = height;
      displayWidth = width;
      displayHeight = height;
      visibleRect = { x: 0, y: 0, width, height };
      allocationSize() {
        return width * height * 4;
      }
      async copyTo() {
        return [{ offset: 0, stride: width * 4 }];
      }
      clone() {
        return new SizedFrame();
      }
    }
    encoders.configs = [];
    const sink = new MediabunnySink({
      container: "mp4",
      durationSeconds: 10,
      videoCodec,
      videoBitDepth: 10,
      videoSize: { width, height },
      videoRateControl: { bitrate: 40_000_000, bitrateMode: "variable" },
      frameRate: { num: 30, den: 1 },
      destination: {
        kind: "stream",
        writable: new WritableFileDestination(swapFile()).writable,
      },
    });
    const sized = new Alpha2Exporter(
      {
        begin: async () => ({
          kind: "rendered",
          retainedBytes: 16,
          readback: Promise.resolve(new SizedFrame()),
        }),
        isDeviceLost: () => false,
        abort() {},
      },
      { num: 30n, den: 1n },
      0n,
      4_000n,
    );
    await exportToSink(sized, sink, async () => {}).catch(() => {});
    const config = encoders.configs[0];
    asked.push([
      `${videoCodec} ${config.width}x${config.height}`,
      config.codec,
      levelOf[videoCodec](config.codec) >= minimum,
    ]);
  }
  assert.deepEqual(
    asked.filter(([, , holds]) => !holds),
    [],
  );
});

for (const [name, extra] of [
  ["a container that cannot hold the codec", { container: "webm" }],
  ["a missing videoRateControl", { videoRateControl: undefined }],
  [
    "a 10-bit sink without a picture size",
    { videoCodec: "hevc", videoBitDepth: 10 },
  ],
  ["a stall timeout of 0", { stallTimeoutMs: 0 }],
  ["a missing audioBitrate", { audioCodec: "aac" }],
  [
    "an audioSampleRate of 0",
    { audioCodec: "aac", audioBitrate: 128_000, audioSampleRate: 0 },
  ],
  [
    "an audioSampleRate with PCM",
    {
      container: "wav",
      videoCodec: undefined,
      audioCodec: "pcm-s16",
      audioSampleRate: 48_000,
    },
  ],
  ["no track", { videoCodec: undefined }],
])
  test(`a sink refused for ${name} leaves its destination to the caller`, async () => {
    const file = swapFile();
    const writable = new WritableFileDestination(file).writable;
    assert.throws(
      () =>
        new MediabunnySink({
          container: "mp4",
          durationSeconds: 1,
          frameRate: { num: 30, den: 1 },
          videoCodec: "avc",
          videoRateControl: { bitrate: 8_000_000, bitrateMode: "variable" },
          videoLatencyMode: "quality",
          destination: { kind: "stream", writable },
          ...extra,
        }),
      Error,
    );
    const locked = writable.locked;
    const abort = await writable.abort(new Error("refused")).then(
      () => "aborted",
      (error) => `${error.name}: ${error.message}`,
    );
    assert.deepEqual({ locked, abort }, { locked: false, abort: "aborted" });
  });

test("a 10-bit sink without a codec string needs a valid picture size and frame rate", async () => {
  const options = (extra) => ({
    container: "mkv",
    videoCodec: "hevc",
    videoBitDepth: 10,
    videoRateControl: { bitrate: 8_000_000, bitrateMode: "variable" },
    videoLatencyMode: "quality",
    destination: { kind: "memory", maxBytes: 1 << 20 },
    ...extra,
  });
  for (const extra of [
    {},
    { videoSize: { width: 0, height: 1080 } },
    { videoSize: { width: 1920.5, height: 1080 } },
    { videoSize: { width: 1920, height: -1 } },
    { videoSize: { width: 1920, height: 1080 }, frameRate: { num: 0, den: 1 } },
    {
      videoSize: { width: 1920, height: 1080 },
      frameRate: { num: 30, den: Number.NaN },
    },
  ])
    assert.throws(
      () => new MediabunnySink(options(extra)),
      RangeError,
      JSON.stringify(extra),
    );
  const named = new MediabunnySink(
    options({ videoCodecString: "hvc1.2.4.L153.B0" }),
  );
  await named.abort(new Error("done"));
  const sized = new MediabunnySink(
    options({ videoSize: { width: 1920, height: 1080 } }),
  );
  await sized.abort(new Error("done"));
});

function boxesOf(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const names = [];
  for (let at = 0; at < bytes.byteLength;) {
    names.push(String.fromCharCode(...bytes.subarray(at + 4, at + 8)));
    const size = view.getUint32(at);
    at += size === 1 ? Number(view.getBigUint64(at + 8)) : size;
  }
  return names;
}

const planes = (frames) => [new Float32Array(frames), new Float32Array(frames)];

test("mp4 and mov files have their index first", async () => {
  for (const container of ["mp4", "mov"])
    for (const kind of ["stream", "memory"]) {
      const file = swapFile();
      const sink = streamSink(
        file,
        { video: true },
        {
          container,
          videoCodec: "avc",
          durationSeconds: 1,
          ...(kind === "memory"
            ? { destination: { kind, maxBytes: 1 << 20 } }
            : {}),
        },
      );
      await exportToSink(exporter(30), sink, async () => {});
      const bytes =
        kind === "memory" ? new Uint8Array(sink.output.buffer) : file.committed;
      const boxes = boxesOf(bytes);
      const index = boxes.indexOf("moov");
      assert.ok(
        index !== -1 && index < boxes.indexOf("mdat"),
        `${container} in ${kind}: ${boxes}`,
      );
    }
});

test("an mp4 or mov sink needs its longest length and a video frame rate", () => {
  const options = {
    videoCodec: "avc",
    videoRateControl: { bitrate: 1_000_000, bitrateMode: "variable" },
    destination: { kind: "memory", maxBytes: 1 << 20 },
  };
  const frameRate = { num: 30, den: 1 };
  for (const container of ["mp4", "mov"]) {
    for (const durationSeconds of [undefined, 0, -1, Number.NaN, Infinity])
      assert.throws(
        () =>
          new MediabunnySink({
            ...options,
            container,
            frameRate,
            durationSeconds,
          }),
        { name: "RangeError", message: /^durationSeconds must be/ },
      );
    assert.throws(
      () => new MediabunnySink({ ...options, container, durationSeconds: 1 }),
      { name: "RangeError", message: /^frameRate is required/ },
    );
  }
});

test("a frame or block past the declared length is refused as invalid input", async () => {
  const refused = (error) => error.failure?.code === "INVALID_INPUT";
  const sink = streamSink(
    swapFile(),
    { video: true, audio: true },
    { durationSeconds: 1 },
  );
  const frame = (timeTicks) => ({ frame: new TestVideoFrame(), timeTicks });
  const block = (startSample) => ({
    sourceId: "mix",
    startSample,
    generation: 0,
    sampleRate: 48_000,
    channels: planes(480),
  });
  await sink.writeAudio(block(47_520n));
  await sink.writeVideo(frame(116_000n));
  const late = frame(124_000n);
  let closed = false;
  late.frame.close = () => (closed = true);
  await assert.rejects(sink.writeVideo(late), refused);
  assert.equal(closed, true);
  await assert.rejects(sink.writeAudio(block(48_000n)), refused);
  await sink.abort(new Error("done"));
});

test("an export of the declared length fits its reserved index", async () => {
  const cases = [
    { seconds: 0.1, num: 30, den: 1, audioCodec: "aac" },
    { seconds: 10.01, num: 30_000, den: 1_001, audioCodec: "aac" },
    { seconds: 10.01, num: 30_000, den: 1_001, audioCodec: "opus" },
  ];
  for (const { seconds, num, den, audioCodec } of cases) {
    const file = swapFile();
    const sink = streamSink(
      file,
      { video: true },
      {
        durationSeconds: seconds,
        frameRate: { num, den },
        audioCodec,
        audioBitrate: 128_000,
      },
    );
    const packetFrames = audioCodec === "aac" ? 1_024 : 480;
    const total = Math.ceil(seconds * 48_000);
    const audio = (async () => {
      for (let start = 0; start < total; start += packetFrames)
        await sink.audioTrack.writeAudio({
          sourceId: "mix",
          startSample: BigInt(start),
          generation: 0,
          sampleRate: 48_000,
          channels: planes(Math.min(packetFrames, total - start)),
        });
      await sink.audioTrack.finish();
    })();
    const frames = Math.ceil((seconds * num) / den - 1e-9);
    for (let index = 0; index < frames; index += 1)
      await sink.videoTrack.writeVideo({
        frame: new TestVideoFrame(),
        timeTicks: BigInt(Math.floor((index * 120_000 * den) / num)),
      });
    await Promise.all([audio, sink.videoTrack.finish()]);
    const boxes = boxesOf(file.committed);
    assert.ok(boxes.indexOf("moov") < boxes.indexOf("mdat"), `${boxes}`);
    const kinds = (await tracksOf(file.committed)).map(([kind]) => kind);
    assert.deepEqual(kinds.sort(), ["audio", "video"]);
  }
});
