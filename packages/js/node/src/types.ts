import type {
  AssetCatalog,
  ConformReport,
  MediaPurpose,
  Selection,
} from "alpha2/assets";
import type { CapabilityReport } from "alpha2";
import type { DiagnoseOptions } from "alpha2/diagnostics";
import type { BuiltinEffectCatalog, EffectDefinition } from "alpha2/effects";
import type {
  FrameRate,
  MadeByPlugin,
  MediaFingerprint,
  Project,
} from "alpha2/project";

import type { ExtractProgress, ExtractRun } from "./extract.js";
import type { ProgressPhase } from "./protocol.js";

/** Where to find `alpha2-host`; see {@link resolveHostBinary}. */
export interface ResolveHostBinaryOptions {
  /** Exact binary path. Takes precedence over every discovery mechanism. */
  readonly hostPath?: string;
  /** Electron's `process.resourcesPath`, injectable for non-Electron callers. */
  readonly resourcesPath?: string;
  /** Base directory for relative explicit paths. Defaults to `process.cwd()`. */
  readonly cwd?: string;
  /**
   * The cache `installHost` installs into. Defaults to {@link hostCacheDirectory}. A client's hosts
   * get it as `ALPHA2_HOST_CACHE_DIR`, so they find an OpenH264 installed there.
   */
  readonly cacheDirectory?: string;
}

/** Options of an {@link Alpha2NodeClient}. */
export interface Alpha2NodeOptions extends ResolveHostBinaryOptions {
  /** Most host processes the client runs at once, each running one request. Defaults to one. */
  readonly concurrency?: number;
  /**
   * Video decode path for every request. Unset uses the host default, "auto".
   * "hardware-required" fails instead of decoding a frame on the CPU.
   */
  readonly videoDecode?: VideoDecodeMode;
  /**
   * Renderer for every request. Unset uses `ALPHA2_RENDERER`, else `auto`, which picks a hardware
   * GPU or the CPU renderer but never a software GPU adapter. `gpu` takes a hardware adapter, or a
   * software one only when `ALPHA2_GPU_ADAPTER` pins it, and fails with `GPU_INIT_FAILED`
   * otherwise. `cpu` opens no graphics driver.
   */
  readonly renderer?: RendererMode;
  /**
   * Milliseconds a started host has to report that it is ready. Defaults to 30000; `Infinity`
   * waits forever. On timeout the host is killed and the request fails with `HOST_START_TIMEOUT`.
   * Values not above zero are `INVALID_INPUT`.
   */
  readonly hostStartTimeoutMs?: number;
  /**
   * Milliseconds an `extract` waits for the client to answer a step before it fails with
   * `EXTRACTOR_TIMEOUT`, passed to each host as `serve` flag `--extract-step-timeout`. Unset uses
   * the host's default; `Infinity` waits forever. Values that are not a positive safe integer or
   * `Infinity` are `INVALID_INPUT`.
   */
  readonly extractStepTimeoutMs?: number;
  /**
   * What this client's hosts allow plugins, passed to each as `serve` flags. Unset passes no flag:
   * the host then reads no manifest, neither a local one nor over the network, so running a plugin
   * takes `root` or `origins`.
   */
  readonly plugins?: PluginHostPolicy;
  /**
   * Where this client's hosts may read `https:` media URLs from, passed to each as `serve` flags.
   * Unset passes no flag: no URL is read.
   */
  readonly remoteMedia?: RemoteMediaPolicy;
  /**
   * Where this client's hosts read documents (SVG, PDF, Lottie, LaTeX) and font files, passed to
   * each as `serve` flags. Unset passes no flag: the host reads them in reader processes.
   */
  readonly readers?: ReaderHostPolicy;
}

/** The reader policy of a client's hosts, as the host protocol's Readers section describes. */
export interface ReaderHostPolicy {
  /**
   * `process` (the host's default) reads documents and fonts in processes of their own, so a crash
   * or a hang fails the request and not the host; `in-process`, inside the host.
   */
  readonly isolation?: "process" | "in-process";
  /**
   * Most bytes one reader may use before its request fails with `RESOURCE_LIMIT`, a safe integer
   * from 64 MiB. Unset uses the host's default, 2 GiB or half of the machine's memory when that is
   * less.
   */
  readonly memoryLimitBytes?: number;
  /**
   * Milliseconds one call into a reader may take before its request fails with `RESOURCE_LIMIT`, a
   * positive safe integer. Unset uses the host's default, 30000.
   */
  readonly callTimeoutMs?: number;
}

/** The remote media policy of a client's hosts, as the host protocol's Remote media describes. */
export interface RemoteMediaPolicy {
  /**
   * `"none"` (the host's default) reads no media URL; a list of `https://host[:port]` origins
   * allows media URLs, and redirects, only there.
   */
  readonly origins?: "none" | readonly string[];
  /**
   * `refuse` (the host's default) connects to no address that is not global unicast (loopback,
   * private, link-local and the like); `allow` connects to any.
   */
  readonly privateAddresses?: "refuse" | "allow";
}

/** Whether a remote original whose project records `content_sha256` is read whole and hashed. */
export type RemoteContentHash = "skip" | "verify";

/** The plugin policy of a client's hosts, as the host protocol's Plugins section describes. */
export interface PluginHostPolicy {
  /**
   * `off` runs no plugin, `wasm` (the default) only wasm artifacts, `native` also a native artifact
   * for a request that sets `allowNative`.
   */
  readonly mode?: "off" | "wasm" | "native";
  /**
   * `"none"` (the host's default) fetches nothing over the network; `"manifest"` allows a manifest
   * from any `https:` origin, with its files and redirects on that origin; a list of
   * `https://host[:port]` origins allows manifests, files and redirects only there.
   */
  readonly origins?: "none" | "manifest" | readonly string[];
  /**
   * `"none"` (the host's default) reads no local manifest, `"any"` reads one anywhere, and a
   * directory, resolved against `cwd` when relative, only those under it.
   */
  readonly root?: string;
  /**
   * Where a native artifact runs: `process` (the host's default), a worker process per run, so a
   * crash or a hang fails the request and not the host; `in-process`, inside the host.
   */
  readonly isolation?: "process" | "in-process";
  /**
   * Where files a request supplies for resource slots may lie: `"none"` (the host's default), no
   * request fills a slot; `"any"`, anywhere; or a directory, resolved against `cwd` when relative.
   */
  readonly resourceRoot?: string;
  /**
   * Host-level GPU policy for native plugins: `"auto"` (the host's default), `"off"` to deny GPU
   * access, or `"force"` to prefer GPU execution when hardware is available.
   */
  readonly gpu?: "auto" | "off" | "force";
  /**
   * Whether isolated native plugin workers are reused across runs. Defaults to `true` on
   * multi-request hosts; `false` disposes each worker after its run.
   */
  readonly warmWorkers?: boolean;
  /**
   * Milliseconds one call into a wasm plugin or an isolated native plugin may run before it fails
   * with `PLUGIN_LIMIT`, a positive safe integer. Unset uses the host's default.
   */
  readonly callTimeoutMs?: number;
  /**
   * Most bytes a wasm plugin's memory may grow to before it fails with `PLUGIN_LIMIT`, from 1 to
   * 2 GiB. Unset uses the host's default.
   */
  readonly memoryLimitBytes?: number;
  /**
   * `refuse` (the host's default) fetches plugin files from no address that is not global unicast
   * (loopback, private, link-local and the like); `allow` from any.
   */
  readonly privateAddresses?: "refuse" | "allow";
}

/** Video decode path requested from the native host. */
export type VideoDecodeMode = "software" | "auto" | "hardware-required";

/** Renderer requested from the native host; see {@link Alpha2NodeOptions.renderer}. */
export type RendererMode = "auto" | "gpu" | "cpu";

/** Engine quality levels; the host resolves each to a bitrate for the codec, size and rate. */
export type QualityLevel = "very-low" | "low" | "medium" | "high" | "very-high";

/** Every {@link QualityLevel}, lowest first. */
export const QUALITY_LEVELS: readonly QualityLevel[] = [
  "very-low",
  "low",
  "medium",
  "high",
  "very-high",
];

/** A quality level, or an explicit rate in bits per second. */
export type VideoQuality =
  | QualityLevel
  | {
      readonly bitrate: number;
      /** Defaults to `variable`. */
      readonly mode?: "constant" | "variable";
      /**
       * Constant quantizer on the codec's scale (0-51 for H.264). Encoders without one use
       * `bitrate`; `videoRateControl.applied` reports which ran.
       */
      readonly quantizer?: number;
    };

/** A quality level, or an explicit stereo bitrate in bits per second. */
export type AudioQuality = QualityLevel | { readonly bitrate: number };

/** The rate an export actually encoded video at, as the host resolved it. */
export interface ResolvedVideoRateControl {
  readonly bitrate: number;
  /** The mode asked for; see `modeRefused`. */
  readonly mode: "constant" | "variable";
  /**
   * Why the encoder runs the bitrate in another mode than `mode`, or null. OpenH264 does not hold a
   * constant rate, and a Media Foundation encoder runs its own mode for a variable one.
   */
  readonly modeRefused: string | null;
  readonly quantizer: number | null;
  /**
   * What the encoder ran. `quality` means the quantizer was mapped to an encoder without QP (such
   * as `h264_videotoolbox`). `bitrate` with `quantizerRefused` set means the quantizer was refused.
   */
  readonly applied: "quantizer" | "quality" | "bitrate";
  readonly quantizerRefused: string | null;
  /** The level the request named, or null for an explicit rate. */
  readonly level: QualityLevel | null;
  /** `env-override` means a test-hooks host's `ALPHA2_EXPORT_VIDEO_BITRATE` overrode the request. */
  readonly source: "request" | "env-override";
}

