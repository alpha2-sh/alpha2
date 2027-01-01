import { extname, isAbsolute, resolve } from "node:path";

import {
  ExportFormatError,
  resolveEngineExportFormat,
  resolvePixels,
} from "alpha2/containers";
import type { MediaPurpose } from "alpha2/assets";
import type { Project } from "alpha2/project";
import {
  MAX_CANVAS_DIMENSION,
  MAX_PROJECT_JSON_BYTES,
  validateProject,
} from "alpha2/project";

import { Alpha2HostError, Alpha2ProjectValidationError } from "./errors.js";
import { hostStartTimeout } from "./host-start.js";
import {
  type AudioExportProjectRequest,
  type ComposeAction,
  type ConformRequest,
  type ExportProjectRequest,
  type ExportStem,
  type GenerateProxyRequest,
  type PluginHostPolicy,
  type ProxyFile,
  QUALITY_LEVELS,
  type ReaderHostPolicy,
  type RemoteMediaPolicy,
  type RenderInputs,
  type RendererMode,
  type StillsRequest,
  type VideoDecodeMode,
} from "./types.js";

const REMOTE_MEDIA_KEYS: Keys<RemoteMediaPolicy> = {
  origins: true,
  privateAddresses: true,
};
const PLUGIN_POLICY_KEYS: Keys<PluginHostPolicy> = {
  mode: true,
  origins: true,
  root: true,
  isolation: true,
  resourceRoot: true,
  gpu: true,
  warmWorkers: true,
  callTimeoutMs: true,
  memoryLimitBytes: true,
  privateAddresses: true,
};
const READER_KEYS: Keys<ReaderHostPolicy> = {
  isolation: true,
  memoryLimitBytes: true,
  callTimeoutMs: true,
};

type Keys<Policy> = Readonly<Record<keyof Policy, true>>;

function checkPolicy(
  name: string,
  policy: object,
  keys: Readonly<Record<string, true>>,
): void {
  if (!isRecord(policy)) invalidShape(`${name}.must be an object`);
  const unknown = Object.keys(policy).filter(
    (key) => !Object.hasOwn(keys, key),
  );
  if (unknown.length > 0)
    invalidShape(`${name} has unknown keys: ${unknown.join(", ")}`);
}

export function remoteMediaFlags(
  policy: RemoteMediaPolicy | undefined,
): string[] {
  if (policy === undefined) return [];
  const invalid = (message: string) =>
    new Alpha2HostError("INVALID_INPUT", `remoteMedia.${message}`);
  checkPolicy("remoteMedia", policy, REMOTE_MEDIA_KEYS);
  const flags: string[] = [];
  const { origins, privateAddresses } = policy;
  if (origins !== undefined) {
    const list = originList(origins);
    if (list === undefined)
      throw invalid(
        'origins must be "none" or a non-empty list of https:// origins',
      );
    flags.push("--media-origins", list);
  }
  if (privateAddresses !== undefined) {
    if (privateAddresses !== "refuse" && privateAddresses !== "allow")
      throw invalid("privateAddresses must be refuse or allow");
    flags.push("--media-private-addresses", privateAddresses);
  }
  return flags;
}

function originList(origins: unknown): string | undefined {
  if (origins === "none") return "none";
  return Array.isArray(origins) &&
    origins.length > 0 &&
    origins.every(
      (origin) =>
        typeof origin === "string" &&
        origin.startsWith("https://") &&
        !origin.includes(","),
    )
    ? origins.join(",")
    : undefined;
}

const PLUGIN_MODES = ["off", "wasm", "native"];
const PLUGIN_ISOLATIONS = ["process", "in-process"];
const PLUGIN_GPU_POLICIES = ["auto", "off", "force"];

