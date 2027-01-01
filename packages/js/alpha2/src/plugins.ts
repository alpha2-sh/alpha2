// Runs a plugin's wasm artifact in the browser, checked against its pinned hashes, through the
// `alpha2-plugin/1` ABI as an extractor for `runExtractor`. Native artifacts never run here.

import type {
  ExtractAudio,
  ExtractContext,
  ExtractEmitter,
  ExtractFrame,
  Extractor,
  ExtractorDescriptor,
  PluginDescriptor,
  ProcessEmitter,
  Processor,
  ProcessorDescriptor,
} from "./extractor.js";
import { sortedJson } from "./extractor.js";
import {
  resolveSupplied,
  SuppliedReader,
  type SuppliedSet,
  type SuppliedSource,
} from "./plugin-supplied.js";
import {
  MAX_MANIFEST_BYTES,
  PLUGIN_ABI,
  PluginError,
  type PinnedPluginResource,
  type PluginAbout,
  type PluginBinding,
  type PluginKind,
  type PluginManifest,
  parsePluginManifest,
  preparePluginModule,
  readPluginDescriptor,
  resolveLazyResources,
} from "./plugin-manifest.js";
import {
  EmitCollector,
  type CallEmits,
  type OutputCap,
  type PluginRecord,
} from "./plugin-emits.js";
import { streamReader } from "./stream-reader.js";

export {
  MAX_ABOUT_AUTHOR_CHARS,
  MAX_ABOUT_HOMEPAGE_CHARS,
  MAX_ABOUT_LICENSE_CHARS,
  MAX_ABOUT_NAME_CHARS,
  MAX_ABOUT_SUMMARY_CHARS,
  MAX_EXTRACTOR_OUTPUTS,
  MAX_MANIFEST_BYTES,
  MAX_OUTPUT_DESCRIPTION_CHARS,
  MAX_OUTPUT_LABEL_CHARS,
  MAX_PLUGIN_ARTIFACT_BYTES,
  MAX_PLUGIN_ARTIFACTS,
  MAX_PLUGIN_RESOURCE_BYTES,
  MAX_PLUGIN_RESOURCES,
  MAX_PLUGIN_RESOURCES_TOTAL_BYTES,
  MAX_PLUGIN_SLOTS,
  MAX_RESOURCE_WHEN_KEYS,
  MAX_RESOURCE_WHEN_VALUES,
  MAX_SLOT_ACCEPT,
  MAX_SLOT_ACCEPT_BYTES,
  MAX_SLOT_NAME_BYTES,
  PLUGIN_ABI,
  PluginError,
  parsePluginManifest,
  resolveLazyResources,
} from "./plugin-manifest.js";
export {
  DEFAULT_MAX_AUDIO_CHANNELS,
  DEFAULT_MAX_AUDIO_FRAMES,
  DEFAULT_MAX_MASK_PIXELS,
  type DecodeRecordLimits,
  decodeRecords,
  MASK_FORMAT_LUMA8,
  type PluginRecord,
} from "./plugin-emits.js";
export { MAX_SLOT_DEPTH, type SuppliedSource } from "./plugin-supplied.js";
export type {
  AudioOutputSpec,
  BackendRecommendation,
  DataOutputSpec,
  OutputSpec,
  PluginDescriptor,
  PluginRunInput,
  ProcessEmitter,
  Processor,
  ProcessorDescriptor,
  ProcessProgress,
  ProcessRun,
  VideoMatteOutputSpec,
} from "./extractor.js";
export type {
  ParamScalar,
  PinnedPluginResource,
  PluginAbout,
  PluginArtifact,
  PluginBinding,
  PluginKind,
  PluginManifest,
  PluginResource,
  SuppliedPluginResource,
} from "./plugin-manifest.js";

/** What a place that runs plugins can run, so an interface offers only the plugins it can. */
export interface PluginCapabilities {
  /** The kinds of plugin that run. */
  readonly kinds: readonly PluginKind[];
  /** The clocks each media is read on. */
  readonly inputs: {
    readonly video: readonly ("source" | "timeline")[];
    readonly audio: readonly ("source" | "timeline")[];
  };
  /**
   * The artifacts that run: `wasm`, and `native` where native code is allowed, for the runner's
   * own target, which a manifest alone does not show.
   */
  readonly artifacts: readonly ("wasm" | "native")[];
  /** Whether a run may fill resource slots. */
  readonly slots: boolean;
}

/** Why a plugin cannot run somewhere, by {@link pluginProblem}. */
export interface PluginProblem {
  /**
   * `kind`: a kind of plugin that does not run there; `artifact`: no artifact of a kind that runs
   * there; `slots`: a required slot, where none is filled; `input`: none of the clocks it reads its media on.
   */
  readonly reason: "kind" | "artifact" | "slots" | "input";
  readonly message: string;
}

