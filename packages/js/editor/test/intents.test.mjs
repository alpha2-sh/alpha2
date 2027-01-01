import test from "node:test";
import assert from "node:assert/strict";
import { clipSourceTime, createDocument, createEditor } from "../dist/index.js";
import { assertScalesBelow } from "../../../../scripts/lib/timing.mjs";

const S = 120000;
const document = () =>
  createDocument({
    schema_version: 1,
    id: "p",
    name: "Intents",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      { id: "v", kind: "video", locator: "test://v" },
      { id: "a", kind: "audio", locator: "test://a" },
    ],
    timeline: {
      tracks: [
        {
          id: "V1",
          name: "Video",
          kind: "video",
          clips: [
            {
              id: "one",
              source_id: "v",
              timeline_range: { start: 0, end: 2 * S },
              source_range: { start: 0, end: 2 * S },
            },
            {
              id: "two",
              source_id: "v",
              timeline_range: { start: 2 * S, end: 4 * S },
              source_range: { start: 2 * S, end: 4 * S },
            },
          ],
        },
        {
          id: "A1",
          name: "Audio",
          kind: "audio",
          clips: [
            {
              id: "music",
              source_id: "a",
              timeline_range: { start: 4 * S, end: 5 * S },
              source_range: { start: 0, end: S },
            },
          ],
        },
      ],
    },
  });
const piece = (id, seconds = 1) => ({
  id,
  source_id: "v",
  timeline_range: { start: 0, end: seconds * S },
  source_range: { start: 0, end: seconds * S },
});
const range = (e, id) => e.query().clips.get(id).clip.timeline_range;

test("insert makes room on sync-locked tracks and moves later markers, as one undo", () => {
  const e = createEditor({ document: document() });
  e.dispatch({ type: "track.metadata", id: "A1", patch: { syncLock: true } });
  e.dispatch({
    type: "metadata.update",
    patch: {
      markers: [
        { id: "m0", time: S, name: "Before" },
        { id: "m1", time: 3 * S, name: "After" },
      ],
    },
  });
  const before = e.document;
  const placed = e.dispatch({
    type: "clip.place",
    mode: "insert",
    trackId: "V1",
    clip: piece("new"),
    at: 2 * S,
    name: "Insert",
  });
  assert.equal(placed.ok, true, placed.error?.message);
  assert.deepEqual(range(e, "new"), { start: 2 * S, end: 3 * S });
  assert.deepEqual(range(e, "two"), { start: 3 * S, end: 5 * S });
  assert.deepEqual(range(e, "music"), { start: 5 * S, end: 6 * S });
  assert.deepEqual(
    e.document.metadata.markers.map((m) => m.time),
    [S, 4 * S],
  );
  assert.equal(e.document.metadata.clips.new.name, "Insert");
  e.undo();
  assert.equal(e.document, before);
});

test("insert inside a clip splits it and names the part it cuts off", () => {
  const e = createEditor({ document: document() });
  e.dispatch({ type: "clip.metadata", id: "one", patch: { name: "Wide" } });
  assert.equal(
    e.dispatch({
      type: "clip.place",
      mode: "insert",
      trackId: "V1",
      clip: piece("new"),
      at: S,
      splitId: "one-b",
    }).ok,
    true,
  );
  assert.deepEqual(range(e, "one"), { start: 0, end: S });
  assert.deepEqual(range(e, "new"), { start: S, end: 2 * S });
  assert.deepEqual(range(e, "one-b"), { start: 2 * S, end: 3 * S });
  assert.equal(e.document.metadata.clips["one-b"].name, "Wide");
});

test("overwrite replaces what is there and drops a covered clip's composition", () => {
  const e = createEditor({ document: document() });
  e.dispatch({ type: "graph.create", clipId: "two" });
  assert.equal(e.document.project.compositions.length, 1);
  assert.equal(
    e.dispatch({
      type: "clip.place",
      mode: "overwrite",
      trackId: "V1",
      clip: piece("new", 3),
      at: S,
    }).ok,
    true,
  );
  assert.deepEqual(range(e, "one"), { start: 0, end: S });
  assert.equal(e.query().clips.has("two"), false);
  assert.equal(e.document.project.compositions, undefined);
  assert.deepEqual(range(e, "music"), { start: 4 * S, end: 5 * S });
});

