import {
  AudioSample,
  AudioSampleSource,
  BufferTarget,
  EncodedAudioPacketSource,
  EncodedPacket,
  MkvOutputFormat,
  MovOutputFormat,
  Mp4OutputFormat,
  Output,
  type OutputFormat,
  Quality,
  StreamTarget,
  VideoSample,
  VideoSampleSource,
  WebMOutputFormat,
} from "mediabunny";
import { ActiveStopwatch, activeTimeout } from "../active-clock.js";
import type { BrowserAudioBlockSink } from "../audio.js";
import { coded } from "../coded-error.js";
import {
  type ExportAudioCodec,
  type ExportContainer,
  isPcmAudioCodec,
  type PcmAudioCodec,
  resolveExportFormat,
} from "../containers.js";
import type { PositionedWrite } from "../export-destination.js";
import { ExportFailureError } from "../export-failure.js";
import type { VideoLatencyProbe } from "../export-metrics.js";
import type { BrowserEncodeSink, ExportedFrame } from "../exporter.js";
import { type BrowserAudioBlock, validateStallTimeout } from "../media.js";
import { interleavePcm } from "../pcm.js";
import type { VideoRateControl } from "../rate-control.js";
import { AAC_CODEC_STRING, AAC_FRAME_FRAMES } from "./audio-encoder-probe.js";
import { wavOutputFormat } from "./muxers.js";
import { SoundEnd } from "./sound-end.js";
import type { AudioResampler, AudioResamplerBinding } from "./shared.js";
import {
  tenBitCodecString,
  type VideoEncoderLatencyMode,
  videoEncoderLatencyProbe,
  videoEncoderQuality,
} from "./video-encoder-probe.js";

const DEFAULT_ENCODER_STALL_TIMEOUT_MS = 10_000;
const LENGTH_TOLERANCE_SECONDS = 1e-6;
const HIGHEST_AAC_SAMPLE_RATE = 96_000;
const SHORTEST_OPUS_PACKET_SECONDS = 0.01;
const LEAD_AND_FLUSH_PACKETS = 8;

/**
 * At least one of `videoCodec` and `audioCodec` is required. Without `videoCodec` the file holds
 * sound only, which is the one kind a `wav` container takes.
 */
export interface MediabunnySinkOptions {
  /** The codecs must be ones the container offers (see `alpha2/containers`). */
  readonly container: ExportContainer;
  /** Adds a video track in this codec; requires `videoRateControl`. */
  readonly videoCodec?: "avc" | "hevc" | "vp9" | "av1";
  /**
   * The longest the output can be, in seconds; required for `mp4` and `mov`, where the sink
   * reserves room for the index in front of the media, about 35 bytes per packet. An engine export
   * covers its range widened to whole frames. A frame or block past it is refused with
   * `INVALID_INPUT`. When one track is written whole before the other starts, its packets stay in
   * memory until then.
   */
  readonly durationSeconds?: number;
  /**
   * Exact project frame rate, required for video in `mp4` and `mov`; without it the muxer derives
   * durations from float deltas and judders.
   */
  readonly frameRate?: { readonly num: number; readonly den: number };
  /**
   * Adds an audio track in this codec. `aac` and `opus` require `audioBitrate`. The PCM codecs go
   * in `wav` only: blocks must then be contiguous from sample 0 at one rate, `pcm-f32` stores
   * their samples as they are, and `pcm-s24` and `pcm-s16` store them as the engine's integer
   * conversion does (nearest integer, a tie to the even one, clipped, no dither).
   */
  readonly audioCodec?: ExportAudioCodec;
  /**
   * Required with `videoCodec`. With a `quantizer`, constant-quantizer encoding is tried first,
   * falling back to `bitrate`; `appliedVideoRateControl` says which ran.
   */
  readonly videoRateControl?: VideoRateControl;
  /** Normally {@link canEncodeVideoTrack}'s `codecString`; defaults to mediabunny's choice. */
  readonly videoCodecString?: string;
  /** Keep alpha (VP9 in WebM or Matroska). Check {@link canEncodePixels} first. */
  readonly videoAlpha?: boolean;
  /**
   * 10 encodes `I420P10` frames with the {@link tenBitCodecString} of `videoSize`, the bitrate and
   * `frameRate`, unless `videoCodecString` is given. Default 8.
   */
  readonly videoBitDepth?: 8 | 10;
  /**
   * The size of the frames written, in pixels. Required for 10-bit video without
   * `videoCodecString`, where it picks the codec level the file declares.
   */
  readonly videoSize?: { readonly width: number; readonly height: number };
  /** Defaults to what {@link videoEncoderLatencyMode} measures. */
  readonly videoLatencyMode?: VideoEncoderLatencyMode;
  /** Default `"no-preference"`. Check {@link canEncodeInSoftware} before asking for software. */
  readonly videoHardwareAcceleration?: "no-preference" | "prefer-software";
  /**
   * A write rejects with `ENCODE_STALLED` once it has waited this long with neither a packet from
   * an encoder nor data taken by the destination (default 10 s). `abort` waits no longer either.
   */
  readonly stallTimeoutMs?: number;
  /** Bits per second. Required with an `audioCodec` of `aac` or `opus`. */
  readonly audioBitrate?: number;
  /**
   * Normally {@link audioEncoderSampleRate}'s answer; defaults to the blocks' own rate. PCM is
   * written at the blocks' rate and takes none.
   */
  readonly audioSampleRate?: number;
  /** Required when `audioSampleRate` differs from the blocks' rate. */
  readonly audioResampler?: AudioResamplerBinding;
  /**
   * `stream` writes through a seekable stream as it muxes, committed by
   * {@link MediabunnySink.finish} and discarded on failure. `memory` is for small outputs; past
   * `maxBytes` the export fails with `RESOURCE_LIMIT`.
   */
  readonly destination: ExportDestination;
}

