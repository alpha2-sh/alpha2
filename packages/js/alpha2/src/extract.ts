// `runExtractor` drives the engine's session in wasm over media the page or a worker decodes.
// Re-exports the shared contract from `alpha2/extractor`.

import type { VideoHeaderBinding } from "./chroma-siting.js";
import { coded } from "./coded-error.js";
import type { AudioTap, WasmCanvasRenderer } from "./effects.js";
import { type SessionNeed, supplySessionNeed } from "./extract-io.js";
import {
  collectEmits,
  type ExtractContext,
  type ExtractProgress,
  type ExtractResult,
  type ExtractRun,
  type Extractor,
} from "./extractor.js";
export type {
  ExtractAudio,
  ExtractContext,
  ExtractEmitter,
  ExtractFrame,
  ExtractProgress,
  ExtractResult,
  ExtractRun,
  ExtractSourceDecode,
  Extractor,
  ExtractorDescriptor,
} from "./extractor.js";
export { collectEmits, schemaProblem } from "./extractor.js";
import type { AudioDecoderBinding, MediabunnyInput } from "./audio-binding.js";
import {
  type DataSet,
  type Project,
  TICKS_PER_SECOND,
} from "./generated/project-schema.js";
import { MediabunnyAudioDecoder } from "./mediabunny.js";
import type { LoadedPlugin } from "./plugins.js";
import { beginStep, endingAborted, isLoadedPlugin, step } from "./run-steps.js";
import type { SourceAudio } from "./source-audio.js";
import type { SourceFrames } from "./source-frames.js";

/** Stepping and input-supply methods shared by wasm `ExtractSession` and `ProcessSession`. */
export interface WasmStepSession {
  context(): string;
  next(): string;
  videoBytes(): Uint8Array;
  audioSamples(): Float32Array;
  sourceColorMetadata(sourceId: string): string | undefined;
  supplyYuvFrame(
    ptsTicks: bigint,
    slackTicks: bigint,
    format: string,
    codedWidth: number,
    codedHeight: number,
    data: Uint8Array,
    layout: Uint32Array,
    visibleRect: Uint32Array,
    displayWidth: number,
    displayHeight: number,
    colorJson: string,
    chromaSiting: string,
    rotationDegrees: number,
    mirror: boolean,
  ): void;
  supplySourceRgbaFrame(
    ptsTicks: bigint,
    slackTicks: bigint,
    width: number,
    height: number,
    rgba: Uint8Array,
    displayWidth: number,
    displayHeight: number,
    rotationDegrees: number,
    mirror: boolean,
  ): void;
  supplyRgbaFrame(
    ptsTicks: bigint,
    width: number,
    height: number,
    rgba: Uint8Array,
  ): void;
  supplyEnd(): void;
  supplyAudio(channels: number, samples: Float32Array, speakers?: string): void;
  timelineMixWanted(): string;
  supplyTimelineMix(left: Float32Array, right: Float32Array): void;
  supplyTimelineAudio(): void;
  progress(): string;
  free(): void;
}

/** The wasm `ExtractSession`, driven push style. */
export interface WasmExtractSession extends WasmStepSession {
  emit(emits: string): void;
  finish(madeFrom?: string): string;
}

/** The part of the `alpha2/wasm` module {@link runExtractor} uses. */
export interface ExtractBinding extends VideoHeaderBinding {
  readonly ExtractSession: new (
    project: string,
    descriptor: string,
    request: string,
  ) => WasmExtractSession;
}

/** A rendered timeline frame: straight-alpha sRGB RGBA8 at the size asked for. */
export interface TimelineFrame {
  readonly width: number;
  readonly height: number;
  readonly rgba: Uint8Array;
}

/** A block of the timeline's stereo mix at the project rate. */
export interface TimelineMixBlock {
  readonly left: Float32Array;
  readonly right: Float32Array;
}

/**
 * Mixes `frames` samples of the timeline from project-rate sample `startSample` for a timeline
 * audio input: the master output after the limiter, or `tap` when the run names a track or bus,
 * under exact continuity and without an export's loudness normalization gain.
 */
export type TimelineAudio = (
  startSample: bigint,
  frames: number,
  tap: AudioTap | undefined,
) => Promise<TimelineMixBlock> | TimelineMixBlock;

