import { canEncodeVideo, Quality } from "mediabunny";
import { activeTimeout } from "../active-clock.js";
import type {
  EncoderProbeOutcome,
  VideoLatencyProbe,
} from "../export-metrics.js";
import type { VideoRateControl } from "../rate-control.js";

export function videoEncoderQuality(rate: VideoRateControl): Quality {
  return new Quality({
    bitrate: rate.bitrate,
    bitrateMode: rate.bitrateMode,
    ...(rate.quantizer === undefined ? {} : { quantizer: rate.quantizer }),
  });
}

export type AvcProfile = "High" | "Main" | "Constrained Baseline";

export interface VideoEncoderProfile {
  readonly profile: AvcProfile;
  readonly codecString: string;
}

/** A profile asked for and refused before the one the export opened. */
export interface VideoEncoderFallback {
  readonly encoder: string;
  readonly profile: AvcProfile;
  readonly reason: "unsupported";
  readonly detail: string;
}

/** How a video track is encoded, as {@link canEncodeVideoTrack} chose it. */
export interface VideoTrackEncoding {
  /** Undefined for codecs other than H.264, which open with mediabunny's own. */
  readonly codecString?: string;
  readonly profile?: AvcProfile;
  /** Profiles asked for first and refused; empty when High is encoded. */
  readonly fallbacks: readonly VideoEncoderFallback[];
}

const AVC_PROFILES: readonly {
  readonly profile: AvcProfile;
  readonly prefix: string;
}[] = [
  { profile: "High", prefix: "6400" },
  { profile: "Main", prefix: "4d00" },
  // constraint_set0, 1 and 2: decodable by Baseline, Main and Extended decoders.
  { profile: "Constrained Baseline", prefix: "42e0" },
];

/**
 * H.264 levels by macroblocks per frame (MaxFS), macroblocks per second (MaxMBPS) and bitrate
 * (MaxBR), ITU-T H.264 Table A-1. Mirrors `avc_level` in alpha2-host-media.
 */
const AVC_LEVELS: readonly {
  readonly macroblocks: number;
  readonly macroblocksPerSecond: number;
  readonly bitrate: number;
  readonly level: number;
}[] = [
  {
    macroblocks: 99,
    macroblocksPerSecond: 1_485,
    bitrate: 64_000,
    level: 0x0a,
  },
  {
    macroblocks: 396,
    macroblocksPerSecond: 3_000,
    bitrate: 192_000,
    level: 0x0b,
  },
  {
    macroblocks: 396,
    macroblocksPerSecond: 6_000,
    bitrate: 384_000,
    level: 0x0c,
  },
  {
    macroblocks: 396,
    macroblocksPerSecond: 11_880,
    bitrate: 768_000,
    level: 0x0d,
  },
  {
    macroblocks: 396,
    macroblocksPerSecond: 11_880,
    bitrate: 2_000_000,
    level: 0x14,
  },
  {
    macroblocks: 792,
    macroblocksPerSecond: 19_800,
    bitrate: 4_000_000,
    level: 0x15,
  },
  {
    macroblocks: 1_620,
    macroblocksPerSecond: 20_250,
    bitrate: 4_000_000,
    level: 0x16,
  },
  {
    macroblocks: 1_620,
    macroblocksPerSecond: 40_500,
    bitrate: 10_000_000,
    level: 0x1e,
  },
  {
    macroblocks: 3_600,
    macroblocksPerSecond: 108_000,
    bitrate: 14_000_000,
    level: 0x1f,
  },
  {
    macroblocks: 5_120,
    macroblocksPerSecond: 216_000,
    bitrate: 20_000_000,
    level: 0x20,
  },
  {
    macroblocks: 8_192,
    macroblocksPerSecond: 245_760,
    bitrate: 20_000_000,
    level: 0x28,
  },
  {
    macroblocks: 8_192,
    macroblocksPerSecond: 245_760,
    bitrate: 50_000_000,
    level: 0x29,
  },
  {
    macroblocks: 8_704,
    macroblocksPerSecond: 522_240,
    bitrate: 50_000_000,
    level: 0x2a,
  },
  {
    macroblocks: 22_080,
    macroblocksPerSecond: 589_824,
    bitrate: 135_000_000,
    level: 0x32,
  },
  {
    macroblocks: 36_864,
    macroblocksPerSecond: 983_040,
    bitrate: 240_000_000,
    level: 0x33,
  },
  {
    macroblocks: 36_864,
    macroblocksPerSecond: 2_073_600,
    bitrate: 240_000_000,
    level: 0x34,
  },
  {
    macroblocks: 139_264,
    macroblocksPerSecond: 4_177_920,
    bitrate: 240_000_000,
    level: 0x3c,
  },
  {
    macroblocks: 139_264,
    macroblocksPerSecond: 8_355_840,
    bitrate: 480_000_000,
    level: 0x3d,
  },
  {
    macroblocks: 139_264,
    macroblocksPerSecond: 16_711_680,
    bitrate: 800_000_000,
    level: 0x3e,
  },
];

