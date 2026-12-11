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
  type PluginKind,
  type PluginManifest,
  parsePluginManifest,
  readPluginDescriptor,
  resolveLazyResources,
} from "./plugin-manifest.js";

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
  PluginKind,
  PluginManifest,
  PluginResource,
  SuppliedPluginResource,
} from "./plugin-manifest.js";

/** What a place that runs plugins can run, so an interface offers only the plugins it can. */
export interface PluginCapabilities {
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
   * `artifact`: no artifact of a kind that runs there; `slots`: a required slot, where none is
   * filled; `input`: none of the clocks it reads its media on.
   */
  readonly reason: "artifact" | "slots" | "input";
  readonly message: string;
}

/** Why `manifest`'s plugin cannot run where `capabilities` say, or `undefined` when it can. */
export function pluginProblem(
  manifest: PluginManifest,
  capabilities: PluginCapabilities,
): PluginProblem | undefined {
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
   * An extractor that runs the module with `params`; each run instantiates it anew. Throws
   * `PLUGIN_LOAD_FAILED` when `kind !== "extractor"`.
   */
  extractor(
    params?: Readonly<Record<string, unknown>>,
    options?: PrefetchPluginOptions,
  ): Extractor;
  /**
   * A processor that runs the module with `params`; each run instantiates it anew. Throws
   * `PLUGIN_LOAD_FAILED` when `kind !== "processor"`.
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
  const reader = response.body?.getReader();
  if (reader === undefined) {
    const whole = new Uint8Array(await response.arrayBuffer());
    if (whole.byteLength > limit) throw refuse(whole.byteLength);
    onChunk?.(whole.byteLength);
    return whole;
  }
  const chunks: Uint8Array[] = [];
  let loaded = 0;
  for (;;) {
    let read: ReadableStreamReadResult<Uint8Array>;
    try {
      read = await reader.read();
    } catch (cause) {
      throw failed(cause);
    }
    if (read.done) break;
    loaded += read.value.byteLength;
    if (loaded > limit) {
      await reader.cancel().catch(() => {});
      throw refuse(loaded);
    }
    chunks.push(read.value);
    onChunk?.(loaded);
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

const HOST_FUNCTIONS = new Set([
  "emit",
  "resource_size",
  "resource_read",
  "fail",
  "log",
]);
const EXPORTS = [
  "memory",
  "alpha2_abi",
  "alpha2_alloc",
  "alpha2_free",
  "alpha2_describe",
  "alpha2_begin",
  "alpha2_pass",
  "alpha2_video",
  "alpha2_audio",
  "alpha2_end",
];

/** Refuses a module importing anything but the host functions, or sharing its memory. */
function checkModule(
  module: WebAssembly.Module,
  bytes: Uint8Array<ArrayBuffer>,
): void {
  for (const entry of WebAssembly.Module.imports(module)) {
    if (
      entry.module !== "alpha2" ||
      !HOST_FUNCTIONS.has(entry.name) ||
      entry.kind !== "function"
    )
      throw new PluginError(
        "PLUGIN_UNSUPPORTED_FEATURE",
        `the module imports ${entry.module}.${entry.name}; plugins import only the alpha2 host functions`,
      );
  }
  const exported = new Set(
    WebAssembly.Module.exports(module).map((entry) => entry.name),
  );
  const missing = EXPORTS.filter((name) => !exported.has(name));
  if (missing.length > 0)
    throw new PluginError(
      "PLUGIN_LOAD_FAILED",
      `the module does not export ${missing.join(", ")}`,
    );
  if (sharesMemory(bytes))
    throw new PluginError(
      "PLUGIN_UNSUPPORTED_FEATURE",
      "the module's memory is shared, which plugins may not use",
    );
}

/** Whether the module defines a shared memory: a memory section entry with the shared flag. */
function sharesMemory(bytes: Uint8Array): boolean {
  let at = 8;
  const leb = (): number => {
    let value = 0;
    let shift = 0;
    for (;;) {
      const byte = bytes[at++] ?? 0;
      value += (byte & 0x7f) * 2 ** shift;
      if ((byte & 0x80) === 0) return value;
      shift += 7;
    }
  };
  while (at < bytes.length) {
    const id = bytes[at++];
    const size = leb();
    const end = at + size;
    if (id === 5) {
      const count = leb();
      for (let index = 0; index < count; index += 1) {
        const flags = leb();
        if ((flags & 0x02) !== 0) return true;
        leb();
        if ((flags & 0x01) !== 0) leb();
      }
    }
    at = end;
  }
  return false;
}

/** `format` of a `mask_frame` record: one byte per pixel, full range `0..=255`. */
export const MASK_FORMAT_LUMA8 = 0;

/** Mirrors `alpha2_plugin_abi::records::DEFAULT_MAX_AUDIO_FRAMES`. */
export const DEFAULT_MAX_AUDIO_FRAMES = 65_536;
/** Mirrors `alpha2_plugin_abi::records::DEFAULT_MAX_AUDIO_CHANNELS`. */
export const DEFAULT_MAX_AUDIO_CHANNELS = 8;
/** Mirrors `alpha2_plugin_abi::records::DEFAULT_MAX_MASK_PIXELS`. */
export const DEFAULT_MAX_MASK_PIXELS = 2048 * 2048;

/** Bounds checked by {@link decodeRecords} before allocating for media records. */
export interface DecodeRecordLimits {
  readonly maxAudioFrames?: number;
  readonly maxAudioChannels?: number;
  readonly maxMaskPixels?: number;
}

/** One record of an `emit` batch, as `docs/plugin-abi.md` lays it out. */
export type PluginRecord =
  | {
      readonly kind: "sample";
      readonly output: number;
      readonly time: number;
      readonly values: (number | null)[];
    }
  | {
      readonly kind: "word";
      readonly output: number;
      readonly start: number;
      readonly end: number;
      readonly text: string;
      readonly speaker?: string;
    }
  | {
      readonly kind: "interval";
      readonly output: number;
      readonly start: number;
      readonly end: number;
      readonly label?: string;
      readonly score?: number;
    }
  | {
      readonly kind: "audio_block";
      readonly output: number;
      readonly startSample: number;
      readonly frames: number;
      readonly rate: number;
      readonly channels: number;
      readonly samples: Float32Array;
    }
  | {
      readonly kind: "mask_frame";
      readonly output: number;
      readonly time: number;
      readonly width: number;
      readonly height: number;
      readonly format: number;
      readonly data: Uint8Array;
    };

const ABSENT = 0xffffffff;

/** Reads a whole batch; throws a reason for the first record that does not read. */
export function decodeRecords(
  batch: Uint8Array,
  limits: DecodeRecordLimits = {},
): PluginRecord[] {
  const maxAudioFrames = limits.maxAudioFrames ?? DEFAULT_MAX_AUDIO_FRAMES;
  const maxAudioChannels =
    limits.maxAudioChannels ?? DEFAULT_MAX_AUDIO_CHANNELS;
  const maxMaskPixels = limits.maxMaskPixels ?? DEFAULT_MAX_MASK_PIXELS;
  const view = new DataView(batch.buffer, batch.byteOffset, batch.byteLength);
  const text = new TextDecoder("utf-8", { fatal: true });
  const records: PluginRecord[] = [];
  let at = 0;
  while (at < batch.byteLength) {
    const index = records.length;
    const fail = (reason: string): never => {
      throw new PluginError("INVALID_EMIT", `record ${index}: ${reason}`);
    };
    if (at + 8 > batch.byteLength) fail("the header ends early");
    const tag = view.getUint8(at);
    if (view.getUint8(at + 1) !== 0) fail("the reserved header byte is not 0");
    const output = view.getUint16(at + 2, true);
    const size = view.getUint32(at + 4, true);
    const start = at + 8;
    const end = start + size;
    if (end > batch.byteLength) fail("the body is shorter than its length");
    let cursor = start;
    const need = (count: number): number => {
      if (cursor + count > end) fail("the record's fields end early");
      const from = cursor;
      cursor += count;
      return from;
    };
    const i64 = (): number => Number(view.getBigInt64(need(8), true));
    const u32 = (): number => view.getUint32(need(4), true);
    const f32 = (): number => view.getFloat32(need(4), true);
    const string = (length: number): string | undefined => {
      if (length === ABSENT) return undefined;
      const from = need(length);
      try {
        return text.decode(batch.subarray(from, from + length));
      } catch {
        return fail("a text is not UTF-8");
      }
    };
    if (tag === 1) {
      const time = i64();
      const count = u32();
      if (count > (end - cursor) / 4) fail("the sample's fields end early");
      const masks = Array.from({ length: Math.ceil(count / 32) }, u32);
      const values = Array.from({ length: count }, (_, value) => {
        const read = f32();
        return ((masks[Math.floor(value / 32)] ?? 0) >>> (value % 32)) & 1
          ? null
          : read;
      });
      records.push({ kind: "sample", output, time, values });
    } else if (tag === 2) {
      const startTick = i64();
      const endTick = i64();
      const textLength = u32();
      const speakerLength = u32();
      const word = string(textLength) ?? fail("a word has no text");
      const speaker = string(speakerLength);
      records.push({
        kind: "word",
        output,
        start: startTick,
        end: endTick,
        text: word,
        ...(speaker === undefined ? {} : { speaker }),
      });
    } else if (tag === 3) {
      const startTick = i64();
      const endTick = i64();
      const flags = u32();
      const score = f32();
      const label = string(u32());
      if (flags > 1) fail("unknown interval flags");
      records.push({
        kind: "interval",
        output,
        start: startTick,
        end: endTick,
        ...(label === undefined ? {} : { label }),
        ...(flags === 1 ? { score } : {}),
      });
    } else if (tag === 4) {
      const startSample = i64();
      const frames = u32();
      const rate = u32();
      const channels = u32();
      if (frames > maxAudioFrames)
        fail("an audio block has more frames than the host takes");
      if (channels > maxAudioChannels)
        fail("an audio block has more channels than the host takes");
      const totalSamples = BigInt(frames) * BigInt(channels);
      const availableSamples = BigInt(Math.floor((end - cursor) / 4));
      if (totalSamples > availableSamples)
        fail("the audio block's fields end early");
      const count = Number(totalSamples);
      const from = need(count * 4);
      const samples = new Float32Array(count);
      for (let sample = 0; sample < count; sample += 1)
        samples[sample] = view.getFloat32(from + sample * 4, true);
      records.push({
        kind: "audio_block",
        output,
        startSample,
        frames,
        rate,
        channels,
        samples,
      });
    } else if (tag === 5) {
      const time = i64();
      const width = u32();
      const height = u32();
      const format = u32();
      if (format !== MASK_FORMAT_LUMA8) fail("unknown mask frame format");
      const pixels = BigInt(width) * BigInt(height);
      if (pixels > BigInt(maxMaskPixels))
        fail("a mask frame has more pixels than the host takes");
      const length = Number(pixels);
      if (pixels > BigInt(end - cursor))
        fail("the mask frame's fields end early");
      const from = need(length);
      const data = batch.slice(from, from + length);
      records.push({
        kind: "mask_frame",
        output,
        time,
        width,
        height,
        format,
        data,
      });
    } else fail("unknown record tag");
    if (cursor !== end) fail("the body is longer than its fields");
    at = end;
  }
  return records;
}

interface Exports {
  readonly memory: WebAssembly.Memory;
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
  #records: PluginRecord[] = [];
  #undecodable: PluginError | undefined;
  #failure: string | undefined;
  #logLeft = LOG_BUDGET_BYTES;
  #logExhausted = false;
  /** A failed read of a resource, which ends the call it happened in whatever it returns. */
  #readFailure: PluginError | undefined;

  private constructor(descriptor: PluginDescriptor, memoryBytes: number) {
    this.#descriptor = descriptor;
    this.#memoryBytes = memoryBytes;
  }

  static async start(
    parts: PluginParts,
    resources: ReadonlyMap<string, Uint8Array>,
    supplied: SuppliedReader | undefined,
  ): Promise<Run> {
    const run = new Run(parts.descriptor, parts.memoryBytes);
    const instance = await WebAssembly.instantiate(
      parts.module,
      run.#imports(resources, supplied),
    );
    run.#exports = instance.exports as unknown as Exports;
    if (run.#exports.alpha2_abi() !== 1)
      throw new PluginError(
        "PLUGIN_ABI_UNSUPPORTED",
        `the module implements alpha2-plugin/${run.#exports.alpha2_abi()}`,
      );
    return run;
  }

  #imports(
    resources: ReadonlyMap<string, Uint8Array>,
    supplied: SuppliedReader | undefined,
  ): WebAssembly.Imports {
    const bytes = (ptr: number, len: number): Uint8Array =>
      new Uint8Array(this.#exports.memory.buffer, ptr, len);
    const utf8 = (ptr: number, len: number): string =>
      new TextDecoder().decode(bytes(ptr, len));
    // Mirrors host-core: at most `max` bytes are decoded, one more read to see a split sequence.
    const bounded = (ptr: number, len: number, max: number): Uint8Array => {
      const read = bytes(ptr, Math.max(0, Math.min(len, max + 1)));
      return read.subarray(0, utf8Cut(read, max));
    };
    return {
      alpha2: {
        emit: (ptr: number, len: number): number => {
          try {
            // A loop, since spreading a large batch into arguments can pass the argument limit.
            for (const record of decodeRecords(bytes(ptr, len).slice()))
              this.#records.push(record);
            return 0;
          } catch (error) {
            this.#undecodable =
              error instanceof PluginError
                ? error
                : new PluginError("INVALID_EMIT", String(error));
            return 1;
          }
        },
        resource_size: (name: number, nameLength: number): bigint => {
          const named = utf8(name, nameLength);
          const size =
            resources.get(named)?.byteLength ?? supplied?.size(named);
          return size === undefined ? -1n : BigInt(size);
        },
        resource_read: (
          name: number,
          nameLength: number,
          dst: number,
          dstLength: number,
        ): number => {
          if (this.#readFailure !== undefined) return 1;
          const named = utf8(name, nameLength);
          const found = resources.get(named);
          if (found !== undefined) {
            if (found.byteLength !== dstLength) return 1;
            bytes(dst, dstLength).set(found);
            return 0;
          }
          if (supplied?.size(named) !== dstLength) return 1;
          try {
            supplied.read(named, bytes(dst, dstLength));
            return 0;
          } catch (error) {
            this.#readFailure =
              error instanceof PluginError
                ? error
                : new PluginError("PLUGIN_FETCH_FAILED", String(error));
            return 1;
          }
        },
        fail: (ptr: number, len: number): void => {
          this.#failure = new TextDecoder().decode(
            bounded(ptr, len, MAX_FAIL_BYTES),
          );
        },
        log: (_level: number, ptr: number, len: number): void => {
          if (this.#logExhausted) return;
          const line = bounded(ptr, len, MAX_LOG_BYTES);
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

  /** The descriptor JSON the module itself returns. */
  describe(): string {
    try {
      const packed = BigInt.asUintN(64, this.#exports.alpha2_describe());
      const ptr = Number(packed & 0xffffffffn);
      const len = Number(packed >> 32n);
      return new TextDecoder().decode(
        new Uint8Array(this.#exports.memory.buffer, ptr, len),
      );
    } catch (cause) {
      throw new PluginError(
        "PLUGIN_DESCRIPTOR_MISMATCH",
        `describe failed: ${String(cause)}`,
        { cause },
      );
    }
  }

  /** Runs a guest call outside a step, reporting a trap or an out-of-range pointer as one. */
  #guest<T>(run: () => T): T {
    try {
      return run();
    } catch (cause) {
      throw new PluginError(
        "PLUGIN_TRAPPED",
        `the plugin trapped: ${String(cause)}`,
        { cause },
      );
    }
  }

  /** Runs a call, turning its status, a trap or the memory cap into the run's outcome. */
  call(run: () => number): PluginRecord[] {
    let status: number;
    try {
      status = run();
    } catch (cause) {
      throw new PluginError(
        "PLUGIN_TRAPPED",
        `the plugin trapped: ${String(cause)}`,
        { cause },
      );
    }
    if (this.#exports.memory.buffer.byteLength > this.#memoryBytes)
      throw new PluginError(
        "PLUGIN_LIMIT",
        `the plugin needed more than ${this.#memoryBytes} bytes of memory`,
      );
    const records = this.#records;
    this.#records = [];
    const readFailure = this.#readFailure;
    this.#readFailure = undefined;
    if (readFailure !== undefined) throw readFailure;
    if (status === 0) return records;
    if (status === 1) {
      if (this.#undecodable !== undefined) throw this.#undecodable;
      throw new PluginError(
        "EXTRACTOR_FAILED",
        this.#failure ?? "the plugin failed without saying why",
      );
    }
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
  ): PluginRecord[] {
    const ptr = this.#guest(() =>
      this.#exports.alpha2_alloc(data.byteLength, align),
    );
    if (ptr === 0 && data.byteLength > 0)
      throw new PluginError(
        "PLUGIN_LIMIT",
        "the plugin could not allocate the call's input",
      );
    this.#guest(() =>
      new Uint8Array(this.#exports.memory.buffer, ptr, data.byteLength).set(
        data,
      ),
    );
    const records = this.call(() => run(ptr));
    this.#guest(() => this.#exports.alpha2_free(ptr, data.byteLength, align));
    return records;
  }

  get exports(): Exports {
    return this.#exports;
  }

  deliver(records: readonly PluginRecord[], out: ExtractEmitter): void {
    for (const record of records) {
      const output = this.#descriptor.outputs[record.output]?.name;
      if (output === undefined)
        throw new PluginError(
          "INVALID_EMIT",
          `the plugin emitted to output ${record.output}, which it does not declare`,
        );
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
      else
        throw new PluginError(
          "INVALID_EMIT",
          `extractor plugins cannot emit ${record.kind} records`,
        );
    }
  }

  deliverProcess(records: readonly PluginRecord[], out: ProcessEmitter): void {
    for (const record of records) {
      const spec = this.#descriptor.outputs[record.output];
      if (spec === undefined)
        throw new PluginError(
          "INVALID_EMIT",
          `the plugin emitted to output ${record.output}, which it does not declare`,
        );
      if (record.kind === "audio_block") {
        if (spec.kind !== "audio")
          throw new PluginError(
            "INVALID_EMIT",
            `output ${spec.name} is ${spec.kind}, not audio`,
          );
        out.audioBlock(
          spec.name,
          record.startSample,
          record.frames,
          record.rate,
          record.channels,
          record.samples,
        );
      } else if (record.kind === "mask_frame") {
        if (spec.kind !== "video_matte")
          throw new PluginError(
            "INVALID_EMIT",
            `output ${spec.name} is ${spec.kind}, not video_matte`,
          );
        out.maskFrame(
          spec.name,
          record.time,
          record.width,
          record.height,
          record.format,
          record.data,
        );
      } else {
        throw new PluginError(
          "INVALID_EMIT",
          `processor plugins cannot emit ${record.kind} records`,
        );
      }
    }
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
 * the hash and length the manifest pins.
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
 * Rejects with a {@link PluginError} whose code is `PLUGIN_FETCH_FAILED`, `PLUGIN_HASH_MISMATCH`,
 * `PLUGIN_ABI_UNSUPPORTED`, `PLUGIN_NO_ARTIFACT` (no wasm artifact), `PLUGIN_UNSUPPORTED_FEATURE`,
 * `PLUGIN_LOAD_FAILED`, `PLUGIN_DESCRIPTOR_MISMATCH` or `PLUGIN_RESOURCE_INVALID` (a slot
 * `supplied` does not fill as the manifest asks, `details` `{ slot, reason }`).
 */
export async function loadPlugin(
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
  const parsed = parsePluginManifest(decoded);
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
  let module: WebAssembly.Module;
  try {
    module = await WebAssembly.compile(bytes);
  } catch (cause) {
    throw new PluginError(
      "PLUGIN_LOAD_FAILED",
      `the module is not valid: ${String(cause)}`,
      { cause },
    );
  }
  checkModule(module, bytes);
  const memoryBytes = Math.min(
    options.memoryBytes ?? DEFAULT_PLUGIN_MEMORY_BYTES,
    MAX_PLUGIN_MEMORY_BYTES,
  );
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
  };
  const described = (await Run.start(parts, resources, undefined)).describe();
  let own: unknown;
  try {
    own = readPluginDescriptor(JSON.parse(described), parsed.kind);
  } catch (cause) {
    throw new PluginError(
      "PLUGIN_DESCRIPTOR_MISMATCH",
      `the artifact ${artifact.url} describes no ${parsed.kind}: ${String(cause)}`,
      { cause },
    );
  }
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

function contextParams(
  context: ExtractContext,
): Readonly<Record<string, unknown>> | undefined {
  const candidate = (context as { params?: unknown }).params;
  return typeof candidate === "object" &&
    candidate !== null &&
    !Array.isArray(candidate)
    ? (candidate as Readonly<Record<string, unknown>>)
    : undefined;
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
    const reader = new SuppliedReader(parts.supplied);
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
          : { supplied: reader.supplied() }),
      }),
      async begin(context: ExtractContext) {
        const runParams = params ?? contextParams(context) ?? {};
        const matchedLazy = await ensureLazyResources(
          parts,
          runParams,
          options,
        );
        const visibleResources = resourcesForRun(parts, matchedLazy);
        await reader.prepare();
        run = await Run.start(parts, visibleResources, reader);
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