/** Where a {@link MediabunnySink} writes. */
export type ExportDestination =
  | {
      readonly kind: "stream";
      readonly writable: WritableStream<PositionedWrite>;
    }
  | { readonly kind: "memory"; readonly maxBytes: number };

/** Converts project-rate blocks to the encoder's rate with the engine's converter. */
class EncoderRateConverter {
  readonly targetRate: number;
  readonly #projectRate: number;
  readonly #resampler: AudioResampler;
  #buffer: Float32Array[];
  #bufferStart: number;
  #received: number;
  #produced: number;

  constructor(
    binding: AudioResamplerBinding,
    first: BrowserAudioBlock,
    targetRate: number,
  ) {
    this.targetRate = targetRate;
    this.#projectRate = first.sampleRate;
    this.#resampler = new binding.AudioResampler(first.sampleRate, targetRate);
    const start = Number(first.startSample);
    this.#buffer = first.channels.map(() => new Float32Array(0));
    this.#bufferStart = start;
    this.#received = start;
    this.#produced = this.#resampler.targetAtOrAfter(start);
  }

  /** Blocks must be contiguous at one rate and channel count. */
  push(
    block: BrowserAudioBlock,
  ): { startSample: number; channels: Float32Array[] } | null {
    if (
      block.sampleRate !== this.#projectRate ||
      block.channels.length !== this.#buffer.length
    )
      throw new RangeError("audio block format changed");
    if (Number(block.startSample) !== this.#received)
      throw new RangeError(
        "audio blocks converted to the encoder's rate must follow one another",
      );
    const frames = block.channels[0]?.length ?? 0;
    this.#buffer = this.#buffer.map((plane, index) => {
      const grown = new Float32Array(plane.length + frames);
      grown.set(plane);
      grown.set(block.channels[index], plane.length);
      return grown;
    });
    this.#received += frames;
    return this.#convert(this.#readyEnd());
  }

  finish(): { startSample: number; channels: Float32Array[] } | null {
    return this.#convert(this.#resampler.targetAtOrAfter(this.#received));
  }

  free(): void {
    this.#resampler.free?.();
  }

  #readyEnd(): number {
    let low = this.#produced;
    let high = Math.max(low, this.#resampler.targetAtOrAfter(this.#received));
    while (low < high) {
      const middle = low + Math.ceil((high - low) / 2);
      if (this.#resampler.sourceEnd(middle) <= this.#received) low = middle;
      else high = middle - 1;
    }
    return low;
  }

  #convert(
    end: number,
  ): { startSample: number; channels: Float32Array[] } | null {
    const start = this.#produced;
    if (end <= start) return null;
    const channels = this.#buffer.map((plane) =>
      this.#resampler.resample(plane, this.#bufferStart, start, end - start),
    );
    this.#produced = end;
    const keep = Math.min(
      this.#received,
      Math.max(this.#bufferStart, this.#resampler.sourceStart(end)),
    );
    if (keep > this.#bufferStart) {
      this.#buffer = this.#buffer.map((plane) =>
        plane.slice(keep - this.#bufferStart),
      );
      this.#bufferStart = keep;
    }
    return { startSample: start, channels };
  }
}

interface ReservedIndex {
  readonly seconds: number;
  readonly videoPackets: number;
  readonly audioPackets: number;
}

function reservedIndex(
  options: MediabunnySinkOptions,
): ReservedIndex | undefined {
  const { container, durationSeconds: seconds, frameRate } = options;
  if (container !== "mp4" && container !== "mov") return undefined;
  if (seconds === undefined || !Number.isFinite(seconds) || seconds <= 0)
    throw new RangeError(
      `durationSeconds must be a positive number for ${container}`,
    );
  const fps = frameRate === undefined ? 0 : frameRate.num / frameRate.den;
  if (options.videoCodec !== undefined && !(Number.isFinite(fps) && fps > 0))
    throw new RangeError(`frameRate is required for video in ${container}`);
  const audioPacketSeconds =
    options.audioCodec === "opus"
      ? SHORTEST_OPUS_PACKET_SECONDS
      : AAC_FRAME_FRAMES / (options.audioSampleRate ?? HIGHEST_AAC_SAMPLE_RATE);
  return {
    seconds,
    videoPackets: Math.ceil(seconds * fps) + 1,
    audioPackets:
      Math.ceil(seconds / audioPacketSeconds) + LEAD_AND_FLUSH_PACKETS,
  };
}

function encodedColor(frame: VideoFrame): VideoColorSpaceInit | undefined {
  if (frame.format === null || /^(RGB|BGR)/.test(frame.format))
    return undefined;
  const { primaries, transfer, matrix, fullRange } = frame.colorSpace;
  if (!primaries || !transfer || !matrix || fullRange === null)
    return undefined;
  return { primaries, transfer, matrix, fullRange };
}