/** Whether an export may copy its source's packets; see {@link ExportProjectRequest.strategy}. */
export type ExportStrategy = "render" | "prefer-copy" | "require-copy";

/** How an export's encoder receives frames; see {@link ExportProjectRequest.inputPolicy}. */
export type InputPolicy = "auto" | "gpu-required" | "cpu-readback";

/** One progress report of an export. */
export interface ExportProgress {
  /**
   * `frames` while encoding, `finalizing` while the output is flushed and closed. An export
   * without video reports `samples` instead of `frames`; an export with video and `stems` reports
   * `samples` while the stems are mixed, then `frames` from 0. An export with a `loudness` target
   * reports `loudness` while it measures the mix, before the phases that write. The export is
   * complete only when `exportProject` resolves.
   */
  readonly phase: ProgressPhase;
  /**
   * Frames encoded so far (samples per channel written in a `samples` report, or measured in a
   * `loudness` report), at most `total`; back to 0 only in a report with `restarted` or where the
   * phase changes.
   */
  readonly completed: number;
  /** Frames in the export, or samples per channel in a `samples` or `loudness` report. */
  readonly total: number;
  /**
   * The export started over: the host moved it to the readback path after the GPU-resident
   * encoder refused a frame, or the client reran it with software decode after a hardware decoder
   * stalled. Set on the first report of the new run.
   */
  readonly restarted?: true;
}

/**
 * Receives an export's progress. A promise it returns is waited for before the export settles, and
 * its rejection fails the export.
 */
export type ExportProgressCallback = (
  progress: ExportProgress,
) => void | Promise<void>;

/** How a finished output was moved into place. */
export interface PublishReport {
  /**
   * `rename-no-replace` is a single no-clobber rename. `placeholder-rename` is used where the file
   * system lacks that (exFAT on macOS, FUSE mounts): an empty file is created exclusively, then
   * renamed over. `rename-replace` is used when the request overwrites.
   */
  readonly method:
    "rename-no-replace" | "placeholder-rename" | "rename-replace";
  /** The output folder cannot seek back, so the file was staged in the temp dir and copied. */
  readonly stagedLocally: boolean;
  /** Tries repeated while another program held a file without sharing deletion (Windows). */
  readonly retries: number;
}

/** One video encoder an export tried before the one that wrote the video. */
export interface VideoEncoderFallback {
  readonly encoder: string;
  /** Whether it was tried on the GPU; a hybrid encoder can be tried on the GPU, then the CPU. */
  readonly hardwareAccelerated: boolean;
  /**
   * `absent` (not on this machine), `busy` (all sessions held; may open later), `unsuitable` (not
   * for this size or these options), or `unknown`.
   */
  readonly kind: "absent" | "busy" | "unsuitable" | "unknown";
  /** The typed rejection. */
  readonly reason: string;
  /** The encoder's own words. */
  readonly detail: string;
}

/** One stem an export wrote; see {@link ExportProjectRequest.stems}. */
export interface ExportedStem {
  readonly node: AudioNodeRef;
  readonly tap: "post_fader" | "pre_fader";
  /** The absolute path written. */
  readonly output: string;
  readonly container: ExportContainer;
  readonly audioCodec: ExportAudioCodec;
  /** The FFmpeg encoder that ran; `null` for PCM. */
  readonly audioEncoder: string | null;
  /** `null` for PCM, whose rate its sample format fixes. */
  readonly audioRateControl: ResolvedAudioRateControl | null;
  readonly publish: PublishReport;
}

/** The rate an export encoded audio at, as the host resolved it. */
export interface ResolvedAudioRateControl {
  readonly bitrate: number;
  readonly source: string;
  readonly level: QualityLevel | null;
}

/**
 * Successful metadata of an export without video (`includeVideo: false`). No renderer, GPU device
 * or video encoder was opened for it.
 */
export interface NativeAudioExportResult extends HostRuntimeReport {
  readonly container: ExportContainer;
  readonly renderMs: number;
  readonly frames: 0;
  readonly audio: true;
  /** Samples per channel written to the output. */
  readonly audioFrames: number;
  readonly renderer: null;
  readonly adapter: null;
  readonly videoPipeline: null;
  readonly videoCodec: null;
  readonly videoEncoder: null;
  readonly videoRateControl: null;
  readonly audioCodec: ExportAudioCodec;
  /** The FFmpeg encoder that ran; `null` for PCM. */
  readonly audioEncoder: string | null;
  /** `null` for PCM, whose rate its sample format fixes. */
  readonly audioRateControl: ResolvedAudioRateControl | null;
  /** The absolute path of the file written. */
  readonly output: string;
  readonly publish: PublishReport;
  /**
   * The range written: the requested range widened to the grid of `frameRate`, as an export of
   * the same request with video covers it.
   */
  readonly effectiveRange: {
    readonly startTicks: number;
    readonly endTicks: number;
  };
  readonly loudness: NativeExportResult["loudness"];
  /** The stems written, in the order asked. */
  readonly stems: readonly ExportedStem[];
  readonly performance: {
    readonly setupMs: number;
    readonly loudnessMs: number;
    readonly audioDecodeMs: number;
    readonly audioMixMs: number;
    readonly audioWriteMs: number;
    readonly finishMs: number;
    readonly peakAudioWindowBytes: number;
    /** Seconds of sound written per second the export took. */
    readonly realTimeFactor: number;
    /** Bytes, requests, retries and waiting for `https:` media; absent without any. */
    readonly remoteBytes?: number;
    readonly remoteRequests?: number;
    readonly remoteRetries?: number;
    readonly remoteReadWaitMs?: number;
  };
  readonly media: Readonly<Record<string, Selection>>;
  readonly memoryPolicy: MemoryPolicyReport;
  readonly decodeDiagnostics: NativeExportResult["decodeDiagnostics"];
}

/** One byte budget an export ran within, and what set it. */
export interface MemoryBudgetReport {
  readonly bytes: number;
  /**
   * The request, the host's environment, the default, or the default lowered to what the machine
   * (`machine`) or the GPU adapter (`gpu`) has.
   */
  readonly source: "request" | "env" | "default" | "machine" | "gpu";
}

/** The budgets an export ran within; see {@link ExportMemoryBudget}. */
export interface MemoryPolicyReport {
  readonly inFlightBytes: MemoryBudgetReport;
  readonly decodeQueueBytes: MemoryBudgetReport;
  readonly reverseCacheBytes: MemoryBudgetReport;
  readonly audioWindowBytes: MemoryBudgetReport;
  readonly providerSourceBytes: MemoryBudgetReport;
  readonly decoderSessionBytes: MemoryBudgetReport;
  readonly remoteCacheBytes: MemoryBudgetReport;
  /** The request's `scale`, already applied to every budget. */
  readonly scale: number;
  /** The memory the host may use and has free, in bytes; `null` where it cannot be read. */
  readonly machine: {
    readonly effective: number | null;
    /** What `effective` was read from: `cgroup-v2`, `cgroup-v1`, `job` or `physical`. */
    readonly source: string;
    readonly available: number | null;
  };
  /** What the budgets cover, as a sentence. */
  readonly scope: string;
}

/** The system and the FFmpeg runtime the host runs with. */
export interface HostRuntimeReport {
  /**
   * Product version and build on macOS, distribution and kernel on Linux,
   * `major.minor.build.revision` on Windows.
   */
  readonly osVersion: string;
  /** The version the loaded FFmpeg reports. */
  readonly ffmpegVersion: string;
  /** The configure flags of the loaded libavcodec. */
  readonly ffmpegConfiguration: string;
  /** The FFmpeg SDK release alpha2's own builds use. */
  readonly ffmpegPinnedSdkRelease: string;
  /** Why the loaded FFmpeg is not that release's, or null when it is. */
  readonly ffmpegPinnedSdkMismatch: string | null;
}

/** What one of the renderer's pools holds and has done since the host started. */
export interface RendererPoolReport {
  readonly created: number;
  readonly reused: number;
  /** Absent for `textures`, which counts {@link evicted}. */
  readonly discarded?: number;
  /** Only for `textures`. */
  readonly evicted?: number;
  /** In use now; {@link available} are idle. */
  readonly active: number;
  readonly activeBytes: number;
  readonly highWaterBytes: number;
  readonly available: number;
  readonly availableBytes: number;
  /** Absent for a pool without a budget. */
  readonly budgetBytes?: number;
}

