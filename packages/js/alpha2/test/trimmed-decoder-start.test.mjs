import assert from "node:assert/strict";

import { AudioSampleSink } from "mediabunny";

import { AudioTrackSink, MediabunnyAudioDecoder } from "../dist/mediabunny.js";
import {
  corpusSound,
  installNamingDecoder,
  namedOutputs,
} from "./support/naming-decoder.mjs";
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

for (const shape of RECORDED)
  test(`every sample of ${shape.file} keeps its time when the decoder leaves out its delay`, async () => {
    const { file, rate, frame, trimmed } = shape;
    await installNamingDecoder(corpusSound(file), { ...shape, trimmed: 0 });
    const [{ at: streamStart }] = await namedOutputs(
      AudioTrackSink,
      corpusSound(file),
    );
    await installNamingDecoder(corpusSound(file), shape);
    const played = await namedOutputs(AudioTrackSink, corpusSound(file));
    assert.equal(played[0].at, streamStart + trimmed);
    assert.equal(played[0].frames, frame - trimmed);
    const middle = (streamStart + 5.5 * frame) / rate;
    for (const run of [
      played,
      await namedOutputs(AudioTrackSink, corpusSound(file), middle),
    ])
      for (const { at, names } of run) assert.equal(at - names, streamStart);
  });

for (const shape of RECORDED)
  test(`a block of ${shape.file} is the same played and sought`, async () => {
    const { file, rate, frame, trimmed } = shape;
    const read = async (from, to) => {
      const decoder = await MediabunnyAudioDecoder.open(
        "a",
        corpusSound(file),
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
    await installNamingDecoder(corpusSound(file), { ...shape, trimmed: 0 });
    const whole = await read(0, to);
    await installNamingDecoder(corpusSound(file), shape);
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
  await installNamingDecoder(corpusSound(file), {
    rate: 48_000,
    frame: 960,
    trimmed: 0,
    first: 840,
  });
  const found = await namedOutputs(AudioTrackSink, corpusSound(file));
  assert.deepEqual(
    found.slice(0, 2).map(({ frames }) => frames),
    [840, 960],
  );
  assert.deepEqual(
    found,
    await namedOutputs(AudioSampleSink, corpusSound(file)),
  );
});

test("a gap in the packet times ends the correction", async () => {
  const [shape] = RECORDED;
  const { file, rate, frame, trimmed } = shape;
  await installNamingDecoder(corpusSound(file), shape);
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
    const found = await namedOutputs(AudioTrackSink, corpusSound(file));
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
