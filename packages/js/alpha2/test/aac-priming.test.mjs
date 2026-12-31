import assert from "node:assert/strict";
import test from "node:test";

import { firstSoundingSample, installAacStandIn } from "./aac-stand-in.mjs";

installAacStandIn({ delay: 2_112 });
const { MediabunnySink } = await import("../dist/mediabunny.js");

test("an AAC file starts its sound at zero, whatever delay the encoder adds", async () => {
  for (const container of ["mp4", "mov"])
    assert.equal(
      await firstSoundingSample(MediabunnySink, container),
      0,
      container,
    );
  const matroska = await firstSoundingSample(MediabunnySink, "mkv");
  assert.ok(Math.abs(matroska) <= 48, `mkv: ${matroska}`);
});