/** Why `manifest`'s plugin cannot run where `capabilities` say, or `undefined` when it can. */
export function pluginProblem(
  manifest: PluginManifest,
  capabilities: PluginCapabilities,
): PluginProblem | undefined {
  if (!capabilities.kinds.includes(manifest.kind))
    return {
      reason: "kind",
      message: `${manifest.id} is of kind ${manifest.kind}, which does not run here (${capabilities.kinds.join(", ") || "none"})`,
    };
  const runs = manifest.artifacts.some((artifact) =>
    capabilities.artifacts.includes(
      artifact.type === "wasm" ? "wasm" : "native",
    ),
  );
  if (!runs)
    return {
      reason: "artifact",
      message: `${manifest.id} has no artifact of a kind that runs here (${capabilities.artifacts.join(", ") || "none"})`,
    };
  const required = (manifest.resources ?? []).find(
    (resource) =>
      resource.supplied !== undefined && resource.supplied.required !== false,
  );
  if (required !== undefined && !capabilities.slots)
    return {
      reason: "slots",
      message: `${manifest.id} needs a file for its resource slot ${required.name}, and no slot is filled here`,
    };
  const { media, from } = manifest.descriptor.input;
  const read = capabilities.inputs[media];
  if (!from.some((clock) => read.includes(clock)))
    return {
      reason: "input",
      message: `${manifest.id} reads ${media} from the ${from.join(" or the ")}, which is not read here`,
    };
  return undefined;
}

/** Linear memory a plugin may grow to when the caller sets no cap. */
export const DEFAULT_PLUGIN_MEMORY_BYTES = 1024 * 1024 * 1024;

/** The memory a module's `i32` offsets address; a larger cap is taken as this. */
const MAX_PLUGIN_MEMORY_BYTES = 2 ** 31;

/** How far {@link loadPlugin} has read one of the files the manifest pins. */
export interface PluginLoadProgress {
  readonly phase: "load";
  /** The file's `url` as the manifest writes it. */
  readonly file: string;
  /** Bytes read so far. */
  readonly loaded: number;
  /** The length the manifest pins. */
  readonly total: number;
}

/** Where {@link loadPlugin} reads a plugin from. */
export interface LoadPluginOptions {
  /** The most linear memory the module may have, in bytes; at most 2 GiB. */
  readonly memoryBytes?: number;
  /** Fetches the manifest's files; `globalThis.fetch` when left out. */
  readonly fetch?: typeof fetch;
  readonly signal?: AbortSignal;
  /** Called as each artifact and resource arrives, after each chunk of its body. */
  readonly onProgress?: (progress: PluginLoadProgress) => void;
  /** What fills each resource slot, by the slot's name. */
  readonly supplied?: Readonly<Record<string, SuppliedSource>>;
}

/** Options for {@link LoadedPlugin.prefetch} and lazy resource fetches during `begin`. */
export interface PrefetchPluginOptions {
  /** Fetches uncached lazy resources; defaults to `loadPlugin`'s `fetch` or `globalThis.fetch`. */
  readonly fetch?: typeof fetch;
  readonly signal?: AbortSignal;
  /** Called as each lazy resource arrives, after each chunk of its body. */
  readonly onProgress?: (progress: PluginLoadProgress) => void;
}

/** A loaded plugin: its manifest's identity, lazy resource prefetcher, and per-run handle. */
export interface LoadedPlugin {
  readonly id: string;
  readonly version: string;
  readonly kind: PluginKind;
  /** SHA-256 of the artifact that runs, as `made_by.plugin` records it. */
  readonly artifactSha256: string;
  /** SHA-256 of the manifest's bytes in lowercase, as `made_by.plugin` records it. */
  readonly manifestSha256: string;
  /** What the manifest's `about` says for an interface, when it has one. */
  readonly about?: PluginAbout;
  readonly descriptor: PluginDescriptor;
  /**
   * Fetches and SHA-256-verifies any `lazy: true` pinned resources matching `params` that are not
   * yet cached on this plugin, caching them for subsequent runs and `transferablePlugin` handoff.
   */
  prefetch(
    params?: Readonly<Record<string, unknown>>,
    options?: PrefetchPluginOptions,
  ): Promise<void>;
  /**
   * An extractor that runs the module, instantiated anew for each run, with the params of the run's
   * request. A run whose request has other params than a given `params` rejects with
   * `INVALID_INPUT`. Throws `PLUGIN_LOAD_FAILED` when `kind !== "extractor"`.
   */
  extractor(
    params?: Readonly<Record<string, unknown>>,
    options?: PrefetchPluginOptions,
  ): Extractor;
  /**
   * A processor that runs the module, instantiated anew for each run, with the params of the run's
   * request. A run whose request has other params than a given `params` rejects with
   * `INVALID_INPUT`. Throws `PLUGIN_LOAD_FAILED` when `kind !== "processor"`.
   */
  processor(
    params?: Readonly<Record<string, unknown>>,
    options?: PrefetchPluginOptions,
  ): Processor;
}

async function sha256Hex(bytes: BufferSource): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return [...digest].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

/**
 * The body at `url`, read in chunks so that one longer than `limit` is refused as it arrives,
 * with `refuse` the error for that.
 */
async function fetchBytes(
  fetcher: typeof fetch,
  url: URL,
  limit: number,
  refuse: (length: number) => PluginError,
  signal?: AbortSignal,
  onChunk?: (loaded: number) => void,
): Promise<Uint8Array<ArrayBuffer>> {
  const failed = (cause: unknown) =>
    new PluginError("PLUGIN_FETCH_FAILED", `${url.href}: ${String(cause)}`, {
      cause,
    });
  let response: Response;
  try {
    response = await fetcher(url, { signal });
  } catch (cause) {
    throw failed(cause);
  }
  if (!response.ok)
    throw new PluginError(
      "PLUGIN_FETCH_FAILED",
      `${url.href}: HTTP ${response.status}`,
    );
  if (!response.body) {
    const whole = new Uint8Array(await response.arrayBuffer());
    if (whole.byteLength > limit) throw refuse(whole.byteLength);
    onChunk?.(whole.byteLength);
    return whole;
  }
  const reader = streamReader(response.body, signal);
  const chunks: Uint8Array[] = [];
  let loaded = 0;
  try {
    for (;;) {
      const chunk = await reader.read().catch((cause: unknown) => {
        throw failed(cause);
      });
      if (chunk === undefined) break;
      loaded += chunk.byteLength;
      if (loaded > limit) throw refuse(loaded);
      chunks.push(chunk);
      onChunk?.(loaded);
    }
  } finally {
    reader.close();
  }
  const bytes = new Uint8Array(loaded);
  let at = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, at);
    at += chunk.byteLength;
  }
  return bytes;
}

