import { Listeners } from "../core/notify.js";
import { loopedSample } from "alpha2/audio-timeline";
import { frameAt, frameStart, TICKS_PER_SECOND } from "../core/time.js";
import {
  compileEditorDocument,
  EditorError,
  readsMediaFile,
} from "../core/document.js";
import type {
  AssetDescriptor,
  EditorDocument,
  Json,
} from "../core/document.js";
import type { Command } from "../core/commands.js";
import { captionsAsset } from "../core/captions.js";
import {
  CURRENT_SCHEMA_VERSION,
  MAX_CAPTION_FILE_BYTES,
  providerKind,
  providerReadsFile,
} from "alpha2/project";
import type {
  ColorMetadata,
  Composition,
  EffectResource,
  MediaFingerprint,
  MediaSource,
  Project,
  ProviderSource,
  SourceMadeBy,
} from "alpha2/project";
import { validSourceMadeBy } from "alpha2/project";
import { projectJson } from "alpha2/project-parts";
import type { PlaybackPolicy } from "alpha2";
import { containerPolicy } from "alpha2/containers";
import { applyEdit as applyEngineEdit } from "alpha2/apply-edit";
import type { ApplyEditBinding } from "alpha2/apply-edit";
import {
  engineTimelineAudio,
  runExtractor,
  schemaProblem,
} from "alpha2/extract";
import type { RunExtractorRequest, TimelineAudio } from "alpha2/extract";
import type {
  Extractor,
  ExtractProgress,
  ExtractResult,
  ExtractRun,
  Processor,
  ProcessProgress,
  ProcessRun,
} from "alpha2/extractor";
import type { ProcessBinding, ProcessResult } from "alpha2/process";
import { raceAbort } from "alpha2/abort";
import { loadPlugin } from "alpha2/plugins";
import type {
  LoadedPlugin,
  PluginCapabilities,
  PluginKind,
  PluginLoadProgress,
} from "alpha2/plugins";
import type { TextBreaksBinding } from "alpha2/text";
import type {
  BuiltinEffectCatalog,
  EffectDefinition,
  WasmCanvasRenderer,
} from "alpha2/effects";
import type {
  ExtensionDiagnostic,
  ExtensionReport,
  ExtensionWasmUrls,
} from "alpha2/extensions";
import {
  DecodeUnavailableError,
  PlanarDecodeUnavailableError,
} from "alpha2/hdr-frames";
import type { TrackDecodeFacts } from "alpha2/hdr-frames";
import type { RetryPolicyOptions } from "alpha2/export-retry";
import { drawnEffectResources, shownSources } from "../core/compositions.js";
import { fontsByName, sourcesById } from "./asset-lookup.js";
import { ResourceRegistry } from "./resources.js";
import type { Lease } from "./resources.js";
import {
  ExportJob,
  PluginRunJob,
  releaseArtifact,
  requireExportFrameRate,
} from "./jobs.js";
import {
  GpuRecoveryLadder,
  cpuAfterLoss,
  lossReportFromJson,
  onCanvasesEmptied,
  pageGpuLosses,
} from "alpha2/gpu-recovery";
import type { GpuLossReport, RecoveryStep } from "alpha2/gpu-recovery";
import type { RendererChoice } from "alpha2/renderer-choice";
import { attemptOptions } from "./runtime/budget.js";
import { readUserText } from "./runtime/text.js";
import { hasContent } from "./runtime/content.js";
import { createWorkerPreview } from "./worker.js";
import { registerCaptionFonts } from "./runtime/caption-fonts.js";
import { AssetLibrary, audioDecoding, streamPeaks } from "./runtime/assets.js";
import type {
  HdrWithoutPlanesPolicy,
  MediaFile,
  TextStyle,
} from "./runtime/assets.js";
import {
  SourcePixels,
  providerSettings,
  sameProviderSettings,
} from "./runtime/sources.js";
import type { SourceLayerInput } from "./runtime/sources.js";
import { fingerprintFile } from "./runtime/fingerprint.js";
import type { SoundShape } from "./runtime/sound-shape.js";
import { classifyDrawError, isGpuLoss } from "./runtime/draw-errors.js";
import { engineLoader } from "./runtime/media-end.js";
import {
  DEFAULT_RANGE_CACHE_BYTES,
  dropRangeBlocks,
  isRangeFile,
  rangeBlocksOf,
  setRangeCacheBytes,
  takeRangeBlocksOf,
  withoutSignal,
} from "./runtime/range-file.js";
import { openMediaReference } from "./runtime/media-reference.js";
import { hashInWorker } from "./hash-worker.js";
import { runInWorker } from "./extract-worker.js";
import { callExtensions } from "./extensions-worker.js";
import {
  MAX_RESOURCE_BYTES,
  keepProviderChoices,
  mayBeExtension,
  providerDocumentLimit,
  stageProviderFile,
  stageSequence,
  extensionWasmUrls,
} from "./runtime/extension-import.js";
import { ProxyStore, resolveProxyLongEdge } from "./runtime/proxies.js";
import { proxyTargetSize } from "./runtime/proxy-conversion.js";
import { resolveThumbnailWidth } from "./runtime/thumbnail.js";
import {
  blockingIssues,
  compareFingerprints,
  conformProject,
  sha256Blob,
} from "alpha2/assets";
import type {
  AssetBinding,
  AudioStreamFacts,
  ConformReport,
  MediaPurpose,
  Selection,
} from "alpha2/assets";
import type { BrowserTextTexture } from "alpha2/text";
import type { LayoutBounds } from "alpha2/layout";
import type { ExtractionRead } from "../core/session.js";
import type { ExportArtifact, ExportBackend } from "../ports/index.js";
import { EngineAudioMixer, AudioWindowSupplier } from "./runtime/audio.js";
import type { AudioMixEngine } from "./runtime/audio.js";
import type {
  ExportRenderTicket,
  SourceTransferCounters,
} from "./runtime/exporter.js";
import type {
  AudioLevels,
  BrowserBridge,
  BrowserBridgeOptions,
  BridgePlugin,
  BrowserExportOptions,
  BrowserMediaAdapter,
  EditorConformReport,
  MediaReference,
  NativeAsset,
  OfflineFont,
  PreviewRenderer,
  ProxyHold,
  ProxyRecord,
  ProxyStoreLike,
  RangeFile,
  ResourceFiles,
  RuntimeAsset,
  RuntimeAssets,
  RuntimeFont,
  StagedAsset,
  StoredProxy,
  TextBounds,
  TextFontsBinding,
  ThumbnailOption,
  WorkerPreview,
} from "./types.js";

interface PluginRunner<Run, Own, Progress, Result> {
  readonly kind: PluginKind;
  readonly operation: "extract" | "process";
  readonly refusal: string;
  onPage(
    request: Omit<RunExtractorRequest, "request" | "onProgress"> & {
      readonly binding: ProcessBinding;
      readonly request: Run;
      readonly onProgress?: (progress: Progress) => void;
    },
    target: Own | LoadedPlugin,
  ): Promise<Result>;
}

const EXTRACTION: PluginRunner<
  ExtractRun,
  Extractor,
  ExtractProgress,
  ExtractResult
> = {
  kind: "extractor",
  operation: "extract",
  refusal: "Pass a plugin or an extractor",
  onPage: runExtractor,
};

const PROCESSING: PluginRunner<
  ProcessRun,
  Processor,
  ProcessProgress,
  ProcessResult
> = {
  kind: "processor",
  operation: "process",
  refusal: "Pass a plugin or a processor",
  onPage: async (request, target) =>
    (await import("alpha2/process")).runProcessor(request, target),
};

const PLUGIN_CAPABILITIES: PluginCapabilities = Object.freeze({
  kinds: Object.freeze(["extractor", "processor"] as const),
  inputs: Object.freeze({
    video: Object.freeze(["source", "timeline"] as const),
    audio: Object.freeze(["source", "timeline"] as const),
  }),
  artifacts: Object.freeze(["wasm"] as const),
  slots: true,
});

export interface MediaAdapterOptions {
  readonly extensionsWasmUrl?: string | URL;
  readonly extensionModuleUrls?: ExtensionWasmUrls;
  readonly wasmUrl?: string | URL;
  readonly hashWorkerFactory?: () => Worker;
  readonly extensionsWorkerFactory?: () => Worker;
  readonly hdrWithoutPlanes?: HdrWithoutPlanesPolicy;
}

interface MeasuredMedia {
  readonly size?: { readonly width: number; readonly height: number };
  readonly audio?: SoundShape;
}

interface BridgeRuntime {
  id: string;
  kind: string;
  name?: string;
  file?: MediaFile;
  thumbnail?: RuntimeAsset["thumbnail"];
  width?: number;
  height?: number;
  start?: number;
  duration?: number;
  hasAudio?: boolean;
  audioDecodable?: boolean;
  audioDecodeFacts?: TrackDecodeFacts;
  decodedAudio?: SoundShape;
  audioStreams?: readonly AudioStreamFacts[];
  alpha?: boolean;
  planarDecode?: "available" | "unavailable";
  peaks?: Float32Array | null;
  fit?: "native" | "contain";
  bytes?: Uint8Array;
  faceIndex?: number;
  family?: string;
  text?: string | TextStyle;
  raster?: BrowserTextTexture | null;
  video?: HTMLVideoElement | null;
  colorMetadata?: ColorMetadata | null;
  audioBuffer?: AudioBuffer;
  provider?: ProviderSource;
  report?: ExtensionReport;
  frameFiles?: ReadonlyMap<string, MediaFile>;
  resourceFiles?: ReadonlyMap<string, MediaFile>;
  described?: ProviderSource;
  describing?: ProviderSource;
}

interface ProxyEntry {
  readonly record: ProxyRecord;
  lease: Lease<BridgeRuntime> | null;
  revision: number;
  unlocked: Promise<void> | void | null;
}

interface OwnerEntry {
  readonly lease: Lease<BridgeRuntime>;
  readonly revision: number;
  readonly fingerprint?: MediaFingerprint;
}

interface ProviderDescribeResult {
  readonly report: ExtensionReport;
  readonly thumbnail: RuntimeAsset["thumbnail"];
}

interface CaptionFontLike {
  readonly id: string;
  readonly name: string;
  readonly bytes: Uint8Array;
  readonly faceIndex?: number;
}

interface RefusedFont {
  readonly font: CaptionFontLike;
  readonly error: unknown;
}

interface PlaybackClockHandle {
  step(
    now: number,
    heard: number | undefined,
    waiting: boolean,
    presented: boolean,
  ): { readonly tick: number; readonly waitForFrame: boolean; free(): void };
  free(): void;
}

interface EngineCapabilitySnapshot {
  readonly release?: string | null;
  readonly gpu?: unknown;
  readonly color?: unknown;
  readonly playback?: {
    readonly policies: readonly PlaybackPolicy[];
    readonly defaultPolicy: PlaybackPolicy;
    readonly audioAtNonUnitRate: boolean;
  };
  readonly renderer?: PreviewRenderer | null;
}

interface PreviewRenderContext {
  readonly width: number;
  readonly height: number;
  readonly liveSourceIds: ReadonlySet<string>;
  readonly getLayer: (id: string) => SourceLayerInput | null | undefined;
}

interface PreviewEngine {
  readonly canvas: HTMLCanvasElement | OffscreenCanvas;
  readonly generation: number;
  readonly deviceLost: boolean;
  readonly crashed: boolean;
  readonly rendererChoice: RendererChoice | null;
  readonly previewSize: readonly [number, number] | null;
  readonly wasm: WasmCanvasRenderer;
  readonly audioEngine: AudioMixEngine;
  readonly catalog: BuiltinEffectCatalog | null;
  readonly lastDiagnostics: Readonly<Record<string, unknown>> | null;
  readonly sourceTransfer: SourceTransferCounters;
  traceUploads: boolean;
  loadWasm(): Promise<void>;
  start(): Promise<unknown>;
  setPreviewScale(scale: number): readonly [number, number] | null;
  setPreviewShutterSamples(samples: number | null): void;
  setIdle(idle: boolean): void;
  setPassTiming?(enabled: boolean): void;
  capabilityReport(): EngineCapabilitySnapshot | null;
  lossReport(): GpuLossReport | undefined;
  playbackClock(
    policy: PlaybackPolicy,
    frameRate: { readonly num: number; readonly den: number },
    rate: number,
    tick: number,
    now: number,
  ): PlaybackClockHandle;
  audible(policy: PlaybackPolicy, rate: number): boolean;
  invalidate(): void;
  stop(): void;
  setCaptionFonts(fonts: readonly CaptionFontLike[]): RefusedFont[];
  readonly unmatchedFontFamilies: readonly string[];
  loadProject(project: Project, mode?: string): void;
  projectRuntimeEffects(): string[];
  resize(width: number, height: number): void;
  registerEffects(
    definitions: readonly EffectDefinition[],
    operation?: string,
  ): Promise<void>;
  render(
    seconds: number,
    options: {
      readonly generation: number;
      readonly context: PreviewRenderContext;
      readonly onProvisional?: () => void | Promise<void>;
      readonly capture?: boolean;
      readonly redraw?: boolean;
    },
  ): Promise<{
    readonly rendered: boolean;
    readonly unchanged: boolean;
    readonly degradedSources?: readonly string[];
  }>;
  supply(
    seconds: number,
    options: {
      readonly context: PreviewRenderContext;
      readonly signal?: AbortSignal;
    },
  ): Promise<unknown>;
  beginExportFrame(): ExportRenderTicket;
  readRgbaAt(
    time: bigint,
    width: number,
    height: number,
    options: { readonly context: PreviewRenderContext },
  ): Promise<Uint8Array>;
  dispose(): Promise<void>;
}

interface RenderKey {
  readonly project: Project;
  readonly assets: string;
}

interface ConformKey {
  readonly sources: Project["sources"];
  readonly media: string;
}

interface StartingWorker {
  readonly renderer: "auto" | "gpu" | "cpu";
  readonly preview: WorkerPreview | null;
  readonly failure?: unknown;
}

const FIRST_PICTURE_PATIENCE_MS = 100;

interface SeekInFlight {
  readonly at: number;
  readonly since: number;
  readonly stop: () => void;
  showsNearest: boolean;
  outlasted?: ReturnType<typeof setTimeout>;
}

interface StageUnit {
  readonly name: string | null;
  readonly madeBy?: SourceMadeBy;
  stage(signal: AbortSignal): Promise<StagedAsset & { readonly name?: string }>;
}

interface UndecodableAudioSource {
  readonly id: string;
  readonly name: string;
  readonly facts: TrackDecodeFacts | null;
}

type WasmDecisions = AssetBinding & TextBreaksBinding & TextFontsBinding;
type TextMeasurerHandle = InstanceType<TextFontsBinding["WasmTextMeasurer"]> & {
  measure(generatorJson: string, width: number, height: number): string;
  measureLayout(
    generatorJson: string,
    width: number,
    height: number,
    time: number,
    viewportWidth: number,
    viewportHeight: number,
  ): string;
};

/**
 * An export refused before it rendered, with the engine's conform report. The message names sources
 * by `nameOf` (the document's asset names); the report and `entityId` use IDs.
 */
export class ConformError extends EditorError {
  readonly report: ConformReport;

  constructor(
    report: ConformReport,
    {
      operation = "export",
      nameOf,
    }: {
      readonly operation?: string;
      readonly nameOf?: (sourceId: string) => string | undefined;
    } = {},
  ) {
    const issues = blockingIssues(report);
    super(
      "conform_failed",
      `The media is not ready: ${issues
        .map(
          ({ sourceId, issue }) =>
            `${nameOf?.(sourceId) ?? sourceId} ${issue.kind.replace(/_/g, " ")}`,
        )
        .join("; ")}`,
      operation,
      issues[0]?.sourceId,
    );
    this.name = "ConformError";
    this.report = report;
  }
}

const PLAYBACK_POLICIES: readonly PlaybackPolicy[] = Object.freeze([
  "drop_video_keep_audio",
  "preserve_every_video_frame",
  "silent_scrub",
  "offline_exact",
]);

/**
 * Files of one import staged at once. Each hashes in its own worker at about 200 MB/s, so four stay
 * below a local SSD's read rate and leave one core for the page.
 */
const IMPORT_STAGE_CONCURRENCY = 4;
const RANGE_CACHE_BYTES_BESIDE_WORKER = 64 * 1024 * 1024;
/** `previewIssue` while the frame shows an HDR source this browser hands over only degraded. */
const DEGRADED_PREVIEW_ISSUE =
  "HDR shown with the browser's tone mapping; the browser cannot export it: export with the native host";

/**
 * How long Play waits for sound before playing the picture without it. A first start loads the
 * audio worklet and decodes the first block, about 1.5 s on Firefox.
 */
const AUDIO_START_TIMEOUT_MS = 3000;
const MAX_RECOVERIES_PER_FRAME = 2;

function withoutSignals(
  files: ReadonlyMap<string, MediaFile>,
): ReadonlyMap<string, MediaFile> {
  return new Map(
    [...files].map(([locator, file]) => [
      locator,
      withoutSignal(file) as MediaFile,
    ]),
  );
}

/**
 * The default media adapter. Each file stages in its own `AssetLibrary`, apart from the bridge's
 * live one, so a failed or cancelled import leaves nothing behind. Extension provider files (SVG,
 * animated images, Lottie, OpenEXR) are probed and thumbnailed by `alpha2/extensions` in a worker
 * per file from `extensionsWorkerFactory` (terminated on cancel or past
 * `EXTENSIONS_CALL_TIMEOUT_MS`), or on this thread without one. Fonts are checked with the engine's
 * parser and also registered with the page's `FontFace` set. Content hashes run in a
 * `hashWorkerFactory` worker when given. `hdrWithoutPlanes` says whether HDR video without planes
 * imports degraded or is refused.
 */
export function createMediaAdapter({
  extensionsWasmUrl,
  extensionModuleUrls,
  wasmUrl,
  hashWorkerFactory,
  extensionsWorkerFactory,
  hdrWithoutPlanes = "preview-degraded",
}: MediaAdapterOptions = {}): BrowserMediaAdapter {
  const hash = hashWorkerFactory
    ? (
        file: MediaFile,
        options?: {
          signal?: AbortSignal;
          onProgress?: (bytes: number) => void;
        },
      ) => hashInWorker(hashWorkerFactory, file as Blob, options)
    : (
        file: MediaFile,
        options?: {
          signal?: AbortSignal;
          onProgress?: (bytes: number) => void;
        },
      ) => sha256Blob(file as Pick<Blob, "stream">, options);
  const module = {
    factory: extensionsWorkerFactory,
    wasmUrl: extensionWasmUrls({ extensionsWasmUrl, extensionModuleUrls }),
  };
  /**
   * Runs provider `call` on `file`. A refusal becomes `unreadable_media` with its reason;
   * cancellation and stalls pass through unchanged.
   */
  const read = async (
    call: string,
    file: MediaFile,
    signal: AbortSignal,
    thumbnail?: ThumbnailOption,
    resources?: ReadonlyMap<string, MediaFile>,
  ): Promise<unknown> => {
    try {
      return await callExtensions(
        module,
        {
          call,
          file: file as Blob & { name?: string },
          thumbnail,
          ...(resources?.size ? { resources } : {}),
        },
        { signal },
      );
    } catch (error) {
      if (signal.aborted || error instanceof EditorError) throw error;
      throw new EditorError(
        "unreadable_media",
        `Cannot read ${file.name}: ${error instanceof Error ? error.message : String(error)}`,
        "import",
        undefined,
        true,
        { cause: error },
      );
    }
  };
  return {
    async stageSequence(files, options, signal) {
      signal.throwIfAborted();
      resolveThumbnailWidth(options.thumbnail);
      const item = (await stageSequence(files, {
        ...options,
        openExr: (file: MediaFile) =>
          read("exr-first-frame", file, signal, options.thumbnail),
      })) as StagedAsset & { readonly name?: string };
      signal.throwIfAborted();
      return item;
    },
    async stage(
      file,
      signal,
      {
        fingerprint: wanted = true,
        contentHash = true,
        thumbnail = true,
        resources,
      } = {},
    ) {
      signal.throwIfAborted();
      resolveThumbnailWidth(thumbnail);
      // Start hashing now so it overlaps probing.
      const hashing = new AbortController();
      const stop = () => hashing.abort(signal.reason);
      signal.addEventListener("abort", stop, { once: true });
      const started =
        wanted && contentHash ? hash(file, { signal: hashing.signal }) : null;
      started?.catch(() => {}); // awaited below when used; a failed stage aborts it
      /** Skipped when the caller does not need it (a proxy being adopted). */
      const fingerprintOf = (
        kind: string,
        options?: MeasuredMedia,
      ): Promise<MediaFingerprint> | undefined =>
        wanted
          ? fingerprintFile(file as File, kind, {
              signal,
              hash: started ? () => started : null,
              engine: engineLoader(wasmUrl),
              ...options,
            })
          : undefined;
      try {
        return await stageFile(
          file,
          signal,
          fingerprintOf,
          thumbnail,
          resources,
        );
      } catch (error) {
        hashing.abort(error);
        throw error;
      } finally {
        signal.removeEventListener("abort", stop);
      }
    },
  };
  /** Stages `file` as the media its bytes or name indicate. */
  async function stageFile(
    file: MediaFile,
    signal: AbortSignal,
    fingerprintOf: (
      kind: string,
      options?: MeasuredMedia,
    ) => Promise<MediaFingerprint> | undefined,
    thumbnail: ThumbnailOption,
    resources: ReadonlyMap<string, MediaFile> | undefined,
  ): Promise<StagedAsset> {
    // Sniff the bytes first; the provider module loads only for bytes that could match.
    const head = new Uint8Array(await file.slice(0, 4096).arrayBuffer());
    if (mayBeExtension(head)) {
      // Providers parse whole files into memory that never shrinks; refuse oversize files unread.
      const document = providerDocumentLimit(head);
      if (document !== null && file.size > document.limit)
        throw new EditorError(
          "too_large",
          `${file.name} is ${file.size} bytes; a ${document.what} is read up to ${document.limit}`,
          "import",
        );
      const found = (await read(
        "read",
        file,
        signal,
        thumbnail,
        resources,
      )) as {
        readonly report: ExtensionReport;
        readonly provider: ProviderSource;
        readonly thumbnail: RuntimeAsset["thumbnail"];
      } | null;
      signal.throwIfAborted();
      if (found)
        return stageProviderFile(
          file,
          found,
          await fingerprintOf("image"),
          resources,
        ) as StagedAsset;
    }
    if (/\.(ttf|otf|ttc|otc)$/i.test(file.name)) {
      const bytes = new Uint8Array(await file.arrayBuffer());
      signal.throwIfAborted();
      // The engine's parser decides: FontFace also loads WOFF and WOFF2, which the engine refuses.
      const { loadEngineWasm } = await import("./runtime/wasm.js");
      const { checkFont, fontFamilyNames } = await loadEngineWasm(wasmUrl);
      signal.throwIfAborted();
      try {
        checkFont(bytes, 0);
      } catch (error) {
        throw new EditorError(
          "unreadable_media",
          `Cannot read ${file.name} as a font: ${error instanceof Error ? error.message : String(error)}`,
          "import",
          undefined,
          true,
          { cause: error },
        );
      }
      const id = crypto.randomUUID();
      let face: FontFace | undefined;
      if (typeof FontFace !== "undefined") {
        face = new FontFace(`alpha2-font-${id}`, bytes);
        await face.load();
        signal.throwIfAborted();
      }
      let added = false;
      try {
        if (face) {
          added = true;
          globalThis.document?.fonts.add(face);
        }
        const runtime: BridgeRuntime = {
          id,
          kind: "font",
          name: file.name,
          bytes,
          faceIndex: 0,
          family: `alpha2-font-${id}`,
        };
        const fingerprint = await fingerprintOf("font");
        signal.throwIfAborted();
        return {
          runtime,
          description: {
            id,
            kind: "font",
            name: file.name,
            families: fontFamilyNames(bytes, 0),
          },
          fingerprint,
          dispose() {
            if (face) globalThis.document?.fonts.delete(face);
          },
        };
      } catch (error) {
        if (added && face) globalThis.document?.fonts.delete(face);
        throw error;
      }
    }
    const library = new AssetLibrary({ hdrWithoutPlanes, wasmUrl });
    try {
      const runtime = file.name.toLowerCase().endsWith(".cube")
        ? await library.importEffectResource(file, "lut3d")
        : await library.importFile(file, { signal, thumbnail });
      signal.throwIfAborted();
      if (runtime.kind === "lut3d") {
        // Validate the LUT once here rather than at every load.
        const { loadEngineWasm } = await import("./runtime/wasm.js");
        const { checkLut3d } = await loadEngineWasm(wasmUrl);
        signal.throwIfAborted();
        try {
          checkLut3d(runtime.text);
        } catch (error) {
          throw new EditorError(
            "unreadable_media",
            `Cannot read ${file.name} as a 3D LUT: ${error instanceof Error ? error.message : String(error)}`,
            "import",
            undefined,
            true,
            { cause: error },
          );
        }
      }
      const description = library.projectManifest()[0] as unknown as Json;
      const width = "width" in runtime ? runtime.width : undefined;
      const height = "height" in runtime ? runtime.height : undefined;
      const fingerprint = await fingerprintOf(runtime.kind, {
        size:
          width !== undefined && height !== undefined
            ? { width, height }
            : undefined,
        audio: "decodedAudio" in runtime ? runtime.decodedAudio : undefined,
      });
      signal.throwIfAborted();
      return {
        runtime,
        description,
        fingerprint,
        dispose: () => library.dispose(),
      };
    } catch (error) {
      library.dispose();
      throw error;
    }
  }
}

