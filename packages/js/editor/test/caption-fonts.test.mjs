import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { registerCaptionFonts } from "../dist/browser/runtime/caption-fonts.js";
import {
  compileEditorDocument,
  createDocument,
  createEditor,
  parseDocument,
  serializeDocument,
} from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const root = resolve(import.meta.dirname, "..", "..", "..", "..");
const skip = wasmSkip(import.meta.url);
const { createMediaAdapter } = skip
  ? {}
  : await import("../dist/browser/index.js");

function registry() {
  const fonts = [];
  return {
    fonts,
    clearFonts: () => fonts.splice(0),
    addFont(name, bytes) {
      const magic = new TextDecoder().decode(bytes.subarray(0, 4));
      if (magic === "wOF2" || magic === "wOFF")
        throw new Error("invalid text font: unknown magic");
      fonts.push(name);
    },
  };
}

const font = (name, magic) => ({
  id: `font-${name}`,
  name,
  bytes: new TextEncoder().encode(magic),
  faceIndex: 0,
});

test("a font the engine refuses is skipped and returned; the rest of the stack stays", () => {
  const target = registry();
  const broken = font("Web", "wOF2");
  const refused = registerCaptionFonts(target, [
    font("Mine", "OTTO"),
    broken,
    font("DejaVu Sans", "\0\x01\0\0"),
  ]);
  assert.deepEqual(target.fonts, ["Mine", "DejaVu Sans"]);
  assert.equal(refused.length, 1);
  assert.equal(refused[0].font, broken);
  assert.match(refused[0].error.message, /unknown magic/);
});

test(
  "importing a WOFF2 named .ttf is refused, saying why; an OpenType font imports",
  { skip },
  async () => {
    const wasm = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const adapter = createMediaAdapter();
    const signal = new AbortController().signal;
    const woff2 = new TextEncoder().encode("wOF2\0\x01\0\0");
    await assert.rejects(
      adapter.stage(new File([woff2], "Web.ttf"), signal),
      (error) =>
        error.code === "unreadable_media" &&
        /Web\.ttf/.test(error.message) &&
        /magic/i.test(error.message),
    );
    const fixture = readFileSync(
      join(root, "tests", "fonts", "Alpha2Fixture.ttf"),
    );
    const staged = await adapter.stage(
      new File([fixture], "Alpha2Fixture.ttf"),
      signal,
    );
    assert.equal(staged.runtime.kind, "font");
    staged.dispose();
  },
);

test(
  "importing a .cube the engine cannot apply is refused naming the file; a 3D LUT imports",
  { skip },
  async () => {
    const wasm = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const adapter = createMediaAdapter();
    const signal = new AbortController().signal;
    const curve = "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n";
    await assert.rejects(
      adapter.stage(new File([curve], "Curve.cube"), signal),
      (error) =>
        error.code === "unreadable_media" &&
        /Cannot read Curve\.cube as a 3D LUT/.test(error.message) &&
        /one-dimensional/.test(error.message),
    );
    const grade = readFileSync(
      join(root, "tests", "corpus", "parity-grade.cube"),
    );
    const staged = await adapter.stage(new File([grade], "Grade.cube"), signal);
    assert.equal(staged.runtime.kind, "lut3d");
    staged.dispose();
  },
);

test(
  "a font import cancelled while it is fingerprinted leaves no face registered",
  { skip },
  async () => {
    const wasm = await import(
      pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
    );
    wasm.initSync({
      module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    });
    const controller = new AbortController();
    const registered = new Set();
    const saved = {
      FontFace: globalThis.FontFace,
      document: globalThis.document,
    };
    globalThis.FontFace = class {
      constructor(family) {
        this.family = family;
      }
      async load() {
        return this;
      }
    };
    globalThis.document = {
      fonts: {
        add(face) {
          registered.add(face);
          controller.abort(new Error("cancelled"));
        },
        delete(face) {
          return registered.delete(face);
        },
      },
    };
    try {
      const adapter = createMediaAdapter({
        hashWorkerFactory: () => ({
          onmessage: null,
          onerror: null,
          postMessage() {},
          terminate() {},
        }),
      });
      const fixture = readFileSync(
        join(root, "tests", "fonts", "Alpha2Fixture.ttf"),
      );
      await assert.rejects(
        adapter.stage(
          new File([fixture], "Alpha2Fixture.ttf"),
          controller.signal,
        ),
        /cancelled/,
      );
      assert.equal(registered.size, 0);
    } finally {
      for (const [key, value] of Object.entries(saved))
        if (value === undefined) delete globalThis[key];
        else globalThis[key] = value;
    }
  },
);

