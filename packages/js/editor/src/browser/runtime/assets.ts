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
import type { AudioStreamFacts } from "alpha2/assets";
import {
  MediabunnyVideoDecoder,
  probeAudioSource,
  probeAudioStreams,
  probePlanarDecode,
  videoTrackFacts,
} from "alpha2/mediabunny";
import { TICKS_PER_SECOND } from "alpha2/project";
import type { ColorMetadata } from "alpha2/project";
import { OffscreenTextRasterizer } from "alpha2/text";
import type { BrowserTextTexture } from "alpha2/text";
import { ALL_FORMATS, AudioSampleSink, Input } from "mediabunny";
import { isRangeFile, mediaSource } from "./range-file.js";
import { drawGenerator, generatorLabel } from "./generators.js";
import {
  loadedOrFailed,
  seekVideoFrame,
  unloadVideo,
} from "./preview-utils.js";
import { decodeStill } from "./still.js";
import { readUserText } from "./text.js";
import { EditorError } from "../../core/document.js";
import { TEXT_DEFAULTS } from "../../core/text.js";
import { displaySize } from "./fingerprint.js";
import type { RangeFile } from "../types.js";

const uid = (prefix: string): string => `${prefix}-${crypto.randomUUID()}`;

const THUMBNAIL_WIDTH = 168;

export const IMAGE_TYPES = [
  "image/png",
  "image/jpeg",
  "image/webp",
  "image/gif",
  "image/avif",
];
export const VIDEO_TYPES = [
  "video/mp4",
  "video/webm",
  "video/quicktime",
  "video/x-matroska",
];
export const AUDIO_TYPES = [
  "audio/mpeg",
  "audio/mp4",
  "audio/wav",
  "audio/x-wav",
  "audio/ogg",
  "audio/flac",
  "audio/aac",
];
export const ACCEPTED_TYPES = [
  ...VIDEO_TYPES,
  ...IMAGE_TYPES,
  ...AUDIO_TYPES,
].join(",");

/** A title's style where its authoring leaves a field out (`TEXT_DEFAULTS`, exported from core). */
export const DEFAULT_TEXT = TEXT_DEFAULTS;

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

export interface GeneratorSpec {
  kind: string;
  colors: [string, string];
  angle: number;
  radius: number;
  size: { x: number; y: number };
  cornerRadius: number;
  rotation: number;
  fill: boolean;
  stroke: { enabled: boolean; color: string; width: number };
}

export interface VideoTrackProbe {
  colorMetadata: ColorMetadata | null;
  width: number;
  height: number;
  frameRate: number;
  decodable: boolean;
  facts: TrackDecodeFacts;
}

export interface VideoProbe {
  video: VideoTrackProbe | null;
  hasAudio: boolean;
  audioDecodable: boolean;
  audioDecodeFacts?: TrackDecodeFacts;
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
  thumbnail: ThumbnailCanvas;
  missing?: false;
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
  duration: number;
  hasAudio: boolean;
  audioDecodable: boolean;
  audioDecodeFacts?: TrackDecodeFacts;
  audioStreams?: AudioStreamFacts[];
  colorMetadata: ColorMetadata | null;
  planarDecode: "available" | "unavailable";
  fit: "contain";
  thumbnail: ThumbnailCanvas | null;
  peaks: Float32Array | null;
  missing?: false;
}

export interface AudioAsset {
  id: string;
  kind: "audio";
  name: string;
  locator?: string;
  file?: MediaFile;
  generated?: boolean;
  duration: number;
  hasAudio: boolean;
  audioDecodable?: boolean;
  audioDecodeFacts?: TrackDecodeFacts;
  audioStreams?: AudioStreamFacts[];
  audioBuffer?: AudioBuffer;
  peaks: Float32Array | null;
  thumbnail: ThumbnailCanvas | null;
  missing?: false;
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
  missing?: false;
}

export interface GeneratedAsset {
  id: string;
  kind: "generated";
  name: string;
  generator: GeneratorSpec;
  duration: number;
  thumbnail: ThumbnailCanvas | null;
  missing?: false;
}

