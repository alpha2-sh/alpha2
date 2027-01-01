import { EncodedPacketSink, Input, type Source } from "mediabunny";
import { INPUT_FORMATS } from "./input-formats.js";
import { raceAbort, throwIfAborted } from "../abort.js";
import { readAudioSpeakers } from "../audio-layout.js";
import { coded } from "../coded-error.js";
import { decodeFailureOf } from "../decoder-fallback.js";
import { decoderOrderKey, decoderPlaneOrder } from "../decoder-order.js";
import type { TrackDecodeFacts } from "../hdr-frames.js";
import {
  type AudioDecoderRefillRequest,
  audioFrameGrid,
  type AudioSpeaker,
  type BrowserAudioBlock,
  type BrowserAudioDecoder,
  MAX_AUDIO_CHANNELS,
  validateStallTimeout,
} from "../media.js";
import { mediaSource } from "../media-source.js";
import { AudioTrackSink } from "./audio-track-sink.js";
import { readSoundEdits } from "./sound-edits.js";
import { DecodeRun, type DecodedSpan, type DecodeTrack } from "./decode-run.js";
import { probeAudioDecode, streamSound } from "./probe.js";
import {
  type AudioResampler,
  type AudioDecoderBinding,
  bufferBytes,
  byteLength,
  byteReader,
  DEFAULT_STALL_TIMEOUT_MS,
  defaultAudioTrack,
  firstPacketTimes,
  type MediabunnyInput,
  removedEncoderDelay,
} from "./shared.js";

const SOURCE_CACHE_BYTES = 1024 * 1024;
const IDLE_CLOSE_MS = 10_000;
const SOURCE_SAMPLE_RATES = { min: 1_000, max: 768_000 } as const;

/**
 * Optional mediabunny audio demux/decode adapter with project-rate resampling, placing samples as
 * a native host does (including the {@link audioFrameGrid}). Keeps every channel, 1 to
 * {@link MAX_AUDIO_CHANNELS}, reordered to `FFmpeg`'s plane order where a browser decoder differs
 * (Safari's AAC).
 */
export class MediabunnyAudioDecoder implements BrowserAudioDecoder {
  readonly #track: DecodeTrack;
  readonly #input: Input;
  /**
   * The speaker each plane feeds. `null` when the source declares no layout; the engine then
   * assumes `FFmpeg`'s default for the channel count.
   */
  readonly speakers: readonly AudioSpeaker[] | null;
  readonly #binding: AudioDecoderBinding;
  readonly #facts: TrackDecodeFacts;
  #resampler?: { targetRate: number; resampler: AudioResampler };
  #run: DecodeRun | undefined;
  #idle: ReturnType<typeof setTimeout> | undefined;
  #closed = false;

  private constructor(
    track: DecodeTrack,
    input: Input,
    speakers: readonly AudioSpeaker[] | null,
    binding: AudioDecoderBinding,
    facts: TrackDecodeFacts,
  ) {
    this.#track = track;
    this.#input = input;
    this.speakers = speakers;
    this.#binding = binding;
    this.#facts = facts;
  }

