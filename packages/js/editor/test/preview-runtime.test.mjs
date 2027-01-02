import {
  FakeCanvas,
  failingWorker,
  resetPageGpuLosses,
  workingWorker,
} from "./support/preview-stubs.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import {
  createEditor,
  createEmptyDocument,
  EditorError,
} from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const { createBrowserBridge } = skip
  ? {}
  : await import("../dist/browser/index.js");

let wasm = null;
async function engineWasm() {
  if (wasm) return wasm;
  wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const ok = (result) => assert.ok(result.ok, result.error?.message);
const settle = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

function addColor(editor) {
  const id = crypto.randomUUID();
  const trackId = crypto.randomUUID();
  ok(
    editor.dispatch({
      type: "transaction",
      commands: [
        {
          type: "asset.put",
          asset: { id, kind: "generated", name: "Color", contentRevision: 0 },
          source: {
            id,
            kind: "generated",
            generator: {
              type: "fill",
              paint: {
                type: "solid",
                color: { red: 0.8, green: 0.3, blue: 0.2, alpha: 1 },
              },
            },
          },
        },
        {
          type: "track.add",
          track: { id: trackId, kind: "video", name: "V1", clips: [] },
        },
        {
          type: "clip.insert",
          trackId,
          clip: {
            id: crypto.randomUUID(),
            source_id: id,
            timeline_range: { start: 0, end: 120000 },
            source_range: { start: 0, end: 120000 },
            time_map: { type: "forward" },
          },
        },
      ],
    }),
  );
  return trackId;
}

async function session({
  workerFactory,
  document,
  previewScale,
  previewShutterSamples,
  workerRequestTimeoutMs,
  videoConversion,
} = {}) {
  resetPageGpuLosses();
  const reported = [];
  const editor = createEditor({
    document: document ?? createEmptyDocument({ width: 64, height: 36 }),
  });
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions: await engineWasm(),
    runtimeAssets: workerFactory ? { workerFactory } : {},
    onError: (error) => reported.push(error),
    ...(previewScale === undefined ? {} : { previewScale }),
    ...(previewShutterSamples === undefined ? {} : { previewShutterSamples }),
    ...(workerRequestTimeoutMs === undefined ? {} : { workerRequestTimeoutMs }),
    ...(videoConversion === undefined ? {} : { videoConversion }),
  });
  return { editor, bridge, reported };
}

const latestEngine = () => globalThis.stubEngine.engines.at(-1);

for (const fail of ["init", "load", "replace-project"]) {
  test(
    `a preview worker that fails at ${fail} hands the surface to the main renderer`,
    { skip },
    async () => {
      let worker;
      const { editor, bridge, reported } = await session({
        workerFactory: () => (worker = failingWorker(fail)),
      });
      addColor(editor);
      const canvas = new FakeCanvas(64, 36);
      const surface = await bridge.bindPreview(canvas);
      const rendered = await bridge.seek(0);
      const again = await bridge.seek(0);
      assert.equal(rendered, true);
      assert.equal(again, true);
      assert.equal(bridge.previewBackend, "main-thread");
      assert.ok(worker.terminated, "the failed worker is let go");
      assert.ok(latestEngine().renders.length >= 2);
      assert.ok(canvas.transferred >= 2, `copied ${canvas.transferred}`);
      assert.deepEqual(
        reported.map((e) => e.code),
        ["preview_worker_failed"],
      );
      await surface.dispose();
      await bridge.dispose();
      editor.dispose();
    },
  );
}

test(
  "a worker seek that fails keeps drawing on a bound OffscreenCanvas",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session({
      workerFactory: () => failingWorker("seek"),
    });
    addColor(editor);
    const canvas = new FakeCanvas(64, 36);
    await bridge.bindPreview(canvas);
    assert.equal(await bridge.seek(0), true);
    const copied = canvas.transferred;
    assert.equal(await bridge.seek(12000), true);
    assert.equal(bridge.previewBackend, "main-thread");
    assert.ok(canvas.transferred > copied, "later frames reach the surface");
    assert.deepEqual(
      reported.map((e) => e.code),
      ["preview_worker_failed"],
    );
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a source error in the worker is reported once and keeps the worker",
  { skip },
  async () => {
    // A source the browser cannot hand over fails in the worker as on the main thread, so the
    // worker is not at fault.
    let worker;
    const { editor, bridge, reported } = await session({
      workerFactory: () =>
        (worker = failingWorker("seek", "PLANAR_DECODE_UNAVAILABLE", {
          name: "PlanarDecodeUnavailableError",
          fatal: false,
        })),
    });
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await bridge.seek(0);
    await bridge.seek(12000);
    await bridge.seek(24000);
    assert.equal(bridge.previewBackend, "worker");
    assert.equal(worker.terminated, false, "the worker is kept");
    assert.deepEqual(
      reported.map((e) => e.code),
      ["PLANAR_DECODE_UNAVAILABLE"],
    );
    assert.equal(bridge.previewIssue, "injected seek failure");
    await bridge.dispose();
    editor.dispose();
  },
);

test("a wasm trap in the worker still abandons it", { skip }, async () => {
  let worker;
  const { editor, bridge, reported } = await session({
    workerFactory: () =>
      (worker = failingWorker("seek", "WASM_TRAP", {
        name: "RuntimeError",
        fatal: true,
      })),
  });
  addColor(editor);
  await bridge.bindPreview(new FakeCanvas(64, 36));
  assert.equal(await bridge.seek(0), true);
  assert.equal(bridge.previewBackend, "main-thread");
  assert.ok(worker.terminated);
  assert.deepEqual(
    reported.map((e) => e.code),
    ["preview_worker_failed"],
  );
  assert.equal(reported[0].cause.code, "WASM_TRAP");
  await bridge.dispose();
  editor.dispose();
});

test(
  "a preview made again after a lost GPU stays on the main thread once the worker was given up",
  { skip },
  async () => {
    let workers = 0;
    const { editor, bridge, reported } = await session({
      workerFactory: () => (workers++, failingWorker("seek")),
    });
    addColor(editor);
    const canvas = new FakeCanvas(64, 36);
    await bridge.bindPreview(canvas);
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.previewBackend, "main-thread");
    const lostEngine = latestEngine();
    lostEngine.render = async () => {
      lostEngine.deviceLost = true;
      throw Object.assign(new Error("the device was lost"), {
        code: "GPU_DEVICE_LOST",
      });
    };
    const copied = canvas.transferred;
    assert.equal(await bridge.seek(12000), true);
    assert.equal(bridge.previewRecoveries, 1);
    assert.notEqual(latestEngine(), lostEngine);
    assert.equal(bridge.previewBackend, "main-thread");
    assert.equal(workers, 1, "the failed worker is not started again");
    assert.ok(
      canvas.transferred > copied,
      "the new renderer's frame is copied",
    );
    assert.equal(await bridge.seek(24000), true);
    assert.deepEqual(
      reported.map((e) => e.code),
      ["preview_worker_failed"],
    );
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(workers, 2);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a preview worker that loses its GPU is replaced by the main renderer without a report",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session({
      workerFactory: () => failingWorker("seek", "GPU_DEVICE_LOST"),
    });
    addColor(editor);
    const canvas = new FakeCanvas(64, 36);
    await bridge.bindPreview(canvas);
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.previewBackend, "main-thread");
    assert.ok(canvas.transferred >= 1);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "Play with every content track hidden plays nothing, never the last loaded project",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    const trackId = addColor(editor);
    const canvas = new FakeCanvas(64, 36);
    await bridge.bindPreview(canvas);
    assert.equal(await bridge.seek(0), true);
    ok(
      editor.dispatch({
        type: "track.metadata",
        id: trackId,
        patch: { enabled: false },
      }),
    );
    await settle(20);
    assert.equal(await bridge.seek(0), false);
    const before = latestEngine().renders.length;
    await bridge.play();
    await settle(40);
    assert.equal(bridge.playing, false);
    assert.equal(latestEngine().renders.length, before);
    bridge.pause();
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "Play in a document opened with its only track hidden neither throws nor plays",
  { skip },
  async () => {
    const first = createEditor({
      document: createEmptyDocument({ width: 64, height: 36 }),
    });
    const trackId = addColor(first);
    ok(
      first.dispatch({
        type: "track.metadata",
        id: trackId,
        patch: { enabled: false },
      }),
    );
    const { editor, bridge, reported } = await session({
      document: first.document,
    });
    first.dispose();
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await bridge.play();
    await settle(20);
    assert.equal(bridge.playing, false);
    assert.equal(latestEngine().renders.length, 0);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "playback goes on after the preview recovers from a lost GPU, without a report",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    await bridge.play(1, { loop: true });
    await settle(60);
    assert.equal(bridge.playing, true);
    const lostEngine = latestEngine();
    lostEngine.render = async () => {
      lostEngine.deviceLost = true;
      throw Object.assign(new Error("the device was lost"), {
        code: "GPU_DEVICE_LOST",
      });
    };
    for (let wait = 0; wait < 100 && bridge.previewRecoveries === 0; wait++)
      await settle(10);
    assert.equal(bridge.previewRecoveries, 1);
    const recovered = latestEngine();
    assert.notEqual(recovered, lostEngine);
    const from = bridge.tick;
    await until(() => bridge.tick > from && recovered.renders.length >= 2);
    assert.equal(bridge.playing, true, "playback goes on");
    assert.ok(
      bridge.tick > from,
      `the time moves on: ${from} -> ${bridge.tick}`,
    );
    assert.ok(recovered.renders.length >= 2, "the new renderer draws it");
    assert.deepEqual(reported, []);

    recovered.render = async () => {
      recovered.deviceLost = true;
      bridge.pause();
      throw Object.assign(new Error("the device was lost"), {
        code: "GPU_DEVICE_LOST",
      });
    };
    for (let wait = 0; wait < 100 && bridge.previewRecoveries === 1; wait++)
      await settle(10);
    await settle(60);
    assert.equal(bridge.playing, false);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a failed preview render a caller awaits is reported to that caller only",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    let failure = "injected render failure";
    latestEngine().render = async () => {
      throw new Error(failure);
    };
    await assert.rejects(bridge.seek(0), /injected render failure/);
    await settle();
    assert.deepEqual(reported, []);
    failure = "another render failure";
    ok(editor.dispatch({ type: "project.update", patch: { name: "edited" } }));
    await settle(40);
    assert.deepEqual(
      reported.map((e) => e.message),
      ["another render failure"],
    );
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a preview that waits for media names it by the asset's name",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    ok(
      editor.dispatch({
        type: "asset.put",
        asset: {
          id: "src-0b7c2a6e",
          kind: "video",
          name: "interview.mov",
          contentRevision: 0,
          missing: true,
        },
        source: { id: "src-0b7c2a6e", kind: "video", locator: "browser://x" },
      }),
    );
    const trackId = crypto.randomUUID();
    ok(
      editor.dispatch({
        type: "transaction",
        commands: [
          {
            type: "track.add",
            track: { id: trackId, kind: "video", name: "V1", clips: [] },
          },
          {
            type: "clip.insert",
            trackId,
            clip: {
              id: crypto.randomUUID(),
              source_id: "src-0b7c2a6e",
              timeline_range: { start: 0, end: 120000 },
              source_range: { start: 0, end: 120000 },
              time_map: { type: "forward" },
            },
          },
        ],
      }),
    );
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await assert.rejects(bridge.seek(0), {
      code: "missing_asset",
      entityId: "src-0b7c2a6e",
      message: "Relink interview.mov before preview",
    });
    await bridge.dispose();
    editor.dispose();
  },
);

