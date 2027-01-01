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
import { clipSourceTimes } from "../dist/curves.js";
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

test("clips and transitions pasted together are renamed together", () => {
  const range = { start: 0, end: 10 };
  const through = (clip) => ({
    mode: "data",
    data: "d",
    channel: "c",
    via: { clip },
  });
  const ids = new Map([
    ["a", "a2"],
    ["b", "b2"],
  ]);
  const clip = {
    id: "a",
    source_id: "s",
    timeline_range: range,
    source_range: range,
    matte: { source: "b", mode: "luma" },
    visual: { opacity: through("b"), position: through("other") },
  };
  const renamed = edit.withClipIds(clip, ids);
  assert.equal(renamed.id, "a2");
  assert.deepEqual(renamed.matte, { source: "b2", mode: "luma" });
  assert.deepEqual(renamed.visual, {
    opacity: through("b2"),
    position: through("other"),
  });
  const transition = {
    from_clip: "a",
    to_clip: "c",
    timeline_range: range,
    effect: { id: "x", version: 1, params: { p: through("b") } },
  };
  assert.deepEqual(edit.withTransitionClipIds(transition, ids), {
    ...transition,
    from_clip: "a2",
    effect: { ...transition.effect, params: { p: through("b2") } },
  });
});

const solid = {
  type: "solid",
  color: { red: 1, green: 0, blue: 0, alpha: 1 },
};
const rectangle = (width = { mode: "constant", value: { x: 0.5, y: 0.5 } }) => [
  {
    type: "rectangle",
    center: { mode: "constant", value: { x: 0.5, y: 0.5 } },
    size: width,
  },
  { type: "fill", paint: { mode: "constant", value: solid } },
];
const generated = (generator, extra) => ({
  source: { kind: "generated", generator },
  ...extra,
});
const title = (text, extra = {}) =>
  generated({ type: "text", text, style: { font_size: 0.1, ...extra } });

const stills = {
  "an image": { source: { kind: "image", locator: "s.png" } },
  "an adjustment": { source: { kind: "adjustment" } },
  "a fill": generated({ type: "fill", paint: solid }),
  "a plain text": title("Hello"),
  "plain shapes": generated({ type: "shapes", items: rectangle() }),
  "a plain layout": generated({
    type: "layout",
    root: { children: [{ width: { mode: "constant", value: 0.5 } }] },
  }),
};
const moving = {
  "a video": { source: { kind: "video", locator: "s.mp4" } },
  "keyframed shapes": generated({
    type: "shapes",
    items: rectangle({
      mode: "keyframes",
      keyframes: [
        {
          time: 0,
          value: { x: 0.1, y: 0.1 },
          interpolation: { type: "linear" },
        },
        {
          time: 500,
          value: { x: 0.5, y: 0.5 },
          interpolation: { type: "linear" },
        },
      ],
    }),
  }),
  "a text with animators": title("Hello", {
    animators: [
      {
        selector: { type: "class", class: "k" },
        properties: { opacity: { mode: "constant", value: 0.5 } },
      },
    ],
  }),
  "a text with timed runs": title([
    { text: "Hello", time: { start: 0, end: 500 } },
  ]),
  "a runtime generator": generated({
    type: "effect",
    effect: { id: "example.generator", version: 1 },
  }),
  "a composition source": {
    source: { kind: "composition", composition: "scene" },
  },
  "an image a data set is anchored to": {
    ...stills["an image"],
    data: [
      {
        id: "words",
        kind: "words",
        anchor: { type: "source", source_id: "s" },
        words: [{ start: 0, end: 100, text: "Hi" }],
      },
    ],
  },
};

function besideAGap({ source, data }) {
  const at = (id, source_id, start, end) => ({
    id,
    source_id,
    timeline_range: { start, end },
    source_range: { start: 0, end: end - start },
  });
  return {
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      width: 64,
      height: 64,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      { id: "v", kind: "video", locator: "v.mp4" },
      { id: "s", ...source },
    ],
    ...(source.composition
      ? {
          compositions: [
            {
              id: "scene",
              output: "fill",
              nodes: [
                {
                  id: "fill",
                  op: {
                    type: "generator",
                    generator: { type: "fill", paint: solid },
                  },
                },
              ],
            },
          ],
        }
      : {}),
    ...(data ? { data } : {}),
    timeline: {
      tracks: [
        {
          id: "main",
          name: "Main",
          kind: "video",
          clips: [
            at("first", "v", 1000, 2000),
            at("middle", "v", 2000, 3000),
            at("still", "s", 3000, 4000),
          ],
        },
      ],
    },
  };
}

test("the head of a source that shows one picture can be lengthened", () => {
  for (const [name, given] of Object.entries(stills)) {
    const project = besideAGap(given);
    assert.deepEqual(validateProject(project), [], name);
    const alone = {
      ...project,
      timeline: {
        tracks: [
          {
            ...project.timeline.tracks[0],
            clips: project.timeline.tracks[0].clips.slice(2),
          },
        ],
      },
    };
    const ranges = (result, id) => {
      assert.ok(result.ok, `${name}: ${result.error?.message}`);
      assert.deepEqual(validateProject(result.project), [], name);
      const { timeline_range, source_range } =
        result.project.timeline.tracks[0].clips.find((c) => c.id === id);
      return [timeline_range, source_range];
    };
    assert.deepEqual(ranges(trim(alone, "still", "start", 400), "still"), [
      { start: 400, end: 4000 },
      { start: 0, end: 3600 },
    ]);
    assert.deepEqual(
      ranges(rollTrim(project, "middle", "still", 2500), "still"),
      [
        { start: 2500, end: 4000 },
        { start: 0, end: 1500 },
      ],
    );
    assert.deepEqual(ranges(slide(project, "middle", -300), "still"), [
      { start: 2700, end: 4000 },
      { start: 0, end: 1300 },
    ]);
    const limits = slideLimits(project, "middle");
    assert.equal(limits.min, -999, name);
    const back = trim(
      trim(alone, "still", "start", 3400).project,
      "still",
      "start",
      3200,
    );
    assert.deepEqual(ranges(back, "still"), [
      { start: 3200, end: 4000 },
      { start: 200, end: 1000 },
    ]);
  }
});

test("the head of a source with its own time stays inside the source", () => {
  for (const [name, given] of Object.entries(moving)) {
    const project = besideAGap(given);
    assert.deepEqual(validateProject(project), [], name);
    for (const result of [
      trim(project, "still", "start", 2500),
      rollTrim(project, "middle", "still", 2500),
      slide(project, "middle", -300),
    ])
      assert.equal(result.error?.code, "outside_source", name);
    assert.equal(slideLimits(project, "middle").min + 0, 0, name);
  }
});

