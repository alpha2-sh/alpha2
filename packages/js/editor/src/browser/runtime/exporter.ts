// Deterministic export: the engine renders offscreen at export quality on its exact rational frame
// schedule, so no swapchain race can duplicate a frame and a missing source retries in place.

import { ExportFormatError, resolveExportFormat } from "alpha2/containers";
import type {
  ExportAudioCodec,
  ExportContainer,
  ExportFormat,
} from "alpha2/containers";
import type { WasmCanvasRenderer } from "alpha2/effects";
import {
  canEncodeInSoftware,
  canEncodeVideoTrack,
  MediabunnySink,
  videoEncoderProfiles,
} from "alpha2/mediabunny";
import type {
  AppliedVideoRateControl,
  ExportDestination,
  MediabunnySinkOptions,
  VideoEncoderLatencyMode,
  VideoTrackEncoding,
} from "alpha2/mediabunny";
import type { ExportedFrame } from "alpha2/exporter";
import type { BrowserAudioBlock } from "alpha2/media";
import {
  engineVideoCodec,
  qualityLevels,
  resolveAudioBitrate,
  resolveVideoRateControl,
} from "alpha2/rate-control";
import type {
  AudioQualityRequest,
  BrowserVideoCodec,
  EngineVideoCodec,
  VideoQualityRequest,
  VideoRateControl,
} from "alpha2/rate-control";
import {
  videoFrameFromI420,
  videoFrameRepackedBytes,
} from "alpha2/video-frames";
import * as engineBinding from "alpha2/wasm";
import {
  classifyBrowserFailure,
  ExportFailureError,
  withSecondaryFailure,
} from "alpha2/export-failure";
import type { ExportPhase } from "alpha2/export-failure";
import { audibleSources } from "./audio.js";
import type { AudioAssetLookup, AudioWindowSupplier } from "./audio.js";
import {
  abortStems,
  chooseAudioCodec,
  finishStems,
  openStems,
} from "./audio-files.js";
import type { ExportLoudness, LoudnessBinding } from "alpha2/loudness";
import {
  exportAudioWindow,
  exportAudioWriter,
  exportHostAudio,
  openHostAudio,
  exportLoudnessTarget,
  finishExportLoudness,
  startExportLoudness,
  longestExportSeconds,
} from "./export-audio.js";
import { storageSupport } from "./output.js";
import { estimatedStagingBytes, minimumExportWorkingSet } from "./staging.js";
import { DEFAULT_IN_FLIGHT_BYTES } from "./budget.js";
import { secondsToTicks } from "alpha2/project";
import type { AudioNodeRef, Project } from "alpha2/project";
import { raceAbort } from "alpha2/abort";
import { ExportMetrics } from "alpha2/export-metrics";
import type {
  AacEncoderProbe,
  EncodeLatency,
  VideoLatencyProbe,
} from "alpha2/export-metrics";
import type {
  BrowserExportOptions,
  BrowserExportStem,
  ExportHostAudioReader,
} from "../types.js";

// Upper bounds on frames per stage; within them the byte budget decides.
const MAX_IN_FLIGHT_READBACKS = 3;
const MAX_PENDING_VIDEO_WRITES = 3;

export interface VideoCodecDescriptor {
  readonly value: BrowserVideoCodec;
  readonly label: string;
}

/** The video codecs a browser export may request, with display labels. */
export const VIDEO_CODECS: readonly VideoCodecDescriptor[] = [
  { value: "avc", label: "H.264 (AVC)" },
  { value: "hevc", label: "H.265 (HEVC)" },
  { value: "vp9", label: "VP9" },
  { value: "av1", label: "AV1" },
];

export interface RationalFrameRate {
  readonly num: number;
  readonly den: number;
}

export interface ExportReadbackStep {
  readonly index: number | bigint;
  readonly timeTicks: string | number | bigint;
  readonly format: string;
  readonly width: number;
  readonly height: number;
  readonly pixels: Uint8Array;
  readonly layout?: readonly {
    readonly offset: number;
    readonly stride: number;
  }[];
  readonly colorSpace?: VideoColorSpaceInit;
}

export type ExportRenderTicket =
  | { readonly kind: "complete" }
  | {
      readonly kind: "waiting";
      readonly timeTicks: string | number | bigint;
      readonly missingSources: readonly string[];
    }
  | {
      readonly kind: "rendered" | "frame";
      readonly retainedBytes: number;
      readonly readback: Promise<ExportReadbackStep>;
    };

export interface SourceTransferCounters {
  readonly planarCopyFrames: number;
  readonly planarCopyBytes: number;
  readonly unreadableFrames: number;
  readonly readbackRetries: number;
  readonly redecodedFrames: number;
}

export interface ExportOutputStats {
  readonly peakQueuedBytes: number;
  readonly maxQueuedBytes: number;
}

export interface ExportStorageEstimate {
  readonly quotaBytes: number;
  readonly usageBytes: number;
  readonly neededBytes: number;
  readonly belowEstimate: boolean;
}

export interface OpenedExportOutput {
  readonly mode: string;
  readonly estimatedBytes: number;
  readonly storageEstimate: ExportStorageEstimate | null;
  readonly destination: ExportDestination;
  stats(): ExportOutputStats | null;
  abort(reason: unknown): Promise<void>;
  finish(written: unknown): Promise<Record<string, unknown>>;
}

export interface ExportSinkLike {
  readonly output: unknown;
  readonly bytesWritten: number;
  readonly appliedVideoRateControl?: AppliedVideoRateControl | null;
  readonly videoLatencyMode?: VideoEncoderLatencyMode | null;
  readonly videoLatencyProbe?: VideoLatencyProbe | null;
  readonly aacPrimingProbe?: AacEncoderProbe | null;
  readonly videoEncoderAcceleration?: string | null;
  readonly videoCodecString?: string | null;
  readonly videoEncodeLatencyMs?: EncodeLatency;
  writeVideo(output: ExportedFrame): Promise<void>;
  writeAudio(block: BrowserAudioBlock): Promise<void>;
  finish(): Promise<unknown>;
  abort(reason?: Error): Promise<void>;
}

export interface ExportDocumentSettings {
  readonly width: number;
  readonly height: number;
  readonly fpsNum: number;
  readonly fpsDen: number;
  readonly sampleRate: number;
}

