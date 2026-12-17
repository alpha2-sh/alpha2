import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { registerCaptionFonts } from "../dist/browser/runtime/caption-fonts.js";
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
  {
    skip: skip || "a cancelled font stage keeps its FontFace in document.fonts",
  },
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
