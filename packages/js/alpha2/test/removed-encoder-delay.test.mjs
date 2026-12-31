import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import {
  ALL_FORMATS,
  BufferSource,
  EncodedPacketSink,
  Input,
} from "mediabunny";

import { removedEncoderDelay } from "../dist/mediabunny.js";

const corpus = new URL("../../../../tests/corpus/", import.meta.url);

async function firstTime(name) {
  const bytes = readFileSync(new URL(name, corpus));
  const input = new Input({
    source: new BufferSource(bytes),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryAudioTrack();
    const first = await new EncodedPacketSink(track).getFirstPacket();
    const removed = await removedEncoderDelay(bytes, track);
    return {
      removed: Math.round(removed * track.sampleRate),
      start: Math.round((first.timestamp + removed) * track.sampleRate),
    };
  } finally {
    input.dispose();
  }
}

for (const name of ["audio-mp3-lame.mp3", "audio-he-aac-v2.m4a"])
  test(`${name} starts at zero, encoder delay included`, async () => {
    const { removed, start } = await firstTime(name);
    assert.ok(removed > 0, `${removed}`);
    assert.ok(Math.abs(start) <= 1, `${start}`);
  });

for (const name of [
  "audio-only-aac-priming.m4a",
  "audio-seek-aac.mkv",
  "audio-seek-opus.webm",
])
  test(`${name} keeps the start its container states`, async () => {
    assert.equal((await firstTime(name)).removed, 0);
  });