export interface ExportProgressUpdate {
  readonly phase: "measuring" | "video" | "finalizing";
  readonly ratio: number;
  readonly frame?: number;
  readonly frameCount?: number;
  readonly samples?: number;
  readonly sampleCount?: number;
}

export interface StemArtifact {
  readonly node: AudioNodeRef;
  readonly tap: "post_fader" | "pre_fader";
  readonly container: ExportContainer;
  readonly audioCodec: ExportAudioCodec;
  readonly [key: string]: unknown;
}

interface OpenedStem {
  readonly stem: BrowserExportStem;
  readonly encoding: {
    readonly container: ExportContainer;
    readonly codec: ExportAudioCodec;
    readonly bitrate: number;
    readonly encoded: {
      readonly bitrate: number;
      readonly sampleRate: number;
    } | null;
  };
  readonly output: OpenedExportOutput;
  readonly sink: {
    writeAudio(block: BrowserAudioBlock): Promise<void>;
    finish(): Promise<unknown>;
    abort(reason?: Error): Promise<void>;
    readonly output: unknown;
    readonly bytesWritten: number;
  };
}

export interface OpenOutputRequest {
  readonly container: ExportContainer;
  readonly durationSeconds: number;
  readonly videoBitrate: number;
  readonly audioBitrate: number;
}

export interface OpenStemOutputRequest extends OpenOutputRequest {
  readonly index: number;
  readonly stem: BrowserExportStem;
}

export interface ExportTimelineParams {
  readonly supplyFrame: (
    seconds: number,
    missingSources: readonly string[],
  ) => Promise<unknown>;
  readonly renderFrame: () => ExportRenderTicket;
  readonly sourceTransfer?: () => SourceTransferCounters;
  readonly engine: Pick<
    WasmCanvasRenderer,
    | "beginExport"
    | "exportProgress"
    | "endExport"
    | "setAudioTaps"
    | "audioMaxBlock"
    | "audioTapChannel"
    | "renderAudio"
    | "audioChannels"
    | "audioMissingSources"
    | "setLoudnessMetering"
    | "loudnessReport"
    | "resetAudio"
    | "setNormalizationGainDb"
    | "setOutputLoudnessMetering"
    | "outputLoudnessReport"
  > & {
    releaseIdleMemory?(): number;
    diagnostics?(): string;
  };
  readonly project: Project | null;
  readonly doc: { readonly settings: ExportDocumentSettings };
  readonly library: AudioAssetLookup;
  readonly audioSupplier: AudioWindowSupplier;
  readonly range: { readonly start: number; readonly end: number };
  readonly options: BrowserExportOptions;
  readonly openOutput: (
    request: OpenOutputRequest,
  ) => Promise<OpenedExportOutput>;
  readonly openStemOutput?: (
    request: OpenStemOutputRequest,
  ) => Promise<OpenedExportOutput>;
  readonly onProgress?: (progress: ExportProgressUpdate) => void;
  readonly signal?: AbortSignal;
  readonly createSink?: (options: MediabunnySinkOptions) => ExportSinkLike;
  readonly createStemSink?: (
    options: Record<string, unknown>,
  ) => OpenedStem["sink"];
  readonly videoEncoder?: "default" | "software";
  readonly onSoftwareEncoder?: (available: boolean) => void;
  /** The `alpha2/wasm` items a loudness target plans with; the loaded module by default. */
  readonly loudnessBinding?: LoudnessBinding;
}

interface ExportMemoryMetrics {
  inFlightByteBudget: number;
  minimumWorkingSetBytes: number;
  peakInFlightBytes: number;
  budgetWaits: number;
  idleBytesReleased: number;
  scope: string;
}

interface ExportOutputMetrics {
  mode: string;
  bytes: number;
  estimatedBytes: number;
  peakQueuedBytes: number | null;
  maxQueuedBytes: number | null;
  storage: { opfs: boolean; savePicker: boolean; estimate: boolean };
  storageEstimate: ExportStorageEstimate | null;
}

interface BrowserExportMetrics extends ExportMetrics {
  audioDecodeMs: number;
  audioMixMs: number;
  audioEncodeMs: number;
  packedBytesPerFrame: number;
  sourcePlanarCopyFrames: number;
  sourcePlanarCopyBytes: number;
  sourceUnreadableFrames: number;
  sourceReadbackRetries: number;
  sourceRedecodedFrames: number;
  audioBlocksInterleaved: number;
  output: ExportOutputMetrics | null;
  memory: ExportMemoryMetrics | null;
}

interface RendererPoolStats {
  readonly activeBytes?: number;
  readonly active_bytes?: number;
  readonly highWaterBytes?: number;
  readonly high_water_bytes?: number;
  readonly created?: number;
  readonly reused?: number;
  readonly discarded?: number;
  readonly evicted?: number;
  readonly [key: string]: number | undefined;
}

interface RendererDiagnosticsSnapshot {
  readonly gpu?: unknown;
  readonly adapter?: { readonly backend?: string } | null;
  readonly work?: Readonly<Record<string, number | undefined>>;
  readonly sourceFrames?: {
    readonly uploads?: number;
    readonly physicalReuses?: number;
  };
  readonly textures?: RendererPoolStats;
  readonly uploadTextures?: RendererPoolStats;
  readonly readbackBuffers?: RendererPoolStats;
  readonly uniformBuffers?: RendererPoolStats;
  readonly bindGroups?: RendererPoolStats;
  readonly [key: string]: unknown;
}

interface PerformanceMemoryInfo {
  readonly usedJSHeapSize: number;
  readonly totalJSHeapSize: number;
  readonly jsHeapSizeLimit: number;
}

/** The engine's quality level names, lowest first. */
export function qualityLevelNames(): readonly string[] {
  return qualityLevels(engineBinding);
}

/**
 * The video rate an export at `quality` encodes at, resolved by the engine as on the native host.
 */
export function resolvedVideoRate({
  codec,
  width,
  height,
  frameRate,
  quality,
}: {
  readonly codec: EngineVideoCodec;
  readonly width: number;
  readonly height: number;
  readonly frameRate: RationalFrameRate;
  readonly quality: VideoQualityRequest;
}): VideoRateControl {
  return resolveVideoRateControl(engineBinding, {
    codec,
    width,
    height,
    frameRate,
    quality,
  });
}

/** Maps the browser codec names onto the engine's. */
export { engineVideoCodec };

