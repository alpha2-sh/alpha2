/**
 * Loudness measurement and normalization (ITU-R BS.1770-4, EBU R128), computed by the engine.
 *
 * To export at a target loudness:
 * 1. check the request's target with {@link validateLoudnessTarget};
 * 2. after `beginExport`, call {@link normalizeExportLoudness}: it meters the export's audio once,
 *    plans the gain, applies it and starts metering the mix as written;
 * 3. render and encode the export's audio, then call {@link finishExportLoudness} for the
 *    export result's `loudness`, which also removes the gain, as `endExport` does.
 *
 * By hand: call `setLoudnessMetering(true)` on the engine and render the audio once with
 * `renderAudio`, pass `JSON.parse(engine.loudnessReport())` to {@link planLoudnessNormalization},
 * and render the export with `setNormalizationGainDb(plan.gainDb)`. The plan keeps the mix under
 * the master limiter's threshold, so the limiter does not change the planned loudness. The gain
 * stays until `setNormalizationGainDb(0)`, `endExport` or the next start of metering.
 */

/** Loudness measurement. A field is `null` when nothing was measurable. */
export interface LoudnessReport {
  /** Gated integrated loudness, LUFS; `null` for audio below -70 LUFS. */
  readonly integratedLufs: number | null;
  /** Loudness range (EBU Tech 3342), LU. */
  readonly loudnessRangeLu: number | null;
  /** Maximum true peak (4x oversampled), dBTP. */
  readonly truePeakDbtp: number | null;
  /** Maximum sample peak, dBFS. */
  readonly samplePeakDbfs: number | null;
  /** Loudest 400 ms window, LUFS. */
  readonly momentaryMaxLufs: number | null;
  /** Loudest 3 s window, LUFS. */
  readonly shortTermMaxLufs: number | null;
  /** Samples measured per channel. */
  readonly frames: number;
  /**
   * Linear threshold of the master limiter after the metering point; `null` without a limiter and
   * absent from {@link measureLoudness} results.
   */
  readonly limiterThreshold?: number | null;
}

/** Static gain that brings a mix to a loudness target. */
export interface LoudnessNormalization {
  /** Gain to apply before the master limiter, dB. */
  readonly gainDb: number;
  /** Integrated loudness after the gain, LUFS. */
  readonly integratedLufs: number;
  /** True peak after the gain, dBTP. */
  readonly truePeakDbtp: number;
  /**
   * Whether the true-peak ceiling or the master limiter capped the gain, leaving the result quieter
   * than the target.
   */
  readonly peakLimited: boolean;
  /**
   * Whether the limiter threshold capped the gain; the sample peak is kept 0.01 dB under it so the
   * limiter does not act.
   */
  readonly limiterLimited: boolean;
}

/** The `alpha2/wasm` items loudness uses. */
export interface LoudnessBinding {
  readonly LoudnessMeter: new (
    sampleRate: number,
    channels: number,
  ) => {
    push(planar: Float32Array): void;
    report(): string;
    free?(): void;
  };
  planLoudnessNormalization(
    reportJson: string,
    targetLufs: number,
    ceilingDbtp: number,
  ): string;
}

/**
 * Measures planar audio, one equal-length `Float32Array` per channel. Non-finite samples count as
 * silence. `blockFrames` is the number of frames copied into wasm per call.
 *
 * @throws RangeError When there are no planes, their lengths differ, or `blockFrames` is not a
 *   positive integer.
 * @throws When the sample rate is outside 8 to 96 kHz.
 */
export function measureLoudness(
  binding: LoudnessBinding,
  planes: readonly Float32Array[],
  sampleRate: number,
  blockFrames = 65_536,
): LoudnessReport {
  const channels = planes.length;
  const frames = planes[0]?.length ?? 0;
  if (channels === 0 || planes.some((plane) => plane.length !== frames)) {
    throw new RangeError("loudness planes must be non-empty and of one length");
  }
  if (!Number.isSafeInteger(blockFrames) || blockFrames <= 0) {
    throw new RangeError("loudness blockFrames must be a positive integer");
  }
  const meter = new binding.LoudnessMeter(sampleRate, channels);
  try {
    const block = new Float32Array(Math.min(blockFrames, frames) * channels);
    for (let start = 0; start < frames; start += blockFrames) {
      const length = Math.min(blockFrames, frames - start);
      planes.forEach((plane, channel) =>
        block.set(plane.subarray(start, start + length), channel * length),
      );
      meter.push(block.subarray(0, length * channels));
    }
    return JSON.parse(meter.report()) as LoudnessReport;
  } finally {
    meter.free?.();
  }
}

