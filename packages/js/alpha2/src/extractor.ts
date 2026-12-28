// The extractor contract every surface shares and its pure helpers; imports no media library.

import type {
  AudioNodeRef,
  DataSet,
  MadeByPlugin,
} from "./generated/project-schema.js";

/** One project data output an extractor emits. */
export interface DataOutputSpec {
  readonly name: string;
  readonly kind: "points" | "scalars" | "similarity" | "words" | "intervals";
  readonly channels?: readonly string[];
  readonly interpolation?: "hold" | "linear";
  readonly suggest?: "bind" | "remove_ranges" | "split_at";
  /** The output's name in an interface: 1 to 80 characters, no control characters. */
  readonly label?: string;
  /** What the output holds, for an interface: up to 400 characters, no control characters. */
  readonly description?: string;
}

/** One derived audio output a processor emits. */
export interface AudioOutputSpec {
  readonly name: string;
  readonly kind: "audio";
  readonly format: "f32";
  readonly sample_rate?: number;
  readonly channels: "mono" | "source";
  /** The output's name in an interface: 1 to 80 characters, no control characters. */
  readonly label?: string;
  /** What the output holds, for an interface: up to 400 characters, no control characters. */
  readonly description?: string;
}

/** One derived grayscale matte video output a processor emits. */
export interface VideoMatteOutputSpec {
  readonly name: string;
  readonly kind: "video_matte";
  readonly format: "luma8";
  readonly max_size?: number;
  /** The output's name in an interface: 1 to 80 characters, no control characters. */
  readonly label?: string;
  /** What the output holds, for an interface: up to 400 characters, no control characters. */
  readonly description?: string;
}

/** Compute backend a plugin recommends running on. */
export type BackendRecommendation = "cpu" | "gpu";

/** One output a plugin declares. */
export type OutputSpec =
  DataOutputSpec | AudioOutputSpec | VideoMatteOutputSpec;

/** What a plugin reads and emits; the same object `describe()` returns on every surface. */
export interface PluginDescriptor {
  /** Reverse-DNS id; `alpha2.` is reserved for first-party plugins. */
  readonly id: string;
  /** The output contract's version. */
  readonly version: number;
  readonly input:
    | {
        readonly media: "video";
        readonly from: readonly ("source" | "timeline")[];
        readonly format: "rgba8" | "luma8";
        readonly max_size?: number;
      }
    | {
        readonly media: "audio";
        readonly from: readonly ("source" | "timeline")[];
        readonly format: "f32";
        readonly sample_rate?: number;
        readonly channels?: "mono" | "source";
        readonly block_frames?: number;
      };
  /**
   * JSON Schema of the request's `params`; checked before the request is sent. Its interface
   * annotations (`title`, `description`, `default`, `x-alpha2-*`) are not checked.
   */
  readonly params_schema?: unknown;
  readonly outputs: readonly OutputSpec[];
  /** Compute backend the plugin recommends, when it has one. */
  readonly recommended_backend?: BackendRecommendation;
}

/** What an extractor reads and emits; the same object `describe()` returns on every surface. */
export interface ExtractorDescriptor extends PluginDescriptor {
  readonly outputs: readonly DataOutputSpec[];
}

/** What a processor reads and emits; the same object `describe()` returns on every surface. */
export interface ProcessorDescriptor extends PluginDescriptor {
  readonly outputs: readonly (AudioOutputSpec | VideoMatteOutputSpec)[];
}

/** Input selection shared by extractor and processor runs. */
export type PluginRunInput = ExtractRun["input"];

/** One processor run: params, the input read, and optional output name subset. */
export interface ProcessRun {
  readonly params?: Readonly<Record<string, unknown>>;
  readonly input: PluginRunInput;
  /** Output names to collect; defaults to every output the descriptor declares. */
  readonly outputs?: readonly string[];
}

/** One run: the descriptor's id and version, its params, the input read and the data set ids. */
export interface ExtractRun {
  readonly extractor: string;
  readonly version: number;
  readonly params?: Readonly<Record<string, unknown>>;
  readonly input: {
    readonly from: "source" | "timeline";
    readonly source_id?: string;
    /** Ticks on the input's clock. */
    readonly range: { readonly start: number; readonly end: number };
    readonly passes?: readonly {
      readonly start: number;
      readonly direction: "forward" | "backward";
    }[];
    readonly size?: number;
    readonly frame_rate?: { readonly num: number; readonly den: number };
    /** An audio stream's position among the source's; the default track when absent. */
    readonly stream?: number;
    readonly sample_rate?: number;
    readonly channels?: "mono" | "source";
    /** For timeline audio, the track or bus read in place of the master output. */
    readonly node?: AudioNodeRef;
    /** Where `node` is read: after its fader (`post_fader`, the default) or before it. */
    readonly tap?: "post_fader" | "pre_fader";
  };
  /** Output name to the id of the data set it becomes. */
  readonly outputs: Readonly<Record<string, string>>;
}