/** The `serve` flags of `policy`; throws `INVALID_INPUT` for a malformed one. */
export function pluginFlags(
  policy: PluginHostPolicy | undefined,
  cwd: string,
): string[] {
  if (policy === undefined) return [];
  const invalid = (message: string) =>
    new Alpha2HostError("INVALID_INPUT", `plugins.${message}`);
  checkPolicy("plugins", policy, PLUGIN_POLICY_KEYS);
  const flags: string[] = [];
  const {
    mode,
    origins,
    root,
    isolation,
    resourceRoot,
    gpu,
    warmWorkers,
    callTimeoutMs,
    memoryLimitBytes,
    privateAddresses,
  } = policy;
  if (mode !== undefined) {
    if (!PLUGIN_MODES.includes(mode))
      throw invalid("mode must be off, wasm or native");
    flags.push("--plugins", mode);
  }
  if (origins !== undefined) {
    const list = origins === "manifest" ? "manifest" : originList(origins);
    if (list === undefined)
      throw invalid(
        'origins must be "none", "manifest" or a non-empty list of https:// origins',
      );
    flags.push("--plugin-origins", list);
  }
  if (root !== undefined) {
    if (typeof root !== "string" || root === "")
      throw invalid('root must be "any", "none" or a directory');
    flags.push(
      "--plugin-root",
      root === "any" || root === "none" ? root : resolve(cwd, root),
    );
  }
  if (isolation !== undefined) {
    if (!PLUGIN_ISOLATIONS.includes(isolation))
      throw invalid("isolation must be process or in-process");
    flags.push("--plugin-isolation", isolation);
  }
  if (resourceRoot !== undefined) {
    if (typeof resourceRoot !== "string" || resourceRoot === "")
      throw invalid('resourceRoot must be "none", "any" or a directory');
    flags.push(
      "--plugin-resource-root",
      resourceRoot === "any" || resourceRoot === "none"
        ? resourceRoot
        : resolve(cwd, resourceRoot),
    );
  }
  if (gpu !== undefined) {
    if (!PLUGIN_GPU_POLICIES.includes(gpu))
      throw invalid("gpu must be auto, off or force");
    flags.push("--plugin-gpu", gpu);
  }
  if (warmWorkers !== undefined) {
    if (typeof warmWorkers !== "boolean")
      throw invalid("warmWorkers must be true or false");
    flags.push("--plugin-warm-workers", warmWorkers ? "on" : "off");
  }
  if (callTimeoutMs !== undefined) {
    if (!isPositiveSafeInteger(callTimeoutMs))
      throw invalid(
        "callTimeoutMs must be a positive whole number of milliseconds",
      );
    flags.push("--plugin-call-timeout", String(callTimeoutMs));
  }
  if (memoryLimitBytes !== undefined) {
    if (
      !isPositiveSafeInteger(memoryLimitBytes) ||
      memoryLimitBytes > MAX_PLUGIN_MEMORY_BYTES
    )
      throw invalid(
        `memoryLimitBytes must be a whole number of bytes from 1 to ${MAX_PLUGIN_MEMORY_BYTES}`,
      );
    flags.push("--plugin-memory-limit", String(memoryLimitBytes));
  }
  if (privateAddresses !== undefined) {
    if (privateAddresses !== "refuse" && privateAddresses !== "allow")
      throw invalid("privateAddresses must be refuse or allow");
    flags.push("--plugin-private-addresses", privateAddresses);
  }
  return flags;
}

const MAX_PLUGIN_MEMORY_BYTES = 2 ** 31;
const LEAST_READER_MEMORY_BYTES = 2 ** 26;

/** The `serve` flags of `policy`; throws `INVALID_INPUT` for a malformed one. */
export function readerFlags(policy: ReaderHostPolicy | undefined): string[] {
  if (policy === undefined) return [];
  const invalid = (message: string) =>
    new Alpha2HostError("INVALID_INPUT", `readers.${message}`);
  checkPolicy("readers", policy, READER_KEYS);
  const flags: string[] = [];
  const { isolation, memoryLimitBytes, callTimeoutMs } = policy;
  if (isolation !== undefined) {
    if (isolation !== "process" && isolation !== "in-process")
      throw invalid("isolation must be process or in-process");
    flags.push("--reader-isolation", isolation);
  }
  if (memoryLimitBytes !== undefined) {
    if (
      !isPositiveSafeInteger(memoryLimitBytes) ||
      memoryLimitBytes < LEAST_READER_MEMORY_BYTES
    )
      throw invalid(
        `memoryLimitBytes must be a whole number of bytes from ${LEAST_READER_MEMORY_BYTES}`,
      );
    flags.push("--reader-memory-limit", String(memoryLimitBytes));
  }
  if (callTimeoutMs !== undefined) {
    if (!isPositiveSafeInteger(callTimeoutMs))
      throw invalid(
        "callTimeoutMs must be a positive whole number of milliseconds",
      );
    flags.push("--reader-call-timeout", String(callTimeoutMs));
  }
  return flags;
}

function isPositiveSafeInteger(value: unknown): value is number {
  return Number.isSafeInteger(value) && (value as number) > 0;
}

