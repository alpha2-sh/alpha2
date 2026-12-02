import type { PcmAudioCodec } from "./containers.js";

/** Bytes one sample of `codec` takes. */
export function pcmSampleBytes(codec: PcmAudioCodec): 2 | 3 | 4 {
  if (codec === "pcm-s16") return 2;
  return codec === "pcm-s24" ? 3 : 4;
}

/**
 * The signed `bits`-bit integer a float sample is stored as, matching the engine's `pcm_integer`:
 * `sample * 2^(bits - 1)` rounded to the nearest integer, a tie to the even one, and clamped to the
 * type's range. No dither. A NaN is zero.
 */
export function pcmInteger(sample: number, bits: 16 | 24): number {
  if (Number.isNaN(sample)) return 0;
  const fullScale = 2 ** (bits - 1);
  // A power of two times a 32-bit float is exact in a double.
  const scaled = Math.fround(sample) * fullScale;
  const floor = Math.floor(scaled);
  const above = scaled - floor;
  const rounded =
    above > 0.5 || (above === 0.5 && floor % 2 !== 0) ? floor + 1 : floor;
  const clamped = Math.min(fullScale - 1, Math.max(-fullScale, rounded));
  return clamped === 0 ? 0 : clamped;
}

/**
 * `frames` frames of `channels`, interleaved little-endian in `codec`: the bytes of a WAVE file's
 * `data` chunk. Float samples are stored as they are, integer ones by {@link pcmInteger}.
 *
 * @throws RangeError When a channel holds fewer than `frames` samples.
 */
export function interleavePcm(
  codec: PcmAudioCodec,
  channels: readonly Float32Array[],
  frames: number,
): Uint8Array {
  if (channels.some((channel) => channel.length < frames))
    throw new RangeError("an audio channel is shorter than the block");
  const width = pcmSampleBytes(codec);
  const bytes = new Uint8Array(frames * channels.length * width);
  const view = new DataView(bytes.buffer);
  let offset = 0;
  for (let frame = 0; frame < frames; frame++) {
    for (const channel of channels) {
      const sample = channel[frame] ?? 0;
      if (codec === "pcm-f32") view.setFloat32(offset, sample, true);
      else if (codec === "pcm-s16")
        view.setInt16(offset, pcmInteger(sample, 16), true);
      else {
        const integer = pcmInteger(sample, 24);
        view.setUint16(offset, integer & 0xffff, true);
        view.setInt8(offset + 2, integer >> 16);
      }
      offset += width;
    }
  }
  return bytes;
}
