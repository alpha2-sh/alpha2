// Answers per-frame source requests with decoded VideoFrames; Canvas2D premultiplied RGBA remains
// for text rasters and for engines that cannot take a VideoFrame.
//
// Still and text rasters share one byte-bounded LRU cache, but rasters the current frame reads are
// never evicted, even past the budget. Decoder cursors are scoped per clip consumer so overlapping
// uses of one source cannot seek each other. An `HTMLVideoElement` seek is the fallback for codecs
// WebCodecs cannot open or frames that keep failing.
//
// A cut to another clip of the same file is the common case of an edited timeline, so the cursors
// of one source share its opened container (`MediabunnyVideoInput`), a cursor whose clip left the
// frame waits for the source's next clip instead of closing, and playback opens the cursor of a
// clip about to start before it starts (`prepare`).

import { decoderCursorKey } from "alpha2/frame-supply";
import type { FrameSupplyRasterFrame } from "alpha2/frame-supply";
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
import type { MediabunnyInput } from "alpha2/mediabunny";
import type { ProviderSource } from "alpha2/project";
import type { BrowserTextTexture } from "alpha2/text";
import {
  containRect,
  loadedOrFailed,
  seekVideoFrame,
  unloadVideo,
} from "./preview-utils.js";
import { RangeFile as NetworkFile } from "./range-file.js";
import { decodeStill, stillRaster } from "./still.js";
import type { MediaFile } from "./assets.js";

const TICKS_PER_SECOND = 120_000;
/** Failed frames in a row, each retried with a reopened decoder, before element seeks take over. */
const MAX_DECODE_FAILURES = 3;
/** Default byte budget of still and text rasters, matching the frame supply's image cache. */
export const DEFAULT_RASTER_BUDGET_BYTES = 256 * 1024 * 1024;
/**
 * Default byte budget for open extension sources (decoded frames in the provider module plus the
 * last shown frame), matching the native host's `providerSourceBytes`.
 */
export const DEFAULT_PROVIDER_SOURCE_BYTES = 512 * 1024 * 1024;
/**
 * Cursors per source kept open after their clip left the frame, for the source's next clip: a cut
 * between two clips of one file then decodes on, or seeks, without opening a decoder. Each holds
 * the few frames a decoder keeps.
 */
export const IDLE_CURSORS_PER_SOURCE = 2;
/** Cursors opened ahead of their clip (`prepare`) at most, the oldest closed first. */
export const PREPARED_CURSORS = 4;
/** Frames a prepared cursor waits for its clip before it joins the idle cursors of its source. */
const PREPARED_FRAMES = 240;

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
}

export type SourceLayerInput =
  SourceAssetLike | { readonly id: string; readonly asset: SourceAssetLike };

export interface SourcePixelsOptions {
  readonly decoderLimit?: number;
  readonly rasterBudgetBytes?: number;
  readonly providerSourceBytes?: number;
  readonly extensionWasmUrls?: string | URL | ExtensionWasmUrls;
  readonly videoDecode?: VideoDecodeMode;
}

export interface PixelsForOptions {
  readonly preferVideoFrame?: boolean;
  readonly consumerId?: string;
  readonly sourceId?: string;
  readonly decode?: "software";
  readonly following?: boolean;
}

export interface SourceVideoFrameResult {
  readonly kind: "video-frame";
  readonly frame: VideoFrame;
  readonly rotation: RotationDegrees;
  readonly mirror: boolean;
  readonly chromaSiting?: ChromaSiting;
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

export type SourcePixelsResult =
  | Uint8ClampedArray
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
  /** Cursors kept open for their source's next clip (`IDLE_CURSORS_PER_SOURCE`). */
  idleDecoders: number;
  /** Cursors opened ahead of their clip (`prepare`). */
  preparedDecoders: number;
  /** Containers opened as their files were imported, waiting for a source to read them (`warmFile`). */
  warmedFiles: number;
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
}

interface DecoderCursor {
  readonly sourceId: string;
  readonly asset: SourceAssetLike;
  readonly consumerId: string;
  readonly software?: boolean;
  opening: Promise<MediabunnyVideoDecoder> | null;
  video: MediabunnyVideoDecoder | null;
  failed?: boolean;
  failures?: number;
  reportedSoftware?: boolean;
  softwareUnavailable?: boolean;
  /** The decode `prepare` started, which a read of the cursor waits for. */
  preparing?: Promise<void> | null;
}