test("append and roll", () => {
  const e = createEditor({ document: document() });
  e.dispatch({
    type: "clip.place",
    mode: "append",
    trackId: "V1",
    clip: piece("tail"),
    at: 0,
  });
  assert.deepEqual(range(e, "tail"), { start: 4 * S, end: 5 * S });
  const rolled = e.dispatch({
    type: "clip.roll",
    leftId: "one",
    rightId: "two",
    at: 3 * S,
  });
  assert.equal(rolled.ok, true, rolled.error?.message);
  assert.deepEqual(range(e, "one"), { start: 0, end: 3 * S });
  assert.deepEqual(range(e, "two"), { start: 3 * S, end: 4 * S });
  const apart = e.dispatch({
    type: "clip.roll",
    leftId: "one",
    rightId: "tail",
    at: 3 * S,
  });
  assert.equal(apart.error.code, "not_adjacent");
});

test("ripple edits reach sync-locked tracks, and a locked or cut one refuses", () => {
  const e = createEditor({ document: document() });
  e.dispatch({ type: "track.metadata", id: "A1", patch: { syncLock: true } });
  assert.equal(
    e.dispatch({
      type: "clip.trim",
      id: "one",
      edge: "end",
      at: S,
      ripple: true,
    }).ok,
    true,
  );
  assert.deepEqual(range(e, "two"), { start: S, end: 3 * S });
  assert.deepEqual(range(e, "music"), { start: 3 * S, end: 4 * S });
  e.undo();
  e.dispatch({ type: "track.metadata", id: "A1", patch: { locked: true } });
  const locked = e.dispatch({
    type: "clip.trim",
    id: "one",
    edge: "end",
    at: S,
    ripple: true,
  });
  assert.equal(locked.error.code, "locked");
  e.dispatch({ type: "track.metadata", id: "A1", patch: { locked: false } });
  const across = e.dispatch({
    type: "clip.trim",
    id: "two",
    edge: "end",
    at: 3 * S,
    ripple: true,
  });
  assert.equal(across.ok, true);
  e.undo();
  e.dispatch({ type: "clip.move", id: "music", at: 3.5 * S });
  const conflict = e.dispatch({
    type: "clip.trim",
    id: "two",
    edge: "end",
    at: 3 * S,
    ripple: true,
  });
  assert.equal(conflict.error.code, "sync_conflict");
});

test("a ripple trim and a ripple retime refuse content of a sync track in the time that closes", () => {
  const e = createEditor({ document: document() });
  e.dispatch({ type: "track.metadata", id: "A1", patch: { syncLock: true } });
  e.dispatch({
    type: "clip.trim",
    id: "music",
    edge: "end",
    at: 4.5 * S,
  });
  const shorter = [
    { type: "clip.trim", id: "two", edge: "end", at: 3 * S, ripple: true },
    { type: "clip.retime", id: "two", duration: S, ripple: true },
  ];
  for (const command of shorter) {
    assert.equal(e.dispatch(command).ok, true, command.type);
    e.undo();
  }
  e.dispatch({ type: "clip.move", id: "music", at: 3.25 * S });
  const before = e.document;
  for (const command of shorter) {
    const refused = e.dispatch(command);
    assert.equal(refused.ok, false, command.type);
    assert.equal(refused.error.code, "sync_conflict", command.type);
    assert.equal(e.document, before);
  }
});

test("slip, slide, and retime are single undoable commands that respect locks", () => {
  const e = createEditor({ document: document() });
  const source = (id) => e.query().clips.get(id).clip.source_range;
  assert.equal(
    e.dispatch({ type: "clip.slip", id: "two", delta: S / 2 }).ok,
    true,
  );
  assert.deepEqual(source("two"), { start: 2.5 * S, end: 4.5 * S });
  assert.deepEqual(range(e, "two"), { start: 2 * S, end: 4 * S });
  const refused = e.dispatch({ type: "clip.slip", id: "one", delta: -1 });
  assert.equal(refused.ok, false);
  assert.equal(refused.error.code, "outside_source");
  assert.equal(
    e.dispatch({ type: "clip.slide", id: "two", delta: -S / 2 }).ok,
    true,
  );
  assert.deepEqual(range(e, "one"), { start: 0, end: 1.5 * S });
  assert.deepEqual(range(e, "two"), { start: 1.5 * S, end: 3.5 * S });
  e.undo();
  assert.deepEqual(range(e, "one"), { start: 0, end: 2 * S });
  e.dispatch({ type: "track.metadata", id: "A1", patch: { syncLock: true } });
  e.dispatch({
    type: "marker.add",
    marker: {
      id: "m",
      time: 4 * S,
      end: 5 * S,
      name: "Music",
      color: "#ffcc00",
    },
  });
  assert.equal(
    e.dispatch({
      type: "clip.retime",
      id: "two",
      duration: 4 * S,
      ripple: true,
      keyframes: "stretch",
    }).ok,
    true,
  );
  assert.deepEqual(range(e, "two"), { start: 2 * S, end: 6 * S });
  assert.deepEqual(range(e, "music"), { start: 6 * S, end: 7 * S });
  assert.deepEqual(
    e.document.metadata.markers.map(({ time, end }) => [time, end]),
    [[6 * S, 7 * S]],
  );
  e.undo();
  assert.deepEqual(range(e, "two"), { start: 2 * S, end: 4 * S });
  e.dispatch({ type: "track.metadata", id: "V1", patch: { locked: true } });
  for (const command of [
    { type: "clip.slip", id: "two", delta: 1 },
    { type: "clip.slide", id: "two", delta: 1 },
    { type: "clip.retime", id: "two", duration: S },
  ]) {
    const result = e.dispatch(command);
    assert.equal(result.ok, false, command.type);
    assert.equal(result.error.code, "locked", command.type);
  }
});