export { chooseAudioCodec };

/**
 * Which video codecs this browser encodes for an export at `width`x`height`, `frameRate` and
 * `videoQuality` (default `high`), probed with the configurations the export would open (for H.264:
 * High, Main or Constrained Baseline). A codec answered `false` is refused when such an export
 * starts. An odd size is probed at the nearest even one, since the engine refuses odd 4:2:0
 * exports itself: the answer is the codec's, whatever the size's parity.
 */
export async function probeEncoders(
  projectWidth: number,
  projectHeight: number,
  {
    frameRate = { num: 30, den: 1 },
    videoQuality = "high",
  }: {
    readonly frameRate?: RationalFrameRate;
    readonly videoQuality?: VideoQualityRequest;
  } = {},
): Promise<Record<BrowserVideoCodec, boolean>> {
  const { width, height } = evenExportSize(projectWidth, projectHeight);
  const results = {} as Record<BrowserVideoCodec, boolean>;
  for (const codec of VIDEO_CODECS)
    results[codec.value] =
      (await canEncodeVideoTrack(codec.value, {
        width,
        height,
        frameRate,
        rate: resolvedVideoRate({
          codec: engineVideoCodec(codec.value),
          width,
          height,
          frameRate,
          quality: videoQuality,
        }),
      })) !== null;
  return results;
}

/**
 * Renders `range` (seconds) of the loaded project on the engine's export schedule and writes it
 * with its mixed audio to the output `openOutput` opens (given the container and a size estimate).
 * Resolves to the sink's output, the opened output (not yet finished) and the export report. Any
 * failure discards the output and is rethrown as an `ExportFailureError` with its phase; a
 * cancellation rethrows the abort reason. `createSink(options)` makes the muxer (a `MediabunnySink`
 * unless a test supplies another). Each stem of `options.stems` is written from the same mix to the
 * output `openStemOutput` opens, by the sink `createStemSink` makes, and resolves as `stems`.
 * `videoEncoder: "software"` asks for a software video encoder where available, and
 * `onSoftwareEncoder(available)` reports before rendering whether there is one.
 */
