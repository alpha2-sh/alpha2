import {
  type EncodedPacket,
  EncodedPacketSink,
  type InputVideoTrack,
  type PacketRetrievalOptions,
} from "mediabunny";
import { editList, type TrackEdit, type TrackEdits } from "../media.js";
import type { MediabunnyInput } from "./shared.js";

/** One range of a track's pictures and where it plays, in seconds of the movie. */
export interface PictureEdit {
  readonly startSeconds: number;
  readonly endSeconds: number;
  /** The last time before `endSeconds` that the track can state. */
  readonly lastSeconds: number;
  /** When the picture on screen at `startSeconds` would have begun, if that is earlier. */
  readonly cutPictureSeconds: number | undefined;
  /** How much later the edit plays its packets than mediabunny, which places all by the first. */
  readonly laterUnits: number;
  /** Units per second. */
  readonly timescale: number;
}

export const WHOLE_TRACK: PictureEdit = {
  startSeconds: 0,
  endSeconds: Infinity,
  lastSeconds: Infinity,
  cutPictureSeconds: undefined,
  laterUnits: 0,
  timescale: 1,
};

/** The edits of `track` that show a picture, in the order they play. */
export async function readPictureEdits(
  resource: MediabunnyInput,
  track: InputVideoTrack,
): Promise<readonly PictureEdit[]> {
  const list = await editList(resource, "vide", track.number);
  const edits =
    list === undefined
      ? [WHOLE_TRACK]
      : list.edits
          .filter(({ start, end }) => start < end)
          .map((edit) => pictureEdit(list, edit));
  const shown: PictureEdit[] = [];
  for (const edit of edits) {
    const packets = new EditPackets(track, edit);
    const cutPictureSeconds = await cutPicture(packets, edit);
    if (
      edits.length === 1 ||
      cutPictureSeconds !== undefined ||
      (await startsPicture(packets, edit))
    )
      shown.push({ ...edit, cutPictureSeconds });
  }
  return shown.length === 0 ? [WHOLE_TRACK] : shown;
}

function pictureEdit(
  { timescale, edits: [first] }: TrackEdits,
  { start, end, mediaTime }: TrackEdit,
): PictureEdit {
  return {
    startSeconds: start / timescale,
    endSeconds: end / timescale,
    lastSeconds: (end - 1) / timescale,
    cutPictureSeconds: undefined,
    laterUnits: start - mediaTime - (first.start - first.mediaTime),
    timescale,
  };
}

const METADATA_ONLY = { metadataOnly: true };

async function startsPicture(
  packets: EditPackets,
  { startSeconds, lastSeconds }: PictureEdit,
): Promise<boolean> {
  const last = await packets.getPacket(lastSeconds, METADATA_ONLY);
  return last !== null && last.timestamp >= startSeconds;
}

async function cutPicture(
  packets: EditPackets,
  { startSeconds }: PictureEdit,
): Promise<number | undefined> {
  const first = await packets.getFirstPacket(METADATA_ONLY);
  if (first === null || first.timestamp >= startSeconds) return undefined;
  const shown = await packets.getPacket(startSeconds, METADATA_ONLY);
  if (shown === null || shown.timestamp === startSeconds) return undefined;
  const last = await packets.getPacket(Infinity, METADATA_ONLY);
  const isOver =
    last?.timestamp === shown.timestamp &&
    shown.timestamp + shown.duration <= startSeconds;
  return isOver ? undefined : shown.timestamp;
}

/** The packets of a track at the times of one edit, the picture its start cuts at the start. */
export class EditPackets extends EncodedPacketSink {
  readonly #edit: PictureEdit;
  readonly #stored = new WeakMap<EncodedPacket, EncodedPacket>();

  constructor(track: InputVideoTrack, edit: PictureEdit) {
    super(track);
    this.#edit = edit;
  }

  override async getFirstPacket(
    options?: PacketRetrievalOptions,
  ): Promise<EncodedPacket | null> {
    return this.#played(await super.getFirstPacket(options));
  }

  override async getPacket(
    timestamp: number,
    options?: PacketRetrievalOptions,
  ): Promise<EncodedPacket | null> {
    return this.#played(
      await super.getPacket(this.#storedSeconds(timestamp), options),
    );
  }

  override async getNextPacket(
    packet: EncodedPacket,
    options?: PacketRetrievalOptions,
  ): Promise<EncodedPacket | null> {
    return this.#played(
      await super.getNextPacket(this.#stored.get(packet) ?? packet, options),
    );
  }

  override async getKeyPacket(
    timestamp: number,
    options?: PacketRetrievalOptions,
  ): Promise<EncodedPacket | null> {
    return this.#played(
      await super.getKeyPacket(this.#storedSeconds(timestamp), options),
    );
  }

  override async getNextKeyPacket(
    packet: EncodedPacket,
    options?: PacketRetrievalOptions,
  ): Promise<EncodedPacket | null> {
    return this.#played(
      await super.getNextKeyPacket(this.#stored.get(packet) ?? packet, options),
    );
  }

  #storedSeconds(playedSeconds: number): number {
    const { laterUnits, timescale } = this.#edit;
    if (laterUnits === 0) return playedSeconds;
    const units = playedSeconds * timescale;
    const whole = Math.round(units);
    const exact = Math.abs(units - whole) < 1e-3 ? whole : units;
    return (exact - laterUnits) / timescale;
  }

  #played(stored: EncodedPacket | null): EncodedPacket | null {
    const { cutPictureSeconds, startSeconds, laterUnits, timescale } =
      this.#edit;
    if (stored === null) return null;
    const placed =
      laterUnits === 0
        ? stored.timestamp
        : (Math.round(stored.timestamp * timescale) + laterUnits) / timescale;
    const timestamp = placed === cutPictureSeconds ? startSeconds : placed;
    if (timestamp === stored.timestamp) return stored;
    const played = stored.clone({ timestamp });
    this.#stored.set(played, stored);
    return played;
  }
}