/** The renderer that answered, in every result that drew and in the host's capabilities. */
export interface HostRendererReport extends HostRuntimeReport {
  /** The renderer that drew the frames. */
  readonly renderer: "gpu" | "cpu";
  /** Why the host renders on the CPU; `null` on a GPU. */
  readonly rendererReason: string | null;
  /** The CPU renderer's threads; absent on a GPU host. */
  readonly rendererThreads?: number;
  /** Milliseconds the request spent rendering; 0 in the capabilities. */
  readonly renderMs: number;
  /** The GPU adapter that rendered, or the CPU renderer's name. */
  readonly adapter: string;
  /**
   * Whether {@link adapter} rasterizes in software, which happens only when `ALPHA2_GPU_ADAPTER`
   * pins it; `false` on the CPU renderer.
   */
  readonly softwareAdapter: boolean;
  /** The graphics API {@link adapter} is used through. */
  readonly backend: string;
  readonly driver: string;
  readonly driverInfo: string;
  readonly shaderCompiler: string;
  /** Whether the adapter measures the time of its own work. */
  readonly timestampQueries: boolean;
  /** The adapter's capability tier. */
  readonly tier: "A" | "B" | "unknown";
  /** The CPU renderer's and the process's memory; absent on a GPU host. */
  readonly memory?: Readonly<Record<string, unknown>>;
  /** The GPU renderer's pools and counters; absent on a CPU host, as the fields below. */
  readonly textures?: RendererPoolReport;
  readonly uploadTextures?: RendererPoolReport;
  readonly readbackBuffers?: RendererPoolReport;
  readonly uniformBuffers?: RendererPoolReport;
  readonly bindGroups?: {
    readonly created: number;
    readonly reused: number;
    readonly kept: number;
  };
  readonly framesPresented?: number;
  readonly framesDropped?: number;
}

/** Successful metadata returned by the native host after an export. */
export interface NativeExportResult extends HostRendererReport {
  /** The container the file was written in. */
  readonly container: ExportContainer;
  /** `null` for a packet copy, which encodes nothing. */
  readonly videoCodec: string | null;
  /** `null` without audio. */
  readonly audioCodec: string | null;
  /** The FFmpeg encoder that wrote the video; `null` for a packet copy, which encodes nothing. */
  readonly videoEncoder: string | null;
  /** `hardware` or `software`: how {@link videoEncoder} runs. */
  readonly videoEncoderClass: string | null;
  /** Whether {@link videoEncoder} encoded on the GPU or a media engine. */
  readonly videoEncoderHardware: boolean | null;
  /** The encoder the request pinned, else the first the host would have taken. */
  readonly videoEncoderPreferred: string | null;
  /** The encoders tried before {@link videoEncoder}, in the order tried; `[]` when none were. */
  readonly videoEncoderFallbacks: readonly VideoEncoderFallback[];
  /** The FFmpeg encoder that wrote the audio (`aac`, `libopus`); `null` without audio. */
  readonly audioEncoder: string | null;
  /** Whether the host could decode video on the GPU when the export ran. */
  readonly hardwareDecodeReady?: boolean;
  /** Why `auto` decode set up no hardware decoder at the host's start, when it could not. */
  readonly hardwareDecodeUnavailable?: string | null;
  /** How video was decoded; absent for a packet copy, which decodes nothing. */
  readonly videoDecodeMode?: VideoDecodeMode;
  /** The API this host decodes video on the GPU with; `none` where it has none. */
  readonly videoDecodeBackend?: "vulkan" | "videotoolbox" | "d3d12va" | "none";
  /** How the decoders' threads were chosen. */
  readonly decoderThreadPolicy?:
    "hardware-fixed" | "source-area" | "even-share";
  /** How the video encoder's threads were chosen. */
  readonly videoThreadPolicy?: string;
  /** The software video encoder's threads; `null` on hardware. */
  readonly videoThreadCount?: number | null;
  /** Only on Linux, where decoded frames can be imported into the renderer. */
  readonly vulkanImportTickets?: {
    readonly created: number;
    readonly reused: number;
    readonly abandoned: number;
  };
  /** Idle pool memory the host gave back before the request. */
  readonly idleBytesReleasedAtStart: number;
  readonly frames: number;
  readonly audio: boolean;
  /**
   * Samples per channel written to the output's audio track: 0 without audio, `null` for a copy
   * that copied the source's audio packets.
   */
  readonly audioFrames: number | null;
  /** The stems written, in the order asked. */
  readonly stems: readonly ExportedStem[];
  readonly fps: number;
  /**
   * Sorted font families the project names that no supplied font matches (any name-table name,
   * after NFC and lowercasing). Those texts used fallback fonts.
   */
  readonly unmatchedFontFamilies: readonly string[];
  /**
   * How frames reached the encoder. Some `performance` counters do not apply to every pipeline, so
   * check this before comparing zeros across exports.
   */
  readonly videoPipeline: "readback" | "gpu-resident" | "packet-copy";
  /** The absolute path of the file the export wrote. */
  readonly output: string;
  /** Why the export took the readback path; `null` on the GPU-resident path. */
  readonly gpuOutputPathUnavailable: string | null;
  /** Set when a GPU-resident export failed at `frame` and restarted on the readback path. */
  readonly gpuOutputPathFallback: {
    readonly encoder: string;
    readonly frame: number;
    readonly reason: string;
  } | null;
  /** How the finished file was moved to `output`. */
  readonly publish: PublishReport;
  /**
   * What failed after the file was in place (an encoder teardown that stalled or panicked), which
   * does not fail the export; `null` when nothing did.
   */
  readonly encoderTeardownFailure: string | null;
  /**
   * External library behind the video encoder (`openh264`), with the notice its licence requires.
   * `null` for built-in FFmpeg encoders and when no video was encoded.
   */
  readonly videoEncoderLibrary?: {
    readonly provider: "cisco-openh264" | "system";
    readonly version: string;
    readonly library: string;
    readonly notice: string;
  } | null;
  /** The request's {@link ExportProjectRequest.inputPolicy}. */
  readonly inputPolicy: InputPolicy;
  /** What the export did: rendered and encoded every frame, or copied the source's packets. */
  readonly strategy: "render" | "copy";
  /** The request's {@link ExportProjectRequest.strategy}. */
  readonly requestedStrategy: ExportStrategy;
  /** Why a `prefer-copy` export rendered instead; `null` when it copied or did not ask to. */
  readonly copyIneligible: string | null;
  /**
   * A copy's audio: `copy` when it is the untouched source audio, `encode` when it was mixed and
   * encoded, `null` without audio. Absent on rendered exports.
   */
  readonly audioStrategy?: "copy" | "encode" | null;
  /** Why a copy's audio was encoded rather than copied. Absent on rendered exports. */
  readonly audioCopyIneligible?: string | null;
  /** Clips a copy joined back to back. Absent on rendered exports. */
  readonly copiedSegments?: number;
  /**
   * `yuv-repack` when every frame was an unmodified source picture already in the output format
   * (size, orientation, BT.709 limited 8-bit 4:2:0), so decoded planes went straight to the
   * encoder without rendering. `null` when it rendered, and on a copy.
   */
  readonly videoTranscode: "yuv-repack" | null;
  /** Why a rendered export did not transcode; `null` when it did, and on a copy. */
  readonly yuvTranscodeIneligible: string | null;
  /**
   * Requested range widened to the frame grid. `startTicks` is the output's time zero and can be up
   * to one frame before the requested start.
   */
  readonly effectiveRange: {
    readonly startTicks: number;
    readonly endTicks: number;
  };
  /** The color pipeline the export ran. */
  readonly color: {
    readonly workingSpace: "linear_bt709_sdr";
    /**
     * What each intermediate picture was stored in: half float wherever the adapter renders,
     * filters, and copies it, 8-bit elsewhere; the tier does not decide it.
     */
    readonly intermediateFormat: "rgba16float" | "rgba8unorm";
    /** The project's HDR source policy, and the peak HDR sources were taken to reach. */
    readonly hdrSources: "tone_map" | "reject";
    readonly hdrPeakNits: number;
    readonly output: "bt709_sdr";
  };
  readonly memoryPolicy: MemoryPolicyReport;
  /** What the export's render cache did; `null` when it asked for none. */
  readonly renderCache: RenderCacheReport | null;
  /** What extension providers could not draw as asked, once per source and kind, in order seen. */
  readonly providerDiagnostics: readonly ProviderDiagnostic[];
  /** Distinct provider reports past the 256 `providerDiagnostics` keeps. */
  readonly providerDiagnosticsOmitted: number;
  /**
   * Decoder reports in source ID order: damaged input skipped under a `tolerant` decode policy,
   * silence inserted at timestamp gaps, dropped alpha or extra layers, and a decoder session
   * shortage.
   */
  readonly decodeDiagnostics: readonly (
    DecodeDiagnostics | LayerDroppedDiagnostic | DecoderSessionsShortDiagnostic
  )[];
  /** Renderer result cache counters (repeated frames and unchanged clips reused, not redrawn). */
  readonly resultCache: {
    readonly budgetBytes: number;
    readonly hits: number;
    readonly misses: number;
    readonly ineligible: number;
    readonly inserts: number;
    readonly evictions: number;
    readonly skippedNodes: number;
  };
  /**
   * Loudness normalization: the mix as measured, the planned gain (`applied`, `null` for a mix
   * below -70 LUFS), and the result after the master limiter (`output`). `null` without `loudness`.
   */
  readonly loudness: {
    readonly targetLufs: number;
    readonly truePeakCeilingDbtp: number;
    /** Linear master limiter threshold the plan stayed under; `null` without a limiter. */
    readonly limiterThreshold: number | null;
    readonly measured: {
      readonly integratedLufs: number | null;
      readonly loudnessRangeLu: number | null;
      readonly truePeakDbtp: number | null;
      readonly samplePeakDbfs: number | null;
    };
    readonly applied: {
      readonly gainDb: number;
      readonly integratedLufs: number;
      readonly truePeakDbtp: number;
      readonly peakLimited: boolean;
      readonly limiterLimited: boolean;
    } | null;
    /** The exported mix, after the master limiter, before the audio encoder. */
    readonly output: {
      readonly integratedLufs: number | null;
      readonly loudnessRangeLu: number | null;
      readonly truePeakDbtp: number | null;
      readonly samplePeakDbfs: number | null;
    };
  } | null;
  /** Video rate control the encoder was opened with; `null` for a copy. */
  readonly videoRateControl: ResolvedVideoRateControl | null;
  /** The audio bitrate, when the export has audio. */
  readonly audioRateControl: {
    readonly bitrate: number;
    readonly level: QualityLevel | null;
  } | null;
  /** Timing and pipeline counters. Their names are diagnostic and may change between versions. */
  readonly performance: ExportPerformance;
  /** The media each source read: its original, or a proxy when the request asked for proxies. */
  readonly media: Readonly<Record<string, Selection>>;
  readonly [metadata: string]: unknown;
}

