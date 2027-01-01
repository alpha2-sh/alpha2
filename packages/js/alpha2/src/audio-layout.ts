/**
 * Reads the speaker layout of a browser-decoded audio source the way the native host does.
 *
 * WebCodecs and mediabunny expose only a channel count, so the layout is parsed by the engine's
 * wasm container parsers from the container header slices (WAVE `fmt `, MP4 `moov`, FLAC
 * `VORBIS_COMMENT`) or codec headers. `null` means no declared layout; the engine then uses
 * `FFmpeg`'s default for the channel count.
 */
import { MAX_BOXES_PER_LEVEL } from "./header-limits.js";
import type { AudioSpeaker } from "./media.js";

/**
 * Reads `length` bytes of the source at `offset`. Resolves with fewer bytes (possibly none) when
 * the source ends first.
 */
export type ByteReader = (
  offset: number,
  length: number,
) => Promise<Uint8Array>;

/** The part of `alpha2/wasm` audio speaker-layout and decoder-order helpers call. */
export interface AudioLayoutBinding {
  audioSpeakersOfMask(mask: bigint): string[];
  audioSpeakersWithLfe(speakers: string[]): string | undefined;
  wavAudioSpeakers(fmt: Uint8Array, channels: number): string[] | undefined;
  movChanAudioSpeakers(
    chan: Uint8Array,
    channels: number,
  ): string[] | undefined;
  chnlAudioSpeakers(chnl: Uint8Array, channels: number): string[] | undefined;
  mp4MoovAudioSpeakers(
    moov: Uint8Array,
    trackNumber: number,
    channels: number,
  ): string[] | undefined;
  audioSettingsChange(ftyp: Uint8Array, stsd: Uint8Array): boolean;
  oggIsChained(head: Uint8Array, tail: Uint8Array): boolean;
  flacCommentAudioSpeakers(
    block: Uint8Array,
    channels: number,
  ): string[] | undefined;
  flacDescriptionAudioSpeakers(
    description: Uint8Array,
    channels: number,
  ): string[] | undefined;
  aacChannelConfiguration(config: Uint8Array): number | undefined;
  aacProgramConfigElements(config: Uint8Array): string | undefined;
  aacAudioSpeakers(config: Uint8Array): string | undefined;
  aacParametricStereo(config?: Uint8Array): string;
  audioSeekPreroll(
    codec: string | undefined,
    config: Uint8Array | undefined,
    rate: number,
  ): number;
  ac3AudioSpeakers(packet: Uint8Array): string[] | undefined;
  packetSound(codec: string, packet: Uint8Array): string | undefined;
  dtsAudioSpeakers(packet: Uint8Array): string[] | undefined;
  opusMappingFamily(description?: Uint8Array): number;
  codecAudioSpeakers(
    codec: string | undefined,
    description: Uint8Array | undefined,
    channels: number,
    packet: Uint8Array | undefined,
  ): string[] | undefined;
  decoderAudioLayout(
    codec: string | undefined,
    description: Uint8Array | undefined,
    channels: number,
    packet: Uint8Array | undefined,
  ): string | undefined;
  decoderOrderKey(
    codec: string | undefined,
    description: Uint8Array | undefined,
    channels: number,
    packet: Uint8Array | undefined,
  ): string | undefined;
}

const MAX_MOOV_BYTES = 64 * 1024 * 1024;

function asSpeakers(
  speakers: string[] | undefined | null,
): AudioSpeaker[] | null {
  return speakers === undefined || speakers === null
    ? null
    : (speakers as AudioSpeaker[]);
}

function boxType(bytes: Uint8Array, at: number): string {
  return String.fromCharCode(...bytes.subarray(at, at + 4));
}

async function readTag(
  read: ByteReader,
  offset: number,
  length: number,
): Promise<string | null> {
  const bytes = await read(offset, length);
  return bytes.length < length ? null : boxType(bytes, 0).slice(0, length);
}

async function wavFmt(read: ByteReader): Promise<Uint8Array | null> {
  const head = await read(0, 12);
  if (head.length < 12) return null;
  const riff = boxType(head, 0);
  if (!["RIFF", "RF64", "BW64"].includes(riff) || boxType(head, 8) !== "WAVE")
    return null;
  let at = 12;
  for (let chunk = 0; chunk < 64; chunk += 1) {
    const header = await read(at, 8);
    if (header.length < 8) return null;
    const size = new DataView(header.buffer, header.byteOffset).getUint32(
      4,
      true,
    );
    if (boxType(header, 0) === "fmt ") return read(at + 8, Math.min(size, 64));
    at += 8 + size + (size & 1);
  }
  return null;
}