test("edits stop at the first picture of a file that starts late", () => {
  const placed = (start, end) => {
    const project = besideAGap(stills["an image"]);
    const source = project.sources.find(({ id }) => id === "v");
    source.fingerprint = { start_ticks: 500, duration_ticks: 5000 };
    const middle = project.timeline.tracks[0].clips.find(
      ({ id }) => id === "middle",
    );
    middle.source_range = { start, end };
    assert.deepEqual(validateProject(project), []);
    return project;
  };
  const code = (result) => result.error?.code;

  const inside = placed(700, 1700);
  assert.deepEqual(slipLimits(inside, "middle"), {
    ok: true,
    min: -200,
    max: 3300,
  });
  assert.equal(code(slip(inside, "middle", -200)), undefined);
  assert.equal(code(slip(inside, "middle", -201)), "outside_source");

  const before = placed(0, 1000);
  assert.deepEqual(slipLimits(before, "middle"), {
    ok: true,
    min: 0,
    max: 4000,
  });
  assert.equal(code(slip(before, "middle", 100)), undefined);
  assert.equal(code(slip(placed(300, 1300), "middle", -1)), "outside_source");

  const alone = (project) => ({
    ...project,
    timeline: {
      tracks: [
        {
          ...project.timeline.tracks[0],
          clips: project.timeline.tracks[0].clips.filter(
            ({ id }) => id === "middle",
          ),
        },
      ],
    },
  });
  const head = (project, to) => trim(alone(project), "middle", "start", to);
  assert.equal(code(head(inside, 1800)), undefined);
  assert.equal(code(head(inside, 1799)), "outside_source");
  assert.equal(code(head(placed(300, 1300), 2100)), undefined);
  assert.equal(code(head(placed(300, 1300), 1999)), "outside_source");
  assert.equal(slideLimits(inside, "first").min, -200);
});

test("removing a matte is left to the caller of deferValidation", () => {
  const range = { start: 0, end: 1000 };
  const clip = (id, extra = {}) => ({
    id,
    source_id: "v",
    timeline_range: range,
    source_range: range,
    ...extra,
  });
  const track = (id, clips) => ({ id, name: id, kind: "video", clips });
  const project = {
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      width: 64,
      height: 64,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "v", kind: "video", locator: "v.mp4" }],
    timeline: {
      tracks: [
        track("mattes", [clip("m")]),
        track("main", [clip("c", { matte: { source: "m", mode: "luma" } })]),
      ],
    },
  };
  assert.deepEqual(validateProject(project), []);
  const removals = () => [
    edit.rippleDelete(project, "m"),
    edit.overwrite(project, "mattes", clip("n"), 0),
  ];
  assert.deepEqual(
    removals().map((result) => result.error?.code),
    ["matte_source", "matte_source"],
  );
  for (const result of edit.deferValidation(removals)) {
    assert.equal(result.ok, true);
    assert.match(validateProject(result.project).join(), /invalid matte/);
  }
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

