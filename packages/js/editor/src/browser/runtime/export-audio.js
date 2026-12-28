// Export audio covers the export's effective range (widened to the frame grid) as the engine
// decides it on every host; its first sample aligns with the first frame at the output's zero.

import { raceAbort } from "alpha2/abort";
import { ExportFailureError } from "alpha2/export-failure";
import {
  finishExportLoudness,
  normalizeExportLoudness,
  validateLoudnessTarget,
} from "alpha2/loudness";
import { missingAudioSources, mixBlock } from "./audio.js";

/**
 * Samples mixed and encoded per block, as on the native host; at most the engine's `audioMaxBlock`.
 */
const AUDIO_BLOCK_FRAMES = 4_096;

const MOST_FRAMES_ADDED_BY_THE_GRID = 2;

export function longestExportSeconds(start, end, fps) {
  return end - start + MOST_FRAMES_ADDED_BY_THE_GRID / fps;
}

/**
 * The project-rate samples the running export's audio covers (`exportProgress().audioWindow`):
 * `startSample` is the mix position at the output's zero, `frames` the count. Read after
 * `beginExport`.
 */
export function exportAudioWindow(engine) {
  const { audioWindow } = JSON.parse(engine.exportProgress());
  return {
    startSample: Number(audioWindow.startSample),
    frames: audioWindow.frames,
  };
}

/**
 * Mixes one block of the running export's audio, as `exportAudioWriter` and a loudness pass do:
 * `supply(startSample, frames)` supplies its sources (once more for any the mix found missing),
 * mixes it and resolves to its two channels, timing both into `metrics`.
 *
 * @param {{ engine: any, audioSupplier: any, signal?: AbortSignal, metrics: any, enter: any }} params
 * @returns {(startSample: number, frames: number) => Promise<[Float32Array, Float32Array]>}
 */
export function exportAudioSupply({
  engine,
  audioSupplier,
  signal,
  metrics,
  enter,
}) {
  return async function supply(startSample, frames) {
    const decodeStarted = performance.now();
    enter("decode", undefined);
    await audioSupplier.supply(startSample, frames, { signal });
    metrics.audioDecodeMs += performance.now() - decodeStarted;
    const mixStarted = performance.now();
    let [left, right] = mixBlock(engine, startSample, frames, false);
    metrics.audioMixMs += performance.now() - mixStarted;
    let missing = missingAudioSources(engine);
    if (missing.length > 0) {
      const retryDecodeStarted = performance.now();
      await audioSupplier.supply(startSample, frames, {
        signal,
        forceSources: missing,
      });
      metrics.audioDecodeMs += performance.now() - retryDecodeStarted;
      const retryMixStarted = performance.now();
      [left, right] = mixBlock(engine, startSample, frames, false);
      metrics.audioMixMs += performance.now() - retryMixStarted;
      missing = missingAudioSources(engine);
    }
    if (missing.length > 0) {
      throw new Error(`export is missing audio for ${missing.join(", ")}`);
    }
    return [left, right];
  };
}

/**
 * @param {{
 *   reader: import("../types.js").ExportHostAudioReader,
 *   signal?: AbortSignal,
 *   metrics: any,
 *   enter: any,
 * }} params
 * @returns {(startSample: number, frames: number) => Promise<readonly [Float32Array, Float32Array]>}
 */
function hostAudioSupply({ reader, signal, metrics, enter }) {
  return async function supply(startSample, frames) {
    const readStarted = performance.now();
    enter("decode", undefined);
    const channels = await raceAbort(
      (async () => reader.read(frames, signal))(),
      signal,
    );
    metrics.audioDecodeMs += performance.now() - readStarted;
    const [left, right] = Array.isArray(channels) ? channels : [];
    if (
      channels?.length !== 2 ||
      ![left, right].every(
        (channel) =>
          channel instanceof Float32Array && channel.length === frames,
      )
    )
      throw new Error(
        `hostAudio must answer a read with two Float32Arrays of the ${frames} samples asked for`,
      );
    if (![left, right].every((channel) => channel.every(Number.isFinite)))
      throw new Error(
        `hostAudio answered a sample that is not finite within ${frames} samples of ${startSample}`,
      );
    return [left, right];
  };
}

/**
 * Writes the running export's audio into `sink` as the video advances: `writeThrough(seconds)`
 * mixes and encodes every block up to `seconds` past the output's zero (`Infinity` for the rest).
 * Each block's tap `i` of the engine (`setAudioTaps`) goes to `stems[i]`, and `onBlock` hears the
 * samples written after each block. With `hostReader` the blocks are the host's instead of the
 * engine's mix. Create it after `beginExport`.
 *
 * @param {{
 *   engine: any,
 *   audioSupplier: any,
 *   sink: any,
 *   stems?: readonly any[],
 *   hostReader?: import("../types.js").ExportHostAudioReader | null,
 *   sampleRate: number,
 *   signal?: AbortSignal,
 *   metrics: any,
 *   enter: any,
 *   onBlock?: (written: number) => void,
 * }} params
 * @returns {(seconds: number) => Promise<void>}
 */
