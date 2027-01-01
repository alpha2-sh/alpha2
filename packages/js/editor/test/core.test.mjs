import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { Worker } from "node:worker_threads";
import {
  createDocument,
  createEmptyDocument,
  createEditor,
  serializeDocument,
  parseDocument,
  EditorError,
  frameStart,
  frameAt,
  effectStack,
  compileEditorDocument,
  executeCommand,
  indexDocument,
  programEnd,
} from "../dist/index.js";
import { projectEnd, validateProject } from "alpha2/project";
import { assertScalesBelow, minOf } from "../../../../scripts/lib/timing.mjs";
const fixture = async (name) =>
  JSON.parse(
    await readFile(new URL(`./fixtures/${name}.json`, import.meta.url), "utf8"),
  );
const simple = () =>
  createDocument({
    schema_version: 1,
    id: "p",
    name: "Test",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30000, den: 1001 },
      sample_rate: 48000,
    },
    sources: [{ id: "s", kind: "video", locator: "test://s" }],
    timeline: {
      tracks: [
        {
          id: "t",
          name: "Video",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "s",
              timeline_range: { start: 0, end: 1200000 },
              source_range: { start: 0, end: 1200000 },
              time_map: { type: "forward" },
            },
          ],
        },
        { id: "other", name: "Other", kind: "video", clips: [] },
      ],
    },
  });
for (const name of [
  "host-parity-project",
  "host-parity-complex-project",
  "host-shared-source-export-project",
  "host-audio-export-project",
])
  test(`raw round trip preserves every engine field: ${name}`, async () => {
    const raw = await fixture(name);
    assert.deepEqual(
      parseDocument(serializeDocument(createDocument(raw))).project,
      raw,
    );
  });
test("frame boundaries invert exactly at NTSC rates and reject unsafe arithmetic", () => {
  for (const fps of [
    { num: 30000, den: 1001 },
    { num: 60000, den: 1001 },
  ])
    for (const i of [0, 1, 2, 1000, 1000000]) {
      const tick = frameStart(i, fps);
      assert.equal(frameAt(tick, fps), i);
      if (i) assert.equal(frameAt(tick - 1, fps), i - 1);
    }
  assert.throws(
    () => frameStart(Number.MAX_SAFE_INTEGER, { num: 1, den: 1 }),
    RangeError,
  );
});
test("commands share constraints, are atomic and preserve untouched branch identity", () => {
  const e = createEditor({ document: simple() });
  const other = e.document.project.timeline.tracks[1];
  const before = e.document;
  const bad = {
    type: "transaction",
    commands: [
      { type: "clip.move", id: "c", at: 120000 },
      { type: "clip.move", id: "missing", at: 0 },
    ],
  };
  assert.equal(e.canExecute(bad).ok, false);
  assert.equal(e.dispatch(bad).ok, false);
  assert.equal(e.document, before);
  assert.equal(e.getSnapshot().canUndo, false);
  assert.equal(e.dispatch({ type: "clip.move", id: "c", at: 120000 }).ok, true);
  assert.equal(e.document.project.timeline.tracks[1], other);
  assert.equal(e.undo(), true);
  assert.equal(e.document, before);
  assert.equal(e.redo(), true);
});
test("gesture updates use fixed base, cancel and stale commits cannot overwrite", () => {
  const e = createEditor({ document: simple() });
  const before = e.document;
  const g = e.beginGesture();
  let notified = 0;
  const off = e.subscribe(() => notified++);
  g.update({ type: "clip.move", id: "c", at: 120000 });
  g.update({ type: "clip.move", id: "c", at: 240000 });
  assert.equal(e.document, before);
  assert.equal(notified, 2);
  assert.equal(e.getSnapshot().draft, g.candidate);
  assert.equal(
    e.draft.project.timeline.tracks[0].clips[0].timeline_range.start,
    240000,
  );
  assert.equal(e.getSnapshot().canUndo, false);
  assert.equal(g.update({ type: "clip.move", id: "c", at: -5 }).ok, false);
  assert.equal(e.draft, g.candidate);
  assert.equal(g.commit(), true);
  off();
  assert.equal(e.getSnapshot().draft, e.document);
  assert.equal(e.query().clips.get("c").clip.timeline_range.start, 240000);
  e.undo();
  assert.equal(e.document, before);
  const stale = e.beginGesture();
  stale.update({ type: "clip.move", id: "c", at: 900 });
  e.dispatch({ type: "project.update", patch: { name: "New" } });
  assert.equal(stale.commit(), false);
  assert.equal(e.document.project.name, "New");
  assert.equal(e.draft, e.document);
  const cancel = e.beginGesture();
  cancel.update({ type: "clip.move", id: "c", at: 8 });
  assert.notEqual(e.draft, e.document);
  cancel.cancel();
  assert.equal(e.getSnapshot().draft, e.document);
  assert.equal(cancel.commit(), false);
  assert.equal(e.cancelGesture(), false);
  const torn = e.beginGesture();
  torn.update({ type: "clip.move", id: "c", at: 16 });
  assert.equal(e.cancelGesture(), true);
  assert.equal(e.draft, e.document);
  assert.equal(torn.commit(), false);
  assert.equal(e.cancelGesture(), false);
});
test("clearHistory forgets undo and redo and keeps the document, generation, selection, clipboard and gesture", () => {
  const e = createEditor({ document: simple() });
  e.dispatch({ type: "project.update", patch: { name: "One" } });
  e.dispatch({ type: "project.update", patch: { name: "Two" } });
  e.undo();
  e.select(["c"]);
  e.copy();
  const gesture = e.beginGesture();
  gesture.update({ type: "clip.move", id: "c", at: 240000 });
  const before = e.getSnapshot();
  let heard = 0;
  const off = e.subscribe(() => heard++);
  e.clearHistory();
  off();
  const after = e.getSnapshot();
  assert.equal(heard, 1);
  assert.equal(after.canUndo, false);
  assert.equal(after.canRedo, false);
  assert.equal(after.document, before.document);
  assert.equal(after.revision, before.revision);
  assert.equal(after.generation, before.generation);
  assert.deepEqual(after.selection, ["c"]);
  assert.equal(gesture.commit(), true);
  assert.equal(e.query().clips.get("c").clip.timeline_range.start, 240000);
  assert.equal(e.undo(), true);
  assert.equal(e.undo(), false);
  e.redo();
  const pasting = e.document;
  assert.equal(e.paste(3_600_000).ok, true);
  assert.notEqual(e.document, pasting);
  e.clearHistory();
  heard = 0;
  const quiet = e.subscribe(() => heard++);
  e.clearHistory();
  quiet();
  assert.equal(heard, 0);
});
test("a gesture checks its moves by the project's rules and validates in full when it commits", () => {
  const e = createEditor({ document: simple() });
  const before = e.document;
  const g = e.beginGesture();
  assert.equal(
    g.update({ type: "track.metadata", id: "t", patch: { height: NaN } }).ok,
    true,
  );
  assert.equal(g.commit(), false);
  assert.equal(e.document, before);
  assert.equal(e.draft, e.document);
  assert.equal(
    e.dispatch({ type: "track.metadata", id: "t", patch: { height: NaN } }).ok,
    false,
  );
  const h = e.beginGesture();
  assert.equal(h.update({ type: "clip.move", id: "c", at: -5 }).ok, false);
  h.cancel();
});
test("a frozen document compiles once, serializing its key on first read", () => {
  const e = createEditor({ document: simple() });
  const compiled = compileEditorDocument(e.document);
  assert.equal(compileEditorDocument(e.document), compiled);
  assert.equal(compiled.revisionKey, JSON.stringify(e.document.project));
  e.dispatch({ type: "track.metadata", id: "t", patch: { enabled: false } });
  const hidden = compileEditorDocument(e.document);
  assert.notEqual(hidden, compiled);
  assert.deepEqual(
    hidden.project.timeline.tracks.map((t) => t.id),
    ["other"],
  );
});
test("the program ends where the last timeline word a caption track shows ends", () => {
  const project = structuredClone(simple().project);
  project.data = [
    {
      id: "w",
      kind: "words",
      anchor: { type: "timeline" },
      words: [
        { start: 0, end: 600000, text: "Hello" },
        { start: 1320000, end: 1440000, text: "there" },
      ],
    },
  ];
  project.timeline.tracks.push({
    id: "subs",
    name: "Subs",
    kind: "caption",
    captions: { cues: [], from_words: { data: "w", max_chars: 32 } },
  });
  assert.deepEqual(validateProject(project), []);
  const e = createEditor({ document: createDocument(project) });
  assert.equal(programEnd(e.document), 1440000);
  project.timeline.tracks.shift();
  const wordsOnly = createEditor({ document: createDocument(project) });
  assert.equal(programEnd(wordsOnly.document), 1440000);
});
test("the program ends where the last clip or cue of an enabled track ends", () => {
  const e = createEditor({ document: simple() });
  assert.equal(programEnd(e.document), 1200000);
  e.dispatch({
    type: "track.add",
    track: {
      id: "subs",
      name: "Subs",
      kind: "caption",
      captions: {
        cues: [{ timeline_range: { start: 0, end: 1800000 }, text: "Late" }],
      },
    },
  });
  assert.equal(programEnd(e.document), 1800000);
  e.dispatch({ type: "track.metadata", id: "subs", patch: { enabled: false } });
  assert.equal(projectEnd(e.document.project), 1800000);
  assert.equal(programEnd(e.document), 1200000);
});
test("a locked track takes a repeated lock and a new color, so locking every track succeeds", () => {
  const e = createEditor({ document: simple() });
  const lock = (id) => ({
    type: "track.metadata",
    id,
    patch: { locked: true },
  });
  assert.ok(e.dispatch(lock("t")).ok);
  const again = e.dispatch(lock("t"));
  assert.equal(again.ok, true, again.error?.message);
  const colored = e.dispatch({
    type: "track.metadata",
    id: "t",
    patch: { color: "#112233" },
  });
  assert.equal(colored.ok, true, colored.error?.message);
  const all = e.dispatch({
    type: "transaction",
    commands: [lock("t"), lock("other")],
  });
  assert.equal(all.ok, true, all.error?.message);
  assert.equal(e.document.metadata.tracks.other.locked, true);
});
test("a locked track refuses being disabled and takes a sync lock", () => {
  const e = createEditor({ document: simple() });
  const patch = (value) =>
    e.dispatch({ type: "track.metadata", id: "t", patch: value });
  assert.ok(patch({ locked: true }).ok);
  const disabled = patch({ enabled: false });
  assert.equal(disabled.ok, false);
  assert.equal(disabled.error.code, "locked");
  const synced = patch({ syncLock: true });
  assert.equal(synced.ok, true, synced.error?.message);
  assert.equal(e.document.metadata.tracks.t.syncLock, true);
});
test("locked tracks reject direct and indirect edits and can be unlocked", () => {
  const e = createEditor({ document: simple() });
  e.dispatch({ type: "track.metadata", id: "t", patch: { locked: true } });
  for (const cmd of [
    { type: "clip.move", id: "c", at: 20 },
    { type: "track.remove", id: "t" },
    { type: "clip.split", id: "c", at: 100, newId: "b" },
  ])
    assert.equal(e.dispatch(cmd).error.code, "locked");
  assert.equal(
    e.dispatch({ type: "track.metadata", id: "t", patch: { locked: false } })
      .ok,
    true,
  );
  assert.equal(
    e.dispatch({ type: "clip.split", id: "c", at: 120000, newId: "b" }).ok,
    true,
  );
});
test("selection and subscriptions do not invalidate unrelated clip selectors", () => {
  const e = createEditor({ document: simple() });
  let calls = 0;
  const off = e.subscribeSelector(
    (s) => s.document.project.timeline.tracks[0].clips[0],
    () => calls++,
  );
  const snapshot = e.getSnapshot();
  assert.equal(e.getSnapshot(), snapshot);
  e.select(["c"]);
  assert.equal(calls, 0);
  e.dispatch({ type: "project.update", patch: { name: "Renamed" } });
  assert.equal(calls, 0);
  e.dispatch({ type: "clip.move", id: "c", at: 1 });
  assert.equal(calls, 1);
  off();
});
test("selecting what is already selected tells no one", () => {
  const e = createEditor({ document: simple() });
  let emits = 0;
  const off = e.subscribe(() => emits++);
  e.select(["c"]);
  assert.equal(emits, 1);
  const snapshot = e.getSnapshot();
  e.select(["c", "c", "unknown"]);
  e.select(["c"]);
  assert.equal(emits, 1);
  assert.equal(e.getSnapshot(), snapshot);
  e.select([]);
  assert.equal(emits, 2);
  assert.deepEqual(e.getSnapshot().selection, []);
  e.select([]);
  assert.equal(emits, 2);
  off();
});
test("multi-selection clipboard, delete and undo restore clips", () => {
  const e = createEditor({ document: simple() });
  e.select(["c"]);
  e.copy();
  assert.equal(e.paste(2400000, () => "copy").ok, true);
  assert.equal(e.query().clips.get("copy").clip.source_id, "s");
  e.undo();
  assert.equal(e.query().clips.has("copy"), false);
});
test("asset authoring and engine source revisions undo together", () => {
  const e = createEditor();
  const before = e.document;
  const source = {
    id: "g",
    kind: "generated",
    generator: {
      type: "fill",
      paint: { type: "solid", color: { red: 1, green: 0, blue: 0, alpha: 1 } },
    },
  };
  assert.equal(
    e.dispatch({
      type: "asset.put",
      source,
      asset: { id: "g", kind: "generated", name: "Shape", contentRevision: 1 },
    }).ok,
    true,
  );
  e.undo();
  assert.equal(e.document, before);
  e.redo();
  assert.equal(e.document.assets.g.contentRevision, 1);
});
test("malformed open leaves the current session intact and imports do not initialize DOM", () => {
  const e = createEditor({ document: simple() });
  const before = e.document;
  assert.throws(() => e.open({ ...createEmptyDocument(), version: 2 }));
  assert.equal(e.document, before);
  assert.throws(() => parseDocument('{"schema_version":99}'));
  assert.throws(() =>
    serializeDocument({
      ...before,
      assets: {
        bad: { id: "bad", kind: "video", name: "X", contentRevision: NaN },
      },
    }),
  );
  e.dispose();
  e.dispose();
  assert.throws(
    () => e.dispatch({ type: "project.update", patch: { name: "x" } }),
    /disposed/,
  );
});

