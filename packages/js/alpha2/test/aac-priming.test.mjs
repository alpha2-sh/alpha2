import assert from "node:assert/strict";
import test from "node:test";

import { soundingSamples, installAacStandIn } from "./aac-stand-in.mjs";

installAacStandIn({ delay: 2_112 });
const { MediabunnySink } = await import("../dist/mediabunny.js");
const SOUND = Math.ceil(48_000 / 1_024) * 1_024;

test("an AAC file starts its sound at zero, whatever delay the encoder adds", async () => {
  for (const container of ["mp4", "mov"])
    assert.deepEqual(
      await soundingSamples(MediabunnySink, container),
      { first: 0, end: SOUND },
      container,
    );
  const { first: matroska } = await soundingSamples(MediabunnySink, "mkv");
  assert.ok(Math.abs(matroska) <= 48, `mkv: ${matroska}`);
});
