import {
  MAX_SAMPLE_RATE,
  MIN_SAMPLE_RATE,
} from "./generated/project-schema.js";
import { PluginError } from "./plugin-manifest.js";
import { DEFAULT_MAX_AUDIO_CHANNELS } from "./plugins.js";
import { Sha256 } from "./sha256.js";

const WAV_HEADER_BYTES = 44;
const WAVE_FORMAT_IEEE_FLOAT = 3;
const RIFF_MAX_BYTES = 0xffff_ffff;

/** Maximum PCM payload bytes that fit inside a 32-bit RIFF WAVE file. */
export const MAX_RIFF_WAV_DATA_BYTES = RIFF_MAX_BYTES - WAV_HEADER_BYTES;

/** Keyframe interval used by derived matte video writers for responsive scrubbing. */
export const MATTE_KEYFRAME_INTERVAL = 15;

/** One planar `f32` audio block accepted by {@link AudioWavWriter}. */
export interface AudioWavBlock {
  readonly startSample: number;
  readonly frames: number;
  readonly rate: number;
  readonly channels: number;
  readonly samples: Float32Array;
}

/** Configuration for {@link AudioWavWriter}. */
export interface AudioWavWriterOptions {
  /** Expected sample rate in Hz; blocks with another rate are refused. */
  readonly sampleRate?: number;
  /** Expected channel count; blocks with another count are refused. */
  readonly channels?: number;
  /** Maximum total WAV size in bytes, at most 4 GiB (`0xffff_ffff`). */
  readonly maxBytes?: number;
}

/** Finalized 32-bit IEEE float RIFF WAVE output. */
export interface AudioWavResult {
  readonly blob: Blob;
  readonly sha256: string;
  readonly bytes: number;
  readonly sampleRate: number;
  readonly channels: number;
  readonly frames: number;
}

function writeAscii(view: Uint8Array, offset: number, text: string): void {
  for (let index = 0; index < text.length; index += 1)
    view[offset + index] = text.charCodeAt(index);
}

