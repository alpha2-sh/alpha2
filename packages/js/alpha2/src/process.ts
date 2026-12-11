import {
  BufferTarget,
  EncodedPacket,
  EncodedVideoPacketSource,
  Mp4OutputFormat,
  Output,
  type VideoCodec,
} from "mediabunny";

import {
  coded,
  type SessionNeed,
  type SourceFrames,
  supplySessionNeed,
  TICKS_PER_SECOND,
} from "./extract-io.js";
import type {
  ExtractBinding,
  TimelineAudio,
  TimelineFrame,
} from "./extract.js";
import {
  type AudioOutputSpec,
  type ExtractContext,
  type ExtractSourceDecode,
  type ProcessEmitter,
  type Processor,
  type ProcessProgress,
  type ProcessRun,
  schemaProblem,
  type VideoMatteOutputSpec,
} from "./extractor.js";
import type { MadeByPlugin, Project } from "./generated/project-schema.js";
import {
  type AudioResamplerBinding,
  type MediabunnyAudioDecoder,
  type MediabunnyInput,
} from "./mediabunny.js";
import { PluginError } from "./plugin-manifest.js";
import { type LoadedPlugin, MASK_FORMAT_LUMA8 } from "./plugins.js";
import {
  type AudioWavResult,
  AudioWavWriter,
  MATTE_KEYFRAME_INTERVAL,
  matteVideoFrameInit,
  packLuma8ToI420,
} from "./process-media.js";
import { Sha256 } from "./sha256.js";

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

/** One candidate WebCodecs configuration tried by {@link MatteVideoWriter}. */
export interface MatteCodecCandidate {
  readonly containerCodec: Extract<VideoCodec, "avc" | "vp9">;
  readonly codecString: string;
}

const DEFAULT_MATTE_CODECS: readonly MatteCodecCandidate[] = [
  { containerCodec: "avc", codecString: "avc1.640028" },
  { containerCodec: "avc", codecString: "avc1.64001f" },
  { containerCodec: "avc", codecString: "avc1.4d001f" },
  { containerCodec: "avc", codecString: "avc1.42001f" },
  { containerCodec: "vp9", codecString: "vp09.00.31.08" },
];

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
  /** Output frame rate used for default frame duration and bitrate scaling; defaults to 30 fps. */
  readonly frameRate?: { readonly num: number; readonly den: number };
  /** Maximum width or height declared by the processor's `video_matte` output spec. */
  readonly maxSize?: number;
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
  readonly width: number;
  readonly height: number;
  readonly frames: number;
}

/** One finalized output of {@link runProcessor}. */
export type BrowserProcessOutput =
  | ({ readonly kind: "audio" } & AudioWavResult)
  | ({ readonly kind: "video_matte" } & MatteVideoResult);

/** Provenance recorded for a browser processor run. */
export interface BrowserProcessMadeBy {
  readonly processor: string;
  readonly version: number;
  readonly params: Readonly<Record<string, unknown>>;
  readonly input: ProcessRun["input"];
  readonly plugin?: MadeByPlugin;
}

/** What {@link runProcessor} runs over. */
export interface RunProcessorRequest {
  readonly binding: ExtractBinding;
  readonly project: Project;
  readonly request: ProcessRun;
  /** The media file of each source the request reads. */
  readonly media?: Readonly<Record<string, MediabunnyInput>>;
  /** Resamples source audio to the rate the processor reads. */
  readonly audioBinding?: AudioResamplerBinding;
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
 * Encodes full-range `luma8` matte frames into a full-range BT.709 `I420` MP4 `Blob` using
 * WebCodecs `VideoEncoder` (H.264/AVC with VP9 fallback) and `mediabunny` muxing.
 */
export class MatteVideoWriter {
  readonly #fps: number;
  readonly #frameDurationUs: number;
  readonly #frameDurationSec: number;
  readonly #maxSize: number | undefined;
  readonly #keyframeInterval: number;
  readonly #bitrateOverride: number | undefined;
  readonly #candidates: readonly MatteCodecCandidate[];
  #encoder: VideoEncoder | undefined;
  #output: Output | undefined;
  #target: BufferTarget | undefined;
  #packetSource: EncodedVideoPacketSource | undefined;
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
    this.#maxSize = options.maxSize;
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