test("a clip takes a time curve, which a retime scales with the clip", () => {
  const e = createEditor({ document: document() });
  const rate = { num: 30, den: 1 };
  const key = (time, source_time, interpolation = { type: "linear" }) => ({
    time,
    source_time,
    interpolation,
  });
  const curve = {
    type: "curve",
    keyframes: [
      key(2 * S, 2 * S, { type: "value_bezier", leave: 70000, arrive: 9000 }),
      key(3 * S, 4 * S),
      key(4 * S, 3 * S),
    ],
  };
  const clip = () => e.query().clips.get("two").clip;
  assert.equal(
    e.dispatch({ type: "clip.update", id: "two", patch: { time_map: curve } })
      .ok,
    true,
  );
  assert.deepEqual(clip().time_map, curve);
  assert.equal(clipSourceTime(clip(), 3 * S, rate), 4 * S - 1);
  assert.equal(clipSourceTime(clip(), 3.5 * S, rate), 3.5 * S);
  const short = e.dispatch({
    type: "clip.update",
    id: "two",
    patch: { time_map: { ...curve, keyframes: curve.keyframes.slice(0, 1) } },
  });
  assert.equal(short.ok, false);
  assert.deepEqual(clip().time_map, curve);

  const before = clip();
  assert.equal(
    e.dispatch({ type: "clip.retime", id: "two", duration: 4 * S }).ok,
    true,
  );
  assert.deepEqual(range(e, "two"), { start: 2 * S, end: 6 * S });
  assert.deepEqual(
    clip().time_map.keyframes.map((k) => [k.time, k.source_time]),
    [
      [2 * S, 2 * S],
      [4 * S, 4 * S],
      [6 * S, 3 * S],
    ],
  );
  for (let elapsed = 0; elapsed < 2 * S; elapsed += 997)
    assert.equal(
      clipSourceTime(clip(), 2 * S + 2 * elapsed, rate),
      clipSourceTime(before, 2 * S + elapsed, rate),
      `${elapsed}`,
    );
  e.undo();
  assert.deepEqual(clip().time_map, curve);

  const reversed = e.dispatch({
    type: "clip.retime",
    id: "two",
    duration: 2 * S,
    reverse: true,
  });
  assert.equal(reversed.ok, false);
  assert.equal(reversed.error.code, "unsupported_time_map");
  const collapsed = e.dispatch({ type: "clip.retime", id: "two", duration: 1 });
  assert.equal(collapsed.ok, false);
  assert.equal(collapsed.error.code, "collapsed_time_map");
  for (const delta of [-1, 1]) {
    const slipped = e.dispatch({ type: "clip.slip", id: "two", delta });
    assert.equal(slipped.ok, false, `${delta}`);
    assert.equal(slipped.error.code, "outside_source", `${delta}`);
  }
  e.dispatch({
    type: "clip.update",
    id: "two",
    patch: { source_range: { start: S, end: 4 * S } },
  });
  assert.equal(
    e.dispatch({ type: "clip.slip", id: "two", delta: -S }).ok,
    true,
  );
  assert.deepEqual(
    clip().time_map.keyframes.map((k) => k.source_time),
    [S, 3 * S, 2 * S],
  );
  assert.deepEqual(clip().source_range, { start: S, end: 4 * S });
});