interface PinnedFile {
  readonly url: string;
  readonly sha256: string;
  readonly bytes: number;
}

async function verified(
  fetcher: typeof fetch,
  base: URL,
  file: PinnedFile,
  options: LoadPluginOptions,
): Promise<Uint8Array<ArrayBuffer>> {
  const url = new URL(file.url, base);
  const allowed = URL.canParse(file.url)
    ? url.protocol === "https:"
    : url.href.startsWith(new URL(".", base).href);
  if (!allowed)
    throw new PluginError(
      "PLUGIN_LOAD_FAILED",
      `invalid plugin manifest: ${JSON.stringify(file.url)} is neither an https: URL nor a path under the manifest`,
    );
  const longer = (length: number) =>
    new PluginError(
      "PLUGIN_HASH_MISMATCH",
      `${file.url} is ${length} bytes or more; the manifest pins ${file.bytes}`,
    );
  const { onProgress } = options;
  const bytes = await fetchBytes(
    fetcher,
    url,
    file.bytes,
    longer,
    options.signal,
    onProgress &&
      ((loaded) =>
        onProgress({
          phase: "load",
          file: file.url,
          loaded,
          total: file.bytes,
        })),
  );
  if (bytes.byteLength !== file.bytes)
    throw new PluginError(
      "PLUGIN_HASH_MISMATCH",
      `${file.url} is ${bytes.byteLength} bytes; the manifest pins ${file.bytes}`,
    );
  const found = await sha256Hex(bytes);
  if (found !== file.sha256)
    throw new PluginError(
      "PLUGIN_HASH_MISMATCH",
      `${file.url} has SHA-256 ${found}; the manifest pins ${file.sha256}`,
    );
  return bytes;
}

interface Exports {
  readonly memory: WebAssembly.Memory;
  readonly alpha2_growth_refused?: WebAssembly.Global<"i32">;
  alpha2_abi(): number;
  alpha2_alloc(size: number, align: number): number;
  alpha2_free(ptr: number, size: number, align: number): void;
  alpha2_describe(): bigint;
  alpha2_begin(ptr: number, len: number): number;
  alpha2_pass(pass: number, direction: number): number;
  alpha2_video(
    time: bigint,
    width: number,
    height: number,
    format: number,
    ptr: number,
    len: number,
  ): number;
  alpha2_audio(
    start: bigint,
    startSample: bigint,
    frames: number,
    rate: number,
    channels: number,
    ptr: number,
    count: number,
  ): number;
  alpha2_end(): number;
}

/** Mirrors `alpha2_engine::extract::MAX_TABLE_ELEMENTS`. */
const MAX_TABLE_ELEMENTS = 2 ** 20;
const MAX_LOG_BYTES = 2048;
const LOG_BUDGET_BYTES = 64 * 1024;
const MAX_FAIL_BYTES = 4096;

/** How many of `bytes` to keep for at most `max`, not splitting a UTF-8 sequence. */
function utf8Cut(bytes: Uint8Array, max: number): number {
  let end = Math.min(bytes.length, max);
  if (end < bytes.length)
    while (end > 0 && ((bytes[end] ?? 0) & 0xc0) === 0x80) end -= 1;
  return end;
}

/**
 * One run of the module, with an instance, its host functions and what they collected. It is
 * instantiated asynchronously because browsers refuse large synchronous instantiation.
 */
class Run {
  #exports!: Exports;
  readonly #descriptor: PluginDescriptor;
  readonly #memoryBytes: number;
  readonly #emits: EmitCollector;
  #failure: string | undefined;
  #logLeft = LOG_BUDGET_BYTES;
  #logExhausted = false;
  /** A failed read of a resource, which ends the call it happened in whatever it returns. */
  #readFailure: PluginError | undefined;

  private constructor(parts: PluginParts) {
    this.#descriptor = parts.descriptor;
    this.#memoryBytes = parts.memoryBytes;
    this.#emits = new EmitCollector(parts.outputCaps);
  }

  static async start(
    parts: PluginParts,
    resources: ReadonlyMap<string, Uint8Array>,
    supplied: SuppliedReader | undefined,
  ): Promise<Run> {
    const run = new Run(parts);
    let abi: number;
    try {
      const instance = await WebAssembly.instantiate(
        parts.module,
        run.#imports(resources, supplied),
      );
      run.#exports = instance.exports as unknown as Exports;
      abi = run.#exports.alpha2_abi();
    } catch (cause) {
      const limit = run.#takeLimit();
      if (limit !== undefined) throw limit;
      throw new PluginError(
        "PLUGIN_LOAD_FAILED",
        `the module did not start: ${String(cause)}`,
        { cause },
      );
    }
    if (abi !== 1)
      throw new PluginError(
        "PLUGIN_ABI_UNSUPPORTED",
        `the module implements alpha2-plugin/${abi}`,
      );
    return run;
  }

