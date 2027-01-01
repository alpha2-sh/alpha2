import {
  type EncodedPacket,
  EncodedPacketSink,
  type InputVideoTrack,
  type PacketRetrievalOptions,
  VideoSampleSink,
  type VideoSinkDecoderOptions,
} from "mediabunny";

interface PacketSkip {
  toSeconds: number;
  reachedSeconds: number;
  completeFromSeconds: number;
}

const NAL_NON_IDR_SLICE = 1;
const NAL_SEI = 6;
const NAL_ACCESS_UNIT_DELIMITER = 9;
const NAL_FILLER = 12;

function nalLengthSize(config: VideoDecoderConfig | null): number | null {
  const description = config?.description;
  if (description === undefined) return null;
  const bytes = ArrayBuffer.isView(description)
    ? new Uint8Array(
        description.buffer,
        description.byteOffset,
        description.byteLength,
      )
    : new Uint8Array(description);
  // ISO/IEC 14496-15, `AVCDecoderConfigurationRecord`: `lengthSizeMinusOne`.
  const packed = bytes[4];
  return packed === undefined ? null : (packed & 3) + 1;
}

// Rec. ITU-T H.264, 7.4.1: a slice with `nal_ref_idc` 0 belongs to a picture no other one refers to.
function isDisposable(data: Uint8Array, lengthSize: number): boolean {
  let slices = 0;
  for (let at = 0; at < data.length;) {
    let length = 0;
    for (let index = 0; index < lengthSize; index += 1)
      length = length * 256 + (data[at + index] ?? 0);
    const header = data[at + lengthSize];
    const next = at + lengthSize + length;
    if (header === undefined || next > data.length) return false;
    const type = header & 31;
    if (type === NAL_NON_IDR_SLICE) {
      if (((header >> 5) & 3) !== 0) return false;
      slices += 1;
    } else if (
      type !== NAL_SEI &&
      type !== NAL_ACCESS_UNIT_DELIMITER &&
      type !== NAL_FILLER
    )
      return false;
    at = next;
  }
  return slices > 0;
}

class PacketsToDecode extends EncodedPacketSink {
  readonly #track: InputVideoTrack;
  readonly #skip: PacketSkip;

  constructor(track: InputVideoTrack, skip: PacketSkip) {
    super(track);
    this.#track = track;
    this.#skip = skip;
  }

  override async *packets(
    start?: EncodedPacket,
    end?: EncodedPacket,
    options?: PacketRetrievalOptions,
  ): AsyncGenerator<EncodedPacket, void, unknown> {
    const lengthSize = nalLengthSize(await this.#track.getDecoderConfig());
    // H.264 pictures shown before an open-GOP keyframe need pictures before it. Firefox drops them,
    // and mediabunny, which hands packet times to samples in order, then stamps every later one too
    // early.
    let shownFrom = start?.timestamp ?? -Infinity;
    this.#skip.reachedSeconds = -Infinity;
    for await (const packet of super.packets(start, end, options)) {
      if (packet.type === "key" && packet.timestamp > shownFrom)
        shownFrom = -Infinity;
      if (packet.timestamp < shownFrom) continue;
      if (
        packet.timestamp < this.#skip.reachedSeconds &&
        lengthSize !== null &&
        isDisposable(packet.data, lengthSize)
      ) {
        this.#skip.completeFromSeconds = Math.max(
          this.#skip.completeFromSeconds,
          this.#skip.reachedSeconds,
        );
        continue;
      }
      if (packet.timestamp <= this.#skip.toSeconds)
        this.#skip.reachedSeconds = Math.max(
          this.#skip.reachedSeconds,
          packet.timestamp,
        );
      yield packet;
    }
  }
}

/** Decodes one run of a track's pictures; a run that starts elsewhere takes a new sink. */
export class PictureSink extends VideoSampleSink {
  readonly #track: InputVideoTrack;
  readonly #skip: PacketSkip = {
    toSeconds: -Infinity,
    reachedSeconds: -Infinity,
    completeFromSeconds: -Infinity,
  };

  constructor(track: InputVideoTrack, options?: VideoSinkDecoderOptions) {
    super(track, options);
    this.#track = track;
  }

  /**
   * Leaves out pictures before `seconds` that no other picture needs. The one shown at `seconds`,
   * and all after it, are still decoded, from the next packet on when the sink already runs.
   */
  skipTo(seconds: number): void {
    if (seconds < this.#skip.toSeconds) this.#skip.reachedSeconds = -Infinity;
    this.#skip.toSeconds = seconds;
  }

  /** The time in seconds from which on no picture was left out. */
  get completeFrom(): number {
    return this.#skip.completeFromSeconds;
  }

  // mediabunny's sinks read packets through this method, which its typings leave out.
  _createPacketSink(): EncodedPacketSink {
    return this.#track.codec === "avc"
      ? new PacketsToDecode(this.#track, this.#skip)
      : new EncodedPacketSink(this.#track);
  }
}
