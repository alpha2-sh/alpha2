import type {
  AudioNodeRef,
  Generator,
  MediaFingerprint,
  Project,
} from "alpha2/project";
import type { LayoutBounds } from "alpha2/layout";
import type {
  AssetBinding,
  AudioStreamFacts,
  ConformReport,
  MediaPurpose,
} from "alpha2/assets";
import type { TextBreaksBinding } from "alpha2/text";
import type { BuiltinEffectCatalog, EffectDefinition } from "alpha2/effects";
import type { TrackDecodeFacts } from "alpha2/hdr-frames";
import type { VideoQualityRequest } from "alpha2/rate-control";
import type { EditorSession } from "../core/session.js";
import type { CapabilityReport, PlaybackPolicy } from "alpha2";
import type { Capability } from "../ports/index.js";
import type { Json } from "../core/document.js";
import type { ExtensionReport, ExtensionWasmUrls } from "alpha2/extensions";
import type { ExportJob } from "./jobs.js";
/** Bundled locations of the runtime's code and data. Each URL defaults to the packaged one. */
export interface RuntimeAssets {
  /**
   * Creates a worker running `installEditorWorker`. Without one the preview renders on the main
   * thread.
   */
  readonly workerFactory?: () => Worker;
  /**
   * Creates a worker running the `@alpha2-sh/editor/hash-worker` entry for import hashing. Without
   * one, files hash on the page's thread at about 5 ms per megabyte.
   */
  readonly hashWorkerFactory?: () => Worker;
  /**
   * Creates a worker running the `@alpha2-sh/editor/extensions-worker` entry, which probes, opens
   * and thumbnails files read by extension providers (SVG, animated image, Lottie, OpenEXR). A
   * cancelled import terminates it, as does a call past `EXTENSIONS_CALL_TIMEOUT_MS` (40 s, failing
   * the import as `provider_stalled`). Without one, or if it cannot start, those calls block the
   * page's thread.
   */
  readonly extensionsWorkerFactory?: () => Worker;
  /**
   * Creates a worker running the `@alpha2-sh/editor/extract-worker` entry, in which
   * `bridge.extract` runs a plugin (one worker per run, terminated when it settles or is
   * cancelled); the plugin is still fetched, checked and compiled on the page. Without one, or if
   * it cannot start, the plugin runs on the page's thread. An app's own extractor always runs on
   * the page.
   */
  readonly extractWorkerFactory?: () => Worker;
  /**
   * Creates a worker running the `@alpha2-sh/editor/proxy-worker` entry, in which `generateProxy`
   * converts a video (one worker per proxy, terminated when it settles or is cancelled). Without
   * one, or if it cannot start, proxies are converted on the page's thread. Used by the built-in
   * proxy store.
   */
  readonly proxyWorkerFactory?: () => Worker;
  /** The engine's wasm binary (`alpha2/wasm`). */
  readonly wasmUrl?: string | URL;
  /**
   * `alpha2_extensions_bg.wasm`, the core provider module, loaded when an SVG, animated image,
   * Lottie, OpenEXR, image sequence or LaTeX source opens.
   */
  readonly extensionsWasmUrl?: string | URL;
  /**
   * Other provider modules' `.wasm` files by module name, such as `pdf` for
   * `alpha2_extensions_pdf_bg.wasm`, each loaded when a file it reads is probed or opened.
   */
  readonly extensionModuleUrls?: ExtensionWasmUrls;
  /** The audio worklet's wasm binary, loaded on the first Play. */
  readonly audioWasmUrl?: string | URL;
  /** The audio worklet processor module. */
  readonly workletUrl?: string | URL;
  /**
   * Fonts the runtime provides beyond the document's font assets. They follow those in the
   * fallback order for captions and SVG text, and native exports receive them too.
   */
  readonly fonts?: readonly RuntimeFont[];
}
/** A font file the runtime registers with the engine. */
export interface RuntimeFont {
  readonly id: string;
  readonly name: string;
  readonly bytes: Uint8Array;
  /** The face to read in a collection file (`.ttc`/`.otc`); 0 for a single-face file. */
  readonly faceIndex: number;
}
/**
 * A file the bridge reads by byte range from `url` instead of holding a `File`, for media an
 * application keeps on disk or a server. `url` must answer `Range` requests (RFC 9110) with `206`
 * and `Content-Range`, from the page and its workers (cross-origin: with CORS). The import learns
 * the size from a first range request; `type` and `lastModified` default to the response's
 * `Content-Type` and `Last-Modified`.
 */
export interface MediaReference {
  readonly url: string | URL;
  readonly name: string;
  readonly type?: string;
  readonly lastModified?: number;
  /**
   * Where a native export service finds the same file on its machine. `nativeAssets` sends this
   * path instead of the file's bytes; leave it out when the service runs elsewhere.
   */
  readonly path?: string;
}
/**
 * A {@link MediaReference} the bridge opened, as a media adapter and {@link RuntimeAsset.file} see
 * it: the `Blob` reading methods over range requests, and `read(start, end)` for bytes
 * `[start, end)`.
 */
export interface RangeFile {
  readonly url: string;
  readonly name: string;
  readonly size: number;
  readonly type: string;
  readonly lastModified: number;
  readonly path?: string;
  read(start: number, end: number): Promise<Uint8Array>;
  slice(start?: number, end?: number, type?: string): RangeFile;
  arrayBuffer(): Promise<ArrayBuffer>;
  bytes(): Promise<Uint8Array>;
  text(): Promise<string>;
  stream(): ReadableStream<Uint8Array>;
  /** The whole file read into a `Blob`. */
  blob(): Promise<Blob>;
}
/** A cached part of a {@link RangeFile}: its number and bytes. */
export interface RangeBlock {
  readonly index: number;
  readonly bytes: Uint8Array<ArrayBuffer>;
}
/**
 * A file an export outside this browser reads, as `BrowserBridge.nativeAssets` lists it: its bytes
 * (`blob`), or the `path` a {@link MediaReference} gave for it.
 */
export type NativeAsset = {
  /** The source, resource or font id the file belongs to (for `frames`, an id of its own). */
  readonly id: string;
  /**
   * - `assets`: source `id`'s original.
   * - `effect-assets`: a LUT effect resource.
   * - `caption-fonts`: a font file, in fallback order.
   * - `proxies`: a proxy for source `id`, made from `madeFrom`.
   * - `frames`: one image sequence frame, the file at `locator`.
   * - `resources`: a file that source `id`, an SVG or a Lottie document, refers to as `locator`.
   */
  readonly kind:
    | "assets"
    | "effect-assets"
    | "caption-fonts"
    | "proxies"
    | "frames"
    | "resources";
  /** The original file name. */
  readonly name: string;
  readonly madeFrom?: MediaFingerprint;
  readonly locator?: string;
} & (
  | { readonly blob: Blob; readonly path?: undefined }
  | { readonly path: string; readonly blob?: undefined }
);
/** A source's media as this browser session holds it; never part of the document or its history. */
export interface RuntimeAsset {
  readonly id: string;
  /** `video`, `image`, `audio`, `text`, `font`, `lut3d`, or `generated`. */
  readonly kind: string;
  readonly name?: string;
  /**
   * What the source is read from. A still is decoded from it on each raster cache miss; no decoded
   * picture is kept with the asset.
   */
  readonly file?: File | RangeFile;
  /** The files an SVG or a Lottie document refers to, by the name it gives them. */
  readonly resourceFiles?: ReadonlyMap<string, File | RangeFile>;
  /** Small preview canvas; `dataUrl` is a ready-to-use image URL. */
  readonly thumbnail?: {
    readonly dataUrl?: string;
    readonly width: number;
    readonly height: number;
  } | null;
  /** Display size in pixels, where the media has one. */
  readonly width?: number;
  readonly height?: number;
  /** Seconds to the first picture or sound on the file's own timeline; 0 for most files. */
  readonly start?: number;
  /** Seconds to the end on the same timeline; 0 for a still. */
  readonly duration?: number;
  /** Whether the file has an audio stream, as the document records in `has_audio`. */
  readonly hasAudio?: boolean;
  /**
   * `false` when this browser cannot decode the file's audio (Safari before 26 has no
   * `AudioDecoder`). It then plays silent in this session, and an export that would write its
   * sound is refused unless `BrowserExportOptions.undecodableAudio` is `silence`; the document
   * still records the audio for native hosts and other browsers. `conform` for an export purpose
   * decodes a trial again and updates it.
   */
  readonly audioDecodable?: boolean;
  /** When `audioDecodable` is `false`, what the trial decode at import found. */
  readonly audioDecodeFacts?: TrackDecodeFacts;
  /**
   * Every audio stream of the file, which a clip's `audio.stream` counts over. Conform refuses a
   * clip choosing a stream or channel not listed here.
   */
  readonly audioStreams?: readonly AudioStreamFacts[];
  /** Whether a video has transparency, which a proxy would lose: it gets none. */
  readonly alpha?: boolean;
  /**
   * For a video, `unavailable` when this browser decodes it only to frames the engine cannot read
   * (HDR, see `BrowserBridgeOptions.hdrWithoutPlanes`). It then previews degraded and cannot export
   * in this session.
   */
  readonly planarDecode?: "available" | "unavailable";
  /** Per-bucket peak magnitudes across the whole file, for audio sources. */
  readonly peaks?: Float32Array | null;
  /** `native`: drawn centred at its own pixel size (text); otherwise contained. */
  readonly fit?: "native" | "contain";
  /**
   * What the engine found in a picture that is not a plain still: an SVG, a Lottie file, an
   * animated image, an image sequence, an OpenEXR picture or a page of a PDF. For an SVG
   * `diagnostics` names what does not draw as written, such as text without a font, and follows the
   * fonts of the document. For a Lottie package `items` holds the names
   * {@link BrowserBridge.selectAnimation} takes and `item` the one shown.
   */
  readonly report?: ExtensionReport;
}
/** A file decoded and probed for import, before it enters the document. */
export interface StagedAsset {
  readonly runtime: RuntimeAsset;
  /** The asset's authoring description, recorded in the document. */
  readonly description: Json;
  /** Evidence of the file, recorded with the asset and its project source. */
  readonly fingerprint?: MediaFingerprint;
  /** Releases what staging opened. Called once the bridge no longer holds the runtime. */
  dispose(): void;
}
/**
 * Whether an import makes a thumbnail: `true` for one at most 160 pixels wide, `{ width }` for one
 * at most `width` wide (a whole number from 1 to 16384), `false` for none. A smaller picture is not
 * enlarged. Another value is refused with `EditorError` `invalid_thumbnail`.
 */