  #imports(
    resources: ReadonlyMap<string, Uint8Array>,
    supplied: SuppliedReader | undefined,
  ): WebAssembly.Imports {
    const nameAt = (ptr: number, len: number): string | undefined => {
      const name = this.#inside(ptr, len);
      return name && new TextDecoder().decode(name);
    };
    // Mirrors host-core: at most `max` bytes are decoded, one more read to see a split sequence.
    const bounded = (
      ptr: number,
      len: number,
      max: number,
    ): Uint8Array | undefined => {
      const read = this.#inside(ptr, Math.min(len, max + 1));
      return read?.subarray(0, utf8Cut(read, max));
    };
    return {
      alpha2: {
        emit: (ptr: number, len: number): number => {
          if (this.#emits.refused)
            throw new Error("the plugin emitted after a refused emit");
          return this.#emits.emit(this.#inside(ptr, len));
        },
        resource_size: (name: number, nameLength: number): bigint => {
          if (this.#readFailure !== undefined) return -1n;
          const named = nameAt(name, nameLength);
          if (named === undefined) return -1n;
          let size = resources.get(named)?.byteLength;
          try {
            size ??= supplied?.size(named);
          } catch (error) {
            this.#latch(error);
            return -1n;
          }
          return size === undefined ? -1n : BigInt(size);
        },
        resource_read: (
          name: number,
          nameLength: number,
          dst: number,
          dstLength: number,
        ): number => {
          if (this.#readFailure !== undefined) return 1;
          const named = nameAt(name, nameLength);
          const target = this.#inside(dst, dstLength);
          if (named === undefined || target === undefined) return 1;
          const found = resources.get(named);
          if (found !== undefined) {
            if (found.byteLength !== dstLength) return 1;
            target.set(found);
            return 0;
          }
          try {
            if (supplied?.size(named) !== dstLength) return 1;
            supplied.read(named, target);
            return 0;
          } catch (error) {
            this.#latch(error);
            return 1;
          }
        },
        fail: (ptr: number, len: number): void => {
          const message = bounded(ptr, len, MAX_FAIL_BYTES);
          if (message !== undefined)
            this.#failure = new TextDecoder().decode(message);
        },
        log: (_level: number, ptr: number, len: number): void => {
          if (this.#logExhausted) return;
          const line = bounded(ptr, len, MAX_LOG_BYTES);
          if (line === undefined) return;
          if (line.byteLength > this.#logLeft) {
            this.#logExhausted = true;
            console.warn(
              `plugin: the plugin logged more than ${LOG_BUDGET_BYTES} bytes; its further lines are dropped`,
            );
            return;
          }
          this.#logLeft -= line.byteLength;
          console.warn(`plugin: ${new TextDecoder().decode(line)}`);
        },
      },
    };
  }

  #latch(error: unknown): void {
    this.#readFailure =
      error instanceof PluginError
        ? error
        : new PluginError("PLUGIN_FETCH_FAILED", String(error));
  }

  /** The descriptor JSON the module itself returns. */
  describe(): string {
    this.#takeLimit();
    let packed: bigint;
    try {
      packed = BigInt.asUintN(64, this.#exports.alpha2_describe());
    } catch (cause) {
      const failure = this.#trapped(cause);
      throw new PluginError(
        failure.code,
        `describe failed: ${failure.message}`,
        { cause },
      );
    }
    const described = this.#inside(
      Number(packed & 0xffffffffn),
      Number(packed >> 32n),
    );
    if (described === undefined)
      throw new PluginError(
        "PLUGIN_DESCRIPTOR_MISMATCH",
        "the descriptor lies outside the module's memory",
      );
    return new TextDecoder().decode(described);
  }

  #inside(ptr: number, len: number): Uint8Array | undefined {
    const { buffer } = this.#exports.memory;
    return ptr >= 0 && len >= 0 && ptr + len <= buffer.byteLength
      ? new Uint8Array(buffer, ptr, len)
      : undefined;
  }

  #takeLimit(): PluginError | undefined {
    const flag = (this.#exports as Exports | undefined)?.alpha2_growth_refused;
    const refused = flag?.value ?? 0;
    if (flag === undefined || refused === 0) return undefined;
    flag.value = 0;
    return new PluginError(
      "PLUGIN_LIMIT",
      refused === 1
        ? `the plugin needed more than ${this.#memoryBytes} bytes of memory`
        : `the plugin needed more than ${MAX_TABLE_ELEMENTS} table elements`,
    );
  }

  #trapped(cause: unknown): PluginError {
    const { refusal } = this.#take();
    return (
      refusal ??
      this.#takeLimit() ??
      new PluginError(
        "PLUGIN_TRAPPED",
        `the plugin trapped: ${String(cause)}`,
        { cause },
      )
    );
  }

  #take(): CallEmits & { readonly failure?: string } {
    const failure = this.#failure;
    const readFailure = this.#readFailure;
    const emits = this.#emits.take();
    this.#failure = undefined;
    this.#readFailure = undefined;
    return {
      ...emits,
      ...(failure === undefined ? {} : { failure }),
      ...(readFailure === undefined ? {} : { refusal: readFailure }),
    };
  }

  #guest<T>(run: () => T): T {
    try {
      return run();
    } catch (cause) {
      throw this.#trapped(cause);
    }
  }

  /** Runs a call, turning its status or a trap into the run's outcome. */
  call(run: () => number): readonly PluginRecord[] {
    this.#takeLimit();
    const status = this.#guest(run);
    const { records, refusal, failure } = this.#take();
    if (refusal !== undefined) throw refusal;
    if (status === 0) return records;
    if (status === 1)
      throw new PluginError(
        "EXTRACTOR_FAILED",
        failure ?? "the plugin failed without saying why",
      );
    throw new PluginError(
      "PLUGIN_TRAPPED",
      status === 2
        ? "the plugin panicked; it caught the panic at its boundary"
        : `the plugin returned the unknown status ${status}`,
    );
  }

  /** Copies `data` into memory the module allocates, calls `run` with it, and frees it. */
  withBytes(
    data: Uint8Array,
    align: number,
    run: (ptr: number) => number,
  ): readonly PluginRecord[] {
    this.#takeLimit();
    const ptr = this.#guest(() =>
      this.#exports.alpha2_alloc(data.byteLength, align),
    );
    this.#guest(() => {
      if (ptr === 0 && data.byteLength > 0)
        throw new Error("the module could not allocate the call's input");
      new Uint8Array(this.#exports.memory.buffer, ptr, data.byteLength).set(
        data,
      );
    });
    const records = this.call(() => run(ptr));
    this.#guest(() => this.#exports.alpha2_free(ptr, data.byteLength, align));
    return records;
  }

  get exports(): Exports {
    return this.#exports;
  }

  deliver(records: readonly PluginRecord[], out: ExtractEmitter): void {
    for (const record of records) {
      const output = this.#outputName(record);
      if (record.kind === "sample")
        out.sample(output, record.time, record.values);
      else if (record.kind === "word")
        out.word(output, record.start, record.end, record.text, record.speaker);
      else if (record.kind === "interval")
        out.interval(
          output,
          record.start,
          record.end,
          record.label,
          record.score,
        );
    }
  }

  deliverProcess(records: readonly PluginRecord[], out: ProcessEmitter): void {
    for (const record of records) {
      const output = this.#outputName(record);
      if (record.kind === "audio_block")
        out.audioBlock(
          output,
          record.startSample,
          record.frames,
          record.rate,
          record.channels,
          record.samples,
        );
      else if (record.kind === "mask_frame")
        out.maskFrame(
          output,
          record.time,
          record.width,
          record.height,
          record.format,
          record.data,
        );
    }
  }

  #outputName({ output }: PluginRecord): string {
    return this.#descriptor.outputs[output].name;
  }
}

