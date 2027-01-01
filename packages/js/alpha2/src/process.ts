import {
  BufferTarget,
  EncodedPacket,
  EncodedVideoPacketSource,
  Mp4OutputFormat,
  Output,
} from "mediabunny";

import type { AudioDecoderBinding, MediabunnyInput } from "./audio-binding.js";
import type { VideoHeaderBinding } from "./chroma-siting.js";
import { coded } from "./coded-error.js";
import { type SessionNeed, supplySessionNeed } from "./extract-io.js";
import type {
  TimelineAudio,
  TimelineFrame,
  WasmStepSession,
} from "./extract.js";
import {
  type ExtractContext,
  type ExtractSourceDecode,
  type ProcessEmitter,
  type Processor,
  type ProcessProgress,
  type ProcessRun,
} from "./extractor.js";
import {
  type MadeByPlugin,
  type MediaFingerprint,
  type Project,
  type SourceMadeBy,
  TICKS_PER_SECOND,
} from "./generated/project-schema.js";
import { PluginError } from "./plugin-manifest.js";
import { type LoadedPlugin } from "./plugins.js";
import {
  type AudioWavResult,
  AudioWavWriter,
  MATTE_KEYFRAME_INTERVAL,
  matteVideoFrameInit,
  packLuma8ToI420,
} from "./process-media.js";
import { Sha256 } from "./sha256.js";
import { beginStep, endingAborted, isLoadedPlugin, step } from "./run-steps.js";
import type { SourceAudio } from "./source-audio.js";
import type { SourceFrames } from "./source-frames.js";

export {
  type AudioWavBlock,
  type AudioWavResult,
  AudioWavWriter,
  type AudioWavWriterOptions,
  encodeFloat32WavBlob,
  MATTE_KEYFRAME_INTERVAL,
  matteVideoFrameInit,
  MAX_RIFF_WAV_DATA_BYTES,
  type PackedMatteI420,
  packLuma8ToI420,
} from "./process-media.js";
export type {
  AudioOutputSpec,
  PluginRunInput,
  ProcessEmitter,
  Processor,
  ProcessorDescriptor,
  ProcessProgress,
  ProcessRun,
  VideoMatteOutputSpec,
} from "./extractor.js";

const DEFAULT_MATTE_FPS = 30;
const MIN_MATTE_BITRATE = 2_000_000;
const MAX_MATTE_BITRATE = 40_000_000;
const MAX_ENCODER_QUEUE = 8;

const FULL_RANGE_COLOR_SPACE: VideoColorSpaceInit = {
  primaries: "bt709",
  transfer: "iec61966-2-1",
  matrix: "bt709",
  fullRange: true,
};

/** The wasm `ProcessSession`, driven push style. */
export interface WasmProcessSession extends WasmStepSession {
  outputWave(output: string, channels: number): string;
  rangeStartSample(rate: number): bigint;
  rangeEndSample(rate: number): bigint;
  checkAudioBlock(
    output: string,
    startSample: bigint,
    frames: number,
    rate: number,
    channels: number,
    sampleCount: number,
    allFinite: boolean,
  ): boolean;
  checkMaskFrame(
    output: string,
    timeTicks: bigint,
    width: number,
    height: number,
    format: number,
    byteLen: number,
  ): boolean;
  finish(): string;
}

/** The part of the `alpha2/wasm` module {@link runProcessor} uses. */
export interface ProcessBinding extends VideoHeaderBinding {
  readonly ProcessSession: new (
    project: string,
    descriptor: string,
    request: string,
  ) => WasmProcessSession;
}

/** Canonical video codec name reported for a `video_matte` output. */
export type MatteCodec = "h264" | "vp9" | "av1";

/** One candidate WebCodecs configuration tried by {@link MatteVideoWriter}. */
export interface MatteCodecCandidate {
  readonly containerCodec: "avc" | "vp9" | "av1";
  readonly codecString: string;
}

const DEFAULT_MATTE_CODECS: readonly MatteCodecCandidate[] = [
  { containerCodec: "avc", codecString: "avc1.640028" },
  { containerCodec: "avc", codecString: "avc1.64001f" },
  { containerCodec: "avc", codecString: "avc1.4d001f" },
  { containerCodec: "avc", codecString: "avc1.42001f" },
  { containerCodec: "vp9", codecString: "vp09.00.31.08" },
];

