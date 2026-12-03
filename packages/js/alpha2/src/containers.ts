/**
 * Export containers and the codecs each offers.
 *
 * Mirrors the engine's `alpha2_media::Container` policy so requests can be validated before an
 * encoder or host starts. A container offers only what mainstream players decode in it, which is
 * narrower than what mediabunny can write (QuickTime does not play VP9, AV1 or Opus in MOV).
 */

import {
  engineVideoCodec,
  type BrowserVideoCodec,
  type EngineVideoCodec,
} from "./rate-control.js";

export type ExportContainer = "mp4" | "mov" | "mkv" | "webm" | "wav";

/** An audio codec an encoder writes at a bitrate. */
export type EncodedAudioCodec = "aac" | "opus";

/** PCM in a WAVE file: 32-bit float, or 24-bit or 16-bit signed integers. */
export type PcmAudioCodec = "pcm-f32" | "pcm-s24" | "pcm-s16";

/** What an export's sound is stored as. */
export type ExportAudioCodec = EncodedAudioCodec | PcmAudioCodec;

/** One container's policy. */
export interface ContainerPolicy {
  readonly id: ExportContainer;
  /** Lowercase extensions without the dot; the first is used for exported files. */
  readonly extensions: readonly string[];
  /** Further extensions an output without video may end in. */
  readonly audioOnlyExtensions: readonly string[];
  /** Of a file with video, or of any WAVE file. */
  readonly mimeType: string;
  /** Of a file that holds sound only. */
  readonly audioMimeType: string;
  /** Video codecs in the engine's spelling, default first; none for a container of sound only. */
  readonly video: readonly EngineVideoCodec[];
  /** Audio codecs, default first; also the browser's fallback order. */
  readonly audio: readonly ExportAudioCodec[];
}

export const EXPORT_CONTAINERS: readonly ContainerPolicy[] = [
  {
    id: "mp4",
    extensions: ["mp4", "m4v"],
    audioOnlyExtensions: ["m4a"],
    mimeType: "video/mp4",
    audioMimeType: "audio/mp4",
    video: ["h264", "hevc", "vp9", "av1", "mpeg4-part2"],
    audio: ["aac", "opus"],
  },
  {
    id: "mov",
    extensions: ["mov"],
    audioOnlyExtensions: [],
    mimeType: "video/quicktime",
    audioMimeType: "video/quicktime",
    video: ["h264", "hevc", "mpeg4-part2", "prores"],
    audio: ["aac"],
  },
  {
    id: "mkv",
    extensions: ["mkv"],
    audioOnlyExtensions: [],
    mimeType: "video/x-matroska",
    audioMimeType: "audio/x-matroska",
    video: ["h264", "hevc", "vp9", "av1", "mpeg4-part2"],
    audio: ["aac", "opus"],
  },
  {
    id: "webm",
    extensions: ["webm"],
    audioOnlyExtensions: [],
    mimeType: "video/webm",
    audioMimeType: "audio/webm",
    video: ["vp9", "av1"],
    audio: ["opus"],
  },
  {
    id: "wav",
    extensions: ["wav"],
    audioOnlyExtensions: [],
    mimeType: "audio/wav",
    audioMimeType: "audio/wav",
    video: [],
    audio: ["pcm-f32", "pcm-s24", "pcm-s16"],
  },
];

const EXPORT_AUDIO_CODECS: readonly ExportAudioCodec[] = [
  "aac",
  "opus",
  "pcm-f32",
  "pcm-s24",
  "pcm-s16",
];

/** Whether `codec` is PCM, which no encoder writes and no bitrate describes. */
export function isPcmAudioCodec(codec: string): codec is PcmAudioCodec {
  return codec === "pcm-f32" || codec === "pcm-s24" || codec === "pcm-s16";
}

/** Why an export format request cannot be resolved. */
export type ExportFormatErrorReason =
  | "unknown"
  | "unknown-audio-codec"
  | "unknown-extension"
  | "extension-mismatch"
  | "audio-only-extension"
  | "no-streams"
  | "video-not-offered"
  | "video-codec-without-video"
  | "video-codec-not-offered"
  | "audio-codec-not-offered"
  | "alpha-unsupported"
  | "alpha-unsupported-in-container"
  | "bit-depth-unsupported";