function wavHeader(
  sampleRate: number,
  channels: number,
  dataBytes: number,
): Uint8Array<ArrayBuffer> {
  const bytes = new Uint8Array(WAV_HEADER_BYTES);
  const view = new DataView(bytes.buffer);
  const blockAlign = channels * 4;
  writeAscii(bytes, 0, "RIFF");
  view.setUint32(4, 36 + dataBytes, true);
  writeAscii(bytes, 8, "WAVEfmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, WAVE_FORMAT_IEEE_FLOAT, true);
  view.setUint16(22, channels, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * blockAlign, true);
  view.setUint16(32, blockAlign, true);
  view.setUint16(34, 32, true);
  writeAscii(bytes, 36, "data");
  view.setUint32(40, dataBytes, true);
  return bytes;
}

/**
 * Accumulates planar `f32` audio blocks into a 32-bit IEEE float RIFF WAVE `Blob`, enforcing
 * monotonic non-overlapping `startSample`, constant rate and channels, finite samples, and the
 * 4 GiB RIFF cap.
 */
export class AudioWavWriter {
  readonly #maxBytes: number;
  readonly #chunks: Uint8Array<ArrayBuffer>[] = [];
  #sampleRate: number | undefined;
  #channels: number | undefined;
  #nextSample: number | undefined;
  #frames = 0;
  #dataBytes = 0;
  #finished = false;

  constructor(options: AudioWavWriterOptions = {}) {
    const maxBytes = options.maxBytes ?? RIFF_MAX_BYTES;
    if (
      !Number.isSafeInteger(maxBytes) ||
      maxBytes < WAV_HEADER_BYTES ||
      maxBytes > RIFF_MAX_BYTES
    )
      throw new RangeError(
        `maxBytes must be an integer from ${WAV_HEADER_BYTES} to ${RIFF_MAX_BYTES}`,
      );
    this.#maxBytes = maxBytes;
    if (options.sampleRate !== undefined) {
      if (
        !Number.isSafeInteger(options.sampleRate) ||
        options.sampleRate < MIN_SAMPLE_RATE ||
        options.sampleRate > MAX_SAMPLE_RATE
      )
        throw new RangeError("sampleRate out of range");
      this.#sampleRate = options.sampleRate;
    }
    if (options.channels !== undefined) {
      if (
        !Number.isSafeInteger(options.channels) ||
        options.channels < 1 ||
        options.channels > DEFAULT_MAX_AUDIO_CHANNELS
      )
        throw new RangeError("channels out of range");
      this.#channels = options.channels;
    }
  }

  /** Appends one planar `f32` block, throwing {@link PluginError} on invalid emits or cap overflow. */
  writeBlock(block: AudioWavBlock): void {
    if (this.#finished)
      throw new PluginError("INVALID_EMIT", "audio writer is already finished");
    const { startSample, frames, rate, channels, samples } = block;
    if (!Number.isSafeInteger(startSample) || startSample < 0)
      throw new PluginError(
        "INVALID_EMIT",
        "audio block startSample must be a non-negative integer",
      );
    if (!Number.isSafeInteger(frames) || frames < 0)
      throw new PluginError(
        "INVALID_EMIT",
        "audio block frames must be a non-negative integer",
      );
    if (
      !Number.isSafeInteger(rate) ||
      rate < MIN_SAMPLE_RATE ||
      rate > MAX_SAMPLE_RATE
    )
      throw new PluginError(
        "INVALID_EMIT",
        `audio block rate ${rate} is invalid`,
      );
    if (
      !Number.isSafeInteger(channels) ||
      channels < 1 ||
      channels > DEFAULT_MAX_AUDIO_CHANNELS
    )
      throw new PluginError(
        "INVALID_EMIT",
        `audio block channels ${channels} is invalid`,
      );
    if (samples.length !== frames * channels)
      throw new PluginError(
        "INVALID_EMIT",
        `audio block sample count ${samples.length} does not equal ${frames} * ${channels}`,
      );
    if (this.#sampleRate === undefined) this.#sampleRate = rate;
    else if (this.#sampleRate !== rate)
      throw new PluginError(
        "INVALID_EMIT",
        `audio block rate ${rate} differs from expected ${this.#sampleRate}`,
      );
    if (this.#channels === undefined) this.#channels = channels;
    else if (this.#channels !== channels)
      throw new PluginError(
        "INVALID_EMIT",
        `audio block channels ${channels} differs from expected ${this.#channels}`,
      );
    if (this.#nextSample === undefined) this.#nextSample = startSample;
    else if (startSample < this.#nextSample)
      throw new PluginError(
        "INVALID_EMIT",
        `audio block startSample ${startSample} overlaps previous end ${this.#nextSample}`,
      );
    const gap = startSample - this.#nextSample;
    const gapBytes = gap * channels * 4;
    const blockBytes = frames * channels * 4;
    if (
      WAV_HEADER_BYTES + this.#dataBytes + gapBytes + blockBytes >
      this.#maxBytes
    )
      throw new PluginError(
        "RESOURCE_LIMIT",
        `audio WAV output exceeds the ${this.#maxBytes}-byte limit`,
      );
    for (let index = 0; index < samples.length; index += 1)
      if (!Number.isFinite(samples[index]))
        throw new PluginError(
          "INVALID_EMIT",
          `audio block sample ${index} is not finite`,
        );
    if (gapBytes > 0) {
      this.#chunks.push(new Uint8Array(gapBytes));
      this.#dataBytes += gapBytes;
      this.#frames += gap;
    }
    if (blockBytes > 0) {
      const interleaved = new Uint8Array(blockBytes);
      const view = new DataView(interleaved.buffer);
      let offset = 0;
      for (let frame = 0; frame < frames; frame += 1) {
        for (let channel = 0; channel < channels; channel += 1) {
          view.setFloat32(offset, samples[channel * frames + frame] ?? 0, true);
          offset += 4;
        }
      }
      this.#chunks.push(interleaved);
      this.#dataBytes += blockBytes;
      this.#frames += frames;
    }
    this.#nextSample = startSample + frames;
  }

  /** Finalizes the RIFF WAVE header, computes SHA-256, and returns the `Blob` metadata. */
  finish(): AudioWavResult {
    if (this.#finished)
      throw new PluginError("INVALID_EMIT", "audio writer is already finished");
    if (this.#sampleRate === undefined || this.#channels === undefined)
      throw new PluginError(
        "INVALID_EMIT",
        "audio processor emitted no audio blocks",
      );
    this.#finished = true;
    const header = wavHeader(this.#sampleRate, this.#channels, this.#dataBytes);
    const digest = new Sha256();
    digest.update(header);
    for (const chunk of this.#chunks) digest.update(chunk);
    const blob = new Blob([header, ...this.#chunks], { type: "audio/wav" });
    return {
      blob,
      sha256: digest.hex(),
      bytes: WAV_HEADER_BYTES + this.#dataBytes,
      sampleRate: this.#sampleRate,
      channels: this.#channels,
      frames: this.#frames,
    };
  }
}

/** Encodes `blocks` into a single 32-bit IEEE float RIFF WAVE `Blob` with SHA-256 metadata. */
export function encodeFloat32WavBlob(
  blocks: Iterable<AudioWavBlock>,
  options?: AudioWavWriterOptions,
): AudioWavResult {
  const writer = new AudioWavWriter(options);
  for (const block of blocks) writer.writeBlock(block);
  return writer.finish();
}

/** Packed full-range `I420` buffer for one `luma8` matte frame. */
export interface PackedMatteI420 {
  readonly data: Uint8Array<ArrayBuffer>;
  readonly codedWidth: number;
  readonly codedHeight: number;
}

/**
 * Packs a tightly packed full-range `luma8` (`0..=255`) matte into `I420` (`Y = luma8`,
 * `U = 128`, `V = 128`). Odd dimensions are edge-replicated to even coded dimensions for 4:2:0
 * encoders.
 */
export function packLuma8ToI420(
  luma: Uint8Array,
  width: number,
  height: number,
): PackedMatteI420 {
  if (
    !Number.isSafeInteger(width) ||
    width < 1 ||
    !Number.isSafeInteger(height) ||
    height < 1
  )
    throw new PluginError(
      "INVALID_EMIT",
      `mask frame size ${width}x${height} must be positive integers`,
    );
  if (luma.byteLength !== width * height)
    throw new PluginError(
      "INVALID_EMIT",
      `mask frame byte count ${luma.byteLength} does not equal ${width} * ${height}`,
    );
  const codedWidth = width + (width & 1);
  const codedHeight = height + (height & 1);
  const ySize = codedWidth * codedHeight;
  const chromaSize = (codedWidth / 2) * (codedHeight / 2);
  const data = new Uint8Array(ySize + chromaSize * 2);
  if (codedWidth === width && codedHeight === height) {
    data.set(luma, 0);
  } else {
    for (let y = 0; y < height; y += 1) {
      const srcRow = y * width;
      const dstRow = y * codedWidth;
      data.set(luma.subarray(srcRow, srcRow + width), dstRow);
      if (codedWidth > width)
        data[dstRow + width] = luma[srcRow + width - 1] ?? 0;
    }
    if (codedHeight > height) {
      const lastRow = (height - 1) * codedWidth;
      data.copyWithin(height * codedWidth, lastRow, lastRow + codedWidth);
    }
  }
  data.fill(128, ySize);
  return { data, codedWidth, codedHeight };
}

/**
 * Builds the WebCodecs `VideoFrameBufferInit` for a packed full-range `luma8` matte frame,
 * tagging BT.709 full range (`fullRange: true`) so `0` decodes to `0.0` and `255` to `1.0`.
 */
export function matteVideoFrameInit(
  width: number,
  height: number,
  timestampMicroseconds: number,
  durationMicroseconds?: number,
): VideoFrameBufferInit {
  const codedWidth = width + (width & 1);
  const codedHeight = height + (height & 1);
  return {
    format: "I420",
    codedWidth,
    codedHeight,
    timestamp: timestampMicroseconds,
    ...(durationMicroseconds === undefined
      ? {}
      : { duration: durationMicroseconds }),
    ...(codedWidth !== width || codedHeight !== height
      ? { visibleRect: { x: 0, y: 0, width, height } }
      : {}),
    colorSpace: {
      primaries: "bt709",
      transfer: "iec61966-2-1",
      matrix: "bt709",
      fullRange: true,
    },
  };
}