/** The `serve` flag of `extractStepTimeoutMs`; throws `INVALID_INPUT` for a malformed one. */
export function extractStepTimeoutFlags(value: number | undefined): string[] {
  if (value === undefined) return [];
  if (value === Infinity) return ["--extract-step-timeout", "0"];
  if (!isPositiveSafeInteger(value))
    throw new Alpha2HostError(
      "INVALID_INPUT",
      "extractStepTimeoutMs must be a positive whole number of milliseconds, or Infinity",
    );
  return ["--extract-step-timeout", String(value)];
}

const VIDEO_DECODE_MODES: readonly VideoDecodeMode[] = [
  "software",
  "auto",
  "hardware-required",
];

/** Rejects an invalid mode before a host process is spawned. */
export function checkVideoDecode(field: string, value: unknown): void {
  if (
    value !== undefined &&
    !(VIDEO_DECODE_MODES as readonly unknown[]).includes(value)
  )
    throw new Alpha2HostError(
      "INVALID_INPUT",
      `${field} must be software, auto, or hardware-required`,
    );
}

const RENDERER_MODES: readonly RendererMode[] = ["auto", "gpu", "cpu"];

export function checkRenderer(field: string, value: unknown): void {
  if (
    value !== undefined &&
    !(RENDERER_MODES as readonly unknown[]).includes(value)
  )
    throw new Alpha2HostError(
      "INVALID_INPUT",
      `${field} must be auto, gpu, or cpu`,
    );
}

const MAX_STILLS = 256;
const MAX_STILL_DIMENSION = 16_384;

/**
 * The project's JSON. Throws {@link Alpha2ProjectValidationError} for the shape and serialized size
 * (`MAX_PROJECT_JSON_BYTES`) problems the engine would refuse. The object itself is validated,
 * since its JSON text cannot repeat a key or spell an integer as a float.
 */
export function checkedProject(project: Project): string {
  let json: string | undefined;
  try {
    json = JSON.stringify(project);
  } catch (cause) {
    throw new Alpha2ProjectValidationError([
      `project cannot be written as JSON: ${cause instanceof Error ? cause.message : String(cause)}`,
    ]);
  }
  if (json !== undefined) {
    const bytes = Buffer.byteLength(json);
    if (bytes > MAX_PROJECT_JSON_BYTES)
      throw new Alpha2ProjectValidationError([
        `project JSON is ${bytes} bytes, over the ${MAX_PROJECT_JSON_BYTES} byte limit`,
      ]);
  }
  const problems = validateProject(project);
  if (json === undefined || problems.length > 0)
    throw new Alpha2ProjectValidationError(problems);
  return json;
}

export function checkHostStartTimeout(value: unknown): number {
  const timeout = hostStartTimeout(value);
  if ("invalid" in timeout)
    throw new Alpha2HostError("INVALID_INPUT", timeout.invalid);
  return timeout.ms;
}

/**
 * Shape checks only; media usability is left to the host's conform check. Every effect resource
 * needs a path unless `effectResources` is false.
 */
export function validateRenderInputs(
  request: RenderInputs,
  { assetsRequired = true, effectResources = true } = {},
): void {
  validateMediaPaths(request, assetsRequired);
  checkPathRecord("effectAssets", request.effectAssets, "effect asset path");
  if (request.resources !== undefined) {
    if (!isRecord(request.resources))
      invalidShape("resources must map source ids to their files");
    for (const [id, files] of Object.entries(request.resources))
      checkPathRecord(`resources.${id}`, files, "resource path");
  }
  if (request.effects !== undefined && !Array.isArray(request.effects))
    invalidShape("effects must be a list of effect definitions");
  if (
    request.media !== undefined &&
    !["original", "proxies"].includes(request.media)
  ) {
    throw new Alpha2HostError(
      "INVALID_INPUT",
      'media must be "original" or "proxies"',
    );
  }
  checkFontPaths(request.fonts);
  if (!effectResources) return;
  for (const resource of request.project.effect_resources ?? []) {
    const path = request.effectAssets?.[resource.id];
    if (typeof path !== "string" || path.length === 0) {
      throw new Alpha2HostError(
        "MISSING_INPUT",
        `missing effect asset path for resource ${resource.id}`,
      );
    }
  }
}

