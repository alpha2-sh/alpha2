/**
 * Loads a wasm-bindgen module once per realm and replaces its instance after a trap, always
 * asynchronously, since browsers refuse to instantiate a large module synchronously.
 */

/** The parts of wasm-bindgen `web` glue a {@link WasmModule} uses. */
export interface WasmBindgenGlue {
  /** The glue's asynchronous init; it reuses a finished instance. */
  default(input?: {
    module_or_path: string | URL | WebAssembly.Module;
  }): Promise<unknown>;
  /**
   * Replaces the instance from the compiled module, invalidating objects made before. Present
   * when the glue is built to restart (the extension provider module).
   */
  __wbg_reset_state_async?(): Promise<void>;
}

/** Modules compiled in this realm, by the URL of their `.wasm` file. */
const compiled = new Map<string, Promise<WebAssembly.Module>>();

/**
 * The wasm at `url`, fetched and compiled once in this realm: a page can start it before the code
 * that instantiates it has loaded, and hand the module to a worker, which then compiles nothing.
 * `response` is the file's fetch when the caller started it already (before this module loaded);
 * the first call's is used. A failed compile is tried again by the next call.
 *
 * @throws When the file cannot be fetched or compiled.
 */
export function compileWasm(
  url: string | URL,
  response?: Promise<Response>,
): Promise<WebAssembly.Module> {
  const key = String(url);
  let module = compiled.get(key);
  if (!module) {
    module = (async () => {
      const answered = await (response ?? fetch(key));
      if (!answered.ok) throw new Error(`${key} answered ${answered.status}`);
      // Compiled as it arrives, unless the server does not type it as wasm.
      return typeof WebAssembly.compileStreaming === "function" &&
        answered.headers.get("content-type")?.startsWith("application/wasm")
        ? WebAssembly.compileStreaming(answered)
        : WebAssembly.compile(await answered.arrayBuffer());
    })();
    const started = module;
    compiled.set(key, started);
    started.catch(() => {
      if (compiled.get(key) === started) compiled.delete(key);
    });
  }
  return module;
}

/**
 * One wasm-bindgen module. `importGlue` imports its glue, so a bundler sees a static specifier.
 */
export class WasmModule<Glue extends WasmBindgenGlue> {
  readonly #importGlue: () => Promise<Glue>;
  #loading: Promise<Glue> | null = null;
  #glue: Glue | null = null;

  constructor(importGlue: () => Promise<Glue>) {
    this.#importGlue = importGlue;
  }

  /** Whether a load finished: the next `load` resolves to the glue without reading its argument. */
  get loaded(): boolean {
    return this.#glue !== null;
  }

  /**
   * The loaded glue. `wasm` locates the `.wasm` file when a bundler moved it, or is the module
   * compiled already (another realm's, handed over), for the first load only. Concurrent calls
   * share one load, and the next call retries a failed one.
   *
   * @throws When the module cannot be fetched, compiled or instantiated.
   */
  load(wasm?: string | URL | WebAssembly.Module): Promise<Glue> {
    this.#loading ??= (async () => {
      const glue = await this.#importGlue();
      await glue.default(
        wasm === undefined ? undefined : { module_or_path: wasm },
      );
      this.#glue = glue;
      return glue;
    })().catch((error: unknown) => {
      this.#loading = null;
      throw error;
    });
    return this.#loading;
  }

  /**
   * Replaces the instance with a new one from the compiled module. Objects made from the old
   * instance throw when used.
   *
   * @throws When the module is not loaded, its glue cannot restart, or instantiation fails.
   */
  async restart(): Promise<void> {
    const glue = this.#glue;
    if (glue === null) throw new Error("the wasm module is not loaded");
    if (glue.__wbg_reset_state_async === undefined)
      throw new Error("the wasm module is not built to restart");
    await glue.__wbg_reset_state_async();
  }
}
