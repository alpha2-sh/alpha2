import {
  ExportFormatError,
  containerPolicy,
  isPcmAudioCodec,
  offeredAudioCodecs,
  resolveExportFormat,
} from "alpha2/containers";
import { audioEncoderSampleRate, MediabunnyAudioSink } from "alpha2/mediabunny";
import { resolveAudioBitrate } from "alpha2/rate-control";
import * as engineBinding from "alpha2/wasm";
import {
  classifyBrowserFailure,
  ExportFailureError,
  withSecondaryFailure,
} from "alpha2/export-failure";
import { secondsToTicks } from "alpha2/project";
import { audibleSources } from "./audio.js";
import {
  exportAudioWindow,
  exportAudioWriter,
  exportLoudnessTarget,
  finishExportLoudness,
  longestExportSeconds,
  startExportLoudness,
} from "./export-audio.js";
import { storageSupport } from "./output.js";

/** The most stems one export writes, as on the native host. */
export const MAX_EXPORT_STEMS = 32;

const AUDIO_CODECS = { aac: "AAC", opus: "Opus" };

function invalidInput(message) {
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
 * The audio codec and encoder sample rate for the export: `codec` when given, else the first of the
 * container's codecs this browser encodes (AAC then Opus in MP4 and MKV, AAC in MOV, Opus in WebM).
 * Each runs at the project rate where the encoder accepts it, else at the rate a native host would
 * convert to (`audioEncoderSampleRate`), so every project rate exports. A browser that encodes none
 * of them (Safari before 26 has no AudioEncoder; Firefox on Linux has no AAC encoder for MOV) is
 * refused before rendering as `INVALID_INPUT`, since a retry would meet the same browser.
 *
 * @param {number} sampleRate
 * @param {import("alpha2/rate-control").AudioQualityRequest} audioQuality
 * @param {{ container?: import("alpha2/containers").ExportContainer, codec?: import("alpha2/containers").ExportAudioCodec }} [options]
 * @returns {Promise<{ codec: "aac" | "opus", sampleRate: number }>}
 */
export async function chooseAudioCodec(
  sampleRate,
  audioQuality,
  { container = "mp4", codec: requested } = {},
) {
  const candidates =
    requested === undefined ? offeredAudioCodecs(container) : [requested];
  for (const codec of candidates) {
    const encoderRate = await audioEncoderSampleRate(codec, {
      sampleRate,
      numberOfChannels: 2,
      bitrate: resolveAudioBitrate(engineBinding, codec, audioQuality),
    });
    if (encoderRate !== null) return { codec, sampleRate: encoderRate };
  }
  throw invalidInput(
    `This browser cannot encode audio for ${container} (${candidates.map((codec) => AUDIO_CODECS[codec]).join(" or ")}, stereo) at ${sampleRate} Hz or at any rate it could be converted to. ${requested === undefined ? "Export without audio, choose another container" : "Choose another audio codec, export without audio"}, or use the native exporter.`,
  );
}

/**
 * How one file that holds sound only is written: its container and codec by the engine's policy
 * (`container` defaults to `mp4`), and for AAC or Opus the bitrate of `audioQuality` and the rate
 * this browser encodes at. `bitrate` is what the file's size is estimated from. Refuses, as
 * `INVALID_INPUT`, a codec the container does not offer or this browser cannot encode.
 */
async function audioFileEncoding(
  sampleRate,
  audioQuality,
  { container = "mp4", codec } = {},
) {
  let format;
  try {
    format = resolveExportFormat({
      container,
      ...(codec === undefined ? {} : { audioCodec: codec }),
      includeVideo: false,
    });
  } catch (error) {
    if (!(error instanceof ExportFormatError)) throw error;
    throw invalidInput(`${error.message}.`);
  }
  if (isPcmAudioCodec(format.audioCodec)) {
    const bits = format.audioCodec === "pcm-s16" ? 16 : 24;
    return {
      container: format.container,
      codec: format.audioCodec,
      bitrate: sampleRate * 2 * (format.audioCodec === "pcm-f32" ? 32 : bits),
      encoded: null,
    };
  }
  const chosen = await chooseAudioCodec(sampleRate, audioQuality, {
    container: format.container,
    codec,
  });
  const bitrate = resolveAudioBitrate(
    engineBinding,
    chosen.codec,
    audioQuality,
  );
  return {
    container: format.container,
    codec: chosen.codec,
    bitrate,
    encoded: { bitrate, sampleRate: chosen.sampleRate },
  };
}

/** The file name of an output without video: `name` with the container's audio extension. */
export function audioFileName(name, container) {
  const policy = containerPolicy(container);
  return `${name}.${policy.audioOnlyExtensions[0] ?? policy.extensions[0]}`;
}

function sinkOptions(encoding, durationSeconds, destination) {
  return {
    container: encoding.container,
    durationSeconds,
    codec: encoding.codec,
    ...(encoding.encoded === null
      ? {}
      : {
          bitrate: encoding.encoded.bitrate,
          sampleRate: encoding.encoded.sampleRate,
          audioResampler: engineBinding,
        }),
    destination,
  };
}

function checkedStems(stems) {
  if (stems === undefined) return [];
  if (!Array.isArray(stems)) throw invalidInput("stems must be an array.");
  if (stems.length > MAX_EXPORT_STEMS)
    throw invalidInput(
      `stems has ${stems.length} entries; an export writes at most ${MAX_EXPORT_STEMS}.`,
    );
  return stems.map((stem, index) => {
    const ids = Object.entries(stem?.node ?? {});
    const [kind, id] = ids[0] ?? [];
    if (
      ids.length !== 1 ||
      (kind !== "track" && kind !== "bus") ||
      typeof id !== "string" ||
      id.length === 0
    )
      throw invalidInput(
        `stems[${index}].node must be { track: id } or { bus: id }, one of them.`,
      );
    const tap = stem.tap ?? "post_fader";
    if (tap !== "post_fader" && tap !== "pre_fader")
      throw invalidInput(
        `stems[${index}].tap must be post_fader or pre_fader.`,
      );
    return { ...stem, node: { [kind]: id }, tap };
  });
}

/**
 * Opens one output and one sink per stem of `options.stems` and sets the engine's taps to them,
 * before `beginExport`. Each stem is the signal of a track or bus, read before the master, in the
 * container it names (`mp4` when it names none). Resolves to the opened stems, in the order asked;
 * a refusal or a failed open discards those already opened.
 * @param {{
 *   engine: any,
 *   stems?: readonly any[],
 *   sampleRate: number,
 *   audioQuality: any,
 *   durationSeconds: number,
 *   openStemOutput?: any,
 *   createSink?: (options: any) => any,
 * }} params
 */
export async function openStems({
  engine,
  stems,
  sampleRate,
  audioQuality,
  durationSeconds,
  openStemOutput,
  createSink = (options) => new MediabunnyAudioSink(options),
}) {
  const requested = checkedStems(stems);
  const opened = [];
  try {
    for (const [index, stem] of requested.entries()) {
      const encoding = await audioFileEncoding(
        sampleRate,
        stem.audioQuality ?? audioQuality,
        { container: stem.container, codec: stem.audioCodec },
      );
      const output = await openStemOutput({
        index,
        stem,
        container: encoding.container,
        durationSeconds,
        videoBitrate: 0,
        audioBitrate: encoding.bitrate,
      });
      opened.push({
        stem,
        encoding,
        output,
        sink: createSink(
          sinkOptions(encoding, durationSeconds, output.destination),
        ),
      });
    }
    if (requested.length > 0)
      try {
        engine.setAudioTaps(
          JSON.stringify(requested.map(({ node, tap }) => ({ node, tap }))),
        );
      } catch (error) {
        throw invalidInput(
          `A stem names a track or bus the project lacks: ${error?.message ?? error}.`,
        );
      }
  } catch (error) {
    await abortStems(opened, error);
    throw error;
  }
  return opened;
}

/** Finishes every stem's file and resolves to its artifacts, in the order asked. */
export async function finishStems(opened) {
  for (const { sink } of opened) await sink.finish();
  const artifacts = [];
  for (const { stem, encoding, output, sink } of opened) {
    const written = sink.output;
    if (written === null || sink.bytesWritten === 0)
      throw new Error("the encoder returned an empty stem");
    artifacts.push({
      ...(await output.finish(written)),
      node: stem.node,
      tap: stem.tap,
      container: encoding.container,
      audioCodec: encoding.codec,
    });
  }
  return artifacts;
}

/** Discards every stem's sink and output. */
export async function abortStems(opened, reason) {
  const failure = reason instanceof Error ? reason : new Error(String(reason));
  for (const { sink, output } of opened) {
    await output.abort(failure).catch(() => {});
    await Promise.resolve(sink.abort(failure)).catch(() => {});
  }
}

/**
 * Ends the export of an engine that may have trapped, whose own failure is the one to report.
 * @param {{ endExport(): unknown }} engine
 */
export function endFailedExport(engine) {
  try {
    engine.endExport();
  } catch {
    return;
  }
}

function abortReason(signal) {
  return signal.reason ?? new DOMException("Export cancelled", "AbortError");
}

/**
 * Writes the mix of `range` (seconds) of the loaded project alone, with no video, to the output
 * `openOutput` opens, and each stem of `options.stems` to the output `openStemOutput` opens. The
 * range is the one an export with video covers (the engine's export schedule), so the samples are
 * the ones that export would encode. `options.container` defaults to `mp4` (written as `.m4a`);
 * `wav` takes `pcm-f32` (the default there), `pcm-s24` or `pcm-s16`. Resolves to the sink's
 * output, the opened output (not yet finished), the stems' artifacts and the export report. Any
 * failure discards every output and is rethrown as an `ExportFailureError`; a cancellation
 * rethrows the abort reason. `options.loudness` normalizes the mix to a target, as on every host,
 * and the report's `loudness` says what was measured and written.
 * @returns {Promise<{ written: unknown, output: import("./exporter.js").OpenedExportOutput, stems: import("./exporter.js").StemArtifact[], result: Record<string, unknown> }>}
 */
export async function exportAudioTimeline({
  engine,
  project,
  doc,
  library,
  audioSupplier,
  range,
  options,
  openOutput,
  openStemOutput,
  onProgress,
  signal,
  createSink = (options) => new MediabunnyAudioSink(options),
  loudnessBinding = engineBinding,
}) {
  const started = performance.now();
  const settings = doc.settings;
  const rate = options.frameRate
    ? { num: options.frameRate.num, den: options.frameRate.den }
    : { num: settings.fpsNum, den: settings.fpsDen };
  const fps = rate.num / rate.den;
  const start = range.start;
  const end = Math.max(start + 1 / fps, range.end);
  const longestSeconds = longestExportSeconds(start, end, fps);
  const loudnessTarget = exportLoudnessTarget(
    options,
    project && library ? audibleSources(project, library).length : 0,
  );
  if (options.includeAudio === false)
    throw invalidInput(
      "An export without video writes the export's audio alone and needs includeAudio.",
    );
  const audioQuality = options.audioQuality ?? "high";
  const encoding = await audioFileEncoding(settings.sampleRate, audioQuality, {
    container: options.container,
    codec: options.audioCodec,
  });
  const position = { phase: "prepare" };
  const enter = (phase) => {
    position.phase = phase;
  };
  const output = await openOutput({
    container: encoding.container,
    durationSeconds: end - start,
    videoBitrate: 0,
    audioBitrate: encoding.bitrate,
  });
  let stems = [];
  const sink = createSink(
    sinkOptions(encoding, longestSeconds, output.destination),
  );
  const metrics = {
    audioDecodeMs: 0,
    audioMixMs: 0,
    audioEncodeMs: 0,
    audioBlocksInterleaved: 0,
  };
  let exporting = false;
  try {
    stems = await openStems({
      engine,
      stems: options.stems,
      sampleRate: settings.sampleRate,
      audioQuality,
      durationSeconds: longestSeconds,
      openStemOutput,
      createSink,
    });
    engine.beginExport(
      BigInt(secondsToTicks(start)),
      BigInt(secondsToTicks(end)),
      rate.num,
      rate.den,
      "h264",
    );
    exporting = true;
    const window = exportAudioWindow(engine);
    const loudness =
      loudnessTarget === undefined
        ? undefined
        : await startExportLoudness({
            binding: loudnessBinding,
            engine,
            audioSupplier,
            target: loudnessTarget,
            signal,
            metrics,
            enter,
            onProgress,
          });
    const writeThrough = exportAudioWriter({
      engine,
      audioSupplier,
      sink,
      stems: stems.map((stem) => stem.sink),
      sampleRate: settings.sampleRate,
      signal,
      metrics,
      enter,
      onBlock: (written) =>
        onProgress?.({
          phase: "audio",
          ratio: (written / Math.max(1, window.frames)) * AUDIO_SHARE,
          samples: written,
          sampleCount: window.frames,
        }),
    });
    await writeThrough(Infinity);
    const loudnessResult =
      loudness === undefined ? null : finishExportLoudness(engine, loudness);
    engine.endExport();
    exporting = false;
    enter("mux");
    onProgress?.({ phase: "finalizing", ratio: AUDIO_SHARE });
    const finishStarted = performance.now();
    await sink.finish();
    const stemArtifacts = await finishStems(stems);
    const finishMs = performance.now() - finishStarted;
    const written = sink.output;
    if (written === null || sink.bytesWritten === 0)
      throw new Error("the encoder returned an empty result");
    if (signal?.aborted) throw abortReason(signal);
    const renderMs = performance.now() - started;
    const result = {
      renderMs,
      frames: 0,
      audio: true,
      loudness: loudnessResult,
      audioFrames: window.frames,
      container: encoding.container,
      videoCodec: null,
      audioCodec: encoding.codec,
      audioRateControl:
        encoding.encoded === null
          ? null
          : {
              bitrate: encoding.encoded.bitrate,
              level: typeof audioQuality === "string" ? audioQuality : null,
            },
      stems: stemArtifacts.map(({ node, tap, container, audioCodec }) => ({
        node,
        tap,
        container,
        audioCodec,
      })),
      performance: {
        ...metrics,
        finishMs,
        output: {
          mode: output.mode,
          bytes: sink.bytesWritten,
          estimatedBytes: output.estimatedBytes,
          storage: storageSupport(),
          storageEstimate: output.storageEstimate ?? null,
        },
      },
    };
    console.log(JSON.stringify(result));
    return { written, output, stems: stemArtifacts, result };
  } catch (error) {
    if (exporting) endFailedExport(engine);
    const failureReason =
      error instanceof Error ? error : new Error(String(error));
    await abortStems(stems, failureReason);
    const discarded = await output.abort(failureReason).then(
      () => null,
      (abortError) => abortError,
    );
    const sinkAbort = await Promise.resolve(sink.abort(failureReason)).then(
      () => null,
      (abortError) => abortError,
    );
    if (signal?.aborted) throw error;
    if (error instanceof ExportFailureError) throw error;
    let failure = classifyBrowserFailure(error, {
      phase: position.phase,
      backend: "unknown",
      diagnostics: {
        request: {
          startSeconds: start,
          endSeconds: end,
          frameRate: rate,
          container: encoding.container,
          audioCodec: encoding.codec,
          stems: stems.length,
          sources: (project?.sources ?? []).map((source) => source.id),
        },
        output: { mode: output.mode, estimatedBytes: output.estimatedBytes },
      },
    });
    for (const cleanup of [discarded, sinkAbort])
      if (cleanup !== null)
        failure = withSecondaryFailure(failure, {
          code: "UNKNOWN",
          phase: "cleanup",
          message: String(cleanup?.message ?? cleanup),
        });
    throw new ExportFailureError(failure, { cause: error });
  }
}

const AUDIO_SHARE = 0.97;