export async function exportTimeline({
  supplyFrame,
  renderFrame,
  sourceTransfer,
  engine,
  project,
  doc,
  library,
  audioSupplier,
  range,
  options,
  openOutput,
  openStemOutput,
  onProgress,
  signal,
  createSink = (sinkOptions) => new MediabunnySink(sinkOptions),
  createStemSink,
  videoEncoder = "default",
  onSoftwareEncoder,
  loudnessBinding = engineBinding,
}: ExportTimelineParams) {
  const started = performance.now();
  const diagnosticsBefore = rendererDiagnostics(engine);
  const transferBefore = sourceTransfer?.();
  const metrics = browserExportMetrics(
    options.memory?.inFlightBytes ?? DEFAULT_IN_FLIGHT_BYTES,
  );
  const settings = doc.settings;
  const rate = exportFrameRate(options.frameRate, settings);
  const fps = rate.num / rate.den;
  const start = range.start;
  const end = Math.max(start + 1 / fps, range.end);
  const longestSeconds = longestExportSeconds(start, end, fps);
  let frameCount = Math.max(1, Math.round((end - start) * fps));
  const audio = project ? audibleSources(project, library) : [];
  const hostAudio = exportHostAudio(options, settings.sampleRate);
  const loudnessTarget =
    hostAudio === undefined
      ? exportLoudnessTarget(options, audio.length)
      : undefined;
  const wantsAudio =
    options.includeAudio !== false &&
    (hostAudio !== undefined || audio.length > 0) &&
    engine != null;
  // Container defaults fill what the options omit; the audio codec depends on what this browser
  // encodes.
  const format = exportFormat(options);
  const container = format.container;
  const audioQuality: AudioQualityRequest = options.audioQuality ?? "high";
  const audioEncoding = wantsAudio
    ? await chooseAudioCodec(settings.sampleRate, audioQuality, {
        container,
        codec: options.audioCodec,
      })
    : undefined;
  const audioCodec = audioEncoding?.codec;

  const videoCodec = format.videoCodec;
  const videoQuality: VideoQualityRequest = options.videoQuality ?? "high";
  // Resolved by the engine, so `high` costs the same as on the native path.
  const videoRateControl = resolvedVideoRate({
    codec: engineVideoCodec(videoCodec),
    width: settings.width,
    height: settings.height,
    frameRate: rate,
    quality: videoQuality,
  });
  const videoEncoding = await requireVideoEncoder(
    videoCodec,
    { width: settings.width, height: settings.height, frameRate: rate },
    videoRateControl,
  );
  const softwareEncoder = await canEncodeInSoftware(videoCodec, {
    width: settings.width,
    height: settings.height,
    rate: videoRateControl,
    ...(videoEncoding.codecString === undefined
      ? {}
      : { codecString: videoEncoding.codecString }),
  });
  onSoftwareEncoder?.(softwareEncoder);
  const audioBitrate =
    audioCodec === undefined
      ? undefined
      : resolveAudioBitrate(engineBinding, audioCodec, audioQuality);
  // Pipelined steps carry their own phase (`inPhase`); this is the main loop's.
  const position: { phase: ExportPhase; frameIndex: number | undefined } = {
    phase: "prepare",
    frameIndex: undefined,
  };
  const enter = (phase: ExportPhase, frameIndex: number | undefined): void => {
    position.phase = phase;
    position.frameIndex = frameIndex;
  };
  // Refused before rendering when the destination cannot hold the estimated file.
  const output = await openOutput({
    container,
    durationSeconds: end - start,
    videoBitrate: videoRateControl.bitrate,
    audioBitrate: audioBitrate ?? 0,
  });
  const sink = createSink({
    container,
    durationSeconds: longestSeconds,
    videoCodec,
    audioCodec,
    videoRateControl,
    ...(videoEncoding.codecString === undefined
      ? {}
      : { videoCodecString: videoEncoding.codecString }),
    audioBitrate,
    audioSampleRate: audioEncoding?.sampleRate,
    audioResampler: engineBinding,
    // Snapping to the exact rate keeps the written track CFR.
    frameRate: rate,
    destination: output.destination,
    ...(videoEncoder === "software" && softwareEncoder
      ? { videoHardwareAcceleration: "prefer-software" as const }
      : {}),
  });

  // Audio is written a window ahead of video so the file comes out interleaved.
  let writeAudioThrough: (seconds: number) => Promise<void> = async () => {};
  let stems: OpenedStem[] = [];
  let loudness: ExportLoudness | undefined;
  let hostReader: ExportHostAudioReader | null = null;
  const closeHostReader = (): void => {
    const reader = hostReader;
    hostReader = null;
    reader?.close();
  };

  // Staged readbacks and queued encoder frames share one byte budget that must fit one of each.
  const budget = options.memory?.inFlightBytes ?? DEFAULT_IN_FLIGHT_BYTES;
  let frameCost = estimatedStagingBytes(settings.width, settings.height);
  const minimumWorkingSet = minimumExportWorkingSet(
    settings.width,
    settings.height,
  );
  metrics.memory = {
    inFlightByteBudget: budget,
    minimumWorkingSetBytes: minimumWorkingSet,
    peakInFlightBytes: 0,
    budgetWaits: 0,
    idleBytesReleased: 0,
    scope:
      "rendered frames this export holds; the browser's decoder, encoder, and driver memory are outside the budget",
  };
  if (minimumWorkingSet > budget) {
    await output.abort(new Error("refused")).catch(() => {});
    throw new ExportFailureError({
      code: "RESOURCE_LIMIT",
      message: `One ${settings.width}x${settings.height} frame needs ${minimumWorkingSet} bytes in flight (its GPU readback and the copy the encoder takes), over the ${budget}-byte budget`,
      origin: "browser",
      operation: "export",
      backend: rendererBackend(engine),
      phase: "prepare",
      resource: "unknown",
      requestedBytes: minimumWorkingSet,
    });
  }

  try {
    const videoShare = FRAMES_SHARE;
    if (!wantsAudio && (options.stems?.length ?? 0) > 0)
      throw new ExportFailureError({
        code: "INVALID_INPUT",
        message:
          "Stems are written from the export's audio, and this export has none.",
        origin: "browser",
        operation: "export",
        backend: "unknown",
        phase: "prepare",
        resource: "unknown",
      });
    stems = await openStems({
      engine,
      stems: options.stems,
      sampleRate: settings.sampleRate,
      audioQuality,
      durationSeconds: longestSeconds,
      openStemOutput,
      ...(createStemSink === undefined ? {} : { createSink: createStemSink }),
    });
    engine.beginExport(
      BigInt(secondsToTicks(start)),
      BigInt(secondsToTicks(end)),
      rate.num,
      rate.den,
      engineVideoCodec(videoCodec),
    );
    // The engine's schedule, not the request, decides the frames and the audio start.
    frameCount = (
      JSON.parse(engine.exportProgress()) as { readonly total: number }
    ).total;
    if (wantsAudio && hostAudio !== undefined)
      hostReader = openHostAudio(
        hostAudio,
        exportAudioWindow(engine).startSample,
      );
    if (wantsAudio)
      writeAudioThrough = exportAudioWriter({
        engine,
        audioSupplier,
        sink,
        hostReader,
        stems: stems.map((stem) => stem.sink),
        sampleRate: settings.sampleRate,
        signal,
        metrics,
        enter,
        onBlock: undefined,
      });
    if (wantsAudio && loudnessTarget !== undefined)
      loudness = await startExportLoudness({
        binding: loudnessBinding,
        engine,
        audioSupplier,
        target: loudnessTarget,
        signal,
        metrics,
        enter,
        onProgress,
      });
    const pendingReadbacks: {
      readback: Promise<ExportReadbackStep>;
      retainedBytes: number;
    }[] = [];
    const pendingWrites: { write: Promise<void>; bytes: number }[] = [];
    let writeTail = Promise.resolve();
    // A cancel ends a wait at once, whatever the awaited work does.
    const cancellable = <T>(work: Promise<T>): Promise<T> =>
      raceAbort(work, signal, undefined, abortReason);
    let pendingReadbackBytes = 0;
    let pendingEncodeBytes = 0;
    let produced = 0;
    let finished = false;
    try {
      let waitingAt: string | number | bigint | null = null;
      let waits = 0;
      let exportComplete = false;
      // The first scheduled frame starts at or before the range start, so it is the time origin;
      // the raw range start would give the first sample a negative timestamp.
      let originTicks: number | null = null;
      // Idle renderer memory is released once per pressure episode, which ends when all drains.
      let pressured = false;
      const inFlight = (): number => pendingReadbackBytes + pendingEncodeBytes;
      while (!exportComplete || pendingReadbacks.length > 0) {
        while (
          !exportComplete &&
          pendingReadbacks.length < MAX_IN_FLIGHT_READBACKS
        ) {
          if (inFlight() + frameCost > budget) {
            metrics.memory.budgetWaits += 1;
            if (!pressured && typeof engine.releaseIdleMemory === "function")
              metrics.memory.idleBytesReleased += engine.releaseIdleMemory();
            pressured = true;
            break;
          }
          if (inFlight() === 0) pressured = false;
          throwIfAborted(signal);
          enter("render", produced + pendingReadbacks.length);
          const submitStarted = performance.now();
          const ticket = renderFrame();
          metrics.frameSubmitMs += performance.now() - submitStarted;
          if (ticket.kind === "complete") {
            exportComplete = true;
            break;
          }
          if (ticket.kind === "waiting") {
            // The cursor has not advanced, so uploading and retrying is exact.
            waits = ticket.timeTicks === waitingAt ? waits + 1 : 0;
            waitingAt = ticket.timeTicks;
            if (waits >= 4) {
              // As in the SDK's export runner: a source not uploaded will not upload on retry.
              throw new ExportFailureError({
                code: "RESOURCE_LIMIT",
                message: `export stalled at ${(Number(ticket.timeTicks) / 120_000).toFixed(3)}s waiting for ${ticket.missingSources.join(", ")} after ${waits} refills: the supply does not upload them`,
                origin: "browser",
                operation: "export",
                backend: rendererBackend(engine),
                phase: "upload",
                stage: "sources-not-held",
                frameIndex: produced + pendingReadbacks.length,
                timeTicks: String(ticket.timeTicks),
                resource: "unknown",
                diagnostics: {
                  missingSources: [...ticket.missingSources],
                  refills: waits,
                },
              });
            }
            const supplyStarted = performance.now();
            enter("decode", produced + pendingReadbacks.length);
            await cancellable(
              supplyFrame(
                Number(ticket.timeTicks) / 120_000,
                ticket.missingSources,
              ),
            );
            metrics.sourceSupplyMs += performance.now() - supplyStarted;
            continue;
          }
          waitingAt = null;
          metrics.stagingBytesPerFrame = ticket.retainedBytes;
          frameCost = ticket.retainedBytes;
          pendingReadbackBytes += ticket.retainedBytes;
          metrics.memory.peakInFlightBytes = Math.max(
            metrics.memory.peakInFlightBytes,
            inFlight(),
          );
          metrics.peakReadbackBytes = Math.max(
            metrics.peakReadbackBytes,
            pendingReadbackBytes,
          );
          const mappingStarted = performance.now();
          const readback = ticket.readback.finally(() => {
            metrics.readbackMapLatencyMs += performance.now() - mappingStarted;
          });
          void readback.catch(() => {});
          pendingReadbacks.push({
            readback,
            retainedBytes: ticket.retainedBytes,
          });
          metrics.peakInFlightReadbacks = Math.max(
            metrics.peakInFlightReadbacks,
            pendingReadbacks.length,
          );
          if (pendingWrites.length > 0) metrics.pipelineOverlapFrames += 1;
        }

        if (pendingReadbacks.length === 0) {
          if (exportComplete) continue;
          // Only encoder frames hold the budget, so wait for the oldest to be encoded.
          const oldest = pendingWrites.shift();
          if (oldest === undefined)
            throw new ExportFailureError({
              code: "RESOURCE_LIMIT",
              message: `One frame (${frameCost} bytes) does not fit the ${budget}-byte in-flight budget`,
              origin: "browser",
              operation: "export",
              backend: rendererBackend(engine),
              phase: "render",
              frameIndex: produced,
              resource: "unknown",
              requestedBytes: frameCost,
            });
          await cancellable(oldest.write);
          pendingEncodeBytes -= oldest.bytes;
          continue;
        }
        metrics.samplePending(pendingReadbacks.length + pendingWrites.length);
        const pendingReadback = pendingReadbacks.shift();
        if (!pendingReadback) continue;
        const readbackWaitStarted = performance.now();
        enter("readback", produced);
        const step = await cancellable(pendingReadback.readback);
        metrics.readbackWaitMs += performance.now() - readbackWaitStarted;
        pendingReadbackBytes -= pendingReadback.retainedBytes;
        metrics.outputReadbackBytes += pendingReadback.retainedBytes;
        const ticks = Number(step.timeTicks);
        if (originTicks === null) originTicks = ticks;
        const packedBytes = step.pixels.byteLength;
        enter("encode", produced);
        const frame = await i420VideoFrame(
          step,
          Math.round(((ticks - originTicks) / 120_000) * 1_000_000),
          Math.round((1_000_000 * rate.den) / rate.num),
        );
        const videoOutput: ExportedFrame = {
          index: BigInt(step.index),
          timeTicks: BigInt(ticks - originTicks),
          frame,
        };
        metrics.packedBytesPerFrame = packedBytes;
        metrics.outputRepackBytes += videoFrameRepackedBytes(frame);
        const encodeQueued = performance.now();
        if (pendingWrites.length > 0) metrics.encodeBackpressureCount += 1;
        const write = writeTail.then(
          async () => {
            metrics.encodeQueueWaitMs += performance.now() - encodeQueued;
            const writeStarted = performance.now();
            try {
              await inPhase("encode", Number(videoOutput.index), () =>
                sink.writeVideo(videoOutput),
              );
            } finally {
              metrics.videoWriteWaitMs += performance.now() - writeStarted;
            }
          },
          (error: unknown) => {
            frame.close();
            throw error;
          },
        );
        writeTail = write;
        pendingEncodeBytes += packedBytes;
        metrics.memory.peakInFlightBytes = Math.max(
          metrics.memory.peakInFlightBytes,
          inFlight(),
        );
        metrics.peakEncodeQueueBytes = Math.max(
          metrics.peakEncodeQueueBytes,
          pendingEncodeBytes,
        );
        pendingWrites.push({ write, bytes: packedBytes });
        metrics.maxEncodeQueueEvents = Math.max(
          metrics.maxEncodeQueueEvents,
          pendingWrites.length,
        );
        void write.catch(() => {});
        while (
          pendingWrites.length >= MAX_PENDING_VIDEO_WRITES ||
          (pendingWrites.length > 1 && inFlight() > budget)
        ) {
          const pendingWrite = pendingWrites.shift();
          if (!pendingWrite) break;
          await cancellable(pendingWrite.write);
          pendingEncodeBytes -= pendingWrite.bytes;
        }
        produced += 1;
        await writeAudioThrough(produced / fps + AUDIO_LEAD_SECONDS);
        onProgress?.({
          phase: "video",
          ratio: (produced / frameCount) * videoShare,
          frame: produced,
          frameCount,
        });
      }
      await cancellable(writeTail);
      pendingWrites.length = 0;
      finished = true;
    } finally {
      // A cancel waits for nothing that may never settle (a readback on a stopped GPU, a write the
      // encoder holds).
      if (!signal?.aborted) {
        await Promise.allSettled(
          pendingReadbacks.map(({ readback }) => readback),
        );
        await Promise.allSettled(pendingWrites.map(({ write }) => write));
      }
      if (finished) engine.endExport();
      else endFailedExport(engine);
    }

    await writeAudioThrough(Infinity);
    closeHostReader();
    const loudnessResult =
      loudness === undefined ? null : finishExportLoudness(engine, loudness);

    enter("mux", undefined);
    onProgress?.({ phase: "finalizing", ratio: FRAMES_SHARE });
    const finishStarted = performance.now();
    await sink.finish();
    const stemArtifacts = (await finishStems(stems)) as StemArtifact[];
    metrics.finishMs = performance.now() - finishStarted;
    const written = sink.output;
    if (written === null || sink.bytesWritten === 0)
      throw new Error("the encoder returned an empty result");
    const destinationStats = output.stats();
    metrics.output = {
      mode: output.mode,
      bytes: sink.bytesWritten,
      estimatedBytes: output.estimatedBytes,
      peakQueuedBytes: destinationStats?.peakQueuedBytes ?? null,
      maxQueuedBytes: destinationStats?.maxQueuedBytes ?? null,
      storage: storageSupport(),
      // Informational; the check is in `openExportOutput`.
      storageEstimate: output.storageEstimate ?? null,
    };
    const renderMs = performance.now() - started;
    const transferAfter = sourceTransfer?.();
    if (transferBefore && transferAfter) {
      metrics.sourcePlanarCopyFrames =
        transferAfter.planarCopyFrames - transferBefore.planarCopyFrames;
      metrics.sourcePlanarCopyBytes =
        transferAfter.planarCopyBytes - transferBefore.planarCopyBytes;
      metrics.sourceUnreadableFrames =
        transferAfter.unreadableFrames - transferBefore.unreadableFrames;
      metrics.sourceReadbackRetries =
        transferAfter.readbackRetries - transferBefore.readbackRetries;
      metrics.sourceRedecodedFrames =
        transferAfter.redecodedFrames - transferBefore.redecodedFrames;
    }
    const result = {
      renderMs,
      frames: produced,
      audio: wantsAudio,
      loudness: loudnessResult,
      stems: stemArtifacts.map(({ node, tap, container, audioCodec }) => ({
        node,
        tap,
        container,
        audioCodec,
      })),
      container,
      videoCodec,
      // Named like the native host's result for comparison.
      videoRateControl: {
        bitrate: videoRateControl.bitrate,
        mode: videoRateControl.bitrateMode,
        quantizer: videoRateControl.quantizer ?? null,
        level: typeof videoQuality === "string" ? videoQuality : null,
        source: "request",
      },
      // `quantizer` when the encoder accepted constant-quantizer encoding, else the bitrate path.
      appliedVideoRateControl: sink.appliedVideoRateControl ?? null,
      videoLatencyMode: sink.videoLatencyMode ?? null,
      // How latency mode and AAC priming were measured, and which video encoder was requested. A
      // timed-out probe is reported, not kept.
      videoLatencyProbe: sink.videoLatencyProbe ?? null,
      aacPrimingProbe: sink.aacPrimingProbe ?? null,
      videoEncoderAcceleration: sink.videoEncoderAcceleration ?? null,
      // The codec string the encoder opened (H.264 profile and level), and H.264 profiles this
      // browser refused first (a lower profile of the same codec, not a codec switch).
      videoCodecString:
        sink.videoCodecString ?? videoEncoding.codecString ?? null,
      videoCodecProfile: videoEncoding.profile ?? null,
      videoEncoderFallbacks: videoEncoding.fallbacks,
      audioCodec,
      audioRateControl:
        audioBitrate === undefined
          ? null
          : {
              bitrate: audioBitrate,
              level: typeof audioQuality === "string" ? audioQuality : null,
            },
      fps: produced / Math.max(renderMs / 1_000, Number.EPSILON),
      // A retry renders from the first frame; nothing of a failed attempt is kept.
      resume: {
        status: "unavailable",
        reason:
          "browser exports keep no frames between attempts; a retry renders from the first frame",
      },
      performance: finishBrowserExportMetrics(
        metrics,
        sink.videoEncodeLatencyMs,
        diagnosticsBefore,
        rendererDiagnostics(engine),
      ),
    };
    // One JSON string so DevTools users can copy it without expanding a live object.
    console.log(JSON.stringify(result));
    throwIfAborted(signal);
    return { written, output, stems: stemArtifacts, result };
  } catch (error) {
    try {
      closeHostReader();
    } catch {
      // The export's own failure is the one reported.
    }
    await abortStems(stems, error);
    // Discard first so a muxer that closes its stream on cancel cannot commit a partial file.
    const discarded = output.abort(error).then(
      () => null,
      (abortError: unknown) => abortError,
    );
    if (signal?.aborted) {
      await discarded;
      await sink.abort(
        error instanceof Error ? error : new Error(String(error)),
      );
      throw error;
    }
    const tagged = phaseOfError(error);
    let failure = classifyBrowserFailure(error, {
      phase: tagged?.phase ?? position.phase,
      frameIndex: tagged ? tagged.frameIndex : position.frameIndex,
      backend: rendererBackend(engine),
      diagnostics: {
        request: {
          width: settings.width,
          height: settings.height,
          frameRate: rate,
          startSeconds: start,
          endSeconds: end,
          frames: frameCount,
          videoCodec,
          audioCodec: audioCodec ?? null,
          audioSampleRate: audioEncoding?.sampleRate ?? null,
          sources: (project?.sources ?? []).map((source) => source.id),
        },
        output: {
          mode: output.mode,
          estimatedBytes: output.estimatedBytes,
          storageEstimate: output.storageEstimate ?? null,
        },
        memory: {
          scope:
            "bytes this export holds in flight; browser, decoder, and encoder memory not included",
          peakReadbackBytes: metrics.peakReadbackBytes,
          peakEncodeQueueBytes: metrics.peakEncodeQueueBytes,
          stagingBytesPerFrame: metrics.stagingBytesPerFrame,
          peakInFlightReadbacks: metrics.peakInFlightReadbacks,
          jsHeap: jsHeap(),
        },
        ...deviceDiagnostics(engine),
        environment: browserEnvironment(),
      },
    });
    const discardError = await discarded;
    if (discardError !== null)
      failure = withSecondaryFailure(failure, {
        code: "UNKNOWN",
        phase: "cleanup",
        message: errorMessageOf(discardError),
      });
    try {
      await sink.abort(
        error instanceof Error ? error : new Error(String(error)),
      );
    } catch (abortError) {
      failure = withSecondaryFailure(failure, {
        code: "UNKNOWN",
        phase: "cleanup",
        message: errorMessageOf(abortError),
      });
    }
    throw new ExportFailureError(failure, { cause: error });
  }
}