/**
 * Plans the gain that brings `report` to `targetLufs` without the true peak exceeding
 * `ceilingDbtp` or the sample peak reaching `report.limiterThreshold`. Returns `null` for audio
 * below the absolute gate; a mix shorter than 400 ms is measured over its whole length.
 *
 * @throws TypeError When `report` is not an object (for example the unparsed JSON string from
 *   `loudnessReport()`, or its `null` while metering is off).
 * @throws Error When `targetLufs` or `ceilingDbtp` is not a finite number.
 */
export function planLoudnessNormalization(
  binding: LoudnessBinding,
  report: LoudnessReport,
  targetLufs: number,
  ceilingDbtp = -1,
): LoudnessNormalization | null {
  // Without this check a string or null would silently plan as silence.
  if (typeof report !== "object" || report === null)
    throw new TypeError(
      "planLoudnessNormalization takes a report object: parse loudnessReport() with JSON.parse, " +
        "and measure with metering on",
    );
  return JSON.parse(
    binding.planLoudnessNormalization(
      JSON.stringify(report),
      targetLufs,
      ceilingDbtp,
    ),
  ) as LoudnessNormalization | null;
}

/** An export request's `loudness`, as every host takes it. */
export interface ExportLoudnessTarget {
  /** Integrated loudness, -60 to 0 LUFS. */
  readonly targetLufs: number;
  /** True-peak ceiling, -20 to 0 dBTP; default -1. */
  readonly truePeakCeilingDbtp?: number;
}

/** The four measurements an export result's `loudness` reports. */
export interface LoudnessSummary {
  readonly integratedLufs: number | null;
  readonly loudnessRangeLu: number | null;
  readonly truePeakDbtp: number | null;
  readonly samplePeakDbfs: number | null;
}

/** An export result's `loudness`, as every host reports it. */
export interface ExportLoudness {
  readonly targetLufs: number;
  readonly truePeakCeilingDbtp: number;
  /** The master limiter's linear threshold, `null` without a limiter. */
  readonly limiterThreshold: number | null;
  /** The mix as it reached the limiter, before any gain. */
  readonly measured: LoudnessSummary;
  /** The gain applied, `null` for a mix silent below the absolute gate. */
  readonly applied: LoudnessNormalization | null;
  /** The mix as written, after the limiter; `null` until {@link finishExportLoudness}. */
  readonly output: LoudnessSummary | null;
}

/** The engine calls a normalized export makes. */
export interface LoudnessExportEngine {
  readonly audioMaxBlock: number;
  setLoudnessMetering(enabled: boolean): void;
  loudnessReport(): string;
  resetAudio(): void;
  setNormalizationGainDb(gainDb: number): void;
  setOutputLoudnessMetering(enabled: boolean): void;
  outputLoudnessReport(): string;
}

const DEFAULT_TRUE_PEAK_CEILING_DBTP = -1;
const LOUDNESS_BLOCK_FRAMES = 4_096;

/**
 * The target `target` names, with the ceiling filled in, checked as every host checks it.
 *
 * @throws Error Naming the field, for a value that is not an object, an unknown key, a missing or
 *   non-numeric field, or a value out of range.
 */
