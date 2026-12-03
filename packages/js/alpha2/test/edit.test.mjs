import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import {
  append,
  insert,
  move,
  moveToTrack,
  overwrite,
  retime,
  rippleDelete,
  rippleTrim,
  rollTrim,
  slide,
  slideLimits,
  slip,
  slipLimits,
  split,
  trim,
} from "../dist/edit.js";
import * as edit from "../dist/edit.js";
import { validateProject } from "../dist/project.js";
import { applyEdit } from "../dist/apply-edit.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const corpus = JSON.parse(
  await readFile(
    new URL("../../../../tests/cases/edit-corpus.json", import.meta.url),
    "utf8",
  ),
);

const operations = {
  split: (project, args) => split(project, args.clip, args.at, args.newId),
  trim: (project, args) => trim(project, args.clip, args.edge, args.to),
  rippleTrim: (project, args) =>
    rippleTrim(project, args.clip, args.edge, args.to, {
      syncTracks: args.syncTracks,
    }),
  rippleDelete: (project, args) =>
    rippleDelete(project, args.clip, { syncTracks: args.syncTracks }),
  rollTrim: (project, args) =>
    rollTrim(project, args.left, args.right, args.at),
  insert: (project, args) =>
    insert(project, args.track, args.clip, args.at, {
      splitId: args.splitId,
      syncTracks: args.syncTracks,
    }),
  overwrite: (project, args) =>
    overwrite(project, args.track, args.clip, args.at, {
      splitId: args.splitId,
    }),
  append: (project, args) => append(project, args.track, args.clip),
  move: (project, args) => move(project, args.clip, args.to),
  moveToTrack: (project, args) =>
    moveToTrack(project, args.clip, args.track, args.to),
  slip: (project, args) => slip(project, args.clip, args.delta),
  slide: (project, args) => slide(project, args.clip, args.delta),
  retime: (project, args) =>
    retime(project, args.clip, args.duration, {
      ripple: args.ripple,
      keyframes: args.keyframes,
      reverse: args.reverse,
      syncTracks: args.syncTracks,
    }),
};

test("the edit corpus: each operation's result or refusal", () => {
  assert.ok(corpus.length > 20);
  for (const fixture of corpus) {
    assert.deepEqual(validateProject(fixture.project), [], fixture.name);
    const before = structuredClone(fixture.project);
    const result = operations[fixture.operation](
      fixture.project,
      fixture.arguments,
    );
    assert.deepEqual(
      fixture.project,
      before,
      `${fixture.name} mutated its input`,
    );
    if (fixture.error === undefined) {
      assert.equal(
        result.ok,
        true,
        `${fixture.name}: ${JSON.stringify(result.error)}`,
      );
      assert.deepEqual(result.project, fixture.expected, fixture.name);
      assert.deepEqual(validateProject(result.project), [], fixture.name);
    } else {
      assert.equal(result.ok, false, fixture.name);
      assert.equal(result.error.code, fixture.error, fixture.name);
    }
  }
});

test("an invalid result names what it breaks", () => {
  const fixture = corpus.find(
    (entry) => entry.name === "move-onto-a-neighbour",
  );
  const result = move(fixture.project, "C", 200_000);
  assert.equal(result.ok, false);
  assert.match(result.error.problems.join(), /overlap/);
});

test("edits in deferValidation leave the check of their result to the caller", () => {
  const fixture = corpus.find(
    (entry) => entry.name === "move-onto-a-neighbour",
  );
  const deferred = edit.deferValidation(() => ({
    onto: move(fixture.project, "C", 200_000),
    fraction: move(fixture.project, "C", 0.5),
  }));
  assert.equal(deferred.onto.ok, true);
  assert.match(validateProject(deferred.onto.project).join(), /overlap/);
  assert.equal(deferred.fraction.ok, false);
  assert.equal(deferred.fraction.error.code, "invalid_time");
  assert.equal(move(fixture.project, "C", 200_000).ok, false);
  assert.throws(() =>
    edit.deferValidation(() => {
      throw new Error("stop");
    }),
  );
  assert.equal(move(fixture.project, "C", 200_000).ok, false);
});