const AUDIO_LEAD_SECONDS = 0.25;

/** Share of the job progress the frames account for; finalizing is the rest. */
const FRAMES_SHARE = 0.97;
const errorPhases = new WeakMap<
  object,
  { readonly phase: ExportPhase; readonly frameIndex: number | undefined }
>();

/** Runs `step`, tagging a thrown error with its phase and frame unless already tagged. */
async function inPhase<T>(
  phase: ExportPhase,
  frameIndex: number | undefined,
  step: () => Promise<T>,
): Promise<T> {
  try {
    return await step();
  } catch (error) {
    if (typeof error === "object" && error !== null && !errorPhases.has(error))
      errorPhases.set(error, { phase, frameIndex });
    throw error;
  }
}

function phaseOfError(
  error: unknown,
):
  | { readonly phase: ExportPhase; readonly frameIndex: number | undefined }
  | undefined {
  return typeof error === "object" && error !== null
    ? errorPhases.get(error)
    : undefined;
}

function errorMessageOf(error: unknown): string {
  if (
    typeof error === "object" &&
    error !== null &&
    "message" in error &&
    (error as { message?: unknown }).message !== undefined
  )
    return String((error as { message?: unknown }).message);
  return String(error);
}

/** The device's error log and the renderer's pooled GPU bytes; not its pass timings. */
function deviceDiagnostics(
  engine: { diagnostics?(): string } | null | undefined,
) {
  const diagnostics = rendererDiagnostics(engine);
  if (!diagnostics) return {};
  const pool = (stats: RendererPoolStats | undefined) =>
    stats && {
      activeBytes: stats.activeBytes ?? stats.active_bytes ?? null,
      highWaterBytes: stats.highWaterBytes ?? stats.high_water_bytes ?? null,
    };
  return {
    gpu: diagnostics.gpu ?? null,
    adapter: diagnostics.adapter ?? null,
    gpuMemory: {
      scope:
        "renderer-pooled allocations; browser and driver memory not included",
      textures: pool(diagnostics.textures),
      uploadTextures: pool(diagnostics.uploadTextures),
      readbackBuffers: pool(diagnostics.readbackBuffers),
    },
  };
}

