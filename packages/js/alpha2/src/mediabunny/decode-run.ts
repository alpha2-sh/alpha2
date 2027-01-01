import type { AudioSample, AudioSampleSink, EncodedPacket } from "mediabunny";
import { throwIfAborted } from "../abort.js";
import { nextSampleOrStall } from "../decoder-stall.js";
import type { SoundPlaces } from "./audio-places.js";

const KEPT_SECONDS = 1;

export interface DecodeTrack {
  readonly sourceId: string;
  readonly sink: AudioSampleSink;
  readonly edited: boolean;
  readonly channelCount: number;
  readonly planeOrder: readonly number[] | undefined;
  readonly sourceRate: number;
  readonly places: SoundPlaces | undefined;
  readonly preroll: number;
  readonly removedDelay: number;
  readonly stallTimeoutMs: number;
  decodedAny: boolean;
}

export interface DecodedSpan {
  readonly planes: readonly Float32Array[];
  readonly streamStart: number | undefined;
  readonly expected: number | undefined;
}

interface DecodedPart {
  readonly at: number;
  readonly planes: readonly Float32Array[];
}

const endOf = ({ at, planes }: DecodedPart): number => at + planes[0].length;

export class DecodeRun {
  readonly #track: DecodeTrack;
  readonly #decodeFrom: number;
  readonly #samples: AsyncIterator<AudioSample>;
  #heldFrom: number;
  #held: DecodedPart[] = [];
  #streamStart: number | undefined;
  #expected: number | undefined;
  #ended = false;
  #packets: readonly EncodedPacket[] | undefined;

  constructor(track: DecodeTrack, start: number, end?: number) {
    this.#track = track;
    this.#heldFrom = start;
    this.#decodeFrom =
      start / track.sourceRate - track.preroll - (track.places?.reach ?? 0);
    this.#samples = track.sink
      .samples(
        this.#decodeFrom - track.removedDelay,
        end === undefined
          ? undefined
          : end / track.sourceRate - track.removedDelay,
      )
      [Symbol.asyncIterator]();
  }

  holds(start: number): boolean {
    return (
      start >= this.#heldFrom &&
      (this.#ended || start <= (this.#expected ?? this.#heldFrom))
    );
  }

  async read(
    start: number,
    end: number,
    signal: AbortSignal | undefined,
  ): Promise<DecodedSpan> {
    const planes = Array.from(
      { length: this.#track.channelCount },
      () => new Float32Array(end - start),
    );
    const copy = (part: DecodedPart): void => {
      const from = Math.max(part.at, start);
      const to = Math.min(endOf(part), end);
      if (to <= from) return;
      for (const [plane, data] of part.planes.entries())
        planes[plane].set(
          data.subarray(from - part.at, to - part.at),
          from - start,
        );
    };
    this.#held.forEach(copy);
    while (
      !this.#ended &&
      (this.#expected === undefined || this.#expected < end)
    ) {
      const part = await this.#next(signal);
      if (part === undefined) continue;
      copy(part);
      this.#held.push(part);
      this.#forget();
    }
    return {
      planes,
      streamStart: this.#streamStart,
      expected: this.#expected,
    };
  }

  stop(): void {
    this.#held = [];
    if (this.#ended) return;
    this.#ended = true;
    void this.#samples.return?.()?.catch(() => {});
  }

  #forget(): void {
    const from = (this.#expected ?? 0) - KEPT_SECONDS * this.#track.sourceRate;
    let passed = 0;
    while (endOf(this.#held[passed]) <= from) passed += 1;
    if (passed === 0) return;
    this.#heldFrom = Math.max(this.#heldFrom, endOf(this.#held[passed - 1]));
    this.#held.splice(0, passed);
  }

  async #next(
    signal: AbortSignal | undefined,
  ): Promise<DecodedPart | undefined> {
    const track = this.#track;
    this.#packets ??=
      (await track.places?.packets(
        this.#decodeFrom,
        this.#heldFrom / track.sourceRate,
        signal,
      )) ?? [];
    const next = await nextSampleOrStall(this.#samples, {
      stallMs: track.stallTimeoutMs,
      signal,
      sourceId: track.sourceId,
      kind: "audio",
    });
    if (next.done) {
      this.#ended = true;
      return undefined;
    }
    const sample = next.value;
    try {
      throwIfAborted(signal);
      return this.#placed(sample);
    } finally {
      sample.close();
    }
  }

  #placed(sample: AudioSample): DecodedPart | undefined {
    const {
      channelCount,
      sourceRate: rate,
      planeOrder: order,
      places,
      removedDelay,
    } = this.#track;
    if (sample.numberOfChannels !== channelCount)
      throw new RangeError(
        `audio track changed from ${channelCount} to ${sample.numberOfChannels} channels`,
      );
    if (sample.sampleRate !== rate)
      throw new RangeError(
        `audio track changed from ${rate} Hz to ${sample.sampleRate} Hz`,
      );
    this.#track.decodedAny = true;
    const length = sample.numberOfFrames;
    const timestamp = sample.timestamp + removedDelay;
    let at = Math.round(timestamp * rate);
    let skip = 0;
    if (this.#expected === undefined) {
      if (places !== undefined)
        at = places.place(this.#packets ?? [], at, length, sample.timestamp);
      this.#packets = [];
      // mediabunny starts at the packet holding the requested time, so a later first sample
      // is the stream's first.
      if (timestamp > this.#decodeFrom) this.#streamStart = at;
    } else {
      const ahead = at - this.#expected;
      const tolerance = this.#track.edited
        ? 2
        : Math.max(length, Math.ceil(rate / 500));
      if (Math.abs(ahead) < tolerance) at = this.#expected;
      else if (ahead < 0) {
        skip = Math.min(length, -ahead);
        at = this.#expected;
      }
    }
    this.#expected = at + length - skip;
    if (skip === length || this.#expected <= this.#heldFrom) return undefined;
    const planes = new Array<Float32Array>(channelCount);
    for (let plane = 0; plane < channelCount; plane += 1) {
      const data = new Float32Array(length);
      sample.copyTo(data, { planeIndex: plane, format: "f32-planar" });
      planes[order === undefined ? plane : order[plane]] = data.subarray(skip);
    }
    return { at, planes };
  }
}