async function withFontStubs(hashWorker, run) {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  const registered = new Set();
  const saved = {
    FontFace: globalThis.FontFace,
    document: globalThis.document,
  };
  globalThis.FontFace = class {
    constructor(family) {
      this.family = family;
    }
    async load() {
      return this;
    }
  };
  globalThis.document = {
    addEventListener() {},
    removeEventListener() {},
    fonts: {
      add: (face) => registered.add(face),
      delete: (face) => registered.delete(face),
    },
  };
  try {
    const adapter = createMediaAdapter({ hashWorkerFactory: hashWorker });
    const fixture = new File(
      [readFileSync(join(root, "tests", "fonts", "Alpha2Fixture.ttf"))],
      "Alpha2Fixture.ttf",
    );
    await run(adapter, fixture, registered);
  } finally {
    for (const [key, value] of Object.entries(saved))
      if (value === undefined) delete globalThis[key];
      else globalThis[key] = value;
  }
}

const answeringWorker = (data) => () => {
  const worker = {
    onmessage: null,
    onerror: null,
    postMessage() {
      queueMicrotask(() => worker.onmessage?.({ data }));
    },
    terminate() {},
  };
  return worker;
};

test(
  "a font import registers one face, and disposing it removes the face",
  { skip },
  async () => {
    await withFontStubs(
      answeringWorker({ type: "hashed", sha256: "ab".repeat(32) }),
      async (adapter, fixture, registered) => {
        const staged = await adapter.stage(
          fixture,
          new AbortController().signal,
        );
        assert.equal(registered.size, 1);
        staged.dispose();
        assert.equal(registered.size, 0);
      },
    );
  },
);

test(
  "a font import whose fingerprint fails leaves no face registered",
  { skip },
  async () => {
    await withFontStubs(
      answeringWorker({ type: "failed", message: "the file went away" }),
      async (adapter, fixture, registered) => {
        await assert.rejects(
          adapter.stage(fixture, new AbortController().signal),
          /the file went away/,
        );
        assert.equal(registered.size, 0);
      },
    );
  },
);

const SECOND = { start: 0, end: 120000 };
const clipOf = (id, composition) => ({
  id,
  source_id: id,
  timeline_range: SECOND,
  source_range: SECOND,
  ...(composition ? { composition: { id: composition } } : {}),
});
const textIn = (family, text = "A") => ({
  type: "text",
  text,
  style: { font_family: family },
});
const inFamily = (font_family) => [{ text: "A", style: { font_family } }];

const lettered = {
  schema_version: 1,
  id: "lettered",
  name: "Lettered",
  settings: {
    width: 64,
    height: 36,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48000,
  },
  sources: [
    {
      id: "title",
      kind: "generated",
      generator: textIn("dejavu SANS", inFamily("Run Serif")),
    },
    {
      id: "card",
      kind: "generated",
      generator: {
        type: "layout",
        root: {
          font_family: "Card Sans",
          children: [{ text: { mode: "constant", value: "A" } }],
        },
      },
    },
    { id: "hidden", kind: "generated", generator: textIn("Hidden Sans") },
  ],
  compositions: [
    {
      id: "spare",
      output: "text",
      nodes: [
        { id: "text", op: { type: "generator", generator: textIn("Spare") } },
      ],
    },
  ],
  timeline: {
    tracks: [
      { id: "a", name: "A", kind: "video", clips: [clipOf("title")] },
      { id: "b", name: "B", kind: "video", clips: [clipOf("card")] },
      { id: "c", name: "C", kind: "video", clips: [clipOf("hidden")] },
      {
        id: "d",
        name: "D",
        kind: "caption",
        captions: {
          style: { font_family: "DejaVu Sans" },
          styles: { loud: { font_family: "Loud Sans" } },
          cues: [{ timeline_range: SECOND, text: "A", style: "loud" }],
        },
      },
    ],
  },
};