function rendererBackend(
  engine: { diagnostics?(): string } | null | undefined,
): "browser-webgpu" | "browser-webgl" | "unknown" {
  const backend = rendererDiagnostics(engine)?.adapter?.backend;
  if (backend === "BrowserWebGpu") return "browser-webgpu";
  if (typeof backend === "string") return "browser-webgl";
  return "unknown";
}

/** Chrome's JS heap figures where reported; they exclude ArrayBuffers, wasm and GPU memory. */
function jsHeap() {
  const memory = (
    globalThis.performance as Performance & { memory?: PerformanceMemoryInfo }
  )?.memory;
  return memory
    ? {
        usedBytes: memory.usedJSHeapSize,
        totalBytes: memory.totalJSHeapSize,
        limitBytes: memory.jsHeapSizeLimit,
      }
    : null;
}

function browserEnvironment() {
  const navigator = globalThis.navigator as
    | (Navigator & { readonly deviceMemory?: number; readonly gpu?: unknown })
    | undefined;
  return {
    userAgent: navigator?.userAgent ?? null,
    deviceMemoryGiB: navigator?.deviceMemory ?? null,
    hardwareConcurrency: navigator?.hardwareConcurrency ?? null,
    webgpu: typeof navigator?.gpu === "object" && navigator.gpu !== null,
  };
}