/**
 * The proxy store a bridge uses without {@link BrowserBridgeOptions.proxyStore}: it makes proxies in
 * the browser and keeps them in origin storage. For an application's own store to fall back to.
 */
export function createProxyStore(
  runtimeAssets: RuntimeAssets = {},
): ProxyStoreLike {
  return new ProxyStore({
    engine: engineLoader(runtimeAssets.wasmUrl),
    workerFactory: runtimeAssets.proxyWorkerFactory,
  });
}

/**
 * Creates the browser runtime for an editor session: preview, playback, import, proxies and
 * export. GPU devices, AudioContexts, workers and decoders are created lazily. The bridge registers
 * as an owner of `editor`, so disposing the session disposes it.
 */
export function createBrowserBridge(
  options: BrowserBridgeOptions,
): BrowserBridge {
  const {
    editor,
    runtimeAssets = {},
    hdrWithoutPlanes = "preview-degraded",
    mediaAdapter = createMediaAdapter({ ...runtimeAssets, hdrWithoutPlanes }),
    resourceLimit = 128,
    audio = true,
    waveforms = true,
    workerRequestTimeoutMs,
    onError = () => {},
    assetDecisions,
    previewScale: initialPreviewScale = 0.5,
    previewShutterSamples: initialShutterSamples = 8,
    videoConversion: initialVideoConversion = "engine",
  } = options;
  let previewScale = checkedPreviewScale(initialPreviewScale);
  let previewShutterSamples = checkedPreviewShutterSamples(
    initialShutterSamples,
  );
  if (hdrWithoutPlanes !== "refuse" && hdrWithoutPlanes !== "preview-degraded")
    throw new RangeError(
      'hdrWithoutPlanes must be "refuse" or "preview-degraded"',
    );
  // How preview frame supplies treat an HDR source imported degraded.
  const opaqueEngineFrames =
    hdrWithoutPlanes === "preview-degraded" ? "present-degraded" : "refuse";
  const videoConversion = checkedVideoConversion(
    initialVideoConversion,
    "bridge",
  );
  const rendererMode = options.renderer ?? "auto";
  if (
    rendererMode !== "auto" &&
    rendererMode !== "gpu" &&
    rendererMode !== "cpu"
  )
    throw new RangeError('renderer must be "auto", "gpu" or "cpu"');
  const proxyStore = options.proxyStore ?? createProxyStore(runtimeAssets);
  let decisionBinding: WasmDecisions | null = assetDecisions ?? null;
  /** The wasm module's authoring functions, loaded on first use; the preview engine's instance. */
  const loadWasm = async () => {
    const { loadEngineWasm } = await import("./runtime/wasm.js");
    return loadEngineWasm(runtimeAssets.wasmUrl);
  };
  /** The engine's asset decisions, from the wasm module, loaded on first use. */
  const decisions = async (): Promise<WasmDecisions> =>
    (decisionBinding ??= (await loadWasm()) as unknown as WasmDecisions);
  /** Text measurer, made on first use, and its font stack. */
  let measurer: TextMeasurerHandle | null = null,
    measuredFonts: readonly CaptionFontLike[] | null = null;
  const registry = new ResourceRegistry<BridgeRuntime>(resourceLimit);
  /**
   * Runtimes this session holds, by {@link ownerKey}: a lease, its registry revision and the
   * fingerprint of its file. Media is keyed by content revision and hash; text by what it draws,
   * since an edit after an undo may reuse an undone edit's revision for other text.
   */
  const owners = new Map<string, OwnerEntry>();
  const letGo: OwnerEntry[] = [];
  /**
   * The highest registry revision issued per runtime ID. Never reused, so a runtime released while
   * an export still leases it cannot collide with its replacement.
   */
  const issued = new Map<string, number>();
  const issue = (id: string, atLeast = 0): number => {
    const revision = Math.max(atLeast, (issued.get(id) ?? -1) + 1);
    issued.set(id, revision);
    return revision;
  };
  /** Proxies by their original's hash: kept record, runtime lease and registry revision. */
  const proxies = new Map<string, ProxyEntry>();
  /** Progress (0 to 1) of proxies being made, by their original's hash. */
  const proxyJobs = new Map<string, number>();
  let previewSelection = new Map<string, Selection>();
  /** The key `previewSelection` was decided from (see `loaded`). */
  let previewConformKey: ConformKey | null = null;
  /** What preview prefers where a source has a fresh proxy (see `setPreviewMedia`). */
  let preferredPreviewMedia: "original" | "proxies" = "original";
  const hashOf = (asset: AssetDescriptor | undefined): string | undefined =>
    asset?.fingerprint?.content_sha256 ?? undefined;
  /** Runtime views of sources that read no file, by ID, so each keeps one identity. */
  const fileless = new Map<string, BridgeRuntime>();
  /**
   * The runtime a source that reads no file draws from: its own provider settings, which
   * `sourceView` keeps current. `null` for a source whose media is a file. Its report and
   * thumbnail follow the settings, described again whenever they change.
   */
  function filelessRuntime(
    document: EditorDocument,
    id: string,
  ): BridgeRuntime | null {
    const source = sourcesById(document.project.sources).get(id);
    if (!source || readsMediaFile(source)) return null;
    const provider = providerOfSource(source);
    if (!provider) return null;
    let runtime = fileless.get(id);
    if (!runtime)
      fileless.set(id, (runtime = { id, kind: source.kind, provider }));
    if (!sameProviderSettings(runtime.described ?? null, provider))
      describeInBackground(runtime, provider);
    return runtime;
  }
  /** Opens `provider` in the extensions worker for its report and thumbnail. */
  function describeProvider(
    provider: ProviderSource,
    signal?: AbortSignal,
  ): Promise<ProviderDescribeResult> {
    return callExtensions(
      {
        factory: runtimeAssets.extensionsWorkerFactory,
        wasmUrl: extensionWasmUrls(runtimeAssets),
      },
      { call: "describe", provider } as unknown as {
        call: string;
        file: Blob & { name?: string };
        [key: string]: unknown;
      },
      { signal, operation: "describe" },
    ) as Promise<ProviderDescribeResult>;
  }
  function describe(
    runtime: BridgeRuntime,
    provider: ProviderSource,
    { report, thumbnail }: ProviderDescribeResult,
  ): void {
    Object.assign(runtime, {
      described: provider,
      report,
      thumbnail,
      width: report.width,
      height: report.height,
    });
  }
  function describeInBackground(
    runtime: BridgeRuntime,
    provider: ProviderSource,
  ): void {
    if (runtime.describing === provider) return;
    runtime.describing = provider;
    describeProvider(provider, lifetime.signal).then(
      (read) => {
        if (disposed || runtime.describing !== provider) return;
        describe(runtime, provider, read);
        notifyAssets();
      },
      // A source that does not open reports it when drawn; the next change tries again.
      () => {},
    );
  }
  const originalOf = (
    document: EditorDocument,
    id: string,
  ): BridgeRuntime | null => {
    const contained = filelessRuntime(document, id);
    if (contained) return contained;
    const descriptor = document.assets[id];
    if (!descriptor || descriptor.missing) return null;
    return ownerOf(document, descriptor)?.lease.value ?? null;
  };
  /**
   * Each source's media as the engine should see it: the original is online when this session holds
   * its file, and a kept proxy is offered when made from the media the project recorded.
   */
  const catalogOf = (document: EditorDocument) => ({
    assets: document.project.sources
      .filter((source) => !drawnByEngine(source))
      .map((source) => {
        const descriptor = document.assets[source.id];
        const hash = hashOf(descriptor);
        const record = hash ? proxies.get(hash)?.record : undefined;
        const revision = descriptor?.contentRevision ?? 0;
        const original = originalOf(document, source.id);
        const held = descriptor && ownerOf(document, descriptor)?.fingerprint;
        return {
          source_id: source.id,
          revision,
          original: original
            ? {
                state: "online" as const,
                fingerprint: held ?? {},
              }
            : { state: "offline" as const },
          ...(original?.alpha ? { alpha: true } : {}),
          ...(original?.audioStreams
            ? { audio_streams: original.audioStreams }
            : {}),
          proxies: record
            ? [
                {
                  id: `proxy:${hash}`,
                  // Kept by the original's hash, whichever revision relinked these bytes.
                  source_revision: revision,
                  made_from: record.made_from,
                  width: record.width,
                  height: record.height,
                  frame_rate: record.frame_rate,
                  duration_ticks: record.duration_ticks,
                  audio_sample_rate: record.audio_sample_rate,
                  ...(record.audio_streams
                    ? { audio_streams: record.audio_streams }
                    : {}),
                  state: {
                    state: isOutdated(record)
                      ? ("outdated" as const)
                      : ("ready" as const),
                  },
                },
              ]
            : [],
        };
      }),
  });
  function isOutdated(record: ProxyRecord): boolean {
    return record.recipe === undefined || record.recipe !== proxyStore.recipe;
  }
  /** Proxies being adopted, by hash, so two callers share one adoption. */
  const adopting = new Map<string, Promise<void>>();
  /**
   * Adopts a kept proxy, staging its file like any import under its own ID. `hold` (the store's)
   * keeps the proxy in use until the runtime is disposed.
   */
  function adoptProxy(
    hash: string,
    found: StoredProxy,
    hold: ProxyHold,
  ): Promise<void> {
    if (proxies.has(hash)) {
      void hold.release();
      return Promise.resolve();
    }
    let pending = adopting.get(hash);
    if (pending) {
      void hold.release();
      return pending;
    }
    pending = (async () => {
      let opened: MediaFile | undefined;
      let staged: StagedAsset;
      try {
        opened = await openMedia(found.file, lifetime.signal);
        // Proxies are keyed by their original's hash, so skip hashing their own bytes.
        staged = await mediaAdapter.stage(opened, lifetime.signal, {
          fingerprint: false,
        });
      } catch (error) {
        if (isRangeFile(opened)) dropRangeBlocks(opened);
        await hold.release();
        throw error;
      }
      const proxy: ProxyEntry = {
        record: found.record,
        lease: null,
        revision: 0,
        unlocked: null,
      };
      try {
        const given = staged.runtime as BridgeRuntime;
        const file = given.file && (withoutSignal(given.file) as MediaFile);
        const runtime: BridgeRuntime = {
          ...given,
          ...(file ? { file } : {}),
          id: `proxy:${hash}`,
        };
        proxy.revision = issue(runtime.id);
        // At most one proxy per original, so it does not count against the import limit.
        proxy.lease = registry.put(
          runtime.id,
          proxy.revision,
          runtime,
          () => {
            if (isRangeFile(file)) dropFile(file);
            staged.dispose();
            proxy.unlocked = hold.release();
          },
          { counted: false },
        );
        proxies.set(hash, proxy);
      } catch (error) {
        staged.dispose();
        await hold.release();
        throw error;
      }
    })().finally(() => adopting.delete(hash));
    adopting.set(hash, pending);
    return pending;
  }
  async function adoptKeptProxy(hash: string): Promise<boolean> {
    const hold = await proxyStore.hold(hash);
    const found = await proxyStore.find(hash).catch(() => null);
    if (!found) {
      await hold.release();
      return false;
    }
    await adoptProxy(hash, found, hold);
    return true;
  }
  /** Hashes with no stored proxy, not asked again this session. */
  let absentProxies = new Set<string>();
  /** Kept proxies that failed to adopt, by hash, not tried again in this project. */
  let failedProxies = new Map<string, unknown>();
  const discovering = new Map<string, Promise<void>>();
  const replacingProxies = new Set<string>();
  const removingProxies = new Map<string, number>();
  function discoverProxy(id: string, hash: string): Promise<void> {
    const discovery = adoptKeptProxy(hash)
      .then(
        (kept) => {
          if (!kept) absentProxies.add(hash);
        },
        (error: unknown) => {
          if (failedProxies.has(hash)) return;
          failedProxies.set(hash, error);
          if (!disposed)
            onError(
              new EditorError(
                "proxy_unavailable",
                `The kept proxy of ${id} cannot be used (${error instanceof Error ? error.message : String(error)})`,
                "proxy",
                id,
                true,
                { cause: error },
              ),
            );
        },
      )
      .finally(() => discovering.delete(hash));
    discovering.set(hash, discovery);
    return discovery;
  }
  /**
   * Finds kept proxies for offline sources, and for every source when the caller `wanted` proxies
   * (a proxy conform or export, or preview while it prefers proxies). A proxy that fails to adopt
   * is reported once and its source reads the original.
   */
  async function discoverProxies(
    document: EditorDocument,
    wanted: boolean,
  ): Promise<void> {
    for (const source of document.project.sources) {
      const descriptor = document.assets[source.id];
      const hash = hashOf(descriptor);
      if (
        !hash ||
        removingProxies.has(hash) ||
        proxies.has(hash) ||
        absentProxies.has(hash) ||
        failedProxies.has(hash) ||
        ((!wanted || replacingProxies.has(hash)) &&
          originalOf(document, source.id))
      )
        continue;
      await (discovering.get(hash) ?? discoverProxy(source.id, hash));
    }
  }
  function previewReadsProxy(hash: string): boolean {
    return Object.values(editor.draft.assets).some(
      (asset) =>
        hashOf(asset) === hash &&
        previewSelection.get(asset.id)?.media === "proxy",
    );
  }
  function standsInForOffline(hash: string): boolean {
    const document = editor.document;
    return Object.values(document.assets).some(
      (asset) => hashOf(asset) === hash && !originalOf(document, asset.id),
    );
  }
  function playingOrStarting(): boolean {
    return playing || startingPlay === playGeneration;
  }
  function proxyInUse(hash: string, { revision }: ProxyEntry): boolean {
    return (
      registry.refs(`proxy:${hash}`, revision) > 1 ||
      (playingOrStarting() && previewReadsProxy(hash)) ||
      standsInForOffline(hash)
    );
  }
  async function letGoOfProxy(
    hash: string,
    proxy: ProxyEntry,
    signal: AbortSignal,
  ): Promise<void> {
    const shown = previewReadsProxy(hash);
    proxies.delete(hash);
    proxy.lease?.release();
    await proxy.unlocked;
    if (shown) {
      renderKey = null;
      if (engine && !playingOrStarting()) {
        refreshPreview();
        await settledOrAborted(
          queue.then(() => {}),
          signal,
        );
      }
    }
  }
  async function conform(
    purpose: MediaPurpose,
    document: EditorDocument = editor.document,
  ): Promise<EditorConformReport> {
    await discoverProxies(
      document,
      purpose === "preview_proxy" || purpose === "export_proxy",
    );
    const binding = await decisions();
    materializeText(document, binding);
    const compiled = compileEditorDocument(document);
    if (compiled.diagnostics.length) throw compiled.diagnostics[0];
    requireShownText(document, compiled.project);
    const exporting =
      purpose === "export_original" || purpose === "export_proxy";
    if (exporting) await reprobeAudio(document, compiled.project, purpose);
    if (offlineFontAssets(document).length) await textReports;
    const report = conformProject(
      binding,
      compiled.project,
      catalogOf(document),
      purpose,
    );
    const fonts = textFontsOf(document, compiled.project, binding);
    return {
      ...report,
      ready: report.ready && !(exporting && fonts.offline.length),
      offline_fonts: fonts.offline,
      unmatched_font_families: fonts.unmatched,
    };
  }
  /**
   * Decodes a trial again of each shown source's audio the import found undecodable (its probe has
   * a 2 s limit), so `startExport` decides by facts taken at export time. Updates the runtimes.
   */
  async function reprobeAudio(
    document: EditorDocument,
    project: Project,
    purpose: MediaPurpose,
  ): Promise<void> {
    const used = shownSources(project);
    for (const source of project.sources) {
      if (!used.has(source.id)) continue;
      const runtimes: (BridgeRuntime | null | undefined)[] = [
        originalOf(document, source.id),
      ];
      if (purpose === "export_proxy") {
        const hash = hashOf(document.assets[source.id]);
        if (hash) runtimes.push(proxies.get(hash)?.lease?.value);
      }
      for (const runtime of runtimes) {
        if (
          !runtime?.file ||
          !runtime.hasAudio ||
          runtime.audioDecodable !== false ||
          runtime.audioBuffer
        )
          continue;
        const fresh = await audioDecoding(
          runtime.file,
          runtimeAssets.wasmUrl,
        ).catch(() => null);
        if (!fresh) continue;
        runtime.audioDecodable = fresh.decodable;
        if (fresh.decodable) delete runtime.audioDecodeFacts;
        else if (fresh.facts) runtime.audioDecodeFacts = fresh.facts;
      }
    }
  }
  const pendingImports = new Set<AbortController>();
  const assetListeners = new Listeners();
  const levelListeners = new Listeners<[AudioLevels]>();
  const notifyLevels = (levels: AudioLevels): void => {
    levelListeners.notify(levels);
  };
  let analysis = Promise.resolve();
  const notifyAssets = (): void => {
    assetListeners.notify();
  };
  /** Running waveform analyses by runtime, aborted when the runtime is released. */
  const analyses = new Map<BridgeRuntime, AbortController>();
  /** Whether this session still holds `runtime` for some document it can show. */
  const held = (runtime: BridgeRuntime): boolean =>
    [...owners.values()].some((owner) => owner.lease.value === runtime);
  /**
   * Derives waveform peaks after import, one file at a time, so imports commit as soon as media is
   * readable. The analysis belongs to the runtime, not the importing document, and is dropped only
   * when the runtime is released.
   */
  const analyze = (runtime: BridgeRuntime): void => {
    if (
      !waveforms ||
      !runtime.file ||
      runtime.peaks ||
      !(
        runtime.kind === "audio" ||
        (runtime.kind === "video" && runtime.hasAudio)
      )
    )
      return;
    const file = runtime.file;
    analysis = analysis
      .then(async () => {
        if (disposed || runtime.peaks || !held(runtime)) return;
        const controller = new AbortController();
        analyses.set(runtime, controller);
        try {
          const peaks = await streamPeaks(file, {
            signal: controller.signal,
            wasmUrl: runtimeAssets.wasmUrl,
          });
          if (peaks && !disposed && held(runtime)) {
            runtime.peaks = peaks;
            notifyAssets();
          }
        } finally {
          analyses.delete(runtime);
        }
      })
      .catch(() => {});
  };
  const jobs = new Set<ExportJob>();
  const pluginRuns = new Set<PluginRunJob<unknown>>();
  let disposed = false,
    engine: PreviewEngine | null = null,
    workerPreview: WorkerPreview | null = null,
    boundCanvas: HTMLCanvasElement | OffscreenCanvas | null = null,
    copySurface = false,
    // Set when the worker failed for a reason other than GPU loss; later previews for this binding
    // stay on the main thread.
    workerGivenUp = false,
    sources: SourcePixels | null = null,
    mixer: EngineAudioMixer | null = null,
    supplier: AudioWindowSupplier | null = null,
    binding = 0,
    queue: Promise<unknown> = Promise.resolve(),
    renderKey: RenderKey | null = null,
    loadingDocument: EditorDocument | null = null,
    tick = 0,
    playing = false,
    // How playback was requested, so a recovered preview resumes it the same way.
    playRequest: {
      readonly rate: number;
      readonly loop: boolean;
      readonly policy: PlaybackPolicy;
    } | null = null,
    loadedProject: Project = editor.document.project,
    loadedEnd = 0,
    playbackRequestedTick: number | null = null,
    renderScheduled = false,
    raf = 0,
    playClock: PlaybackClockHandle | null = null,
    loadRevision = 0,
    loadedAssets = new Map<string, BridgeRuntime | null>(),
    loadedSelection = "",
    loadedFonts: readonly CaptionFontLike[] | null = null,
    audioKey: RenderKey | null = null,
    workerSent = new Map<string, BridgeRuntime>(),
    workerFonts: readonly CaptionFontLike[] | null = null,
    refreshFrame: number | ReturnType<typeof setTimeout> = 0,
    monitorVolume = 1,
    // User A/V offset for output delay the browser does not report.
    audioOffsetMs = 0,
    // Tracing settings, applied to every renderer a binding makes.
    passTiming = false,
    traceUploads = false,
    // The worker's last renderer diagnostics, plus counters since `bindPreview`: refreshes that
    // needed no frame, and frames copied to the bound canvas.
    workerDiagnostics: Readonly<Record<string, unknown>> | null = null,
    skippedRequests = 0,
    bitmapTransfers = 0,
    playGeneration = 0,
    startingPlay: number | null = null,
    sessionGeneration = editor.generation;
  /**
   * Preview's media for a source: what the engine selected (the original unless offline), opened
   * with the document's provider settings.
   */
  function previewMedia(
    document: EditorDocument,
    id: string,
  ): BridgeRuntime | null {
    const contained = filelessRuntime(document, id);
    if (contained) return sourceView(document, id, contained);
    const descriptor = document.assets[id];
    const original = descriptor
      ? sourceView(document, id, ownerOf(document, descriptor)?.lease.value)
      : null;
    const selection = previewSelection.get(id);
    if (selection?.media === "proxy") {
      const hash = hashOf(descriptor);
      return (hash ? proxies.get(hash)?.lease?.value : undefined) ?? original;
    }
    return descriptor?.missing ? null : original;
  }
  const library = {
    get: (id: string) => loadedAssets.get(id) ?? previewMedia(editor.draft, id),
  };
  const key = (asset: AssetDescriptor): string =>
    JSON.stringify([asset.id, asset.contentRevision, hashOf(asset) ?? null]);
  function fontNamesOf(text: unknown): string[] {
    const fontFamily =
      typeof text === "object" &&
      text !== null &&
      "fontFamily" in text &&
      typeof (text as { fontFamily?: unknown }).fontFamily === "string"
        ? (text as { fontFamily: string }).fontFamily
        : "sans-serif";
    return fontFamily
      .split(",")
      .map((name) => name.trim().replace(/^["']|["']$/g, ""));
  }
  /** Font families a text style draws with: imported fonts by their registered family. */
  function familiesOf(document: EditorDocument, text: unknown): string[] {
    return fontNamesOf(text).map((plain) => {
      const font = fontsByName(document.assets).get(plain);
      return (font && ownerOf(document, font)?.lease.value.family) ?? plain;
    });
  }
  /** Which runtime `asset` reads: media by {@link key}, text by authoring and fonts. */
  function ownerKey(document: EditorDocument, asset: AssetDescriptor): string {
    const text = textAuthoringOf(asset);
    return asset.kind === "text"
      ? JSON.stringify([
          asset.id,
          "text",
          text ?? null,
          familiesOf(document, text),
        ])
      : key(asset);
  }
  function ownerOf(
    document: EditorDocument,
    asset: AssetDescriptor,
  ): OwnerEntry | null {
    return owners.get(ownerKey(document, asset)) ?? null;
  }
  /** A lease on the runtime `asset` reads, for work that outlives the owner's hold. */
  function acquireOwned(
    document: EditorDocument,
    asset: AssetDescriptor | undefined,
  ): Lease<BridgeRuntime> {
    const contained = asset && filelessRuntime(document, asset.id);
    if (contained) return { value: contained, release() {} };
    const owner = asset && ownerOf(document, asset);
    if (!owner && asset?.kind === "text") throw undrawnText(document, asset);
    if (!owner || !asset)
      throw new EditorError(
        "missing_asset",
        `Relink ${asset?.name ?? asset?.id}: this session has no file for it`,
        "resource",
        asset?.id,
      );
    return registry.acquire(asset.id, owner.revision);
  }
  function acquireProxy(
    hash: string | undefined,
    id: string,
  ): Lease<BridgeRuntime> {
    const proxy = hash ? proxies.get(hash) : undefined;
    if (!proxy || !hash)
      throw new EditorError(
        "missing_asset",
        `${editor.document.assets[id]?.name ?? id} has no proxy in this session`,
        "resource",
        id,
      );
    return registry.acquire(`proxy:${hash}`, proxy.revision);
  }
  /** Runtime views by runtime, then provider settings, so each choice maps to one value. */
  const views = new WeakMap<BridgeRuntime, Map<string, BridgeRuntime>>();
  /**
   * `runtime` opened with document `id`'s provider settings (a package's animation, an OpenEXR
   * still's primaries), so undo and redo change what is drawn.
   */
  function sourceView(
    document: EditorDocument,
    id: string,
    runtime: BridgeRuntime | null | undefined,
  ): BridgeRuntime | null {
    if (!runtime?.provider) return runtime ?? null;
    const provider = providerOfSource(
      sourcesById(document.project.sources).get(id),
    );
    if (!provider || sameProviderSettings(provider, runtime.provider))
      return runtime;
    const settings = providerSettings(provider);
    let byProvider = views.get(runtime);
    if (!byProvider)
      views.set(runtime, (byProvider = new Map<string, BridgeRuntime>()));
    let view = byProvider.get(settings);
    if (!view) {
      view = Object.create(runtime, {
        provider: { value: provider, enumerable: true },
      }) as BridgeRuntime;
      byProvider.set(settings, view);
    }
    return view;
  }
  /**
   * Runs `fn` after queued preview work. Its failure goes only to the caller, which reports it to
   * whoever awaits it, or to `onError` for work the bridge started itself.
   */
  const enqueue = <T>(fn: () => Promise<T> | T): Promise<T> => {
    const next = queue.then(() => {
      if (disposed)
        throw new EditorError("disposed", "Bridge is disposed", "browser");
      return fn();
    });
    queue = next.catch(() => {});
    return next;
  };
  const context = (
    project: Project,
    lib: { get(id: string): BridgeRuntime | null | undefined },
  ): PreviewRenderContext => ({
    width: project.settings.width,
    height: project.settings.height,
    liveSourceIds: new Set(project.sources.map((s) => s.id)),
    getLayer: (id) => {
      const asset = lib.get(id);
      if (!asset) return null;
      return asset.kind === "text"
        ? { id, kind: "image" as const, asset }
        : asset;
    },
  });
  // Preview needs the engine module and canvases, not a GPU: without one it renders on the CPU.
  const features = Object.freeze({
    preview: {
      available:
        typeof WebAssembly !== "undefined" &&
        typeof OffscreenCanvas !== "undefined" &&
        typeof VideoFrame !== "undefined",
      reason:
        "Preview needs WebAssembly, OffscreenCanvas and WebCodecs; it renders on the CPU where the browser offers no hardware GPU",
    },
    audioPreview: {
      available:
        typeof SharedArrayBuffer !== "undefined" &&
        globalThis.crossOriginIsolated === true,
    },
    transportRate: { available: true, reason: "Audio is silent outside 1x" },
    worker: {
      available:
        typeof Worker !== "undefined" &&
        typeof runtimeAssets.workerFactory === "function",
      reason:
        "Provide a bundled workerFactory; otherwise the main-thread adapter is used",
    },
    export: {
      available:
        typeof WebAssembly !== "undefined" &&
        typeof OffscreenCanvas !== "undefined" &&
        typeof VideoEncoder !== "undefined",
      reason:
        "Codec availability is checked at export, which renders on the CPU where the browser offers no hardware GPU; output streams to a temporary origin-private file unless a file or memory output is chosen",
    },
  });
  /** The page's capability report; release, GPU and color are known once a preview is bound. */
  let capabilities = capabilityReport(null);
  function capabilityReport(
    rendered: EngineCapabilitySnapshot | null,
  ): BrowserBridge["capabilities"] {
    return Object.freeze({
      schema: "alpha2-capabilities",
      version: 3,
      release: rendered?.release ?? null,
      projectSchemaVersion: CURRENT_SCHEMA_VERSION,
      runtime: "browser",
      gpu: (rendered?.gpu ?? null) as null,
      color: (rendered?.color ?? null) as null,
      playback: rendered?.playback ?? {
        policies: PLAYBACK_POLICIES,
        defaultPolicy: "drop_video_keep_audio" as const,
        audioAtNonUnitRate: false,
      },
      decode: null,
      encode: null,
      features,
      adapters: null,
      memory: null,
      renderer: rendered?.renderer ?? null,
    });
  }
  /** Raster failures by {@link ownerKey}; not retried until authoring or fonts change. */
  const textFailures = new Map<string, unknown>();
  /** The error a render fails with when it shows text `asset` that could not be rasterized. */
  function undrawnText(
    document: EditorDocument,
    asset: AssetDescriptor,
  ): EditorError {
    const failure = textFailures.get(ownerKey(document, asset));
    return new EditorError(
      "text_unrenderable",
      `Text "${asset.name}" cannot be drawn: ${errorMessageOr(failure, "it was not rasterized")}`,
      "resource",
      asset.id,
    );
  }
  /** Throws {@link undrawnText} when compiled `project` shows text that could not be drawn. */
  function requireShownText(document: EditorDocument, project: Project): void {
    const used = shownSources(project);
    for (const asset of Object.values(document.assets))
      if (
        asset.kind === "text" &&
        used.has(asset.id) &&
        textFailures.has(ownerKey(document, asset))
      )
        throw undrawnText(document, asset);
  }
  /**
   * Rasterizes each text of `document` that no held runtime draws yet (new authoring, or a font
   * that now resolves to another family). A text that cannot be drawn (too large for a texture,
   * say) is recorded, not thrown, and fails only renders that show it.
   */
  function textPending(document: EditorDocument): boolean {
    return Object.values(document.assets).some((asset) => {
      const resourceKey = ownerKey(document, asset);
      return (
        asset.kind === "text" &&
        Boolean(textAuthoringOf(asset)) &&
        !owners.has(resourceKey) &&
        !textFailures.has(resourceKey)
      );
    });
  }
  function materializeText(
    document: EditorDocument,
    binding: TextBreaksBinding,
  ): void {
    for (const asset of Object.values(document.assets)) {
      const text = textAuthoringOf(asset);
      if (asset.kind !== "text" || !text) continue;
      const resourceKey = ownerKey(document, asset);
      if (owners.has(resourceKey) || textFailures.has(resourceKey)) continue;
      const staged = new AssetLibrary({ textBreaks: binding });
      try {
        const runtime = staged.createText(
          {
            ...(typeof text === "object" ? text : {}),
            fontFamily: familiesOf(document, text).join(", "),
          },
          { id: asset.id },
        );
        const revision = issue(asset.id);
        // Bounded by the document's own limits, so it does not count against the import limit.
        owners.set(resourceKey, {
          lease: registry.put(
            asset.id,
            revision,
            runtime,
            () => staged.dispose(),
            { counted: false },
          ),
          revision,
        });
      } catch (error) {
        staged.dispose();
        textFailures.set(resourceKey, error);
      }
    }
  }
  // Node shown instead of a composition's output; preview only.
  type PreviewOutput = NonNullable<BrowserBridge["previewOutput"]>;
  let previewOutput: PreviewOutput | null = null;
  const outputProjects = new WeakMap<
    Project,
    { readonly output: PreviewOutput; readonly project: Project }
  >();
  const withPreviewOutput = (project: Project): Project => {
    if (!previewOutput) return project;
    const known = outputProjects.get(project);
    if (known?.output === previewOutput) return known.project;
    const changed = outputProject(project, previewOutput);
    outputProjects.set(project, { output: previewOutput, project: changed });
    return changed;
  };
  const outputCompositions = new WeakMap<Composition, Composition>();
  const withOutput = (composition: Composition, node: string): Composition => {
    const known = outputCompositions.get(composition);
    if (known?.output === node) return known;
    const changed = Object.freeze({ ...composition, output: node });
    outputCompositions.set(composition, changed);
    return changed;
  };
  const outputProject = (
    project: Project,
    { compositionId, nodeId }: PreviewOutput,
  ): Project => {
    const composition = project.compositions?.find(
      (c) => c.id === compositionId,
    );
    if (!composition?.nodes?.some((n) => n.id === nodeId)) return project;
    return {
      ...project,
      compositions: project.compositions?.map((c) =>
        c.id === compositionId ? withOutput(c, nodeId) : c,
      ),
    };
  };
  /**
   * Reports each font of a registered stack the engine could not parse. It was left out, and
   * captions and SVG text fall back to the fonts after it.
   */
  function reportRefusedFonts(
    refused: readonly RefusedFont[] | undefined,
    operation: string,
  ): void {
    for (const { font, error } of refused ?? [])
      onError(
        new EditorError(
          "invalid_font",
          `Font ${font.name} cannot be drawn (${error instanceof Error ? error.message : String(error)}); text draws with the other fonts`,
          operation,
          font.id,
          true,
          { cause: error },
        ),
      );
  }
  const fontStackOf = (document: EditorDocument): CaptionFontLike[] => [
    ...heldFonts(document)
      .map((a) => previewMedia(document, a.id))
      .filter((font): font is BridgeRuntime & CaptionFontLike =>
        Boolean(font?.bytes),
      ),
    ...(runtimeAssets.fonts ?? []),
  ];
  const isHeldFont = (document: EditorDocument, asset: AssetDescriptor) =>
    !asset.missing && ownerOf(document, asset) !== null;
  /** The document's font assets this session holds a file for. */
  function heldFonts(document: EditorDocument): AssetDescriptor[] {
    return Object.values(document.assets).filter(
      (a) => a.kind === "font" && isHeldFont(document, a),
    );
  }
  function offlineFontAssets(document: EditorDocument): AssetDescriptor[] {
    return Object.values(document.assets).filter(
      (a) => a.kind === "font" && !isHeldFont(document, a),
    );
  }
  function textFontsOf(
    document: EditorDocument,
    project: Project,
    binding: WasmDecisions,
  ): {
    readonly offline: readonly OfflineFont[];
    readonly unmatched: readonly string[];
  } {
    const json = projectJson(project);
    const stack = fontStackOf(document);
    const unmatched = measurerWith(stack, binding).unmatchedFontFamilies(json);
    const assets = offlineFontAssets(document);
    if (!assets.length) return { offline: [], unmatched };
    const wanted = new Set(unmatched.map(foldedFamily));
    const named = new Set<string>();
    const fontAssets = fontsByName(document.assets);
    const used = shownSources(project);
    for (const asset of Object.values(document.assets)) {
      if (!used.has(asset.id)) continue;
      if (asset.kind === "text")
        for (const name of fontNamesOf(textAuthoringOf(asset))) {
          const font = fontAssets.get(name);
          if (font) named.add(font.id);
        }
      const report = ownerOf(document, asset)?.lease.value.report;
      for (const diagnostic of report?.diagnostics ?? [])
        if (diagnostic.kind === "missing_font")
          for (const family of diagnostic.families.split(", "))
            wanted.add(foldedFamily(family));
    }
    const fontless = !stack.length && binding.projectDrawsText(json);
    return {
      offline: assets
        .map((asset) => ({
          asset_id: asset.id,
          name: asset.name,
          families: recordedFamilies(asset),
        }))
        .filter(
          ({ asset_id, families }) =>
            fontless ||
            named.has(asset_id) ||
            (families.length
              ? families.some((family) => wanted.has(foldedFamily(family)))
              : wanted.size > 0),
        ),
      unmatched,
    };
  }
  function requireShownFonts(
    document: EditorDocument,
    project: Project,
    binding: WasmDecisions,
    operation: string,
  ): void {
    if (!offlineFontAssets(document).length) return;
    const [font] = textFontsOf(document, project, binding).offline;
    if (font)
      throw new EditorError(
        "missing_asset",
        `Relink the font ${font.name}: a shown text needs it and this session has no file for it`,
        operation,
        font.asset_id,
      );
  }
  function measurerWith(
    fonts: readonly CaptionFontLike[],
    { WasmTextMeasurer }: TextFontsBinding,
  ): TextMeasurerHandle {
    measurer ??= new WasmTextMeasurer() as TextMeasurerHandle;
    if (!sameList(measuredFonts, fonts)) {
      // Refused fonts are left out here as preview does, and reported there.
      registerCaptionFonts(measurer, fonts);
      measuredFonts = fonts;
    }
    return measurer;
  }
  async function draftMeasurer(): Promise<{
    readonly measurer: TextMeasurerHandle;
    readonly settings: Project["settings"];
  }> {
    const binding = await decisions();
    if (disposed)
      throw new EditorError("disposed", "Bridge is disposed", "browser");
    const document = editor.draft;
    return {
      measurer: measurerWith(fontStackOf(document), binding),
      settings: document.project.settings,
    };
  }
  const sameList = <T>(a: readonly T[] | null, b: readonly T[]): boolean =>
    a !== null &&
    a.length === b.length &&
    a.every((item, index) => item === b[index]);
  const renderKeyOf = (document: EditorDocument): RenderKey => ({
    project: withPreviewOutput(compileEditorDocument(document).project),
    assets: JSON.stringify(
      Object.values(document.assets).map((a) => ownerKey(document, a)),
    ),
  });
  async function loaded(): Promise<Project> {
    for (;;)
      try {
        return await loadDraft();
      } catch (error) {
        if (!crashedOn(error) || !(await rebuildAfterCrash(error))) throw error;
      } finally {
        loadingDocument = null;
      }
  }
  async function checkPreviewFonts(
    document: EditorDocument,
    project: Project,
  ): Promise<void> {
    if (!offlineFontAssets(document).length) {
      previewFonts = null;
      return;
    }
    const stack = fontStackOf(document);
    if (
      previewFonts?.project === project &&
      sameList(previewFonts.stack, stack)
    )
      return;
    const binding = await decisions();
    if (disposed)
      throw new EditorError("disposed", "Bridge is disposed", "preview");
    const { offline } = textFontsOf(document, project, binding);
    const names = offline.map(({ name }) => name).join(", ");
    previewFonts = {
      project,
      stack,
      issue: names
        ? `Relink ${names}: shown text draws in other fonts until then`
        : null,
    };
  }
  async function loadDraft(): Promise<Project> {
    let document = (loadingDocument = editor.draft);
    if (textPending(document)) {
      const binding = await decisions();
      if (disposed)
        throw new EditorError("disposed", "Bridge is disposed", "preview");
      document = loadingDocument = editor.draft;
      materializeText(document, binding);
    }
    const checked = compileEditorDocument(document);
    if (checked.diagnostics.length) throw checked.diagnostics[0];
    const compiled = {
      end: checked.end,
      project: withPreviewOutput(checked.project),
    };
    if (!engine) return compiled.project;
    if (!hasContent(compiled.project)) {
      if (playing) pause();
      renderKey = null;
      return compiled.project;
    }
    await checkPreviewFonts(document, checked.project);
    await discoverProxies(document, preferredPreviewMedia === "proxies");
    const used = shownSources(compiled.project);
    const catalog = catalogOf(document);
    const supplied = compiled.project.sources.filter(
      (source) => !drawnByEngine(source),
    );
    const conformKey: ConformKey = {
      sources: supplied,
      media: JSON.stringify([
        supplied.filter(({ id }) => used.has(id)).map(({ id }) => id),
        compiled.project.settings.color,
        preferredPreviewMedia,
        catalog,
        namedAudioStreams(compiled.project),
      ]),
    };
    const before = JSON.stringify([...previewSelection]);
    if (!sameContent(conformKey, previewConformKey)) {
      const selected = JSON.parse(
        (await decisions()).conformProject(
          projectJson(compiled.project),
          JSON.stringify(catalog),
          preferredPreviewMedia === "proxies" ? "preview_proxy" : "preview",
        ),
      ) as ConformReport;
      previewSelection = new Map(
        selected.sources.map((source) => [source.source_id, source.selection]),
      );
      previewConformKey = conformKey;
    }
    const selectionKey = JSON.stringify([...previewSelection]);
    if (selectionKey !== before) notifyAssets();
    for (const source of compiled.project.sources)
      if (
        !drawnByEngine(source) &&
        used.has(source.id) &&
        !previewMedia(document, source.id)
      ) {
        const asset = document.assets[source.id];
        throw asset?.kind === "text"
          ? undrawnText(document, asset)
          : new EditorError(
              "missing_asset",
              `Relink ${asset?.name ?? source.id} before preview`,
              "preview",
              source.id,
            );
      }
    const drawnResources = drawnEffectResources(compiled.project);
    for (const resource of compiled.project.effect_resources ?? [])
      if (
        drawnResources.has(resource.id) &&
        !previewMedia(document, resource.id)
      )
        throw new EditorError(
          "missing_asset",
          `Relink ${document.assets[resource.id]?.name ?? resource.id} before preview`,
          "preview",
          resource.id,
        );
    const allFonts = fontStackOf(document);
    const key = renderKeyOf(document);
    // Configure audio once the edit settles; sound only plays after a gesture anyway.
    const settled = document === editor.document;
    const reloads =
      !sameContent(renderKey, key) || loadedSelection !== selectionKey;
    const restarts = reloads && playing && !canPlayOn(compiled.project);
    if (restarts) pause();
    const live = playing;
    const stopped = playGeneration;
    if (reloads) {
      const firstLoad = renderKey === null;
      renderKey = null;
      if (!live) mixer?.stop();
      engine.invalidate();
      // Keep decoders warm by reopening only sources whose runtime changed.
      const reads = new Map<string, BridgeRuntime | null>(
        Object.values(document.assets).map((a) => [
          a.id,
          previewMedia(document, a.id),
        ]),
      );
      const unchanged = new Set(
        Object.values(document.assets)
          .filter(
            (a) =>
              reads.get(a.id) && loadedAssets.get(a.id) === reads.get(a.id),
          )
          .flatMap((a) =>
            previewSelection.get(a.id)?.media === "proxy"
              ? [a.id, `proxy:${hashOf(a)}`]
              : [a.id],
          ),
      );
      await sources?.release(unchanged);
      const shownAssets = loadedAssets;
      loadedAssets = reads;
      try {
        loadedSelection = selectionKey;
        if (!sameList(loadedFonts, allFonts)) {
          const refused = engine.setCaptionFonts(allFonts);
          loadedFonts = allFonts;
          reportRefusedFonts(refused, "preview");
        }
        engine.loadProject(compiled.project);
      } catch (error) {
        loadedAssets = shownAssets;
        throw error;
      }
      audioKey =
        live &&
        supplier &&
        mixer?.update(engine.audioEngine, compiled.project, supplier)
          ? key
          : null;
      if (onCpu()) reportCpuEffects(engine.projectRuntimeEffects());
      // A worker given up for one project is tried again for the next.
      if (!firstLoad && !workerPreview) workerGivenUp = false;
      // Frames and surfaces are the document size times the preview scale, rounded by the engine.
      let renderSize = engine.previewSize;
      if (renderSize) engine.resize(renderSize[0], renderSize[1]);
      // Sources are fitted in document space; the render scales them.
      sources?.setOutputSize(
        compiled.project.settings.width,
        compiled.project.settings.height,
      );
      if (workerPreview) {
        const usedAssets = [
          ...compiled.project.sources,
          ...(compiled.project.effect_resources ?? []),
        ]
          .map((source): [string, BridgeRuntime | null] => [
            source.id,
            previewMedia(document, source.id),
          ])
          .filter(
            (entry): entry is [string, BridgeRuntime] => entry[1] !== null,
          );
        // The worker keeps assets it already holds; only new or changed ones are sent.
        const keep = usedAssets
          .filter(([id, asset]) => workerSent.get(id) === asset)
          .map(([id]) => id);
        const kept = new Set(keep);
        const workerAssets: RuntimeAsset[] = usedAssets
          .filter(([id]) => !kept.has(id))
          // Keyed by the source it serves, since a proxy's runtime has its own ID.
          .map(([id, asset]) => {
            const data: Record<string, unknown> = { id };
            const record = asset as unknown as Record<string, unknown>;
            for (const field of [
              "kind",
              "name",
              "file",
              "raster",
              "width",
              "height",
              "start",
              "duration",
              "hasAudio",
              "audioDecodable",
              "audioStreams",
              "text",
              "fit",
              "provider",
              "frameFiles",
              "resourceFiles",
            ])
              if (record[field] !== undefined) data[field] = record[field];
            return data as unknown as RuntimeAsset;
          });
        const sendFonts = !sameList(workerFonts, allFonts);
        // Unknown until the worker confirms, so a failed load resends everything.
        workerSent = new Map();
        workerFonts = null;
        try {
          const reply = await workerPreview.replaceProject(
            compiled.project,
            ++loadRevision,
            workerAssets,
            sendFonts ? (allFonts as unknown as readonly RuntimeFont[]) : null,
            keep,
          );
          workerSent = new Map(usedAssets);
          workerFonts = allFonts;
          if (reply?.renderSize) renderSize = reply.renderSize;
        } catch (error) {
          // The main renderer has just loaded the same project.
          await abandonWorker(error);
        }
      }
      sizeBoundCanvas(renderSize);
      renderKey = key;
    }
    loadedProject = compiled.project;
    loadedEnd = compiled.end;
    if (settled && !sameContent(audioKey, key) && supplier && mixer) {
      supplier.configure(engine.audioEngine, compiled.project);
      await mixer.attach(
        engine.audioEngine,
        compiled.project,
        supplier,
        null,
        onError,
      );
      audioKey = key;
    }
    if (restarts) resumePlayback(stopped);
    return compiled.project;
  }
  const off = editor.subscribe(() => {
    if (editor.generation !== sessionGeneration) {
      sessionGeneration = editor.generation;
      for (const abort of pendingImports)
        abort.abort(
          new EditorError(
            "stale_import",
            "Project changed during import",
            "import",
          ),
        );
      forgetUnidentifiedMedia();
      fileless.clear();
      stopPreview();
      renderKey = null;
      shownTick = null;
      workerSent = new Map();
      workerFonts = null;
      loadedAssets = new Map();
      loadedFonts = null;
      loadedSelection = "";
      previewSelection = new Map();
      previewConformKey = null;
      absentProxies = new Set();
      failedProxies = new Map();
    }
    scheduleSweep();
    scheduleTextReports();
    // Drags change the draft on every pointer move; follow at most once a frame.
    if (engine && !refreshFrame) refreshFrame = nextFrame(refresh);
  });
  const reportedFonts = new WeakMap<
    BridgeRuntime,
    readonly CaptionFontLike[]
  >();
  /** Aborted on dispose, stopping work started for no caller (text reports). */
  const lifetime = new AbortController();
  let textReports = Promise.resolve(),
    textReportsQueued = false;
  /**
   * An SVG's report lists text no font draws (`missing_font`). Import probes with no fonts, so the
   * report is recomputed whenever the SVG or its font stack changes, and `subscribeAssets` hears of
   * changes.
   */
  function scheduleTextReports(): void {
    if (textReportsQueued || disposed) return;
    textReportsQueued = true;
    textReports = textReports
      .then(() => {
        textReportsQueued = false;
        return refreshTextReports();
      })
      .catch(() => {});
  }
  async function refreshTextReports(): Promise<void> {
    const document = editor.document;
    const fonts = fontStackOf(document);
    const stale = Object.values(document.assets)
      .map((asset) => ownerOf(document, asset)?.lease.value)
      .filter(
        (
          runtime,
        ): runtime is BridgeRuntime & {
          provider: ProviderSource;
          report: ExtensionReport;
          file: MediaFile;
        } =>
          Boolean(
            runtime?.provider?.format === "svg" &&
            runtime.report &&
            runtime.file &&
            !sameList(reportedFonts.get(runtime) ?? null, fonts),
          ),
      );
    if (!stale.length) return;
    let changed = false;
    for (const runtime of new Set(stale)) {
      let diagnostics: readonly ExtensionDiagnostic[];
      try {
        diagnostics = (await callExtensions(
          {
            factory: runtimeAssets.extensionsWorkerFactory,
            wasmUrl: extensionWasmUrls(runtimeAssets),
          },
          {
            call: "svg-diagnostics",
            file: runtime.file as Blob & { name?: string },
            provider: runtime.provider,
            resources: runtime.resourceFiles,
            fonts: fonts.map((font) => font.bytes),
          },
          { signal: lifetime.signal, operation: "report" },
        )) as readonly ExtensionDiagnostic[];
        if (disposed) return;
      } catch {
        if (disposed) return;
        // Unreadable now: the report stays and the next change tries again.
        continue;
      }
      reportedFonts.set(runtime, fonts);
      if (
        JSON.stringify(diagnostics) !==
        JSON.stringify(runtime.report.diagnostics)
      ) {
        runtime.report = { ...runtime.report, diagnostics };
        changed = true;
      }
    }
    if (!changed) return;
    previewFonts = null;
    notifyAssets();
    if (engine && offlineFontAssets(editor.draft).length) refreshPreview();
  }
  function forgetUnidentifiedMedia(): void {
    for (const [resourceKey, owner] of owners) {
      const { kind, resourceFiles } = owner.lease.value;
      if (kind === "text") continue;
      if (owner.fingerprint?.content_sha256 && !resourceFiles?.size) continue;
      owners.delete(resourceKey);
      letGo.push(owner);
    }
  }
  let sweepQueued = false;
  /** Releases, after queued preview work, what no reachable document reads. */
  function scheduleSweep(): void {
    if (sweepQueued || disposed) return;
    sweepQueued = true;
    void enqueue(() => {
      sweepQueued = false;
      sweep();
    }).catch((error: unknown) => {
      if (!disposed) onError(error);
    });
  }
  /**
   * Media and proxies stay held while any document the session can return to reads them, so undone
   * imports, relinks and removals come back with their runtime. Text is held only while the
   * document or draft draws it, since authoring recreates it. Leased runtimes (exports, native
   * uploads) stay until released.
   */
  function sweep(): void {
    const media = new Set<string>(),
      hashes = new Set<string>(),
      seen = new Set<EditorDocument["assets"]>();
    for (const document of editor.reachableDocuments()) {
      // Commands that leave assets alone share them, so history is read once per media change.
      if (seen.has(document.assets)) continue;
      seen.add(document.assets);
      for (const asset of Object.values(document.assets)) {
        if (asset.kind !== "text") media.add(key(asset));
        const hash = hashOf(asset);
        if (hash) hashes.add(hash);
      }
    }
    const shown = new Set<string>();
    for (const document of new Set([editor.document, editor.draft]))
      for (const asset of Object.values(document.assets))
        if (asset.kind === "text") shown.add(ownerKey(document, asset));
    for (const [resourceKey, owner] of owners)
      if (!media.has(resourceKey) && !shown.has(resourceKey)) {
        owners.delete(resourceKey);
        letGo.push(owner);
      }
    for (const owner of letGo.splice(0)) {
      analyses.get(owner.lease.value)?.abort();
      owner.lease.release();
    }
    for (const resourceKey of textFailures.keys())
      if (!shown.has(resourceKey)) textFailures.delete(resourceKey);
    for (const [hash, proxy] of proxies)
      if (!hashes.has(hash)) {
        proxies.delete(hash);
        proxy.lease?.release();
      }
  }
  const nextFrame = (fn: () => void): number | ReturnType<typeof setTimeout> =>
    typeof requestAnimationFrame === "function"
      ? requestAnimationFrame(fn)
      : setTimeout(fn, 16);
  function refresh(): void {
    refreshFrame = 0;
    if ((!engine && !recoveryPending && crashedKey === null) || disposed)
      return;
    const current = loadingDocument
      ? loadingDocument === editor.draft
      : engine && sameContent(renderKeyOf(editor.draft), renderKey);
    if (!current) refreshPreview();
  }
  function canPlayOn(project: Project): boolean {
    if (!engine || !playRequest || !hasContent(project)) return false;
    const soundStopped =
      mixer !== null &&
      mixer.supported &&
      mixer.tick === null &&
      stalledAudio === null &&
      engine.audible(playRequest.policy, playRequest.rate);
    const { sample_rate, frame_rate } = project.settings;
    const { settings } = loadedProject;
    return (
      !soundStopped &&
      sample_rate === settings.sample_rate &&
      frame_rate.num === settings.frame_rate.num &&
      frame_rate.den === settings.frame_rate.den
    );
  }
  function resumePlayback(stopped: number): void {
    const resume = playRequest;
    if (!resume) return;
    void Promise.resolve()
      .then(() =>
        disposed || playing || playGeneration !== stopped
          ? undefined
          : play(resume.rate, { loop: resume.loop, policy: resume.policy }),
      )
      .catch(onError);
  }
  // At most one refresh waits, reading the draft when it starts. The render in flight is not
  // cancelled, so a continuous drag keeps showing frames.
  let refreshQueued = false;
  function refreshPreview(): void {
    if (refreshQueued) return;
    refreshQueued = true;
    const requested = playing ? null : tick;
    void enqueue(async () => {
      refreshQueued = false;
      if (playing) return refreshPlayback();
      const at = tick;
      if ((requested ?? at) !== at || !(await previewReady())) return false;
      const project = await loaded();
      return at === tick ? renderAt(at, project) : false;
    }).catch(onError);
  }
  async function refreshPlayback(): Promise<boolean> {
    const generation = playGeneration;
    let project: Project;
    try {
      project = await loaded();
    } catch (error) {
      if (generation === playGeneration) abandonPlayback();
      throw error;
    }
    playbackRequestedTick = null;
    return playing ? false : renderAt(tick, project);
  }
  let previewIssue: string | null = null;
  let previewFonts: {
    readonly project: Project;
    readonly stack: readonly CaptionFontLike[];
    readonly issue: string | null;
  } | null = null;
  /** Sources the last frame showed through the browser's own tone mapping. */
  let degradedShown: readonly string[] = [];
  /** Rebuilding after GPU loss failed; the next render retries. */
  let recoveryPending = false;
  /** The recovery rung to try next while `recoveryPending`. */
  let pendingStep: RecoveryStep | null = null;
  let previewLadder = new GpuRecoveryLadder();
  let previewStep: RecoveryStep | null = null;
  /** All recovery rungs failed; nothing draws until the preview is bound again. */
  let previewUnavailable = false;
  let previewRecoveries = 0;
  let crashedKey: RenderKey | null = null;
  const previewListeners = new Listeners();
  const setPreviewIssue = (issue: string | null): void => {
    if (issue === previewIssue) return;
    previewIssue = issue;
    previewListeners.notify();
  };
  /**
   * Renders the frame at `at`. A composition that cannot draw its output yet keeps the previous
   * frame up with `previewIssue` set, rather than failing.
   */
  async function renderAt(
    at: number,
    project: Project,
    recoveries = 0,
    sought = false,
  ): Promise<boolean> {
    try {
      const rendered = await renderFrame(at, project, recoveries > 0, sought);
      setPreviewIssue(
        degradedShown.length > 0
          ? DEGRADED_PREVIEW_ISSUE
          : (previewFonts?.issue ?? null),
      );
      return rendered;
    } catch (error) {
      if (crashedOn(error)) {
        if (!(await rebuildAfterCrash(error))) return false;
        return renderAt(at, await loaded());
      }
      const deviceLost = engine?.deviceLost === true;
      const failed = classifyDrawError(error, { worker: false, deviceLost });
      if (failed === "composition") {
        setPreviewIssue(errorMessageOf(error));
        return false;
      }
      if (failed === "source") {
        const issue = errorMessageOf(error);
        if (issue === previewIssue) return false;
        setPreviewIssue(issue);
        throw error;
      }
      const lost = failed === "gpu" && (deviceLost || isGpuLoss(error));
      if (
        !lost ||
        !boundCanvas ||
        disposed ||
        recoveries >= MAX_RECOVERIES_PER_FRAME
      )
        throw error;
      // The worker's report travels with its error; the main renderer reads its own.
      const report =
        lossReportOf(error) ??
        engine?.lossReport() ??
        lossReportFromJson(undefined, errorMessageOf(error));
      // Every rebuild draws on a fresh internal canvas, so no rung needs the lost one.
      const step = previewLadder.onLoss(report, {
        kind: "none",
        webgpuAdapter: false,
      });
      previewStep = step;
      recoveredLossAt = report.lostAt ?? Date.now();
      if (!(await recoverPreview(step))) return false;
      return renderAt(at, await loaded(), recoveries + 1);
    }
  }
  let seekInFlight: SeekInFlight | null = null;
  let unfinished = false;
  let shownTick: number | null = null;
  let shownKey: RenderKey | null = null;
  let timesEmptied = 0;
  let timesRefilled = 0;
  let recoveredLossAt = Number.NEGATIVE_INFINITY;
  let stopWatchingCanvases = (): void => {};
  let firstPicturePatienceMs = FIRST_PICTURE_PATIENCE_MS;
  function supersedeSeek(): void {
    const seeking = seekInFlight;
    if (!seeking || seeking.at === tick) return;
    if (!seeking.showsNearest) {
      const left = seeking.since + firstPicturePatienceMs - performance.now();
      if (left > 0) {
        clearTimeout(seeking.outlasted);
        seeking.outlasted = setTimeout(() => {
          if (seekInFlight === seeking) supersedeSeek();
        }, left);
        return;
      }
      firstPicturePatienceMs *= 2;
    }
    seekInFlight = null;
    seeking.stop();
  }
  function stopRendering(): void {
    seekInFlight = null;
    engine?.invalidate();
    if (workerPreview) void workerPreview.cancel().catch(() => {});
  }
  async function renderAsked<T>(render: () => Promise<T>): Promise<T> {
    unfinished = true;
    try {
      return await render();
    } catch (error) {
      unfinished = false;
      throw error;
    }
  }
  function showBitmap(bitmap: ImageBitmap | undefined): void {
    if (!bitmap || !boundCanvas) return;
    (boundCanvas as HTMLCanvasElement)
      .getContext("bitmaprenderer")
      ?.transferFromImageBitmap(bitmap);
    bitmapTransfers += 1;
  }
  async function renderSought<T>(
    at: number,
    stop: () => void,
    render: (nearestShown: () => void) => Promise<T>,
  ): Promise<T> {
    const seeking: SeekInFlight = {
      at,
      since: performance.now(),
      stop,
      showsNearest: false,
    };
    seekInFlight = seeking;
    unfinished = true;
    try {
      return await render(() => {
        seeking.showsNearest = true;
        firstPicturePatienceMs = FIRST_PICTURE_PATIENCE_MS;
        if (seekInFlight === seeking) supersedeSeek();
      });
    } catch (error) {
      if (seekInFlight === seeking) unfinished = false;
      throw error;
    } finally {
      clearTimeout(seeking.outlasted);
      if (seekInFlight === seeking) {
        seekInFlight = null;
        firstPicturePatienceMs = FIRST_PICTURE_PATIENCE_MS;
      }
    }
  }
  function seekWorker(
    preview: WorkerPreview,
    at: number,
    sought: boolean,
    redraw: boolean,
  ): ReturnType<WorkerPreview["seek"]> {
    if (!sought) return renderAsked(() => preview.seek(at, { redraw }));
    const stop = (): void => void preview.cancel().catch(() => {});
    return renderSought(at, stop, (nearestShown) =>
      preview.seek(at, {
        redraw,
        onProvisional: (bitmap) => {
          showBitmap(bitmap);
          nearestShown();
        },
      }),
    );
  }
  async function renderFrame(
    at: number,
    project: Project,
    recovered = false,
    sought = false,
  ): Promise<boolean> {
    if (boundCanvas && "style" in boundCanvas && boundCanvas.style)
      boundCanvas.style.visibility = hasContent(project) ? "visible" : "hidden";
    if (!hasContent(project)) return false;
    const emptied = timesEmptied;
    const redraw = emptied !== timesRefilled;
    if (workerPreview) {
      try {
        const result = await seekWorker(workerPreview, at, sought, redraw);
        if (result.engineDiagnostics)
          workerDiagnostics = result.engineDiagnostics;
        if (result.rendered) {
          unfinished = at !== tick;
          shownTick = at;
          shownKey = renderKey;
          degradedShown = result.degradedSources ?? [];
          timesRefilled = emptied;
        }
        // Unchanged frames come without a bitmap; the canvas still shows them.
        showBitmap(result.bitmap);
        return result.rendered;
      } catch (error) {
        const failed = classifyDrawError(error, { worker: true });
        const givenUp =
          failed === "worker" ||
          failed === "engine" ||
          (recovered && isGpuLoss(error));
        if (!givenUp) throw error;
        // The main renderer has the same project loaded and draws this frame instead.
        await abandonWorker(error);
      }
    }
    if (!engine) return false;
    const renderer = engine;
    const capture = copySurface;
    const draw = (
      onProvisional?: () => Promise<void>,
    ): ReturnType<PreviewEngine["render"]> =>
      renderer.render(at / 120000, {
        generation: renderer.generation,
        context: context(project, library),
        capture,
        redraw,
        ...(onProvisional ? { onProvisional } : {}),
      });
    const {
      rendered,
      unchanged,
      degradedSources = [],
    } = await (sought
      ? renderSought(
          at,
          () => renderer.invalidate(),
          (nearestShown) =>
            draw(async () => {
              if (capture) showBitmap(await createImageBitmap(renderer.canvas));
              nearestShown();
            }),
        )
      : renderAsked(draw));
    if (rendered) {
      unfinished = at !== tick;
      shownTick = at;
      shownKey = renderKey;
      degradedShown = degradedSources;
      timesRefilled = emptied;
    }
    // Unchanged frames were not presented. Copy the frame instead of transferring the canvas:
    // Chrome on macOS crashes the page when an engine WebGL2 canvas gives up its buffer with
    // `transferToImageBitmap`.
    if (rendered && !unchanged && capture && boundCanvas)
      showBitmap(await createImageBitmap(engine.canvas));
    return rendered;
  }
  /** Resizes the bound canvas to the render size if needed. */
  function sizeBoundCanvas(size: readonly [number, number] | null): void {
    if (!boundCanvas || !size) return;
    if (boundCanvas.width !== size[0]) boundCanvas.width = size[0];
    if (boundCanvas.height !== size[1]) boundCanvas.height = size[1];
  }
  function applyTracing(): void {
    if (engine) {
      engine.traceUploads = traceUploads;
      engine.setPassTiming?.(passTiming);
    }
    void workerPreview
      ?.setTracing({ passTiming, traceUploads })
      .catch(() => {});
  }
  /**
   * Gives up the preview worker after `error` (failed start, load or draw). Until the next binding
   * the main renderer, which loads every project the worker does, draws off screen and each frame
   * is copied to the bound surface. `onError` hears once why, unless the worker lost its GPU, which
   * recovers silently and lets a rebuilt preview try a worker again. `starting` is set while a
   * binding makes its worker, which may have failed before there was one to give up.
   */
  async function abandonWorker(
    error: unknown,
    starting = false,
    token = binding,
  ): Promise<void> {
    const failed = workerPreview;
    if (!failed && !starting) return;
    leaveWorker();
    workerSent = new Map();
    workerFonts = null;
    copySurface = true;
    tellIdle();
    await failed?.dispose().catch(() => {});
    if (isGpuLoss(error) || disposed || token !== binding) return;
    workerGivenUp = true;
    const reason =
      error instanceof Error
        ? error.message
        : error == null
          ? ""
          : errorMessageOf(error);
    onError(
      new EditorError(
        "preview_worker_failed",
        `The preview worker failed (${reason || "it did not start"}); the preview renders on the main thread`,
        "preview",
        undefined,
        true,
        { cause: error },
      ),
    );
  }
  async function seek(nextTick: number): Promise<boolean> {
    if (!Number.isSafeInteger(nextTick) || nextTick < 0)
      throw new EditorError(
        "invalid_time",
        "Seek requires non-negative integer ticks",
        "seek",
      );
    if (playing) pause();
    else playGeneration++;
    tick = nextTick;
    supersedeSeek();
    mixer?.stop();
    const requested = tick;
    // Only a newer seek supersedes this; `loaded` reads the draft when the task runs.
    return enqueue(async () => {
      if (requested !== tick) return false;
      if (!(await previewReady())) return false;
      const project = await loaded();
      if (requested !== tick) return false;
      return renderAt(requested, project, 0, true);
    });
  }
  function pause(): void {
    const outdated =
      loadingDocument !== null ||
      (renderKey !== null && shownKey !== renderKey);
    haltPlayback();
    if (seekInFlight?.at === tick) return;
    stopRendering();
    if (unfinished || outdated) refreshPreview();
  }
  function abandonPlayback(): void {
    haltPlayback();
    stopRendering();
  }
  function stopPreview(): void {
    haltPlayback();
    stopRendering();
    unfinished = false;
  }
  function endBinding(): Promise<void> {
    ++binding;
    stopWatchingCanvases();
    stopPreview();
    engine?.stop();
    const worker = workerPreview;
    leaveWorker();
    return worker?.dispose() ?? Promise.resolve();
  }
  function tellIdle(): void {
    engine?.setIdle(!playing && workerPreview === null);
    void workerPreview?.setIdle(!playing).catch(() => {});
  }
  function haltPlayback(): void {
    const played = playing;
    if (played && shownTick !== tick) unfinished = true;
    playing = false;
    if (played) tellIdle();
    playGeneration++;
    if (raf) cancelAnimationFrame(raf);
    raf = 0;
    playClock?.free();
    playClock = null;
    mixer?.stop();
  }
  // An audio start that missed its deadline and has not settled. A context that never resumes
  // (Firefox without usable output) or a stuck worklet would block Play, so video plays silent.
  let stalledAudio: Promise<void> | null = null;
  /**
   * Whether `starting` settled within the deadline. Sound that fails or misses it is reported once
   * and playback goes on silent.
   */
  async function audioStarts(starting: Promise<void>): Promise<boolean> {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const started = await Promise.race<true | false | { error: unknown }>([
      starting.then(
        () => true as const,
        (error: unknown) => ({ error }),
      ),
      new Promise<false>((resolve) => {
        timer = setTimeout(() => resolve(false), AUDIO_START_TIMEOUT_MS);
      }),
    ]).finally(() => {
      if (timer !== undefined) clearTimeout(timer);
    });
    if (started === true) return true;
    if (started) {
      mixer?.stop();
      const reason =
        started.error instanceof Error
          ? started.error.message
          : String(started.error);
      onError(
        new EditorError(
          "audio_unavailable",
          `Audio output could not start (${reason}); playing without sound`,
          "play",
          undefined,
          true,
          { cause: started.error },
        ),
      );
      return false;
    }
    stalledAudio = starting;
    const settle = () => {
      if (stalledAudio === starting) stalledAudio = null;
    };
    starting.then(settle, settle);
    onError(
      new EditorError(
        "audio_unavailable",
        `Audio output did not start within ${AUDIO_START_TIMEOUT_MS / 1000} s; playing without sound`,
        "play",
      ),
    );
    return false;
  }
  async function play(
    rate?: number,
    options?: { loop?: boolean; policy?: PlaybackPolicy },
  ): Promise<void> {
    const started = startPlayback(rate, options);
    const generation = (startingPlay = playGeneration);
    try {
      await started;
    } finally {
      if (startingPlay === generation) startingPlay = null;
    }
  }
  /**
   * Plays from the current time at `rate` (negative plays backwards) under playback `policy`; the
   * engine's clock decides which frame shows when and whether sound plays. Sound that cannot start
   * in time is dropped rather than holding the picture.
   */
  async function startPlayback(
    rate = 1,
    {
      loop = false,
      policy = "drop_video_keep_audio",
    }: { loop?: boolean; policy?: PlaybackPolicy } = {},
  ): Promise<void> {
    if (!Number.isFinite(rate) || rate === 0)
      throw new EditorError(
        "invalid_rate",
        "Rate must be finite and non-zero",
        "play",
      );
    if (!PLAYBACK_POLICIES.includes(policy))
      throw new EditorError(
        "invalid_policy",
        `Unknown playback policy ${policy}`,
        "play",
      );
    haltPlayback();
    stopRendering();
    const generation = playGeneration;
    const playedRange = () => {
      const range = editor.draft.metadata.exportRange;
      return { start: range?.start ?? 0, end: range?.end ?? loadedEnd, loop };
    };
    const frameOf = (at: number): number => {
      const { frame_rate } = loadedProject.settings;
      return frameStart(frameAt(Math.max(0, at), frame_rate), frame_rate);
    };
    let range = playedRange();
    let refused: typeof mixer = null;
    const soundingMixer = () =>
      engine?.audible(policy, rate) && !stalledAudio && mixer !== refused
        ? mixer
        : null;
    let sounding = soundingMixer();
    if (sounding && !(await audioStarts(sounding.resume()))) refused = sounding;
    // Play the compiled projection preview shows, never a project the renderer loaded earlier.
    let project: Project | null = null;
    await enqueue(async () => {
      if (!engine || generation !== playGeneration) return;
      project = await loaded();
      if (!hasContent(project)) return;
      if (generation !== playGeneration) return;
      range = playedRange();
      if (loop && rate > 0 && tick >= range.end) tick = range.start;
      if (loop && rate < 0 && tick <= range.start)
        tick = frameOf(range.end - 1);
      sounding = soundingMixer();
      if (sounding && !(await audioStarts(sounding.start(tick, rate, range)))) {
        sounding.stop();
        sounding = null;
      }
    });
    if (!engine || generation !== playGeneration) return;
    if (!project || !hasContent(project)) {
      pause();
      return;
    }
    playing = true;
    tellIdle();
    playRequest = { rate, loop, policy };
    const clockFrom = (renderer: PreviewEngine, now: number) =>
      (playClock = renderer.playbackClock(
        policy,
        loadedProject.settings.frame_rate,
        rate,
        tick,
        now,
      ));
    let clock = clockFrom(engine, performance.now());
    playbackRequestedTick = null;
    let presented = false;
    let firstFrameSince: number | null = null;
    const firstFrameShown = (now: number, waits: boolean): boolean => {
      const { num, den } = loadedProject.settings.frame_rate;
      const frameMs = (1000 * den) / num / Math.abs(rate);
      firstFrameSince ??= now;
      if (waits && !(presented && playbackRequestedTick === tick)) return false;
      return policy === "offline_exact" || now - firstFrameSince >= frameMs;
    };
    const wrapTo = (at: number, now: number): void => {
      if (!engine) return;
      tick = at;
      clock.free();
      clock = clockFrom(engine, now);
      playbackRequestedTick = null;
      presented = false;
      firstFrameSince = null;
    };
    const step = (now: number): void => {
      if (!playing || disposed || generation !== playGeneration) return;
      const asked = playedRange();
      if (asked.start !== range.start || asked.end !== range.end) {
        range = asked;
        if (
          sounding &&
          !sounding.setRange(range) &&
          (loop || tick < range.end)
        ) {
          haltPlayback();
          resumePlayback(playGeneration);
          return;
        }
      }
      const heard = sounding?.tick ?? undefined;
      const wanted = clock.step(
        now,
        heard,
        sounding?.waiting ?? false,
        presented,
      );
      tick =
        sounding && wanted.tick >= range.end
          ? frameOf(loopedSample(wanted.tick, range))
          : wanted.tick;
      const waits = wanted.waitForFrame;
      wanted.free();
      const aheadOfSound =
        heard === undefined || loop
          ? 0
          : (Math.max(0, -audioOffsetMs) * TICKS_PER_SECOND) / 1000;
      const ended =
        rate > 0 ? tick >= range.end + aheadOfSound : tick <= range.start;
      if (ended && !loop) {
        pause();
        tick = rate > 0 ? frameOf(range.end - 1) : range.start;
        void enqueue(() => renderAt(tick, loadedProject)).catch(onError);
        return;
      }
      if (ended && rate > 0) wrapTo(range.start, now);
      else if (ended) {
        tick = range.start;
        if (firstFrameShown(now, waits)) wrapTo(frameOf(range.end - 1), now);
      } else if (aheadOfSound > 0)
        tick = Math.min(tick, frameOf(range.end - 1));
      // The clock requests frame starts, so each frame is asked for once at any refresh rate. A
      // waiting policy moves on only after the frame is shown; the others drop late frames.
      const due = playbackRequestedTick !== tick;
      if (!due) skippedRequests += 1;
      else if (!renderScheduled) {
        renderScheduled = true;
        playbackRequestedTick = tick;
        if (waits) presented = false;
        const at = tick;
        void enqueue(() =>
          generation !== playGeneration ? false : renderAt(at, loadedProject),
        )
          .then(() => {
            if (playbackRequestedTick === at) presented = true;
          })
          .catch((error: unknown) => {
            abandonPlayback();
            onError(error);
          })
          .finally(() => {
            renderScheduled = false;
          });
      }
      raf = requestAnimationFrame(step);
    };
    raf = requestAnimationFrame(step);
  }
  const visibility = (): void => {
    if (document.hidden) pause();
  };
  /**
   * Makes the preview's renderer, audio and worker for `canvas`, disposing the previous ones. Runs
   * in the render queue. Returns false when a later binding or disposal superseded `token`.
   */
  async function buildPreview(
    canvas: HTMLCanvasElement | OffscreenCanvas,
    token: number,
  ): Promise<boolean> {
    await mixer?.close();
    await supplier?.close();
    await engine?.dispose();
    await sources?.dispose();
    sources = new SourcePixels(library, {
      extensionWasmUrls: extensionWasmUrls(runtimeAssets),
    });
    const { Engine } = await import("./runtime/engine.js");
    const { engineWasmModule } = await import("./runtime/wasm.js");
    // Until a project loads and sets the render size (see `loaded`).
    canvas.width = editor.document.project.settings.width;
    canvas.height = editor.document.project.settings.height;
    boundCanvas = canvas;
    copySurface = false;
    await workerPreview?.dispose();
    leaveWorker();
    workerDiagnostics = null;
    // The main renderer draws on its own canvas and each frame is copied to the bound one, so a
    // renderer rebuilt after GPU loss (or the CPU renderer) needs nothing from the page.
    const copyable = typeof canvas.getContext === "function";
    const useWorker = features.worker.available && copyable;
    const renderer = previewLadder.renderer === "cpu" ? "cpu" : rendererMode;
    const createdEngine = new Engine(
      copyable ? new OffscreenCanvas(canvas.width, canvas.height) : canvas,
      sources,
      library,
      runtimeAssets,
      // In a preview, showing a frame at once matters more than the engine's conversion of it.
      {
        unreadableFrames: "present",
        videoConversion,
        opaqueEngineFrames,
        renderer,
        ...(previewStep?.renderer === "cpu"
          ? { cpuReason: cpuAfterLoss(previewStep.reason) }
          : {}),
      },
    ) as unknown as PreviewEngine;
    engine = createdEngine;
    mixer = new EngineAudioMixer(runtimeAssets, {
      enabled: audio,
      onInterrupted: (state) => {
        if (playing) pause();
        onError(
          new EditorError(
            "audio_unavailable",
            `Audio output was ${state} by the browser or the system; playback paused`,
            "play",
          ),
        );
      },
    });
    mixer.setMasterVolume(monitorVolume);
    mixer.setLatencyOffset(audioOffsetMs);
    if (levelListeners.size > 0) mixer.setLevelsListener(notifyLevels);
    stalledAudio = null;
    supplier = new AudioWindowSupplier(library, { onError });
    let starting: StartingWorker | null = null;
    try {
      if (useWorker && !workerGivenUp && runtimeAssets.workerFactory) {
        await createdEngine.loadWasm();
        starting = startWorker(
          runtimeAssets.workerFactory,
          canvas,
          renderer,
          engineWasmModule(),
        );
      }
      await createdEngine.start();
      createdEngine.setPreviewScale(previewScale);
      createdEngine.setPreviewShutterSamples(previewShutterSamples);
      capabilities = capabilityReport(createdEngine.capabilityReport());
      await registerKeptEffects(createdEngine);
      // The worker posts frames to the same bitmap renderer, so copying stays on either way.
      copySurface = copyable;
      if (starting && runtimeAssets.workerFactory) {
        if (onCpu() && starting.renderer !== "cpu") {
          void starting.preview?.dispose();
          starting = startWorker(
            runtimeAssets.workerFactory,
            canvas,
            "cpu",
            engineWasmModule(),
          );
        }
        // A worker that cannot be made or started leaves the surface to the main renderer.
        try {
          if (!starting.preview) throw starting.failure;
          workerPreview = starting.preview;
          await workerPreview.ready;
          setRangeCacheBytes(
            audio
              ? RANGE_CACHE_BYTES_BESIDE_WORKER
              : RANGE_CACHE_BYTES_BESIDE_WORKER / 2,
          );
          await workerPreview.setPreviewScale(previewScale);
          await workerPreview.setPreviewShutterSamples(previewShutterSamples);
          if (effectDefinitions.size)
            await workerPreview.registerEffects(keptEffects());
        } catch (error) {
          await abandonWorker(error, true, token);
        }
      }
      if (passTiming || traceUploads) applyTracing();
      if (disposed || token !== binding) {
        await createdEngine.dispose();
        engine = null;
        return false;
      }
      renderKey = null;
      shownTick = null;
      workerSent = new Map();
      workerFonts = null;
      loadedAssets = new Map();
      loadedFonts = null;
      tellIdle();
    } catch (error) {
      void starting?.preview?.dispose();
      leaveWorker();
      await createdEngine.dispose();
      engine = null;
      throw error;
    }
    return true;
  }
  function leaveWorker(): void {
    workerPreview = null;
    setRangeCacheBytes(DEFAULT_RANGE_CACHE_BYTES);
  }
  function startWorker(
    workerFactory: () => Worker,
    canvas: HTMLCanvasElement | OffscreenCanvas,
    renderer: StartingWorker["renderer"],
    wasmModule: WebAssembly.Module | null,
  ): StartingWorker {
    try {
      const preview = createWorkerPreview(workerFactory(), {
        runtimeAssets: {
          ...(runtimeAssets.wasmUrl
            ? { wasmUrl: String(runtimeAssets.wasmUrl) }
            : {}),
          extensionModuleUrls: extensionWasmUrls(runtimeAssets),
        },
        ...(wasmModule ? { wasmModule } : {}),
        bitmapOutput: true,
        width: canvas.width,
        height: canvas.height,
        videoConversion,
        opaqueEngineFrames,
        renderer,
        ...(workerRequestTimeoutMs === undefined
          ? {}
          : { requestTimeoutMs: workerRequestTimeoutMs }),
      });
      preview.ready.catch(() => {});
      return { renderer, preview };
    } catch (failure) {
      return { renderer, preview: null, failure };
    }
  }
  /**
   * Recovers a lost GPU (WebGPU device or WebGL context) silently: the preview is rebuilt on fresh
   * internal canvases with the renderer `step` names (the binding's `GpuRecoveryLadder` picks the
   * GPU again after a first external loss, the CPU after a self-caused loss or a second page loss),
   * and the frame is redrawn. A failed rung moves down the ladder; with none left the preview is
   * unavailable for this binding, reported once (`preview_unavailable`).
   *
   * Running playback resumes from the same point, rate, loop and policy once rebuilt, unless a
   * seek, pause or Play came first. Sound that missed its start deadline is not waited for again.
   */
  async function recoverPreview(step: RecoveryStep): Promise<boolean> {
    if (!boundCanvas) return false;
    const token = binding;
    let attempt = step;
    recoveryPending = true;
    pendingStep = step;
    const resume = playing;
    const stalled = stalledAudio;
    stopPreview();
    const stopped = playGeneration;
    for (;;) {
      try {
        if (!(await buildPreview(boundCanvas, token))) {
          recoveryPending = false;
          pendingStep = null;
          return false;
        }
        break;
      } catch (error) {
        if (disposed || token !== binding) {
          recoveryPending = false;
          pendingStep = null;
          return false;
        }
        const next = previewLadder.onRecoveryFailed(attempt, error);
        if (next !== "terminal") {
          attempt = next;
          pendingStep = next;
          previewStep = next;
          continue;
        }
        recoveryPending = false;
        previewUnavailable = true;
        onError(
          new EditorError(
            "preview_unavailable",
            `The GPU was lost and no renderer could be made again (${error instanceof Error ? error.message : String(error)}); bind the preview again to retry`,
            "preview",
            undefined,
            false,
            { cause: error },
          ),
        );
        return false;
      }
    }
    stalledAudio = stalled;
    recoveryPending = false;
    pendingStep = null;
    previewRecoveries += 1;
    if (resume) resumePlayback(stopped);
    return true;
  }
  function crashedOn(error: unknown): boolean {
    return (
      engine !== null &&
      boundCanvas !== null &&
      !disposed &&
      (engine.crashed ||
        classifyDrawError(error, { worker: false }) === "engine")
    );
  }
  async function rebuildAfterCrash(error: unknown): Promise<boolean> {
    if (!boundCanvas) return false;
    const key = renderKey ?? renderKeyOf(editor.draft);
    const again = sameContent(crashedKey, key);
    crashedKey = key;
    const resumes = playing;
    stopPreview();
    const stopped = playGeneration;
    if (!again) {
      if (!(await buildPreview(boundCanvas, binding))) return false;
      if (resumes) resumePlayback(stopped);
      return true;
    }
    await workerPreview?.dispose();
    leaveWorker();
    await engine?.dispose();
    engine = null;
    throw new EditorError(
      "preview_crashed",
      `The preview's engine crashed twice on this project (${errorMessageOf(error)}); it draws again once the project changes or the preview is bound again`,
      "preview",
      undefined,
      true,
      { cause: error },
    );
  }
  /** Whether the main renderer draws on the CPU, where projects drawing runtime effects fail. */
  function onCpu(): boolean {
    return engine?.rendererChoice?.renderer === "cpu";
  }
  /** Drawn runtime effects already reported on the CPU renderer, by `id@version`. */
  const cpuRefusedEffects = new Set<string>();
  function reportCpuEffects(keys: readonly string[]): void {
    for (const key of keys) {
      if (cpuRefusedEffects.has(key)) continue;
      cpuRefusedEffects.add(key);
      onError(
        new EditorError(
          "effect_unavailable",
          `Effect ${key} is not drawn: the preview renders on the CPU (${engine?.rendererChoice?.rendererReason ?? "no GPU"}), which runs no runtime effect`,
          "effects",
          key,
        ),
      );
    }
  }
  /**
   * Effects `registerEffects` kept, by `id@version`, with their JSON text in arrival order. Every
   * renderer the bridge makes registers them.
   */
  const effectDefinitions = new Map<
    string,
    { readonly definition: EffectDefinition; readonly text: string }
  >();
  const keptEffects = (): EffectDefinition[] =>
    [...effectDefinitions.values()].map(({ definition }) => definition);
  function registerEffects(
    definitions: readonly EffectDefinition[],
  ): Promise<void> {
    return enqueue(async () => {
      const added = new Map<
        string,
        { readonly definition: EffectDefinition; readonly text: string }
      >();
      for (const definition of definitions) {
        if (
          typeof definition?.id !== "string" ||
          !Number.isInteger(definition.version)
        )
          throw new EditorError(
            "invalid_effect",
            "An effect definition needs a string id and an integer version",
            "effects",
          );
        const key = `${definition.id}@${definition.version}`;
        const text = JSON.stringify(definition);
        const known = (added.get(key) ?? effectDefinitions.get(key))?.text;
        if (known === text) continue;
        if (known !== undefined)
          throw new EditorError(
            "effect_conflict",
            `Effect ${key} is registered with another definition; a changed effect takes another version`,
            "effects",
            key,
          );
        added.set(key, { definition, text });
      }
      if (!added.size) return;
      const fresh = [...added.values()].map(({ definition }) => definition);
      // The main renderer loads every project the worker does, so both hold every effect.
      if (engine) await engine.registerEffects(fresh);
      if (workerPreview) {
        try {
          await workerPreview.registerEffects(fresh);
        } catch (error) {
          // The main renderer has just registered the same definitions.
          await abandonWorker(error);
        }
      }
      for (const [key, entry] of added) effectDefinitions.set(key, entry);
      // A frame that used one of them failed; redraw it.
      if (engine) refreshPreview();
    });
  }
  /**
   * Registers kept effects on the main renderer `buildPreview` just started, one at a time. One its
   * device refuses (kept unbound, so never compiled) is dropped and reported. A device lost
   * meanwhile drops none, since the next render rebuilds and re-registers.
   */
  async function registerKeptEffects(target: PreviewEngine): Promise<void> {
    const kept = [...effectDefinitions];
    const results = await Promise.allSettled(
      kept.map(([, { definition }]) => target.registerEffects([definition])),
    );
    if (target.deviceLost) return;
    for (const [index, result] of results.entries()) {
      if (result.status === "fulfilled") continue;
      effectDefinitions.delete(kept[index][0]);
      onError(result.reason);
    }
  }
  /** Whether a renderer is ready, rebuilding it first if GPU loss left none. */
  async function previewReady(): Promise<boolean> {
    if (engine) return true;
    if (crashedKey !== null && boundCanvas && !disposed) {
      if (sameContent(crashedKey, renderKeyOf(editor.draft))) return false;
      crashedKey = null;
      return buildPreview(boundCanvas, binding);
    }
    if (
      previewUnavailable ||
      !recoveryPending ||
      !pendingStep ||
      !boundCanvas ||
      disposed
    )
      return false;
    return recoverPreview(pendingStep);
  }
  async function setPreviewScale(scale: number): Promise<void> {
    const next = checkedPreviewScale(scale);
    if (next === previewScale) return;
    previewScale = next;
    await enqueue(async () => {
      if (!engine || disposed) return;
      engine.setPreviewScale(previewScale);
      let size = renderKey === null ? null : engine.previewSize;
      if (size) engine.resize(size[0], size[1]);
      if (workerPreview) {
        try {
          const reply = await workerPreview.setPreviewScale(previewScale);
          if (reply?.renderSize) size = reply.renderSize;
        } catch (error) {
          await abandonWorker(error);
        }
      }
      sizeBoundCanvas(size);
      await renderAt(tick, await loaded());
    });
  }
  async function setPreviewShutterSamples(
    samples: number | null,
  ): Promise<void> {
    const next = checkedPreviewShutterSamples(samples);
    if (next === previewShutterSamples) return;
    previewShutterSamples = next;
    await enqueue(async () => {
      if (!engine || disposed) return;
      engine.setPreviewShutterSamples(previewShutterSamples);
      if (workerPreview) {
        try {
          await workerPreview.setPreviewShutterSamples(previewShutterSamples);
        } catch (error) {
          await abandonWorker(error);
        }
      }
      await renderAt(tick, await loaded());
    });
  }
  async function bindPreview(
    canvas: HTMLCanvasElement | OffscreenCanvas,
  ): Promise<{
    readonly canvas: HTMLCanvasElement | OffscreenCanvas;
    dispose(): Promise<void>;
  }> {
    const ended = endBinding();
    const token = binding;
    await enqueue(async () => {
      await ended;
      if (token !== binding) return;
      recoveryPending = false;
      pendingStep = null;
      previewLadder = new GpuRecoveryLadder();
      previewStep = null;
      previewUnavailable = false;
      crashedKey = null;
      workerGivenUp = false;
      skippedRequests = 0;
      bitmapTransfers = 0;
      stopWatchingCanvases = onCanvasesEmptied((since) => {
        if (!onCpu() && recoveredLossAt >= since) return;
        timesEmptied += 1;
        if (!playing) refreshPreview();
      });
      if (!(await buildPreview(canvas, token))) return;
      if (token === binding && !disposed)
        globalThis.document?.addEventListener("visibilitychange", visibility);
      // The surface is bound; a failing first frame is reported like any later one.
      try {
        await renderAt(tick, await loaded());
      } catch (error) {
        onError(error);
      }
    });
    let released = false;
    return {
      get canvas() {
        return boundCanvas ?? canvas;
      },
      async dispose() {
        if (released) return;
        released = true;
        if (token !== binding) return;
        const ended = endBinding();
        globalThis.document?.removeEventListener(
          "visibilitychange",
          visibility,
        );
        await enqueue(async () => {
          await mixer?.close();
          await supplier?.close();
          await ended;
          await workerPreview?.dispose();
          leaveWorker();
          await engine?.dispose();
          await sources?.dispose();
          engine = null;
          sources = null;
          boundCanvas = null;
          recoveryPending = false;
          pendingStep = null;
          crashedKey = null;
          renderKey = null;
          shownTick = null;
          workerSent = new Map();
          workerFonts = null;
          loadedAssets = new Map();
          loadedFonts = null;
        });
      },
    };
  }
  async function openMedia(
    file: File | RangeFile | MediaReference,
    signal?: AbortSignal,
  ): Promise<MediaFile> {
    return file instanceof Blob ||
      isRangeFile(file) ||
      !("url" in file) ||
      file.url === undefined
      ? (file as File)
      : openMediaReference(file, signal);
  }
  async function openResource(
    name: string,
    given: File | MediaReference,
    signal: AbortSignal,
  ): Promise<MediaFile> {
    const file = await openMedia(given, signal);
    if (file.size > MAX_RESOURCE_BYTES)
      throw new EditorError(
        "too_large",
        `${name} is ${file.size} bytes; a file a document refers to is read up to ${MAX_RESOURCE_BYTES}`,
        "import",
      );
    return file;
  }
  async function nativeBytes(
    file: MediaFile,
  ): Promise<{ readonly blob: Blob } | { readonly path: string }> {
    if (!isRangeFile(file)) return { blob: file };
    const range = file;
    return range.path === undefined
      ? { blob: await range.blob() }
      : { path: range.path };
  }
  async function importFiles(
    files: readonly (File | MediaReference)[],
    {
      contentHash = true,
      thumbnail = true,
      resources = {},
      madeBy,
      ...options
    }: {
      signal?: AbortSignal;
      relinkId?: string;
      contentHash?: boolean;
      thumbnail?: ThumbnailOption;
      resources?: ResourceFiles;
      madeBy?: readonly (SourceMadeBy | null)[];
    } = {},
  ): Promise<{ assetIds: string[] }> {
    resolveThumbnailWidth(thumbnail);
    if (madeBy !== undefined) requireMadeBy(madeBy, files.length);
    const given = Object.entries(resources);
    let opening: Promise<ReadonlyMap<string, MediaFile>> | undefined;
    const openResources = (signal: AbortSignal) =>
      (opening ??= Promise.all(
        given.map(
          async ([name, file]) =>
            [name, await openResource(name, file, signal)] as const,
        ),
      ).then((files) => new Map(files)));
    return importUnits(
      files.map((file, index) => ({
        name: file.name,
        ...(madeBy?.[index] ? { madeBy: madeBy[index] } : {}),
        stage: async (signal) => {
          const opened = await openMedia(file, signal);
          let staged;
          try {
            staged = await mediaAdapter.stage(opened, signal, {
              contentHash,
              thumbnail,
              ...(given.length > 0
                ? { resources: await openResources(signal) }
                : {}),
            });
          } catch (error) {
            if (isRangeFile(opened)) dropRangeBlocks(opened);
            void opening?.then(dropFileBlocks, () => {});
            throw error;
          }
          if ((staged.runtime as BridgeRuntime).kind === "video")
            warmPreview(withoutSignal(opened) as MediaFile);
          return staged;
        },
      })),
      {
        ...options,
        accept: (items) => {
          if (
            given.length === 0 ||
            items.some(
              ({ runtime }) => (runtime as BridgeRuntime).resourceFiles,
            )
          )
            return;
          void opening?.then(dropFileBlocks, () => {});
          throw new EditorError(
            "invalid_resources",
            `resources gives ${given.map(([name]) => name).join(", ")}, but no imported file is an SVG or a Lottie document: only those refer to other files`,
            "import",
          );
        },
      },
    );
  }
  function dropFileBlocks(files: ReadonlyMap<string, MediaFile>): void {
    for (const file of files.values())
      if (isRangeFile(file)) dropRangeBlocks(file);
  }
  function dropFile(file: RangeFile): void {
    dropRangeBlocks(file);
    sources?.dropFile(file);
    void workerPreview?.dropFile(file).catch(() => {});
  }
  function warmPreview(file: File | RangeFile): void {
    if (!isRangeFile(file)) return;
    if (workerPreview) {
      const blocks =
        audio || waveforms ? rangeBlocksOf(file) : takeRangeBlocksOf(file);
      void workerPreview.warmFile(file, { blocks }).catch(() => {});
    } else if (engine) sources?.warmFile(file);
  }
  async function importSequence(
    files: readonly (File | MediaReference)[],
    {
      frameRate,
      missing = "reject",
      signal,
      thumbnail = true,
    }: {
      frameRate?: { readonly num: number; readonly den: number };
      missing?: "reject" | "hold" | "blank";
      signal?: AbortSignal;
      thumbnail?: ThumbnailOption;
    } = {},
  ): Promise<{ assetIds: string[] }> {
    resolveThumbnailWidth(thumbnail);
    const rate = frameRate ?? editor.document.project.settings.frame_rate;
    return importUnits(
      [sequenceUnit(files, { frameRate: rate, missing, thumbnail })],
      { signal },
    );
  }
  async function relinkSequence(
    id: string,
    files: readonly (File | MediaReference)[],
    {
      signal,
      thumbnail = true,
    }: { signal?: AbortSignal; thumbnail?: ThumbnailOption } = {},
  ): Promise<{ assetIds: string[] }> {
    resolveThumbnailWidth(thumbnail);
    const provider = providerOfSource(
      editor.document.project.sources.find((source) => source.id === id),
    );
    if (provider?.format !== "image_sequence")
      throw new EditorError(
        "relink_conflict",
        "Only an image sequence relinks to frames",
        "relink",
        id,
      );
    return importUnits(
      [
        sequenceUnit(files, {
          frameRate: provider.frame_rate,
          missing: provider.missing ?? "reject",
          thumbnail,
          id,
        }),
      ],
      { signal, relinkId: id },
    );
  }
  function sequenceUnit(
    files: readonly (File | MediaReference)[],
    options: {
      readonly frameRate: { readonly num: number; readonly den: number };
      readonly missing: "reject" | "hold" | "blank";
      readonly thumbnail: ThumbnailOption;
      readonly id?: string;
    },
  ): StageUnit {
    if (!mediaAdapter.stageSequence)
      throw new EditorError(
        "unsupported_media",
        "This media adapter cannot import image sequences",
        "import",
      );
    return {
      name: null,
      stage: async (signal) => {
        if (!mediaAdapter.stageSequence)
          throw new EditorError(
            "unsupported_media",
            "This media adapter cannot import image sequences",
            "import",
          );
        return mediaAdapter.stageSequence(
          await Promise.all(files.map((file) => openMedia(file, signal))),
          options,
          signal,
        );
      },
    };
  }
  /**
   * The project an operation started in. `assert` throws once its result no longer belongs there:
   * `signal`'s reason when aborted, `disposed` after the bridge or the session is disposed, and
   * `stale_import` once another project was opened. Call it after the operation's last await,
   * directly before it changes the document.
   */
  function projectScope(signal?: AbortSignal) {
    const generation = editor.generation;
    return {
      assert(operation: string, entityId?: string): void {
        signal?.throwIfAborted();
        if (disposed || editor.disposed)
          throw new EditorError(
            "disposed",
            "Bridge is disposed",
            operation,
            entityId,
          );
        if (editor.generation !== generation)
          throw new EditorError(
            "stale_import",
            "Project changed during import",
            operation,
            entityId,
          );
      },
    };
  }
  /**
   * Stages `units` (at most {@link IMPORT_STAGE_CONCURRENCY} at once) and adds them to the document
   * in order as one undo step. A relink has exactly one unit.
   */
  async function importUnits(
    units: readonly StageUnit[],
    {
      signal,
      relinkId,
      accept,
    }: {
      signal?: AbortSignal;
      relinkId?: string;
      accept?: (items: readonly StagedAsset[]) => void;
    } = {},
  ): Promise<{ assetIds: string[] }> {
    if (disposed)
      throw new EditorError("disposed", "Bridge is disposed", "import");
    const controller = new AbortController(),
      scope = projectScope(controller.signal),
      operation = relinkId ? "relink" : "import";
    pendingImports.add(controller);
    const abort = () => controller.abort(signal?.reason);
    signal?.addEventListener("abort", abort, { once: true });
    if (signal?.aborted) abort();
    // Index `i` is unit `i`'s staged asset; a unit never started leaves its slot empty.
    const staged = new Array<
        (StagedAsset & { readonly name?: string }) | undefined
      >(units.length),
      imported: { asset: AssetDescriptor; lease: Lease<BridgeRuntime> }[] = [],
      commands: Command[] = [];
    try {
      if (relinkId && units.length !== 1)
        throw new EditorError(
          "relink_conflict",
          "Relink accepts exactly one file",
          "relink",
          relinkId,
        );
      // Staged together, committed in order. The first failure stops the rest and is reported as
      // the import's error, not the cancellation the others then see.
      const failed: { error?: unknown; set: boolean } = { set: false };
      let next = 0;
      const stageNext = async (): Promise<void> => {
        while (next < units.length && !failed.set) {
          const index = next++;
          try {
            staged[index] = await raceAbort(
              units[index].stage(controller.signal),
              controller.signal,
              (late) => late.dispose(),
            );
          } catch (error) {
            if (!failed.set) {
              failed.set = true;
              failed.error = error;
            }
            controller.abort(error);
          }
        }
      };
      const limit = Math.max(
        1,
        Math.min(
          IMPORT_STAGE_CONCURRENCY,
          (globalThis.navigator?.hardwareConcurrency ?? 2) - 1,
        ),
      );
      await Promise.all(
        Array.from({ length: Math.min(limit, units.length) }, stageNext),
      );
      if (failed.set) throw failed.error;
      accept?.(staged.filter((item) => item !== undefined));
      // Loaded before the commit loop, which must not await.
      const binding =
        relinkId && staged[0]?.fingerprint ? await decisions() : null;
      for (const [index, unit] of units.entries()) {
        const item = staged[index];
        if (!item) continue;
        const itemRuntime = item.runtime as BridgeRuntime;
        const fileName =
          unit.name ?? item.name ?? itemRuntime.name ?? itemRuntime.id;
        scope.assert(operation);
        const old = relinkId ? editor.document.assets[relinkId] : null;
        const previous = relinkId
          ? editor.document.project.sources.find((s) => s.id === relinkId)
          : undefined;
        if (relinkId && !old)
          throw new EditorError(
            "missing_asset",
            "Unknown relink target",
            "relink",
            relinkId,
          );
        // Equal hashes match whatever else differs. Without hashes, any recorded part that differs
        // means other media.
        const recorded =
          old &&
          (old.fingerprint ??
            (previous as Partial<MediaSource> | undefined)?.fingerprint);
        if (recorded && item.fingerprint && binding) {
          const match = compareFingerprints(
            binding,
            recorded,
            item.fingerprint,
          );
          if (match.kind === "mismatch")
            throw new EditorError(
              "relink_conflict",
              `${fileName} is not the saved media: its ${match.fields
                .map((field) => field.replace(/_/g, " "))
                .join(", ")} differ`,
              "relink",
              relinkId,
            );
        }
        if (old && old.kind !== itemRuntime.kind)
          throw new EditorError(
            "relink_conflict",
            "Media kind differs",
            "relink",
            relinkId,
          );
        const id = relinkId ?? itemRuntime.id;
        // Above every revision issued, since after an undo the next may match an undone relink's.
        const contentRevision = issue(id, (old?.contentRevision ?? -1) + 1);
        // A relink opens as the project chose, not as a fresh import would.
        const provider = (
          relinkId
            ? keepProviderChoices(
                providerOfSource(previous),
                itemRuntime.provider,
                itemRuntime.report,
              )
            : itemRuntime.provider
        ) as ProviderSource | undefined;
        const runtime: BridgeRuntime = {
          ...itemRuntime,
          ...(itemRuntime.file
            ? { file: withoutSignal(itemRuntime.file) as MediaFile }
            : {}),
          ...(itemRuntime.frameFiles
            ? { frameFiles: withoutSignals(itemRuntime.frameFiles) }
            : {}),
          ...(itemRuntime.resourceFiles
            ? { resourceFiles: withoutSignals(itemRuntime.resourceFiles) }
            : {}),
          id,
          ...(provider ? { provider } : {}),
        };
        const authoring = JSON.parse(
          JSON.stringify(item.description),
        ) as Record<string, Json>;
        if (provider && authoring.provider)
          authoring.provider = provider as unknown as Json;
        const asset: AssetDescriptor = {
          id,
          kind: runtime.kind,
          name: old?.name ?? fileName,
          contentRevision,
          missing: false,
          locator: `browser://${id}`,
          ...(item.fingerprint ? { fingerprint: item.fingerprint } : {}),
          authoring,
        };
        let lease: Lease<BridgeRuntime>;
        try {
          // Call as a method, since a staged asset may be a class instance.
          lease = registry.put(id, contentRevision, runtime, () => {
            for (const file of [
              runtime.file,
              ...(runtime.resourceFiles?.values() ?? []),
            ])
              if (isRangeFile(file)) dropFile(file);
            item.dispose();
          });
        } catch (error) {
          if (errorCodeOf(error) !== "resource_budget") throw error;
          throw new EditorError(
            "resource_budget",
            `${fileName} is not imported: this session holds ${registry.limit} imported media files, its resourceLimit. Removed media counts while undo can still reach it`,
            "import",
            id,
            true,
            { cause: error },
          );
        }
        imported.push({ asset, lease });
        const resource: EffectResource | undefined =
          runtime.kind === "lut3d"
            ? { id, kind: "lut3d", locator: asset.locator ?? `browser://${id}` }
            : undefined;
        const {
          fingerprint: _fingerprint,
          provider: _provider,
          ...kept
        } = previous ?? ({} as Partial<MediaSource>);
        const source: MediaSource | undefined =
          runtime.kind !== "font" && runtime.kind !== "lut3d"
            ? ({
                ...kept,
                id,
                kind: runtime.kind === "text" ? "image" : runtime.kind,
                locator: asset.locator ?? `browser://${id}`,
                has_audio: !!runtime.hasAudio,
                color_metadata:
                  kept.color_metadata ?? runtime.colorMetadata ?? null,
                ...(item.fingerprint ? { fingerprint: item.fingerprint } : {}),
                ...(runtime.provider ? { provider: runtime.provider } : {}),
                ...(unit.madeBy ? { made_by: unit.madeBy } : {}),
              } as MediaSource)
            : undefined;
        if (unit.madeBy && !source)
          throw new EditorError(
            "invalid_command",
            `${fileName} becomes no source, so it has no made_by`,
            operation,
            id,
          );
        commands.push({
          type: "asset.put",
          asset,
          ...(resource ? { resource } : {}),
          ...(source ? { source } : {}),
        });
      }
      for (const { asset, lease } of imported)
        owners.set(key(asset), {
          lease,
          revision: asset.contentRevision,
          ...(asset.fingerprint ? { fingerprint: asset.fingerprint } : {}),
        });
      scope.assert(operation);
      const result = editor.dispatch({ type: "transaction", commands });
      if (!result.ok) throw result.error;
      for (const { lease } of imported) analyze(lease.value);
      return { assetIds: imported.map(({ asset }) => asset.id) };
    } catch (error) {
      for (const { asset, lease } of imported) {
        owners.delete(key(asset));
        lease.release();
      }
      for (const item of staged.slice(imported.length)) item?.dispose();
      throw error;
    } finally {
      pendingImports.delete(controller);
      signal?.removeEventListener("abort", abort);
    }
  }
  /** Whether a document the session can return to has media with content hash `hash`. */
  function readsMedia(hash: string): boolean {
    for (const document of editor.reachableDocuments())
      for (const asset of Object.values(document.assets))
        if (hashOf(asset) === hash) return true;
    return false;
  }
  /** The running proxy conversion: `preempt` stops it for an export, `done` settles at its end. */
  let proxyRun: {
    readonly preempt: AbortController;
    readonly done: Promise<void>;
  } | null = null;
  /**
   * Waits until no export or other proxy runs (or `signal` aborts) and takes the turn. `signal`
   * aborts when an export preempts it, and `end()` gives the turn back.
   */
  async function proxyTurn(
    signal?: AbortSignal,
  ): Promise<{ readonly signal: AbortSignal; end(): void }> {
    for (;;) {
      signal?.throwIfAborted();
      if (jobs.size > 0) await settledOrAborted(exportSettled, signal);
      else if (proxyRun) await settledOrAborted(proxyRun.done, signal);
      else break;
    }
    let finish!: () => void;
    const run = {
      preempt: new AbortController(),
      done: new Promise<void>((resolve) => {
        finish = resolve;
      }),
    };
    proxyRun = run;
    return {
      signal: run.preempt.signal,
      end() {
        if (proxyRun === run) proxyRun = null;
        finish();
      },
    };
  }
  function holdTimelineFrames(
    document: EditorDocument,
    project: Project,
    binding: WasmDecisions,
  ) {
    requireShownText(document, project);
    requireShownFonts(document, project, binding, "extract");
    const used = shownSources(project);
    const drawnResources = drawnEffectResources(project);
    refuseDegradedSources(document, project, used, "extract");
    const held: Lease<BridgeRuntime>[] = [];
    const map = new Map<string, BridgeRuntime | null>();
    const fonts: CaptionFontLike[] = [];
    try {
      for (const source of [
        ...project.sources.filter((s) => used.has(s.id)),
        ...(project.effect_resources ?? []).filter((r) =>
          drawnResources.has(r.id),
        ),
      ]) {
        if (drawnByEngine(source)) continue;
        const lease = acquireOwned(document, document.assets[source.id]);
        held.push(lease);
        map.set(source.id, sourceView(document, source.id, lease.value));
      }
      for (const font of heldFonts(document)) {
        const lease = acquireOwned(document, font);
        held.push(lease);
        if (lease.value.bytes)
          fonts.push(lease.value as BridgeRuntime & CaptionFontLike);
      }
      fonts.push(...(runtimeAssets.fonts ?? []));
    } catch (error) {
      held.forEach((lease) => lease.release());
      throw error;
    }
    const effects = keptEffects();
    const lib = { get: (id: string) => map.get(id) ?? null };
    let started: Promise<{
      readonly renderer: PreviewEngine;
      readonly pixels: SourcePixels;
    }> | null = null;
    const start = async () => {
      const { Engine } = await import("./runtime/engine.js");
      const pixels = new SourcePixels(lib, {
        extensionWasmUrls: extensionWasmUrls(runtimeAssets),
        videoDecode: "software",
        maxIdleCursors: 0,
        readAhead: false,
      });
      const { width, height } = project.settings;
      const renderer = new Engine(
        new OffscreenCanvas(width, height),
        pixels,
        lib,
        runtimeAssets,
        { videoConversion: "engine", renderer: "cpu" },
      ) as unknown as PreviewEngine;
      try {
        await renderer.start();
        await renderer.registerEffects(effects, "export");
        renderer.loadProject(project, "export");
        if (renderer.projectRuntimeEffects().length > 0)
          throw new EditorError(
            "unsupported_media",
            "The timeline draws runtime effects, which the renderer that reads timeline frames for an extractor cannot draw",
            "extract",
          );
        renderer.setCaptionFonts(fonts);
        pixels.setOutputSize(width, height);
      } catch (error) {
        await renderer.dispose();
        await pixels.dispose();
        throw error;
      }
      return { renderer, pixels };
    };
    return {
      async frame(time: bigint, width: number, height: number) {
        started ??= start();
        const { renderer } = await started;
        return {
          width,
          height,
          rgba: await renderer.readRgbaAt(time, width, height, {
            context: context(project, lib),
          }),
        };
      },
      async close() {
        held.forEach((lease) => lease.release());
        if (started === null) return;
        const opened = await started.catch(() => null);
        await opened?.renderer.dispose();
        await opened?.pixels.dispose();
      },
    };
  }
  function holdTimelineAudio(document: EditorDocument, project: Project) {
    const used = shownSources(project);
    const held: Lease<BridgeRuntime>[] = [];
    const map = new Map<string, BridgeRuntime | null>();
    try {
      for (const source of project.sources) {
        if (!used.has(source.id)) continue;
        if (source.kind !== "audio" && !hasAudioSource(source)) continue;
        const lease = acquireOwned(document, document.assets[source.id]);
        held.push(lease);
        map.set(source.id, sourceView(document, source.id, lease.value));
      }
    } catch (error) {
      held.forEach((lease) => lease.release());
      throw error;
    }
    const lib = { get: (id: string) => map.get(id) ?? null };
    let started: Promise<{
      readonly engine: WasmCanvasRenderer & { free(): void };
      readonly supplier: AudioWindowSupplier;
      readonly mix: TimelineAudio;
    }> | null = null;
    const start = async () => {
      const undecodable = undecodableAudioOf(document, project, used, map, {});
      if (undecodable.length > 0)
        refuseUndecodableAudio(undecodable, "extract");
      const { WebEffectRegistry } = await loadWasm();
      const engine = WebEffectRegistry.createCpu(
        undefined,
      ) as unknown as WasmCanvasRenderer & { free(): void };
      const supplier = new AudioWindowSupplier(lib);
      try {
        engine.loadProject(JSON.stringify(project));
        supplier.configure(engine, project);
      } catch (error) {
        await supplier.close();
        engine.free();
        throw error;
      }
      const mix = engineTimelineAudio(engine, (startSample, frames, again) =>
        supplier.supply(Number(startSample), frames, { forceSources: again }),
      );
      return { engine, supplier, mix };
    };
    return {
      async mix(
        startSample: bigint,
        frames: number,
        tap?: Parameters<TimelineAudio>[2],
      ) {
        started ??= start();
        const { mix } = await started;
        return mix(startSample, frames, tap);
      },
      async close() {
        held.forEach((lease) => lease.release());
        if (started === null) return;
        const opened = await started.catch(() => null);
        await opened?.supplier.close();
        opened?.engine.free();
      },
    };
  }
  async function runPlugin<
    Run extends Pick<ExtractRun, "input" | "params">,
    Own extends Pick<Extractor | Processor, "describe">,
    Progress,
    Result,
  >(
    runner: PluginRunner<Run, Own, Progress, Result>,
    run: Run,
    {
      plugin,
      own,
      signal,
      onProgress,
    }: {
      readonly plugin: BridgePlugin | undefined;
      readonly own: Own | undefined;
      readonly signal: AbortSignal | undefined;
      readonly onProgress:
        ((progress: PluginLoadProgress | Progress) => void) | undefined;
    },
  ): Promise<{
    readonly result: Result;
    readonly read: ExtractionRead;
    readonly madeFrom: MediaFingerprint | undefined;
  }> {
    if (disposed)
      throw new EditorError("disposed", "Bridge is disposed", runner.operation);
    if ((plugin === undefined) === (own === undefined))
      throw new EditorError(
        "invalid_command",
        runner.refusal,
        runner.operation,
      );
    const timeline = run.input.from === "timeline";
    const binding = timeline ? await decisions() : null;
    if (binding) {
      if (disposed)
        throw new EditorError(
          "disposed",
          "Bridge is disposed",
          runner.operation,
        );
      materializeText(editor.document, binding);
    }
    const { project, read } = editor.extractionProject();
    const document = editor.document;
    const id = run.input.from === "source" ? (run.input.source_id ?? "") : "";
    const file = timeline ? undefined : originalOf(document, id)?.file;
    if (!timeline && !file)
      throw new EditorError(
        "missing_asset",
        "Relink the original to run a plugin over it",
        runner.operation,
        id,
      );
    const pluginDescriptor =
      plugin && "descriptor" in plugin ? plugin.descriptor : undefined;
    const reads = (own?.describe() ?? pluginDescriptor)?.input.media;
    const frames =
      binding && reads !== "audio"
        ? holdTimelineFrames(document, project, binding)
        : null;
    let sound: ReturnType<typeof holdTimelineAudio> | null = null;
    try {
      if (timeline && reads !== "video")
        sound = holdTimelineAudio(document, project);
    } catch (error) {
      void frames?.close();
      throw error;
    }
    const madeFrom = timeline
      ? undefined
      : (project.sources.find((source) => source.id === id)?.fingerprint ??
        document.assets[id]?.fingerprint);
    const job = new PluginRunJob(
      async (aborted) => {
        const loaded: LoadedPlugin | undefined =
          plugin === undefined
            ? undefined
            : isLoadedPlugin(plugin)
              ? plugin
              : await loadPlugin(
                  await loadWasm(),
                  plugin.manifest,
                  plugin.sha256,
                  {
                    ...(plugin.memoryBytes === undefined
                      ? {}
                      : { memoryBytes: plugin.memoryBytes }),
                    ...(plugin.fetch === undefined
                      ? {}
                      : { fetch: plugin.fetch }),
                    ...(plugin.supplied === undefined
                      ? {}
                      : { supplied: plugin.supplied }),
                    ...(onProgress ? { onProgress } : {}),
                    signal: aborted,
                  },
                );
        const params = run.params ?? {};
        if (
          loaded &&
          schemaProblem(loaded.descriptor.params_schema, params) === undefined
        )
          await loaded.prefetch(params, {
            ...(onProgress ? { onProgress } : {}),
            signal: aborted,
          });
        const target = loaded ?? own;
        if (!target)
          throw new EditorError(
            "invalid_command",
            runner.refusal,
            runner.operation,
          );
        const reading = {
          project,
          request: run,
          ...(file ? { media: { [id]: file } } : {}),
          ...(frames
            ? {
                timelineFrame: (time: bigint, width: number, height: number) =>
                  frames.frame(time, width, height),
              }
            : {}),
          ...(sound
            ? {
                timelineAudio: (
                  startSample: bigint,
                  frameCount: number,
                  tap?: Parameters<TimelineAudio>[2],
                ) => sound.mix(startSample, frameCount, tap),
              }
            : {}),
          ...(madeFrom ? { madeFrom } : {}),
          ...(onProgress ? { onProgress } : {}),
          signal: aborted,
        };
        const factory = runtimeAssets.extractWorkerFactory;
        const inWorker: Result | null =
          loaded && typeof factory === "function"
            ? ((await runInWorker(factory, {
                ...reading,
                ...(runtimeAssets.wasmUrl === undefined
                  ? {}
                  : {
                      wasmUrl: new URL(
                        runtimeAssets.wasmUrl,
                        globalThis.location?.href,
                      ).href,
                    }),
                kind: runner.kind,
                plugin: loaded,
              })) as Result | null)
            : null;
        if (inWorker !== null) return { result: inWorker, read, madeFrom };
        const binding = await loadWasm();
        const result = await runner.onPage(
          { ...reading, binding, audioBinding: binding },
          target,
        );
        return { result, read, madeFrom };
      },
      signal,
      runner.operation,
      () => {
        pluginRuns.delete(job);
        void frames?.close();
        void sound?.close();
      },
    );
    pluginRuns.add(job);
    return job.result;
  }
  /**
   * Refuses an export up front when it shows a source imported for a degraded preview: the engine
   * would refuse its first frame, and browser tone mapping must not reach a file.
   */
  function refuseDegradedSources(
    document: EditorDocument,
    project: Project,
    used: ReadonlySet<string>,
    operation = "export",
  ): void {
    const degraded = project.sources
      .filter(
        (source) =>
          used.has(source.id) &&
          originalOf(document, source.id)?.planarDecode === "unavailable",
      )
      .map((source) => document.assets[source.id]?.name ?? source.id);
    if (degraded.length === 0) return;
    const facts: TrackDecodeFacts = {
      kind: "video",
      codec: null,
      softwareDecoder: "none",
    };
    const names = degraded.join(", ");
    throw new EditorError(
      "unsupported_media",
      `This browser cannot ${operation === "export" ? "export" : "read for an extractor"} ${names}: it decodes this HDR video only to frames the engine cannot read, so the preview shows it with the browser's tone mapping. Use the native host.`,
      operation,
      undefined,
      true,
      {
        cause: new PlanarDecodeUnavailableError(
          `${names}: no planar decode in this browser`,
          facts,
        ),
      },
    );
  }
  /**
   * The audible sources an export reads whose audio this browser cannot decode, by the runtime it
   * reads (`map`), as `{ id, name, facts }`. None when the export writes no audio.
   */
  function undecodableAudioOf(
    document: EditorDocument,
    project: Project,
    used: ReadonlySet<string>,
    map: ReadonlyMap<string, BridgeRuntime | null>,
    options: BrowserExportOptions,
  ): UndecodableAudioSource[] {
    if (options.includeAudio === false || options.hostAudio !== undefined)
      return [];
    return project.sources
      .filter(
        (source) =>
          used.has(source.id) &&
          (source.kind === "audio" || hasAudioSource(source)),
      )
      .filter((source) => {
        const runtime = map.get(source.id);
        return (
          runtime?.hasAudio === true &&
          runtime.audioDecodable === false &&
          !runtime.audioBuffer
        );
      })
      .map((source) => ({
        id: source.id,
        name: document.assets[source.id]?.name ?? source.id,
        facts: map.get(source.id)?.audioDecodeFacts ?? null,
      }));
  }
  function refuseUndecodableAudio(
    undecodable: readonly UndecodableAudioSource[],
    operation = "export",
  ): never {
    const [first] = undecodable;
    const names = undecodable.map((source) => source.name).join(", ");
    throw new EditorError(
      "unsupported_media",
      operation === "export"
        ? `This browser cannot decode the sound of ${names}; export with undecodableAudio: "silence" to write them silent, or with the native host`
        : `This browser cannot decode the sound of ${names}, which the timeline plays, so it cannot read the timeline's sound for an extractor. Use the native host.`,
      operation,
      first.id,
      true,
      {
        cause: new DecodeUnavailableError(
          `${first.name}: no audio decoder in this browser`,
          first.facts ?? { kind: "audio", codec: null },
        ),
        details: { sources: undecodable },
      },
    );
  }
  let sweptExports = false;
  /** Settles when the running export does. */
  let exportSettled = Promise.resolve();
  function startExport(options: BrowserExportOptions = {}): ExportJob {
    if (disposed)
      throw new EditorError("disposed", "Bridge is disposed", "export");
    if (!sweptExports) {
      sweptExports = true;
      // Temporary files closed pages left behind, at least a day old and held by no page.
      void import("./runtime/output.js").then(({ sweepStaleExports }) =>
        sweepStaleExports(),
      );
    }
    if (jobs.size)
      throw new EditorError(
        "export_busy",
        "Only one export may run per bridge",
        "export",
      );
    requireExportFrameRate(options.frameRate);
    const videoDecode = options.videoDecode ?? "auto";
    if (videoDecode !== "auto" && videoDecode !== "software")
      throw new EditorError(
        "invalid_video_decode",
        `Export videoDecode must be "auto" or "software"; received ${JSON.stringify(videoDecode)}`,
        "export",
      );
    const exportConversion = checkedVideoConversion(
      options.videoConversion ?? "engine",
      "export",
    );
    const undecodableAudio = options.undecodableAudio ?? "refuse";
    if (undecodableAudio !== "refuse" && undecodableAudio !== "silence")
      throw new EditorError(
        "invalid_undecodable_audio",
        `Export undecodableAudio must be "refuse" or "silence"; received ${JSON.stringify(undecodableAudio)}`,
        "export",
      );
    if (options.video !== undefined && typeof options.video !== "boolean")
      throw new EditorError(
        "invalid_export_video",
        `Export video must be true or false; received ${JSON.stringify(options.video)}`,
        "export",
      );
    const withVideo = options.video !== false;
    if (!withVideo && options.hostAudio !== undefined)
      throw new EditorError(
        "invalid_export_video",
        "An export of the mix alone (video: false) writes the project's own sound and takes no hostAudio",
        "export",
      );
    if (!decisionBinding)
      throw new EditorError(
        "conform_pending",
        "Check the media with conform() before exporting",
        "export",
      );
    materializeText(editor.document, decisionBinding);
    const snapshot = editor.document,
      revision = editor.revision,
      effects = keptEffects();
    const compiled = compileEditorDocument(snapshot);
    if (compiled.diagnostics.length) throw compiled.diagnostics[0];
    requireShownText(snapshot, compiled.project);
    const selection = exportSelection(snapshot, compiled.project, options);
    requireShownFonts(snapshot, compiled.project, decisionBinding, "export");
    const held: Lease<BridgeRuntime>[] = [],
      map = new Map<string, BridgeRuntime | null>(),
      fontStack: CaptionFontLike[] = [];
    const used = shownSources(compiled.project);
    const drawnResources = drawnEffectResources(compiled.project);
    refuseDegradedSources(snapshot, compiled.project, used);
    try {
      for (const source of [
        ...compiled.project.sources.filter((s) => used.has(s.id)),
        ...(compiled.project.effect_resources ?? []).filter((r) =>
          drawnResources.has(r.id),
        ),
      ]) {
        if (drawnByEngine(source)) continue;
        const asset = snapshot.assets[source.id];
        const lease =
          selection.get(source.id)?.media === "proxy"
            ? acquireProxy(hashOf(asset), source.id)
            : acquireOwned(snapshot, asset);
        held.push(lease);
        map.set(source.id, sourceView(snapshot, source.id, lease.value));
      }
      for (const font of heldFonts(snapshot)) {
        const lease = acquireOwned(snapshot, font);
        held.push(lease);
        if (lease.value.bytes)
          fontStack.push(lease.value as BridgeRuntime & CaptionFontLike);
      }
      fontStack.push(...(runtimeAssets.fonts ?? []));
    } catch (error) {
      held.forEach((l) => l.release());
      throw error;
    }
    const silentAudio = undecodableAudioOf(
      snapshot,
      compiled.project,
      used,
      map,
      options,
    );
    if (silentAudio.length > 0 && undecodableAudio !== "silence") {
      held.forEach((l) => l.release());
      refuseUndecodableAudio(silentAudio);
    }
    let fontsReported = false;
    // Narrowed by each attempt once its renderer has loaded the project.
    const retryPolicy: RetryPolicyOptions & {
      cpuRenderer: boolean;
      softwareVideoEncoder?: boolean;
    } = { cpuRenderer: true };
    let cpuReason = withVideo
      ? undefined
      : "the export has no video, so it draws nothing";
    const backend: ExportBackend = {
      // Each attempt builds its own engine, device, decoders and output; nothing failed is reused.
      async run(document, signal, progress, attempt) {
        const { Engine } = await import("./runtime/engine.js");
        const { exportTimeline } = await import("./runtime/exporter.js");
        const { audioFileName, exportAudioTimeline } =
          await import("./runtime/audio-files.js");
        const { openExportOutput } = await import("./runtime/output.js");
        const project = compiled.project,
          lib = { get: (id: string) => map.get(id) ?? null };
        const pixels = new SourcePixels(lib, {
          extensionWasmUrls: extensionWasmUrls(runtimeAssets),
          videoDecode,
          maxIdleCursors: 0,
          readAhead: false,
        });
        // The retry policy picks the renderer: CPU after a self-caused loss or a second page loss.
        if (attempt.renderer === "cpu" && attempt.previous)
          cpuReason ??= cpuAfterLoss(attempt.previous.message);
        const renderer = new Engine(
          new OffscreenCanvas(project.settings.width, project.settings.height),
          pixels,
          lib,
          runtimeAssets,
          {
            videoConversion: exportConversion,
            renderer:
              attempt.renderer === "cpu" || !withVideo ? "cpu" : rendererMode,
            ...(cpuReason === undefined ? {} : { cpuReason }),
          },
        ) as unknown as PreviewEngine;
        const audio = new AudioWindowSupplier(lib);
        try {
          signal.throwIfAborted();
          await renderer.start();
          signal.throwIfAborted();
          await renderer.registerEffects(effects, "export");
          signal.throwIfAborted();
          renderer.loadProject(project, "export");
          // Only an export that draws no runtime effect can move to the CPU renderer.
          retryPolicy.cpuRenderer =
            renderer.projectRuntimeEffects().length === 0;
          const refused = renderer.setCaptionFonts(fontStack);
          // Reported once per job, not per attempt.
          if (!fontsReported) reportRefusedFonts(refused, "export");
          fontsReported = true;
          pixels.setOutputSize(project.settings.width, project.settings.height);
          if (options.hostAudio === undefined)
            audio.configure(renderer.audioEngine, project);
          const range = document.metadata.exportRange ?? {
            start: 0,
            end: compiled.end,
          };
          if (range.end <= range.start)
            throw new EditorError(
              "empty_export",
              "Project has no exportable range",
              "export",
            );
          const settings = project.settings;
          const jobId = attempt.id.replace(/[^\w-]/g, "_");
          const shared = {
            engine: renderer.wasm,
            project,
            doc: {
              settings: {
                width: settings.width,
                height: settings.height,
                fpsNum: settings.frame_rate.num,
                fpsDen: settings.frame_rate.den,
                sampleRate: settings.sample_rate,
              },
            },
            library: lib,
            audioSupplier: audio,
            range: { start: range.start / 120000, end: range.end / 120000 },
            options: attemptOptions(
              options,
              attempt,
              project.settings,
            ) as BrowserExportOptions,
            openStemOutput: ({
              index,
              stem,
              container,
              ...estimate
            }: {
              readonly index: number;
              readonly stem: NonNullable<BrowserExportOptions["stems"]>[number];
              readonly container: NonNullable<
                BrowserExportOptions["container"]
              >;
              readonly durationSeconds: number;
              readonly videoBitrate: number;
              readonly audioBitrate: number;
            }) =>
              openExportOutput({
                jobId: `${jobId}-stem-${index}`,
                name: audioFileName(
                  `${project.name}.${"track" in stem.node ? stem.node.track : stem.node.bus}${stem.tap === "pre_fader" ? ".pre" : ""}`,
                  container,
                ),
                container,
                audioOnly: true,
                target: stem.output,
                ...estimate,
              }),
            signal,
            onProgress: (p: {
              readonly phase: string;
              readonly ratio: number;
              readonly frame?: number;
              readonly frameCount?: number;
              readonly samples?: number;
              readonly sampleCount?: number;
            }) =>
              progress({
                phase:
                  p.phase === "finalizing" || p.phase === "measuring"
                    ? p.phase
                    : "rendering",
                fraction: p.ratio,
                ...(p.phase !== "measuring" || p.sampleCount === undefined
                  ? {}
                  : {
                      samples: {
                        completed: p.samples ?? 0,
                        total: p.sampleCount,
                      },
                    }),
                ...(p.frameCount === undefined
                  ? {}
                  : {
                      frames: {
                        completed: p.frame ?? 0,
                        total: p.frameCount,
                      },
                    }),
              }),
          };
          const { written, output, stems, result } = withVideo
            ? await exportTimeline({
                ...shared,
                openOutput: ({ container, ...estimate }) =>
                  openExportOutput({
                    jobId,
                    name: `${project.name}.${containerPolicy(container).extensions[0]}`,
                    container,
                    target: options.output,
                    ...estimate,
                  }),
                supplyFrame: (seconds) =>
                  renderer.supply(seconds, {
                    context: context(project, lib),
                    signal,
                  }),
                renderFrame: () => renderer.beginExportFrame(),
                sourceTransfer: () => renderer.sourceTransfer,
                videoEncoder: attempt.videoEncoder,
                onSoftwareEncoder: (available) => {
                  retryPolicy.softwareVideoEncoder = available;
                },
              })
            : await exportAudioTimeline({
                ...shared,
                openOutput: ({
                  container,
                  ...estimate
                }: {
                  readonly container: NonNullable<
                    BrowserExportOptions["container"]
                  >;
                  readonly durationSeconds: number;
                  readonly videoBitrate: number;
                  readonly audioBitrate: number;
                }) =>
                  openExportOutput({
                    jobId,
                    name: audioFileName(project.name, container),
                    container,
                    audioOnly: true,
                    target: options.output,
                    ...estimate,
                  }),
              });
          let artifact: Record<string, unknown>;
          try {
            progress({ phase: "publishing", fraction: 0.99 });
            signal.throwIfAborted();
            artifact = await output.finish(written);
          } catch (error) {
            await output.abort(error).catch(() => {});
            for (const stem of stems)
              await releaseArtifact(stem as unknown as ExportArtifact).catch(
                () => {},
              );
            throw error;
          }
          return {
            ...artifact,
            ...(stems.length === 0 ? {} : { stems }),
            media: Object.fromEntries(selection),
            report: {
              ...result,
              videoDecode,
              videoConversion: exportConversion,
              decodeFallbacks: pixels.decodeFallbacks,
              silentAudioSources: silentAudio.map((source) => source.id),
              unmatchedFontFamilies: renderer.unmatchedFontFamilies,
              renderer: renderer.rendererChoice,
            },
          } as unknown as ExportArtifact;
        } catch (error) {
          // Count this loss for the page too; the next attempt's policy reads it.
          if (renderer.deviceLost)
            pageGpuLosses.add(renderer.lossReport()?.lostAt);
          throw error;
        } finally {
          await Promise.allSettled([audio.close()]);
          await Promise.allSettled([renderer.dispose()]);
          await pixels.dispose();
        }
      },
    };
    const job = new ExportJob(
      revision,
      snapshot,
      backend,
      () => {
        held.forEach((l) => l.release());
        jobs.delete(job);
      },
      { retry: retryPolicy },
    );
    jobs.add(job);
    exportSettled = job.result.then(
      () => {},
      () => {},
    );
    // A proxy being made yields the encoder, GPU and memory, and restarts after the export.
    proxyRun?.preempt.abort(
      new DOMException("An export takes the proxy's place", "AbortError"),
    );
    return job;
  }
  /**
   * What an export reads for each source, as the engine selects it: originals unless
   * `options.media` asks for proxies. Refuses before holding anything when the media is not ready.
   */
  function exportSelection(
    snapshot: EditorDocument,
    project: Project,
    options: Pick<BrowserExportOptions, "media">,
  ): Map<string, Selection> {
    if (!decisionBinding)
      throw new EditorError(
        "conform_pending",
        "Check the media with conform() before exporting",
        "export",
      );
    const report = conformProject(
      decisionBinding,
      project,
      catalogOf(snapshot),
      options.media === "proxies" ? "export_proxy" : "export_original",
    );
    if (!report.ready)
      throw new ConformError(report, {
        nameOf: (id) => snapshot.assets[id]?.name,
      });
    return new Map(
      report.sources.map((source) => [source.source_id, source.selection]),
    );
  }
  let disposal: Promise<void> | null = null;
  function dispose(): Promise<void> {
    if (disposal) return disposal;
    disposed = true;
    lifetime.abort();
    disposal = (async () => {
      const ended = endBinding();
      off();
      if (refreshFrame) {
        if (typeof cancelAnimationFrame === "function")
          cancelAnimationFrame(refreshFrame as number);
        else clearTimeout(refreshFrame);
      }
      for (const controller of pendingImports)
        controller.abort(
          new EditorError("disposed", "Bridge is disposed", "import"),
        );
      for (const controller of analyses.values()) controller.abort();
      globalThis.document?.removeEventListener("visibilitychange", visibility);
      await Promise.all([...jobs].map((job) => job.cancel()));
      await Promise.all([...pluginRuns].map((job) => job.cancel()));
      // Its conversion stops on `lifetime`; nothing may write after teardown.
      await proxyRun?.done;
      await ended;
      await queue;
      await mixer?.close();
      await supplier?.close();
      await workerPreview?.dispose();
      leaveWorker();
      await engine?.dispose();
      await sources?.dispose();
      owners.forEach((owner) => owner.lease.release());
      owners.clear();
      proxies.forEach((proxy) => proxy.lease?.release());
      proxies.clear();
      registry.dispose();
      engine = null;
      measurer?.free();
      measurer = null;
      detachOwner();
    })();
    return disposal;
  }
  const detachOwner = editor.own({ dispose });
  return {
    get capabilities() {
      return capabilities;
    },
    bindPreview,
    importFiles,
    relink: (id, file, options) =>
      importFiles([file], { ...options, relinkId: id }),
    importSequence,
    relinkSequence,
    async putProviderSource({ id, name, provider }, { signal, then } = {}) {
      if (providerReadsFile(provider))
        throw new EditorError(
          "unsupported_media",
          "A provider source that reads a file is imported with importFiles",
          "provider",
          id,
        );
      const scope = projectScope(signal);
      let read: ProviderDescribeResult;
      try {
        read = await describeProvider(provider, signal);
      } catch (error) {
        if (errorNameOf(error) === "AbortError") throw error;
        throw new EditorError(
          "unreadable_media",
          errorMessageOf(error),
          "provider",
          id,
        );
      }
      scope.assert("provider", id);
      const assetId = id ?? crypto.randomUUID();
      const descriptor = editor.document.assets[assetId];
      const previous = editor.document.project.sources.find(
        (candidate) => candidate.id === assetId,
      );
      const kind = providerKind(provider);
      const put: Command = {
        type: "asset.put",
        asset: {
          ...(descriptor ?? { contentRevision: 0 }),
          id: assetId,
          kind,
          name: name ?? descriptor?.name ?? provider.format,
          missing: false,
        },
        source: {
          ...previous,
          id: assetId,
          kind,
          locator: "",
          provider,
        },
      };
      const following =
        typeof then === "function"
          ? then({
              assetId,
              width: read.report?.width ?? null,
              height: read.report?.height ?? null,
            })
          : (then ?? []);
      const result = editor.dispatch(
        following.length
          ? { type: "transaction", commands: [put, ...following] }
          : put,
      );
      if (!result.ok) throw result.error;
      const runtime = filelessRuntime(editor.document, assetId);
      if (runtime) describe(runtime, provider, read);
      notifyAssets();
      return { assetId };
    },
    selectAnimation(id, animation) {
      const descriptor = editor.document.assets[id];
      const source = editor.document.project.sources.find(
        (candidate) => candidate.id === id,
      );
      if (
        !descriptor ||
        providerOfSource(source)?.format !== "lottie" ||
        !source
      )
        throw new EditorError(
          "unsupported_media",
          "Only a Lottie source has animations to choose",
          "provider",
          id,
        );
      const items =
        ownerOf(editor.document, descriptor)?.lease.value.report?.items ?? [];
      if (!items.includes(animation))
        throw new EditorError(
          "unsupported_media",
          items.length > 0
            ? `The package has no animation ${animation}; it has ${items.join(", ")}`
            : `The file is not a package, so it has no animation ${animation} to choose`,
          "provider",
          id,
        );
      const provider: ProviderSource = { format: "lottie", animation };
      const result = editor.dispatch({
        type: "asset.put",
        asset: descriptor,
        source: { ...source, provider },
      });
      if (!result.ok) throw result.error;
      notifyAssets();
    },
    setLinearPrimaries(id, primaries) {
      const descriptor = editor.document.assets[id];
      const source = editor.document.project.sources.find(
        (candidate) => candidate.id === id,
      );
      const runtime = descriptor
        ? ownerOf(editor.document, descriptor)?.lease.value
        : undefined;
      const existingProvider = providerOfSource(source);
      if (
        !descriptor ||
        !source ||
        !existingProvider ||
        !runtime?.report?.color
      )
        throw new EditorError(
          "unsupported_media",
          "Only an OpenEXR source has primaries to choose",
          "provider",
          id,
        );
      const rest = { ...(existingProvider as Record<string, unknown>) };
      delete rest.primaries;
      const provider = (
        primaries === null ? rest : { ...rest, primaries }
      ) as ProviderSource;
      const result = editor.dispatch({
        type: "asset.put",
        asset: descriptor,
        source: { ...source, provider },
      });
      if (!result.ok) throw result.error;
      notifyAssets();
    },
    seek,
    play,
    pause,
    startExport,
    async importCaptions(file) {
      if (disposed)
        throw new EditorError("disposed", "Bridge is disposed", "import");
      const scope = projectScope();
      // A larger file holds more cues than a project can, so refuse it unread.
      if (file.size > MAX_CAPTION_FILE_BYTES)
        throw new EditorError(
          "invalid_captions",
          `${file.name} is ${file.size} bytes; a subtitle file is read up to ${MAX_CAPTION_FILE_BYTES}`,
          "import",
        );
      const { parseCaptions } = await loadWasm();
      const text = await readUserText(file);
      let imported: {
        cues: Parameters<typeof captionsAsset>[2];
        skipped: number;
      };
      try {
        imported = JSON.parse(
          parseCaptions(text, /\.vtt$/i.test(file.name) ? "webvtt" : "srt"),
        ) as typeof imported;
      } catch (error) {
        throw new EditorError(
          "invalid_captions",
          `${file.name}: ${error instanceof Error ? error.message : String(error)}`,
          "import",
          undefined,
          true,
          { cause: error },
        );
      }
      scope.assert("import");
      const assetId = crypto.randomUUID();
      const result = editor.dispatch({
        type: "asset.put",
        asset: captionsAsset(assetId, file.name, imported.cues),
      });
      if (!result.ok) throw result.error;
      return { assetId, skipped: imported.skipped };
    },
    async captionFontFamilies() {
      const { fontFamily } = await loadWasm();
      const families: string[] = [];
      for (const font of [
        ...Object.values(editor.document.assets)
          .filter((a) => a.kind === "font")
          .map((a) => previewMedia(editor.draft, a.id))
          .filter((item): item is BridgeRuntime & { bytes: Uint8Array } =>
            Boolean(item?.bytes),
          ),
        ...(runtimeAssets.fonts ?? []),
      ]) {
        const family = fontFamily(font.bytes, font.faceIndex ?? 0);
        if (family && !families.includes(family)) families.push(family);
      }
      return families;
    },
    async measureText(generator) {
      const { measurer, settings } = await draftMeasurer();
      return JSON.parse(
        measurer.measure(
          JSON.stringify(generator),
          settings.width,
          settings.height,
        ),
      ) as TextBounds;
    },
    async measureLayout(generator, time = 0) {
      const { measurer, settings } = await draftMeasurer();
      const { width, height } = settings;
      // Measured at the canvas size, whose pixels its lengths are in.
      return JSON.parse(
        measurer.measureLayout(
          JSON.stringify(generator),
          width,
          height,
          time,
          width,
          height,
        ),
      ) as LayoutBounds;
    },
    conform,
    async applyEdit(request, { then, label, signal } = {}) {
      if (disposed)
        throw new EditorError("disposed", "Bridge is disposed", "edit");
      const { project, read } = editor.editProject();
      const binding = await loadWasm();
      signal?.throwIfAborted();
      if (disposed)
        throw new EditorError("disposed", "Bridge is disposed", "edit");
      const applied = applyEngineEdit(
        binding as unknown as ApplyEditBinding,
        project,
        request,
      );
      const result = editor.applyEdit(applied, { read, request, then, label });
      if (!result.ok) throw result.error;
      return result.value;
    },
    pluginCapabilities() {
      return PLUGIN_CAPABILITIES;
    },
    async extract(run, { plugin, extractor, signal, onProgress } = {}) {
      const { result, read } = await runPlugin(EXTRACTION, run, {
        plugin,
        own: extractor,
        signal,
        onProgress,
      });
      return { result, read };
    },
    async process(run, { plugin, processor, signal, onProgress } = {}) {
      const { from, source_id: id = "" } = run.input;
      const inputName =
        from === "source" ? editor.document.assets[id]?.name : undefined;
      const stem = inputName?.replace(/\.[^.]*$/, "") || "timeline";
      const { result, read, madeFrom } = await runPlugin(PROCESSING, run, {
        plugin,
        own: processor,
        signal,
        onProgress,
      });
      const { sourceMadeBy } = await import("alpha2/process");
      const madeBy = { ...result.madeBy, input_fingerprint: madeFrom ?? null };
      return {
        read,
        outputs: Object.fromEntries(
          Object.entries(result.outputs).map(([name, { blob, ...facts }]) => [
            name,
            {
              ...facts,
              file: new File(
                [blob],
                `${stem}-${name}.${facts.kind === "audio" ? "wav" : "mp4"}`,
                { type: blob.type },
              ),
              madeBy: sourceMadeBy(madeBy, name),
            },
          ]),
        ),
      };
    },
    async generateProxy(id, { signal, longEdge } = {}) {
      if (disposed)
        throw new EditorError("disposed", "Bridge is disposed", "proxy", id);
      const edge = resolveProxyLongEdge(longEdge, id);
      const descriptor = editor.document.assets[id];
      // No single video file for the proxy maker to read.
      const provider = providerOfSource(
        editor.document.project.sources.find((source) => source.id === id),
      );
      if (provider)
        throw new EditorError(
          "unsupported_media",
          "Proxies are made from video files; this source has none",
          "proxy",
          id,
        );
      const runtime = originalOf(editor.document, id);
      const hash = hashOf(descriptor);
      if (!runtime?.file || !hash || !descriptor?.fingerprint)
        throw new EditorError(
          "missing_asset",
          "Relink the original to make its proxy",
          "proxy",
          id,
        );
      if (proxyJobs.has(hash))
        throw new EditorError(
          "proxy_busy",
          "A proxy of this media is being made",
          "proxy",
          id,
        );
      const recorded = descriptor.fingerprint.streams?.video;
      const held = ownerOf(editor.document, descriptor)?.fingerprint;
      const measured =
        held && held.content_sha256 === hash ? held : descriptor.fingerprint;
      const target = proxyTargetSize(
        {
          width: runtime.width ?? recorded?.width ?? Number.NaN,
          height: runtime.height ?? recorded?.height ?? Number.NaN,
        },
        edge,
      );
      const adoptedFits = (): boolean => {
        const adopted = proxies.get(hash);
        if (!adopted) return false;
        const { width, height } = adopted.record;
        const outdated = isOutdated(adopted.record);
        if (!outdated && width === target.width && height === target.height)
          return true;
        if (proxyInUse(hash, adopted))
          throw new EditorError(
            "proxy_in_use",
            `The proxy of ${descriptor.name} ${outdated ? "is outdated" : "has another size"} and is in use, so it cannot be replaced now`,
            "proxy",
            id,
          );
        return false;
      };
      if (adoptedFits()) return;
      // A conversion lives as long as the bridge, not the project: a proxy serves every project
      // with the same media.
      const stop = signal
        ? AbortSignal.any([lifetime.signal, signal])
        : lifetime.signal;
      let hold: ProxyHold | null = null;
      try {
        proxyJobs.set(hash, 0);
        notifyAssets();
        for (;;) {
          // One proxy at a time and none during an export; a starting export preempts it.
          const turn = await proxyTurn(stop);
          const during = AbortSignal.any([stop, turn.signal]);
          let replaced: ProxyEntry | undefined;
          replacingProxies.add(hash);
          try {
            await discovering.get(hash);
            if (
              !proxies.has(hash) &&
              !removingProxies.has(hash) &&
              standsInForOffline(hash)
            )
              await adoptKeptProxy(hash).catch(() => {});
            if (adoptedFits()) break;
            replaced = proxies.get(hash);
            if (replaced) await letGoOfProxy(hash, replaced, during);
            // Notify listeners once per whole percent.
            let percent = 0;
            const found = await proxyStore.generate(runtime.file, measured, {
              signal: during,
              longEdge: edge,
              hold: true,
              onProgress: (fraction: number) => {
                proxyJobs.set(hash, fraction);
                const next = Math.floor(fraction * 100);
                if (next === percent) return;
                percent = next;
                notifyAssets();
              },
            });
            hold = found.hold ?? (await proxyStore.hold(hash));
            if (disposed)
              throw new EditorError(
                "disposed",
                "Bridge is disposed",
                "proxy",
                id,
              );
            // Kept on disk either way; adopted only while a document this session can show has
            // that media.
            if (!readsMedia(hash)) break;
            const adopted = adoptProxy(hash, found, hold);
            hold = null;
            await adopted;
            failedProxies.delete(hash);
            break;
          } catch (error) {
            await hold?.release();
            hold = null;
            if (replaced && !disposed && readsMedia(hash)) {
              if (!removingProxies.has(hash))
                await adoptKeptProxy(hash).catch(() => {});
              if (engine && !playingOrStarting()) refreshPreview();
            }
            if (!turn.signal.aborted || stop.aborted) throw error;
            proxyJobs.set(hash, 0);
            notifyAssets();
          } finally {
            replacingProxies.delete(hash);
            turn.end();
          }
        }
      } finally {
        void hold?.release();
        proxyJobs.delete(hash);
        notifyAssets();
      }
      // The next load asks the engine again. Playback reads only online sources, so leave it alone.
      if (engine && !playing) refreshPreview();
    },
    setPreviewOutput(target) {
      const next = target
        ? { compositionId: target.compositionId, nodeId: target.nodeId }
        : null;
      if (JSON.stringify(next) === JSON.stringify(previewOutput)) return;
      previewOutput = next;
      renderKey = null;
      if (engine) refreshPreview();
    },
    get previewOutput() {
      return previewOutput;
    },
    setPreviewMedia(media) {
      if (media !== "original" && media !== "proxies")
        throw Error("Preview media must be original or proxies");
      if (media === preferredPreviewMedia) return;
      preferredPreviewMedia = media;
      renderKey = null;
      if (engine) refreshPreview();
    },
    get previewMedia() {
      return preferredPreviewMedia;
    },
    hasOriginal: (id) => !!originalOf(editor.document, id),
    async videoEncoders({ videoQuality } = {}) {
      await decisions();
      const { probeEncoders } = await import("./runtime/exporter.js");
      const { width, height, frame_rate } = editor.document.project.settings;
      return probeEncoders(width, height, {
        frameRate: frame_rate,
        videoQuality,
      });
    },
    proxyStatus(id) {
      const descriptor = editor.document.assets[id];
      const hash = hashOf(descriptor);
      const record = hash ? proxies.get(hash)?.record : undefined;
      const outdated = record !== undefined && isOutdated(record);
      return {
        available: record !== undefined && !outdated,
        outdated,
        generating: hash ? (proxyJobs.get(hash) ?? null) : null,
        reading: previewSelection.get(id)?.media ?? "original",
      };
    },
    listProxies: () => proxyStore.list(),
    async removeProxies(hashes) {
      const wanted = new Set(hashes);
      for (const hash of wanted)
        removingProxies.set(hash, (removingProxies.get(hash) ?? 0) + 1);
      try {
        await Promise.allSettled(
          [...wanted].map(async (hash) => {
            await discovering.get(hash);
            await adopting.get(hash);
          }),
        );
        const read = [...wanted].some(previewReadsProxy);
        const unlocked: Promise<void>[] = [];
        for (const hash of wanted) {
          failedProxies.delete(hash);
          const proxy = proxies.get(hash);
          if (!proxy) continue;
          proxies.delete(hash);
          proxy.lease?.release();
          if (proxy.unlocked) unlocked.push(Promise.resolve(proxy.unlocked));
        }
        await Promise.all(unlocked);
        notifyAssets();
        if (read) {
          renderKey = null;
          if (engine) {
            refreshPreview();
            await queue;
          }
        }
        return await proxyStore.remove([...wanted]);
      } finally {
        for (const hash of wanted) {
          const left = removingProxies.get(hash)! - 1;
          if (left > 0) removingProxies.set(hash, left);
          else removingProxies.delete(hash);
        }
        notifyAssets();
      }
    },
    async nativeAssets(snapshot = editor.document, options = {}) {
      const compiled = compileEditorDocument(snapshot);
      if (compiled.diagnostics.length) throw compiled.diagnostics[0];
      await discoverProxies(snapshot, options.media === "proxies");
      if (offlineFontAssets(snapshot).length) await textReports;
      const binding = await decisions();
      // Leased after the waits and before the next await, so no release can come between.
      materializeText(snapshot, binding);
      requireShownText(snapshot, compiled.project);
      const selection = exportSelection(snapshot, compiled.project, options);
      requireShownFonts(snapshot, compiled.project, binding, "native");
      const used = shownSources(compiled.project);
      for (const resource of compiled.project.effect_resources ?? [])
        used.add(resource.id);
      const held: Lease<BridgeRuntime>[] = [];
      try {
        const result: NativeAsset[] = [];
        const fonts = new Set(heldFonts(snapshot));
        for (const asset of Object.values(snapshot.assets)) {
          // A source that reads no file goes to the host in the project alone.
          if (
            drawnByEngine(asset) ||
            filelessRuntime(snapshot, asset.id) ||
            (asset.kind === "font" ? !fonts.has(asset) : !used.has(asset.id))
          )
            continue;
          const proxied = selection.get(asset.id)?.media === "proxy";
          const lease = proxied
            ? acquireProxy(hashOf(asset), asset.id)
            : acquireOwned(snapshot, asset);
          held.push(lease);
          const runtime = lease.value;
          // An image sequence uploads each frame file under its locator.
          if (!proxied && runtime.frameFiles) {
            for (const [locator, file] of runtime.frameFiles)
              result.push({
                id: `${asset.id}:${result.length}`,
                kind: "frames",
                ...(await nativeBytes(file)),
                name: file.name,
                locator,
              });
            continue;
          }
          if (proxied) {
            const hash = hashOf(asset);
            const proxy = hash ? proxies.get(hash) : undefined;
            if (!proxy || !runtime.file)
              throw Error(`Missing native proxy: ${asset.name}`);
            result.push({
              id: asset.id,
              kind: "proxies",
              ...(await nativeBytes(runtime.file)),
              name: `${asset.id}.proxy.mp4`,
              madeFrom: proxy.record.made_from,
            });
            continue;
          }
          for (const [locator, file] of runtime.resourceFiles ?? [])
            result.push({
              id: asset.id,
              kind: "resources",
              ...(await nativeBytes(file)),
              name: file.name,
              locator,
            });
          const kind =
            asset.kind === "font"
              ? ("caption-fonts" as const)
              : asset.kind === "lut3d"
                ? ("effect-assets" as const)
                : ("assets" as const);
          if (runtime.file && isRangeFile(runtime.file)) {
            result.push({
              id: asset.id,
              kind,
              ...(await nativeBytes(runtime.file)),
              name: asset.name,
            });
            continue;
          }
          let blob: Blob | undefined = runtime.file;
          if (asset.kind === "font" && runtime.bytes)
            blob = new Blob([runtime.bytes as BlobPart]);
          if (asset.kind === "lut3d" && typeof runtime.text === "string")
            blob = new Blob([runtime.text]);
          if (asset.kind === "text" && runtime.raster) {
            const raster = runtime.raster;
            const rgba = new Uint8ClampedArray(raster.rgba8);
            for (let i = 0; i < rgba.length; i += 4)
              if (rgba[i + 3]) {
                const factor = 255 / rgba[i + 3];
                rgba[i] *= factor;
                rgba[i + 1] *= factor;
                rgba[i + 2] *= factor;
              }
            const canvas = new OffscreenCanvas(
              snapshot.project.settings.width,
              snapshot.project.settings.height,
            );
            const canvasContext = canvas.getContext("2d");
            if (!canvasContext)
              throw new Error("2D offscreen canvas context unavailable");
            canvasContext.putImageData(
              new ImageData(rgba, raster.texture.width, raster.texture.height),
              Math.round((canvas.width - raster.texture.width) / 2),
              Math.round((canvas.height - raster.texture.height) / 2),
            );
            blob = await canvas.convertToBlob({ type: "image/png" });
          }
          if (!blob) throw Error(`Missing native bytes: ${asset.name}`);
          result.push({
            id: asset.id,
            kind,
            blob,
            name: asset.kind === "text" ? "text.png" : asset.name,
          });
        }
        result.push(
          ...(runtimeAssets.fonts ?? []).map((font) => ({
            id: font.id,
            kind: "caption-fonts" as const,
            blob: new Blob([font.bytes as BlobPart]),
            name: `${font.name}.ttf`,
          })),
        );
        return result;
      } finally {
        held.forEach((lease) => lease.release());
      }
    },
    dispose,
    setMonitorVolume(value) {
      if (!Number.isFinite(value) || value < 0 || value > 1)
        throw Error("Monitor volume must be between 0 and 1");
      // Bridge-wide: each preview binding's mixer starts at it.
      monitorVolume = value;
      mixer?.setMasterVolume(value);
    },
    get monitorVolume() {
      return monitorVolume;
    },
    setAudioOffset(ms) {
      if (!Number.isFinite(ms) || Math.abs(ms) > 2000)
        throw Error("Audio offset must be between -2000 and 2000 ms");
      audioOffsetMs = ms;
      mixer?.setLatencyOffset(ms);
    },
    get audioOffsetMs() {
      return audioOffsetMs;
    },
    setTraceUploads(value) {
      traceUploads = value === true;
      applyTracing();
    },
    setPassTiming(enabled) {
      passTiming = enabled === true;
      applyTracing();
    },
    get previewScale() {
      return previewScale;
    },
    setPreviewScale,
    get previewShutterSamples() {
      return previewShutterSamples;
    },
    setPreviewShutterSamples,
    get diagnostics() {
      // The renderer that draws; in worker mode the main-thread one does not.
      const snapshot = workerPreview
        ? workerDiagnostics
        : (engine?.lastDiagnostics ?? null);
      if (!snapshot) return null;
      const host =
        typeof snapshot.host === "object" && snapshot.host !== null
          ? (snapshot.host as Record<string, unknown>)
          : {};
      return {
        ...snapshot,
        host: {
          ...host,
          skippedRequests,
          bitmapTransfers,
          previewScale,
          previewShutterSamples,
          audioLatencySource: mixer?.latencySource ?? null,
        },
      };
    },
    get tick() {
      return tick;
    },
    get playing() {
      return playing;
    },
    get previewBackend() {
      return !engine ? "unbound" : workerPreview ? "worker" : "main-thread";
    },
    get previewRecoveries() {
      return previewRecoveries;
    },
    get resourceCount() {
      return registry.size;
    },
    subscribeAssets(listener) {
      return assetListeners.add(listener);
    },
    subscribeAudioLevels(listener) {
      const unsubscribe = levelListeners.add(listener);
      mixer?.setLevelsListener(notifyLevels);
      return () => {
        unsubscribe();
        if (levelListeners.size === 0) mixer?.setLevelsListener(null);
      };
    },
    get previewIssue() {
      return previewIssue;
    },
    subscribePreview(listener) {
      return previewListeners.add(listener);
    },
    get catalog() {
      return engine?.catalog ?? null;
    },
    registerEffects,
    // A source's own media while online, whichever one preview reads, so the size, file and peaks
    // come from the original.
    getAsset: (id) =>
      (preferredPreviewMedia === "proxies" &&
        sourceView(editor.draft, id, originalOf(editor.draft, id))) ||
      previewMedia(editor.draft, id),
  };
}

function namedAudioStreams(project: Project): (readonly [string, number])[] {
  return project.timeline.tracks
    .flatMap(({ clips = [] }) => clips)
    .flatMap(({ source_id, audio }) =>
      typeof audio?.stream === "number"
        ? [[source_id, audio.stream] as const]
        : [],
    );
}

function providerOfSource(
  source: Project["sources"][number] | undefined,
): ProviderSource | undefined {
  if (!source || !("provider" in source)) return undefined;
  return (source as { readonly provider?: ProviderSource }).provider;
}

function hasAudioSource(source: Project["sources"][number]): boolean {
  return (
    "has_audio" in source &&
    (source as { readonly has_audio?: boolean }).has_audio === true
  );
}

function foldedFamily(name: string): string {
  return name.trim().normalize("NFC").toLowerCase();
}
function recordedFamilies({ authoring }: AssetDescriptor): readonly string[] {
  const families =
    typeof authoring === "object" &&
    authoring !== null &&
    "families" in authoring
      ? authoring.families
      : undefined;
  return Array.isArray(families)
    ? families.filter((name): name is string => typeof name === "string")
    : [];
}
function textAuthoringOf(asset: AssetDescriptor): unknown {
  const authoring = asset.authoring;
  if (
    typeof authoring !== "object" ||
    authoring === null ||
    Array.isArray(authoring) ||
    !("text" in authoring)
  )
    return undefined;
  return (authoring as Record<string, unknown>).text;
}

function isLoadedPlugin(plugin: BridgePlugin): plugin is LoadedPlugin {
  return "extractor" in plugin && typeof plugin.extractor === "function";
}

function requireMadeBy(
  madeBy: readonly (SourceMadeBy | null)[],
  files: number,
): void {
  if (madeBy.length !== files)
    throw new EditorError(
      "invalid_command",
      `madeBy has ${madeBy.length} entries for ${files} files`,
      "import",
    );
  const invalid = madeBy.findIndex(
    (entry) => entry != null && !validSourceMadeBy(entry),
  );
  if (invalid !== -1)
    throw new EditorError(
      "invalid_command",
      `madeBy[${invalid}] is no valid made_by of a source`,
      "import",
    );
}

function errorCodeOf(error: unknown): unknown {
  if (typeof error !== "object" || error === null || !("code" in error))
    return undefined;
  return (error as { code?: unknown }).code;
}

function errorNameOf(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null || !("name" in error))
    return undefined;
  const name = (error as { name?: unknown }).name;
  return typeof name === "string" ? name : undefined;
}

function lossReportOf(error: unknown): GpuLossReport | undefined {
  if (typeof error !== "object" || error === null || !("lossReport" in error))
    return undefined;
  return (error as { lossReport?: GpuLossReport }).lossReport;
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

function errorMessageOr(error: unknown, fallback: string): string {
  if (
    typeof error === "object" &&
    error !== null &&
    "message" in error &&
    (error as { message?: unknown }).message !== undefined
  )
    return String((error as { message?: unknown }).message);
  return fallback;
}

/** `scale` checked as a preview resolution scale: finite, above 0 and at most 8. */
function checkedPreviewScale(scale: number): number {
  if (typeof scale !== "number" || !(scale > 0 && scale <= 8))
    throw new EditorError(
      "invalid_preview_scale",
      "The preview scale must be a number above 0 and at most 8",
      "preview",
    );
  return scale;
}

function checkedPreviewShutterSamples(samples: number | null): number | null {
  if (
    samples !== null &&
    !(Number.isInteger(samples) && samples >= 0 && samples <= 64)
  )
    throw new EditorError(
      "invalid_preview_shutter_samples",
      "The preview shutter samples must be null or an integer from 0 to 64",
      "preview",
    );
  return samples;
}

function checkedVideoConversion(
  value: unknown,
  operation: string,
): "engine" | "browser" {
  if (value !== "engine" && value !== "browser")
    throw new EditorError(
      "invalid_video_conversion",
      `videoConversion must be "engine" or "browser"; received ${JSON.stringify(value)}`,
      operation,
    );
  return value;
}

function sameContent(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (Array.isArray(a) && Array.isArray(b))
    return (
      a.length === b.length &&
      a.every((item, index) => sameContent(item, b[index]))
    );
  if (!isPlainObject(a) || !isPlainObject(b)) return false;
  const names = Object.keys(a);
  return (
    names.length === Object.keys(b).length &&
    names.every((name) => name in b && sameContent(a[name], b[name]))
  );
}

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** Mirrors `MediaSource::is_host_supplied`, negated. */
function drawnByEngine(source: { readonly kind: string }): boolean {
  return (
    source.kind === "generated" ||
    source.kind === "composition" ||
    source.kind === "adjustment"
  );
}

function settledOrAborted(
  promise: Promise<void>,
  signal?: AbortSignal,
): Promise<void> {
  if (!signal) return promise;
  return new Promise((resolve, reject) => {
    const abort = () => {
      // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors -- forwards AbortSignal.reason verbatim
      reject(signal.reason ?? new DOMException("Aborted", "AbortError"));
    };
    if (signal.aborted) {
      abort();
      return;
    }
    signal.addEventListener("abort", abort, { once: true });
    promise.then(
      () => {
        signal.removeEventListener("abort", abort);
        resolve();
      },
      (error: unknown) => {
        signal.removeEventListener("abort", abort);
        // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors -- forwards settled rejection verbatim
        reject(error);
      },
    );
  });
}
