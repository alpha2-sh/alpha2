import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import {
  ALL_FORMATS,
  AudioSampleSink,
  BufferSource,
  EncodedPacketSink,
  Input,
} from "mediabunny";

import { AudioTrackSink, MediabunnyAudioDecoder } from "../dist/mediabunny.js";
import { wasm, wasmTestOf } from "./support/wasm.mjs";

const test = wasmTestOf(import.meta.url);

// Output sizes of Safari 27.2; Chrome 159 trims nothing.
const RECORDED = [
  { file: "audio-mp3-lame.mp3", rate: 44_100, frame: 1_152, trimmed: 529 },
  { file: "audio-mp3-mpeg2-id3v1.mp3", rate: 22_050, frame: 576, trimmed: 529 },
  { file: "audio-mp3-mpeg25-info.mp3", rate: 8_000, frame: 576, trimmed: 529 },
  { file: "audio-he-aac-v2.m4a", rate: 48_000, frame: 2_048, trimmed: 962 },
  {
    file: "audio-only-aac-priming.m4a",
    rate: 44_100,
    frame: 1_024,
    trimmed: 0,
  },
  { file: "audio-adts.aac", rate: 48_000, frame: 1_024, trimmed: 0 },
];

const STEP = 2 ** -20;
const nameOf = (bytes) =>
  bytes.reduce((hash, byte) => (hash * 31 + byte) % 1_000_003, 7);
const inputOf = (file) =>
  new Input({
    source: new BufferSource(
      readFileSync(
        new URL(`../../../../tests/corpus/${file}`, import.meta.url),
      ),
    ),
    formats: ALL_FORMATS,
  });

async function installDecoder(file, { rate, frame, trimmed, first = frame }) {
  const input = inputOf(file);
  const packets = new Map();
  try {
    const track = await input.getPrimaryAudioTrack();
    for await (const packet of new EncodedPacketSink(track).packets())
      packets.set(nameOf(packet.data), packets.size);
  } finally {
    input.dispose();
  }
  class Audio {
    constructor(init) {
      Object.assign(this, init);
    }
    copyTo(target) {
      target.set(this.data);
    }
    clone() {
      return new Audio(this);
    }
    close() {}
  }
  class Chunk {
    constructor(init) {
      Object.assign(this, init);
    }
  }
  class Decoder extends EventTarget {
    state = "unconfigured";
    decodeQueueSize = 0;
    static isConfigSupported(config) {
      return Promise.resolve({ supported: true, config });
    }
    constructor({ output }) {
      super();
      this.output = output;
    }
    configure({ numberOfChannels }) {
      this.numberOfChannels = numberOfChannels;
      this.state = "configured";
    }
    #put(timestamp, from, frames) {
      this.output(
        new Audio({
          format: "f32-planar",
          sampleRate: rate,
          numberOfChannels: this.numberOfChannels,
          numberOfFrames: frames,
          timestamp,
          data: Float32Array.from(
            { length: frames },
            (_, index) => (from + index + 1) * STEP,
          ),
        }),
      );
    }
    decode({ timestamp, duration, data }) {
      const start = packets.get(nameOf(new Uint8Array(data))) * frame;
      const missing = this.last === undefined ? trimmed + frame - first : 0;
      this.#put(timestamp, start + missing, frame - missing);
      this.last = { timestamp: timestamp + duration, start: start + frame };
    }
    flush() {
      if (trimmed > 0) this.#put(this.last.timestamp, this.last.start, trimmed);
      this.last = undefined;
      return Promise.resolve();
    }
    close() {
      this.state = "closed";
    }
  }
  Object.assign(globalThis, {
    AudioData: Audio,
    AudioDecoder: Decoder,
    EncodedAudioChunk: Chunk,
  });
}

async function outputs(Sink, file, start) {
  const input = inputOf(file);
  try {
    const found = [];
    const track = await input.getPrimaryAudioTrack();
    for await (const sample of new Sink(track).samples(start)) {
      const plane = new Float32Array(sample.numberOfFrames);
      sample.copyTo(plane, { planeIndex: 0, format: "f32-planar" });
      found.push({
        at: Math.round(sample.timestamp * sample.sampleRate),
        frames: sample.numberOfFrames,
        names: Math.round(plane[0] / STEP) - 1,
      });
      sample.close();
    }
    return found;
  } finally {
    input.dispose();
  }
}