test("history respects its byte budget and metadata changes reuse indexes", () => {
  const e = createEditor({ document: simple(), historyByteLimit: 1 });
  const index = e.query();
  e.dispatch({
    type: "metadata.update",
    patch: { markers: [{ id: "m", time: 1, name: "M" }] },
  });
  assert.equal(e.getSnapshot().canUndo, false);
  assert.equal(e.query(), index);
});

const sequenceDocument = (frames) =>
  createDocument({
    schema_version: 1,
    id: "p",
    name: "Sequence",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 24, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      {
        id: "seq",
        kind: "video",
        locator: "test://seq",
        provider: {
          format: "image_sequence",
          frames: Array.from(
            { length: frames },
            (_, i) =>
              `browser://0f5e1c7a-5b3e-4c39-9d0e-2b6f0f7e1a11/frame/${i + 1}`,
          ),
          frame_rate: { num: 24, den: 1 },
          start_number: 1,
          missing: "reject",
        },
      },
    ],
    timeline: {
      tracks: [
        {
          id: "t",
          name: "Video",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "seq",
              timeline_range: { start: 0, end: 120000 },
              source_range: { start: 0, end: 120000 },
              time_map: { type: "forward" },
            },
          ],
        },
      ],
    },
  });

test("history's byte budget counts what a step does not share with the next, so a large shared source keeps every step", () => {
  // 100,000 frame locators serialize to about 6 MB shared by every step; the default keeps 120.
  const e = createEditor({ document: sequenceDocument(100_000) });
  const frames = e.document.project.sources[0].provider.frames;
  for (let i = 0; i < 130; i++)
    assert.equal(
      e.dispatch({
        type: "metadata.update",
        patch: { markers: [{ id: "m", time: i * 10, name: `x${i}` }] },
      }).ok,
      true,
    );
  assert.equal(e.document.project.sources[0].provider.frames, frames);
  let depth = 0;
  while (e.undo()) depth++;
  assert.equal(depth, 120);
  assert.equal(e.document.metadata.markers?.[0]?.name, "x9");
  e.dispose();
});

test("history's byte budget still counts what each step holds alone", () => {
  // Each step holds a 1 MiB marker name, so a 3.5 MiB budget keeps three.
  const e = createEditor({
    document: simple(),
    historyByteLimit: 3.5 * 1024 * 1024,
  });
  for (let i = 0; i < 8; i++)
    e.dispatch({
      type: "metadata.update",
      patch: {
        markers: [{ id: "m", time: i, name: String(i).repeat(1024 * 1024) }],
      },
    });
  let depth = 0;
  while (e.undo()) depth++;
  assert.equal(depth, 3);
  assert.equal(e.document.metadata.markers[0].name[0], "4");
  e.dispose();
});

test("an effect stack is a chain of composition nodes that survives reorder, split, clipboard and undo", () => {
  const e = createEditor({ document: simple() });
  const effect = { id: "alpha2.effect.invert", version: 1, params: {} };
  const stack = (id) =>
    effectStack(e.document.project, e.query().clips.get(id).clip)?.map(
      (entry) => entry.id,
    );
  for (const instanceId of ["one", "two"])
    assert.equal(
      e.dispatch({ type: "effect.add", id: "c", instanceId, effect }).ok,
      true,
    );
  assert.deepEqual(stack("c"), ["one", "two"]);
  const composition = e.document.project.compositions[0];
  assert.equal(composition.output, "two");
  assert.deepEqual(
    composition.nodes.map((node) => [node.id, node.op.type, node.op.input]),
    [
      ["clip", "clip", undefined],
      ["one", "effect", "clip"],
      ["two", "effect", "one"],
    ],
  );
  assert.equal(
    e.dispatch({ type: "effect.reorder", id: "c", ids: ["two", "one"] }).ok,
    true,
  );
  assert.deepEqual(stack("c"), ["two", "one"]);
  e.undo();
  assert.deepEqual(stack("c"), ["one", "two"]);
  assert.equal(
    e.dispatch({
      type: "effect.update",
      id: "c",
      instanceId: "one",
      effect,
      bypass: true,
    }).ok,
    true,
  );
  assert.equal(
    effectStack(e.document.project, e.query().clips.get("c").clip)[0].bypass,
    true,
  );
  e.select(["c"]);
  e.copy();
  assert.equal(e.paste(2400000, () => "copy").ok, true);
  const copy = e.query().clips.get("copy").clip;
  assert.notEqual(copy.composition.id, "c-fx");
  assert.deepEqual(stack("copy"), ["one", "two"]);
  assert.equal(
    e.dispatch({ type: "effect.remove", id: "copy", instanceId: "one" }).ok,
    true,
  );
  assert.deepEqual(stack("c"), ["one", "two"]);
  assert.deepEqual(stack("copy"), ["two"]);
  assert.equal(
    e.dispatch({ type: "clip.split", id: "c", at: 120000, newId: "right" }).ok,
    true,
  );
  assert.deepEqual(stack("right"), ["one", "two"]);
  assert.notEqual(
    e.query().clips.get("right").clip.composition.id,
    e.query().clips.get("c").clip.composition.id,
  );
  assert.equal(e.dispatch({ type: "clip.delete", id: "copy" }).ok, true);
  for (const id of ["one", "two"])
    assert.equal(
      e.dispatch({ type: "effect.remove", id: "right", instanceId: id }).ok,
      true,
    );
  assert.equal(e.query().clips.get("right").clip.composition, undefined);
  assert.deepEqual(
    e.document.project.compositions.map((c) => c.id),
    ["c-fx"],
  );
});
test("a composition that is a graph is not edited as a stack", () => {
  const e = createEditor({ document: simple() });
  const effect = { id: "alpha2.effect.invert", version: 1, params: {} };
  e.dispatch({ type: "effect.add", id: "c", instanceId: "one", effect });
  const project = structuredClone(e.document.project);
  project.compositions[0].nodes.push({ id: "loose", op: { type: "clip" } });
  assert.equal(
    effectStack(project, project.timeline.tracks[0].clips[0]),
    undefined,
  );
});
test("an effect command after a transaction wires a cycle is refused", async () => {
  const e = createEditor({ document: simple() });
  const effect = { id: "alpha2.effect.invert", version: 1, params: {} };
  for (const instanceId of ["one", "two"])
    assert.ok(
      e.dispatch({ type: "effect.add", id: "c", instanceId, effect }).ok,
    );
  const compositionId = e.document.project.compositions[0].id;
  const worker = new Worker(
    `import { parentPort, workerData } from "node:worker_threads";
      const { executeCommand } = await import(workerData.module);
      const result = executeCommand(workerData.document, workerData.command);
      parentPort.postMessage({ ok: result.ok, code: result.error?.code });`,
    {
      eval: true,
      resourceLimits: { maxOldGenerationSizeMb: 256 },
      workerData: {
        module: new URL("../dist/index.js", import.meta.url).href,
        document: e.document,
        command: {
          type: "transaction",
          commands: [
            {
              type: "graph.connect",
              compositionId,
              from: "two",
              to: "one",
              input: "input",
            },
            { type: "effect.add", id: "c", instanceId: "x", effect },
          ],
        },
      },
    },
  );
  let timer;
  const outcome = await Promise.race([
    new Promise((resolve) => {
      worker.once("message", resolve);
      worker.once("error", (error) => resolve(`worker failed: ${error.code}`));
    }),
    new Promise((resolve) => {
      timer = setTimeout(() => resolve("still running after 2 s"), 2000);
    }),
  ]);
  clearTimeout(timer);
  await worker.terminate();
  assert.equal(outcome.ok, false, String(outcome));
});
test("asset.put refuses a source whose id is not the asset's", () => {
  const result = executeCommand(createEmptyDocument(), {
    type: "asset.put",
    asset: { id: "a1", kind: "video", name: "x.mp4", contentRevision: 1 },
    source: { id: "a2", kind: "video", locator: "test://x" },
  });
  assert.equal(result.ok, false);
  assert.equal(result.error.code, "invalid_command");
});
test("asset.put keeps a source with its asset's id", () => {
  const result = executeCommand(createEmptyDocument(), {
    type: "asset.put",
    asset: { id: "a1", kind: "video", name: "x.mp4", contentRevision: 1 },
    source: { id: "a1", kind: "video", locator: "test://x" },
  });
  assert.equal(result.ok, true, result.error?.message);
  assert.deepEqual(
    result.value.project.sources.map((s) => s.id),
    ["a1"],
  );
});
test("an unknown command type is refused by name", () => {
  const result = executeCommand(createEmptyDocument(), {
    type: "no.such.command",
  });
  assert.equal(result.ok, false);
  assert.equal(result.error.code, "invalid_command");
  assert.match(result.error.message, /no\.such\.command/);
});
test("clip.metadata renames a clip and respects track locks", () => {
  const e = createEditor({ document: simple() });
  assert.equal(
    e.dispatch({ type: "clip.metadata", id: "c", patch: { name: "Intro" } }).ok,
    true,
  );
  assert.equal(e.document.metadata.clips.c.name, "Intro");
  assert.equal(
    e.dispatch({ type: "clip.metadata", id: "missing", patch: { name: "x" } })
      .ok,
    false,
  );
  e.dispatch({ type: "track.metadata", id: "t", patch: { locked: true } });
  const locked = e.dispatch({
    type: "clip.metadata",
    id: "c",
    patch: { name: "Other" },
  });
  assert.equal(locked.ok, false);
  assert.equal(locked.error.code, "locked");
});

