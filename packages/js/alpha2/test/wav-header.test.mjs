import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test from "node:test";

import { MediabunnyAudioSink } from "../dist/mediabunny.js";
import { interleavePcm } from "../dist/pcm.js";
import { encodeFloat32WavBlob } from "../dist/process.js";

const { cases, defaultChannelMasks } = JSON.parse(
  readFileSync(
    resolve(import.meta.dirname, "../../../../tests/cases/wav-headers.json"),
    "utf8",
  ),
);

const nameOf = ({ codec, channels, channelMask, frames }) =>
  `${codec}, ${channels} channels, mask ${channelMask}, ${frames} frames`;
const hex = (bytes) => Buffer.from(bytes).toString("hex");
const planesOf = ({ channels, frames }) =>
  Array.from({ length: channels }, (_, channel) =>
    new Float32Array(frames).fill((channel + 1) / 16),
  );
const fileOf = (entry, samples) =>
  entry.header + hex(samples) + "00".repeat(entry.padBytes);

test("a WAV export is the shared header, the samples and the pad byte", async () => {
  const written = cases.filter(
    ({ channels, channelMask }) =>
      defaultChannelMasks[channels] === channelMask,
  );
  assert.ok(written.length >= 9);
  for (const entry of written) {
    const sink = new MediabunnyAudioSink({
      container: "wav",
      codec: entry.codec,
      destination: { kind: "memory", maxBytes: 1 << 20 },
    });
    const channels = planesOf(entry);
    await sink.writeAudio({
      sourceId: "mix",
      startSample: 0n,
      generation: 0,
      sampleRate: entry.sampleRate,
      channels,
    });
    await sink.finish();
    assert.equal(
      hex(new Uint8Array(sink.output.buffer)),
      fileOf(entry, interleavePcm(entry.codec, channels, entry.frames)),
      nameOf(entry),
    );
  }
});

test("a derived WAV is the shared header and the samples", async () => {
  for (const entry of cases.filter(({ codec }) => codec === "pcm-f32")) {
    const planes = planesOf(entry);
    const samples = new Float32Array(entry.channels * entry.frames);
    planes.forEach((plane, index) => samples.set(plane, index * entry.frames));
    const result = encodeFloat32WavBlob(
      [
        {
          startSample: 0,
          frames: entry.frames,
          rate: entry.sampleRate,
          channels: entry.channels,
          samples,
        },
      ],
      { channelMask: entry.channelMask },
    );
    const bytes = new Uint8Array(await result.blob.arrayBuffer());
    assert.equal(
      hex(bytes),
      fileOf(entry, interleavePcm("pcm-f32", planes, entry.frames)),
      nameOf(entry),
    );
    assert.equal(result.bytes, bytes.length);
  }
});