test("markers are edited by id and validated", () => {
  const e = createEditor({ document: document() });
  assert.equal(
    e.dispatch({
      type: "marker.add",
      marker: { id: "a", time: S, name: "Cut" },
    }).ok,
    true,
  );
  assert.equal(
    e.dispatch({
      type: "marker.add",
      marker: { id: "a", time: S, name: "Again" },
    }).ok,
    false,
  );
  assert.equal(
    e.dispatch({ type: "marker.update", id: "a", patch: { end: S / 2 } }).ok,
    false,
    "a range must end after it starts",
  );
  assert.equal(
    e.dispatch({
      type: "marker.update",
      id: "a",
      patch: { note: "Tighten", done: true, end: 2 * S },
    }).ok,
    true,
  );
  assert.deepEqual(e.document.metadata.markers, [
    { id: "a", time: S, name: "Cut", note: "Tighten", done: true, end: 2 * S },
  ]);
  assert.equal(e.dispatch({ type: "marker.remove", id: "a" }).ok, true);
  assert.equal(e.dispatch({ type: "marker.remove", id: "a" }).ok, false);
});

test("the timeline index lists clips and markers in time order, once per document", async () => {
  const { timelineIndex } = await import("../dist/index.js");
  const e = createEditor({ document: document() });
  e.dispatch({
    type: "marker.add",
    marker: { id: "m", time: 2 * S, end: 3 * S, name: "Beat", note: "hit" },
  });
  const index = timelineIndex(e.document);
  assert.deepEqual(
    index.map(({ kind, id, start, end }) => [kind, id, start, end]),
    [
      ["clip", "one", 0, 2 * S],
      ["marker", "m", 2 * S, 3 * S],
      ["clip", "two", 2 * S, 4 * S],
      ["clip", "music", 4 * S, 5 * S],
    ],
  );
  assert.equal(timelineIndex(e.document), index);
  e.dispatch({ type: "clip.slide", id: "two", delta: -S / 2 });
  assert.notEqual(timelineIndex(e.document), index);
});

test("the timeline index builds in time linear in the clips", async () => {
  const { timelineIndex } = await import("../dist/index.js");
  // Over three tracks, the third half as long; at 10,000 a track holds 4,000 of the most 4,096.
  const withClips = (count) => {
    const tracks = [0, 1, 2].map((t) => ({
      id: `V${t}`,
      name: `Video ${t}`,
      kind: "video",
      clips: Array.from({ length: (t < 2 ? 2 : 1) * (count / 5) }, (_, i) => ({
        id: `c${t}-${i}`,
        source_id: "v",
        timeline_range: { start: i * S, end: (i + 1) * S },
        source_range: { start: 0, end: S },
      })),
    }));
    return createDocument({ ...document().project, timeline: { tracks } });
  };
  const index = timelineIndex(withClips(10_000));
  assert.equal(index.length, 10_000);
  // The index is cached per document object, so each run builds one for a shallow copy.
  await assertScalesBelow("the timeline index", 1_250, withClips, (built) =>
    timelineIndex({ ...built }),
  );
});

test("keyframe edits keep their order and fall back to a constant", async () => {
  const {
    moveKeyframe,
    removeKeyframe,
    setInterpolation,
    setHandles,
    setKeyframeValue,
    handlesOf,
    EASINGS,
  } = await import("../dist/index.js");
  const value = {
    mode: "keyframes",
    keyframes: [
      { time: 0, value: 0, interpolation: { type: "linear" } },
      { time: 10, value: 1, interpolation: { type: "linear" } },
      { time: 20, value: 0.5, interpolation: { type: "hold" } },
    ],
  };
  const moved = moveKeyframe(value, 10, 25);
  assert.equal(moved.time, 19);
  assert.deepEqual(
    moved.value.keyframes.map((k) => k.time),
    [0, 19, 20],
  );
  assert.throws(() => moveKeyframe(value, 5, 6), /no keyframe at 5/);
  const eased = setInterpolation(value, 0, EASINGS.ease_in_out);
  assert.deepEqual(eased.keyframes[0].interpolation, EASINGS.ease_in_out);
  assert.deepEqual(
    setHandles(value, 10, { x1: 1.2, y1: 2, x2: 0.9, y2: -0.5 }).keyframes[1]
      .interpolation,
    { type: "cubic_bezier", x1: 1.2, y1: 2, x2: 0.9, y2: -0.5 },
  );
  for (const handles of [
    { x1: -1, y1: 2, x2: 3, y2: -0.5 },
    { x1: 1.2, y1: 0, x2: 0.2, y2: 1 },
    { x1: 0.2, y1: Number.NaN, x2: 0.8, y2: 1 },
  ])
    assert.throws(() => setHandles(value, 10, handles), {
      name: "EditorError",
      code: "invalid_curve",
    });
  assert.equal(setKeyframeValue(value, 20, 0.75).keyframes[2].value, 0.75);
  assert.deepEqual(handlesOf({ type: "linear" }), {
    x1: 1 / 3,
    y1: 1 / 3,
    x2: 2 / 3,
    y2: 2 / 3,
  });
  assert.equal(handlesOf({ type: "hold" }), null);
  const curve = {
    type: "value_bezier",
    x1: 0.25,
    leave: 1,
    x2: 0.5,
    arrive: -3,
  };
  assert.deepEqual(handlesOf(curve, 2, 4), {
    x1: 0.25,
    y1: 0.5,
    x2: 0.5,
    y2: -0.5,
  });
  assert.deepEqual(
    handlesOf({ type: "value_bezier", leave: 1, arrive: -2 }, 0, 4),
    { x1: 1 / 3, y1: 0.25, x2: 2 / 3, y2: 0.5 },
  );
  assert.equal(handlesOf(curve, 2, 2), null);
  assert.equal(handlesOf(curve), null);
  assert.equal(handlesOf({ type: "steps", count: 4 }, 0, 1), null);
  assert.equal(handlesOf({ type: "points", points: [] }, 0, 1), null);
  let last = value;
  for (const time of [0, 10]) last = removeKeyframe(last, time);
  assert.deepEqual(removeKeyframe(last, 20), { mode: "constant", value: 0.5 });
  assert.deepEqual(
    value.keyframes.map((k) => k.time),
    [0, 10, 20],
  );
});