/**
 * The H.264 profiles {@link canEncodeVideoTrack} tries, in order (High, Main, Constrained
 * Baseline), at the lowest level that holds the frame size at `frameRate` and the bitrate. Empty
 * for other codecs.
 */
export function videoEncoderProfiles(
  codec: "avc" | "hevc" | "vp9" | "av1",
  options: {
    readonly width: number;
    readonly height: number;
    readonly frameRate: { readonly num: number; readonly den: number };
    readonly rate: VideoRateControl;
  },
): readonly VideoEncoderProfile[] {
  if (codec !== "avc") return [];
  const widthMacroblocks = Math.ceil(options.width / 16);
  const heightMacroblocks = Math.ceil(options.height / 16);
  const macroblocks = widthMacroblocks * heightMacroblocks;
  const side = Math.max(widthMacroblocks, heightMacroblocks);
  const { num, den } = options.frameRate;
  const level = (
    AVC_LEVELS.find(
      (entry) =>
        macroblocks <= entry.macroblocks &&
        side * side <= 8 * entry.macroblocks &&
        macroblocks * num <= entry.macroblocksPerSecond * den &&
        options.rate.bitrate <= entry.bitrate,
    ) ?? AVC_LEVELS[AVC_LEVELS.length - 1]
  ).level
    .toString(16)
    .padStart(2, "0");
  return AVC_PROFILES.map(({ profile, prefix }) => ({
    profile,
    codecString: `avc1.${prefix}${level}`,
  }));
}

/**
 * How this browser encodes `codec` video at `width`x`height` with `rate`, or `null` when it does
 * not. H.264 picks the first accepted of {@link videoEncoderProfiles}: pass its `codecString` to
 * the sink and report its `fallbacks`.
 */
export async function canEncodeVideoTrack(
  codec: "avc" | "hevc" | "vp9" | "av1",
  options: {
    readonly width: number;
    readonly height: number;
    readonly frameRate: { readonly num: number; readonly den: number };
    readonly rate: VideoRateControl;
  },
): Promise<VideoTrackEncoding | null> {
  const encodes = (fullCodecString?: string) =>
    canEncodeVideo(codec, {
      width: options.width,
      height: options.height,
      quality: videoEncoderQuality(options.rate),
      ...(fullCodecString === undefined ? {} : { fullCodecString }),
    }).catch(() => false);
  const profiles = videoEncoderProfiles(codec, options);
  if (profiles.length === 0)
    return (await encodes()) ? { fallbacks: [] } : null;
  const fallbacks: VideoEncoderFallback[] = [];
  for (const { profile, codecString } of profiles) {
    if (await encodes(codecString)) return { codecString, profile, fallbacks };
    fallbacks.push({
      encoder: codecString,
      profile,
      reason: "unsupported",
      detail: `this browser does not encode H.264 ${profile} profile at ${options.width}x${options.height}`,
    });
  }
  return null;
}

/** Whether this browser has a software encoder for this configuration. */
export async function canEncodeInSoftware(
  codec: "avc" | "hevc" | "vp9" | "av1",
  options: {
    readonly width: number;
    readonly height: number;
    readonly rate: VideoRateControl;
    readonly codecString?: string;
  },
): Promise<boolean> {
  return canEncodeVideo(codec, {
    width: options.width,
    height: options.height,
    quality: videoEncoderQuality(options.rate),
    hardwareAcceleration: "prefer-software",
    ...(options.codecString === undefined
      ? {}
      : { fullCodecString: options.codecString }),
  }).catch(() => false);
}

/** The picture a 10-bit codec string is chosen for. */
export interface TenBitPicture {
  readonly width: number;
  readonly height: number;
  /** Bits per second. */
  readonly bitrate: number;
  /** Without it, the luma sample rate is not checked. */
  readonly frameRate?: { readonly num: number; readonly den: number };
}