/**
 * What `begin` is told: the request's params, the range, passes, and the delivered video size or
 * audio layout.
 */
export interface ExtractContext {
  /** The request's `params`, which fit the descriptor's `params_schema`; `{}` without any. */
  readonly params: Readonly<Record<string, unknown>>;
  readonly range: { readonly start: number; readonly end: number };
  readonly passes: readonly {
    readonly start: number;
    readonly direction: "forward" | "backward";
  }[];
  readonly from: "source" | "timeline";
  readonly video: { readonly size: number; readonly format: string } | null;
  readonly audio: {
    readonly rate: number;
    readonly channels: "mono" | "source";
    readonly blockFrames: number;
  } | null;
}

/** A delivered frame: tightly packed `rgba8` (straight alpha, sRGB) or `luma8`. */
export interface ExtractFrame {
  /** Presentation time in ticks on the input's clock. */
  readonly time: number;
  readonly width: number;
  readonly height: number;
  readonly format: "rgba8" | "luma8";
  /** Owned by the call; copy what must outlive it. */
  readonly data: Uint8Array;
}

/** A delivered audio block: planar f32, channel after channel. */
export interface ExtractAudio {
  /** The first sample's time, in ticks (the tick at or before it). */
  readonly start: number;
  /** The first sample, at `rate` from the clock's zero. */
  readonly startSample: number;
  readonly frames: number;
  readonly rate: number;
  readonly channels: number;
  readonly samples: Float32Array;
}

/**
 * Where an extractor's values go; the host validates them as the session does. Times are integer
 * tick counts (numbers, not bigints) and values and scores finite; anything else throws.
 */
export interface ExtractEmitter {
  /** A sample of a `points`, `scalars` or `similarity` output; `null` marks a lost channel. */
  sample(
    output: string,
    time: number,
    values: readonly (number | null)[],
  ): void;
  word(
    output: string,
    start: number,
    end: number,
    text: string,
    speaker?: string,
  ): void;
  interval(
    output: string,
    start: number,
    end: number,
    label?: string,
    score?: number,
  ): void;
}

/** A client-side extractor. Every callback may return a promise; the host waits for it. */
export interface Extractor {
  describe(): ExtractorDescriptor;
  /** `options.signal` ends the run; work it cannot stop is left behind. */
  begin?(
    context: ExtractContext,
    options?: { readonly signal?: AbortSignal },
  ): void | Promise<void>;
  pass?(pass: {
    readonly pass: number;
    readonly direction: "forward" | "backward";
  }): void | Promise<void>;
  video?(frame: ExtractFrame, out: ExtractEmitter): void | Promise<void>;
  audio?(block: ExtractAudio, out: ExtractEmitter): void | Promise<void>;
  /** Whole-range work (speech recognition) belongs here and may emit anywhere in the range. */
  end?(out: ExtractEmitter): void | Promise<void>;
  /**
   * The plugin build that ran, as the data's `made_by.plugin` records it; read once the run has
   * ended. A plugin's extractor (`LoadedPlugin.extractor`) has it; an app's own has none.
   */
  madeByPlugin?(): MadeByPlugin;
}

/** Where a processor's derived media blocks and mask frames go. */
export interface ProcessEmitter {
  /** A planar `f32` audio block for an `audio` output. */
  audioBlock(
    output: string,
    startSample: number,
    frames: number,
    rate: number,
    channels: number,
    samples: Float32Array,
  ): void;
  /** A full-range `luma8` mask frame for a `video_matte` output. */
  maskFrame(
    output: string,
    time: number,
    width: number,
    height: number,
    format: number,
    data: Uint8Array,
  ): void;
}