/**
 * The shared browser export metrics (`ExportMetrics` in `alpha2/export-metrics`) plus the editor's
 * own: audio, source transfer, memory and output.
 */
function browserExportMetrics(
  inFlightByteBudget: number,
): BrowserExportMetrics {
  return Object.assign(
    new ExportMetrics({
      maxInFlightReadbacks: MAX_IN_FLIGHT_READBACKS,
      maxPendingVideoWrites: MAX_PENDING_VIDEO_WRITES,
      inFlightByteBudget,
    }),
    {
      audioDecodeMs: 0,
      audioMixMs: 0,
      audioEncodeMs: 0,
      packedBytesPerFrame: 0,
      sourcePlanarCopyFrames: 0,
      sourcePlanarCopyBytes: 0,
      sourceUnreadableFrames: 0,
      sourceReadbackRetries: 0,
      sourceRedecodedFrames: 0,
      audioBlocksInterleaved: 0,
      output: null as ExportOutputMetrics | null,
      memory: null as ExportMemoryMetrics | null,
    },
  );
}

function finishBrowserExportMetrics(
  metrics: BrowserExportMetrics,
  encodeLatency: EncodeLatency | undefined,
  before: RendererDiagnosticsSnapshot | null,
  after: RendererDiagnosticsSnapshot | null,
): Record<string, unknown> {
  const result: Record<string, unknown> = {
    ...metrics.finish(encodeLatency),
    audioDecodeMs: metrics.audioDecodeMs,
    audioMixMs: metrics.audioMixMs,
    audioEncodeMs: metrics.audioEncodeMs,
    packedBytesPerFrame: metrics.packedBytesPerFrame,
    sourcePlanarCopyFrames: metrics.sourcePlanarCopyFrames,
    sourcePlanarCopyBytes: metrics.sourcePlanarCopyBytes,
    // Source frames the browser could not read back, repeated reads, and software re-decodes.
    sourceUnreadableFrames: metrics.sourceUnreadableFrames,
    sourceReadbackRetries: metrics.sourceReadbackRetries,
    sourceRedecodedFrames: metrics.sourceRedecodedFrames,
    audioBlocksInterleaved: metrics.audioBlocksInterleaved,
    memory: metrics.memory,
    output: metrics.output,
  };
  if (before == null || after == null) return result;
  const counters: readonly (readonly [string, string])[] = [
    ["graphNodes", "graphNodes"],
    ["graphPasses", "graphRenderPasses"],
    ["renderPasses", "renderPasses"],
    ["sourceSubmissions", "sourceSubmissions"],
    ["graphSubmissions", "graphSubmissions"],
    ["readbackSubmissions", "readbackSubmissions"],
    ["frameSubmissions", "frameSubmissions"],
    ["gpuCopyOperations", "gpuCopyOperations"],
    ["gpuCopyBytes", "gpuCopyBytes"],
  ];
  for (const [output, input] of counters) {
    result[output] = Math.max(
      0,
      (after.work?.[input] ?? 0) - (before.work?.[input] ?? 0),
    );
  }
  appendPoolMetrics(result, "textures", "textures", "texture", before, after);
  appendPoolMetrics(
    result,
    "uploadTextures",
    "uploadTextures",
    "uploadTexture",
    before,
    after,
  );
  appendPoolMetrics(
    result,
    "readbackBuffers",
    "readbackBuffers",
    "readbackBuffer",
    before,
    after,
  );
  appendPoolMetrics(
    result,
    "uniformBuffers",
    "uniformBuffers",
    "uniformBuffer",
    before,
    after,
  );
  appendPoolMetrics(result, "bindGroups", "bindGroups", null, before, after);
  result.sourceUploads = Math.max(
    0,
    (after.sourceFrames?.uploads ?? 0) - (before.sourceFrames?.uploads ?? 0),
  );
  result.physicalSourceReuses = Math.max(
    0,
    (after.sourceFrames?.physicalReuses ?? 0) -
      (before.sourceFrames?.physicalReuses ?? 0),
  );
  return result;
}