interface CodecLevel {
  readonly lumaSamples: number;
  readonly maxWidth: number;
  readonly maxHeight: number;
  readonly lumaSamplesPerSecond: number;
  readonly mainTierBitrate: number;
  readonly label: string;
}

/**
 * VP9 levels by MaxLumaPictureSize, MaxLumaPictureBreadth, MaxLumaSampleRate and MaxBitrate, VP9
 * bitstream specification Annex A (as libvpx's `vp9_level_defs`).
 */
const VP9_LEVELS: readonly CodecLevel[] = [
  [36_864, 512, 829_440, 200, 10],
  [73_728, 768, 2_764_800, 800, 11],
  [122_880, 960, 4_608_000, 1_800, 20],
  [245_760, 1_344, 9_216_000, 3_600, 21],
  [552_960, 2_048, 20_736_000, 7_200, 30],
  [983_040, 2_752, 36_864_000, 12_000, 31],
  [2_228_224, 4_160, 83_558_400, 18_000, 40],
  [2_228_224, 4_160, 160_432_128, 30_000, 41],
  [8_912_896, 8_384, 311_951_360, 60_000, 50],
  [8_912_896, 8_384, 588_251_136, 120_000, 51],
  [8_912_896, 8_384, 1_176_502_272, 180_000, 52],
  [35_651_584, 16_832, 1_176_502_272, 180_000, 60],
  [35_651_584, 16_832, 2_353_004_544, 240_000, 61],
  [35_651_584, 16_832, 4_706_009_088, 480_000, 62],
].map(([pictureSize, breadth, sampleRate, kbps, level]) => ({
  lumaSamples: pictureSize,
  maxWidth: breadth,
  maxHeight: breadth,
  lumaSamplesPerSecond: sampleRate,
  mainTierBitrate: kbps * 1_000,
  label: level.toString(),
}));

/**
 * AV1 levels by MaxPicSize, MaxHSize, MaxVSize, MaxDisplayRate and MainMbps, AV1 specification
 * Annex A.3, labelled by `seq_level_idx`.
 */
const AV1_LEVELS: readonly CodecLevel[] = [
  [147_456, 2_048, 1_152, 4_423_680, 1.5, 0],
  [278_784, 2_816, 1_584, 8_363_520, 3, 1],
  [665_856, 4_352, 2_448, 19_975_680, 6, 4],
  [1_065_024, 5_504, 3_096, 31_950_720, 10, 5],
  [2_359_296, 6_144, 3_456, 70_778_880, 12, 8],
  [2_359_296, 6_144, 3_456, 141_557_760, 20, 9],
  [8_912_896, 8_192, 4_352, 267_386_880, 30, 12],
  [8_912_896, 8_192, 4_352, 534_773_760, 40, 13],
  [8_912_896, 8_192, 4_352, 1_069_547_520, 60, 14],
  [8_912_896, 8_192, 4_352, 1_069_547_520, 60, 15],
  [35_651_584, 16_384, 8_704, 1_069_547_520, 60, 16],
  [35_651_584, 16_384, 8_704, 2_139_095_040, 100, 17],
  [35_651_584, 16_384, 8_704, 4_278_190_080, 160, 18],
  [35_651_584, 16_384, 8_704, 4_278_190_080, 160, 19],
].map(([pictureSize, maxWidth, maxHeight, sampleRate, mbps, index]) => ({
  lumaSamples: pictureSize,
  maxWidth,
  maxHeight,
  lumaSamplesPerSecond: sampleRate,
  mainTierBitrate: mbps * 1_000_000,
  label: index.toString().padStart(2, "0"),
}));

/**
 * HEVC levels by MaxLumaPs (each side at most `sqrt(8 * MaxLumaPs)`, A.4.1), MaxLumaSr and the
 * Main tier MaxBR, H.265 Tables A.8 and A.9, labelled by `general_level_idc`.
 */