test("a clip's cache intent is set by clip.update and auto stays implicit", () => {
  const editor = createEditor({ document: simple() });
  const clip = () => editor.document.project.timeline.tracks[0].clips[0];
  editor.dispatch({ type: "clip.update", id: "c", patch: { cache: "pin" } });
  assert.equal(clip().cache, "pin");
  editor.dispatch({ type: "clip.update", id: "c", patch: { cache: "auto" } });
  assert.equal(
    "cache" in clip(),
    false,
    "auto is the default the engine omits",
  );
  assert.equal(editor.undo(), true);
  assert.equal(clip().cache, "pin");
});

test("clip.update marks a clip motion_blur and false stays implicit", () => {
  const editor = createEditor({ document: simple() });
  const clip = () => editor.document.project.timeline.tracks[0].clips[0];
  const { settings } = editor.document.project;
  const shutter = { angle_degrees: 270, phase_degrees: -135, samples: 32 };
  assert.equal(
    editor.dispatch({
      type: "transaction",
      commands: [
        {
          type: "project.update",
          patch: { settings: { ...settings, shutter } },
        },
        { type: "clip.update", id: "c", patch: { motion_blur: true } },
      ],
    }).ok,
    true,
  );
  assert.equal(clip().motion_blur, true);
  assert.deepEqual(editor.document.project.settings.shutter, shutter);
  assert.deepEqual(validateProject(editor.document.project), []);
  editor.dispatch({
    type: "clip.update",
    id: "c",
    patch: { motion_blur: false },
  });
  assert.equal(
    "motion_blur" in clip(),
    false,
    "false is the default the engine omits",
  );
  assert.equal(editor.undo(), true);
  assert.equal(clip().motion_blur, true);
});

test("clip.update makes a clip mix frames and hold stays implicit", () => {
  const editor = createEditor({ document: simple() });
  const clip = () => editor.document.project.timeline.tracks[0].clips[0];
  editor.dispatch({
    type: "clip.update",
    id: "c",
    patch: { frame_interpolation: "mix" },
  });
  assert.equal(clip().frame_interpolation, "mix");
  assert.deepEqual(validateProject(editor.document.project), []);
  editor.dispatch({
    type: "clip.update",
    id: "c",
    patch: { frame_interpolation: "hold" },
  });
  assert.equal(
    "frame_interpolation" in clip(),
    false,
    "hold is the default the engine omits",
  );
  assert.equal(editor.undo(), true);
  assert.equal(clip().frame_interpolation, "mix");
});

test("a document that validates saves to a file that opens again", () => {
  // Indented, many small deep objects would take several times their compact size.
  const cues = Array.from({ length: 1_400_000 }, (_, i) => ({ t: i }));
  const base = simple();
  const big = {
    ...base,
    assets: {
      ...base.assets,
      notes: {
        id: "notes",
        kind: "generated",
        name: "Notes",
        contentRevision: 0,
        authoring: { cues },
      },
    },
  };
  const text = serializeDocument(big);
  assert.ok(text.length > 8 * 1024 * 1024, "the file is near its limit");
  assert.equal(
    parseDocument(text).assets.notes.authoring.cues.length,
    cues.length,
  );
  const huge = {
    ...big,
    assets: {
      ...big.assets,
      notes: {
        ...big.assets.notes,
        authoring: { cues, more: "x".repeat(120 * 1024 * 1024) },
      },
    },
  };
  assert.throws(
    () => serializeDocument(huge),
    (error) => error.code === "too_large",
  );
});

test("composition clocks take any finite time, a fraction as the tick it falls in", async () => {
  const { compositionTime, timelineTime } = await import("../dist/index.js");
  const clip = {
    id: "c",
    source_id: "s",
    timeline_range: { start: 1000, end: 9000 },
    source_range: { start: 0, end: 8000 },
    composition: { id: "comp", offset: 50, scale: { num: 2, den: 1 } },
  };
  assert.equal(compositionTime(clip, 1500.75), compositionTime(clip, 1500));
  assert.equal(
    compositionTime(clip, 64999.99999999999),
    compositionTime(clip, 64999),
  );
  assert.equal(compositionTime(clip, 1500), 50 + 1000);
  assert.equal(timelineTime(clip, 1050.5), timelineTime(clip, 1051));
  assert.equal(timelineTime(clip, 1051), 1000 + 501);
  for (const bad of [Number.NaN, Infinity])
    assert.throws(
      () => compositionTime(clip, bad),
      (e) => e.code === "invalid_time",
    );
});