test("keyframe edits keep what a value does outside its keyframes", async () => {
  const {
    moveKeyframe,
    removeKeyframe,
    setInterpolation,
    setHandles,
    setKeyframeValue,
  } = await import("../dist/index.js");
  const value = {
    mode: "keyframes",
    keyframes: [
      { time: 0, value: 0, interpolation: { type: "linear" } },
      { time: 10, value: 1, interpolation: { type: "linear" } },
      { time: 20, value: 0.5, interpolation: { type: "hold" } },
    ],
    before: "ping_pong",
    after: "repeat",
  };
  const edits = [
    moveKeyframe(value, 10, 12).value,
    removeKeyframe(value, 10),
    setInterpolation(value, 0, { type: "hold" }),
    setHandles(value, 0, { x1: 0.25, y1: 0, x2: 0.75, y2: 1 }),
    setKeyframeValue(value, 20, 0.75),
  ];
  for (const edited of edits) {
    assert.equal(edited.before, "ping_pong");
    assert.equal(edited.after, "repeat");
  }
});

test("a ripple delete of a dissolve's incoming clip closes only its own time, markers too", () => {
  const e = createEditor({ document: document() });
  e.dispatch({ type: "track.metadata", id: "A1", patch: { syncLock: true } });
  const added = e.dispatch({
    type: "transition.add",
    trackId: "V1",
    fromId: "one",
    toId: "two",
    duration: S / 4,
    effect: { id: "alpha2.transition.fade", version: 1 },
  });
  assert.equal(added.ok, true, added.error?.message);
  const { end } = range(e, "two");
  assert.equal(
    e.dispatch({
      type: "clip.place",
      mode: "overwrite",
      trackId: "V1",
      clip: piece("three"),
      at: end,
    }).ok,
    true,
  );
  e.dispatch({
    type: "metadata.update",
    patch: { markers: [{ id: "m", time: 5 * S, name: "After" }] },
  });
  const { start } = range(e, "two");
  assert.equal(start, 1.75 * S);
  const deleted = e.dispatch({ type: "clip.delete", id: "two", ripple: true });
  assert.equal(deleted.ok, true, deleted.error?.message);
  const closed = end - 2 * S;
  assert.deepEqual(range(e, "three"), { start: 2 * S, end: 3 * S });
  assert.deepEqual(range(e, "music"), {
    start: 4 * S - closed,
    end: 5 * S - closed,
  });
  assert.deepEqual(
    e.document.metadata.markers.map((m) => m.time),
    [5 * S - closed],
  );
});