/** What {@link runExtractor} runs over. */
export interface RunExtractorRequest {
  readonly binding: ExtractBinding;
  readonly project: Project;
  readonly request: ExtractRun;
  /** The media file of each source the request reads. */
  readonly media?: Readonly<Record<string, MediabunnyInput>>;
  /** Resamples source audio to the rate the extractor reads. */
  readonly audioBinding?: AudioDecoderBinding;
  /**
   * Draws the timeline at `time` (ticks), `width` x `height`, for a timeline input; the CPU
   * renderer's `readRgbaAt` does, once the frames it shows are uploaded.
   */
  readonly timelineFrame?: (
    time: bigint,
    width: number,
    height: number,
  ) => Promise<TimelineFrame> | TimelineFrame;
  /**
   * Mixes the timeline's sound for a timeline audio input; {@link engineTimelineAudio} does, on
   * an engine with the project loaded. The session converts the mix to the rate and channels
   * the extractor reads.
   */
  readonly timelineAudio?: TimelineAudio;
  /** The original source's fingerprint, recorded as `made_from` on source-anchored data. */
  readonly madeFrom?: unknown;
  readonly signal?: AbortSignal;
  readonly onProgress?: (progress: ExtractProgress) => void;
}

/** The engine calls {@link engineTimelineAudio} mixes with. */
export type TimelineAudioEngine = Pick<
  WasmCanvasRenderer,
  | "renderAudio"
  | "audioMissingSources"
  | "setAudioTaps"
  | "audioTapChannel"
  | "setAudioContinuity"
  | "setNormalizationGainDb"
>;

/**
 * Uploads to the engine the audio its `audioNeeds(startSample, frames)` names, before that block
 * is mixed. `again` lists the sources a mix of the block still lacked, to upload once more.
 */
export type TimelineAudioSupply = (
  startSample: bigint,
  frames: number,
  again: readonly string[],
) => Promise<void> | void;

/**
 * A {@link TimelineAudio} over `engine`, which has the run's project loaded and mixes nothing
 * else meanwhile: its continuity is set to exact, its normalization gain to none and its taps to
 * the run's. `supply` uploads what each block reads ({@link mediaAudioSupply} does, from files).
 * A block the engine cannot mix after a second upload rejects with `MISSING_INPUT`.
 */
export function engineTimelineAudio(
  engine: TimelineAudioEngine,
  supply: TimelineAudioSupply,
): TimelineAudio {
  let prepared = false;
  return async (startSample, frames, tap) => {
    if (!prepared) {
      engine.setAudioContinuity("exact");
      engine.setNormalizationGainDb(0);
      engine.setAudioTaps(JSON.stringify(tap === undefined ? [] : [tap]));
      prepared = true;
    }
    const mix = (): { flat: Float32Array; missing: string[] } => ({
      flat: engine.renderAudio(startSample, frames, false),
      missing: JSON.parse(engine.audioMissingSources()) as string[],
    });
    await supply(startSample, frames, []);
    let mixed = mix();
    if (mixed.missing.length > 0) {
      await supply(startSample, frames, mixed.missing);
      mixed = mix();
    }
    if (mixed.missing.length > 0)
      throw coded(
        "MISSING_INPUT",
        `the timeline's audio mix is missing sources: ${mixed.missing.join(", ")}`,
      );
    return tap === undefined
      ? {
          left: mixed.flat.subarray(0, frames),
          right: mixed.flat.subarray(frames, 2 * frames),
        }
      : {
          left: engine.audioTapChannel(0, 0),
          right: engine.audioTapChannel(0, 1),
        };
  };
}

/** The engine calls {@link mediaAudioSupply} uploads with. */
export type AudioSupplyEngine = Pick<
  WasmCanvasRenderer,
  | "audioNeeds"
  | "audioSampleRate"
  | "audioRetainedWindows"
  | "uploadAudioBlock"
  | "trimAudioBefore"
>;

const SUPPLY_AHEAD_TICKS = 2n * BigInt(TICKS_PER_SECOND);
const KEEP_BEHIND_TICKS = 2n * BigInt(TICKS_PER_SECOND);
const INTERPOLATION_MARGIN_SAMPLES = 2;