/**
 * Moves one frame (4000 ticks, 30 fps) per step; a waiting policy moves only once it was presented.
 */
function frameClock(policy, frameRate, rate, tick) {
  let at = tick;
  const waits = policy === "preserve_every_video_frame";
  let first = true;
  return {
    step(now, heard, waiting, presented) {
      if (first) first = false;
      else if (!waits || presented) at += 4000 * Math.sign(rate);
      return { tick: at, waitForFrame: waits, free() {} };
    },
    free() {},
  };
}

test(
  "the preview's renderer is idle only while nothing plays",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await bridge.seek(0);
    const engine = latestEngine();
    assert.equal(engine.idle, true);
    await bridge.play();
    assert.equal(engine.idle, false);
    bridge.pause();
    assert.equal(engine.idle, true);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a waiting policy asks for each frame once and moves on only after it is shown",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await bridge.seek(0);
    const engine = latestEngine();
    const from = engine.renders.length;
    globalThis.stubEngine.clock = frameClock;
    try {
      await bridge.play(1, { policy: "preserve_every_video_frame" });
      await settle(150);
      bridge.pause();
    } finally {
      globalThis.stubEngine.clock = null;
    }
    const rendered = engine.renders
      .slice(from)
      .map((r) => Math.round(r.seconds * 120000));
    const ticks =
      rendered.at(-1) === 116000 && rendered.at(-2) === 116000
        ? rendered.slice(0, -1)
        : rendered;
    assert.ok(ticks.length >= 3, `rendered ${ticks}`);
    assert.deepEqual(
      ticks,
      ticks.map((_, i) => i * 4000),
      "every frame, in order, once",
    );
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "playback stops on the last frame's start, and a loop starts again from the range's start",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    globalThis.stubEngine.clock = frameClock;
    try {
      await bridge.seek(108000);
      await bridge.play(1);
      for (let i = 0; i < 100 && bridge.playing; i++) await settle(5);
      assert.equal(bridge.playing, false);
      assert.equal(bridge.tick, 116000);
      await bridge.seek(108000);
      await bridge.play(1, { loop: true });
      let restarted = false;
      for (let i = 0; i < 200 && !restarted; i++) {
        await settle(5);
        restarted = bridge.playing && bridge.tick < 108000;
      }
      bridge.pause();
      assert.ok(restarted, `tick ${bridge.tick}`);
    } finally {
      globalThis.stubEngine.clock = null;
    }
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "an edit during playback plays on with the edited project, and a pause or seek first keeps it stopped",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    globalThis.stubEngine.clock = frameClock;
    try {
      await bridge.play(1, { loop: true });
      await settle(40);
      assert.equal(bridge.playing, true);
      const engine = latestEngine();
      const loads = engine.loads.length;
      ok(
        editor.dispatch({
          type: "track.add",
          track: {
            id: crypto.randomUUID(),
            kind: "video",
            name: "V2",
            clips: [],
          },
        }),
      );
      await until(() => engine.loads.length > loads);
      assert.ok(engine.loads.length > loads, "the edited project is loaded");
      const edited = engine.loads.at(-1);
      assert.equal(edited.timeline.tracks.length, 2);
      const from = bridge.tick;
      const drawn = engine.renders.length;
      await until(() => bridge.tick !== from && engine.renders.length > drawn);
      assert.equal(bridge.playing, true, "playback goes on");
      assert.notEqual(bridge.tick, from, "the time moves on");
      assert.ok(engine.renders.length > drawn, "frames are drawn");
      assert.equal(
        engine.renders.at(-1).project,
        edited,
        "from the edited project",
      );

      ok(editor.dispatch({ type: "project.update", patch: { name: "a" } }));
      ok(
        editor.dispatch({
          type: "track.add",
          track: {
            id: crypto.randomUUID(),
            kind: "video",
            name: "V3",
            clips: [],
          },
        }),
      );
      bridge.pause();
      await settle(80);
      assert.equal(bridge.playing, false);

      await bridge.play(1, { loop: true });
      await settle(40);
      ok(
        editor.dispatch({
          type: "track.add",
          track: {
            id: crypto.randomUUID(),
            kind: "video",
            name: "V4",
            clips: [],
          },
        }),
      );
      await settle(40);
      await bridge.seek(0);
      await settle(80);
      assert.equal(bridge.playing, false);
      assert.equal(bridge.tick, 0);
    } finally {
      globalThis.stubEngine.clock = null;
    }
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

function slowClock(policy, frameRate, rate, tick) {
  let at = tick;
  return {
    step: () => ({ tick: (at += 100), waitForFrame: false, free() {} }),
    free() {},
  };
}

async function soundingSession(t, options) {
  const { editor, bridge, reported } = await session(options);
  const trackId = addColor(editor);
  await bridge.bindPreview(new FakeCanvas(64, 36));
  const mixer = globalThis.stubEngine.mixers.at(-1);
  const sound = {
    calls: [],
    tick: null,
    updated: null,
    starting: null,
    range: null,
    movesRange: true,
  };
  Object.defineProperties(mixer, {
    supported: { get: () => true },
    tick: { get: () => sound.tick },
  });
  mixer.resume = async () => {};
  mixer.attach = async () => {
    mixer.stop();
    sound.calls.push("attach");
    return true;
  };
  mixer.start = async (from, _rate, range) => {
    await sound.starting;
    sound.calls.push("start");
    sound.tick = from;
    sound.range = range;
  };
  mixer.setRange = (range) => {
    if (sound.movesRange) sound.range = range;
    return sound.movesRange;
  };
  mixer.stop = () => {
    if (sound.tick !== null) sound.calls.push("stop");
    sound.tick = null;
  };
  mixer.update = (engine, project) => {
    if (sound.tick === null) return false;
    sound.calls.push("update");
    sound.updated = project;
    return true;
  };
  globalThis.stubEngine.audible = () => true;
  globalThis.stubEngine.clock = slowClock;
  t.after(async () => {
    delete globalThis.stubEngine.audible;
    globalThis.stubEngine.clock = null;
    await bridge.dispose();
    editor.dispose();
  });
  await bridge.seek(0);
  const clipId = editor.document.project.timeline.tracks[0].clips[0].id;
  return { editor, bridge, reported, sound, trackId, clipId };
}

const fader = (id, value) => ({
  type: "track.update",
  id,
  patch: { audio: { gain: { mode: "constant", value } } },
});

test(
  "Play asked while bindings are pending plays once the last is made, and only that one is built",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    globalThis.stubEngine.clock = slowClock;
    try {
      const made = globalThis.stubEngine.engines.length;
      const canvases = Array.from({ length: 10 }, () => new FakeCanvas(64, 36));
      const bindings = canvases.map((canvas) => bridge.bindPreview(canvas));
      await bridge.play();
      assert.equal(bridge.playing, true);
      assert.equal(globalThis.stubEngine.engines.length - made, 1);
      await until(() => bridge.tick > 0);
      const surfaces = await Promise.all(bindings);
      assert.equal(surfaces[0].canvas, canvases[9]);

      const again = [1, 2].map(() => bridge.bindPreview(canvases[0]));
      const starting = bridge.play();
      bridge.pause();
      await Promise.all([...again, starting]);
      assert.equal(bridge.playing, false, "a pause after Play wins");
    } finally {
      globalThis.stubEngine.clock = null;
    }
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "Play asked while the first binding is pending starts its sound",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    const starts = [];
    const { mixers } = globalThis.stubEngine;
    globalThis.stubEngine.mixers = {
      push(mixer) {
        mixer.start = async (from) => void starts.push(from);
      },
    };
    globalThis.stubEngine.audible = () => true;
    globalThis.stubEngine.clock = slowClock;
    try {
      const bound = bridge.bindPreview(new FakeCanvas(64, 36));
      await bridge.play();
      await bound;
      assert.deepEqual(starts, [0]);
    } finally {
      globalThis.stubEngine.mixers = mixers;
      delete globalThis.stubEngine.audible;
      globalThis.stubEngine.clock = null;
    }
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

const heardClock = () => ({
  step: (_now, heard) => ({
    tick: Math.floor((heard ?? 0) / 4000) * 4000,
    waitForFrame: false,
    free() {},
  }),
  free() {},
});

const exporting = (start, end) => ({
  type: "metadata.update",
  patch: { exportRange: { start, end } },
});

test(
  "a loop with sound wraps the picture in place and the sound goes on",
  { skip },
  async (t) => {
    const { editor, bridge, reported, sound } = await soundingSession(t);
    globalThis.stubEngine.clock = heardClock;
    ok(editor.dispatch(exporting(20_000, 60_000)));
    await bridge.seek(40_000);
    sound.calls.length = 0;
    await bridge.play(1, { loop: true });
    assert.deepEqual(sound.range, { start: 20_000, end: 60_000, loop: true });
    for (const [heard, shown] of [
      [56_000, 56_000],
      [60_000, 20_000],
      [99_999, 56_000],
      [100_000, 20_000],
      [180_000, 20_000],
    ]) {
      sound.tick = heard;
      await settle(40);
      assert.equal(bridge.tick, shown, `heard at ${heard}`);
      assert.equal(latestEngine().renders.at(-1).seconds, shown / 120_000);
      assert.equal(bridge.playing, true);
    }
    assert.deepEqual(sound.calls, ["start"]);

    ok(editor.dispatch(exporting(20_000, 64_000)));
    await settle(40);
    assert.deepEqual(sound.calls, ["start"]);
    assert.deepEqual(sound.range, { start: 20_000, end: 64_000, loop: true });
    sound.movesRange = false;
    ok(editor.dispatch(exporting(24_000, 64_000)));
    await settle(40);
    assert.deepEqual(sound.calls, ["start", "stop", "start"]);
    assert.deepEqual(sound.range, { start: 24_000, end: 64_000, loop: true });
    assert.equal(bridge.playing, true);

    bridge.pause();
    await bridge.seek(80_000);
    await bridge.play(1, { loop: true });
    assert.equal(sound.tick, 24_000, "a loop asked past its end starts over");
    assert.deepEqual(reported, []);
  },
);

test(
  "a range without a loop ends the sound with it and shows its last frame",
  { skip },
  async (t) => {
    const { editor, bridge, sound } = await soundingSession(t);
    globalThis.stubEngine.clock = heardClock;
    ok(editor.dispatch(exporting(0, 60_000)));
    await bridge.play();
    assert.deepEqual(sound.range, { start: 0, end: 60_000, loop: false });
    sound.tick = 60_000;
    await until(() => !bridge.playing);
    await settle(20);
    assert.equal(bridge.tick, 56_000);
    assert.equal(latestEngine().renders.at(-1).seconds, 56_000 / 120_000);
  },
);

for (const [policy, rate] of [
  ["silent_scrub", 1],
  ["silent_scrub", -1],
  ["preserve_every_video_frame", 1],
  ["preserve_every_video_frame", -1],
  ["offline_exact", -1],
])
  test(
    `a silent loop under ${policy} at ${rate} shows each frame of the range and stays playing`,
    { skip },
    async () => {
      const { editor, bridge, reported } = await session();
      addColor(editor);
      const { PlaybackClock } = await engineWasm();
      const waits = policy !== "silent_scrub";
      globalThis.stubEngine.clock = (_policy, { num, den }, ...rest) =>
        new PlaybackClock(policy, num, den, ...rest);
      try {
        await bridge.bindPreview(new FakeCanvas(64, 36));
        ok(editor.dispatch(exporting(16_000, 32_000)));
        await bridge.seek(rate > 0 ? 16_000 : 28_000);
        const engine = latestEngine();
        engine.renders.length = 0;
        let stopped = false;
        await bridge.play(rate, { policy, loop: true });
        const from = performance.now();
        while (performance.now() - from < 900) {
          stopped ||= !bridge.playing;
          await settle(5);
        }
        bridge.pause();
        assert.equal(stopped, false);
        const frames = engine.renders.map(({ seconds }) =>
          Math.round(seconds * 30),
        );
        const range = rate > 0 ? [4, 5, 6, 7] : [7, 6, 5, 4];
        assert.ok(frames.length >= 9, `${frames}`);
        assert.ok(
          frames.every((frame) => range.includes(frame)),
          `${frames}`,
        );
        if (waits)
          assert.deepEqual(
            frames.slice(0, 9),
            [...range, ...range, ...range].slice(0, 9),
          );
      } finally {
        globalThis.stubEngine.clock = null;
      }
      assert.deepEqual(reported, []);
      await bridge.dispose();
      editor.dispose();
    },
  );

test(
  "a draft and a committed edit play on without stopping the sound",
  { skip },
  async (t) => {
    const { editor, bridge, reported, sound, trackId, clipId } =
      await soundingSession(t);
    await bridge.play(1, { loop: true });
    await settle(20);
    sound.calls.length = 0;
    const engine = latestEngine();

    const gesture = editor.beginGesture();
    ok(gesture.update(fader(trackId, 0.5)));
    const updateOnScreen = () =>
      sound.updated && engine.renders.at(-1)?.project === sound.updated;
    await until(updateOnScreen);
    assert.equal(bridge.playing, true);
    assert.deepEqual(sound.calls, ["update"]);
    assert.equal(
      sound.updated.timeline.tracks[0].audio.gain.value,
      0.5,
      "the draft's fader",
    );
    assert.equal(engine.renders.at(-1).project, sound.updated);

    for (const value of [0.4, 0.3, 0.2])
      ok(gesture.update(fader(trackId, value)));
    assert.equal(gesture.commit(), true);
    await settle(40);
    ok(
      editor.dispatch({
        type: "clip.trim",
        id: clipId,
        edge: "end",
        at: 100000,
      }),
    );
    await until(
      () =>
        sound.updated.timeline.tracks[0].clips[0].timeline_range.end ===
          100000 && updateOnScreen(),
    );
    assert.equal(bridge.playing, true);
    assert.ok(
      sound.calls.every((call) => call === "update"),
      `${sound.calls}`,
    );
    assert.equal(sound.updated.timeline.tracks[0].audio.gain.value, 0.2);
    assert.equal(engine.renders.at(-1).project, sound.updated);
    assert.equal(
      sound.updated.timeline.tracks[0].clips[0].timeline_range.end,
      100000,
    );
    assert.deepEqual(reported, []);
  },
);

test(
  "a pause or seek right after an edit stops playback and shows the edit",
  { skip },
  async (t) => {
    const { editor, bridge, reported, sound, trackId } =
      await soundingSession(t);
    const engine = latestEngine();
    for (const [value, stop] of [
      [0.5, () => bridge.pause()],
      [0.4, () => bridge.seek(4000)],
    ]) {
      await bridge.play(1, { loop: true });
      await settle(20);
      ok(editor.dispatch(fader(trackId, value)));
      await stop();
      await settle(40);
      assert.equal(bridge.playing, false);
      assert.equal(sound.tick, null);
      const last = engine.renders.at(-1);
      assert.equal(last.project.timeline.tracks[0].audio.gain.value, value);
      assert.equal(Math.round(last.seconds * 120000), bridge.tick);
    }
    assert.deepEqual(reported, []);
  },
);

test(
  "a pause while an edit is loading still shows the edit",
  { skip },
  async (t) => {
    const worker = workingWorker();
    const { editor, bridge, reported, sound, trackId } = await soundingSession(
      t,
      { workerFactory: () => worker },
    );
    await bridge.play(1, { loop: true });
    await settle(20);
    const post = worker.postMessage;
    worker.postMessage = (message) => {
      if (message.type === "replace-project") {
        worker.postMessage = post;
        bridge.pause();
      }
      post(message);
    };
    ok(editor.dispatch(fader(trackId, 0.5)));
    await settle(60);
    assert.equal(worker.postMessage, post);
    assert.equal(bridge.playing, false);
    assert.equal(sound.tick, null);
    const types = worker.requests.map(({ type }) => type);
    assert.ok(
      types.lastIndexOf("seek") > types.lastIndexOf("replace-project"),
      "the paused frame is drawn again",
    );
    assert.deepEqual(reported, []);
  },
);

test(
  "an edit that arrives while Play starts keeps the sound it started",
  { skip },
  async (t) => {
    const { editor, bridge, reported, sound, trackId } =
      await soundingSession(t);
    let release;
    sound.starting = new Promise((resolve) => (release = resolve));
    const playing = bridge.play(1, { loop: true });
    await settle(10);
    ok(editor.dispatch(fader(trackId, 0.5)));
    await settle(20);
    release();
    await playing;
    await settle(40);
    assert.equal(bridge.playing, true);
    assert.equal(sound.updated?.timeline.tracks[0].audio.gain.value, 0.5);
    assert.deepEqual(sound.calls.slice(sound.calls.indexOf("start")), [
      "start",
      "update",
    ]);
    assert.deepEqual(reported, []);
  },
);

test(
  "an edit playback cannot take over starts it again, and one that empties the project stops it",
  { skip },
  async (t) => {
    const { editor, bridge, reported, sound, trackId } =
      await soundingSession(t);
    const { settings } = editor.document.project;
    for (const changed of [
      { ...settings, sample_rate: 44_100 },
      { ...settings, frame_rate: { num: 25, den: 1 } },
    ]) {
      ok(editor.dispatch({ type: "project.update", patch: { settings } }));
      await settle(40);
      await bridge.play(1, { loop: true });
      await settle(20);
      sound.calls.length = 0;
      ok(
        editor.dispatch({
          type: "project.update",
          patch: { settings: changed },
        }),
      );
      await settle(60);
      assert.equal(bridge.playing, true);
      assert.deepEqual(sound.calls, ["stop", "attach", "start"]);
      bridge.pause();
    }

    await bridge.play(1, { loop: true });
    await settle(20);
    ok(editor.dispatch({ type: "track.remove", id: trackId }));
    await settle(60);
    assert.equal(bridge.playing, false);
    assert.equal(sound.tick, null);
    assert.deepEqual(reported, []);
  },
);

test(
  "an edit after the sound stopped by itself starts it again",
  { skip },
  async (t) => {
    const { editor, bridge, reported, sound, trackId } =
      await soundingSession(t);
    await bridge.play(1, { loop: true });
    await settle(20);
    sound.tick = null;
    sound.calls.length = 0;
    ok(editor.dispatch(fader(trackId, 0.5)));
    await settle(60);
    assert.equal(bridge.playing, true);
    assert.deepEqual(sound.calls, ["attach", "start"]);
    assert.deepEqual(reported, []);
  },
);

test(
  "a picture ahead of its sound stays on the last frame until the sound is over",
  { skip },
  async (t) => {
    const { bridge, reported } = await soundingSession(t);
    let heard = 0;
    globalThis.stubEngine.clock = () => ({
      step: () => ({ tick: heard, waitForFrame: false, free() {} }),
      free() {},
    });
    bridge.setAudioOffset(-400);
    await bridge.play();
    for (const ahead of [120000, 164000]) {
      heard = ahead;
      await settle(40);
      assert.equal(bridge.playing, true);
      assert.equal(bridge.tick, 116000);
      assert.equal(latestEngine().renders.at(-1).seconds, 116000 / 120000);
    }
    heard = 168000;
    await settle(40);
    assert.equal(bridge.playing, false);
    assert.equal(bridge.tick, 116000);
    assert.deepEqual(reported, []);
  },
);

test(
  "an edit that ends the project before the playhead ends playback on the new last frame",
  { skip },
  async (t) => {
    const { editor, bridge, reported, clipId } = await soundingSession(t);
    globalThis.stubEngine.clock = (policy, frameRate, rate, tick) => ({
      step: () => ({ tick, waitForFrame: false, free() {} }),
      free() {},
    });
    await bridge.seek(80000);
    await bridge.play(1);
    await settle(20);
    ok(
      editor.dispatch({
        type: "clip.trim",
        id: clipId,
        edge: "end",
        at: 40000,
      }),
    );
    await settle(60);
    assert.equal(bridge.playing, false);
    assert.equal(bridge.tick, 36000);
    assert.deepEqual(reported, []);
  },
);

test(
  "playback ends with what is shown, not with a hidden clip kept as a matte",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    const trackId = addColor(editor);
    const [shown] = editor.document.project.timeline.tracks[0].clips;
    const matte = { ...shown, id: "matte" };
    ok(
      editor.dispatch({
        type: "transaction",
        commands: [
          {
            type: "track.add",
            track: { id: "mattes", kind: "video", name: "V2", clips: [matte] },
          },
          { type: "clip.trim", id: shown.id, edge: "end", at: 40000 },
          {
            type: "clip.update",
            id: shown.id,
            patch: { matte: { source: "matte", mode: "alpha" } },
          },
          {
            type: "track.metadata",
            id: "mattes",
            patch: { enabled: false },
          },
        ],
      }),
    );
    assert.equal(editor.document.project.timeline.tracks[0].id, trackId);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await bridge.seek(36000);
    await bridge.play(1);
    await settle(150);
    assert.equal(bridge.playing, false);
    assert.equal(bridge.tick, 36000);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a load sends the worker its project once, also with another node shown",
  { skip },
  async () => {
    const worker = workingWorker();
    const { editor, bridge, reported } = await session({
      workerFactory: () => worker,
    });
    const trackId = addColor(editor);
    const [{ id }] = editor.document.project.timeline.tracks[0].clips;
    ok(
      editor.dispatch({
        type: "transaction",
        commands: [
          {
            type: "composition.add",
            composition: {
              id: "look",
              nodes: [
                { id: "clip", op: { type: "clip" } },
                {
                  id: "out",
                  op: { type: "merge", layers: [{ input: "clip" }] },
                },
              ],
              output: "out",
            },
          },
          { type: "clip.update", id, patch: { composition: { id: "look" } } },
        ],
      }),
    );
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    const loads = () =>
      worker.requests.filter(({ type }) => type === "replace-project");
    const outputs = () =>
      worker.projects.map(({ compositions }) => compositions[0].output);
    const first = loads().length;
    const { stringify } = JSON;
    let written = 0;
    JSON.stringify = (value, ...rest) => {
      if (value?.timeline || value?.project?.timeline) written += 1;
      return stringify(value, ...rest);
    };
    try {
      const target = {
        compositionId: editor.document.project.compositions[0].id,
        nodeId: "clip",
      };
      for (const shown of [target, null]) {
        bridge.setPreviewOutput(shown);
        assert.equal(await bridge.seek(0), true);
      }
      assert.deepEqual(outputs().slice(first), ["clip", "out"]);
      ok(editor.dispatch(fader(trackId, 0.5)));
      assert.equal(await bridge.seek(0), true);
      assert.equal(loads().length, first + 3);
      assert.equal(written, 0, "text already written for the project is used");
      assert.equal(
        stringify(worker.projects.at(-1)),
        stringify(latestEngine().project),
      );
    } finally {
      JSON.stringify = stringify;
    }
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "an edit is drawn while playback stays on one frame",
  { skip },
  async (t) => {
    const { editor, bridge, trackId } = await soundingSession(t);
    globalThis.stubEngine.clock = (policy, frameRate, rate, tick) => ({
      step: () => ({ tick, waitForFrame: false, free() {} }),
      free() {},
    });
    await bridge.play(1);
    await settle(20);
    const engine = latestEngine();
    const drawn = engine.renders.length;
    ok(editor.dispatch(fader(trackId, 0.5)));
    await until(() => engine.renders.length > drawn);
    await settle(40);
    assert.equal(engine.renders.length, drawn + 1);
    assert.equal(
      engine.renders.at(-1).project.timeline.tracks[0].audio.gain.value,
      0.5,
    );
  },
);

test(
  "an edit whose project fails to load pauses playback and is reported once",
  { skip },
  async (t) => {
    const { editor, bridge, reported, sound, trackId } =
      await soundingSession(t);
    await bridge.play(1, { loop: true });
    await settle(20);
    latestEngine().loadProject = () => {
      throw new Error("injected load failure");
    };
    ok(editor.dispatch(fader(trackId, 0.5)));
    await settle(60);
    assert.equal(bridge.playing, false);
    assert.equal(sound.tick, null);
    assert.deepEqual(
      reported.map((e) => e.message),
      ["injected load failure"],
    );
  },
);

const gainOf = (project) => project?.timeline.tracks[0]?.audio?.gain?.value;

function slowLoadingWorker(ms) {
  const worker = workingWorker();
  const post = worker.postMessage;
  worker.postMessage = (message) => {
    if (message.type === "replace-project") setTimeout(() => post(message), ms);
    else post(message);
  };
  return worker;
}

for (const [name, edit, revert] of [
  [
    "an undo",
    (editor, trackId) => ok(editor.dispatch(fader(trackId, 0.5))),
    (editor) => assert.ok(editor.undo()),
  ],
  [
    "a cancelled gesture",
    (editor, trackId) => ok(editor.beginGesture().update(fader(trackId, 0.5))),
    (editor) => assert.equal(editor.cancelGesture(), true),
  ],
])
  for (const state of ["playing", "paused"])
    test(
      `${name} while the edit is loading brings back the document, ${state}`,
      { skip },
      async (t) => {
        const worker = slowLoadingWorker(40);
        const { editor, bridge, reported, sound, trackId } =
          await soundingSession(t, { workerFactory: () => worker });
        ok(editor.dispatch(fader(trackId, 0.8)));
        await settle(80);
        if (state === "playing") {
          await bridge.play(1, { loop: true });
          await settle(20);
        }
        const engine = latestEngine();
        assert.equal(gainOf(engine.project), 0.8);
        edit(editor, trackId);
        for (let i = 0; i < 100 && gainOf(engine.project) !== 0.5; i++)
          await settle(1);
        assert.equal(gainOf(engine.project), 0.5, "the edit is loading");
        revert(editor);
        await settle(200);
        assert.equal(gainOf(engine.project), 0.8);
        assert.equal(gainOf(worker.projects.at(-1)), 0.8);
        const types = worker.requests.map(({ type }) => type);
        assert.ok(
          types.lastIndexOf("seek") > types.lastIndexOf("replace-project"),
        );
        assert.equal(bridge.playing, state === "playing");
        if (state === "playing") assert.equal(gainOf(sound.updated), 0.8);
        assert.deepEqual(reported, []);
      },
    );

test(
  "an undo while the edit's media selection is still being made brings back the document",
  { skip },
  async (t) => {
    const { editor, bridge, reported, trackId } = await soundingSession(t);
    ok(editor.dispatch(fader(trackId, 0.8)));
    await settle(40);
    const engine = latestEngine();
    const release = engine.sources.release.bind(engine.sources);
    engine.sources.release = async (unchanged) => {
      engine.sources.release = release;
      editor.undo();
      await settle(20);
      return release(unchanged);
    };
    ok(editor.dispatch(fader(trackId, 0.5)));
    await settle(100);
    await until(() => engine.renders.at(-1).project === engine.project);
    assert.equal(gainOf(engine.project), 0.8);
    assert.equal(engine.renders.at(-1).project, engine.project);
    assert.equal(bridge.playing, false);
    assert.deepEqual(reported, []);
  },
);

test(
  "undoing the removal of all content shows the picture again",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    const trackId = addColor(editor);
    const canvas = new FakeCanvas(64, 36);
    canvas.style = {};
    await bridge.bindPreview(canvas);
    assert.equal(canvas.style.visibility, "visible");
    ok(editor.dispatch({ type: "track.remove", id: trackId }));
    await settle(40);
    assert.equal(canvas.style.visibility, "hidden");
    assert.ok(editor.undo());
    await settle(40);
    assert.equal(canvas.style.visibility, "visible");
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a load that fails is retried only by the next change",
  { skip },
  async (t) => {
    for (const playing of [false, true]) {
      const { editor, bridge, reported, trackId } = await soundingSession(t);
      const engine = latestEngine();
      if (playing) await bridge.play(1, { loop: true });
      await settle(20);
      const load = engine.loadProject.bind(engine);
      let failures = 0;
      engine.loadProject = () => {
        failures += 1;
        throw new Error("injected load failure");
      };
      ok(editor.dispatch(fader(trackId, 0.5)));
      await settle(100);
      assert.equal(failures, 1);
      assert.equal(reported.length, 1);
      assert.equal(bridge.playing, false);
      engine.loadProject = load;
      assert.ok(editor.undo());
      await settle(60);
      await until(() => engine.renders.at(-1).project === engine.project);
      assert.notEqual(gainOf(engine.project), 0.5);
      assert.equal(engine.renders.at(-1).project, engine.project);
      assert.equal(reported.length, 1);
    }
  },
);

for (const [setting, changed] of [
  ["frame rate", { frame_rate: { num: 25, den: 1 } }],
  ["sample rate", { sample_rate: 44_100 }],
])
  for (const [call, redraw] of [
    ["setPreviewScale", (bridge) => bridge.setPreviewScale(0.25)],
    [
      "setPreviewShutterSamples",
      (bridge) => bridge.setPreviewShutterSamples(2),
    ],
  ])
    test(
      `a ${setting} edit just before ${call} starts playback again`,
      { skip },
      async (t) => {
        const { editor, bridge, reported, sound } = await soundingSession(t);
        const rates = [];
        globalThis.stubEngine.clock = (policy, frameRate, ...rest) => {
          rates.push(frameRate.num);
          return slowClock(policy, frameRate, ...rest);
        };
        await bridge.play(1, { loop: true });
        await settle(20);
        sound.calls.length = 0;
        const { settings } = editor.document.project;
        ok(
          editor.dispatch({
            type: "project.update",
            patch: { settings: { ...settings, ...changed } },
          }),
        );
        await redraw(bridge);
        await settle(60);
        assert.equal(bridge.playing, true);
        assert.deepEqual(sound.calls, ["stop", "attach", "start"]);
        assert.deepEqual(rates, [
          settings.frame_rate.num,
          (changed.frame_rate ?? settings.frame_rate).num,
        ]);
        assert.deepEqual(reported, []);
      },
    );

test(
  "a pause while a frame rate edit is loading keeps playback paused",
  { skip },
  async (t) => {
    const worker = slowLoadingWorker(40);
    const { editor, bridge, reported, sound } = await soundingSession(t, {
      workerFactory: () => worker,
    });
    await bridge.play(1, { loop: true });
    await settle(20);
    sound.calls.length = 0;
    const engine = latestEngine();
    const { settings } = editor.document.project;
    ok(
      editor.dispatch({
        type: "project.update",
        patch: { settings: { ...settings, frame_rate: { num: 25, den: 1 } } },
      }),
    );
    const loading = () => engine.project.settings.frame_rate.num === 25;
    for (let i = 0; i < 100 && !loading(); i++) await settle(1);
    assert.ok(loading(), "the edit is loading");
    bridge.pause();
    await settle(120);
    assert.equal(bridge.playing, false);
    assert.equal(sound.calls.includes("start"), false);
    assert.deepEqual(reported, []);
  },
);

test(
  "a non-waiting policy asks for each frame once however often the display refreshes",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await bridge.seek(0);
    const engine = latestEngine();
    engine.lastDiagnostics = { host: {} };
    const from = engine.renders.length;
    // Three display refreshes per 30 fps frame (90 Hz): the clock asks for the same frame start
    // three times.
    let steps = 0;
    globalThis.stubEngine.clock = (policy, frameRate, rate, tick) => ({
      step: () => ({
        tick: tick + Math.floor(steps++ / 3) * 4000,
        waitForFrame: false,
        free() {},
      }),
      free() {},
    });
    try {
      await bridge.play(1);
      await until(() => engine.renders.length >= from + 3);
      bridge.pause();
    } finally {
      globalThis.stubEngine.clock = null;
    }
    const ticks = engine.renders
      .slice(from)
      .map((r) => Math.round(r.seconds * 120000));
    assert.ok(ticks.length >= 3, `rendered ${ticks}`);
    assert.deepEqual(
      ticks,
      [...new Set(ticks)],
      `each frame is asked for once: ${ticks}`,
    );
    assert.ok(
      bridge.diagnostics.host.skippedRequests >= ticks.length,
      `skipped ${bridge.diagnostics.host.skippedRequests} of ${steps}`,
    );
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "in worker mode the diagnostics are the worker renderer's, and tracing reaches it",
  { skip },
  async () => {
    let worker;
    let seeks = 0;
    const { editor, bridge, reported } = await session({
      workerFactory: () =>
        (worker = workingWorker({
          seek: () => ({
            rendered: true,
            unchanged: false,
            bitmap: { close() {} },
            ...(seeks++ === 0
              ? {
                  engineDiagnostics: {
                    host: { renders: 1, backend: "worker" },
                  },
                }
              : {}),
          }),
        })),
    });
    addColor(editor);
    const canvas = new FakeCanvas(64, 36);
    await bridge.bindPreview(canvas);
    assert.equal(await bridge.seek(4000), true);
    assert.equal(bridge.previewBackend, "worker");
    latestEngine().lastDiagnostics = { host: { renders: 99 } };
    const { host } = bridge.diagnostics;
    assert.equal(host.renders, 1);
    assert.equal(host.backend, "worker");
    assert.equal(host.previewScale, 0.5);
    assert.equal(host.previewShutterSamples, 8);
    assert.equal(host.bitmapTransfers, canvas.transferred);
    assert.ok(host.bitmapTransfers >= 2);
    bridge.setPassTiming(true);
    bridge.setTraceUploads(true);
    await settle(5);
    const tracing = worker.requests.filter((r) => r.type === "set-tracing");
    assert.deepEqual(
      tracing.map(({ passTiming, traceUploads }) => [passTiming, traceUploads]),
      [
        [true, false],
        [true, true],
      ],
    );
    assert.equal(latestEngine().passTiming, true, "and the fallback renderer");
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "an unchanged frame is not copied to the bound canvas",
  { skip },
  async () => {
    {
      const { editor, bridge } = await session({
        workerFactory: () =>
          workingWorker({
            seek: ({ tick }) =>
              tick === 0
                ? { rendered: true, unchanged: false, bitmap: { close() {} } }
                : { rendered: true, unchanged: true },
          }),
      });
      addColor(editor);
      const canvas = new FakeCanvas(64, 36);
      await bridge.bindPreview(canvas);
      assert.equal(await bridge.seek(0), true);
      const copied = canvas.transferred;
      assert.equal(await bridge.seek(4000), true);
      assert.equal(canvas.transferred, copied);
      await bridge.dispose();
      editor.dispose();
    }
    const { editor, bridge } = await session({
      workerFactory: () => failingWorker("seek"),
    });
    addColor(editor);
    const canvas = new FakeCanvas(64, 36);
    await bridge.bindPreview(canvas);
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.previewBackend, "main-thread");
    const copied = canvas.transferred;
    globalThis.stubEngine.unchanged = () => true;
    try {
      assert.equal(await bridge.seek(4000), true);
    } finally {
      globalThis.stubEngine.unchanged = null;
    }
    assert.equal(canvas.transferred, copied);
    assert.equal(await bridge.seek(8000), true);
    assert.equal(canvas.transferred, copied + 1, "a changed frame is");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "the bound canvas is the size frames render at, which the preview scale sets",
  { skip },
  async () => {
    for (const [previewScale, size] of [
      [undefined, [32, 18]],
      [1, [64, 36]],
      [0.25, [16, 9]],
    ]) {
      const { editor, bridge } = await session({ previewScale });
      addColor(editor);
      const canvas = new FakeCanvas(1, 1);
      await bridge.bindPreview(canvas);
      assert.deepEqual([canvas.width, canvas.height], size, `${previewScale}`);
      await bridge.dispose();
      editor.dispose();
    }
    const { editor, bridge } = await session();
    addColor(editor);
    const canvas = new FakeCanvas(1, 1);
    await bridge.bindPreview(canvas);
    await bridge.seek(4000);
    const engine = latestEngine();
    const drawn = engine.renders.length;
    await bridge.setPreviewScale(1);
    assert.equal(bridge.previewScale, 1);
    assert.deepEqual([canvas.width, canvas.height], [64, 36]);
    assert.equal(engine.renders.length, drawn + 1, "the frame is drawn again");
    assert.equal(Math.round(engine.renders.at(-1).seconds * 120000), 4000);
    await assert.rejects(bridge.setPreviewScale(0), {
      code: "invalid_preview_scale",
    });
    await assert.rejects(bridge.setPreviewScale(Number.NaN), {
      code: "invalid_preview_scale",
    });
    assert.throws(() => createBrowserBridge({ editor, previewScale: 9 }), {
      code: "invalid_preview_scale",
    });
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "the preview shutter sample cap reaches the renderer and redraws the frame",
  { skip },
  async () => {
    for (const [previewShutterSamples, applied] of [
      [undefined, 8],
      [null, null],
      [0, 0],
    ]) {
      const { editor, bridge } = await session({ previewShutterSamples });
      addColor(editor);
      await bridge.bindPreview(new FakeCanvas(1, 1));
      assert.equal(bridge.previewShutterSamples, applied);
      assert.equal(latestEngine().previewShutterSamples, applied);
      await bridge.dispose();
      editor.dispose();
    }
    const { editor, bridge } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(1, 1));
    await bridge.seek(4000);
    const engine = latestEngine();
    const drawn = engine.renders.length;
    await bridge.setPreviewShutterSamples(32);
    assert.equal(bridge.previewShutterSamples, 32);
    assert.equal(engine.previewShutterSamples, 32);
    assert.equal(engine.renders.length, drawn + 1, "the frame is drawn again");
    assert.equal(Math.round(engine.renders.at(-1).seconds * 120000), 4000);
    await bridge.setPreviewShutterSamples(null);
    assert.equal(engine.previewShutterSamples, null);
    for (const bad of [-1, 65, 2.5, Number.NaN, undefined, "8"])
      await assert.rejects(bridge.setPreviewShutterSamples(bad), {
        code: "invalid_preview_shutter_samples",
      });
    assert.throws(
      () => createBrowserBridge({ editor, previewShutterSamples: 128 }),
      { code: "invalid_preview_shutter_samples" },
    );
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "in worker mode the preview shutter sample cap is sent to the worker",
  { skip },
  async () => {
    let worker;
    const { editor, bridge } = await session({
      workerFactory: () => (worker = workingWorker()),
      previewShutterSamples: 4,
    });
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(1, 1));
    const sent = () =>
      worker.requests
        .filter((r) => r.type === "set-preview-shutter-samples")
        .map((r) => r.samples);
    assert.deepEqual(sent(), [4]);
    await bridge.setPreviewShutterSamples(0);
    assert.deepEqual(sent(), [4, 0]);
    assert.equal(worker.requests.at(-1).type, "seek", "and draws again");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "in worker mode the bound canvas takes the render size the worker reports",
  { skip },
  async () => {
    let worker;
    const { editor, bridge } = await session({
      workerFactory: () => (worker = workingWorker()),
      previewScale: 1,
    });
    addColor(editor);
    const canvas = new FakeCanvas(1, 1);
    await bridge.bindPreview(canvas);
    assert.deepEqual([canvas.width, canvas.height], [64, 36]);
    assert.deepEqual(
      worker.requests
        .filter((r) => r.type === "set-preview-scale")
        .map((r) => r.scale),
      [1],
    );
    await bridge.setPreviewScale(0.5);
    assert.deepEqual([canvas.width, canvas.height], [32, 18]);
    assert.equal(worker.requests.at(-1).type, "seek", "and draws again");
    await bridge.dispose();
    editor.dispose();
  },
);

const effect = (id, version = 1, extra = {}) => ({
  id,
  version,
  kind: "effect",
  ...extra,
});
const effectRequests = (worker) =>
  worker.requests
    .filter((r) => r.type === "register-effects")
    .map((r) => r.effects.map((e) => `${e.id}@${e.version}`));

test(
  "runtime effects reach the worker and the main renderer, kept from before binding, each once",
  { skip },
  async () => {
    let worker;
    const { editor, bridge, reported } = await session({
      workerFactory: () => (worker = workingWorker()),
    });
    addColor(editor);
    await bridge.registerEffects([effect("blur")]);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(bridge.previewBackend, "worker");
    assert.deepEqual(latestEngine().effects, ["blur@1"]);
    assert.deepEqual(effectRequests(worker), [["blur@1"]]);
    const seeks = () => worker.requests.filter((r) => r.type === "seek").length;
    const before = seeks();
    await bridge.registerEffects([effect("blur"), effect("glow")]);
    await settle(10);
    assert.deepEqual(latestEngine().effects, ["blur@1", "glow@1"]);
    assert.deepEqual(effectRequests(worker), [["blur@1"], ["glow@1"]]);
    assert.ok(seeks() > before, "the frame is drawn again");
    await bridge.registerEffects([effect("glow")]);
    assert.equal(effectRequests(worker).length, 2);
    await assert.rejects(
      bridge.registerEffects([effect("glow", 1, { label: "Glow 2" })]),
      (error) =>
        error.code === "effect_conflict" && error.entityId === "glow@1",
    );
    await assert.rejects(
      bridge.registerEffects([{ id: "nameless" }]),
      (error) => error.code === "invalid_effect",
    );
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "an effect the device refuses when binding is dropped and reported, and one refused while bound keeps nothing",
  { skip },
  async () => {
    globalThis.stubEngine.registerEffects = (_engine, definitions) => {
      const refused = definitions.find((d) => d.id.startsWith("bad"));
      if (refused)
        throw new EditorError(
          "invalid_effect",
          `Effect ${refused.id}@1 is not one the engine runs`,
          "preview",
          `${refused.id}@1`,
        );
    };
    const { editor, bridge, reported } = await session();
    try {
      addColor(editor);
      await bridge.registerEffects([effect("good"), effect("bad")]);
      await bridge.bindPreview(new FakeCanvas(64, 36));
      assert.deepEqual(latestEngine().effects, ["good@1"]);
      assert.deepEqual(
        reported.map((e) => [e.code, e.entityId]),
        [["invalid_effect", "bad@1"]],
      );
      await assert.rejects(
        bridge.registerEffects([effect("fine"), effect("bad-too")]),
        (error) => error.code === "invalid_effect",
      );
      const lostEngine = latestEngine();
      lostEngine.render = async () => {
        lostEngine.deviceLost = true;
        throw Object.assign(new Error("the device was lost"), {
          code: "GPU_DEVICE_LOST",
        });
      };
      assert.equal(await bridge.seek(4000), true);
      assert.equal(bridge.previewRecoveries, 1);
      assert.notEqual(latestEngine(), lostEngine);
      assert.deepEqual(latestEngine().effects, ["good@1"]);
      assert.equal(reported.length, 1);
    } finally {
      globalThis.stubEngine.registerEffects = null;
      await bridge.dispose();
      editor.dispose();
    }
  },
);

test(
  "a preview worker that refuses an effect the main renderer took hands the surface over",
  { skip },
  async () => {
    let worker;
    const { editor, bridge, reported } = await session({
      workerFactory: () => (worker = failingWorker("register-effects")),
    });
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(bridge.previewBackend, "worker");
    await bridge.registerEffects([effect("blur")]);
    assert.equal(bridge.previewBackend, "main-thread");
    assert.ok(worker.terminated);
    assert.deepEqual(latestEngine().effects, ["blur@1"]);
    assert.deepEqual(
      reported.map((e) => e.code),
      ["preview_worker_failed"],
    );
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "an export registers the effects kept when it starts, and one the engine refuses fails it as invalid input, once",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addColor(editor);
    await bridge.registerEffects([effect("blur")]);
    await bridge.conform("export_original");
    const engines = globalThis.stubEngine.engines.length;
    const exported = bridge.startExport({ output: { kind: "memory" } });
    await bridge.registerEffects([effect("glow")]);
    await exported.result.catch(() => {});
    const exportEngines = globalThis.stubEngine.engines.slice(engines);
    assert.ok(exportEngines.length >= 1);
    for (const engine of exportEngines)
      assert.deepEqual(engine.effects, ["blur@1"]);

    globalThis.stubEngine.registerEffects = (
      _engine,
      _definitions,
      operation,
    ) => {
      if (operation === "export")
        throw new EditorError(
          "invalid_effect",
          "Effect blur@1 is not one the engine runs",
          operation,
          "blur@1",
        );
    };
    try {
      const refused = bridge.startExport({ output: { kind: "memory" } });
      await assert.rejects(
        refused.result,
        (error) =>
          error.code === "invalid_effect" &&
          error.failureCode === "INVALID_INPUT",
      );
      assert.equal(refused.attempts.length, 1, "not retried");
    } finally {
      globalThis.stubEngine.registerEffects = null;
    }
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "only the preview takes the bridge's video conversion; exports and timeline reads convert with the engine",
  { skip },
  async () => {
    const { editor, bridge } = await session({ videoConversion: "browser" });
    addColor(editor);
    const conversionsDuring = async (work) => {
      const before = globalThis.stubEngine.engines.length;
      await work();
      const made = globalThis.stubEngine.engines.slice(before);
      assert.ok(made.length >= 1);
      return [...new Set(made.map((engine) => engine.options.videoConversion))];
    };
    const exportWith = (options) => () =>
      bridge
        .startExport({ output: { kind: "memory" }, ...options })
        .result.catch(() => {});
    assert.deepEqual(
      await conversionsDuring(() => bridge.bindPreview(new FakeCanvas(64, 36))),
      ["browser"],
    );
    await bridge.conform("export_original");
    assert.deepEqual(await conversionsDuring(exportWith({})), ["engine"]);
    assert.deepEqual(
      await conversionsDuring(exportWith({ videoConversion: "browser" })),
      ["browser"],
    );
    const descriptor = {
      id: "alpha2.test.frames",
      version: 1,
      input: { media: "video", from: ["timeline"], format: "rgba8" },
      params_schema: { type: "object" },
      outputs: [{ name: "frames", kind: "scalars", channels: ["frame"] }],
    };
    assert.deepEqual(
      await conversionsDuring(() =>
        bridge
          .extract(
            {
              extractor: descriptor.id,
              version: 1,
              input: { from: "timeline", range: { start: 0, end: 12000 } },
              outputs: { frames: "frames" },
            },
            { extractor: { describe: () => descriptor, video() {} } },
          )
          .catch(() => {}),
      ),
      ["engine"],
    );
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "the preview worker starts while the main renderer does",
  { skip },
  async () => {
    const order = [];
    globalThis.stubEngine.start = async () => {
      await settle(5);
      order.push("main renderer started");
    };
    const { editor, bridge } = await session({
      workerFactory: () => {
        order.push("worker made");
        return workingWorker();
      },
    });
    try {
      addColor(editor);
      await bridge.bindPreview(new FakeCanvas(64, 36));
      assert.deepEqual(order, ["worker made", "main renderer started"]);
      assert.equal(bridge.previewBackend, "worker");
    } finally {
      globalThis.stubEngine.start = null;
    }
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a preview worker made before the main renderer fell back to the CPU is made again for it",
  { skip },
  async () => {
    const workers = [];
    globalThis.stubEngine.renderer = () => "cpu";
    const { editor, bridge, reported } = await session({
      workerFactory: () => {
        workers.push(workingWorker());
        return workers.at(-1);
      },
    });
    try {
      addColor(editor);
      await bridge.bindPreview(new FakeCanvas(64, 36));
      assert.deepEqual(
        workers.map(({ requests }) => requests[0].renderer),
        ["auto", "cpu"],
      );
      await settle();
      assert.deepEqual(
        workers.map(({ terminated }) => terminated),
        [true, false],
      );
      assert.equal(bridge.previewBackend, "worker");
      assert.deepEqual(reported, []);
    } finally {
      globalThis.stubEngine.renderer = null;
    }
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a preview worker is let go when the main renderer cannot start",
  { skip },
  async () => {
    let worker;
    globalThis.stubEngine.start = async () => {
      throw new Error("no renderer");
    };
    const { editor, bridge } = await session({
      workerFactory: () => (worker = workingWorker()),
    });
    try {
      await assert.rejects(
        bridge.bindPreview(new FakeCanvas(64, 36)),
        /no renderer/,
      );
      await settle();
      assert.equal(worker.terminated, true);
    } finally {
      globalThis.stubEngine.start = null;
    }
    await bridge.dispose();
    editor.dispose();
  },
);

function scrubbedWorker() {
  const worker = workingWorker();
  const answer = worker.postMessage;
  worker.seeks = [];
  worker.holds = false;
  const reply = (message, data) =>
    worker.onmessage({
      data: {
        sessionId: message.sessionId,
        requestId: message.requestId,
        ...data,
      },
    });
  worker.postMessage = (message) => {
    if (message.type === "cancel")
      worker.seeks.at(-1)?.end({ rendered: false });
    if (message.type !== "seek" || !worker.holds) return answer(message);
    worker.requests.push(message);
    worker.seeks.push({
      tick: message.tick,
      sentAt: performance.now(),
      provisional: message.provisional,
      nearest: () =>
        reply(message, {
          type: "provisional-frame",
          bitmap: { of: `nearest ${message.tick}`, close() {} },
        }),
      end: (value = {}) =>
        reply(message, {
          ok: true,
          value: {
            rendered: true,
            ...(value.rendered === false
              ? {}
              : { bitmap: { of: `exact ${message.tick}`, close() {} } }),
            ...value,
          },
        }),
    });
  };
  return worker;
}

test(
  "a scrub shows the nearest frame of each seek it gets to, stops those superseded, and ends on the last",
  { skip },
  async () => {
    let worker;
    const { editor, bridge, reported } = await session({
      workerFactory: () => (worker = scrubbedWorker()),
    });
    addColor(editor);
    const canvas = new FakeCanvas(64, 36);
    const shown = [];
    canvas.getContext = () => ({
      transferFromImageBitmap: (bitmap) => shown.push(bitmap.of),
    });
    await bridge.bindPreview(canvas);
    shown.length = 0;
    worker.holds = true;
    const cancels = () =>
      worker.requests.filter(({ type }) => type === "cancel").length;
    const before = cancels();
    const reached = async (count) => {
      for (let i = 0; i < 200 && worker.seeks.length < count; i += 1)
        await settle(1);
      return worker.seeks[count - 1];
    };

    const first = bridge.seek(4000);
    const firstSeek = await reached(1);
    assert.equal(firstSeek.provisional, true);
    firstSeek.nearest();
    assert.equal(cancels(), before, "the sought frame is still wanted");
    const skipped = bridge.seek(8000);
    assert.equal(cancels(), before + 1);
    const second = bridge.seek(12000);
    assert.equal(await first, false);
    assert.equal(await skipped, false);

    const secondSeek = await reached(2);
    const third = bridge.seek(16000);
    await settle(5);
    assert.equal(cancels(), before + 1, "it has shown nothing yet");
    secondSeek.nearest();
    assert.equal(cancels(), before + 2);
    assert.equal(await second, false);

    const thirdSeek = await reached(3);
    const fourth = bridge.seek(20000);
    thirdSeek.end();
    assert.equal(await third, true);
    const fourthSeek = await reached(4);
    thirdSeek.nearest();
    fourthSeek.nearest();
    fourthSeek.end();
    assert.equal(await fourth, true);
    assert.deepEqual(
      worker.seeks.map(({ tick }) => tick),
      [4000, 12000, 16000, 20000],
    );
    assert.deepEqual(shown, [
      "nearest 4000",
      "nearest 12000",
      "exact 16000",
      "nearest 20000",
      "exact 20000",
    ]);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

async function scrubSession(t) {
  let worker;
  const { editor, bridge, reported } = await session({
    workerFactory: () => (worker = scrubbedWorker()),
  });
  addColor(editor);
  const canvas = new FakeCanvas(64, 36);
  canvas.getContext = () => ({ transferFromImageBitmap() {} });
  await bridge.bindPreview(canvas);
  worker.holds = true;
  const cancelled = [];
  const send = worker.postMessage;
  worker.postMessage = (message) => {
    if (message.type === "cancel") cancelled.push(performance.now());
    return send(message);
  };
  t.after(async () => {
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  });
  const until = async (done) => {
    for (let i = 0; i < 2_000 && !done(); i += 1) await settle(1);
    assert.ok(done());
  };
  return { bridge, worker, cancelled, until };
}

test(
  "superseded seeks that show nothing are stopped, each later than the one before, until one shows its picture",
  { skip },
  async (t) => {
    const { bridge, worker, cancelled, until } = await scrubSession(t);
    const sought = [bridge.seek(4000)];
    const ran = [];
    for (let count = 1; count <= 4; count += 1) {
      await until(() => worker.seeks.length === count);
      const { sentAt } = worker.seeks.at(-1);
      if (count === 3) worker.seeks.at(-1).nearest();
      sought.push(bridge.seek(4000 * (count + 1)));
      await until(() => cancelled.length === count);
      ran.push(cancelled.at(-1) - sentAt);
      assert.equal(await sought[count - 1], false);
    }
    assert.ok(ran[0] >= 90, `${ran}`);
    assert.ok(ran[1] >= 190, `${ran}`);
    assert.ok(ran[3] >= 90, `${ran}`);
    await until(() => worker.seeks.length === 5);
    worker.seeks.at(-1).end();
    assert.equal(await sought.at(-1), true);
  },
);

test(
  "a seek is not stopped when the drag comes back to its time",
  { skip },
  async (t) => {
    const { bridge, worker, cancelled, until } = await scrubSession(t);
    const first = bridge.seek(4000);
    await until(() => worker.seeks.length === 1);
    const passed = bridge.seek(8000);
    const back = bridge.seek(4000);
    await settle(150);
    assert.deepEqual(cancelled, []);
    worker.seeks[0].end();
    assert.equal(await first, true);
    assert.equal(await passed, false);
    await until(() => worker.seeks.length === 2);
    worker.seeks[1].end({ unchanged: true });
    assert.equal(await back, true);
  },
);

function heldRenders(t) {
  const renders = [];
  globalThis.stubEngine.render = (engine, seconds, options) =>
    new Promise((resolve, reject) => {
      const stopped = setInterval(() => {
        if (options.generation !== engine.generation)
          end({ rendered: false, unchanged: false });
      });
      const end = (result) => {
        clearInterval(stopped);
        render.ended = true;
        resolve(result);
      };
      const render = {
        ended: false,
        tick: Math.round(seconds * 120000),
        nearest: options.onProvisional,
        end,
        fail(error) {
          clearInterval(stopped);
          reject(error);
        },
      };
      renders.push(render);
    });
  t.after(() => (globalThis.stubEngine.render = null));
  return async (count) => {
    for (let i = 0; i < 200 && renders.length < count; i += 1) await settle(1);
    assert.equal(renders.length, count);
    return renders[count - 1];
  };
}

for (const copied of [false, true])
  test(
    `a drag on the main renderer shows a picture of each seek it gets to${copied ? ", copied to the surface a worker left" : ""}`,
    { skip },
    async (t) => {
      const { editor, bridge } = await session(
        copied ? { workerFactory: () => failingWorker("init") } : {},
      );
      addColor(editor);
      const canvas = new FakeCanvas(64, 36);
      await bridge.bindPreview(canvas);
      await bridge.seek(0);
      const reached = heldRenders(t);
      const before = canvas.transferred;

      const first = bridge.seek(4000);
      const firstRender = await reached(1);
      const second = bridge.seek(8000);
      await settle(5);
      assert.equal(firstRender.ended, false, "it has shown nothing yet");
      firstRender.nearest();
      assert.equal(await first, false);
      const secondRender = await reached(2);
      assert.equal(secondRender.tick, 8000);
      if (copied) assert.equal(canvas.transferred, before + 1);
      const third = bridge.seek(12000);
      secondRender.end();
      assert.equal(await second, true);
      (await reached(3)).end();
      assert.equal(await third, true);
      if (copied) assert.equal(canvas.transferred, before + 3);
      await bridge.dispose();
      editor.dispose();
    },
  );

test(
  "a pause after a seek showed its nearest frame leaves the sought frame on screen, whatever stopped the seek",
  { skip },
  async (t) => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    const reached = heldRenders(t);

    const sought = bridge.seek(4000);
    const render = await reached(1);
    render.nearest();
    bridge.pause();
    await settle(5);
    render.end();
    assert.equal(await sought, true);

    const stopped = bridge.seek(8000);
    (await reached(2)).nearest();
    const playing = bridge.play();
    assert.equal(await stopped, false);
    await playing;
    bridge.pause();
    const again = await reached(3);
    assert.ok(again.tick >= 8000);
    assert.equal(again.nearest, undefined);
    again.end();
    await settle(5);
    bridge.pause();
    await settle(10);
    await reached(3);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a seek that fails after its nearest frame reports it, and the next seek draws",
  { skip },
  async (t) => {
    const { editor, bridge } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    const reached = heldRenders(t);
    const failing = bridge.seek(4000);
    const render = await reached(1);
    render.nearest();
    render.fail(
      Object.assign(new Error("the source stopped"), { code: "DECODE_FAILED" }),
    );
    await assert.rejects(failing, { code: "DECODE_FAILED" });
    assert.equal(bridge.previewIssue, "the source stopped");
    bridge.pause();
    const next = bridge.seek(0);
    const drawn = await reached(2);
    assert.equal(drawn.tick, 0);
    drawn.end();
    assert.equal(await next, true);
    assert.equal(bridge.previewIssue, null);
    await bridge.dispose();
    editor.dispose();
  },
);

function frameStepClock(policy, frameRate, rate, tick) {
  let at = tick;
  return {
    step: () => ({ tick: (at += 4000), waitForFrame: false, free() {} }),
    free() {},
  };
}

async function workerOnStub() {
  const { installEditorWorker } = await import("../dist/browser/worker.js");
  const scope = { onmessage: null, postMessage: null };
  const worker = {
    onmessage: null,
    onerror: null,
    postMessage: (data) => queueMicrotask(() => scope.onmessage?.({ data })),
    terminate() {},
  };
  scope.postMessage = (data) =>
    queueMicrotask(() => worker.onmessage?.({ data }));
  installEditorWorker(scope);
  return worker;
}

async function until(reached) {
  for (let wait = 0; wait < 200 && !reached(); wait += 1) await settle(10);
}

for (const threaded of [false, true])
  test(
    `a pause while a playback frame is being drawn leaves the frame at the playhead on screen${threaded ? ", drawn by a worker" : ""}`,
    { skip },
    async (t) => {
      const worker = threaded ? await workerOnStub() : null;
      const { editor, bridge, reported } = await session(
        worker ? { workerFactory: () => worker } : {},
      );
      addColor(editor);
      await bridge.bindPreview(new FakeCanvas(64, 36));
      assert.equal(bridge.previewBackend, threaded ? "worker" : "main-thread");
      assert.equal(await bridge.seek(0), true);
      const engine = globalThis.stubEngine.engines
        .filter((made) => made.renders.length > 0)
        .at(-1);
      const onScreen = () => Math.round(engine.renders.at(-1).seconds * 120000);
      assert.equal(onScreen(), 0);
      globalThis.stubEngine.clock = frameStepClock;
      t.after(() => (globalThis.stubEngine.clock = null));
      const reached = heldRenders(t);
      await bridge.play();
      (await reached(1)).end();
      const cut = await reached(2);
      bridge.pause();
      await settle(20);
      assert.equal(cut.ended, true, "the pause stops the frame being drawn");
      const again = await reached(3);
      assert.equal(again.tick, bridge.tick);
      again.end();
      await settle(20);
      assert.equal(onScreen(), bridge.tick);
      assert.deepEqual(reported, []);
      await bridge.dispose();
      editor.dispose();
    },
  );

test(
  "a pause between two playback frames leaves nothing to draw",
  { skip },
  async (t) => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await bridge.seek(0);
    const engine = latestEngine();
    globalThis.stubEngine.clock = (policy, frameRate, rate, tick) => ({
      step: () => ({ tick: tick + 4000, waitForFrame: false, free() {} }),
      free() {},
    });
    t.after(() => (globalThis.stubEngine.clock = null));
    const reached = heldRenders(t);
    await bridge.play();
    (await reached(1)).end();
    await settle(20);
    bridge.pause();
    await settle(20);
    await reached(1);
    assert.equal(
      Math.round(engine.renders.at(-1).seconds * 120000),
      bridge.tick,
    );
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "pauses at random moments of a 30 fps preview leave the frame at the playhead on screen",
  { skip },
  async (t) => {
    const { PlaybackClock } = await engineWasm();
    globalThis.stubEngine.clock = (policy, frameRate, rate, tick, now) =>
      new PlaybackClock(policy, frameRate.num, frameRate.den, rate, tick, now);
    t.after(() => (globalThis.stubEngine.clock = null));
    t.after(() => (globalThis.stubEngine.render = null));
    const wrong = {};
    for (const drawMs of [2, 10, 20, 45]) {
      const { editor, bridge } = await session();
      addColor(editor);
      await bridge.bindPreview(new FakeCanvas(64, 36));
      const engine = latestEngine();
      globalThis.stubEngine.render = async (made, seconds, options) => {
        const until = performance.now() + drawMs;
        while (performance.now() < until) {
          await settle(1);
          if (options.generation !== made.generation)
            return { rendered: false, unchanged: false };
        }
      };
      let behind = 0;
      for (let turn = 0; turn < 10; turn += 1) {
        await bridge.seek(0);
        await bridge.play();
        await settle(100 + ((turn * 37) % 67));
        bridge.pause();
        const shown = () => Math.round(engine.renders.at(-1).seconds * 120000);
        await until(() => shown() === bridge.tick);
        if (shown() !== bridge.tick) behind += 1;
      }
      wrong[drawMs] = behind;
      await bridge.dispose();
      editor.dispose();
    }
    assert.deepEqual(wrong, { 2: 0, 10: 0, 20: 0, 45: 0 });
  },
);

async function pausedWhileStarting(t, before) {
  const { editor, bridge, reported } = await session();
  addColor(editor);
  await bridge.bindPreview(new FakeCanvas(64, 36));
  await bridge.seek(0);
  globalThis.stubEngine.clock = frameStepClock;
  t.after(async () => {
    globalThis.stubEngine.clock = null;
    globalThis.stubEngine.render = null;
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  });
  await before({ editor, bridge });
  bridge.pause();
  await settle(60);
  const { seconds, project } = latestEngine().renders.at(-1);
  return { bridge, editor, seconds, project };
}

test(
  "an edit made while Play starts is on screen after a pause",
  { skip },
  async (t) => {
    const { editor, project } = await pausedWhileStarting(
      t,
      async ({ editor, bridge }) => {
        const clip = editor.document.project.timeline.tracks[0].clips[0];
        ok(
          editor.dispatch({
            type: "clip.update",
            id: clip.id,
            patch: { visual: { opacity: { mode: "constant", value: 0.5 } } },
          }),
        );
        await bridge.play();
      },
    );
    assert.deepEqual(
      project.timeline.tracks[0].clips[0].visual?.opacity,
      editor.document.project.timeline.tracks[0].clips[0].visual.opacity,
    );
  },
);

test(
  "a pause while a second Play starts draws the frame the first one had reached",
  { skip },
  async (t) => {
    const { bridge, seconds } = await pausedWhileStarting(
      t,
      async ({ bridge }) => {
        const reached = heldRenders(t);
        await bridge.play();
        const first = await reached(1);
        await until(() => bridge.tick >= 12000);
        globalThis.stubEngine.render = null;
        first.end();
        for (let turn = 0; turn < 50; turn += 1) await null;
        void bridge.play();
      },
    );
    assert.ok(bridge.tick >= 12000);
    assert.equal(Math.round(seconds * 120000), bridge.tick);
  },
);

for (const surface of ["main renderer", "copy of the main renderer", "worker"])
  test(
    `a pause at any moment among plays, seeks and edits leaves the frame at the playhead on screen, drawn by the ${surface}`,
    { skip },
    async (t) => {
      let state = 20_260;
      const random = (below) => {
        state = (Math.imul(state, 1_103_515_245) + 12_345) & 0x7fffffff;
        return (state >>> 8) % below;
      };
      const pictures = new WeakMap();
      const { createImageBitmap: copy } = globalThis;
      globalThis.createImageBitmap = async (canvas) => {
        const picture = pictures.get(canvas);
        await settle(random(4));
        return { picture, close() {} };
      };
      const { transferToImageBitmap } = FakeCanvas.prototype;
      FakeCanvas.prototype.transferToImageBitmap = function () {
        return { picture: pictures.get(this), close() {} };
      };
      globalThis.stubEngine.clock = frameStepClock;
      let unchanged = false;
      globalThis.stubEngine.unchanged = () => unchanged;
      globalThis.stubEngine.render = async (engine, seconds, options) => {
        const stopped = () => options.generation !== engine.generation;
        for (let turns = random(12); turns > 0; turns -= 1) {
          await settle(random(2));
          if (stopped()) return { rendered: false, unchanged: false };
        }
        const { value = 1 } =
          engine.project.timeline.tracks[0].clips[0].visual?.opacity ?? {};
        const picture = `${Math.round(seconds * 120000)} at ${value}`;
        const same = pictures.get(engine.canvas) === picture;
        pictures.set(engine.canvas, picture);
        await settle(random(4));
        unchanged = same;
      };
      t.after(() => {
        globalThis.createImageBitmap = copy;
        FakeCanvas.prototype.transferToImageBitmap = transferToImageBitmap;
        Object.assign(globalThis.stubEngine, {
          clock: null,
          render: null,
          unchanged: null,
        });
      });
      const worker = surface === "worker" ? await workerOnStub() : null;
      const { editor, bridge, reported } = await session(
        worker
          ? { workerFactory: () => worker }
          : surface === "main renderer"
            ? {}
            : { workerFactory: () => failingWorker("init") },
      );
      addColor(editor);
      const canvas = new FakeCanvas(64, 36);
      canvas.getContext = (kind) =>
        kind === "bitmaprenderer"
          ? {
              transferFromImageBitmap: ({ picture }) =>
                pictures.set(canvas, picture),
            }
          : null;
      await bridge.bindPreview(canvas);
      const clip = editor.document.project.timeline.tracks[0].clips[0].id;
      let opacity = 1;
      const running = [];
      const actions = {
        play: () => void running.push(bridge.play()),
        pause: () => bridge.pause(),
        seek: () => void running.push(bridge.seek(4000 * random(20))),
        edit: () => {
          opacity = (1 + random(9)) / 10;
          ok(
            editor.dispatch({
              type: "clip.update",
              id: clip,
              patch: {
                visual: { opacity: { mode: "constant", value: opacity } },
              },
            }),
          );
        },
        nothing: () => {},
      };
      const names = Object.keys(actions);
      for (let round = 0; round < 60; round += 1) {
        const done = [];
        for (let step = 0; step < 8; step += 1) {
          const name = names[random(names.length)];
          actions[name]();
          done.push(name);
          const wait = random(3) * random(8);
          if (wait > 0) await settle(wait);
        }
        bridge.pause();
        const wanted = () => `${bridge.tick} at ${opacity}`;
        await until(() => pictures.get(canvas) === wanted());
        assert.equal(
          pictures.get(canvas),
          wanted(),
          `round ${round}: ${done.join(", ")}`,
        );
      }
      assert.deepEqual(
        reported.filter(({ code }) => code !== "preview_worker_failed"),
        [],
      );
      await Promise.all(running);
      await bridge.dispose();
      editor.dispose();
    },
  );

function pageOf(t) {
  const page = Object.assign(new EventTarget(), { hidden: false });
  globalThis.document = page;
  t.after(() => delete globalThis.document);
  return (hidden) => {
    page.hidden = hidden;
    page.dispatchEvent(new Event("visibilitychange"));
  };
}

async function shownPreview(threaded) {
  const worker = threaded ? await workerOnStub() : null;
  const made = await session(worker ? { workerFactory: () => worker } : {});
  const { editor, bridge } = made;
  addColor(editor);
  await bridge.bindPreview(new FakeCanvas(64, 36));
  assert.equal(bridge.previewBackend, threaded ? "worker" : "main-thread");
  assert.equal(await bridge.seek(0), true);
  const engine = globalThis.stubEngine.engines
    .filter(({ renders }) => renders.length > 0)
    .at(-1);
  const clipOf = (project) => project.timeline.tracks[0].clips[0];
  const opacityOf = (project) => clipOf(project).visual?.opacity?.value ?? 1;
  return {
    ...made,
    fade: (value) =>
      ok(
        editor.dispatch({
          type: "clip.update",
          id: clipOf(editor.document.project).id,
          patch: { visual: { opacity: { mode: "constant", value } } },
        }),
      ),
    onScreen: () => opacityOf(engine.renders.at(-1).project),
    wanted: () => opacityOf(editor.document.project),
  };
}

function holdNextRender(t) {
  const held = { started: false, cut: false, end: () => (ending = true) };
  let ending = false;
  globalThis.stubEngine.render = async (engine, _seconds, { generation }) => {
    globalThis.stubEngine.render = null;
    held.started = true;
    while (!ending) {
      if (generation !== engine.generation) {
        held.cut = true;
        return { rendered: false, unchanged: false };
      }
      await settle(1);
    }
  };
  t.after(() => (globalThis.stubEngine.render = null));
  return held;
}

const interruptions = {
  "(control: nothing interrupts it)": () => {},
  "when pause() is called while it is drawn": ({ bridge }) => bridge.pause(),
  "when the page is hidden for a moment while it is drawn": ({ show }) => {
    show(true);
    show(false);
  },
};
for (const threaded of [false, true])
  for (const [when, interrupt] of Object.entries(interruptions))
    test(
      `an edit made while paused reaches the screen${threaded ? ", drawn by a worker" : ""} ${when}`,
      { skip },
      async (t) => {
        const turn = pageOf(t);
        const { editor, bridge, reported, fade, onScreen, wanted } =
          await shownPreview(threaded);
        assert.equal(bridge.playing, false);
        const drawing = holdNextRender(t);
        fade(0.5);
        for (let i = 0; i < 200 && !drawing.started; i += 1) await settle(1);
        assert.ok(drawing.started);
        interrupt({ bridge, show: turn });
        await settle(20);
        drawing.end();
        await until(() => onScreen() === wanted());
        await bridge.dispose();
        await editor.dispose();
        assert.equal(onScreen(), wanted());
        assert.deepEqual(reported, []);
      },
    );

for (const threaded of [false, true])
  test(
    `a playback frame that fails is reported once${threaded ? ", drawn by a worker" : ""}`,
    { skip },
    async (t) => {
      const { editor, bridge, reported } = await shownPreview(threaded);
      globalThis.stubEngine.clock = (policy, frameRate, rate, tick) => {
        let at = tick;
        return {
          step: () => ({
            tick: (at += 4000) % 60000,
            waitForFrame: false,
            free() {},
          }),
          free() {},
        };
      };
      t.after(() => {
        globalThis.stubEngine.clock = null;
        globalThis.stubEngine.render = null;
      });
      await bridge.play(1, { loop: true });
      await settle(40);
      globalThis.stubEngine.render = async () => {
        throw Object.assign(new Error("the frame failed"), {
          code: "GPU_VALIDATION",
        });
      };
      await until(() => reported.length > 0);
      await settle(50);
      assert.equal(bridge.playing, false);
      assert.deepEqual(
        reported.map(({ code }) => code),
        ["GPU_VALIDATION"],
      );
      await bridge.dispose();
      await editor.dispose();
    },
  );

for (const [what, code] of [
  ["a source this browser cannot hand over", "PLANAR_DECODE_UNAVAILABLE"],
  ["a video its media element refused", "unsupported_codec"],
  ["a source whose bytes cannot be read", undefined],
])
  test(
    `${what} is reported once by the main renderer, which holds the last frame and says why`,
    { skip },
    async (t) => {
      const { editor, bridge, reported } = await session();
      addColor(editor);
      await bridge.bindPreview(new FakeCanvas(64, 36));
      assert.equal(await bridge.seek(0), true);
      globalThis.stubEngine.clock = frameClock;
      globalThis.stubEngine.render = async () => {
        throw Object.assign(new Error("clip cannot be shown"), { code });
      };
      t.after(() => {
        globalThis.stubEngine.clock = null;
        globalThis.stubEngine.render = null;
      });
      const answers = [];
      for (const tick of [4000, 8000, 12000])
        answers.push(
          await bridge.seek(tick).then(
            (shown) => shown,
            () => "rejected",
          ),
        );
      const issue = bridge.previewIssue;
      await bridge.play();
      await settle(40);
      const plays = bridge.playing;
      bridge.pause();
      assert.deepEqual(answers, ["rejected", false, false]);
      assert.equal(issue, "clip cannot be shown");
      assert.equal(plays, true);
      assert.equal(reported.length, 0);
      await bridge.dispose();
      editor.dispose();
    },
  );

test(
  "a preview worker that crashes while idle is reported once, as preview_worker_failed",
  { skip },
  async () => {
    for (const act of ["pause", "play"]) {
      let worker;
      const { editor, bridge, reported } = await session({
        workerFactory: () => (worker = workingWorker()),
      });
      addColor(editor);
      await bridge.bindPreview(new FakeCanvas(64, 36));
      assert.equal(await bridge.seek(0), true);
      assert.equal(bridge.previewBackend, "worker");
      worker.onerror({ message: "the worker ran out of memory" });
      if (act === "pause") bridge.pause();
      else {
        await bridge.play();
        await settle(30);
        bridge.pause();
      }
      await bridge.seek(4000);
      assert.equal(bridge.previewBackend, "main-thread");
      const codes = reported.map((error) => [error.name, error.code]);
      assert.deepEqual(codes, [["EditorError", "preview_worker_failed"]]);
      await bridge.dispose();
      editor.dispose();
    }
  },
);

test(
  "disposing the bridge while its worker is busy reports nothing",
  { skip },
  async () => {
    const busy = () => {
      const worker = workingWorker();
      const post = worker.postMessage;
      worker.postMessage = (message) => {
        if (message.type !== "cancel" && message.type !== "dispose")
          post(message);
      };
      return worker;
    };
    const { editor, bridge, reported } = await session({ workerFactory: busy });
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    await bridge.dispose();
    await settle(20);
    assert.deepEqual(reported.map(String), []);
    editor.dispose();
  },
);

test("a drag over a worker that hangs is reported once", { skip }, async () => {
  let hung = false;
  const hanging = () => {
    const worker = workingWorker();
    const post = worker.postMessage;
    worker.postMessage = (message) => {
      if (!hung) return post(message);
      if (message.type === "seek")
        queueMicrotask(() =>
          worker.onmessage({
            data: {
              type: "provisional-frame",
              sessionId: message.sessionId,
              requestId: message.requestId,
              bitmap: { close() {} },
            },
          }),
        );
    };
    return worker;
  };
  const { editor, bridge, reported } = await session({
    workerFactory: hanging,
    workerRequestTimeoutMs: 200,
  });
  addColor(editor);
  await bridge.bindPreview(new FakeCanvas(64, 36));
  assert.equal(await bridge.seek(0), true);
  hung = true;
  const drag = [];
  for (let tick = 4000; tick <= 20000; tick += 4000) {
    drag.push(bridge.seek(tick));
    await settle(5);
  }
  await Promise.allSettled(drag);
  await settle(300);
  const codes = reported.map((error) => error.code);
  assert.deepEqual(codes, ["preview_worker_failed"]);
  await bridge.dispose();
  editor.dispose();
});
