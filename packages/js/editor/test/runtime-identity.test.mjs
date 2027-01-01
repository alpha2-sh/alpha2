import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import {
  createDocument,
  createEditor,
  parseDocument,
  serializeDocument,
} from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const RECIPE = "now";

const skip = wasmSkip(import.meta.url);
const browser = skip ? {} : await import("../dist/browser/index.js");
const { createBrowserBridge } = browser;

async function engine() {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

class FakeCanvas {
  constructor(width, height) {
    this.width = width;
    this.height = height;
  }
  getContext() {
    return {
      font: "",
      measureText: (text) => ({
        width: text.length * 10,
        actualBoundingBoxLeft: 0,
        actualBoundingBoxRight: text.length * 10,
        actualBoundingBoxAscent: 8,
        actualBoundingBoxDescent: 2,
      }),
      fillText() {},
      putImageData() {},
      drawImage() {},
      getImageData: (x, y, w, h) => ({
        data: new Uint8ClampedArray(w * h * 4),
      }),
    };
  }
  toDataURL() {
    return "data:,";
  }
}
globalThis.OffscreenCanvas ??= FakeCanvas;
globalThis.ImageData ??= class {
  constructor(data, width, height) {
    Object.assign(this, { data, width, height });
  }
};
globalThis.document ??= {
  createElement: () => new FakeCanvas(1, 1),
  addEventListener() {},
  removeEventListener() {},
};

const fingerprint = (digit) => ({
  content_sha256: digit.repeat(64),
  byte_length: 10,
});

const mediaAdapter = {
  async stage(file) {
    if (file.kind === "font") {
      const id = crypto.randomUUID();
      return {
        runtime: {
          id,
          kind: "font",
          name: file.name,
          bytes: file.bytes ?? new Uint8Array(1),
          faceIndex: 0,
          family: `alpha2-font-${id}`,
        },
        description: { id, kind: "font", name: file.name },
        fingerprint: file.fingerprint,
        dispose() {},
      };
    }
    if (file.kind === "lut3d") {
      const id = crypto.randomUUID();
      return {
        runtime: { id, kind: "lut3d", name: file.name, text: file.text },
        description: { id, kind: "lut3d", name: file.name },
        fingerprint: file.fingerprint,
        dispose() {},
      };
    }
    const provider =
      file.kind === "lottie"
        ? { format: "lottie", animation: file.items[0] }
        : file.kind === "exr" || file.kind === "svg"
          ? { format: file.kind }
          : undefined;
    const report =
      file.kind === "lottie"
        ? { items: file.items }
        : file.kind === "exr"
          ? { items: [], color: { primaries: "bt709" } }
          : file.kind === "svg"
            ? { items: [], diagnostics: file.probed }
            : undefined;
    return {
      runtime: {
        id: file.name,
        kind: file.kind === "exr" || file.kind === "svg" ? "image" : "video",
        name: file.name,
        file,
        width: 64,
        height: 36,
        ...(provider ? { provider, report } : {}),
        ...(file.resourceFiles ? { resourceFiles: file.resourceFiles } : {}),
      },
      description: provider ? { provider } : {},
      fingerprint: file.fingerprint,
      dispose() {},
    };
  },
};

async function session({
  kept = new Map(),
  runtimeAssets,
  resourceLimit,
} = {}) {
  const assetDecisions = await engine();
  const editor = createEditor();
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions,
    mediaAdapter,
    ...(resourceLimit === undefined ? {} : { resourceLimit }),
    ...(runtimeAssets ? { runtimeAssets } : {}),
    proxyStore: {
      recipe: RECIPE,
      async hold() {
        return { release: async () => {} };
      },
      async find(hash) {
        return kept.get(hash) ?? null;
      },
    },
  });
  return { editor, bridge };
}

const ok = (result) => assert.ok(result.ok, result.error?.message);

function addText(editor, id, text) {
  ok(
    editor.dispatch({
      type: "asset.put",
      asset: {
        id,
        kind: "text",
        name: text.content,
        contentRevision: 0,
        authoring: { text },
      },
      source: { id, kind: "image", locator: `browser://${id}` },
    }),
  );
}

