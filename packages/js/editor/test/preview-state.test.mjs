import { FakeCanvas, workingWorker } from "./support/preview-stubs.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import {
  createDocument,
  createEditor,
  createEmptyDocument,
} from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const RECIPE = "now";

const skip = wasmSkip(import.meta.url);
// Loaded after the stubs' module hook is registered, which a static import would precede.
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
const latestEngine = () => globalThis.stubEngine.engines.at(-1);
const hash = (digit) => digit.repeat(64);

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
}

/**
 * A bridge on the recording renderer. Its adapter stages any object with a fingerprint as video
 * (a kept proxy through `stageProxy` when given), its proxy store counts lookups and holds, finds
 * `kept` proxies by original hash and holds each conversion until the test finishes it, and each
 * engine conform is counted.
 */
async function session({
  document,
  kept = {},
  stageProxy,
  resourceLimit,
  workerFactory,
  audioStreams,
  alpha,
} = {}) {
  const reported = [];
  const engine = await engineWasm();
  const counts = { conform: 0, find: 0, proxyStages: 0, holds: 0, released: 0 };
  const assetDecisions = {
    ...engine,
    conformProject: (...args) => {
      counts.conform += 1;
      return engine.conformProject(...args);
    },
  };
  const conversions = [];
  const editor = createEditor({
    document: document ?? createEmptyDocument({ width: 64, height: 36 }),
  });
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions,
    resourceLimit,
    ...(workerFactory ? { runtimeAssets: { workerFactory } } : {}),
    onError: (error) => reported.push(error),
    mediaAdapter: {
      async stage(file, signal, options) {
        if (options?.fingerprint === false) {
          counts.proxyStages += 1;
          if (stageProxy) return stageProxy(file, signal);
        }
        return {
          runtime: {
            id: file.name,
            kind: "video",
            file,
            width: 64,
            height: 36,
            ...(audioStreams ? { audioStreams } : {}),
            ...(alpha ? { alpha } : {}),
          },
          description: {},
          fingerprint: file.fingerprint,
          dispose() {},
        };
      },
    },
    proxyStore: {
      recipe: RECIPE,
      async hold() {
        counts.holds += 1;
        return {
          release: async () => {
            counts.released += 1;
          },
        };
      },
      async find(hash) {
        counts.find += 1;
        return kept[hash] ?? null;
      },
      async remove(hashes) {
        for (const hash of hashes) delete kept[hash];
        return { inUse: [] };
      },
      generate(file, made_from, { signal, longEdge }) {
        return new Promise((resolve, reject) => {
          const conversion = {
            file,
            signal,
            longEdge,
            fail: reject,
            finish: ({ width = 32, height = 18 } = {}) => {
              const found = {
                record: { made_from, recipe: RECIPE, width, height },
                file: {
                  name: `${file.name}.proxy-${width}`,
                  fingerprint: {},
                },
              };
              if (made_from) kept[made_from.content_sha256] = found;
              resolve(found);
            },
          };
          conversions.push(conversion);
          signal?.addEventListener("abort", () => reject(signal.reason), {
            once: true,
          });
        });
      },
    },
  });
  return { editor, bridge, reported, counts, conversions };
}