/** {@link ExportPerformance.gpuSubmissions}. */
export interface GpuSubmissions {
  /** Frames the GPU rendered. */
  readonly frames: number;
  /** Frames submitted in more than one submission. */
  readonly splitFrames: number;
  /** The most submissions one frame took. */
  readonly maxPerFrame: number;
  /** Longest predicted GPU time of one submission; `null` when no frame needed splitting. */
  readonly maxPredictedMs: number | null;
  /**
   * Submissions predicted over the submission budget: passes that could not be cut finer, and
   * frames spread past the per-frame submission cap.
   */
  readonly overBudget: number;
}

/**
 * Timing and pipeline counters (see the host protocol). Undeclared counters are numbers, flags or
 * names. A copy reports its own few counters and the timing split, no other declared counter.
 */
export interface ExportPerformance {
  /** Milliseconds from the start of the export to the first turn of its frame loop. */
  readonly setupMs: number;
  /** Milliseconds choosing the video encoder, within `setupMs`; `null` on a copy. */
  readonly encoderProbeMs: number | null;
  /** Milliseconds opening the video encoder, within `setupMs`; `null` on a copy. */
  readonly encoderOpenMs: number | null;
  /** Milliseconds of the loudness pass, within `setupMs`; 0 without one. */
  readonly loudnessMs: number;
  /** Milliseconds from the start to frame 0 handed to the encoder, or a copy's first packet. */
  readonly firstFrameMs: number | null;
  /**
   * Milliseconds from the last frame handed to the encoder (a copy's last packet) to the answer:
   * the encoder's drain, the mux and the publish.
   */
  readonly finishMs: number | null;
  /**
   * Frames per second encoded between the completions of the 10th and the 95th percentile frames;
   * `null` below three frames and on a copy. `fps` covers the whole export.
   */
  readonly steadyFps: number | null;
  /** Per reason a source left the hardware decode path, how many times it did. */
  readonly hardwareFallbackReasons?: Readonly<Record<string, number>>;
  /** Per reason in `hardwareFallbackReasons` that has one, the first fallback's message. */
  readonly hardwareFallbackMessages?: Readonly<Record<string, string>>;
  /** Histogram of encode channel depth, indexed by frames left queued when a command was taken. */
  readonly encodeChannelDepthSamples?: readonly number[];
  /** What the GPU-resident path reserved from the in-flight budget; `null` on the readback path. */
  readonly gpuEncodeBudget?: GpuEncodeBudget | null;
  /**
   * How frames were split into GPU submissions, each kept under an eighth of the GPU watchdog
   * (`ALPHA2_GPU_WATCHDOG_MS`, 2000 ms). `null` on the CPU renderer.
   */
  readonly gpuSubmissions?: GpuSubmissions | null;
  /** CPU hosts only. */
  readonly cpuRenderMs?: number;
  /** Graph nodes the CPU renderer drew, excluding result cache hits. */
  readonly cpuRenderNodes?: number;
  /** Decoded source frames the CPU renderer converted to pictures. */
  readonly cpuPresentedSources?: number;
  /** Peak bytes of pictures one graph held at once on the CPU renderer. */
  readonly cpuImageHighWaterBytes?: number;
  /**
   * Decoder sessions kept open: the peak concurrent videos (at least 8), lowered by
   * `memory.decoderSessionBytes`, the cap of 32 or `ALPHA2_DECODER_SESSIONS`. Absent on a copy.
   */
  readonly decoderSessions?: number | null;
  /** What decided `decoderSessions`. */
  readonly decoderSessionLimit?:
    "workload" | "memory" | "override" | "cap" | null;
  /** The most videos the export reads at once. */
  readonly decoderSessionPeak?: number | null;
  /** The most frame-by-frame sources the export reads at once, provider sources included. */
  readonly decodeReadPeak?: number | null;
  /** Decoder reopens caused by running short of sessions. */
  readonly decoderSessionReopens?: number;
  /**
   * Decoder sessions a clip took over from an earlier clip of the same video instead of opening
   * the file again; a seek on such a session still counts in `decodeSeeks`.
   */
  readonly decoderHandovers?: number;
  readonly [counter: string]: PerformanceValue | undefined;
}

/** A value of {@link ExportPerformance}. */
export type PerformanceValue =
  | number
  | boolean
  | string
  | null
  | readonly number[]
  | Readonly<Record<string, number>>
  | Readonly<Record<string, string>>
  | GpuEncodeBudget
  | GpuSubmissions;

/** The device memory the GPU-resident path reserved, in bytes and surfaces. */
export interface GpuEncodeBudget {
  readonly surfaceBytes: number;
  readonly planeRingBytes: number;
  readonly leaseBound: number;
  readonly retainedSurfaces: number;
  readonly surfaceCeiling: number;
  readonly reservedBytes: number;
}

/**
 * One extension provider report. `kind` is `missing_font`, `substituted_font`, `missing_image`,
 * `unreadable_image`, `unsupported_feature`, `unreadable_item`, `normalized_delay`,
 * `non_finite_samples`, `out_of_half_range` or `reduced_precision`; other fields depend on the kind.
 */
export interface ProviderDiagnostic {
  readonly source: string;
  readonly kind: string;
  readonly [field: string]: unknown;
}

/** One source's decoder report. Audio samples are at the project's sample rate. */
export interface DecodeDiagnostics {
  readonly source: string;
  /** Corruption reports; FFmpeg may report one packet more than once. */
  readonly corruptPackets: number;
  /** Runs of dropped video between healthy frames, an unrecovered tail included. */
  readonly videoGaps: number;
  /** Audio samples decoded as silence in place of damaged input. */
  readonly concealedAudioSamples: number;
  /** Audio samples decoded as silence where a clean stream's timestamps jump. */
  readonly timestampGapSamples: number;
  /** Audio samples dropped because their timestamps repeated samples already decoded. */
  readonly droppedAudioSamples: number;
}

/** Fewer decoder sessions than concurrent videos, so some decoders were reopened in turns. */
export interface DecoderSessionsShortDiagnostic {
  readonly type: "decoderSessionsShort";
  readonly peak: number;
  readonly decoderSessions: number;
  readonly limit: "memory" | "override" | "cap";
  readonly reopens: number;
  readonly message: string;
}

/**
 * Part of a source's stream was not decoded: `alpha-dropped` for alpha this host cannot read (HEVC
 * auxiliary alpha, or a VP8 or VP9 stream tagged with alpha whose blocks carry none),
 * `extra-layers-dropped` for non-base HEVC layers.
 */
export interface LayerDroppedDiagnostic {
  readonly type: "layerDropped";
  readonly code: "alpha-dropped" | "extra-layers-dropped";
  readonly source: string;
  readonly reason: string;
}

/** Where {@link ExportProjectRequest.renderCache} bakes frames. */
export interface RenderCacheOptions {
  readonly directory: string;
  /** The most bytes the directory holds. Default 4 GiB. */
  readonly quotaBytes?: number;
  /** When the cache writer is full, `"skip"` (default) drops the frame; `"wait"` blocks. */
  readonly backlog?: "skip" | "wait";
}

/** What an export's render cache did. */
export type RenderCacheReport =
  | {
      readonly status: "used";
      readonly hits: number;
      readonly writes: number;
      readonly bytesRead: number;
      readonly bytesWritten: number;
      /** Frames a bypassed clip kept out of the cache. */
      readonly bypassedFrames: number;
      /** Frames that failed their checksum, deleted and rendered again. */
      readonly corrupt: number;
      readonly writeErrors: number;
      readonly evictions: number;
      /** Frames not baked because the quota had no room. */
      readonly quotaSkips: number;
      /** Frames not baked because the writer was full (`backlog: "skip"`). */
      readonly busySkips: number;
      /** Frames not stored because an input file changed while the export ran. */
      readonly discarded: number;
      readonly quotaBytes: number;
      readonly backlog: "skip" | "wait";
      /**
       * The cache got stuck in the file system and was abandoned; remaining frames were
       * rendered and the host stops using the directory.
       */
      readonly abandoned: boolean;
    }
  | { readonly status: "unavailable"; readonly reason: string };