function editText(editor, id, patch) {
  const asset = editor.document.assets[id];
  ok(
    editor.dispatch({
      type: "asset.put",
      asset: {
        ...asset,
        contentRevision: asset.contentRevision + 1,
        authoring: {
          ...asset.authoring,
          text: { ...asset.authoring.text, ...patch },
        },
      },
    }),
  );
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

const TEXT = {
  content: "Title",
  fontSize: 72,
  color: "#ffffff",
  fontFamily: "sans-serif",
  align: "center",
};

test(
  "a text edit after an undo draws what the document holds, not the undone edit",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addText(editor, "t", TEXT);
    await bridge.conform("preview");
    editText(editor, "t", { content: "Hello" });
    await bridge.conform("preview");
    assert.equal(bridge.getAsset("t").text.content, "Hello");
    editor.undo();
    await bridge.conform("preview");
    assert.equal(bridge.getAsset("t").text.content, "Title");
    editText(editor, "t", { content: "World" });
    assert.equal(editor.document.assets.t.contentRevision, 1);
    await bridge.conform("preview");
    assert.equal(bridge.getAsset("t").text.content, "World");
    editor.undo();
    editText(editor, "t", { fontSize: 96 });
    await bridge.conform("preview");
    assert.equal(bridge.getAsset("t").text.fontSize, 96);
    assert.equal(bridge.getAsset("t").text.content, "Title");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a relink after undoing an earlier relink takes a revision of its own",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    const clip = () => ({ name: "clip", fingerprint: fingerprint("a") });
    await bridge.importFiles([clip()]);
    await bridge.relink("clip", clip());
    editor.undo();
    ok(
      editor.dispatch({
        type: "project.update",
        patch: { name: "unrelated" },
      }),
    );
    await bridge.relink("clip", clip());
    const revision = editor.document.assets.clip.contentRevision;
    assert.ok(revision > 1, `relinked at revision ${revision}`);
    assert.ok(bridge.getAsset("clip"));
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a title drawn before its font was linked is drawn again with that font",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    ok(
      editor.dispatch({
        type: "asset.put",
        asset: {
          id: "f",
          kind: "font",
          name: "Brand.ttf",
          contentRevision: 0,
          missing: true,
          fingerprint: fingerprint("f"),
        },
      }),
    );
    addText(editor, "t", { ...TEXT, fontFamily: "Brand" });
    await bridge.conform("preview");
    assert.equal(bridge.getAsset("t").text.fontFamily, "Brand");
    await bridge.relink("f", {
      kind: "font",
      name: "Brand.ttf",
      fingerprint: fingerprint("f"),
    });
    await bridge.conform("preview");
    assert.match(bridge.getAsset("t").text.fontFamily, /^alpha2-font-/);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "text edits release what no document can show, so the budget is not spent by editing",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addText(editor, "t", TEXT);
    for (let edit = 0; edit < 200; edit++) {
      editText(editor, "t", { fontSize: 20 + edit });
      await bridge.conform("preview");
    }
    await settle();
    assert.ok(bridge.resourceCount <= 2, `${bridge.resourceCount} held`);
    assert.equal(bridge.getAsset("t").text.fontSize, 219);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "opening another document releases the media of the one before",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    await bridge.importFiles([{ name: "a", fingerprint: fingerprint("a") }]);
    await bridge.importFiles([{ name: "b", fingerprint: fingerprint("b") }]);
    assert.equal(bridge.resourceCount, 2);
    ok(editor.dispatch({ type: "asset.remove", id: "a" }));
    await settle();
    assert.equal(bridge.resourceCount, 2);
    editor.open(createEditor().document);
    await settle();
    assert.equal(bridge.resourceCount, 0);
    await bridge.dispose();
    editor.dispose();
  },
);

const SECOND = { start: 0, end: 120000 };

