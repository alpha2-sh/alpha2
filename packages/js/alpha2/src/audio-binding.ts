import type { AudioLayoutBinding } from "./audio-layout.js";
import type { RangeReader } from "./media.js";

/** Media to read: a `Blob`, bytes, or a {@link RangeReader} read by byte range. */
export type MediabunnyInput =
  Blob | ArrayBuffer | ArrayBufferView | RangeReader;

/** The part of `alpha2/wasm` the audio adapter resamples with. */
export interface AudioResamplerBinding {
  readonly AudioResampler: new (
    sourceRate: number,
    targetRate: number,
  ) => AudioResampler;
}

/** The part of `alpha2/wasm` the audio adapter parses layouts and resamples with. */
export type AudioDecoderBinding = AudioResamplerBinding & AudioLayoutBinding;

/**
 * One `alpha2/wasm` `AudioResampler`. Source positions are at the source rate, outputs at the
 * project rate.
 */
export interface AudioResampler {
  sourceStart(targetStart: number): number;
  sourceEnd(targetEnd: number): number;
  targetAtOrAfter(source: number): number;
  /** The source is silent outside `input`. */
  resample(
    input: Float32Array,
    inputStart: number,
    targetStart: number,
    frames: number,
  ): Float32Array;
  free?(): void;
}
