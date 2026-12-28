import {
  MAX_AUDIO_CHANNELS,
  MAX_DATA_CHANNELS,
  MAX_DATA_LABEL_BYTES,
} from "./generated/project-schema.js";
import { PluginError } from "./plugin-manifest.js";

/** `format` of a `mask_frame` record: one byte per pixel, full range `0..=255`. */
export const MASK_FORMAT_LUMA8 = 0;

/** Mirrors `alpha2_plugin_abi::records::DEFAULT_MAX_AUDIO_FRAMES`. */
export const DEFAULT_MAX_AUDIO_FRAMES = 65_536;
/** Mirrors `alpha2_plugin_abi::records::DEFAULT_MAX_AUDIO_CHANNELS`, the engine's channel limit. */
export const DEFAULT_MAX_AUDIO_CHANNELS = MAX_AUDIO_CHANNELS;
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
const MAX_SAMPLE_VALUES = MAX_DATA_CHANNELS * 4;
const MAX_CALL_EMIT_BYTES = 256 * 1024 * 1024;

const RECORD_KINDS: readonly (PluginRecord["kind"] | undefined)[] = [
  undefined,
  "sample",
  "word",
  "interval",
  "audio_block",
  "mask_frame",
];

const FIELDS_END_EARLY: Readonly<Record<PluginRecord["kind"], string>> = {
  sample: "the sample's fields end early",
  word: "the word's fields end early",
  interval: "the interval's fields end early",
  audio_block: "the audio block's fields end early",
  mask_frame: "the mask frame's fields end early",
};

interface RecordHeader {
  readonly kind: PluginRecord["kind"];
  readonly output: number;
  readonly bodyBytes: number;
}

/** Reads a whole batch; throws a reason for the first record that does not read. */
export function decodeRecords(
  batch: Uint8Array,
  limits: DecodeRecordLimits = {},
): PluginRecord[] {
  return readBatch(batch, limits, () => undefined);
}

function readBatch(
  batch: Uint8Array,
  limits: DecodeRecordLimits,
  admit: (header: RecordHeader) => void,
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
    const kind = RECORD_KINDS[tag] ?? fail("unknown record tag");
    admit({ kind, output, bodyBytes: size });
    let cursor = start;
    const need = (count: number): number => {
      if (cursor + count > end) fail(FIELDS_END_EARLY[kind]);
      const from = cursor;
      cursor += count;
      return from;
    };
    const i64 = (): number => Number(view.getBigInt64(need(8), true));
    const u32 = (): number => view.getUint32(need(4), true);
    const f32 = (): number => view.getFloat32(need(4), true);
    const string = (length: number): string | undefined => {
      if (length === ABSENT) return undefined;
      if (length > MAX_DATA_LABEL_BYTES)
        fail("a text is longer than the host takes");
      if (length > end - cursor) fail("a text runs past the body");
      const from = need(length);
      try {
        return text.decode(batch.subarray(from, from + length));
      } catch {
        return fail("a text is not UTF-8");
      }
    };
    if (kind === "sample") {
      const time = i64();
      const count = u32();
      if (count > MAX_SAMPLE_VALUES)
        fail("a sample has more values than the host takes");
      if (count > (end - cursor) / 4) fail(FIELDS_END_EARLY.sample);
      const masks = Array.from({ length: Math.ceil(count / 32) }, u32);
      const values = Array.from({ length: count }, (_, value) => {
        const read = f32();
        if (((masks[Math.floor(value / 32)] ?? 0) >>> (value % 32)) & 1)
          return null;
        return Number.isFinite(read)
          ? read
          : fail(`value ${value} is not finite`);
      });
      if (count % 32 !== 0 && (masks.at(-1) ?? 0) >>> (count % 32) !== 0)
        fail("a lost mask marks a value past the count");
      records.push({ kind: "sample", output, time, values });
    } else if (kind === "word") {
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
    } else if (kind === "interval") {
      const startTick = i64();
      const endTick = i64();
      const flags = u32();
      const score = f32();
      const labelLength = u32();
      if (flags > 1) fail("unknown interval flags");
      const label = string(labelLength);
      if (flags === 1 && !Number.isFinite(score))
        fail("the score is not finite");
      records.push({
        kind: "interval",
        output,
        start: startTick,
        end: endTick,
        ...(label === undefined ? {} : { label }),
        ...(flags === 1 ? { score } : {}),
      });
    } else if (kind === "audio_block") {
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
      if (totalSamples > availableSamples) fail(FIELDS_END_EARLY.audio_block);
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
    } else {
      const time = i64();
      const width = u32();
      const height = u32();
      const format = u32();
      if (format !== MASK_FORMAT_LUMA8) fail("unknown mask frame format");
      const pixels = BigInt(width) * BigInt(height);
      if (pixels > BigInt(maxMaskPixels))
        fail("a mask frame has more pixels than the host takes");
      const length = Number(pixels);
      if (pixels > BigInt(end - cursor)) fail(FIELDS_END_EARLY.mask_frame);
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
    }
    if (cursor !== end) fail("the body is longer than its fields");
    at = end;
  }
  return records;
}