const numbered = (name, fingerprints = {}) => ({
  schema_version: 1,
  id: name,
  name,
  settings: {
    width: 64,
    height: 36,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48000,
  },
  sources: [
    {
      id: "s1",
      kind: "video",
      locator: `${name}.mp4`,
      ...(fingerprints.s1 ? { fingerprint: fingerprints.s1 } : {}),
    },
  ],
  effect_resources: [{ id: "look", kind: "lut3d", locator: `${name}.cube` }],
  compositions: [
    {
      id: "graded",
      output: "grade",
      nodes: [
        { id: "clip", op: { type: "clip" } },
        {
          id: "grade",
          op: {
            type: "effect",
            input: "clip",
            effect: {
              id: "alpha2.effect.lut-3d",
              version: 1,
              resources: { lut: "look" },
            },
          },
        },
      ],
    },
  ],
  timeline: {
    tracks: [
      {
        id: "v",
        name: "V",
        kind: "video",
        clips: [
          {
            id: "c",
            source_id: "s1",
            timeline_range: SECOND,
            source_range: SECOND,
            composition: { id: "graded" },
          },
        ],
      },
    ],
  },
});

const fontAsset = {
  type: "asset.put",
  asset: {
    id: "f1",
    kind: "font",
    name: "Brand.ttf",
    contentRevision: 0,
    missing: true,
  },
};

const filesOf = (digit) => ({
  s1: { name: `${digit}.mp4`, fingerprint: fingerprint(digit) },
  look: {
    name: `${digit}.cube`,
    kind: "lut3d",
    text: digit,
    fingerprint: fingerprint(digit),
  },
  f1: {
    name: `${digit}.ttf`,
    kind: "font",
    bytes: new Uint8Array([digit.charCodeAt(0)]),
    fingerprint: fingerprint(digit),
  },
});

async function link(bridge, files) {
  for (const [id, file] of Object.entries(files)) await bridge.relink(id, file);
}

async function saved(name, files) {
  const { editor, bridge } = await session();
  editor.open(createDocument(numbered(name)));
  ok(editor.dispatch(fontAsset));
  await link(bridge, files);
  const text = serializeDocument(editor.document);
  await bridge.dispose();
  editor.dispose();
  return text;
}

