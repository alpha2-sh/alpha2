import {
  type EncodedPacket,
  EncodedPacketSink,
  type InputVideoTrack,
  type PacketRetrievalOptions,
} from "mediabunny";
import { editList } from "../media.js";
import type { MediabunnyInput } from "./shared.js";

/** One range of a track's pictures and where it plays, in seconds of the movie. */
export interface PictureEdit {
  readonly startSeconds: number;
  readonly endSeconds: number;
  /** The last time before `endSeconds` that the track can state. */
  readonly lastSeconds: number;
  /** The time mediabunny gives the picture on screen at `startSeconds`, when it began before. */
  readonly cutPictureSeconds: number | undefined;
}

export const WHOLE_TRACK: PictureEdit = {
  startSeconds: 0,
  endSeconds: Infinity,
  lastSeconds: Infinity,
  cutPictureSeconds: undefined,
};

/**
 * The edits `track` plays. mediabunny places packets by the first one and gives out those before
 * and after it too; {@link EditPackets} and `PictureSink` apply the rest.
 */
export async function readPictureEdits(
  resource: MediabunnyInput,
  track: InputVideoTrack,
): Promise<readonly PictureEdit[]> {
  const list = await editList(resource, "vide", track.number);
  const only = list?.edits.length === 1 ? list.edits[0] : undefined;
  const edit =
    list === undefined || only === undefined
      ? WHOLE_TRACK
      : {
          startSeconds: only.start / list.timescale,
          endSeconds: only.end / list.timescale,
          lastSeconds: (only.end - 1) / list.timescale,
          cutPictureSeconds: undefined,
        };
  return [{ ...edit, cutPictureSeconds: await cutPicture(track, edit) }];
}

async function cutPicture(
  track: InputVideoTrack,
  { startSeconds }: PictureEdit,
): Promise<number | undefined> {
  const packets = new EncodedPacketSink(track);
  const metadataOnly = { metadataOnly: true };
  const first = await packets.getFirstPacket(metadataOnly);
  if (first === null || first.timestamp >= startSeconds) return undefined;
  const shown = await packets.getPacket(startSeconds, metadataOnly);
  if (shown === null || shown.timestamp === startSeconds) return undefined;
  const last = await packets.getPacket(Infinity, metadataOnly);
  const isOver =
    last?.timestamp === shown.timestamp &&
    shown.timestamp + shown.duration <= startSeconds;
  return isOver ? undefined : shown.timestamp;
}

/** The packets one edit plays or needs, the picture its start cuts at the start. */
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
    return this.#played(await super.getPacket(timestamp, options));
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
    return this.#played(await super.getKeyPacket(timestamp, options));
  }

  override async getNextKeyPacket(
    packet: EncodedPacket,
    options?: PacketRetrievalOptions,
  ): Promise<EncodedPacket | null> {
    return this.#played(
      await super.getNextKeyPacket(this.#stored.get(packet) ?? packet, options),
    );
  }

  #played(stored: EncodedPacket | null): EncodedPacket | null {
    const { cutPictureSeconds, startSeconds } = this.#edit;
    if (
      stored === null ||
      cutPictureSeconds === undefined ||
      stored.timestamp !== cutPictureSeconds
    )
      return stored;
    const played = stored.clone({ timestamp: startSeconds });
    this.#stored.set(played, stored);
    return played;
  }
}