for (const shape of RECORDED)
  test(`every sample of ${shape.file} keeps its time when the decoder leaves out its delay`, async () => {
    const { file, rate, frame, trimmed } = shape;
    await installDecoder(file, { ...shape, trimmed: 0 });
    const [{ at: streamStart }] = await outputs(AudioTrackSink, file);
    await installDecoder(file, shape);
    const played = await outputs(AudioTrackSink, file);
    assert.equal(played[0].at, streamStart + trimmed);
    assert.equal(played[0].frames, frame - trimmed);
    const middle = (streamStart + 5.5 * frame) / rate;
    for (const run of [played, await outputs(AudioTrackSink, file, middle)])
      for (const { at, names } of run) assert.equal(at - names, streamStart);
  });

for (const shape of RECORDED)
  test(`a block of ${shape.file} is the same played and sought`, async () => {
    const { file, rate, frame, trimmed } = shape;
    const read = async (from, to) => {
      const decoder = await MediabunnyAudioDecoder.open(
        "a",
        readFileSync(
          new URL(`../../../../tests/corpus/${file}`, import.meta.url),
        ),
        wasm,
      );
      try {
        const { startSample, channels } = await decoder.refill(
          {
            sourceId: "a",
            startMediaTimeTicks: BigInt(Math.round((from / rate) * 120_000)),
            endMediaTimeTicks: BigInt(Math.round((to / rate) * 120_000)),
            generation: 1,
          },
          rate,
        );
        return { at: Number(startSample), plane: channels[0] };
      } finally {
        decoder.close();
      }
    };
    const [from, to] = [6 * frame, 7 * frame + 100];
    await installDecoder(file, { ...shape, trimmed: 0 });
    const whole = await read(0, to);
    await installDecoder(file, shape);
    const played = await read(0, to);
    const sought = await read(from, to);
    const heard = played.plane.findIndex((sample) => sample !== 0);
    assert.ok(heard <= frame, "sound starts within the first packet");
    assert.deepEqual(played.plane.slice(heard), whole.plane.slice(heard));
    assert.deepEqual(
      sought.plane,
      whole.plane.slice(sought.at, sought.at + sought.plane.length),
    );
    assert.ok(trimmed === 0 || sought.plane.every((sample) => sample !== 0));
  });

test("a first output shortened by the pre-skip an Opus header declares keeps its time", async () => {
  const file = "audio-seek-opus.webm";
  await installDecoder(file, {
    rate: 48_000,
    frame: 960,
    trimmed: 0,
    first: 840,
  });
  const found = await outputs(AudioTrackSink, file);
  assert.deepEqual(
    found.slice(0, 2).map(({ frames }) => frames),
    [840, 960],
  );
  assert.deepEqual(found, await outputs(AudioSampleSink, file));
});

test("a gap in the packet times ends the correction", async () => {
  const [shape] = RECORDED;
  const { file, rate, frame, trimmed } = shape;
  await installDecoder(file, shape);
  const plain = AudioSampleSink.prototype._createPacketSink;
  AudioSampleSink.prototype._createPacketSink = function () {
    const sink = plain.call(this);
    const packets = sink.packets.bind(sink);
    sink.packets = async function* (...range) {
      let index = 0;
      for await (const packet of packets(...range))
        yield (index += 1) <= 4
          ? packet
          : packet.clone({ timestamp: packet.timestamp + 0.5 });
    };
    return sink;
  };
  try {
    const found = await outputs(AudioTrackSink, file);
    const start = found[0].at - trimmed;
    const late = Math.round(rate / 2);
    for (const { at, names } of found)
      assert.ok(
        Math.abs(at - names - start - (names < 4 * frame ? 0 : late)) <= 1,
        `${names} at ${at}`,
      );
  } finally {
    AudioSampleSink.prototype._createPacketSink = plain;
  }
});