test(
  "a project opened after another one does not read the other's files under the same IDs",
  { skip },
  async () => {
    const b = await saved("b", filesOf("b"));
    const { editor, bridge } = await session();
    editor.open(createDocument(numbered("a")));
    ok(editor.dispatch(fontAsset));
    await link(bridge, filesOf("a"));
    assert.equal(bridge.getAsset("s1").file.name, "a.mp4");

    const second = parseDocument(b);
    assert.deepEqual(
      ["s1", "look", "f1"].map((id) => [
        second.assets[id].contentRevision,
        second.assets[id].fingerprint.content_sha256[0],
      ]),
      [
        [1, "b"],
        [1, "b"],
        [1, "b"],
      ],
    );
    for (const id of ["s1", "look", "f1"])
      assert.equal(editor.document.assets[id].contentRevision, 1, id);
    editor.open(second);
    await settle();
    for (const id of ["s1", "look", "f1"])
      assert.equal(bridge.getAsset(id), null, id);
    assert.equal(bridge.hasOriginal("s1"), false);
    assert.equal(bridge.resourceCount, 0);
    const report = await bridge.conform("export_original");
    assert.equal(report.ready, false);
    assert.equal(report.sources[0].selection.media, "unavailable");
    assert.throws(() => bridge.startExport(), { code: "conform_failed" });
    await assert.rejects(bridge.nativeAssets(), { code: "conform_failed" });

    await link(bridge, filesOf("b"));
    assert.equal(bridge.getAsset("s1").file.name, "b.mp4");
    assert.equal(bridge.getAsset("look").text, "b");
    assert.deepEqual([...bridge.getAsset("f1").bytes], ["b".charCodeAt(0)]);
    assert.equal((await bridge.conform("export_original")).ready, true);
    assert.deepEqual((await bridge.nativeAssets()).map(({ id }) => id).sort(), [
      "f1",
      "look",
      "s1",
    ]);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a project opened after another one keeps the files whose content hash it records",
  { skip },
  async () => {
    const files = filesOf("a");
    const b = await saved("b", files);
    const { editor, bridge } = await session();
    editor.open(createDocument(numbered("a")));
    ok(editor.dispatch(fontAsset));
    await link(bridge, files);
    const held = bridge.getAsset("s1");
    editor.open(parseDocument(b));
    await settle();
    assert.equal(bridge.getAsset("s1"), held);
    assert.equal(bridge.getAsset("look").text, "a");
    assert.equal((await bridge.conform("export_original")).ready, true);
    editor.open(editor.document);
    await settle();
    assert.equal(bridge.getAsset("s1"), held);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "media whose whole content no hash names is offline after another open",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    const svg = new File(["<svg/>"], "badge.png");
    await bridge.importFiles([
      { name: "plain", fingerprint: { byte_length: 10 } },
      { name: "unnamed" },
      { name: "hashed", fingerprint: fingerprint("a") },
      {
        name: "logo",
        kind: "svg",
        fingerprint: fingerprint("e"),
        resourceFiles: new Map([["badge.png", svg]]),
      },
    ]);
    const names = ["plain", "unnamed", "hashed", "logo"];
    for (const name of names) assert.ok(bridge.hasOriginal(name), name);
    ok(editor.dispatch({ type: "project.update", patch: { name: "renamed" } }));
    editor.undo();
    await settle();
    for (const name of names) assert.ok(bridge.hasOriginal(name), name);
    editor.open(editor.document);
    assert.deepEqual(
      names.filter((name) => bridge.hasOriginal(name)),
      ["hashed"],
    );
    await settle();
    assert.equal(bridge.resourceCount, 1);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a relink, its undo and its redo each read the file of their own revision",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    const clip = (path) => ({
      name: "clip",
      path,
      fingerprint: fingerprint("a"),
    });
    await bridge.importFiles([clip("first")]);
    await bridge.relink("clip", clip("second"));
    const path = () => bridge.getAsset("clip").file.path;
    assert.equal(path(), "second");
    editor.undo();
    await settle();
    assert.equal(path(), "first");
    editor.redo();
    await settle();
    assert.equal(path(), "second");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "conform reads the fingerprint of the file the session holds, not the document's",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    await bridge.importFiles([{ name: "s1", fingerprint: fingerprint("a") }]);
    show(editor, ["s1"]);
    assert.equal((await bridge.conform("export_original")).ready, true);
    const source = editor.document.project.sources[0];
    ok(
      editor.dispatch({
        type: "asset.put",
        asset: editor.document.assets.s1,
        source: { ...source, fingerprint: fingerprint("b") },
      }),
    );
    assert.equal((await bridge.conform("export_original")).ready, false);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "the first link of a project that records fingerprints is compared with them",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    editor.open(
      parseDocument(JSON.stringify(numbered("a", { s1: fingerprint("a") }))),
    );
    await assert.rejects(
      bridge.relink("s1", { name: "b.mp4", fingerprint: fingerprint("b") }),
      { code: "relink_conflict", entityId: "s1" },
    );
    await bridge.relink("s1", {
      name: "a.mp4",
      fingerprint: fingerprint("a"),
    });
    assert.equal(bridge.hasOriginal("s1"), true);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "undoing an animation choice shows the animation the document names again",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    await bridge.importFiles([
      {
        name: "pack",
        kind: "lottie",
        items: ["intro", "outro"],
        fingerprint: fingerprint("c"),
      },
    ]);
    const before = bridge.getAsset("pack");
    bridge.selectAnimation("pack", "outro");
    const chosen = bridge.getAsset("pack");
    assert.equal(chosen.provider.animation, "outro");
    // A new value for a new choice, so what a preview worker holds by identity is resent.
    assert.notEqual(chosen, before);
    assert.equal(before.provider.animation, "intro");
    editor.undo();
    assert.equal(bridge.getAsset("pack").provider.animation, "intro");
    editor.redo();
    assert.equal(bridge.getAsset("pack").provider.animation, "outro");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "an unknown animation is refused with the names the package has",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    await bridge.importFiles([
      {
        name: "pack",
        kind: "lottie",
        items: ["intro", "outro"],
        fingerprint: fingerprint("c"),
      },
    ]);
    assert.deepEqual(bridge.getAsset("pack").report.items, ["intro", "outro"]);
    assert.throws(() => bridge.selectAnimation("pack", "loop"), {
      code: "unsupported_media",
      entityId: "pack",
      message: "The package has no animation loop; it has intro, outro",
    });
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "relinking the same file keeps the animation and primaries the project chose",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    const pack = () => ({
      name: "pack",
      kind: "lottie",
      items: ["intro", "outro"],
      fingerprint: fingerprint("c"),
    });
    const still = () => ({
      name: "still",
      kind: "exr",
      fingerprint: fingerprint("d"),
    });
    await bridge.importFiles([pack(), still()]);
    bridge.selectAnimation("pack", "outro");
    bridge.setLinearPrimaries("still", "aces_ap1");
    await bridge.relink("pack", pack());
    await bridge.relink("still", still());
    const provider = (id) =>
      editor.document.project.sources.find((s) => s.id === id).provider;
    assert.equal(provider("pack").animation, "outro");
    assert.equal(bridge.getAsset("pack").provider.animation, "outro");
    assert.equal(provider("still").primaries, "aces_ap1");
    assert.equal(bridge.getAsset("still").provider.primaries, "aces_ap1");
    await bridge.relink("pack", { ...pack(), items: ["intro", "loop"] });
    assert.equal(provider("pack").animation, "intro");
    assert.equal(bridge.getAsset("pack").provider.animation, "intro");
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a kept proxy standing in for an offline original does not count as the original",
  { skip },
  async () => {
    const kept = new Map([
      [
        "e".repeat(64),
        {
          record: {
            made_from: fingerprint("e"),
            recipe: RECIPE,
            width: 32,
            height: 18,
          },
          file: { name: "clip.proxy", fingerprint: {} },
        },
      ],
    ]);
    const { editor, bridge } = await session({ kept });
    ok(
      editor.dispatch({
        type: "asset.put",
        asset: {
          id: "clip",
          kind: "video",
          name: "clip",
          contentRevision: 0,
          missing: true,
          fingerprint: fingerprint("e"),
        },
        source: {
          id: "clip",
          kind: "video",
          locator: "browser://clip",
          fingerprint: fingerprint("e"),
        },
      }),
    );
    await bridge.conform("preview");
    assert.equal(bridge.proxyStatus("clip").available, true);
    assert.equal(bridge.hasOriginal("clip"), false);
    await bridge.relink("clip", {
      name: "clip",
      fingerprint: fingerprint("e"),
    });
    assert.equal(bridge.hasOriginal("clip"), true);
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "a text too large to draw fails only the renders that show it, by its name",
  { skip },
  async () => {
    const { editor, bridge } = await session();
    addText(editor, "t", TEXT);
    addText(editor, "wide", { ...TEXT, content: `Wide ${"x".repeat(2_000)}` });
    await bridge.conform("preview");
    assert.equal(bridge.getAsset("t").text.content, "Title");
    assert.deepEqual(await bridge.nativeAssets(editor.document), []);
    ok(
      editor.dispatch({
        type: "track.add",
        track: {
          id: "v1",
          name: "V1",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "wide",
              timeline_range: { start: 0, end: 120000 },
              source_range: { start: 0, end: 120000 },
            },
          ],
        },
      }),
    );
    await assert.rejects(
      bridge.nativeAssets(editor.document),
      (error) =>
        error.code === "text_unrenderable" &&
        error.entityId === "wide" &&
        /^Text "Wide x+" cannot be drawn: text texture dimension is unsupported$/.test(
          error.message,
        ),
    );
    editText(editor, "wide", { maxWidth: 400 });
    await bridge.conform("preview");
    assert.equal(bridge.getAsset("wide").text.maxWidth, 400);
    await bridge.dispose();
    editor.dispose();
  },
);