test("composition clocks map time as the engine does, by the shared corpus", async () => {
  const { compositionTime, shiftedTimelineTime, timelineTime } =
    await import("../dist/index.js");
  const corpus = JSON.parse(
    await readFile(
      new URL(
        "../../../../tests/cases/composition-time-corpus.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  for (const {
    name,
    offset,
    scale,
    start,
    time,
    first,
    shifted,
  } of corpus.cases) {
    const clip = {
      id: "c",
      source_id: "s",
      timeline_range: { start, end: start + 1 },
      source_range: { start: 0, end: 1 },
      composition: { id: "comp", offset, ...(scale ? { scale } : {}) },
    };
    for (const [tick, expected] of time)
      assert.equal(compositionTime(clip, tick), expected, `${name}: ${tick}`);
    for (const [at, expected] of first)
      assert.equal(timelineTime(clip, at), expected, `${name}: ${at}`);
    for (const [tick, shift, expected] of shifted)
      assert.equal(
        shiftedTimelineTime(clip, tick, shift),
        expected,
        `${name}: ${tick} shifted by ${shift}`,
      );
  }
});

test("names and text a view shows as text are refused when they are not text", () => {
  const base = simple();
  const asset = {
    id: "t",
    kind: "text",
    name: "Title",
    contentRevision: 0,
    authoring: { text: { content: "Hello", fontFamily: "sans-serif" } },
  };
  const valid = { ...base, assets: { ...base.assets, t: asset } };
  assert.doesNotThrow(() => serializeDocument(valid));
  for (const text of [null, 'TITLE "cube"\nLUT_3D_SIZE 2'])
    assert.doesNotThrow(() =>
      serializeDocument({
        ...valid,
        assets: {
          ...valid.assets,
          t: { ...asset, kind: "audio", authoring: { text } },
        },
      }),
    );
  const invalid = [
    [
      "a clip name",
      {
        ...valid,
        metadata: {
          ...valid.metadata,
          clips: { c: { name: { html: "<b>" } } },
        },
      },
    ],
    [
      "an asset name",
      { ...valid, assets: { ...valid.assets, t: { ...asset, name: 7 } } },
    ],
    [
      "an asset kind",
      {
        ...valid,
        assets: { ...valid.assets, t: { ...asset, kind: ["text"] } },
      },
    ],
    [
      "text content",
      {
        ...valid,
        assets: {
          ...valid.assets,
          t: { ...asset, authoring: { text: { content: { a: 1 } } } },
        },
      },
    ],
    [
      "a font family",
      {
        ...valid,
        assets: {
          ...valid.assets,
          t: { ...asset, authoring: { text: { content: "x", fontFamily: 3 } } },
        },
      },
    ],
    [
      "instance ids",
      {
        ...valid,
        metadata: { ...valid.metadata, instanceIds: { "v/cues": "a" } },
      },
    ],
    ["clip metadata", { ...valid, metadata: { ...valid.metadata, clips: [] } }],
  ];
  for (const [what, document] of invalid)
    assert.throws(
      () => serializeDocument(document),
      (error) => ["invalid_metadata", "invalid_asset"].includes(error.code),
      what,
    );
});

test("a marker's color is a #rrggbb color, so a view can paint it and request nothing", () => {
  const document = createEmptyDocument();
  const open = (marker) =>
    parseDocument(
      JSON.stringify({
        ...document,
        metadata: { ...document.metadata, markers: [marker] },
      }),
    );
  const marker = { id: "m", time: 0, end: 120000, name: "Intro" };
  assert.equal(
    open({ ...marker, color: "#F2a93b" }).metadata.markers[0].color,
    "#F2a93b",
  );
  assert.equal(open(marker).metadata.markers[0].color, undefined);
  for (const color of [
    "url(https://example.invalid/beacon)",
    "red",
    "#fff",
    "#f2a93b80",
    "#f2a93b; background-image: url(x)",
    "",
  ])
    assert.throws(
      () => open({ ...marker, color }),
      (error) => error.code === "invalid_metadata",
      color,
    );
  assert.throws(
    () => open(null),
    (error) => error.code === "invalid_metadata",
  );
});

test("an asset of a new document has the fingerprint its source records", () => {
  const fingerprint = { content_sha256: "a".repeat(64), byte_length: 10 };
  const document = createDocument({
    ...createEmptyDocument().project,
    sources: [
      { id: "known", kind: "image", locator: "known.png", fingerprint },
      { id: "unknown", kind: "image", locator: "unknown.png" },
    ],
  });
  assert.deepEqual(document.assets.known.fingerprint, fingerprint);
  assert.equal("fingerprint" in document.assets.unknown, false);
});

test("one ID for a source and an effect resource is refused wherever a document takes it", () => {
  const source = { id: "look", kind: "image", locator: "green.png" };
  const resource = (id) => ({ id, kind: "lut3d", locator: "inv.cube" });
  const project = (id) => ({
    ...createEmptyDocument().project,
    sources: [source],
    effect_resources: [resource(id)],
  });
  const shared = {
    code: "invalid_project",
    entityId: "look",
    message:
      "look is both a source and an effect resource; give one of them another ID",
  };
  const apart = createDocument(project("look2"));
  assert.deepEqual(
    Object.values(apart.assets).map(({ id, kind }) => [id, kind]),
    [
      ["look", "image"],
      ["look2", "lut3d"],
    ],
  );
  assert.throws(() => createDocument(project("look")), shared);
  assert.throws(() => parseDocument(JSON.stringify(project("look"))), shared);
  assert.throws(
    () =>
      parseDocument(
        JSON.stringify({
          ...apart,
          project: project("look"),
          assets: { look: apart.assets.look },
        }),
      ),
    shared,
  );
  const e = createEditor({ document: apart });
  const put = e.dispatch({
    type: "asset.put",
    asset: { ...apart.assets.look, kind: "lut3d" },
    resource: resource("look"),
  });
  assert.equal(put.ok, false);
  assert.equal(put.error.code, "invalid_result");
  assert.ok(put.error.message.includes(shared.message));
  const { read } = e.editProject();
  const edited = e.applyEdit(
    {
      projectJson: JSON.stringify(project("look")),
      report: { created: [], removed: [] },
    },
    { read, request: { op: "bake", targets: [] } },
  );
  assert.equal(edited.ok, false);
  assert.ok(edited.error.message.includes(shared.message));
});

test("a locked track keeps the bin assets and effect resources it draws, and only those", () => {
  const base = simple();
  const document = {
    ...base,
    project: {
      ...base.project,
      sources: [
        ...base.project.sources,
        { id: "title", kind: "image", locator: "text://title" },
        { id: "free", kind: "image", locator: "text://free" },
      ],
      effect_resources: [
        { id: "lut", kind: "lut3d", locator: "test://look.cube" },
        { id: "other-lut", kind: "lut3d", locator: "test://other.cube" },
      ],
      timeline: {
        tracks: [
          {
            ...base.project.timeline.tracks[0],
            clips: [
              ...base.project.timeline.tracks[0].clips,
              {
                id: "words",
                source_id: "title",
                timeline_range: { start: 1200000, end: 1320000 },
                source_range: { start: 0, end: 120000 },
              },
            ],
          },
          base.project.timeline.tracks[1],
        ],
      },
    },
    assets: {
      title: {
        id: "title",
        kind: "text",
        name: "Title",
        contentRevision: 1,
        authoring: { text: { content: "Hello" } },
      },
      free: {
        id: "free",
        kind: "text",
        name: "Free",
        contentRevision: 1,
        authoring: { text: { content: "Free" } },
      },
      lut: { id: "lut", kind: "lut3d", name: "look.cube", contentRevision: 1 },
      "other-lut": {
        id: "other-lut",
        kind: "lut3d",
        name: "other.cube",
        contentRevision: 1,
      },
    },
  };
  const e = createEditor({ document: createDocument(document.project) });
  e.open(document);
  const ok = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  ok({
    type: "effect.add",
    id: "c",
    instanceId: "look",
    effect: {
      id: "alpha2.effect.lut-3d",
      version: 1,
      params: {},
      resources: { lut: "lut" },
    },
  });
  ok({ type: "track.metadata", id: "t", patch: { locked: true } });
  const refused = (command) => {
    const result = e.dispatch(command);
    assert.equal(result.ok, false, command.type);
    assert.equal(result.error.code, "locked", command.type);
    assert.equal(result.error.entityId, "t");
  };
  const text = (id, content) => ({
    type: "asset.put",
    asset: {
      ...e.document.assets[id],
      contentRevision: e.document.assets[id].contentRevision + 1,
      authoring: { text: { content } },
    },
  });
  refused(text("title", "Changed"));
  refused({
    type: "asset.put",
    asset: { ...e.document.assets.lut, contentRevision: 2 },
    resource: { id: "lut", kind: "lut3d", locator: "test://replaced.cube" },
  });
  ok(text("free", "Changed"));
  ok({
    type: "asset.put",
    asset: { ...e.document.assets["other-lut"], contentRevision: 2 },
    resource: {
      id: "other-lut",
      kind: "lut3d",
      locator: "test://replaced.cube",
    },
  });
});

test("the track lock costs little when an edit leaves what it guards as it was", () => {
  // Guards against scanning every composition once per locked composition.
  const effect = { id: "alpha2.effect.invert", version: 1, params: {} };
  const tracks = Array.from({ length: 4 }, (_, k) => ({
    id: `t${k}`,
    name: `t${k}`,
    kind: "video",
    clips: Array.from({ length: 250 }, (_, i) => ({
      id: `c${k}-${i}`,
      source_id: "s",
      timeline_range: { start: i * 120000, end: i * 120000 + 60000 },
      source_range: { start: 0, end: 60000 },
    })),
  }));
  const raw = structuredClone(simple().project);
  raw.timeline.tracks = tracks;
  const e = createEditor({ document: createDocument(raw) });
  assert.equal(
    e.dispatch({
      type: "transaction",
      commands: tracks.flatMap((t) =>
        t.clips.map((c) => ({
          type: "effect.add",
          id: c.id,
          instanceId: `fx-${c.id}`,
          effect,
        })),
      ),
    }).ok,
    true,
  );
  const unlocked = e.document;
  for (const id of ["t1", "t2", "t3"])
    e.dispatch({ type: "track.metadata", id, patch: { locked: true } });
  const locked = e.document;
  const updates = {
    type: "transaction",
    commands: tracks[0].clips.slice(0, 50).map((c) => ({
      type: "clip.update",
      id: c.id,
      patch: { blend_mode: "screen" },
    })),
  };
  // The fastest of five, so a GC pause or a busy machine is not the measurement.
  const time = (document) =>
    minOf(5, () => assert.equal(executeCommand(document, updates).ok, true));
  const free = time(unlocked);
  const guarded = time(locked);
  assert.ok(
    guarded < free * 3,
    `${guarded.toFixed(1)} ms with three locked tracks, ${free.toFixed(1)} ms without`,
  );
});

test("a transaction validates where it lands once, and an edit's own check is not repeated", () => {
  const S = 120000;
  const clips = Array.from({ length: 20 }, (_, i) => ({
    id: `c${i}`,
    source_id: "s",
    timeline_range: { start: i * S, end: (i + 1) * S },
    source_range: { start: 0, end: S },
  }));
  const raw = structuredClone(simple().project);
  raw.timeline.tracks = [{ id: "t", name: "Video", kind: "video", clips }];
  const document = createDocument(raw);
  let reads = 0;
  const source = { ...document.project.sources[0] };
  const { locator } = source;
  Object.defineProperty(source, "locator", {
    enumerable: true,
    get() {
      reads += 1;
      return locator;
    },
  });
  const counted = {
    ...document,
    project: { ...document.project, sources: [source] },
  };
  const split = executeCommand(counted, {
    type: "transaction",
    commands: clips.map((c, i) => ({
      type: "clip.split",
      id: c.id,
      at: i * S + S / 2,
      newId: `right-${i}`,
    })),
  });
  assert.equal(split.ok, true, split.error?.message);
  assert.ok(reads < clips.length / 2, `${reads} reads for 20 splits`);
  reads = 0;
  const moved = executeCommand(
    counted,
    { type: "clip.move", id: "c19", at: 21 * S },
    { gesture: true },
  );
  assert.equal(moved.ok, true, moved.error?.message);
  assert.equal(reads, 1, "the move's own validation only");
  const room = executeCommand(document, {
    type: "transaction",
    commands: [
      { type: "clip.delete", id: "c2" },
      { type: "clip.delete", id: "c3" },
    ],
  });
  assert.equal(room.ok, true);
  for (const order of [
    ["c0", "c1"],
    ["c1", "c0"],
  ]) {
    const pair = executeCommand(room.value, {
      type: "transaction",
      commands: order.map((id) => ({
        type: "clip.move",
        id,
        at: (id === "c0" ? 1 : 2) * S,
      })),
    });
    assert.equal(pair.ok, true, `${order}: ${pair.error?.message}`);
  }
  const onto = executeCommand(document, {
    type: "transaction",
    commands: [{ type: "clip.move", id: "c0", at: S / 2 }],
  });
  assert.equal(onto.ok, false);
  assert.equal(onto.error.code, "invalid_result");
  assert.match(onto.error.message, /overlap/);
});

test("track flags, node positions, group names and asset locators a file holds must be what their types say", () => {
  const file = JSON.parse(serializeDocument(simple()));
  const refused = {
    "a track flag that is not a boolean": (d) =>
      (d.metadata.tracks = { t: { locked: "yes" } }),
    "a sync lock that is not a boolean": (d) =>
      (d.metadata.tracks = { t: { syncLock: 1 } }),
    "a track color that is not #rrggbb": (d) =>
      (d.metadata.tracks = { t: { color: "url(https://example.test/b.png)" } }),
    "track metadata that is not an object": (d) =>
      (d.metadata.tracks = { t: 5 }),
    "a node position that is not one": (d) =>
      (d.metadata.graphLayout = { comp: { n: null } }),
    "a node position off the canvas's numbers": (d) =>
      (d.metadata.graphLayout = { comp: { n: { x: "1", y: 2 } } }),
    "node positions that are not by composition": (d) =>
      (d.metadata.graphLayout = [1]),
    "a group name that is not text": (d) =>
      (d.metadata.graphNames = { comp: [1, 2] }),
    "an asset locator that is not text": (d) => (d.assets.s.locator = { x: 1 }),
    "an offline flag that is not a boolean": (d) => (d.assets.s.missing = "no"),
  };
  for (const [what, change] of Object.entries(refused)) {
    const changed = structuredClone(file);
    change(changed);
    assert.throws(
      () => parseDocument(JSON.stringify(changed)),
      (e) =>
        e instanceof EditorError &&
        ["invalid_metadata", "invalid_asset"].includes(e.code),
      what,
    );
  }
  const valid = structuredClone(file);
  valid.metadata.tracks = {
    t: { locked: true, enabled: false, syncLock: true, color: "#aa00FF" },
  };
  valid.metadata.graphLayout = { comp: { n: { x: -3.5, y: 2 } } };
  valid.metadata.graphNames = { comp: "Look" };
  valid.assets.s = { ...valid.assets.s, locator: "browser://s", missing: true };
  assert.doesNotThrow(() => parseDocument(JSON.stringify(valid)));
});

test("a malformed file is refused with an editor error naming the check it fails", () => {
  const file = JSON.parse(serializeDocument(simple()));
  const project = file.project;
  const deep = (levels) => "[".repeat(levels) + "]".repeat(levels);
  const refused = {
    "{": "invalid_document",
    null: "invalid_document",
    "[]": "invalid_document",
    '"text"': "invalid_document",
    '{"schema_version":99}': "invalid_project",
    [JSON.stringify({ ...project, timeline: { tracks: {} } })]:
      "invalid_project",
    [JSON.stringify({ ...project, sources: undefined })]: "invalid_project",
    [JSON.stringify({
      ...project,
      timeline: {
        tracks: [
          { id: "c", name: "C", kind: "caption", captions: { cues: "x" } },
        ],
      },
    })]: "invalid_project",
    [JSON.stringify({ ...file, assets: { ...file.assets, x: null } })]:
      "invalid_asset",
    [JSON.stringify({ ...file, assets: [] })]: "invalid_metadata",
    [JSON.stringify({
      ...file,
      metadata: { ...file.metadata, markers: [null] },
    })]: "invalid_metadata",
    [JSON.stringify({
      ...file,
      metadata: { ...file.metadata, graphLayout: "@" },
    }).replace('"@"', deep(20000))]: "invalid_document",
    [JSON.stringify({
      ...project,
      name: "@",
    }).replace('"@"', deep(20000))]: "invalid_document",
  };
  for (const [text, code] of Object.entries(refused))
    assert.throws(
      () => parseDocument(text),
      (e) => e instanceof EditorError && e.code === code,
      text.slice(0, 80),
    );
  // A document is one level deeper than its project.
  const nested = (levels) => {
    let value = 0;
    for (let i = 0; i < levels; i += 1) value = [value];
    return value;
  };
  const authored = structuredClone(file);
  authored.assets.s = { ...authored.assets.s, authoring: nested(125) };
  assert.doesNotThrow(() => parseDocument(JSON.stringify(authored)));
  authored.assets.s = { ...authored.assets.s, authoring: nested(126) };
  assert.throws(
    () => parseDocument(JSON.stringify(authored)),
    (e) => e.code === "invalid_document",
  );
});

test("hiding a track another reads from keeps what it reads, and a file with one hidden opens and edits", () => {
  const clip = (id, extra = {}) => ({
    id,
    source_id: "s",
    timeline_range: { start: 0, end: 120000 },
    source_range: { start: 0, end: 120000 },
    ...extra,
  });
  const ducker = {
    type: "ducker",
    sidechain: { track: "vo" },
    threshold: { mode: "constant", value: 0.1 },
    depth_db: { mode: "constant", value: -12 },
    attack_ms: 10,
    release_ms: 200,
  };
  const reverb = {
    type: "reverb",
    room_size: 0.5,
    damping: 0.5,
    mix: { mode: "constant", value: 0.2 },
  };
  const keyed = (track) => ({
    type: "compressor",
    sidechain: { track },
    threshold_db: { mode: "constant", value: -18 },
    ratio: { mode: "constant", value: 3 },
    attack_ms: 5,
    release_ms: 80,
  });
  const document = createDocument({
    schema_version: 1,
    id: "p",
    name: "Hidden",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      { id: "s", kind: "video", locator: "test://s", has_audio: true },
      { id: "voice", kind: "audio", locator: "test://voice" },
    ],
    timeline: {
      tracks: [
        {
          id: "fg",
          name: "Foreground",
          kind: "video",
          clips: [clip("a", { matte: { source: "b", mode: "alpha" } })],
        },
        {
          id: "mt",
          name: "Matte",
          kind: "video",
          clips: [
            clip("b"),
            clip("x", { timeline_range: { start: 120000, end: 240000 } }),
          ],
        },
        {
          id: "vo",
          name: "Voice",
          kind: "audio",
          clips: [clip("v", { source_id: "voice" })],
        },
        {
          id: "mus",
          name: "Music",
          kind: "audio",
          clips: [clip("m", { source_id: "voice" })],
          audio: { effects: [reverb, ducker], output: "group" },
        },
      ],
    },
    audio: {
      effects: [keyed("vo"), keyed("mus")],
      buses: [{ id: "group", effects: [keyed("vo"), reverb] }],
    },
  });
  const e = createEditor({ document });
  for (const id of ["mt", "vo"]) {
    const hidden = e.dispatch({
      type: "track.metadata",
      id,
      patch: { enabled: false },
    });
    assert.equal(hidden.ok, true, hidden.error?.message);
  }
  const { project, diagnostics } = compileEditorDocument(e.document);
  assert.deepEqual(diagnostics, []);
  const tracks = Object.fromEntries(
    project.timeline.tracks.map((t) => [t.id, t]),
  );
  assert.deepEqual(
    tracks.mt.clips.map((c) => c.id),
    ["b"],
  );
  assert.equal(tracks.mt.audio.muted, true);
  assert.equal(tracks.vo, undefined);
  assert.deepEqual(tracks.mus.audio.effects, [reverb]);
  assert.deepEqual(project.audio.effects, [keyed("mus")]);
  assert.deepEqual(project.audio.buses[0].effects, [reverb]);
  const opened = createEditor({
    document: parseDocument(serializeDocument(e.document)),
  });
  const renamed = opened.dispatch({
    type: "project.update",
    patch: { name: "Renamed" },
  });
  assert.equal(renamed.ok, true, renamed.error?.message);
});

