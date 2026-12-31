import assert from "node:assert/strict";
import test from "node:test";

import { ALL_FORMATS, BufferSource, Input } from "mediabunny";

import { renderOfflineAudio } from "../dist/audio.js";
import { ExportFormatError } from "../dist/containers.js";
import { WritableFileDestination } from "../dist/export-destination.js";
import { MediabunnyAudioSink, MediabunnySink } from "../dist/mediabunny.js";
import { wavChunks } from "../../../../scripts/lib/wav.mjs";
import { interleavePcm } from "../dist/pcm.js";

const RATE = 44_100;
const FRAMES = 3_000;

function mix(startSample, frames) {
  const left = new Float32Array(frames);
  const right = new Float32Array(frames);
  for (let frame = 0; frame < frames; frame++) {
    const sample = Number(startSample) + frame;
    left[frame] = Math.fround(Math.sin(sample * 0.05) * 1.25);
    right[frame] = Math.fround((sample % 257) / 32768 + 0.5 / 32768);
  }
  return {
    sourceId: "mix",
    startSample,
    generation: 0,
    sampleRate: RATE,
    channels: [left, right],
  };
}

async function written(codec) {
  const sink = new MediabunnyAudioSink({
    container: "wav",
    ...(codec === undefined ? {} : { codec }),
    destination: { kind: "memory", maxBytes: 1 << 24 },
  });
  await renderOfflineAudio(
    BigInt(FRAMES),
    [1_024, 333],
    async (startSample, frames) => mix(startSample, frames),
    sink,
  );
  assert.equal(sink.output.kind, "memory");
  return new Uint8Array(sink.output.buffer);
}

const le16 = (bytes, at) => bytes[at] | (bytes[at + 1] << 8);
const le32 = (bytes, at) =>
  new DataView(bytes.buffer, bytes.byteOffset).getUint32(at, true);

test("an audio-only WAV is the blocks it was given", async () => {
  const whole = mix(0n, FRAMES);
  for (const [codec, tag, bits] of [
    [undefined, 3, 32],
    ["pcm-f32", 3, 32],
    ["pcm-s24", 1, 24],
    ["pcm-s16", 1, 16],
  ]) {
    const bytes = await written(codec);
    const data = interleavePcm(codec ?? "pcm-f32", whole.channels, FRAMES);
    assert.equal(new TextDecoder().decode(bytes.subarray(0, 4)), "RIFF");
    assert.equal(le32(bytes, 4), bytes.length - 8);
    const chunks = wavChunks(bytes);
    const fmt = chunks["fmt "];
    const EXTENSIBLE = 0xfffe;
    const format = le16(fmt, 0);
    assert.equal(format === EXTENSIBLE ? le16(fmt, 24) : format, tag, codec);
    assert.equal(le16(fmt, 2), 2);
    assert.equal(le32(fmt, 4), RATE);
    assert.equal(le32(fmt, 8), (RATE * 2 * bits) / 8);
    assert.equal(le16(fmt, 12), (2 * bits) / 8);
    assert.equal(le16(fmt, 14), bits);
    if (tag === 3) assert.equal(le32(chunks.fact, 0), FRAMES);
    assert.deepEqual(chunks.data, data, codec);
  }
  const float = await written("pcm-f32");
  const samples = new Float32Array(wavChunks(float).data.slice().buffer);
  assert.equal(samples[0], whole.channels[0][0]);
  assert.equal(samples[2 * 1_500 + 1], whole.channels[1][1_500]);
  assert.ok(samples.some((sample) => Math.abs(sample) > 1));
});

test("an audio-only WAV reads back as one audio track", async () => {
  const input = new Input({
    formats: ALL_FORMATS,
    source: new BufferSource(await written("pcm-s16")),
  });
  const tracks = await input.getTracks();
  assert.equal(tracks.length, 1);
  assert.equal(tracks[0].type, "audio");
  assert.equal(tracks[0].codec, "pcm-s16");
  assert.equal(tracks[0].sampleRate, RATE);
  assert.equal(tracks[0].numberOfChannels, 2);
  assert.ok(Math.abs((await input.computeDuration()) - FRAMES / RATE) < 1e-6);
});

test("the audio sink refuses what its container does not hold", () => {
  const destination = { kind: "memory", maxBytes: 1 << 20 };
  for (const [options, reason] of [
    [
      { container: "wav", codec: "aac", bitrate: 128_000 },
      "audio-codec-not-offered",
    ],
    [{ container: "mp4", codec: "pcm-s16" }, "audio-codec-not-offered"],
    [
      { container: "webm", codec: "aac", bitrate: 128_000 },
      "audio-codec-not-offered",
    ],
    [{ container: "flac" }, "unknown"],
  ])
    assert.throws(
      () => new MediabunnyAudioSink({ ...options, destination }),
      (error) => error instanceof ExportFormatError && error.reason === reason,
      JSON.stringify(options),
    );
  assert.throws(
    () =>
      new MediabunnyAudioSink({
        container: "mp4",
        durationSeconds: 1,
        destination,
      }),
    { name: "RangeError", message: "audioBitrate is required with audioCodec" },
  );
  assert.throws(
    () =>
      new MediabunnyAudioSink({
        container: "wav",
        sampleRate: 48_000,
        destination,
      }),
    { name: "RangeError" },
  );
  assert.throws(
    () =>
      new MediabunnySink({
        container: "wav",
        videoCodec: "avc",
        videoRateControl: { bitrate: 1_000_000, bitrateMode: "variable" },
        audioCodec: "pcm-f32",
        destination,
      }),
    (error) =>
      error instanceof ExportFormatError &&
      error.reason === "video-not-offered",
  );
});

test("PCM blocks must follow one another at one rate", async () => {
  const sink = new MediabunnyAudioSink({
    container: "wav",
    codec: "pcm-s24",
    destination: { kind: "memory", maxBytes: 1 << 20 },
  });
  await sink.writeAudio(mix(0n, 100));
  await assert.rejects(sink.writeAudio(mix(101n, 100)), {
    name: "RangeError",
    message:
      "PCM block starts at sample 101, not at 100 where the last one ended",
  });
  await assert.rejects(
    sink.writeAudio({ ...mix(100n, 100), sampleRate: 48_000 }),
    { name: "RangeError", message: "PCM blocks changed their sample rate" },
  );
  await sink.abort(new Error("done"));
  assert.equal(sink.output, null);
});

test("an aborted audio-only stream commits nothing", async () => {
  const chunks = [];
  let closed = false;
  let aborted = false;
  const file = new WritableFileDestination({
    write: async (chunk) => {
      chunks.push(chunk);
    },
    close: async () => {
      closed = true;
    },
    abort: async () => {
      aborted = true;
    },
  });
  const sink = new MediabunnyAudioSink({
    container: "wav",
    destination: { kind: "stream", writable: file.writable },
  });
  const failure = new Error("stop");
  await assert.rejects(
    renderOfflineAudio(
      BigInt(FRAMES),
      [1_024],
      async (startSample, frames) => {
        if (startSample > 0n) throw failure;
        return mix(startSample, frames);
      },
      sink,
    ),
    failure,
  );
  assert.equal(closed, false);
  assert.equal(aborted, true);
  assert.equal(sink.output, null);
});