/** A loudness target for {@link ExportProjectRequest.loudness}. */
export interface LoudnessTarget {
  /** Integrated loudness, `-60..=0` LUFS; streaming platforms use -14 to -16. */
  readonly targetLufs: number;
  /** True-peak ceiling, `-20..=0` dBTP. Defaults to -1, EBU R128's. */
  readonly truePeakCeilingDbtp?: number;
}

/** A proxy made from a source's original. */
export interface ProxyFile {
  readonly path: string;
  /** Evidence of the original it was made from, when known. */
  readonly madeFrom?: MediaFingerprint;
  /** The color pipeline baked into it, when it was tone-mapped. */
  readonly colorPipeline?: string;
}

/** What {@link Alpha2NodeClient.exportProject} renders, and where it writes it. */
export interface ExportProjectRequest {
  readonly project: Project;
  /**
   * A file path or an `https:` URL per source id. Missing, offline or mismatched media is refused
   * with an {@link Alpha2ConformError} before rendering. A URL (and an `http:` one, which the host
   * refuses) is sent unchanged; the host reads it only from origins its `remoteMedia.origins`
   * lists. A relative path is resolved against the working directory.
   */
  readonly assets: Readonly<Record<string, string>>;
  /** Proxies per source id, in order of preference. */
  readonly proxies?: Readonly<Record<string, readonly ProxyFile[]>>;
  /** Image sequence frame files per source id, in order; `null` marks a gap. */
  readonly frames?: Readonly<Record<string, readonly (string | null)[]>>;
  /**
   * External images referenced by SVG or Lottie sources, per source id and then per locator as
   * written (`{ label: { "art/badge.png": "/media/badge.png" } }`), each a path or an `https:` URL
   * as in `assets`. Unlisted locators report `missing_image`. Entries for other sources are
   * `INVALID_INPUT`.
   */
  readonly resources?: Readonly<
    Record<string, Readonly<Record<string, string>>>
  >;
  /** `original` (default) or `proxies` (fresh proxies where available); see result `media`. */
  readonly media?: "original" | "proxies";
  /**
   * Whether a remote original whose project records `content_sha256` is read whole and hashed
   * (`"skip"` by default).
   */
  readonly remoteContentHash?: RemoteContentHash;
  /** A file path per effect resource id (LUT files and the like). */
  readonly effectAssets?: Readonly<Record<string, string>>;
  /** Font files for all text, in fallback order. A project that shows text fails without them. */
  readonly fonts?: readonly string[];
  /**
   * Definitions of the custom effects, transitions and generators the project uses beyond the
   * built-in catalog.
   */
  readonly effects?: readonly EffectDefinition[];
  /** The timeline range to export, in ticks; widened to the frame grid (see `effectiveRange`). */
  /** From 0. */
  readonly startTicks: number;
  readonly endTicks: number;
  /** The output frame rate. */
  readonly frameRate: FrameRate;
  /** Whether the output has an audio track. Defaults to `true`. */
  readonly includeAudio?: boolean;
  /** `false` is an {@link AudioExportProjectRequest}. */
  readonly includeVideo?: true;
  /**
   * At most 32 audio files written beside the output, each the signal of one track or bus over
   * the export's range. A stem is read before the master: it carries no master effects, master
   * gain, loudness normalization or limiter. Needs `includeAudio`. The result's `stems` reports
   * them. They are moved into place in the order listed once the output is; when a later move
   * fails, the files already moved stay and the error lists them in `details.outputsInPlace`.
   */
  readonly stems?: readonly ExportStem[];
  /**
   * Defaults to the one `output`'s extension names; both must agree when given. Allowed codecs per
   * container are in `capabilities.encode.containers`; others are `INVALID_INPUT`.
   */
  readonly container?: ExportContainer;
  /** Defaults to the container's: `h264`, or `vp9` for WebM. `prores` is MOV only. */
  readonly videoCodec?:
    "h264" | "hevc" | "vp9" | "av1" | "mpeg4-part2" | "prores";
  /**
   * Draw without the project background and write an alpha plane. Needs 8-bit VP9 in WebM or
   * Matroska, or ProRes 4444 in MOV.
   */
  readonly alpha?: boolean;
  /** 8 or 10; defaults to the codec's own (10 for ProRes, else 8). 10 needs HEVC, AV1, VP9 or ProRes. */
  readonly bitDepth?: 8 | 10;
  /**
   * FFmpeg encoder name from `capabilities.encode.video` or `capabilities.encode.gpuOutputPath`.
   * Pinning a GPU-input-only encoder (`h264_vulkan`) requires the GPU-resident path.
   */
  readonly videoEncoder?: string;
  /**
   * `auto` (default) uses the GPU-resident path when possible, else readback. `gpu-required` fails
   * with `GPU_OUTPUT_UNAVAILABLE` instead of falling back. `cpu-readback` always reads back.
   */
  readonly inputPolicy?: InputPolicy;
  /**
   * Export encoding strategy (defaults to `render`).
   * - `render`: renders and encodes every frame.
   * - `prefer-copy`: stream-copies untouched, IDR-cut MP4/MOV H.264/HEVC clips (matching output
   *   size, BT.709 limited 8-bit 4:2:0, square pixels, grid-aligned); falls back to render with
   *   `copyIneligible` if ineligible. Untouched full-file audio is copied; otherwise mixed.
   * - `require-copy`: like `prefer-copy`, but fails with `COPY_INELIGIBLE` instead of rendering.
   *
   * A source that cannot be read fails the export with its own code (`MEDIA_*`) under both.
   */
  readonly strategy?: ExportStrategy;
  /** Output video quality. Defaults to `high`. */
  readonly videoQuality?: VideoQuality;
  /**
   * Defaults to the container's: `aac`, `opus` for WebM, or `pcm-f32` for WAVE. The PCM codecs go
   * in a `wav` output, which holds sound only ({@link AudioExportProjectRequest}): `pcm-f32`
   * stores the mix's own samples, `pcm-s24` and `pcm-s16` round them to the nearest integer (a
   * tie to the even one) and clip, without dither.
   */
  readonly audioCodec?: ExportAudioCodec;
  /** Output audio quality. Defaults to `high`. Does not apply to PCM. */
  readonly audioQuality?: AudioQuality;
  /**
   * Normalizes audio to an integrated loudness (ITU-R BS.1770-4, EBU R128) under a true-peak
   * ceiling, measured in a first pass. Needs `includeAudio` and an audible source, else
   * `INVALID_INPUT`.
   */
  readonly loudness?: LoudnessTarget;
  /**
   * Directory of baked frames. A later export with the same host build, GPU, project, files and
   * effects reuses them and writes the same file. Eviction is least recently used, pinned clips
   * last. Frames are baked on the readback path only.
   */
  readonly renderCache?: RenderCacheOptions;
  /**
   * Byte budgets that override the host's environment settings and defaults field by field. An
   * export whose minimum working set does not fit fails with `RESOURCE_LIMIT` before rendering.
   * On low-memory machines, budgets left at their defaults shrink to half of available memory;
   * budgets set here never do. The result's `memoryPolicy` reports what applied.
   */
  readonly memory?: ExportMemoryBudget;
  /** Overrides the client's decode mode for this export. */
  readonly videoDecode?: VideoDecodeMode;
  /** Overrides the client's renderer for this export. */
  readonly renderer?: RendererMode;
  /**
   * File to write; extension `.mp4`, `.m4v`, `.mov`, `.mkv` or `.webm`, matching `container`.
   * Without video also `.wav` or `.m4a`.
   */
  readonly output: string;
  /**
   * Replace an existing regular file at `output` once the export completes. Defaults to `false`.
   * An `output` that is also one of the request's inputs is always refused.
   */
  readonly overwrite?: boolean;
  /**
   * Cancels the export, removes its partial file, and rejects with `Alpha2AbortError`. An export
   * whose file was already finished resolves.
   */
  readonly signal?: AbortSignal;
  /**
   * A throw or rejection fails the export with `PROGRESS_CALLBACK_FAILED`. The export settles only
   * after every returned promise has. A call it starts on the same client waits for a free host,
   * which may be this export's.
   */
  readonly onProgress?: ExportProgressCallback;
  /**
   * Receives the result after a successful export. The export resolves after its promise does; a
   * throw or rejection rejects the export.
   */
  readonly onResult?: (result: NativeExportResult) => void | Promise<void>;
}

/** A track or a bus of the project's audio graph, by id. */
export type AudioNodeRef =
  { readonly track: string } | { readonly bus: string };

/** One stem of an export; see {@link ExportProjectRequest.stems}. */
export interface ExportStem {
  readonly node: AudioNodeRef;
  /** Read after the node's fader and pan (`post_fader`, the default) or before them. */
  readonly tap?: "post_fader" | "pre_fader";
  /** File to write; its extension names the container, as for an output without video. */
  readonly output: string;
  /** Defaults to the container's. */
  readonly audioCodec?: ExportAudioCodec;
  /** Defaults to the export's `audioQuality`. Does not apply to PCM. */
  readonly audioQuality?: AudioQuality;
}

/**
 * An export without video: the mix alone, as the only stream of an MP4 (`.mp4`, `.m4a`), MOV,
 * Matroska or WebM file or as PCM in a WAVE file, over the range an export of the same request
 * with video covers. The host opens no renderer, GPU device or video encoder for it, so it runs
 * on a machine without a GPU. `videoQuality`, `inputPolicy`, `strategy`, `renderCache`,
 * `effects`, `effectAssets`, `fonts` and `renderer` do not apply.
 */
