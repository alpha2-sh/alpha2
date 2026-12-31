import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";
import { ProjectCutter } from "../dist/project-parts.js";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const RATE = 48_000;
const FRAME = 4_000;
const BLOCK = 480;
const range = { start: 0, end: 30 * FRAME };

async function wasmOrSkip(t) {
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
  return wasm;
}

function freeze(value) {
  if (typeof value === "object" && value !== null) {
    Object.values(value).forEach(freeze);
    Object.freeze(value);
  }
  return value;
}

const constant = (value) => ({ mode: "constant", value });
const drawing = (color, x = 0.5) => ({
  id: "drawing",
  kind: "generated",
  generator: {
    type: "shapes",
    items: [
      {
        type: "ellipse",
        center: constant({ x, y: 0.5 }),
        size: constant({ x: 0.5, y: 0.5 }),
      },
      { type: "fill", paint: constant({ type: "solid", color }) },
    ],
  },
});

const project = ({ color = "#c84", x, name = "P", start = 0 } = {}) =>
  freeze({
    schema_version: 1,
    id: "p",
    name,
    settings: {
      width: 64,
      height: 36,
      frame_rate: { num: 30, den: 1 },
      sample_rate: RATE,
    },
    sources: [
      drawing(color, x),
      { id: "voice", kind: "audio", locator: "voice.wav", has_audio: true },
    ],
    timeline: {
      tracks: [
        {
          id: "picture",
          name: "Picture",
          kind: "video",
          clips: [
            {
              id: "shape",
              source_id: "drawing",
              timeline_range: { start, end: range.end },
              source_range: { start, end: range.end },
            },
          ],
        },
        {
          id: "sound",
          name: "Sound",
          kind: "audio",
          clips: [
            {
              id: "speech",
              source_id: "voice",
              timeline_range: range,
              source_range: range,
              audio: {
                effects: [
                  {
                    type: "reverb",
                    room_size: 0.8,
                    damping: 0.2,
                    mix: constant(0.5),
                  },
                ],
              },
            },
          ],
        },
      ],
    },
  });

function engineOf(wasm) {
  const engine = wasm.WebEffectRegistry.createCpu(undefined);
  engine.setAudioContinuity("continue-small-gaps");
  return engine;
}

function supplySound(engine) {
  engine.uploadAudioBlock(
    "voice",
    0n,
    RATE,
    1,
    Float32Array.from({ length: RATE }, (_, index) => Math.sin(index / 9) / 2),
    true,
  );
}

async function picture(engine) {
  engine.beginExport(0n, BigInt(FRAME), 30, 1, "h264");
  const ticket = engine.beginExportFrame();
  assert.equal(ticket.kind, "rendered");
  const { pixels } = await ticket.readback;
  engine.endExport();
  return Buffer.from(pixels);
}

const sound = (engine, block) =>
  engine.renderAudio(BigInt(block * BLOCK), BLOCK, true);