test("a marker in the time a ripple closes refuses the edit instead of landing on what moves in", () => {
  const three = () => {
    const e = createEditor({ document: document() });
    e.dispatch({ type: "track.metadata", id: "A1", patch: { syncLock: true } });
    e.dispatch({ type: "clip.delete", id: "music" });
    assert.equal(
      e.dispatch({
        type: "clip.place",
        mode: "append",
        trackId: "V1",
        clip: piece("three", 2),
        at: 0,
      }).ok,
      true,
    );
    return e;
  };
  const marked = (marker) => {
    const e = three();
    e.dispatch({ type: "marker.add", marker: { name: "M", ...marker } });
    return e;
  };
  for (const [marker, id] of [
    [{ id: "m", time: S }, "one"],
    [{ id: "m", time: 3 * S }, "two"],
    [{ id: "m", time: 1.5 * S, end: 3 * S }, "two"],
    [{ id: "m", time: 3 * S, end: 5 * S }, "two"],
  ]) {
    const e = marked(marker);
    const before = e.document;
    const refused = e.dispatch({ type: "clip.delete", id, ripple: true });
    assert.equal(refused.ok, false, JSON.stringify(marker));
    assert.equal(refused.error.code, "sync_conflict");
    assert.equal(refused.error.entityId, "m");
    assert.equal(e.document, before);
  }
  const e = three();
  e.dispatch({
    type: "metadata.update",
    patch: {
      markers: [
        { id: "a", time: S, end: 2 * S, name: "A" },
        { id: "b", time: 4 * S, name: "B" },
        { id: "c", time: 4.5 * S, end: 5 * S, name: "C" },
      ],
    },
  });
  const deleted = e.dispatch({ type: "clip.delete", id: "two", ripple: true });
  assert.equal(deleted.ok, true, deleted.error?.message);
  assert.deepEqual(
    e.document.metadata.markers.map(({ time, end }) => [time, end]),
    [
      [S, 2 * S],
      [2 * S, undefined],
      [2.5 * S, 3 * S],
    ],
  );
  const trimmed = marked({ id: "m", time: 3.5 * S });
  const trim = trimmed.dispatch({
    type: "clip.trim",
    id: "two",
    edge: "end",
    at: 3 * S,
    ripple: true,
  });
  assert.equal(trim.ok, false);
  assert.equal(trim.error.code, "sync_conflict");
});

test("a placed copy of a clip, or a clip a new track brings, edits its own copy of a composition", () => {
  const effect = { id: "alpha2.effect.invert", version: 1, params: {} };
  const stackOf = (e, id) =>
    e.document.project.compositions
      .find((c) => c.id === e.query().clips.get(id).clip.composition.id)
      .nodes.filter((n) => n.op.type === "effect")
      .map((n) => n.id);
  for (const mode of ["insert", "overwrite", "append"]) {
    const e = createEditor({ document: document() });
    e.dispatch({ type: "effect.add", id: "one", instanceId: "a", effect });
    const original = e.query().clips.get("one").clip;
    const placed = e.dispatch({
      type: "clip.place",
      mode,
      trackId: "V1",
      clip: { ...original, id: "copy" },
      at: 6 * S,
    });
    assert.equal(placed.ok, true, placed.error?.message);
    const copy = e.query().clips.get("copy").clip.composition.id;
    assert.notEqual(copy, original.composition.id, mode);
    assert.equal(
      e.dispatch({ type: "effect.add", id: "copy", instanceId: "b", effect })
        .ok,
      true,
    );
    assert.deepEqual(stackOf(e, "one"), ["a"], mode);
    assert.deepEqual(stackOf(e, "copy"), ["a", "b"], mode);
  }
  const e = createEditor({ document: document() });
  e.dispatch({ type: "effect.add", id: "one", instanceId: "a", effect });
  const original = e.query().clips.get("one").clip;
  const added = e.dispatch({
    type: "track.add",
    track: {
      id: "V2",
      name: "Copies",
      kind: "video",
      clips: [
        { ...original, id: "first" },
        {
          ...original,
          id: "second",
          timeline_range: { start: 3 * S, end: 5 * S },
        },
      ],
    },
  });
  assert.equal(added.ok, true, added.error?.message);
  const ids = ["one", "first", "second"].map(
    (id) => e.query().clips.get(id).clip.composition.id,
  );
  assert.equal(new Set(ids).size, 3);
});

test("a ripple that reaches every track moves markers and timeline data with it", () => {
  const single = document();
  const project = {
    ...single.project,
    timeline: { tracks: [single.project.timeline.tracks[0]] },
    data: [
      {
        id: "level",
        kind: "scalars",
        anchor: { type: "timeline" },
        channels: ["level"],
        interpolation: "hold",
        times: [0, 3 * S],
        values: [0.25, 0.75],
      },
    ],
  };
  const e = createEditor({ document: createDocument(project) });
  e.dispatch({
    type: "metadata.update",
    patch: { markers: [{ id: "m", time: 3 * S, name: "After" }] },
  });
  const deleted = e.dispatch({ type: "clip.delete", id: "one", ripple: true });
  assert.equal(deleted.ok, true, deleted.error?.message);
  assert.deepEqual(
    e.document.metadata.markers.map((m) => m.time),
    [S],
  );
  assert.deepEqual(e.document.project.data[0].times, [0, S]);
});

