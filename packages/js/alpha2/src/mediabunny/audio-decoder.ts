import {
  ALL_FORMATS,
  AudioSampleSink,
  EncodedPacketSink,
  Input,
  type Source,
} from "mediabunny";
import { throwIfAborted } from "../abort.js";
import { readAudioSpeakers } from "../audio-layout.js";
import { decoderOrderKey, decoderPlaneOrder } from "../decoder-order.js";
import { nextSampleOrStall } from "../decoder-stall.js";
import {
  DecodeUnavailableError,
  decodeRefusalMessage,
  type TrackDecodeFacts,
} from "../hdr-frames.js";
import {
  type AudioDecoderRefillRequest,
  type AudioFrameGrid,
  audioFrameGrid,
  type AudioSpeaker,
  type BrowserAudioBlock,
  type BrowserAudioDecoder,
  MAX_AUDIO_CHANNELS,
  placeOnAudioFrameGrid,
  readMatroskaCodecDelay,
  validateStallTimeout,
} from "../media.js";
import { mediaSource } from "../media-source.js";
import { type DecodableAudioTrack, probeAudioDecode } from "./probe.js";
import {
  type AudioResampler,
  type AudioDecoderBinding,
  bufferBytes,
  byteLength,
  byteReader,
  DEFAULT_STALL_TIMEOUT_MS,
  firstPacketTimes,
  type MediabunnyInput,
} from "./shared.js";

const SOURCE_SAMPLE_RATES = { min: 1_000, max: 768_000 } as const;

// Decoding starts this early because each mediabunny iteration starts a fresh decoder without
// history (AAC's first frame lacks the previous frame's overlap).
const AUDIO_PREROLL_SECONDS = 0.1;
// Opus converges slowly after a seek: 100 ms early is still 2e-2 off, 400 ms is under 1e-6.
const OPUS_PREROLL_SECONDS = 0.4;

function opusPreSkip(description: Uint8Array | null): number {
  if (
    description === null ||
    description.length < 12 ||
    new TextDecoder().decode(description.subarray(0, 8)) !== "OpusHead"
  )
    return 0;
  return description[10] | (description[11] << 8);
}

/**
 * Optional mediabunny audio demux/decode adapter with project-rate resampling, placing samples as
 * a native host does (including the {@link audioFrameGrid}). Keeps every channel, 1 to
 * {@link MAX_AUDIO_CHANNELS}, reordered to `FFmpeg`'s plane order where a browser decoder differs
 * (Safari's AAC).
 */
export class MediabunnyAudioDecoder implements BrowserAudioDecoder {
  readonly #sourceId: string;
  readonly #input: Input;
  readonly #sink: AudioSampleSink;
  readonly #channelCount: number;
  /**
   * The speaker each plane feeds. `null` when the source declares no layout; the engine then
   * assumes `FFmpeg`'s default for the channel count.
   */
  readonly speakers: readonly AudioSpeaker[] | null;
  /**
   * Delivered plane to speaker-order index ({@link decoderPlaneOrder}); `undefined` if identity.
   */
  readonly #planeOrder: readonly number[] | undefined;
  readonly #sourceRate: number;
  readonly #grid: AudioFrameGrid | undefined;
  readonly #preroll: number;
  /** Matroska `CodecDelay` in seconds, which mediabunny does not subtract. */
  readonly #delay: number;
  readonly #binding: AudioDecoderBinding;
  readonly #facts: TrackDecodeFacts;
  readonly #stallTimeoutMs: number;
  #resampler?: { targetRate: number; resampler: AudioResampler };
  #closed = false;

  private constructor(
    sourceId: string,
    input: Input,
    sink: AudioSampleSink,
    channelCount: number,
    speakers: readonly AudioSpeaker[] | null,
    planeOrder: readonly number[] | undefined,
    sourceRate: number,
    grid: AudioFrameGrid | undefined,
    preroll: number,
    delay: number,
    binding: AudioDecoderBinding,
    facts: TrackDecodeFacts,
    stallTimeoutMs: number,
  ) {
    this.#stallTimeoutMs = stallTimeoutMs;
    this.#sourceId = sourceId;
    this.#input = input;
    this.#sink = sink;
    this.#channelCount = channelCount;
    this.speakers = speakers;
    this.#planeOrder = planeOrder;
    this.#sourceRate = sourceRate;
    this.#grid = grid;
    this.#preroll = preroll;
    this.#delay = delay;
    this.#binding = binding;
    this.#facts = facts;
  }