export interface AudioExportProjectRequest extends Omit<
  ExportProjectRequest,
  | "includeVideo"
  | "includeAudio"
  | "videoCodec"
  | "alpha"
  | "bitDepth"
  | "videoEncoder"
  | "stems"
  | "onResult"
> {
  readonly includeVideo: false;
  readonly includeAudio?: true;
  /**
   * As {@link ExportProjectRequest.stems}, written from the blocks the mix is. Every file is
   * completed first; the stems are then moved into place in the order listed and the output last.
   * When a later move fails, the error lists the files already moved in `details.outputsInPlace`.
   */
  readonly stems?: readonly ExportStem[];
  readonly onResult?: (result: NativeAudioExportResult) => void | Promise<void>;
}

/** The byte budgets an export runs within. See `memoryPolicy` in the host protocol. */
export interface ExportMemoryBudget {
  /** Rendered frames between the GPU and the encoder. Default 256 MiB. */
  readonly inFlightBytes?: number;
  /** Decoded source frames waiting to be rendered. Default 256 MiB. */
  readonly decodeQueueBytes?: number;
  /** Frames a reversed clip keeps decoded. Default 256 MiB. */
  readonly reverseCacheBytes?: number;
  /** Decoded audio kept around the mix window. Default 256 MiB. */
  readonly audioWindowBytes?: number;
  /**
   * Open extension-provider sources (SVG, animated images, Lottie, OpenEXR, image sequences).
   * Past it, sources not shown in the last two frames are closed and reopened when needed.
   * Animated images and image sequences shown at the same time each keep an equal share of it in
   * decoded frames, at most 256 MiB. Default 512 MiB.
   */
  readonly providerSourceBytes?: number;
  /**
   * Open video decoder sessions, estimated from the largest video. Bounds how many sessions stay
   * open; beyond that, decoders are reopened in turns (slower, same output). Default 4 GiB.
   */
  readonly decoderSessionBytes?: number;
  /**
   * Blocks of remote media kept for the request, never shared with another request. Default
   * 64 MiB; the host refuses less than 4 MiB.
   */
  readonly remoteCacheBytes?: number;
  /** Fraction in (0, 1] applied to every resolved budget, for retrying with less in flight. */
  readonly scale?: number;
}

/** One encoder a native host can feed. */
export interface EncodeCapability {
  /** The codec id, such as `h264` or `aac`. */
  readonly id: string;
  /** The FFmpeg encoder short name, as `videoEncoder` takes it. */
  readonly encoder: string;
  /**
   * Where the encoder runs. `hybrid` is a MediaFoundation encoder, a software transform unless the
   * host is configured to request hardware.
   */
  readonly encoderClass?: "software" | "hardware" | "hybrid";
  readonly hardwareAccelerated?: boolean;
  readonly preferred?: boolean;
  /** Smallest output the encoder accepts, in pixels; `null` when it reports none. */
  readonly minimumWidth?: number | null;
  readonly minimumHeight?: number | null;
  /**
   * For a user-installed encoder (`openh264`): `cisco-openh264` for Cisco's verified binary or
   * `system` for a distro library, plus version, path and required licence notice. `null` for
   * built-in FFmpeg encoders.
   */
  readonly provider?: "cisco-openh264" | "system" | null;
  readonly version?: string | null;
  readonly library?: string | null;
  readonly notice?: string | null;
}

/**
 * Whether a native host can export H.264. `gpu-only` means only the GPU-resident path
 * (`gpuEncoder`) encodes it, so exports that path declines fail. `reason` and `remedy` are `null`
 * when `available`.
 */
export interface H264EncodeStatus {
  readonly status: "available" | "gpu-only" | "unavailable";
  /** The encoders that take CPU frames, most preferred first. */
  readonly encoders: readonly string[];
  readonly gpuEncoder: string | null;
  readonly reason: string | null;
  readonly remedy: string | null;
}

/** OpenH264, installed by the user (`npx @alpha2-sh/node install --openh264`). */
export interface OpenH264Capability {
  readonly status: "available" | "not-installed" | "disabled" | "unusable";
  /** The name `videoEncoder` takes: `openh264`. */
  readonly encoder: string;
  readonly provider: "cisco-openh264" | "system" | null;
  readonly version: string | null;
  readonly library: string | null;
  /** The OpenH264 release the install command is pinned to. */
  readonly pinnedVersion: string;
  /** "OpenH264 Video Codec provided by Cisco Systems, Inc.", which Cisco's licence requires. */
  readonly notice: string;
  readonly reason: string | null;
  readonly remedy: string | null;
}

/** The native API a GPU-resident export encodes through, one per operating system. */
export type GpuOutputBackend = "vulkan" | "videotoolbox" | "d3d12va";

/** A rate-control mode a GPU encoder reports; `disabled` is a constant quantizer. */
export type RateControlMode = "cbr" | "vbr" | "qvbr" | "disabled";

/**
 * The GPU-resident output path. Its encoder may be absent from `capabilities.encode.video`
 * (`h264_vulkan` on Linux and `h264_d3d12va` on Windows take hardware frames only). An export
 * uses this path when the codec matches, no other encoder is pinned, and the size is even and
 * within the extents. Otherwise `auto` falls back to readback and `gpu-required` fails with
 * `GPU_OUTPUT_UNAVAILABLE`.
 */
export interface GpuOutputPathCapability {
  readonly available: boolean;
  /** Why the path is unavailable, or null when it is available. */
  readonly reason: string | null;
  /** The native API the encoder runs on. */
  readonly backend: GpuOutputBackend | null;
  readonly encoder: string | null;
  readonly videoCodec: string | null;
  /** The surface layout the encoder takes: `nv12`. */
  readonly inputLayout: string | null;
  /**
   * `gpu-copy` renders into separate planes and copies them on the GPU; `direct-target` renders
   * into the encoder's surface.
   */
  readonly inputHandoff: string | null;
  /** Whether the encoder takes GPU frames only, so that pinning it asks for this path. */
  readonly gpuInputOnly: boolean | null;
  /** Whether the encoder runs on the renderer's own device. */
  readonly sharesRendererDevice: boolean | null;
  /** Smallest output the device's encoder accepts, in pixels. */
  readonly minimumWidth: number | null;
  readonly minimumHeight: number | null;
  readonly maximumWidth: number | null;
  readonly maximumHeight: number | null;
  /** The output is aligned up to this before the extents are checked. */
  readonly widthAlignment: number | null;
  readonly heightAlignment: number | null;
  /**
   * H.264 encode reference limits. B pictures need a non-zero `maxBPictureL0References` or
   * `maxL1References`. Absent when unavailable; null when not reported (VideoToolbox).
   */
  readonly maxPPictureL0References?: number | null;
  readonly maxBPictureL0References?: number | null;
  readonly maxL1References?: number | null;
  /** Rate-control modes the device reports. */
  readonly rateControlModes?: readonly RateControlMode[];
  /** Extra plane-texture pairs besides the encoder's surfaces; 0 for `direct-target`. */
  readonly planeRingSlots: number | null;
  /** Surfaces the encoder may still hold after release; counted in the in-flight budget. */
  readonly retainedSurfaces: number | null;
  readonly requiresEvenDimensions: boolean;
  /**
   * Every codec the path takes, with its limits; the fields above describe the first. Empty when
   * the path is unavailable.
   */
  readonly codecs?: readonly GpuOutputCodec[];
}

/** What the GPU-resident path's encoder takes for one codec. */
export interface GpuOutputCodec {
  readonly videoCodec: string;
  readonly encoder: string;
  readonly minimumWidth: number;
  readonly minimumHeight: number;
  readonly maximumWidth: number;
  readonly maximumHeight: number;
  readonly widthAlignment: number;
  readonly heightAlignment: number;
  readonly maxPPictureL0References: number | null;
  readonly maxBPictureL0References: number | null;
  readonly maxL1References: number | null;
  readonly rateControlModes: readonly RateControlMode[];
}

/** One codec's hardware decode registration in the linked FFmpeg build. */
export interface DecodeCodecCapability {
  readonly id: string;
  readonly decoder: string | null;
  /**
   * Whether the decoder advertises this platform's hardware configuration. Actual hardware use is
   * still decided per stream.
   */
  readonly hardwareConfig: boolean;
  /**
   * Software decoder for the codec, or `null` when only hardware decodes it (AV1 without
   * `libdav1d`). Such sources are `unsupported` without hardware decode.
   */
  readonly softwareDecoder: string | null;
}

/** A container an export can write. `wav` holds sound only. */
export type ExportContainer = "mp4" | "mov" | "mkv" | "webm" | "wav";

/** What an export's sound is stored as. The PCM codecs are written to `wav`. */
export type ExportAudioCodec =
  "aac" | "opus" | "pcm-f32" | "pcm-s24" | "pcm-s16";

/**
 * Codecs a container allows, the same on every host. Whether this host can encode them is in
 * {@link HostEncodeCapabilities} `video` and `audio`.
 */
export interface ContainerCapability {
  readonly id: ExportContainer;
  /** Lowercase file extensions without the dot; the first is the usual one. */
  readonly extensions: readonly string[];
  /** Further extensions an output without video may end in (`m4a` for `mp4`). */
  readonly audioOnlyExtensions: readonly string[];
  /** Empty for a container that holds sound only. */
  readonly video: readonly string[];
  readonly audio: readonly string[];
  /** `null` for a container that holds sound only. */
  readonly defaultVideoCodec: string | null;
  readonly defaultAudioCodec: string;
}

