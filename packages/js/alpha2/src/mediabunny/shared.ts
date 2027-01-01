import {
  EncodedPacketSink,
  type Input,
  type InputAudioTrack,
  type InputTrack,
  type InputVideoTrack,
  IsobmffInputFormat,
  MP3,
} from "mediabunny";
import type {
  AudioDecoderBinding,
  AudioPacketBinding,
  AudioPlaces,
  AudioPlacesBinding,
  AudioResampler,
  AudioResamplerBinding,
  MediabunnyInput,
} from "../audio-binding.js";
import type { AudioLayoutBinding, ByteReader } from "../audio-layout.js";
import {
  editList,
  isRangeReader,
  presentationSlackTicks,
  ROUNDING_SCAN_BYTES,
  ROUNDING_SCAN_FRAMES,
  roundingQuantum,
} from "../media.js";
import {
  PLACED_SLACK_TICKS,
  lastEndOnPictureGrid,
  type PictureGrid,
  pictureGrid,
  type PictureGridBinding,
  placeOnPictureGrid,
} from "../picture-grid.js";
import { type PictureEdit, readPictureEdits } from "./picture-edits.js";

export const DEFAULT_STALL_TIMEOUT_MS = 5_000;
export const TICKS_PER_SECOND = 120_000;

export function ticksOfSeconds(seconds: number): bigint {
  return BigInt(Math.round(seconds * TICKS_PER_SECOND));
}

export type {
  AudioDecoderBinding,
  AudioLayoutBinding,
  AudioPacketBinding,
  AudioPlaces,
  AudioPlacesBinding,
  AudioResampler,
  AudioResamplerBinding,
  MediabunnyInput,
};

// mediabunny decodes these itself and gives each packet's samples at the packet's time.
export const PCM = /^(?:pcm-|ulaw$|alaw$)/;

const SOUND_WITHOUT_BROWSER_CODEC =
  /^(?:alac|A_ALAC|\.mp2|A_MPEG\/L2|dts[cehl]|A_DTS)/;

async function isSourceSound(track: InputAudioTrack): Promise<boolean> {
  if ((await track.getCodec()) !== null) return true;
  const id = await track.getInternalCodecId();
  return typeof id === "string" && SOUND_WITHOUT_BROWSER_CODEC.test(id);
}

async function firstFlaggedDefault<Track extends InputTrack>(
  tracks: readonly Track[],
): Promise<Track | null> {
  for (const track of tracks)
    if ((await track.getDisposition()).default) return track;
  return tracks[0] ?? null;
}

/**
 * The video track a source reads when none is named, as every alpha2 host picks it: the first
 * flagged default, else the first.
 */
export async function defaultVideoTrack(
  input: Input,
): Promise<InputVideoTrack | null> {
  return firstFlaggedDefault(await input.getVideoTracks());
}

/**
 * The audio track a source reads when none is named, by the same rule among the tracks whose codec
 * alpha2 plays. The track can be one this browser cannot decode.
 */
export async function defaultAudioTrack(
  input: Input,
): Promise<InputAudioTrack | null> {
  const tracks = await input.getAudioTracks();
  const sound = await Promise.all(tracks.map(isSourceSound));
  return firstFlaggedDefault(tracks.filter((_, index) => sound[index]));
}

interface FirstPacketTimes {
  readonly resolution: number;
  readonly timestamps: number[];
  readonly byteLengths: number[];
}

export async function firstPacketTimes(
  track: InputTrack,
  packets: EncodedPacketSink,
): Promise<FirstPacketTimes | undefined> {
  const resolution = await track.getTimeResolution().catch(() => undefined);
  if (resolution === undefined) return undefined;
  const timestamps: number[] = [];
  const byteLengths: number[] = [];
  let bytes = 0;
  let packet = await packets.getFirstPacket({ metadataOnly: true });
  while (
    packet !== null &&
    timestamps.length < ROUNDING_SCAN_FRAMES &&
    bytes < ROUNDING_SCAN_BYTES
  ) {
    timestamps.push(Math.round(packet.timestamp * resolution));
    byteLengths.push(packet.byteLength);
    bytes += packet.byteLength;
    packet = await packets.getNextPacket(packet, { metadataOnly: true });
  }
  return { resolution, timestamps, byteLengths };
}

