import type { EncodedPacketSink, InputTrack } from "mediabunny";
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