const SINGLE = [
  ["a", 0, 4],
  ["b", 4, 6],
  ["c", 6, 10],
];
function exporting(exportRange, lock = true) {
  const clips = SINGLE.map(([id, start, end]) => ({
    id,
    source_id: "v",
    timeline_range: { start: start * S, end: end * S },
    source_range: { start: 0, end: (end - start) * S },
  }));
  const single = document();
  const e = createEditor({
    document: createDocument({
      ...single.project,
      timeline: {
        tracks: [
          { id: "V1", name: "V", kind: "video", clips },
          { id: "V2", name: "W", kind: "video", clips: [] },
        ],
      },
    }),
  });
  if (lock)
    e.dispatch({ type: "track.metadata", id: "V2", patch: { syncLock: true } });
  const [start, end] = exportRange;
  const set = e.dispatch({
    type: "metadata.update",
    patch: { exportRange: { start: start * S, end: end * S } },
  });
  assert.equal(set.ok, true, set.error?.message);
  return e;
}
const exported = (e) => {
  const range = e.document.metadata.exportRange;
  return range && [range.start / S, range.end / S];
};

test("the export range follows a ripple that reaches every track", () => {
  const closing = { type: "clip.delete", id: "b", ripple: true };
  const opening = {
    type: "clip.trim",
    id: "b",
    edge: "end",
    at: 7 * S,
    ripple: true,
  };
  for (const [name, before, command, after] of [
    ["after the closed time", [6, 10], closing, [4, 8]],
    ["before the closed time", [1, 4], closing, [1, 4]],
    ["around the closed time", [3, 7], closing, [3, 5]],
    ["inside the closed time", [4.5, 5.5], closing, null],
    ["over its start", [5, 8], closing, [4, 6]],
    ["over its end", [2, 5], closing, [2, 4]],
    ["after the opened time", [6, 10], opening, [7, 11]],
    ["around the opened time", [5, 8], opening, [5, 9]],
    ["up to the opened time", [2, 6], opening, [2, 6]],
  ]) {
    const e = exporting(before);
    const result = e.dispatch(command);
    assert.equal(result.ok, true, `${name}: ${result.error?.message}`);
    assert.deepEqual(exported(e), after, name);
    e.undo();
    assert.deepEqual(exported(e), before, name);
  }
  const alone = exporting([6, 10], false);
  alone.dispatch(closing);
  assert.deepEqual(exported(alone), [6, 10]);
});

test("a ripple that leaves a track behind moves neither markers nor timeline data", () => {
  const three = document();
  const project = {
    ...three.project,
    timeline: {
      tracks: [
        ...three.project.timeline.tracks,
        { id: "A2", name: "More", kind: "audio", clips: [] },
      ],
    },
  };
  const e = createEditor({ document: createDocument(project) });
  e.dispatch({ type: "track.metadata", id: "A1", patch: { syncLock: true } });
  e.dispatch({
    type: "metadata.update",
    patch: { markers: [{ id: "m", time: 3 * S, name: "After" }] },
  });
  e.dispatch({ type: "clip.delete", id: "one", ripple: true });
  assert.deepEqual(range(e, "two"), { start: 0, end: 2 * S });
  assert.deepEqual(
    e.document.metadata.markers.map((m) => m.time),
    [3 * S],
  );
});

test("linked picture and sound are deleted with one command under sync locks", () => {
  const e = createEditor({ document: document() });
  const linked = {
    ...piece("sound", 2),
    source_id: "a",
  };
  for (const command of [
    { type: "clip.insert", trackId: "A1", clip: linked },
    { type: "track.metadata", id: "A1", patch: { syncLock: true } },
    { type: "track.metadata", id: "V1", patch: { syncLock: true } },
    {
      type: "metadata.update",
      patch: { markers: [{ id: "m", time: 3 * S, name: "After" }] },
    },
  ])
    assert.equal(e.dispatch(command).ok, true);
  const before = e.document;
  const deleted = e.dispatch({
    type: "clips.delete",
    ids: ["one", "sound"],
    ripple: true,
  });
  assert.equal(deleted.ok, true, deleted.error?.message);
  assert.deepEqual(range(e, "two"), { start: 0, end: 2 * S });
  assert.deepEqual(range(e, "music"), { start: 2 * S, end: 3 * S });
  assert.equal(e.document.metadata.markers[0].time, S);
  e.undo();
  assert.equal(e.document, before);
  const unknown = e.canExecute({ type: "clips.delete", ids: ["one", "none"] });
  assert.equal(unknown.error.code, "invalid_command");
  assert.equal(unknown.error.entityId, "none");
  assert.equal(e.dispatch({ type: "clips.delete", ids: [] }).ok, true);
  assert.equal(e.document, before);
});

