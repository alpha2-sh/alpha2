import { PluginError } from "./plugin-manifest.js";
import { Sha256 } from "./sha256.js";

const WAV_HEADER_BYTES = 44;
const WAV_EXTENSIBLE_HEADER_BYTES = 68;
const WAVE_FORMAT_IEEE_FLOAT = 3;
const WAVE_FORMAT_EXTENSIBLE = 0xfffe;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT = [
  0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00,
  0x38, 0x9b, 0x71,
];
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
  /** First sample index of the WAV output; leading gaps before the first block are zero-filled. */
  readonly originSample?: number;
  /** Maximum total frames in the WAV output, bounding in-memory silence and sample storage. */
  readonly maxFrames?: number;
  /** Maximum total WAV size in bytes, at most 4 GiB (`0xffff_ffff`). */
  readonly maxBytes?: number;
  /** `WAVEFORMATEXTENSIBLE` channel mask, 0 for speakers it cannot name; without one the header is plain. */
  readonly channelMask?: number;
  /** The planes of a block in the order a frame holds them; in their own order without it. */
  readonly planeOrder?: readonly number[];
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

function wavHeaderBytes(channelMask: number | undefined): number {
  return channelMask === undefined
    ? WAV_HEADER_BYTES
    : WAV_EXTENSIBLE_HEADER_BYTES;
}

function wavHeader(
  sampleRate: number,
  channels: number,
  dataBytes: number,
  channelMask: number | undefined,
): Uint8Array<ArrayBuffer> {
  const headerBytes = wavHeaderBytes(channelMask);
  const extensible = channelMask !== undefined;
  const bytes = new Uint8Array(headerBytes);
  const view = new DataView(bytes.buffer);
  const blockAlign = channels * 4;
  writeAscii(bytes, 0, "RIFF");
  view.setUint32(4, headerBytes - 8 + dataBytes, true);
  writeAscii(bytes, 8, "WAVEfmt ");
  view.setUint32(16, extensible ? 40 : 16, true);
  view.setUint16(
    20,
    extensible ? WAVE_FORMAT_EXTENSIBLE : WAVE_FORMAT_IEEE_FLOAT,
    true,
  );
  view.setUint16(22, channels, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * blockAlign, true);
  view.setUint16(32, blockAlign, true);
  view.setUint16(34, 32, true);
  if (extensible) {
    view.setUint16(36, 22, true);
    view.setUint16(38, 32, true);
    view.setUint32(40, channelMask, true);
    bytes.set(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, 44);
  }
  writeAscii(bytes, headerBytes - 8, "data");
  view.setUint32(headerBytes - 4, dataBytes, true);
  return bytes;
}

/**
 * Accumulates validated planar `f32` audio blocks into a 32-bit IEEE float RIFF WAVE `Blob`,
 * padding leading and interior gaps with silence from `originSample` within `maxFrames` and the
 * 4 GiB RIFF cap.
 */
export class AudioWavWriter {
  readonly #maxFrames: number | undefined;
  readonly #maxBytes: number;
  readonly #channelMask: number | undefined;
  readonly #planeOrder: readonly number[] | undefined;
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
    this.#channelMask = options.channelMask;
    this.#planeOrder = options.planeOrder;
    if (options.originSample !== undefined) {
      if (
        !Number.isSafeInteger(options.originSample) ||
        options.originSample < 0
      )
        throw new RangeError("originSample must be a non-negative integer");
      this.#nextSample = options.originSample;
    }
    if (options.maxFrames !== undefined) {
      if (!Number.isSafeInteger(options.maxFrames) || options.maxFrames < 0)
        throw new RangeError("maxFrames must be a non-negative integer");
      this.#maxFrames = options.maxFrames;
    }
  }

  /** Appends one planar `f32` block; throws {@link PluginError} on cap overflow or closed state. */
  writeBlock(block: AudioWavBlock): void {
    if (this.#finished)
      throw new PluginError("INVALID_EMIT", "audio writer is already finished");
    const { startSample, frames, rate, channels, samples } = block;
    const planeOrder =
      this.#planeOrder ?? Array.from({ length: channels }, (_, plane) => plane);
    this.#sampleRate ??= rate;
    this.#channels ??= channels;
    this.#nextSample ??= startSample;
    const gap = startSample - this.#nextSample;
    if (gap < 0)
      throw new PluginError(
        "INVALID_EMIT",
        `audio block startSample ${startSample} overlaps previous end ${this.#nextSample}`,
      );
    if (
      this.#maxFrames !== undefined &&
      this.#frames + gap + frames > this.#maxFrames
    )
      throw new PluginError(
        "RESOURCE_LIMIT",
        `audio WAV output exceeds the ${this.#maxFrames}-frame limit`,
      );
    const gapBytes = gap * channels * 4;
    const blockBytes = frames * channels * 4;
    if (
      wavHeaderBytes(this.#channelMask) +
        this.#dataBytes +
        gapBytes +
        blockBytes >
      this.#maxBytes
    )
      throw new PluginError(
        "RESOURCE_LIMIT",
        `audio WAV output exceeds the ${this.#maxBytes}-byte limit`,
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
        for (const plane of planeOrder) {
          view.setFloat32(offset, samples[plane * frames + frame] ?? 0, true);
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
    if (
      this.#sampleRate === undefined ||
      this.#channels === undefined ||
      this.#frames === 0
    )
      throw new PluginError(
        "EXTRACTOR_FAILED",
        "audio processor emitted no audio blocks",
      );
    this.#finished = true;
    const header = wavHeader(
      this.#sampleRate,
      this.#channels,
      this.#dataBytes,
      this.#channelMask,
    );
    const digest = new Sha256();
    digest.update(header);
    for (const chunk of this.#chunks) digest.update(chunk);
    const blob = new Blob([header, ...this.#chunks], { type: "audio/wav" });
    return {
      blob,
      sha256: digest.hex(),
      bytes: header.byteLength + this.#dataBytes,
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
