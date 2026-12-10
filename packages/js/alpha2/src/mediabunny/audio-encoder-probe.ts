import { canEncodeAudio, Quality } from "mediabunny";
import type { AacEncoderProbe } from "../export-metrics.js";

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
/** ISO/IEC 14496-3 `samplingFrequencyIndex` values. */
const AAC_SAMPLING_FREQUENCIES = [
  96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000,
  12_000, 11_025, 8_000, 7_350,
];

const AAC_DELAY_PROBE_FRAMES = 2_048;
const AAC_DELAY_MAX_FRAMES = 8_192;
const AAC_DELAY_PROBE_TIMEOUT_MS = 1_500;
const AAC_DELAY_MIN_CORRELATION = 0.5;

const aacProbes = new Map<string, Promise<AacEncoderProbe>>();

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
    const { rate: putOut } = await probeAacEncoder({
      ...options,
      sampleRate: candidate,
    });
    if (putOut === undefined || putOut === candidate) return candidate;
  }
  return null;
}

/** Undefined for a rate without an index or a channel count without a configuration. */
function aacLcAudioSpecificConfig(
  sampleRate: number,
  numberOfChannels: number,
): Uint8Array | undefined {
  const frequency = AAC_SAMPLING_FREQUENCIES.indexOf(sampleRate);
  const channels =
    numberOfChannels === 8 ? 7 : numberOfChannels <= 6 ? numberOfChannels : 0;
  if (frequency < 0 || channels < 1) return undefined;
  return new Uint8Array([
    (2 << 3) | (frequency >> 1),
    ((frequency & 1) << 7) | (channels << 3),
  ]);
}

/**
 * The priming frames this browser's AAC-LC encoder puts before its input, which WebCodecs does not
 * report. Measured once per configuration by finding an encoded noise burst; 0 on failure.
 */
export async function aacEncoderDelay(options: {
  readonly sampleRate: number;
  readonly numberOfChannels: number;
  readonly bitrate: number;
}): Promise<number> {
  return (await probeAacEncoder(options)).delay;
}

/** {@link aacEncoderDelay} with its outcome. Timeouts are retried once and never cached. */
export function aacEncoderPrimingProbe(options: {
  readonly sampleRate: number;
  readonly numberOfChannels: number;
  readonly bitrate: number;
}): Promise<AacEncoderProbe> {
  return probeAacEncoder(options);
}

function probeAacEncoder(options: {
  readonly sampleRate: number;
  readonly numberOfChannels: number;
  readonly bitrate: number;
}): Promise<AacEncoderProbe> {
  const config: AudioEncoderConfig = {
    codec: AAC_CODEC_STRING,
    sampleRate: options.sampleRate,
    numberOfChannels: options.numberOfChannels,
    bitrate: options.bitrate,
  };
  const key = JSON.stringify(config);
  const known = aacProbes.get(key);
  if (known !== undefined) return known;
  const probe = (async (): Promise<AacEncoderProbe> => {
    const started = performance.now();
    let measured = await measureAacEncoder(config);
    let attempts = 1;
    if (measured.outcome === "timed-out") {
      measured = await measureAacEncoder(config);
      attempts = 2;
    }
    return { ...measured, ms: performance.now() - started, attempts };
  })();
  aacProbes.set(key, probe);
  void probe.then((measured) => {
    if (measured.outcome === "timed-out" && aacProbes.get(key) === probe)
      aacProbes.delete(key);
  });
  return probe;
}