/** Thrown when a container or codec request is not allowed. */
export class ExportFormatError extends RangeError {
  readonly reason: ExportFormatErrorReason;

  constructor(reason: ExportFormatErrorReason, message: string) {
    super(message);
    this.name = "ExportFormatError";
    this.reason = reason;
  }
}

/** @throws ExportFormatError When `container` is not one of {@link EXPORT_CONTAINERS}. */
export function containerPolicy(container: string): ContainerPolicy {
  const policy = EXPORT_CONTAINERS.find((entry) => entry.id === container);
  if (policy === undefined)
    throw new ExportFormatError(
      "unknown",
      `unknown container "${container}"; expected one of ${EXPORT_CONTAINERS.map((entry) => entry.id).join(", ")}`,
    );
  return policy;
}

/** Looks up a container by extension (without the dot), case-insensitively. */
export function containerFromExtension(
  extension: string,
): ExportContainer | undefined {
  const lower = extension.toLowerCase();
  return EXPORT_CONTAINERS.find((entry) => entry.extensions.includes(lower))
    ?.id;
}

/**
 * Looks up the container an extension (without the dot) names for an output without video only,
 * case-insensitively.
 */
export function containerFromAudioOnlyExtension(
  extension: string,
): ExportContainer | undefined {
  const lower = extension.toLowerCase();
  return EXPORT_CONTAINERS.find((entry) =>
    entry.audioOnlyExtensions.includes(lower),
  )?.id;
}

/**
 * Default browser video codec for `container`.
 *
 * @throws ExportFormatError When the container holds sound only.
 */
export function defaultVideoCodec(
  container: ExportContainer,
): BrowserVideoCodec {
  const policy = containerPolicy(container);
  const codec = policy.video[0];
  if (codec === undefined) throw videoNotOffered(policy);
  return browserVideoCodec(codec);
}

/** Audio codecs `container` offers, in browser fallback order. */
export function offeredAudioCodecs(
  container: ExportContainer,
): readonly ExportAudioCodec[] {
  return containerPolicy(container).audio;
}

/** What an export asks to be written as. */
export interface ExportFormatRequest<VideoCodec extends string = string> {
  readonly container?: string;
  /** The output's extension without the dot, empty when it has none. */
  readonly extension?: string;
  readonly videoCodec?: VideoCodec;
  readonly audioCodec?: string;
  /** Whether the output has a video stream (default `true`). */
  readonly includeVideo?: boolean;
  /** Whether the output has an audio stream (default `true`). */
  readonly includeAudio?: boolean;
}

/** A resolved export format, in the engine's codec spelling. */
export interface EngineExportFormat {
  readonly container: ExportContainer;
  readonly videoCodec: EngineVideoCodec;
  readonly audioCodec: ExportAudioCodec;
}

/** A resolved format of an output without video. */
export interface AudioOnlyExportFormat {
  readonly container: ExportContainer;
  readonly videoCodec: null;
  readonly audioCodec: ExportAudioCodec;
}

/**
 * Resolves an export's container and codecs in the engine's codec spelling (`h264`), matching the
 * engine's `resolve_export_format`.
 *
 * - The container comes from `container`, else from `extension`, else MP4.
 * - A given container and extension must agree. An output without video may also end in one of
 *   the container's `audioOnlyExtensions`.
 * - An output has video, audio or both; a container of sound only takes no video, and an output
 *   without video names no video codec.
 * - A missing codec takes the container's default; a given one must be offered.
 *
 * @throws ExportFormatError When the request breaks one of these rules.
 */