test("an expander keyed by a hidden track is left out, as a compressor or a ducker is", () => {
  const clip = (id) => ({
    id,
    source_id: "voice",
    timeline_range: { start: 0, end: 120000 },
    source_range: { start: 0, end: 120000 },
  });
  const expander = (sidechain) => ({
    type: "expander",
    ...(sidechain ? { sidechain } : {}),
    threshold_db: { mode: "constant", value: -40 },
    ratio: { mode: "constant", value: 4 },
    attack_ms: 5,
    release_ms: 80,
  });
  const document = createDocument({
    schema_version: 1,
    id: "p",
    name: "Gated",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "voice", kind: "audio", locator: "test://voice" }],
    timeline: {
      tracks: [
        { id: "vo", name: "Voice", kind: "audio", clips: [clip("v")] },
        {
          id: "mus",
          name: "Music",
          kind: "audio",
          clips: [clip("m")],
          audio: {
            effects: [expander({ track: "vo" }), expander()],
            output: "group",
          },
        },
      ],
    },
    audio: {
      effects: [expander({ track: "vo" }), expander({ track: "mus" })],
      buses: [{ id: "group", effects: [expander({ track: "vo" })] }],
    },
  });
  const e = createEditor({ document });
  const hidden = e.dispatch({
    type: "track.metadata",
    id: "vo",
    patch: { enabled: false },
  });
  assert.equal(hidden.ok, true, hidden.error?.message);
  const { project, diagnostics } = compileEditorDocument(e.document);
  assert.deepEqual(diagnostics, []);
  const [music] = project.timeline.tracks;
  assert.equal(music.id, "mus");
  assert.deepEqual(music.audio.effects, [expander()]);
  assert.deepEqual(project.audio.effects, [expander({ track: "mus" })]);
  assert.deepEqual(project.audio.buses[0].effects, []);
});

test("a clip only hidden clips use as their matte is still not drawn, and still plays", () => {
  const clip = (id, extra = {}) => ({
    id,
    source_id: "s",
    timeline_range: { start: 0, end: 120000 },
    source_range: { start: 0, end: 120000 },
    ...extra,
  });
  const fading = {
    position: { mode: "constant", value: { x: 0.25, y: 0.5 } },
    anchor: { x: 0.5, y: 0.5 },
    scale: { mode: "constant", value: { x: 1, y: 1 } },
    rotation_degrees: { mode: "constant", value: 0 },
    opacity: {
      mode: "keyframes",
      keyframes: [
        { time: 0, value: 0, interpolation: { type: "linear" } },
        { time: 60000, value: 1, interpolation: { type: "hold" } },
      ],
    },
  };
  const document = createDocument({
    schema_version: 1,
    id: "p",
    name: "Mattes",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "s", kind: "video", locator: "test://s", has_audio: true }],
    timeline: {
      tracks: [
        {
          id: "fg",
          name: "Foreground",
          kind: "video",
          clips: [
            clip("a", { matte: { source: "b", mode: "alpha" } }),
            clip("a2", {
              timeline_range: { start: 120000, end: 240000 },
              matte: { source: "w", mode: "luma" },
            }),
            clip("a3", {
              timeline_range: { start: 240000, end: 360000 },
              matte: { source: "h", mode: "alpha" },
            }),
            clip("a4", {
              timeline_range: { start: 360000, end: 480000 },
              matte: { source: "n", mode: "alpha" },
            }),
          ],
        },
        {
          id: "fg2",
          name: "Also",
          kind: "video",
          clips: [
            clip("c", {
              timeline_range: { start: 120000, end: 240000 },
              matte: { source: "w", mode: "alpha" },
            }),
          ],
        },
        {
          id: "mt",
          name: "Mattes",
          kind: "video",
          clips: [
            clip("b", {
              visual: fading,
              audio: { gain: { mode: "constant", value: 0.5 } },
            }),
            clip("w", { timeline_range: { start: 120000, end: 240000 } }),
            clip("n", { timeline_range: { start: 360000, end: 480000 } }),
          ],
        },
        {
          id: "hm",
          name: "Hidden mattes",
          kind: "video",
          clips: [
            clip("h", { timeline_range: { start: 240000, end: 360000 } }),
          ],
        },
      ],
    },
  });
  const e = createEditor({ document });
  for (const id of ["fg", "hm"])
    assert.equal(
      e.dispatch({ type: "track.metadata", id, patch: { enabled: false } }).ok,
      true,
    );
  const { project, diagnostics } = compileEditorDocument(e.document);
  assert.deepEqual(diagnostics, []);
  const tracks = Object.fromEntries(
    project.timeline.tracks.map((t) => [t.id, t]),
  );
  const clips = Object.fromEntries(
    project.timeline.tracks.flatMap((t) => t.clips ?? []).map((c) => [c.id, c]),
  );
  assert.deepEqual(clips.b.visual, {
    ...fading,
    opacity: { mode: "constant", value: 0 },
  });
  assert.deepEqual(clips.b.audio, { gain: { mode: "constant", value: 0.5 } });
  assert.equal(tracks.mt.audio?.muted ?? false, false);
  assert.equal(clips.w, e.document.project.timeline.tracks[2].clips[1]);
  assert.deepEqual(clips.n.visual, {
    position: { mode: "constant", value: { x: 0.5, y: 0.5 } },
    anchor: { x: 0.5, y: 0.5 },
    scale: { mode: "constant", value: { x: 1, y: 1 } },
    rotation_degrees: { mode: "constant", value: 0 },
    opacity: { mode: "constant", value: 0 },
    orient: "none",
  });
  assert.equal(tracks.hm, undefined);
  assert.equal(tracks.fg, undefined);
  assert.equal(
    e.dispatch({ type: "track.metadata", id: "fg", patch: { enabled: true } })
      .ok,
    true,
  );
  const shown = compileEditorDocument(e.document).project;
  assert.deepEqual(
    shown.timeline.tracks.find((t) => t.id === "mt").clips[0].visual,
    fading,
  );
});

test("a pasted clip keeps the name its original had when copied", () => {
  const e = createEditor({ document: simple() });
  assert.equal(
    e.dispatch({ type: "clip.metadata", id: "c", patch: { name: "Intro" } }).ok,
    true,
  );
  e.copy(["c"]);
  e.dispatch({ type: "clip.metadata", id: "c", patch: { name: "Later" } });
  const pasted = e.paste(1200000, () => "copy");
  assert.equal(pasted.ok, true, pasted.error?.message);
  assert.deepEqual(e.document.metadata.clips.copy, { name: "Intro" });
});

test("pasting with nothing copied, or any command that changes nothing, keeps the history", () => {
  const e = createEditor({ document: simple() });
  e.dispatch({ type: "project.update", patch: { name: "Renamed" } });
  e.undo();
  const before = e.getSnapshot();
  assert.equal(before.canRedo, true);
  const pasted = e.paste(0);
  assert.equal(pasted.ok, true);
  assert.equal(pasted.value, e.document);
  assert.equal(e.dispatch({ type: "transaction", commands: [] }).ok, true);
  const after = e.getSnapshot();
  assert.equal(after.revision, before.revision);
  assert.equal(after.canUndo, before.canUndo);
  assert.equal(after.canRedo, true);
  assert.equal(e.redo(), true);
  assert.equal(e.document.project.name, "Renamed");
});