test("a copied composition's id fits the limit whatever ids it is made of", () => {
  const { project } = corpus.find(
    (entry) => entry.name === "split-numbers-a-taken-composition-copy",
  );
  const root = "\u20ac".repeat(85) + "r";
  const clip = "\u{1f600}".repeat(64);
  const composition = { id: root, nodes: [{ id: "n", op: { type: "clip" } }] };
  let copied = { ...project, compositions: [composition] };
  const ids = new Set([root]);
  for (let n = 1; n <= 11; n += 1) {
    const result = edit.copyComposition(copied, root, clip);
    copied = result.project;
    ids.add(result.id);
    assert.ok(Buffer.byteLength(result.id) <= 256, result.id);
    assert.ok(result.id.isWellFormed(), result.id);
  }
  assert.equal(ids.size, 12);
  assert.equal(
    edit.copyComposition(copied, root, "c").id,
    `${"\u20ac".repeat(84)}~c`,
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

test(
  "a split of a clip another clip reads through is refused, as the engine skips it",
  { skip: noWasm },
  async () => {
    const wasm = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const { project } = corpus.find(
      (entry) =>
        entry.name ===
        "split-a-matte-source-is-refused-and-skipped-by-the-engine",
    );
    const applied = applyEdit(wasm, JSON.parse(JSON.stringify(project)), {
      op: "split_at",
      times: { list: [520_000], anchor: { type: "timeline" } },
      target: { clips: ["C"] },
    });
    assert.deepEqual(
      (applied.report.skipped ?? []).map((skip) => skip.reason),
      ["read_through"],
    );
    const result = split(project, "C", 520_000, "C2");
    assert.equal(
      result.ok,
      false,
      JSON.stringify(result.project?.timeline.tracks[4]),
    );
    assert.equal(result.error.code, "read_through");
  },
);

test(
  "a reader through one part of a split clip reads through that part, as the engine retargets it",
  { skip: noWasm },
  async () => {
    const wasm = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const { project } = corpus.find(
      (entry) =>
        entry.name ===
        "split-a-matte-source-is-refused-and-skipped-by-the-engine",
    );
    const readerVia = (result) =>
      result.timeline.tracks
        .flatMap((track) => track.clips)
        .find((clip) => clip.id === "F").visual.position.via.clip;
    for (const { range, at, part } of [
      { range: [440_000, 680_000], at: 420_000, part: "right" },
      { range: [360_000, 560_000], at: 600_000, part: "left" },
    ]) {
      const moved = structuredClone(project);
      const reader = moved.timeline.tracks
        .flatMap((track) => track.clips)
        .find((clip) => clip.id === "F");
      reader.timeline_range = { start: range[0], end: range[1] };
      reader.source_range = { start: range[0], end: range[1] };
      assert.deepEqual(validateProject(moved), [], part);
      const mine = split(moved, "C", at, "C2");
      assert.equal(mine.ok, true, JSON.stringify(mine.error));
      const engine = applyEdit(wasm, JSON.parse(JSON.stringify(moved)), {
        op: "split_at",
        times: { list: [at], anchor: { type: "timeline" } },
        target: { clips: ["C"] },
      });
      assert.deepEqual(engine.report.skipped ?? [], [], part);
      const created = engine.report.created.find(
        (entry) => entry.from === "C",
      ).id;
      const engineVia = readerVia(engine.project);
      assert.equal(readerVia(mine.project), part === "right" ? "C2" : "C");
      assert.equal(engineVia, part === "right" ? created : "C");
    }
  },
);

test(
  "split cuts a reversed clip's source at the engine's tick at a fractional speed",
  { skip: noWasm },
  async () => {
    const wasm = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const project = {
      schema_version: 1,
      id: "edit",
      name: "Edit",
      settings: {
        width: 64,
        height: 36,
        frame_rate: { num: 30, den: 1 },
        sample_rate: 48000,
      },
      sources: [{ id: "v1", kind: "video", locator: "a.mp4" }],
      timeline: {
        tracks: [
          {
            id: "t1",
            name: "Video",
            kind: "video",
            clips: [
              {
                id: "A",
                source_id: "v1",
                timeline_range: { start: 0, end: 120_000 },
                source_range: { start: 0, end: 100_000 },
                time_map: { type: "reverse" },
              },
            ],
          },
        ],
      },
    };
    const sources = (result) =>
      result.timeline.tracks[0].clips.map((clip) => clip.source_range);
    const mine = split(project, "A", 40_000, "A2");
    assert.equal(mine.ok, true, JSON.stringify(mine.error));
    const engine = applyEdit(wasm, JSON.parse(JSON.stringify(project)), {
      op: "split_at",
      times: { list: [40_000], anchor: { type: "timeline" } },
      target: { clips: ["A"] },
    });
    assert.deepEqual(sources(mine.project), sources(engine.project));
  },
);

test(
  "a split and a trim cut a slowed source where the engine cuts it",
  { skip: noWasm },
  async () => {
    const wasm = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const LENGTH = 120_000;
    const HALF = LENGTH / 2;
    const FRAME = 2_002;
    const shown = ({ num, den }, type, start, end) => {
      const at = (elapsed) => (elapsed * num) / den;
      const clip = {
        ...span("A", "v", start, end),
        source_range:
          type === "forward"
            ? { start: at(start), end: at(end) }
            : { start: at(LENGTH - end), end: at(LENGTH - start) },
        time_map: { type },
        composition: { id: "look", scale: { num, den } },
      };
      const project = tracksProject([
        { id: "t", name: "Video", kind: "video", clips: [clip] },
      ]);
      return {
        ...project,
        settings: {
          ...project.settings,
          frame_rate: { num: 60_000, den: 1_001 },
        },
        compositions: [
          {
            id: "look",
            output: "clip",
            nodes: [{ id: "clip", op: { type: "clip" } }],
          },
        ],
      };
    };
    const cuts = (result) =>
      result.timeline.tracks[0].clips.map((clip) => ({
        timeline: clip.timeline_range,
        source: clip.source_range,
        offset: clip.composition.offset ?? 0,
      }));
    const taken = (result) => {
      assert.equal(result.ok, true, JSON.stringify(result.error));
      return cuts(result.project);
    };
    for (const speed of [
      { num: 1, den: 3 },
      { num: 2, den: 3 },
      { num: 3, den: 4 },
    ]) {
      for (const type of ["forward", "reverse"]) {
        const whole = shown(speed, type, 0, LENGTH);
        assert.deepEqual(validateProject(whole), []);
        for (const at of [1, 2, 5, 20, 35, 55, 59].map((n) => n * FRAME)) {
          const name = `${speed.num}/${speed.den} ${type} at ${at}`;
          const engine = cuts(
            applyEdit(wasm, structuredClone(whole), {
              op: "split_at",
              times: { list: [at], anchor: { type: "timeline" } },
              target: { clips: ["A"] },
            }).project,
          );
          assert.equal(engine.length, 2, name);
          assert.deepEqual(taken(split(whole, "A", at, "B")), engine, name);
          assert.deepEqual(
            taken(trim(whole, "A", "start", at)),
            [engine[1]],
            `${name}: start`,
          );
          assert.deepEqual(
            taken(trim(whole, "A", "end", at)),
            [engine[0]],
            `${name}: end`,
          );
          if (at > HALF) {
            const first = shown(speed, type, 0, HALF);
            assert.deepEqual(
              taken(trim(first, "A", "end", at)),
              [engine[0]],
              `${name}: a longer end`,
            );
          } else {
            const second = shown(speed, type, HALF, LENGTH);
            assert.deepEqual(
              taken(trim(second, "A", "start", at)).map((cut) => cut.source),
              [engine[1].source],
              `${name}: an earlier start`,
            );
          }
        }
      }
    }
  },
);

const tracksProject = (tracks) => ({
  schema_version: 1,
  id: "edit",
  name: "Edit",
  settings: {
    width: 64,
    height: 36,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48000,
  },
  sources: [
    { id: "v", kind: "video", locator: "a.mp4" },
    { id: "au", kind: "audio", locator: "b.m4a" },
  ],
  timeline: { tracks },
});
const span = (id, source, start, end, sourceStart = start) => ({
  id,
  source_id: source,
  timeline_range: { start, end },
  source_range: { start: sourceStart, end: sourceStart + end - start },
  time_map: { type: "forward" },
});
const rangeOf = (project, id) =>
  project.timeline.tracks
    .flatMap((track) => track.clips ?? [])
    .find((clip) => clip.id === id).timeline_range;

test("a ripple trim of a start edge moves the rest of its own track from where time closes", () => {
  const sound = tracksProject([
    {
      id: "a1",
      name: "Sound",
      kind: "audio",
      clips: [span("A", "au", 0, 240_000), span("B", "au", 120_000, 360_000)],
    },
    {
      id: "v1",
      name: "Picture",
      kind: "video",
      clips: [span("V", "v", 120_000, 360_000)],
    },
  ]);
  assert.deepEqual(validateProject(sound), []);
  const audio = rippleTrim(sound, "A", "start", 60_000, {
    syncTracks: ["v1"],
  });
  assert.equal(audio.ok, true, JSON.stringify(audio.error));
  assert.deepEqual(rangeOf(audio.project, "A"), { start: 0, end: 180_000 });
  assert.deepEqual(rangeOf(audio.project, "V"), {
    start: 60_000,
    end: 300_000,
  });
  assert.deepEqual(rangeOf(audio.project, "B"), {
    start: 60_000,
    end: 300_000,
  });

  const picture = tracksProject([
    {
      id: "v1",
      name: "Picture",
      kind: "video",
      clips: [
        span("A", "v", 100_000, 300_000),
        span("B", "v", 270_000, 600_000, 300_000),
      ],
      transitions: [
        {
          from_clip: "A",
          to_clip: "B",
          timeline_range: { start: 270_000, end: 300_000 },
          easing: { type: "linear" },
          effect: { id: "cross_dissolve", version: 1, params: {} },
        },
      ],
    },
  ]);
  assert.deepEqual(validateProject(picture), []);
  const video = rippleTrim(picture, "A", "start", 160_000);
  assert.equal(video.ok, true, JSON.stringify(video.error));
  assert.deepEqual(rangeOf(video.project, "B"), {
    start: 210_000,
    end: 540_000,
  });
  assert.deepEqual(
    video.project.timeline.tracks[0].transitions[0].timeline_range,
    {
      start: 210_000,
      end: 240_000,
    },
  );
});

test("a start trim refuses own-track content in the time it closes or across the start it opens", () => {
  const project = (clips) =>
    tracksProject([{ id: "v1", name: "Picture", kind: "video", clips }]);
  const inside = project([
    span("A", "v", 0, 240_000),
    span("B", "v", 60_000, 300_000),
  ]);
  const shrink = rippleTrim(inside, "A", "start", 120_000);
  assert.equal(shrink.ok, false);
  assert.equal(shrink.error.code, "sync_conflict");

  const widen = project([
    span("E", "v", 0, 60_000),
    span("A", "v", 120_000, 240_000, 240_000),
    span("L", "v", 240_000, 300_000),
  ]);
  for (const to of [60_000, -60_000]) {
    const result = rippleTrim(widen, "A", "start", to);
    assert.equal(result.ok, true, JSON.stringify(result.error));
    const delta = 120_000 - to;
    assert.deepEqual(rangeOf(result.project, "E"), { start: 0, end: 60_000 });
    assert.deepEqual(rangeOf(result.project, "A"), {
      start: 120_000,
      end: 240_000 + delta,
    });
    assert.deepEqual(rangeOf(result.project, "L"), {
      start: 240_000 + delta,
      end: 300_000 + delta,
    });
  }

  const across = project([
    span("E", "v", 0, 180_000),
    span("A", "v", 120_000, 240_000, 240_000),
  ]);
  const opened = rippleTrim(across, "A", "start", 60_000);
  assert.equal(opened.ok, false);
  assert.equal(opened.error.code, "sync_conflict");
});

test("slide limits reach as far as a slow neighbour's recorded source lets slide go", () => {
  const project = tracksProject([
    {
      id: "v1",
      name: "Picture",
      kind: "video",
      clips: [
        {
          ...span("L", "v", 0, 1_000),
          source_range: { start: 0, end: 500 },
        },
        span("C", "w", 1_000, 2_000),
      ],
    },
  ]);
  project.sources[0].fingerprint = { duration_ticks: 501 };
  project.sources.push({ id: "w", kind: "video", locator: "c.mp4" });
  assert.deepEqual(validateProject(project), []);
  const limits = slideLimits(project, "C");
  assert.equal(limits.ok, true, JSON.stringify(limits.error));
  assert.equal(slide(project, "C", 2).ok, true);
  assert.equal(slide(project, "C", 3).ok, false);
  assert.equal(limits.max, 2);
});

test("slide limits at unit speed and of a slow reversed neighbour", () => {
  const unit = tracksProject([
    {
      id: "v1",
      name: "Picture",
      kind: "video",
      clips: [span("L", "v", 0, 1_000), span("C", "w", 1_000, 2_000)],
    },
  ]);
  unit.sources[0].fingerprint = { duration_ticks: 1_001 };
  unit.sources.push({ id: "w", kind: "video", locator: "c.mp4" });
  assert.deepEqual(validateProject(unit), []);
  assert.equal(slideLimits(unit, "C").max, 1);
  assert.equal(slide(unit, "C", 1).ok, true);
  assert.equal(slide(unit, "C", 2).ok, false);

  const reversed = tracksProject([
    {
      id: "v1",
      name: "Picture",
      kind: "video",
      clips: [
        span("L", "w", 0, 1_000),
        span("C", "w", 1_000, 2_000),
        {
          ...span("R", "v", 2_000, 3_000),
          source_range: { start: 0, end: 500 },
          time_map: { type: "reverse" },
        },
      ],
    },
  ]);
  reversed.sources[0].fingerprint = { duration_ticks: 501 };
  reversed.sources.push({ id: "w", kind: "video", locator: "c.mp4" });
  assert.deepEqual(validateProject(reversed), []);
  const limits = slideLimits(reversed, "C");
  assert.equal(limits.ok, true, JSON.stringify(limits.error));
  assert.equal(slide(reversed, "C", -2).ok, true);
  assert.equal(slide(reversed, "C", -3).ok, false);
  assert.equal(limits.min, -2);
});

test("a split keeps a transition on the part that covers it", async () => {
  const project = tracksProject([
    {
      id: "v1",
      name: "Picture",
      kind: "video",
      clips: [span("A", "v", 0, 600_000), span("B", "v", 200_000, 300_000)],
      transitions: [
        {
          from_clip: "A",
          to_clip: "B",
          timeline_range: { start: 200_000, end: 300_000 },
          easing: { type: "linear" },
          effect: { id: "cross_dissolve", version: 1, params: {} },
        },
      ],
    },
  ]);
  assert.deepEqual(validateProject(project), []);
  const result = split(project, "A", 400_000, "A2");
  assert.equal(result.ok, true, JSON.stringify(result.error));
  assert.equal(result.project.timeline.tracks[0].transitions[0].from_clip, "A");
});

test("a stretched composition scale past the term limit keeps the nearest representable scale", () => {
  const fixture = corpus.find(
    (entry) =>
      entry.name ===
      "retime-stretch-scales-keyframes-fades-and-composition-time",
  );
  const limit = 4_294_967_295;
  for (const [scale, duration, expected] of [
    [{ num: limit, den: 1 }, 60_000, { num: limit, den: 1 }],
    [{ num: 1, den: limit }, 240_000, { num: 1, den: limit }],
  ]) {
    const project = structuredClone(fixture.project);
    const clip = project.timeline.tracks[0].clips.find(
      (candidate) => candidate.id === "B",
    );
    clip.composition.scale = scale;
    assert.deepEqual(validateProject(project), []);
    const result = retime(project, "B", duration, {
      keyframes: "stretch",
      ripple: true,
    });
    assert.equal(result.ok, true, JSON.stringify(result.error));
    const retimed = result.project.timeline.tracks[0].clips.find(
      (candidate) => candidate.id === "B",
    );
    assert.deepEqual(retimed.composition.scale, expected);
  }
});

test("a sync track id that names no track is refused", () => {
  const project = tracksProject([
    {
      id: "v1",
      name: "Picture",
      kind: "video",
      clips: [span("X", "v", 0, 120_000), span("Y", "v", 120_000, 240_000)],
    },
    {
      id: "a1",
      name: "Sound",
      kind: "audio",
      clips: [span("S", "au", 120_000, 240_000)],
    },
  ]);
  assert.deepEqual(validateProject(project), []);
  for (const result of [
    rippleDelete(project, "X", { syncTracks: ["A1"] }),
    rippleTrim(project, "X", "end", 60_000, { syncTracks: ["nope"] }),
  ]) {
    assert.equal(result.ok, false, JSON.stringify(result.timeline));
    assert.equal(result.error.code, "unknown_track");
  }
  const named = rippleTrim(project, "X", "end", 60_000, {
    syncTracks: ["a1"],
  });
  assert.equal(named.ok, true, JSON.stringify(named.error));
  assert.deepEqual(rangeOf(named.project, "S"), {
    start: 60_000,
    end: 180_000,
  });
});

const second = 120000;
const fade = { id: "alpha2.transition.fade", version: 1 };

function faded(incoming = {}, extra = {}) {
  const at = (id, start, end, head = second) => ({
    id,
    source_id: "v",
    timeline_range: { start: start * second, end: end * second },
    source_range: { start: head, end: head + (end - start) * second },
  });
  return {
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      width: 64,
      height: 64,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      { id: "v", kind: "video", locator: "v.mp4" },
      {
        id: "short",
        kind: "video",
        locator: "short.mp4",
        fingerprint: { duration_ticks: 3.5 * second },
      },
      { id: "i", kind: "image", locator: "i.png" },
      { id: "m", kind: "audio", locator: "m.wav" },
    ],
    timeline: {
      tracks: [
        {
          id: "main",
          name: "Main",
          kind: "video",
          clips: [
            at("a", 0, 2),
            { ...at("b", 2, 4), ...incoming },
            at("c", 4, 6),
          ],
        },
        { id: "over", name: "Over", kind: "video", clips: [at("t", 3, 5)] },
        {
          id: "sound",
          name: "Sound",
          kind: "audio",
          clips: [
            { ...at("m1", 0, 2), source_id: "m" },
            { ...at("m2", 2, 4), source_id: "m" },
          ],
        },
      ],
    },
    ...extra,
  };
}
const clipOf = (project, id) =>
  project.timeline.tracks.flatMap((t) => t.clips).find((c) => c.id === id);
const accepted = (result) => {
  assert.ok(result.ok, `${result.error?.code}: ${result.error?.message}`);
  assert.deepEqual(validateProject(result.project), []);
  return result.project;
};

test("a transition takes its overlap from the incoming clip's trimmed head", () => {
  const keyed = {
    audio: {
      gain: {
        mode: "keyframes",
        keyframes: [
          {
            time: 2 * second,
            value: 0,
            interpolation: { type: "linear" },
          },
          {
            time: 4 * second,
            value: 1,
            interpolation: { type: "linear" },
          },
        ],
      },
    },
  };
  const project = faded(keyed);
  assert.deepEqual(validateProject(project), []);
  const added = accepted(
    edit.addTransition(project, "a", "b", second / 2, fade),
  );
  const expected = structuredClone(project);
  Object.assign(expected.timeline.tracks[0].clips[1], {
    timeline_range: { start: 1.5 * second, end: 4 * second },
    source_range: { start: second / 2, end: 3 * second },
  });
  expected.timeline.tracks[0].transitions = [
    {
      from_clip: "a",
      to_clip: "b",
      timeline_range: { start: 1.5 * second, end: 2 * second },
      effect: fade,
      easing: { type: "linear" },
    },
  ];
  assert.deepEqual(added, expected);

  const removed = accepted(edit.removeTransition(added, "a", "b"));
  assert.deepEqual(removed.timeline.tracks[0].transitions, []);
  assert.deepEqual(
    removed.timeline.tracks[0].clips,
    project.timeline.tracks[0].clips,
  );
});

test("the head a transition shows follows the incoming clip's time map", () => {
  const source = (start, end) => ({
    source_range: { start: start * second, end: end * second },
  });
  const curve = {
    type: "curve",
    keyframes: [
      {
        time: 2 * second,
        source_time: second,
        interpolation: { type: "linear" },
      },
      {
        time: 4 * second,
        source_time: 3 * second,
        interpolation: { type: "linear" },
      },
    ],
  };
  const rows = [
    ["speed 1", source(1, 3), [0.5, 3]],
    ["speed 2", source(1, 5), [0, 5]],
    ["reversed", { ...source(1, 3), time_map: { type: "reverse" } }, [1, 3.5]],
    [
      "reversed up to the recorded end",
      { ...source(1, 3), source_id: "short", time_map: { type: "reverse" } },
      [1, 3.5],
    ],
    [
      "reversed past the recorded end",
      {
        ...source(1.25, 3.25),
        source_id: "short",
        time_map: { type: "reverse" },
      },
      "outside_source",
    ],
    [
      "frozen",
      { ...source(1, 3), time_map: { type: "freeze", source_time: second } },
      [1, 3],
    ],
    ["on a curve", { ...source(1, 3), time_map: curve }, [1, 3]],
    [
      "looped",
      { ...source(1, 2), time_map: { type: "loop", mode: "repeat" } },
      "unsupported_time_map",
    ],
    ["too short a head", source(0.25, 2.25), "outside_source"],
    ["a still", { ...source(0, 2), source_id: "i" }, [0, 2.5]],
  ];
  for (const [name, incoming, expected] of rows) {
    const project = faded(incoming);
    assert.deepEqual(validateProject(project), [], name);
    const added = edit.addTransition(project, "a", "b", second / 2, fade);
    if (typeof expected === "string") {
      assert.equal(added.error?.code, expected, name);
      continue;
    }
    const range = (of) => {
      const { start, end } = clipOf(accepted(of), "b").source_range;
      return [start / second, end / second];
    };
    assert.deepEqual(range(added), expected, name);
    const shorter = edit.resizeTransition(added.project, "a", "b", second / 4);
    const again = edit.resizeTransition(shorter.project, "a", "b", second / 2);
    assert.deepEqual(range(again), expected, name);
    assert.deepEqual(
      again.project.timeline.tracks[0].transitions[0].timeline_range,
      { start: 1.5 * second, end: 2 * second },
    );
    const removed = accepted(edit.removeTransition(again.project, "a", "b"));
    if (name !== "a still")
      assert.deepEqual(clipOf(removed, "b"), clipOf(project, "b"), name);
  }
});

test("a transition is refused where it cannot be, and accepted right beside", () => {
  const code = (result) => (result.ok ? "ok" : result.error.code);
  const add = (project, from, to, duration = second / 2) =>
    code(edit.addTransition(project, from, to, duration, fade));
  const plain = faded();
  assert.equal(add(plain, "a", "b"), "ok");
  assert.equal(add(plain, "a", "none"), "unknown_clip");
  assert.equal(add(plain, "a", "a"), "not_adjacent");
  assert.equal(add(plain, "a", "c"), "not_adjacent");
  assert.equal(add(plain, "b", "a"), "not_adjacent");
  assert.equal(add(plain, "a", "t"), "not_adjacent");
  assert.equal(add(plain, "m1", "m2"), "incompatible_track");
  assert.equal(add(plain, "a", "b", 0.5), "invalid_time");
  assert.equal(add(plain, "a", "b", 0), "outside_clip");
  assert.equal(add(plain, "a", "b", -1), "outside_clip");
  assert.equal(add(plain, "a", "b", second), "ok");
  assert.equal(add(plain, "a", "b", second + 1), "outside_source");
  const deep = faded({
    source_range: { start: 2 * second, end: 4 * second },
  });
  assert.equal(add(deep, "a", "b", 2 * second - 1), "ok");
  assert.equal(add(deep, "a", "b", 2 * second), "outside_clip");

  const joined = accepted(
    edit.addTransition(deep, "a", "b", 1.5 * second, fade),
  );
  assert.equal(add(joined, "a", "b"), "not_adjacent");
  assert.equal(add(joined, "b", "c", second), "ok");
  const long = structuredClone(joined);
  clipOf(long, "c").source_range = { start: 3 * second, end: 5 * second };
  assert.equal(add(long, "b", "c", 2 * second), "ok");
  assert.equal(add(long, "b", "c", 2 * second + 1), "in_transition");
  assert.equal(
    code(edit.resizeTransition(joined, "b", "c", second)),
    "unknown_transition",
  );
  assert.equal(
    code(edit.removeTransition(joined, "b", "c")),
    "unknown_transition",
  );
  assert.equal(
    code(edit.resizeTransition(joined, "a", "b", 2 * second)),
    "outside_clip",
  );

  for (const matte of ["a", "b"]) {
    const matted = structuredClone(plain);
    clipOf(matted, "t").matte = { source: matte, mode: "luma" };
    assert.equal(add(matted, "a", "b"), "matte_source");
  }
});

test("a transition keeps the graph's time at every moment of the incoming clip", () => {
  const project = faded(
    { composition: { id: "look", offset: 7, scale: { num: 3, den: 2 } } },
    {
      compositions: [
        {
          id: "look",
          output: "clip",
          nodes: [{ id: "clip", op: { type: "clip" } }],
        },
      ],
    },
  );
  assert.deepEqual(validateProject(project), []);
  const added = accepted(
    edit.addTransition(project, "a", "b", second / 2, fade),
  );
  const { composition, timeline_range } = clipOf(added, "b");
  assert.equal(composition.offset, 7 - 0.75 * second);
  assert.equal(timeline_range.start, 1.5 * second);
});

const spans = (project, id) =>
  project.timeline.tracks
    .find((t) => t.id === id)
    .clips.map((c) => [
      c.id,
      c.timeline_range.start / second,
      c.timeline_range.end / second,
    ]);

test("deleting several clips closes the time of each", () => {
  const project = faded();
  const both = accepted(
    edit.deleteClips(project, ["a", "c"], { ripple: true }),
  );
  assert.deepEqual(spans(both, "main"), [["b", 0, 2]]);
  assert.deepEqual(spans(both, "sound"), spans(project, "sound"));

  const plain = accepted(edit.deleteClips(project, ["c", "a"]));
  assert.deepEqual(spans(plain, "main"), [["b", 2, 4]]);

  const joined = accepted(
    edit.addTransition(project, "a", "b", second / 2, fade),
  );
  const pair = edit.deleteClips(joined, ["b", "a"], { ripple: true });
  assert.deepEqual(spans(accepted(pair), "main"), [["c", 0, 2]]);
  assert.deepEqual(pair.timeline, {
    removed: [{ start: 0, end: 4 * second }],
    everyTrack: false,
  });
  assert.deepEqual(pair.project.timeline.tracks[0].transitions, []);

  assert.deepEqual(edit.deleteClips(project, []), { ok: true, project });
  assert.equal(
    edit.deleteClips(project, ["a", "none"]).error.code,
    "unknown_clip",
  );
});

test("linked picture and sound are deleted together under sync locks", () => {
  const project = faded();
  project.timeline.tracks.splice(1, 1);
  const sync = { syncTracks: ["main", "sound"] };
  for (const id of ["a", "m1"])
    assert.equal(
      rippleDelete(project, id, sync).error.code,
      "sync_conflict",
      id,
    );
  const deleted = edit.deleteClips(project, ["a", "m1"], {
    ripple: true,
    ...sync,
  });
  accepted(deleted);
  assert.deepEqual(spans(deleted.project, "main"), [
    ["b", 0, 2],
    ["c", 2, 4],
  ]);
  assert.deepEqual(spans(deleted.project, "sound"), [["m2", 0, 2]]);
  assert.deepEqual(deleted.timeline, {
    removed: [{ start: 0, end: 2 * second }],
    everyTrack: true,
  });
  const conflict = edit.deleteClips(project, ["a", "m2"], {
    ripple: true,
    ...sync,
  });
  assert.equal(conflict.error.code, "sync_conflict");
});

test("a deleted clip may be the matte of, or be read by, a clip deleted with it", () => {
  const project = faded();
  clipOf(project, "t").matte = { source: "a", mode: "luma" };
  assert.equal(edit.deleteClips(project, ["a"]).error.code, "matte_source");
  assert.equal(edit.deleteClips(project, ["a", "t"]).ok, true);
});

test("deleting a selection leaves what deleting its clips one by one from the end leaves", () => {
  let seed = 7;
  const random = (below) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return Math.floor((seed / 2147483648) * below);
  };
  for (let round = 0; round < 200; round += 1) {
    const project = faded();
    const clips = [];
    const transitions = [];
    let end = 0;
    for (let i = 0; i < 12; i += 1) {
      const previous = clips.at(-1);
      const overlap = previous && random(3) === 0 ? 1000 * (1 + random(5)) : 0;
      const start = end - overlap + (overlap ? 0 : 2000 * random(3));
      const length = 20000 + 1000 * random(20);
      const source = 30000 + 1000 * random(9);
      clips.push({
        id: `c${i}`,
        source_id: "v",
        timeline_range: { start, end: start + length },
        source_range: { start: source, end: source + length },
      });
      if (overlap)
        transitions.push({
          from_clip: previous.id,
          to_clip: `c${i}`,
          timeline_range: { start, end },
          easing: { type: "linear" },
          effect: fade,
        });
      end = start + length;
    }
    project.timeline.tracks = [
      { id: "main", name: "Main", kind: "video", clips, transitions },
    ];
    project.data = [
      {
        id: "said",
        kind: "words",
        anchor: { type: "timeline" },
        words: clips.map(({ timeline_range }) => ({
          ...timeline_range,
          text: "word",
        })),
      },
    ];
    assert.deepEqual(validateProject(project), []);
    const chosen = clips.filter(() => random(3) === 0).map((c) => c.id);
    const together = accepted(
      edit.deleteClips(project, chosen, { ripple: true }),
    );
    const inTurn = chosen.reduceRight(
      (left, id) => accepted(rippleDelete(left, id)),
      project,
    );
    assert.deepEqual(together.timeline, inTurn.timeline, chosen.join());
    assert.deepEqual(together.data, inTurn.data, chosen.join());
  }
});

const layered = (soundTracks) =>
  tracksProject([
    ...soundTracks,
    {
      id: "v1",
      name: "Picture",
      kind: "video",
      clips: [span("V", "v", 240_000, 360_000)],
    },
  ]);
const sound = (id, ...clips) => ({ id, name: id, kind: "audio", clips });
const A = span("A", "au", 0, 240_000);
const B = span("B", "au", 200_000, 400_000);

test("content of a sync track in the time an end trim closes is refused", () => {
  const project = layered([sound("a1", A), sound("a2", B)]);
  assert.deepEqual(validateProject(project), []);
  const result = rippleTrim(project, "A", "end", 220_000, {
    syncTracks: ["a2", "v1"],
  });
  assert.equal(result.ok, false);
  assert.equal(result.error.code, "sync_conflict");
});

test("with nothing in the time it closes, an end trim moves the sync tracks", () => {
  const project = layered([sound("a1", A)]);
  const result = rippleTrim(project, "A", "end", 220_000, {
    syncTracks: ["v1"],
  });
  assert.equal(result.ok, true, JSON.stringify(result.error));
  assert.equal(rangeOf(result.project, "V").start, 220_000);
});

test("content of the clip's own track in the time an end trim closes is refused", () => {
  const project = layered([sound("a1", A, B)]);
  assert.deepEqual(validateProject(project), []);
  const result = rippleTrim(project, "A", "end", 220_000, {
    syncTracks: ["v1"],
  });
  assert.equal(
    result.ok,
    false,
    `V starts at ${result.ok && rangeOf(result.project, "V").start}, ` +
      `B at ${result.ok && rangeOf(result.project, "B").start}`,
  );
  assert.equal(result.error.code, "sync_conflict");
});

test("a ripple retime that closes time under own-track content is refused", () => {
  const project = layered([sound("a1", A, B)]);
  const result = retime(project, "A", 220_000, {
    ripple: true,
    syncTracks: ["v1"],
  });
  assert.equal(result.error?.code, "sync_conflict");
});

test("an end trim that opens time under content of its own track is refused", () => {
  const lengthen = (...clips) =>
    rippleTrim(layered([sound("a1", ...clips)]), "A", "end", 260_000, {
      syncTracks: ["v1"],
    });
  assert.equal(lengthen(A, B).error?.code, "sync_conflict");
  const alone = lengthen(A);
  assert.equal(alone.ok, true, JSON.stringify(alone.error));
  assert.equal(rangeOf(alone.project, "V").start, 260_000);
});

function visited(run) {
  const names = [
    "find",
    "filter",
    "map",
    "some",
    "every",
    "flatMap",
    "forEach",
  ];
  const kept = names.map((name) => Array.prototype[name]);
  let steps = 0;
  names.forEach((name, i) => {
    Array.prototype[name] = function (callback, ...rest) {
      return kept[i].call(
        this,
        function (...args) {
          steps += 1;
          return callback.apply(this, args);
        },
        ...rest,
      );
    };
  });
  try {
    run();
  } finally {
    for (let i = 0; i < names.length; i += 1)
      Array.prototype[names[i]] = kept[i];
  }
  return steps;
}

test("moving many clips together visits each clip a few times", () => {
  const S = 120_000;
  const steps = (count, selected) => {
    const { project } = corpus.find((entry) => entry.name === "move-a-clip");
    const cuts = {
      ...project,
      timeline: {
        tracks: [
          {
            ...project.timeline.tracks[0],
            transitions: [],
            clips: Array.from({ length: count }, (_, i) => ({
              ...project.timeline.tracks[0].clips[0],
              id: `c${i}`,
              timeline_range: { start: i * S, end: (i + 1) * S },
            })),
          },
        ],
      },
    };
    const moves = Array.from({ length: selected }, (_, k) => ({
      clip: `c${count - selected + k}`,
      to: (count - selected + k) * S + 100,
    }));
    return visited(() =>
      edit.deferValidation(() => {
        const result = edit.moveClips(cuts, moves);
        assert.equal(result.ok, true, JSON.stringify(result.error));
        assert.equal(
          result.project.timeline.tracks[0].clips.at(-1).timeline_range.start,
          (count - 1) * S + 100,
        );
      }),
    );
  };
  const one = steps(1000, 1);
  assert.ok(one < 5 * 1000, `control: moving one clip takes ${one} steps`);
  const half = steps(1000, 500);
  const doubled = steps(2000, 1000);
  assert.ok(
    doubled < 3 * half,
    `500 of 1000 clips take ${half} steps, 1000 of 2000 take ${doubled}`,
  );
  assert.ok(half < 20 * 1000, `500 of 1000 clips take ${half} steps`);
});

test("a batch of moves refuses each move with the answer a single one gets", () => {
  const project = faded();
  project.timeline.tracks.push({
    id: "words",
    name: "Words",
    kind: "caption",
    captions: { cues: [] },
  });
  const joined = accepted(
    edit.addTransition(project, "a", "b", second / 2, fade),
  );
  const other = { clip: "c", to: 10 * second };
  for (const [entry, code, message] of [
    [{ clip: "t", to: 0.5 }, "invalid_time", /the move target 0.5/],
    [{ clip: "none", to: 0.5 }, "invalid_time", /the move target 0.5/],
    [{ clip: "none", to: 0 }, "unknown_clip", /no clip none/],
    [{ clip: "a", to: 0 }, "in_transition", /clip a is in a transition/],
    [{ clip: "t", track: "no" }, "unknown_track", /no track no/],
    [
      { clip: "t", track: "words" },
      "incompatible_track",
      /clip t cannot sit on caption track words/,
    ],
    [
      { clip: "t", track: "sound" },
      "incompatible_track",
      /clip t cannot sit on audio track sound/,
    ],
    [
      { clip: "m1", track: "over" },
      "incompatible_track",
      /clip m1 cannot sit on video track over/,
    ],
    [{ clip: "t", to: -1 }, "invalid_result", /timeline/],
  ]) {
    const single = entry.track
      ? moveToTrack(joined, entry.clip, entry.track, entry.to)
      : move(joined, entry.clip, entry.to);
    const batch = edit.moveClips(joined, [other, entry]);
    assert.equal(single.error?.code, code);
    assert.match(single.error.message, message);
    assert.equal(batch.error?.code, code);
    assert.equal(batch.error.message, single.error.message);
  }
  const arrived = accepted(
    edit.moveClips(project, [
      { clip: "c", track: "over", to: 6 * second },
      { clip: "a", track: "over" },
      { clip: "b", track: "main", to: 0 },
    ]),
  );
  assert.deepEqual(spans(arrived, "over"), [
    ["t", 3, 5],
    ["c", 6, 8],
    ["a", 0, 2],
  ]);
  assert.deepEqual(spans(arrived, "main"), [["b", 0, 2]]);
});

test("every ripple edit refuses content of a sync track in the time it closes", () => {
  const frame = 4000;
  const project = ({ overlay, cue }) =>
    tracksProject([
      {
        id: "main",
        name: "Main",
        kind: "video",
        clips: [
          span("a", "v", 0, 30 * frame),
          span("b", "v", 30 * frame, 60 * frame),
        ],
      },
      {
        id: "overlay",
        name: "Overlay",
        kind: "video",
        clips: overlay
          ? [span("in", "v", overlay[0] * frame, overlay[1] * frame)]
          : [],
      },
      {
        id: "said",
        name: "Said",
        kind: "caption",
        captions: {
          cues: cue
            ? [
                {
                  timeline_range: {
                    start: cue[0] * frame,
                    end: cue[1] * frame,
                  },
                  text: "said",
                },
              ]
            : [],
        },
      },
    ]);
  const sync = { syncTracks: ["main", "overlay", "said"] };
  const edits = {
    "trims the end": (p) => rippleTrim(p, "a", "end", 20 * frame, sync),
    "retimes the end": (p) =>
      retime(p, "a", 20 * frame, { ...sync, ripple: true }),
    "trims the start": (p) => rippleTrim(p, "a", "start", 29 * frame, sync),
    deletes: (p) => rippleDelete(p, "a", sync),
  };
  for (const [name, edited] of Object.entries(edits)) {
    for (const [content, track] of [
      [{ overlay: [22, 28] }, "overlay"],
      [{ cue: [21, 29] }, "said"],
    ]) {
      const refused = edited(project(content));
      assert.equal(refused.ok, false, `${name} over ${track}`);
      assert.equal(refused.error.code, "sync_conflict", name);
      assert.match(refused.error.message, new RegExp(`track ${track} has`));
    }
    accepted(edited(project({ overlay: [40, 50], cue: [31, 39] })));
  }
});

test(
  "an edit of one edge keeps the pictures of a clip played backward",
  { skip: noWasm },
  async () => {
    const wasm = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const frame = 4000;
    const edits = {
      "trim of the start": (p) => trim(p, "b", "start", 70 * frame + 1),
      "trim of the end": (p) => trim(p, "b", "end", 110 * frame + 2001),
      "roll into it": (p) => rollTrim(p, "a", "b", 63 * frame),
      "roll out of it": (p) => rollTrim(p, "b", "c", 117 * frame),
      "slide of the clip after": (p) => slide(p, "c", 3 * frame + 1),
      "slide of the clip before": (p) => slide(p, "a", -frame - 700),
      transition: (p) => edit.addTransition(p, "a", "b", 10 * frame, fade),
    };
    for (const [startShift, endShift] of [
      [0, 0],
      [1333, 0],
      [0, 700],
      [1333, 1],
    ]) {
      const starts = [10 * frame, 60 * frame + startShift];
      const ends = [120 * frame + endShift, 180 * frame];
      const document = tracksProject([
        {
          id: "main",
          name: "Main",
          kind: "video",
          clips: [
            span("a", "v", starts[0], starts[1], 2 * second),
            {
              ...span("b", "v", starts[1], ends[0], 5 * second),
              time_map: { type: "reverse" },
            },
            span("c", "v", ends[0], ends[1], 2 * second),
          ],
        },
      ]);
      const shown = (clip, ticks) =>
        clipSourceTimes(wasm, clip, document.settings.frame_rate, ticks);
      for (const [name, change] of Object.entries(edits)) {
        const before = clipOf(document, "b");
        const after = clipOf(accepted(change(document)), "b");
        const label = `${name}, edges ${startShift} and ${endShift} off the grid`;
        const from = Math.max(
          before.timeline_range.start,
          after.timeline_range.start,
        );
        const to = Math.min(
          before.timeline_range.end,
          after.timeline_range.end,
        );
        const ticks = [];
        for (let k = Math.ceil(from / frame); (k + 1) * frame <= to; k++)
          ticks.push(k * frame);
        assert.ok(ticks.length >= 30, label);
        if (name !== "slide of the clip before")
          assert.notDeepEqual(before.timeline_range, after.timeline_range);
        const was = shown(before, ticks);
        shown(after, ticks).forEach((now, index) => {
          assert.ok(
            Math.abs(now - was[index]) <= 3,
            `${label}, at ${ticks[index]}: ${was[index]} became ${now}`,
          );
        });
      }
    }
  },
);