export type ThumbnailOption = boolean | { readonly width: number };
/**
 * Files an SVG or a Lottie document refers to, by the name the document gives them: an SVG image's
 * `href`, or a Lottie image's folder and file name as one path (`images/img_0.png`).
 */
export type ResourceFiles = Readonly<Record<string, File | MediaReference>>;
/** Decodes and probes files for import. `createMediaAdapter` makes the default one. */
export interface BrowserMediaAdapter {
  /**
   * Stage one file for import (at most 4 concurrent per import).
   * - Rejects with `EditorError`: `unsupported_media` (with `DecodeUnavailableError` `cause`),
   *   `unreadable_media`, `too_large` (exceeding Lottie/provider/SVG byte limits),
   *   `provider_stalled` (past `EXTENSIONS_CALL_TIMEOUT_MS`), or abort when `signal` fires.
   */
  stage(
    file: File | RangeFile,
    signal: AbortSignal,
    options?: {
      /** Pass `false` to skip computing the fingerprint. Default `true`. */
      readonly fingerprint?: boolean;
      /**
       * Pass `false` to record the fingerprint without `content_sha256`, so the file is not read
       * whole. Default `true`.
       */
      readonly contentHash?: boolean;
      /** Default `true`. With `false` none of a video's pictures is decoded. */
      readonly thumbnail?: ThumbnailOption;
      /**
       * Files an SVG or a Lottie document may refer to. The runtime of one keeps them as
       * {@link RuntimeAsset.resourceFiles}; other files ignore them.
       */
      readonly resources?: ReadonlyMap<string, File | RangeFile>;
    },
  ): Promise<StagedAsset>;
  /** Stages numbered PNGs or OpenEXR images as one image sequence. */
  stageSequence?(
    files: readonly (File | RangeFile)[],
    options: {
      readonly frameRate: { readonly num: number; readonly den: number };
      readonly missing: "reject" | "hold" | "blank";
      /** Source ID to stage the frames under: the asset's own for a relink, else a new one. */
      readonly id?: string;
      /** The first frame's thumbnail. Default `true`. */
      readonly thumbnail?: ThumbnailOption;
    },
    signal: AbortSignal,
  ): Promise<StagedAsset & { readonly name?: string }>;
}
/** The parts of a dedicated worker's global (`self`) that `installEditorWorker` uses. */
export interface EditorWorkerScope {
  onmessage: ((event: MessageEvent) => void) | null;
  postMessage(message: unknown, transfer?: Transferable[]): void;
}
/** Options of `createBrowserBridge`. */
export interface BrowserBridgeOptions {
  /** Session the bridge previews, imports into and exports. Disposing it disposes the bridge. */
  readonly editor: EditorSession;
  readonly runtimeAssets?: RuntimeAssets;
  /** Defaults to `createMediaAdapter(runtimeAssets)`. */
  readonly mediaAdapter?: BrowserMediaAdapter;
  /** Defaults to `createProxyStore(runtimeAssets)`, which keeps proxies in origin storage. */
  readonly proxyStore?: ProxyStoreLike;
  /**
   * The most imported media files (videos, images, audio, fonts, LUTs) this session holds at
   * once, default 128. Media removed from the document still counts while undo or redo can bring
   * it back. Rasterized text and adopted proxies are not counted. An import past the limit is
   * refused with `EditorError` `resource_budget` and changes nothing.
   */
  readonly resourceLimit?: number;
  /** `false` renders picture only: no AudioContext opens and playback runs on the wall clock. */
  readonly audio?: boolean;
  /**
   * `false` derives no waveform peaks after an import, which reads each audio file, and each video
   * file with sound, whole; assets keep `peaks: null`. Default `true`.
   */
  readonly waveforms?: boolean;
  /**
   * Overrides the preview worker's request deadlines (`WorkerPreviewOptions.requestTimeoutMs`).
   * A request past it gives the worker up: the main-thread renderer takes over the surface and
   * `onError` receives one `preview_worker_failed`.
   */
  readonly workerRequestTimeoutMs?: number;
  /**
   * Receives errors no caller awaits, such as a failed preview render or audio that did not start.
   * The bridge keeps running after each. An engine that crashes while it draws is replaced; one
   * that crashes again on the same project is reported once as `preview_crashed`, and the preview
   * draws again once the project changes or it is bound again.
   */
  readonly onError?: (error: unknown) => void;
  /**
   * The engine's asset decisions (fingerprint comparison, conform), the line breaks text is drawn
   * with and the fonts it finds. Defaults to the packaged wasm module, loaded on first use.
   */
  readonly assetDecisions?: AssetBinding & TextBreaksBinding & TextFontsBinding;
  /**
   * Preview resolution scale relative to the document's size, above 0 and at most 8, default 0.5.
   * At 1, text and effects match export pixel for pixel. See `BrowserBridge.setPreviewScale`.
   */
  readonly previewScale?: number;
  /**
   * The most shutter samples the preview averages a clip or transform node marked `motion_blur`
   * from: an integer from 0 to 64, rounded down to a power of two, default 8. Below 2 those layers
   * are drawn unblurred; `null` takes as many as the project's `settings.shutter` allows. Export
   * always uses the project's shutter. See `BrowserBridge.setPreviewShutterSamples`.
   */
  readonly previewShutterSamples?: number | null;
  /**
   * SDR video pixel conversion path of the preview (defaults to `engine`; HDR and declared-color
   * sources always use `engine`). Exports take {@link BrowserExportOptions.videoConversion}
   * instead, and timeline frames an extractor reads are always converted by `engine`.
   * - `engine`: copies planes and converts via engine shader (matches native export).
   * - `browser`: skips the copy (faster) but ignores stream chroma siting.
   * - Invalid values throw `EditorError` `invalid_video_conversion`.
   */
  readonly videoConversion?: "engine" | "browser";
  /**
   * `"auto"` (the default) draws with a hardware GPU through WebGPU or WebGL2, else with the
   * engine's CPU renderer (also when only a software adapter exists). `"gpu"` accepts any adapter,
   * software included. `"cpu"` uses the CPU renderer, which cannot draw runtime effects. GPU-loss
   * recovery may still move the preview, or an export retry that draws no runtime effect, to the
   * CPU. `capabilities.renderer`
   * reports the preview's. Another value is refused when the bridge is made, with a `RangeError`.
   */
  readonly renderer?: "auto" | "gpu" | "cpu";
  /**
   * Handling of HDR video this browser decodes only to frames the engine cannot read and has no
   * software decoder for (10-bit HEVC HDR in Chrome). `preview-degraded` (the default) imports it,
   * previews it through the browser's tone mapping with `previewIssue` set, and makes `startExport`
   * refuse exports that show it (`unsupported_media`, its cause a `PlanarDecodeUnavailableError`).
   * A native host (`@alpha2-sh/node`, Python, or the CLI) can export such a project. `refuse`
   * refuses the import (`unsupported_media`). Another value is refused when the bridge is made
   * (`RangeError`).
   */
  readonly hdrWithoutPlanes?: "refuse" | "preview-degraded";
}
/** One stem of a browser export; see {@link BrowserExportOptions.stems}. */
export interface BrowserExportStem {
  /** The track or bus whose signal is written. */
  readonly node: { readonly track: string } | { readonly bus: string };
  /** Read after the node's fader and pan (`post_fader`, the default) or before them. */
  readonly tap?: "post_fader" | "pre_fader";
  /** Default `mp4`, written as `.m4a`; `wav` takes the PCM codecs. */
  readonly container?: "mp4" | "mov" | "mkv" | "webm" | "wav";
  /** Defaults as {@link BrowserExportOptions.audioCodec}; `pcm-f32` for `wav`. */
  readonly audioCodec?: "aac" | "opus" | "pcm-f32" | "pcm-s24" | "pcm-s16";
  /** Defaults to the export's `audioQuality`. Does not apply to PCM. */
  readonly audioQuality?: string;
  /**
   * Where the stem is written; as {@link BrowserExportOptions.output}. Its file is named
   * `<project>.<track or bus id>`, with `.pre` for a pre-fader stem, and the container's audio
   * extension.
   */
  readonly output?: ExportOutputTarget;
}
/** One attempt's read of an {@link ExportHostAudio}. */
export interface ExportHostAudioReader {
  /**
   * The next `frames` samples: exactly that many finite samples for the left and the right channel.
   * Reads follow each other without a gap, one at a time, and the arrays may be reused by the next.
   * `signal` aborts when the export is cancelled.
   */
  read(
    frames: number,
    signal?: AbortSignal,
  ):
    | readonly [Float32Array, Float32Array]
    | Promise<readonly [Float32Array, Float32Array]>;
  /** Called once, after the last read or when the export fails or is cancelled. */
  close(): void;
}
/** Stereo sound a host mixes itself, read in blocks while the export writes its frames. */
export interface ExportHostAudio {
  /** Samples per second, which must be the project's. */
  readonly sampleRate: number;
  /**
   * Starts reading at `startSample`, counted from the project's start at `sampleRate`. A retried
   * export opens it again.
   */
  open(startSample: number): ExportHostAudioReader;
}
/** Options of `BrowserBridge.startExport`. */
export interface BrowserExportOptions {
  /**
   * Default `true`. `false` writes the mix alone, as the only stream of the file, over the range
   * an export with video covers: no frame is rendered and the engine draws on the CPU, so no GPU
   * device is opened. `videoCodec`, `videoQuality`, `videoDecode`, `videoConversion` and `memory`
   * then do not apply. Another value is refused when the export starts, with an `EditorError`
   * `invalid_export_video`.
   */
  readonly video?: boolean;
  /**
   * At most 32 audio files written beside the export, each the signal of one track or bus over
   * the export's range, read before the master: it carries no master effects, master gain or
   * limiter. The artifact's `stems` holds them in the order asked. They need the export's audio;
   * a stem naming a node the project lacks, or a codec this browser cannot encode, is refused
   * before the export renders, as `INVALID_INPUT`.
   */
  readonly stems?: readonly BrowserExportStem[];
  /**
   * File format, default `mp4`. It limits the codecs (see `alpha2/containers`): `mov` takes no
   * VP9, AV1 or Opus, and `webm` takes only VP9, AV1 and Opus. `wav` holds sound only (`video:
   * false`), as PCM. Other codecs are refused before the export renders, as `INVALID_INPUT`.
   */
  readonly container?: "mp4" | "mov" | "mkv" | "webm" | "wav";
  /**
   * Defaults to the container's (`avc`, or `vp9` for `webm`). A codec this browser does not encode
   * ({@link BrowserBridge.videoEncoders}) is refused before the export renders, as `INVALID_INPUT`.
   */
  readonly videoCodec?: "avc" | "hevc" | "vp9" | "av1";
  /**
   * Defaults to the first of the container's audio codecs this browser encodes (AAC then Opus for
   * `mp4` and `mkv`, AAC for `mov`, Opus for `webm`). A codec this browser cannot encode is refused
   * before the export renders, as `INVALID_INPUT`. `wav` takes `pcm-f32` (its default, the mix's
   * own samples), `pcm-s24` or `pcm-s16` (rounded to the nearest integer, a tie to the even one,
   * and clipped, without dither), which need no encoder.
   */
  readonly audioCodec?: "aac" | "opus" | "pcm-f32" | "pcm-s24" | "pcm-s16";
  /**
   * Engine quality level (`very-low`, `low`, `medium`, `high`, `very-high`), default `high`. The
   * engine resolves it to a bitrate for the codec, size and frame rate, as for a native export. An
   * object asks for that rate instead.
   */
  readonly videoQuality?: VideoQualityRequest;
  /** An engine quality level for the audio, default `high`. */
  readonly audioQuality?: string;
  /**
   * Default `true`. Audio is written only when an audible source is shown. An export with audio is
   * refused before it renders if this browser encodes none of the container's audio codecs.
   */
  readonly includeAudio?: boolean;
  /**
   * The export's sound, instead of the project's: no sound of the project is decoded or mixed.
   * Refused before any output opens, as an `ExportFailureError` `INVALID_INPUT`, with `loudness` or
   * `stems`, which the engine's own mix gives, or at another sample rate than the project's; and
   * with `video: false` when the export starts, as an `EditorError` `invalid_export_video`. Not
   * read with `includeAudio: false`.
   */
  readonly hostAudio?: ExportHostAudio;
  /**
   * Normalizes the mix to `targetLufs` (-60 to 0 LUFS) under `truePeakCeilingDbtp` (-20 to 0
   * dBTP, default -1), as on every host: the export's audio is mixed once to measure it, then
   * written with the planned gain. Refused before any output opens, as an `ExportFailureError`
   * `INVALID_INPUT`, for a value out of range, with `includeAudio: false`, or when no source the
   * project uses is audible. The artifact's `report.loudness` holds the target, `measured` (before
   * the gain), `applied` (`null` for a silent mix) and `output` (as written).
   */
  readonly loudness?: {
    readonly targetLufs: number;
    readonly truePeakCeilingDbtp?: number;
  };
  /**
   * Exact export frame rate as `num / den` (`{ num: 30000, den: 1001 }` for 29.97), instead of the
   * project's. `num` and `den` must be positive 32-bit integers giving a frame at least one tick
   * long, else the export is refused when it starts with an `EditorError` `invalid_frame_rate`.
   */
  readonly frameRate?: { readonly num: number; readonly den: number };
  /**
   * `original` (the default) reads originals and refuses without them; `proxies` reads fresh
   * proxies where there are some. `startExport` reads the proxies the bridge has found: kept
   * proxies of online sources are found by `conform("export_proxy")` or `nativeAssets` with
   * `media: "proxies"`, so call one of them first.
   */
  readonly media?: "original" | "proxies";
  /**
   * Where the file is written. `opfs` (the default where supported) streams to a temporary
   * origin-private file that the job's artifact holds until released. `file` streams to a file the
   * user picked (`showSaveFilePicker`, obtained during the click that started the export). `memory`
   * is for small outputs: the export is refused before it starts when its estimated size, with
   * room for buffer growth and copies, passes `maxBytes` (default 512 MiB). Without a disk API the
   * export falls back to `memory` under the same limit.
   */
  readonly output?: ExportOutputTarget;
  /**
   * `inFlightBytes` bounds the rendered frames held at once (GPU readbacks and copies queued for
   * the encoder), default 128 MiB. The export is refused before it starts when one frame's readback
   * and copy cannot fit. The result's `performance.memory` reports the budget, the least one frame
   * needed, the most held, and how often the budget waited.
   */
  readonly memory?: { readonly inFlightBytes?: number };
  /**
   * `auto` (the default) lets the browser pick, a hardware decoder where it has one. `software`
   * decodes on the CPU so no frame is read back from the GPU; a source the browser has no software
   * decoder for decodes as `auto` and is listed in the result's `report.decodeFallbacks`
   * (`kind: "software-unavailable"`). Another value is refused when the export starts, with an
   * `EditorError` `invalid_video_decode`.
   */
  readonly videoDecode?: "auto" | "software";
  /**
   * SDR video pixel conversion path of this export: `engine` (the default, whatever the preview
   * uses) or `browser`, as `BrowserBridgeOptions.videoConversion` describes them. The result's
   * `report.videoConversion` says which ran. Another value is refused when the export starts, with
   * an `EditorError` `invalid_video_conversion`.
   */
  readonly videoConversion?: "engine" | "browser";
  /**
   * What an export does with audible sources whose audio this browser cannot decode
   * (`RuntimeAsset.audioDecodable` `false`): `refuse` (the default) refuses the export before it
   * renders; `silence` writes them silent. The result's `report.silentAudioSources` lists the
   * sources written silent either way (empty when none).
   */
  readonly undecodableAudio?: "refuse" | "silence";
}
/** Where a browser export writes its file. */
export type ExportOutputTarget =
  | { readonly kind: "opfs" }
  | { readonly kind: "file"; readonly handle: FileSystemFileHandle }
  | { readonly kind: "memory"; readonly maxBytes?: number };
