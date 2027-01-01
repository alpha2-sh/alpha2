import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { OffscreenTextRasterizer } from "../dist/text.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const packaged = existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"));
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );
const wasm = skip
  ? null
  : await import(pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href);
wasm?.initSync({
  module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
});

const drawn = [];
// Straight RGBA, as a canvas reads back.
let straightPixel;
// UTF-16 units passed to measureText.
let measured = 0;
// In em; per-character overrides.
const ink = { ascent: 0.8, descent: 0.2, left: {}, right: {} };
class FakeContext {
  font = "";
  textAlign = "start";
  textBaseline = "alphabetic";
  fillStyle = "";
  constructor(canvas) {
    this.canvas = canvas;
  }
  measureText(text) {
    measured += text.length;
    const size = Number.parseFloat(this.font) || 10;
    const characters = Array.from(text.replaceAll("\u00ad", ""));
    const width = characters.length * size;
    const origin =
      this.textAlign === "center"
        ? width / 2
        : this.textAlign === "end" || this.textAlign === "right"
          ? width
          : 0;
    const first = characters[0];
    const last = characters.at(-1);
    return {
      width,
      actualBoundingBoxLeft: origin + (ink.left[first] ?? 0) * size,
      actualBoundingBoxRight: width - origin + (ink.right[last] ?? 0) * size,
      actualBoundingBoxAscent: ink.ascent * size,
      actualBoundingBoxDescent: ink.descent * size,
    };
  }
  fillText(text, x, y) {
    drawn.push({ text, x, y, font: this.font, align: this.textAlign });
  }
  getImageData(_x, _y, width, height) {
    const data = new Uint8ClampedArray(width * height * 4);
    if (straightPixel !== undefined)
      for (let at = 0; at < data.length; at += 4) data.set(straightPixel, at);
    return { data };
  }
}
globalThis.OffscreenCanvas ??= class {
  constructor(width, height) {
    this.width = width;
    this.height = height;
  }
  getContext() {
    return new FakeContext(this);
  }
};

let version = 0n;
function raster(overrides) {
  drawn.length = 0;
  return new OffscreenTextRasterizer(wasm).rasterize({
    text: "Title",
    contentVersion: ++version,
    fontFamilies: ["sans-serif"],
    fontSize: 10,
    maxWidth: 200,
    ...overrides,
  });
}
function rasterize(overrides) {
  raster(overrides);
  return drawn[0];
}

test(
  "generic families reach the canvas as keywords, named ones quoted",
  { skip },
  () => {
    assert.equal(rasterize().font, "10px sans-serif");
    assert.equal(
      rasterize({
        fontFamilies: ["Noto Sans", 'Odd "Name" \\ X', "system-ui", "Serif"],
      }).font,
      '10px "Noto Sans", "Odd \\"Name\\" \\\\ X", system-ui, serif',
    );
  },
);

test("every alignment draws inside the layout box", { skip }, () => {
  for (const [align, x] of [
    [undefined, 0],
    ["start", 0],
    ["left", 0],
    ["center", 100],
    ["end", 200],
    ["right", 200],
  ]) {
    const line = rasterize({ align });
    assert.equal(line.x, x, `${align} anchors at ${line.x}`);
    assert.equal(line.align, align ?? "start");
  }
  assert.throws(() => rasterize({ align: "justify" }), RangeError);
});

test(
  "ink past the line box widens the texture evenly instead of being cut",
  { skip },
  () => {
    Object.assign(ink, { descent: 0.3 });
    try {
      const tight = raster({ text: "gypsy\ngypsy", lineHeight: 0.9 });
      assert.equal(tight.layoutHeight, 19);
      assert.equal(tight.layoutY, 1);
      assert.equal(tight.texture.height, 19 + 2 * 1);
      assert.equal(tight.firstBaseline, 8);
      for (const line of drawn)
        assert.ok(
          line.y + 3 <= tight.texture.height,
          `${line.y} cuts its descender`,
        );
      assert.equal(
        drawn[0].y,
        1 + 8,
        "the first baseline sits below the margin",
      );
    } finally {
      ink.descent = 0.2;
    }
    ink.left.j = 0.4;
    ink.right.f = 0.3;
    try {
      const hooked = raster({ text: "jeff", maxWidth: 0 });
      assert.equal(hooked.layoutWidth, 40);
      assert.equal(hooked.layoutX, 4);
      assert.equal(hooked.texture.width, 40 + 2 * 4);
      assert.equal(drawn[0].x, 4);
    } finally {
      ink.left = {};
      ink.right = {};
    }
    const plain = raster({ text: "Title", maxWidth: 0, lineHeight: 1.2 });
    assert.deepEqual(
      [plain.layoutX, plain.layoutY, plain.texture.width, plain.texture.height],
      [0, 0, 50, 12],
    );
  },
);