const engineWasm = async () => {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
};

test(
  "the families no font has are those the drawn texts name, before and after drawing",
  { skip },
  async () => {
    const wasm = await engineWasm();
    const document = createDocument(lettered);
    const { project } = compileEditorDocument({
      ...document,
      metadata: {
        ...document.metadata,
        tracks: { c: { enabled: false } },
      },
    });
    const json = JSON.stringify(project);
    const bytes = readFileSync(
      join(root, "tests", "fonts", "Alpha2Fixture.ttf"),
    );
    const expected = ["Card Sans", "Loud Sans", "Run Serif"];

    const measurer = new wasm.WasmTextMeasurer();
    measurer.addFont("Fixture", bytes, 0);
    assert.deepEqual(measurer.unmatchedFontFamilies(json), expected);
    assert.throws(() => measurer.unmatchedFontFamilies("{}"));
    measurer.free();

    const engine = wasm.WebEffectRegistry.createCpu(undefined);
    engine.addFont("Fixture", bytes, 0);
    engine.loadProject(json);
    assert.deepEqual(engine.unmatchedFontFamilies, []);
    engine.readRgbaAt(60000n, 64, 36);
    assert.deepEqual(engine.unmatchedFontFamilies, expected);
    engine.clearFonts();
    assert.deepEqual(engine.unmatchedFontFamilies, []);
    engine.free();

    assert.ok(wasm.fontFamilyNames(bytes, 0).includes("DejaVu Sans"));
    assert.deepEqual(wasm.fontFamilyNames(new Uint8Array(4), 0), []);
    assert.equal(wasm.projectDrawsText(json), true);
  },
);

const fixtureFont = (name) =>
  readFileSync(join(root, "tests", "fonts", `${name}.ttf`));
const shownIn = (sources) => ({
  ...lettered,
  id: "shown",
  sources,
  compositions: [],
  timeline: {
    tracks: sources.map(({ id }) => ({
      id: `on-${id}`,
      name: id,
      kind: "video",
      clips: [clipOf(id)],
    })),
  },
});
const title = (family) => ({
  id: "title",
  kind: "generated",
  generator: textIn(family),
});

async function fontSession(
  adapter,
  document,
  appFonts = [
    {
      id: "fallback",
      name: "Fallback",
      bytes: new Uint8Array(fixtureFont("Alpha2FixtureHangul")),
    },
  ],
) {
  const { createBrowserBridge } = await import("../dist/browser/index.js");
  const editor = createEditor({ document });
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    assetDecisions: await engineWasm(),
    mediaAdapter: adapter,
    runtimeAssets: { fonts: appFonts },
  });
  return {
    editor,
    bridge,
    async dispose() {
      await bridge.dispose();
      editor.dispose();
    },
  };
}

const thrownBy = async (run) => {
  try {
    await run();
  } catch (error) {
    return { code: error.code, entityId: error.entityId };
  }
  return null;
};

const frameExtraction = (bridge) => {
  const descriptor = {
    id: "alpha2.test.frames",
    version: 1,
    input: { media: "video", from: ["timeline"], format: "rgba8" },
    params_schema: { type: "object" },
    outputs: [{ name: "frames", kind: "scalars", channels: ["frame"] }],
  };
  return bridge.extract(
    {
      extractor: descriptor.id,
      version: 1,
      input: { from: "timeline", range: { start: 0, end: 12000 } },
      outputs: { frames: "frames" },
    },
    { extractor: { describe: () => descriptor, video() {} } },
  );
};

const hashed = answeringWorker({ type: "hashed", sha256: "ab".repeat(32) });

async function reopened(project) {
  let saved;
  let id;
  await withFontStubs(hashed, async (adapter, fixture) => {
    const first = await fontSession(adapter, createDocument(project));
    [id] = (await first.bridge.importFiles([fixture])).assetIds;
    saved = serializeDocument(first.editor.document);
    await first.dispose();
  });
  return { document: parseDocument(saved), id };
}

