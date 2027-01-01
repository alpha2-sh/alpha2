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

/** Options of a {@link WasmModule}. */
export interface WasmModuleOptions {
  /**
   * Compiles the `.wasm` file a load is given the URL of, instead of the glue, so that
   * {@link WasmModule.module} holds the module this realm runs ({@link compileWasm}).
   */
  readonly compile?: (url: string | URL) => Promise<WebAssembly.Module>;
}

const BUNDLER_HINT =
  "a bundler must serve the .wasm file there, or leave `alpha2` out of its dependency bundling";

function contentType(response: Response): string | undefined {
  return response.headers.get("content-type")?.split(";")[0]?.trim();
}

function refuseWebPage(response: Response, url: string | URL): void {
  if (contentType(response)?.toLowerCase() === "text/html")
    throw new Error(
      `${String(url)} answered a web page (text/html), not a wasm file: ${BUNDLER_HINT}`,
    );
}

/**
 * Fetches and compiles the `.wasm` file at `url`, streaming where the server types it
 * `application/wasm`.
 *
 * @throws When the file cannot be fetched, is a web page or is not a valid module.
 */
export async function compileWasm(
  url: string | URL,
): Promise<WebAssembly.Module> {
  const response = await fetch(url);
  if (!response.ok)
    throw new Error(
      `failed to fetch ${String(url)}: ${response.status} ${response.statusText}`,
    );
  refuseWebPage(response, url);
  return typeof WebAssembly.compileStreaming === "function" &&
    contentType(response) === "application/wasm"
    ? WebAssembly.compileStreaming(response)
    : WebAssembly.compile(await response.arrayBuffer());
}

async function explainCompileError(
  error: unknown,
  input: string | URL | WebAssembly.Module | undefined,
): Promise<never> {
  if (error instanceof WebAssembly.CompileError) {
    if (input === undefined)
      throw new Error(
        `the .wasm file beside alpha2's module did not compile: ${error.message}. If its address answers a web page, ${BUNDLER_HINT}`,
        { cause: error },
      );
    if (!(input instanceof WebAssembly.Module)) {
      const response = await fetch(input).catch(() => null);
      if (response !== null) refuseWebPage(response, input);
    }
  }
  throw error;
}

/**
 * One wasm-bindgen module. `importGlue` imports its glue, so a bundler sees a static specifier.
 */
export class WasmModule<Glue extends WasmBindgenGlue> {
  readonly #importGlue: () => Promise<Glue>;
  readonly #compile: WasmModuleOptions["compile"];
  #loading: Promise<Glue> | null = null;
  #glue: Glue | null = null;
  #module: WebAssembly.Module | null = null;

  constructor(
    importGlue: () => Promise<Glue>,
    { compile }: WasmModuleOptions = {},
  ) {
    this.#importGlue = importGlue;
    this.#compile = compile;
  }

  /**
   * The loaded glue. `wasm` locates the `.wasm` file when a bundler moved it, or is the module
   * compiled already (another realm's {@link module}), for the first load only. Concurrent calls
   * share one load, and the next call retries a failed one.
   *
   * @throws When the module cannot be fetched, compiled or instantiated.
   */
  load(wasm?: string | URL | WebAssembly.Module): Promise<Glue> {
    this.#loading ??= (async () => {
      const compile = this.#compile;
      const [glue, input] = await Promise.all([
        this.#importGlue(),
        compile && (typeof wasm === "string" || wasm instanceof URL)
          ? compile(wasm)
          : Promise.resolve(wasm),
      ]);
      await glue
        .default(input === undefined ? undefined : { module_or_path: input })
        .catch((error: unknown) => explainCompileError(error, input));
      this.#module = input instanceof WebAssembly.Module ? input : null;
      this.#glue = glue;
      return glue;
    })().catch((error: unknown) => {
      this.#loading = null;
      throw error;
    });
    return this.#loading;
  }

  /**
   * The compiled module the loaded instance runs, which another realm can load from: `null`
   * before a load, and after one where the glue fetched the file itself.
   */
  get module(): WebAssembly.Module | null {
    return this.#module;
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