export function renderInputsPayload(
  request: RenderInputs,
): Record<string, unknown> {
  return {
    assets: mediaRecord(request.assets),
    proxies: proxiesPayload(request.proxies),
    frames: framesPayload(request.frames),
    resources: Object.fromEntries(
      Object.entries(request.resources ?? {}).map(([id, files]) => [
        id,
        mediaRecord(files),
      ]),
    ),
    media: request.media ?? "original",
    ...(request.remoteContentHash === undefined
      ? {}
      : { remoteContentHash: request.remoteContentHash }),
    effectAssets: pathRecord(request.effectAssets),
    fonts: (request.fonts ?? []).map(absolutePath),
    effects: request.effects ?? [],
  };
}

const WINDOWS_ABSOLUTE = /^([A-Za-z]:[\\/]|[\\/]{2})/;

/** A scheme of two or more letters, as the host tells a plugin manifest URL from a path. */
export const URL_SCHEME = /^[A-Za-z][A-Za-z0-9+.-]+:/;

/**
 * `path` with a relative path resolved against the working directory now, since a host resolves
 * one against the directory it started in. POSIX keeps `..` and links as they are.
 */
export function absolutePath(path: string): string {
  if (process.platform === "win32")
    return WINDOWS_ABSOLUTE.test(path) ? path : resolve(path);
  if (isAbsolute(path)) return path;
  const cwd = process.cwd();
  return cwd.endsWith("/") ? cwd + path : `${cwd}/${path}`;
}

const MEDIA_URL = /^https?:\/\//i;

export function mediaRecord(
  record: Readonly<Record<string, string>> | undefined,
): Record<string, string> {
  return Object.fromEntries(
    Object.entries(record ?? {}).map(([id, location]) => [
      id,
      mediaLocation(location),
    ]),
  );
}

export function mediaLocation(location: string): string {
  return MEDIA_URL.test(location) ? location : absolutePath(location);
}

function pathRecord(
  record: Readonly<Record<string, string>> | undefined,
): Record<string, string> {
  return Object.fromEntries(
    Object.entries(record ?? {}).map(([id, path]) => [id, absolutePath(path)]),
  );
}

export function framesPayload(
  frames: Readonly<Record<string, readonly (string | null)[]>> | undefined,
): Record<string, (string | null)[]> {
  return Object.fromEntries(
    Object.entries(frames ?? {}).map(([id, files]) => [
      id,
      files.map((file) => (file === null ? null : absolutePath(file))),
    ]),
  );
}

export function validateStillsRequest(request: StillsRequest): void {
  validateRenderInputs(request, { assetsRequired: false });
  if (
    !Array.isArray(request.stills) ||
    request.stills.length === 0 ||
    request.stills.length > MAX_STILLS
  )
    throw new Alpha2HostError(
      "INVALID_INPUT",
      `stills must list 1 to ${MAX_STILLS} frames`,
    );
  const outputs = new Map<string, string>();
  for (const still of request.stills) {
    if (
      !isRecord(still) ||
      !Number.isSafeInteger(still.time) ||
      (still.time as number) < 0
    )
      throw new Alpha2HostError(
        "INVALID_INPUT",
        "a still's time is a non-negative integer tick count",
      );
    if (still.output === undefined) continue;
    if (!nonEmptyString(still.output))
      throw new Alpha2HostError(
        "INVALID_INPUT",
        "a still's output must not be empty",
      );
    // Case- and normalization-insensitive file systems (Windows, macOS) treat these as one file.
    const key = resolve(still.output).normalize("NFC").toLowerCase();
    const earlier = outputs.get(key);
    if (earlier !== undefined)
      throw new Alpha2HostError(
        "INVALID_INPUT",
        `two stills write one file: ${earlier} and ${still.output}`,
      );
    outputs.set(key, still.output);
  }
  const fits = (side: unknown): boolean =>
    Number.isSafeInteger(side) &&
    (side as number) >= 1 &&
    (side as number) <= MAX_STILL_DIMENSION;
  if (
    request.size !== undefined &&
    (!isRecord(request.size) ||
      !fits(request.size.width) ||
      !fits(request.size.height))
  )
    throw new Alpha2HostError(
      "INVALID_INPUT",
      `size must be { width, height }, each 1 to ${MAX_STILL_DIMENSION} pixels`,
    );
  checkOverwrite(request.overwrite);
  checkVideoDecode("videoDecode", request.videoDecode);
  checkRenderer("renderer", request.renderer);
}

const PROXY_AUDIO: Keys<
  Record<NonNullable<GenerateProxyRequest["audio"]>, unknown>