/**
 * The seconds mediabunny takes off the times of `track` of `resource` for an encoder's delay that
 * `FFmpeg`, and so a native host, leaves in them: the one in an MP3 file's LAME header, or in the
 * `iTunSMPB` tag of an MP4 track whose edit list skips nothing. Added to a time mediabunny gives, it
 * is where alpha2 plays the sample.
 */
export async function removedEncoderDelay(
  resource: MediabunnyInput,
  track: InputAudioTrack,
): Promise<number> {
  const format = await track.input.getFormat();
  if (format === MP3) {
    const first = await new EncodedPacketSink(track).getFirstPacket({
      metadataOnly: true,
    });
    return Math.max(0, -(first?.timestamp ?? 0));
  }
  if (
    !(format instanceof IsobmffInputFormat) ||
    (await track.getCodec()) !== "aac"
  )
    return 0;
  const tag = (await track.input.getMetadataTags()).raw?.iTunSMPB;
  if (typeof tag !== "string") return 0;
  const priming = Number.parseInt(tag.trim().split(/\s+/)[1] ?? "", 16);
  if (!(priming > 0)) return 0;
  const edits = (await editList(resource, "soun", track.number))?.edits;
  if (edits !== undefined && edits[0].mediaTime !== 0) return 0;
  const resolution = await track.getTimeResolution();
  return Math.round((priming / track.sampleRate) * resolution) / resolution;
}

export interface PictureClock {
  readonly grid: PictureGrid | undefined;
  readonly slack: bigint;
  /** At least one. */
  readonly edits: readonly PictureEdit[];
}

export async function readPictureClock(
  resource: MediabunnyInput,
  track: InputVideoTrack,
  binding: PictureGridBinding,
): Promise<PictureClock> {
  const edits = await readPictureEdits(resource, track);
  const first = await firstPacketTimes(track, new EncodedPacketSink(track));
  if (first === undefined)
    return { grid: undefined, slack: presentationSlackTicks(), edits };
  const { resolution, timestamps } = first;
  const grid = pictureGrid(binding, timestamps, resolution);
  return {
    grid,
    slack:
      grid === undefined
        ? presentationSlackTicks(resolution, roundingQuantum(timestamps))
        : PLACED_SLACK_TICKS,
    edits,
  };
}

/**
 * From when to when `track` shows pictures, in ticks: its first stored picture is at `first`
 * seconds, and the one that ends last is stored from `last.start` to `last.end`.
 */
export async function pictureSpanTicks(
  track: InputVideoTrack,
  binding: PictureGridBinding,
  first: number,
  last: { readonly start: number; readonly end: number },
): Promise<{ readonly start: bigint; readonly end: bigint }> {
  const [from, start, end] = [first, last.start, last.end].map(ticksOfSeconds);
  const times = await firstPacketTimes(track, new EncodedPacketSink(track));
  const grid =
    times && pictureGrid(binding, times.timestamps, times.resolution);
  if (grid === undefined) return { start: from, end };
  return {
    start: placeOnPictureGrid(grid, from),
    end: lastEndOnPictureGrid(grid, start, end),
  };
}

export function byteReader(resource: MediabunnyInput): ByteReader {
  if (resource instanceof Blob)
    return async (offset, length) =>
      new Uint8Array(
        await resource.slice(offset, offset + length).arrayBuffer(),
      );
  if (isRangeReader(resource))
    return (offset, length) =>
      resource.read(
        Math.min(offset, resource.size),
        Math.min(offset + length, resource.size),
      );
  const bytes =
    resource instanceof ArrayBuffer
      ? new Uint8Array(resource)
      : new Uint8Array(
          resource.buffer,
          resource.byteOffset,
          resource.byteLength,
        );
  return (offset, length) =>
    Promise.resolve(bytes.subarray(offset, offset + length));
}

export function byteLength(resource: MediabunnyInput): number {
  return resource instanceof Blob || isRangeReader(resource)
    ? resource.size
    : resource.byteLength;
}

export function bufferBytes(
  source: AllowSharedBufferSource | undefined,
): Uint8Array | null {
  if (source === undefined) return null;
  // `SharedArrayBuffer` is undefined without cross-origin isolation.
  if (ArrayBuffer.isView(source))
    return new Uint8Array(source.buffer, source.byteOffset, source.byteLength);
  return new Uint8Array(source);
}