test("slip and slide limits are the deltas the edits take", () => {
  for (const [name, limits, edit, clip] of [
    ["slip-past-the-recorded-source-end", slipLimits, slip, "B"],
    ["slip-a-curve-clip-moves-its-key-values", slipLimits, slip, "A"],
    ["slide-past-a-neighbour-s-recorded-source-end", slideLimits, slide, "B"],
    [
      "slide-later-extends-the-clip-before-and-trims-the-clip-after",
      slideLimits,
      slide,
      "B",
    ],
  ]) {
    const { project } = corpus.find((entry) => entry.name === name);
    const range = limits(project, clip);
    assert.equal(range.ok, true, name);
    for (const delta of [range.min, range.max])
      assert.equal(edit(project, clip, delta).ok, true, `${name} ${delta}`);
    for (const delta of [range.min - 1, range.max + 1])
      assert.equal(edit(project, clip, delta).ok, false, `${name} ${delta}`);
  }
});

const curveOf = (project, id) =>
  project.timeline.tracks
    .flatMap((track) => track.clips)
    .find((clip) => clip.id === id).time_map;

test("a retimed curve plays the same source in the new length", () => {
  const { project } = corpus.find(
    (entry) => entry.name === "slip-a-curve-clip-moves-its-key-values",
  );
  const before = curveOf(project, "A").keyframes;
  for (const [duration, scale] of [
    [240_000, 2],
    [60_000, 0.5],
    [120_000, 1],
  ]) {
    const result = retime(
      { ...project, timeline: { tracks: [project.timeline.tracks[0]] } },
      "A",
      duration,
      { ripple: true },
    );
    assert.equal(result.ok, true, JSON.stringify(result.error));
    assert.deepEqual(
      curveOf(result.project, "A").keyframes,
      before.map((key) => ({ ...key, time: key.time * scale })),
      `${duration}`,
    );
  }
  const late = corpus.find(
    (entry) => entry.name === "retime-a-repeating-curve-scales-its-period",
  );
  const stretched = curveOf(late.expected, "C");
  assert.deepEqual(
    stretched.keyframes.map((key) => key.time),
    [300_000, 318_750, 337_500],
  );
  assert.equal(stretched.after, "repeat");
  const uneven = retime(late.project, "C", 59_999);
  assert.deepEqual(
    curveOf(uneven.project, "C").keyframes.map((key) => key.time),
    [300_000, 307_499, 314_999],
    "key times are rounded down from the clip's start",
  );
});

test("a split repeating curve keeps its period", () => {
  const { project, expected } = corpus.find(
    (entry) => entry.name === "split-a-repeating-curve-keeps-its-period",
  );
  assert.deepEqual(curveOf(expected, "A"), curveOf(project, "A"));
  assert.deepEqual(curveOf(expected, "A2"), curveOf(project, "A"));
});

test("a split curve keeps the keyframes that decide each half, at least two", () => {
  const { project } = corpus.find(
    (entry) => entry.name === "slip-a-curve-clip-moves-its-key-values",
  );
  const times = (result, id) =>
    curveOf(result.project, id).keyframes.map((key) => key.time);
  const early = split(project, "A", 20_000, "A2");
  assert.deepEqual(times(early, "A"), [0, 40_000]);
  assert.deepEqual(times(early, "A2"), [0, 40_000, 120_000]);
  const onKey = split(project, "A", 40_000, "A2");
  assert.deepEqual(times(onKey, "A"), [0, 40_000]);
  assert.deepEqual(times(onKey, "A2"), [40_000, 120_000]);
  const held = structuredClone(project);
  held.timeline.tracks[0].clips[0].time_map.keyframes[2].time = 60_000;
  const past = split(held, "A", 90_000, "A2");
  assert.deepEqual(times(past, "A"), [0, 40_000, 60_000]);
  assert.deepEqual(times(past, "A2"), [40_000, 60_000]);
});

