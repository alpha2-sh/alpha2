import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const root = resolve(import.meta.dirname, "../../../..");
const wasmDirectory = join(root, "packages/js/alpha2/wasm");
const corpus = join(root, "tests/corpus/extensions");
const packaged = existsSync(join(wasmDirectory, "alpha2_extensions_bg.wasm"));
// Skipped before `npm run build`; ALPHA2_REQUIRE=wasm makes that a failure.
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the extension wasm package is not built",
  );

const { ExtensionSourceError } = await import("alpha2/extensions");

// Node cannot fetch the modules' file URLs, so their glue is initialized from the files.
async function extensions() {
  const { loadExtensions } = await import("alpha2/extensions");
  for (const [glue, file] of [
    ["alpha2/extensions-wasm", "alpha2_extensions_bg.wasm"],
    ["alpha2/extensions-pdf-wasm", "alpha2_extensions_pdf_bg.wasm"],
  ])
    (await import(glue)).initSync({
      module: readFileSync(join(wasmDirectory, file)),
    });
  return loadExtensions();
}

function pixel(frame, x, y) {
  const at = (y * frame.width + x) * 4;
  return [...frame.pixels.slice(at, at + 4)];
}

test(
  "a LaTeX formula opens without bytes and draws in its color",
  { skip },
  async () => {
    const module = await extensions();
    const source = module.open({
      format: "latex",
      latex: String.raw`\blacksquare`,
      font_size: 64,
      color: { red: 0, green: 1, blue: 0, alpha: 0.5 },
    });
    try {
      assert.equal(source.report.format, "latex");
      const frame = source.render(0n, { width: 0, height: 0 });
      const centre = pixel(frame, frame.width >> 1, frame.height >> 1);
      assert.deepEqual(centre, [0, 128, 0, 128]);
    } finally {
      source.release();
    }
    assert.throws(
      () =>
        module.open({
          format: "latex",
          latex: String.raw`\frac{1}`,
          font_size: 64,
        }),
      (error) =>
        error instanceof ExtensionSourceError &&
        error.kind === "malformed" &&
        /^malformed: .*missing argument/.test(error.message),
    );
  },
);

test(
  "a PDF is probed as its pages and opens the page it names",
  { skip },
  async () => {
    const module = await extensions();
    const bytes = new Uint8Array(readFileSync(join(corpus, "pages.pdf")));
    assert.equal(module.providers.includes("pdf"), false);
    assert.throws(
      () => module.open({ format: "pdf", page: 1 }, bytes),
      /not loaded: await prepare/,
    );
    assert.equal(await module.probe(new TextEncoder().encode("plain")), null);
    assert.equal(module.providers.includes("pdf"), false);
    const found = await module.probe(bytes);
    assert.equal(found.provider, "pdf");
    assert.deepEqual(
      [
        found.report.format,
        found.report.width,
        found.report.height,
        found.report.items,
      ],
      ["pdf", 793, 1123, ["1", "2"]],
    );
    const first = module.open({ format: "pdf", page: 1 }, bytes);
    try {
      const frame = first.render(0n, { width: 0, height: 0 });
      assert.deepEqual(pixel(frame, 100, 100), [255, 0, 0, 255]);
      assert.deepEqual(pixel(frame, 700, 100), [255, 255, 255, 255]);
    } finally {
      first.release();
    }
    const second = module.open({ format: "pdf", page: 2 }, bytes);
    try {
      assert.deepEqual(
        [second.report.width, second.report.height, second.report.item],
        [1056, 816, "2"],
      );
    } finally {
      second.release();
    }
    assert.throws(
      () =>
        module.open(
          { format: "pdf", page: 1 },
          new Uint8Array(readFileSync(join(corpus, "user-password.pdf"))),
        ),
      (error) =>
        error instanceof ExtensionSourceError &&
        error.kind === "unsupported" &&
        /^unsupported: .*password/.test(error.message),
    );
  },
);

test(
  "every refused call throws an ExtensionSourceError with its kind",
  { skip },
  async () => {
    const module = await extensions();
    const utf8 = (text) => new TextEncoder().encode(text);
    const svg = (body, size = 8) =>
      utf8(
        `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="8">${body}</svg>`,
      );
    const sequence = {
      format: "image_sequence",
      frames: ["f1"],
      frame_rate: { num: 24, den: 1 },
      missing: "reject",
    };
    const fit = { width: 0, height: 0 };
    const broken = svg("<g>");
    await assert.rejects(module.probe(broken), (error) => {
      assert.ok(error instanceof ExtensionSourceError);
      assert.ok(error instanceof Error);
      assert.equal(error.name, "ExtensionSourceError");
      assert.equal(error.kind, "malformed");
      assert.match(error.message, /^malformed: /);
      return true;
    });
    for (const [kind, call] of [
      ["malformed", () => module.open({ format: "svg" }, broken)],
      ["budget", () => module.open({ format: "svg" }, svg("", 20_000))],
      ["missing_resource", () => module.open(sequence)],
      ["invalid_call", () => module.open({ format: "svgz" }, svg(""))],
      ["invalid_call", () => module.openNeeds({ format: "svgz" })],
    ])
      assert.throws(call, { name: "ExtensionSourceError", kind });
    const source = module.open({ format: "svg" }, svg("<rect/>"));
    assert.equal(source.render(0n, fit).width, 8);
    source.release();
  },
);