test("markers follow every range a deleted selection closes", () => {
  const selection = (time) => {
    const e = createEditor({ document: document() });
    assert.equal(e.dispatch({ type: "track.remove", id: "A1" }).ok, true);
    for (const [id, at] of [
      ["three", 4 * S],
      ["four", 5 * S],
    ])
      assert.equal(
        e.dispatch({
          type: "clip.insert",
          trackId: "V1",
          clip: { ...piece(id), timeline_range: { start: at, end: at + S } },
        }).ok,
        true,
      );
    e.dispatch({
      type: "metadata.update",
      patch: { markers: [{ id: "m", time, name: "M" }] },
    });
    const result = e.dispatch({
      type: "clips.delete",
      ids: ["three", "one"],
      ripple: true,
    });
    return { result, markers: e.document.metadata.markers };
  };
  assert.equal(selection(5 * S).markers[0].time, 2 * S);
  assert.equal(selection(3 * S).markers[0].time, S);
  const inside = selection(4.5 * S);
  assert.equal(inside.result.error?.code, "sync_conflict");
  assert.equal(inside.markers[0].time, 4.5 * S);
});

test("a range that ends where time is inserted keeps its length, as data and as a marker", () => {
  const raw = structuredClone(document().project);
  raw.data = [
    {
      id: "chapters",
      kind: "intervals",
      anchor: { type: "timeline" },
      intervals: [
        { start: 0, end: 2 * S },
        { start: 2 * S, end: 4 * S },
      ],
    },
  ];
  const e = createEditor({ document: createDocument(raw) });
  e.dispatch({ type: "track.metadata", id: "A1", patch: { syncLock: true } });
  e.dispatch({
    type: "metadata.update",
    patch: {
      markers: [
        { id: "m0", time: 0, end: 2 * S, name: "First shot" },
        { id: "m1", time: 2 * S, end: 4 * S, name: "Second shot" },
      ],
    },
  });
  const placed = e.dispatch({
    type: "clip.place",
    mode: "insert",
    trackId: "V1",
    clip: piece("new"),
    at: 2 * S,
  });
  assert.equal(placed.ok, true, placed.error?.message);
  assert.deepEqual(range(e, "one"), { start: 0, end: 2 * S });
  assert.deepEqual(
    e.document.project.data[0].intervals.map((i) => [i.start / S, i.end / S]),
    [
      [0, 2],
      [3, 5],
    ],
  );
  assert.deepEqual(
    e.document.metadata.markers.map((m) => [m.time / S, m.end / S]),
    [
      [0, 2],
      [3, 5],
    ],
  );
});

test("every row of the timeline index carries an id its commands take", async () => {
  const { timelineIndex } = await import("../dist/index.js");
  const project = document().project;
  const cue = (start, text) => ({
    timeline_range: { start: start * S, end: (start + 1) * S },
    text,
  });
  const e = createEditor({
    document: createDocument({
      ...project,
      timeline: {
        tracks: [
          ...project.timeline.tracks,
          {
            id: "subs",
            name: "Subtitles",
            kind: "caption",
            captions: { cues: [cue(1, "one"), cue(3, "two")] },
          },
        ],
      },
    }),
  });
  for (const command of [
    { type: "marker.add", marker: { id: "m", time: S, name: "Beat" } },
    {
      type: "transition.add",
      trackId: "V1",
      fromId: "one",
      toId: "two",
      duration: S / 2,
      effect: { id: "alpha2.transition.fade", version: 1 },
    },
  ]) {
    const done = e.dispatch(command);
    assert.equal(done.ok, true, done.error?.message);
  }
  const remove = {
    clip: ({ id }) => ({ type: "clip.delete", id }),
    marker: ({ id }) => ({ type: "marker.remove", id }),
    transition: ({ id, trackId }) => ({
      type: "transition.remove",
      trackId,
      instanceId: id,
    }),
    caption: ({ id, trackId }) => ({
      type: "cue.remove",
      trackId,
      instanceId: id,
    }),
  };
  const rows = timelineIndex(e.document);
  const refused = rows.flatMap((row) => {
    const result = e.canExecute(remove[row.kind](row));
    return result.ok ? [] : [`${row.kind} ${row.id}: ${result.error.message}`];
  });
  assert.deepEqual(refused, []);
  const joined = rows.find((row) => row.kind === "transition");
  assert.deepEqual([joined.from, joined.to], ["one", "two"]);

  const captions = () =>
    timelineIndex(e.document)
      .filter((row) => row.kind === "caption")
      .map((row) => [row.name, row.id]);
  const before = captions();
  const earlier = e.dispatch({
    type: "cue.add",
    trackId: "subs",
    instanceId: "zero",
    cue: cue(0, "zero"),
  });
  assert.equal(earlier.ok, true, earlier.error?.message);
  assert.deepEqual(captions().slice(1), before);
});