function nothingEmitted(records: readonly PluginRecord[], step: string): void {
  if (records.length > 0)
    throw new PluginError(
      "INVALID_EMIT",
      `the plugin emitted during ${step}, which takes no emits`,
    );
}

/** The run context as the ABI's `begin` takes it. */
function abiContext(
  context: ExtractContext,
  params: Readonly<Record<string, unknown>>,
  supplied: SuppliedSet,
): string {
  const raw = context as unknown as Record<string, unknown>;
  return JSON.stringify({
    range: context.range,
    passes: context.passes,
    from: context.from,
    video: context.video,
    audio:
      context.audio === null
        ? null
        : {
            rate: context.audio.rate,
            channels: context.audio.channels,
            block_frames: context.audio.blockFrames,
          },
    frame_rate: raw.frameRate ?? null,
    params,
    supplied: supplied.context,
  });
}

/**
 * Loads the plugin whose manifest is at `manifest` (a URL, absolute or relative to the page) and
 * whose bytes have SHA-256 `sha256`, with its wasm artifact and resources, each checked against
 * the hash and length the manifest pins. `binding` is the loaded engine wasm module, whose reader
 * checks the manifest and the artifact's descriptor.
 *
 * `supplied` fills the manifest's resource slots as `docs/plugin-abi.md` describes, with the
 * limits and refusals of the native loaders: a `File` for a `file` slot, a directory handle or a
 * directory picker's `File`s for a `directory` slot. They are resolved before any file is fetched
 * and read when the plugin asks for one, in a worker; on a page, where browsers read files only
 * asynchronously, every file of the filled slots is read into memory as a run begins. A run records
 * the files it read in `made_by.plugin.supplied`.
 *
 * The manifest is checked as {@link parsePluginManifest} checks it before any other file is
 * fetched; a file is refused as soon as more bytes arrive than the manifest pins. `onProgress`
 * reports each pinned file as it arrives.
 *
 * The module is checked by the engine's check, as natively, and compiled with its memory
 * maximum at most `memoryBytes` and its table maxima within the element bound, so growth past a
 * cap fails inside the module.
 *
 * Rejects with a {@link PluginError} whose code is `PLUGIN_FETCH_FAILED`, `PLUGIN_HASH_MISMATCH`,
 * `PLUGIN_ABI_UNSUPPORTED`, `PLUGIN_NO_ARTIFACT` (no wasm artifact), `PLUGIN_UNSUPPORTED_FEATURE`,
 * `PLUGIN_LOAD_FAILED`, `PLUGIN_LIMIT` (a memory that starts past `memoryBytes`, tables that
 * start past the element bound), `PLUGIN_DESCRIPTOR_MISMATCH` or `PLUGIN_RESOURCE_INVALID` (a
 * slot `supplied` does not fill as the manifest asks, `details` `{ slot, reason }`).
 */
