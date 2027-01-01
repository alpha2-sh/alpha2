import type { EncodedPacket, OutputFormat } from "mediabunny";

interface ClusterBlock {
  readonly chunk: { readonly data: Uint8Array; readonly duration: number };
}

interface EbmlElement {
  readonly id: number;
  readonly data: unknown;
}

interface MatroskaMuxer {
  createBlockElement(
    block: ClusterBlock,
    clusterMsTimestamp: number,
    isLastOfTrack: boolean,
  ): EbmlElement;
}

interface MuxerSource {
  _createMuxer(...output: unknown[]): MatroskaMuxer;
}

const BLOCK_GROUP = 0xa0;
const BLOCK = 0xa1;
const BLOCK_DURATION = 0x9b;
const DISCARD_PADDING = 0x75a2;
const FLAGS_AT = 3;

// RFC 9559, 5.1.3.5.7: the padding is a signed integer of nanoseconds, in a BlockGroup alone, and
// 10.1: the flags of a Block have no keyframe bit.
function withPadding(
  { id, data }: EbmlElement,
  keptSeconds: number,
  paddingSeconds: number,
): EbmlElement {
  const padding = new DataView(new ArrayBuffer(8));
  padding.setBigInt64(0, BigInt(Math.round(paddingSeconds * 1e9)));
  const stated = {
    id: DISCARD_PADDING,
    data: new Uint8Array(padding.buffer),
  };
  if (id === BLOCK_GROUP)
    return { id, data: [...(data as readonly unknown[]), stated] };
  const [prelude, ...payload] = data as readonly Uint8Array[];
  const header = prelude.slice();
  header[FLAGS_AT] &= 0x7f;
  return {
    id: BLOCK_GROUP,
    data: [
      { id: BLOCK, data: [header, ...payload] },
      { id: BLOCK_DURATION, data: Math.round(keptSeconds * 1_000) },
      stated,
    ],
  };
}

/** Ends an encoded track where its sound does: an encoder fills its last packets with silence. */
export class SoundEnd {
  #sampleRate: number | undefined;
  readonly #paddingSeconds = new WeakMap<Uint8Array, number>();
  #writtenSeconds = 0;
  #isComplete = false;

  /** `sampleRate` is that of the packets, by default that of the sound written. */
  constructor(sampleRate?: number) {
    this.#sampleRate = sampleRate;
  }

  written(untilSeconds: number, sampleRate: number): void {
    this.#sampleRate ??= sampleRate;
    this.#writtenSeconds = Math.max(this.#writtenSeconds, untilSeconds);
  }

  complete(): void {
    this.#isComplete = true;
  }

  cut(packet: EncodedPacket): void {
    const sampleRate = this.#sampleRate;
    if (!this.#isComplete || sampleRate === undefined) return;
    const samples = (seconds: number): number =>
      Math.round(seconds * sampleRate);
    const end = samples(this.#writtenSeconds);
    const start = Math.min(samples(packet.timestamp), end);
    const duration = samples(packet.duration);
    const kept = Math.min(duration, end - start);
    if (kept === duration) return;
    const times = packet as { timestamp: number; duration: number };
    times.timestamp = start / sampleRate;
    times.duration = kept / sampleRate;
    this.#paddingSeconds.set(packet.data, (duration - kept) / sampleRate);
  }

  statedByMatroska<Format extends OutputFormat>(format: Format): Format {
    const source = format as unknown as MuxerSource;
    const createMuxer = source._createMuxer.bind(format);
    source._createMuxer = (...output) => {
      const muxer = createMuxer(...output);
      const createBlock = muxer.createBlockElement.bind(muxer);
      muxer.createBlockElement = (block, clusterMsTimestamp, isLastOfTrack) => {
        const padding = this.#paddingSeconds.get(block.chunk.data);
        const element = createBlock(block, clusterMsTimestamp, isLastOfTrack);
        return padding === undefined
          ? element
          : withPadding(element, block.chunk.duration, padding);
      };
      return muxer;
    };
    return format;
  }
}
