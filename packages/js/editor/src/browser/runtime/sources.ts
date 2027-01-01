// Answers per-frame source requests with decoded VideoFrames; Canvas2D premultiplied RGBA remains
// for text rasters and for engines that cannot take a VideoFrame.
//
// Still and text rasters share one byte-bounded LRU cache, but rasters the current frame reads are
// never evicted, even past the budget. Decoder cursors are scoped per clip consumer so overlapping
// uses of one source cannot seek each other. An `HTMLVideoElement` seek is the fallback for codecs
// WebCodecs cannot open or frames that keep failing.

import { ActiveStopwatch, type ActiveClock } from "alpha2/active-clock";
import { decoderCursorKey } from "alpha2/frame-supply";
import type {
  FrameSupplyRasterFrame,
  OpaquePicture,
} from "alpha2/frame-supply";
import type { ChromaSiting } from "alpha2/hdr-frames";
import type {
  Extensions,
  ExtensionSource,
  ExtensionWasmUrls,
  ResourceReader,
} from "alpha2/extensions";
import {
  MediabunnyVideoDecoder,
  MediabunnyVideoInput,
} from "alpha2/mediabunny";
import type { MediabunnyVideoDecoderOptions } from "alpha2/mediabunny";
import type { BrowserDecodedFrame } from "alpha2/media";
import type { ProviderSource } from "alpha2/project";
import type { BrowserTextTexture } from "alpha2/text";
import * as engineBinding from "alpha2/wasm";
import { EditorError } from "../../core/document.js";
import {
  containRect,
  elementFrameError,
  ElementStalledError,
  loadedOrFailed,
  seekVideoFrame,
  unloadVideo,
} from "./preview-utils.js";
import {
  awaitsRange,
  isRangeFile,
  localReadFailure,
  type PlaybackReader,
  type RangeFile,
  rangeKeyOf,
  readingFile,
  readUntil,
} from "./range-file.js";
import { decodeStill, stillRaster } from "./still.js";
import { engineLoader } from "./media-end.js";
import type { MediaFile } from "./assets.js";

const TICKS_PER_SECOND = 120_000;
/** Failed frames in a row, each retried with a reopened decoder, before element seeks take over. */
const MAX_DECODE_FAILURES = 3;
const DECODER_REFUSALS: ReadonlySet<unknown> = new Set([
  "DECODE_UNAVAILABLE",
  "software_decode_unavailable",
]);
const DEFAULT_MAX_IDLE_CURSORS = 4;
const MAX_IDLE_CURSORS_PER_SOURCE = 2;
const PREPARED_CURSORS = 4;
const PREPARED_FRAMES = 240;
const WARM_FILES = 4;
const IDLE_FLUSH_MS = 2_000;
const IDLE_CLOSE_MS = 10_000;
/** Default byte budget of still and text rasters, matching the frame supply's image cache. */
const DEFAULT_RASTER_BUDGET_BYTES = 256 * 1024 * 1024;
/**
 * Default byte budget for open extension sources (decoded frames in the provider module plus the
 * last shown frame), matching the native host's `providerSourceBytes`.
 */
const DEFAULT_PROVIDER_SOURCE_BYTES = 512 * 1024 * 1024;

export type VideoDecodeMode = "auto" | "software";

export type RotationDegrees = 0 | 90 | 180 | 270;

export interface SourceFont {
  readonly bytes: Uint8Array;
}

export interface SourceAssetLike {
  readonly id: string;
  readonly kind?: string;
  readonly file?: MediaFile;
  readonly video?: HTMLVideoElement | null;
  readonly duration?: number;
  readonly raster?: BrowserTextTexture | null;
  readonly provider?: ProviderSource;
  readonly frameFiles?: ReadonlyMap<string, MediaFile>;
  readonly resourceFiles?: ReadonlyMap<string, MediaFile>;
}

export type SourceLayerInput =
  SourceAssetLike | { readonly id: string; readonly asset: SourceAssetLike };

export interface SourcePixelsOptions {
  readonly decoderLimit?: number;
  readonly rasterBudgetBytes?: number;
  readonly providerSourceBytes?: number;
  readonly extensionWasmUrls?: string | URL | ExtensionWasmUrls;
  readonly videoDecode?: VideoDecodeMode;
  /**
   * Decoders kept open after the clip reading them left the frame, for the next clip of the same
   * source; 4 by default.
   */
  readonly maxIdleCursors?: number;
  /** Whether files read by HTTP ranges are read ahead of the frames asked for; true by default. */
  readonly readAhead?: boolean;
  /** Times how long decoders stay unread; the page's active time by default. */
  readonly clock?: ActiveClock;
}

export interface PixelsForOptions {
  readonly preferVideoFrame?: boolean;
  readonly consumerId?: string;
  readonly sourceId?: string;
  readonly decode?: "software";
  readonly following?: boolean;
  readonly reduction?: number;
  readonly signal?: AbortSignal;
  readonly onNearest?: (
    nearest: SourceVideoFrameResult | SourceRgbaFrameResult,
  ) => void;
}

type NearestOptions = Pick<PixelsForOptions, "signal" | "onNearest">;

export interface SourceVideoFrameResult {
  readonly kind: "video-frame";
  readonly frame: VideoFrame;
  readonly rotation: RotationDegrees;
  readonly mirror: boolean;
  readonly chromaSiting?: ChromaSiting;
  readonly streamColor?: VideoColorSpaceInit;
  readonly physicalTimeMicroseconds: number;
  readonly following?: SourceVideoFrameResult | null;
}

export interface SourceRgbaFrameResult {
  readonly kind: "rgba-frame";
  readonly pixels: Uint8ClampedArray;
  readonly physicalTimeMicroseconds: number;
  readonly durationMicroseconds?: number;
  readonly sourceWidth: number;
  readonly sourceHeight: number;
  readonly rotation: RotationDegrees;
  readonly following?: SourceRgbaFrameResult | null;
}

export interface StillRasterFrame {
  readonly kind: "raster-frame";
  readonly width: number;
  readonly height: number;
  readonly pixels: Uint8Array;
  readonly alpha: "straight";
  readonly physicalTimeMicroseconds: number;
}

export interface PlacedRasterFrame {
  readonly kind: "raster-frame";
  readonly width: number;
  readonly height: number;
  readonly pixels: Uint8Array;
  readonly placement: "native";
  readonly physicalTimeMicroseconds: number;
}

export type SourcePixelsResult =
  | PlacedRasterFrame
  | StillRasterFrame
  | FrameSupplyRasterFrame
  | SourceVideoFrameResult
  | SourceRgbaFrameResult;

export interface DecodeFallbackEntry {
  kind: "element-seek" | "software-unavailable";
  sourceId: string;
  reason: string;
  frames: number;
  permanent: boolean;
}

export interface SourcePixelsDiagnostics {
  liveDecoders: number;
  retainedFrameBytes: number;
  windowedFrames: number;
  reverseWindows: number;
  cachedRasters: number;
  cachedRasterBytes: number;
  fallbackVideos: number;
  decodeFallbackFrames: number;
  openProviderSources: number;
  providerSourceBytes: number;
  providerReopens: number;
  /** Decoders open for no clip of the frame, beside `liveDecoders`. */
  idleDecoders: number;
  /** Decoders open for clips about to be shown, beside `liveDecoders`. */
  preparedDecoders: number;
  /** Files opened ahead of the source that reads them. */
  warmedFiles: number;
}

class SharedVideoInput {
  readonly input: MediabunnyVideoInput;
  readonly #reader: PlaybackReader | undefined;
  readonly #disposed = new AbortController();
  #cursors = 0;