export async function loadPlugin(
  binding: PluginBinding,
  manifest: string | URL,
  sha256: string,
  options: LoadPluginOptions = {},
): Promise<LoadedPlugin> {
  const fetcher = options.fetch ?? globalThis.fetch.bind(globalThis);
  const base = new URL(manifest, globalThis.location?.href);
  const text = await fetchBytes(
    fetcher,
    base,
    MAX_MANIFEST_BYTES,
    () =>
      new PluginError(
        "PLUGIN_LOAD_FAILED",
        `invalid plugin manifest: longer than ${MAX_MANIFEST_BYTES} bytes`,
      ),
    options.signal,
  );
  const found = await sha256Hex(text);
  if (found !== sha256.toLowerCase())
    throw new PluginError(
      "PLUGIN_HASH_MISMATCH",
      `the manifest has SHA-256 ${found}; the caller pins ${sha256}`,
    );
  let decoded: string;
  try {
    // WHATWG Encoding: `ignoreBOM` keeps a byte order mark, which `JSON.parse` refuses.
    decoded = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(
      text,
    );
  } catch (cause) {
    throw new PluginError("PLUGIN_LOAD_FAILED", "the manifest is not UTF-8", {
      cause,
    });
  }
  const parsed = parsePluginManifest(binding, decoded);
  const descriptor = parsed.descriptor;
  const artifact = parsed.artifacts.find(
    (entry) => entry.target === "wasm32" && entry.type === "wasm",
  );
  if (artifact === undefined)
    throw new PluginError(
      "PLUGIN_NO_ARTIFACT",
      `${parsed.id} has no wasm artifact; it offers ${parsed.artifacts.map((entry) => `${entry.target} (${entry.type})`).join(", ")}`,
    );
  const supplied = await resolveSupplied(parsed, options.supplied ?? {});
  const bytes = await verified(fetcher, base, artifact, options);
  const resources = new Map<string, Uint8Array<ArrayBuffer>>();
  const lazyResources: PinnedPluginResource[] = [];
  for (const resource of parsed.resources ?? []) {
    if (resource.supplied !== undefined) continue;
    if (resource.lazy === true) {
      lazyResources.push(resource);
      continue;
    }
    resources.set(
      resource.name,
      await verified(fetcher, base, resource, options),
    );
  }
  const memoryBytes = Math.min(
    options.memoryBytes ?? DEFAULT_PLUGIN_MEMORY_BYTES,
    MAX_PLUGIN_MEMORY_BYTES,
  );
  const prepared = preparePluginModule(binding, bytes, memoryBytes);
  let module: WebAssembly.Module;
  try {
    module = await WebAssembly.compile(prepared);
  } catch (cause) {
    throw new PluginError(
      "PLUGIN_LOAD_FAILED",
      `the module is not valid: ${String(cause)}`,
      { cause },
    );
  }
  const parts: PluginParts = {
    id: parsed.id,
    version: parsed.version,
    kind: parsed.kind,
    artifactSha256: artifact.sha256,
    manifestSha256: found,
    manifestBaseUrl: base.href,
    ...(parsed.about === undefined ? {} : { about: parsed.about }),
    descriptor,
    module,
    resources,
    lazyResources,
    supplied,
    memoryBytes,
    outputCaps: JSON.parse(
      binding.pluginOutputCaps(JSON.stringify(descriptor)),
    ) as OutputCap[],
  };
  const described = (await Run.start(parts, resources, undefined)).describe();
  const own = readPluginDescriptor(binding, described);
  if (!sameJson(own, parsed.descriptor))
    throw new PluginError(
      "PLUGIN_DESCRIPTOR_MISMATCH",
      `the artifact ${artifact.url} describes another ${parsed.kind} than the manifest`,
    );
  return pluginOf(parts, {
    ...(options.fetch === undefined ? {} : { fetch: options.fetch }),
    ...(options.onProgress === undefined
      ? {}
      : { onProgress: options.onProgress }),
  });
}

/** What a loaded plugin is made of, every part of which `structuredClone` copies. */
export interface PluginParts {
  readonly id: string;
  readonly version: string;
  readonly kind: PluginKind;
  readonly artifactSha256: string;
  readonly manifestSha256: string;
  readonly manifestBaseUrl: string;
  readonly about?: PluginAbout;
  readonly descriptor: PluginDescriptor;
  readonly module: WebAssembly.Module;
  readonly resources: Map<string, Uint8Array>;
  readonly lazyResources: readonly PinnedPluginResource[];
  readonly supplied: SuppliedSet;
  readonly memoryBytes: number;
  readonly outputCaps: readonly OutputCap[];
}

interface InFlightLazyResource {
  readonly controller: AbortController;
  readonly promise: Promise<Uint8Array<ArrayBuffer>>;
  waiters: number;
  readonly progressListeners: Set<(progress: PluginLoadProgress) => void>;
}

interface LazyFetchState {
  readonly fetch?: typeof fetch;
  readonly onProgress?: (progress: PluginLoadProgress) => void;
  readonly inFlight: Map<string, InFlightLazyResource>;
}

const partsOf = new WeakMap<LoadedPlugin, PluginParts>();
const lazyStateOf = new WeakMap<PluginParts, LazyFetchState>();

/**
 * A loaded plugin as a value `postMessage` copies to a worker of the same page: its compiled
 * module, its checked resources (including any lazy resources prefetched beforehand) and the files
 * that fill its slots. {@link restorePlugin} makes it a plugin again there, without fetching or
 * compiling anything already cached.
 */
export interface TransferablePlugin {
  readonly alpha2Plugin: PluginParts;
}

/** `plugin` as a value a worker can be posted; `plugin` is one {@link loadPlugin} gave. */
export function transferablePlugin(plugin: LoadedPlugin): TransferablePlugin {
  const parts = partsOf.get(plugin);
  if (parts === undefined)
    throw new TypeError("the plugin was not loaded by loadPlugin");
  return { alpha2Plugin: parts };
}