function pastLength(what: string, index: ReservedIndex): ExportFailureError {
  return new ExportFailureError({
    code: "INVALID_INPUT",
    message: `The ${what} is past the ${index.seconds} s given as durationSeconds`,
    origin: "browser",
    operation: "export",
    backend: "unknown",
    phase: "encode",
    resource: "unknown",
  });
}

function stalledError(
  message: string,
  phase: "encode" | "mux",
  stage: string,
): Error {
  return Object.assign(coded("ENCODE_STALLED", message), {
    failure: { code: "GPU_TIMEOUT", phase, stage, resource: "unknown" },
  });
}

function tenBitSinkCodecString(
  codec: "avc" | "hevc" | "vp9" | "av1",
  size: MediabunnySinkOptions["videoSize"],
  bitrate: number,
  frameRate: MediabunnySinkOptions["frameRate"],
): string | undefined {
  if (size === undefined)
    throw new RangeError(
      "videoSize is required for 10-bit video without videoCodecString",
    );
  return tenBitCodecString(codec, {
    width: size.width,
    height: size.height,
    bitrate,
    ...(frameRate === undefined ? {} : { frameRate }),
  });
}

function outputFormat(
  container: ExportContainer,
  soundEnd: SoundEnd | undefined,
): OutputFormat {
  const matroska = <Format extends OutputFormat>(format: Format): Format =>
    soundEnd?.statedByMatroska(format) ?? format;
  switch (container) {
    case "mp4":
      return new Mp4OutputFormat({ fastStart: "reserve" });
    case "mov":
      return new MovOutputFormat({ fastStart: "reserve" });
    case "mkv":
      return matroska(new MkvOutputFormat({ appendOnly: false }));
    case "webm":
      return matroska(new WebMOutputFormat({ appendOnly: false }));
    case "wav":
      return wavOutputFormat();
  }
}

/** What a finished {@link MediabunnySink} produced. */
export type ExportOutput =
  | { readonly kind: "stream"; readonly bytes: number }
  | { readonly kind: "memory"; readonly buffer: ArrayBuffer };

export interface AppliedVideoRateControl {
  readonly bitrateMode: "constant" | "variable" | "quantizer";
  readonly bitrate?: number;
}

/**
 * Optional mediabunny encoder/muxer implementing both public alpha2 sinks. When two runners share
 * the file, give each its own {@link MediabunnySink.videoTrack} or
 * {@link MediabunnySink.audioTrack}; the file is finalized once every configured track has ended,
 * and either `abort` discards it. The constructor throws `RangeError` for invalid options.
 */