  constructor(
    public file: MediaFile,
    readAhead: boolean,
  ) {
    const readable = readUntil(file, this.#disposed.signal);
    if (readAhead && isRangeFile(readable))
      this.#reader = (readable as RangeFile).playbackReader();
    this.input = new MediabunnyVideoInput(this.#reader ?? readable);
  }

  get used(): boolean {
    return this.#cursors > 0;
  }

  join(): void {
    this.#cursors += 1;
    this.#reader?.setActiveStreams(this.#cursors);
  }

  play(): void {
    this.#reader?.play();
  }

  leave(): void {
    this.#cursors -= 1;
    if (this.used) this.#reader?.setActiveStreams(this.#cursors);
    else this.#reader?.stop();
  }

  dispose(): void {
    if (!this.used) this.#reader?.stop();
    this.input.dispose();
    this.#disposed.abort();
  }
}

interface DecoderCursor {
  readonly sourceId: string;
  readonly asset: SourceAssetLike;
  consumerId: string;
  readonly software?: boolean;
  opening: Promise<void> | null;
  video: MediabunnyVideoDecoder | null;
  shared?: SharedVideoInput;
  seconds?: number;
  preparing?: Promise<void>;
  preparedFrame?: number;
  reads?: number;
  readAt?: number;
  flushed?: boolean;
  flushing?: Promise<void>;
  closed?: boolean;
  failed?: boolean;
  failures?: number;
  reportedSoftware?: boolean;
  softwareUnavailable?: boolean;
}

interface SeekFallbackEntry {
  readonly sourceId: string;
  readonly asset: SourceAssetLike;
  readonly consumerId: string;
  readonly video: HTMLVideoElement;
}

type RasterValue = PlacedRasterFrame | StillRasterFrame;

interface RasterCacheEntry {
  readonly key: Record<string, unknown>;
  readonly raster: Promise<RasterValue>;
  bytes: number;
  frame: number;
}

interface OpenedProviderHandle {
  readonly source: ExtensionSource;
  readonly extensions: Extensions;
  readonly read: ResourceReader;
}

interface OpenedProviderEntry {
  readonly asset: SourceAssetLike;
  readonly assetId: string;
  readonly provider: ProviderSource;
  readonly fonts: readonly SourceFont[] | null;
  readonly source: Promise<OpenedProviderHandle>;
  frame: number;
  open?: ExtensionSource;
  shown?: {
    readonly width: number;
    readonly height: number;
    readonly start: bigint;
    readonly end: bigint | undefined;
    readonly result: FrameSupplyRasterFrame;
  };
}

interface ReaderMakerEntry {
  readonly asset: SourceAssetLike;
  readonly provider: ProviderSource;
  readonly opened: Promise<{
    readonly maker: ExtensionSource | null;
    readonly extensions: Extensions;
    readonly read: ResourceReader;
  }>;
}

interface DecodedVideoFrame {
  readonly frame: VideoFrame;
  readonly rotation: RotationDegrees;
  readonly mirror?: boolean;
  readonly chromaSiting?: ChromaSiting;
  readonly streamColor?: VideoColorSpaceInit;
  readonly following?: { readonly frame: VideoFrame } | null;
  readonly shownSeconds?: number;
}

type VideoFrameDimensions = VideoFrame & {
  readonly videoWidth?: number;
  readonly videoHeight?: number;
  readonly width?: number;
  readonly height?: number;
};

/** The host side of the engine's per-frame source requests for one renderer (preview or export). */
export class SourcePixels {
  readonly #disposed = new AbortController();
  #width = 1920;
  #height = 1080;
  #decoders = new Map<string, DecoderCursor>();
  #idle = new Set<DecoderCursor>();
  #prepared = new Map<string, DecoderCursor>();
  #prepareTurn: Promise<void> = Promise.resolve();
  readonly #clock: ActiveClock | undefined;
  #idleWatch: ActiveStopwatch | undefined;
  #inputs = new Map<string, SharedVideoInput>();
  #refusedElements = new WeakMap<
    SourceAssetLike,
    { readonly error: unknown }
  >();
  #warmed = new Map<string, SharedVideoInput>();
  #seekVideos = new Map<string, SeekFallbackEntry>();
  /**
   * Rasters by asset ID in LRU order: `{ key, raster, bytes, frame }`, where `key` is what the
   * raster was made from and `frame` the last frame that read it.
   */
  #rasters = new Map<string, RasterCacheEntry>();
  #rasterBytes = 0;
  /** Frame counter; the engine releases once before each frame reads its sources. */
  #frame = 0;
  #staging: OffscreenCanvas | null = null;

  #fallbacks = new Map<string, DecodeFallbackEntry>();

  /** Open extension sources by `providerKey`, least recently shown first. */
  #providers = new Map<string, OpenedProviderEntry>();
  #providerReopens = 0;
  /** Asset IDs by `providerKey` of sources the budget closed, until they reopen. */
  #providersClosed = new Map<string, string>();
  /**
   * Per animated-image asset, `{ asset, provider, opened }`: one opened reader whose file and kept
   * frames all its readers share (see `#openReader`).
   */
  #readerMakers = new Map<string, ReaderMakerEntry>();
  /** The engine's caption fonts, which SVG text draws with (see `setFonts`). */
  #fonts: SourceFont[] = [];
  /** Each SVG's content identity with the fonts it was drawn with, for `contentOf`. */
  #fontContents = new WeakMap<
    SourceAssetLike,
    { readonly asset: SourceAssetLike; readonly fonts: readonly SourceFont[] }
  >();

  readonly #opaque = new WeakMap<SourceAssetLike, OpaquePicture | null>();

  readonly decoderLimit: number;
  readonly rasterBudgetBytes: number;
  readonly providerSourceBytes: number;
  readonly library: unknown;
  readonly extensionWasmUrls: string | URL | ExtensionWasmUrls | undefined;
  /**
   * `"auto"` lets the browser pick, hardware where available; `"software"` decodes on the CPU so
   * no frame needs a GPU readback. Sources without a software decoder decode as `"auto"` and are
   * reported in `decodeFallbacks`.
   */
  readonly videoDecode: VideoDecodeMode;
  readonly maxIdleCursors: number;
  readonly readAhead: boolean;

  constructor(
    library?: unknown,
    {
      decoderLimit = 32,
      rasterBudgetBytes = DEFAULT_RASTER_BUDGET_BYTES,
      providerSourceBytes = DEFAULT_PROVIDER_SOURCE_BYTES,
      extensionWasmUrls,
      videoDecode = "auto",
      maxIdleCursors = DEFAULT_MAX_IDLE_CURSORS,
      readAhead = true,
      clock,
    }: SourcePixelsOptions = {},
  ) {
    if (videoDecode !== "auto" && videoDecode !== "software")
      throw new RangeError('videoDecode must be "auto" or "software"');
    if (!Number.isSafeInteger(rasterBudgetBytes) || rasterBudgetBytes <= 0)
      throw new RangeError("rasterBudgetBytes must be a positive integer");
    if (!Number.isSafeInteger(providerSourceBytes) || providerSourceBytes <= 0)
      throw new RangeError("providerSourceBytes must be a positive integer");
    if (!Number.isSafeInteger(maxIdleCursors) || maxIdleCursors < 0)
      throw new RangeError("maxIdleCursors must be a non-negative integer");
    this.decoderLimit = decoderLimit;
    this.rasterBudgetBytes = rasterBudgetBytes;
    this.providerSourceBytes = providerSourceBytes;
    this.library = library;
    this.extensionWasmUrls = extensionWasmUrls;
    this.videoDecode = videoDecode;
    this.maxIdleCursors = maxIdleCursors;
    this.readAhead = readAhead;
    this.#clock = clock;
  }

  get diagnostics(): SourcePixelsDiagnostics {
    const decoders = [
      ...this.#decoders.values(),
      ...this.#idle,
      ...this.#prepared.values(),
    ]
      .map((decoder) => decoder.video)
      .filter((video): video is MediabunnyVideoDecoder => video !== null);
    return {
      liveDecoders: this.#decoders.size,
      retainedFrameBytes: decoders.reduce(
        (bytes, video) => bytes + video.cachedFrameBytes,
        0,
      ),
      windowedFrames: decoders.reduce(
        (hits, video) => hits + video.reverseCacheHits,
        0,
      ),
      reverseWindows: decoders.reduce(
        (windows, video) => windows + video.reverseWindowsBuilt,
        0,
      ),
      cachedRasters: this.#rasters.size,
      cachedRasterBytes: this.#rasterBytes,
      fallbackVideos: this.#seekVideos.size,
      decodeFallbackFrames: [...this.#fallbacks.values()].reduce(
        (frames, entry) => frames + entry.frames,
        0,
      ),
      openProviderSources: this.#providers.size,
      providerSourceBytes: this.#providerBytes(),
      providerReopens: this.#providerReopens,
      idleDecoders: this.#idle.size,
      preparedDecoders: this.#prepared.size,
      warmedFiles: this.#warmed.size,
    };
  }

  setOutputSize(width: number, height: number): void {
    if (width === this.#width && height === this.#height) return;
    this.#width = width;
    this.#height = height;
    this.#staging = null;
  }

  /**
   * Sets the fonts SVG text draws with, in fallback order (the engine's caption stack, `{ bytes }`
   * each), as the native host does. An SVG opened with other fonts reopens on its next frame.
   */
  setFonts(fonts: readonly SourceFont[]): void {
    if (sameFonts(this.#fonts, fonts)) return;
    this.#fonts = [...fonts];
  }

  /**
   * A source's content identity for `FrameSupply`'s `contentOf`: its runtime asset, plus the fonts
   * for an SVG so a font change redraws it. Stable while neither changes.
   */
  contentOf(asset: SourceAssetLike | null | undefined): unknown {
    if (!asset || !drawsText(asset.provider)) return asset;
    const known = this.#fontContents.get(asset);
    if (known?.fonts === this.#fonts) return known;
    const content = { asset, fonts: this.#fonts };
    this.#fontContents.set(asset, content);
    return content;
  }

  opaqueOf(asset: SourceAssetLike): OpaquePicture | null {
    return this.#opaque.get(asset) ?? null;
  }

  invalidate(assetId: string): void {
    const entry = this.#rasters.get(assetId);
    if (entry) this.#dropRaster(assetId, entry);
  }

  /**
   * `FrameSupply`'s `pixelsFor` callback. `sourceId` is the source the engine asked for, which the
   * layer may stand in for (a proxy has its own ID); decoders are kept per source, as `release`
   * names them. `decode: "software"` asks for a CPU-decoded frame (see `#softwareFrame`).
   * `following` asks for the frame after the answered one too, for a clip that mixes frames; a
   * source read by element seeks or through a provider answers that none follows, so its clip
   * holds each frame. `reduction` draws a Lottie frame that many times smaller than the output.
   */
  pixelsFor = async (
    layer: SourceLayerInput,
    seconds: number,
    {
      preferVideoFrame = false,
      consumerId = layer.id,
      sourceId,
      decode,
      following = false,
      reduction = 1,
      signal,
      onNearest,
    }: PixelsForOptions = {},
  ): Promise<SourcePixelsResult> => {
    const asset: SourceAssetLike = "asset" in layer ? layer.asset : layer;
    if (decode === "software")
      return this.#softwareFrame(
        asset,
        seconds,
        consumerId,
        sourceId ?? asset.id,
        following,
        { signal, onNearest },
      );
    if (asset.provider) {
      const pixels = await this.#providerPixels(
        asset,
        asset.provider,
        providerKey(asset.id, asset.provider, consumerId),
        seconds,
        asset.provider.format === "lottie" ? reduction : 1,
      );
      return following && pixels.kind === "raster-frame"
        ? { ...pixels, following: null }
        : pixels;
    }
    if (asset.kind === "text")
      return this.#cachedRaster(asset.id, { raster: asset.raster }, () =>
        this.#textPixels(asset),
      );
    if (asset.kind === "image")
      return this.#cachedRaster(asset.id, { file: asset.file }, () =>
        this.#imagePixels(asset),
      );
    return this.#videoPixels(
      asset,
      seconds,
      preferVideoFrame,
      consumerId,
      sourceId ?? asset.id,
      following,
      { signal, onNearest },
    );
  };

  /** A frame an extension provider draws at its own size; `key` is its open source. */
  async #providerPixels(
    asset: SourceAssetLike,
    provider: ProviderSource,
    key: string,
    seconds: number,
    reduction: number,
    reopened = false,
  ): Promise<FrameSupplyRasterFrame> {
    let opened = this.#providers.get(key);
    // Reopen when the asset, its provider settings or an SVG's fonts change. Providers compare by
    // identity first so a shown frame does not serialize them.
    const fonts = drawsText(provider) ? this.#fonts : null;
    if (
      opened?.asset !== asset ||
      !sameProviderSettings(opened.provider, provider) ||
      opened.fonts !== fonts
    ) {
      opened?.source.then(({ source }) => source.release()).catch(() => {});
      const opening: OpenedProviderEntry = {
        asset,
        assetId: asset.id,
        provider,
        fonts,
        frame: this.#frame,
        source:
          provider.format === "animated_image"
            ? this.#openReader(asset, provider)
            : this.#openProvider(asset, provider, fonts),
      };
      // Keep provider reports, but retry load or read failures next frame.
      opening.source.catch((error: unknown) => {
        if (
          typeof error === "object" &&
          error !== null &&
          retryableOpen.has(error) &&
          this.#providers.get(key) === opening
        )
          this.#providers.delete(key);
      });
      opened = opening;
      this.#providers.set(key, opened);
      if (this.#providersClosed.delete(key)) this.#providerReopens += 1;
    }
    // The budget keeps it for this frame and the next.
    opened.frame = this.#frame;
    this.#providers.delete(key);
    this.#providers.set(key, opened);
    const { source, extensions, read } = await opened.source;
    opened.open = source;
    const ticks = ticksOf(seconds);
    const fit = {
      width: Math.ceil(this.#width / reduction),
      height: Math.ceil(this.#height / reduction),
    };
    // The last frame answers every time it covers as the same object, so a still is not uploaded
    // again each frame.
    const shown = opened.shown;
    if (
      shown &&
      shown.width === fit.width &&
      shown.height === fit.height &&
      ticks >= shown.start &&
      (shown.end === undefined || ticks < shown.end)
    )
      return shown.result;
    let frame;
    try {
      // Image sequence frames enter the provider module for this render only.
      frame = await extensions.withResources(
        read,
        () => source.needs(ticks),
        () => {
          if (keepsFrames(provider)) source.setFrameShare(this.#frameShare());
          return source.render(ticks, fit);
        },
      );
    } catch (error) {
      // The provider module restarted, or is restarting, after another source stopped it, so
      // reopen this one once it is ready.
      const name = errorNameOf(error);
      if (
        (name !== "ExtensionModuleRestartingError" &&
          name !== "StaleExtensionSourceError") ||
        reopened
      )
        throw error;
      await extensions.ready();
      if (this.#providers.get(key) === opened) this.#providers.delete(key);
      return this.#providerPixels(
        asset,
        provider,
        key,
        seconds,
        reduction,
        true,
      );
    }
    // Microseconds identify the physical frame.
    const micros = (value: number): number =>
      Math.round((value * 1_000_000) / TICKS_PER_SECOND);
    const timing = {
      width: frame.width,
      height: frame.height,
      physicalTimeMicroseconds: micros(frame.startTicks),
      ...(frame.endTicks === undefined
        ? {}
        : { durationMicroseconds: micros(frame.endTicks - frame.startTicks) }),
    };
    const result: FrameSupplyRasterFrame =
      frame.precision === "linear_f16"
        ? {
            kind: "raster-frame",
            precision: "linear_f16",
            pixels: frame.pixels,
            ...timing,
          }
        : {
            kind: "raster-frame",
            precision: "rgba8",
            pixels: frame.pixels,
            ...timing,
          };
    // The first frame also answers every earlier time.
    opened.shown = {
      ...fit,
      start: frame.index === 0 ? -(2n ** 63n) : BigInt(frame.startTicks),
      end: frame.endTicks === undefined ? undefined : BigInt(frame.endTicks),
      result,
    };
    this.#boundProviders();
    return result;
  }

  #openProvider(
    asset: SourceAssetLike,
    provider: ProviderSource,
    fonts: readonly SourceFont[] | null,
  ): Promise<OpenedProviderHandle> {
    return openProvider(
      asset,
      provider,
      this.extensionWasmUrls,
      fonts,
      () => this.#frameShare(),
      this.#disposed.signal,
    );
  }

  #frameShare(): number {
    const shown = new Set<string>();
    for (const opened of this.#providers.values())
      if (opened.frame >= this.#frame - 1 && keepsFrames(opened.provider))
        shown.add(opened.assetId);
    return this.providerSourceBytes / Math.max(shown.size, 1);
  }

  /**
   * An animated-image reader of its own (see `providerKey`), made from what the asset's readers
   * share so the file is decoded once, as on the native host.
   */
  async #openReader(
    asset: SourceAssetLike,
    provider: ProviderSource,
  ): Promise<OpenedProviderHandle> {
    const made = this.#readerMakers.get(asset.id);
    if (
      made?.asset === asset &&
      sameProviderSettings(made.provider, provider)
    ) {
      try {
        const { maker, extensions, read } = await made.opened;
        const source = maker?.reader();
        if (source) return { source, extensions, read };
      } catch {
        // The maker failed to open or a module restart left it stale, so open again.
      }
      if (this.#readerMakers.get(asset.id) === made)
        this.#dropReaderMaker(asset.id);
    } else if (made) this.#dropReaderMaker(asset.id);
    const opening = this.#openProvider(asset, provider, null);
    const entry: ReaderMakerEntry = {
      asset,
      provider,
      opened: opening.then(({ source, extensions, read }) => ({
        maker: source.reader(),
        extensions,
        read,
      })),
    };
    entry.opened.catch(() => {
      if (this.#readerMakers.get(asset.id) === entry)
        this.#readerMakers.delete(asset.id);
    });
    this.#readerMakers.set(asset.id, entry);
    return opening;
  }

  /** Drops what makes an animated image's readers; readers already made stay open. */
  #dropReaderMaker(assetId: string): void {
    const made = this.#readerMakers.get(assetId);
    if (!made) return;
    this.#readerMakers.delete(assetId);
    made.opened.then(({ maker }) => maker?.release()).catch(() => {});
  }

  /** Drops reader makers no open source reads. */
  #dropUnreadMakers(): void {
    if (this.#readerMakers.size === 0) return;
    const read = new Set<string>();
    for (const opened of this.#providers.values()) read.add(opened.assetId);
    for (const assetId of [...this.#readerMakers.keys()])
      if (!read.has(assetId)) this.#dropReaderMaker(assetId);
  }

  /** Bytes open extension sources hold; an animated image's shared file counts once per asset. */
  #providerBytes(): number {
    let bytes = 0;
    const shared = new Map<string, number>();
    for (const opened of this.#providers.values()) {
      const resident = opened.open?.residentBytes ?? 0;
      const common = Math.min(opened.open?.sharedBytes ?? 0, resident);
      if (common > 0)
        shared.set(
          opened.assetId,
          Math.max(shared.get(opened.assetId) ?? 0, common),
        );
      bytes +=
        resident - common + (opened.shown?.result.pixels.byteLength ?? 0);
    }
    for (const common of shared.values()) bytes += common;
    return bytes;
  }

  /**
   * Closes least recently shown extension sources until within `providerSourceBytes`. Sources shown
   * by this frame or the previous one stay open even past the budget.
   */
  #boundProviders(): void {
    let bytes = this.#providerBytes();
    let closed = false;
    for (const [key, opened] of this.#providers) {
      if (bytes <= this.providerSourceBytes) break;
      if (opened.frame >= this.#frame - 1) continue;
      this.#providers.delete(key);
      this.#providersClosed.set(key, opened.assetId);
      opened.source.then(({ source }) => source.release()).catch(() => {});
      closed = true;
      bytes = this.#providerBytes();
    }
    if (closed) this.#dropUnreadMakers();
  }

  #context(): OffscreenCanvasRenderingContext2D {
    if (!this.#staging)
      this.#staging = new OffscreenCanvas(this.#width, this.#height);
    if (
      this.#staging.width !== this.#width ||
      this.#staging.height !== this.#height
    ) {
      this.#staging = new OffscreenCanvas(this.#width, this.#height);
    }
    const context = this.#staging.getContext("2d", {
      willReadFrequently: true,
    });
    if (!context) throw new Error("2D offscreen canvas context unavailable");
    return context;
  }

  /**
   * The raster `make` makes for `id` from `key`, cached while `key` is unchanged. Rasters the
   * current frame read are not evicted until a later frame; failures are not cached.
   */
  #cachedRaster(
    id: string,
    key: Record<string, unknown>,
    make: () => RasterValue | Promise<RasterValue>,
  ): Promise<RasterValue> {
    let entry = this.#rasters.get(id);
    if (entry && !sameKey(entry.key, key)) {
      this.#dropRaster(id, entry);
      entry = undefined;
    }
    if (entry) {
      this.#rasters.delete(id);
      this.#rasters.set(id, entry);
      entry.frame = this.#frame;
      return entry.raster;
    }
    const raster = new Promise<RasterValue>((resolve) => resolve(make())).then(
      (raster) => {
        if (this.#rasters.get(id) === created) {
          created.bytes = rasterBytes(raster);
          this.#rasterBytes += created.bytes;
          this.#evictRasters();
        }
        return raster;
      },
      (error: unknown) => {
        if (this.#rasters.get(id) === created) this.#rasters.delete(id);
        throw error;
      },
    );
    const created: RasterCacheEntry = {
      key,
      raster,
      bytes: 0,
      frame: this.#frame,
    };
    this.#rasters.set(id, created);
    return raster;
  }

  #dropRaster(id: string, entry: RasterCacheEntry): void {
    this.#rasterBytes -= entry.bytes;
    this.#rasters.delete(id);
  }

  /**
   * Evicts least recently used rasters the current frame has not read, until within budget or only
   * this frame's remain.
   */
  #evictRasters(): void {
    for (const [id, entry] of this.#rasters) {
      if (this.#rasterBytes <= this.rasterBudgetBytes) return;
      if (entry.frame === this.#frame || entry.bytes === 0) continue;
      this.#dropRaster(id, entry);
    }
  }

  /** A still at its own size in stored code values (see `still.js`), decoded from its file. */
  async #imagePixels(asset: SourceAssetLike): Promise<StillRasterFrame> {
    if (!asset.file) throw new Error(`${asset.id} has no file to decode`);
    const bitmap = await decodeStill(
      readUntil(asset.file, this.#disposed.signal),
      engineLoader(),
    );
    try {
      return stillRaster(bitmap) as StillRasterFrame;
    } finally {
      bitmap.close();
    }
  }

  #textPixels({ raster }: SourceAssetLike): PlacedRasterFrame {
    return {
      kind: "raster-frame",
      width: raster?.texture.width ?? 1,
      height: raster?.texture.height ?? 1,
      pixels: raster
        ? new Uint8Array(
            raster.rgba8.buffer,
            raster.rgba8.byteOffset,
            raster.rgba8.byteLength,
          )
        : new Uint8Array(4),
      placement: "native",
      physicalTimeMicroseconds: 0,
    };
  }

  async #videoPixels(
    asset: SourceAssetLike,
    seconds: number,
    preferVideoFrame: boolean,
    consumerId: string,
    sourceId: string,
    following: boolean,
    { signal, onNearest }: NearestOptions,
  ): Promise<SourceVideoFrameResult | SourceRgbaFrameResult> {
    const decoded = await this.#decodeFrame(
      asset,
      seconds,
      consumerId,
      sourceId,
      following,
      signal,
      onNearest &&
        ((nearest) => {
          const { frame, rotationDegrees, mirror } = nearest;
          const imported = {
            frame,
            rotation: rotationDegrees ?? 0,
            mirror: mirror ?? false,
            chromaSiting: nearest.chromaSiting,
            streamColor: nearest.streamColor,
          };
          onNearest(
            preferVideoFrame
              ? this.#videoFrameSource(imported, frame, frame.timestamp)
              : this.#rgbaFrameSource(imported, frame, frame.timestamp),
          );
        }),
    );
    const imported: DecodedVideoFrame =
      decoded ??
      (await this.#seekFallback(asset, seconds, consumerId, sourceId, signal));
    const after = decoded?.following ?? null;
    const timestamp =
      imported.shownSeconds === undefined
        ? imported.frame.timestamp
        : Math.round(imported.shownSeconds * 1_000_000);
    if (preferVideoFrame) {
      let shown: SourceVideoFrameResult;
      try {
        shown = this.#videoFrameSource(imported, imported.frame, timestamp);
      } catch (error) {
        after?.frame.close();
        throw error;
      }
      if (!following) return shown;
      if (after === null) return { ...shown, following: null };
      try {
        return {
          ...shown,
          following: this.#videoFrameSource(
            imported,
            after.frame,
            after.frame.timestamp,
          ),
        };
      } catch (error) {
        imported.frame.close();
        throw error;
      }
    }
    let shown: SourceRgbaFrameResult;
    try {
      shown = this.#rgbaFrameSource(imported, imported.frame, timestamp);
    } catch (error) {
      after?.frame.close();
      throw error;
    }
    if (!following) return shown;
    if (after === null) return { ...shown, following: null };
    return {
      ...shown,
      following: this.#rgbaFrameSource(
        imported,
        after.frame,
        after.frame.timestamp,
      ),
    };
  }

  #videoFrameSource(
    imported: DecodedVideoFrame,
    frame: VideoFrame,
    physicalTimeMicroseconds: number,
  ): SourceVideoFrameResult {
    return {
      kind: "video-frame",
      frame,
      rotation: imported.rotation,
      mirror: imported.mirror ?? false,
      chromaSiting: imported.chromaSiting,
      streamColor: imported.streamColor,
      physicalTimeMicroseconds,
    };
  }