function place(editor, id) {
  const trackId = crypto.randomUUID();
  ok(
    editor.dispatch({
      type: "transaction",
      commands: [
        {
          type: "track.add",
          track: { id: trackId, kind: "video", name: "V", clips: [] },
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
}

async function importClip(bridge, name, digit) {
  await bridge.importFiles([
    { name, fingerprint: { content_sha256: hash(digit), byte_length: 10 } },
  ]);
}

const keptProxy = (sha) => ({
  record: {
    made_from: { content_sha256: sha, byte_length: 10 },
    recipe: RECIPE,
    width: 32,
    height: 18,
  },
  file: { name: `${sha.slice(-4)}.proxy`, fingerprint: {} },
});

const until = async (condition, what) => {
  for (let i = 0; i < 200 && !condition(); i += 1) await settle(2);
  assert.ok(condition(), what);
};

test(
  "a scrub over an unchanged document checks its media once, and an offline bin source is looked up once",
  { skip },
  async () => {
    const { editor, bridge, counts } = await session();
    addColor(editor);
    await importClip(bridge, "clip", "a");
    const asset = editor.document.assets.clip;
    ok(
      editor.dispatch({
        type: "asset.put",
        asset: { ...asset, missing: true },
      }),
    );
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await settle(40);
    assert.equal(await bridge.seek(0), true);
    const conformed = counts.conform;
    const looked = counts.find;
    for (let frame = 1; frame <= 5; frame += 1)
      assert.equal(await bridge.seek(frame * 4000), true);
    assert.equal(counts.conform, conformed, "no conform per scrub step");
    assert.equal(counts.find, looked, "no lookup per scrub step");
    ok(editor.dispatch({ type: "project.update", patch: { name: "edited" } }));
    assert.equal(await bridge.seek(0), true);
    assert.equal(counts.conform, conformed, "the name decides no media");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a moved clip does not ask which media to read, and a changed source, color or preferred media does",
  { skip },
  async () => {
    const { editor, bridge, counts } = await session();
    addColor(editor);
    await importClip(bridge, "clip", "a");
    await importClip(bridge, "other", "b");
    place(editor, "clip");
    await bridge.bindPreview(new FakeCanvas(64, 36));
    await settle(40);
    const asks = async (change) => {
      const before = counts.conform;
      await change();
      assert.equal(await bridge.seek(0), true);
      return counts.conform - before;
    };
    const { tracks } = editor.document.project.timeline;
    const [{ id }] = tracks.at(-1).clips;
    const gesture = editor.beginGesture();
    for (const at of [4000, 8000, 12000])
      assert.equal(
        await asks(() => ok(gesture.update({ type: "clip.move", id, at }))),
        0,
      );
    gesture.commit();
    assert.equal(await asks(() => {}), 0);
    const source = editor.document.project.sources.find(
      (entry) => entry.id === "clip",
    );
    const asset = editor.document.assets.clip;
    for (const change of [
      { type: "asset.put", asset, source: { ...source, has_audio: false } },
      {
        type: "project.update",
        patch: {
          settings: {
            ...editor.document.project.settings,
            color: { hdr: "reject" },
          },
        },
      },
    ])
      assert.equal(await asks(() => ok(editor.dispatch(change))), 1);
    assert.equal(await asks(() => bridge.setPreviewMedia("proxies")), 1);
    assert.equal(await asks(() => place(editor, "other")), 1);
    assert.equal(await asks(() => place(editor, "other")), 0);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a seek overtaken by an edit that changes nothing drawn still shows its frame",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    let release;
    const held = new Promise((resolve) => (release = resolve));
    globalThis.stubEngine.render = () => held;
    const inFlight = bridge.seek(4000);
    await settle(5);
    const step = bridge.seek(8000);
    ok(
      editor.dispatch({
        type: "marker.add",
        marker: { id: "m", time: 8000, name: "M" },
      }),
    );
    globalThis.stubEngine.render = null;
    release();
    await inFlight;
    assert.equal(await step, true, "the step renders");
    await settle(40);
    assert.equal(latestEngine().renders.at(-1).seconds, 8000 / 120000);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "proxies are made one at a time, and an export takes the place of the one running",
  { skip },
  async () => {
    const { editor, bridge, conversions } = await session();
    await importClip(bridge, "one", "a");
    await importClip(bridge, "two", "b");
    const first = bridge.generateProxy("one");
    const second = bridge.generateProxy("two");
    await until(() => conversions.length >= 1, "the first conversion starts");
    await settle(10);
    assert.equal(conversions.length, 1, "the second waits for the first");
    await bridge.conform("export_original");
    const job = bridge.startExport();
    assert.equal(conversions[0].signal.aborted, true, "the proxy gives way");
    await job.result.catch(() => {});
    await until(() => conversions.length >= 2, "a conversion starts again");
    assert.equal(conversions[1].file.name, "one", "the one that gave way");
    await settle(10);
    assert.equal(conversions.length, 2, "still one at a time");
    conversions[1].finish();
    await first;
    await until(() => conversions.length >= 3, "the second proxy starts");
    conversions[2].finish();
    await second;
    assert.equal(bridge.proxyStatus("one").available, true);
    assert.equal(bridge.proxyStatus("two").available, true);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a proxy finished in the background leaves playback playing",
  { skip },
  async () => {
    const { editor, bridge, conversions, reported } = await session();
    addColor(editor);
    await importClip(bridge, "clip", "a");
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    const making = bridge.generateProxy("clip");
    await until(() => conversions.length === 1, "the conversion starts");
    await bridge.play();
    assert.equal(bridge.playing, true);
    conversions[0].finish();
    await making;
    await settle(40);
    assert.equal(bridge.playing, true, "playback goes on");
    bridge.pause();
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "preview prefers an online source's kept proxy only when asked, and the host still sees the original",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session({
      kept: {
        [hash("a")]: {
          record: {
            made_from: { content_sha256: hash("a"), byte_length: 10 },
            recipe: RECIPE,
            width: 32,
            height: 18,
          },
          file: { name: "clip.proxy", fingerprint: {} },
        },
      },
    });
    await importClip(bridge, "clip", "a");
    place(editor, "clip");
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.previewMedia, "original");
    assert.equal(bridge.proxyStatus("clip").reading, "original");
    assert.equal(
      bridge.proxyStatus("clip").available,
      false,
      "not looked up while the original is online",
    );
    let heard = 0;
    bridge.subscribeAssets(() => (heard += 1));
    bridge.setPreviewMedia("proxies");
    assert.equal(bridge.previewMedia, "proxies");
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.proxyStatus("clip").available, true);
    assert.equal(bridge.proxyStatus("clip").reading, "proxy");
    assert.ok(heard > 0, "asset listeners hear what preview reads");
    assert.equal(bridge.getAsset("clip").file.name, "clip");
    bridge.setPreviewMedia("original");
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.proxyStatus("clip").reading, "original");
    assert.throws(() => bridge.setPreviewMedia("half"));
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a kept proxy that cannot be staged is reported once, and preview, conform and native assets go on",
  { skip },
  async () => {
    const { editor, bridge, reported, counts } = await session({
      kept: { [hash("e")]: keptProxy(hash("e")) },
      stageProxy: async () => {
        throw new Error("this session cannot read the proxy file");
      },
    });
    addColor(editor);
    await importClip(bridge, "clip", "e");
    ok(
      editor.dispatch({
        type: "asset.put",
        asset: { ...editor.document.assets.clip, missing: true },
      }),
    );
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    assert.equal(await bridge.seek(4000), true);
    assert.ok(await bridge.conform("preview"));
    await bridge.nativeAssets();
    ok(editor.dispatch({ type: "project.update", patch: { name: "edited" } }));
    assert.equal(await bridge.seek(0), true);
    assert.deepEqual(
      reported.map((e) => [e.code, e.entityId, e.recoverable]),
      [["proxy_unavailable", "clip", true]],
    );
    assert.match(reported[0].cause.message, /cannot read the proxy file/);
    assert.equal(counts.proxyStages, 1, "not staged again on later loads");
    assert.equal(counts.released, counts.holds);
    assert.equal(bridge.proxyStatus("clip").available, false);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "Play whose audio start fails plays the picture silent and reports it once",
  { skip },
  async (t) => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    globalThis.stubEngine.audible = () => true;
    t.after(() => delete globalThis.stubEngine.audible);
    const mixer = globalThis.stubEngine.mixers.at(-1);
    let stopped = 0;
    const stop = mixer.stop.bind(mixer);
    mixer.stop = () => {
      stopped += 1;
      stop();
    };
    mixer.resume = async () => {};
    mixer.start = async () => {
      throw new Error("the worklet could not start");
    };
    const before = stopped;
    await bridge.play();
    assert.equal(bridge.playing, true);
    assert.ok(stopped > before, "the failed start is stopped");
    assert.deepEqual(
      reported.map((e) => [e.code, e.cause?.message]),
      [["audio_unavailable", "the worklet could not start"]],
    );
    const at = bridge.tick;
    await settle(60);
    assert.ok(bridge.tick > at, "the picture plays on the wall clock");
    bridge.pause();
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a kept proxy whose staging never settles does not hold up disposal",
  { skip },
  async () => {
    const { editor, bridge } = await session({
      kept: { [hash("e")]: keptProxy(hash("e")) },
      stageProxy: (file, signal) =>
        new Promise((resolve, reject) =>
          signal.addEventListener("abort", () => reject(signal.reason), {
            once: true,
          }),
        ),
    });
    addColor(editor);
    await importClip(bridge, "clip", "e");
    ok(
      editor.dispatch({
        type: "asset.put",
        asset: { ...editor.document.assets.clip, missing: true },
      }),
    );
    const binding = bridge.bindPreview(new FakeCanvas(64, 36));
    binding.catch(() => {});
    await settle(20);
    const disposed = await Promise.race([
      bridge.dispose().then(() => "disposed"),
      settle(2000).then(() => "pending"),
    ]);
    assert.equal(disposed, "disposed");
    editor.dispose();
  },
);

test(
  "a kept proxy adopts when imported media fill the runtime limit",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session({
      kept: { [hash("e")]: keptProxy(hash("e")) },
      resourceLimit: 1,
    });
    await importClip(bridge, "shown", "a");
    place(editor, "shown");
    ok(
      editor.dispatch({
        type: "asset.put",
        asset: {
          id: "clip",
          kind: "video",
          name: "clip.mp4",
          contentRevision: 0,
          missing: true,
          fingerprint: { content_sha256: hash("e"), byte_length: 10 },
        },
        source: {
          id: "clip",
          kind: "video",
          locator: "browser://clip",
          fingerprint: { content_sha256: hash("e"), byte_length: 10 },
        },
      }),
    );
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    assert.ok(await bridge.conform("preview"));
    assert.deepEqual(reported, []);
    assert.equal(bridge.proxyStatus("clip").available, true);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "proxy preview of more sources than the runtime limit reads every proxy",
  { skip },
  async () => {
    const sha = (n) => n.toString(16).padStart(64, "0");
    const count = 70;
    const kept = {};
    for (let n = 1; n <= count; n += 1) kept[sha(n)] = keptProxy(sha(n));
    const { editor, bridge, reported, counts } = await session({ kept });
    await bridge.importFiles(
      Array.from({ length: count }, (_, i) => ({
        name: `f${i + 1}`,
        fingerprint: { content_sha256: sha(i + 1), byte_length: 10 },
      })),
    );
    place(editor, "f1");
    place(editor, `f${count}`);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    bridge.setPreviewMedia("proxies");
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.proxyStatus("f1").reading, "proxy");
    assert.equal(bridge.proxyStatus(`f${count}`).reading, "proxy");
    assert.equal(counts.proxyStages, count);
    assert.deepEqual(reported, []);
    ok(editor.dispatch({ type: "project.update", patch: { name: "edited" } }));
    assert.equal(await bridge.seek(4000), true);
    assert.equal(counts.proxyStages, count);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "the monitor level is kept from before a preview is bound and across bindings",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    bridge.setMonitorVolume(0.25);
    assert.equal(bridge.monitorVolume, 0.25);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(globalThis.stubEngine.mixers.at(-1).volume, 0.25);
    bridge.setMonitorVolume(0);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(globalThis.stubEngine.mixers.at(-1).volume, 0);
    assert.equal(bridge.monitorVolume, 0);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a font the renderer refuses is reported once by name, and preview goes on drawing",
  { skip },
  async () => {
    const font = {
      name: "Broken",
      bytes: new Uint8Array([0x77, 0x4f, 0x46, 0x32]),
      faceIndex: 0,
    };
    const fallback = {
      name: "Fallback",
      bytes: new Uint8Array(4),
      faceIndex: 0,
    };
    globalThis.stubEngine.setCaptionFonts = (fonts) =>
      fonts
        .filter((f) => f.name === "Broken")
        .map((f) => ({ font: f, error: new Error("invalid text font") }));
    const reported = [];
    const editor = createEditor({
      document: createEmptyDocument({ width: 64, height: 36 }),
    });
    const bridge = createBrowserBridge({
      editor,
      audio: false,
      assetDecisions: await engineWasm(),
      runtimeAssets: { fonts: [font, fallback] },
      onError: (error) => reported.push(error),
    });
    try {
      addColor(editor);
      await bridge.bindPreview(new FakeCanvas(64, 36));
      assert.equal(await bridge.seek(0), true);
      assert.equal(await bridge.seek(4000), true);
      ok(editor.dispatch({ type: "project.update", patch: { name: "x" } }));
      assert.equal(await bridge.seek(0), true);
      assert.deepEqual(
        reported.map((e) => e.code),
        ["invalid_font"],
        "reported once",
      );
      assert.match(reported[0].message, /Broken/);
    } finally {
      globalThis.stubEngine.setCaptionFonts = null;
      await bridge.dispose();
      editor.dispose();
    }
  },
);

test(
  "a seek while Play is still starting stops that Play, without an error",
  { skip },
  async () => {
    const { editor, bridge, reported } = await session();
    addColor(editor);
    await bridge.bindPreview(new FakeCanvas(64, 36));
    assert.equal(await bridge.seek(0), true);
    let release;
    const held = new Promise((resolve) => (release = resolve));
    globalThis.stubEngine.render = () => held;
    const inFlight = bridge.seek(4000);
    await settle(5);
    const playing = bridge.play();
    await settle(5);
    const step = bridge.seek(8000);
    globalThis.stubEngine.render = null;
    release();
    await inFlight;
    await playing;
    assert.equal(await step, true);
    await settle(40);
    assert.equal(bridge.playing, false, "the seek stopped the Play");
    assert.equal(bridge.tick, 8000);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a timeline whose only content is captions from words draws a frame",
  { skip },
  async () => {
    const document = createDocument({
      schema_version: 1,
      id: "p",
      name: "Words",
      settings: {
        width: 64,
        height: 36,
        frame_rate: { num: 30, den: 1 },
        sample_rate: 48000,
      },
      sources: [],
      data: [
        {
          id: "w",
          kind: "words",
          anchor: { type: "timeline" },
          words: [{ start: 0, end: 120000, text: "Hello" }],
        },
      ],
      timeline: {
        tracks: [
          {
            id: "c",
            name: "Words",
            kind: "caption",
            captions: { cues: [], from_words: { data: "w", max_chars: 32 } },
          },
        ],
      },
    });
    const { editor, bridge } = await session({ document });
    const canvas = Object.assign(new FakeCanvas(64, 36), { style: {} });
    await bridge.bindPreview(canvas);
    const drawn = await bridge.seek(0);
    assert.equal(canvas.style.visibility, "visible");
    assert.equal(drawn, true);
    await bridge.dispose();
    editor.dispose();
  },
);

const watchingProxy = async (options) => {
  const opened = await session({
    kept: { [hash("a")]: keptProxy(hash("a")) },
    ...options,
  });
  const { bridge, editor } = opened;
  await importClip(bridge, "clip", "a");
  place(editor, "clip");
  await bridge.bindPreview(new FakeCanvas(64, 36));
  bridge.setPreviewMedia("proxies");
  assert.equal(await bridge.seek(0), true);
  assert.equal(bridge.proxyStatus("clip").reading, "proxy");
  return opened;
};
const drawnFile = () => latestEngine().library.get("clip").file.name;

test(
  "a proxy playback reads is not replaced, and playback goes on",
  { skip },
  async () => {
    const { editor, bridge, conversions, reported } = await watchingProxy();
    await bridge.play();
    assert.equal(bridge.playing, true);
    await assert.rejects(bridge.generateProxy("clip", { longEdge: 48 }), {
      code: "proxy_in_use",
      entityId: "clip",
    });
    assert.equal(bridge.playing, true);
    assert.equal(conversions.length, 0);
    assert.equal(bridge.proxyStatus("clip").available, true);
    bridge.pause();
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "what the preview reads changes while it plays, and playback goes on",
  { skip },
  async () => {
    const { editor, bridge, reported } = await watchingProxy();
    const proxy = drawnFile();
    await bridge.play();
    for (const unused of [[], [hash("f")]]) {
      await bridge.removeProxies(unused);
      assert.equal(bridge.playing, true);
      assert.equal(drawnFile(), proxy);
    }
    bridge.setPreviewMedia("original");
    await until(() => drawnFile() === "clip", "the original plays");
    assert.equal(bridge.playing, true);
    bridge.setPreviewMedia("proxies");
    await until(() => drawnFile() === proxy, "the proxy plays");
    bridge.setPreviewOutput({ compositionId: "none", nodeId: "none" });
    bridge.setPreviewOutput(null);
    assert.equal(bridge.playing, true);
    await bridge.removeProxies([hash("a")]);
    assert.equal(drawnFile(), "clip");
    assert.equal(bridge.proxyStatus("clip").reading, "original");
    assert.equal(bridge.playing, true);
    await bridge.seek(0);
    assert.equal(bridge.playing, false);

    const starting = bridge.play();
    bridge.setPreviewMedia("original");
    await starting;
    assert.equal(bridge.playing, true);
    bridge.pause();
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a paused preview shows the original once a proxy it read is removed",
  { skip },
  async () => {
    const { editor, bridge, reported } = await watchingProxy();
    await bridge.removeProxies([hash("a")]);
    assert.equal(drawnFile(), "clip");
    assert.equal(bridge.proxyStatus("clip").reading, "original");
    assert.equal(bridge.playing, false);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "preview reads the original while the proxy it showed is made in another size",
  { skip },
  async () => {
    const { editor, bridge, conversions, reported, counts } =
      await watchingProxy();
    const shown = drawnFile();
    const making = bridge.generateProxy("clip", { longEdge: 48 });
    await until(() => conversions.length === 1, "the conversion starts");
    assert.equal(conversions[0].longEdge, 48);
    assert.equal(bridge.proxyStatus("clip").available, false);
    assert.equal(bridge.proxyStatus("clip").reading, "original");
    assert.equal(drawnFile(), "clip");
    assert.equal(await bridge.seek(4000), true);
    assert.equal(
      bridge.proxyStatus("clip").available,
      false,
      "the proxy being replaced is not adopted again",
    );
    conversions[0].finish({ width: 48, height: 28 });
    await making;
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.proxyStatus("clip").reading, "proxy");
    assert.notEqual(drawnFile(), shown);
    assert.equal(drawnFile(), "clip.proxy-48");
    assert.deepEqual(reported, []);
    await bridge.dispose();
    assert.equal(counts.released, counts.holds);
    editor.dispose();
  },
);

test(
  "a replacement that fails or gives way to an export leaves the kept proxy in use",
  { skip },
  async () => {
    const { editor, bridge, conversions, reported } = await watchingProxy();
    const failing = bridge.generateProxy("clip", { longEdge: 48 });
    await until(() => conversions.length === 1, "the conversion starts");
    conversions[0].fail(new Error("the encoder stopped"));
    await assert.rejects(failing, /the encoder stopped/);
    assert.equal(bridge.proxyStatus("clip").available, true);
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.proxyStatus("clip").reading, "proxy");

    const making = bridge.generateProxy("clip", { longEdge: 48 });
    await until(() => conversions.length === 2, "the conversion starts");
    await bridge.conform("export_original");
    const job = bridge.startExport();
    const availableDuring = [];
    job.subscribe(() =>
      availableDuring.push(bridge.proxyStatus("clip").available),
    );
    await job.result.catch(() => {});
    assert.equal(conversions[1].signal.aborted, true);
    assert.ok(availableDuring.includes(true), "kept while the export runs");
    await until(() => conversions.length === 3, "a conversion starts again");
    conversions[2].finish({ width: 48, height: 28 });
    await making;
    assert.equal(bridge.proxyStatus("clip").available, true);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

const addOffline = (editor, id) => {
  ok(
    editor.dispatch({
      type: "asset.put",
      asset: { ...editor.document.assets[id], missing: true },
    }),
  );
};

test(
  "a proxy an offline source with the same media is shown through is not replaced",
  { skip },
  async () => {
    for (const adopted of [true, false]) {
      const { editor, bridge, conversions, reported } = await session({
        kept: { [hash("a")]: keptProxy(hash("a")) },
      });
      await importClip(bridge, "clip", "a");
      await importClip(bridge, "twin", "a");
      place(editor, "clip");
      place(editor, "twin");
      addOffline(editor, "twin");
      await bridge.bindPreview(new FakeCanvas(64, 36));
      if (adopted) assert.equal(await bridge.seek(0), true);
      const refused = assert.rejects(
        bridge.generateProxy("clip", { longEdge: 48 }),
        { code: "proxy_in_use", entityId: "clip" },
      );
      assert.equal(await bridge.seek(4000), true);
      await refused;
      assert.equal(conversions.length, 0);
      assert.equal(bridge.proxyStatus("twin").reading, "proxy");
      assert.deepEqual(reported, []);
      await bridge.dispose();
      editor.dispose();
    }
  },
);

for (const [kind, recipe] of [
  ["without a recipe", undefined],
  ["of another recipe", "before"],
])
  test(
    `a kept proxy ${kind} is read only while its original is offline, and is made again`,
    { skip },
    async () => {
      const proxy = keptProxy(hash("a"));
      const record = { ...proxy.record, recipe };
      const { editor, bridge, conversions, reported } = await session({
        kept: { [hash("a")]: { ...proxy, record } },
      });
      await importClip(bridge, "clip", "a");
      place(editor, "clip");
      const original = editor.document.assets.clip;
      bridge.setPreviewMedia("proxies");
      await bridge.bindPreview(new FakeCanvas(64, 36));
      assert.equal(await bridge.seek(0), true);
      assert.deepEqual(bridge.proxyStatus("clip"), {
        available: false,
        outdated: true,
        generating: null,
        reading: "original",
      });

      ok(
        editor.dispatch({
          type: "asset.put",
          asset: { ...original, missing: true },
        }),
      );
      assert.equal(await bridge.seek(4000), true);
      assert.equal(bridge.proxyStatus("clip").outdated, true);
      assert.equal(bridge.proxyStatus("clip").reading, "proxy");

      ok(editor.dispatch({ type: "asset.put", asset: original }));
      const making = bridge.generateProxy("clip", { longEdge: 32 });
      await until(() => conversions.length === 1, "the conversion starts");
      conversions[0].finish();
      await making;
      assert.equal(await bridge.seek(0), true);
      assert.deepEqual(bridge.proxyStatus("clip"), {
        available: true,
        outdated: false,
        generating: null,
        reading: "proxy",
      });
      await bridge.generateProxy("clip", { longEdge: 32 });
      assert.equal(conversions.length, 1);
      assert.deepEqual(reported, []);
      await bridge.dispose();
      editor.dispose();
    },
  );

test(
  "a video with transparency is not shown through the opaque proxy kept of it",
  { skip },
  async () => {
    const { editor, bridge } = await session({
      kept: { [hash("a")]: keptProxy(hash("a")) },
      alpha: true,
    });
    await importClip(bridge, "clip", "a");
    place(editor, "clip");
    await bridge.bindPreview(new FakeCanvas(64, 36));
    bridge.setPreviewMedia("proxies");
    assert.equal(await bridge.seek(0), true);
    assert.equal(bridge.proxyStatus("clip").reading, "original");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a clip that names an audio stream is not shown through a proxy that lacks it",
  { skip },
  async () => {
    const { editor, bridge, reported } = await watchingProxy({
      audioStreams: [
        { channels: 2, default: false },
        { channels: 2, default: true },
      ],
    });
    const clip = editor.document.project.timeline.tracks[0].clips[0];
    const play = async (audio) => {
      ok(
        editor.dispatch({
          type: "clip.update",
          id: clip.id,
          patch: { audio: { ...clip.audio, ...audio } },
        }),
      );
      assert.equal(await bridge.seek(0), true);
      return bridge.proxyStatus("clip").reading;
    };
    assert.equal(await play({ stream: 0 }), "original");
    assert.equal(await play({}), "proxy");
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "an outdated proxy an offline source is shown through is not replaced",
  { skip },
  async () => {
    const proxy = keptProxy(hash("a"));
    const { editor, bridge, conversions } = await session({
      kept: {
        [hash("a")]: {
          ...proxy,
          record: { ...proxy.record, recipe: "before" },
        },
      },
    });
    await importClip(bridge, "clip", "a");
    await importClip(bridge, "twin", "a");
    place(editor, "twin");
    addOffline(editor, "twin");
    await assert.rejects(bridge.generateProxy("clip"), {
      code: "proxy_in_use",
      message: /is outdated/,
    });
    assert.equal(conversions.length, 0);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a source that goes offline while its proxy is made again is shown through the kept one",
  { skip },
  async () => {
    const { editor, bridge, conversions, reported } = await watchingProxy();
    await importClip(bridge, "twin", "a");
    place(editor, "twin");
    assert.equal(await bridge.seek(0), true);
    const making = bridge.generateProxy("clip", { longEdge: 48 });
    await until(() => conversions.length === 1, "the conversion starts");
    addOffline(editor, "twin");
    assert.equal(await bridge.seek(4000), true);
    assert.equal(bridge.proxyStatus("twin").reading, "proxy");
    conversions[0].fail(new Error("still held"));
    await assert.rejects(making, /still held/);
    assert.equal(await bridge.seek(0), true);
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a play that is still starting counts as playback of the proxy it shows, and starts",
  { skip },
  async (t) => {
    const { editor, bridge, conversions, reported } = await watchingProxy();
    globalThis.stubEngine.audible = () => true;
    t.after(() => delete globalThis.stubEngine.audible);
    const mixer = globalThis.stubEngine.mixers.at(-1);
    let sound;
    mixer.resume = () => new Promise((resolve) => (sound = resolve));
    mixer.start = async () => {};
    const starting = bridge.play();
    await assert.rejects(bridge.generateProxy("clip", { longEdge: 48 }), {
      code: "proxy_in_use",
    });
    sound();
    await starting;
    assert.equal(bridge.playing, true);
    assert.equal(conversions.length, 0);
    bridge.pause();

    const abandoned = bridge.play();
    bridge.pause();
    const making = bridge.generateProxy("clip", { longEdge: 48 });
    await until(() => conversions.length === 1, "a paused play is not in use");
    sound();
    await abandoned;
    conversions[0].finish({ width: 48, height: 28 });
    await making;
    assert.deepEqual(reported, []);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "disposal does not wait for a preview worker that stops answering while a proxy is replaced",
  { skip },
  async () => {
    let mute = false;
    let muted = 0;
    const { editor, bridge } = await watchingProxy({
      workerFactory: () => {
        const worker = workingWorker();
        const answer = worker.postMessage;
        worker.postMessage = (message, transfer) => {
          if (mute) muted += 1;
          else answer(message, transfer);
        };
        return worker;
      },
    });
    mute = true;
    const making = bridge.generateProxy("clip", { longEdge: 48 });
    making.catch(() => {});
    await until(() => muted > 0, "the worker is asked for the original");
    const outcome = await Promise.race([
      bridge.dispose().then(() => "disposed"),
      settle(2000).then(() => "waiting"),
    ]);
    assert.equal(outcome, "disposed");
    await assert.rejects(making);
    editor.dispose();
  },
);

async function drawFromLibrary(engine, _seconds, options) {
  for (const source of engine.project.sources)
    if (source.kind !== "generated" && !options.context.getLayer(source.id))
      throw new Error(`frame source is unavailable: ${source.id}`);
}

async function playingClip(t, options) {
  const { editor, bridge, reported } = await session(options);
  addColor(editor);
  await importClip(bridge, "clip", "a");
  const trackId = crypto.randomUUID();
  ok(
    editor.dispatch({
      type: "transaction",
      commands: [
        {
          type: "track.add",
          track: { id: trackId, kind: "video", name: "V", clips: [] },
        },
        {
          type: "clip.insert",
          trackId,
          clip: {
            id: "c",
            source_id: "clip",
            timeline_range: { start: 0, end: 1200000 },
            source_range: { start: 0, end: 1200000 },
            time_map: { type: "forward" },
          },
        },
      ],
    }),
  );
  await bridge.bindPreview(new FakeCanvas(64, 36));
  assert.equal(await bridge.seek(0), true);
  globalThis.stubEngine.clock = (policy, frameRate, rate, tick) => {
    let at = tick;
    return {
      step: () => ({ tick: (at += 1000), waitForFrame: false, free() {} }),
      free() {},
    };
  };
  globalThis.stubEngine.render = drawFromLibrary;
  t.after(() => {
    globalThis.stubEngine.clock = null;
    globalThis.stubEngine.render = null;
  });
  await bridge.play();
  await settle(20);
  assert.equal(bridge.playing, true);
  assert.deepEqual(reported, []);
  return { editor, bridge, reported, trackId };
}

for (const [name, workerFactory] of [
  ["the main renderer", undefined],
  ["a worker", () => workingWorker()],
])
  test(
    `deleting a clip with its media while ${name} plays the preview plays on`,
    { skip },
    async (t) => {
      const { editor, bridge, reported, trackId } = await playingClip(t, {
        workerFactory,
      });
      ok(
        editor.dispatch({
          type: "transaction",
          commands: [
            { type: "track.remove", id: trackId },
            { type: "asset.remove", id: "clip" },
          ],
        }),
      );
      await settle(60);
      assert.deepEqual(
        reported.map((e) => e.message),
        [],
      );
      assert.equal(bridge.playing, true);
      bridge.pause();
      await bridge.dispose();
      editor.dispose();
    },
  );

test(
  "a project that does not load leaves the media of the one on screen",
  { skip },
  async (t) => {
    const { editor, bridge, reported, trackId } = await playingClip(t, {});
    const renderer = latestEngine();
    const media = renderer.library.get("clip");
    const { loadProject } = renderer;
    renderer.loadProject = () => {
      throw new Error("project refused");
    };
    ok(
      editor.dispatch({
        type: "transaction",
        commands: [
          { type: "track.remove", id: trackId },
          { type: "asset.remove", id: "clip" },
        ],
      }),
    );
    await settle(40);
    assert.ok(reported.some((error) => error.message === "project refused"));
    assert.ok(media);
    assert.equal(renderer.library.get("clip"), media);
    renderer.loadProject = loadProject;
    assert.equal(await bridge.seek(0), true);
    assert.equal(renderer.library.get("clip"), null);
    await bridge.dispose();
    editor.dispose();
  },
);
