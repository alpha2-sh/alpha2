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
import { chainedRuns, type DecodedRun } from "./chained-runs.js";
import { EditPackets, type PictureEdit, WHOLE_TRACK } from "./picture-edits.js";
import {
  type MediabunnyInput,
  type PictureClock,
  readPictureClock,
  TICKS_PER_SECOND,
  ticksOfSeconds,
} from "./shared.js";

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
  resource: MediabunnyInput,
  track: InputVideoTrack,
  binding: PictureGridBinding,
): Promise<((storedSeconds: number) => number) | null> {
  const { grid } = await readPictureClock(resource, track, binding);
  return grid === undefined
    ? null
    : (storedSeconds) => shownSeconds(grid, storedSeconds);
}

function isHiddenIn(edit: PictureEdit, storedSeconds: number): boolean {
  return storedSeconds < edit.startSeconds || storedSeconds >= edit.endSeconds;
}

function shownSecondsIn(
  edit: PictureEdit,
  grid: PictureGrid | undefined,
  storedSeconds: number,
): number {
  return storedSeconds === edit.startSeconds
    ? storedSeconds
    : Math.max(edit.startSeconds, shownSeconds(grid, storedSeconds));
}

function storedSecondsIn(
  edit: PictureEdit,
  grid: PictureGrid | undefined,
  shownSeconds: number,
): number {
  return Math.min(
    edit.lastSeconds,
    Math.max(edit.startSeconds, storedSecondsUntil(grid, shownSeconds)),
  );
}

const METADATA_ONLY = { metadataOnly: true };

/**
 * When the pictures of `track` are shown, in seconds: edit after edit, each in the order the file
 * stores its pictures, without those decoded only for others.
 */
export async function* shownTimes(
  resource: MediabunnyInput,
  track: InputVideoTrack,
  binding: PictureGridBinding,
): AsyncGenerator<number, void, unknown> {
  const { grid, edits } = await readPictureClock(resource, track, binding);
  for (const edit of edits) {
    const packets = new EditPackets(track, edit);
    const key = await packets.getKeyPacket(edit.startSeconds, METADATA_ONLY);
    let keysAfterEnd = 0;
    for await (const { timestamp, type } of packets.packets(
      key ?? undefined,
      undefined,
      METADATA_ONLY,
    )) {
      if (type === "key" && timestamp >= edit.endSeconds) keysAfterEnd += 1;
      // Pictures stored after a key picture can be shown before it, but not before the last one.
      if (keysAfterEnd > 1) break;
      if (!isHiddenIn(edit, timestamp))
        yield shownSecondsIn(edit, grid, timestamp);
    }
  }
}

function editAt(edits: readonly PictureEdit[], seconds: number): number {
  let at = 0;
  while (at + 1 < edits.length && edits[at + 1].startSeconds <= seconds)
    at += 1;
  return at;
}

type PicturePlaces = Pick<PictureClock, "grid" | "edits">;

/** A keyframe from which decoding gives the pictures of an edit. */
export interface KeyPicture {
  readonly edit: number;
  /** One tick before the start of the edit for one that is decoded only for others. */
  readonly shownSeconds: number;
  readonly storedSeconds: number;
}

export class KeyPictures {
  readonly #track: InputVideoTrack;
  readonly #clock: PicturePlaces;
  readonly #packets = new Map<number, EditPackets>();

  constructor(track: InputVideoTrack, clock: PicturePlaces) {
    this.#track = track;
    this.#clock = clock;
  }

  editAt(seconds: number): number {
    return editAt(this.#clock.edits, seconds);
  }

  async first(): Promise<KeyPicture | null> {
    return (
      (await this.before(this.#clock.edits[0].startSeconds)) ??
      this.#pictureOf(
        0,
        await this.#packetsOf(0).getFirstKeyPacket({ verifyKeyPackets: true }),
      )
    );
  }

  async before(seconds: number): Promise<KeyPicture | null> {
    const { edits, grid } = this.#clock;
    const at = editAt(edits, seconds);
    const edit = edits[at];
    if (seconds < edit.startSeconds) return null;
    return this.#pictureOf(
      at,
      await this.#packetsOf(at).getKeyPacket(
        storedSecondsIn(edit, grid, seconds),
        { verifyKeyPackets: true },
      ),
    );
  }

  #packetsOf(at: number): EditPackets {
    const packets =
      this.#packets.get(at) ??
      new EditPackets(this.#track, this.#clock.edits[at]);
    this.#packets.set(at, packets);
    return packets;
  }

  #pictureOf(at: number, packet: EncodedPacket | null): KeyPicture | null {
    if (packet === null) return null;
    const { edits, grid } = this.#clock;
    const edit = edits[at];
    const { timestamp } = packet;
    return {
      edit: at,
      shownSeconds: isHiddenIn(edit, timestamp)
        ? edit.startSeconds - 1 / TICKS_PER_SECOND
        : shownSecondsIn(edit, grid, timestamp),
      storedSeconds: timestamp,
    };
  }
}