> = { copy_or_aac: true, aac: true, discard: true };
const MAX_PROXY_KEYFRAME_INTERVAL_SECONDS = 60;

export function validateProxySettings(
  request: Pick<
    GenerateProxyRequest,
    "longEdge" | "keyframeIntervalSeconds" | "audio"
  >,
): void {
  const { longEdge, keyframeIntervalSeconds: interval, audio } = request;
  if (
    longEdge !== undefined &&
    !(
      Number.isSafeInteger(longEdge) &&
      longEdge >= 2 &&
      longEdge <= MAX_CANVAS_DIMENSION
    )
  )
    invalidShape(
      `longEdge must be a whole number of pixels from 2 to ${MAX_CANVAS_DIMENSION}`,
    );
  if (
    interval !== undefined &&
    !(
      typeof interval === "number" &&
      interval > 0 &&
      interval <= MAX_PROXY_KEYFRAME_INTERVAL_SECONDS
    )
  )
    invalidShape(
      `keyframeIntervalSeconds must be a number above 0 and at most ${MAX_PROXY_KEYFRAME_INTERVAL_SECONDS}`,
    );
  if (audio !== undefined && !Object.hasOwn(PROXY_AUDIO, audio))
    invalidShape("audio must be copy_or_aac, aac or discard");
}

const MEDIA_PURPOSES: Keys<Record<MediaPurpose, unknown>> = {
  preview: true,
  preview_proxy: true,
  thumbnail: true,
  remote_edit: true,
  export_original: true,
  export_proxy: true,
};

export function checkPurpose(purpose: unknown): void {
  if (
    purpose !== undefined &&
    !(typeof purpose === "string" && Object.hasOwn(MEDIA_PURPOSES, purpose))
  )
    invalidShape(
      `purpose must be one of ${Object.keys(MEDIA_PURPOSES).join(", ")}`,
    );
}

const COMPOSE_ACTIONS: Keys<Record<ComposeAction, unknown>> = {
  compile: true,
  bind: true,
  dataSchema: true,
  lint: true,
  requirements: true,
  templates: true,
};

export function checkComposeAction(action: unknown): void {
  if (!(typeof action === "string" && Object.hasOwn(COMPOSE_ACTIONS, action)))
    invalidShape(
      `compose takes an action: ${Object.keys(COMPOSE_ACTIONS).join(", ")}`,
    );
}

export function checkOverwrite(overwrite: unknown): void {
  if (overwrite !== undefined && typeof overwrite !== "boolean")
    throw new Alpha2HostError(
      "INVALID_INPUT",
      "overwrite must be true or false",
    );
}

