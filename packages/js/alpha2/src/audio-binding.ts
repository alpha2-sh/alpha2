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

/** The part of `alpha2/wasm` the audio adapter places decoded sound with. */
export interface AudioPlacesBinding {
  readonly AudioPlaces: {
    new (
      codec: string,
      config: Uint8Array,
      sampleRate: number,
      channels: number,
      timeResolution: number,
    ): AudioPlaces;
    /** Whether a track with these first packet times needs its places; else the times are exact. */
    mayRound(
      times: Float64Array,
      timeResolution: number,
      sampleRate: number,
    ): boolean;
  };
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

/** The part of `alpha2/wasm` the audio adapter parses layouts, times packets, places and resamples with. */
export type AudioDecoderBinding = AudioResamplerBinding &
  AudioPlacesBinding &
  AudioPacketBinding &
  AudioLayoutBinding;

/**
 * One `alpha2/wasm` `AudioPlaces`: where the first sound decoded after a seek starts, by the rule
 * native hosts use. Packet times are whole units of `1 / timeResolution` seconds.
 */
export interface AudioPlaces {
  push(time: number, packet: Uint8Array): void;
  scans(): boolean;
  open(): void;
  restart(): void;
  /** Seconds of packets before its target that a seek reads to find its place. */
  seekReach(): number;
  place(at: number, frames: number, time: number): number;
  free?(): void;
}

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