const HEVC_LEVELS: readonly CodecLevel[] = [
  [36_864, 552_960, 128, 30],
  [122_880, 3_686_400, 1_500, 60],
  [245_760, 7_372_800, 3_000, 63],
  [552_960, 16_588_800, 6_000, 90],
  [983_040, 33_177_600, 10_000, 93],
  [2_228_224, 66_846_720, 12_000, 120],
  [2_228_224, 133_693_440, 20_000, 123],
  [8_912_896, 267_386_880, 25_000, 150],
  [8_912_896, 534_773_760, 40_000, 153],
  [8_912_896, 1_069_547_520, 60_000, 156],
  [35_651_584, 1_069_547_520, 60_000, 180],
  [35_651_584, 2_139_095_040, 120_000, 183],
  [35_651_584, 4_278_190_080, 240_000, 186],
].map(([pictureSize, sampleRate, kbps, idc]) => ({
  lumaSamples: pictureSize,
  maxWidth: Math.floor(Math.sqrt(8 * pictureSize)),
  maxHeight: Math.floor(Math.sqrt(8 * pictureSize)),
  lumaSamplesPerSecond: sampleRate,
  mainTierBitrate: kbps * 1_000,
  label: idc.toString(),
}));

function lowestLevel(
  levels: readonly CodecLevel[],
  picture: TenBitPicture,
): string {
  const { width, height, bitrate, frameRate } = picture;
  const samples = width * height;
  return (
    levels.find(
      (level) =>
        samples <= level.lumaSamples &&
        width <= level.maxWidth &&
        height <= level.maxHeight &&
        bitrate <= level.mainTierBitrate &&
        (frameRate === undefined ||
          samples * frameRate.num <=
            level.lumaSamplesPerSecond * frameRate.den),
    ) ?? levels[levels.length - 1]
  ).label;
}

function validateTenBitPicture(picture: TenBitPicture): void {
  const { width, height, bitrate, frameRate } = picture;
  if (
    !Number.isSafeInteger(width) ||
    !Number.isSafeInteger(height) ||
    width <= 0 ||
    height <= 0
  )
    throw new RangeError("width and height must be positive safe integers");
  if (!Number.isFinite(bitrate) || bitrate <= 0)
    throw new RangeError("bitrate must be a positive finite number");
  if (
    frameRate !== undefined &&
    !(
      Number.isFinite(frameRate.num) &&
      Number.isFinite(frameRate.den) &&
      frameRate.num > 0 &&
      frameRate.den > 0
    )
  )
    throw new RangeError("frameRate must have a positive finite num and den");
}

/**
 * The 10-bit codec string for `codec` at the lowest level that holds `picture` (Main 10 or
 * profile 2, Main tier); past the highest level, the highest. `undefined` for H.264, which
 * browsers do not encode at 10 bits. Throws `RangeError` for a picture that is not positive and
 * finite.
 */
export function tenBitCodecString(
  codec: "avc" | "hevc" | "vp9" | "av1",
  picture: TenBitPicture,
): string | undefined {
  validateTenBitPicture(picture);
  switch (codec) {
    case "vp9":
      return `vp09.02.${lowestLevel(VP9_LEVELS, picture)}.10`;
    case "av1":
      return `av01.0.${lowestLevel(AV1_LEVELS, picture)}M.10`;
    case "hevc":
      return `hvc1.2.4.L${lowestLevel(HEVC_LEVELS, picture)}.B0`;
    default:
      return undefined;
  }
}

const PIXEL_PROBE_WIDTH = 64;
const PIXEL_PROBE_HEIGHT = 64;
const PIXEL_PROBE_BITRATE = 500_000;
const PIXEL_PROBE_TIMEOUT_MS = 3_000;

/**
 * Whether this browser encodes `codec` in `pixels` (alpha, 10 bits, or both). With 10 bits it
 * asks for the {@link tenBitCodecString} of `picture` at `picture`'s size, bitrate and frame
 * rate; `picture` is then required (`RangeError` without it). Encodes one real small frame, since
 * `isConfigSupported` can claim alpha that is then dropped.
 */