async function movMoovBytes(
  read: ByteReader,
  size: number,
): Promise<Uint8Array | null> {
  let at = 0;
  for (
    let visited = 0;
    at + 8 <= size && visited < MAX_BOXES_PER_LEVEL;
    visited++
  ) {
    const header = await read(at, 16);
    if (header.length < 8) return null;
    const view = new DataView(header.buffer, header.byteOffset);
    let length = view.getUint32(0);
    if (length === 1) {
      if (header.length < 16) return null;
      length = Number(view.getBigUint64(8));
    } else if (length === 0) length = size - at;
    if (length < 8) return null;
    if (boxType(header, 4) === "moov") {
      if (length > MAX_MOOV_BYTES) return null;
      return read(at, length);
    }
    at += length;
  }
  return null;
}

async function flacVorbisComment(
  read: ByteReader,
  offset: number,
): Promise<Uint8Array | null> {
  let at = offset;
  for (let block = 0; block < 128; block += 1) {
    const header = await read(at, 4);
    if (header.length < 4) return null;
    const length = (header[1] << 16) | (header[2] << 8) | header[3];
    if ((header[0] & 0x7f) === 4) return read(at + 4, length);
    if (header[0] & 0x80) return null;
    at += 4 + length;
  }
  return null;
}

async function flacContainerSpeakers(
  wasm: AudioLayoutBinding,
  read: ByteReader,
  description: Uint8Array | null,
  channels: number,
): Promise<AudioSpeaker[] | null> {
  // FFmpeg skips a leading ID3v2 tag before native FLAC streams.
  let start = 0;
  const id3 = await read(0, 10);
  if (id3.length === 10 && boxType(id3, 0).startsWith("ID3"))
    start =
      10 +
      (id3[5] & 0x10 ? 10 : 0) +
      ((id3[6] & 0x7f) << 21) +
      ((id3[7] & 0x7f) << 14) +
      ((id3[8] & 0x7f) << 7) +
      (id3[9] & 0x7f);
  if ((await readTag(read, start, 4)) === "fLaC") {
    const block = await flacVorbisComment(read, start + 4);
    return block === null
      ? null
      : asSpeakers(wasm.flacCommentAudioSpeakers(block, channels));
  }
  const head = await read(0, 4);
  const matroska =
    head.length === 4 &&
    new DataView(head.buffer, head.byteOffset).getUint32(0) === 0x1a45dfa3;
  if (!matroska || description === null) return null;
  return asSpeakers(wasm.flacDescriptionAudioSpeakers(description, channels));
}

async function movSpeakers(
  wasm: AudioLayoutBinding,
  read: ByteReader,
  size: number,
  track: number,
  channels: number,
): Promise<AudioSpeaker[] | null> {
  const moov = await movMoovBytes(read, size);
  if (moov === null) return null;
  return asSpeakers(wasm.mp4MoovAudioSpeakers(moov, track, channels));
}

/** Speakers of a native-order channel mask in bit order (`av_channel_layout_from_mask`). */
export function speakersOfMask(
  binding: AudioLayoutBinding,
  mask: bigint,
): AudioSpeaker[] {
  return binding.audioSpeakersOfMask(mask) as AudioSpeaker[];
}

/**
 * `speakers` with an LFE inserted in native order, plus its plane index, for decoders that add a
 * silent LFE (a WebCodecs decoder does for E-AC-3 5.0). `null` when there is already an LFE or the
 * list is not native-order named speakers.
 */
export function speakersWithLfe(
  binding: AudioLayoutBinding,
  speakers: readonly AudioSpeaker[],
): { speakers: AudioSpeaker[]; lfePlane: number } | null {
  const raw = binding.audioSpeakersWithLfe([...speakers]);
  return raw === undefined
    ? null
    : (JSON.parse(raw) as { speakers: AudioSpeaker[]; lfePlane: number });
}

/**
 * Speakers of a `WAVE_FORMAT_EXTENSIBLE` channel mask in a `fmt ` chunk payload, as `FFmpeg`'s RIFF
 * demuxer reads it.
 */
export function wavSpeakers(
  binding: AudioLayoutBinding,
  fmt: Uint8Array,
  channels: number,
): AudioSpeaker[] | null {
  return asSpeakers(binding.wavAudioSpeakers(fmt, channels));
}

/**
 * Speakers a QuickTime `chan` payload (after version and flags) declares, per `ff_mov_read_chan`.
 */
export function movChanSpeakers(
  binding: AudioLayoutBinding,
  chan: Uint8Array,
  channels: number,
): AudioSpeaker[] | null {
  return asSpeakers(binding.movChanAudioSpeakers(chan, channels));
}

/**
 * Speakers an ISO `chnl` payload (after version and flags) declares, per `ff_mov_read_chnl`.
 */
export function chnlSpeakers(
  binding: AudioLayoutBinding,
  chnl: Uint8Array,
  channels: number,
): AudioSpeaker[] | null {
  return asSpeakers(binding.chnlAudioSpeakers(chnl, channels));
}