function matteCodecName(
  containerCodec: MatteCodecCandidate["containerCodec"],
): MatteCodec {
  return containerCodec === "avc" ? "h264" : containerCodec;
}

/** One full-range `luma8` mask frame accepted by {@link MatteVideoWriter}. */
export interface MatteVideoFrame {
  /** Presentation time in engine ticks (120,000 per second). */
  readonly time: number;
  readonly width: number;
  readonly height: number;
  readonly format: number;
  readonly data: Uint8Array;
}

/** Configuration for {@link MatteVideoWriter}. */
export interface MatteVideoWriterOptions {
  /**
   * The encoder's rate hint, and what the default bitrate and the last frame's length come from;
   * defaults to 30 fps. Frames keep the times they are written with.
   */
  readonly frameRate?: { readonly num: number; readonly den: number };
  /** Request range start in engine ticks (120,000/s), the file's zero; an earlier frame is there. */
  readonly rangeStart?: number;
  /** Frames between keyframes; defaults to {@link MATTE_KEYFRAME_INTERVAL} (15). */
  readonly keyframeInterval?: number;
  /** Target video bitrate in bits per second; derived from frame area and rate when omitted. */
  readonly bitrate?: number;
  /** Ordered WebCodecs codec candidates; defaults to H.264/AVC with VP9 fallback. */
  readonly codecCandidates?: readonly MatteCodecCandidate[];
}

/** Finalized full-range matte MP4 video output. */
export interface MatteVideoResult {
  readonly blob: Blob;
  readonly sha256: string;
  readonly bytes: number;
  readonly codec: MatteCodec;
  readonly width: number;
  readonly height: number;
  readonly frames: number;
}

/** One finalized output of {@link runProcessor}. */
export type BrowserProcessOutput =
  | ({ readonly kind: "audio" } & AudioWavResult)
  | ({ readonly kind: "video_matte" } & MatteVideoResult);

/** Provenance of a processor run, as `madeBy` of a {@link runProcessor} or host result. */
export interface BrowserProcessMadeBy {
  readonly processor: string;
  readonly version: number;
  readonly params: Readonly<Record<string, unknown>>;
  /** The request's input. */
  readonly input: ProcessRun["input"];
  /** The fingerprint of the source that was read; `null` for timeline input. */
  readonly input_fingerprint: MediaFingerprint | null;
  readonly plugin?: MadeByPlugin;
}

/**
 * `madeBy` of any host's result as the project records it on the source made from output
 * `output`: a media source's `made_by`.
 */
export function sourceMadeBy(
  madeBy: BrowserProcessMadeBy,
  output: string,
): SourceMadeBy {
  const { from, source_id, range } = madeBy.input;
  const { input_fingerprint } = madeBy;
  return {
    processor: madeBy.processor,
    version: madeBy.version,
    output,
    params: madeBy.params,
    ...(from === "source" && source_id !== undefined ? { source_id } : {}),
    range: { start: range.start, end: range.end },
    ...(input_fingerprint == null ? {} : { input_fingerprint }),
    ...(madeBy.plugin === undefined ? {} : { plugin: madeBy.plugin }),
  };
}

/** What {@link runProcessor} runs over. */
export interface RunProcessorRequest {
  readonly binding: ProcessBinding;
  readonly project: Project;
  readonly request: ProcessRun;
  /** The media file of each source the request reads. */
  readonly media?: Readonly<Record<string, MediabunnyInput>>;
  /** Resamples source audio to the rate the processor reads. */
  readonly audioBinding?: AudioDecoderBinding;
  /** Draws the timeline at `time` (ticks), `width` x `height`, for a timeline input. */
  readonly timelineFrame?: (
    time: bigint,
    width: number,
    height: number,
  ) => Promise<TimelineFrame> | TimelineFrame;
  /** Mixes the timeline's sound for a timeline audio input. */
  readonly timelineAudio?: TimelineAudio;
  readonly signal?: AbortSignal;
  readonly onProgress?: (progress: ProcessProgress) => void;
}