/** Containers `warmFile` keeps for sources to take. */
export const WARM_FILES = 4;

/** The bytes a network file reads: its URL and its stretch of it. */
const networkFileKey = (file: NetworkFile): string =>
  `${file.offset}\u0000${file.size}\u0000${file.url}`;

/** `RangeFile.playbackReader()`. */
type PlaybackReader = ReturnType<NetworkFile["playbackReader"]>;

/** A cursor `prepare` opened before its consumer's first frame. */
interface PreparedCursor {
  readonly decoder: DecoderCursor;
  /** The frame counter when it was prepared. */
  readonly frame: number;
}

interface SeekFallbackEntry {
  readonly sourceId: string;
  readonly asset: SourceAssetLike;
  readonly consumerId: string;
  readonly video: HTMLVideoElement;
}

type RasterValue = Uint8ClampedArray | StillRasterFrame;

interface RasterCacheEntry {
  readonly key: Record<string, unknown>;
  raster: Promise<RasterValue>;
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
  readonly following?: { readonly frame: VideoFrame } | null;
}

type VideoFrameDimensions = VideoFrame & {
  readonly videoWidth?: number;
  readonly videoHeight?: number;
  readonly width?: number;
  readonly height?: number;
};

/** The host side of the engine's per-frame source requests for one renderer (preview or export). */
export class SourcePixels {
  #width = 1920;
  #height = 1080;
  #decoders = new Map<string, DecoderCursor>();
  /** Each video source's container, which its cursors share, by source ID with the asset it reads. */
  #inputs = new Map<
    string,
    {
      readonly asset: SourceAssetLike;
      readonly input: MediabunnyVideoInput;
      /** The network reader under it, which reads ahead once a decoder has read the container. */
      readonly reader: PlaybackReader | null;
    }
  >();
  /**
   * Containers opened ahead of the documents that read them (`warmFile`), by `networkFileKey`, the
   * oldest first: the first source that reads one takes it.
   */
  #warmed = new Map<
    string,
    { readonly input: MediabunnyVideoInput; readonly reader: PlaybackReader }
  >();
  /** Per source ID, open cursors whose consumer left the frame, the most recently left last. */
  #idle = new Map<string, DecoderCursor[]>();
  /** Cursors opened ahead of their consumer (`prepare`), by cursor key, oldest first. */
  #prepared = new Map<string, PreparedCursor>();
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

  constructor(
    library?: unknown,
    {
      decoderLimit = 32,
      rasterBudgetBytes = DEFAULT_RASTER_BUDGET_BYTES,
      providerSourceBytes = DEFAULT_PROVIDER_SOURCE_BYTES,
      extensionWasmUrls,
      videoDecode = "auto",
    }: SourcePixelsOptions = {},
  ) {
    if (videoDecode !== "auto" && videoDecode !== "software")
      throw new RangeError('videoDecode must be "auto" or "software"');
    if (!Number.isSafeInteger(rasterBudgetBytes) || rasterBudgetBytes <= 0)
      throw new RangeError("rasterBudgetBytes must be a positive integer");
    if (!Number.isSafeInteger(providerSourceBytes) || providerSourceBytes <= 0)
      throw new RangeError("providerSourceBytes must be a positive integer");
    this.decoderLimit = decoderLimit;
    this.rasterBudgetBytes = rasterBudgetBytes;
    this.providerSourceBytes = providerSourceBytes;
    this.library = library;
    this.extensionWasmUrls = extensionWasmUrls;
    this.videoDecode = videoDecode;
  }