/** A client-side media processor. Every callback may return a promise; the host waits for it. */
export interface Processor {
  describe(): ProcessorDescriptor;
  /** `options.signal` ends the run; work it cannot stop is left behind. */
  begin?(
    context: ExtractContext,
    options?: { readonly signal?: AbortSignal },
  ): void | Promise<void>;
  pass?(pass: {
    readonly pass: number;
    readonly direction: "forward" | "backward";
  }): void | Promise<void>;
  video?(frame: ExtractFrame, out: ProcessEmitter): void | Promise<void>;
  audio?(block: ExtractAudio, out: ProcessEmitter): void | Promise<void>;
  end?(out: ProcessEmitter): void | Promise<void>;
  /** The plugin build that ran, read once the run has ended. */
  madeByPlugin?(): MadeByPlugin;
}

/** Progress of a processor run, mirroring {@link ExtractProgress} with phase `"process"`. */
export interface ProcessProgress {
  readonly phase: "process";
  readonly stage: "begin" | "pass" | "end";
  readonly pass: number;
  readonly completed: number;
  readonly total: number | null;
  readonly covered: number;
  readonly span: number;
}

/**
 * Where an extraction is. `stage` is `begin` while the extractor's `begin` runs, `pass` while a
 * pass is read and `end` while its `end` runs; `pass` is the pass that concerns, the first
 * under `begin` and the last under `end`. `completed` of `total` deliveries are made; `total` is
 * `null` for source frames, whose count is not known ahead. `covered` of `span` ticks are read:
 * `span` is the part of the range the pass reads, and `covered` never decreases and reaches it
 * when the pass ends. `span` is 0 for a backward pass from the range's start.
 */
export interface ExtractProgress {
  readonly phase: "extract";
  readonly stage: "begin" | "pass" | "end";
  readonly pass: number;
  readonly completed: number;
  readonly total: number | null;
  readonly covered: number;
  readonly span: number;
}

/** How the browser decoded one source's video for an extraction. */
export interface ExtractSourceDecode {
  /** What the decoder was opened with: software, unless this browser's did not decode the source. */
  readonly hardwareAcceleration: "prefer-software" | "no-preference";
  /** Why software decoding was not used, when it was not. */
  readonly softwareRefusal?: string;
  /**
   * The first decoded frame's pixel format, `opaque` for one that states none, once a frame was
   * read. An SDR frame without planes is converted by the browser, so its values may differ by a
   * few codes from those of another browser or a native run.
   */
  readonly frameFormat?: string;
}

/** What an extraction returns: the data sets, ready to put in the project. */
export interface ExtractResult {
  /** Sorted by output name; pick a set by its `id`. */
  readonly dataSets: readonly DataSet[];
  readonly timings: Readonly<Record<string, number>>;
  /** In the browser: how each source whose frames were read was decoded, by source id. */
  readonly sourceDecode?: Readonly<Record<string, ExtractSourceDecode>>;
}

function text(value: unknown, what: string): string {
  if (typeof value !== "string")
    throw new TypeError(`${what} must be a string, not ${String(value)}`);
  return value;
}

function ticks(value: unknown, what: string): number {
  if (typeof value === "bigint")
    throw new TypeError(`${what} is a bigint; pass a number of ticks`);
  if (!Number.isSafeInteger(value))
    throw new TypeError(
      `${what} must be an integer tick count, not ${String(value)}`,
    );
  return value as number;
}

function finite(value: unknown, what: string): number {
  if (typeof value !== "number" || !Number.isFinite(value))
    throw new TypeError(
      `${what} must be a finite number, not ${String(value)}`,
    );
  return value;
}

/**
 * An emitter that keeps the emits, in the host protocol's JSON form. An emit the wire cannot
 * carry throws a `TypeError` naming it, which fails the step.
 */
export function collectEmits(): {
  emits: Record<string, unknown>[];
  out: ExtractEmitter;
} {
  const emits: Record<string, unknown>[] = [];
  return {
    emits,
    out: {
      sample(output, time, values) {
        const what = `sample "${String(output)}"`;
        emits.push({
          output: text(output, "an emit's output"),
          time: ticks(time, `${what}: time`),
          values: [...values].map((value, index) =>
            value === null ? null : finite(value, `${what}: values[${index}]`),
          ),
        });
      },
      word(output, start, end, words, speaker) {
        const what = `word "${String(output)}"`;
        emits.push({
          output: text(output, "an emit's output"),
          start: ticks(start, `${what}: start`),
          end: ticks(end, `${what}: end`),
          text: text(words, `${what}: text`),
          ...(speaker === undefined
            ? {}
            : { speaker: text(speaker, `${what}: speaker`) }),
        });
      },
      interval(output, start, end, label, score) {
        const what = `interval "${String(output)}"`;
        emits.push({
          output: text(output, "an emit's output"),
          start: ticks(start, `${what}: start`),
          end: ticks(end, `${what}: end`),
          ...(label === undefined
            ? {}
            : { label: text(label, `${what}: label`) }),
          ...(score === undefined
            ? {}
            : { score: finite(score, `${what}: score`) }),
        });
      },
    },
  };
}

