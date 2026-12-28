import type { AudioDecoderBinding, MediabunnyInput } from "./audio-binding.js";
import { TICKS_PER_SECOND } from "./generated/project-schema.js";
import type { BrowserAudioBlock } from "./media.js";
import { MediabunnyAudioDecoder } from "./mediabunny.js";

const WINDOW_SECONDS = 4;
const MAX_WINDOW_SAMPLES = 2 ** 22;

export type AudioRangeDecoder = Pick<
  MediabunnyAudioDecoder,
  "channelCount" | "refill" | "close"
>;

export interface SourceAudioBlock {
  readonly channels: number;
  readonly samples: Float32Array;
  readonly speakers?: BrowserAudioBlock["speakers"];
}

interface Window {
  readonly index: number;
  readonly rate: number;
  readonly block: BrowserAudioBlock;
}

export function windowLength(rate: number, channels: number): number {
  let length = WINDOW_SECONDS * rate;
  while (length * channels > MAX_WINDOW_SAMPLES) length = Math.ceil(length / 2);
  return length;
}

/**
 * A source's sound, decoded in windows that start at multiples of their length. A decoder's
 * output depends on where it starts, so a sample is the same whatever block asks for it.
 */
export class SourceAudio {
  readonly #sourceId: string;
  readonly #decoder: AudioRangeDecoder;
  #window: Window | undefined;

  constructor(sourceId: string, decoder: AudioRangeDecoder) {
    this.#sourceId = sourceId;
    this.#decoder = decoder;
  }

  static async open(
    sourceId: string,
    resource: MediabunnyInput,
    binding: AudioDecoderBinding,
    stream: number | undefined,
  ): Promise<SourceAudio> {
    const decoder = await MediabunnyAudioDecoder.open(
      sourceId,
      resource,
      binding,
      stream === undefined ? {} : { stream },
    );
    return new SourceAudio(sourceId, decoder);
  }

  /** `frames` samples from `first` at `rate`, silence outside the stream. */
  async block(
    first: number,
    frames: number,
    rate: number,
    signal?: AbortSignal,
  ): Promise<SourceAudioBlock> {
    const channels = this.#decoder.channelCount;
    const length = windowLength(rate, channels);
    const samples = new Float32Array(frames * channels);
    const indexes: number[] = [];
    for (
      let index = Math.max(0, Math.floor(first / length));
      index * length < first + frames;
      index += 1
    )
      indexes.push(index);
    const held = this.#window?.index;
    indexes.sort((a, b) => Number(b === held) - Number(a === held));
    let speakers: BrowserAudioBlock["speakers"];
    for (const index of indexes) {
      const { block } = await this.#windowAt(index, length, rate, signal);
      speakers = block.speakers;
      const from = Math.max(first, index * length);
      const to = Math.min(first + frames, (index + 1) * length);
      const offset = Number(block.startSample);
      block.channels.forEach((plane, channel) => {
        samples.set(
          plane.subarray(from - offset, to - offset),
          channel * frames + from - first,
        );
      });
    }
    return {
      channels,
      samples,
      ...(speakers === undefined ? {} : { speakers }),
    };
  }

  async #windowAt(
    index: number,
    length: number,
    rate: number,
    signal: AbortSignal | undefined,
  ): Promise<Window> {
    const held = this.#window;
    if (held?.index === index && held.rate === rate) return held;
    this.#window = undefined;
    const ticksAt = (sample: number) =>
      (BigInt(sample) * BigInt(TICKS_PER_SECOND)) / BigInt(rate);
    const block = await this.#decoder.refill(
      {
        sourceId: this.#sourceId,
        startMediaTimeTicks: ticksAt(index * length),
        endMediaTimeTicks: ticksAt((index + 1) * length) + 1n,
        generation: 0,
      },
      rate,
      signal,
    );
    return (this.#window = { index, rate, block });
  }

  close(): void {
    this.#window = undefined;
    this.#decoder.close();
  }
}