/** A source's proxy, as the bridge keeps it. */
export interface ProxyStatus {
  /** Whether a proxy made from the recorded media by the store's recipe of now is kept. */
  readonly available: boolean;
  /**
   * Whether the proxy kept was made by another recipe. It is read only while its original is
   * offline, and `generateProxy` makes it again.
   */
  readonly outdated: boolean;
  /** Progress of one being made, from 0 to 1, or `null`. */
  readonly generating: number | null;
  /** What preview reads for the source now. */
  readonly reading: "original" | "proxy" | "unavailable";
}
/** A proxy kept in this browser's storage, by its original's SHA-256. */
export interface KeptProxy {
  readonly hash: string;
  readonly bytes: number;
}
/** What a proxy removal did: the hashes removed, and those left because a page reads them. */
export interface ProxyRemoval {
  readonly removed: readonly string[];
  readonly inUse: readonly string[];
}
/**
 * What a kept proxy holds. The engine reads a proxy in place of its original only when `made_from`
 * is the original's fingerprint, the shape and duration agree, and the audio sample rate is the
 * original's.
 */
export interface ProxyRecord {
  readonly made_from: MediaFingerprint;
  /** The {@link ProxyStoreLike.recipe} it was made by; without one the proxy is outdated. */
  readonly recipe?: string;
  readonly width: number;
  readonly height: number;
  readonly frame_rate?: { readonly num: number; readonly den: number };
  readonly duration_ticks?: number;
  /** Left out for a proxy without audio. */
  readonly audio_sample_rate?: number;
  /**
   * Every audio stream of the file, in container order. Left out for a proxy without audio and for
   * one that lacks streams of its original: it has the one played by default, and a clip that names
   * a stream reads the original.
   */
  readonly audio_streams?: readonly AudioStreamFacts[];
}
/** A proxy as a {@link ProxyStoreLike} gives it: its record and an MP4 file to read. */
export interface StoredProxy {
  readonly record: ProxyRecord;
  /**
   * The file, or a reference to where it is kept. With a `path`, `nativeAssets` sends the path
   * instead of the bytes.
   */
  readonly file: File | RangeFile | MediaReference;
}
/** Keeps a stored proxy in use until released. */
export interface ProxyHold {
  release(): Promise<void> | void;
}
/** Options of {@link ProxyStoreLike.generate}. */
export interface ProxyGenerateOptions {
  /** Aborts when the proxy is no longer wanted, or when an export takes its place. */
  readonly signal?: AbortSignal;
  /** Takes the fraction done, from 0 to 1. */
  readonly onProgress?: (fraction: number) => void;
  /** The proxy's longer displayed edge in pixels; default 960. */
  readonly longEdge?: number;
  /** `true` asks for the answer's `hold`. */
  readonly hold?: boolean;
}
/**
 * Where a bridge finds, makes and keeps proxies, by the lowercase hex SHA-256 of their originals.
 * `createProxyStore` makes the built-in one; an application gives its own as
 * {@link BrowserBridgeOptions.proxyStore}, for example to keep proxies on disk.
 */
