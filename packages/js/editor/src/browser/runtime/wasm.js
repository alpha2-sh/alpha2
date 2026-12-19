import * as binding from "alpha2/wasm";
import { compileWasm, WasmModule } from "alpha2/wasm-module";

const engine = new WasmModule(() => import("alpha2/wasm"), {
  compile: compileWasm,
});

/**
 * Instantiates `alpha2/wasm` once per realm and resolves to its exports. Every caller goes through
 * here, since two concurrent wasm-bindgen inits would replace the module's memory under objects
 * made from the first; a failed load is retried by the next call. `wasm` is the `.wasm` file's URL
 * or a module another realm compiled (`engineWasmModule`).
 * @param {string | URL | WebAssembly.Module | undefined} wasm
 */
export function loadEngineWasm(wasm) {
  return engine.load(wasm).then(() => binding);
}

/**
 * The compiled engine module this realm runs, for a worker to load without compiling it again;
 * `null` before a load, and when it was loaded without a URL.
 * @returns {WebAssembly.Module | null}
 */
export function engineWasmModule() {
  return engine.module;
}