/** What {@link runProcessor} resolves with. */
export interface ProcessResult {
  readonly outputs: Readonly<Record<string, BrowserProcessOutput>>;
  readonly madeBy: BrowserProcessMadeBy;
  readonly timings: Readonly<Record<string, number>>;
  /** How each source whose frames were read was decoded, by source id. */
  readonly sourceDecode?: Readonly<Record<string, ExtractSourceDecode>>;
}

function resolveFps(
  frameRate: { readonly num: number; readonly den: number } | undefined,
): number {
  if (
    frameRate !== undefined &&
    frameRate.num > 0 &&
    frameRate.den > 0 &&
    Number.isFinite(frameRate.num / frameRate.den)
  )
    return frameRate.num / frameRate.den;
  return DEFAULT_MATTE_FPS;
}

function defaultMatteBitrate(
  codedWidth: number,
  codedHeight: number,
  fps: number,
): number {
  const scaled = Math.round(codedWidth * codedHeight * fps * 0.5);
  return Math.min(MAX_MATTE_BITRATE, Math.max(MIN_MATTE_BITRATE, scaled));
}

function taggedMetadata(
  metadata: EncodedVideoChunkMetadata | undefined,
): EncodedVideoChunkMetadata | undefined {
  if (metadata?.decoderConfig === undefined) return metadata;
  return {
    ...metadata,
    decoderConfig: {
      ...metadata.decoderConfig,
      colorSpace: {
        ...metadata.decoderConfig.colorSpace,
        ...FULL_RANGE_COLOR_SPACE,
      },
    },
  };
}

/**
 * Encodes validated full-range `luma8` matte frames into a full-range BT.709 `I420` MP4 `Blob`
 * using WebCodecs `VideoEncoder` (H.264/AVC with VP9 fallback) and `mediabunny` muxing.
 */
export class MatteVideoWriter {
  readonly #fps: number;
  readonly #frameDurationUs: number;
  readonly #frameDurationSec: number;
  readonly #rangeStart: number;
  readonly #keyframeInterval: number;
  readonly #bitrateOverride: number | undefined;
  readonly #candidates: readonly MatteCodecCandidate[];
  #encoder: VideoEncoder | undefined;
  #output: Output | undefined;
  #target: BufferTarget | undefined;
  #packetSource: EncodedVideoPacketSource | undefined;
  #codec: MatteCodec | undefined;
  #muxQueue: Promise<void> = Promise.resolve();
  #encodeError: Error | undefined;
  #width: number | undefined;
  #height: number | undefined;
  #lastTime: number | undefined;
  #frames = 0;
  #finished = false;
  #aborted = false;

