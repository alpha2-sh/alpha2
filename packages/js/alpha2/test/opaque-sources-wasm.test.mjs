import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { FrameSupply } from "../dist/frame-supply.js";
import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const FRAME = 4_000;
const SIZE = { width: 64, height: 36 };

async function cpuEngine(t) {
  if (!existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"))) {
    t.skip(
      recordSkip({
        suite: suiteOf(import.meta.url),
        test: t.name,
        capability: "wasm",
        reason: "the packaged wasm is not built",
      }),
    );
    return null;
  }
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm.WebEffectRegistry.createCpu(undefined);
}

function stacked(coverLocator = "cover.mp4") {
  const range = { start: 0, end: 30 * FRAME };
  const track = (id) => ({
    id,
    name: id,
    kind: "video",
    clips: [{ id, source_id: id, timeline_range: range, source_range: range }],
  });
  return JSON.stringify({
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      ...SIZE,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48_000,
    },
    sources: [
      { id: "under", kind: "video", locator: "under.mp4" },
      { id: "cover", kind: "video", locator: coverLocator },
    ],
    timeline: { tracks: [track("under"), track("cover")] },
  });
}

function host(engine, opaqueOf) {
  const supply = new FrameSupply(engine);
  const decoded = [];
  const options = {
    ...SIZE,
    liveSourceIds: new Set(["under", "cover"]),
    opaqueOf,
    getLayer: (id) => ({ id, kind: "video" }),
    pixelsFor: async ({ id }, seconds) => {
      decoded.push(id);
      return {
        kind: "rgba-frame",
        pixels: new Uint8Array(
          Array.from({ length: SIZE.width * SIZE.height }, () =>
            id === "cover" ? [200, 60, 30, 255] : [20, 90, 140, 255],
          ).flat(),
        ),
        physicalTimeMicroseconds: Math.round(seconds * 1_000_000),
        sourceWidth: SIZE.width,
        sourceHeight: SIZE.height,
      };
    },
    isCurrent: () => true,
  };
  return {
    decoded,
    async supply(frame) {
      decoded.length = 0;
      await supply.supply(BigInt(frame * FRAME), options);
      return decoded.slice();
    },
  };
}

test("a covered clip is decoded until the cover's file is known to be opaque", async (t) => {
  const engine = await cpuEngine(t);
  if (engine === null) return;
  engine.loadProject(stacked());
  let known = null;
  const preview = host(engine, (id) => (id === "cover" ? known : null));
  assert.deepEqual(await preview.supply(0), ["under", "cover"]);
  known = { width: 48, height: 36, pixelAspect: [4, 3] };
  assert.deepEqual(await preview.supply(1), ["cover"]);
  known = { width: 48, height: 36 };
  assert.deepEqual(await preview.supply(2), ["under", "cover"], "a border");
  known = { width: 1920, height: 1080 };
  assert.deepEqual(await preview.supply(3), ["cover"]);
  known = null;
  assert.deepEqual(await preview.supply(4), ["under", "cover"], "forgotten");
});

test("an export goes on after it learns of a cover, with the same picture", async (t) => {
  const engine = await cpuEngine(t);
  if (engine === null) return;
  engine.loadProject(stacked());
  let known = null;
  const exporting = host(engine, (id) => (id === "cover" ? known : null));
  engine.beginExport(0n, BigInt(2 * FRAME), 30, 1, "h264");
  const pictures = [];
  for (const [frame, read] of [
    [0, ["under", "cover"]],
    [1, ["cover"]],
  ]) {
    assert.deepEqual(await exporting.supply(frame), read);
    const ticket = engine.beginExportFrame();
    assert.equal(ticket.kind, "rendered");
    pictures.push((await ticket.readback).pixels);
    known = SIZE;
  }
  engine.endExport();
  assert.deepEqual(pictures[0], pictures[1]);
});

test("what a source was said to be lasts over a load that keeps the source", async (t) => {
  const engine = await cpuEngine(t);
  if (engine === null) return;
  const needed = () =>
    JSON.parse(engine.frameNeeds(0n)).map(({ sourceId }) => sourceId);
  engine.loadProject(stacked());
  engine.setOpaqueSources(JSON.stringify({ cover: SIZE }));
  assert.deepEqual(needed(), ["cover"]);
  engine.loadProject(stacked());
  assert.deepEqual(needed(), ["cover"]);
  engine.loadProject(stacked("another.mp4"));
  assert.deepEqual(needed(), ["under", "cover"]);
  assert.throws(
    () => engine.setOpaqueSources('{"cover": {"width": "wide"}}'),
    (error) => error.code === "INVALID_INPUT",
  );
});

test("the need of a picture that hides others says so", async (t) => {
  const engine = await cpuEngine(t);
  if (engine === null) return;
  const covers = () =>
    JSON.parse(engine.frameNeeds(0n)).map((need) => [
      need.sourceId,
      need.covers,
    ]);
  engine.loadProject(stacked());
  assert.deepEqual(covers(), [
    ["under", undefined],
    ["cover", undefined],
  ]);
  engine.setOpaqueSources(JSON.stringify({ cover: SIZE }));
  assert.deepEqual(covers(), [["cover", true]]);
});

test("a cover whose source an edit replaced is stated again, and only then", async (t) => {
  const engine = await cpuEngine(t);
  if (engine === null) return;
  engine.loadProject(stacked());
  const statements = t.mock.method(engine, "setOpaqueSources");
  const preview = host(engine, (id) => (id === "cover" ? SIZE : null));
  const supply = async (frame) => [
    await preview.supply(frame),
    engine.opaqueSourceCount,
    statements.mock.callCount(),
  ];
  assert.equal(engine.opaqueSourceCount, 0);
  assert.deepEqual(await supply(0), [["cover"], 1, 1]);
  assert.deepEqual(await supply(1), [["cover"], 1, 1]);
  engine.loadProject(stacked());
  assert.deepEqual(await supply(2), [["cover"], 1, 1]);
  engine.loadProject(stacked("moved.mp4"));
  assert.equal(engine.opaqueSourceCount, 0);
  assert.deepEqual(await supply(3), [["cover"], 1, 2]);
  assert.deepEqual(await supply(4), [["cover"], 1, 2]);
});