  get diagnostics(): SourcePixelsDiagnostics {
    const decoders = [...this.#cursors()]
      .map((decoder) => decoder.video)
      .filter((video): video is MediabunnyVideoDecoder => video !== null);
    return {
      liveDecoders: this.#decoders.size,
      idleDecoders: [...this.#idle.values()].reduce(
        (count, idle) => count + idle.length,
        0,
      ),
      preparedDecoders: this.#prepared.size,
      warmedFiles: this.#warmed.size,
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
    };
  }

  setOutputSize(width: number, height: number): void {
    if (width === this.#width && height === this.#height) return;
    this.#width = width;
    this.#height = height;
    this.#staging = null;
    for (const [id, entry] of this.#rasters)
      if (entry.key.width !== undefined) this.#dropRaster(id, entry);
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
   * holds each frame.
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
      );
    if (asset.provider) {
      const pixels = await this.#providerPixels(
        asset,
        asset.provider,
        providerKey(asset.id, asset.provider, consumerId),
        seconds,
      );
      return following && pixels.kind === "raster-frame"
        ? { ...pixels, following: null }
        : pixels;
    }
    if (asset.kind === "text")
      return this.#cachedRaster(
        asset.id,
        { raster: asset.raster, width: this.#width, height: this.#height },
        () => this.#textPixels(asset),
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
    );
  };

  /** A frame an extension provider draws at its own size; `key` is its open source. */
  async #providerPixels(
    asset: SourceAssetLike,
    provider: ProviderSource,
    key: string,
    seconds: number,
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
            : openProvider(asset, provider, this.extensionWasmUrls, fonts),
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
    const ticks = BigInt(Math.round(seconds * TICKS_PER_SECOND));
    const fit = { width: this.#width, height: this.#height };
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
        () => source.render(ticks, fit),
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
      return this.#providerPixels(asset, provider, key, seconds, true);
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
    const opening = openProvider(asset, provider, this.extensionWasmUrls, null);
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
    const created: RasterCacheEntry = {
      key,
      raster: Promise.resolve(new Uint8ClampedArray(0)),
      bytes: 0,
      frame: this.#frame,
    };
    created.raster = new Promise<RasterValue>((resolve) =>
      resolve(make()),
    ).then(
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
    this.#rasters.set(id, created);
    return created.raster;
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
    const bitmap = await decodeStill(asset.file);
    try {
      return stillRaster(bitmap) as StillRasterFrame;
    } finally {
      bitmap.close();
    }
  }

  /** Text rasters arrive premultiplied, so they are blitted at native size, not resampled. */
  #textPixels(asset: SourceAssetLike): Uint8ClampedArray {
    const pixels = new Uint8ClampedArray(this.#width * this.#height * 4);
    const raster = asset.raster;
    if (raster) {
      const sourceWidth = raster.texture.width;
      const sourceHeight = raster.texture.height;
      const offsetX = Math.round((this.#width - sourceWidth) / 2);
      const offsetY = Math.round((this.#height - sourceHeight) / 2);
      for (let row = 0; row < sourceHeight; row += 1) {
        const y = offsetY + row;
        if (y < 0 || y >= this.#height) continue;
        for (let column = 0; column < sourceWidth; column += 1) {
          const x = offsetX + column;
          if (x < 0 || x >= this.#width) continue;
          const from = (row * sourceWidth + column) * 4;
          const to = (y * this.#width + x) * 4;
          pixels[to] = raster.rgba8[from];
          pixels[to + 1] = raster.rgba8[from + 1];
          pixels[to + 2] = raster.rgba8[from + 2];
          pixels[to + 3] = raster.rgba8[from + 3];
        }
      }
    }
    return pixels;
  }

  async #videoPixels(
    asset: SourceAssetLike,
    seconds: number,
    preferVideoFrame: boolean,
    consumerId: string,
    sourceId: string,
    following: boolean,
  ): Promise<SourceVideoFrameResult | SourceRgbaFrameResult> {
    const decoded = await this.#decodeFrame(
      asset,
      seconds,
      consumerId,
      sourceId,
      following,
    );
    const fallback = decoded
      ? null
      : await this.#seekFallback(asset, seconds, consumerId, sourceId);
    const imported: DecodedVideoFrame = decoded ?? {
      frame: new VideoFrame(fallback as HTMLVideoElement),
      rotation: 0,
    };
    const after = decoded?.following ?? null;
    const timestamp = decoded
      ? imported.frame.timestamp
      : Math.round((fallback as HTMLVideoElement).currentTime * 1_000_000);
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
  ): Promise<DecodedVideoFrame | null> {
    if (!asset.file) return null;
    const cursor = decoderCursorKey(sourceId, consumerId);
    let decoder = this.#decoders.get(cursor);
    // The source now reads other media (proxy or original), so the cursor starts over.
    if (decoder && decoder.asset !== asset) {
      await closeDecoder(decoder);
      this.#decoders.delete(cursor);
      decoder = undefined;
    }
    if (!decoder) {
      if (this.#cursorCount() >= this.decoderLimit)
        throw Object.assign(new Error("Video decoder budget reached"), {
          code: "resource_budget",
        });
      decoder = this.#takeCursor(cursor, sourceId, asset, consumerId);
      this.#decoders.set(cursor, decoder);
      this.#trimSpare();
    }
    if (decoder.failed) {
      const known = this.#fallbacks.get(sourceId);
      if (known) known.frames += 1;
      return null;
    }
    // A cursor reads one frame at a time: the one `prepare` asked for first.
    if (decoder.preparing) await decoder.preparing;
    // A decoder that cannot open (unsupported codec) falls back for good.
    try {
      decoder.video ??= await (decoder.opening ??= this.#openVideo(decoder));
    } catch (error) {
      decoder.opening = null;
      return this.#fallBack(decoder, error, true);
    }
    const request = {
      sourceId: asset.id,
      mediaTimeTicks: BigInt(Math.round(seconds * TICKS_PER_SECOND)),
      reason: "prefetch" as const,
      generation: 0,
      ...(following ? { following: true as const } : {}),
    };
    let decoded;
    try {
      decoded = await decoder.video.refill(request);
    } catch {
      // Retry a failed read (stall, decoder error) once with a new decoder, which a stalled
      // decoder's surfaces do not hold up.
      closeOpened(decoder);
      try {
        decoder.opening = this.#openVideo(decoder);
        decoder.video = await decoder.opening;
        decoded = await decoder.video.refill(request);
      } catch (error) {
        closeOpened(decoder);
        decoder.failures = (decoder.failures ?? 0) + 1;
        return this.#fallBack(
          decoder,
          error,
          decoder.failures >= MAX_DECODE_FAILURES,
        );
      }
    }
    decoder.failures = 0;
    if (decoder.video.softwareFallback && !decoder.reportedSoftware) {
      decoder.reportedSoftware = true;
      console.info(
        `preview decodes ${asset.id} in software: ${decoder.video.softwareFallback}`,
      );
    }
    return {
      frame: decoded.frame,
      rotation: decoded.rotationDegrees ?? 0,
      mirror: decoded.mirror ?? false,
      chromaSiting: decoded.chromaSiting,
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

  /** Every open cursor: live, idle and prepared. */
  *#cursors(): Iterable<DecoderCursor> {
    yield* this.#decoders.values();
    for (const idle of this.#idle.values()) yield* idle;
    for (const { decoder } of this.#prepared.values()) yield decoder;
  }

  /**
   * The cursor `consumerId` starts with: the one `prepare` opened for it, else the source's most
   * recently idle cursor on the same asset, which keeps its decoder and position, else a new one.
   */
  #takeCursor(
    cursor: string,
    sourceId: string,
    asset: SourceAssetLike,
    consumerId: string,
  ): DecoderCursor {
    const prepared = this.#prepared.get(cursor);
    if (prepared) {
      this.#prepared.delete(cursor);
      if (prepared.decoder.asset === asset) return prepared.decoder;
      void closeDecoder(prepared.decoder);
    }
    const idle = this.#idle.get(sourceId) ?? [];
    // Cursors on the media the source read before (proxy or original) start over.
    for (const stale of idle.filter((kept) => kept.asset !== asset))
      void closeDecoder(stale);
    const same = idle.filter((other) => other.asset === asset);
    const kept = same.pop();
    if (same.length) this.#idle.set(sourceId, same);
    else this.#idle.delete(sourceId);
    if (kept)
      return {
        sourceId,
        asset,
        consumerId,
        opening: kept.opening,
        video: kept.video,
        failed: false,
        failures: 0,
        reportedSoftware: kept.reportedSoftware,
        softwareUnavailable: kept.softwareUnavailable,
        preparing: kept.preparing,
      };
    return {
      sourceId,
      asset,
      consumerId,
      opening: null,
      video: null,
      failed: false,
      failures: 0,
    };
  }

  /** Keeps `decoder`, whose consumer left the frame, for the source's next consumer. */
  #park(decoder: DecoderCursor): void {
    if (
      decoder.software ||
      decoder.failed ||
      (!decoder.video && !decoder.opening)
    ) {
      void closeDecoder(decoder);
      return;
    }
    const idle = this.#idle.get(decoder.sourceId) ?? [];
    idle.push(decoder);
    this.#idle.set(decoder.sourceId, idle);
    while (idle.length > IDLE_CURSORS_PER_SOURCE) {
      const oldest = idle.shift();
      if (oldest) void closeDecoder(oldest);
    }
  }

  /**
   * Closes idle, then prepared cursors, oldest first, while the open cursors exceed
   * `decoderLimit`; the budget refuses only cursors of consumers in the frame.
   */
  #trimSpare(): void {
    let spare =
      [...this.#idle.values()].reduce((count, idle) => count + idle.length, 0) +
      this.#prepared.size;
    while (spare > 0 && this.#decoders.size + spare > this.decoderLimit) {
      const [sourceId, idle] = this.#idle.entries().next().value ?? [];
      if (sourceId !== undefined && idle) {
        const oldest = idle.shift();
        if (idle.length === 0) this.#idle.delete(sourceId);
        if (oldest) void closeDecoder(oldest);
      } else {
        const [cursor, prepared] = this.#prepared.entries().next().value ?? [];
        if (cursor === undefined || !prepared) break;
        this.#prepared.delete(cursor);
        void closeDecoder(prepared.decoder);
      }
      spare -= 1;
    }
  }

  /**
   * Opens `consumerId`'s cursor on a video source before its first frame, and decodes the frame
   * at `seconds` there, so the cut that reaches it decodes on instead of opening and seeking.
   * Playback calls it for a clip about to start, at the source time it starts at. A cursor the
   * consumer already has, or a source that falls back to element seeks for good, is left as is;
   * one that fails here opens again on the consumer's first frame.
   */
  prepare = (
    layer: SourceLayerInput,
    seconds: number,
    { consumerId, sourceId }: { consumerId: string; sourceId?: string },
  ): void => {
    const asset: SourceAssetLike = "asset" in layer ? layer.asset : layer;
    if (
      !asset.file ||
      asset.provider ||
      asset.kind === "text" ||
      asset.kind === "image"
    )
      return;
    const source = sourceId ?? asset.id;
    const cursor = decoderCursorKey(source, consumerId);
    if (this.#decoders.has(cursor) || this.#prepared.has(cursor)) return;
    if (this.#fallbacks.get(source)?.permanent) return;
    const decoder = this.#takeCursor(cursor, source, asset, consumerId);
    this.#prepared.set(cursor, { decoder, frame: this.#frame });
    const before = decoder.preparing;
    const decode = async (): Promise<void> => {
      await before;
      try {
        decoder.video ??= await (decoder.opening ??= this.#openVideo(decoder));
        const decoded = await decoder.video.refill({
          sourceId: asset.id,
          mediaTimeTicks: BigInt(Math.round(seconds * TICKS_PER_SECOND)),
          reason: "prefetch",
          generation: 0,
        });
        decoded.frame.close();
        decoded.following?.frame.close();
      } catch {
        // The consumer's own first read opens it again, and falls back as any read does.
        closeOpened(decoder);
      }
    };
    const preparing: Promise<void> = decode().finally(() => {
      if (decoder.preparing === preparing) decoder.preparing = null;
    });
    decoder.preparing = preparing;
    while (this.#prepared.size > PREPARED_CURSORS) {
      const [oldest, entry] = this.#prepared.entries().next().value ?? [];
      if (oldest === undefined || !entry) break;
      this.#prepared.delete(oldest);
      void closeDecoder(entry.decoder);
    }
    this.#trimSpare();
  };

  /**
   * Opens the container of a network video file before any document reads it, as its import
   * ends: the source that then reads the file decodes its first frame without reading the
   * container. Only a few wait to be taken; the oldest beyond them closes.
   */
  warmFile = (name: string, file: NetworkFile): void => {
    const key = networkFileKey(file);
    if (this.#warmed.has(key)) return;
    const reader = file.playbackReader();
    const input = new MediabunnyVideoInput(reader);
    // A container that fails to open here opens again, and fails as it does, for the source that reads it.
    input.track(name).catch(() => {});
    this.#warmed.set(key, { input, reader });
    while (this.#warmed.size > WARM_FILES) {
      const [oldest, entry] = this.#warmed.entries().next().value ?? [];
      if (oldest === undefined || !entry) break;
      this.#warmed.delete(oldest);
      entry.input.dispose();
    }
  };

  /** The container `decoder`'s source reads, opened once for all its cursors. */
  #inputOf(decoder: DecoderCursor): MediabunnyVideoInput {
    const { sourceId, asset } = decoder;
    const known = this.#inputs.get(sourceId);
    if (known?.asset === asset && !known.input.disposed) return known.input;
    // The source reads other media now; cursors still open on the old input keep it until they close.
    known?.input.dispose();
    if (asset.file instanceof NetworkFile) {
      const key = networkFileKey(asset.file);
      const warm = this.#warmed.get(key);
      if (warm && !warm.input.disposed) {
        this.#warmed.delete(key);
        this.#inputs.set(sourceId, { asset, ...warm });
        return warm.input;
      }
    }
    // A network file is read ahead of the decoders, so they play and seek within bytes already here.
    const reader =
      asset.file instanceof NetworkFile ? asset.file.playbackReader() : null;
    const input = new MediabunnyVideoInput(
      reader ?? (asset.file as MediabunnyInput),
    );
    this.#inputs.set(sourceId, { asset, input, reader });
    return input;
  }

  /** Opens `decoder`'s source; the network reader under it reads ahead from then on. */
  async #openVideo(decoder: DecoderCursor): Promise<MediabunnyVideoDecoder> {
    const opened = await this.#openDecoder(decoder);
    // The container is read: what the reader reads from now on is the decoders'.
    this.#inputs.get(decoder.sourceId)?.reader?.play();
    return opened;
  }

  /**
   * Opens `decoder`'s source per `videoDecode`. A source with no software decoder opens as
   * `"auto"` for good and is reported once in `decodeFallbacks`.
   */
  async #openDecoder(decoder: DecoderCursor): Promise<MediabunnyVideoDecoder> {
    const { asset } = decoder;
    const file = this.#inputOf(decoder);
    if (this.videoDecode !== "software" || decoder.softwareUnavailable)
      return MediabunnyVideoDecoder.open(asset.id, file);
    try {
      return await MediabunnyVideoDecoder.open(asset.id, file, {
        hardwareAcceleration: "prefer-software",
      });
    } catch (error) {
      if (errorCodeOf(error) !== "software_decode_unavailable") throw error;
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
      return MediabunnyVideoDecoder.open(asset.id, file);
    }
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
  ): Promise<SourceVideoFrameResult> {
    if (!asset.file)
      throw new Error(`${asset.id} has no file to decode in software`);
    const primary = decoderCursorKey(sourceId, consumerId);
    const cursor = `${primary}\u0000software`;
    let decoder = this.#decoders.get(cursor);
    if (decoder && decoder.asset !== asset) {
      await closeDecoder(decoder);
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
    }
    try {
      decoder.video ??= await (decoder.opening ??= MediabunnyVideoDecoder.open(
        asset.id,
        this.#inputOf(decoder),
        { hardwareAcceleration: "prefer-software" },
      ));
      const decoded = await decoder.video.refill({
        sourceId: asset.id,
        mediaTimeTicks: BigInt(Math.round(seconds * TICKS_PER_SECOND)),
        reason: "prefetch",
        generation: 0,
        ...(following ? { following: true } : {}),
      });
      const source = (frame: VideoFrame): SourceVideoFrameResult => ({
        kind: "video-frame",
        frame,
        rotation: decoded.rotationDegrees ?? 0,
        mirror: decoded.mirror ?? false,
        chromaSiting: decoded.chromaSiting,
        physicalTimeMicroseconds: frame.timestamp,
      });
      if (!following) return source(decoded.frame);
      const after = decoded.following ?? null;
      return {
        ...source(decoded.frame),
        following: after === null ? null : source(after.frame),
      };
    } catch (error) {
      closeOpened(decoder);
      throw error;
    }
  }

  /** Records an element-seek fallback for `decoder`; `permanent` covers its later frames too. */
  #fallBack(decoder: DecoderCursor, error: unknown, permanent: boolean): null {
    if (permanent) decoder.failed = true;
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
  ): Promise<HTMLVideoElement> {
    if (!asset.video)
      throw Object.assign(
        new Error(
          asset.video === null
            ? `${asset.id} has no media element to seek (the browser's media pipeline could not open it)`
            : `No worker decoder for ${asset.id}; use the main-thread media fallback`,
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
        await loadedOrFailed(video);
      } catch (error) {
        // A broken element would cost every later frame the seek timeout; the next one tries anew.
        if (this.#seekVideos.get(cursor) === fallback)
          this.#seekVideos.delete(cursor);
        unloadVideo(video);
        throw error;
      }
    }
    const { video } = fallback;
    const duration = Number.isFinite(video.duration)
      ? video.duration
      : asset.duration || 1;
    await seekVideoFrame(
      video,
      Math.min(Math.max(0, seconds), Math.max(0, duration - 1e-3)),
    );
    return video;
  }

  /**
   * Keeps decoder sessions to the consumers the current frame needs. A cursor whose consumer left
   * stays open, idle, for the next consumer of its source (`IDLE_CURSORS_PER_SOURCE`).
   */
  retainConsumers = (liveConsumerIds: ReadonlySet<string>): void => {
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
  };

  /**
   * Drops decoders, extension sources and rasters for source IDs not in `liveIds`. The engine calls
   * it before each frame reads its sources.
   */
  async release(liveIds: ReadonlySet<string>): Promise<void> {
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
      await closeDecoder(decoder);
      this.#decoders.delete(cursor);
    }
    // A prepared cursor its consumer never read (playback stopped or jumped) waits as an idle one.
    for (const [cursor, prepared] of this.#prepared) {
      if (
        liveIds.has(prepared.decoder.sourceId) &&
        prepared.frame >= this.#frame - PREPARED_FRAMES
      )
        continue;
      this.#prepared.delete(cursor);
      if (liveIds.has(prepared.decoder.sourceId)) this.#park(prepared.decoder);
      else await closeDecoder(prepared.decoder);
    }
    for (const [sourceId, idle] of this.#idle) {
      if (liveIds.has(sourceId)) continue;
      this.#idle.delete(sourceId);
      for (const decoder of idle) await closeDecoder(decoder);
    }
    for (const [sourceId, { input }] of this.#inputs) {
      if (liveIds.has(sourceId)) continue;
      this.#inputs.delete(sourceId);
      input.dispose();
    }
    for (const [cursor, fallback] of this.#seekVideos) {
      if (liveIds.has(fallback.sourceId)) continue;
      unloadVideo(fallback.video);
      this.#seekVideos.delete(cursor);
    }
    for (const [id, entry] of this.#rasters)
      if (!liveIds.has(id)) this.#dropRaster(id, entry);
    this.#evictRasters();
  }

  async dispose(): Promise<void> {
    await this.release(new Set());
    for (const { input } of this.#warmed.values()) input.dispose();
    this.#warmed.clear();
  }
}

function errorNameOf(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null || !("name" in error))
    return undefined;
  const name = (error as { name?: unknown }).name;
  return typeof name === "string" ? name : undefined;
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
  return (raster instanceof Uint8ClampedArray ? raster : raster.pixels)
    .byteLength;
}

/** Closes a cursor's decoder, including one still opening. */
async function closeDecoder(decoder: DecoderCursor): Promise<void> {
  const video =
    decoder.video ?? (await decoder.opening?.catch(() => null)) ?? null;
  video?.close();
  decoder.video = null;
  decoder.opening = null;
}

/** Closes a cursor's opened decoder so its next read opens another. */
function closeOpened(decoder: DecoderCursor): void {
  decoder.video?.close();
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
): Promise<OpenedProviderHandle> {
  const retryable = (error: unknown): Error => {
    const failure = error instanceof Error ? error : new Error(String(error));
    retryableOpen.add(failure);
    return failure;
  };
  const read: ResourceReader = async (locator) => {
    const file = asset.frameFiles?.get(locator);
    if (!file) throw new Error(`${asset.id} has no file for frame ${locator}`);
    try {
      return new Uint8Array(await file.arrayBuffer());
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
      ? new Uint8Array(await asset.file.arrayBuffer())
      : undefined;
  } catch (error) {
    throw retryable(error);
  }
  const source = await extensions.withResources(
    read,
    () => extensions.openNeeds(provider),
    () => {
      // One module serves preview and export sources whose fonts may differ, so set them in the
      // same task as the open.
      if (fonts) extensions.setFonts(fonts.map((font) => font.bytes));
      return extensions.open(provider, own);
    },
  );
  return { source, extensions, read };
}