test(
  "a run with no spaces wider than the wrap width breaks between characters",
  { skip },
  () => {
    const japanese = raster({
      text: "これは長い日本語のタイトルです",
      fontSize: 10,
      maxWidth: 40,
    });
    assert.equal(japanese.lineCount, 4);
    assert.deepEqual(
      drawn.map((line) => line.text),
      ["これは長", "い日本語", "のタイト", "ルです"],
    );
    assert.equal(japanese.texture.width, 40);
    raster({ text: "ab abcdefghij  ", maxWidth: 40 });
    assert.deepEqual(
      drawn.map((line) => line.text),
      ["ab", "abcd", "efgh", "ij"],
    );
    raster({ text: "e\u0301e\u0301e\u0301e\u0301e\u0301", maxWidth: 40 });
    assert.ok(drawn.every((line) => !line.text.startsWith("\u0301")));
  },
);

test(
  "replace takes each emoji grapheme whole and leaves other symbols",
  { skip },
  () => {
    // Matches the portable host.
    assert.equal(
      rasterize({
        text: "✓ \u{1f1f0}\u{1f1f7} \u{1f44d}\u{1f3fd} \u{1f468}‍\u{1f469}‍\u{1f467} ⭐",
        emojiPolicy: "replace",
        maxWidth: 0,
      }).text,
      "✓ � � � �",
    );
  },
);

test(
  "a request past the portable host's limits is refused before anything is measured",
  { skip },
  () => {
    for (const [label, overrides] of [
      ["text over 64 KiB", { text: "a".repeat(64 * 1024 + 1), maxWidth: 0 }],
      ["text over 64 KiB as UTF-8", { text: "\u00e9".repeat(32 * 1024 + 1) }],
      ["line height over 10", { lineHeight: 10.5 }],
      ["font size over 16384", { fontSize: 16_385 }],
      ["wrap width over 16384", { maxWidth: 16_385 }],
      ["no font family", { fontFamilies: [] }],
      ["a zero content version", { contentVersion: 0n }],
    ]) {
      measured = 0;
      assert.throws(() => raster(overrides), RangeError, label);
      assert.equal(measured, 0, label);
    }
    raster({ text: "a".repeat(64 * 1024), fontSize: 0.25, maxWidth: 0 });
    raster({ lineHeight: 10 });
  },
);

test(
  "wrapping measures each word once, however long the line",
  { skip },
  () => {
    // Re-measuring the whole line per word would shape it quadratically.
    for (const text of ["ab ".repeat(4_000), "\u65e5".repeat(6_000)]) {
      measured = 0;
      const result = raster({ text, fontSize: 1, maxWidth: 5_000 });
      assert.ok(result.lineCount >= 2, "it wrapped");
      assert.ok(
        measured <= 4 * text.length,
        `${measured} units measured for ${text.length}`,
      );
    }
    raster({ text: "ab abcdefghij  ", maxWidth: 40 });
    assert.deepEqual(
      drawn.map((line) => line.text),
      ["ab", "abcd", "efgh", "ij"],
    );
  },
);

test(
  "lines break where the portable host breaks, not only at spaces",
  { skip },
  () => {
    const lines = (text, maxWidth) => {
      raster({ text, maxWidth });
      return drawn.map((line) => line.text);
    };
    assert.deepEqual(lines("a 10\u00a0km", 60), ["a", "10\u00a0km"]);
    assert.deepEqual(lines("Hello \u4e16\u754c\u4e16\u754c", 80), [
      "Hello \u4e16\u754c",
      "\u4e16\u754c",
    ]);
    assert.deepEqual(lines("aaaa well-known", 100), ["aaaa well-", "known"]);
    assert.deepEqual(lines("ab\u2028cd", 200), ["ab", "cd"]);
    assert.deepEqual(lines("ab\r\ncd\u2029ef", 200), ["ab", "cd", "ef"]);
  },
);

test(
  "a line that ends at a soft hyphen ends with a hyphen that fits",
  { skip },
  () => {
    const lines = (text, maxWidth) => {
      raster({ text, maxWidth });
      return drawn.map((line) => line.text.replaceAll("\u00ad", ""));
    };
    const word = "ab\u00adcde\u00adf gh";
    assert.deepEqual(lines(word, 30), ["ab-", "cde", "f", "gh"]);
    assert.deepEqual(lines(word, 40), ["ab-", "cdef", "gh"]);
    assert.deepEqual(lines(word, 50), ["ab-", "cdef", "gh"]);
    assert.deepEqual(lines("ab\u00adcde\u00adfg", 60), ["abcde-", "fg"]);
    assert.deepEqual(lines(word, 200), ["abcdef gh"]);
    assert.deepEqual(lines("ab\u00ad", 20), ["ab"]);
    assert.deepEqual(lines("ab\u00adcd", 20), ["ab", "cd"]);
  },
);