export class MediabunnySink
  implements BrowserEncodeSink, BrowserAudioBlockSink
{
  readonly #target: BufferTarget | StreamTarget;
  #file?: WritableStreamDefaultWriter<PositionedWrite>;
  #discarded = false;
  readonly #output: Output;
  readonly #index: ReservedIndex | undefined;
  #written = 0;
  #overflow: ExportFailureError | undefined;
  readonly #hasVideo: boolean;
  readonly #videoCodecString: string | undefined;
  #video?: VideoSampleSource;
  #latencyMode?: VideoEncoderLatencyMode;
  #latencyProbe?: VideoLatencyProbe;
  #acceleration?: "no-preference" | "prefer-software";
  readonly #addedAt = new Map<number, number>();
  #frameColor?: VideoColorSpaceInit;
  #encodeLatency = { totalMs: 0, maxMs: 0, count: 0 };
  readonly #stallTimeoutMs: number;
  #framesIn = 0;
  #framesOut = 0;
  /** Active time without a video packet, so a frozen page does not count as a stall. */
  #progress?: ActiveStopwatch;
  #movement?: ActiveStopwatch;
  #waits = { start: 0, video: 0, audio: 0 };
  #untakenWrites = 0;
  #destinationStalled = false;
  /** Active time since the last packet or write while `finish` runs. */
  #finishing?: ActiveStopwatch;
  #aborted: Error | undefined;
  readonly #audio?: AudioSampleSource | EncodedAudioPacketSource;
  readonly #audioCodec?: ExportAudioCodec;
  #pcmFrames = 0;
  #pcmRate?: number;
  #audioEncoder: "unasked" | "opening" | "open" = "unasked";
  readonly #audioRate?: number;
  readonly #audioResampler?: AudioResamplerBinding;
  #audioConverter?: EncoderRateConverter;
  #audioFlushed = false;
  readonly #soundEnd?: SoundEnd;
  readonly #ready: Promise<void>;
  #frameDuration?: number;
  #finished = false;
  #applied?: AppliedVideoRateControl;
  #codecString?: string;
  readonly #ended = new Set<"video" | "audio">();
  #videoTrack?: BrowserEncodeSink;
  #audioTrack?: BrowserAudioBlockSink;

  constructor(options: MediabunnySinkOptions) {
    // Validated before anything is opened, since an unsupported pair is a caller error.
    resolveExportFormat({
      container: options.container,
      ...(options.videoCodec === undefined
        ? {}
        : { videoCodec: options.videoCodec }),
      ...(options.audioCodec === undefined
        ? {}
        : { audioCodec: options.audioCodec }),
      includeVideo: options.videoCodec !== undefined,
      includeAudio: options.audioCodec !== undefined,
    });
    this.#index = reservedIndex(options);
    const destination = options.destination;
    if (
      destination.kind === "memory" &&
      (!Number.isSafeInteger(destination.maxBytes) || destination.maxBytes <= 0)
    )
      throw new RangeError(
        "memory destination maxBytes must be a positive safe integer",
      );
    this.#hasVideo = options.videoCodec !== undefined;
    if (this.#hasVideo && options.videoRateControl === undefined)
      throw new RangeError("videoRateControl is required with videoCodec");
    const frameRate = options.frameRate;
    this.#videoCodecString =
      options.videoCodecString ??
      (options.videoCodec !== undefined &&
      options.videoRateControl !== undefined &&
      options.videoBitDepth === 10
        ? tenBitSinkCodecString(
            options.videoCodec,
            options.videoSize,
            options.videoRateControl.bitrate,
            frameRate,
          )
        : undefined);
    this.#frameDuration =
      this.#hasVideo &&
      frameRate !== undefined &&
      frameRate.num > 0 &&
      frameRate.den > 0
        ? frameRate.den / frameRate.num
        : undefined;
    this.#stallTimeoutMs =
      options.stallTimeoutMs ?? DEFAULT_ENCODER_STALL_TIMEOUT_MS;
    validateStallTimeout(this.#stallTimeoutMs);
    if (
      options.audioCodec !== undefined &&
      isPcmAudioCodec(options.audioCodec)
    ) {
      if (options.audioSampleRate !== undefined)
        throw new RangeError(
          "PCM is written at the blocks' own rate and takes no audioSampleRate",
        );
      this.#audioCodec = options.audioCodec;
      this.#audio = new EncodedAudioPacketSource(options.audioCodec);
    } else if (options.audioCodec !== undefined) {
      if (options.audioBitrate === undefined)
        throw new RangeError("audioBitrate is required with audioCodec");
      const rate = options.audioSampleRate;
      if (rate !== undefined && (!Number.isSafeInteger(rate) || rate <= 0))
        throw new RangeError("audioSampleRate must be a positive integer");
      this.#audioRate = rate;
      this.#audioCodec = options.audioCodec;
      this.#audioResampler = options.audioResampler;
      const isIsobmff =
        options.container === "mp4" || options.container === "mov";
      if (options.audioCodec === "opus") this.#soundEnd = new SoundEnd(48_000);
      else if (options.audioCodec === "aac" && isIsobmff)
        this.#soundEnd = new SoundEnd();
      this.#audio = new AudioSampleSource({
        codec: options.audioCodec,
        quality: new Quality({ bitrate: options.audioBitrate }),
        ...(options.audioCodec === "aac"
          ? { fullCodecString: AAC_CODEC_STRING }
          : {}),
        onEncodedPacket: (packet) => {
          this.#soundEnd?.cut(packet);
          this.#audioEncoder = "open";
          this.#movement?.reset();
        },
      });
    }
    if (!this.#hasVideo && this.#audio === undefined)
      throw new RangeError("at least one output track is required");
    this.#target =
      destination.kind === "memory"
        ? this.#memoryTarget(destination.maxBytes)
        : this.#fileTarget(destination.writable.getWriter());
    this.#output = new Output({
      format: outputFormat(options.container, this.#soundEnd),
      target: this.#target,
    });
    this.#ready = this.#open(options);
  }

  #memoryTarget(maxBytes: number): BufferTarget {
    const target = new BufferTarget();
    target.onwrite = (_start, end) => {
      this.#finishing?.reset();
      this.#written = Math.max(this.#written, end);
      if (end > maxBytes)
        this.#overflow ??= new ExportFailureError({
          code: "RESOURCE_LIMIT",
          message: `The export passed the ${maxBytes}-byte limit set for an output kept in memory`,
          origin: "browser",
          operation: "export",
          backend: "unknown",
          phase: "mux",
          resource: "js",
          requestedBytes: end,
        });
    };
    return target;
  }

  #fileTarget(
    file: WritableStreamDefaultWriter<PositionedWrite>,
  ): StreamTarget {
    // mediabunny closes its stream on finish, failure and cancel alike, and closing commits a
    // file, so the muxer gets its own stream and this sink commits or discards.
    this.#file = file;
    const muxed = new WritableStream<PositionedWrite>({
      write: async (chunk) => {
        this.#untakenWrites += 1;
        await file.ready;
        void file.write(chunk).then(
          () => {
            this.#untakenWrites -= 1;
            this.#movement?.reset();
            this.#finishing?.reset();
          },
          () => {},
        );
      },
    });
    const target = new StreamTarget(muxed, { chunked: false });
    target.onwrite = (_start, end) => {
      this.#finishing?.reset();
      this.#written = Math.max(this.#written, end);
    };
    return target;
  }

  async #open(options: MediabunnySinkOptions): Promise<void> {
    const codec = options.videoCodec;
    const rate = options.videoRateControl;
    if (codec !== undefined && rate !== undefined) {
      let latencyMode = options.videoLatencyMode;
      if (latencyMode === undefined) {
        this.#latencyProbe = await videoEncoderLatencyProbe(codec);
        latencyMode = this.#latencyProbe.mode;
      }
      if (this.#output.state === "canceled") return;
      this.#latencyMode = latencyMode;
      const acceleration = options.videoHardwareAcceleration ?? "no-preference";
      this.#acceleration = acceleration;
      const codecString = this.#videoCodecString;
      this.#video = new VideoSampleSource({
        codec,
        quality: videoEncoderQuality(rate),
        latencyMode,
        hardwareAcceleration: acceleration,
        ...(options.videoAlpha === true ? { alpha: "keep" as const } : {}),
        ...(codecString === undefined ? {} : { fullCodecString: codecString }),
        // mediabunny stops at the first supported candidate, so the last one reported runs.
        onEncoderConfig: (config) => {
          this.#codecString = config.codec;
          const mode = config.bitrateMode as string | undefined;
          this.#applied = {
            bitrateMode:
              mode === "quantizer" || mode === "constant" ? mode : "variable",
            ...(config.bitrate === undefined
              ? {}
              : { bitrate: config.bitrate }),
          };
        },
        onEncodedPacket: (packet, metadata) => {
          // Safari 27.2 names one constant color, full range among it, for every H.264 and HEVC track:
          // https://github.com/WebKit/WebKit/blob/safari-7625.2.8.11-branch/Source/WebKit/GPUProcess/webrtc/LibWebRTCCodecsProxy.mm#L370
          if (metadata?.decoderConfig && this.#frameColor)
            metadata.decoderConfig.colorSpace = this.#frameColor;
          this.#framesOut += 1;
          this.#madeProgress();
          const key = Math.round(packet.timestamp * 1_000_000);
          const added = this.#addedAt.get(key);
          if (added !== undefined) {
            this.#addedAt.delete(key);
            const ms = performance.now() - added;
            this.#encodeLatency.totalMs += ms;
            this.#encodeLatency.maxMs = Math.max(this.#encodeLatency.maxMs, ms);
            this.#encodeLatency.count += 1;
          }
        },
      });
      this.#output.addVideoTrack(this.#video, {
        ...(this.#frameDuration === undefined
          ? {}
          : { frameRate: 1 / this.#frameDuration }),
        ...(this.#index === undefined
          ? {}
          : { maximumPacketCount: this.#index.videoPackets }),
      });
    }
    if (this.#audio !== undefined)
      this.#output.addAudioTrack(
        this.#audio,
        this.#index === undefined
          ? undefined
          : { maximumPacketCount: this.#index.audioPackets },
      );
    await this.#output.start();
  }

  #madeProgress(): void {
    this.#progress?.reset();
    this.#movement?.reset();
    this.#finishing?.reset();
  }

  #watched<T>(what: "start" | "video" | "audio", work: Promise<T>): Promise<T> {
    const waits = this.#waits;
    const progress = (this.#progress ??= new ActiveStopwatch());
    const movement = (this.#movement ??= new ActiveStopwatch());
    if (what === "video" && waits.video === 0) progress.reset();
    waits[what] += 1;
    return new Promise<T>((resolve, reject) => {
      const unsubscribe = movement.onTick(() => {
        const stalled = this.#stall(what, progress, movement);
        if (stalled === undefined) return;
        stop();
        reject(stalled);
      });
      let waiting = true;
      const stop = (): void => {
        if (!waiting) return;
        waiting = false;
        unsubscribe();
        waits[what] -= 1;
        if (waits.start + waits.video + waits.audio === 0) this.#stopClocks();
      };
      void work.finally(stop).then(resolve, reject);
    });
  }

  #stall(
    what: "start" | "video" | "audio",
    progress: ActiveStopwatch,
    movement: ActiveStopwatch,
  ): Error | undefined {
    const still = movement.elapsed();
    if (this.#untakenWrites > 0 && still >= this.#stallTimeoutMs) {
      this.#destinationStalled = true;
      return stalledError(
        `export destination stalled: no write taken for ${Math.round(still)} ms`,
        "mux",
        "destination-stalled",
      );
    }
    const held = this.#framesIn - this.#framesOut;
    const silent = progress.elapsed();
    if (what === "video" && held > 0 && silent >= this.#stallTimeoutMs)
      return stalledError(
        `video encoder stalled: no output for ${Math.round(silent)} ms with ${held} frames queued`,
        "encode",
        "encoder-stalled",
      );
    if (
      what === "audio" &&
      this.#audioEncoder === "open" &&
      still >= this.#stallTimeoutMs
    )
      return stalledError(
        `audio encoder stalled: no output for ${Math.round(still)} ms`,
        "encode",
        "encoder-stalled",
      );
    return undefined;
  }

  #stopClocks(): void {
    this.#progress?.dispose();
    this.#movement?.dispose();
    this.#progress = undefined;
    this.#movement = undefined;
  }

  /** Undefined until the sink has started. */
  get videoLatencyMode(): VideoEncoderLatencyMode | undefined {
    return this.#latencyMode;
  }

  /** Undefined until the sink has started, and when `videoLatencyMode` was given. */
  get videoLatencyProbe(): VideoLatencyProbe | undefined {
    return this.#latencyProbe;
  }

  /** Undefined until the sink has started. */
  get videoEncoderAcceleration():
    "no-preference" | "prefer-software" | undefined {
    return this.#acceleration;
  }

  /** Hand-over to encoded packet, including queueing in the encoder. */
  get videoEncodeLatencyMs(): {
    readonly mean: number;
    readonly max: number;
    readonly count: number;
  } {
    const { totalMs, maxMs, count } = this.#encodeLatency;
    return { mean: count === 0 ? 0 : totalMs / count, max: maxMs, count };
  }

  /**
   * The video track as its own sink, for runners sharing the file. Throws `RangeError` if absent.
   */
  get videoTrack(): BrowserEncodeSink {
    if (!this.#hasVideo) throw new RangeError("video track is not configured");
    this.#videoTrack ??= {
      writeVideo: (output) => this.writeVideo(output),
      finish: () => this.#endTrack("video"),
      abort: (reason) => this.abort(reason),
    };
    return this.#videoTrack;
  }

  /** The audio track as its own sink; see {@link videoTrack}. Throws `RangeError` if absent. */
  get audioTrack(): BrowserAudioBlockSink {
    if (this.#audio === undefined)
      throw new RangeError("audio track is not configured");
    this.#audioTrack ??= {
      writeAudio: (block) => this.writeAudio(block),
      finish: () => this.#endTrack("audio"),
      abort: (reason) => this.abort(reason),
    };
    return this.#audioTrack;
  }

  /** The last configured track to end finishes the file; earlier ones resolve at once. */
  async #endTrack(track: "video" | "audio"): Promise<void> {
    await this.#watched("start", this.#ready);
    if (!this.#ended.has(track)) {
      this.#ended.add(track);
      if (track === "audio") await this.#endAudio();
      (track === "video" ? this.#video : this.#audio)?.close();
    }
    if (
      (!this.#hasVideo || this.#ended.has("video")) &&
      (this.#audio === undefined || this.#ended.has("audio"))
    )
      await this.finish();
  }

  /** Undefined until the first frame has been written. */
  get appliedVideoRateControl(): AppliedVideoRateControl | undefined {
    return this.#applied;
  }

  /** Undefined until the first frame has been written. */
  get videoCodecString(): string | undefined {
    return this.#codecString;
  }

  /**
   * Encodes one frame at `output.timeTicks` and always closes `output.frame`. Rejects with
   * `INVALID_INPUT` past `durationSeconds`, with `RESOURCE_LIMIT` past a memory destination's
   * `maxBytes`, with `ENCODE_STALLED`, or when no video track is configured.
   */
  async writeVideo(output: ExportedFrame): Promise<void> {
    try {
      await this.#watched("start", this.#ready);
    } catch (error) {
      output.frame.close();
      throw error;
    }
    if (this.#overflow) {
      output.frame.close();
      throw this.#overflow;
    }
    if (this.#video === undefined) {
      output.frame.close();
      throw new Error(
        this.#hasVideo
          ? "the output was cancelled before its video track started"
          : "video track is not configured",
      );
    }
    const seconds = Number(output.timeTicks) / 120_000;
    if (
      this.#index !== undefined &&
      (seconds > this.#index.seconds + LENGTH_TOLERANCE_SECONDS ||
        this.#framesIn >= this.#index.videoPackets)
    ) {
      output.frame.close();
      throw pastLength(`frame at ${seconds} s`, this.#index);
    }
    const sample = new VideoSample(output.frame, {
      timestamp: seconds,
      duration: this.#frameDuration,
    });
    if (this.#framesIn === 0) this.#frameColor = encodedColor(output.frame);
    this.#framesIn += 1;
    this.#addedAt.set(
      Math.round((Number(output.timeTicks) / 120_000) * 1_000_000),
      performance.now(),
    );
    try {
      await this.#watched("video", this.#video.add(sample));
    } finally {
      sample.close();
      output.frame.close();
    }
  }

  /**
   * Encodes one block at `block.startSample`, from the output's zero. Blocks that need rate
   * conversion, and PCM blocks, must be contiguous. Rejects with `INVALID_INPUT` past
   * `durationSeconds`, with `RESOURCE_LIMIT`, with `ENCODE_STALLED`, when no audio track is
   * configured, for ragged channels, or with `RangeError` for a gap, a missing `audioResampler`,
   * or a PCM block whose rate or channel count changed.
   */
  async writeAudio(block: BrowserAudioBlock): Promise<void> {
    await this.#watched("start", this.#ready);
    if (this.#overflow) throw this.#overflow;
    if (this.#audio === undefined || block.channels.length === 0)
      throw new Error("audio track is not configured");
    const frames = block.channels[0]?.length ?? 0;
    if (block.channels.some((channel) => channel.length !== frames))
      throw new RangeError("audio channels have unequal lengths");
    const endSample = Number(block.startSample) + frames;
    if (
      this.#index !== undefined &&
      (endSample - 1) / block.sampleRate >
        this.#index.seconds + LENGTH_TOLERANCE_SECONDS
    )
      throw pastLength(
        `audio block that ends at ${endSample / block.sampleRate} s`,
        this.#index,
      );
    if (this.#audio instanceof EncodedAudioPacketSource) {
      await this.#writePcm(this.#audio, block, frames);
      return;
    }
    const rate = this.#audioRate;
    if (
      this.#audioConverter === undefined &&
      (rate === undefined || rate === block.sampleRate)
    ) {
      await this.#encodeAudio(
        block.channels,
        Number(block.startSample),
        block.sampleRate,
      );
      return;
    }
    if (this.#audioConverter === undefined) {
      const binding = this.#audioResampler;
      if (binding === undefined || rate === undefined)
        throw new RangeError(
          `audioResampler is required to encode ${block.sampleRate} Hz audio at ${rate} Hz`,
        );
      this.#audioConverter = new EncoderRateConverter(binding, block, rate);
    }
    const converted = this.#audioConverter.push(block);
    if (converted !== null)
      await this.#encodeAudio(
        converted.channels,
        converted.startSample,
        this.#audioConverter.targetRate,
      );
  }

  async #writePcm(
    source: EncodedAudioPacketSource,
    block: BrowserAudioBlock,
    frames: number,
  ): Promise<void> {
    const codec = this.#audioCodec as PcmAudioCodec;
    if (Number(block.startSample) !== this.#pcmFrames)
      throw new RangeError(
        `PCM block starts at sample ${block.startSample}, not at ${this.#pcmFrames} where the last one ended`,
      );
    const first = this.#pcmRate === undefined;
    this.#pcmRate ??= block.sampleRate;
    if (block.sampleRate !== this.#pcmRate)
      throw new RangeError("PCM blocks changed their sample rate");
    const packet = new EncodedPacket(
      interleavePcm(codec, block.channels, frames),
      "key",
      this.#pcmFrames / block.sampleRate,
      frames / block.sampleRate,
    );
    this.#pcmFrames += frames;
    await this.#watched(
      "audio",
      source.add(
        packet,
        first
          ? {
              decoderConfig: {
                codec,
                numberOfChannels: block.channels.length,
                sampleRate: block.sampleRate,
              },
            }
          : undefined,
      ),
    );
  }

  async #endAudio(): Promise<void> {
    await this.#flushAudio();
    this.#soundEnd?.complete();
  }

  async #flushAudio(): Promise<void> {
    const converter = this.#audioConverter;
    if (converter === undefined || this.#audioFlushed) return;
    this.#audioFlushed = true;
    try {
      const rest = converter.finish();
      if (rest !== null)
        await this.#encodeAudio(
          rest.channels,
          rest.startSample,
          converter.targetRate,
        );
    } finally {
      converter.free();
    }
  }

  async #encodeAudio(
    channels: readonly Float32Array[],
    startSample: number,
    sampleRate: number,
  ): Promise<void> {
    // ISO/IEC 14496-3 4.6.11: a decoder adds each AAC frame to the half of the one before it, so sound
    // in the first frame is damaged, and Chrome's encoder on Windows puts no frame of its own first.
    if (this.#audioCodec === "aac" && this.#audioEncoder === "unasked")
      await this.#addAudio(
        channels.map(() => new Float32Array(AAC_FRAME_FRAMES)),
        startSample - AAC_FRAME_FRAMES,
        sampleRate,
      );
    await this.#addAudio(channels, startSample, sampleRate);
  }

  async #addAudio(
    channels: readonly Float32Array[],
    startSample: number,
    sampleRate: number,
  ): Promise<void> {
    if (!(this.#audio instanceof AudioSampleSource))
      throw new Error("audio track is not configured");
    const frames = channels[0]?.length ?? 0;
    this.#soundEnd?.written((startSample + frames) / sampleRate, sampleRate);
    const planar = new Float32Array(frames * channels.length);
    channels.forEach((channel, index) => planar.set(channel, index * frames));
    const sample = new AudioSample({
      data: planar,
      format: "f32-planar",
      numberOfChannels: channels.length,
      sampleRate,
      timestamp: startSample / sampleRate,
    });
    try {
      const added = this.#audio.add(sample);
      await this.#watched(
        "audio",
        this.#audioEncoder === "open" ? added : this.#untilEncoderOpens(added),
      );
    } finally {
      sample.close();
    }
  }

  // mediabunny measures the encoder's delay before the first sample, without a time limit.
  #untilEncoderOpens(added: Promise<void>): Promise<void> {
    this.#audioEncoder = "opening";
    const waiting = new ActiveStopwatch();
    return new Promise<void>((resolve, reject) => {
      const stop = waiting.onTick(() => {
        if (this.#audioEncoder === "open") return stop();
        const waited = waiting.elapsed();
        if (waited < this.#stallTimeoutMs) return;
        reject(
          stalledError(
            `audio encoder stalled: not open after ${Math.round(waited)} ms`,
            "encode",
            "encoder-stalled",
          ),
        );
      });
      added.then(() => {
        this.#audioEncoder = "open";
        resolve();
      }, reject);
    }).finally(() => waiting.dispose());
  }

  /**
   * Finalizes the file and commits a stream destination; idempotent once resolved. Rejects with
   * `RESOURCE_LIMIT`, `ENCODE_STALLED` (no packet or write for the stall time), the muxer's or
   * destination's error, or the reason of an `abort` that arrived meanwhile, discarding a stream.
   */
  async finish(): Promise<void> {
    if (this.#finished) return;
    await this.#watched("start", this.#ready);
    const finishing = (this.#finishing = new ActiveStopwatch());
    try {
      await this.#finishWatched(
        (async () => {
          await this.#endAudio();
          await this.#output.finalize();
          if (this.#overflow) throw this.#overflow;
          if (this.#aborted !== undefined) throw this.#aborted;
          await this.#file?.close();
        })(),
        finishing,
      );
    } catch (error) {
      const discarded = this.#discard(error).catch(() => {});
      // A stalled destination may never take the abort either.
      if ((error as { code?: unknown }).code !== "ENCODE_STALLED")
        await discarded;
      throw error;
    } finally {
      finishing.dispose();
    }
    if (this.#aborted !== undefined) throw this.#aborted;
    this.#finished = true;
  }

  // Fails when neither a packet nor a write arrived for the stall time.
  #finishWatched(
    work: Promise<void>,
    finishing: ActiveStopwatch,
  ): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      const stop = finishing.onTick(() => {
        const waited = finishing.elapsed();
        if (waited < this.#stallTimeoutMs) return;
        stop();
        const held = this.#framesIn - this.#framesOut;
        reject(
          held > 0
            ? stalledError(
                `video encoder stalled: no output for ${Math.round(waited)} ms with ${held} frames queued`,
                "encode",
                "encoder-stalled",
              )
            : stalledError(
                `export finalize stalled: no packet or write for ${Math.round(waited)} ms`,
                "mux",
                "finalize-stalled",
              ),
        );
      });
      void work.finally(stop).then(resolve, reject);
    });
  }

  /**
   * Discards the output unless already finished, also while `finish` is pending; rejects if the
   * destination refuses. A destination that does not answer within `stallTimeoutMs`, or that made a
   * write fail as stalled, is no longer waited for.
   */
  async abort(reason: Error): Promise<void> {
    if (this.#finished) return;
    this.#aborted ??= reason;
    if (this.#audioConverter !== undefined && !this.#audioFlushed) {
      this.#audioFlushed = true;
      this.#audioConverter.free();
    }
    try {
      // mediabunny's cancel waits for a finalize under way and for an audio encoder that is opening,
      // and neither has a time limit. `finish` refuses to commit after an abort.
      if (
        this.#output.state === "started" ||
        this.#output.state === "pending"
      ) {
        const cancelled = this.#output.cancel();
        if (this.#audioEncoder === "opening") void cancelled.catch(() => {});
        else await this.#withinStallTime(cancelled);
      }
    } finally {
      await this.#withinStallTime(this.#discard(reason));
    }
  }

  async #withinStallTime(work: Promise<void>): Promise<void> {
    if (this.#destinationStalled) {
      void work.catch(() => {});
      return;
    }
    const done = new AbortController();
    try {
      await Promise.race([
        work,
        activeTimeout(this.#stallTimeoutMs, done.signal).then(() => {
          this.#destinationStalled = true;
        }),
      ]);
    } finally {
      done.abort();
    }
  }

  async #discard(reason: unknown): Promise<void> {
    if (this.#file === undefined || this.#discarded) return;
    this.#discarded = true;
    await this.#file.abort(reason);
  }

  /** Null until {@link finish} resolves. */
  get output(): ExportOutput | null {
    if (!this.#finished) return null;
    if (this.#target instanceof BufferTarget) {
      const buffer = this.#target.buffer;
      return buffer === null ? null : { kind: "memory", buffer };
    }
    return { kind: "stream", bytes: this.#written };
  }
  get bytesWritten(): number {
    return this.#written;
  }
}

/** Options of a {@link MediabunnyAudioSink}. */
export interface MediabunnyAudioSinkOptions {
  /** `wav` for PCM, or a container that offers `codec`. */
  readonly container: ExportContainer;
  /**
   * The codec; the container's default when absent (`pcm-f32` for `wav`, `aac` for `mp4`, `mov`
   * and `mkv`, `opus` for `webm`).
   */
  readonly codec?: ExportAudioCodec;
  /** As {@link MediabunnySinkOptions.durationSeconds}. */
  readonly durationSeconds?: number;
  /** Bits per second. Required for `aac` and `opus`. */
  readonly bitrate?: number;
  /**
   * The rate `aac` or `opus` is encoded at, normally {@link audioEncoderSampleRate}'s answer;
   * defaults to the blocks' own rate. PCM takes none.
   */
  readonly sampleRate?: number;
  /** Required when `sampleRate` differs from the blocks' rate. */
  readonly audioResampler?: AudioResamplerBinding;
  /**
   * A write rejects with `ENCODE_STALLED` once it has waited this long with neither a packet from
   * an encoder nor data taken by the destination (default 10 s). `abort` waits no longer either.
   */
  readonly stallTimeoutMs?: number;
  /** As {@link MediabunnySinkOptions.destination}. */
  readonly destination: ExportDestination;
}

/**
 * A file that holds sound only, for `renderOfflineAudio`: the mix, or a tap of a track or
 * bus for a stem. WAVE with PCM, or one AAC or Opus track alone in MP4, MOV, Matroska or WebM.
 * The constructor throws `RangeError` for invalid options, an `ExportFormatError` among them.
 */
export class MediabunnyAudioSink extends MediabunnySink {
  constructor(options: MediabunnyAudioSinkOptions) {
    const { audioCodec } = resolveExportFormat({
      container: options.container,
      ...(options.codec === undefined ? {} : { audioCodec: options.codec }),
      includeVideo: false,
    });
    super({
      container: options.container,
      audioCodec,
      ...(options.durationSeconds === undefined
        ? {}
        : { durationSeconds: options.durationSeconds }),
      ...(options.bitrate === undefined
        ? {}
        : { audioBitrate: options.bitrate }),
      ...(options.sampleRate === undefined
        ? {}
        : { audioSampleRate: options.sampleRate }),
      ...(options.audioResampler === undefined
        ? {}
        : { audioResampler: options.audioResampler }),
      ...(options.stallTimeoutMs === undefined
        ? {}
        : { stallTimeoutMs: options.stallTimeoutMs }),
      destination: options.destination,
    });
  }
}
