import assert from "node:assert/strict";
import test from "node:test";

import { installAacStandIn } from "./aac-stand-in.mjs";

installAacStandIn({ delay: 0 });

const HIGHEST_OUTPUT_RATE = 48_000;
const StandIn = globalThis.AudioEncoder;
const configured = [];
let hangs = 0;
globalThis.AudioEncoder = class extends StandIn {
  constructor(callbacks) {
    super({
      ...callbacks,
      output: (chunk, metadata) => {
        if (metadata?.decoderConfig !== undefined)
          metadata.decoderConfig.sampleRate = Math.min(
            this.config.sampleRate,
            HIGHEST_OUTPUT_RATE,
          );
        callbacks.output(chunk, metadata);
      },
    });
  }
  configure(config) {
    configured.push([config.codec, config.sampleRate]);
    super.configure(config);
  }
  encode(audio) {
    if (hangs === 0) super.encode(audio);
  }
  flush() {
    if (hangs === 0) return super.flush();
    hangs -= 1;
    return new Promise(() => {});
  }
};

const { audioEncoderSampleRate, MediabunnySink } =
  await import("../dist/mediabunny.js");

const rateFor = (sampleRate) =>
  audioEncoderSampleRate("aac", {
    sampleRate,
    numberOfChannels: 2,
    bitrate: 128_000,
  });

test("an AAC rate the encoder puts out at another rate is not taken, nor one MPEG-4 does not name", async () => {
  assert.equal(await rateFor(96_000), 48_000);
  assert.equal(await rateFor(50_000), 48_000);
  assert.equal(await rateFor(44_100), 44_100);
});

test("the encoder is asked once per rate, always for AAC-LC", async () => {
  configured.length = 0;
  assert.equal(await rateFor(22_050), 22_050);
  assert.equal(await rateFor(22_050), 22_050);
  assert.deepEqual(configured, [["mp4a.40.2", 22_050]]);
});

test("an encoder that does not answer in time is taken at its word and asked again", async () => {
  configured.length = 0;
  hangs = 1;
  assert.equal(await rateFor(32_000), 32_000);
  assert.equal(await rateFor(32_000), 32_000);
  assert.equal(await rateFor(32_000), 32_000);
  assert.equal(configured.length, 2);
});

test("an export whose AAC encoder never opens fails instead of waiting", async () => {
  const sink = new MediabunnySink({
    container: "mp4",
    durationSeconds: 1,
    audioCodec: "aac",
    audioBitrate: 128_000,
    stallTimeoutMs: 300,
    destination: { kind: "memory", maxBytes: 1 << 20 },
  });
  hangs = Infinity;
  const pageStaysOpen = setInterval(() => {}, 1_000);
  try {
    await assert.rejects(
      sink.writeAudio({
        sourceId: "mix",
        startSample: 0n,
        generation: 0,
        sampleRate: 48_000,
        channels: [new Float32Array(1_024), new Float32Array(1_024)],
      }),
      { code: "ENCODE_STALLED" },
    );
  } finally {
    clearInterval(pageStaysOpen);
    hangs = 0;
    await sink.abort(new Error("stalled"));
  }
});
