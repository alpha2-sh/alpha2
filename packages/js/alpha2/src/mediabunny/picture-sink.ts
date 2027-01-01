import {
  type EncodedPacket,
  EncodedPacketSink,
  type InputVideoTrack,
  type PacketRetrievalOptions,
  type VideoSample,
  VideoSampleSink,
  type VideoSinkDecoderOptions,
} from "mediabunny";
import {
  type PictureGrid,
  type PictureGridBinding,
  placeOnPictureGrid,
  storedUntilOnPictureGrid,
} from "../picture-grid.js";
import {
  readPictureClock,
  TICKS_PER_SECOND,
  ticksOfSeconds,
} from "./shared.js";

interface PacketSkip {
  toSeconds: number;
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

function shownSeconds(
  grid: PictureGrid | undefined,
  storedSeconds: number,
): number {
  if (grid === undefined || !Number.isFinite(storedSeconds))
    return storedSeconds;
  const shown = placeOnPictureGrid(grid, ticksOfSeconds(storedSeconds));
  return Number(shown) / TICKS_PER_SECOND;
}

function storedSecondsUntil(
  grid: PictureGrid | undefined,
  shownSeconds: number,
): number {
  if (grid === undefined || !Number.isFinite(shownSeconds)) return shownSeconds;
  const stored = storedUntilOnPictureGrid(grid, ticksOfSeconds(shownSeconds));
  return Number(stored) / TICKS_PER_SECOND;
}

/**
 * How the times `track` stores become the ones its pictures are shown at, both in seconds, for a
 * container that rounds them; `null` when the stored times are the ones shown.
 */
export async function shownPictureTimes(
  track: InputVideoTrack,
  binding: PictureGridBinding,
): Promise<((storedSeconds: number) => number) | null> {
  const { grid } = await readPictureClock(track, binding);
  return grid === undefined
    ? null
    : (storedSeconds) => shownSeconds(grid, storedSeconds);
}

export interface KeyPicture {
  readonly shownSeconds: number;
  readonly storedSeconds: number;
}

export class KeyPictures {
  readonly #packets: EncodedPacketSink;
  readonly #grid: PictureGrid | undefined;

  constructor(packets: EncodedPacketSink, grid: PictureGrid | undefined) {
    this.#packets = packets;
    this.#grid = grid;
  }

  async first(): Promise<KeyPicture | null> {
    return this.#pictureOf(
      await this.#packets.getFirstKeyPacket({ verifyKeyPackets: true }),
    );
  }

  async before(seconds: number): Promise<KeyPicture | null> {
    return this.#pictureOf(
      await this.#packets.getKeyPacket(
        storedSecondsUntil(this.#grid, seconds),
        { verifyKeyPackets: true },
      ),
    );
  }

  #pictureOf(packet: EncodedPacket | null): KeyPicture | null {
    if (packet === null) return null;
    return {
      shownSeconds: shownSeconds(this.#grid, packet.timestamp),
      storedSeconds: packet.timestamp,
    };
  }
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
    let reached = -Infinity;
    for await (const packet of super.packets(start, end, options)) {
      if (packet.type === "key" && packet.timestamp > shownFrom)
        shownFrom = -Infinity;
      if (packet.timestamp < shownFrom) continue;
      if (
        packet.timestamp < reached &&
        lengthSize !== null &&
        isDisposable(packet.data, lengthSize)
      ) {
        this.#skip.completeFromSeconds = Math.max(
          this.#skip.completeFromSeconds,
          reached,
        );
        continue;
      }
      if (packet.timestamp <= this.#skip.toSeconds)
        reached = Math.max(reached, packet.timestamp);
      yield packet;
    }
  }
}

/** Decodes one run of a track's pictures; a run that starts elsewhere takes a new sink. */
export class PictureSink extends VideoSampleSink {
  readonly #track: InputVideoTrack;
  readonly #grid: PictureGrid | undefined;
  readonly #skip: PacketSkip = {
    toSeconds: -Infinity,
    completeFromSeconds: -Infinity,
  };

  constructor(
    track: InputVideoTrack,
    grid: PictureGrid | undefined,
    options?: VideoSinkDecoderOptions,
  ) {
    super(track, options);
    this.#track = track;
    this.#grid = grid;
  }

  override samples(
    startSeconds?: number,
    endSeconds?: number,
  ): AsyncGenerator<VideoSample, void, unknown> {
    const grid = this.#grid;
    if (grid === undefined) return super.samples(startSeconds, endSeconds);
    return this.#shown(
      super.samples(
        startSeconds === undefined
          ? undefined
          : storedSecondsUntil(grid, startSeconds),
        endSeconds === undefined
          ? undefined
          : storedSecondsUntil(grid, endSeconds - 1 / TICKS_PER_SECOND) +
              1 / TICKS_PER_SECOND,
      ),
    );
  }

  samplesFromStored(
    seconds: number,
  ): AsyncGenerator<VideoSample, void, unknown> {
    return this.#shown(super.samples(seconds));
  }

  // mediabunny rounds the time of every decoded sample to the track's time resolution, so a packet
  // cannot carry the placed one.
  #shown(
    samples: AsyncGenerator<VideoSample, void, unknown>,
  ): AsyncGenerator<VideoSample, void, unknown> {
    const grid = this.#grid;
    if (grid === undefined) return samples;
    const next = samples.next.bind(samples);
    return Object.assign(samples, {
      next: async () => {
        const result = await next();
        if (result.done !== true)
          result.value.setTimestamp(shownSeconds(grid, result.value.timestamp));
        return result;
      },
    });
  }

  /**
   * Leaves out pictures before `seconds` that no other picture needs. The one shown at `seconds`,
   * and all after it, are still decoded.
   */
  skipTo(seconds: number): void {
    this.#skip.toSeconds = storedSecondsUntil(this.#grid, seconds);
  }

  /** The time in seconds from which on no picture was left out. */
  get completeFrom(): number {
    return shownSeconds(this.#grid, this.#skip.completeFromSeconds);
  }

  // mediabunny's sinks read packets through this method, which its typings leave out.
  _createPacketSink(): EncodedPacketSink {
    return this.#track.codec === "avc"
      ? new PacketsToDecode(this.#track, this.#skip)
      : new EncodedPacketSink(this.#track);
  }
}
