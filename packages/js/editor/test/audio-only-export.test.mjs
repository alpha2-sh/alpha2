import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { wavChunks } from "../../../../scripts/lib/wav.mjs";
import { interleavePcm } from "../../alpha2/dist/pcm.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);

let exportAudioTimeline;
let audioFileName;
let AudioWindowSupplier;
if (!skip) {
  const wasm = await import("alpha2/wasm");
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  ({ exportAudioTimeline, audioFileName } =
    await import("../dist/browser/runtime/audio-files.js"));
  ({ AudioWindowSupplier } = await import("../dist/browser/runtime/audio.js"));
}

const RATE = 48_000;
const START = 4_800;
const FRAMES = 10_000;
const settings = {
  width: 64,
  height: 36,
  fpsNum: 30,
  fpsDen: 1,
  sampleRate: RATE,
};

const mixed = (sample, channel) =>
  Math.fround(Math.sin(sample * 0.01 + channel) * 1.1);
const tapped = (index, sample, channel) =>
  Math.fround(((sample % 997) / 997 - 0.5) * (index + 1) + channel / 8);

function plane(frames, value) {
  const samples = new Float32Array(frames);
  for (let frame = 0; frame < frames; frame++) samples[frame] = value(frame);
  return samples;
}

const loudnessReport = (integratedLufs) => ({
  integratedLufs,
  loudnessRangeLu: 1,
  truePeakDbtp: -3,
  samplePeakDbfs: -3.5,
  momentaryMaxLufs: integratedLufs,
  shortTermMaxLufs: integratedLufs,
  frames: FRAMES,
  limiterThreshold: null,
});

const tenDecibels = {
  LoudnessMeter: class {},
  planLoudnessNormalization: () =>
    JSON.stringify({ gainDb: 10, expectedLufs: -14, limitedBy: "target" }),
};

const voice = {
  project: { name: "Song", sources: [{ id: "voice", kind: "audio" }] },
  library: { get: () => ({ hasAudio: true }) },
};

function scripted({
  knownNodes = ["dialogue", "bed"],
  traceSupply = false,
} = {}) {
  const log = { order: [], opened: [], aborted: [], progress: [] };
  let last = { start: 0, frames: 0 };
  const engine = {
    audioMaxBlock: 4_096,
    setAudioTaps(json) {
      log.order.push("setAudioTaps");
      log.taps = JSON.parse(json);
      for (const { node } of log.taps)
        if (!knownNodes.includes(node.track ?? node.bus))
          throw new Error(`no node ${node.track ?? node.bus}`);
    },
    beginExport(...schedule) {
      log.order.push("beginExport");
      log.schedule = schedule;
    },
    exportProgress: () =>
      JSON.stringify({
        total: 63,
        audioWindow: { startSample: String(START), frames: FRAMES },
      }),
    endExport() {
      log.order.push("endExport");
    },
    renderAudio(startSample, frames) {
      last = { start: Number(startSample), frames };
      const flat = new Float32Array(frames * 2);
      for (let channel = 0; channel < 2; channel++)
        flat.set(
          plane(frames, (frame) => mixed(last.start + frame, channel)),
          channel * frames,
        );
      return flat;
    },
    audioChannels: () => 2,
    audioMissingSources: () => "[]",
    audioTapChannel: (index, channel) =>
      plane(last.frames, (frame) => tapped(index, last.start + frame, channel)),
    setLoudnessMetering(enabled) {
      log.order.push(`setLoudnessMetering ${enabled}`);
    },
    loudnessReport: () => JSON.stringify(loudnessReport(-24)),
    resetAudio() {
      log.order.push("resetAudio");
    },
    setNormalizationGainDb(gainDb) {
      log.order.push(`setNormalizationGainDb ${gainDb}`);
    },
    setOutputLoudnessMetering(enabled) {
      log.order.push(`setOutputLoudnessMetering ${enabled}`);
    },
    outputLoudnessReport: () => JSON.stringify(loudnessReport(-14)),
  };
  const output = (name) => {
    const opened = {
      name,
      mode: "memory",
      estimatedBytes: 1_000,
      storageEstimate: null,
      destination: { kind: "memory", maxBytes: 1 << 24 },
      stats: () => null,
      abort: async () => {
        log.aborted.push(name);
      },
      finish: async (written) => ({
        kind: "blob",
        name,
        bytes: new Uint8Array(written.buffer),
      }),
    };
    log.opened.push(opened);
    return opened;
  };
  const run = (options = {}, extra = {}) =>
    exportAudioTimeline({
      engine,
      project: { name: "Song", sources: [] },
      doc: { settings },
      audioSupplier: {
        supply: async (startSample) => {
          if (traceSupply) log.order.push(`supply ${startSample}`);
        },
      },
      range: { start: 0.1, end: 2.2 },
      options,
      openOutput: async (request) => {
        log.request = request;
        return output(audioFileName("Song", request.container));
      },
      openStemOutput: async ({ index, container, ...estimate }) => {
        log.stemRequests = [...(log.stemRequests ?? []), estimate];
        return output(audioFileName(`Song.${index}`, container));
      },
      onProgress: (progress) => log.progress.push(progress),
      ...extra,
    });
  return { engine, log, run };
}