test("a project in parts looks and sounds as its text does", async (t) => {
  const wasm = await wasmOrSkip(t);
  if (wasm === null) return;
  const [whole, parts] = [engineOf(wasm), engineOf(wasm)];
  const cutter = new ProjectCutter(0);
  const sync = (value) => {
    const cut = cutter.cut(value);
    parts.syncProject(cut.update);
    cutter.accepted(cut);
    return cut.update.parts.length;
  };
  const both = (value) => {
    whole.loadProject(JSON.stringify(value));
    return sync(value);
  };

  assert.equal(both(project()), 6);
  supplySound(whole);
  supplySound(parts);
  const warm = await picture(parts);
  assert.deepEqual(warm, await picture(whole));

  assert.equal(both(project()), 6, "equal content in new objects is sent");
  assert.deepEqual(sound(parts, 0), sound(whole, 0));
  assert.ok(sound(whole, 1).some((sample) => sample !== 0));
  sound(parts, 1);

  const edited = project();
  assert.equal(both(edited), 6);
  const recolored = freeze({
    ...edited,
    sources: [drawing("#4c8"), edited.sources[1]],
  });
  assert.equal(both(recolored), 3, "the drawing and its two items");
  const cold = await picture(parts);
  assert.notDeepEqual(cold, warm);
  assert.deepEqual(cold, await picture(whole));
  assert.equal(both(edited), 3, "undo sends the parts again");
  assert.deepEqual(await picture(parts), warm);

  const [shape, voice] = edited.sources;
  const [ellipse, paint] = shape.generator.items;
  const moved = drawing("#c84", 0.25).generator.items[0];
  const withItems = (items) =>
    freeze({
      ...edited,
      sources: [{ ...shape, generator: { type: "shapes", items } }, voice],
    });
  assert.equal(both(withItems([moved, paint])), 2, "one item and its drawing");
  const shifted = await picture(parts);
  assert.notDeepEqual(shifted, warm);
  assert.deepEqual(shifted, await picture(whole));
  const group = { type: "group", items: [ellipse, paint] };
  assert.equal(both(withItems([group, moved, paint])), 3);
  assert.deepEqual(await picture(parts), await picture(whole));
  assert.equal(both(withItems([ellipse, paint])), 1, "both items are known");
  assert.deepEqual(await picture(parts), warm);
});

test("an edit in parts keeps the state of an unchanged audio graph", async (t) => {
  const wasm = await wasmOrSkip(t);
  if (wasm === null) return;
  const [edited, untouched] = [engineOf(wasm), engineOf(wasm)];
  const cutter = new ProjectCutter(0);
  for (const engine of [edited, untouched]) {
    cutter.forget();
    engine.syncProject(cutter.cut(project()).update);
    supplySound(engine);
  }
  for (let block = 0; block < 20; block += 1) {
    if (block % 5 === 4) {
      cutter.forget();
      edited.syncProject(cutter.cut(project({ start: block * 10 })).update);
    }
    assert.deepEqual(
      sound(edited, block),
      sound(untouched, block),
      `block ${block}`,
    );
  }
});

test("a refused update leaves the project and its parts in place", async (t) => {
  const wasm = await wasmOrSkip(t);
  if (wasm === null) return;
  const engine = engineOf(wasm);
  const cutter = new ProjectCutter(0);
  const shown = project();
  const cut = cutter.cut(shown);
  engine.syncProject(cut.update);
  cutter.accepted(cut);
  const before = await picture(engine);
  const kept = cutter.cut(shown).update;
  assert.deepEqual(kept.parts, []);

  const refused = (update, message) =>
    assert.throws(
      () => engine.syncProject(update),
      (error) => {
        assert.equal(error.code, "INVALID_INPUT");
        assert.equal(error.fatal, false);
        assert.match(error.message, message);
        return true;
      },
    );
  const [first, ...rest] = JSON.parse(kept.leftOut);
  const leftOut = (part) => JSON.stringify([part, ...rest]);
  refused(
    { ...kept, leftOut: leftOut({ ...first, key: 1e9 }) },
    /the project part 1000000000 is not known/,
  );
  refused(
    { ...kept, leftOut: leftOut({ ...first, place: "/layers" }) },
    /no project part fits at \/layers\/0/,
  );
  const withoutSources = rest.filter(({ place }) => place !== "/sources");
  refused(
    { ...kept, leftOut: JSON.stringify(withoutSources) },
    /^invalid project: /,
  );
  refused({ ...kept, leftOut: "[{}]" }, /left out project parts/);
  refused(
    { ...kept, parts: [{ key: first.key, json: "{" }] },
    /invalid project JSON/,
  );
  refused({ ...kept, parts: [{ key: 0.5, json: "{}" }] }, /whole number/);
  refused({ project: kept.project }, /the text `leftOut`/);
  refused({ ...kept, parts: undefined }, /array of parts/);

  assert.deepEqual(await picture(engine), before);
  engine.syncProject(kept);
  assert.deepEqual(await picture(engine), before);

  engine.loadProject(JSON.stringify(shown));
  refused(kept, /is not known/);
  assert.deepEqual(await picture(engine), before);
});