const keptProxy = (digit) => ({
  record: {
    made_from: fingerprint(digit),
    recipe: RECIPE,
    width: 32,
    height: 18,
  },
  file: { name: `${digit}.proxy`, fingerprint: {} },
});

/** Shows each of `ids` for one second on a track of its own. */
function show(editor, ids) {
  for (const id of ids)
    ok(
      editor.dispatch({
        type: "track.add",
        track: {
          id: `track-${id}`,
          name: id,
          kind: "video",
          clips: [
            {
              id: `clip-${id}`,
              source_id: id,
              timeline_range: { start: 0, end: 120000 },
              source_range: { start: 0, end: 120000 },
            },
          ],
        },
      }),
    );
}

test(
  "titles and proxies draw past the runtime limit, which refuses only imported media",
  { skip },
  async () => {
    const digits = ["a", "b", "c"];
    const { editor, bridge } = await session({
      resourceLimit: 3,
      kept: new Map(digits.map((d) => [d.repeat(64), keptProxy(d)])),
    });
    await bridge.importFiles(
      digits.map((d) => ({ name: d, fingerprint: fingerprint(d) })),
    );
    for (const n of [1, 2, 3, 4])
      addText(editor, `t${n}`, { ...TEXT, content: `Title ${n}` });
    show(editor, [...digits, "t1", "t2", "t3", "t4"]);
    bridge.setPreviewMedia("proxies");
    const report = await bridge.conform("preview_proxy");
    for (const d of digits) {
      assert.equal(bridge.proxyStatus(d).available, true, d);
      assert.equal(
        report.sources.find((s) => s.source_id === d).selection.media,
        "proxy",
      );
    }
    for (const n of [1, 2, 3, 4])
      assert.equal(bridge.getAsset(`t${n}`).text.content, `Title ${n}`);
    assert.equal(bridge.resourceCount, 10);
    await assert.rejects(
      bridge.importFiles([{ name: "d", fingerprint: fingerprint("d") }]),
      (error) => error.code === "resource_budget",
    );
    await bridge.dispose();
    editor.dispose();
  },
);