const quiet = async (body) => {
  const original = console.log;
  console.log = () => {};
  try {
    return await body();
  } finally {
    console.log = original;
  }
};

function expectedWav(codec, sample) {
  const channels = [0, 1].map((channel) =>
    plane(FRAMES, (frame) => sample(START + frame, channel)),
  );
  return interleavePcm(codec, channels, FRAMES);
}

test(
  "an audio-only WAV export is the engine's mix over the export's range",
  { skip },
  async () => {
    const { log, run } = scripted();
    const { written, output, stems, result } = await quiet(() =>
      run({ container: "wav" }),
    );
    assert.deepEqual(log.order, ["beginExport", "endExport"]);
    assert.deepEqual(log.schedule, [12_000n, 264_000n, 30, 1, "h264"]);
    assert.equal(log.request.container, "wav");
    assert.equal(log.request.videoBitrate, 0);
    assert.equal(log.request.audioBitrate, RATE * 2 * 32);
    assert.equal(output.name, "Song.wav");
    const bytes = new Uint8Array(written.buffer);
    assert.deepEqual(wavChunks(bytes).data, expectedWav("pcm-f32", mixed));
    assert.deepEqual(stems, []);
    assert.equal(result.frames, 0);
    assert.equal(result.audio, true);
    assert.equal(result.audioFrames, FRAMES);
    assert.equal(result.videoCodec, null);
    assert.equal(result.audioCodec, "pcm-f32");
    assert.equal(result.audioRateControl, null);
    assert.equal(result.performance.audioBlocksInterleaved, 3);
    assert.deepEqual(
      log.progress.map((progress) => progress.phase),
      ["audio", "audio", "audio", "finalizing"],
    );
    assert.equal(log.progress[2].samples, FRAMES);
    assert.ok(log.progress[1].ratio < log.progress[2].ratio);
  },
);

test(
  "stems are written from taps, block for block with the mix",
  { skip },
  async () => {
    const { log, run } = scripted();
    const { written, stems, result } = await quiet(() =>
      run({
        container: "wav",
        audioCodec: "pcm-s24",
        stems: [
          { node: { track: "dialogue" }, container: "wav" },
          {
            node: { bus: "bed" },
            tap: "pre_fader",
            container: "wav",
            audioCodec: "pcm-s16",
          },
        ],
      }),
    );
    assert.deepEqual(log.order, ["setAudioTaps", "beginExport", "endExport"]);
    assert.deepEqual(log.taps, [
      { node: { track: "dialogue" }, tap: "post_fader" },
      { node: { bus: "bed" }, tap: "pre_fader" },
    ]);
    assert.deepEqual(
      wavChunks(new Uint8Array(written.buffer)).data,
      expectedWav("pcm-s24", mixed),
    );
    assert.deepEqual(
      stems.map(({ name, node, tap, container, audioCodec }) => ({
        name,
        node,
        tap,
        container,
        audioCodec,
      })),
      [
        {
          name: "Song.0.wav",
          node: { track: "dialogue" },
          tap: "post_fader",
          container: "wav",
          audioCodec: "pcm-f32",
        },
        {
          name: "Song.1.wav",
          node: { bus: "bed" },
          tap: "pre_fader",
          container: "wav",
          audioCodec: "pcm-s16",
        },
      ],
    );
    assert.deepEqual(
      wavChunks(stems[0].bytes).data,
      expectedWav("pcm-f32", (sample, channel) => tapped(0, sample, channel)),
    );
    assert.deepEqual(
      wavChunks(stems[1].bytes).data,
      expectedWav("pcm-s16", (sample, channel) => tapped(1, sample, channel)),
    );
    assert.deepEqual(result.stems, [
      {
        node: { track: "dialogue" },
        tap: "post_fader",
        container: "wav",
        audioCodec: "pcm-f32",
      },
      {
        node: { bus: "bed" },
        tap: "pre_fader",
        container: "wav",
        audioCodec: "pcm-s16",
      },
    ]);
    assert.deepEqual(log.aborted, []);
  },
);

