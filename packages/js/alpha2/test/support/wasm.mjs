import nodeTest from "node:test";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import {
  missingCapability,
  suiteOf,
} from "../../../../../scripts/lib/capabilities.mjs";

const directory = join(resolve(import.meta.dirname, "..", ".."), "wasm");
const built = existsSync(join(directory, "alpha2_wasm_bg.wasm"));

export const wasm = built
  ? await import(pathToFileURL(join(directory, "alpha2_wasm.js")).href)
  : null;
wasm?.initSync({
  module: readFileSync(join(directory, "alpha2_wasm_bg.wasm")),
});

export function wasmTestOf(url) {
  const skip =
    !built &&
    missingCapability("wasm", suiteOf(url), "the packaged wasm is not built");
  return skip ? (name, fn) => nodeTest(name, { skip }, fn) : nodeTest;
}
