import { canEncodeAudio, Quality } from "mediabunny";

const ENCODER_SAMPLE_RATES = {
  aac: [
    8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
    64_000, 88_200, 96_000,
  ],
  opus: [8_000, 12_000, 16_000, 24_000, 48_000],
} as const;

/** AAC-LC, as native hosts encode; mediabunny would pick HE-AAC at 24 kHz and below. */
export const AAC_CODEC_STRING = "mp4a.40.2";
export const AAC_FRAME_FRAMES = 1_024;
const RATE_PROBE_FRAMES = 4 * AAC_FRAME_FRAMES;
const RATE_PROBE_TIMEOUT_MS = 1_500;

const aacOutputRates = new Map<string, Promise<number | undefined>>();

/**
 * The rate to encode `codec` audio at for a project at `sampleRate`: the project rate if supported,
 * else the nearest higher supported rate, else the nearest lower; `null` for none. Pass it to
 * {@link MediabunnySink} as `audioSampleRate`.
 */
export async function audioEncoderSampleRate(
  codec: "aac" | "opus",
  options: {
    readonly sampleRate: number;
    readonly numberOfChannels: number;
    readonly bitrate: number;
  },
): Promise<number | null> {
  const rate = options.sampleRate;
  const carried: readonly number[] = ENCODER_SAMPLE_RATES[codec];
  const candidates = new Set([
    ...(codec === "opus" || carried.includes(rate) ? [rate] : []),
    ...carried.filter((candidate) => candidate > rate),
    ...carried.filter((candidate) => candidate < rate).reverse(),
  ]);
  for (const candidate of candidates) {
    const supported = await canEncodeAudio(codec, {
      numberOfChannels: options.numberOfChannels,
      sampleRate: candidate,
      quality: new Quality({ bitrate: options.bitrate }),
      ...(codec === "aac" ? { fullCodecString: AAC_CODEC_STRING } : {}),
    }).catch(() => false);
    if (!supported) continue;
    if (codec === "opus") return candidate;
    const putOut = await aacOutputRate({ ...options, sampleRate: candidate });
    if (putOut === undefined || putOut === candidate) return candidate;
  }
  return null;
}

/** Undefined when the encoder does not say in time; asked again then. */
function aacOutputRate(options: {
  readonly sampleRate: number;
  readonly numberOfChannels: number;
  readonly bitrate: number;
}): Promise<number | undefined> {
  const config: AudioEncoderConfig = {
    codec: AAC_CODEC_STRING,
    sampleRate: options.sampleRate,
    numberOfChannels: options.numberOfChannels,
    bitrate: options.bitrate,
  };
  const key = JSON.stringify(config);
  const known = aacOutputRates.get(key);
  if (known !== undefined) return known;
  const asked = askAacOutputRate(config);
  aacOutputRates.set(key, asked);
  void asked.then((rate) => {
    if (rate === undefined) aacOutputRates.delete(key);
  });
  return asked;
}

async function askAacOutputRate(
  config: AudioEncoderConfig,
): Promise<number | undefined> {
  if (typeof AudioEncoder === "undefined") return undefined;
  let encoder: AudioEncoder | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await new Promise<number | undefined>((resolve) => {
      timer = setTimeout(() => resolve(undefined), RATE_PROBE_TIMEOUT_MS);
      encoder = new AudioEncoder({
        output: (_chunk, metadata) => {
          const rate = metadata?.decoderConfig?.sampleRate;
          if (rate !== undefined) resolve(rate);
        },
        error: () => resolve(undefined),
      });
      encoder.configure(config);
      const input = new AudioData({
        format: "f32-planar",
        sampleRate: config.sampleRate,
        numberOfFrames: RATE_PROBE_FRAMES,
        numberOfChannels: config.numberOfChannels,
        timestamp: 0,
        data: new Float32Array(RATE_PROBE_FRAMES * config.numberOfChannels),
      });
      encoder.encode(input);
      input.close();
      encoder.flush().then(
        () => resolve(undefined),
        () => resolve(undefined),
      );
    });
  } catch {
    return undefined;
  } finally {
    clearTimeout(timer);
    if (encoder !== undefined && encoder.state !== "closed") encoder.close();
  }
}
