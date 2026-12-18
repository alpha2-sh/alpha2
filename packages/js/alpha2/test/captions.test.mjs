import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { applyEdit } from "../dist/apply-edit.js";
import {
  captionTrack,
  parseCaptions,
  splitCue,
  trimCue,
} from "../dist/captions.js";
import {
  MAX_CLIPS_PER_TRACK,
  MAX_TRACKS,
  validateProject,
} from "../dist/project.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const packaged = existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"));
// Skipped before `npm run build`; ALPHA2_REQUIRE=wasm makes that a failure.
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

async function binding() {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const timestamp = (ms) => {
  const pad = (value, width) => String(value).padStart(width, "0");
  return `${pad(Math.floor(ms / 3_600_000), 2)}:${pad(Math.floor(ms / 60_000) % 60, 2)}:${pad(Math.floor(ms / 1000) % 60, 2)},${pad(ms % 1000, 3)}`;
};
const srt = (count, spacing) =>
  Array.from(
    { length: count },
    (_, i) =>
      `${i + 1}\n${timestamp(i * spacing)} --> ${timestamp(i * spacing + 2000)}\nCue ${i + 1}\n`,
  ).join("\n");

const project = (tracks) => ({
  schema_version: 1,
  id: "captions",
  name: "Captions",
  settings: {
    width: 1920,
    height: 1080,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48000,
  },
  sources: [],
  timeline: { tracks },
});

test(
  "a long subtitle file splits into caption tracks the engine accepts",
  { skip },
  async () => {
    const wasm = await binding();
    const imported = parseCaptions(wasm, srt(4500, 2400), "srt");
    assert.deepEqual(
      imported.rows.map((row) => row.length),
      [MAX_CLIPS_PER_TRACK, 4500 - MAX_CLIPS_PER_TRACK],
    );
    const document = project(
      imported.rows.map((cues, i) =>
        captionTrack(`captions-${i}`, "Talk", cues),
      ),
    );
    assert.deepEqual(validateProject(document), []);
    assert.deepEqual(
      JSON.parse(wasm.lintProject(JSON.stringify(document))),
      [],
    );
  },
);

test(
  "cues that need more caption tracks than a project holds are refused, saying so",
  { skip },
  async () => {
    const wasm = await binding();
    const overlapping = srt(MAX_TRACKS + 1, 0);
    assert.throws(
      () => parseCaptions(wasm, overlapping, "srt"),
      new RegExp(
        `the captions need ${MAX_TRACKS + 1} caption tracks; a project holds at most ${MAX_TRACKS} tracks`,
      ),
    );
  },
);

const spokenCue = {
  timeline_range: { start: 0, end: 240000 },
  text: [
    { text: "Hello ", time: { start: 0, end: 120000 } },
    { text: "world", time: { start: 120000, end: 240000 } },
  ],
};
const runsOf = (cue) =>
  cue.text.map((run) => ({ text: run.text, time: run.time ?? null }));

test(
  "trimCue keeps the text of runs said outside the range, untimed, as the engine's cut does",
  { skip },
  async () => {
    const wasm = await binding();
    const document = project([
      {
        id: "v1",
        name: "V1",
        kind: "video",
        clips: [
          {
            id: "A",
            source_id: "s",
            timeline_range: { start: 0, end: 240000 },
            source_range: { start: 0, end: 240000 },
            time_map: { type: "forward" },
          },
        ],
      },
      captionTrack("c1", "Talk", [spokenCue]),
    ]);
    document.sources = [{ id: "s", kind: "video", locator: "test://s" }];
    const edited = applyEdit(wasm, document, {
      op: "remove_ranges",
      ranges: {
        list: [{ start: 120000, end: 240000 }],
        anchor: { type: "timeline" },
      },
      target: { clips: ["A"] },
      ripple: "timeline",
    }).project;
    const [engineCue] = edited.timeline.tracks[1].captions.cues;
    assert.deepEqual(engineCue.timeline_range, { start: 0, end: 120000 });
    assert.deepEqual(runsOf(engineCue), [
      { text: "Hello ", time: { start: 0, end: 120000 } },
      { text: "world", time: null },
    ]);
    assert.deepEqual(runsOf(trimCue(spokenCue, 0, 120000)), runsOf(engineCue));
    const pause = {
      timeline_range: { start: 0, end: 240000 },
      text: [{ text: "Hello", time: { start: 0, end: 60000 } }],
    };
    assert.deepEqual(runsOf(trimCue(pause, 120000, 240000)), [
      { text: "Hello", time: null },
    ]);
  },
);

test("splitCue gives each half the runs said within it", () => {
  const [first, second] = splitCue(
    {
      ...spokenCue,
      text: [...spokenCue.text, { text: "!" }],
    },
    120000,
  );
  assert.deepEqual(runsOf(first), [
    { text: "Hello ", time: { start: 0, end: 120000 } },
    { text: "!", time: null },
  ]);
  assert.deepEqual(runsOf(second), [
    { text: "world", time: { start: 0, end: 120000 } },
    { text: "!", time: null },
  ]);
});

test("splitCue refuses a cut that leaves a half with no run", () => {
  const said = {
    timeline_range: { start: 0, end: 240000 },
    text: [{ text: "Hello", time: { start: 0, end: 60000 } }],
  };
  assert.throws(() => splitCue(said, 120000), RangeError);
  const [first, second] = splitCue(
    { ...said, text: [...said.text, { text: "!" }] },
    120000,
  );
  assert.deepEqual(runsOf(first), [
    { text: "Hello", time: { start: 0, end: 60000 } },
    { text: "!", time: null },
  ]);
  assert.deepEqual(runsOf(second), [{ text: "!", time: null }]);
});
