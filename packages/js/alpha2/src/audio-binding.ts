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

/** The part of `alpha2/wasm` that times encoded packets. */
export interface AudioPacketBinding extends Pick<
  AudioLayoutBinding,
  "audioSeekPreroll"
> {
  /**
   * Seconds by the codec's own framing, `undefined` when the packet does not parse. `codec` is
   * mediabunny's name or the container's codec ID.
   */
  audioPacketSeconds(
    codec: string,
    config: Uint8Array,
    sampleRate: number,
    channels: number,
    packet: Uint8Array,
  ): number | undefined;
}

/** The part of `alpha2/wasm` the audio adapter parses layouts, times packets and resamples with. */
export type AudioDecoderBinding = AudioResamplerBinding &
  AudioPacketBinding &
  AudioLayoutBinding;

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