export function exportAudioWriter({
  engine,
  audioSupplier,
  sink,
  stems = [],
  hostReader = null,
  sampleRate,
  signal,
  metrics,
  enter,
  onBlock,
}) {
  const window = exportAudioWindow(engine);
  const blockFrames = Math.min(AUDIO_BLOCK_FRAMES, engine.audioMaxBlock);
  const supply = hostReader
    ? hostAudioSupply({ reader: hostReader, signal, metrics, enter })
    : exportAudioSupply({ engine, audioSupplier, signal, metrics, enter });
  let written = 0;
  return async function writeThrough(seconds) {
    const until = Math.min(window.frames, Math.ceil(seconds * sampleRate));
    while (written < until) {
      if (signal?.aborted)
        throw (
          signal.reason ?? new DOMException("Export cancelled", "AbortError")
        );
      const offset = written;
      const frames = Math.min(blockFrames, window.frames - offset);
      const startSample = window.startSample + offset;
      const [left, right] = await supply(startSample, frames);
      const audioEncodeStarted = performance.now();
      enter("encode", undefined);
      await sink.writeAudio({
        sourceId: "alpha2-web-mix",
        startSample: BigInt(offset),
        generation: 0,
        sampleRate,
        channels: [left, right],
      });
      for (const [index, stem] of stems.entries())
        await stem.writeAudio({
          sourceId: `alpha2-web-stem-${index}`,
          startSample: BigInt(offset),
          generation: 0,
          sampleRate,
          channels: [
            engine.audioTapChannel(index, 0),
            engine.audioTapChannel(index, 1),
          ],
        });
      metrics.audioEncodeMs += performance.now() - audioEncodeStarted;
      metrics.audioBlocksInterleaved += 1;
      written += frames;
      onBlock?.(written);
    }
  };
}

function audioRefusal(message) {
  return new ExportFailureError({
    code: "INVALID_INPUT",
    message,
    origin: "browser",
    operation: "export",
    backend: "unknown",
    phase: "prepare",
    resource: "unknown",
  });
}

/**
 * @param {import("../types.js").BrowserExportOptions} options
 * @param {number} sampleRate
 * @returns {import("../types.js").ExportHostAudio | undefined}
 * @throws {ExportFailureError} `INVALID_INPUT` in the prepare phase.
 */
export function exportHostAudio(options, sampleRate) {
  const { hostAudio } = options;
  if (hostAudio === undefined || options.includeAudio === false)
    return undefined;
  if (typeof hostAudio?.open !== "function")
    throw audioRefusal(
      "hostAudio must be an object { sampleRate, open(startSample) }",
    );
  if (options.loudness !== undefined)
    throw audioRefusal(
      "loudness normalizes the engine's mix, which an export with hostAudio does not write",
    );
  if ((options.stems?.length ?? 0) > 0)
    throw audioRefusal(
      "stems are read from the engine's mix, which an export with hostAudio does not make",
    );
  if (hostAudio.sampleRate !== sampleRate)
    throw audioRefusal(
      `hostAudio must be at the project's ${sampleRate} Hz; it is at ${hostAudio.sampleRate} Hz`,
    );
  return hostAudio;
}

/**
 * @param {import("../types.js").ExportHostAudio} hostAudio
 * @param {number} startSample
 * @returns {import("../types.js").ExportHostAudioReader}
 * @throws {ExportFailureError} `INVALID_INPUT` when it answers no reader.
 */
export function openHostAudio(hostAudio, startSample) {
  const reader = hostAudio.open(startSample);
  if (typeof reader?.read !== "function" || typeof reader.close !== "function")
    throw audioRefusal(
      "hostAudio.open(startSample) must return an object { read(frames, signal), close() }",
    );
  return reader;
}

/**
 * The export's loudness target, checked as every host checks it before any output opens:
 * `undefined` without `options.loudness`. `audible` counts the sources of the project that sound.
 *
 * @param {{ readonly loudness?: unknown, readonly includeAudio?: boolean }} options
 * @param {number} audible
 * @returns {{ targetLufs: number, truePeakCeilingDbtp: number } | undefined}
 * @throws {ExportFailureError} `INVALID_INPUT` in the prepare phase.
 */
export function exportLoudnessTarget(options, audible) {
  if (options.loudness === undefined) return undefined;
  let target;
  try {
    target = validateLoudnessTarget(options.loudness);
  } catch (error) {
    throw audioRefusal(error instanceof Error ? error.message : String(error));
  }
  if (options.includeAudio === false)
    throw audioRefusal(
      "loudness normalizes the export's audio and needs includeAudio: true",
    );
  if (audible === 0)
    throw audioRefusal(
      "loudness normalization needs the export's audio, and no source the project uses is audible",
    );
  return target;
}

/**
 * Meters the running export's audio for `target` and applies the gain (`normalizeExportLoudness`
 * of `alpha2/loudness`), mixing blocks as the export does. Call it after `beginExport`; pass the
 * result to `finishExportLoudness` after the last audio block.
 */
export function startExportLoudness({
  binding,
  engine,
  audioSupplier,
  target,
  signal,
  metrics,
  enter,
  onProgress,
}) {
  const supply = exportAudioSupply({
    engine,
    audioSupplier,
    signal,
    metrics,
    enter,
  });
  return normalizeExportLoudness(
    binding,
    engine,
    exportAudioWindow(engine),
    target,
    async (startSample, frames) => {
      await supply(startSample, frames);
    },
    signal,
    (samples, sampleCount) =>
      onProgress?.({ phase: "measuring", ratio: 0, samples, sampleCount }),
  );
}

export { finishExportLoudness };