  /**
   * Opens `resource`'s primary audio track, or with `options.stream` the audio track at that
   * position among the file's audio tracks in container order (a clip's `audio.stream`).
   * `options.stallTimeoutMs` (default 5000) is the active time a refill waits for the next decoded
   * samples. Rejects with code `AUDIO_STREAM_MISSING` when there is no such track, with
   * `RangeError` for more than {@link MAX_AUDIO_CHANNELS} channels, a rate outside 1 kHz to
   * 768 kHz or an invalid stall limit, and with {@link DecodeUnavailableError} when this browser
   * cannot decode it.
   */
  static async open(
    sourceId: string,
    resource: MediabunnyInput,
    binding: AudioDecoderBinding,
    options: {
      readonly stream?: number;
      readonly stallTimeoutMs?: number;
    } = {},
  ): Promise<MediabunnyAudioDecoder> {
    const stallTimeoutMs = options.stallTimeoutMs ?? DEFAULT_STALL_TIMEOUT_MS;
    validateStallTimeout(stallTimeoutMs);
    const source: Source = mediaSource(resource);
    const input = new Input({ source, formats: ALL_FORMATS });
    const track =
      options.stream === undefined
        ? await input.getPrimaryAudioTrack()
        : ((await input.getAudioTracks())[options.stream] ?? null);
    if (track === null) {
      input.dispose();
      throw Object.assign(
        new Error(
          options.stream === undefined
            ? "mediabunny input has no audio track"
            : `mediabunny input has no audio stream ${options.stream}`,
        ),
        { code: "AUDIO_STREAM_MISSING" },
      );
    }
    if (
      track.numberOfChannels < 1 ||
      track.numberOfChannels > MAX_AUDIO_CHANNELS
    ) {
      input.dispose();
      throw new RangeError(
        `audio with ${track.numberOfChannels} channels is unsupported: the engine takes 1 to ${MAX_AUDIO_CHANNELS}`,
      );
    }
    let speakers: AudioSpeaker[] | null;
    let description: Uint8Array | null;
    let planeOrder: readonly number[] | null;
    let decodable: DecodableAudioTrack;
    try {
      const config = await track.getDecoderConfig();
      description = bufferBytes(config?.description);
      // An AC-3, E-AC-3 or DTS stream declares its layout in its frames.
      let firstPacket: Promise<Uint8Array | null> | undefined;
      const readFirstPacket = () =>
        (firstPacket ??= new EncodedPacketSink(track)
          .getFirstPacket()
          .then((packet) => packet?.data ?? null));
      const declared = await readAudioSpeakers(
        binding,
        byteReader(resource),
        byteLength(resource),
        track,
        description,
        readFirstPacket,
      );
      decodable = await probeAudioDecode(
        sourceId,
        track,
        declared,
        description,
        binding,
      );
      speakers = decodable.speakers;
      // The measured order does not cover an added LFE, which the decoder puts in native order.
      planeOrder = decodable.addedLfe
        ? null
        : await decoderPlaneOrder(
            decoderOrderKey(
              binding,
              track.codec,
              description,
              track.numberOfChannels,
              track.codec === "ac3" || track.codec === "eac3"
                ? await readFirstPacket()
                : null,
            ),
          );
    } catch (error) {
      input.dispose();
      throw error;
    }
    const channelCount = decodable.channels;
    if (channelCount > MAX_AUDIO_CHANNELS) {
      input.dispose();
      throw new RangeError(
        `audio decoded to ${channelCount} channels is unsupported: the engine takes 1 to ${MAX_AUDIO_CHANNELS}`,
      );
    }
    // An implicitly signalled AAC extension decodes at twice the header's rate.
    const sourceRate = decodable.sampleRate;
    if (
      !Number.isInteger(sourceRate) ||
      sourceRate < SOURCE_SAMPLE_RATES.min ||
      sourceRate > SOURCE_SAMPLE_RATES.max
    ) {
      input.dispose();
      throw new RangeError(
        `the source's audio is ${sourceRate} Hz, and alpha2 reads audio from ${SOURCE_SAMPLE_RATES.min} Hz to ${SOURCE_SAMPLE_RATES.max} Hz`,
      );
    }
    let grid: AudioFrameGrid | undefined;
    let delay: number;
    try {
      const first = await firstPacketTimes(track, new EncodedPacketSink(track));
      // Native hosts subtract `CodecDelay`, so the samples line up with the same encode in MP4.
      const codecDelay = await readMatroskaCodecDelay(resource, track.id);
      let packetGrid: AudioFrameGrid | undefined;
      if (first === undefined) delay = codecDelay / 1e9;
      else {
        const delayUnits = Math.round((codecDelay * first.resolution) / 1e9);
        delay = delayUnits / first.resolution;
        packetGrid = audioFrameGrid(
          first.timestamps.map((timestamp) => timestamp - delayUnits),
          first.resolution,
          sourceRate,
        );
      }
      // WebCodecs Opus drops the pre-skip from the first frame after each configure.
      const preSkip = track.codec === "opus" ? opusPreSkip(description) : 0;
      grid =
        packetGrid === undefined
          ? undefined
          : { ...packetGrid, anchor: packetGrid.anchor - preSkip };
    } catch (error) {
      input.dispose();
      throw error;
    }
    return new MediabunnyAudioDecoder(
      sourceId,
      input,
      new AudioSampleSink(track),
      channelCount,
      speakers,
      planeOrder === null ||
        planeOrder.length !== channelCount ||
        planeOrder.every((engine, plane) => engine === plane)
        ? undefined
        : planeOrder,
      sourceRate,
      grid,
      track.codec === "opus" ? OPUS_PREROLL_SECONDS : AUDIO_PREROLL_SECONDS,
      delay,
      binding,
      {
        kind: "audio",
        codec: track.codec ?? null,
        channels: track.numberOfChannels,
        ...(speakers === null ? {} : { layout: speakers }),
      },
      stallTimeoutMs,
    );
  }

