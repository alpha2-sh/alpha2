import type { PictureGridBinding } from "./picture-grid.js";

/**
 * The part of `alpha2/wasm` that reads a video stream's headers and picture times, as the native
 * host reads them.
 */
export interface VideoHeaderBinding extends PictureGridBinding {
  videoStreamFacts(
    codec: string,
    description: Uint8Array,
    firstPacket: Uint8Array,
  ): string;
  containerCrop(
    kind: "mp4" | "matroska",
    header: Uint8Array,
  ): string | undefined;
}

/**
 * Position of subsampled chroma relative to luma. WebCodecs does not report it, so the demuxer
 * supplies it; a wrong siting shifts chroma edges by half a sample. `unspecified` converts as
 * centered.
 */
export type ChromaSiting = "left" | "center" | "top-left" | "unspecified";

/**
 * Default chroma siting for a codec. H.264, HEVC and MPEG-4 Part 2 default to `left` (H.273 type
 * 0); other codecs are `unspecified`.
 */
export function chromaSitingForCodec(
  codec: string | null | undefined,
): ChromaSiting {
  switch (codecFamily(codec)) {
    case "avc":
    case "hevc":
    case "mp4v":
      return "left";
    default:
      return "unspecified";
  }
}

/**
 * Chroma siting a stream signals, matching the native host's reading of FFmpeg's decoder.
 *
 * Read from the H.264/HEVC SPS VUI or the AV1 sequence header, found in the configuration's
 * `description` (`avcC`, `hvcC`, `av1C`) or else in the first packet, which also tells the SPS in
 * use where the description lists several. Falls back to {@link chromaSitingForCodec}.
 *
 * An H.264 stream with no VUI or a reserved type (above 5) is `left`, as H.264 infers (E.2.1).
 * H.264 or HEVC types 3 to 5, AV1's unknown position, and non-4:2:0 HEVC are `unspecified`.
 */
export function chromaSitingForStream(
  binding: VideoHeaderBinding,
  codec: string | null | undefined,
  description?: AllowSharedBufferSource | null,
  firstPacket?: AllowSharedBufferSource | null,
): ChromaSiting {
  return (
    streamFacts(binding, codec, description, firstPacket).chromaSiting ??
    chromaSitingForCodec(codec)
  );
}

/** Sample (pixel) aspect ratio: width over height of one sample. */
export interface SampleAspect {
  readonly num: number;
  readonly den: number;
}

/**
 * Sample aspect ratio from an H.264 or HEVC SPS VUI, read from `description` or else the first
 * packet. `undefined` when none is signalled, for other codecs, or when the SPS does not parse,
 * matching FFmpeg's decoder (which a native probe uses when the container declares no ratio).
 */
export function sampleAspectForStream(
  binding: VideoHeaderBinding,
  codec: string | null | undefined,
  description?: AllowSharedBufferSource | null,
  firstPacket?: AllowSharedBufferSource | null,
): SampleAspect | undefined {
  return streamFacts(binding, codec, description, firstPacket).sampleAspect;
}

/**
 * The rows and columns a container hides at each side of a track's pictures before they are turned
 * (MP4's `clap`, Matroska's `PixelCrop` elements), beside what the codec itself crops.
 */
export interface ContainerCrop {
  readonly top: number;
  readonly bottom: number;
  readonly left: number;
  readonly right: number;
  /** The shape of the samples, where the container states the size of the cropped picture. */
  readonly sampleAspect?: SampleAspect;
}

/** A picture size in luma samples. */
export interface PictureSize {
  readonly width: number;
  readonly height: number;
}

/** The part of a stream's coded pictures that its own crop leaves. */
export interface VisiblePart extends PictureSize {
  /** The columns hidden at the left. */
  readonly left: number;
}

/**
 * The coded picture of an H.264 or HEVC stream less the crop its SPS declares, read from
 * `description` or else the first packet. `undefined` for other codecs, or when the SPS does not
 * parse or crops everything.
 */
export function visiblePartForStream(
  binding: VideoHeaderBinding,
  codec: string | null | undefined,
  description?: AllowSharedBufferSource | null,
  firstPacket?: AllowSharedBufferSource | null,
): VisiblePart | undefined {
  return streamFacts(binding, codec, description, firstPacket).visible;
}

interface StreamFacts {
  readonly chromaSiting?: ChromaSiting;
  readonly sampleAspect?: SampleAspect;
  readonly visible?: VisiblePart;
  readonly needsPacket?: boolean;
}

/**
 * Whether only the stream's first packet tells its headers: there is no `description`, or it has no
 * sequence header, or several H.264 or HEVC ones.
 */
export function needsFirstPacket(
  binding: VideoHeaderBinding,
  codec: string | null | undefined,
  description: AllowSharedBufferSource | null | undefined,
): boolean {
  return (
    description == null ||
    streamFacts(binding, codec, description, null).needsPacket === true
  );
}

function streamFacts(
  binding: VideoHeaderBinding,
  codec: string | null | undefined,
  description: AllowSharedBufferSource | null | undefined,
  firstPacket: AllowSharedBufferSource | null | undefined,
): StreamFacts {
  return JSON.parse(
    binding.videoStreamFacts(
      codec ?? "",
      bytesOf(description),
      bytesOf(firstPacket),
    ),
  ) as StreamFacts;
}

function codecFamily(codec: string | null | undefined): string | undefined {
  const family = codec?.split(".")[0]?.toLowerCase();
  switch (family) {
    case "avc1":
    case "avc3":
      return "avc";
    case "hvc1":
    case "hev1":
      return "hevc";
    default:
      return family;
  }
}

function bytesOf(
  source: AllowSharedBufferSource | null | undefined,
): Uint8Array {
  if (source === undefined || source === null) return new Uint8Array();
  if (ArrayBuffer.isView(source))
    return new Uint8Array(source.buffer, source.byteOffset, source.byteLength);
  return new Uint8Array(source);
}