test("clips moved together are checked where they all land", () => {
  const { project } = corpus.find((entry) => entry.name === "move-a-clip");
  for (const order of [
    ["A", "B"],
    ["B", "A"],
  ]) {
    const starts = { A: 60_000, B: 180_000 };
    const result = edit.moveClips(
      project,
      order.map((clip) => ({ clip, to: starts[clip] })),
    );
    assert.equal(result.ok, true, JSON.stringify(result.error));
    const clips = result.project.timeline.tracks[0].clips;
    assert.deepEqual(
      clips.map((c) => c.timeline_range.start),
      [60_000, 180_000, 300_000],
      `${order}`,
    );
  }
  assert.equal(move(project, "A", 60_000).ok, false, "A alone lands on B");
  const twice = edit.moveClips(project, [
    { clip: "C", to: 400_000 },
    { clip: "C", to: 500_000 },
  ]);
  assert.equal(twice.ok, false);
  assert.equal(twice.error.code, "duplicate_id");
  const overlap = edit.moveClips(project, [{ clip: "C", to: 200_000 }]);
  assert.equal(overlap.ok, false);
  assert.equal(overlap.error.code, "invalid_result");
  const across = edit.moveClips(project, [{ clip: "A", track: "t2" }]);
  assert.equal(across.ok, false);
  assert.equal(across.error.code, "incompatible_track");
});

test("a split clip's right part draws its own copies of the groups in its composition", () => {
  const { project } = corpus.find((entry) => entry.name === "move-a-clip");
  const blur = { id: "alpha2.effect.gaussian-blur", version: 1 };
  const grouped = {
    ...project,
    compositions: [
      {
        id: "look",
        nodes: [
          { id: "clip", op: { type: "clip" } },
          {
            id: "g",
            op: { type: "group", composition: "soft", inputs: ["clip"] },
          },
          {
            id: "h",
            op: { type: "group", composition: "soft", inputs: ["g"] },
          },
        ],
        output: "h",
      },
      {
        id: "soft",
        inputs: ["In"],
        nodes: [
          { id: "in", op: { type: "group_input", index: 0 } },
          { id: "fx", op: { type: "effect", input: "in", effect: blur } },
        ],
        output: "fx",
      },
    ],
    timeline: {
      tracks: project.timeline.tracks.map((track, i) =>
        i === 0
          ? {
              ...track,
              clips: track.clips.map((clip) =>
                clip.id === "A"
                  ? { ...clip, composition: { id: "look" } }
                  : clip,
              ),
            }
          : track,
      ),
    },
  };
  assert.deepEqual(validateProject(grouped), []);
  const result = split(grouped, "A", 60_000, "A2");
  assert.equal(result.ok, true, JSON.stringify(result.error));
  const compositions = Object.fromEntries(
    result.project.compositions.map((c) => [c.id, c]),
  );
  assert.deepEqual(Object.keys(compositions), [
    "look",
    "soft",
    "look~A2",
    "soft~A2",
  ]);
  assert.deepEqual(
    compositions["look~A2"].nodes
      .filter((n) => n.op.type === "group")
      .map((n) => n.op.composition),
    ["soft~A2", "soft~A2"],
  );
  assert.deepEqual(compositions["soft~A2"].nodes, compositions.soft.nodes);
  const copied = edit.copyComposition(grouped, "look", "B");
  assert.deepEqual(
    [...copied.copies],
    [
      ["look", "look~B"],
      ["soft", "soft~B"],
    ],
  );
});