test(
  "an unlinked font a shown text needs is listed and refuses what reads finished pictures",
  { skip },
  async () => {
    const { document, id } = await reopened(shownIn([title("dejavu SANS")]));
    assert.ok(document.assets[id].authoring.families.includes("DejaVu Sans"));
    await withFontStubs(hashed, async (adapter, fixture) => {
      const { bridge, editor, dispose } = await fontSession(adapter, document);
      const missing = { code: "missing_asset", entityId: id };
      const report = await bridge.conform("export_original");
      assert.equal(report.ready, false);
      assert.deepEqual(report.offline_fonts, [
        {
          asset_id: id,
          name: document.assets[id].name,
          families: document.assets[id].authoring.families,
        },
      ]);
      assert.deepEqual(report.unmatched_font_families, ["dejavu SANS"]);
      const shown = await bridge.conform("preview");
      assert.equal(shown.ready, true);
      assert.equal(shown.offline_fonts.length, 1);
      assert.deepEqual(await thrownBy(() => bridge.nativeAssets()), missing);
      assert.deepEqual(
        await thrownBy(
          () => bridge.startExport({ output: { kind: "memory" } }).result,
        ),
        missing,
      );
      assert.deepEqual(await thrownBy(() => frameExtraction(bridge)), missing);

      await bridge.relink(id, fixture);
      const linked = await bridge.conform("export_original");
      assert.equal(linked.ready, true);
      assert.deepEqual(linked.offline_fonts, []);
      assert.deepEqual(linked.unmatched_font_families, []);
      assert.deepEqual(
        (await bridge.nativeAssets()).map(({ kind }) => kind),
        ["caption-fonts", "caption-fonts"],
      );

      editor.undo();
      assert.equal((await bridge.conform("export_original")).ready, false);
      const removed = editor.dispatch({ type: "asset.remove", id });
      assert.ok(removed.ok, removed.error?.message);
      const without = await bridge.conform("export_original");
      assert.equal(without.ready, true);
      assert.deepEqual(without.unmatched_font_families, ["dejavu SANS"]);
      assert.equal((await bridge.nativeAssets()).length, 1);
      await dispose();
    });
  },
);

test("which unlinked fonts a project needs", { skip }, async () => {
  const unnamed = (document, id) => ({
    ...document,
    assets: {
      ...document.assets,
      [id]: { ...document.assets[id], authoring: {} },
    },
  });
  const color = {
    id: "title",
    kind: "generated",
    generator: {
      type: "fill",
      paint: {
        type: "solid",
        color: { red: 1, green: 0, blue: 0, alpha: 1 },
      },
    },
  };
  const cases = [
    { name: "its family", source: title("DejaVu Sans"), needed: true },
    { name: "another family", source: title("Other Sans"), needed: false },
    { name: "no text", source: color, needed: false },
    {
      name: "a text without a family",
      source: {
        ...title("x"),
        generator: { type: "text", text: "A", style: {} },
      },
      needed: false,
    },
    {
      name: "text and no other font",
      source: title("Other Sans"),
      appFonts: [],
      needed: true,
    },
    {
      name: "no recorded names and a family no font has",
      source: title("Other Sans"),
      change: unnamed,
      needed: true,
    },
    {
      name: "no recorded names and no missing family",
      source: title("Alpha2 Fixture Hangul"),
      change: unnamed,
      needed: false,
    },
  ];
  for (const { name, source, appFonts, change, needed } of cases) {
    const { document, id } = await reopened(shownIn([source]));
    await withFontStubs(hashed, async (adapter) => {
      const { bridge, dispose } = await fontSession(
        adapter,
        change ? change(document, id) : document,
        appFonts,
      );
      const report = await bridge.conform("export_original");
      assert.equal(report.ready, !needed, name);
      assert.deepEqual(
        report.offline_fonts.map(({ asset_id }) => asset_id),
        needed ? [id] : [],
        name,
      );
      await dispose();
    });
  }
});