export function resolveEngineExportFormat(
  request: ExportFormatRequest & { readonly includeVideo: false },
): AudioOnlyExportFormat;
export function resolveEngineExportFormat(
  request: ExportFormatRequest & { readonly includeVideo?: true },
): EngineExportFormat;
export function resolveEngineExportFormat(
  request: ExportFormatRequest,
): EngineExportFormat | AudioOnlyExportFormat;
export function resolveEngineExportFormat(
  request: ExportFormatRequest,
): EngineExportFormat | AudioOnlyExportFormat {
  const includeVideo = request.includeVideo ?? true;
  if (
    request.audioCodec !== undefined &&
    !(EXPORT_AUDIO_CODECS as readonly string[]).includes(request.audioCodec)
  )
    throw new ExportFormatError(
      "unknown-audio-codec",
      `unknown audio codec "${request.audioCodec}"; expected one of ${EXPORT_AUDIO_CODECS.join(", ")}`,
    );
  const policy = resolveContainer(
    request.container,
    request.extension,
    includeVideo,
  );
  if (!includeVideo && request.includeAudio === false)
    throw new ExportFormatError(
      "no-streams",
      "an output without video and without audio holds nothing",
    );
  let video: string | null = null;
  if (includeVideo) {
    const fallback = policy.video[0];
    if (fallback === undefined) throw videoNotOffered(policy);
    video = request.videoCodec ?? fallback;
    if (!(policy.video as readonly string[]).includes(video))
      throw new ExportFormatError(
        "video-codec-not-offered",
        `${policy.id} does not offer video codec ${video}; it offers ${policy.video.join(", ")}`,
      );
  } else if (request.videoCodec !== undefined) {
    throw new ExportFormatError(
      "video-codec-without-video",
      `video codec ${request.videoCodec} was named for an output without video`,
    );
  }
  const audio = request.audioCodec ?? policy.audio[0];
  if (!(policy.audio as readonly string[]).includes(audio))
    throw new ExportFormatError(
      "audio-codec-not-offered",
      `${policy.id} does not offer audio codec ${audio}; it offers ${policy.audio.join(", ")}`,
    );
  const resolved = {
    container: policy.id,
    audioCodec: audio as ExportAudioCodec,
  };
  return video === null
    ? { ...resolved, videoCodec: null }
    : { ...resolved, videoCodec: video as EngineVideoCodec };
}

/** A resolved export format, in the browser's codec spelling. */
export interface ExportFormat {
  readonly container: ExportContainer;
  readonly videoCodec: BrowserVideoCodec;
  readonly audioCodec: ExportAudioCodec;
}

/**
 * {@link resolveEngineExportFormat} in the browser's codec spelling (`avc`).
 *
 * @throws ExportFormatError When the request breaks one of its rules.
 */
export function resolveExportFormat(
  request: ExportFormatRequest<BrowserVideoCodec> & {
    readonly includeVideo: false;
  },
): AudioOnlyExportFormat;
export function resolveExportFormat(
  request: ExportFormatRequest<BrowserVideoCodec> & {
    readonly includeVideo?: true;
  },
): ExportFormat;
export function resolveExportFormat(
  request: ExportFormatRequest<BrowserVideoCodec>,
): ExportFormat | AudioOnlyExportFormat;
export function resolveExportFormat(
  request: ExportFormatRequest<BrowserVideoCodec>,
): ExportFormat | AudioOnlyExportFormat {
  const { videoCodec, ...rest } = request;
  const format = resolveEngineExportFormat({
    ...rest,
    ...(videoCodec === undefined
      ? {}
      : { videoCodec: engineVideoCodec(videoCodec) }),
  });
  if (format.videoCodec === null) return format;
  return {
    container: format.container,
    videoCodec: browserVideoCodec(format.videoCodec),
    audioCodec: format.audioCodec,
  };
}

function videoNotOffered(policy: ContainerPolicy): ExportFormatError {
  return new ExportFormatError(
    "video-not-offered",
    `${policy.id} holds sound only; it takes an output without video`,
  );
}

function acceptedExtensions(
  policy: ContainerPolicy,
  includeVideo: boolean,
): readonly string[] {
  return includeVideo
    ? policy.extensions
    : [...policy.extensions, ...policy.audioOnlyExtensions];
}

