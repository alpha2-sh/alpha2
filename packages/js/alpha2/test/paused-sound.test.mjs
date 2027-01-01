import assert from "node:assert/strict";

import { AudioTrackSink } from "../dist/mediabunny.js";
import {
  corpusSound,
  installNamingDecoder,
  namedOutputs,
} from "./support/naming-decoder.mjs";
import { pausedSound } from "./support/paused-sound.mjs";
import { wasm, wasmTestOf } from "./support/wasm.mjs";

const test = wasmTestOf(import.meta.url);

const RATE = 48_000;
const PAUSE = 1.5;
const MILLISECOND = 48;

class Sink extends AudioTrackSink {
  constructor(track) {
    super(track, wasm);
  }
}

const SHAPES = [
  {
    name: "Opus in WebM",
    file: "audio-seek-opus.webm",
    container: "webm",
    frame: 960,
    first: 840,
    slack: MILLISECOND,
  },
  {
    name: "AAC in MP4",
    file: "audio-seek-aac.mp4",
    container: "mp4",
    frame: 1_024,
    slack: 1,
  },
  {
    name: "AAC in Matroska",
    file: "audio-seek-aac.mp4",
    container: "mkv",
    frame: 1_024,
    slack: MILLISECOND,
  },
];
const DECODERS = [
  { how: "gives a packet at a time" },
  { how: "gives more than a packet at a time", gathered: 2_500 },
  { how: "gives less than a packet at a time", gathered: 600 },
];

function samplesOf(found) {
  const named = new Map();
  for (const { at, frames, names } of found)
    for (let index = 0; index < frames; index += 1) {
      assert.ok(!named.has(at + index), `two samples at ${at + index}`);
      named.set(at + index, names + index);
    }
  return named;
}

for (const { name, file, container, frame, first, slack } of SHAPES)
  for (const { how, gathered } of DECODERS)
    for (const trimmed of container === "webm" ? [0] : [0, 529])
      test(`${name} keeps a pause when the decoder ${how}${trimmed > 0 ? " and leaves out its delay" : ""}`, async () => {
        const made = await pausedSound(corpusSound(file), container, PAUSE);
        await installNamingDecoder(made.file, {
          rate: RATE,
          frame,
          first,
          trimmed,
          gathered,
        });
        const cut = Math.round(made.cutSeconds * RATE);
        const cutName = made.packetsBefore * frame;
        const shift = PAUSE * RATE;
        for (const from of [undefined, cut / RATE + PAUSE / 2]) {
          const found = samplesOf(await namedOutputs(Sink, made.file, from));
          const start = Math.min(...found.keys());
          const origin = start - found.get(start);
          assert.ok([...found.values()].includes(cutName));
          for (const [at, sample] of found) {
            const late = sample < cutName ? 0 : shift;
            assert.ok(
              Math.abs(at - sample - origin - late) <= (late > 0 ? slack : 0),
              `${sample} at ${at}`,
            );
          }
        }
      });

for (const { name, file, container, frame, first } of SHAPES)
  test(`${name} without a pause is as mediabunny times it`, async () => {
    const { file: plain } = await pausedSound(corpusSound(file), container, 0);
    await installNamingDecoder(plain, { rate: RATE, frame, first });
    const found = await namedOutputs(Sink, plain);
    for (const [index, { at, frames }] of found.entries())
      if (index > 0)
        assert.equal(at, found[index - 1].at + found[index - 1].frames, frames);
  });
