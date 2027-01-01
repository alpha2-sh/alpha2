// Media library: import, probe, and keep browser-side resources for each source. The engine only
// learns that a source exists (`browser://<id>`); this module answers its per-frame requests.

import {
  codecName,
  colorMetadataFromVideoColorSpace,
  DecodeUnavailableError,
  decodeRefusalMessage,
  pictureDetails,
  PlanarDecodeUnavailableError,
} from "alpha2/hdr-frames";
import type { TrackDecodeFacts } from "alpha2/hdr-frames";
import { raceAbort } from "alpha2/abort";
import type { AudioStreamFacts } from "alpha2/assets";
import {
  INPUT_FORMATS,
  AudioTrackSink,
  defaultAudioTrack,
  defaultVideoTrack,
  MediabunnyVideoDecoder,
  probeAudioSource,
  probeAudioStreams,
  probePlanarDecode,
  readSoundEdits,
  removedEncoderDelay,
  videoDecodeRefusal,
  videoTrackFacts,
} from "alpha2/mediabunny";
import { TICKS_PER_SECOND } from "alpha2/project";
import type { ColorMetadata } from "alpha2/project";
import { OffscreenTextRasterizer, type TextBreaksBinding } from "alpha2/text";
import type { BrowserTextTexture } from "alpha2/text";
import { Input } from "mediabunny";
import type { InputVideoTrack } from "mediabunny";
import { isRangeFile, mediaSource } from "./range-file.js";
import {
  loadedOrFailed,
  seekVideoFrame,
  unloadVideo,
} from "./preview-utils.js";
import { decodeStill } from "./still.js";
import {
  DEFAULT_THUMBNAIL_WIDTH,
  resolveThumbnailWidth,
  thumbnailSize,
} from "./thumbnail.js";
import { readUserText } from "./text.js";
import { EditorError } from "../../core/document.js";
import { TEXT_DEFAULTS } from "../../core/text.js";
import { displaySize } from "./fingerprint.js";
import type { SoundShape } from "./sound-shape.js";
import { engineLoader, mediaSpanTicks } from "./media-end.js";
import type { RangeFile, ThumbnailOption } from "../types.js";

const uid = (prefix: string): string => `${prefix}-${crypto.randomUUID()}`;

/** A title's style where its authoring leaves a field out (`TEXT_DEFAULTS`, exported from core). */
const DEFAULT_TEXT = TEXT_DEFAULTS;

export type MediaFile = File | RangeFile;

export type HdrWithoutPlanesPolicy = "refuse" | "preview-degraded";

export interface ThumbnailCanvas extends HTMLCanvasElement {
  dataUrl: string;
}

export interface TextStyle {
  content: string;
  fontSize: number;
  fontFamily: string;
  color: string;
  align: CanvasTextAlign;
  maxWidth: number;
  lineHeight: number;
}

export interface VideoTrackProbe {
  colorMetadata: ColorMetadata | null;
  width: number;
  height: number;
  frameRate: number;
  alpha: boolean;
  decodable: boolean;
  facts: TrackDecodeFacts;
}

export interface VideoProbe {
  video: VideoTrackProbe | null;
  hasAudio: boolean;
  audioDecodable: boolean;
  audioDecodeFacts?: TrackDecodeFacts;
  decodedAudio?: SoundShape;
  audioStreams?: AudioStreamFacts[];
}

export interface ImageAsset {
  id: string;
  kind: "image";
  name: string;
  locator: string;
  file: MediaFile;
  width: number;
  height: number;
  duration: number;
  fit: "contain";
  thumbnail: ThumbnailCanvas | null;
}

export interface VideoAsset {
  id: string;
  kind: "video";
  name: string;
  locator: string;
  file: MediaFile;
  url: string;
  video: HTMLVideoElement | null;
  width: number;
  height: number;
  frameRate: number;
  start: number;
  duration: number;
  hasAudio: boolean;
  audioDecodable: boolean;
  audioDecodeFacts?: TrackDecodeFacts;
  decodedAudio?: SoundShape;
  audioStreams?: AudioStreamFacts[];
  alpha: boolean;
  colorMetadata: ColorMetadata | null;
  planarDecode: "available" | "unavailable";
  fit: "contain";
  thumbnail: ThumbnailCanvas | null;
  peaks: Float32Array | null;
}

export interface AudioAsset {
  id: string;
  kind: "audio";
  name: string;
  locator?: string;
  file?: MediaFile;
  start: number;
  duration: number;
  hasAudio: boolean;
  audioDecodable?: boolean;
  audioDecodeFacts?: TrackDecodeFacts;
  decodedAudio?: SoundShape;
  audioStreams?: AudioStreamFacts[];
  audioBuffer?: AudioBuffer;
  peaks: Float32Array | null;
  thumbnail: ThumbnailCanvas | null;
}

