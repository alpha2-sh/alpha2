import * as binding from "alpha2/wasm";
import { compileWasm, WasmModule } from "alpha2/wasm-module";

const engine = new WasmModule(() => import("alpha2/wasm"));

/**
 * The engine's wasm at `wasmUrl`, fetched and compiled once in this realm (`compileWasm`, which a
 * page can call before this module loads). The preview hands it to its worker
 * (`runtimeAssets.wasmModule`), which instantiates it without compiling it again.
 * @param {string | URL} wasmUrl
 * @returns {Promise<WebAssembly.Module>}
 */
export function compileEngineWasm(wasmUrl) {
  return compileWasm(wasmUrl);
}

/**
 * Instantiates `alpha2/wasm` once per realm and resolves to its exports. Every caller goes through
 * here, since two concurrent wasm-bindgen inits would replace the module's memory under objects
 * made from the first; a failed load is retried by the next call. `wasm` is the `.wasm` file's
 * URL, compiled through `compileEngineWasm` so the module a worker is handed is the one this realm
 * runs, or a module compiled already.
 * @param {string | URL | WebAssembly.Module | undefined} wasm
 */
export async function loadEngineWasm(wasm) {
  await engine.load(
    !engine.loaded && (typeof wasm === "string" || wasm instanceof URL)
      ? await compileEngineWasm(wasm)
      : wasm,
  );
  return binding;
}
