import {
  type EncodedPacket,
  EncodedPacketSink,
  type InputAudioTrack,
} from "mediabunny";
import { throwIfAborted } from "../abort.js";
import { ROUNDING_SCAN_BYTES } from "../media.js";
import type { AudioPacketBinding } from "../audio-binding.js";
import {
  type AudioPlaces,
  type AudioPlacesBinding,
  firstPacketTimes,
  PCM,
} from "./shared.js";

export class SoundPlaces {
  readonly #places: AudioPlaces;
  readonly #packets: EncodedPacketSink;
  readonly #resolution: number;
  readonly #removedDelay: number;
  readonly isUneven: boolean;

  constructor(
    places: AudioPlaces,
    packets: EncodedPacketSink,
    resolution: number,
    removedDelay: number,
  ) {
    this.#places = places;
    this.#packets = packets;
    this.#resolution = resolution;
    this.#removedDelay = removedDelay;
    this.isUneven = places.isUneven();
  }

  reach(targetSeconds: number): number {
    return this.#places.seekReach(targetSeconds);
  }

  async packets(
    from: number,
    to: number,
    signal: AbortSignal | undefined,
  ): Promise<readonly EncodedPacket[]> {
    const read: EncodedPacket[] = [];
    if (this.isUneven || this.reach(to) === 0) return read;
    let packet =
      (await this.#packets.getPacket(from - this.#removedDelay)) ??
      (await this.#packets.getFirstPacket());
    for (let bytes = 0; packet !== null && bytes < ROUNDING_SCAN_BYTES;) {
      throwIfAborted(signal);
      read.push(packet);
      if (packet.timestamp + this.#removedDelay >= to) break;
      bytes += packet.byteLength;
      packet = await this.#packets.getNextPacket(packet);
    }
    return read;
  }

  place(
    read: readonly EncodedPacket[],
    at: number,
    frames: number,
    timestamp: number,
  ): number {
    this.#places.restart();
    for (const packet of read)
      this.#places.push(
        unitsOf(packet.timestamp, this.#resolution, this.#removedDelay),
        packet.data,
      );
    return this.#places.place(
      at,
      frames,
      unitsOf(timestamp, this.#resolution, this.#removedDelay),
    );
  }

  free(): void {
    this.#places.free?.();
  }
}

function unitsOf(
  timestamp: number,
  resolution: number,
  removedDelay: number,
): number {
  return (
    Math.round(timestamp * resolution) + Math.round(removedDelay * resolution)
  );
}

export async function soundPlaces(
  track: InputAudioTrack,
  binding: AudioPlacesBinding & AudioPacketBinding,
  description: Uint8Array | null,
  sampleRate: number,
  removedDelay: number,
): Promise<SoundPlaces | undefined> {
  const packets = new EncodedPacketSink(track);
  const first = await firstPacketTimes(track, packets);
  if (first === undefined || !Number.isSafeInteger(first.resolution))
    return undefined;
  const codec = String(track.codec ?? track.internalCodecId);
  const config = description ?? new Uint8Array();
  const channels = track.numberOfChannels;
  const packetFrames = async (): Promise<Uint32Array> => {
    if (PCM.test(codec)) {
      const sampleBytes = Number(/\d+/.exec(codec)?.[0] ?? 8) / 8;
      return Uint32Array.from(
        first.byteLengths,
        (bytes) => bytes / sampleBytes / channels,
      );
    }
    const opening = await packets.getFirstPacket({ metadataOnly: true });
    const second = opening && (await packets.getNextPacket(opening));
    const seconds =
      second &&
      binding.audioPacketSeconds(
        codec,
        config,
        sampleRate,
        channels,
        second.data,
      );
    return seconds
      ? new Uint32Array(first.timestamps.length).fill(
          Math.round(seconds * sampleRate),
        )
      : new Uint32Array();
  };
  if (
    !binding.AudioPlaces.mayRound(
      Float64Array.from(first.timestamps),
      await packetFrames(),
      first.resolution,
      sampleRate,
    )
  )
    return undefined;
  const { resolution } = first;
  const places = new binding.AudioPlaces(
    codec,
    config,
    sampleRate,
    channels,
    resolution,
  );
  let packet = await packets.getFirstPacket();
  while (packet !== null && places.scans()) {
    places.push(
      unitsOf(packet.timestamp, resolution, removedDelay),
      packet.data,
    );
    packet = await packets.getNextPacket(packet);
  }
  places.open();
  return new SoundPlaces(places, packets, resolution, removedDelay);
}
