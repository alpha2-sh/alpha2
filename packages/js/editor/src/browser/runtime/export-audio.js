// Export audio covers the export's effective range (widened to the frame grid) as the engine
// decides it on every host; its first sample aligns with the first frame at the output's zero.

import { missingAudioSources, mixBlock } from "./audio.js";

/**
 * Samples mixed and encoded per block, as on the native host; at most the engine's `audioMaxBlock`.
 */
const AUDIO_BLOCK_FRAMES = 4_096;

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
 * Writes the running export's audio into `sink` as the video advances: `writeThrough(seconds)`
 * mixes and encodes every block up to `seconds` past the output's zero (`Infinity` for the rest).
 * Each block's tap `i` of the engine (`setAudioTaps`) goes to `stems[i]`, and `onBlock` hears the
 * samples written after each block. With `hostAudio` (a reader opened at the window's start) each
 * block is read from the host's mix instead, and the engine mixes nothing. Create it after
 * `beginExport`.
 *
 * @param {{
 *   engine: any,
 *   audioSupplier: any,
 *   hostAudio?: import("../types.js").ExportHostAudioReader | null,
 *   sink: any,
 *   stems?: readonly any[],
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
  hostAudio = null,
  sink,
  stems = [],
  sampleRate,
  signal,
  metrics,
  enter,
  onBlock,
}) {
  const window = exportAudioWindow(engine);
  const blockFrames = Math.min(AUDIO_BLOCK_FRAMES, engine.audioMaxBlock);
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
      if (hostAudio) {
        const readStarted = performance.now();
        enter("decode", undefined);
        const channels = await hostAudio.read(frames, signal);
        metrics.audioDecodeMs += performance.now() - readStarted;
        if (
          channels.length !== 2 ||
          channels.some((plane) => plane.length !== frames)
        )
          throw new Error(
            `host audio returned ${channels.map((plane) => plane.length).join("+")} samples for a block of 2 x ${frames}`,
          );
        const encodeStarted = performance.now();
        enter("encode", undefined);
        await sink.writeAudio({
          sourceId: "alpha2-web-mix",
          startSample: BigInt(offset),
          generation: 0,
          sampleRate,
          channels: [channels[0], channels[1]],
        });
        metrics.audioEncodeMs += performance.now() - encodeStarted;
        metrics.audioBlocksInterleaved += 1;
        written += frames;
        onBlock?.(written);
        continue;
      }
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
