import assert from "node:assert/strict";
import test from "node:test";

import { firstSoundingSample, installAacStandIn } from "./aac-stand-in.mjs";

Object.defineProperty(globalThis, "navigator", {
  value: {
    vendor: "Apple Computer, Inc.",
    userAgent:
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Safari/605.1.15",
  },
});
installAacStandIn({ delay: 2_112, dropsFirstFrame: true });
const { MediabunnySink } = await import("../dist/mediabunny.js");

test("an encoder that loses its first frame loses none of the sound", async () => {
  for (const container of ["mp4", "mov"])
    assert.equal(
      await firstSoundingSample(MediabunnySink, container),
      0,
      container,
    );
});
