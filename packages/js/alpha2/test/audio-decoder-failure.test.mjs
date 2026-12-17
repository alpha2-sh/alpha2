import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import test from "node:test";
import { AudioSample, CustomAudioDecoder, registerDecoder } from "mediabunny";

import { classifyBrowserFailure } from "../dist/export-failure.js";
import { MediabunnyAudioDecoder } from "../dist/mediabunny.js";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const binding = existsSync(join(wasmDirectory, "alpha2_wasm.js"))
  ? await (async () => {
      const wasm = await import(
        pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
      );
      await wasm.default({
        module_or_path: await readFile(
          join(wasmDirectory, "alpha2_wasm_bg.wasm"),
        ),
      });
      return wasm;
    })()
  : null;

const decoders = { failure: null };

class FailingDecoder extends CustomAudioDecoder {
  static supports(codec) {
    return codec === "aac";
  }
  init() {}
  decode(packet) {
    if (decoders.failure !== null) throw decoders.failure;
    this.onSample(
      new AudioSample({
        data: new Float32Array(1_024),
        format: "f32-planar",
        numberOfChannels: 1,
        sampleRate: 48_000,
        timestamp: packet.timestamp,
      }),
    );
  }
  flush() {}
  close() {}
}
registerDecoder(FailingDecoder);

const request = (start) => ({
  sourceId: "audio",
  startMediaTimeTicks: BigInt(start),
  endMediaTimeTicks: BigInt(start + 60_000),
  generation: 1,
});

for (const [name, code] of [
  ["QuotaExceededError", "ALLOCATION_FAILED"],
  ["EncodingError", "UNKNOWN"],
]) {
  test(
    `an audio decoder ${name} after decoded audio is not reported as undecodable input`,
    { skip: "every audio decoder DOMException is reported as undecodable" },
    async (t) => {
      decoders.failure = null;
      const bytes = new Uint8Array(
        await readFile(
          new URL(
            "../../../../tests/corpus/audio-seek-aac.mp4",
            import.meta.url,
          ),
        ),
      );
      const decoder = await MediabunnyAudioDecoder.open(
        "audio",
        bytes,
        binding,
      );
      t.after(() => {
        decoders.failure = null;
        decoder.close();
      });
      await decoder.refill(request(0), 48_000);
      decoders.failure = new DOMException("decoder failed", name);
      const error = await decoder.refill(request(120_000), 48_000).then(
        () => null,
        (failure) => failure,
      );
      assert.ok(error !== null, "the refill rejects");
      assert.notEqual(error.name, "DecodeUnavailableError", error.message);
      assert.equal(
        classifyBrowserFailure(error, { phase: "decode" }).code,
        code,
      );
    },
  );
}