  /** Validates `frame` synchronously before encoding; throws {@link PluginError} on invalid input. */
  validateFrame(frame: MatteVideoFrame): void {
    if (this.#finished || this.#aborted)
      throw new PluginError("INVALID_EMIT", "matte writer is already closed");
    if (frame.format !== MASK_FORMAT_LUMA8)
      throw new PluginError(
        "INVALID_EMIT",
        `unknown mask frame format ${frame.format}`,
      );
    if (!Number.isSafeInteger(frame.time))
      throw new PluginError(
        "INVALID_EMIT",
        "mask frame time must be an integer tick count",
      );
    if (this.#lastTime !== undefined && frame.time <= this.#lastTime)
      throw new PluginError(
        "INVALID_EMIT",
        `mask frame time ${frame.time} is not strictly after ${this.#lastTime}`,
      );
    if (
      !Number.isSafeInteger(frame.width) ||
      frame.width < 1 ||
      !Number.isSafeInteger(frame.height) ||
      frame.height < 1
    )
      throw new PluginError(
        "INVALID_EMIT",
        `mask frame size ${frame.width}x${frame.height} must be positive integers`,
      );
    if (
      this.#maxSize !== undefined &&
      (frame.width > this.#maxSize || frame.height > this.#maxSize)
    )
      throw new PluginError(
        "INVALID_EMIT",
        `mask frame size ${frame.width}x${frame.height} exceeds max_size ${this.#maxSize}`,
      );
    if (frame.data.byteLength !== frame.width * frame.height)
      throw new PluginError(
        "INVALID_EMIT",
        `mask frame byte count ${frame.data.byteLength} does not equal ${frame.width} * ${frame.height}`,
      );
    if (
      this.#width !== undefined &&
      (frame.width !== this.#width || frame.height !== this.#height)
    )
      throw new PluginError(
        "INVALID_EMIT",
        `mask frame size ${frame.width}x${frame.height} differs from ${this.#width}x${this.#height}`,
      );
  }

  #throwEncodeError(): void {
    if (this.#encodeError !== undefined) throw this.#encodeError;
  }

  /** Encodes and muxes one full-range `luma8` matte frame. */
  async writeFrame(frame: MatteVideoFrame): Promise<void> {
    this.validateFrame(frame);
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
    const timestampUs = Math.round((frame.time * 1_000_000) / TICKS_PER_SECOND);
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
      this.#encoder === undefined ||
      this.#output === undefined ||
      this.#target === undefined ||
      this.#packetSource === undefined
    )
      throw new PluginError(
        "INVALID_EMIT",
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
        // Ignore close failures during error teardown.
      }
      this.#encoder = undefined;
    }
    if (this.#output !== undefined && this.#output.state === "started") {
      try {
        await this.#output.cancel();
      } catch {
        // Ignore muxer cancel failures during teardown.
      }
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
      format: new Mp4OutputFormat({ fastStart: false }),
      target,
    });
    const packetSource = new EncodedVideoPacketSource(
      chosen.candidate.containerCodec,
    );
    output.addVideoTrack(packetSource, { frameRate: this.#fps });
    await output.start();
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
        this.#muxQueue = this.#muxQueue.then(
          () => packetSource.add(packet, meta),
          (cause) => {
            this.#encodeError ??= new PluginError(
              "ENCODE_ERROR",
              `matte MP4 muxing failed: ${cause instanceof Error ? cause.message : String(cause)}`,
              { cause },
            );
          },
        );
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
    this.#target = target;
    this.#output = output;
    this.#packetSource = packetSource;
    this.#encoder = encoder;
  }
}

function isLoadedPlugin(
  target: Processor | LoadedPlugin,
): target is LoadedPlugin {
  return "processor" in target && typeof target.processor === "function";
}

async function runStep<T>(call: () => T | Promise<T>): Promise<T> {
  try {
    return await call();
  } catch (cause) {
    if (
      cause instanceof Error &&
      typeof (cause as { code?: unknown }).code === "string"
    )
      throw cause;
    const message = cause instanceof Error ? cause.message : String(cause);
    throw coded("EXTRACTOR_FAILED", `the processor failed: ${message}`, cause);
  }
}

/**
 * Runs a loaded `kind: "processor"` plugin (or custom {@link Processor}) over `request.request` in
 * the browser, routing `AudioBlock` emits to 32-bit float WAV `Blob`s and `MaskFrame` emits to
 * full-range BT.709 `luma8` matte MP4 `Blob`s.
 */
export async function runProcessor(
  request: RunProcessorRequest,
  target: Processor | LoadedPlugin,
): Promise<ProcessResult> {
  const started = performance.now();
  const processor = isLoadedPlugin(target)
    ? target.processor(request.request.params)
    : target;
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
  const problem = schemaProblem(descriptor.params_schema, params);
  if (problem !== undefined)
    throw coded("INVALID_INPUT", `invalid params: ${problem}`);
  const specByName = new Map<string, AudioOutputSpec | VideoMatteOutputSpec>();
  for (const output of descriptor.outputs) specByName.set(output.name, output);
  const wantedNames =
    request.request.outputs ?? descriptor.outputs.map((output) => output.name);
  if (wantedNames.length === 0)
    throw coded("INVALID_INPUT", "outputs must select at least one output");
  for (const name of wantedNames)
    if (!specByName.has(name))
      throw coded(
        "INVALID_INPUT",
        `processor ${descriptor.id} declares no output ${name}`,
      );
  const wantedSet = new Set(wantedNames);
  const frameRate =
    request.request.input.frame_rate ?? request.project.settings?.frame_rate;
  const audioWriters = new Map<string, AudioWavWriter>();
  const matteWriters = new Map<string, MatteVideoWriter>();
  for (const name of wantedSet) {
    const spec = specByName.get(name);
    if (spec === undefined) continue;
    if (spec.kind === "audio") {
      audioWriters.set(
        name,
        new AudioWavWriter({
          ...(spec.sample_rate === undefined
            ? {}
            : { sampleRate: spec.sample_rate }),
          ...(spec.channels === "mono" ? { channels: 1 } : {}),
        }),
      );
    } else {
      matteWriters.set(
        name,
        new MatteVideoWriter({
          ...(frameRate === undefined ? {} : { frameRate }),
          ...(spec.max_size === undefined ? {} : { maxSize: spec.max_size }),
        }),
      );
    }
  }
  const sessionDescriptor = {
    id: descriptor.id,
    version: descriptor.version,
    input: descriptor.input,
    params_schema: descriptor.params_schema,
    outputs: [{ name: "_process", kind: "intervals" as const }],
  };
  const sessionRequest = {
    extractor: descriptor.id,
    version: descriptor.version,
    params,
    input: request.request.input,
    outputs: { _process: "_process" },
  };
  const session = new request.binding.ExtractSession(
    JSON.stringify(request.project),
    JSON.stringify(sessionDescriptor),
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
  const out: ProcessEmitter = {
    audioBlock(output, startSample, frames, rate, channels, samples) {
      const spec = specByName.get(output);
      if (spec === undefined)
        throw new PluginError(
          "INVALID_EMIT",
          `processor emitted to undeclared output ${output}`,
        );
      if (spec.kind !== "audio")
        throw new PluginError(
          "INVALID_EMIT",
          `output ${output} is ${spec.kind}, not audio`,
        );
      audioWriters
        .get(output)
        ?.writeBlock({ startSample, frames, rate, channels, samples });
    },
    maskFrame(output, time, width, height, format, data) {
      const spec = specByName.get(output);
      if (spec === undefined)
        throw new PluginError(
          "INVALID_EMIT",
          `processor emitted to undeclared output ${output}`,
        );
      if (spec.kind !== "video_matte")
        throw new PluginError(
          "INVALID_EMIT",
          `output ${output} is ${spec.kind}, not video_matte`,
        );
      const writer = matteWriters.get(output);
      if (writer === undefined) return;
      const frame: MatteVideoFrame = {
        time,
        width,
        height,
        format,
        data: data.slice(),
      };
      writer.validateFrame(frame);
      pendingMatteWrites.push({ writer, frame });
    },
  };
  const sources = new Map<string, SourceFrames>();
  const audio = new Map<string, MediabunnyAudioDecoder>();
  let completed = false;
  try {
    const context = JSON.parse(session.context()) as ExtractContext;
    report();
    await runStep(() => processor.begin?.(context));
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
        await runStep(() =>
          processor.pass?.({
            pass,
            direction: next.direction === "backward" ? "backward" : "forward",
          }),
        );
      } else if (next.step === "video") {
        const data = session.videoBytes();
        await runStep(() =>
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
        await runStep(() =>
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
      session.emit("[]");
      if (next.step !== "pass") report();
    }
    report();
    await runStep(() => processor.end?.(out));
    await flushMatteWrites();
    session.emit("[]");
    const outputs: Record<string, BrowserProcessOutput> = {};
    for (const [name, writer] of audioWriters)
      outputs[name] = { kind: "audio", ...writer.finish() };
    for (const [name, writer] of matteWriters)
      outputs[name] = { kind: "video_matte", ...(await writer.finish()) };
    completed = true;
    const plugin = processor.madeByPlugin?.();
    const madeBy: BrowserProcessMadeBy = {
      processor: descriptor.id,
      version: descriptor.version,
      params,
      input: request.request.input,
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
