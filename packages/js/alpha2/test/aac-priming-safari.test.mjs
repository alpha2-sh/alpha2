import assert from "node:assert/strict";
import test from "node:test";

import { soundingSamples, installAacStandIn } from "./aac-stand-in.mjs";

Object.defineProperty(globalThis, "navigator", {
  value: {
    vendor: "Apple Computer, Inc.",
    userAgent:
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Safari/605.1.15",
  },
});
installAacStandIn({ delay: 2_112, dropsFirstFrame: true });
const { MediabunnySink } = await import("../dist/mediabunny.js");
const SOUND = Math.ceil(48_000 / 1_024) * 1_024;

test("an encoder that loses its first frame loses none of the sound", async () => {
  for (const container of ["mp4", "mov"])
    assert.deepEqual(
      await soundingSamples(MediabunnySink, container),
      { first: 0, end: SOUND },
      container,
    );
});
