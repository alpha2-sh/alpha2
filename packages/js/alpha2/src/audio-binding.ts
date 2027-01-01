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
    /**
     * Whether a track with these first packet times needs its places; else the times are exact.
     * `packetFrames` is how many samples each of them holds, empty when unknown.
     */
    mayRound(
      times: Float64Array,
      packetFrames: Uint32Array,
      timeResolution: number,
      sampleRate: number,
    ): boolean;
  };
  readonly SoundStretches: new (
    sampleRate: number,
    channels: number,
  ) => SoundStretches;
  readonly SoundDrift: new (
    sampleRate: number,
    timeResolution: number,
  ) => SoundDrift;
  /**
   * `samples`, one plane after another, moved by `by` samples in a short crossfade at their start:
   * later, and longer by as many, or earlier and shorter.
   */
  shiftSound(
    samples: Float32Array,
    channels: number,
    by: number,
    sampleRate: number,
  ): Float32Array;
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
  /** Seconds of packets before `target`, in seconds, that a seek to it reads to find its place. */
  seekReach(target: number): number;
  /** Whether {@link SoundStretches} places the track's sound, not {@link AudioPlaces.place}. */
  isUneven(): boolean;
  place(at: number, frames: number, time: number): number;
  free?(): void;
}

/** Sound at its place in the source, in samples. */
export interface PlacedStretch {
  readonly at: number;
  /** One plane after another. */
  samples(): Float32Array;
  free?(): void;
}

/**
 * One `alpha2/wasm` `SoundStretches`: places sound whose packet times run away from its sample
 * count. Times are whole samples, and planes follow one another.
 */
export interface SoundStretches {
  push(time: number, samples: Float32Array): PlacedStretch | undefined;
  finish(): PlacedStretch | undefined;
  free?(): void;
}

/**
 * One `alpha2/wasm` `SoundDrift`: how far a track's packet times have moved from its sample count.
 * Times are whole units of `1 / timeResolution` seconds, `ahead` whole samples.
 */
export interface SoundDrift {
  /** By how many samples the packet's `frames` samples move now, often 0. */
  due(time: number, ahead: number, frames: number): number;
  restart(): void;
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