/** AAC channel configuration, or `null` when truncated or 0 (defers to a PCE). */
export function aacChannelConfiguration(
  binding: AudioLayoutBinding,
  config: Uint8Array,
): number | null {
  return binding.aacChannelConfiguration(config) ?? null;
}

/**
 * Speakers of an `AudioSpecificConfig` as `ff_aac_output_configure` orders them. `null` when the
 * layout stays unspecified; `undefined` when `FFmpeg` would not decode the config.
 */
export function aacSpeakers(
  binding: AudioLayoutBinding,
  config: Uint8Array,
): AudioSpeaker[] | null | undefined {
  const raw = binding.aacAudioSpeakers(config);
  return raw === undefined
    ? undefined
    : (JSON.parse(raw) as AudioSpeaker[] | null);
}

/**
 * Speakers `FFmpeg`'s AC-3 or E-AC-3 decoder produces for a packet, including channels added by an
 * E-AC-3 dependent frame. `undefined` when the packet does not start with a decodable frame.
 */
export function ac3Speakers(
  binding: AudioLayoutBinding,
  packet: Uint8Array,
): AudioSpeaker[] | undefined {
  return binding.ac3AudioSpeakers(packet) as AudioSpeaker[] | undefined;
}

/**
 * Speakers of a core-only DTS packet. `null` for anything beyond a 16-bit core.
 */
export function dtsSpeakers(
  binding: AudioLayoutBinding,
  packet: Uint8Array,
): AudioSpeaker[] | null {
  return asSpeakers(binding.dtsAudioSpeakers(packet));
}

/**
 * Speakers a codec's own headers declare, in `FFmpeg`'s decoder plane order.
 */
export function codecSpeakers(
  binding: AudioLayoutBinding,
  codec: string | null,
  description: Uint8Array | null,
  channels: number,
  packet: Uint8Array | null = null,
): AudioSpeaker[] | null {
  return asSpeakers(
    binding.codecAudioSpeakers(
      codec ?? undefined,
      description ?? undefined,
      channels,
      packet ?? undefined,
    ),
  );
}

/** Fixture key for the stream property that decides browser decoder plane order. */
export function decoderOrderKeyFromWasm(
  binding: AudioLayoutBinding,
  codec: string | null,
  description: Uint8Array | null,
  channels: number,
  packet: Uint8Array | null = null,
): string | null {
  return (
    binding.decoderOrderKey(
      codec ?? undefined,
      description ?? undefined,
      channels,
      packet ?? undefined,
    ) ?? null
  );
}

/**
 * Speakers the source's primary audio track declares, or `null`.
 *
 * Codecs whose decoder sets a layout use {@link codecSpeakers} regardless of the container. FLAC
 * takes a matching container layout (channel-mask comment, `chan` or `chnl`), else its own order.
 * PCM and other codecs use the container's WAVE mask, `chan` or `chnl` box.
 *
 * Rejects only when `read` or `firstPacket` rejects; malformed bytes resolve to `null`.
 */
export async function readAudioSpeakers(
  binding: AudioLayoutBinding,
  read: ByteReader,
  size: number,
  track: {
    /** The track's place among the file's audio tracks, counted from 1. */
    readonly number: number;
    readonly codec: string | null;
    readonly numberOfChannels: number;
  },
  description: Uint8Array | null,
  firstPacket: () => Promise<Uint8Array | null> = () => Promise.resolve(null),
): Promise<AudioSpeaker[] | null> {
  const channels = track.numberOfChannels;
  const codec = track.codec;
  const pcm =
    codec !== null &&
    (codec.startsWith("pcm-") || codec === "ulaw" || codec === "alaw");
  if (codec === "flac") {
    const speakers =
      (await flacContainerSpeakers(binding, read, description, channels)) ??
      (await movSpeakers(binding, read, size, track.number, channels));
    if (speakers !== null) return speakers;
  }
  if (!pcm) {
    const packet =
      codec === "ac3" || codec === "eac3" || codec === "dts"
        ? await firstPacket()
        : null;
    const raw = binding.decoderAudioLayout(
      codec ?? undefined,
      description ?? undefined,
      channels,
      packet ?? undefined,
    );
    if (raw !== undefined) {
      const speakers = JSON.parse(raw) as AudioSpeaker[] | null;
      if (
        speakers === null ||
        speakers.length !== channels ||
        speakers.every((speaker) => speaker === "UNK")
      )
        return null;
      return speakers;
    }
  }
  const fmt = await wavFmt(read);
  if (fmt !== null) return asSpeakers(binding.wavAudioSpeakers(fmt, channels));
  return movSpeakers(binding, read, size, track.number, channels);
}
