import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");

async function packagedEngineOrNull() {
  if (!existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"))) return null;
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const engineTest = (name, body) =>
  test(name, async (t) => {
    const wasm = await packagedEngineOrNull();
    if (wasm === null)
      return t.skip(
        recordSkip({
          suite: suiteOf(import.meta.url),
          test: t.name,
          capability: "wasm",
          reason: "the packaged wasm is not built",
        }),
      );
    return body(wasm.WebEffectRegistry.createCpu(undefined));
  });

const RATE = 48_000;
const SECOND = 120_000;
const FRAMES = 4_096;
const AT = 40 * RATE;
const constant = (value) => ({ mode: "constant", value });
const EFFECTS = {
  compressor: {
    type: "compressor",
    threshold_db: constant(-18),
    ratio: constant(4),
    attack_ms: 10,
    release_ms: 500,
    lookahead_ms: 0,
  },
  echo: {
    type: "delay",
    time_ms: 500,
    feedback: constant(0.5),
    mix: constant(0.3),
  },
};

const project = (effect) =>
  JSON.stringify({
    schema_version: 1,
    id: "history",
    name: "History",
    settings: {
      width: 16,
      height: 16,
      frame_rate: { num: 30, den: 1 },
      sample_rate: RATE,
    },
    sources: [{ id: "music", kind: "audio", locator: "fixture://music" }],
    timeline: {
      tracks: [
        {
          id: "music-track",
          name: "Music",
          kind: "audio",
          clips: [
            {
              id: "music-clip",
              source_id: "music",
              timeline_range: { start: 0, end: 50 * SECOND },
              source_range: { start: 0, end: 50 * SECOND },
            },
          ],
          audio: { effects: [effect] },
        },
      ],
    },
  });

function secondsReadBefore(engine, policy, effect) {
  engine.setAudioContinuity(policy);
  engine.loadProject(project(effect));
  const needs = JSON.parse(engine.audioNeeds(BigInt(AT), FRAMES));
  const starts = needs.map((need) => Number(need.startTicks) / SECOND);
  return AT / RATE - Math.min(...starts);
}

for (const [name, effect] of Object.entries(EFFECTS))
  engineTest(
    `a live preview reads under half of the history of ${name === "echo" ? "an echo" : "a compressor"}`,
    (engine) => {
      const exact = secondsReadBefore(engine, "exact", effect);
      const live = secondsReadBefore(engine, "continue-small-gaps", effect);
      assert.ok(live > 1 && live * 2 < exact, `${live} s of ${exact} s`);
      engine.beginExport(
        BigInt(39 * SECOND),
        BigInt(40 * SECOND),
        30,
        1,
        "h264",
      );
      const exported = JSON.parse(engine.audioNeeds(BigInt(AT), FRAMES));
      const from = Math.min(
        ...exported.map((need) => Number(need.startTicks) / SECOND),
      );
      assert.equal(AT / RATE - from, exact, "an export reads all of it");
      engine.endExport();
      assert.equal(
        secondsReadBefore(engine, "continue-small-gaps", effect),
        live,
      );
    },
  );