  /**
   * Opens `resource`'s primary audio track, or with `options.stream` the audio track at that
   * position among the file's audio tracks in container order (a clip's `audio.stream`).
   * `options.stallTimeoutMs` (default 5000) is the active time a refill waits for the next decoded
   * samples. Rejects with code `AUDIO_STREAM_MISSING` when there is no such track, with
   * `RangeError` for more than {@link MAX_AUDIO_CHANNELS} channels, a rate outside 1 kHz to
   * 768 kHz or an invalid stall limit, and with `DecodeUnavailableError` when this browser
   * cannot decode it. Aborting `options.signal` rejects with its reason at once.
   */
  static async open(
    sourceId: string,
    resource: MediabunnyInput,
    binding: AudioDecoderBinding,
    options: {
      readonly stream?: number;
      readonly stallTimeoutMs?: number;
      readonly signal?: AbortSignal;
    } = {},
  ): Promise<MediabunnyAudioDecoder> {
    const stallTimeoutMs = options.stallTimeoutMs ?? DEFAULT_STALL_TIMEOUT_MS;
    validateStallTimeout(stallTimeoutMs);
    const source: Source = mediaSource(resource, {
      cacheBytes: SOURCE_CACHE_BYTES,
    });
    const input = new Input({ source, formats: INPUT_FORMATS });
    try {
      return await raceAbort(
        MediabunnyAudioDecoder.#opened(
          sourceId,
          resource,
          input,
          binding,
          options.stream,
          stallTimeoutMs,
        ),
        options.signal,
        (decoder) => decoder.close(),
      );
    } catch (error) {
      input.dispose();
      throw error;
    }
  }

  static async #opened(
    sourceId: string,
    resource: MediabunnyInput,
    input: Input,
    binding: AudioDecoderBinding,
    stream: number | undefined,
    stallTimeoutMs: number,
  ): Promise<MediabunnyAudioDecoder> {
    const track =
      stream === undefined
        ? await defaultAudioTrack(input)
        : ((await input.getAudioTracks())[stream] ?? null);
    if (track === null) {
      throw coded(
        "AUDIO_STREAM_MISSING",
        stream === undefined
          ? "mediabunny input has no audio track"
          : `mediabunny input has no audio stream ${stream}`,
      );
    }
    const packets = new EncodedPacketSink(track);
    const { channels } = await streamSound(track, packets, binding);
    if (channels < 1 || channels > MAX_AUDIO_CHANNELS) {
      throw new RangeError(
        `audio with ${channels} channels is unsupported: the engine takes 1 to ${MAX_AUDIO_CHANNELS}`,
      );
    }
    const config = await track.getDecoderConfig();
    const description = bufferBytes(config?.description);
    // An AC-3, E-AC-3 or DTS stream declares its layout in its frames.
    let firstPacket: Promise<Uint8Array | null> | undefined;
    const readFirstPacket = () =>
      (firstPacket ??= packets
        .getFirstPacket()
        .then((packet) => packet?.data ?? null));
    const declared = await readAudioSpeakers(
      binding,
      byteReader(resource),
      byteLength(resource),
      { number: track.number, codec: track.codec, numberOfChannels: channels },
      description,
      readFirstPacket,
    );
    const decodable = await probeAudioDecode(
      sourceId,
      track,
      declared,
      description,
      binding,
    );
    const { speakers } = decodable;
    // The measured order does not cover an added LFE, which the decoder puts in native order.
    const planeOrder = decodable.addedLfe
      ? null
      : await decoderPlaneOrder(
          decoderOrderKey(
            binding,
            track.codec,
            description,
            channels,
            track.codec === "ac3" || track.codec === "eac3"
              ? await readFirstPacket()
              : null,
          ),
        );
    const channelCount = decodable.channels;
    if (channelCount > MAX_AUDIO_CHANNELS) {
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
      throw new RangeError(
        `the source's audio is ${sourceRate} Hz, and alpha2 reads audio from ${SOURCE_SAMPLE_RATES.min} Hz to ${SOURCE_SAMPLE_RATES.max} Hz`,
      );
    }
    const removedDelay = await removedEncoderDelay(resource, track);
    const edits = await readSoundEdits(resource, track);
    const first = await firstPacketTimes(track, new EncodedPacketSink(track));
    const grid =
      first === undefined || edits.length > 0
        ? undefined
        : audioFrameGrid(
            first.timestamps.map(
              (timestamp) =>
                timestamp + Math.round(removedDelay * first.resolution),
            ),
            first.resolution,
            sourceRate,
          );
    return new MediabunnyAudioDecoder(
      {
        sourceId,
        sink: new AudioTrackSink(track, binding, edits),
        edited: edits.length > 0,
        channelCount,
        planeOrder:
          planeOrder === null ||
          planeOrder.length !== channelCount ||
          planeOrder.every((engine, plane) => engine === plane)
            ? undefined
            : planeOrder,
        sourceRate,
        grid,
        preroll: binding.audioSeekPreroll(
          track.codec ?? undefined,
          description ?? undefined,
          track.sampleRate,
        ),
        removedDelay,
        stallTimeoutMs,
        decodedAny: false,
      },
      input,
      speakers,
      binding,
      {
        kind: "audio",
        codec: track.codec ?? null,
        channels,
        ...(speakers === null ? {} : { layout: speakers }),
      },
    );
  }

  #resamplerTo(targetRate: number): AudioResampler {
    if (this.#resampler?.targetRate !== targetRate) {
      this.#resampler?.resampler.free?.();
      this.#resampler = {
        targetRate,
        resampler: new this.#binding.AudioResampler(
          this.#track.sourceRate,
          targetRate,
        ),
      };
    }
    return this.#resampler.resampler;
  }

  /** Planes of every block. */
  get channelCount(): number {
    return this.#track.channelCount;
  }

  /**
   * Decodes the interval at `projectSampleRate`, plus two samples each side; silence outside the
   * stream. Rejects when closed, for another source or empty interval, at once on abort, or when
   * the track changes format mid-stream; with `DecodeUnavailableError` when the browser's
   * decoder fails before the track decoded any audio, else with the failure itself, and with
   * `DECODE_STALLED` when it delivers nothing for the stall limit.
   */
  async refill(
    request: AudioDecoderRefillRequest,
    projectSampleRate: number,
    signal?: AbortSignal,
  ): Promise<BrowserAudioBlock> {
    if (this.#closed) throw new Error("mediabunny decoder is closed");
    if (request.sourceId !== this.#track.sourceId)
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
    const resampler = this.#resamplerTo(projectSampleRate);
    const sourceStart = resampler.sourceStart(firstSample);
    const sourceEnd = resampler.sourceEnd(firstSample + frames);
    const { planes, streamStart, expected } = await this.#read(
      sourceStart,
      sourceEnd,
      signal,
    );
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
    const channels = planes.map((plane) => {
      const output = new Float32Array(frames);
      if (end > first)
        output.set(
          resampler.resample(plane, sourceStart, first, end - first),
          first - firstSample,
        );
      return output;
    });
    return {
      sourceId: this.#track.sourceId,
      startSample: BigInt(firstSample),
      generation: request.generation,
      sampleRate: projectSampleRate,
      ...(this.speakers === null ? {} : { speakers: this.speakers }),
      channels,
    };
  }

  async #read(
    start: number,
    end: number,
    signal: AbortSignal | undefined,
  ): Promise<DecodedSpan> {
    clearTimeout(this.#idle);
    let run = this.#run;
    this.#run = undefined;
    if (run?.holds(start) !== true) {
      run?.stop();
      run = new DecodeRun(this.#track, start);
    }
    try {
      const span = await run.read(start, end, signal);
      if (this.#closed || this.#run !== undefined) run.stop();
      else {
        this.#run = run;
        this.#idle = setTimeout(() => {
          this.#run?.stop();
          this.#run = undefined;
        }, IDLE_CLOSE_MS);
        (this.#idle as { unref?: () => void }).unref?.();
      }
      return span;
    } catch (error) {
      run.stop();
      if (
        this.#closed ||
        signal?.aborted === true ||
        (error as { code?: unknown } | null)?.code === "DECODE_STALLED"
      )
        throw this.#failed(error);
    }
    const window = new DecodeRun(this.#track, start, end);
    try {
      return await window.read(start, end, signal);
    } catch (error) {
      throw this.#failed(error);
    } finally {
      window.stop();
    }
  }

  #failed(error: unknown): unknown {
    return decodeFailureOf(
      error,
      this.#track.sourceId,
      this.#facts,
      this.#track.decodedAny,
    );
  }

  close(): void {
    if (!this.#closed) {
      this.#closed = true;
      clearTimeout(this.#idle);
      this.#run?.stop();
      this.#run = undefined;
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