class PacketsToDecode extends EditPackets {
  readonly #track: InputVideoTrack;
  readonly #endSeconds: number;
  readonly #skip: PacketSkip;

  constructor(track: InputVideoTrack, edit: PictureEdit, skip: PacketSkip) {
    super(track, edit);
    this.#track = track;
    this.#endSeconds = edit.endSeconds;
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
      if (
        packet.timestamp <= this.#skip.toSeconds &&
        packet.timestamp < this.#endSeconds
      )
        this.#skip.reachedSeconds = Math.max(
          this.#skip.reachedSeconds,
          packet.timestamp,
        );
      yield packet;
    }
  }
}

class EditSink extends VideoSampleSink {
  readonly #track: InputVideoTrack;
  readonly #edit: PictureEdit;
  readonly #skip: PacketSkip;

  constructor(
    track: InputVideoTrack,
    edit: PictureEdit,
    skip: PacketSkip,
    options?: VideoSinkDecoderOptions,
  ) {
    super(track, options);
    this.#track = track;
    this.#edit = edit;
    this.#skip = skip;
  }

  // mediabunny's sinks read packets through this method, which its typings leave out.
  _createPacketSink(): EncodedPacketSink {
    return this.#track.codec === "avc"
      ? new PacketsToDecode(this.#track, this.#edit, this.#skip)
      : new EditPackets(this.#track, this.#edit);
  }
}

const WITHOUT_CLOCK: PicturePlaces = {
  grid: undefined,
  edits: [WHOLE_TRACK],
};

/** Decodes one run of a track's pictures; a run that starts elsewhere takes a new sink. */
export class PictureSink {
  readonly #track: InputVideoTrack;
  readonly #clock: PicturePlaces;
  readonly #options: VideoSinkDecoderOptions | undefined;
  readonly #hidden = new WeakSet<VideoSample>();
  readonly #skip: PacketSkip = {
    toSeconds: -Infinity,
    reachedSeconds: -Infinity,
    completeFromSeconds: -Infinity,
  };

  constructor(
    track: InputVideoTrack,
    clock: PicturePlaces = WITHOUT_CLOCK,
    options?: VideoSinkDecoderOptions,
  ) {
    this.#track = track;
    this.#clock = clock;
    this.#options = options;
  }

  /** The pictures from the one shown at `startSeconds` up to `endSeconds`. */
  samples(
    startSeconds = -Infinity,
    endSeconds = Infinity,
  ): AsyncGenerator<VideoSample, void, unknown> {
    const { grid, edits } = this.#clock;
    const storedEnd =
      storedSecondsUntil(grid, endSeconds - 1 / TICKS_PER_SECOND) +
      1 / TICKS_PER_SECOND;
    const first = editAt(edits, startSeconds);
    return chainedRuns((index) => {
      const edit = edits[first + index];
      if (edit === undefined || (index > 0 && edit.startSeconds >= endSeconds))
        return null;
      return this.#run(
        edit,
        storedSecondsIn(edit, grid, startSeconds),
        Math.min(edit.endSeconds, storedEnd),
      );
    });
  }

  /**
   * The pictures from `key`, with those decoded only for others, which {@link isHidden} tells.
   */
  samplesFrom(key: KeyPicture): AsyncGenerator<VideoSample, void, unknown> {
    const keys = new KeyPictures(this.#track, this.#clock);
    return chainedRuns(async (index) => {
      const edit = this.#clock.edits[key.edit + index];
      if (edit === undefined) return null;
      const from = index === 0 ? key : await keys.before(edit.startSeconds);
      return this.#run(
        edit,
        from?.storedSeconds ?? edit.startSeconds,
        edit.endSeconds,
      );
    });
  }

  isHidden(sample: VideoSample): boolean {
    return this.#hidden.has(sample);
  }

  #run(edit: PictureEdit, from: number, end: number): DecodedRun<VideoSample> {
    const sink = new EditSink(this.#track, edit, this.#skip, this.#options);
    return {
      samples: sink.samples(from, end),
      // mediabunny rounds the time of every decoded sample to the track's time resolution, so a
      // packet cannot carry the placed one.
      place: (sample) => {
        const { timestamp } = sample;
        if (isHiddenIn(edit, timestamp)) this.#hidden.add(sample);
        else
          sample.setTimestamp(
            shownSecondsIn(edit, this.#clock.grid, timestamp),
          );
        return sample;
      },
    };
  }

  /**
   * Leaves out pictures before `seconds` that no other picture needs. The one shown at `seconds`,
   * and all after it, are still decoded, from the next packet on when the sink already runs.
   */
  skipTo(seconds: number): void {
    const stored = storedSecondsUntil(this.#clock.grid, seconds);
    if (stored < this.#skip.toSeconds) this.#skip.reachedSeconds = -Infinity;
    this.#skip.toSeconds = stored;
  }

  /** The time in seconds from which on no picture was left out. */
  get completeFrom(): number {
    return shownSeconds(this.#clock.grid, this.#skip.completeFromSeconds);
  }
}