type PoolKey =
  | "textures"
  | "uploadTextures"
  | "readbackBuffers"
  | "uniformBuffers"
  | "bindGroups";

function appendPoolMetrics(
  result: Record<string, unknown>,
  input: PoolKey,
  counterPrefix: string,
  highWaterPrefix: string | null,
  before: RendererDiagnosticsSnapshot,
  after: RendererDiagnosticsSnapshot,
): void {
  const afterPool = after[input];
  const beforePool = before[input];
  for (const counter of ["Created", "Reused", "Discarded", "Evicted"]) {
    const key = counter.toLowerCase();
    const afterValue = afterPool?.[key];
    if (afterValue === undefined) continue;
    result[`${counterPrefix}${counter}`] = Math.max(
      0,
      afterValue - (beforePool?.[key] ?? 0),
    );
  }
  if (highWaterPrefix !== null)
    result[`${highWaterPrefix}HighWaterBytes`] = afterPool?.highWaterBytes ?? 0;
}

function rendererDiagnostics(
  engine: { diagnostics?(): string } | null | undefined,
): RendererDiagnosticsSnapshot | null {
  if (typeof engine?.diagnostics !== "function") return null;
  try {
    return JSON.parse(engine.diagnostics()) as RendererDiagnosticsSnapshot;
  } catch {
    return null;
  }
}

async function i420VideoFrame(
  step: ExportReadbackStep,
  timestamp: number,
  duration: number,
): Promise<VideoFrame> {
  if (step.format !== "I420" || step.width % 2 || step.height % 2) {
    throw new Error("wasm export returned an invalid I420 frame");
  }
  // Rows stay padded as the GPU wrote them; where the browser ignores `layout` (Safari),
  // `videoFrameFromI420` packs them tight first.
  const widths = [step.width, step.width / 2, step.width / 2];
  const rows = [step.height, step.height / 2, step.height / 2];
  if (
    step.layout?.length !== 3 ||
    step.layout.some(
      ({ offset, stride }, plane) =>
        stride < widths[plane] ||
        offset + stride * (rows[plane] - 1) + widths[plane] >
          step.pixels.byteLength,
    )
  ) {
    throw new Error("wasm export returned an invalid I420 plane layout");
  }
  if (typeof step.colorSpace?.matrix !== "string") {
    throw new Error("wasm export returned no color space for its I420 frame");
  }
  return videoFrameFromI420(step.pixels, {
    format: "I420",
    codedWidth: step.width,
    codedHeight: step.height,
    timestamp,
    duration,
    layout: [...step.layout],
    // Without it the browser tags a buffer-backed I420 frame with its own default.
    colorSpace: step.colorSpace,
  });
}

/**
 * The export's container and video codec, defaulting to `mp4` and its `avc`. A container that does
 * not offer a requested codec (`webm` with `avc`, `mov` with `opus`) is refused before rendering,
 * as
 * `INVALID_INPUT`.
 */
export function exportFormat(options: BrowserExportOptions): ExportFormat {
  try {
    return resolveExportFormat({
      container: options.container ?? "mp4",
      ...(options.videoCodec === undefined
        ? {}
        : { videoCodec: options.videoCodec }),
      ...(options.audioCodec === undefined
        ? {}
        : { audioCodec: options.audioCodec }),
    });
  } catch (error) {
    if (!(error instanceof ExportFormatError)) throw error;
    throw new ExportFailureError({
      code: "INVALID_INPUT",
      message: `${error.message}.`,
      origin: "browser",
      operation: "export",
      backend: "unknown",
      phase: "prepare",
      resource: "unknown",
    });
  }
}

/**
 * How this browser encodes the export's video (for H.264, the first of High, Main and Constrained
 * Baseline it supports). Refuses before rendering, as `INVALID_INPUT`, when it cannot encode the
 * codec at the export's size and rate, since a retry would meet the same browser.
 */
export async function requireVideoEncoder(
  codec: BrowserVideoCodec,
  {
    width,
    height,
    frameRate,
  }: {
    readonly width: number;
    readonly height: number;
    readonly frameRate: RationalFrameRate;
  },
  rate: VideoRateControl,
): Promise<VideoTrackEncoding> {
  const probed = { ...evenExportSize(width, height), frameRate, rate };
  const encoding = await canEncodeVideoTrack(codec, probed);
  if (encoding !== null) return encoding;
  const label =
    VIDEO_CODECS.find((c) => c.value === codec)?.label ?? String(codec);
  const profiles = videoEncoderProfiles(codec, probed);
  const tried =
    profiles.length === 0
      ? ""
      : ` in any profile (tried ${profiles.map((p) => `${p.profile} ${p.codecString}`).join(", ")})`;
  throw new ExportFailureError({
    code: "INVALID_INPUT",
    message: `This browser cannot encode ${label} video at ${width}x${height}${tried}. Choose another video codec, or use the native exporter.`,
    origin: "browser",
    operation: "export",
    backend: "unknown",
    phase: "prepare",
    resource: "unknown",
  });
}

function evenExportSize(
  width: number,
  height: number,
): { readonly width: number; readonly height: number } {
  const even = (side: number) =>
    side === 1 ? 2 : side % 2 === 0 ? side : side - 1;
  return { width: even(width), height: even(height) };
}

function exportFrameRate(
  override: RationalFrameRate | undefined,
  settings: ExportDocumentSettings,
): RationalFrameRate {
  return override
    ? { num: override.num, den: override.den }
    : { num: settings.fpsNum, den: settings.fpsDen };
}

function abortReason(signal: AbortSignal): Error {
  return (signal.reason ??
    new DOMException("Export cancelled", "AbortError")) as Error;
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) throw abortReason(signal);
}

function endFailedExport(engine: Pick<WasmCanvasRenderer, "endExport">): void {
  try {
    engine.endExport();
  } catch {
    return;
  }
}
