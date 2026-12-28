import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");

// Null before `npm run build`; a skip that ALPHA2_REQUIRE=wasm turns into a failure.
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

const SECOND = 120_000;
const white = {
  type: "fill",
  paint: {
    type: "solid",
    color: { red: 1, green: 1, blue: 1, alpha: 1 },
  },
};

// The second clip shows a composition with no output, from 9 s on.
const project = {
  schema_version: 1,
  id: "late",
  name: "Late",
  settings: {
    width: 64,
    height: 48,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48000,
  },
  sources: [{ id: "white", kind: "generated", generator: white }],
  compositions: [{ id: "g", nodes: [{ id: "clip", op: { type: "clip" } }] }],
  timeline: {
    tracks: [
      {
        id: "v",
        name: "V",
        kind: "video",
        clips: [
          {
            id: "early",
            source_id: "white",
            timeline_range: { start: 0, end: 9 * SECOND },
            source_range: { start: 0, end: 9 * SECOND },
          },
          {
            id: "late",
            source_id: "white",
            composition: { id: "g" },
            timeline_range: { start: 9 * SECOND, end: 10 * SECOND },
            source_range: { start: 0, end: SECOND },
          },
        ],
      },
    ],
  },
};

test("an export whose late composition cannot draw is refused before its first frame", async (t) => {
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
  engine.loadProject(JSON.stringify(project));
  assert.throws(
    () => engine.beginExport(0n, BigInt(10 * SECOND), 30, 1, "h264"),
    (error) => error.code === "INCOMPLETE_COMPOSITION",
  );
  assert.throws(() => engine.beginExportFrame(), /no export is running/);
  engine.beginExport(0n, BigInt(9 * SECOND), 30, 1, "h264");
  assert.equal(JSON.parse(engine.exportProgress()).total, 270);
  engine.free();
});

const clipOf = (source) => ({
  id: source,
  name: source,
  kind: "video",
  clips: [
    {
      id: `clip-${source}`,
      source_id: source,
      timeline_range: { start: 0, end: SECOND },
      source_range: { start: 0, end: SECOND },
    },
  ],
});
const layered = JSON.stringify({
  schema_version: 1,
  id: "layered",
  name: "Layered",
  settings: project.settings,
  sources: ["a", "b"].map((id) => ({
    id,
    kind: "video",
    locator: `${id}.mp4`,
  })),
  timeline: { tracks: [clipOf("a"), clipOf("b")] },
});

for (const [name, end] of [
  ["never began", (engine) => engine.loadProject(layered)],
  [
    "ended with endExport",
    (engine) => {
      engine.beginExport(0n, BigInt(SECOND), 30, 1, "h264");
      assert.equal(engine.beginExportFrame().kind, "waiting");
      engine.endExport();
      engine.loadProject(layered);
    },
  ],
  [
    "ended by loading a project",
    (engine) => {
      engine.beginExport(0n, BigInt(SECOND), 30, 1, "h264");
      assert.equal(engine.beginExportFrame().kind, "waiting");
      engine.loadProject(layered);
      assert.throws(() => engine.beginExportFrame(), /no export is running/);
    },
  ],
])
  test(`the uploaded frame budget evicts the oldest frame after an export that ${name}`, async (t) => {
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
    try {
      engine.loadProject(layered);
      const pixels = new Uint8Array(64 * 48 * 4);
      engine.setUploadedFrameBudget(pixels.byteLength * 1.5);
      end(engine);
      engine.uploadRgbaFrame("a", 0n, 64, 48, pixels);
      engine.uploadRgbaFrame("b", 0n, 64, 48, pixels);
    } finally {
      engine.free();
    }
  });

test("an edit that scales a clip up asks for its source again", async (t) => {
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
  const scaled = (scale) =>
    JSON.stringify({
      ...JSON.parse(layered),
      settings: { ...project.settings, width: 640, height: 480 },
      timeline: {
        tracks: ["a", "b"].map((id) => {
          const track = clipOf(id);
          const value = id === "a" ? scale : 0.1;
          return {
            ...track,
            clips: [
              {
                ...track.clips[0],
                visual: {
                  scale: { mode: "constant", value: { x: value, y: value } },
                },
              },
            ],
          };
        }),
      },
    });
  const engine = wasm.WebEffectRegistry.createCpu(undefined);
  try {
    const pixels = new Uint8Array(640 * 480 * 4);
    const supply = () => {
      const ticket = engine.beginExportAt(0n, "h264");
      const needs = ticket.kind === "waiting" ? ticket.missingFrames : [];
      return needs.map((need) => {
        const { retainedBytes } = engine.uploadPresentedRgbaFrame(
          need.sourceId,
          BigInt(need.mediaTimeTicks),
          640,
          480,
          pixels,
          false,
          640,
          480,
          need.reduction,
        );
        return [need.sourceId, need.reduction ?? 1, retainedBytes];
      });
    };
    engine.loadProject(scaled(0.1));
    const full = pixels.byteLength * 2;
    const quarter = full / 16;
    assert.deepEqual(supply(), [
      ["a", 4, quarter],
      ["b", 4, quarter],
    ]);
    engine.loadProject(scaled(0.05));
    assert.deepEqual(supply(), []);
    engine.loadProject(scaled(1));
    const [[source, reduction, held], ...rest] = supply();
    assert.deepEqual([source, reduction, rest], ["a", 1, []]);
    assert.ok(held >= full && held <= full * 1.25, `${held} bytes held`);
  } finally {
    engine.free();
  }
});
