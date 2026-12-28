import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const repository = resolve(import.meta.dirname, "../../../..");
const wasmDirectory = join(repository, "packages/js/alpha2/wasm");

async function loadBinding() {
  if (!existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"))) return null;
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}
const binding = await loadBinding();
const needsWasm =
  binding === null &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

const PAST_32_BITS_IN_FOUR_BYTES_EACH = 0x4000_0001;

function colorTable(font) {
  for (let record = 12; ; record += 16)
    if (font.toString("latin1", record, record + 4) === "COLR")
      return font.subarray(font.readUInt32BE(record + 8));
}

function firstPaintOfLayers(color) {
  const list = color.readUInt32BE(14);
  for (let record = list + 4; ; record += 6) {
    const paint = list + color.readUInt32BE(record + 2);
    if (color[paint] === 1) return paint;
  }
}

test(
  "a font whose color table counts past 32 bits loads in the browser's engine",
  { skip: needsWasm },
  () => {
    const measurer = new binding.WasmTextMeasurer();
    for (const count of [
      () => {},
      (color) => {
        const first = firstPaintOfLayers(color) + 2;
        color.writeUInt32BE(PAST_32_BITS_IN_FOUR_BYTES_EACH, first);
      },
      (color) => {
        const layers = color.readUInt32BE(18);
        color.writeUInt32BE(PAST_32_BITS_IN_FOUR_BYTES_EACH, layers);
      },
    ]) {
      const font = readFileSync(
        join(repository, "tests/fonts/Alpha2FixtureEmojiColr.ttf"),
      );
      count(colorTable(font));
      measurer.addFont("Emoji", font, 0);
    }
    measurer.free();
  },
);