test(
  "removed media that undo can still reach counts against the runtime limit",
  { skip },
  async () => {
    const { editor, bridge } = await session({ resourceLimit: 1 });
    await bridge.importFiles([{ name: "a", fingerprint: fingerprint("a") }]);
    ok(editor.dispatch({ type: "asset.remove", id: "a" }));
    await settle();
    await assert.rejects(
      bridge.importFiles([{ name: "b", fingerprint: fingerprint("b") }]),
      (error) =>
        error.code === "resource_budget" &&
        /1 imported media/.test(error.message) &&
        /undo/.test(error.message),
    );
    editor.open(createEditor().document);
    await settle();
    await bridge.importFiles([{ name: "b", fingerprint: fingerprint("b") }]);
    assert.ok(bridge.getAsset("b"));
    await bridge.dispose();
    editor.dispose();
  },
);

/** Extensions workers run in this thread, with messages crossing as tasks; each lists its calls. */
function extensionsWorkers() {
  const made = [];
  const factory = () => {
    const worker = {
      posted: [],
      terminated: false,
      terminate() {
        worker.terminated = true;
      },
      postMessage(message) {
        worker.posted.push(message.call);
        setTimeout(() => scope.onmessage({ data: message }));
      },
    };
    const scope = {
      onmessage: null,
      postMessage(answer) {
        if (!worker.terminated)
          setTimeout(() => worker.onmessage?.({ data: answer }));
      },
    };
    browser.installExtensionsWorker?.(scope);
    made.push(worker);
    return worker;
  };
  return { factory, made };
}