{
  const levels = {
    id: "level",
    kind: "scalars",
    anchor: { type: "timeline" },
    channels: ["level"],
    interpolation: "linear",
    times: [0, 120000],
    values: [0.25, 0.75],
  };
  /** A session with a redo step and the state each no-op below repeats. */
  const withRedo = () => {
    const e = createEditor({ document: simple() });
    assert.ok(
      e.dispatch({ type: "track.metadata", id: "t", patch: { syncLock: true } })
        .ok,
    );
    assert.ok(e.dispatch({ type: "data.put", dataSet: levels }).ok);
    e.clearHistory();
    e.dispatch({ type: "project.update", patch: { name: "Renamed" } });
    e.undo();
    return e;
  };
  const history = (e) => {
    const { revision, canUndo, canRedo } = e.getSnapshot();
    return { revision, canUndo, canRedo };
  };
  const noops = {
    "clip.move to the same start": { type: "clip.move", id: "c", at: 0 },
    "clip.trim to the same end": {
      type: "clip.trim",
      id: "c",
      edge: "end",
      at: 1200000,
    },
    "clip.update with the value it has": {
      type: "clip.update",
      id: "c",
      patch: { time_map: { type: "forward" } },
    },
    "track.metadata to the same flag": {
      type: "track.metadata",
      id: "t",
      patch: { syncLock: true },
    },
    "data.put of an identical set": {
      type: "data.put",
      dataSet: structuredClone(levels),
    },
    "project.update to the same name": {
      type: "project.update",
      patch: { name: "Test" },
    },
  };
  for (const [name, command] of Object.entries(noops))
    test(`a command that changes nothing keeps the history: ${name}`, () => {
      const e = withRedo();
      const before = history(e);
      const document = e.document;
      const result = e.dispatch(command);
      assert.ok(result.ok, result.error?.message);
      assert.equal(result.value, document);
      assert.equal(e.document, document);
      assert.deepEqual(history(e), before);
    });
  test("a gesture that ends where it started commits nothing", () => {
    const e = withRedo();
    const before = history(e);
    const gesture = e.beginGesture();
    assert.ok(gesture.update({ type: "clip.move", id: "c", at: 120000 }).ok);
    assert.ok(gesture.update({ type: "clip.move", id: "c", at: 0 }).ok);
    assert.equal(gesture.commit(), false);
    assert.deepEqual(history(e), before);
  });
  test("an extraction that puts sets equal to the held ones commits nothing", () => {
    const e = withRedo();
    const before = history(e);
    const document = e.document;
    const { read } = e.extractionProject();
    const result = e.applyExtraction(
      { dataSets: [structuredClone(levels)] },
      { read },
    );
    assert.ok(result.ok, result.error?.message);
    assert.equal(result.value, document);
    assert.deepEqual(history(e), before);
  });
  test("a command that changes something still commits", () => {
    const e = withRedo();
    const before = history(e);
    assert.ok(e.dispatch({ type: "clip.move", id: "c", at: 120000 }).ok);
    assert.equal(history(e).revision, before.revision + 1);
    assert.equal(history(e).canRedo, false);
  });
}

test("a document is made and opened in time linear in its clips", async () => {
  // Guards against quadratic mask naming.
  const S = 120000;
  // Over three tracks, the third half as long; at 10,000 a track holds 4,000 of the most 4,096.
  const withClips = (count) => ({
    schema_version: 1,
    id: "p",
    name: "Big",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "s", kind: "video", locator: "test://s" }],
    timeline: {
      tracks: [0, 1, 2].map((t) => ({
        id: `V${t}`,
        name: `Video ${t}`,
        kind: "video",
        clips: Array.from(
          { length: (t < 2 ? 2 : 1) * (count / 5) },
          (_, i) => ({
            id: `c${t}-${i}`,
            source_id: "s",
            timeline_range: { start: i * S, end: (i + 1) * S },
            source_range: { start: 0, end: S },
          }),
        ),
      })),
    },
  });
  const withoutIds = (document) => {
    const file = JSON.parse(serializeDocument(document));
    file.metadata.instanceIds = {};
    return JSON.stringify(file);
  };
  const made = createDocument(withClips(10_000));
  assert.equal(made.metadata.instanceIds["c0-0/masks"].length, 0);
  assert.deepEqual(
    parseDocument(withoutIds(made)).metadata.instanceIds,
    made.metadata.instanceIds,
  );
  // Each run gets a new project object, so no check is skipped as known.
  await assertScalesBelow(
    "making a document",
    625,
    withClips,
    (project) => createDocument({ ...project }),
    { growth: 16 },
  );
  await assertScalesBelow(
    "opening a document",
    625,
    (count) => withoutIds(createDocument(withClips(count))),
    (text) => parseDocument(text),
    { growth: 16 },
  );
});

test("a gesture step on a 10,000-clip document costs a small part of validating it", () => {
  // Guards against each step revalidating the whole project and renaming every clip's masks.
  const S = 120000;
  const tracks = [0, 1, 2].map((t) => ({
    id: `V${t}`,
    name: `Video ${t}`,
    kind: "video",
    clips: Array.from({ length: t < 2 ? 4_000 : 2_000 }, (_, i) => ({
      id: `c${t}-${i}`,
      source_id: "s",
      timeline_range: { start: 2 * i * S, end: (2 * i + 1) * S },
      source_range: { start: 0, end: S },
    })),
  }));
  const project = {
    schema_version: 1,
    id: "p",
    name: "Big",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "s", kind: "video", locator: "test://s" }],
    timeline: { tracks },
  };
  const rounds = 5;
  const stepsPerRound = 4;
  const e = createEditor({ document: createDocument(project) });
  for (const step of [
    (at) => ({ type: "clip.move", id: "c0-0", at }),
    (at) => ({
      type: "transaction",
      commands: [{ type: "clips.move", moves: [{ id: "c0-0", at }] }],
    }),
  ]) {
    const copies = Array.from({ length: rounds }, () =>
      structuredClone(project),
    );
    const gesture = e.beginGesture();
    let whole = Infinity;
    let update = Infinity;
    let at = 0;
    for (let round = 0; round < rounds; round += 1) {
      whole = Math.min(
        whole,
        minOf(1, () => validateProject(copies[round])),
      );
      update = Math.min(
        update,
        minOf(stepsPerRound, () => {
          at += 100;
          assert.equal(gesture.update(step(at)).ok, true);
        }),
      );
    }
    gesture.cancel();
    assert.ok(
      update < whole / 4,
      `${step(0).type}: a step ${update.toFixed(2)} ms, validating ${whole.toFixed(2)} ms`,
    );
  }
});

test("masks a command or gesture gives a clip of a frozen document are named, and undo returns the names", () => {
  const mask = {
    shape: {
      type: "rectangle",
      center: { mode: "constant", value: { x: 0.5, y: 0.5 } },
      size: { mode: "constant", value: { x: 0.5, y: 0.5 } },
    },
  };
  const e = createEditor({ document: simple() });
  const ids = () => e.document.metadata.instanceIds["c/masks"];
  assert.deepEqual(ids(), []);
  const gesture = e.beginGesture();
  assert.equal(
    gesture.update({ type: "clip.update", id: "c", patch: { masks: [mask] } })
      .ok,
    true,
  );
  assert.deepEqual(e.draft.metadata.instanceIds["c/masks"], ["c/masks/0"]);
  gesture.cancel();
  assert.deepEqual(ids(), []);
  e.dispatch({ type: "clip.update", id: "c", patch: { masks: [mask, mask] } });
  assert.deepEqual(ids(), ["c/masks/0", "c/masks/1"]);
  e.dispatch({ type: "clip.update", id: "c", patch: { masks: [mask] } });
  assert.deepEqual(ids(), ["c/masks/0"]);
  e.undo();
  assert.deepEqual(ids(), ["c/masks/0", "c/masks/1"]);
  assert.equal(createEditor({ document: e.document }).document, e.document);
  const reopened = createEditor({
    document: {
      ...e.document,
      metadata: { ...e.document.metadata, instanceIds: Object.freeze({}) },
    },
  });
  assert.deepEqual(reopened.document.metadata.instanceIds["c/masks"], [
    "c/masks/0",
    "c/masks/1",
  ]);
});

test("deleting a clip removes its metadata and mask ids, and undo brings them back", () => {
  const mask = {
    shape: {
      type: "rectangle",
      center: { mode: "constant", value: { x: 0.5, y: 0.5 } },
      size: { mode: "constant", value: { x: 0.5, y: 0.5 } },
    },
  };
  const e = createEditor({ document: simple() });
  e.dispatch({ type: "clip.update", id: "c", patch: { masks: [mask] } });
  e.dispatch({ type: "clip.metadata", id: "c", patch: { name: "Intro" } });
  const before = e.document;
  assert.ok(e.dispatch({ type: "clip.delete", id: "c" }).ok);
  assert.equal("c" in e.document.metadata.clips, false);
  assert.equal("c/masks" in e.document.metadata.instanceIds, false);
  e.undo();
  assert.equal(e.document, before);
  assert.deepEqual(e.document.metadata.clips.c, { name: "Intro" });
});

test("a track added with a removed track's id starts with default metadata", () => {
  const e = createEditor({ document: simple() });
  e.dispatch({
    type: "track.metadata",
    id: "other",
    patch: { syncLock: true, height: 90 },
  });
  assert.ok(e.dispatch({ type: "track.remove", id: "other" }).ok);
  assert.equal("other" in e.document.metadata.tracks, false);
  assert.equal("other/transitions" in e.document.metadata.instanceIds, false);
  assert.equal("other/cues" in e.document.metadata.instanceIds, false);
  assert.ok(
    e.dispatch({
      type: "track.add",
      track: { id: "other", name: "Again", kind: "video", clips: [] },
    }).ok,
  );
  assert.equal(e.document.metadata.tracks.other?.syncLock ?? false, false);
});

test("a transaction that deletes and re-inserts a clip id keeps the inserted clip's metadata", () => {
  const e = createEditor({ document: simple() });
  e.dispatch({ type: "clip.metadata", id: "c", patch: { name: "Old" } });
  const clip = e.query().clips.get("c").clip;
  assert.ok(
    e.dispatch({
      type: "transaction",
      commands: [
        { type: "clip.delete", id: "c" },
        {
          type: "clip.place",
          mode: "overwrite",
          trackId: "t",
          clip,
          at: 0,
          name: "New",
        },
      ],
    }).ok,
  );
  assert.deepEqual(e.document.metadata.clips.c, { name: "New" });
});

test("moving a clip to another track keeps its metadata", () => {
  const e = createEditor({ document: simple() });
  e.dispatch({ type: "clip.metadata", id: "c", patch: { name: "Kept" } });
  assert.ok(
    e.dispatch({ type: "clip.move", id: "c", trackId: "other", at: 0 }).ok,
  );
  assert.deepEqual(e.document.metadata.clips.c, { name: "Kept" });
});

const sharedComposition = () => {
  const clip = (id, start, composition) => ({
    id,
    source_id: "s",
    timeline_range: { start, end: start + 120000 },
    source_range: { start: 0, end: 120000 },
    ...(composition ? { composition: { id: composition } } : {}),
  });
  const graph = (id) => ({
    id,
    nodes: [{ id: "clip", op: { type: "clip" } }],
    output: "clip",
  });
  return createDocument({
    schema_version: 1,
    id: "p",
    name: "Test",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "s", kind: "video", locator: "test://s" }],
    compositions: [graph("shared"), graph("solo")],
    timeline: {
      tracks: [
        {
          id: "t",
          name: "Video",
          kind: "video",
          clips: [
            clip("a", 0, "shared"),
            clip("b", 120000, "shared"),
            clip("c", 240000, "solo"),
          ],
        },
        { id: "other", name: "Other", kind: "video", clips: [] },
      ],
    },
  });
};