/**
 * Where `value` breaks `schema`, as a path and reason, or `undefined`. Covers the JSON Schema
 * keywords descriptors use, which are `type`, `enum`, `const`, `properties`, `required`,
 * `additionalProperties`, `items`, `minItems`, `maxItems`, `minimum`, `maximum`, `minLength` and
 * `maxLength`; every other keyword, the interface annotations of `docs/plugin-abi.md` among them,
 * is ignored. The keywords mean what JSON Schema says, as in the Python client: lengths count code
 * points, only a value's own names count, and `enum` and `const` compare objects whatever their
 * key order.
 */
export function schemaProblem(
  schema: unknown,
  value: unknown,
  at = "params",
): string | undefined {
  if (typeof schema !== "object" || schema === null) return undefined;
  const rules = schema as Record<string, unknown>;
  const kind = (item: unknown): string =>
    item === null
      ? "null"
      : Array.isArray(item)
        ? "array"
        : Number.isInteger(item)
          ? "integer"
          : typeof item;
  if (rules.type !== undefined) {
    const types = Array.isArray(rules.type) ? rules.type : [rules.type];
    const actual = kind(value);
    const fits = types.some(
      (type) => type === actual || (type === "number" && actual === "integer"),
    );
    if (!fits) return `${at} must be ${types.join(" or ")}`;
  }
  const same = (a: unknown, b: unknown) => sortedJson(a) === sortedJson(b);
  if (
    Array.isArray(rules.enum) &&
    !rules.enum.some((item) => same(item, value))
  )
    return `${at} must be one of ${JSON.stringify(rules.enum)}`;
  if (Object.hasOwn(rules, "const") && !same(rules.const, value))
    return `${at} must be ${JSON.stringify(rules.const)}`;
  if (typeof value === "number") {
    if (typeof rules.minimum === "number" && value < rules.minimum)
      return `${at} must be at least ${rules.minimum}`;
    if (typeof rules.maximum === "number" && value > rules.maximum)
      return `${at} must be at most ${rules.maximum}`;
  }
  if (typeof value === "string") {
    const length = [...value].length;
    if (typeof rules.minLength === "number" && length < rules.minLength)
      return `${at} is too short`;
    if (typeof rules.maxLength === "number" && length > rules.maxLength)
      return `${at} is too long`;
  }
  if (Array.isArray(value)) {
    if (typeof rules.minItems === "number" && value.length < rules.minItems)
      return `${at} has too few items`;
    if (typeof rules.maxItems === "number" && value.length > rules.maxItems)
      return `${at} has too many items`;
    for (const [index, item] of value.entries()) {
      const problem = schemaProblem(rules.items, item, `${at}[${index}]`);
      if (problem !== undefined) return problem;
    }
  }
  if (typeof value === "object" && value !== null && !Array.isArray(value)) {
    const record = value as Record<string, unknown>;
    const properties = (rules.properties ?? {}) as Record<string, unknown>;
    for (const name of Array.isArray(rules.required) ? rules.required : []) {
      if (!Object.hasOwn(record, String(name)))
        return `${at}.${String(name)} is required`;
    }
    for (const [name, item] of Object.entries(record)) {
      if (Object.hasOwn(properties, name)) {
        const problem = schemaProblem(properties[name], item, `${at}.${name}`);
        if (problem !== undefined) return problem;
      } else if (rules.additionalProperties === false) {
        return `${at}.${name} is not allowed`;
      } else if (typeof rules.additionalProperties === "object") {
        const problem = schemaProblem(
          rules.additionalProperties,
          item,
          `${at}.${name}`,
        );
        if (problem !== undefined) return problem;
      }
    }
  }
  return undefined;
}

export function sortedJson(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(sortedJson).join(",")}]`;
  if (typeof value === "object" && value !== null)
    return `{${Object.keys(value)
      .sort()
      .map(
        (key) =>
          `${JSON.stringify(key)}:${sortedJson((value as Record<string, unknown>)[key])}`,
      )
      .join(",")}}`;
  return JSON.stringify(value);
}