export interface TextAsset {
  id: string;
  kind: "text";
  name: string;
  text: TextStyle;
  duration: number;
  fit: "native";
  raster: BrowserTextTexture | null;
  width?: number;
  height?: number;
  thumbnail: ThumbnailCanvas | null;
}

export interface Lut3dAsset {
  id: string;
  kind: "lut3d";
  name: string;
  locator: string;
  file: MediaFile;
  text: string;
}

export interface ProjectManifestEntry {
  id: string;
  kind: string;
  name: string;
  locator: string;
  type: string;
  size: number | null;
  lastModified: number | null;
  width: number | null;
  height: number | null;
  frameRate: number | null;
  duration: number;
  hasAudio: boolean;
  fit: "native" | "contain" | null;
  colorMetadata: ColorMetadata | null;
  text: TextStyle | null;
}

export type LibraryAsset =
  ImageAsset | VideoAsset | AudioAsset | TextAsset | Lut3dAsset;

export interface AudioDecoding {
  decodable: boolean;
  facts: TrackDecodeFacts | null;
  decoded: SoundShape | null;
}

export interface AssetLibraryOptions {
  hdrWithoutPlanes?: HdrWithoutPlanesPolicy;
  wasmUrl?: string | URL;
  /** The engine's line breaks (`alpha2/wasm`), which text needs; other assets do not. */
  textBreaks?: TextBreaksBinding;
}

export interface StreamPeaksOptions {
  signal?: AbortSignal;
  wasmUrl?: string | URL;
  bucketsPerSecond?: number;
  maxBuckets?: number;
}

interface ThumbnailOrientation {
  rotation: number;
  mirror: boolean;
}

export class AssetLibrary {
  #assets = new Map<string, LibraryAsset>();
  #hdrWithoutPlanes: HdrWithoutPlanesPolicy;
  #wasmUrl?: string | URL;
  #urls: string[] = [];
  #textBreaks?: TextBreaksBinding;
  #rasterizer: OffscreenTextRasterizer | null = null;
  #textVersion = 1n;

  /**
   * `hdrWithoutPlanes` handles HDR video this browser decodes only to frames without planes and has
   * no software decoder for: `"refuse"` (the default) refuses its import with `unsupported_media`;
   * `"preview-degraded"` imports it with `planarDecode: "unavailable"` for a tone-mapped preview
   * that the bridge refuses to export.
   */
  constructor({
    hdrWithoutPlanes = "refuse",
    wasmUrl,
    textBreaks,
  }: AssetLibraryOptions = {}) {
    if (
      hdrWithoutPlanes !== "refuse" &&
      hdrWithoutPlanes !== "preview-degraded"
    )
      throw new RangeError(
        'hdrWithoutPlanes must be "refuse" or "preview-degraded"',
      );
    this.#hdrWithoutPlanes = hdrWithoutPlanes;
    this.#wasmUrl = wasmUrl;
    this.#textBreaks = textBreaks;
  }

  get map(): Map<string, LibraryAsset> {
    return this.#assets;
  }