export function validateExportRequest(
  request: ExportProjectRequest | AudioExportProjectRequest,
): void {
  const integer = (value: number): boolean => Number.isSafeInteger(value);
  if (
    !integer(request.startTicks) ||
    !integer(request.endTicks) ||
    request.endTicks <= request.startTicks
  ) {
    throw new Alpha2HostError(
      "INVALID_INPUT",
      "export range must be a non-empty integer tick range",
    );
  }
  if (request.startTicks < 0) invalidShape("startTicks must be 0 or more");
  if (
    !isRecord(request.frameRate) ||
    !Number.isSafeInteger(request.frameRate.num) ||
    request.frameRate.num <= 0 ||
    !Number.isSafeInteger(request.frameRate.den) ||
    request.frameRate.den <= 0
  ) {
    throw new Alpha2HostError(
      "INVALID_INPUT",
      "frameRate must be a positive rational",
    );
  }
  for (const [field, value] of Object.entries(request.memory ?? {})) {
    if (field === "scale") {
      if (
        value !== undefined &&
        (typeof value !== "number" || !(value > 0 && value <= 1))
      )
        throw new Alpha2HostError(
          "INVALID_INPUT",
          "memory.scale must be above 0 and at most 1",
        );
      continue;
    }
    if (
      ![
        "inFlightBytes",
        "decodeQueueBytes",
        "reverseCacheBytes",
        "audioWindowBytes",
        "providerSourceBytes",
        "decoderSessionBytes",
        "remoteCacheBytes",
      ].includes(field)
    )
      throw new Alpha2HostError(
        "INVALID_INPUT",
        `memory has an unknown field "${field}"`,
      );
    if (value !== undefined && (!Number.isSafeInteger(value) || value <= 0))
      throw new Alpha2HostError(
        "INVALID_INPUT",
        `memory.${field} must be a positive byte count`,
      );
  }
  validateRenderInputs(request, {
    effectResources: request.includeVideo !== false,
  });
  if (typeof request.output !== "string" || request.output.length === 0) {
    throw new Alpha2HostError("INVALID_INPUT", "output must not be empty");
  }
  checkOverwrite(request.overwrite);
  checkVideoDecode("videoDecode", request.videoDecode);
  checkRenderer("renderer", request.renderer);
  // Apply the engine's container policy here so a bad format never starts a host.
  const video = request as Pick<
    ExportProjectRequest,
    "videoCodec" | "alpha" | "bitDepth" | "videoEncoder"
  >;
  for (const [field, value] of [
    ["container", request.container],
    ["videoCodec", video.videoCodec],
    ["audioCodec", request.audioCodec],
  ] as const) {
    if (
      value !== undefined &&
      (typeof value !== "string" || value.length === 0)
    )
      throw new Alpha2HostError(
        "INVALID_INPUT",
        `${field} must be a non-empty string`,
      );
  }
  if (video.alpha !== undefined && typeof video.alpha !== "boolean")
    throw new Alpha2HostError("INVALID_INPUT", "alpha must be true or false");
  for (const field of ["includeVideo", "includeAudio"] as const) {
    const value: unknown = request[field];
    if (value !== undefined && typeof value !== "boolean")
      throw new Alpha2HostError(
        "INVALID_INPUT",
        `${field} must be true or false`,
      );
  }
  const includeVideo = request.includeVideo !== false;
  const includeAudio = request.includeAudio !== false;
  if (!includeVideo && !includeAudio)
    throw new Alpha2HostError(
      "INVALID_INPUT",
      "includeVideo: false writes the export's audio alone and needs includeAudio: true",
    );
  if (!includeVideo)
    for (const [field, named] of [
      ["alpha", video.alpha === true],
      ["bitDepth", video.bitDepth !== undefined],
      ["videoEncoder", video.videoEncoder !== undefined],
    ] as const)
      if (named)
        throw new Alpha2HostError(
          "INVALID_INPUT",
          `${field} describes the export's video, and includeVideo is false`,
        );
  try {
    const format = resolveEngineExportFormat({
      extension: extname(request.output).slice(1),
      ...(request.container === undefined
        ? {}
        : { container: request.container }),
      ...(video.videoCodec === undefined
        ? {}
        : { videoCodec: video.videoCodec }),
      ...(request.audioCodec === undefined
        ? {}
        : { audioCodec: request.audioCodec }),
      includeVideo,
      includeAudio,
    });
    if (format.videoCodec !== null)
      resolvePixels(format.videoCodec, format.container, {
        ...(video.bitDepth === undefined ? {} : { bitDepth: video.bitDepth }),
        alpha: video.alpha === true,
      });
  } catch (error) {
    if (error instanceof ExportFormatError)
      throw new Alpha2HostError("INVALID_INPUT", error.message);
    throw error;
  }
  validateStems(request.stems, includeAudio);
  if (
    video.videoEncoder !== undefined &&
    (typeof video.videoEncoder !== "string" || video.videoEncoder.length === 0)
  ) {
    throw new Alpha2HostError(
      "INVALID_INPUT",
      "videoEncoder must be a non-empty FFmpeg encoder name",
    );
  }
  if (
    request.strategy !== undefined &&
    !["render", "prefer-copy", "require-copy"].includes(request.strategy)
  ) {
    throw new Alpha2HostError(
      "INVALID_INPUT",
      "strategy must be render, prefer-copy, or require-copy",
    );
  }
  if (
    request.inputPolicy !== undefined &&
    !["auto", "gpu-required", "cpu-readback"].includes(request.inputPolicy)
  ) {
    throw new Alpha2HostError(
      "INVALID_INPUT",
      "inputPolicy must be auto, gpu-required, or cpu-readback",
    );
  }
  validateQuality("videoQuality", request.videoQuality, [
    "bitrate",
    "mode",
    "quantizer",
  ]);
  validateQuality("audioQuality", request.audioQuality, ["bitrate"]);
  validateLoudness(request);
  const cache = request.renderCache;
  if (
    cache !== undefined &&
    (!isRecord(cache) ||
      typeof cache.directory !== "string" ||
      cache.directory.length === 0 ||
      (cache.quotaBytes !== undefined &&
        (!Number.isSafeInteger(cache.quotaBytes) || cache.quotaBytes <= 0)) ||
      (cache.backlog !== undefined &&
        cache.backlog !== "skip" &&
        cache.backlog !== "wait"))
  )
    throw new Alpha2HostError(
      "INVALID_INPUT",
      'renderCache takes a non-empty directory, an optional positive integer quotaBytes, and an optional backlog "skip" or "wait"',
    );
}