/** The plugin {@link transferablePlugin} made `transferred` of, as it was loaded. */
export function restorePlugin(transferred: TransferablePlugin): LoadedPlugin {
  return pluginOf(transferred.alpha2Plugin);
}

function manifestForLazyResolution(parts: PluginParts): PluginManifest {
  return {
    id: parts.id,
    version: parts.version,
    abi: PLUGIN_ABI,
    kind: parts.kind,
    artifacts: [],
    resources: parts.lazyResources,
    descriptor: parts.descriptor,
  };
}

function stateFor(
  parts: PluginParts,
  defaults?: {
    readonly fetch?: typeof fetch;
    readonly onProgress?: (progress: PluginLoadProgress) => void;
  },
): LazyFetchState {
  let state = lazyStateOf.get(parts);
  if (state === undefined) {
    state = {
      ...(defaults?.fetch === undefined ? {} : { fetch: defaults.fetch }),
      ...(defaults?.onProgress === undefined
        ? {}
        : { onProgress: defaults.onProgress }),
      inFlight: new Map(),
    };
    lazyStateOf.set(parts, state);
  }
  return state;
}

function abortReasonOf(signal: AbortSignal): Error {
  if (signal.reason instanceof Error) return signal.reason;
  return new DOMException(
    signal.reason === undefined
      ? "The operation was aborted."
      : String(signal.reason),
    "AbortError",
  );
}

async function ensureLazyResources(
  parts: PluginParts,
  params: Readonly<Record<string, unknown>>,
  options: PrefetchPluginOptions = {},
): Promise<PinnedPluginResource[]> {
  if (parts.lazyResources.length === 0) return [];
  const matched = resolveLazyResources(
    manifestForLazyResolution(parts),
    params,
  );
  if (matched.length === 0) return [];
  const state = stateFor(parts);
  const fetcher =
    options.fetch ?? state.fetch ?? globalThis.fetch.bind(globalThis);
  const onProgress = options.onProgress ?? state.onProgress;
  const base = new URL(parts.manifestBaseUrl);
  for (const resource of matched) {
    if (parts.resources.has(resource.name)) continue;
    if (options.signal?.aborted === true) throw abortReasonOf(options.signal);
    let entry = state.inFlight.get(resource.name);
    if (entry === undefined) {
      const controller = new AbortController();
      const progressListeners = new Set<
        (progress: PluginLoadProgress) => void
      >();
      const emitProgress = (progress: PluginLoadProgress): void => {
        for (const listener of progressListeners) listener(progress);
      };
      const created: InFlightLazyResource = {
        controller,
        waiters: 0,
        progressListeners,
        promise: verified(fetcher, base, resource, {
          signal: controller.signal,
          onProgress: emitProgress,
        }).then(
          (bytes) => {
            parts.resources.set(resource.name, bytes);
            if (state.inFlight.get(resource.name) === created)
              state.inFlight.delete(resource.name);
            return bytes;
          },
          (error) => {
            if (state.inFlight.get(resource.name) === created)
              state.inFlight.delete(resource.name);
            throw error;
          },
        ),
      };
      void created.promise.catch(() => undefined);
      state.inFlight.set(resource.name, created);
      entry = created;
    }
    const active = entry;
    active.waiters += 1;
    if (onProgress !== undefined) active.progressListeners.add(onProgress);
    await new Promise<Uint8Array<ArrayBuffer>>((resolve, reject) => {
      let settled = false;
      const cleanup = (): void => {
        options.signal?.removeEventListener("abort", onAbort);
        if (onProgress !== undefined)
          active.progressListeners.delete(onProgress);
        active.waiters -= 1;
      };
      const onAbort = (): void => {
        if (settled) return;
        settled = true;
        cleanup();
        if (active.waiters === 0 && !parts.resources.has(resource.name)) {
          if (state.inFlight.get(resource.name) === active)
            state.inFlight.delete(resource.name);
          active.controller.abort();
        }
        reject(abortReasonOf(options.signal!));
      };
      if (options.signal?.aborted === true) {
        onAbort();
        return;
      }
      options.signal?.addEventListener("abort", onAbort, { once: true });
      active.promise.then(
        (bytes) => {
          if (settled) return;
          settled = true;
          cleanup();
          resolve(bytes);
        },
        (error: unknown) => {
          if (settled) return;
          settled = true;
          cleanup();
          reject(error instanceof Error ? error : new Error(String(error)));
        },
      );
    });
  }
  return matched;
}

function resourcesForRun(
  parts: PluginParts,
  matchedLazy: readonly PinnedPluginResource[],
): Map<string, Uint8Array> {
  if (parts.lazyResources.length === 0) return parts.resources;
  const lazyNames = new Set(parts.lazyResources.map((entry) => entry.name));
  const visible = new Map<string, Uint8Array>();
  for (const [name, bytes] of parts.resources)
    if (!lazyNames.has(name)) visible.set(name, bytes);
  for (const resource of matchedLazy) {
    const bytes = parts.resources.get(resource.name);
    if (bytes !== undefined) visible.set(resource.name, bytes);
  }
  return visible;
}

function paramsOf(
  context: ExtractContext,
  own: Readonly<Record<string, unknown>> | undefined,
): Readonly<Record<string, unknown>> {
  const asked = (context as Partial<ExtractContext>).params;
  if (asked === undefined || own === undefined) return asked ?? own ?? {};
  if (sortedJson(own) !== sortedJson(asked))
    throw new PluginError(
      "INVALID_INPUT",
      "the plugin was made with other params than the request's",
    );
  return asked;
}