export async function canEncodePixels(
  codec: "avc" | "hevc" | "vp9" | "av1",
  pixels: { readonly bitDepth: 8 | 10; readonly alpha: boolean },
  picture?: TenBitPicture,
): Promise<boolean> {
  if (pixels.bitDepth === 8 && !pixels.alpha) return true;
  if (pixels.bitDepth === 10 && picture === undefined)
    throw new RangeError("a 10-bit probe needs the picture it encodes");
  const tenBit = pixels.bitDepth === 10 ? picture : undefined;
  const codecString =
    tenBit !== undefined
      ? tenBitCodecString(codec, tenBit)
      : LATENCY_PROBE_CODECS[codec];
  if (typeof VideoEncoder === "undefined" || typeof VideoFrame === "undefined")
    return false;
  if (codecString === undefined) return false;
  const alpha = pixels.alpha ? { alpha: "keep" as const } : {};
  const config: VideoEncoderConfig = {
    codec: codecString,
    width: PIXEL_PROBE_WIDTH,
    height: PIXEL_PROBE_HEIGHT,
    bitrate: Math.min(PIXEL_PROBE_BITRATE, tenBit?.bitrate ?? Infinity),
    framerate: 30,
    ...alpha,
  };
  const asked: VideoEncoderConfig =
    tenBit === undefined
      ? config
      : {
          codec: codecString,
          width: tenBit.width,
          height: tenBit.height,
          bitrate: tenBit.bitrate,
          ...(tenBit.frameRate === undefined
            ? {}
            : { framerate: tenBit.frameRate.num / tenBit.frameRate.den }),
          ...alpha,
        };
  try {
    if (!(await VideoEncoder.isConfigSupported(asked)).supported) return false;
  } catch {
    return false;
  }
  const format = `I420${pixels.alpha ? "A" : ""}${pixels.bitDepth === 10 ? "P10" : ""}`;
  const samples = PIXEL_PROBE_WIDTH * PIXEL_PROBE_HEIGHT;
  const bytes = pixels.bitDepth === 10 ? 2 : 1;
  const planes = (1.5 + (pixels.alpha ? 1 : 0)) * samples * bytes;
  let encoder: VideoEncoder | undefined;
  const probeDone = new AbortController();
  try {
    let kept = false;
    let failed = false;
    let settle = () => {};
    const output = new Promise<void>((resolve) => (settle = resolve));
    encoder = new VideoEncoder({
      output: (_chunk, metadata) => {
        // `alphaSideData` is newer than the DOM types this package builds with.
        const alpha = (metadata as { alphaSideData?: unknown } | undefined)
          ?.alphaSideData;
        kept = !pixels.alpha || alpha !== undefined;
        settle();
      },
      error: () => {
        failed = true;
        settle();
      },
    });
    encoder.configure(config);
    const frame = new VideoFrame(new Uint8Array(planes), {
      format: format as VideoPixelFormat,
      codedWidth: PIXEL_PROBE_WIDTH,
      codedHeight: PIXEL_PROBE_HEIGHT,
      timestamp: 0,
    });
    try {
      encoder.encode(frame, { keyFrame: true });
    } finally {
      frame.close();
    }
    await Promise.race([
      output,
      encoder.flush().catch(() => (failed = true)),
      activeTimeout(PIXEL_PROBE_TIMEOUT_MS, probeDone.signal),
    ]);
    return kept && !failed;
  } catch {
    return false;
  } finally {
    probeDone.abort();
    try {
      if (encoder?.state !== "closed") encoder?.close();
    } catch {
      // Already closed by its own failure.
    }
  }
}

export type VideoEncoderLatencyMode = "quality" | "realtime";

const LATENCY_PROBE_CODECS = {
  avc: "avc1.64001e",
  hevc: "hev1.1.6.L93.B0",
  vp9: "vp09.00.10.08",
  av1: "av01.0.04M.08",
} as const;
const LATENCY_PROBE_WIDTH = 320;
const LATENCY_PROBE_HEIGHT = 240;
/** More frames than Safari's encoder takes in before it stops. */
const LATENCY_PROBE_FRAMES = 6;
const LATENCY_PROBE_TIMEOUT_MS = 1_500;
interface LatencyMeasurement {
  readonly probe: VideoLatencyProbe;
  /** False when a probe only timed out; such an answer is not reused. */
  readonly definitive: boolean;
}

const latencyModes = new Map<
  keyof typeof LATENCY_PROBE_CODECS,
  Promise<LatencyMeasurement>
>();

/** `"realtime"` only where a quality-mode encoder outputs nothing (Safari 27's H.264). */
export async function videoEncoderLatencyMode(
  codec: "avc" | "hevc" | "vp9" | "av1",
): Promise<VideoEncoderLatencyMode> {
  return (await videoEncoderLatencyProbe(codec)).mode;
}