async function measureAacEncoder(
  config: AudioEncoderConfig,
): Promise<Omit<AacEncoderProbe, "ms" | "attempts">> {
  if (
    typeof AudioEncoder === "undefined" ||
    typeof AudioDecoder === "undefined"
  )
    return { delay: 0, outcome: "unavailable" };
  let encoder: AudioEncoder | undefined;
  let decoder: AudioDecoder | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timedOut = new Promise<"timeout">((resolve) => {
    timer = setTimeout(() => resolve("timeout"), AAC_DELAY_PROBE_TIMEOUT_MS);
  });
  try {
    if (!(await AudioEncoder.isConfigSupported(config)).supported)
      return { delay: 0, outcome: "failed" };
    let failed = false;
    const chunks: EncodedAudioChunk[] = [];
    let decoderConfig: AudioDecoderConfig | undefined;
    encoder = new AudioEncoder({
      output: (chunk, metadata) => {
        chunks.push(chunk);
        decoderConfig ??= metadata?.decoderConfig;
      },
      error: () => (failed = true),
    });
    encoder.configure(config);
    // Safari's encoder drops the first input frame, so the burst follows a frame of silence.
    const probe = aacDelayProbe();
    const frames =
      AAC_FRAME_FRAMES + AAC_DELAY_PROBE_FRAMES + AAC_DELAY_MAX_FRAMES;
    const planar = new Float32Array(frames * config.numberOfChannels);
    for (let channel = 0; channel < config.numberOfChannels; channel += 1)
      planar.set(probe, channel * frames + AAC_FRAME_FRAMES);
    const input = new AudioData({
      format: "f32-planar",
      sampleRate: config.sampleRate,
      numberOfFrames: frames,
      numberOfChannels: config.numberOfChannels,
      timestamp: 0,
      data: planar,
    });
    try {
      encoder.encode(input);
    } finally {
      input.close();
    }
    if ((await Promise.race([encoder.flush(), timedOut])) === "timeout")
      return { delay: 0, outcome: "timed-out" };
    if (failed || decoderConfig === undefined)
      return { delay: 0, outcome: "failed" };
    const rate = decoderConfig.sampleRate;
    if (rate !== config.sampleRate)
      return { rate, delay: 0, outcome: "output" };
    const planes: Float32Array[] = [];
    decoder = new AudioDecoder({
      output: (audio) => {
        try {
          if (audio.sampleRate !== config.sampleRate) failed = true;
          const plane = new Float32Array(audio.numberOfFrames);
          audio.copyTo(plane, { planeIndex: 0, format: "f32-planar" });
          planes.push(plane);
        } finally {
          audio.close();
        }
      },
      error: () => (failed = true),
    });
    // Safari's own decoder refuses its encoder's full `ES_Descriptor`.
    const description = aacLcAudioSpecificConfig(
      config.sampleRate,
      config.numberOfChannels,
    );
    decoder.configure(
      description === undefined
        ? decoderConfig
        : { ...decoderConfig, codec: AAC_CODEC_STRING, description },
    );
    for (const chunk of chunks) decoder.decode(chunk);
    if ((await Promise.race([decoder.flush(), timedOut])) === "timeout")
      return { rate, delay: 0, outcome: "timed-out" };
    if (failed) return { rate, delay: 0, outcome: "failed" };
    const decoded = new Float32Array(
      planes.reduce((sum, plane) => sum + plane.length, 0),
    );
    let offset = 0;
    for (const plane of planes) {
      decoded.set(plane, offset);
      offset += plane.length;
    }
    const lag = strongestLag(decoded, probe);
    return {
      rate,
      delay: lag === null ? 0 : Math.max(0, lag - AAC_FRAME_FRAMES),
      outcome: "output",
    };
  } catch {
    return { delay: 0, outcome: "failed" };
  } finally {
    clearTimeout(timer);
    for (const coder of [encoder, decoder]) {
      try {
        if (coder?.state !== "closed") coder?.close();
      } catch {
        // Already closed by its own failure.
      }
    }
  }
}

function aacDelayProbe(): Float32Array {
  const probe = new Float32Array(AAC_DELAY_PROBE_FRAMES);
  let seed = 1;
  let smoothed = 0;
  for (let index = 0; index < probe.length; index += 1) {
    seed = (Math.imul(seed, 1_103_515_245) + 12_345) >>> 0;
    smoothed += 0.5 * ((seed / 2 ** 32) * 2 - 1 - smoothed);
    probe[index] = 0.5 * smoothed;
  }
  return probe;
}

/** The lag where `decoded` best matches `probe`, or null when none matches closely enough. */
function strongestLag(
  decoded: Float32Array,
  probe: Float32Array,
): number | null {
  let probeEnergy = 0;
  for (const value of probe) probeEnergy += value * value;
  const energy = new Float64Array(decoded.length + 1);
  for (let index = 0; index < decoded.length; index += 1)
    energy[index + 1] = energy[index] + decoded[index] * decoded[index];
  const lags = Math.min(
    AAC_FRAME_FRAMES + AAC_DELAY_MAX_FRAMES,
    decoded.length - probe.length,
  );
  let best: number | null = null;
  let bestCorrelation = AAC_DELAY_MIN_CORRELATION;
  for (let lag = 0; lag <= lags; lag += 1) {
    const windowEnergy = energy[lag + probe.length] - energy[lag];
    if (windowEnergy <= 0) continue;
    let sum = 0;
    for (let index = 0; index < probe.length; index += 1)
      sum += decoded[lag + index] * probe[index];
    const correlation = sum / Math.sqrt(probeEnergy * windowEnergy);
    if (correlation > bestCorrelation) {
      bestCorrelation = correlation;
      best = lag;
    }
  }
  return best;
}