interface AudioSupplyNeed {
  readonly sourceId: string;
  readonly stream?: number;
  readonly startTicks: string;
  readonly endTicks: string;
}

function supplyAhead(
  needs: readonly AudioSupplyNeed[],
  need: AudioSupplyNeed,
): bigint {
  const end = BigInt(need.endTicks);
  let ahead = SUPPLY_AHEAD_TICKS;
  for (const other of needs) {
    if (other.sourceId !== need.sourceId || other.stream !== need.stream)
      continue;
    const halfWay = (BigInt(other.startTicks) - end) / 2n;
    if (halfWay > 0n && halfWay < ahead) ahead = halfWay;
  }
  return ahead;
}

/**
 * A {@link TimelineAudioSupply} that decodes what `engine` asks for from `media`, the file of
 * each audible source, with `binding`'s resampler, and uploads it at the project rate up to two
 * seconds ahead of each read, or half way to the next read of the source, dropping what lies two
 * seconds behind the earliest. `close` releases the decoders. A source without a file rejects with
 * `MISSING_INPUT`.
 */
export function mediaAudioSupply(
  engine: AudioSupplyEngine,
  media: Readonly<Record<string, MediabunnyInput>>,
  binding: AudioDecoderBinding,
  signal?: AbortSignal,
): { readonly supply: TimelineAudioSupply; close(): void } {
  const decoders = new Map<string, MediabunnyAudioDecoder>();
  const rate = BigInt(engine.audioSampleRate());
  const ticksPerSecond = BigInt(TICKS_PER_SECOND);
  return {
    async supply(startSample, frames, again) {
      const needs = JSON.parse(
        engine.audioNeeds(startSample, frames),
      ) as AudioSupplyNeed[];
      const earliest = new Map<string, bigint>();
      for (const need of needs) {
        const start = BigInt(need.startTicks);
        const known = earliest.get(need.sourceId);
        if (known === undefined || start < known)
          earliest.set(need.sourceId, start);
      }
      for (const [sourceId, start] of earliest)
        if (start > KEEP_BEHIND_TICKS)
          engine.trimAudioBefore(sourceId, start - KEEP_BEHIND_TICKS);
      for (const need of needs) {
        const start = BigInt(need.startTicks);
        const end = BigInt(need.endTicks);
        const first = Math.max(
          0,
          Number((start * rate) / ticksPerSecond) -
            INTERPOLATION_MARGIN_SAMPLES,
        );
        const last =
          Number((end * rate + ticksPerSecond - 1n) / ticksPerSecond) +
          INTERPOLATION_MARGIN_SAMPLES;
        const held = JSON.parse(
          engine.audioRetainedWindows(need.sourceId, need.stream),
        ) as { startSample: number; endSample: number }[];
        if (
          !again.includes(need.sourceId) &&
          held.some(
            (window) => window.startSample <= first && window.endSample >= last,
          )
        )
          continue;
        const lane =
          need.stream === undefined
            ? need.sourceId
            : JSON.stringify([need.sourceId, need.stream]);
        let decoder = decoders.get(lane);
        if (decoder === undefined) {
          const file = media[need.sourceId];
          if (file === undefined)
            throw coded(
              "MISSING_INPUT",
              `no media for source ${need.sourceId}`,
            );
          decoder = await MediabunnyAudioDecoder.open(
            need.sourceId,
            file,
            binding,
            {
              ...(need.stream === undefined ? {} : { stream: need.stream }),
              signal,
            },
          );
          decoders.set(lane, decoder);
        }
        const block = await decoder.refill(
          {
            sourceId: need.sourceId,
            startMediaTimeTicks: start,
            endMediaTimeTicks: end + supplyAhead(needs, need),
            generation: 0,
          },
          Number(rate),
          signal,
        );
        const planes = new Float32Array(
          block.channels.reduce((length, plane) => length + plane.length, 0),
        );
        let offset = 0;
        for (const plane of block.channels) {
          planes.set(plane, offset);
          offset += plane.length;
        }
        engine.uploadAudioBlock(
          need.sourceId,
          block.startSample,
          block.sampleRate,
          block.speakers ?? block.channels.length,
          planes,
          false,
          need.stream,
        );
      }
    },
    close() {
      for (const decoder of decoders.values()) decoder.close();
      decoders.clear();
    },
  };
}

