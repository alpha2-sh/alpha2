import type {
  EncodedPacketSink,
  Input,
  InputAudioTrack,
  InputTrack,
  InputVideoTrack,
} from "mediabunny";
import type {
  AudioDecoderBinding,
  AudioResampler,
  AudioResamplerBinding,
  MediabunnyInput,
} from "../audio-binding.js";
import type { AudioLayoutBinding, ByteReader } from "../audio-layout.js";
import {
  isRangeReader,
  presentationSlackTicks,
  ROUNDING_SCAN_BYTES,
  ROUNDING_SCAN_FRAMES,
  roundingQuantum,
} from "../media.js";

export const DEFAULT_STALL_TIMEOUT_MS = 5_000;
export const TICKS_PER_SECOND = 120_000;

export type {
  AudioDecoderBinding,
  AudioLayoutBinding,
  AudioResampler,
  AudioResamplerBinding,
  MediabunnyInput,
};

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

export async function firstPacketTimes(
  track: InputTrack,
  packets: EncodedPacketSink,
): Promise<{ resolution: number; timestamps: number[] } | undefined> {
  const resolution = await track.getTimeResolution().catch(() => undefined);
  if (resolution === undefined) return undefined;
  const timestamps: number[] = [];
  let bytes = 0;
  let packet = await packets.getFirstPacket({ metadataOnly: true });
  while (
    packet !== null &&
    timestamps.length < ROUNDING_SCAN_FRAMES &&
    bytes < ROUNDING_SCAN_BYTES
  ) {
    timestamps.push(Math.round(packet.timestamp * resolution));
    bytes += packet.byteLength;
    packet = await packets.getNextPacket(packet, { metadataOnly: true });
  }
  return { resolution, timestamps };
}

export async function trackPresentationSlack(
  track: InputTrack,
  packets: EncodedPacketSink,
): Promise<bigint> {
  const first = await firstPacketTimes(track, packets);
  if (first === undefined) return presentationSlackTicks();
  return presentationSlackTicks(
    first.resolution,
    roundingQuantum(first.timestamps),
  );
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