test("a time that is not a whole number of ticks is refused, never thrown", () => {
  const { project } = corpus.find(
    (entry) => entry.name === "roll-before-the-source-start",
  );
  const clip = {
    id: "N",
    source_id: "v2",
    timeline_range: { start: 0, end: 30_000 },
    source_range: { start: 0, end: 30_000 },
  };
  for (const [name, call] of [
    ["split", () => split(project, "A", 60_000.5, "A2")],
    ["trim", () => trim(project, "A", "end", 90_000.5)],
    ["rippleTrim", () => rippleTrim(project, "A", "end", 90_000.5)],
    ["rollTrim", () => rollTrim(project, "A", "B", 110_000.5)],
    ["slip", () => slip(project, "B", 0.5)],
    ["slide", () => slide(project, "B", -0.5)],
    ["retime", () => retime(project, "B", 60_000.5)],
    [
      "insert",
      () => insert(project, "t1", clip, 4.1 * 120_000, { splitId: "S" }),
    ],
    ["overwrite", () => overwrite(project, "t1", clip, 100_000.5)],
    ["move", () => move(project, "C", 250_000.5)],
    ["moveToTrack", () => moveToTrack(project, "C", "t1", Number.NaN)],
    ["moveClips", () => edit.moveClips(project, [{ clip: "C", to: Infinity }])],
  ]) {
    const result = call();
    assert.equal(result.ok, false, name);
    assert.equal(result.error.code, "invalid_time", name);
  }
  assert.equal(
    split(project, "A", 2 ** 53 + 2, "A2").error.code,
    "invalid_time",
  );
});

test("a ripple delete closes the time its clip alone held, and says which", () => {
  const { project } = corpus.find(
    (entry) =>
      entry.name ===
      "ripple-delete-of-a-dissolve-s-incoming-clip-keeps-the-gap-after-it",
  );
  assert.deepEqual(edit.rippleDeleteSpan(project, "B"), {
    start: 120_000,
    end: 240_000,
  });
  assert.equal(edit.rippleDeleteSpan(project, "nothing"), undefined);
});

test("a cut on the edge of a fade keeps both halves' fades", () => {
  const { project } = corpus.find(
    (entry) => entry.name === "split-divides-range-source-and-fades",
  );
  for (const at of [6_000, 108_000]) {
    const result = split(project, "A", at, "A2");
    assert.equal(result.ok, true, `${at}: ${JSON.stringify(result.error)}`);
  }
  for (const at of [5_999, 108_001])
    assert.equal(split(project, "A", at, "A2").error.code, "in_fade", `${at}`);
});

test("splitting the right part again names the copies from the same root", () => {
  const fixture = corpus.find(
    (entry) =>
      entry.name ===
      "split-gives-the-right-half-its-own-composition-from-the-cut",
  );
  const project = structuredClone(fixture.project);
  const clipId = fixture.arguments.clip;
  for (const track of project.timeline.tracks)
    for (const clip of track.clips ?? []) delete clip.audio;
  let edited = project;
  let current = clipId;
  const { start, end } = edited.timeline.tracks
    .flatMap((t) => t.clips ?? [])
    .find((c) => c.id === current).timeline_range;
  const step = Math.floor((end - start) / 41);
  for (let n = 1; n <= 40; n += 1) {
    const next = `0123456789abcdef-${n}`;
    const result = split(edited, current, start + n * step, next);
    assert.equal(result.ok, true, JSON.stringify(result.error));
    edited = result.project;
    current = next;
  }
  const longest = Math.max(...edited.compositions.map((c) => c.id.length));
  const root = Math.max(...project.compositions.map((c) => c.id.length));
  assert.ok(
    longest <= root + "~0123456789abcdef-40".length,
    `longest composition id ${longest}`,
  );
});