test("clip.replace swaps one clip in place and leaves the rest of the document as it was", () => {
  const editor = createEditor({ document: sharedComposition() });
  editor.dispatch({ type: "clip.metadata", id: "b", patch: { name: "Kept" } });
  const before = editor.document;
  const [a, b, c] = before.project.timeline.tracks[0].clips;
  const replacement = {
    ...b,
    cache: "pin",
    source_range: { start: 60000, end: 180000 },
  };
  assert.equal(
    editor.dispatch({ type: "clip.replace", clip: replacement }).ok,
    true,
  );
  const [track, other] = editor.document.project.timeline.tracks;
  assert.deepEqual(
    track.clips.map((clip) => clip.id),
    ["a", "b", "c"],
  );
  assert.equal(track.clips[0], a);
  assert.equal(track.clips[2], c);
  assert.equal(other, before.project.timeline.tracks[1]);
  assert.equal(track.clips[1].cache, "pin");
  assert.deepEqual(track.clips[1].source_range, { start: 60000, end: 180000 });
  assert.equal(editor.document.metadata.clips.b.name, "Kept");
  assert.deepEqual(validateProject(editor.document.project), []);
  assert.equal(editor.undo(), true);
  assert.equal(editor.document.project.timeline.tracks[0].clips[1], b);
  const unknown = editor.dispatch({
    type: "clip.replace",
    clip: { ...b, id: "nope" },
  });
  assert.equal(unknown.ok, false);
  assert.equal(unknown.error.code, "invalid_command");
});

test("clip.replace copies a composition another clip draws and drops one nothing draws any more", () => {
  const editor = createEditor({ document: sharedComposition() });
  const [, b, c] = editor.document.project.timeline.tracks[0].clips;
  const { composition: _drawn, ...bare } = c;
  assert.equal(
    editor.dispatch({
      type: "transaction",
      commands: [
        { type: "clip.replace", clip: { ...b, cache: "pin" } },
        { type: "clip.replace", clip: bare },
      ],
    }).ok,
    true,
  );
  const { project } = editor.document;
  const [a2, b2, c2] = project.timeline.tracks[0].clips;
  assert.equal(a2.composition.id, "shared");
  assert.notEqual(b2.composition.id, "shared");
  assert.equal(c2.composition ?? null, null);
  const ids = project.compositions.map((composition) => composition.id);
  assert.ok(ids.includes("shared"));
  assert.ok(ids.includes(b2.composition.id));
  assert.equal(ids.includes("solo"), false);
  assert.deepEqual(validateProject(project), []);
});

test("a compiled document is a project the engine accepts, whatever the graphs leave unread", async () => {
  const span = { start: 0, end: 120000 };
  const document = createDocument({
    schema_version: 1,
    id: "p",
    name: "Unread",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      { id: "s", kind: "video", locator: "test://s" },
      { id: "loose", kind: "image", locator: "test://loose.png" },
      { id: "unplaced", kind: "image", locator: "test://unplaced.png" },
      { id: "hidden", kind: "image", locator: "test://hidden.png" },
    ],
    timeline: {
      tracks: [
        {
          id: "t",
          name: "Video",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "s",
              timeline_range: span,
              source_range: span,
            },
          ],
        },
        {
          id: "t2",
          name: "Hidden",
          kind: "video",
          clips: [
            {
              id: "c2",
              source_id: "s",
              timeline_range: span,
              source_range: span,
            },
          ],
        },
      ],
    },
  });
  const editor = createEditor({ document });
  const ok = (command) => {
    const result = editor.dispatch(command);
    assert.equal(result.ok, true, result.error?.message);
  };
  const media = (id, source) => ({
    id,
    op: { type: "media", source_id: source },
  });
  ok({ type: "graph.create", clipId: "c" });
  ok({
    type: "graph.node.add",
    compositionId: "c-fx",
    node: media("loose-node", "loose"),
  });
  ok({
    type: "composition.create",
    compositionId: "lower-third",
    sourceId: "lower-third-source",
    name: "Lower third",
  });
  ok({
    type: "graph.node.add",
    compositionId: "lower-third",
    node: media("logo", "unplaced"),
  });
  ok({ type: "graph.output", compositionId: "lower-third", nodeId: "logo" });
  ok({ type: "graph.create", clipId: "c2" });
  ok({
    type: "graph.node.add",
    compositionId: "c2-fx",
    node: media("inset", "hidden"),
  });
  ok({ type: "graph.output", compositionId: "c2-fx", nodeId: "inset" });
  ok({ type: "track.metadata", id: "t2", patch: { enabled: false } });

  const { project, diagnostics } = compileEditorDocument(editor.document);
  assert.deepEqual(diagnostics, []);
  assert.deepEqual(validateProject(project), []);
  await editor.dispose();
});

test("a locked track keeps the LUT its generated source reads", () => {
  const raw = structuredClone(simple().project);
  raw.sources.push({
    id: "painted",
    kind: "generated",
    generator: {
      type: "effect",
      effect: { id: "test.paint", version: 1, resources: { look: "lut" } },
    },
  });
  raw.effect_resources = [{ id: "lut", kind: "lut3d", locator: "test://a" }];
  raw.timeline.tracks[0].clips.push({
    id: "p",
    source_id: "painted",
    timeline_range: { start: 1200000, end: 1320000 },
    source_range: { start: 0, end: 120000 },
  });
  const e = createEditor({ document: createDocument(raw) });
  e.dispatch({ type: "track.metadata", id: "t", patch: { locked: true } });
  const result = e.dispatch({
    type: "asset.put",
    asset: { id: "lut", kind: "lut3d", name: "b.cube", contentRevision: 9 },
    resource: { id: "lut", kind: "lut3d", locator: "test://b" },
  });
  assert.equal(result.ok, false, "the locked track's picture changes");
  assert.equal(result.error.code, "locked");
});

test("a clip put where another lies is refused with one code, however it got there", () => {
  const S = 120000;
  const base = simple();
  const at = (id, start) => ({
    ...base.project.timeline.tracks[0].clips[0],
    id,
    timeline_range: { start, end: start + S },
    source_range: { start: 0, end: S },
  });
  const document = createDocument({
    ...base.project,
    timeline: {
      tracks: [
        { ...base.project.timeline.tracks[0], clips: [at("a", 0), at("b", S)] },
      ],
    },
  });
  const move = { type: "clip.move", id: "a", at: S };
  const commands = {
    "clip.move": move,
    "clips.move": { type: "clips.move", moves: [{ id: "a", at: S }] },
    "clip.trim": { type: "clip.trim", id: "a", edge: "end", at: 1.5 * S },
    "clip.move in a transaction": { type: "transaction", commands: [move] },
    "clip.insert": { type: "clip.insert", trackId: "t", clip: at("n", S) },
  };
  const codes = {};
  for (const [name, command] of Object.entries(commands)) {
    const refused = executeCommand(document, command);
    assert.equal(refused.ok, false, name);
    assert.match(refused.error.message, /overlap without a transition/, name);
    codes[name] = refused.error.code;
  }
  const editor = createEditor({ document });
  editor.copy(["a"]);
  const pasted = editor.paste(S, () => "p");
  assert.equal(pasted.ok, false);
  assert.match(pasted.error.message, /overlap without a transition/);
  codes.paste = pasted.error.code;
  const file = JSON.parse(serializeDocument(document));
  file.project.timeline = 5;
  assert.throws(
    () => parseDocument(JSON.stringify(file)),
    (error) => {
      codes["a file that holds no project"] = error.code;
      return error instanceof EditorError;
    },
  );
  const { "a file that holds no project": unreadable, ...drops } = codes;
  assert.deepEqual([...new Set(Object.values(drops))], ["invalid_result"]);
  assert.equal(unreadable, "invalid_project");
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
  const iterate = Array.prototype[Symbol.iterator];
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
  Array.prototype[Symbol.iterator] = function () {
    steps += this.length;
    return iterate.call(this);
  };
  try {
    run();
  } finally {
    for (let i = 0; i < names.length; i += 1)
      Array.prototype[names[i]] = kept[i];
    Array.prototype[Symbol.iterator] = iterate;
  }
  return steps;
}
function talkingHead(count, { words = false, effects = false }) {
  const S = 120000;
  const raw = structuredClone(simple().project);
  if (effects)
    raw.compositions = Array.from({ length: count }, (_, i) => ({
      id: `grade${i}`,
      output: "blur",
      nodes: [
        { id: "clip", op: { type: "clip" } },
        {
          id: "blur",
          op: {
            type: "effect",
            input: "clip",
            effect: { id: "alpha2.effect.gaussian-blur", version: 1 },
          },
        },
      ],
    }));
  raw.timeline.tracks = [
    {
      id: "t",
      name: "t",
      kind: "video",
      clips: Array.from({ length: count }, (_, i) => ({
        id: `c${i}`,
        source_id: "s",
        timeline_range: { start: i * S, end: (i + 1) * S },
        source_range: { start: 0, end: S },
        ...(effects ? { composition: { id: `grade${i}` } } : {}),
      })),
    },
  ];
  if (words)
    raw.data = [
      {
        id: "words",
        kind: "words",
        anchor: { type: "source", source_id: "s" },
        words: [{ start: 0, end: S / 2, text: "word" }],
      },
    ];
  return createEditor({ document: createDocument(raw) }).document;
}
const stepsOf = (document, command) =>
  visited(() => {
    const result = executeCommand(document, command);
    assert.equal(result.ok, true, result.error?.message);
  });

test("a words set does not make each delete of a selection read the whole project", () => {
  const remove = (words, selected) =>
    stepsOf(talkingHead(1000, { words }), {
      type: "transaction",
      commands: Array.from({ length: selected }, (_, k) => ({
        type: "clip.delete",
        id: `c${10 * k}`,
      })),
    });
  const one = remove(true, 1) - remove(false, 1);
  assert.ok(one < 10 * 1000, `control: the set costs one delete ${one} steps`);
  const hundred = remove(true, 100) - remove(false, 100);
  assert.ok(
    hundred < 20 * 1000,
    `the set costs a hundred deletes ${hundred} steps, one delete ${one}`,
  );
});

test("adding a copy of a track with an effect on each clip takes steps linear in its clips", () => {
  const add = (count, effects) => {
    const document = talkingHead(count, { effects });
    const [track] = document.project.timeline.tracks;
    return stepsOf(document, {
      type: "track.add",
      track: {
        ...track,
        id: "copy",
        clips: track.clips.map((c) => ({ ...c, id: `${c.id}b` })),
      },
    });
  };
  const small = add(250, true);
  const large = add(1000, true);
  const plain = add(1000, false);
  assert.ok(
    large < 6 * small,
    `250 clips take ${small} steps, 1000 take ${large}; without effects 1000 take ${plain}`,
  );
});

test("pasting a selection takes steps linear in its clips", () => {
  const paste = (count) => {
    const e = createEditor({ document: talkingHead(count, { effects: true }) });
    e.copy(e.document.project.timeline.tracks[0].clips.map((c) => c.id));
    let next = 0;
    return visited(() => {
      const pasted = e.paste(count * 120000, () => `p${(next += 1)}`);
      assert.equal(pasted.ok, true, pasted.error?.message);
    });
  };
  const small = paste(250);
  const large = paste(1000);
  assert.ok(
    large < 6 * small,
    `250 clips take ${small} steps, 1000 take ${large}`,
  );
});

test("deleting a selection with one command takes steps linear in the clips", () => {
  for (const ripple of [false, true])
    for (const words of [false, true]) {
      const remove = (count) =>
        stepsOf(talkingHead(count, { words }), {
          type: "clips.delete",
          ids: Array.from({ length: count / 10 }, (_, k) => `c${10 * k}`),
          ripple,
        });
      const small = remove(250);
      const large = remove(1000);
      assert.ok(
        large < 6 * small,
        `ripple ${ripple}, words ${words}: 250 clips take ${small} steps, 1000 take ${large}`,
      );
    }
});

test("the commands of a transaction do not each index the whole document", () => {
  const S = 120000;
  const count = 1000;
  const raw = structuredClone(simple().project);
  raw.timeline.tracks = [
    {
      id: "t",
      name: "t",
      kind: "video",
      clips: Array.from({ length: count }, (_, i) => ({
        id: `c${i}`,
        source_id: "s",
        timeline_range: { start: 2 * i * S, end: (2 * i + 1) * S },
        source_range: { start: 0, end: S },
      })),
    },
  ];
  const { document } = createEditor({ document: createDocument(raw) });
  const insert = Map.prototype.set;
  const inserts = (commands) => {
    let made = 0;
    Map.prototype.set = function (key, value) {
      made += 1;
      return insert.call(this, key, value);
    };
    try {
      const result = executeCommand(document, {
        type: "transaction",
        commands: Array.from({ length: commands }, (_, i) => ({
          type: "clip.update",
          id: `c${i}`,
          patch: { blend_mode: "screen" },
        })),
      });
      assert.equal(result.ok, true, result.error?.message);
    } finally {
      Map.prototype.set = insert;
    }
    return made;
  };
  inserts(1);
  const one = inserts(1);
  const hundred = inserts(100);
  assert.ok(one < 4 * count, `control: one command writes ${one} entries`);
  assert.ok(
    hundred < one + 10 * count,
    `a hundred commands write ${hundred} entries, one writes ${one}`,
  );
});

test("an index carried from command to command is the one a fresh look gives", async () => {
  const { carryIndex, withCarriedIndex } =
    await import("../dist/core/document-index.js");
  let seed = 11;
  const random = (below) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return Math.floor((seed / 2147483648) * below);
  };
  const S = 120000;
  let document = talkingHead(20, { effects: true });
  const steps = [];
  for (let i = 0; i < 400; i += 1) {
    const { tracks } = document.project.timeline;
    const track = tracks[random(tracks.length)];
    const all = tracks.flatMap((t) => t.clips);
    const any = all[random(all.length)];
    const length = any && any.timeline_range.end - any.timeline_range.start;
    const at = random(60) * S;
    const command = [
      () => ({
        type: "clip.insert",
        trackId: track.id,
        clip: {
          id: `n${i}`,
          source_id: "s",
          timeline_range: { start: at, end: at + S },
          source_range: { start: 0, end: S },
        },
      }),
      () => ({ type: "clip.move", id: any.id, trackId: track.id, at }),
      () => ({
        type: "clip.split",
        id: any.id,
        at: any.timeline_range.start + Math.floor(length / 2),
        newId: `s${i}`,
      }),
      () => ({ type: "clip.update", id: any.id, patch: { motion_blur: true } }),
      () => ({ type: "clip.delete", id: any.id, ripple: random(2) === 0 }),
      () => ({
        type: "track.add",
        track: { id: `t${i}`, name: "T", kind: "video", clips: [] },
      }),
      () => ({ type: "track.remove", id: track.id }),
      () => ({
        type: "track.reorder",
        ids: tracks.map((t) => t.id).reverse(),
      }),
    ][any && tracks.length > 1 ? random(8) : all.length ? 5 : 0]();
    const result = executeCommand(document, command);
    if (!result.ok) continue;
    document = result.value;
    steps.push(document);
  }
  assert.ok(steps.length > 150, `${steps.length} commands were accepted`);
  const start = { ...steps[0] };
  const { clips } = indexDocument(start);
  const before = [...clips.keys()];
  withCarriedIndex(start, (working) =>
    steps.slice(1).reduce((from, step) => {
      const to = { ...step };
      carryIndex(from, to);
      const fresh = indexDocument({ ...step });
      const carried = indexDocument(to);
      assert.deepEqual(
        new Map([...carried.clips].sort()),
        new Map([...fresh.clips].sort()),
      );
      assert.deepEqual(
        [...carried.tracks.keys()].sort(),
        [...fresh.tracks.keys()].sort(),
      );
      return to;
    }, working),
  );
  assert.deepEqual([...indexDocument(start).clips.keys()], before);
});

