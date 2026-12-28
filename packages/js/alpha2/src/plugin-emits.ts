import { MAX_AUDIO_CHANNELS } from "./generated/project-schema.js";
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