test(
  "an audio-only export refuses what it cannot write and opens nothing it keeps",
  { skip },
  async () => {
    const stem = (fields) => ({
      node: { track: "dialogue" },
      container: "wav",
      ...fields,
    });
    for (const [options, message] of [
      [{ includeAudio: false }, /needs includeAudio/],
      [
        { container: "mp4", audioCodec: "pcm-s16" },
        /mp4 does not offer audio codec pcm-s16/,
      ],
      [{ container: "wav", audioCodec: "aac" }, /wav does not offer/],
      [{ container: "flac" }, /unknown container "flac"/],
      [
        { container: "wav", stems: [{ node: { clip: "a" } }] },
        /stems\[0\]\.node must be \{ track: id \} or \{ bus: id \}/,
      ],
      [
        { container: "wav", stems: [stem({ tap: "post" })] },
        /stems\[0\]\.tap must be post_fader or pre_fader/,
      ],
      [
        { container: "wav", stems: [stem({ audioCodec: "opus" })] },
        /wav does not offer audio codec opus/,
      ],
      [
        { container: "wav", stems: [stem({ node: { bus: "absent" } })] },
        /A stem names a track or bus the project lacks/,
      ],
      [
        {
          container: "wav",
          stems: Array.from({ length: 33 }, () => stem({})),
        },
        /stems has 33 entries; an export writes at most 32/,
      ],
    ]) {
      const { log, run } = scripted();
      await assert.rejects(
        run(options),
        (error) =>
          error.name === "ExportFailureError" &&
          error.failure.code === "INVALID_INPUT" &&
          message.test(error.message),
        JSON.stringify(options),
      );
      assert.equal(log.order.includes("beginExport"), false);
      assert.deepEqual(
        log.aborted.toSorted(),
        log.opened.map((opened) => opened.name).toSorted(),
        JSON.stringify(options),
      );
    }
  },
);

test(
  "a cancelled audio-only export discards every output",
  { skip },
  async () => {
    const { log, run } = scripted();
    const controller = new AbortController();
    const reason = new Error("stop");
    let supplied = 0;
    await assert.rejects(
      run(
        {
          container: "wav",
          stems: [{ node: { bus: "bed" }, container: "wav" }],
        },
        {
          signal: controller.signal,
          audioSupplier: {
            supply: async () => {
              supplied += 1;
              if (supplied === 2) controller.abort(reason);
            },
          },
        },
      ),
      reason,
    );
    assert.deepEqual(log.order, ["setAudioTaps", "beginExport", "endExport"]);
    assert.deepEqual(log.aborted.toSorted(), ["Song.0.wav", "Song.wav"]);
  },
);

test(
  "an audio-only export discards every output after its engine trapped",
  { skip },
  async () => {
    const { engine, log, run } = scripted();
    const trapped = () => {
      throw new WebAssembly.RuntimeError("unreachable");
    };
    engine.renderAudio = trapped;
    engine.endExport = trapped;
    await assert.rejects(
      run({
        container: "wav",
        stems: [{ node: { bus: "bed" }, container: "wav" }],
      }),
      (error) => error.name === "ExportFailureError",
    );
    assert.deepEqual(log.aborted.toSorted(), ["Song.0.wav", "Song.wav"]);
  },
);

test(
  "an audio-only file is named by its container's audio extension",
  { skip },
  () => {
    assert.equal(audioFileName("Song", "mp4"), "Song.m4a");
    assert.equal(audioFileName("Song", "wav"), "Song.wav");
    assert.equal(audioFileName("Song", "webm"), "Song.webm");
  },
);

test(
  "an audio-only export with a loudness target meters its audio once before writing it",
  { skip },
  async () => {
    const { log, run } = scripted({ traceSupply: true });
    const { result } = await quiet(() =>
      run(
        { container: "wav", loudness: { targetLufs: -14 } },
        { ...voice, loudnessBinding: tenDecibels },
      ),
    );
    const metered = [START, START + 4_096, START + 8_192].map(
      (sample) => `supply ${sample}`,
    );
    assert.deepEqual(log.order, [
      "beginExport",
      "setLoudnessMetering true",
      ...metered,
      "setLoudnessMetering false",
      "resetAudio",
      "setNormalizationGainDb 10",
      "setOutputLoudnessMetering true",
      ...metered,
      "setOutputLoudnessMetering false",
      "setNormalizationGainDb 0",
      "endExport",
    ]);
    const measuring = log.progress.filter(({ phase }) => phase === "measuring");
    assert.deepEqual(log.progress.slice(0, measuring.length), measuring);
    assert.deepEqual(
      measuring.map(({ samples }) => samples),
      [4_096, 8_192, FRAMES],
    );
    assert.ok(measuring.every(({ sampleCount }) => sampleCount === FRAMES));
    const summary = (integratedLufs) => ({
      integratedLufs,
      loudnessRangeLu: 1,
      truePeakDbtp: -3,
      samplePeakDbfs: -3.5,
    });
    assert.deepEqual(result.loudness, {
      targetLufs: -14,
      truePeakCeilingDbtp: -1,
      limiterThreshold: null,
      measured: summary(-24),
      applied: { gainDb: 10, expectedLufs: -14, limitedBy: "target" },
      output: summary(-14),
    });
  },
);

