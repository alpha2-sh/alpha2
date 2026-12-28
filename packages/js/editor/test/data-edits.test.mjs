import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { applyEdit } from "alpha2/apply-edit";
import {
  compileEditorDocument,
  createDocument,
  createEditor,
  dataValue,
  programEnd,
} from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);

async function engine() {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const FRAME = 8000; // 30 fps
const at = (frames) => frames * FRAME;

const clip = (id, start, end, extra = {}) => ({
  id,
  source_id: "s",
  timeline_range: { start: at(start), end: at(end) },
  source_range: { start: at(start), end: at(end) },
  time_map: { type: "forward" },
  ...extra,
});

/** A timeline-anchored set of each kind, plus a source-anchored one that edits never touch. */
const dataSets = () => [
  {
    id: "track",
    kind: "points",
    anchor: { type: "timeline" },
    channels: ["a", "b"],
    interpolation: "linear",
    times: [at(0), at(50), at(70), at(100), at(150)],
    values: [
      0.1,
      0.2,
      0.3,
      0.4,
      0.5,
      0.6,
      null,
      null,
      0.25,
      0.75,
      0.9,
      0.1,
      0.3,
      0.3,
      0.2,
      0.2,
      0.6,
      0.4,
      0.7,
      0.9,
    ],
  },
  {
    id: "level",
    kind: "scalars",
    anchor: { type: "timeline" },
    channels: ["level"],
    interpolation: "linear",
    times: [at(0), at(55), at(65), at(130)],
    values: [0, 0.333, 0.8, 1],
  },
  {
    id: "steady",
    kind: "similarity",
    anchor: { type: "timeline" },
    interpolation: "hold",
    times: [at(10), at(80)],
    values: [0.01, -0.02, 1.5, 1.1, 0.03, 0.04, -2, 0.9],
  },
  {
    id: "said",
    kind: "words",
    anchor: { type: "timeline" },
    words: [
      { start: at(40), end: at(65), text: "across" },
      { start: at(62), end: at(70), text: "inside" },
      { start: at(100), end: at(110), text: "after" },
    ],
  },
  {
    id: "quiet",
    kind: "intervals",
    anchor: { type: "timeline" },
    intervals: [
      { start: at(30), end: at(90) },
      { start: at(61), end: at(70) },
      { start: at(75), end: at(75) },
      { start: at(120), end: at(125) },
    ],
  },
  {
    id: "face",
    kind: "points",
    anchor: { type: "source", source_id: "s" },
    channels: ["face"],
    interpolation: "linear",
    times: [0, at(150)],
    values: [0.2, 0.2, 0.8, 0.8],
  },
  {
    id: "lost",
    kind: "scalars",
    anchor: { type: "timeline" },
    channels: ["now", "later"],
    interpolation: "linear",
    times: [at(20), at(50), at(66), at(130)],
    values: [0.1, null, null, 0.4, 0.7, null, 0.9, 0.25],
  },
];

const project = () => ({
  schema_version: 1,
  id: "p",
  name: "Data edits",
  settings: {
    width: 64,
    height: 48,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48000,
  },
  sources: [{ id: "s", kind: "video", locator: "test://s" }],
  timeline: {
    tracks: [
      {
        id: "v1",
        name: "V1",
        kind: "video",
        clips: [
          clip("a", 0, 60),
          clip("b", 60, 72),
          clip("c", 72, 150, {
            visual: {
              opacity: dataValue({ data: "level", channel: "level" }),
              position: dataValue({
                data: "face",
                channel: "face",
                via: { clip: "c" },
                space: "picture",
              }),
            },
          }),
        ],
      },
      {
        id: "v2",
        name: "V2",
        kind: "video",
        clips: [clip("y", 0, 30), clip("z", 90, 120)],
      },
      {
        id: "subs",
        name: "Subs",
        kind: "caption",
        captions: {
          cues: [
            { timeline_range: { start: at(5), end: at(20) }, text: "one" },
            { timeline_range: { start: at(80), end: at(95) }, text: "two" },
          ],
        },
      },
    ],
  },
  data: dataSets(),
});

/** An editor whose ripples reach every track. */
function editor() {
  const session = createEditor({ document: createDocument(project()) });
  for (const id of ["v2", "subs"])
    assert.ok(
      session.dispatch({
        type: "track.metadata",
        id,
        patch: { syncLock: true },
      }).ok,
    );
  return session;
}

const plain = (value) => JSON.parse(JSON.stringify(value));

/** The engine's canonical form of `project`, which writes every default. */
const canonical = (wasm, project) =>
  applyEdit(wasm, plain(project), { op: "bake", targets: [] }).project;

test(
  "an editor ripple delete edits data and bindings as remove_ranges on the timeline",
  { skip },
  async () => {
    const wasm = await engine();
    const session = editor();
    const before = session.document.project;
    const result = session.dispatch({
      type: "clip.delete",
      id: "b",
      ripple: true,
    });
    assert.ok(result.ok, result.error?.message);
    const engineResult = applyEdit(wasm, plain(before), {
      op: "remove_ranges",
      ranges: {
        list: [{ start: at(60), end: at(72) }],
        anchor: { type: "timeline" },
      },
      target: { clips: ["b"] },
      ripple: "timeline",
    });
    assert.deepEqual(
      canonical(wasm, result.value.project),
      engineResult.project,
    );
  },
);

test(
  "an editor ripple trim edits data and bindings as remove_ranges on the timeline",
  { skip },
  async () => {
    const wasm = await engine();
    const session = editor();
    const before = session.document.project;
    const result = session.dispatch({
      type: "clip.trim",
      id: "a",
      edge: "end",
      at: at(52),
      ripple: true,
    });
    assert.ok(result.ok, result.error?.message);
    const engineResult = applyEdit(wasm, plain(before), {
      op: "remove_ranges",
      ranges: {
        list: [{ start: at(52), end: at(60) }],
        anchor: { type: "timeline" },
      },
      target: { clips: ["a"] },
      ripple: "timeline",
    });
    assert.deepEqual(
      canonical(wasm, result.value.project),
      engineResult.project,
    );
  },
);

test(
  "an editor ripple trim of a clip's start edits data and sync tracks as remove_ranges of the head",
  { skip },
  async () => {
    const wasm = await engine();
    const session = editor();
    const before = session.document.project;
    const result = session.dispatch({
      type: "clip.trim",
      id: "c",
      edge: "start",
      at: at(80),
      ripple: true,
    });
    assert.ok(result.ok, result.error?.message);
    const engineResult = applyEdit(wasm, plain(before), {
      op: "remove_ranges",
      ranges: {
        list: [{ start: at(72), end: at(80) }],
        anchor: { type: "timeline" },
      },
      target: { clips: ["c"] },
      ripple: "timeline",
    });
    assert.deepEqual(
      canonical(wasm, result.value.project),
      engineResult.project,
    );
  },
);

test("an editor ripple trim that extends a clip's start opens time at its start", () => {
  const session = editor();
  assert.ok(
    session.dispatch({
      type: "marker.add",
      marker: { id: "m", name: "m", time: at(100) },
    }).ok,
  );
  const result = session.dispatch({
    type: "clip.trim",
    id: "c",
    edge: "start",
    at: at(66),
    ripple: true,
  });
  assert.ok(result.ok, result.error?.message);
  const { project, metadata } = session.document;
  const frames = (ranges) =>
    ranges.map((r) => [r.start / FRAME, r.end / FRAME]);
  const clips = project.timeline.tracks.map((t) =>
    frames((t.clips ?? []).map((c) => c.timeline_range)),
  );
  assert.deepEqual(clips[0], [
    [0, 60],
    [60, 72],
    [72, 156],
  ]);
  assert.deepEqual(clips[1], [
    [0, 30],
    [96, 126],
  ]);
  assert.deepEqual(
    frames(
      project.timeline.tracks[2].captions.cues.map((c) => c.timeline_range),
    ),
    [
      [5, 20],
      [86, 101],
    ],
  );
  const data = new Map(project.data.map((set) => [set.id, set]));
  assert.deepEqual(frames(data.get("said").words), [
    [40, 65],
    [62, 70],
    [106, 116],
  ]);
  assert.deepEqual(frames(data.get("quiet").intervals), [
    [30, 96],
    [61, 70],
    [81, 81],
    [126, 131],
  ]);
  assert.deepEqual(
    metadata.markers.map((m) => m.time),
    [at(106)],
  );
});

test("markers on picture a start trim keeps move with it, and one in the trimmed head refuses", () => {
  const withMarkers = (times) => {
    const session = editor();
    for (const [id, time] of times)
      assert.ok(
        session.dispatch({
          type: "marker.add",
          marker: { id, name: id, time: at(time) },
        }).ok,
      );
    return session;
  };
  const trim = (session) =>
    session.dispatch({
      type: "clip.trim",
      id: "c",
      edge: "start",
      at: at(80),
      ripple: true,
    });
  const kept = withMarkers([
    ["before", 50],
    ["middle", 100],
    ["tail", 145],
  ]);
  const result = trim(kept);
  assert.ok(result.ok, result.error?.message);
  assert.deepEqual(
    kept.document.metadata.markers.map((m) => [m.id, m.time / FRAME]),
    [
      ["before", 50],
      ["middle", 92],
      ["tail", 137],
    ],
  );
  const refused = trim(withMarkers([["head", 76]]));
  assert.equal(refused.ok, false);
  assert.equal(refused.error.code, "sync_conflict");
});

test(
  "an editor split points the right part's bindings at it, as split_at does",
  { skip },
  async () => {
    const wasm = await engine();
    const session = editor();
    const before = session.document.project;
    const result = session.dispatch({
      type: "clip.split",
      id: "c",
      at: at(100),
      newId: "c.1",
    });
    assert.ok(result.ok, result.error?.message);
    const right = session.query().clips.get("c.1").clip;
    assert.deepEqual(right.visual.position.via, { clip: "c.1" });
    assert.deepEqual(session.query().clips.get("c").clip.visual.position.via, {
      clip: "c",
    });
    const engineResult = applyEdit(wasm, plain(before), {
      op: "split_at",
      times: { list: [at(100)], anchor: { type: "timeline" } },
      target: { clips: ["c"] },
    });
    assert.deepEqual(
      canonical(wasm, result.value.project),
      engineResult.project,
    );
  },
);

test("a ripple confined to some tracks leaves timeline data alone", () => {
  const session = createEditor({ document: createDocument(project()) });
  const before = session.document.project.data;
  assert.ok(
    session.dispatch({ type: "clip.delete", id: "b", ripple: true }).ok,
  );
  assert.equal(session.document.project.data, before);
});

test("a ripple that opens time keeps every moment outside the opening", () => {
  const session = editor();
  const result = session.dispatch({
    type: "clip.retime",
    id: "b",
    duration: at(22),
    ripple: true,
  });
  assert.ok(result.ok, result.error?.message);
  const data = new Map(result.value.project.data.map((set) => [set.id, set]));
  // Retiming b to 22 frames opens frames 72 to 82, where samples hold the value read at 72.
  assert.deepEqual(data.get("level").times, [
    0,
    at(55),
    at(65),
    at(72),
    at(82),
    at(140),
  ]);
  const held = data.get("level").values[3];
  assert.equal(data.get("level").values[4], held);
  assert.ok(held > 0.8 && held < 1);
  assert.deepEqual(
    data.get("said").words.map((w) => [w.start / FRAME, w.end / FRAME]),
    [
      [40, 65],
      [62, 70],
      [110, 120],
    ],
  );
  assert.deepEqual(
    data.get("quiet").intervals.map((i) => [i.start / FRAME, i.end / FRAME]),
    [
      [30, 100],
      [61, 70],
      [85, 85],
      [130, 135],
    ],
  );
  assert.deepEqual(data.get("face"), dataSets()[5]);
});

test("paste points bindings through a copied clip at the pasted clip", () => {
  const session = createEditor({ document: createDocument(project()) });
  assert.ok(
    session.dispatch({
      type: "clip.update",
      id: "z",
      patch: {
        visual: {
          position: dataValue({
            data: "face",
            channel: "face",
            via: { clip: "c" },
            space: "canvas",
          }),
        },
      },
    }).ok,
  );
  session.copy(["c", "z"]);
  let next = 0;
  const pasted = session.paste(at(200), () => `copy${++next}`);
  assert.ok(pasted.ok, pasted.error?.message);
  const clips = session.query().clips;
  assert.deepEqual(clips.get("copy1").clip.visual.position.via, {
    clip: "copy1",
  });
  assert.deepEqual(clips.get("copy2").clip.visual.position.via, {
    clip: "copy1",
  });

  session.copy(["z"]);
  const alone = session.paste(at(400), () => "copy3");
  assert.ok(alone.ok, alone.error?.message);
  assert.deepEqual(
    session.query().clips.get("copy3").clip.visual.position.via,
    { clip: "c" },
  );
});

test("hiding the track of a clip a binding reads through keeps the binding valid", () => {
  const session = createEditor({ document: createDocument(project()) });
  assert.ok(
    session.dispatch({
      type: "clip.update",
      id: "z",
      patch: {
        visual: {
          position: dataValue({
            data: "face",
            channel: "face",
            via: { clip: "c" },
            space: "canvas",
          }),
        },
      },
    }).ok,
  );
  const hidden = session.dispatch({
    type: "track.metadata",
    id: "v1",
    patch: { enabled: false },
  });
  assert.equal(hidden.ok, true, hidden.error?.message);
  assert.deepEqual(compileEditorDocument(session.document).diagnostics, []);
});

test("deleting a clip a binding reads through is refused in alpha2/edit too", async () => {
  const edit = await import("alpha2/edit");
  const document = createDocument(project()).project;
  const bound = structuredClone(document);
  bound.timeline.tracks[1].clips[1].visual = {
    position: dataValue({
      data: "face",
      channel: "face",
      via: { clip: "c" },
      space: "canvas",
    }),
  };
  const result = edit.rippleDelete(bound, "c");
  assert.equal(result.ok, false);
  assert.equal(result.error.code, "read_through");
  assert.match(result.error.message, /clip z visual\.position/);
});

function viaProject(tracks) {
  const base = project();
  base.sources.push({ id: "snd", kind: "audio", locator: "test://snd" });
  base.data.push({
    id: "loud",
    kind: "scalars",
    anchor: { type: "source", source_id: "snd" },
    channels: ["level"],
    interpolation: "linear",
    times: [0, at(150)],
    values: [0.2, 0.8],
  });
  base.timeline.tracks.splice(2, 0, ...tracks);
  return base;
}

const through = (clipId, extra = {}) =>
  dataValue({
    data: "face",
    channel: "face",
    via: { clip: clipId },
    space: "picture",
    ...extra,
  });

const hide = (session, ...ids) => {
  for (const id of ids) {
    const hidden = session.dispatch({
      type: "track.metadata",
      id,
      patch: { enabled: false },
    });
    assert.equal(hidden.ok, true, hidden.error?.message);
  }
};

const projectedClip = (session, id) =>
  compileEditorDocument(session.document)
    .project.timeline.tracks.flatMap((t) => t.clips ?? [])
    .find((c) => c.id === id);

test("hiding the track of a clip that is a matte and a binding's reader keeps it a matte", () => {
  const session = createEditor({ document: createDocument(project()) });
  assert.ok(
    session.dispatch({
      type: "clip.update",
      id: "z",
      patch: {
        matte: { source: "c", mode: "alpha" },
        visual: { position: through("c") },
      },
    }).ok,
  );
  hide(session, "v1");
  assert.deepEqual(compileEditorDocument(session.document).diagnostics, []);
  const kept = projectedClip(session, "c");
  assert.deepEqual(
    kept.visual.opacity,
    session.document.project.timeline.tracks[0].clips[2].visual.opacity,
  );
});

test("a binding read through clips on two hidden tracks keeps both readers, undrawn", () => {
  const session = createEditor({
    document: createDocument(
      viaProject([
        {
          id: "v3",
          name: "V3",
          kind: "video",
          clips: [clip("x", 0, 40, { visual: { position: through("y") } })],
        },
      ]),
    ),
  });
  assert.ok(
    session.dispatch({
      type: "clip.update",
      id: "y",
      patch: { visual: { position: through("c") } },
    }).ok,
  );
  hide(session, "v1", "v2");
  assert.deepEqual(compileEditorDocument(session.document).diagnostics, []);
  for (const id of ["y", "c"])
    assert.deepEqual(projectedClip(session, id).visual.opacity, {
      mode: "constant",
      value: 0,
    });
  assert.equal(projectedClip(session, "a"), undefined);
});

test("track and master bindings read through clips on hidden audio and video tracks", () => {
  const base = viaProject([
    {
      id: "a1",
      name: "A1",
      kind: "audio",
      clips: [{ ...clip("m", 0, 60), source_id: "snd" }],
    },
    {
      id: "a2",
      name: "A2",
      kind: "audio",
      clips: [],
      audio: {
        gain: dataValue({ data: "loud", channel: "level", via: { clip: "m" } }),
      },
    },
  ]);
  base.audio = {
    gain: dataValue({ data: "loud", channel: "level", via: { clip: "m" } }),
  };
  const session = createEditor({ document: createDocument(base) });
  hide(session, "a1", "v1");
  assert.deepEqual(compileEditorDocument(session.document).diagnostics, []);
  const kept = projectedClip(session, "m");
  assert.ok(kept, "the audio reader is kept");
  assert.equal(kept.visual, undefined);
  const track = compileEditorDocument(
    session.document,
  ).project.timeline.tracks.find((t) => t.id === "a1");
  assert.deepEqual(track.audio, { muted: true });
});

const readLinear = ({ times, values }, tick) => {
  const next = times.findIndex((time) => time > tick);
  const current = (next < 0 ? times.length : next) - 1;
  if (values[current] !== null) {
    const right = next < 0 ? null : values[next];
    if (right === null) return values[current];
    const amount = (tick - times[current]) / (times[next] - times[current]);
    return values[current] + (right - values[current]) * amount;
  }
  return values.slice(0, current).findLast((value) => value !== null);
};

for (const [what, values] of [
  ["with lost samples", [1, null, null, 5]],
  ["with every sample known", [1, 1, 1, 5]],
])
  for (const [how, command, moved] of [
    [
      "a ripple delete",
      { type: "clip.delete", id: "cut", ripple: true },
      (frame) => (frame < 65 ? frame : frame < 75 ? undefined : frame - 10),
    ],
    [
      "an insert",
      {
        type: "clip.place",
        mode: "insert",
        trackId: "v1",
        clip: clip("new", 0, 10),
        at: at(75),
      },
      (frame) => (frame < 75 ? frame : frame + 10),
    ],
  ])
    test(`${how} keeps every kept moment of a linear set ${what}`, () => {
      const base = project();
      const set = {
        id: "drive",
        kind: "scalars",
        anchor: { type: "timeline" },
        channels: ["x"],
        interpolation: "linear",
        times: [at(0), at(30), at(60), at(90)],
        values,
      };
      const session = createEditor({
        document: createDocument({
          ...base,
          timeline: {
            tracks: [
              {
                ...base.timeline.tracks[0],
                clips: [
                  clip("a", 0, 65),
                  clip("cut", 65, 75),
                  clip("c", 75, 150),
                ],
              },
            ],
          },
          data: [set],
        }),
      });
      const result = session.dispatch(command);
      assert.ok(result.ok, result.error?.message);
      const after = result.value.project.data[0];
      const wrong = [];
      for (let frame = 0; frame < 120; frame++) {
        const now = moved(frame);
        if (now === undefined) continue;
        const [was, is] = [
          readLinear(set, at(frame)),
          readLinear(after, at(now)),
        ];
        if (Math.abs(was - is) > 1e-4)
          wrong.push(
            `old frame ${frame}: ${is.toFixed(2)}, was ${was.toFixed(2)}`,
          );
      }
      assert.deepEqual(wrong, []);
    });

function transcribed() {
  const base = project();
  base.data.push({
    id: "speech",
    kind: "words",
    anchor: { type: "source", source_id: "s" },
    words: [
      { start: at(5), end: at(10), text: "first" },
      { start: at(100), end: at(110), text: "second" },
    ],
  });
  base.timeline.tracks.push({
    id: "spoken",
    name: "Spoken",
    kind: "caption",
    captions: { from_words: { data: "speech", track: "v1", max_chars: 32 } },
  });
  return base;
}

const enabled = (session, id, value) =>
  session.dispatch({
    type: "track.metadata",
    id,
    patch: { enabled: value },
  });

test("a caption track and the track it takes its words from can both be hidden", () => {
  const session = createEditor({ document: createDocument(transcribed()) });
  assert.deepEqual(compileEditorDocument(session.document).diagnostics, []);
  assert.equal(enabled(session, "spoken", false).ok, true);
  assert.equal(enabled(session, "v2", false).ok, true);
  const both = enabled(session, "v1", false);
  assert.equal(both.ok, true, both.error?.message);
});

test("hiding the track a caption track takes its words from is accepted", () => {
  const session = createEditor({ document: createDocument(transcribed()) });
  const hidden = enabled(session, "v1", false);
  assert.equal(
    hidden.ok,
    true,
    `${hidden.error?.code}: ${hidden.error?.message}`,
  );
  assert.deepEqual(compileEditorDocument(session.document).diagnostics, []);
});

test("captions keep every word when the hidden track keeps one clip as a matte", () => {
  const session = createEditor({ document: createDocument(transcribed()) });
  assert.ok(
    session.dispatch({
      type: "clip.update",
      id: "z",
      patch: { matte: { source: "c", mode: "alpha" } },
    }).ok,
  );
  const hidden = enabled(session, "v1", false);
  assert.equal(hidden.ok, true, hidden.error?.message);
  const track = compileEditorDocument(
    session.document,
  ).project.timeline.tracks.find((t) => t.id === "v1");
  assert.deepEqual(
    track.clips.map((c) => c.id),
    ["a", "b", "c"],
    "the words of clip a are spoken on the timeline too",
  );
});

function dissolved(readers) {
  const base = project();
  const [v1, v2] = base.timeline.tracks;
  v1.clips[0] = clip("a", 0, 66);
  v1.transitions = [
    {
      from_clip: "a",
      to_clip: "b",
      timeline_range: { start: at(60), end: at(66) },
      easing: { type: "linear" },
      effect: { id: "cross_dissolve", version: 1, params: {} },
    },
  ];
  for (const [index, id] of readers.entries())
    if (id) v2.clips[index].visual = { position: through(id) };
  return base;
}

for (const [name, readers] of [
  ["one of two joined clips is read through", ["a", null]],
  ["clips no transition joins are read through", ["a", "c"]],
  ["both clips a transition joins are read through", ["a", "b"]],
])
  test(`${name}, and their track can be hidden`, () => {
    const session = createEditor({
      document: createDocument(dissolved(readers)),
    });
    assert.deepEqual(compileEditorDocument(session.document).diagnostics, []);
    hide(session, "v1");
    const { project, diagnostics } = compileEditorDocument(session.document);
    assert.deepEqual(diagnostics, []);
    const joined = readers[0] === "a" && readers[1] === "b";
    assert.deepEqual(
      project.timeline.tracks
        .find((track) => track.id === "v1")
        .transitions?.map((t) => t.effect),
      joined ? [{ id: "alpha2.transition.fade", version: 1 }] : undefined,
    );
  });

test("a hidden track adds no length to the program, though a clip of it is read through", () => {
  const session = createEditor({ document: createDocument(project()) });
  assert.equal(
    programEnd(session.document),
    at(150),
    "clip c ends the program",
  );
  hide(session, "v1");
  assert.equal(programEnd(session.document), at(120));
  assert.ok(session.undo());
  assert.ok(
    session.dispatch({
      type: "clip.update",
      id: "z",
      patch: { visual: { position: through("c") } },
    }).ok,
  );
  hide(session, "v1");
  assert.equal(projectedClip(session, "c").visual.opacity.value, 0);
  assert.equal(programEnd(session.document), at(120), "nothing shows after z");
});

test("a clip kept as a matte adds no length to the program", () => {
  const session = createEditor({ document: createDocument(project()) });
  assert.ok(
    session.dispatch({
      type: "clip.update",
      id: "z",
      patch: { matte: { source: "c", mode: "alpha" } },
    }).ok,
  );
  hide(session, "v1");
  assert.equal(programEnd(session.document), at(120), "nothing shows after z");
});

test("a hidden track whose words are shown as captions lasts as long as its clips", () => {
  const base = transcribed();
  base.timeline.tracks = base.timeline.tracks.filter((t) =>
    ["v1", "spoken"].includes(t.id),
  );
  base.timeline.tracks[0].clips = [clip("a", 0, 120)];
  const session = createEditor({ document: createDocument(base) });
  hide(session, "v1");
  assert.equal(programEnd(session.document), at(120));
  hide(session, "spoken");
  assert.equal(programEnd(session.document), 0);
});

test("a lock does not refuse a change of a clip on another track that the locked track reads", () => {
  const F = 8000;
  const cut = (id, extra = {}) => ({
    id,
    source_id: "s",
    timeline_range: { start: 0, end: 60 * F },
    source_range: { start: 0, end: 60 * F },
    ...extra,
  });
  const reading = (extra, fromWords) =>
    createEditor({
      document: createDocument({
        schema_version: 1,
        id: "p",
        name: "Locks",
        settings: {
          width: 64,
          height: 48,
          frame_rate: { num: 30, den: 1 },
          sample_rate: 48000,
        },
        sources: [{ id: "s", kind: "video", locator: "test://s" }],
        data: [
          {
            id: "path",
            kind: "points",
            anchor: { type: "source", source_id: "s" },
            interpolation: "linear",
            channels: ["a"],
            times: [0, 200 * F],
            values: [0.2, 0.2, 0.8, 0.8],
          },
          {
            id: "speech",
            kind: "words",
            anchor: { type: "source", source_id: "s" },
            words: [{ start: 5 * F, end: 10 * F, text: "first" }],
          },
        ],
        timeline: {
          tracks: [
            { id: "v1", name: "V1", kind: "video", clips: [cut("c")] },
            fromWords
              ? {
                  id: "reader",
                  name: "Subtitles",
                  kind: "caption",
                  captions: {
                    cues: [],
                    from_words: { data: "speech", track: "v1", max_chars: 32 },
                  },
                }
              : {
                  id: "reader",
                  name: "V2",
                  kind: "video",
                  clips: [cut("z", extra)],
                },
          ],
        },
      }),
    });
  const read = { data: "path", channel: "a", via: { clip: "c" } };
  for (const [name, e] of Object.entries({
    matte: reading({ matte: { source: "c", mode: "alpha" } }),
    binding: reading({
      visual: { position: { mode: "data", ...read, space: "picture" } },
    }),
    captions: reading({}, true),
  })) {
    const lock = { type: "track.metadata", id: "reader" };
    assert.equal(e.dispatch({ ...lock, patch: { locked: true } }).ok, true);
    const own =
      name === "captions"
        ? {
            type: "track.update",
            id: "reader",
            patch: { captions: { cues: [] } },
          }
        : { type: "clip.move", id: "z", at: 10 * F };
    assert.equal(e.dispatch(own).ok, false, name);
    const other = e.dispatch({ type: "clip.move", id: "c", at: 10 * F });
    assert.equal(other.ok, true, `${name}: ${other.error?.message}`);
  }
});

test("a data set whose parameters hold half a character is refused", () => {
  const e = createEditor();
  const put = (prompt) =>
    e.dispatch({
      type: "data.put",
      dataSet: {
        id: "said",
        kind: "words",
        anchor: { type: "timeline" },
        words: [],
        made_by: {
          extractor: "example.words",
          version: 1,
          params: { prompt },
        },
      },
    });
  const refused = put("cut \ud83d");
  assert.equal(refused.ok, false);
  assert.match(refused.error.message, /params\.prompt must be well-formed/);
  const whole = put("cut \ud83d\ude00");
  assert.equal(whole.ok, true, whole.error?.message);
});