test(
  "exactly the spaces that hang in the portable host hang here",
  { skip },
  () => {
    const hanging = new Set([
      0x20, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2008,
      0x2009, 0x200a, 0x205f, 0x3000,
    ]);
    const normalized = new Set([0x9, 0xa, 0xb, 0xc, 0xd, 0x85, 0x2028, 0x2029]);
    for (let code = 0; code <= 0xffff; code += 1) {
      const character = String.fromCharCode(code);
      if (!/^\s$/u.test(character) && !hanging.has(code)) continue;
      if (normalized.has(code)) continue;
      raster({ text: `ab${character}`, maxWidth: 20 });
      assert.deepEqual(
        drawn.map((line) => line.text),
        hanging.has(code) ? ["ab"] : ["ab", character],
        code.toString(16),
      );
    }
  },
);

test(
  "replace follows the emoji corpus both text hosts read",
  { skip },
  async () => {
    const { readFile } = await import("node:fs/promises");
    const corpus = JSON.parse(
      await readFile(
        new URL(
          "../../../../tests/cases/emoji-replace-corpus.json",
          import.meta.url,
        ),
        "utf8",
      ),
    );
    for (const { name, text, replaced } of corpus.cases) {
      assert.equal(
        rasterize({ text, emojiPolicy: "replace", maxWidth: 0 }).text,
        replaced,
        name,
      );
    }
  },
);

test(
  "monochrome asks for text presentation without splitting a sequence",
  { skip },
  () => {
    const monochrome = (text) =>
      rasterize({ text, emojiPolicy: "monochrome", maxWidth: 0 }).text;
    assert.equal(monochrome("⭐ ☀ ❤️"), "⭐︎ ☀︎ ❤︎");
    assert.equal(monochrome("⌚︎"), "⌚︎");
    for (const sequence of [
      "\u{1f44d}\u{1f3fd}",
      "\u{1f468}‍\u{1f469}‍\u{1f467}",
      "\u{1f1f0}\u{1f1f7}",
      "1️⃣",
    ])
      assert.equal(monochrome(sequence), sequence);
    assert.equal(monochrome("Title"), "Title");
    assert.equal(rasterize({ text: "⭐", maxWidth: 0 }).text, "⭐");
  },
);

test("pixels are premultiplied, each channel rounded", { skip }, () => {
  for (const [straight, premultiplied] of [
    [
      [200, 100, 50, 128],
      [100, 50, 25, 128],
    ],
    [
      [255, 255, 255, 0],
      [0, 0, 0, 0],
    ],
    [
      [255, 1, 3, 255],
      [255, 1, 3, 255],
    ],
    [
      [128, 255, 1, 1],
      [1, 1, 0, 1],
    ],
  ]) {
    straightPixel = straight;
    try {
      const result = raster();
      assert.equal(result.texture.premultiplication, "premultiplied");
      assert.deepEqual(Array.from(result.rgba8.subarray(0, 4)), premultiplied);
      assert.deepEqual(Array.from(result.rgba8.subarray(-4)), premultiplied);
    } finally {
      straightPixel = undefined;
    }
  }
});

test(
  "a content version is drawn once, until it is invalidated or the cache cleared",
  { skip },
  () => {
    const rasterizer = new OffscreenTextRasterizer(wasm);
    const request = {
      text: "Title",
      contentVersion: 7n,
      fontFamilies: ["sans-serif"],
      fontSize: 10,
    };
    drawn.length = 0;
    const first = rasterizer.rasterize(request);
    assert.equal(rasterizer.rasterize({ ...request, text: "Other" }), first);
    assert.equal(drawn.length, 1);
    assert.equal(rasterizer.cacheSize, 1);
    rasterizer.invalidate(7n);
    assert.equal(rasterizer.cacheSize, 0);
    assert.notEqual(rasterizer.rasterize(request), first);
    assert.equal(drawn.length, 2);
    rasterizer.rasterize({ ...request, contentVersion: 8n });
    assert.equal(rasterizer.cacheSize, 2);
    rasterizer.clear();
    assert.equal(rasterizer.cacheSize, 0);
  },
);

test(
  "loaded fonts join the global font set until the rasterizer closes",
  { skip },
  async () => {
    const set = new Set();
    const faces = [];
    globalThis.fonts = set;
    globalThis.FontFace = class {
      constructor(family, source, descriptors) {
        Object.assign(this, { family, source, descriptors });
        faces.push(this);
      }
      async load() {
        return this;
      }
    };
    try {
      const rasterizer = new OffscreenTextRasterizer(wasm);
      const face = await rasterizer.loadFont("Fixture", new ArrayBuffer(4), {
        weight: "700",
      });
      assert.equal(face, faces[0]);
      assert.deepEqual(
        [face.family, face.descriptors],
        ["Fixture", { weight: "700" }],
      );
      assert.ok(set.has(face));
      raster();
      rasterizer.rasterize({
        text: "Title",
        contentVersion: 1n,
        fontFamilies: ["Fixture"],
        fontSize: 10,
      });
      assert.equal(rasterizer.cacheSize, 1);
      rasterizer.close();
      assert.equal(set.size, 0, "the face left the global set");
      assert.equal(rasterizer.cacheSize, 0);
    } finally {
      delete globalThis.fonts;
      delete globalThis.FontFace;
    }
  },
);