  #rgbaFrameSource(
    imported: DecodedVideoFrame,
    frame: VideoFrame,
    physicalTimeMicroseconds: number,
  ): SourceRgbaFrameResult {
    try {
      const sized = frame as VideoFrameDimensions;
      const width = sized.displayWidth ?? sized.videoWidth ?? sized.width ?? 0;
      const height =
        sized.displayHeight ?? sized.videoHeight ?? sized.height ?? 0;
      return {
        kind: "rgba-frame",
        pixels: this.#drawToBuffer(frame, width, height),
        physicalTimeMicroseconds,
        durationMicroseconds: frame.duration ?? undefined,
        sourceWidth: frame.displayWidth,
        sourceHeight: frame.displayHeight,
        rotation: imported.rotation,
      };
    } finally {
      frame.close();
    }
  }

  #drawToBuffer(
    image: CanvasImageSource,
    sourceWidth: number,
    sourceHeight: number,
  ): Uint8ClampedArray {
    const context = this.#context();
    context.clearRect(0, 0, this.#width, this.#height);
    context.imageSmoothingEnabled = true;
    context.imageSmoothingQuality = "high";
    context.drawImage(
      image,
      ...containRect(sourceWidth, sourceHeight, this.#width, this.#height),
    );
    const pixels = context.getImageData(0, 0, this.#width, this.#height).data;
    premultiplyInPlace(pixels);
    return pixels;
  }

  async #decodeFrame(
    asset: SourceAssetLike,
    seconds: number,
    consumerId: string,
    sourceId: string,
    following: boolean,
    signal?: AbortSignal,
    onNearest?: (nearest: BrowserDecodedFrame) => void,
  ): Promise<DecodedVideoFrame | null> {
    if (!asset.file) return null;
    this.#closeReplaced(sourceId, asset);
    const cursor = decoderCursorKey(sourceId, consumerId);
    let decoder = this.#decoders.get(cursor);
    // The source now reads other media (proxy or original), so the cursor starts over.
    if (decoder && decoder.asset !== asset) {
      this.#close(decoder);
      this.#decoders.delete(cursor);
      decoder = undefined;
    }
    if (!decoder) {
      if (this.#cursorCount() >= this.decoderLimit)
        throw Object.assign(new Error("Video decoder budget reached"), {
          code: "resource_budget",
        });
      decoder = this.#takeCursor(asset, seconds, consumerId, sourceId) ?? {
        sourceId,
        asset,
        consumerId,
        opening: null,
        video: null,
      };
      this.#decoders.set(cursor, decoder);
      this.#trimSpare();
    }
    const read = decoder;
    return this.#reading(read, () =>
      this.#readFrame(read, seconds, following, signal, onNearest),
    );
  }

  async #readFrame(
    decoder: DecoderCursor,
    seconds: number,
    following: boolean,
    signal?: AbortSignal,
    onNearest?: (nearest: BrowserDecodedFrame) => void,
  ): Promise<DecodedVideoFrame | null> {
    const { sourceId, asset } = decoder;
    await decoder.preparing;
    if (decoder.failed) {
      const known = this.#fallbacks.get(sourceId);
      if (known) known.frames += 1;
      return null;
    }
    const request = {
      sourceId: asset.id,
      mediaTimeTicks: ticksOf(seconds),
      reason: "prefetch" as const,
      generation: 0,
      ...(following ? { following: true as const } : {}),
    };
    const read = async (
      nearest?: (frame: BrowserDecodedFrame) => void,
    ): Promise<{
      readonly video: MediabunnyVideoDecoder;
      readonly decoded: BrowserDecodedFrame;
    }> => {
      const video = await this.#opened(decoder);
      decoder.seconds = seconds;
      return { video, decoded: await video.refill(request, signal, nearest) };
    };
    const throwIfNoDecoderHelps = (error: unknown): void => {
      if (
        decoder.closed ||
        signal?.aborted === true ||
        errorCodeOf(error) === "media_changed"
      )
        throw error;
      const unread = readFailureOf(asset.file as MediaFile, error);
      if (unread === undefined) return;
      this.#discardOpened(decoder);
      throw unread;
    };
    const cannotOpen = (error: unknown): boolean =>
      decoder.video === null && DECODER_REFUSALS.has(errorCodeOf(error));
    let answered;
    try {
      answered = await read(onNearest);
    } catch (failure) {
      throwIfNoDecoderHelps(failure);
      if (cannotOpen(failure)) return this.#fallBack(decoder, failure, true);
      // Retry a failed read (stall, decoder error) once with a new decoder, which a stalled
      // decoder's surfaces do not hold up.
      this.#discardOpened(decoder);
      try {
        answered = await read();
      } catch (error) {
        throwIfNoDecoderHelps(error);
        decoder.failures = (decoder.failures ?? 0) + 1;
        const permanent =
          cannotOpen(error) || decoder.failures >= MAX_DECODE_FAILURES;
        this.#discardOpened(decoder);
        return this.#fallBack(decoder, error, permanent);
      }
    }
    const { video, decoded } = answered;
    decoder.failures = 0;
    if (video.softwareFallback && !decoder.reportedSoftware) {
      decoder.reportedSoftware = true;
      console.info(
        `preview decodes ${asset.id} in software: ${video.softwareFallback}`,
      );
    }
    return {
      frame: decoded.frame,
      rotation: decoded.rotationDegrees ?? 0,
      mirror: decoded.mirror ?? false,
      chromaSiting: decoded.chromaSiting,
      streamColor: decoded.streamColor,
      following: decoded.following ?? null,
    };
  }

  /** Decoder cursors the budget counts; a software cursor beside its consumer's is not counted. */
  #cursorCount(): number {
    const consumers = new Set<string>();
    for (const decoder of this.#decoders.values())
      consumers.add(decoderCursorKey(decoder.sourceId, decoder.consumerId));
    return consumers.size;
  }

  #openCount(): number {
    return this.#cursorCount() + this.#idle.size + this.#prepared.size;
  }

  async #opened(
    decoder: DecoderCursor,
    open = (): Promise<void> => this.#openVideo(decoder),
  ): Promise<MediabunnyVideoDecoder> {
    if (!decoder.video) {
      const opening = (decoder.opening ??= open());
      try {
        await opening;
      } catch (error) {
        if (decoder.opening === opening) decoder.opening = null;
        throw error;
      }
    }
    await decoder.flushing;
    if (!decoder.video)
      throw new Error(`the decoder of ${decoder.sourceId} was closed`);
    return decoder.video;
  }

  async #reading<T>(
    decoder: DecoderCursor,
    read: () => Promise<T>,
  ): Promise<T> {
    decoder.reads = (decoder.reads ?? 0) + 1;
    decoder.flushed = false;
    try {
      return await read();
    } finally {
      decoder.reads -= 1;
      this.#markRead(decoder);
    }
  }

  #markRead(decoder: DecoderCursor): void {
    if (decoder.closed) return;
    if (!this.#idleWatch) {
      const watch = new ActiveStopwatch(this.#clock);
      watch.onTick(() => this.#releaseIdle(watch));
      this.#idleWatch = watch;
    }
    decoder.readAt = this.#idleWatch.elapsed();
  }

  #stopIdleWatch(): void {
    this.#idleWatch?.dispose();
    this.#idleWatch = undefined;
  }

  #releaseIdle(watch: ActiveStopwatch): void {
    const now = watch.elapsed();
    const unread = ({ reads = 0, readAt = now }: DecoderCursor): number =>
      reads > 0 ? 0 : now - readAt;
    for (const decoder of this.#idle)
      if (unread(decoder) >= IDLE_CLOSE_MS) this.#closeIdle(decoder);
    for (const [cursor, decoder] of this.#prepared)
      if (unread(decoder) >= IDLE_CLOSE_MS) this.#closePrepared(cursor);
    const spare = [...this.#idle, ...this.#prepared.values()];
    for (const decoder of spare)
      if (unread(decoder) >= IDLE_FLUSH_MS) this.#flush(decoder);
    const shown = [...this.#decoders.values()];
    for (const decoder of shown)
      if (unread(decoder) >= IDLE_CLOSE_MS) this.#flush(decoder);
    if (spare.length === 0 && shown.every(({ flushed }) => flushed))
      this.#stopIdleWatch();
  }

  #flush(decoder: DecoderCursor): void {
    if (decoder.flushed) return;
    decoder.flushed = true;
    decoder.seconds = undefined;
    decoder.flushing = decoder.video?.flush().catch(() => {});
  }

  /**
   * Opens `decoder`'s source per `videoDecode`. A source with no software decoder opens as
   * `"auto"` for good and is reported once in `decodeFallbacks`.
   */
  async #openVideo(decoder: DecoderCursor): Promise<void> {
    if (this.videoDecode !== "software" || decoder.softwareUnavailable)
      return this.#openDecoder(decoder);
    try {
      return await this.#openDecoder(decoder, {
        hardwareAcceleration: "prefer-software",
      });
    } catch (error) {
      if (
        decoder.closed ||
        errorCodeOf(error) !== "software_decode_unavailable"
      )
        throw error;
      decoder.softwareUnavailable = true;
      const key = `software-unavailable\u0000${decoder.sourceId}`;
      if (!this.#fallbacks.has(key))
        this.#fallbacks.set(key, {
          kind: "software-unavailable",
          sourceId: decoder.sourceId,
          reason: errorMessageOf(error),
          frames: 0,
          permanent: false,
        });
      return this.#openDecoder(decoder);
    }
  }

  async #openDecoder(
    decoder: DecoderCursor,
    options?: MediabunnyVideoDecoderOptions,
  ): Promise<void> {
    const shared = this.#inputOf(
      decoder.sourceId,
      decoder.asset.file as MediaFile,
    );
    decoder.shared = shared;
    shared.join();
    let video;
    try {
      video = await MediabunnyVideoDecoder.open(
        decoder.asset.id,
        shared.input,
        engineBinding,
        options,
      );
    } catch (error) {
      if (!decoder.closed) {
        decoder.shared = undefined;
        shared.leave();
      }
      throw error;
    }
    if (decoder.closed) {
      video.close();
      throw new Error(`the decoder of ${decoder.sourceId} was closed`);
    }
    decoder.video = video;
    this.#opaque.set(decoder.asset, video.opaquePicture);
    shared.play();
  }

  #inputOf(sourceId: string, file: MediaFile): SharedVideoInput {
    const known = this.#inputs.get(sourceId);
    if (known?.file === file) return known;
    known?.dispose();
    const shared =
      this.#takeWarmed(file) ?? new SharedVideoInput(file, this.readAhead);
    this.#inputs.set(sourceId, shared);
    return shared;
  }

  #takeWarmed(file: MediaFile): SharedVideoInput | undefined {
    if (!isRangeFile(file)) return undefined;
    const key = rangeKeyOf(file);
    const warmed = this.#warmed.get(key);
    if (!warmed) return undefined;
    this.#warmed.delete(key);
    warmed.file = file;
    return warmed;
  }

  #close(decoder: DecoderCursor): void {
    const { sourceId, shared } = decoder;
    decoder.closed = true;
    closeOpened(decoder);
    if (shared && this.#inputs.get(sourceId) === shared) {
      this.#inputs.delete(sourceId);
      this.#inputs.set(sourceId, shared);
    }
    this.#trimInputs();
  }

  #trimInputs(): void {
    const unused = [...this.#inputs].filter(([, { used }]) => !used);
    const over = Math.max(0, unused.length - this.maxIdleCursors);
    for (const [sourceId, shared] of unused.slice(0, over)) {
      this.#inputs.delete(sourceId);
      shared.dispose();
    }
  }

  #closeReplaced(sourceId: string, asset: SourceAssetLike): void {
    const replaced = (decoder: DecoderCursor): boolean =>
      decoder.sourceId === sourceId && decoder.asset !== asset;
    for (const decoder of this.#idle)
      if (replaced(decoder)) this.#closeIdle(decoder);
    for (const [cursor, decoder] of this.#prepared)
      if (replaced(decoder)) this.#closePrepared(cursor);
  }

  #discardOpened(decoder: DecoderCursor): void {
    if (decoder.closed) return;
    const { shared } = decoder;
    closeOpened(decoder);
    if (!shared || this.#inputs.get(decoder.sourceId) !== shared) return;
    this.#inputs.delete(decoder.sourceId);
    shared.dispose();
  }

  /** Opens the container of a file read by HTTP ranges before a source shows it. */
  warmFile(file: MediaFile): void {
    if (!isRangeFile(file)) return;
    const key = rangeKeyOf(file);
    if (this.#warmed.has(key)) return;
    const warmed = new SharedVideoInput(file, this.readAhead);
    this.#warmed.set(key, warmed);
    for (const [oldest, shared] of this.#warmed) {
      if (this.#warmed.size <= WARM_FILES) break;
      this.#warmed.delete(oldest);
      shared.dispose();
    }
    warmed.input.open(engineBinding).catch(() => {
      if (this.#warmed.get(key) !== warmed) return;
      this.#warmed.delete(key);
      warmed.dispose();
    });
  }

  /** Closes the container {@link warmFile} opened for `file`, if no source took it. */
  dropFile(file: MediaFile): void {
    if (!isRangeFile(file)) return;
    const key = rangeKeyOf(file);
    this.#warmed.get(key)?.dispose();
    this.#warmed.delete(key);
  }

  /**
   * Opens and seeks a decoder for a consumer about to read `layer` from `seconds`, within the
   * decoder budget. Never rejects; the read reports a failure. Opens nothing when the cursor
   * `continues` names has a decoder: it is free, and at the right place, once `consumerId` reads.
   */
  prepare(
    layer: SourceLayerInput,
    seconds: number,
    {
      consumerId,
      sourceId,
      continues,
    }: {
      readonly consumerId: string;
      readonly sourceId: string;
      readonly continues?: string;
    },
  ): Promise<void> {
    const asset: SourceAssetLike = "asset" in layer ? layer.asset : layer;
    const cursor = decoderCursorKey(sourceId, consumerId);
    this.#closeReplaced(sourceId, asset);
    if (
      asset.kind !== "video" ||
      asset.provider ||
      !asset.file ||
      this.#decoders.has(cursor) ||
      this.#prepared.has(cursor) ||
      (continues !== undefined &&
        this.#decoders.get(continues)?.asset === asset) ||
      this.#cursorCount() >= this.decoderLimit
    )
      return Promise.resolve();
    const decoder: DecoderCursor = this.#takeIdle(asset, seconds, sourceId) ?? {
      sourceId,
      asset,
      consumerId,
      opening: null,
      video: null,
    };
    decoder.consumerId = consumerId;
    decoder.preparedFrame = this.#frame;
    this.#prepared.set(cursor, decoder);
    this.#markRead(decoder);
    this.#trimSpare();
    this.#prepareTurn = this.#prepareTurn.then(async () => {
      if (this.#prepared.get(cursor) !== decoder) return;
      decoder.preparing = this.#reading(decoder, () =>
        this.#decodeAhead(cursor, decoder, seconds),
      );
      await decoder.preparing;
      decoder.preparing = undefined;
    });
    return this.#prepareTurn;
  }

  async #decodeAhead(
    cursor: string,
    decoder: DecoderCursor,
    seconds: number,
  ): Promise<void> {
    try {
      const video = await this.#opened(decoder);
      decoder.seconds = seconds;
      const { frame } = await video.refill({
        sourceId: decoder.asset.id,
        mediaTimeTicks: ticksOf(seconds),
        reason: "prefetch",
        generation: 0,
      });
      frame.close();
    } catch {
      if (decoder.closed) return;
      this.#discardOpened(decoder);
      if (this.#prepared.get(cursor) !== decoder) return;
      this.#prepared.delete(cursor);
      this.#close(decoder);
    }
  }

  #takeCursor(
    asset: SourceAssetLike,
    seconds: number,
    consumerId: string,
    sourceId: string,
  ): DecoderCursor | undefined {
    const cursor = decoderCursorKey(sourceId, consumerId);
    const prepared = this.#prepared.get(cursor);
    this.#prepared.delete(cursor);
    if (prepared?.asset === asset) return prepared;
    if (prepared) this.#close(prepared);
    const idle = this.#takeIdle(asset, seconds, sourceId);
    if (idle) idle.consumerId = consumerId;
    return idle;
  }

  #takeIdle(
    asset: SourceAssetLike,
    seconds: number,
    sourceId: string,
  ): DecoderCursor | undefined {
    let best: DecoderCursor | undefined;
    const lead = (decoder: DecoderCursor) => {
      const ahead = seconds - (decoder.seconds ?? Infinity);
      return ahead >= 0 ? ahead : Infinity;
    };
    for (const decoder of this.#idle)
      if (
        decoder.sourceId === sourceId &&
        decoder.asset === asset &&
        (!best || lead(decoder) <= lead(best))
      )
        best = decoder;
    if (best) this.#idle.delete(best);
    return best;
  }

  #park(decoder: DecoderCursor): void {
    if (decoder.software || decoder.failed || !decoder.video) {
      this.#close(decoder);
      return;
    }
    this.#idle.add(decoder);
    this.#markRead(decoder);
    const siblings = [...this.#idle].filter(
      ({ sourceId }) => sourceId === decoder.sourceId,
    );
    for (const oldest of siblings.slice(0, -MAX_IDLE_CURSORS_PER_SOURCE))
      this.#closeIdle(oldest);
    this.#trimSpare();
  }

  #trimSpare(): void {
    for (const decoder of this.#idle) {
      if (
        this.#idle.size <= this.maxIdleCursors &&
        this.#openCount() <= this.decoderLimit
      )
        break;
      this.#closeIdle(decoder);
    }
    for (const cursor of this.#prepared.keys()) {
      if (
        this.#prepared.size <= PREPARED_CURSORS &&
        this.#openCount() <= this.decoderLimit
      )
        break;
      this.#closePrepared(cursor);
    }
  }

  #closeIdle(decoder: DecoderCursor): void {
    this.#idle.delete(decoder);
    this.#close(decoder);
  }

  #closePrepared(cursor: string): void {
    const decoder = this.#prepared.get(cursor);
    this.#prepared.delete(cursor);
    if (decoder) this.#close(decoder);
  }

  /**
   * The frame at `seconds` decoded on the CPU, on its own cursor beside the consumer's, for when
   * `FrameSupply` could not read a hardware frame back. Rejects rather than falling back to an
   * element seek, whose frame would be the browser's again.
   *
   * The cursor shares the consumer's IDs, so `retainConsumers` and `release` close it with the
   * consumer's. It stays open between frames because readback failures come in runs. A consumer
   * whose frames all decode here has no other cursor, so this one opens within the budget.
   */
  async #softwareFrame(
    asset: SourceAssetLike,
    seconds: number,
    consumerId: string,
    sourceId: string,
    following: boolean,
    { signal, onNearest }: NearestOptions,
  ): Promise<SourceVideoFrameResult> {
    if (!asset.file)
      throw new Error(`${asset.id} has no file to decode in software`);
    this.#closeReplaced(sourceId, asset);
    const primary = decoderCursorKey(sourceId, consumerId);
    const cursor = `${primary}\u0000software`;
    let decoder = this.#decoders.get(cursor);
    if (decoder && decoder.asset !== asset) {
      this.#close(decoder);
      this.#decoders.delete(cursor);
      decoder = undefined;
    }
    if (!decoder) {
      if (
        !this.#decoders.has(primary) &&
        this.#cursorCount() >= this.decoderLimit
      )
        throw Object.assign(new Error("Video decoder budget reached"), {
          code: "resource_budget",
        });
      decoder = {
        sourceId,
        asset,
        consumerId,
        software: true,
        opening: null,
        video: null,
      };
      this.#decoders.set(cursor, decoder);
      this.#trimSpare();
    }
    const read = decoder;
    return this.#reading(read, () =>
      this.#readSoftwareFrame(read, seconds, following, { signal, onNearest }),
    );
  }

  async #readSoftwareFrame(
    decoder: DecoderCursor,
    seconds: number,
    following: boolean,
    { signal, onNearest }: NearestOptions,
  ): Promise<SourceVideoFrameResult> {
    try {
      const video = await this.#opened(decoder, () =>
        this.#openDecoder(decoder, { hardwareAcceleration: "prefer-software" }),
      );
      const source = (
        frame: VideoFrame,
        {
          rotationDegrees,
          mirror,
          chromaSiting,
          streamColor,
        }: BrowserDecodedFrame,
      ): SourceVideoFrameResult => ({
        kind: "video-frame",
        frame,
        rotation: rotationDegrees ?? 0,
        mirror: mirror ?? false,
        chromaSiting,
        streamColor,
        physicalTimeMicroseconds: frame.timestamp,
      });
      const decoded = await video.refill(
        {
          sourceId: decoder.asset.id,
          mediaTimeTicks: ticksOf(seconds),
          reason: "prefetch",
          generation: 0,
          ...(following ? { following: true } : {}),
        },
        signal,
        onNearest && ((nearest) => onNearest(source(nearest.frame, nearest))),
      );
      if (!following) return source(decoded.frame, decoded);
      const after = decoded.following ?? null;
      return {
        ...source(decoded.frame, decoded),
        following: after === null ? null : source(after.frame, decoded),
      };
    } catch (error) {
      if (signal?.aborted !== true) this.#discardOpened(decoder);
      throw error;
    }
  }

  /** Records an element-seek fallback for `decoder`; `permanent` covers its later frames too. */
  #fallBack(decoder: DecoderCursor, error: unknown, permanent: boolean): null {
    if (permanent) decoder.failed = true;
    this.#trimInputs();
    const reason = errorMessageOf(error);
    const known = this.#fallbacks.get(decoder.sourceId);
    this.#fallbacks.set(decoder.sourceId, {
      kind: "element-seek",
      sourceId: decoder.sourceId,
      reason,
      frames: (known?.frames ?? 0) + 1,
      permanent: permanent || (known?.permanent ?? false),
    });
    console.warn(
      permanent
        ? `preview falls back to HTMLVideoElement seeking for ${decoder.sourceId}: ${reason}`
        : `a frame of ${decoder.sourceId} falls back to HTMLVideoElement seeking: ${reason}`,
    );
    return null;
  }

  /**
   * Fallbacks per source and kind, reported by browser exports. `"element-seek"`: frames read by
   * element seeks instead of decoding, with the last reason, count, and whether decoding stopped
   * for good (failed to open or failed {@link MAX_DECODE_FAILURES} frames running).
   * `"software-unavailable"`: `videoDecode: "software"` decoded as `"auto"` for lack of a software
   * decoder (`frames` 0).
   */
  get decodeFallbacks(): DecodeFallbackEntry[] {
    return [...this.#fallbacks.values()].map((entry) => ({ ...entry }));
  }

  async #seekFallback(
    asset: SourceAssetLike,
    seconds: number,
    consumerId: string,
    sourceId: string,
    signal: AbortSignal | undefined,
    replaced = false,
  ): Promise<DecodedVideoFrame> {
    const refused = this.#refusedElements.get(asset);
    if (!asset.video || refused)
      throw Object.assign(
        new Error(
          asset.video === null || refused
            ? `${asset.id} has no media element to seek (the browser's media pipeline could not open it)`
            : `No worker decoder for ${asset.id}; use the main-thread media fallback`,
          refused && { cause: refused.error },
        ),
        { code: "unsupported_codec" },
      );
    const cursor = decoderCursorKey(sourceId, consumerId);
    let fallback = this.#seekVideos.get(cursor);
    if (fallback && fallback.asset !== asset) {
      unloadVideo(fallback.video);
      this.#seekVideos.delete(cursor);
      fallback = undefined;
    }
    if (!fallback) {
      // Playback audio must never move the cursor used by fallback frame seeks.
      const video = asset.video.cloneNode(true) as HTMLVideoElement;
      Object.assign(video, {
        autoplay: false,
        muted: true,
        loop: false,
        preload: "auto",
      });
      fallback = { sourceId, asset, consumerId, video };
      this.#seekVideos.set(cursor, fallback);
      try {
        await loadedOrFailed(video, { signal });
      } catch (error) {
        // A broken element would cost every later frame the seek timeout; the next one tries anew.
        if (this.#seekVideos.get(cursor) === fallback)
          this.#seekVideos.delete(cursor);
        unloadVideo(video);
        if (signal?.aborted) throw signal.reason;
        if (asset.video.preload !== "none")
          throw elementFrameError(asset.id, seconds, "did not load", error);
        this.#refusedElements.set(asset, { error });
        return this.#seekFallback(asset, seconds, consumerId, sourceId, signal);
      }
    }
    const { video } = fallback;
    let shownSeconds: number;
    try {
      shownSeconds = await seekVideoFrame(video, seconds, {
        source: asset.id,
        signal,
      });
    } catch (error) {
      if (!(error instanceof ElementStalledError) || replaced) throw error;
      if (this.#seekVideos.get(cursor) === fallback)
        this.#seekVideos.delete(cursor);
      unloadVideo(video);
      return this.#seekFallback(
        asset,
        seconds,
        consumerId,
        sourceId,
        signal,
        true,
      );
    }
    return { frame: new VideoFrame(video), rotation: 0, shownSeconds };
  }

  /** Keeps decoder sessions to the consumers the current frame needs, and a few idle ones. */
  retainConsumers = (liveConsumerIds: ReadonlySet<string>): Promise<void> => {
    for (const [cursor, decoder] of this.#decoders) {
      if (liveConsumerIds.has(decoder.consumerId)) continue;
      this.#decoders.delete(cursor);
      this.#park(decoder);
    }
    for (const [cursor, fallback] of this.#seekVideos) {
      if (liveConsumerIds.has(fallback.consumerId)) continue;
      unloadVideo(fallback.video);
      this.#seekVideos.delete(cursor);
    }
    return Promise.resolve();
  };

  /**
   * Drops decoders, extension sources and rasters for source IDs not in `liveIds`. The engine calls
   * it before each frame reads its sources.
   */
  release(liveIds: ReadonlySet<string>): Promise<void> {
    this.#frame += 1;
    for (const [key, opened] of this.#providers) {
      if (liveIds.has(opened.assetId)) continue;
      this.#providers.delete(key);
      opened.source.then(({ source }) => source.release()).catch(() => {});
    }
    for (const [key, assetId] of this.#providersClosed)
      if (!liveIds.has(assetId)) this.#providersClosed.delete(key);
    this.#dropUnreadMakers();
    for (const [cursor, decoder] of this.#decoders) {
      if (liveIds.has(decoder.sourceId)) continue;
      this.#close(decoder);
      this.#decoders.delete(cursor);
    }
    for (const decoder of this.#idle)
      if (!liveIds.has(decoder.sourceId)) this.#closeIdle(decoder);
    for (const [cursor, { sourceId, preparedFrame = 0 }] of this.#prepared)
      if (
        !liveIds.has(sourceId) ||
        this.#frame - preparedFrame > PREPARED_FRAMES
      )
        this.#closePrepared(cursor);
    for (const [sourceId, shared] of this.#inputs) {
      if (liveIds.has(sourceId)) continue;
      this.#inputs.delete(sourceId);
      shared.dispose();
    }
    for (const [cursor, fallback] of this.#seekVideos) {
      if (liveIds.has(fallback.sourceId)) continue;
      unloadVideo(fallback.video);
      this.#seekVideos.delete(cursor);
    }
    for (const [id, entry] of this.#rasters)
      if (!liveIds.has(id)) this.#dropRaster(id, entry);
    this.#evictRasters();
    return Promise.resolve();
  }

  async dispose(): Promise<void> {
    await this.release(new Set());
    this.#disposed.abort();
    this.#stopIdleWatch();
    for (const shared of this.#warmed.values()) shared.dispose();
    this.#warmed.clear();
  }
}

function errorNameOf(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null || !("name" in error))
    return undefined;
  const name = (error as { name?: unknown }).name;
  return typeof name === "string" ? name : undefined;
}

function readFailureOf(file: MediaFile, error: unknown): Error | undefined {
  const cause = error instanceof Error ? error.cause : undefined;
  for (const reason of [error, cause]) {
    if (errorCodeOf(reason) === "unreadable_media") return reason as Error;
    const local = localReadFailure(file, reason);
    if (local) return local;
  }
  return errorCodeOf(error) === "DECODE_STALLED" && awaitsRange(file)
    ? new EditorError(
        "unreadable_media",
        `Cannot read ${file.name}: its server had not answered when the decoder ran out of data`,
        "read",
        undefined,
        true,
        { cause: error },
      )
    : undefined;
}

function errorCodeOf(error: unknown): unknown {
  if (typeof error !== "object" || error === null || !("code" in error))
    return undefined;
  return (error as { code?: unknown }).code;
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

/** Whether two raster keys match field by field (same objects and sizes). */
function sameKey(
  a: Record<string, unknown>,
  b: Record<string, unknown>,
): boolean {
  const fields = Object.keys(a);
  return (
    fields.length === Object.keys(b).length &&
    fields.every((field) => Object.is(a[field], b[field]))
  );
}

/** Bytes a raster holds: a text raster's pixels, or a still's raster frame. */
function rasterBytes(raster: RasterValue): number {
  return raster.pixels.byteLength;
}

function ticksOf(seconds: number): bigint {
  return BigInt(Math.round(seconds * TICKS_PER_SECOND));
}

function closeOpened(decoder: DecoderCursor): void {
  decoder.video?.close();
  decoder.shared?.leave();
  decoder.shared = undefined;
  decoder.video = null;
  decoder.opening = null;
}

function premultiplyInPlace(pixels: Uint8ClampedArray): void {
  for (let index = 0; index < pixels.length; index += 4) {
    const alpha = pixels[index + 3];
    if (alpha === 255) continue;
    pixels[index] = Math.round((pixels[index] * alpha) / 255);
    pixels[index + 1] = Math.round((pixels[index + 1] * alpha) / 255);
    pixels[index + 2] = Math.round((pixels[index + 2] * alpha) / 255);
  }
}

/**
 * Which open extension source answers `consumerId`'s read of `asset`. Animated images decode in
 * order and keep only a window of frames, so each reader gets its own; other providers share one
 * source, as on the native host.
 */
function providerKey(
  assetId: string,
  provider: ProviderSource,
  consumerId: string,
): string {
  return provider.format === "animated_image"
    ? decoderCursorKey(assetId, consumerId)
    : assetId;
}

/** Serialized settings by provider object; settings are never mutated, so each serializes once. */
const providerSettingsKeys = new WeakMap<object, string>();

/** `provider`'s settings as one comparable string, serialized once per provider object. */
export function providerSettings(provider: unknown): string {
  if (provider === null || typeof provider !== "object")
    return JSON.stringify(provider ?? null);
  let key = providerSettingsKeys.get(provider);
  if (key === undefined) {
    key = JSON.stringify(provider);
    providerSettingsKeys.set(provider, key);
  }
  return key;
}

const providerSettingsEqual = new WeakMap<object, WeakMap<object, boolean>>();

/**
 * Whether two providers have equal settings. Each pair is compared once, so per-frame checks cost
 * no serialization.
 */
export function sameProviderSettings(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  const objects =
    a !== null && typeof a === "object" && b !== null && typeof b === "object";
  if (!objects) return providerSettings(a) === providerSettings(b);
  let known = providerSettingsEqual.get(a);
  let same = known?.get(b);
  if (same === undefined) {
    same = providerSettings(a) === providerSettings(b);
    if (!known) providerSettingsEqual.set(a, (known = new WeakMap()));
    known.set(b, same);
  }
  return same;
}

function keepsFrames(provider: ProviderSource): boolean {
  return (
    provider.format === "animated_image" || provider.format === "image_sequence"
  );
}

/** Whether a provider source's pixels depend on the fonts: an SVG's text. */
function drawsText(provider: ProviderSource | undefined): boolean {
  return provider?.format === "svg";
}

/** Whether two font stacks are the same fonts in the same order. */
function sameFonts(
  a: readonly SourceFont[],
  b: readonly SourceFont[],
): boolean {
  return (
    a.length === b.length &&
    a.every((font, index) => font.bytes === b[index].bytes)
  );
}

/** {@link openProvider} errors (module load or file read) a later open may not hit. */
const retryableOpen = new WeakSet<object>();

/**
 * Opens an asset's extension source, an SVG with `fonts`. Image sequence frames enter the provider
 * module only for the call that reads them.
 */
async function openProvider(
  asset: SourceAssetLike,
  provider: ProviderSource,
  wasmUrl: string | URL | ExtensionWasmUrls | undefined,
  fonts: readonly SourceFont[] | null,
  frameShare: () => number,
  disposed: AbortSignal,
): Promise<OpenedProviderHandle> {
  const retryable = (error: unknown): Error => {
    const failure = error instanceof Error ? error : new Error(String(error));
    retryableOpen.add(failure);
    return failure;
  };
  const read: ResourceReader = async (locator) => {
    const file =
      asset.frameFiles?.get(locator) ?? asset.resourceFiles?.get(locator);
    if (!file) throw new Error(`${asset.id} has no file for ${locator}`);
    try {
      return new Uint8Array(
        await readingFile(readUntil(file, disposed), (own) =>
          own.arrayBuffer(),
        ),
      );
    } catch (error) {
      throw retryable(error);
    }
  };
  let extensions: Extensions;
  let own: Uint8Array | undefined;
  try {
    const { loadExtensions } = await import("alpha2/extensions");
    extensions = await loadExtensions(wasmUrl);
    await extensions.ready();
    await extensions.prepare(provider);
    own = asset.file
      ? new Uint8Array(
          await readingFile(readUntil(asset.file, disposed), (file) =>
            file.arrayBuffer(),
          ),
        )
      : undefined;
  } catch (error) {
    throw retryable(error);
  }
  const source = await extensions.withResources(
    read,
    () => [
      ...extensions.openNeeds(provider),
      ...(asset.resourceFiles?.keys() ?? []),
    ],
    () => {
      // One module serves preview and export sources whose fonts may differ, so set them in the
      // same task as the open.
      if (fonts) extensions.setFonts(fonts.map((font) => font.bytes));
      return extensions.open(provider, own, frameShare());
    },
  );
  return { source, extensions, read };
}