function pluginOf(
  parts: PluginParts,
  defaults?: {
    readonly fetch?: typeof fetch;
    readonly onProgress?: (progress: PluginLoadProgress) => void;
  },
): LoadedPlugin {
  stateFor(parts, defaults);
  const { descriptor } = parts;
  const makeSession = <TEmitter>(
    params: Readonly<Record<string, unknown>> | undefined,
    options: PrefetchPluginOptions | undefined,
    deliver: (
      live: Run,
      records: readonly PluginRecord[],
      out: TEmitter,
    ) => void,
  ) => {
    let run: Run | undefined;
    let reader: SuppliedReader | undefined;
    const current = (): Run => {
      if (run === undefined)
        throw new PluginError("PLUGIN_LOAD_FAILED", "the run has not begun");
      return run;
    };
    return {
      madeByPlugin: () => ({
        version: parts.version,
        artifact_sha256: parts.artifactSha256,
        manifest_sha256: parts.manifestSha256,
        ...(parts.supplied.files.size === 0
          ? {}
          : { supplied: reader?.supplied() ?? [] }),
      }),
      async begin(
        context: ExtractContext,
        { signal }: { readonly signal?: AbortSignal } = {},
      ) {
        const runParams = paramsOf(context, params);
        const matchedLazy = await ensureLazyResources(
          parts,
          runParams,
          signal === undefined ? options : { signal, ...options },
        );
        const visibleResources = resourcesForRun(parts, matchedLazy);
        const supplied = new SuppliedReader(parts.supplied);
        reader = supplied;
        await supplied.prepare();
        run = await Run.start(parts, visibleResources, supplied);
        const live = run;
        const json = new TextEncoder().encode(
          abiContext(context, runParams, parts.supplied),
        );
        const records = live.withBytes(json, 1, (ptr) =>
          live.exports.alpha2_begin(ptr, json.byteLength),
        );
        nothingEmitted(records, "begin");
      },
      pass({
        pass,
        direction,
      }: {
        readonly pass: number;
        readonly direction: "forward" | "backward";
      }) {
        const live = current();
        nothingEmitted(
          live.call(() =>
            live.exports.alpha2_pass(pass, direction === "backward" ? 1 : 0),
          ),
          "a pass start",
        );
      },
      video(frame: ExtractFrame, out: TEmitter) {
        const live = current();
        deliver(
          live,
          live.withBytes(frame.data, 1, (ptr) =>
            live.exports.alpha2_video(
              BigInt(frame.time),
              frame.width,
              frame.height,
              frame.format === "luma8" ? 1 : 0,
              ptr,
              frame.data.byteLength,
            ),
          ),
          out,
        );
      },
      audio(block: ExtractAudio, out: TEmitter) {
        const live = current();
        const data = new Uint8Array(
          block.samples.buffer,
          block.samples.byteOffset,
          block.samples.byteLength,
        );
        deliver(
          live,
          live.withBytes(data, 4, (ptr) =>
            live.exports.alpha2_audio(
              BigInt(block.start),
              BigInt(block.startSample),
              block.frames,
              block.rate,
              block.channels,
              ptr,
              block.samples.length,
            ),
          ),
          out,
        );
      },
      end(out: TEmitter) {
        const live = current();
        deliver(
          live,
          live.call(() => live.exports.alpha2_end()),
          out,
        );
        run = undefined;
      },
    };
  };
  const plugin: LoadedPlugin = {
    id: parts.id,
    version: parts.version,
    kind: parts.kind,
    artifactSha256: parts.artifactSha256,
    manifestSha256: parts.manifestSha256,
    ...(parts.about === undefined ? {} : { about: parts.about }),
    descriptor,
    async prefetch(params = {}, options = {}) {
      await ensureLazyResources(parts, params, options);
    },
    extractor(params, options) {
      if (parts.kind !== "extractor")
        throw new PluginError(
          "PLUGIN_LOAD_FAILED",
          `plugin ${parts.id} is a ${parts.kind} and cannot run as an extractor`,
        );
      return {
        describe: () => descriptor as ExtractorDescriptor,
        ...makeSession<ExtractEmitter>(params, options, (live, records, out) =>
          live.deliver(records, out),
        ),
      };
    },
    processor(params, options) {
      if (parts.kind !== "processor")
        throw new PluginError(
          "PLUGIN_LOAD_FAILED",
          `plugin ${parts.id} is an ${parts.kind} and cannot run as a processor`,
        );
      return {
        describe: () => descriptor as ProcessorDescriptor,
        ...makeSession<ProcessEmitter>(params, options, (live, records, out) =>
          live.deliverProcess(records, out),
        ),
      };
    },
  };
  partsOf.set(plugin, parts);
  return plugin;
}

function sameJson(a: unknown, b: unknown): boolean {
  if (Array.isArray(a) && Array.isArray(b))
    return (
      a.length === b.length &&
      a.every((item, index) => sameJson(item, b[index]))
    );
  if (
    a !== null &&
    b !== null &&
    typeof a === "object" &&
    typeof b === "object"
  ) {
    const left = a as Record<string, unknown>;
    const right = b as Record<string, unknown>;
    const keys = Object.keys(left);
    return (
      keys.length === Object.keys(right).length &&
      keys.every((key) => key in right && sameJson(left[key], right[key]))
    );
  }
  return a === b;
}
