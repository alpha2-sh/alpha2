import assert from "node:assert/strict";
import test from "node:test";

import { createWasmRenderWorkerHost } from "../dist/worker.js";

const FRAME = 4_000n;
const CUT = 120_000n;
const FRAME_BYTES = 1_000;
const HELD_FRAMES = 3;

const PROJECT = JSON.stringify({
  settings: { width: 4, height: 2 },
  sources: [
    { id: "a", kind: "video" },
    { id: "b", kind: "video" },
    { id: "logo", kind: "image" },
  ],
});

function timelineEngine() {
  const held = new Map();
  let uploads = 0;
  const needs = (ticks) =>
    ticks < CUT
      ? [{ clipId: "first", sourceId: "a", mediaTimeTicks: String(ticks) }]
      : [
          {
            clipId: "second",
            sourceId: "b",
            mediaTimeTicks: String(ticks - CUT + 8_000n),
            reduction: 2,
          },
          { clipId: "logo", sourceId: "logo", mediaTimeTicks: "0" },
        ];
  const engine = {
    deviceLost: false,
    searches: 0,
    reductions: [],
    loadProject() {},
    free() {},
    sourceColorMetadata: () => undefined,
    hdrSource: () => false,
    aliasVideoFrame: () => false,
    frameNeeds(ticks) {
      engine.searches += 1;
      return JSON.stringify(needs(ticks));
    },
    uploadPresentedVideoFrame(sourceId, ticks, frame, ...rest) {
      frame.close();
      uploads += 1;
      held.set(BigInt(uploads), `${sourceId}@${ticks}`);
      engine.reductions.push([sourceId, rest.at(-1)]);
      return { generation: BigInt(uploads), retainedBytes: FRAME_BYTES };
    },
    releaseFrameGeneration: (generation) => held.delete(generation),
    resetPlayer() {},
    renderAt(ticks) {
      const missingFrames = needs(ticks).filter(
        ({ sourceId, mediaTimeTicks }) =>
          sourceId !== "logo" &&
          ![...held.values()].includes(`${sourceId}@${mediaTimeTicks}`),
      );
      return JSON.stringify({
        requestedTimeTicks: Number(ticks),
        presentedTimeTicks: Number(ticks),
        missingSources: missingFrames.map(({ sourceId }) => sourceId),
        missingFrames,
        repeated: false,
        unchanged: false,
      });
    },
  };
  return engine;
}

const hostOf = (engine) =>
  createWasmRenderWorkerHost({ createForCanvas: async () => engine }, PROJECT, {
    uploadRetention: { maxRetiredBytes: HELD_FRAMES * FRAME_BYTES },
  })("canvas");

const upload = (host, { sourceId, mediaTimeTicks }) =>
  host.uploadVideoFrame({
    sourceId,
    requestedTimeTicks: mediaTimeTicks,
    decodedTimeTicks: mediaTimeTicks,
    generation: 0,
    frame: {
      format: null,
      displayWidth: 4,
      displayHeight: 2,
      codedWidth: 4,
      codedHeight: 2,
      colorSpace: {},
      timestamp: 0,
      close() {},
    },
  });

async function play(host, from, to, options) {
  const upcoming = [];
  for (let ticks = from; ticks < to; ticks += FRAME) {
    let shown = await host.present(ticks, options);
    upcoming.push(...shown.upcomingFrames);
    for (const missing of shown.missingFrames) await upload(host, missing);
    if (shown.missingFrames.length > 0) {
      shown = await host.present(ticks, options);
      upcoming.push(...shown.upcomingFrames);
    }
    assert.deepEqual(shown.missingFrames, []);
  }
  return upcoming;
}

test("playback names the first frame of a video clip that starts ahead, and a frame uploaded for it waits for its time", async () => {
  const engine = timelineEngine();
  const host = await hostOf(engine);
  const options = { aheadTicks: 40_000n };
  const upcoming = await play(host, 52_000n, 92_000n, options);
  const next = {
    clipId: "second",
    sourceId: "b",
    mediaTimeTicks: 8_000n,
    atTicks: CUT,
  };
  assert.deepEqual(upcoming, [next]);
  await upload(host, next);
  assert.deepEqual(engine.reductions.at(-1), ["b", 2]);
  await play(host, 92_000n, CUT, options);
  const cut = await host.present(CUT, options);
  assert.deepEqual(cut.missingFrames, []);
  await play(host, CUT + FRAME, CUT + 40_000n, options);
  const back = await host.present(CUT, options);
  assert.equal(back.missingFrames.length, 1, "the shown frame is let go");
});

test("a still preview, a jump and a presentation that asks for nothing ahead do not search", async () => {
  const engine = timelineEngine();
  const host = await hostOf(engine);
  await play(host, 0n, 40_000n);
  await play(host, 60_000n, 100_000n, { aheadTicks: 0n });
  assert.equal(engine.searches, 0);
  const options = { aheadTicks: 200_000n };
  await host.present(40_000n, options);
  await host.present(40_000n, options);
  await host.present(80_000n, options);
  await host.present(76_000n, options);
  assert.equal(engine.searches, 0);
  assert.equal((await host.present(80_000n, options)).upcomingFrames.length, 1);
  const { searches } = engine;
  await host.present(84_000n, options);
  assert.equal(engine.searches, searches, "not on every frame");
});

test("a jump lets go of a frame uploaded ahead", async () => {
  const engine = timelineEngine();
  const host = await hostOf(engine);
  const options = { aheadTicks: 40_000n };
  const [next] = await play(host, 84_000n, 92_000n, options);
  await upload(host, next);
  await play(host, 0n, 40_000n, options);
  assert.equal((await host.present(CUT, options)).missingFrames.length, 1);
});