  constructor(options: MatteVideoWriterOptions = {}) {
    this.#fps = resolveFps(options.frameRate);
    this.#frameDurationSec = 1 / this.#fps;
    this.#frameDurationUs = Math.max(1, Math.round(1_000_000 / this.#fps));
    const rangeStart = options.rangeStart ?? 0;
    if (!Number.isSafeInteger(rangeStart))
      throw new RangeError("rangeStart must be an integer tick count");
    this.#rangeStart = rangeStart;
    this.#keyframeInterval =
      options.keyframeInterval ?? MATTE_KEYFRAME_INTERVAL;
    if (
      !Number.isSafeInteger(this.#keyframeInterval) ||
      this.#keyframeInterval < 1
    )
      throw new RangeError("keyframeInterval must be a positive integer");
    this.#bitrateOverride = options.bitrate;
    this.#candidates = options.codecCandidates ?? DEFAULT_MATTE_CODECS;
  }

  #throwEncodeError(): void {
    if (this.#encodeError !== undefined) throw this.#encodeError;
  }

  /** Encodes and muxes one full-range `luma8` matte frame. */
  async writeFrame(frame: MatteVideoFrame): Promise<void> {
    if (this.#finished || this.#aborted)
      throw new PluginError("INVALID_EMIT", "matte writer is already closed");
    if (this.#lastTime !== undefined && frame.time <= this.#lastTime)
      throw new PluginError(
        "INVALID_EMIT",
        `mask frame time ${frame.time} is not strictly after ${this.#lastTime}`,
      );
    if (
      this.#width !== undefined &&
      (frame.width !== this.#width || frame.height !== this.#height)
    )
      throw new PluginError(
        "INVALID_EMIT",
        `mask frame size ${frame.width}x${frame.height} differs from ${this.#width}x${this.#height}`,
      );
    this.#throwEncodeError();
    const packed = packLuma8ToI420(frame.data, frame.width, frame.height);
    if (this.#encoder === undefined) {
      this.#width = frame.width;
      this.#height = frame.height;
      await this.#open(packed.codedWidth, packed.codedHeight);
    }
    const encoder = this.#encoder;
    if (encoder === undefined)
      throw new PluginError("ENCODE_ERROR", "matte encoder failed to open");
    this.#throwEncodeError();
    if (encoder.encodeQueueSize >= MAX_ENCODER_QUEUE) {
      await new Promise<void>((resolve) => {
        const previous = encoder.ondequeue;
        encoder.ondequeue = (event) => {
          encoder.ondequeue = previous;
          previous?.call(encoder, event);
          resolve();
        };
      });
      this.#throwEncodeError();
    }
    const relativeTicks = Math.max(0, frame.time - this.#rangeStart);
    const timestampUs = Math.round(
      (relativeTicks * 1_000_000) / TICKS_PER_SECOND,
    );
    const videoFrame = new VideoFrame(
      packed.data,
      matteVideoFrameInit(
        frame.width,
        frame.height,
        timestampUs,
        this.#frameDurationUs,
      ),
    );
    const keyFrame = this.#frames % this.#keyframeInterval === 0;
    try {
      encoder.encode(videoFrame, { keyFrame });
    } catch (cause) {
      throw new PluginError(
        "ENCODE_ERROR",
        `matte encoder failed: ${cause instanceof Error ? cause.message : String(cause)}`,
        { cause },
      );
    } finally {
      videoFrame.close();
    }
    this.#lastTime = frame.time;
    this.#frames += 1;
  }

  /** Flushes the encoder, finalizes the MP4 container, and returns the `Blob` and SHA-256. */
  async finish(): Promise<MatteVideoResult> {
    if (this.#finished)
      throw new PluginError("INVALID_EMIT", "matte writer is already finished");
    if (
      this.#frames === 0 ||
      this.#width === undefined ||
      this.#height === undefined ||
      this.#codec === undefined ||
      this.#encoder === undefined ||
      this.#output === undefined ||
      this.#target === undefined ||
      this.#packetSource === undefined
    )
      throw new PluginError(
        "EXTRACTOR_FAILED",
        "matte processor emitted no mask frames",
      );
    this.#finished = true;
    try {
      await this.#encoder.flush();
      this.#encoder.close();
      this.#encoder = undefined;
      await this.#muxQueue;
      this.#throwEncodeError();
      this.#packetSource.close();
      await this.#output.finalize();
    } catch (cause) {
      await this.abort();
      if (cause instanceof PluginError) throw cause;
      throw new PluginError(
        "ENCODE_ERROR",
        `matte video finalization failed: ${cause instanceof Error ? cause.message : String(cause)}`,
        { cause },
      );
    }
    const buffer = this.#target.buffer;
    if (buffer === null)
      throw new PluginError(
        "ENCODE_ERROR",
        "matte MP4 muxer produced no output buffer",
      );
    const sha256 = new Sha256().update(new Uint8Array(buffer)).hex();
    return {
      blob: new Blob([buffer], { type: "video/mp4" }),
      sha256,
      bytes: buffer.byteLength,
      codec: this.#codec,
      width: this.#width,
      height: this.#height,
      frames: this.#frames,
    };
  }

  /** Releases encoder and muxer resources on failure or cancellation. */
  async abort(): Promise<void> {
    this.#aborted = true;
    if (this.#encoder !== undefined) {
      try {
        if (this.#encoder.state !== "closed") this.#encoder.close();
      } catch {
        // WebCodecs close throws when the codec is already closed after an error.
      }
      this.#encoder = undefined;
    }
    if (this.#output !== undefined && this.#output.state === "started") {
      await this.#output.cancel().catch(() => undefined);
    }
    this.#output = undefined;
  }

  async #open(codedWidth: number, codedHeight: number): Promise<void> {
    if (
      typeof VideoEncoder === "undefined" ||
      typeof VideoFrame === "undefined"
    )
      throw new PluginError(
        "ENCODE_ERROR",
        "WebCodecs VideoEncoder and VideoFrame are required to encode matte video",
      );
    const bitrate =
      this.#bitrateOverride ??
      defaultMatteBitrate(codedWidth, codedHeight, this.#fps);
    let chosen:
      | {
          readonly candidate: MatteCodecCandidate;
          readonly config: VideoEncoderConfig;
        }
      | undefined;
    for (const candidate of this.#candidates) {
      const config: VideoEncoderConfig = {
        codec: candidate.codecString,
        width: codedWidth,
        height: codedHeight,
        bitrate,
        bitrateMode: "variable",
        framerate: this.#fps,
        ...(candidate.containerCodec === "avc"
          ? { avc: { format: "avc" } }
          : {}),
      };
      const support: VideoEncoderSupport = await VideoEncoder.isConfigSupported(
        config,
      ).catch(() => ({ supported: false }));
      if (support.supported === true) {
        chosen = { candidate, config: support.config ?? config };
        break;
      }
    }
    if (chosen === undefined)
      throw new PluginError(
        "ENCODE_ERROR",
        `no supported WebCodecs matte video encoder for ${codedWidth}x${codedHeight}`,
      );
    const target = new BufferTarget();
    const output = new Output({
      format: new Mp4OutputFormat({ fastStart: "in-memory" }),
      target,
    });
    const packetSource = new EncodedVideoPacketSource(
      chosen.candidate.containerCodec,
    );
    output.addVideoTrack(packetSource, { frameRate: TICKS_PER_SECOND });
    await output.start();
    this.#target = target;
    this.#output = output;
    this.#packetSource = packetSource;
    this.#codec = matteCodecName(chosen.candidate.containerCodec);
    const encoder = new VideoEncoder({
      output: (chunk, metadata) => {
        const bytes = new Uint8Array(chunk.byteLength);
        chunk.copyTo(bytes);
        const durationSec =
          chunk.duration !== null && chunk.duration > 0
            ? chunk.duration / 1_000_000
            : this.#frameDurationSec;
        const packet = new EncodedPacket(
          bytes,
          chunk.type,
          chunk.timestamp / 1_000_000,
          durationSec,
        );
        const meta = taggedMetadata(metadata);
        this.#muxQueue = this.#muxQueue
          .then(() => {
            if (this.#encodeError !== undefined) return;
            return packetSource.add(packet, meta);
          })
          .catch((cause) => {
            this.#encodeError ??= new PluginError(
              "ENCODE_ERROR",
              `matte MP4 muxing failed: ${cause instanceof Error ? cause.message : String(cause)}`,
              { cause },
            );
          });
      },
      error: (cause) => {
        this.#encodeError ??= new PluginError(
          "ENCODE_ERROR",
          `matte encoder error: ${cause.message}`,
          { cause },
        );
      },
    });
    encoder.configure(chosen.config);
    this.#encoder = encoder;
  }
}

function requireSafeInt(value: number, what: string): bigint {
  if (!Number.isSafeInteger(value))
    throw new PluginError("INVALID_EMIT", `${what} must be an integer`);
  return BigInt(value);
}

function requireUint32(value: number, what: string): number {
  if (!Number.isSafeInteger(value) || value < 0 || value > 0xffff_ffff)
    throw new PluginError(
      "INVALID_EMIT",
      `${what} must be a non-negative 32-bit integer`,
    );
  return value;
}

/**
 * Runs a loaded `kind: "processor"` plugin (or custom {@link Processor}) over `request.request` in
 * the browser, validating emits through the engine's `ProcessSession` and routing `AudioBlock`
 * emits to 32-bit float WAV `Blob`s and `MaskFrame` emits to full-range BT.709 `luma8` matte MP4
 * `Blob`s.
 */
export function runProcessor(
  request: RunProcessorRequest,
  target: Processor | LoadedPlugin,
): Promise<ProcessResult> {
  return endingAborted(request.signal, "the processor run was cancelled", () =>
    processing(request, target),
  );
}

async function processing(
  request: RunProcessorRequest,
  target: Processor | LoadedPlugin,
): Promise<ProcessResult> {
  const started = performance.now();
  const processor = isLoadedPlugin(target) ? target.processor() : target;
  const descriptor = processor.describe();
  if (
    descriptor.outputs.length === 0 ||
    descriptor.outputs.some(
      (output) => output.kind !== "audio" && output.kind !== "video_matte",
    )
  )
    throw new PluginError(
      "PLUGIN_LOAD_FAILED",
      `plugin ${descriptor.id} is an extractor and cannot run with runProcessor`,
    );
  const params = request.request.params ?? {};
  const wantedNames =
    request.request.outputs ?? descriptor.outputs.map((output) => output.name);
  if (wantedNames.length === 0)
    throw coded("INVALID_INPUT", "outputs must select at least one output");
  const frameRate =
    request.request.input.frame_rate ?? request.project.settings?.frame_rate;
  const sessionRequest = {
    processor: descriptor.id,
    version: descriptor.version,
    params,
    input: request.request.input,
    outputs: wantedNames,
  };
  const session = new request.binding.ProcessSession(
    JSON.stringify(request.project),
    JSON.stringify(descriptor),
    JSON.stringify(sessionRequest),
  );
  const report = (): void => {
    if (request.onProgress === undefined) return;
    request.onProgress({
      phase: "process",
      ...(JSON.parse(session.progress()) as Omit<ProcessProgress, "phase">),
    });
  };
  const stopIfAborted = (): void => {
    if (request.signal?.aborted === true)
      throw coded("ABORTED", "the processor run was cancelled");
  };
  const audioWriters = new Map<string, AudioWavWriter>();
  const matteWriters = new Map<string, MatteVideoWriter>();
  const pendingMatteWrites: {
    readonly writer: MatteVideoWriter;
    readonly frame: MatteVideoFrame;
  }[] = [];
  const flushMatteWrites = async (): Promise<void> => {
    while (pendingMatteWrites.length > 0) {
      const next = pendingMatteWrites.shift();
      if (next !== undefined) await next.writer.writeFrame(next.frame);
    }
  };
  const sources = new Map<string, SourceFrames>();
  const audio = new Map<string, SourceAudio>();
  let completed = false;
  try {
    const context = JSON.parse(session.context()) as ExtractContext;
    const out: ProcessEmitter = {
      audioBlock(output, startSample, frames, rate, channels, samples) {
        const startSampleBig = requireSafeInt(
          startSample,
          "audio block startSample",
        );
        const framesU32 = requireUint32(frames, "audio block frames");
        const rateU32 = requireUint32(rate, "audio block rate");
        const channelsU32 = requireUint32(channels, "audio block channels");
        let allFinite = true;
        for (let index = 0; index < samples.length; index += 1) {
          if (!Number.isFinite(samples[index])) {
            allFinite = false;
            break;
          }
        }
        const keep = session.checkAudioBlock(
          output,
          startSampleBig,
          framesU32,
          rateU32,
          channelsU32,
          samples.length,
          allFinite,
        );
        if (!keep || framesU32 === 0) return;
        let writer = audioWriters.get(output);
        if (writer === undefined) {
          const originSample = Number(session.rangeStartSample(rateU32));
          const endSample = Number(session.rangeEndSample(rateU32));
          const { channelMask, planeOrder } = JSON.parse(
            session.outputWave(output, channelsU32),
          ) as { channelMask: number | null; planeOrder: number[] };
          writer = new AudioWavWriter({
            originSample,
            maxFrames: Math.max(0, endSample - originSample),
            planeOrder,
            ...(channelMask === null ? {} : { channelMask }),
          });
          audioWriters.set(output, writer);
        }
        writer.writeBlock({
          startSample,
          frames: framesU32,
          rate: rateU32,
          channels: channelsU32,
          samples,
        });
      },
      maskFrame(output, time, width, height, format, data) {
        const timeBig = requireSafeInt(time, "mask frame time");
        const widthU32 = requireUint32(width, "mask frame width");
        const heightU32 = requireUint32(height, "mask frame height");
        const formatU32 = requireUint32(format, "mask frame format");
        const keep = session.checkMaskFrame(
          output,
          timeBig,
          widthU32,
          heightU32,
          formatU32,
          data.byteLength,
        );
        if (!keep) return;
        let writer = matteWriters.get(output);
        if (writer === undefined) {
          writer = new MatteVideoWriter({
            ...(frameRate === undefined ? {} : { frameRate }),
            rangeStart: context.range.start,
          });
          matteWriters.set(output, writer);
        }
        pendingMatteWrites.push({
          writer,
          frame: {
            time,
            width: widthU32,
            height: heightU32,
            format: formatU32,
            data: data.slice(),
          },
        });
      },
    };
    report();
    stopIfAborted();
    await beginStep("processor", processor, context, request.signal);
    for (;;) {
      stopIfAborted();
      const next = JSON.parse(session.next()) as {
        step: "need" | "pass" | "video" | "audio" | "done";
        need?: SessionNeed;
        pass?: number;
        direction?: "forward" | "backward";
        time?: number;
        width?: number;
        height?: number;
        format?: "rgba8" | "luma8";
        start?: number;
        startSample?: number;
        frames?: number;
        rate?: number;
        channels?: number;
      };
      if (next.step === "done") break;
      if (next.step === "need" && next.need !== undefined) {
        await supplySessionNeed(
          session,
          next.need,
          request,
          sources,
          audio,
          stopIfAborted,
        );
        continue;
      }
      if (next.step === "pass") {
        report();
        const pass = next.pass ?? 0;
        await step("processor", () =>
          processor.pass?.({
            pass,
            direction: next.direction === "backward" ? "backward" : "forward",
          }),
        );
      } else if (next.step === "video") {
        const data = session.videoBytes();
        await step("processor", () =>
          processor.video?.(
            {
              time: next.time ?? 0,
              width: next.width ?? 0,
              height: next.height ?? 0,
              format: next.format === "luma8" ? "luma8" : "rgba8",
              data,
            },
            out,
          ),
        );
        await flushMatteWrites();
      } else {
        const samples = session.audioSamples();
        await step("processor", () =>
          processor.audio?.(
            {
              start: next.start ?? 0,
              startSample: next.startSample ?? 0,
              frames: next.frames ?? 0,
              rate: next.rate ?? 0,
              channels: next.channels ?? 0,
              samples,
            },
            out,
          ),
        );
        await flushMatteWrites();
      }
      if (next.step !== "pass") report();
    }
    report();
    await step("processor", () => processor.end?.(out));
    await flushMatteWrites();
    session.finish();
    const outputs: Record<string, BrowserProcessOutput> = {};
    for (const [name, writer] of audioWriters)
      outputs[name] = { kind: "audio", ...writer.finish() };
    for (const [name, writer] of matteWriters)
      outputs[name] = { kind: "video_matte", ...(await writer.finish()) };
    completed = true;
    const plugin = processor.madeByPlugin?.();
    const { input } = request.request;
    const madeBy: BrowserProcessMadeBy = {
      processor: descriptor.id,
      version: descriptor.version,
      params,
      input,
      input_fingerprint:
        input.from === "source"
          ? (request.project.sources.find(({ id }) => id === input.source_id)
              ?.fingerprint ?? null)
          : null,
      ...(plugin === undefined ? {} : { plugin }),
    };
    return {
      outputs,
      madeBy,
      timings: { totalMs: performance.now() - started },
      ...(sources.size === 0
        ? {}
        : {
            sourceDecode: Object.fromEntries(
              [...sources].map(([id, frames]) => [id, frames.decode]),
            ),
          }),
    };
  } finally {
    if (!completed)
      await Promise.all([...matteWriters.values()].map((w) => w.abort()));
    await Promise.all([...sources.values()].map((frames) => frames.close()));
    for (const decoder of audio.values()) decoder.close();
    session.free();
  }
}
