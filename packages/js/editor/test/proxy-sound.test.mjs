import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  ALL_FORMATS,
  BlobSource,
  Input,
  Mp4OutputFormat,
  NullTarget,
  Output,
} from "mediabunny";
import { original } from "./support/proxy-media.mjs";
import { testUnless, wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);
const engine = skip ? null : await import("alpha2/wasm");
engine?.initSync({
  module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
});

test("sound that waits for a long video's pictures ends with them", async (t) => {
  const PICTURES = 20_000;
  const { withDecodedSound } =
    await import("../dist/browser/runtime/proxy-sound.js");
  const file = await original(60, "voice.mp4", 0, { sounds: ["pcm-s16"] });
  const input = new Input({
    source: new BlobSource(file),
    formats: ALL_FORMATS,
  });
  t.after(() => input.dispose());
  const track = await input.getPrimaryAudioTrack();
  const conversion = {
    utilizedTracks: [await input.getPrimaryVideoTrack()],
    onProgress: (_fraction, _seconds) => {},
    async execute() {
      for (let picture = 1; picture <= PICTURES; picture += 1) {
        await new Promise(setImmediate);
        this.onProgress(picture / PICTURES, picture / PICTURES / 1_000);
      }
    },
    async cancel() {},
  };
  let reached = 0;
  const running = await withDecodedSound({
    conversion,
    output: new Output({
      format: new Mp4OutputFormat({ fastStart: false }),
      target: new NullTarget(),
    }),
    file,
    sounds: [{ track, edits: [] }],
    heard: track,
    engine,
    onProgress: (fraction) => {
      reached = fraction;
    },
  });
  await running.execute();
  assert.equal(reached, 1);
});
