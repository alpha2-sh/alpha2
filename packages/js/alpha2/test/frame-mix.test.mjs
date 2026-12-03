import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");

async function binding() {
  if (!existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"))) return null;
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const SIZE = 8;
const FRAME = 4_000;

const slowed = (interpolation) => ({
  schema_version: 1,
  id: "slowed",
  name: "Slowed",
  settings: {
    width: SIZE,
    height: SIZE,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48000,
    blend_space: "srgb_encoded",
  },
  sources: [{ id: "v", locator: "fixture://grey", kind: "video" }],
  timeline: {
    tracks: [
      {
        id: "t",
        name: "T",
        kind: "video",
        clips: [
          {
            id: "c",
            source_id: "v",
            timeline_range: { start: 0, end: 3 * FRAME },
            source_range: { start: 0, end: FRAME },
            ...(interpolation === undefined
              ? {}
              : { frame_interpolation: interpolation }),
          },
        ],
      },
    ],
  },
});

const grey = (value) =>
  new Uint8Array(SIZE * SIZE * 4).map((_, index) =>
    index % 4 === 3 ? 255 : value,
  );

test("a clip that mixes draws the weighted sum of the two frames its host links", async (t) => {
  const wasm = await binding();
  if (wasm === null) {
    t.skip(
      recordSkip({
        suite: suiteOf(import.meta.url),
        test: t.name,
        capability: "wasm",
        reason: "the packaged wasm is not built",
      }),
    );
    return;
  }
  const engine = wasm.WebEffectRegistry.createCpu(undefined);
  const drawn = (time) =>
    engine.readRgbaAt(BigInt(time), SIZE, SIZE)[4 * (SIZE * 4 + 4)];
  try {
    const report = JSON.parse(engine.capabilityReport());
    assert.equal(report.features["frames.following"].available, true);

    engine.loadProject(JSON.stringify(slowed()));
    assert.deepEqual(JSON.parse(engine.frameNeeds(BigInt(FRAME))), [
      { clipId: "c", readerId: null, sourceId: "v", mediaTimeTicks: "1333" },
    ]);

    engine.loadProject(JSON.stringify(slowed("mix")));
    const [need] = JSON.parse(engine.frameNeeds(BigInt(FRAME)));
    assert.deepEqual(need, {
      clipId: "c",
      readerId: null,
      sourceId: "v",
      mediaTimeTicks: "1333",
      following: true,
    });

    engine.uploadRgbaFrame("v", 1_333n, SIZE, SIZE, grey(40));
    const waiting = JSON.parse(engine.renderAt(BigInt(FRAME)));
    assert.deepEqual(waiting.missingFrames, [
      {
        clipId: "c",
        readerId: null,
        sourceId: "v",
        mediaTimeTicks: "1333",
        following: true,
      },
    ]);

    assert.equal(
      engine.followVideoFrame("v", 1_333n, 4_000n, 0n, 4_000n),
      false,
    );
    engine.uploadRgbaFrame("v", 4_000n, SIZE, SIZE, grey(200));
    assert.equal(
      engine.followVideoFrame("v", 1_333n, 4_000n, 0n, 4_000n),
      true,
    );
    assert.deepEqual(
      JSON.parse(engine.renderAt(BigInt(FRAME))).missingFrames,
      [],
    );
    assert.ok(
      Math.abs(drawn(FRAME) - 93) <= 2,
      `40 and 200 a third apart mixed to ${drawn(FRAME)}`,
    );

    assert.equal(engine.holdVideoFrame("v", 1_333n), true);
    assert.ok(Math.abs(drawn(FRAME) - 40) <= 1, `held at ${drawn(FRAME)}`);
    assert.equal(engine.holdVideoFrame("v", 2_666n), false);
  } finally {
    engine.free();
  }
});