export interface ProxyStoreLike {
  /**
   * Names how {@link ProxyStoreLike.generate} makes proxies now. A kept proxy whose record has
   * another value is outdated. A store that makes its proxies with `generateProxy` of
   * `@alpha2-sh/node` gives the host's `capabilities.features.proxyGeneration.recipe`.
   */
  readonly recipe: string;
  /** The proxy kept for `hash`, or `null`. */
  find(hash: string): Promise<StoredProxy | null>;
  /**
   * Keeps the proxy of `hash` in use until released, whether one is kept yet or not. The bridge
   * holds a proxy as long as it reads it.
   */
  hold(hash: string): Promise<ProxyHold>;
  /**
   * Makes and keeps the proxy of `file`, or gives the kept one of that size and recipe. Its record is
   * `made_from` the `fingerprint` given, and its size is the original's displayed size scaled to
   * `longEdge`, never enlarged, each edge rounded to an even number. A kept proxy of another size
   * or recipe is replaced, or refused with `EditorError` `proxy_in_use` while held.
   *
   * The bridge asks for one proxy at a time. Reject with `signal.reason` once `signal` aborts, and
   * keep nothing; the bridge asks again after an export that took its place. With `hold` left out
   * of the answer the bridge calls {@link ProxyStoreLike.hold}.
   */
  generate(
    file: File | RangeFile,
    fingerprint: MediaFingerprint,
    options?: ProxyGenerateOptions,
  ): Promise<StoredProxy & { readonly hold?: ProxyHold }>;
  list(): Promise<KeptProxy[]>;
  /** Removes the proxies of `hashes` except those in use; a hash with none kept counts as removed. */
  remove(hashes: readonly string[]): Promise<ProxyRemoval>;
}
/** A rectangle in fractions of the canvas, y down, as a text style's `position` is. */
export interface CanvasRect {
  readonly left: number;
  readonly top: number;
  readonly right: number;
  readonly bottom: number;
}

/**
 * Where a text generator's text lies on its picture, before the clip's transform and effects.
 * Returned by {@link BrowserBridge.measureText}.
 */
export interface TextBounds {
  /**
   * The box the style's `anchor` and `position` place: `max_width` wide, every line's em box tall,
   * plus outline and background padding.
   */
  readonly layout: CanvasRect;
  /**
   * From the leftmost line start to the rightmost line end, as tall as `layout`, with the same
   * padding. It moves only when line advances change, not glyph ink, so it gives steady handles.
   */
  readonly content: CanvasRect;
  /**
   * What the text draws (glyphs, outline, background boxes), within about a pixel of sampling
   * spread. `null` when the text draws nothing (only spaces).
   */
  readonly ink: CanvasRect | null;
  readonly lineCount: number;
}

/** The renderer that draws the bound preview, in {@link BrowserBridge.capabilities}. */
export interface PreviewRenderer {
  /** `"gpu"`, or `"cpu"`: the engine's CPU renderer in wasm. */
  readonly renderer: "gpu" | "cpu";
  /**
   * Why it draws on the CPU: no hardware GPU (a refused software adapter is named), or a GPU loss
   * moved the preview there. `null` on a GPU.
   */
  readonly rendererReason: string | null;
  readonly backend: "webgpu" | "webgl2" | "cpu" | null;
  /** The GPU adapter as the browser names it; `null` on the CPU or when it names none. */
  readonly adapter: string | null;
  /**
   * Whether runtime effects draw. On the CPU renderer each one a loaded project draws is reported
   * once as `effect_unavailable`, and an export that draws one fails with `EFFECT_ERROR`.
   */
  readonly runtimeEffects: boolean;
}

/**
 * The browser runtime of one editor session, made by `createBrowserBridge`. Times are integer
 * ticks (120000 per second). Methods that change the document dispatch through the session, so
 * they are undoable.
 */
/** The levels of one block of preview audio (see `BrowserBridge.subscribeAudioLevels`). */
export interface AudioLevels {
  /** The project-rate timeline sample the block starts at. */
  readonly timelineSample: number;
  readonly frames: number;
  /**
   * Every track and bus the mix runs (one that a solo or mute leaves out is absent), then the
   * master. Measured after the fader and pan; the master after its limiter.
   */
  readonly nodes: readonly AudioNodeLevels[];
}

export interface AudioNodeLevels {
  readonly node: AudioNodeRef | "master";
  /** The largest sample magnitude of the left and right channel. */
  readonly peak: readonly [number, number];
  /** The root mean square of the left and right channel. */
  readonly rms: readonly [number, number];
}