for (const where of ["the page's thread", "an extensions worker"])
  test(
    `an SVG's report says whether the fonts its text draws with draw it, opened on ${where}`,
    { skip },
    async () => {
      const glue = await import("alpha2/extensions-wasm");
      glue.initSync({
        module: readFileSync(join(wasmDirectory, "alpha2_extensions_bg.wasm")),
      });
      const workers = extensionsWorkers();
      const { editor, bridge } = await session(
        where === "an extensions worker"
          ? { runtimeAssets: { extensionsWorkerFactory: workers.factory } }
          : {},
      );
      let heard = 0;
      bridge.subscribeAssets(() => (heard += 1));
      const svg = new TextEncoder().encode(
        '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="16"><text x="0" y="12" font-family="DejaVu Sans" font-size="12">Ab</text></svg>',
      );
      const missing = [{ kind: "missing_font", families: "DejaVu Sans" }];
      await bridge.importFiles([
        {
          name: "logo",
          kind: "svg",
          probed: missing,
          fingerprint: fingerprint("e"),
          arrayBuffer: async () => svg.slice().buffer,
        },
      ]);
      const reportSays = async (expected) => {
        for (let wait = 0; wait < 200; wait++) {
          const { diagnostics } = bridge.getAsset("logo").report;
          if (JSON.stringify(diagnostics) === JSON.stringify(expected)) return;
          await new Promise((resolve) => setTimeout(resolve, 5));
        }
        assert.deepEqual(bridge.getAsset("logo").report.diagnostics, expected);
      };
      await reportSays(missing);
      const font = new Uint8Array(
        readFileSync(
          join(
            resolve(import.meta.dirname, "..", "..", "..", ".."),
            "tests/fonts/Alpha2Fixture.ttf",
          ),
        ),
      );
      await bridge.importFiles([
        {
          name: "DejaVuSans.ttf",
          kind: "font",
          bytes: font,
          fingerprint: fingerprint("d"),
        },
      ]);
      const before = heard;
      await reportSays([]);
      assert.ok(heard > before, "listeners hear of the new report");
      const fontId = Object.values(editor.document.assets).find(
        (asset) => asset.kind === "font",
      ).id;
      ok(editor.dispatch({ type: "asset.remove", id: fontId }));
      await reportSays(missing);
      if (where === "an extensions worker") {
        assert.ok(workers.made.length >= 2, `${workers.made.length} workers`);
        for (const worker of workers.made) {
          assert.deepEqual(worker.posted, ["svg-diagnostics"]);
          assert.equal(worker.terminated, true);
        }
      } else assert.equal(workers.made.length, 0);
      await bridge.dispose();
      editor.dispose();
    },
  );

test(
  "an unlinked font is needed by a shown title that names it and by a shown SVG without it",
  { skip },
  async () => {
    const first = await session();
    const font = new Uint8Array(
      readFileSync(
        join(
          resolve(import.meta.dirname, "..", "..", "..", ".."),
          "tests/fonts/Alpha2Fixture.ttf",
        ),
      ),
    );
    const svg = {
      name: "logo",
      kind: "svg",
      probed: [{ kind: "missing_font", families: "Brand Sans, Other" }],
      fingerprint: fingerprint("e"),
    };
    const {
      assetIds: [named, recorded],
    } = await first.bridge.importFiles([
      {
        name: "Brand.ttf",
        kind: "font",
        bytes: font,
        fingerprint: fingerprint("a"),
      },
      {
        name: "Second.ttf",
        kind: "font",
        bytes: font,
        fingerprint: fingerprint("b"),
      },
    ]);
    addText(first.editor, "headline", {
      ...TEXT,
      fontFamily: "Brand, sans-serif",
    });
    const saved = serializeDocument({
      ...first.editor.document,
      assets: {
        ...first.editor.document.assets,
        [named]: {
          ...first.editor.document.assets[named],
          authoring: { families: ["Unasked"] },
        },
        [recorded]: {
          ...first.editor.document.assets[recorded],
          authoring: { families: ["brand sans"] },
        },
      },
    });
    await first.bridge.dispose();

    const { editor, bridge } = await session();
    editor.open(parseDocument(saved));
    const offline = async () =>
      (await bridge.conform("preview")).offline_fonts.map(
        ({ asset_id }) => asset_id,
      );
    assert.deepEqual(await offline(), []);
    const show = (id) =>
      ok(
        editor.dispatch({
          type: "track.add",
          track: {
            id: `on-${id}`,
            name: id,
            kind: "video",
            clips: [
              {
                id: `clip-${id}`,
                source_id: id,
                timeline_range: { start: 0, end: 120000 },
                source_range: { start: 0, end: 120000 },
              },
            ],
          },
        }),
      );
    show("headline");
    assert.deepEqual(await offline(), [named]);
    await bridge.importFiles([svg]);
    assert.deepEqual(await offline(), [named]);
    show("logo");
    assert.deepEqual(await offline(), [named, recorded]);
    await bridge.dispose();
  },
);