export interface Lut3dAsset {
  id: string;
  kind: "lut3d";
  name: string;
  locator: string;
  file: MediaFile;
  text: string;
  missing?: false;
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
  generator: GeneratorSpec | null;
}

export interface MissingAsset extends ProjectManifestEntry {
  missing: true;
  thumbnail: null;
  peaks: null;
  audioBuffer: null;
}

export type LibraryAsset =
  | ImageAsset
  | VideoAsset
  | AudioAsset
  | TextAsset
  | GeneratedAsset
  | Lut3dAsset
  | MissingAsset;

export interface AssetLibraryOptions {
  hdrWithoutPlanes?: HdrWithoutPlanesPolicy;
  wasmUrl?: string | URL;
}

export interface ImportFilesResult {
  imported: (ImageAsset | VideoAsset | AudioAsset)[];
  rejected: { name: string; error: unknown }[];
  relinked: string[];
}

export interface StreamPeaksOptions {
  signal?: AbortSignal;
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
  #rasterizer = new OffscreenTextRasterizer();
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
      const type =
        file?.type ?? ("type" in asset ? asset.type : undefined) ?? "";
      const size =
        file?.size ?? ("size" in asset ? asset.size : undefined) ?? null;
      const lastModified =
        file?.lastModified ??
        ("lastModified" in asset ? asset.lastModified : undefined) ??
        null;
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
      const text =
        asset.kind === "text" &&
        "text" in asset &&
        asset.text &&
        typeof asset.text === "object"
          ? structuredClone(asset.text)
          : null;
      const generator =
        asset.kind === "generated" && "generator" in asset && asset.generator
          ? structuredClone(asset.generator)
          : null;
      return {
        id: asset.id,
        kind: asset.kind,
        name: asset.name,
        locator,
        type,
        size,
        lastModified,
        width,
        height,
        frameRate,
        duration,
        hasAudio,
        fit,
        colorMetadata,
        text,
        generator,
      };
    });
  }

  /** Replaces the library with embedded text assets and missing local-file references. */
  restoreProjectManifest(
    manifest: readonly ProjectManifestEntry[],
  ): MissingAsset[] {
    this.clear();
    for (const reference of manifest) {
      if (reference.kind === "text" && reference.text) {
        this.createText(reference.text, { id: reference.id });
        continue;
      }
      if (reference.kind === "generated" && reference.generator) {
        this.createGenerated(reference.generator, {
          id: reference.id,
          name: reference.name,
        });
        continue;
      }
      this.#assets.set(reference.id, {
        ...reference,
        missing: true,
        thumbnail: null,
        peaks: null,
        audioBuffer: null,
      });
    }
    return this.missing;
  }

  get missing(): MissingAsset[] {
    return this.all.filter((asset): asset is MissingAsset =>
      Boolean(asset.missing),
    );
  }

  /** Imports a non-media resource consumed by an engine effect. */
  async importEffectResource(
    file: MediaFile,
    kind: string,
  ): Promise<Lut3dAsset> {
    if (kind !== "lut3d" || !file.name.toLowerCase().endsWith(".cube")) {
      throw new Error("this effect slot requires a .cube 3D LUT file");
    }
    const reference = this.#matchingReference(file, kind);
    const asset: Lut3dAsset = {
      id: reference?.id ?? uid("fxr"),
      kind,
      name: reference?.name ?? file.name,
      locator: reference?.locator ?? localLocator(file, file.name),
      file,
      text: await readUserText(file as Blob & { name?: string }),
    };
    this.#assets.set(asset.id, asset);
    return asset;
  }

  usedBy(doc: { clips: readonly { assetId: string }[] }): Set<string> {
    return new Set(doc.clips.map((clip) => clip.assetId));
  }

  remove(id: string): void {
    const asset = this.#assets.get(id);
    if (!asset) return;
    if ("video" in asset) asset.video?.removeAttribute("src");
    this.#assets.delete(id);
  }

  /**
   * Imports browser files; each failure is reported with its name and reason (see {@link
   * importFile}).
   */
  async importFiles(
    files: Iterable<MediaFile>,
    onProgress?: (index: number, total: number, name: string) => void,
  ): Promise<ImportFilesResult> {
    const imported: (ImageAsset | VideoAsset | AudioAsset)[] = [];
    const rejected: { name: string; error: unknown }[] = [];
    const relinked: string[] = [];
    const list = [...files];
    for (const [index, file] of list.entries()) {
      onProgress?.(index, list.length, file.name);
      try {
        const { asset, relinked: reference } = await this.#import(file);
        imported.push(asset);
        if (reference) relinked.push(asset.id);
      } catch (error) {
        rejected.push({ name: file.name, error });
      }
    }
    return { imported, rejected, relinked };
  }

  /**
   * Imports one browser file as an image, video or audio asset. Rejects with an `EditorError`:
   * `unsupported_media` for a file that is none of those or a video this browser decodes none of
   * (its `cause` a `DecodeUnavailableError` with the track's `facts`), `unreadable_media` when this
   * browser cannot read it (with the decoder's or demuxer's reason as message and `cause`), or with
   * `signal`'s reason once it aborts a decode.
   */
  /** `thumbnail: false` imports a video without its thumbnail (`thumbnail: null`): no picture is decoded for it. */
  async importFile(
    file: MediaFile,
    { signal, thumbnail = true }: { signal?: AbortSignal; thumbnail?: boolean } = {},
  ): Promise<ImageAsset | VideoAsset | AudioAsset> {
    return (await this.#import(file, signal, thumbnail)).asset;
  }

  async #import(
    file: MediaFile,
    signal?: AbortSignal,
    thumbnail = true,
  ): Promise<{
    asset: ImageAsset | VideoAsset | AudioAsset;
    relinked: boolean;
  }> {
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
      probe = kind === "video" ? await probeVideo(file, this.#wasmUrl) : null;
      if (probe && !probe.video && probe.hasAudio) as = "audio";
      const reference = this.#matchingReference(file, as);
      const asset =
        as === "image"
          ? await this.#importImage(file, reference)
          : as === "video"
            ? await this.#importVideo(file, reference, probe, signal, thumbnail)
            : await this.#importAudio(file, reference);
      return { asset, relinked: !!reference };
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
    reference: MissingAsset | undefined = undefined,
  ): Promise<ImageAsset> {
    const bitmap = await decodeStill(file);
    let width: number;
    let height: number;
    let thumbnail: ThumbnailCanvas;
    try {
      ({ width, height } = bitmap);
      thumbnail = thumbnailFrom(bitmap, width, height);
    } finally {
      bitmap.close();
    }
    const asset: ImageAsset = {
      id: reference?.id ?? uid("src"),
      kind: "image",
      name: reference?.name ?? file.name,
      locator: reference?.locator ?? localLocator(file, file.name),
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
   * `probe` is null when the container was unreadable; a file with no picture is refused. A video
   * the decoder decodes imports without loading a media element: its length is the container's,
   * its thumbnail a decoded picture, and `video` an element left unloaded (`preload: "none"`) that
   * an element-seek fallback clones and loads only once the decoder fails. An element loaded here
   * would hold its open-ended request to the file's URL, and keep buffering it, for the asset's
   * life: the next load of the same URL (another import, an export's import) then waits on it,
   * until the element's load timeout. A video the decoder takes but fails to decode, and any video
   * it does not take, is read by the element, which must load. Without `thumbnail` no picture is
   * decoded at all (`thumbnail: null`).
   */
  async #importVideo(
    file: MediaFile,
    reference: MissingAsset | undefined = undefined,
    probe: VideoProbe | null = null,
    signal?: AbortSignal,
    thumbnail = true,
  ): Promise<VideoAsset> {
    if (probe && !probe.video)
      throw new Error("the file has neither a picture nor sound");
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
    if (!decodable) {
      try {
        await loadedOrFailed(video, { signal });
      } catch (error) {
        unloadVideo(video);
        if (signal?.aborted) throw signal.reason;
        // eslint-disable-next-line @typescript-eslint/only-throw-error -- DOM MediaError is not an Error
        throw error;
      }
    }
    if (!probe && !video.videoWidth)
      throw new Error("the browser found no picture in it");
    const read = probe?.video ?? {
      width: video.videoWidth,
      height: video.videoHeight,
      frameRate: 30,
      colorMetadata: null,
    };
    // A chunked WebM (MediaRecorder timeslice) has no Duration and the element reports +Infinity.
    const duration =
      !decodable && Number.isFinite(video.duration)
        ? video.duration
        : ((await containerDuration(file)) ?? 0);
    const asset: VideoAsset = {
      id: reference?.id ?? uid("src"),
      kind: "video",
      name: reference?.name ?? file.name,
      locator: reference?.locator ?? localLocator(file, file.name),
      file,
      url,
      video,
      width: read.width,
      height: read.height,
      frameRate: read.frameRate,
      duration,
      // Having audio is a document fact; whether this browser decodes it is a session fact.
      hasAudio: probe?.hasAudio ?? false,
      audioDecodable: probe?.audioDecodable ?? false,
      ...(probe?.audioDecodeFacts
        ? { audioDecodeFacts: probe.audioDecodeFacts }
        : {}),
      ...(probe?.audioStreams ? { audioStreams: probe.audioStreams } : {}),
      colorMetadata: read.colorMetadata,
      // Whether this browser hands frames over as planes (a session fact). "unavailable" previews
      // degraded and is never exported here.
      planarDecode,
      fit: "contain",
      thumbnail: null,
      peaks: null,
    };
    if (!thumbnail) {
      // No picture is decoded: the element (a reader) has loaded, or the decoder reads it.
    } else if (!decodable)
      asset.thumbnail = await videoThumbnail(video, read.width, read.height);
    else {
      try {
        asset.thumbnail = await decodedThumbnail(asset, signal);
      } catch (error) {
        if (signal?.aborted) throw signal.reason;
        // A picture the decoder takes but cannot decode: the element is the reader after all.
        video.preload = "auto";
        const loaded = await loadedOrFailed(video, { signal }).then(
          () => true,
          () => false,
        );
        signal?.throwIfAborted();
        if (!loaded) {
          unloadVideo(video);
          throw new Error(
            "the media element could not open it, and decoding it with WebCodecs failed too",
            { cause: error },
          );
        }
        asset.thumbnail = await videoThumbnail(video, read.width, read.height);
      }
    }
    this.#assets.set(asset.id, asset);
    return asset;
  }

  async #importAudio(
    file: MediaFile,
    reference: MissingAsset | undefined = undefined,
  ): Promise<AudioAsset> {
    const { duration, decodable, facts } = await probeAudio(
      file,
      this.#wasmUrl,
    );
    const audioStreams = await probeAudioStreams(file).catch(() => null);
    const asset: AudioAsset = {
      id: reference?.id ?? uid("src"),
      kind: "audio",
      name: reference?.name ?? file.name,
      locator: reference?.locator ?? localLocator(file, file.name),
      file,
      duration,
      hasAudio: true,
      audioDecodable: decodable,
      ...(facts ? { audioDecodeFacts: facts } : {}),
      ...(audioStreams ? { audioStreams } : {}),
      peaks: null,
      thumbnail: null,
    };
    this.#assets.set(asset.id, asset);
    return asset;
  }

  /** Registers a project-rate audio buffer synthesized in the page rather than read from a file. */
  addGeneratedAudio(name: string, audioBuffer: AudioBuffer): AudioAsset {
    const asset: AudioAsset = {
      id: uid("src"),
      kind: "audio",
      name,
      generated: true,
      duration: audioBuffer.duration,
      hasAudio: true,
      audioBuffer,
      peaks: computePeaks(audioBuffer),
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

  /**
   * Creates a source the engine draws from `generator` (see `generators.js`), with no file or
   * duration.
   */
  createGenerated(
    generator: GeneratorSpec,
    {
      id = uid("gen"),
      name = null,
    }: { id?: string; name?: string | null } = {},
  ): GeneratedAsset {
    const asset: GeneratedAsset = {
      id,
      kind: "generated",
      name: name ?? generatorLabel(generator.kind),
      generator: structuredClone(generator),
      duration: 0,
      thumbnail: null,
    };
    asset.thumbnail = generatedThumbnail(asset.generator);
    this.#assets.set(asset.id, asset);
    return asset;
  }

  updateGenerated(asset: GeneratedAsset, generator: GeneratorSpec): void {
    const renamed = asset.name === generatorLabel(asset.generator.kind);
    asset.generator = structuredClone(generator);
    if (renamed) asset.name = generatorLabel(generator.kind);
    asset.thumbnail = generatedThumbnail(asset.generator);
  }

  rasterizeText(asset: TextAsset, text: Partial<TextStyle>): TextAsset {
    asset.text = { ...asset.text, ...text };
    asset.name = asset.text.content.split("\n")[0].slice(0, 28) || "Text";
    this.#textVersion += 1n;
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
    asset.thumbnail = textThumbnail(raster);
    return asset;
  }

  dispose(): void {
    this.clear();
    this.#rasterizer.close();
  }

  clear(): void {
    for (const url of this.#urls) URL.revokeObjectURL(url);
    this.#urls = [];
    this.#assets.clear();
  }

  #matchingReference(file: MediaFile, kind: string): MissingAsset | undefined {
    const candidates = this.missing.filter((asset) => asset.kind === kind);
    const path = webkitPathOf(file) || file.name;
    return (
      candidates.find((asset) => asset.locator === path) ??
      candidates.find(
        (asset) => asset.name === file.name && matchesFileIdentity(asset, file),
      ) ??
      candidates.find((asset) => basename(asset.locator) === file.name)
    );
  }
}

function asRangeFile(file: MediaFile): RangeFile | null {
  return isRangeFile(file) ? (file as RangeFile) : null;
}

function webkitPathOf(file: MediaFile | undefined): string {
  return file && "webkitRelativePath" in file ? file.webkitRelativePath : "";
}

function localLocator(file: MediaFile | undefined, fallback: string): string {
  return webkitPathOf(file) || file?.name || fallback || "";
}

function basename(locator: string | undefined): string | undefined {
  return String(locator ?? "")
    .replaceAll("\\", "/")
    .split("/")
    .at(-1);
}

function matchesFileIdentity(
  reference: MissingAsset,
  file: MediaFile,
): boolean {
  const sizeMatches =
    reference.size === null ||
    reference.size === undefined ||
    reference.size === file.size;
  const modifiedMatches =
    reference.lastModified === null ||
    reference.lastModified === undefined ||
    reference.lastModified === file.lastModified;
  return sizeMatches && modifiedMatches;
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

/**
 * What a video container holds, read by the demuxer: its picture (`video`: size, frame rate, HDR
 * declaration, and whether WebCodecs decodes it, or null without a video track) and whether it
 * has audio. Null when the demuxer cannot read the container.
 */
export async function probeVideo(
  file: MediaFile,
  wasmUrl?: string | URL,
): Promise<VideoProbe | null> {
  const input = new Input({
    source: mediaSource(file),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryVideoTrack();
    const audio = await input.getPrimaryAudioTrack();
    // The picture's facts and the sound's trial decode read different parts of the file: they run side by side.
    const probing = track
      ? (async (): Promise<VideoTrackProbe> => {
          const [stats, space, shown, decodable, facts] = await Promise.all([
            track.computePacketStats(120).catch(() => null),
            track.getColorSpace().catch(() => null),
            displaySize(track),
            track.canDecode().catch(() => false),
            videoTrackFacts(track),
          ]);
          const transfer = space?.transfer as string | null | undefined;
          return {
            // Only an HDR declaration is recorded, so the project knows the source needs tone mapping.
            colorMetadata:
              transfer === "pq" || transfer === "hlg"
                ? colorMetadataFromVideoColorSpace(space)
                : null,
            width: shown.width,
            height: shown.height,
            frameRate: stats?.averagePacketRate ?? 30,
            decodable,
            facts,
          };
        })()
      : Promise.resolve(null);
    const [video, audioDecode, audioStreams] = await Promise.all([
      probing,
      audio ? audioDecoding(file, wasmUrl) : null,
      audio ? probeAudioStreams(file).catch(() => null) : [],
    ]);
    return {
      video,
      hasAudio: audio !== null,
      audioDecodable: audioDecode?.decodable ?? false,
      ...(audioDecode?.facts ? { audioDecodeFacts: audioDecode.facts } : {}),
      ...(audioStreams ? { audioStreams } : {}),
    };
  } catch (error) {
    console.warn("probe fell back to HTMLVideoElement metadata", error);
    return null;
  } finally {
    input.dispose();
  }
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
export function importFailureReason(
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

/** A container's length in seconds, as its last packet ends; null when it cannot be read. */
async function containerDuration(file: MediaFile): Promise<number | null> {
  const input = new Input({
    source: mediaSource(file),
    formats: ALL_FORMATS,
  });
  try {
    const seconds = await input.computeDuration();
    return Number.isFinite(seconds) && seconds > 0 ? seconds : null;
  } catch {
    return null;
  } finally {
    input.dispose();
  }
}

/**
 * Whether this browser decodes a file's primary audio, using the preview decoder's trial decode
 * (`probeAudioSource`), and the refusal facts when not.
 */
export async function audioDecoding(
  file: MediaFile,
  wasmUrl?: string | URL,
): Promise<{ decodable: boolean; facts: TrackDecodeFacts | null }> {
  const { loadEngineWasm } = await import("./wasm.js");
  const binding = await loadEngineWasm(wasmUrl);
  try {
    await probeAudioSource(file.name, file, binding);
    return { decodable: true, facts: null };
  } catch (error) {
    if (error instanceof DecodeUnavailableError)
      return { decodable: false, facts: error.facts };
    throw error;
  }
}

/**
 * An audio file's duration and whether this browser can decode it (with facts when not). Files it
 * cannot decode still import; the document records the audio for native hosts and other browsers.
 */
async function probeAudio(
  file: MediaFile,
  wasmUrl?: string | URL,
): Promise<{
  duration: number;
  decodable: boolean;
  facts: TrackDecodeFacts | null;
}> {
  const input = new Input({
    source: mediaSource(file),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryAudioTrack();
    if (!track) throw new Error("media has no audio track");
    const { decodable, facts } = await audioDecoding(file, wasmUrl);
    const duration =
      (await track.getDurationFromMetadata().catch(() => null)) ??
      (decodable ? await track.computeDuration() : 0);
    return { duration, decodable, facts };
  } finally {
    input.dispose();
  }
}

/**
 * Streams a file's primary audio track into per-bucket peak magnitudes (`bucketsPerSecond`, capped
 * at `maxBuckets`) with bounded memory. A bucket's peak is its loudest sample in any channel,
 * since decoders order channels differently. `null` without audio.
 */
export async function streamPeaks(
  file: MediaFile,
  {
    signal,
    bucketsPerSecond = 100,
    maxBuckets = 360_000,
  }: StreamPeaksOptions = {},
): Promise<Float32Array | null> {
  const input = new Input({
    source: mediaSource(file),
    formats: ALL_FORMATS,
  });
  try {
    const track = await input.getPrimaryAudioTrack();
    if (!track || !(await track.canDecode())) return null;
    const duration =
      (await track.getDurationFromMetadata().catch(() => null)) ??
      (await track.computeDuration());
    if (!duration) return null;
    const buckets = Math.max(
      1,
      Math.min(maxBuckets, Math.ceil(duration * bucketsPerSecond)),
    );
    const peaks = new Float32Array(buckets);
    const scale = buckets / duration;
    let plane = new Float32Array(0);
    for await (const sample of new AudioSampleSink(track).samples()) {
      try {
        signal?.throwIfAborted();
        const frames = sample.numberOfFrames;
        if (plane.length < frames) plane = new Float32Array(frames);
        for (let c = 0; c < sample.numberOfChannels; c++) {
          sample.copyTo(plane, { planeIndex: c, format: "f32-planar" });
          const start = sample.timestamp;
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

/** Per-bucket peak magnitudes used to draw clip waveforms. */
export function computePeaks(
  buffer: AudioBuffer,
  buckets = 1_200,
): Float32Array {
  const channel = buffer.getChannelData(0);
  const second =
    buffer.numberOfChannels > 1 ? buffer.getChannelData(1) : channel;
  const peaks = new Float32Array(buckets);
  const span = Math.max(1, Math.floor(channel.length / buckets));
  for (let bucket = 0; bucket < buckets; bucket += 1) {
    const start = bucket * span;
    let peak = 0;
    for (
      let index = start;
      index < Math.min(start + span, channel.length);
      index += 1
    ) {
      peak = Math.max(peak, Math.abs(channel[index]), Math.abs(second[index]));
    }
    peaks[bucket] = peak;
  }
  return peaks;
}

function require2d(canvas: HTMLCanvasElement): CanvasRenderingContext2D {
  const context = canvas.getContext("2d");
  if (!context) throw new Error("2D canvas context unavailable");
  return context;
}

/**
 * A thumbnail of `image` shown at `width` x `height`. With `orientation`, `image` is a decoded
 * frame that is mirrored left to right when `mirror` is set, then rotated `rotation` degrees
 * clockwise to show upright.
 */
function thumbnailFrom(
  image: CanvasImageSource,
  width: number,
  height: number,
  orientation: ThumbnailOrientation | null = null,
): ThumbnailCanvas {
  // Rendered once at import; the timeline re-reads `dataUrl` on every redraw.
  const scale = THUMBNAIL_WIDTH / Math.max(1, width);
  const canvas = document.createElement("canvas");
  canvas.width = THUMBNAIL_WIDTH;
  canvas.height = Math.max(1, Math.round(height * scale));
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
  video: HTMLVideoElement,
  width: number,
  height: number,
): Promise<ThumbnailCanvas | null> {
  const clone = video.cloneNode(true) as HTMLVideoElement;
  clone.muted = true;
  try {
    await loadedOrFailed(clone);
    await seekVideoFrame(clone, Math.min(0.25 * (clone.duration || 1), 1));
    return thumbnailFrom(clone, width, height);
  } catch {
    return null;
  } finally {
    clone.removeAttribute("src");
  }
}

/**
 * A thumbnail of `asset` (a file the media element cannot open) from the preview decoder, whose
 * stall limit bounds a decoder that never answers. Rejects when it decodes no picture, or with
 * `signal`'s reason once it aborts.
 */
async function decodedThumbnail(
  asset: VideoAsset,
  signal?: AbortSignal,
): Promise<ThumbnailCanvas> {
  const decoder = await MediabunnyVideoDecoder.open(asset.id, asset.file);
  try {
    // Requests before the first frame present that frame, as preview shows it.
    const seconds = Math.min(0.25 * (asset.duration || 1), 1);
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
      return thumbnailFrom(frame, asset.width, asset.height, {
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

function generatedThumbnail(generator: GeneratorSpec): ThumbnailCanvas {
  const canvas = document.createElement("canvas");
  canvas.width = THUMBNAIL_WIDTH;
  canvas.height = Math.round((THUMBNAIL_WIDTH * 9) / 16);
  drawGenerator(require2d(canvas), generator, canvas.width, canvas.height);
  return Object.assign(canvas, { dataUrl: canvas.toDataURL("image/png") });
}

function textThumbnail(raster: BrowserTextTexture): ThumbnailCanvas {
  const canvas = document.createElement("canvas");
  canvas.width = THUMBNAIL_WIDTH;
  canvas.height = Math.max(
    1,
    Math.round(
      (raster.texture.height / raster.texture.width) * THUMBNAIL_WIDTH,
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