export function validateMediaPaths(
  request: Pick<
    ConformRequest,
    "assets" | "proxies" | "frames" | "remoteContentHash"
  >,
  assetsRequired: boolean,
): void {
  if (assetsRequired && request.assets === undefined)
    invalidShape("assets must map source ids to paths");
  checkPathRecord("assets", request.assets, "asset path");
  if (
    request.remoteContentHash !== undefined &&
    request.remoteContentHash !== "skip" &&
    request.remoteContentHash !== "verify"
  ) {
    throw new Alpha2HostError(
      "INVALID_INPUT",
      'remoteContentHash must be "skip" or "verify"',
    );
  }
  if (request.proxies !== undefined) {
    if (!isRecord(request.proxies))
      invalidShape("proxies must map source ids to lists of proxy files");
    for (const [id, files] of Object.entries(request.proxies))
      if (
        !Array.isArray(files) ||
        !files.every((file) => isRecord(file) && nonEmptyString(file.path))
      )
        invalidShape(
          `proxies for source ${id} must be a list of { path } proxy files`,
        );
  }
  if (request.frames !== undefined) {
    if (!isRecord(request.frames))
      invalidShape("frames must map source ids to lists of frame files");
    for (const [id, files] of Object.entries(request.frames))
      if (
        !Array.isArray(files) ||
        !files.every((file) => file === null || nonEmptyString(file))
      )
        invalidShape(
          `frames for source ${id} must be a list of frame file paths, null for a gap`,
        );
  }
}

export function checkFontPaths(fonts: unknown): void {
  if (
    fonts !== undefined &&
    (!Array.isArray(fonts) || !fonts.every(nonEmptyString))
  )
    invalidShape("fonts must be a list of font file paths");
}

function checkPathRecord(field: string, value: unknown, what: string): void {
  if (value === undefined) return;
  if (!isRecord(value)) invalidShape(`${field} must map ids to paths`);
  for (const [id, path] of Object.entries(value))
    if (!nonEmptyString(path))
      invalidShape(`${what} for ${id} must be a non-empty string`);
}

export function requireRequest(request: unknown, method: string): void {
  if (!isRecord(request)) invalidShape(`${method} takes a request object`);
}

export function invalidShape(message: string): never {
  throw new Alpha2HostError("INVALID_INPUT", message);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function nonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0;
}

const MAX_EXPORT_STEMS = 32;

/** Mirrors the host's `stems` checks and messages. */
function validateStems(
  stems: readonly ExportStem[] | undefined,
  includeAudio: boolean,
): void {
  if (stems === undefined) return;
  const invalid = (message: string): never => {
    throw new Alpha2HostError("INVALID_INPUT", message);
  };
  if (!Array.isArray(stems)) invalid("stems must be an array");
  if (stems.length > 0 && !includeAudio)
    invalid(
      "stems are written from the export's audio and need includeAudio: true",
    );
  if (stems.length > MAX_EXPORT_STEMS)
    invalid(
      `stems has ${stems.length} entries; an export writes at most ${MAX_EXPORT_STEMS}`,
    );
  stems.forEach((stem: ExportStem | null, index) => {
    if (typeof stem !== "object" || stem === null)
      return invalid(`stems[${index}] must be an object`);
    const node: unknown = stem.node;
    const ids =
      typeof node === "object" && node !== null
        ? Object.entries(node as Record<string, unknown>)
        : [];
    const [kind, id] = ids[0] ?? [];
    if (
      ids.length !== 1 ||
      (kind !== "track" && kind !== "bus") ||
      typeof id !== "string" ||
      id.length === 0
    )
      invalid(
        `stems[${index}].node must be { track: id } or { bus: id }, one of them`,
      );
    const tap: unknown = stem.tap;
    if (tap !== undefined && tap !== "post_fader" && tap !== "pre_fader")
      invalid(`stems[${index}].tap must be post_fader or pre_fader`);
    if (typeof stem.output !== "string" || stem.output.length === 0)
      invalid(`stems[${index}].output must not be empty`);
    const codec: unknown = stem.audioCodec;
    if (codec !== undefined && (typeof codec !== "string" || codec === ""))
      invalid(`stems[${index}].audioCodec must be a non-empty string`);
    try {
      resolveEngineExportFormat({
        extension: extname(stem.output).slice(1),
        ...(stem.audioCodec === undefined
          ? {}
          : { audioCodec: stem.audioCodec }),
        includeVideo: false,
      });
    } catch (error) {
      if (!(error instanceof ExportFormatError)) throw error;
      const field = error.reason.includes("audio-codec")
        ? "audioCodec"
        : "output";
      invalid(`stems[${index}].${field}: ${error.message}`);
    }
    if (stem.audioQuality !== undefined)
      validateQuality("audioQuality", stem.audioQuality, ["bitrate"]);
  });
}

