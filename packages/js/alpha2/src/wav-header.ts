import type { PcmAudioCodec } from "./containers.js";
import { pcmSampleBytes } from "./pcm.js";

export const RIFF_MAX_BYTES = 0xffff_ffff;

const PLAIN_HEADER_BYTES = 44;
const EXTENSIBLE_HEADER_BYTES = 68;
const FACT_BYTES = 12;
const WAVE_FORMAT_PCM = 1;
const WAVE_FORMAT_IEEE_FLOAT = 3;
const WAVE_FORMAT_EXTENSIBLE = 0xfffe;
const MASK_MONO = 0x4;
const MASK_STEREO = 0x3;
const KSDATAFORMAT_SUBTYPE_TAIL = [
  0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b,
  0x71,
];
const DEFAULT_CHANNEL_MASKS: Readonly<Record<number, number>> = {
  1: MASK_MONO,
  2: MASK_STEREO,
  3: 0xb,
  4: 0x107,
  5: 0x37,
  6: 0x3f,
  7: 0x70f,
  8: 0x63f,
  10: 0x2_d60f,
  12: 0x2_d63f,
  14: 0x2_d6ff,
};

export interface WavShape {
  readonly codec: PcmAudioCodec;
  readonly sampleRate: number;
  readonly channels: number;
  readonly channelMask: number;
}

export function defaultChannelMask(channels: number): number {
  return DEFAULT_CHANNEL_MASKS[channels] ?? 0;
}

function isPlain({ codec, channels, channelMask }: WavShape): boolean {
  return (
    codec === "pcm-s16" &&
    ((channels === 1 && channelMask === MASK_MONO) ||
      (channels === 2 && channelMask === MASK_STEREO))
  );
}

export function wavHeaderBytes(shape: WavShape): number {
  if (isPlain(shape)) return PLAIN_HEADER_BYTES;
  return shape.codec === "pcm-f32"
    ? EXTENSIBLE_HEADER_BYTES + FACT_BYTES
    : EXTENSIBLE_HEADER_BYTES;
}

export function wavPadBytes(dataBytes: number): 0 | 1 {
  return dataBytes % 2 === 0 ? 0 : 1;
}

export function wavHeader(
  shape: WavShape,
  dataBytes: number,
): Uint8Array<ArrayBuffer> {
  const { codec, sampleRate, channels, channelMask } = shape;
  const sampleBytes = pcmSampleBytes(codec);
  const blockAlign = channels * sampleBytes;
  const plain = isPlain(shape);
  const isFloat = codec === "pcm-f32";
  const format = isFloat ? WAVE_FORMAT_IEEE_FLOAT : WAVE_FORMAT_PCM;
  const bytes = new Uint8Array(wavHeaderBytes(shape));
  const view = new DataView(bytes.buffer);
  let at = 0;
  const ascii = (text: string): void => {
    for (const character of text) view.setUint8(at++, character.charCodeAt(0));
  };
  const u16 = (value: number): void => {
    view.setUint16(at, value, true);
    at += 2;
  };
  const u32 = (value: number): void => {
    view.setUint32(at, value, true);
    at += 4;
  };
  ascii("RIFF");
  u32(bytes.length - 8 + dataBytes + wavPadBytes(dataBytes));
  ascii("WAVEfmt ");
  u32(plain ? 16 : 40);
  u16(plain ? format : WAVE_FORMAT_EXTENSIBLE);
  u16(channels);
  u32(sampleRate);
  u32(sampleRate * blockAlign);
  u16(blockAlign);
  u16(sampleBytes * 8);
  if (!plain) {
    u16(22);
    u16(sampleBytes * 8);
    u32(channelMask);
    u16(format);
    bytes.set(KSDATAFORMAT_SUBTYPE_TAIL, at);
    at += KSDATAFORMAT_SUBTYPE_TAIL.length;
  }
  if (isFloat) {
    ascii("fact");
    u32(4);
    u32(dataBytes / blockAlign);
  }
  ascii("data");
  u32(dataBytes);
  return bytes;
}
