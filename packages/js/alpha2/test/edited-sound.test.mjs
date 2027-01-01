import assert from "node:assert/strict";

import { ALL_FORMATS, BufferSource, Input } from "mediabunny";

import {
  AudioTrackSink,
  MediabunnyAudioDecoder,
  readSoundEdits,
} from "../dist/mediabunny.js";
import { withEdits } from "./support/edit-list.mjs";
import {
  corpusSound,
  installNamingDecoder,
} from "./support/naming-decoder.mjs";
import { wasm, wasmTestOf } from "./support/wasm.mjs";

const test = wasmTestOf(import.meta.url);

const RATE = 48_000;
const FRAME = 1_024;
const SAMPLES = 76 * FRAME;
const MS = RATE / 1_000;
const SILENCE = -1;
const NAME = 2 ** 20;

const sound = corpusSound("audio-seek-aac.mp4");
const EDITS = {
  "edits that follow each other": [
    { mediaTime: 1_024, duration: 500 },
    { mediaTime: 50_000, duration: 400 },
    { mediaTime: 9_999, duration: 300 },
  ],
  "edits with long gaps": [
    { mediaTime: -1, duration: 250 },
    { mediaTime: 30_001, duration: 300 },
    { mediaTime: -1, duration: 700 },
    { mediaTime: 1_024, duration: 200 },
  ],
  "edits with a gap shorter than a packet": [
    { mediaTime: 1_024, duration: 300 },
    { mediaTime: -1, duration: 7 },
    { mediaTime: 40_000, duration: 300 },
  ],
  "an edit shorter than a packet and one behind the sound": [
    { mediaTime: 1_500, duration: 9 },
    { mediaTime: 90_000, duration: 100 },
    { mediaTime: 70_000, duration: 100 },
    { mediaTime: 20_000, duration: 250 },
  ],
};

/** ISO/IEC 14496-12, 8.6.6: the sample of the media that plays at each sample of the movie. */
function played(edits) {
  const timeline = [];
  for (const { mediaTime, duration } of edits)
    for (let index = 0; index < duration * MS; index += 1) {
      const sample = mediaTime + index;
      timeline.push(mediaTime < 0 || sample >= SAMPLES ? SILENCE : sample);
    }
  return timeline;
}

function assertPlays(found, expected, from, label) {
  for (const [index, sample] of found.entries())
    if (sample !== (expected[from + index] ?? SILENCE))
      assert.fail(
        `${label}: ${sample} at ${from + index}, not ${expected[from + index]}`,
      );
}

const namesIn = (plane) =>
  Array.from(plane, (value) => Math.round(value * NAME) - 1);

for (const [label, edits] of Object.entries(EDITS)) {
  const file = withEdits(sound, 0, edits);
  const expected = played(edits);

  for (const trimmed of [0, 529]) {
    const decoder =
      trimmed > 0 ? " by a decoder that leaves out its delay" : "";

    test(`${label} give their samples in one run${decoder}`, async () => {
      await installNamingDecoder(file, { rate: RATE, frame: FRAME, trimmed });
      const input = new Input({
        source: new BufferSource(file),
        formats: ALL_FORMATS,
      });
      const found = new Array(expected.length).fill(SILENCE);
      try {
        const track = await input.getPrimaryAudioTrack();
        const sink = new AudioTrackSink(
          track,
          wasm,
          await readSoundEdits(file, track),
        );
        for await (const sample of sink.samples()) {
          const plane = new Float32Array(sample.numberOfFrames);
          sample.copyTo(plane, { planeIndex: 0, format: "f32-planar" });
          const at = Math.round(sample.timestamp * RATE);
          found.splice(at, plane.length, ...namesIn(plane));
          sample.close();
        }
      } finally {
        input.dispose();
      }
      assert.equal(found.length, expected.length);
      assertPlays(found, expected, 0, label);
    });

    for (const direction of ["forward", "backward"])
      test(`${label} are read ${direction}${decoder}`, async () => {
        await installNamingDecoder(file, { rate: RATE, frame: FRAME, trimmed });
        const source = await MediabunnyAudioDecoder.open("a", file, wasm);
        const window = 2_500;
        const windows = Array.from(
          { length: Math.ceil(expected.length / window) + 1 },
          (_, index) => index * window,
        );
        if (direction === "backward") windows.reverse();
        try {
          for (const start of windows) {
            const block = await source.refill(
              {
                sourceId: "a",
                startMediaTimeTicks: BigInt((start * 120_000) / RATE),
                endMediaTimeTicks: BigInt(((start + window) * 120_000) / RATE),
                generation: 0,
              },
              RATE,
            );
            assertPlays(
              namesIn(block.channels[0]),
              expected,
              Number(block.startSample),
              label,
            );
          }
        } finally {
          source.close();
        }
      });
  }
}

test("a track with one edit is left to mediabunny", async () => {
  const input = new Input({
    source: new BufferSource(sound),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryAudioTrack();
    assert.deepEqual(await readSoundEdits(sound, track), []);
  } finally {
    input.dispose();
  }
});