export function validateLoudnessTarget(
  target: unknown,
): Required<ExportLoudnessTarget> {
  if (typeof target !== "object" || target === null || Array.isArray(target))
    throw new Error(
      `loudness must be an object { targetLufs, truePeakCeilingDbtp? }, received ${JSON.stringify(target)}`,
    );
  const fields = target as Record<string, unknown>;
  const unknown = Object.keys(fields).find(
    (key) => key !== "targetLufs" && key !== "truePeakCeilingDbtp",
  );
  if (unknown !== undefined)
    throw new Error(
      `loudness has an unknown key "${unknown}"; it takes targetLufs and truePeakCeilingDbtp`,
    );
  const number = (key: string, fallback?: number): number => {
    const value = fields[key];
    if (value === undefined) {
      if (fallback === undefined)
        throw new Error(`loudness.${key} is required`);
      return fallback;
    }
    if (typeof value !== "number")
      throw new Error(`loudness.${key} must be a number`);
    return value;
  };
  const targetLufs = number("targetLufs");
  const truePeakCeilingDbtp = number(
    "truePeakCeilingDbtp",
    DEFAULT_TRUE_PEAK_CEILING_DBTP,
  );
  if (!(Number.isFinite(targetLufs) && targetLufs >= -60 && targetLufs <= 0))
    throw new Error(
      `loudness.targetLufs must be within -60..=0, received ${targetLufs}`,
    );
  if (!(
    Number.isFinite(truePeakCeilingDbtp) &&
    truePeakCeilingDbtp >= -20 &&
    truePeakCeilingDbtp <= 0
  ))
    throw new Error(
      `loudness.truePeakCeilingDbtp must be within -20..=0, received ${truePeakCeilingDbtp}`,
    );
  return { targetLufs, truePeakCeilingDbtp };
}

/**
 * Meters the running export's audio `window` (project-rate samples, as `exportProgress()` names
 * it) once, plans the gain that brings it to `target`, then resets the audio, applies the gain and
 * starts metering the mix as written. `supply(startSample, frames)` mixes one block with
 * `renderAudio` as the export will, its sources supplied, and rejects when a source is missing.
 * Call it after `beginExport` and before the export renders audio; resolves to the export result's
 * `loudness` with `output: null`. `onProgress` gets the samples per channel measured after each
 * block.
 *
 * @throws Error When `signal` aborts (its reason), `supply` fails, or the engine has no audio.
 */
export async function normalizeExportLoudness(
  binding: LoudnessBinding,
  engine: LoudnessExportEngine,
  window: { readonly startSample: number; readonly frames: number },
  target: Required<ExportLoudnessTarget>,
  supply: (startSample: number, frames: number) => Promise<void>,
  signal?: AbortSignal,
  onProgress?: (measured: number, total: number) => void,
): Promise<ExportLoudness> {
  const blockFrames = Math.min(LOUDNESS_BLOCK_FRAMES, engine.audioMaxBlock);
  engine.setLoudnessMetering(true);
  try {
    for (let offset = 0; offset < window.frames; offset += blockFrames) {
      signal?.throwIfAborted();
      const frames = Math.min(blockFrames, window.frames - offset);
      await supply(window.startSample + offset, frames);
      onProgress?.(offset + frames, window.frames);
    }
  } catch (error) {
    engine.setLoudnessMetering(false);
    throw error;
  }
  const report = JSON.parse(engine.loudnessReport()) as LoudnessReport | null;
  engine.setLoudnessMetering(false);
  if (report === null) throw new Error("the loudness meter was not running");
  engine.resetAudio();
  const applied = planLoudnessNormalization(
    binding,
    report,
    target.targetLufs,
    target.truePeakCeilingDbtp,
  );
  if (applied !== null) engine.setNormalizationGainDb(applied.gainDb);
  engine.setOutputLoudnessMetering(true);
  return {
    targetLufs: target.targetLufs,
    truePeakCeilingDbtp: target.truePeakCeilingDbtp,
    limiterThreshold: report.limiterThreshold ?? null,
    measured: summary(report),
    applied,
    output: null,
  };
}

/**
 * `loudness` with `output`, the mix as written since {@link normalizeExportLoudness}. Call it
 * after the export's last audio block; it removes the normalization gain.
 */
export function finishExportLoudness(
  engine: LoudnessExportEngine,
  loudness: ExportLoudness,
): ExportLoudness {
  const output = JSON.parse(
    engine.outputLoudnessReport(),
  ) as LoudnessReport | null;
  engine.setOutputLoudnessMetering(false);
  engine.setNormalizationGainDb(0);
  return { ...loudness, output: output === null ? null : summary(output) };
}

function summary(report: LoudnessReport): LoudnessSummary {
  return {
    integratedLufs: report.integratedLufs,
    loudnessRangeLu: report.loudnessRangeLu,
    truePeakDbtp: report.truePeakDbtp,
    samplePeakDbfs: report.samplePeakDbfs,
  };
}