export interface OutputCap {
  readonly name: string;
  readonly items: number;
  readonly kind: "sample" | "word" | "interval" | "audio" | "video_matte";
}

const RECORD_OF_OUTPUT: Readonly<
  Record<OutputCap["kind"], PluginRecord["kind"]>
> = {
  sample: "sample",
  word: "word",
  interval: "interval",
  audio: "audio_block",
  video_matte: "mask_frame",
};

export interface CallEmits {
  readonly records: readonly PluginRecord[];
  readonly refusal?: PluginError;
}

/** Takes the batches a plugin call emits, each whole or not at all, until one is refused. */
export class EmitCollector {
  readonly #caps: readonly OutputCap[];
  readonly #byteBudget: number;
  #records: PluginRecord[] = [];
  #counts: number[] = [];
  #bytes = 0;
  #refusal: PluginError | undefined;

  constructor(caps: readonly OutputCap[], byteBudget = MAX_CALL_EMIT_BYTES) {
    this.#caps = caps;
    this.#byteBudget = byteBudget;
  }

  /** The ABI's status for `batch`, `undefined` lying outside the module's memory. */
  emit(batch: Uint8Array | undefined): 0 | 1 {
    if (this.#refusal !== undefined) return 1;
    const counts = [...this.#counts];
    let bytes = this.#bytes;
    try {
      if (batch === undefined)
        throw refused("the records lie outside the module's memory");
      const records = readBatch(batch, {}, ({ kind, output, bodyBytes }) => {
        const cap = this.#caps[output];
        if (cap === undefined)
          throw refused(
            `the plugin emitted to output ${output}, which it does not declare`,
          );
        if (RECORD_OF_OUTPUT[cap.kind] !== kind)
          throw refused(
            `the plugin emitted an incompatible record to ${cap.kind} output ${cap.name}`,
          );
        const count = (counts[output] ?? 0) + 1;
        if (count > cap.items)
          throw refused(
            `the plugin emitted more than ${cap.items} items to output ${cap.name} in one call`,
          );
        counts[output] = count;
        bytes += bodyBytes;
        if (bytes > this.#byteBudget)
          throw refused(
            `the plugin emitted more than ${this.#byteBudget} bytes in one call`,
          );
      });
      for (const record of records) this.#records.push(record);
    } catch (error) {
      this.#refusal =
        error instanceof PluginError ? error : refused(String(error));
      return 1;
    }
    this.#counts = counts;
    this.#bytes = bytes;
    return 0;
  }

  get refused(): boolean {
    return this.#refusal !== undefined;
  }

  take(): CallEmits {
    const records = this.#records;
    const refusal = this.#refusal;
    this.#records = [];
    this.#counts = [];
    this.#bytes = 0;
    this.#refusal = undefined;
    return { records, ...(refusal === undefined ? {} : { refusal }) };
  }
}

function refused(reason: string): PluginError {
  return new PluginError("INVALID_EMIT", reason);
}