function resolveContainer(
  container: string | undefined,
  extension: string | undefined,
  includeVideo: boolean,
): ContainerPolicy {
  const audioOnlyExtension = (policy: ContainerPolicy, named: string) =>
    new ExportFormatError(
      "audio-only-extension",
      `".${named}" names a ${policy.id} output without video; a ${policy.id} output with video ends in ${dotted(policy.extensions)}`,
    );
  if (container !== undefined) {
    const policy = containerPolicy(container);
    if (extension === undefined) return policy;
    const lower = extension.toLowerCase();
    if (includeVideo && policy.audioOnlyExtensions.includes(lower))
      throw audioOnlyExtension(policy, extension);
    if (!acceptedExtensions(policy, includeVideo).includes(lower)) {
      const found = extension === "" ? "no extension" : `".${extension}"`;
      throw new ExportFormatError(
        "extension-mismatch",
        `a ${policy.id} output must end in ${dotted(acceptedExtensions(policy, includeVideo))}, not ${found}`,
      );
    }
    return policy;
  }
  if (extension === undefined) return containerPolicy("mp4");
  const named = containerFromExtension(extension);
  if (named !== undefined) return containerPolicy(named);
  const audioOnly = containerFromAudioOnlyExtension(extension);
  if (audioOnly !== undefined) {
    const policy = containerPolicy(audioOnly);
    if (includeVideo) throw audioOnlyExtension(policy, extension);
    return policy;
  }
  const every = dotted(
    EXPORT_CONTAINERS.filter(
      (entry) => !(includeVideo && entry.video.length === 0),
    ).flatMap((entry) => acceptedExtensions(entry, includeVideo)),
  );
  throw new ExportFormatError(
    "unknown-extension",
    extension === ""
      ? `the output has no extension to name its container; use one of ${every}`
      : `the output extension ".${extension}" names no container; use one of ${every}`,
  );
}

function dotted(extensions: readonly string[]): string {
  return extensions.map((extension) => `.${extension}`).join(", ");
}

function browserVideoCodec(codec: EngineVideoCodec): BrowserVideoCodec {
  if (codec === "h264") return "avc";
  if (codec === "mpeg4-part2" || codec === "prores")
    throw new ExportFormatError(
      "video-codec-not-offered",
      `the browser has no ${codec} encoder`,
    );
  return codec;
}

/** Output pixel layout, matching the engine's `PixelLayout`. */
export interface PixelLayout {
  readonly chroma: "420" | "422" | "444";
  readonly bitDepth: 8 | 10;
  readonly alpha: boolean;
  /** `FFmpeg` pixel format name, such as `yuv420p` or `yuva444p10le`. */
  readonly format: string;
}

/**
 * Resolves the pixel layout for `codec` in `container`, matching the engine's `resolve_pixels`.
 * `bitDepth` defaults to 10 for ProRes and 8 otherwise.
 *
 * H.264 and MPEG-4 Part 2 write 8-bit 4:2:0. HEVC and AV1 also allow 10-bit. VP9 allows 10-bit, or
 * 8-bit alpha outside MP4. ProRes is 10-bit 4:2:2 (422 HQ), or 4:4:4 with alpha (4444). The
 * container must offer the codec ({@link resolveEngineExportFormat} checks that).
 *
 * @throws ExportFormatError When the codec cannot be written with this depth and alpha.
 */
export function resolvePixels(
  codec: EngineVideoCodec,
  container: ExportContainer,
  request: { readonly bitDepth?: number; readonly alpha?: boolean } = {},
): PixelLayout {
  const bitDepth = request.bitDepth ?? (codec === "prores" ? 10 : 8);
  if (bitDepth !== 8 && bitDepth !== 10)
    throw new ExportFormatError(
      "bit-depth-unsupported",
      `bitDepth: ${bitDepth} is not 8 or 10`,
    );
  const alpha = request.alpha === true;
  const refuseDepth = () =>
    new ExportFormatError(
      "bit-depth-unsupported",
      `video codec ${codec} cannot be written at ${bitDepth} bits${alpha ? " with alpha" : ""}`,
    );
  let chroma: PixelLayout["chroma"] = "420";
  if (codec === "prores") {
    if (bitDepth === 8) throw refuseDepth();
    chroma = alpha ? "444" : "422";
  } else if (codec === "vp9") {
    if (alpha && container === "mp4")
      throw new ExportFormatError(
        "alpha-unsupported-in-container",
        `${container} cannot carry vp9 alpha; use webm or mkv`,
      );
    if (alpha && bitDepth === 10) throw refuseDepth();
  } else {
    if (alpha)
      throw new ExportFormatError(
        "alpha-unsupported",
        `video codec ${codec} cannot keep alpha; use vp9 (webm, mkv) or prores (mov)`,
      );
    if (bitDepth === 10 && codec !== "hevc" && codec !== "av1")
      throw refuseDepth();
  }
  return {
    chroma,
    bitDepth,
    alpha,
    format: `yuv${alpha ? "a" : ""}${chroma}p${bitDepth === 10 ? "10le" : ""}`,
  };
}