  get all(): LibraryAsset[] {
    return [...this.#assets.values()];
  }

  get(id: string): LibraryAsset | null {
    return this.#assets.get(id) ?? null;
  }

  /** Metadata persisted in an editor project. Media bytes stay in local files. */
  projectManifest(): ProjectManifestEntry[] {
    return this.all.map((asset) => {
      const file = "file" in asset ? asset.file : undefined;
      const locator =
        ("locator" in asset ? asset.locator : undefined) ??
        localLocator(file, asset.name);
      const width = "width" in asset ? (asset.width ?? null) : null;
      const height = "height" in asset ? (asset.height ?? null) : null;
      const frameRate = "frameRate" in asset ? (asset.frameRate ?? null) : null;
      const duration = "duration" in asset ? asset.duration : 0;
      const hasAudio = Boolean(
        ("hasAudio" in asset ? asset.hasAudio : undefined) ??
        ("audioBuffer" in asset ? asset.audioBuffer : undefined),
      );
      const fit = "fit" in asset ? (asset.fit ?? null) : null;
      const colorMetadata =
        "colorMetadata" in asset ? (asset.colorMetadata ?? null) : null;
      const text = asset.kind === "text" ? structuredClone(asset.text) : null;
      return {
        id: asset.id,
        kind: asset.kind,
        name: asset.name,
        locator,
        type: file?.type ?? "",
        size: file?.size ?? null,
        lastModified: file?.lastModified ?? null,
        width,
        height,
        frameRate,
        duration,
        hasAudio,
        fit,
        colorMetadata,
        text,
      };
    });
  }

  /** Imports a non-media resource consumed by an engine effect. */
  async importEffectResource(
    file: MediaFile,
    kind: string,
  ): Promise<Lut3dAsset> {
    if (kind !== "lut3d" || !file.name.toLowerCase().endsWith(".cube")) {
      throw new Error("this effect slot requires a .cube 3D LUT file");
    }
    const asset: Lut3dAsset = {
      id: uid("fxr"),
      kind,
      name: file.name,
      locator: localLocator(file, file.name),
      file,
      text: await readUserText(file as Blob & { name?: string }),
    };
    this.#assets.set(asset.id, asset);
    return asset;
  }

  /**
   * Imports one browser file as an image, video or audio asset. Rejects with an `EditorError`:
   * `unsupported_media` for a file that is none of those or a video this browser decodes none of
   * (its `cause` a `DecodeUnavailableError` with the track's `facts`), `unreadable_media` when this
   * browser cannot read it (with the decoder's or demuxer's reason as message and `cause`), or with
   * `signal`'s reason once it aborts a decode. `thumbnail: false` imports with `thumbnail: null`
   * and decodes none of a video's pictures, so a video is then taken on the probe's word that this
   * browser decodes it. Another `thumbnail` than a `ThumbnailOption`
   * rejects with `invalid_thumbnail`.
   */
  async importFile(
    file: MediaFile,
    {
      signal,
      thumbnail,
    }: { signal?: AbortSignal; thumbnail?: ThumbnailOption } = {},
  ): Promise<ImageAsset | VideoAsset | AudioAsset> {
    const thumbnailWidth = resolveThumbnailWidth(thumbnail);
    const kind = mediaKindForFile(file);
    if (!kind)
      throw new EditorError(
        "unsupported_media",
        `Cannot import ${file.name}: not an image, video or audio file`,
        "import",
      );
    let as: "image" | "video" | "audio" = kind;
    let probe: VideoProbe | null = null;
    try {
      // Probe the container first: browsers type by extension, so an audio-only .webm is `video/*`.
      if (kind === "video")
        probe = await probeVideo(file, this.#wasmUrl, signal);
      signal?.throwIfAborted();
      if (probe && !probe.video && probe.hasAudio) as = "audio";
      if (as === "image") return await this.#importImage(file, thumbnailWidth);
      if (as === "video")
        return await this.#importVideo(file, probe, signal, thumbnailWidth);
      return await this.#importAudio(file);
    } catch (error) {
      if (signal?.aborted) throw signal.reason;
      if (error instanceof EditorError) throw error;
      const facts = probe?.video?.facts;
      const refused =
        as === "video" &&
        facts &&
        probe?.video &&
        !probe.video.decodable &&
        undecodable(error)
          ? new DecodeUnavailableError(
              decodeRefusalMessage(file.name, facts),
              facts,
              { cause: error },
            )
          : null;
      throw new EditorError(
        refused ? "unsupported_media" : "unreadable_media",
        `Cannot read ${file.name} as ${as}: ${importFailureReason(error, as, facts)}`,
        "import",
        undefined,
        true,
        { cause: refused ?? error },
      );
    }
  }

  /** A still keeps its file, size and thumbnail; `SourcePixels` decodes it again per frame. */
  async #importImage(
    file: MediaFile,
    thumbnailWidth: number | null,
  ): Promise<ImageAsset> {
    const bitmap = await decodeStill(file, engineLoader(this.#wasmUrl));
    let width: number;
    let height: number;
    let thumbnail: ThumbnailCanvas | null = null;
    try {
      ({ width, height } = bitmap);
      if (thumbnailWidth !== null)
        thumbnail = thumbnailFrom(bitmap, width, height, thumbnailWidth);
    } finally {
      bitmap.close();
    }
    const asset: ImageAsset = {
      id: uid("src"),
      kind: "image",
      name: file.name,
      locator: localLocator(file, file.name),
      file,
      width,
      height,
      duration: 0,
      fit: "contain",
      thumbnail,
    };
    this.#assets.set(asset.id, asset);
    return asset;
  }

  /**
   * `"available"` when this browser hands `file`'s HDR frames over as planes, `"unavailable"` when
   * it decodes them only without planes and the library previews such tracks degraded. Rejects with
   * `unsupported_media` otherwise.
   */
  async #planarDecode(
    file: MediaFile,
    probe: VideoProbe | null,
  ): Promise<"available" | "unavailable"> {
    if (!probe?.video?.colorMetadata) return "available";
    try {
      await probePlanarDecode(file, {
        declared: probe.video.colorMetadata,
      });
      return "available";
    } catch (error) {
      // Only a track the browser can decode (to frames without planes) can preview degraded.
      if (
        error instanceof PlanarDecodeUnavailableError &&
        error.facts.softwareDecoder !== undefined &&
        this.#hdrWithoutPlanes === "preview-degraded"
      )
        return "unavailable";
      if (
        error instanceof PlanarDecodeUnavailableError ||
        error instanceof DecodeUnavailableError
      )
        throw new EditorError(
          "unsupported_media",
          decodeRefusalMessage(file.name, error.facts),
          "import",
          undefined,
          true,
          { cause: error },
        );
      throw error;
    }
  }

  /**
   * `probe` is null when the container was unreadable; a file with no picture is refused. The media
   * element of a video WebCodecs decodes fetches nothing until a fallback loads it.
   */
  async #importVideo(
    file: MediaFile,
    probe: VideoProbe | null,
    signal: AbortSignal | undefined,
    thumbnailWidth: number | null,
  ): Promise<VideoAsset> {
    if (probe && !probe.video)
      throw new Error("the file has neither a picture nor sound");
    const facts = probe?.video?.facts;
    if (facts?.changesSettings) {
      const message = decodeRefusalMessage(file.name, facts);
      throw new EditorError(
        "unsupported_media",
        message,
        "import",
        undefined,
        true,
        { cause: new DecodeUnavailableError(message, facts) },
      );
    }
    // An HDR source must reach the engine as planes, which some browsers never hand over (opaque
    // hardware frames and no software decoder). Refuse it here by name rather than at its first
    // frame, unless the library takes it for a degraded preview.
    const planarDecode = await this.#planarDecode(file, probe);
    const rangeFile = asRangeFile(file);
    const url = rangeFile ? rangeFile.url : URL.createObjectURL(file as Blob);
    if (!rangeFile) this.#urls.push(url);
    const decodable = probe?.video?.decodable === true;
    const video = document.createElement("video");
    if (rangeFile) video.crossOrigin = "anonymous";
    Object.assign(video, {
      muted: true,
      playsInline: true,
      preload: decodable ? "none" : "auto",
      loop: false,
    });
    video.src = url;
    if (!decodable) await loadElement(video, signal);
    if (!probe && !video.videoWidth)
      throw new Error("the browser found no picture in it");
    const read = probe?.video ?? {
      width: video.videoWidth,
      height: video.videoHeight,
      frameRate: 30,
      alpha: false,
      colorMetadata: null,
    };
    // A chunked WebM (MediaRecorder timeslice) has no Duration and the element reports +Infinity.
    const { start, duration } =
      !decodable && Number.isFinite(video.duration)
        ? { start: 0, duration: video.duration }
        : await containerSpan(file, this.#wasmUrl);
    const asset: VideoAsset = {
      id: uid("src"),
      kind: "video",
      name: file.name,
      locator: localLocator(file, file.name),
      file,
      url,
      video,
      width: read.width,
      height: read.height,
      frameRate: read.frameRate,
      start,
      duration,
      // Having audio is a document fact; whether this browser decodes it is a session fact.
      hasAudio: probe?.hasAudio ?? false,
      audioDecodable: probe?.audioDecodable ?? false,
      ...(probe?.audioDecodeFacts
        ? { audioDecodeFacts: probe.audioDecodeFacts }
        : {}),
      ...(probe?.decodedAudio ? { decodedAudio: probe.decodedAudio } : {}),
      ...(probe?.audioStreams ? { audioStreams: probe.audioStreams } : {}),
      alpha: read.alpha,
      colorMetadata: read.colorMetadata,
      // Whether this browser hands frames over as planes (a session fact). "unavailable" previews
      // degraded and is never exported here.
      planarDecode,
      fit: "contain",
      thumbnail: null,
      peaks: null,
    };
    if (thumbnailWidth !== null)
      asset.thumbnail = decodable
        ? await decodedOrElementThumbnail(
            asset,
            video,
            thumbnailWidth,
            this.#wasmUrl,
            signal,
          )
        : await videoThumbnail(
            file.name,
            video,
            read.width,
            read.height,
            thumbnailWidth,
          );
    this.#assets.set(asset.id, asset);
    return asset;
  }

  async #importAudio(file: MediaFile): Promise<AudioAsset> {
    const { start, duration, decodable, facts, decoded } = await probeAudio(
      file,
      this.#wasmUrl,
    );
    const audioStreams = await audioStreamsOf(file, this.#wasmUrl);
    const asset: AudioAsset = {
      id: uid("src"),
      kind: "audio",
      name: file.name,
      locator: localLocator(file, file.name),
      file,
      start,
      duration,
      hasAudio: true,
      audioDecodable: decodable,
      ...(facts ? { audioDecodeFacts: facts } : {}),
      ...(decoded ? { decodedAudio: decoded } : {}),
      ...(audioStreams ? { audioStreams } : {}),
      peaks: null,
      thumbnail: null,
    };
    this.#assets.set(asset.id, asset);
    return asset;
  }

  /** Creates a text source rasterized by the packaged `OffscreenTextRasterizer`. */
  createText(
    style: Partial<TextStyle> = {},
    { id = uid("src") }: { id?: string } = {},
  ): TextAsset {
    const text: TextStyle = { ...DEFAULT_TEXT, ...style };
    const asset: TextAsset = {
      id,
      kind: "text",
      name: text.content.split("\n")[0].slice(0, 28) || "Text",
      text,
      duration: 0,
      fit: "native",
      raster: null,
      thumbnail: null,
    };
    this.#assets.set(asset.id, asset);
    this.rasterizeText(asset, text);
    return asset;
  }

  rasterizeText(asset: TextAsset, text: Partial<TextStyle>): TextAsset {
    asset.text = { ...asset.text, ...text };
    asset.name = asset.text.content.split("\n")[0].slice(0, 28) || "Text";
    this.#textVersion += 1n;
    if (this.#rasterizer === null) {
      if (this.#textBreaks === undefined)
        throw new Error("Rasterizing text needs the textBreaks option");
      this.#rasterizer = new OffscreenTextRasterizer(this.#textBreaks);
    }
    const raster = this.#rasterizer.rasterize({
      text: asset.text.content || " ",
      contentVersion: this.#textVersion,
      fontFamilies: asset.text.fontFamily
        .split(",")
        .map((family) => family.trim()),
      fontSize: Math.max(4, asset.text.fontSize),
      maxWidth: asset.text.maxWidth > 0 ? asset.text.maxWidth : undefined,
      lineHeight: asset.text.lineHeight,
      align: asset.text.align,
      color: asset.text.color,
    });
    asset.raster = raster;
    asset.width = raster.texture.width;
    asset.height = raster.texture.height;
    const settled = {
      enumerable: true,
      configurable: true,
      writable: true,
    };
    Object.defineProperty(asset, "thumbnail", {
      enumerable: true,
      configurable: true,
      get: () => {
        const value = textThumbnail(raster);
        Object.defineProperty(asset, "thumbnail", { ...settled, value });
        return value;
      },
      set: (value: TextAsset["thumbnail"]) => {
        Object.defineProperty(asset, "thumbnail", { ...settled, value });
      },
    });
    return asset;
  }

  dispose(): void {
    this.clear();
    this.#rasterizer?.close();
  }

  clear(): void {
    for (const url of this.#urls) URL.revokeObjectURL(url);
    this.#urls = [];
    this.#assets.clear();
  }
}

function asRangeFile(file: MediaFile): RangeFile | null {
  return isRangeFile(file) ? file : null;
}

function webkitPathOf(file: MediaFile | undefined): string {
  return file && "webkitRelativePath" in file ? file.webkitRelativePath : "";
}

function localLocator(file: MediaFile | undefined, fallback: string): string {
  return webkitPathOf(file) || file?.name || fallback || "";
}

function mediaKindForFile(file: MediaFile): "image" | "video" | "audio" | null {
  if (file.type.startsWith("image/")) return "image";
  if (file.type.startsWith("video/")) return "video";
  if (file.type.startsWith("audio/")) return "audio";
  const extension = file.name.toLowerCase().split(".").at(-1) ?? "";
  if (["png", "jpg", "jpeg", "webp", "gif", "avif"].includes(extension))
    return "image";
  if (["mp4", "webm", "mov", "mkv"].includes(extension)) return "video";
  if (["mp3", "m4a", "wav", "ogg", "flac", "aac"].includes(extension))
    return "audio";
  return null;
}

async function loadElement(
  video: HTMLVideoElement,
  signal: AbortSignal | undefined,
): Promise<void> {
  try {
    await loadedOrFailed(video, { signal });
  } catch (error) {
    unloadVideo(video);
    throw error;
  }
}

async function allRead<T extends readonly Promise<unknown>[] | []>(
  reads: T,
): Promise<{ -readonly [K in keyof T]: Awaited<T[K]> }> {
  await Promise.allSettled(reads);
  return Promise.all(reads);
}

/**
 * What a video container holds, read by the demuxer: its picture (`video`: size, frame rate, HDR
 * declaration, and whether WebCodecs decodes it, or null without a video track) and whether it
 * has audio. Null when the demuxer cannot read the container. Rejects with `signal`'s reason once
 * it aborts.
 */
export async function probeVideo(
  file: MediaFile,
  wasmUrl?: string | URL,
  signal?: AbortSignal,
): Promise<VideoProbe | null> {
  try {
    return await raceAbort(readVideoProbe(file, wasmUrl), signal);
  } catch (error) {
    if (signal?.aborted) throw signal.reason;
    console.warn("probe fell back to HTMLVideoElement metadata", error);
    return null;
  }
}

async function readVideoProbe(
  file: MediaFile,
  wasmUrl: string | URL | undefined,
): Promise<VideoProbe> {
  const input = new Input({
    source: mediaSource(file),
    formats: INPUT_FORMATS,
  });
  try {
    const track = await defaultVideoTrack(input);
    const audio = await defaultAudioTrack(input);
    const [video, audioDecode, audioStreams] = await allRead([
      track ? readVideoTrack(file, track, wasmUrl) : Promise.resolve(null),
      audio ? audioDecoding(file, wasmUrl) : Promise.resolve(null),
      audio
        ? audioStreamsOf(file, wasmUrl)
        : Promise.resolve<AudioStreamFacts[]>([]),
    ]);
    return {
      video,
      hasAudio: audio !== null,
      audioDecodable: audioDecode?.decodable ?? false,
      ...(audioDecode?.facts ? { audioDecodeFacts: audioDecode.facts } : {}),
      ...(audioDecode?.decoded ? { decodedAudio: audioDecode.decoded } : {}),
      ...(audioStreams ? { audioStreams } : {}),
    };
  } finally {
    input.dispose();
  }
}

async function audioStreamsOf(
  file: MediaFile,
  wasmUrl: string | URL | undefined,
): Promise<AudioStreamFacts[] | null> {
  const binding = await engineLoader(wasmUrl)();
  return probeAudioStreams(file, binding).catch(() => null);
}

async function readVideoTrack(
  file: MediaFile,
  track: InputVideoTrack,
  wasmUrl: string | URL | undefined,
): Promise<VideoTrackProbe> {
  const binding = await engineLoader(wasmUrl)();
  const [stats, space, shown, alpha, refusal, facts] = await allRead([
    track.computePacketStats(120).catch(() => null),
    track.getColorSpace().catch(() => null),
    displaySize(file, track, binding),
    track.canBeTransparent(),
    videoDecodeRefusal(file, track).catch(() => videoTrackFacts(track)),
    videoTrackFacts(track),
  ]);
  const transfer = space?.transfer as string | null | undefined;
  return {
    colorMetadata:
      transfer === "pq" || transfer === "hlg"
        ? colorMetadataFromVideoColorSpace(space)
        : null,
    width: shown.width,
    height: shown.height,
    frameRate: stats?.averagePacketRate ?? 30,
    // mediabunny answers `undefined` for a Matroska track without an alpha mode.
    alpha: alpha === true,
    decodable: refusal === undefined,
    facts: refusal ?? facts,
  };
}

/** `MediaError` codes: the source is in a format the element does not read, or did not decode. */
const MEDIA_ERR_DECODE = 3;
const MEDIA_ERR_SRC_NOT_SUPPORTED = 4;

function errorCodeOf(error: unknown): number | undefined {
  if (typeof error !== "object" || error === null || !("code" in error))
    return undefined;
  const code = (error as { code?: unknown }).code;
  return typeof code === "number" ? code : undefined;
}

function mediaOrBrowserError(error: unknown): boolean {
  return (
    (typeof DOMException !== "undefined" && error instanceof DOMException) ||
    (!(error instanceof Error) && errorCodeOf(error) !== undefined)
  );
}

function undecodable(error: unknown): boolean {
  if (!mediaOrBrowserError(error)) return false;
  const code = errorCodeOf(error);
  return (
    (typeof DOMException !== "undefined" && error instanceof DOMException) ||
    code === MEDIA_ERR_DECODE ||
    code === MEDIA_ERR_SRC_NOT_SUPPORTED
  );
}

/**
 * Why an import failed, in this editor's words. Browser error text (`MediaError`, decoder
 * `DOMException`) exposes engine internals, so it is never shown and stays the error's cause.
 * `facts` describe the video track when the probe read one.
 */
function importFailureReason(
  error: unknown,
  kind: string,
  facts?: TrackDecodeFacts | null,
): string {
  if (!mediaOrBrowserError(error) && error instanceof Error)
    return error.message;
  if (!undecodable(error)) return `this browser could not read the ${kind}`;
  if (kind !== "video" || !facts)
    return `this browser cannot decode this ${kind}`;
  const details = pictureDetails(facts);
  return `this browser cannot decode ${codecName(facts.codec)} video${
    details.length > 0 ? ` (${details.join(", ")})` : ""
  }`;
}

interface MediaSpan {
  readonly start: number;
  readonly duration: number;
}

async function containerSpan(
  file: MediaFile,
  wasmUrl?: string | URL,
): Promise<MediaSpan> {
  const input = new Input({
    source: mediaSource(file),
    formats: INPUT_FORMATS,
  });
  try {
    return await mediaSpan(input, file, wasmUrl);
  } finally {
    input.dispose();
  }
}

async function mediaSpan(
  input: Input,
  file: MediaFile,
  wasmUrl?: string | URL,
): Promise<MediaSpan> {
  const { start, end } = await mediaSpanTicks(
    input,
    file,
    engineLoader(wasmUrl),
  );
  return {
    start: (start ?? 0) / TICKS_PER_SECOND,
    duration: (end ?? 0) / TICKS_PER_SECOND,
  };
}

/**
 * Whether this browser decodes a file's default audio track, using the preview decoder's trial decode
 * (`probeAudioSource`), with the sound it gave, or the refusal facts when not.
 */
export async function audioDecoding(
  file: MediaFile,
  wasmUrl?: string | URL,
): Promise<AudioDecoding> {
  const binding = await engineLoader(wasmUrl)();
  try {
    const { trial } = await probeAudioSource(file.name, file, binding);
    const decoded = { channels: trial.channels, sample_rate: trial.sampleRate };
    return { decodable: true, facts: null, decoded };
  } catch (error) {
    if (error instanceof DecodeUnavailableError)
      return { decodable: false, facts: error.facts, decoded: null };
    throw error;
  }
}

async function probeAudio(
  file: MediaFile,
  wasmUrl?: string | URL,
): Promise<AudioDecoding & MediaSpan> {
  const input = new Input({
    source: mediaSource(file),
    formats: INPUT_FORMATS,
  });
  try {
    const track = await defaultAudioTrack(input);
    if (!track) throw new Error("media has no audio track");
    const decoding = await audioDecoding(file, wasmUrl);
    const span = await mediaSpan(input, file, wasmUrl);
    return { ...span, ...decoding };
  } finally {
    input.dispose();
  }
}

/**
 * Streams a file's default audio track into per-bucket peak magnitudes (`bucketsPerSecond`, capped
 * at `maxBuckets`) with bounded memory. A bucket's peak is its loudest sample in any channel,
 * since decoders order channels differently. `null` without audio.
 */
export async function streamPeaks(
  file: MediaFile,
  {
    signal,
    wasmUrl,
    bucketsPerSecond = 100,
    maxBuckets = 360_000,
  }: StreamPeaksOptions = {},
): Promise<Float32Array | null> {
  const input = new Input({
    source: mediaSource(file, { cache: false }),
    formats: INPUT_FORMATS,
  });
  try {
    const track = await defaultAudioTrack(input);
    if (!track || !(await track.canDecode())) return null;
    const { duration } = await mediaSpan(input, file, wasmUrl);
    if (duration === 0) return null;
    const buckets = Math.max(
      1,
      Math.min(maxBuckets, Math.ceil(duration * bucketsPerSecond)),
    );
    const peaks = new Float32Array(buckets);
    const scale = buckets / duration;
    const removedDelay = await removedEncoderDelay(file, track);
    const packetTimes = await engineLoader(wasmUrl)().catch(() => undefined);
    const edits = await readSoundEdits(file, track);
    const sink = new AudioTrackSink(track, packetTimes, edits);
    let plane = new Float32Array(0);
    for await (const sample of sink.samples()) {
      try {
        signal?.throwIfAborted();
        const frames = sample.numberOfFrames;
        if (plane.length < frames) plane = new Float32Array(frames);
        for (let c = 0; c < sample.numberOfChannels; c++) {
          sample.copyTo(plane, { planeIndex: c, format: "f32-planar" });
          const start = sample.timestamp + removedDelay;
          const step = 1 / sample.sampleRate;
          for (let i = 0; i < frames; i++) {
            const b = Math.floor((start + i * step) * scale);
            if (b < 0 || b >= buckets) continue;
            const v = Math.abs(plane[i]);
            if (v > peaks[b]) peaks[b] = v;
          }
        }
      } finally {
        sample.close();
      }
    }
    return peaks;
  } finally {
    input.dispose();
  }
}

function require2d(canvas: HTMLCanvasElement): CanvasRenderingContext2D {
  const context = canvas.getContext("2d");
  if (!context) throw new Error("2D canvas context unavailable");
  return context;
}

/**
 * A thumbnail at most `maxWidth` wide of `image` shown at `width` x `height`. With `orientation`,
 * `image` is a decoded frame that is mirrored left to right when `mirror` is set, then rotated
 * `rotation` degrees clockwise to show upright.
 */
function thumbnailFrom(
  image: CanvasImageSource,
  width: number,
  height: number,
  maxWidth: number,
  orientation: ThumbnailOrientation | null = null,
): ThumbnailCanvas {
  // Rendered once at import; the timeline re-reads `dataUrl` on every redraw.
  const canvas = Object.assign(
    document.createElement("canvas"),
    thumbnailSize(width, height, maxWidth),
  );
  const context = require2d(canvas);
  if (orientation) {
    const turned = orientation.rotation % 180 !== 0;
    const drawn = turned
      ? { width: canvas.height, height: canvas.width }
      : { width: canvas.width, height: canvas.height };
    context.translate(canvas.width / 2, canvas.height / 2);
    context.rotate((orientation.rotation * Math.PI) / 180);
    if (orientation.mirror) context.scale(-1, 1);
    context.drawImage(
      image,
      -drawn.width / 2,
      -drawn.height / 2,
      drawn.width,
      drawn.height,
    );
  } else context.drawImage(image, 0, 0, canvas.width, canvas.height);
  return Object.assign(canvas, {
    dataUrl: canvas.toDataURL("image/jpeg", 0.72),
  });
}

async function videoThumbnail(
  name: string,
  video: HTMLVideoElement,
  width: number,
  height: number,
  maxWidth: number,
): Promise<ThumbnailCanvas | null> {
  const clone = video.cloneNode(true) as HTMLVideoElement;
  clone.muted = true;
  try {
    await loadedOrFailed(clone);
    await seekVideoFrame(clone, Math.min(0.25 * (clone.duration || 1), 1), {
      source: name,
    });
    return thumbnailFrom(clone, width, height, maxWidth);
  } catch {
    return null;
  } finally {
    clone.removeAttribute("src");
  }
}

async function decodedOrElementThumbnail(
  asset: VideoAsset,
  video: HTMLVideoElement,
  maxWidth: number,
  wasmUrl: string | URL | undefined,
  signal: AbortSignal | undefined,
): Promise<ThumbnailCanvas | null> {
  try {
    return await decodedThumbnail(asset, maxWidth, wasmUrl, signal);
  } catch (error) {
    if (signal?.aborted) throw signal.reason;
    video.preload = "auto";
    try {
      await loadElement(video, signal);
    } catch {
      if (signal?.aborted) throw signal.reason;
      if (error instanceof DecodeUnavailableError)
        throw new EditorError(
          "unsupported_media",
          decodeRefusalMessage(asset.name, error.facts),
          "import",
          undefined,
          true,
          { cause: error },
        );
      throw new Error(
        "the media element could not open it, and decoding it with WebCodecs failed too",
        { cause: error },
      );
    }
    return videoThumbnail(asset.id, video, asset.width, asset.height, maxWidth);
  }
}

/**
 * A thumbnail of a video WebCodecs decodes, from the preview decoder, whose stall limit bounds a
 * decoder that never answers. Rejects when it decodes no picture, or with `signal`'s reason once it
 * aborts.
 */
async function decodedThumbnail(
  asset: VideoAsset,
  maxWidth: number,
  wasmUrl: string | URL | undefined,
  signal?: AbortSignal,
): Promise<ThumbnailCanvas> {
  const decoder = await MediabunnyVideoDecoder.open(
    asset.id,
    asset.file,
    await engineLoader(wasmUrl)(),
  );
  try {
    // Requests before the first frame present that frame, as preview shows it.
    const shown = asset.duration - asset.start;
    const seconds = asset.start + Math.min(0.25 * (shown || 1), 1);
    const { frame, rotationDegrees, mirror } = await decoder.refill(
      {
        sourceId: asset.id,
        mediaTimeTicks: BigInt(Math.round(seconds * TICKS_PER_SECOND)),
        reason: "seek",
        generation: 0,
      },
      signal,
    );
    try {
      return thumbnailFrom(frame, asset.width, asset.height, maxWidth, {
        rotation: rotationDegrees ?? 0,
        mirror: mirror ?? false,
      });
    } finally {
      frame.close();
    }
  } finally {
    decoder.close();
  }
}

function textThumbnail(raster: BrowserTextTexture): ThumbnailCanvas {
  const canvas = Object.assign(
    document.createElement("canvas"),
    thumbnailSize(
      raster.texture.width,
      raster.texture.height,
      DEFAULT_THUMBNAIL_WIDTH,
    ),
  );
  const context = require2d(canvas);
  const source = new ImageData(
    unpremultiply(raster.rgba8),
    raster.texture.width,
    raster.texture.height,
  );
  const staging = new OffscreenCanvas(
    raster.texture.width,
    raster.texture.height,
  );
  const stagingContext = staging.getContext("2d");
  if (!stagingContext)
    throw new Error("2D offscreen canvas context unavailable");
  stagingContext.putImageData(source, 0, 0);
  context.drawImage(staging, 0, 0, canvas.width, canvas.height);
  return Object.assign(canvas, { dataUrl: canvas.toDataURL("image/png") });
}

/** `putImageData` expects straight alpha; the rasterizer emits premultiplied. */
function unpremultiply(
  pixels: Uint8ClampedArray,
): Uint8ClampedArray<ArrayBuffer> {
  const output = new Uint8ClampedArray(pixels.length);
  for (let index = 0; index < pixels.length; index += 4) {
    const alpha = pixels[index + 3];
    const scale = alpha === 0 ? 0 : 255 / alpha;
    output[index] = pixels[index] * scale;
    output[index + 1] = pixels[index + 1] * scale;
    output[index + 2] = pixels[index + 2] * scale;
    output[index + 3] = alpha;
  }
  return output;
}