/** What a native host encodes. */
export interface HostEncodeCapabilities {
  readonly containers: readonly ContainerCapability[];
  /** Encoders the host's software sinks can feed. */
  readonly video: readonly EncodeCapability[];
  readonly audio: readonly EncodeCapability[];
  /** The codecs an encoder of this runtime writes with alpha, and with 10 bits per sample. */
  readonly output: {
    readonly alpha: readonly string[];
    readonly tenBit: readonly string[];
  };
  readonly gpuOutputPath: GpuOutputPathCapability;
  /** Whether H.264, the default codec of MP4, MOV and MKV, can be exported, and how to fix it. */
  readonly h264: H264EncodeStatus;
  readonly openh264: OpenH264Capability;
}

/** How a native host decodes video. */
export interface HostDecodeCapabilities {
  readonly mode: VideoDecodeMode;
  readonly backend: "vulkan" | "videotoolbox" | "d3d12va" | "none";
  /** Whether a shared decode context was created for this host process. */
  readonly deviceReady: boolean;
  /** Why `auto` fell back to software decode at startup; `null` otherwise. */
  readonly hardwareUnavailable: string | null;
  /** Whether the device can present 10-bit decoded planes. */
  readonly tenBit: boolean;
  /**
   * Codecs the decode device handles in hardware; `null` without a device or where the backend
   * decides per stream (D3D12VA).
   */
  readonly deviceCodecs: readonly string[] | null;
  readonly codecs: readonly DecodeCodecCapability[];
  /**
   * Codecs whose alpha the host keeps, those of `ffv1`, `gif`, `png`, `prores` (4444), `qtrle`,
   * `rawvideo`, `vp8` and `vp9` this runtime decodes; HEVC auxiliary alpha decodes without it.
   */
  readonly alpha: readonly string[];
  /**
   * The `FFmpeg` decoders a source may select, those of the host's list this runtime has. A stream
   * of another codec conforms as `unsupported`, unless `everyDecoder`.
   */
  readonly sourceDecoders: readonly string[];
  /** Whether the host was started with `--allow-every-decoder`, so any linked decoder may run. */
  readonly everyDecoder: boolean;
}

/** What {@link Alpha2NodeClient.getCapabilities} reports about the host. */
export interface HostCapabilities extends HostRendererReport {
  readonly status: "ready";
  /**
   * The renderer the host started with. `capabilities.features` also reports whether runtime WGSL
   * effects run (`effects.runtime`, not on the CPU), whether a clip that mixes frames is given
   * the frame after the one it shows (`frames.following`), and whether
   * {@link Alpha2NodeClient.generateProxy} works (`proxyGeneration`).
   */
  readonly renderer: "gpu" | "cpu";
  /** What the host can do, in the report every alpha2 runtime gives. */
  readonly capabilities: CapabilityReport<
    HostDecodeCapabilities,
    HostEncodeCapabilities
  >;
  readonly effectCatalog: BuiltinEffectCatalog;
  /**
   * What the host's plugin policy allows (the client's `plugins` option): which artifacts run
   * (`--plugins`), whether a request may fill a resource slot (`--plugin-resource-root` other than
   * `none`), where a native artifact runs (`--plugin-isolation`), and whether native plugins may
   * use a hardware GPU (`allowed: false` with `"none"` adapter fields unless `mode` is `"native"`
   * and `--plugin-gpu` is not `"off"`).
   */
  readonly plugins: {
    readonly mode: "off" | "wasm" | "native";
    readonly slots: boolean;
    readonly isolation: "process" | "in-process";
    readonly gpu: {
      readonly allowed: boolean;
      readonly adapterClass:
        "discrete" | "apple_unified" | "integrated" | "mobile" | "none";
      readonly backend: "vulkan" | "metal" | "dx12" | "none";
    };
  };
  /**
   * What the host's remote media policy allows (the client's `remoteMedia` option): whether it
   * reads `https:` media URLs from listed origins (`--media-origins`) and whether it connects to
   * addresses that are not global unicast (`--media-private-addresses`). `proxy` is whether the
   * host's environment names a proxy for `https:` fetches, and `unusable` for an address of one the
   * host cannot use: every fetch fails then.
   */
  readonly remoteMedia: {
    readonly origins: "none" | "listed";
    readonly privateAddresses: "refuse" | "allow";
    readonly proxy: "none" | "used" | "unusable";
  };
  /**
   * Where the host reads documents and fonts (the client's `readers` option) and the limits of one
   * reader, `null` when it reads them itself.
   */
  readonly readers: {
    readonly isolation: "process" | "in-process";
    readonly memoryLimitBytes: number | null;
    readonly callTimeoutMs: number | null;
  };
  readonly [diagnostic: string]: unknown;
}

/** What {@link Alpha2NodeClient.getCapabilities} takes. */
export interface CapabilitiesOptions {
  /** Withdraws this call; see {@link Alpha2NodeClient.getCapabilities}. */
  readonly signal?: AbortSignal;
  /** The decode mode to report for, in place of the client's. */
  readonly videoDecode?: VideoDecodeMode;
  /** The renderer to report for, in place of the client's. */
  readonly renderer?: RendererMode;
}

/** What {@link Alpha2NodeClient.conform} asks. */
export interface ConformRequest {
  readonly project: Project;
  /** As {@link ExportProjectRequest.assets}, {@link ExportProjectRequest.proxies} and `frames`. */
  readonly assets?: Readonly<Record<string, string>>;
  readonly proxies?: Readonly<Record<string, readonly ProxyFile[]>>;
  readonly frames?: Readonly<Record<string, readonly (string | null)[]>>;
  /**
   * Whether a remote original whose project records `content_sha256` is read whole and hashed
   * (`"skip"` by default).
   */
  readonly remoteContentHash?: RemoteContentHash;
  /** Defaults to `export_original`. */
  readonly purpose?: MediaPurpose;
  readonly signal?: AbortSignal;
}

/** What the host found, and what the purpose would read. */
export interface ConformResult {
  readonly catalog: AssetCatalog;
  readonly report: ConformReport;
}

export type RenderInputs = Pick<
  ExportProjectRequest,
  | "project"
  | "proxies"
  | "frames"
  | "resources"
  | "media"
  | "remoteContentHash"
  | "effectAssets"
  | "fonts"
  | "effects"
> & { readonly assets?: ExportProjectRequest["assets"] };

/** Frames of a project to render to PNG, each as an export renders it. */
export interface StillsRequest extends RenderInputs {
  /**
   * 1 to 256 frames with distinct outputs, or no output to get the PNG back in the result. Each
   * time snaps to the frame-grid frame containing it. Frames render in time order regardless of
   * the order given.
   */
  readonly stills: readonly StillEntry[];
  /** Canvas size to render at instead of the project's, 1 to 16384 pixels each way. */
  readonly size?: { readonly width: number; readonly height: number };
  /**
   * Replace existing regular files at the outputs. Defaults to `false`. An output that is also an
   * input is always refused.
   */
  readonly overwrite?: boolean;
  /** Draw without the project background, over transparent pixels. Defaults to `false`. */
  readonly alpha?: boolean;
  /** Overrides the client's decode mode for this request. */
  readonly videoDecode?: VideoDecodeMode;
  /** Overrides the client's renderer for this request. */
  readonly renderer?: RendererMode;
  /** Cancels the request and removes its partial file. */
  readonly signal?: AbortSignal;
}

/** One frame of a {@link StillsRequest}. */
export interface StillEntry {
  /** A timeline time in ticks (120,000 a second). */
  readonly time: number;
  /** The PNG to write. Without one, the result's frame carries the PNG as `png`. */
  readonly output?: string;
}

/** One frame of a {@link StillsRequest} at its time, to its PNG. */
export type StillRequest = Omit<StillsRequest, "stills"> & StillEntry;

/** One PNG a still request rendered: written to its output, or returned as `png`. */
export type StillFrame = WrittenStillFrame | ReturnedStillFrame;

interface StillFrameBase {
  /** Time of the grid frame drawn, in ticks. */
  readonly frameTime: number;
  readonly width: number;
  readonly height: number;
}

/** A frame whose entry named an output. */
export interface WrittenStillFrame extends StillFrameBase {
  /** The absolute path of the file written. */
  readonly output: string;
  /** How the PNG was moved to `output`. */
  readonly publish: PublishReport;
}

/** A frame whose entry named no output. */
export interface ReturnedStillFrame extends StillFrameBase {
  readonly output: null;
  /** The PNG file's bytes; the caller owns them. */
  readonly png: Uint8Array;
}

/** What a still request did. */
export interface StillResult extends HostRendererReport {
  /** In the order they were asked for. */
  readonly stills: readonly StillFrame[];
  readonly timings: {
    readonly decodeMs: number;
    readonly renderMs: number;
    readonly writeMs: number;
  };
  readonly media: Readonly<Record<string, Selection>>;
  /** As {@link NativeExportResult.providerDiagnostics}. */
  readonly providerDiagnostics: readonly ProviderDiagnostic[];
  /** As {@link NativeExportResult.providerDiagnosticsOmitted}. */
  readonly providerDiagnosticsOmitted: number;
  /** As {@link NativeExportResult.decodeDiagnostics}. */
  readonly decodeDiagnostics: NativeExportResult["decodeDiagnostics"];
  /** As {@link NativeExportResult.unmatchedFontFamilies}. */
  readonly unmatchedFontFamilies: readonly string[];
  /** As {@link NativeExportResult.idleBytesReleasedAtStart}. */
  readonly idleBytesReleasedAtStart: number;
  readonly [metadata: string]: unknown;
}