/** Mirrors the host's `loudness` checks and messages. */
function validateLoudness(
  request: ExportProjectRequest | AudioExportProjectRequest,
): void {
  const loudness = request.loudness;
  if (loudness === undefined) return;
  const invalid = (message: string): never => {
    throw new Alpha2HostError("INVALID_INPUT", message);
  };
  if (typeof loudness !== "object" || loudness === null)
    invalid("loudness must be an object { targetLufs, truePeakCeilingDbtp? }");
  const unknown = Object.keys(loudness).find(
    (key) => key !== "targetLufs" && key !== "truePeakCeilingDbtp",
  );
  if (unknown !== undefined)
    invalid(
      `loudness has an unknown key "${unknown}"; it takes targetLufs and truePeakCeilingDbtp`,
    );
  const within = (
    key: "targetLufs" | "truePeakCeilingDbtp",
    low: number,
  ): void => {
    const value = loudness[key];
    if (typeof value !== "number" || !(value >= low && value <= 0))
      invalid(`loudness.${key} must be within ${low}..=0, received ${value}`);
  };
  within("targetLufs", -60);
  if (loudness.truePeakCeilingDbtp !== undefined)
    within("truePeakCeilingDbtp", -20);
  if (request.includeAudio === false)
    invalid(
      "loudness normalizes the export's audio and needs includeAudio: true",
    );
}

/** Mirrors the host's checks so the error comes before a process starts. */
function validateQuality(
  field: "videoQuality" | "audioQuality",
  quality: unknown,
  keys: readonly string[],
): void {
  if (quality === undefined) return;
  const invalid = (message: string): never => {
    throw new Alpha2HostError("INVALID_INPUT", `${field}${message}`);
  };
  if (typeof quality === "string") {
    if (!(QUALITY_LEVELS as readonly string[]).includes(quality))
      invalid(
        ` must be one of ${QUALITY_LEVELS.join(", ")}, received "${quality}"`,
      );
    return;
  }
  if (typeof quality !== "object" || quality === null || Array.isArray(quality))
    invalid(" must be a quality level name or an explicit rate object");
  const rate = quality as Record<string, unknown>;
  const unknown = Object.keys(rate).find((key) => !keys.includes(key));
  if (unknown !== undefined)
    invalid(
      ` has an unknown key "${unknown}"; an explicit rate takes ${keys.join(" and ")}`,
    );
  if (
    typeof rate.bitrate !== "number" ||
    !Number.isSafeInteger(rate.bitrate) ||
    rate.bitrate <= 0
  )
    invalid(".bitrate must be a positive integer number of bits per second");
  if (
    rate.mode !== undefined &&
    rate.mode !== "constant" &&
    rate.mode !== "variable"
  )
    invalid('.mode must be "constant" or "variable"');
  if (
    rate.quantizer !== undefined &&
    (typeof rate.quantizer !== "number" ||
      !Number.isInteger(rate.quantizer) ||
      rate.quantizer < 0 ||
      rate.quantizer > 255)
  )
    invalid(".quantizer must be an integer from 0 to 255");
}

export function proxiesPayload(
  proxies: Readonly<Record<string, readonly ProxyFile[]>> | undefined,
): Record<string, unknown[]> {
  return Object.fromEntries(
    Object.entries(proxies ?? {}).map(([id, files]) => [
      id,
      files.map((file) => ({
        path: absolutePath(file.path),
        ...(file.madeFrom === undefined ? {} : { madeFrom: file.madeFrom }),
        ...(file.colorPipeline === undefined
          ? {}
          : { colorPipeline: file.colorPipeline }),
      })),
    ]),
  );
}