test("slide limits refuse or narrow wherever slide does", () => {
  const named = (name) =>
    structuredClone(corpus.find((entry) => entry.name === name).project);
  const clips = (project) => project.timeline.tracks[0].clips;
  const takes = (project, clip, range) => {
    for (const delta of [range.min, range.max])
      assert.equal(slide(project, clip, delta).ok, true, `${delta}`);
    for (const delta of [range.min - 1, range.max + 1])
      assert.equal(slide(project, clip, delta).ok, false, `${delta}`);
  };

  const inTransition = named("slide-a-clip-in-a-transition");
  const refused = slideLimits(inTransition, "B");
  assert.equal(refused.ok, false);
  assert.equal(refused.error.code, "in_transition");

  const looping = named(
    "slide-later-extends-the-clip-before-and-trims-the-clip-after",
  );
  clips(looping).find((c) => c.id === "D").time_map = {
    type: "loop",
    mode: "ping_pong",
  };
  assert.deepEqual(validateProject(looping), []);
  assert.deepEqual(slideLimits(looping, "B"), { ok: true, min: 0, max: 0 });
  assert.equal(slide(looping, "B", 1).ok, false);
  assert.equal(slide(looping, "B", -1).ok, false);

  const dissolve = named("slide-a-clip-in-a-transition").timeline.tracks[0]
    .transitions[0];
  const before = named(
    "slide-later-extends-the-clip-before-and-trims-the-clip-after",
  );
  const track = before.timeline.tracks[0];
  track.clips = [
    {
      id: "Z",
      source_id: "v2",
      timeline_range: { start: 0, end: 60_000 },
      source_range: { start: 0, end: 60_000 },
    },
    {
      ...track.clips.find((c) => c.id === "A"),
      timeline_range: { start: 50_000, end: 120_000 },
      source_range: { start: 50_000, end: 120_000 },
    },
    ...track.clips.filter((c) => c.id !== "A"),
  ];
  track.transitions = [
    {
      ...dissolve,
      from_clip: "Z",
      to_clip: "A",
      timeline_range: { start: 50_000, end: 60_000 },
    },
  ];
  assert.deepEqual(validateProject(before), []);
  const early = slideLimits(before, "B");
  assert.equal(early.min, -60_000);
  takes(before, "B", early);

  const after = named(
    "slide-later-extends-the-clip-before-and-trims-the-clip-after",
  );
  const later = after.timeline.tracks[0];
  later.clips = later.clips.map((c) =>
    c.id === "C"
      ? {
          ...c,
          timeline_range: { start: 290_000, end: 360_000 },
          source_range: { start: 110_000, end: 180_000 },
        }
      : c,
  );
  later.transitions = [
    {
      ...dissolve,
      from_clip: "D",
      to_clip: "C",
      timeline_range: { start: 290_000, end: 300_000 },
    },
  ];
  assert.deepEqual(validateProject(after), []);
  const late = slideLimits(after, "B");
  assert.equal(late.max, 50_000);
  takes(after, "B", late);
});

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
// Skipped before `npm run build`; ALPHA2_REQUIRE=wasm makes that a failure.
const noWasm =
  !existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")) &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

test(
  "each case's engine request has the effect of the TypeScript operation",
  {
    skip: noWasm,
  },
  async () => {
    const wasm = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const plain = (value) => JSON.parse(JSON.stringify(value));
    const canonical = (project) =>
      applyEdit(wasm, plain(project), { op: "bake", targets: [] }).project;
    let checked = 0;
    for (const fixture of corpus.filter((entry) => entry.engine)) {
      const { name, engine } = fixture;
      if (engine.refusal) {
        assert.throws(
          () => applyEdit(wasm, plain(fixture.project), engine.request),
          (error) => error.details?.refusal === engine.refusal,
          name,
        );
        checked += 1;
        continue;
      }
      const applied = applyEdit(wasm, plain(fixture.project), engine.request);
      assert.deepEqual(
        (applied.report.skipped ?? []).map((skip) => skip.reason),
        engine.skipped ?? [],
        name,
      );
      if (fixture.expected) {
        const mine = canonical(fixture.expected);
        const engineProject = applied.project;
        // The mirrored parts are byte-equal; clips compare under the id they were cut from.
        assert.deepEqual(engineProject.data, mine.data, `${name} data`);
        assert.deepEqual(engineProject.audio, mine.audio, `${name} master bus`);
        const renamed = new Map(
          applied.report.created.map((created) => [created.id, created.from]),
        );
        if (fixture.arguments.newId)
          renamed.set(fixture.arguments.newId, fixture.arguments.clip);
        const clips = (project) =>
          project.timeline.tracks.map((track) => ({
            id: track.id,
            audio: track.audio,
            clips: track.clips.map((clip) => ({
              id: renamed.get(clip.id) ?? clip.id,
              timeline_range: clip.timeline_range,
              source_range: clip.source_range,
              time_map: clip.time_map,
            })),
          }));
        assert.deepEqual(clips(engineProject), clips(mine), `${name} tracks`);
      }
      checked += 1;
    }
    assert.ok(checked >= 5, `${checked}`);
  },
);