/**
 * An `extract` request for {@link Alpha2NodeClient.extract}. The render inputs (`frames`,
 * `resources`, `effectAssets`, `fonts`, `effects`) are those of {@link ExportProjectRequest}; a
 * timeline input draws with them, and needs a path for every effect resource.
 */
export interface ExtractRequest {
  readonly project: Project;
  /** Source id to media path. */
  readonly assets?: Readonly<Record<string, string>>;
  readonly proxies?: Readonly<Record<string, readonly ProxyFile[]>>;
  readonly frames?: ExportProjectRequest["frames"];
  readonly resources?: ExportProjectRequest["resources"];
  /** Read proxies (where fresh) instead of originals; `made_from` is the original's either way. */
  readonly media?: "original" | "proxies";
  /**
   * Whether a remote original whose project records `content_sha256` is read whole and hashed
   * (`"skip"` by default).
   */
  readonly remoteContentHash?: RemoteContentHash;
  readonly effectAssets?: ExportProjectRequest["effectAssets"];
  /** Fonts for timeline input that draws text. */
  readonly fonts?: readonly string[];
  readonly effects?: ExportProjectRequest["effects"];
  readonly request: ExtractRun;
  /** A plugin the host fetches and runs, instead of a client-side extractor. */
  readonly plugin?: ExtractPlugin;
  readonly signal?: AbortSignal;
  readonly onProgress?: (progress: ExtractProgress) => void | Promise<void>;
}

/** A plugin for {@link Alpha2NodeClient.extract} or {@link Alpha2NodeClient.processPlugin}. */
export interface ExtractPlugin {
  /** An `https:` URL, a `file:` URL or a path on the host's file system. */
  readonly manifest: string;
  /** SHA-256 of the manifest's bytes, 64 hexadecimal digits. */
  readonly sha256: string;
  /** Lets a native artifact run, with the host process's rights. */
  readonly allowNative?: boolean;
  /** The wasm artifact even where a native one is allowed. */
  readonly forceWasm?: boolean;
  /**
   * The file or directory that fills each resource slot the manifest declares, by slot name;
   * relative paths resolve against the working directory. The host takes them only within its
   * `plugins.resourceRoot`.
   */
  readonly supplied?: Readonly<Record<string, string>>;
}

/** Progress report of a `processPlugin` run. */
export interface ProcessProgress {
  readonly phase: "process";
  readonly stage?: "begin" | "pass" | "end";
  readonly pass?: number;
  readonly completed: number;
  readonly total: number | null;
  readonly covered?: number;
  readonly span?: number;
}

/** One derived media file produced by {@link Alpha2NodeClient.processPlugin}. */
export interface ProcessOutputResult {
  readonly kind: "audio" | "video_matte";
  readonly path: string;
  readonly sha256: string;
  readonly bytes: number;
  readonly frames: number;
  readonly sampleRate?: number;
  readonly channels?: number;
  readonly width?: number;
  readonly height?: number;
  /** The video codec the host encoded a `video_matte` output with. */
  readonly codec?: "vp9" | "h264" | "av1";
}

/** Provenance returned by {@link Alpha2NodeClient.processPlugin}. */
export interface ProcessMadeBy {
  readonly processor: string;
  readonly version: number;
  readonly params: Readonly<Record<string, unknown>>;
  /** The request's input. */
  readonly input: ProcessPluginRequest["input"];
  /** The fingerprint of the source that was read; `null` for timeline input. */
  readonly input_fingerprint: MediaFingerprint | null;
  readonly plugin: MadeByPlugin;
}

/** Result of {@link Alpha2NodeClient.processPlugin}. */
export interface ProcessPluginResult {
  readonly outputs: Readonly<Record<string, ProcessOutputResult>>;
  readonly madeBy: ProcessMadeBy;
  readonly timings?: Readonly<Record<string, number>>;
}

/** A `processPlugin` request for {@link Alpha2NodeClient.processPlugin}. */
export interface ProcessPluginRequest {
  readonly project: Project;
  /** Source id to media path. */
  readonly assets?: Readonly<Record<string, string>>;
  readonly proxies?: Readonly<Record<string, readonly ProxyFile[]>>;
  readonly frames?: ExportProjectRequest["frames"];
  readonly resources?: ExportProjectRequest["resources"];
  /** Read proxies (where fresh) instead of originals. */
  readonly media?: "original" | "proxies";
  readonly remoteContentHash?: RemoteContentHash;
  readonly effectAssets?: ExportProjectRequest["effectAssets"];
  /** Fonts for timeline input that draws text. */
  readonly fonts?: readonly string[];
  readonly effects?: ExportProjectRequest["effects"];
  readonly plugin: ExtractPlugin;
  readonly input: ExtractRun["input"];
  readonly params?: Readonly<Record<string, unknown>>;
  /** Output name to target file path on the host filesystem. */
  readonly outputs: Readonly<Record<string, string>>;
  /**
   * Replace existing output files. Defaults to `false`; overwriting an input is always refused.
   */
  readonly overwrite?: boolean;
  readonly signal?: AbortSignal;
  readonly onProgress?: (progress: ProcessProgress) => void | Promise<void>;
}

/** The file {@link Alpha2NodeClient.generateProxy} makes a proxy of, and how. */
export interface GenerateProxyRequest {
  /** The original: a path, or an `https:` URL the client's `remoteMedia` permits. */
  readonly input: string;
  /** Where the proxy is written, ending in `.mp4`; relative paths resolve against the cwd. */
  readonly outputPath: string;
  /** Replace an existing file. Defaults to `false`; overwriting the input is always refused. */
  readonly overwrite?: boolean;
  /**
   * The proxy's longer displayed edge in pixels. Defaults to 960; an original is never enlarged.
   */
  readonly longEdge?: number;
  /** The longest time between two key frames, above 0 and at most 60. Defaults to 1. */
  readonly keyframeIntervalSeconds?: number;
  /**
   * `copy_or_aac` (the default) copies the original's AAC where the MP4 plays it at the same
   * times, and encodes otherwise; `aac` always encodes; `discard` writes no sound.
   */
  readonly audio?: "copy_or_aac" | "aac" | "discard";
  /** Overrides the client's decode mode for this proxy. */
  readonly videoDecode?: VideoDecodeMode;
  readonly signal?: AbortSignal;
  /** `frames` while pictures are encoded, then `finalizing`. */
  readonly onProgress?: ExportProgressCallback;
}

/** An audio stream of a proxy, at the original's sample rate and with its channels. */
export interface ProxyAudioStream {
  /** `pcm-s16` at a sample rate AAC does not have. */
  readonly codec: "aac" | "pcm-s16";
  readonly sampleRate: number;
  readonly channels: number;
  /** Whether it is the original's packets. */
  readonly copied: boolean;
}

/** The proxy {@link Alpha2NodeClient.generateProxy} wrote. */
export interface GenerateProxyResult {
  /** The proxy's absolute path. */
  readonly output: string;
  /**
   * Names how the host made it. Keep it with the file, and make the proxy again when
   * `capabilities.features.proxyGeneration.recipe` has another value.
   */
  readonly recipe: string;
  readonly width: number;
  readonly height: number;
  /** As measured in the proxy; `null` when its pictures give none. */
  readonly frameRate: FrameRate | null;
  readonly durationTicks: number | null;
  /** The proxy's audio streams in the order of the original's; empty without sound. */
  readonly audioStreams: readonly ProxyAudioStream[];
  /** FFmpeg's name of the encoder. */
  readonly videoEncoder: string;
  readonly videoPipeline: "gpu-resident" | "readback";
  /** Whether every picture was decoded in hardware. */
  readonly hardwareDecode: boolean;
  /**
   * Why pictures were decoded in software; `null` when none was, and when the host decodes in
   * software only.
   */
  readonly hardwareFallbackReason: string | null;
  readonly bytes: number;
  readonly elapsedMs: number;
}

/** The document kinds {@link Alpha2NodeClient.diagnose} reads. */
export type DiagnoseDocument =
  "project" | "spec" | "template" | "plugin_manifest";

/** What {@link Alpha2NodeClient.diagnose} reads. */
export interface DiagnoseRequest {
  readonly document: DiagnoseDocument;
  readonly text: string;
  /**
   * What every diagnosis takes; a spec also takes `facts`, `templates` and `theme`, a template
   * `data` and `templates`.
   */
  readonly options?: DiagnoseOptions & {
    readonly facts?: unknown;
    readonly templates?: readonly unknown[];
    readonly theme?: unknown;
    readonly data?: unknown;
  };
  /** For a spec, font files its text is measured with when it compiles; relative to the cwd. */
  readonly fonts?: readonly string[];
}

/** What a {@link Alpha2NodeClient.compose} request does. */
export type ComposeAction =
  "compile" | "bind" | "dataSchema" | "lint" | "requirements" | "templates";