test(
  "an audio-only export without a loudness target meters nothing",
  { skip },
  async () => {
    const { log, run } = scripted();
    const { result } = await quiet(() => run({ container: "wav" }, voice));
    assert.equal(result.loudness, null);
    assert.equal(
      log.order.some((entry) => /Loudness|resetAudio|Gain/.test(entry)),
      false,
    );
  },
);

test(
  "an audio-only export refuses a loudness target it cannot meet before it opens an output",
  { skip },
  async () => {
    for (const [options, extra, message] of [
      [
        { loudness: { targetLufs: -61 } },
        voice,
        /^loudness\.targetLufs must be within -60\.\.=0/,
      ],
      [
        { loudness: { targetLufs: -14, gain: 2 } },
        voice,
        /^loudness has an unknown key "gain"/,
      ],
      [
        { loudness: { targetLufs: -14 }, includeAudio: false },
        voice,
        /^loudness normalizes the export's audio and needs includeAudio: true$/,
      ],
      [
        { loudness: { targetLufs: -14 } },
        {},
        /^loudness normalization needs the export's audio, and no source the project uses is audible$/,
      ],
    ]) {
      const { log, run } = scripted();
      await assert.rejects(
        run(options, extra),
        (error) =>
          error.failure?.code === "INVALID_INPUT" &&
          error.failure.phase === "prepare" &&
          message.test(error.message),
      );
      assert.equal(log.request, undefined);
      assert.deepEqual(log.order, []);
    }
  },
);

class SilentFile extends Blob {
  reads = 0;
  #never() {
    this.reads += 1;
    return new Promise(() => {});
  }
  get size() {
    return 1_000_000;
  }
  slice() {
    return { arrayBuffer: () => this.#never(), stream: () => this.stream() };
  }
  stream() {
    return new ReadableStream({ pull: () => this.#never() });
  }
}

function silentSupplier() {
  const file = new SilentFile([]);
  const asset = { hasAudio: true, file };
  const supplier = new AudioWindowSupplier({ get: () => asset });
  supplier.configure(
    {
      audioNeeds: () =>
        JSON.stringify([
          { sourceId: "voice", startTicks: "0", endTicks: "12000" },
        ]),
      audioRetainedWindows: () => "[]",
    },
    {
      settings: { sample_rate: RATE },
      sources: [{ id: "voice", kind: "audio" }],
    },
  );
  return { supplier, file };
}

const settledWithin = (promise, ms) => {
  let timer;
  return Promise.race([
    promise.then(
      () => "resolved",
      (error) => error,
    ),
    new Promise((resolve) => {
      timer = setTimeout(resolve, ms, "still pending");
    }),
  ]).finally(() => clearTimeout(timer));
};

const opened = async (file) => {
  while (file.reads === 0) await new Promise((done) => setTimeout(done, 5));
};

test(
  "a cancel ends an audio export at once while a file does not open",
  { skip },
  async () => {
    const { supplier, file } = silentSupplier();
    const { log, run } = scripted();
    const controller = new AbortController();
    const reason = new Error("user");
    const done = quiet(() =>
      run(
        { container: "wav" },
        { audioSupplier: supplier, signal: controller.signal },
      ),
    );
    const ended = settledWithin(done, 10_000);
    await opened(file);
    controller.abort(reason);
    assert.equal(await ended, reason);
    assert.deepEqual(log.order, ["beginExport", "endExport"]);
    await supplier.close();
  },
);

test(
  "closing the audio supplier does not wait for a file that does not open",
  { skip },
  async () => {
    const { supplier, file } = silentSupplier();
    const supplied = settledWithin(supplier.supply(0, 4_096), 10_000);
    await opened(file);
    assert.equal(await settledWithin(supplier.close(), 5_000), "resolved");
    assert.equal((await supplied).name, "AbortError");
  },
);