/** {@link videoEncoderLatencyMode} with how it was measured. */
export async function videoEncoderLatencyProbe(
  codec: "avc" | "hevc" | "vp9" | "av1",
): Promise<VideoLatencyProbe> {
  const known = latencyModes.get(codec);
  if (known !== undefined) {
    const { probe, definitive } = await known;
    if (definitive) return { ...probe, cached: true };
  }
  const measuring = measureLatencyMode(codec);
  latencyModes.set(codec, measuring);
  const { probe, definitive } = await measuring;
  if (!definitive && latencyModes.get(codec) === measuring)
    latencyModes.delete(codec);
  return probe;
}

async function measureLatencyMode(
  codec: keyof typeof LATENCY_PROBE_CODECS,
): Promise<LatencyMeasurement> {
  const started = performance.now();
  const answer = (
    mode: VideoEncoderLatencyMode,
    outcome: VideoLatencyProbe["outcome"],
    definitive: boolean,
  ): LatencyMeasurement => ({
    probe: { mode, ms: performance.now() - started, outcome, cached: false },
    definitive,
  });
  if (typeof VideoEncoder === "undefined")
    return answer("quality", "unavailable", true);
  // One at a time: on Chrome a concurrent realtime encoder delays the quality one.
  const quality = await encoderPutsOut(codec, "quality");
  if (quality === "output") return answer("quality", quality, true);
  if (quality === "failed") return answer("quality", quality, false);
  const realtime = await encoderPutsOut(codec, "realtime");
  // A silent quality encoder never outputs, so use the realtime one even if it only timed out.
  if (quality === "silent" && realtime === "timed-out")
    return answer("realtime", realtime, false);
  if (realtime !== "output") return answer("quality", realtime, false);
  if (quality === "silent") return answer("realtime", realtime, true);
  // Retry the timed-out quality probe now that the encoder is warm.
  const warm = await encoderPutsOut(codec, "quality");
  if (warm === "output") return answer("quality", warm, true);
  if (warm === "timed-out" || warm === "silent")
    return answer("realtime", realtime, true);
  return answer("quality", warm, false);
}

async function encoderPutsOut(
  codec: keyof typeof LATENCY_PROBE_CODECS,
  latencyMode: VideoEncoderLatencyMode,
): Promise<EncoderProbeOutcome> {
  const config: VideoEncoderConfig = {
    codec: LATENCY_PROBE_CODECS[codec],
    width: LATENCY_PROBE_WIDTH,
    height: LATENCY_PROBE_HEIGHT,
    bitrate: 500_000,
    framerate: 30,
    latencyMode,
    ...(codec === "avc" ? { avc: { format: "avc" as const } } : {}),
  };
  try {
    if (!(await VideoEncoder.isConfigSupported(config)).supported)
      return "failed";
  } catch {
    return "failed";
  }
  let outputs = 0;
  let failed = false;
  let flushed = false;
  let encoder: VideoEncoder | undefined;
  const probeDone = new AbortController();
  let putOut = () => {};
  const firstOutput = new Promise<void>((resolve) => (putOut = resolve));
  try {
    encoder = new VideoEncoder({
      output: () => {
        outputs += 1;
        putOut();
      },
      error: () => (failed = true),
    });
    encoder.configure(config);
    const pixels = new Uint8Array(
      LATENCY_PROBE_WIDTH * LATENCY_PROBE_HEIGHT * 1.5,
    );
    for (let index = 0; index < LATENCY_PROBE_FRAMES; index += 1) {
      pixels.fill(16 + index * 32, 0, LATENCY_PROBE_WIDTH);
      const frame = new VideoFrame(pixels, {
        format: "I420",
        codedWidth: LATENCY_PROBE_WIDTH,
        codedHeight: LATENCY_PROBE_HEIGHT,
        timestamp: Math.round((index * 1_000_000) / 30),
        duration: Math.round(1_000_000 / 30),
      });
      try {
        encoder.encode(frame, { keyFrame: index === 0 });
      } finally {
        frame.close();
      }
    }
    await Promise.race([
      firstOutput,
      encoder.flush().then(
        () => (flushed = true),
        () => (failed = true),
      ),
      activeTimeout(LATENCY_PROBE_TIMEOUT_MS, probeDone.signal),
    ]);
    if (outputs > 0) return "output";
    if (failed) return "failed";
    return flushed ? "silent" : "timed-out";
  } catch {
    return "failed";
  } finally {
    probeDone.abort();
    try {
      if (encoder?.state !== "closed") encoder?.close();
    } catch {
      // Already closed by its own failure.
    }
  }
}