/**
 * Runs `target`, an extractor or a loaded extractor plugin, over `request.request` in the page or a
 * worker: source frames are decoded in software where the browser's software decoder reads the
 * source, by the browser's own choice of decoder otherwise, and presented by the engine exactly as
 * the native hosts present them. The data matches theirs byte for byte, except that the picture
 * times of a file cut without encoding may differ by a few ticks. Timeline frames come from
 * `request.timelineFrame` and the timeline's sound from `request.timelineAudio`. Resolves with the
 * data sets the session validated and, in `sourceDecode`, how each source was decoded.
 *
 * Rejects with `INVALID_INPUT` for a request the session refuses or params the descriptor's
 * `params_schema` does not take, `INVALID_EMIT` (with `details`) for output the session refuses,
 * `EXTRACTOR_FAILED` when a step throws, `DECODE_UNAVAILABLE` when no decoder gives a source's
 * first frame (`facts` and `cause` say why), `PLANAR_DECODE_UNAVAILABLE` for frames without
 * planes, `FRAME_UNREADABLE` for planes that cannot be read back, and `ABORTED` on
 * `request.signal`. A decoder failure after the first frame rejects with the browser's error.
 */
export function runExtractor(
  request: RunExtractorRequest,
  target: Extractor | LoadedPlugin,
): Promise<ExtractResult> {
  return endingAborted(request.signal, "the extraction was cancelled", () =>
    extraction(request, target),
  );
}

async function extraction(
  request: RunExtractorRequest,
  target: Extractor | LoadedPlugin,
): Promise<ExtractResult> {
  const started = performance.now();
  const extractor = isLoadedPlugin(target) ? target.extractor() : target;
  const descriptor = extractor.describe();
  if (
    descriptor.outputs.some(
      (output) =>
        (output.kind as string) === "audio" ||
        (output.kind as string) === "video_matte",
    )
  )
    throw coded(
      "PLUGIN_LOAD_FAILED",
      `plugin ${descriptor.id} is a processor and cannot run with runExtractor`,
    );
  const session = new request.binding.ExtractSession(
    JSON.stringify(request.project),
    JSON.stringify(descriptor),
    JSON.stringify(request.request),
  );
  const report = (): void => {
    if (request.onProgress === undefined) return;
    request.onProgress({
      phase: "extract",
      ...(JSON.parse(session.progress()) as Omit<ExtractProgress, "phase">),
    });
  };
  const stopIfAborted = (): void => {
    if (request.signal?.aborted === true)
      throw coded("ABORTED", "the extraction was cancelled");
  };
  const sources = new Map<string, SourceFrames>();
  const audio = new Map<string, SourceAudio>();
  try {
    const context = JSON.parse(session.context()) as ExtractContext;
    report();
    await beginStep("extractor", extractor, context, request.signal);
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
      const { emits, out } = collectEmits();
      if (next.step === "pass") {
        report();
        const pass = next.pass ?? 0;
        await step("extractor", () =>
          extractor.pass?.({
            pass,
            direction: next.direction === "backward" ? "backward" : "forward",
          }),
        );
      } else if (next.step === "video") {
        const data = session.videoBytes();
        await step("extractor", () =>
          extractor.video?.(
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
      } else {
        const samples = session.audioSamples();
        await step("extractor", () =>
          extractor.audio?.(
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
      }
      session.emit(JSON.stringify(emits));
      if (next.step !== "pass") report();
    }
    report();
    const { emits, out } = collectEmits();
    await step("extractor", () => extractor.end?.(out));
    session.emit(JSON.stringify(emits));
    const dataSets = JSON.parse(
      session.finish(
        request.madeFrom === undefined
          ? undefined
          : JSON.stringify(request.madeFrom),
      ),
    ) as DataSet[];
    const plugin = extractor.madeByPlugin?.();
    const recorded =
      plugin === undefined
        ? dataSets
        : dataSets.map((set) => ({
            ...set,
            made_by: { ...set.made_by, plugin },
          }));
    return {
      dataSets: recorded as DataSet[],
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
    await Promise.all([...sources.values()].map((frames) => frames.close()));
    for (const decoder of audio.values()) decoder.close();
    session.free();
  }
}