test("a refused transaction leaves the document's index as it was", () => {
  const document = talkingHead(5, {});
  const { clips } = indexDocument(document);
  const before = [...clips];
  const refused = executeCommand(document, {
    type: "transaction",
    commands: [
      { type: "clip.delete", id: "c0" },
      { type: "clip.update", id: "c1", patch: { motion_blur: true } },
      { type: "clip.delete", id: "none" },
    ],
  });
  assert.equal(refused.ok, false);
  assert.equal(indexDocument(document).clips, clips);
  assert.deepEqual([...clips], before);
});

test("a gesture step on one clip's effect checks that clip, not every clip", async () => {
  const { Session } = await import("node:inspector/promises");
  const S = 120000;
  const count = 600;
  const look = (radius) => ({
    id: "alpha2.effect.gaussian-blur",
    version: 1,
    params: {
      radius: { mode: "constant", value: { type: "float", value: radius } },
    },
  });
  const ids = Array.from({ length: count }, (_, i) => `c${i}`);
  const raw = {
    ...structuredClone(simple().project),
    compositions: ids.map((id) => ({
      id: `${id}-fx`,
      nodes: [
        { id: "clip", op: { type: "clip" } },
        { id: "soft", op: { type: "effect", input: "clip", effect: look(0) } },
      ],
      output: "soft",
    })),
  };
  raw.timeline.tracks = [
    {
      id: "t",
      name: "t",
      kind: "video",
      clips: ids.map((id, i) => ({
        id,
        source_id: "s",
        timeline_range: { start: 2 * i * S, end: (2 * i + 1) * S },
        source_range: { start: 0, end: S },
        composition: { id: `${id}-fx` },
      })),
    },
  ];
  assert.deepEqual(validateProject(raw), []);
  const e = createEditor({ document: createDocument(raw) });
  const session = new Session();
  session.connect();
  await session.post("Profiler.enable");
  const checks = async (command) => {
    const gesture = e.beginGesture();
    assert.equal(gesture.update(command(1)).ok, true);
    await session.post("Profiler.startPreciseCoverage", { callCount: true });
    assert.equal(gesture.update(command(2)).ok, true);
    const { result } = await session.post("Profiler.takePreciseCoverage");
    await session.post("Profiler.stopPreciseCoverage");
    gesture.cancel();
    return result
      .flatMap((script) => script.functions)
      .filter((f) => /^(clip|composition)Problems$/.test(f.functionName))
      .reduce((sum, f) => sum + f.ranges[0].count, 0);
  };
  const move = await checks((n) => ({ type: "clip.move", id: "c0", at: n }));
  const effect = await checks((n) => ({
    type: "effect.update",
    id: "c0",
    instanceId: "soft",
    effect: look(n / 100),
  }));
  session.disconnect();
  assert.ok(move >= 1 && move < 10, `control: a move checks ${move}`);
  assert.ok(effect < 10, `an effect step checks ${effect} of ${2 * count}`);
});

test("undefined in a patch removes an optional field, and undo brings it back", () => {
  const base = simple();
  const visual = { opacity: { mode: "constant", value: 0.5 } };
  const clipOf = (document) => document.project.timeline.tracks[0].clips[0];
  for (const [set, field, read] of [
    [
      { type: "clip.metadata", id: "c", patch: { name: "Take 3" } },
      "name",
      (document) => document.metadata.clips.c,
    ],
    [
      { type: "track.metadata", id: "t", patch: { color: "#ff0000" } },
      "color",
      (document) => document.metadata.tracks.t,
    ],
    [{ type: "clip.update", id: "c", patch: { visual } }, "visual", clipOf],
    [
      {
        type: "track.update",
        id: "t",
        patch: { audio: { gain: { mode: "constant", value: 0.5 } } },
      },
      "audio",
      (document) => document.project.timeline.tracks[0],
    ],
    [
      { type: "project.update", patch: { audio: { limiter: null } } },
      "audio",
      (document) => document.project,
    ],
  ]) {
    const e = createEditor({ document: base });
    const go = (command) => {
      const result = e.dispatch(command);
      assert.ok(result.ok, `${command.type}: ${result.error?.message}`);
    };
    go(set);
    const before = structuredClone(read(e.document)[field]);
    assert.ok(before !== undefined, set.type);
    go({ ...set, patch: { [field]: undefined } });
    assert.equal(field in (read(e.document) ?? {}), false, set.type);
    assert.deepEqual(JSON.parse(serializeDocument(e.document)), {
      ...JSON.parse(serializeDocument(base)),
    });
    assert.ok(e.undo());
    assert.deepEqual(read(e.document)[field], before, set.type);
  }
});

test("undefined clears the export range, and is refused by name for a required field", () => {
  const e = createEditor({ document: simple() });
  const range = { start: 0, end: 120000 };
  assert.ok(
    e.dispatch({ type: "metadata.update", patch: { exportRange: range } }).ok,
  );
  assert.ok(
    e.dispatch({ type: "metadata.update", patch: { exportRange: undefined } })
      .ok,
  );
  assert.equal(e.document.metadata.exportRange, null);
  const nameless = e.dispatch({
    type: "track.update",
    id: "t",
    patch: { name: undefined },
  });
  assert.equal(nameless.ok, false);
  assert.match(nameless.error.message, /name/);
});

test("what a transaction places and removes again leaves no metadata", () => {
  const e = createEditor({ document: simple() });
  const before = e.document.metadata;
  const second = { start: 0, end: 120000 };
  const passing = e.dispatch({
    type: "transaction",
    commands: [
      {
        type: "track.add",
        track: {
          id: "passing",
          name: "Passing",
          kind: "video",
          clips: [],
        },
      },
      {
        type: "track.add",
        track: {
          id: "lines",
          name: "Lines",
          kind: "caption",
          captions: { cues: [] },
        },
      },
      {
        type: "cue.add",
        trackId: "lines",
        instanceId: "line",
        cue: { timeline_range: second, text: "A" },
      },
      { type: "track.metadata", id: "passing", patch: { color: "#ff0000" } },
      {
        type: "clip.insert",
        trackId: "passing",
        clip: {
          id: "placed",
          source_id: "s",
          timeline_range: second,
          source_range: second,
        },
        name: "Placed",
      },
      { type: "track.remove", id: "passing" },
      { type: "track.remove", id: "lines" },
    ],
  });
  assert.ok(passing.ok, passing.error?.message);
  const { clips, tracks, instanceIds } = e.document.metadata;
  assert.deepEqual(
    { clips, tracks, instanceIds },
    {
      clips: before.clips,
      tracks: before.tracks,
      instanceIds: before.instanceIds,
    },
  );

  const gesture = e.beginGesture();
  const held = e.document.metadata;
  assert.ok(gesture.update({ type: "clip.move", id: "c", at: 240000 }).ok);
  assert.equal(e.draft.metadata, held);
  gesture.cancel();
});