  #resamplerTo(targetRate: number): AudioResampler {
    if (this.#resampler?.targetRate !== targetRate) {
      this.#resampler?.resampler.free?.();
      this.#resampler = {
        targetRate,
        resampler: new this.#binding.AudioResampler(
          this.#sourceRate,
          targetRate,
        ),
      };
    }
    return this.#resampler.resampler;
  }

  /**
   * Decodes the interval at `projectSampleRate`, plus two samples each side; silence outside the
   * stream. Rejects when closed, for another source or empty interval, at once on abort, or when
   * the track changes format mid-stream; with {@link DecodeUnavailableError} when the browser's
   * decoder fails, and with `DECODE_STALLED` when it delivers nothing for the stall limit.
   */
  async refill(
    request: AudioDecoderRefillRequest,
    projectSampleRate: number,
    signal?: AbortSignal,
  ): Promise<BrowserAudioBlock> {
    if (this.#closed) throw new Error("mediabunny decoder is closed");
    if (request.sourceId !== this.#sourceId)
      throw new Error(`decoder source mismatch: ${request.sourceId}`);
    if (request.endMediaTimeTicks <= request.startMediaTimeTicks)
      throw new RangeError("audio refill range must be non-empty");
    if (!Number.isInteger(projectSampleRate) || projectSampleRate <= 0)
      throw new RangeError("invalid project sample rate");
    throwIfAborted(signal);

    const firstSample = Math.max(
      0,
      ticksToSampleFloor(request.startMediaTimeTicks, projectSampleRate) - 2,
    );
    const lastSample =
      ticksToSampleCeil(request.endMediaTimeTicks, projectSampleRate) + 2;
    const frames = Math.max(1, lastSample - firstSample);
    const rate = this.#sourceRate;
    const channelCount = this.#channelCount;
    const resampler = this.#resamplerTo(projectSampleRate);
    const sourceStart = resampler.sourceStart(firstSample);
    const sourceEnd = resampler.sourceEnd(firstSample + frames);
    const source = Array.from(
      { length: channelCount },
      () => new Float32Array(sourceEnd - sourceStart),
    );
    const decodeFrom = sourceStart / rate - this.#preroll;
    let streamStart: number | undefined;
    let expected: number | undefined;
    const delay = this.#delay;
    const iterator = this.#sink
      .samples(decodeFrom + delay, sourceEnd / rate + delay)
      [Symbol.asyncIterator]();
    let ended = false;
    try {
      for (;;) {
        // A decoder that stops delivering would otherwise hold the refill, and a cancel, forever.
        const next = await nextSampleOrStall(iterator, {
          stallMs: this.#stallTimeoutMs,
          signal,
          sourceId: this.#sourceId,
          kind: "audio",
        });
        if (next.done) {
          ended = true;
          break;
        }
        const sample = next.value;
        try {
          throwIfAborted(signal);
          if (sample.numberOfChannels !== channelCount)
            throw new RangeError(
              `audio track changed from ${channelCount} to ${sample.numberOfChannels} channels`,
            );
          if (sample.sampleRate !== rate)
            throw new RangeError(
              `audio track changed from ${rate} Hz to ${sample.sampleRate} Hz`,
            );
          const length = sample.numberOfFrames;
          const timestamp = sample.timestamp - delay;
          let at = Math.round(timestamp * rate);
          let skip = 0;
          if (expected === undefined) {
            if (this.#grid !== undefined)
              at = placeOnAudioFrameGrid(this.#grid, at, length);
            // mediabunny starts at the packet holding the requested time, so a later first sample
            // is the stream's first.
            if (timestamp > decodeFrom) streamStart = at;
          } else {
            const ahead = at - expected;
            const tolerance = Math.max(length, Math.ceil(rate / 500));
            if (Math.abs(ahead) < tolerance) at = expected;
            else if (ahead < 0) {
              skip = Math.min(length, -ahead);
              at = expected;
            }
          }
          expected = at + length - skip;
          const from = Math.max(at, sourceStart);
          const to = Math.min(at + length - skip, sourceEnd);
          if (to <= from) continue;
          const data = new Float32Array(length);
          const order = this.#planeOrder;
          for (let plane = 0; plane < channelCount; plane += 1) {
            sample.copyTo(data, { planeIndex: plane, format: "f32-planar" });
            source[order === undefined ? plane : order[plane]].set(
              data.subarray(skip + from - at, skip + to - at),
              from - sourceStart,
            );
          }
        } finally {
          sample.close();
        }
      }
    } catch (error) {
      if (!ended) void iterator.return?.()?.catch(() => {});
      if (
        typeof DOMException !== "undefined" &&
        error instanceof DOMException &&
        error.name !== "AbortError"
      ) {
        const facts = { ...this.#facts, browserError: error.message };
        throw new DecodeUnavailableError(
          decodeRefusalMessage(this.#sourceId, facts),
          facts,
          { cause: error },
        );
      }
      throw error;
    }
    // A band-limited reading of the edge samples would ring past the stream.
    const first =
      streamStart === undefined
        ? firstSample
        : Math.max(firstSample, resampler.targetAtOrAfter(streamStart));
    const end =
      expected === undefined
        ? firstSample
        : expected < sourceEnd
          ? Math.min(firstSample + frames, resampler.targetAtOrAfter(expected))
          : firstSample + frames;
    const channels = source.map((plane) => {
      const output = new Float32Array(frames);
      if (end > first)
        output.set(
          resampler.resample(plane, sourceStart, first, end - first),
          first - firstSample,
        );
      return output;
    });
    return {
      sourceId: this.#sourceId,
      startSample: BigInt(firstSample),
      generation: request.generation,
      sampleRate: projectSampleRate,
      ...(this.speakers === null ? {} : { speakers: this.speakers }),
      channels,
    };
  }

  close(): void {
    if (!this.#closed) {
      this.#closed = true;
      this.#resampler?.resampler.free?.();
      this.#resampler = undefined;
      this.#input.dispose();
    }
  }
}

function ticksToSampleFloor(ticks: bigint, sampleRate: number): number {
  return Number((ticks * BigInt(sampleRate)) / 120_000n);
}

function ticksToSampleCeil(ticks: bigint, sampleRate: number): number {
  const rate = BigInt(sampleRate);
  return Number((ticks * rate + 119_999n) / 120_000n);
}