/** A wasm plugin the bridge runs: loaded with `loadPlugin`, or where its manifest is. */
export type BridgePlugin =
  | {
      readonly manifest: string | URL;
      readonly sha256: string;
      /** The most linear memory the module may have; the loader's default when left out. */
      readonly memoryBytes?: number;
      /** Fetches the plugin's files; `globalThis.fetch` when left out. */
      readonly fetch?: typeof fetch;
      /** What fills each resource slot, as `loadPlugin` takes it. */
      readonly supplied?: Readonly<
        Record<string, import("alpha2/plugins").SuppliedSource>
      >;
    }
  | import("alpha2/plugins").LoadedPlugin;

type WithoutBlob<Output> = Output extends unknown
  ? Omit<Output, "blob">
  : never;

/** One output of {@link BrowserBridge.process}: its file, what it holds and what made it. */
export type ProcessedFile = WithoutBlob<
  import("alpha2/process").BrowserProcessOutput
> & {
  readonly file: File;
  /** For {@link BrowserBridge.importFiles}, which records it on the file's source. */
  readonly madeBy: import("alpha2/project").SourceMadeBy;
};

/** The wasm module's answers about the fonts a project's texts draw with. */
export interface TextFontsBinding {
  readonly WasmTextMeasurer: new () => {
    clearFonts(): void;
    addFont(family: string, bytes: Uint8Array, faceIndex: number): void;
    unmatchedFontFamilies(projectJson: string): string[];
    free(): void;
  };
  projectDrawsText(projectJson: string): boolean;
}
/** A font asset without its file that a shown text needs. */
export interface OfflineFont {
  readonly asset_id: string;
  readonly name: string;
  /** The family names recorded at its import; empty for a font imported before they were. */
  readonly families: readonly string[];
}
/** The engine's report on the document's media, and the fonts its shown texts lack. */
export interface EditorConformReport extends ConformReport {
  /** True when no issue and, for an export purpose, no offline font blocks the purpose. */
  readonly ready: boolean;
  readonly offline_fonts: readonly OfflineFont[];
  /** Sorted families that text, caption and layout styles name and no font here has. */
  readonly unmatched_font_families: readonly string[];
}
export interface BrowserBridge {
  /** Where the preview renders: nowhere until `bindPreview`, then a worker or the main thread. */
  readonly previewBackend: "unbound" | "worker" | "main-thread";
  /** How many times the preview was made again after its GPU device or WebGL context was lost. */
  readonly previewRecoveries: number;
  /**
   * What this page can do; `release`, `gpu`, `color` and `renderer` are `null` until a preview is
   * bound. `features.preview` and `features.export` need no GPU: without one the engine draws on
   * the CPU.
   */
  readonly capabilities: Omit<CapabilityReport<null, null>, "release"> & {
    readonly release: string | null;
    readonly renderer: PreviewRenderer | null;
    readonly features: Readonly<
      Record<
        "preview" | "audioPreview" | "transportRate" | "worker" | "export",
        Capability
      >
    >;
  };
  /** The playhead, in ticks. */
  readonly tick: number;
  readonly playing: boolean;
  /**
   * Runtime resources currently held, counted or not (see `BrowserBridgeOptions.resourceLimit`).
   */
  readonly resourceCount: number;
  /**
   * Preview output volume from 0 to 1, a monitor control outside the project and exports. Kept by
   * the bridge across bindings. Throws for a value outside that range.
   */
  setMonitorVolume(value: number): void;
  /** The monitor volume `setMonitorVolume` last set; 1 until then. */
  readonly monitorVolume: number;
  /**
   * Shifts the preview picture against its sound by `ms` milliseconds (positive shows it later),
   * for output delay the browser does not report, such as a wireless headset's. When the picture is
   * ahead, a play stays on the last frame until its sound is over. Kept across bindings. Throws for
   * a value that is not finite or beyond 2000 ms either way.
   */
  setAudioOffset(ms: number): void;
  /** The offset `setAudioOffset` last set; 0 until then. */
  readonly audioOffsetMs: number;
  /** Logs every source upload of the preview renderer to the console. Kept across bindings. */
  setTraceUploads(value: boolean): void;
  /**
   * Turns per-pass GPU and CPU timing of the preview renderer on or off (off by default); the
   * passes then appear in `diagnostics`. Kept across bindings.
   */
  setPassTiming(enabled: boolean): void;
  /** The preview resolution scale (see `BrowserBridgeOptions.previewScale`). */
  readonly previewScale: number;
  /**
   * Renders the preview at `scale` times the document's size and redraws the current frame;
   * resolves once drawn. The bound canvas's backing store takes the render size, so size the canvas
   * on the page with CSS (as `EditorPreview` does). Rejects with `invalid_preview_scale` unless the
   * scale is above 0 and at most 8.
   */
  setPreviewScale(scale: number): Promise<void>;
  /** The preview's shutter sample cap (see `BrowserBridgeOptions.previewShutterSamples`). */
  readonly previewShutterSamples: number | null;
  /**
   * Caps the preview's shutter samples at `samples` (see
   * `BrowserBridgeOptions.previewShutterSamples`) and redraws the current frame; resolves once
   * drawn. On the CPU renderer each sample costs about one more drawing of the layer, so a preview
   * there may want 0 or 2. Rejects with `invalid_preview_shutter_samples` unless `samples` is
   * `null` or an integer from 0 to 64.
   */
  setPreviewShutterSamples(samples: number | null): Promise<void>;
  /**
   * The latest diagnostics sample of the preview renderer (taken at most every 250 ms), or `null`.
   * Its `host` block adds to the renderer's timing:
   * - `renders`: frames the player drew;
   * - `unchanged`: frames equal to the one shown, so neither drawn nor presented;
   * - `skippedRequests`: playback refreshes that needed no new frame;
   * - `bitmapTransfers`: frames copied to the bound canvas from another surface;
   * - `renderSize`: `[width, height]` frames render at;
   * - `previewScale`, `previewShutterSamples`, and `backend` (`worker` or `main-thread`);
   * - `audioLatencySource`: `output-latency`, `output-timestamp`, `base-only`, or `null` if silent;
   * - `projectLoads`: projects loaded, `projectFullLoads` of them as one whole text;
   * - `projectBytesSerialized`, `projectBytesSent`: characters of project JSON written for the
   *   loads and handed to the engine;
   * - `projectPartsSent`, `projectPartsReused`: large parts handed over, and those it still held;
   * - `lastProjectLoadMs`: how long the last load took, writing the JSON included.
   * Counters are cumulative (`renders`, `unchanged` and those of project loads per renderer, the
   * others since `bindPreview`): subtract two samples for a rate.
   */
  readonly diagnostics: Readonly<Record<string, unknown>> | null;
  /** The engine's built-in effects and transitions; `null` until a preview is bound. */
  readonly catalog: BuiltinEffectCatalog | null;
  /**
   * Register bridge-scoped runtime effects and transitions (`id@version`), persisting across
   * project loads and GPU recovery.
   * - With a preview bound, compiles all-or-none; without one, compiles on `bindPreview` (reporting
   *   refusals via `onError` as `invalid_effect`).
   * - Re-registering an identical definition is a no-op; a conflicting definition rejects with
   *   `effect_conflict`. Also rejects with `invalid_effect` or `disposed`.
   */
  registerEffects(definitions: readonly EffectDefinition[]): Promise<void>;
  /**
   * Source `id` of the draft: its original while online, even where preview reads a proxy (see
   * {@link BrowserBridge.setPreviewMedia}), else the kept proxy standing in for it. Use
   * {@link BrowserBridge.hasOriginal} to ask whether the original itself is linked.
   */
  getAsset(id: string): RuntimeAsset | null;
  /**
   * Notifies when derived runtime data (such as waveform peaks, or a changed
   * {@link RuntimeAsset.report}) arrives for an imported asset. What a listener throws becomes an
   * uncaught error.
   */
  subscribeAssets(listener: () => void): () => void;
  /**
   * Calls `listener` with the levels of each block of preview audio as it is heard, whether the
   * preview renders in a worker or on the main thread. The engine measures levels while at least
   * one listener is subscribed; calling the returned function unsubscribes. Kept across bindings.
   *
   * A block is delivered once the playhead's audio, output latency and the audio offset included,
   * reaches its `timelineSample`; blocks of one mix whose tracks and buses lead by different
   * latencies arrive as separate events. Nothing arrives while paused, nor without audio preview.
   */
  subscribeAudioLevels(listener: (levels: AudioLevels) => void): () => void;
  /**
   * Why the viewer holds its last frame, or `null` when it is current (a composition at the
   * playhead cannot draw its output yet, or its media could not be read, `unreadable_media`; the
   * next draw reads again). Also set while an HDR source shows through the browser's
   * own tone mapping (see `BrowserBridgeOptions.hdrWithoutPlanes`) and while a text draws without
   * the imported font it needs (`offline_fonts` of {@link conform}); neither can export here.
   */
  readonly previewIssue: string | null;
  /** Notifies when {@link previewIssue} changes. */
  subscribePreview(listener: () => void): () => void;
  /**
   * Draws the preview on `canvas`. Rejects only when the surface cannot be bound (the GPU would not
   * start); a first frame that cannot render, such as one with unlinked media, goes to `onError`
   * and is drawn by the next edit or seek. If the preview worker fails, the main-thread renderer
   * takes over the same surface: `previewBackend` becomes `main-thread` and `onError` receives one
   * `EditorError` `preview_worker_failed` (a worker that loses its GPU recovers without a report).
   * The worker is not restarted until the next `bindPreview`.
   */
  bindPreview(canvas: HTMLCanvasElement | OffscreenCanvas): Promise<{
    readonly canvas: HTMLCanvasElement | OffscreenCanvas;
    dispose(): Promise<void>;
  }>;
  /**
   * Stage `files` and add them to the document in one undoable transaction (all-or-none).
   * - `relinkId`: replaces that single asset's media while keeping its ID, name and clips and the
   *   project source's own fields (a declared `color_metadata`, `made_by`); the locator, audio
   *   and fingerprint come from the new file, whose provider keeps the project's choices.
   * - {@link MediaReference} URLs must support range requests (`unreadable_media` otherwise).
   *   When the file at the URL is replaced later (another length, or another strong `ETag` where
   *   the server exposes it), reading it fails with `media_changed`: import or relink it again.
   * - `contentHash: false`: fingerprints record no `content_sha256`, so a file is not read whole
   *   (a long original over the network). A relink then compares the probed evidence only,
   *   `generateProxy` refuses the asset with `missing_asset`, and the asset is offline after
   *   `EditorSession.open`.
   * - `thumbnail` (default `true`): the size of each picture's thumbnail. With `false` it is
   *   `null` and none of a video's pictures is decoded.
   * - `resources`: the files the SVG and Lottie documents among `files` refer to. A document draws
   *   without a file that is not given, and its {@link RuntimeAsset.report} names it as
   *   `missing_image`. Refused as `invalid_resources` when no file is such a document. A relink
   *   replaces them too, so it gives them again.
   * - `madeBy`: what made each file, one entry per file in their order, `null` for a file nothing
   *   made; {@link process} gives it with each output. The file's source records it as `made_by`; on
   *   a relink an entry replaces the one the source has.
   * - Rejects on staging failure, `signal` abort, `invalid_thumbnail`, `invalid_resources`,
   *   `stale_import`, `missing_asset`, `relink_conflict`, or, for a `madeBy` of another length or
   *   with an entry a project cannot hold, `invalid_command`.
   */
  importFiles(
    files: readonly (File | MediaReference)[],
    options?: {
      signal?: AbortSignal;
      relinkId?: string;
      contentHash?: boolean;
      thumbnail?: ThumbnailOption;
      resources?: ResourceFiles;
      madeBy?: readonly (import("alpha2/project").SourceMadeBy | null)[];
    },
  ): Promise<{ assetIds: string[] }>;
  /** `importFiles([file], { relinkId: id })`. */
  relink(
    id: string,
    file: File | MediaReference,
    options?: {
      signal?: AbortSignal;
      thumbnail?: ThumbnailOption;
      resources?: ResourceFiles;
    },
  ): Promise<{ assetIds: string[] }>;
  /**
   * Imports numbered PNGs as one image sequence at `frameRate` (the project's by default). A gap in
   * the numbering is refused unless `missing` holds or blanks it.
   */
  importSequence(
    files: readonly (File | MediaReference)[],
    options?: {
      frameRate?: { readonly num: number; readonly den: number };
      missing?: "reject" | "hold" | "blank";
      signal?: AbortSignal;
      thumbnail?: ThumbnailOption;
    },
  ): Promise<{ assetIds: string[] }>;
  /**
   * Relinks an image sequence to its frames at the recorded frame rate and gap rule, keeping what a
   * `relinkId` import keeps; the engine decides whether the frames match the recorded sequence.
   * Refused for an asset that is not an image sequence.
   */
  relinkSequence(
    id: string,
    files: readonly (File | MediaReference)[],
    options?: { signal?: AbortSignal; thumbnail?: ThumbnailOption },
  ): Promise<{ assetIds: string[] }>;
  /**
   * Moves the playhead to `tick`, pausing playback, and renders that frame. Resolves `true` when
   * the frame was drawn and `false` when a later seek or edit superseded it or nothing is bound.
   * A frame that takes long to decode shows as the keyframe before it until then.
   * Rejects for a tick that is not a non-negative safe integer (`invalid_time`) and when the
   * frame fails to render.
   */
  seek(tick: number): Promise<boolean>;
  /**
   * Start playback from the playhead at `rate` (negative reverses) under `policy` (default
   * `drop_video_keep_audio`), stopping at export/content end or looping with `loop`. Nothing past
   * that end is heard, and a loop goes on without a gap, `playing` staying `true`.
   * - Audio plays only at `rate === 1` when allowed; audio startup failures (>3 s) or undecodable
   *   streams fall back to silence and report `audio_unavailable` via `onError`.
   * - An edit is shown and heard while playback goes on, its sound after what is already buffered
   *   (under 0.5 s). An edit of the sample rate or frame rate starts playback again from the
   *   playhead.
   * - Rejects with `invalid_rate` (zero/non-finite) or `invalid_policy`.
   */
  play(
    rate?: number,
    options?: { loop?: boolean; policy?: PlaybackPolicy },
  ): Promise<void>;
  /** Stops playback and audio; the playhead stays where it was. */
  pause(): void;
  /**
   * Import an `.srt` or WebVTT `.vtt` subtitle file into a captions bin asset (`skipped` counts
   * non-cue blocks; use `captionTrackCommands` to place on the timeline).
   * - Rejects with `EditorError` `invalid_captions` (over `MAX_CAPTION_FILE_BYTES`, missing WebVTT
   *   header, over `MAX_CAPTION_FILE_CUES`, or over `MAX_CUES_AT_ONCE`) or `invalid_text` (not UTF-8/UTF-16 BOM).
   */
  importCaptions(file: File): Promise<{ assetId: string; skipped: number }>;
  /**
   * The font families caption styles can name in `font_family`: the document's font assets and
   * the runtime's fonts, in fallback order, deduplicated, as read from the fonts' name tables.
   */
  captionFontFamilies(): Promise<string[]>;
  /**
   * Where the engine draws a text generator's text (see {@link TextBounds}), laid out as preview
   * does at the draft's canvas size, without rendering. The clip's transform maps these rectangles
   * like the rest of its picture.
   *
   * Rejects an invalid text generator (`INVALID_INPUT`), one with no fonts to draw it, and after
   * the bridge is disposed (`disposed`).
   */
  measureText(
    generator: Extract<Generator, { type: "text" }>,
  ): Promise<TextBounds>;
  /**
   * Where every box of a layout generator lies at picture time `time` (whole ticks) and whether
   * anything overflows (see `alpha2/layout`'s `LayoutBounds`), laid out as preview does at the
   * draft's canvas size, without rendering. The clip's transform maps these rectangles like the
   * rest of its picture.
   *
   * Rejects an invalid layout generator (`INVALID_INPUT`), a layout with text and no fonts to draw
   * it, and after the bridge is disposed (`disposed`).
   */
  measureLayout(
    generator: Extract<Generator, { type: "layout" }>,
    time?: number,
  ): Promise<LayoutBounds>;
  /**
   * The files a native export of `document` (the current one by default) needs, for upload:
   * shown media (or their proxies with `media: "proxies"`), an image sequence's frames, font
   * files, LUTs, and text rendered to PNG. Media imported from a {@link MediaReference} with a
   * `path` is sent as that path, and without one as its bytes read whole. Rejects as `startExport`
   * does when the media is not ready (`ConformError`), a shown text lacks its imported font
   * (`missing_asset`) or the document does not compile. Read a proxy's `blob` before
   * `generateProxy` replaces that proxy or `removeProxies` removes it; after that its bytes may be
   * unreadable.
   */
  nativeAssets(
    document?: import("../core/document.js").EditorDocument,
    options?: Pick<BrowserExportOptions, "media">,
  ): Promise<NativeAsset[]>;
  /**
   * Run an engine edit (`remove_ranges`, `split_at`, `bake`) and commit it with `then` as one undo
   * step (`EditorSession.applyEdit`), waiting for engine load if needed.
   * - Rejects with engine `Alpha2Error` (`details.refusal`), `stale_edit`, `EditorSession.applyEdit`
   *   refusals, abort on `signal`, or `disposed`.
   */
  applyEdit(
    request: import("alpha2/apply-edit").EditRequest,
    options?: {
      readonly then?: readonly import("../core/commands.js").Command[];
      readonly label?: string;
      readonly signal?: AbortSignal;
    },
  ): Promise<{
    readonly document: import("../core/document.js").EditorDocument;
    readonly report: import("alpha2/apply-edit").EditReport;
  }>;
  /**
   * What {@link extract} and {@link process} run: the kinds of plugin, the inputs they read for
   * each media, the artifacts they run and whether they fill resource slots. `pluginProblem` from
   * `alpha2/plugins` says, from a manifest, why a plugin would not run here.
   */
  pluginCapabilities(): import("alpha2/plugins").PluginCapabilities;
  /**
   * Run a client `extractor` or wasm `plugin` (preloaded via `loadPlugin` or `{ manifest, sha256 }`)
   * over a source's original media or the timeline; commit `{ result, read }` with
   * `EditorSession.applyExtraction`.
   * - Timeline video renders via the CPU renderer at export quality; audio is mixed without
   *   loudness normalization (master post-limiter or `run.input.node`/`tap`).
   * - `onProgress` reports plugin loading (`phase: "load"`) and extraction progress.
   * - Rejects with `invalid_command` (must pass exactly one of `plugin`/`extractor`),
   *   `missing_asset`, `unsupported_media`, `PLUGIN_*`, `INVALID_INPUT`, `INVALID_EMIT`,
   *   `EXTRACTOR_FAILED`, `DECODE_UNAVAILABLE` / `PLANAR_DECODE_UNAVAILABLE` (with `facts`),
   *   `FRAME_UNREADABLE`, `cancelled`, or `disposed`.
   */
  extract(
    run: import("alpha2/extractor").ExtractRun,
    options: {
      readonly plugin?: BridgePlugin;
      readonly extractor?: import("alpha2/extractor").Extractor;
      readonly signal?: AbortSignal;
      readonly onProgress?: (
        progress:
          | import("alpha2/plugins").PluginLoadProgress
          | import("alpha2/extractor").ExtractProgress,
      ) => void;
    },
  ): Promise<{
    readonly result: import("alpha2/extractor").ExtractResult;
    readonly read: import("../core/session.js").ExtractionRead;
  }>;
  /**
   * Run a client `processor` or wasm processor `plugin` over a source's original media or the
   * timeline, reading both as {@link extract} does. Resolves with one file per output, by the
   * output's name: 32-bit float WAVE for sound, MP4 for a matte. The document does not change;
   * import a file with {@link importFiles} and its `madeBy`.
   * - `onProgress` reports plugin loading (`phase: "load"`) and the run (`phase: "process"`).
   * - Rejects as {@link extract} does, with `invalid_command` unless exactly one of
   *   `plugin`/`processor` is passed, and with `ENCODE_ERROR` when the browser cannot encode a
   *   matte.
   */
  process(
    run: import("alpha2/extractor").ProcessRun,
    options: {
      readonly plugin?: BridgePlugin;
      readonly processor?: import("alpha2/extractor").Processor;
      readonly signal?: AbortSignal;
      readonly onProgress?: (
        progress:
          | import("alpha2/plugins").PluginLoadProgress
          | import("alpha2/extractor").ProcessProgress,
      ) => void;
    },
  ): Promise<{
    readonly outputs: Readonly<Record<string, ProcessedFile>>;
    readonly read: import("../core/session.js").ExtractionRead;
  }>;
  /**
   * Whether the document's media is ready for `purpose`, as the engine decides from this session's
   * originals and kept proxies. Its `stale_data` lists the data sets whose `made_from` no longer
   * matches their source's original (`data`, `source` and the differing `fields`); the set's own
   * `made_by` in the project says how to run its extractor again. Nothing is fixed automatically.
   *
   * An imported font without its file that a shown text needs is in `offline_fonts` and blocks the
   * export purposes: relink it, remove its asset, or give the text another family. A family that no
   * imported font has is in `unmatched_font_families` and blocks nothing.
   */
  conform(
    purpose: MediaPurpose,
    document?: import("../core/document.js").EditorDocument,
  ): Promise<EditorConformReport>;
  /**
   * Generate and store a proxy in origin storage for a single-file SDR video source (serialized
   * behind active exports/proxies; restarts if preempted by an export; survives project switches).
   * - `longEdge`: the proxy's longer displayed edge in pixels, a whole number from 2 to 16384,
   *   default 960. Edges are rounded to even numbers and an original is never enlarged.
   * - One proxy is kept per original. A kept proxy of the size asked for is used as it is; one of
   *   another size, or an outdated one ({@link ProxyStatus.outdated}), is made again and replaced,
   *   and is not read meanwhile.
   * - A browser that refuses to store files (Firefox in a private window) keeps proxies in the
   *   page's memory until the page closes, at most 512 MiB together.
   * - The engine reads a proxy only when its frame rate, length, shape and sound match the original.
   *   One that does not is refused with `unsupported_media`, its `ProxyMismatch`es (`alpha2/assets`)
   *   in the error's `details.mismatches`, and is not kept. So is, before it is made, one of a file
   *   whose edit list plays several parts of its video.
   * - Rejects with `resource_limit` (that memory is full), `unsupported_media`, `missing_asset`,
   *   `invalid_proxy_long_edge`, `proxy_busy`, `proxy_in_use` (the proxy to replace is held by
   *   another page, an export, a running `nativeAssets` call or playback, or stands in for an
   *   offline source with the same media; it stays as it was), `proxy_stalled` (30 s without
   *   progress), `signal` abort, or `disposed`.
   */
  generateProxy(
    id: string,
    options?: { readonly signal?: AbortSignal; readonly longEdge?: number },
  ): Promise<void>;
  /** Whether a source has a kept proxy, the progress of one being made, and what preview reads. */
  proxyStatus(id: string): ProxyStatus;
  /**
   * Which video codecs this browser encodes for an export of the current document (its size and
   * frame rate) at `videoQuality` (default `high`). An export with a codec answered `false` is
   * refused before it renders (`INVALID_INPUT`). Each answer is the codec's whatever the parity of
   * the size: an odd size is probed at the even size the engine's own refusal names.
   */
  videoEncoders(options?: {
    readonly videoQuality?: VideoQualityRequest;
  }): Promise<
    Readonly<Record<NonNullable<BrowserExportOptions["videoCodec"]>, boolean>>
  >;
  /** Proxies this browser keeps for all projects: each original's SHA-256 and its proxy's bytes. */
  listProxies(): Promise<KeptProxy[]>;
  /**
   * Removes the kept proxies of `hashes` (originals' SHA-256). This session releases its own first
   * and refreshes the preview, which then reads the originals, also where a proxy stood in for an
   * offline one. A proxy that an export holds, that is being made, or that another page of the
   * origin reads stays and is listed in `inUse`.
   */
  removeProxies(hashes: Iterable<string>): Promise<ProxyRemoval>;
  /**
   * Whether this session holds the original media of asset `id` at the document's content revision;
   * a proxy standing in for it does not count.
   */
  hasOriginal(id: string): boolean;
  /**
   * Shows a composition node in the viewer instead of the composition's output, for preview only;
   * `null` shows the outputs.
   */
  setPreviewOutput(
    target: { readonly compositionId: string; readonly nodeId: string } | null,
  ): void;
  /** The node {@link BrowserBridge.setPreviewOutput} shows, or `null`. */
  readonly previewOutput: {
    readonly compositionId: string;
    readonly nodeId: string;
  } | null;
  /**
   * Makes preview read a fresh proxy wherever a source has one (`proxies`), or the original
   * wherever it is online (`original`, the default). Preview only: an export reads what its own
   * `media` says. {@link BrowserBridge.proxyStatus} reports what each source reads. A kept proxy
   * that cannot be staged or held goes to `onError` once (`EditorError` `proxy_unavailable`), and
   * its source reads the original.
   */
  setPreviewMedia(media: "original" | "proxies"): void;
  /** What {@link BrowserBridge.setPreviewMedia} last set. */
  readonly previewMedia: "original" | "proxies";
  /**
   * Open and add/replace a file-less provider source (e.g. `{ format: "latex", ... }`) plus
   * optional `then` commands in one undoable `asset.put`.
   * - Rejects with `EditorError` `unsupported_media` (file-backed provider; use
   *   {@link BrowserBridge.importFiles}), `unreadable_media`, `stale_import`, or a `then` refusal.
   */
  putProviderSource(
    source: {
      readonly id?: string;
      readonly name?: string;
      readonly provider: import("alpha2/project").ProviderSource;
    },
    options?: {
      signal?: AbortSignal;
      then?:
        | readonly import("../core/commands.js").Command[]
        | ((opened: {
            readonly assetId: string;
            readonly width: number | null;
            readonly height: number | null;
          }) => readonly import("../core/commands.js").Command[]);
    },
  ): Promise<{ assetId: string }>;
  /**
   * Shows another animation of a dotLottie source, one of the `items` of its
   * {@link RuntimeAsset.report}, keeping its clips. Throws `EditorError` `unsupported_media` for
   * another kind of source or an animation the package lacks.
   */
  selectAnimation(id: string, animation: string): void;
  /**
   * Reads an OpenEXR source's linear RGB in `primaries`, overriding what the file declares; `null`
   * goes back to the file's. Throws `EditorError` `unsupported_media` for a source whose primaries
   * cannot be chosen.
   */
  setLinearPrimaries(
    id: string,
    primaries: import("alpha2").LinearPrimaries | null,
  ): void;
  /**
   * Start an export snapshot of the current document (requires loaded asset decisions via
   * {@link BrowserBridge.conform} or `assetDecisions`); asynchronous failures arrive on `job.result`.
   * - Throws synchronously on: `disposed`, `export_busy`, `invalid_frame_rate`,
   *   `invalid_video_decode`, `invalid_video_conversion`, `invalid_undecodable_audio`,
   *   `conform_pending`, `ConformError`, `missing_asset` with the font's id for an imported font
   *   without its file that a shown text needs, compile errors, or `unsupported_media` (degraded HDR
   *   or undecodable audio with `DecodeUnavailableError` / `PlanarDecodeUnavailableError` `cause`).
   */
  startExport(options?: BrowserExportOptions): ExportJob;
  /**
   * Cancels exports and imports, stops playback, and releases the preview, audio, and every
   * runtime resource. Idempotent; later calls reject or throw `disposed`.
   */
  dispose(): Promise<void>;
}
/** Options of `createWorkerPreview`. */
export interface WorkerPreviewOptions {
  /** `seek` returns the rendered frame as an `ImageBitmap`, default `false`. */
  readonly bitmapOutput?: boolean;
  /** Initial size of the worker's own canvas when no `canvas` is given, default 16x16. */
  readonly width?: number;
  readonly height?: number;
  /** Tags every message; replies for another session are dropped. A random UUID by default. */
  readonly sessionId?: string;
  readonly runtimeAssets?: RuntimeAssets;
  /**
   * The engine's wasm compiled already (`runtimeAssets.wasmUrl`'s file), which the worker loads
   * instead of fetching and compiling the file again.
   */
  readonly wasmModule?: WebAssembly.Module;
  /** A canvas to render into, transferred to the worker. */
  readonly canvas?: OffscreenCanvas;
  /** `engine` (the default) or `browser`; see `BrowserBridgeOptions.videoConversion`. */
  readonly videoConversion?: "engine" | "browser";
  /**
   * `present-degraded` shows an HDR source without planes through the browser's own conversion
   * (`FrameSupply`'s `opaqueEngineFrames`); `refuse` (the default) fails its frames.
   */
  readonly opaqueEngineFrames?: "refuse" | "present-degraded";
  /** `"auto"` (the default: a hardware GPU, else the CPU renderer), `"gpu"` or `"cpu"`. */
  readonly renderer?: "auto" | "gpu" | "cpu";
  /**
   * Milliseconds of active time (a hidden or frozen page does not count) any request waits for
   * its reply, counted once the requests before it are answered. Default 60000 for `init` and `replaceProject`, 30000 for every other call. Past it
   * the call and every later one reject with a fatal `worker_timeout`.
   */
  readonly requestTimeoutMs?: number;
}
/** The main-thread side of a preview renderer running in a worker. */
export interface WorkerPreview {
  /** Settles when the worker's engine has started; rejects if it cannot start. */
  readonly ready: Promise<void>;
  /**
   * Loads `project`, sending the large deep-frozen parts of it the worker does not hold yet; the
   * whole text goes once if the worker lacks one. `assets` are the runtime assets it adds or
   * changes; `keep` names those the previous call sent that stay as they were, so their decoders
   * stay open. Any other asset is released. `fonts: null` keeps the registered fonts. While it
   * loads, and after it was refused, a `seek` renders nothing. A `revision` below the last one
   * loaded is refused and changes nothing.
   */
  replaceProject(
    project: Project,
    revision: number,
    assets?: readonly RuntimeAsset[],
    fonts?: readonly RuntimeFont[] | null,
    keep?: readonly string[],
  ): Promise<{
    /** `[width, height]` frames render at, which the worker's canvas now is; `null` when empty. */
    renderSize: readonly [number, number] | null;
  }>;
  /**
   * Renders the frame at `tick`. `rendered` is `false` for an empty project or a render cancelled
   * meanwhile. `unchanged` means the frame equals the one already shown, so nothing was drawn and
   * no `bitmap` comes. `bitmap` is present only with `bitmapOutput`, and the caller owns it.
   * `diagnostics` are the source decoders'; `engineDiagnostics` is the renderer's sample, present
   * when newer than the one the last reply carried.
   *
   * With `onProvisional`, a frame a decoder needs a while for is drawn first as the keyframe before
   * it. `onProvisional` is then called once before the reply, unless a later seek was asked for;
   * its `bitmap` is as the reply's. A `cancel` from then on stops the decode at once.
   *
   * With `redraw`, the frame is drawn, and its `bitmap` comes, even when it equals the one shown.
   */
  seek(
    tick: number,
    options?: {
      readonly onProvisional?: (bitmap?: ImageBitmap) => void;
      readonly redraw?: boolean;
    },
  ): Promise<{
    rendered: boolean;
    unchanged: boolean;
    /** Sources the frame showed through the browser's own conversion. */
    degradedSources: readonly string[];
    bitmap?: ImageBitmap;
    diagnostics: Readonly<Record<string, number>>;
    engineDiagnostics?: Readonly<Record<string, unknown>>;
  }>;
  /**
   * Sets the preview resolution scale (see `BrowserBridgeOptions.previewScale`) and sizes the
   * worker's canvas to it.
   */
  setPreviewScale(scale: number): Promise<{
    renderSize: readonly [number, number] | null;
  }>;
  /** Caps the worker's preview shutter samples (see `BrowserBridgeOptions.previewShutterSamples`). */
  setPreviewShutterSamples(samples: number | null): Promise<void>;
  /**
   * Opens a video the worker will soon show, so its first frame does not wait for the container.
   * Only a file read by HTTP ranges, as an imported media reference is, gains from it.
   */
  warmFile(
    file: File | RangeFile,
    options?: {
      /** Parts of the file this page already read, which the worker then does not fetch again. */
      readonly blocks?: readonly RangeBlock[];
    },
  ): Promise<void>;
  /** Gives up the bytes and container the worker keeps of a file that was removed. */
  dropFile(file: RangeFile): Promise<void>;
  /** States whether nothing plays; the worker then compiles the effects of its project early. */
  setIdle(idle: boolean): Promise<void>;
  /** Turns per-pass timing and upload logging of the worker's renderer on or off. */
  setTracing(options: {
    passTiming?: boolean;
    traceUploads?: boolean;
  }): Promise<void>;
  /**
   * Compiles and registers runtime effects on the worker's renderer, all or none (see
   * {@link BrowserBridge.registerEffects}); an `id@version` it holds already is skipped. Rejects
   * with `invalid_effect` naming the first one the engine refuses.
   */
  registerEffects(effects: readonly EffectDefinition[]): Promise<void>;
  /** Mixes `frames` project-rate samples from `startSample`, one array per channel. */
  mix(startSample: number, frames: number): Promise<Float32Array[]>;
  /** Drops the render in flight; its `seek` resolves with `rendered: false`. */
  cancel(): Promise<void>;
  /**
   * Asks the worker to release its engine, waits at most one second for its reply, then terminates
   * it and rejects every pending call. Idempotent.
   */
  dispose(): Promise<void>;
}
