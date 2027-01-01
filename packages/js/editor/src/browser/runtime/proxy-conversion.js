import {
  BufferTarget,
  Conversion,
  EncodedPacketSink,
  Input,
  Mp4OutputFormat,
  Output,
  Quality,
  StreamTarget,
  VideoSampleSink,
  canEncodeVideo,
} from "mediabunny";
import { shownHiddenColumns } from "alpha2";
import {
  MEMORY_OUTPUT_COPIES,
  WritableFileDestination,
} from "alpha2/export-destination";
import {
  INPUT_FORMATS,
  accelerationFor,
  defaultAudioTrack,
  defaultVideoTrack,
  probeAudioStreams,
  readPictureEdits,
  shownPictureTimes,
  streamCrop,
  streamVisiblePart,
  streamVisibleSize,
} from "alpha2/mediabunny";
import { EditorError } from "../../core/document.js";
import { displaySize, probeEvidence } from "./fingerprint.js";
import { colorConversion } from "./proxy-frames.js";
import {
  LostSoundError,
  canConvert,
  proxySound,
  withDecodedSound,
} from "./proxy-sound.js";
import { proxyDirectory } from "./proxy-storage.js";
import { mediaSource } from "./range-file.js";
import { orUnstated } from "./read-failure.js";

/** A proxy's longer displayed edge, in pixels, unless its maker asks for another. */
export const PROXY_LONG_EDGE = 960;

/** Names how {@link convertProxy} makes a proxy; a change of what it writes changes it. */
export const PROXY_RECIPE = "alpha2-editor/1";

/**
 * The size of a proxy whose original is displayed at `shown`: its longer edge at most `longEdge`,
 * never enlarged, each edge rounded to an even number.
 * @param {{ readonly width: number, readonly height: number }} shown
 * @param {number} [longEdge]
 * @returns {{ width: number, height: number }}
 */
export function proxyTargetSize(shown, longEdge = PROXY_LONG_EDGE) {
  const scale = Math.min(1, longEdge / Math.max(shown.width, shown.height));
  const even = (value) => Math.max(2, 2 * Math.round((value * scale) / 2));
  return { width: even(shown.width), height: even(shown.height) };
}

/** @type {{ conversion: Awaited<ReturnType<typeof colorConversion>> } | undefined} */
let answeredColors;

/** @typedef {import("../types.js").ProxyRecord} ProxyRecord */

/**
 * The memory proxies may take, for a browser without files to write: `limit` for all of them, of
 * which other proxies take `others`.
 * @typedef {{ readonly limit: number, readonly others: number }} ProxyMemory
 */

/**
 * What to convert and where to: `unfinished` is the file's name in the proxy directory while it is
 * written.
 * @typedef {{
 *   readonly file: File | import("../types.js").RangeFile,
 *   readonly fingerprint: import("alpha2/project").MediaFingerprint,
 *   readonly unfinished: string,
 *   readonly longEdge: number,
 *   readonly memory: ProxyMemory,
 *   readonly stallMs: number,
 * }} ProxyRequest
 */

/**
 * Converts as `request` asks. Resolves to the proxy's record and, where no file can be written, the
 * proxy in memory; else `file` is `null` and the proxy is finished under `request.unfinished`,
 * which the caller also removes after a rejection. Rejects with `signal.reason` once `signal`
 * aborts, and with `proxy_stalled` after `request.stallMs` without progress.
 * @param {ProxyRequest} request
 * @param {{ signal?: AbortSignal, onProgress?: (fraction: number) => void, engine: () => Promise<import("./media-end.js").EngineWasm> }} options
 * @returns {Promise<{ record: ProxyRecord, file: File | null }>}
 */
export async function convertProxy(
  { file, fingerprint, unfinished, longEdge, memory, stallMs },
  { signal, onProgress, engine },
) {
  signal?.throwIfAborted();
  const input = new Input({
    source: mediaSource(file, { cache: false }),
    formats: INPUT_FORMATS,
  });
  // Installed before setup awaits, so an earlier abort cancels the conversion once it exists.
  let cancel = () => {};
  const onAbort = () => cancel();
  signal?.addEventListener("abort", onAbort, { once: true });
  try {
    const video = await defaultVideoTrack(input);
    if (!video) throw proxyWithoutVideo(file);
    const space = await video.getColorSpace().catch(() => null);
    // The browser's scaler tone-maps HDR its own way, so the proxy would not match the original.
    if (space?.transfer === "pq" || space?.transfer === "hlg")
      throw new EditorError(
        "unsupported_media",
        `${file.name} is HDR; the browser cannot make a proxy that keeps its color`,
        "proxy",
      );
    if (await video.canBeTransparent())
      throw new EditorError(
        "unsupported_media",
        `${file.name} has transparency; a proxy is opaque and would hide the layers below it`,
        "proxy",
      );
    const colors = answeredColors
      ? Promise.resolve(answeredColors)
      : colorConversion(engine).then(
          (conversion) => (answeredColors = { conversion }),
        );
    colors.catch(() => {});
    // Proxies have square pixels, so use the original's displayed size.
    const target = proxyTargetSize(
      await displaySize(file, video, await engine()),
      longEdge,
    );
    const fromMemory = target.width % 4 !== 0;
    const shownTime = await shownPictureTimes(file, video, await engine());
    const end = await picturesEnd(file, video);
    const decoded = end !== null;
    const heard = await defaultAudioTrack(input);
    const soundOfDefault = async () => {
      const sound = await proxySound(
        input,
        file,
        heard ? [heard] : [],
        decoded,
      );
      if (await canConvert(sound)) return sound;
      if (!fingerprint.streams?.audio)
        return proxySound(input, file, [], decoded);
      throw new EditorError(
        "unsupported_media",
        `Cannot make a proxy of ${file.name}: this browser cannot convert its audio (undecodable_source_codec)`,
        "proxy",
      );
    };
    const every = await proxySound(
      input,
      file,
      await input.getAudioTracks(),
      decoded,
    );
    signal?.throwIfAborted();
    const convert = async (sound, encoder) => {
      cancel = () => {};
      const sink = await openOutput(unfinished, memory);
      let stallTimer = 0;
      try {
        const output = new Output({
          // No fast start: samples stream out as muxed and nothing rewrites the payload.
          format: new Mp4OutputFormat({ fastStart: false }),
          target: sink.target,
        });
        // Raced against the conversion, since a stalled encoder may not settle even when cancelled.
        let stalled = null;
        /** @type {{ execute(): Promise<void>, cancel(): Promise<void> } | null} */
        let running = null;
        let failStalled = () => {};
        const stall = new Promise((_, reject) => {
          failStalled = reject;
        });
        const armStall = () => {
          clearTimeout(stallTimer);
          stallTimer = setTimeout(() => {
            stalled = new EditorError(
              "proxy_stalled",
              `The proxy of ${file.name} made no progress for ${Math.round(stallMs / 1000)} s; the browser's video decoder or encoder stopped`,
              "proxy",
            );
            failStalled(stalled);
            cancel();
          }, stallMs);
        };
        // Discard before the output closes it so a cancelled proxy is never committed.
        cancel = () => {
          void sink.discard();
          if (running) void running.cancel();
          else failStalled(signal?.reason);
        };
        sink.onOverflow = cancel;
        signal?.throwIfAborted();
        armStall();
        const shown = shownRegion(file, video, await engine(), encoder);
        shown.catch(() => {});
        const crop = await Promise.race([shown, stall]);
        const { conversion: convertsColors } = await Promise.race([
          colors,
          stall,
        ]);
        const convertsPicture =
          convertsColors ?? (fromMemory ? inMemory : null);
        const process =
          shownTime || convertsPicture
            ? (sample) => {
                if (shownTime)
                  sample.setTimestamp(Math.max(0, shownTime(sample.timestamp)));
                return convertsPicture ? convertsPicture(sample) : sample;
              }
            : null;
        const initialized = Conversion.init({
          input,
          output,
          composable: !sound.copied,
          tracks: "all",
          // Without it a conversion starts at the first frame, shifting an original with a late
          // one.
          trim: { start: 0, ...(end === null ? {} : { end }) },
          video: (track) =>
            track === video
              ? {
                  width: target.width,
                  height: target.height,
                  fit: "fill",
                  ...(crop ? { crop } : {}),
                  ...encoder,
                  ...(process ? { process } : {}),
                  keyFrameInterval: 1,
                  quality: new Quality({
                    quality: "high",
                    preferBitrate: true,
                  }),
                }
              : { discard: true },
          audio: (track) =>
            sound.copied && sound.sounds.some((kept) => kept.track === track)
              ? { codec: "aac" }
              : { discard: true },
          showWarnings: false,
        });
        initialized.catch(() => {});
        const conversion = await Promise.race([initialized, stall]);
        running = conversion;
        if (!conversion.isValid)
          throw new EditorError(
            "unsupported_media",
            `Cannot make a proxy of ${file.name}: ${conversion.discardedTracks
              .map((track) => track.reason)
              .join(", ")}`,
            "proxy",
          );
        // The engine reads a proxy only with every stream its original's fingerprint records.
        const left = conversion.discardedTracks.find(
          ({ track }) =>
            track === video ||
            (sound.copied && track === heard && fingerprint.streams?.audio),
        );
        if (left)
          throw new EditorError(
            "unsupported_media",
            `Cannot make a proxy of ${file.name}: this browser cannot convert its ${left.track === video ? "video" : "audio"} (${left.reason})`,
            "proxy",
          );
        const progressed = (fraction) => {
          armStall();
          onProgress?.(fraction);
        };
        armStall();
        if (sound.copied) conversion.onProgress = progressed;
        else
          running = await Promise.race([
            withDecodedSound({
              conversion,
              output,
              file,
              sounds: sound.sounds,
              heard,
              engine: await engine(),
              onProgress: progressed,
            }),
            stall,
          ]);
        signal?.throwIfAborted();
        const executed = running.execute();
        executed.catch(() => {});
        try {
          await Promise.race([executed, stall]);
        } catch (error) {
          signal?.throwIfAborted();
          throw stalled ?? sink.failure ?? error;
        } finally {
          clearTimeout(stallTimer);
        }
        signal?.throwIfAborted();
        if (stalled) throw stalled;
        if (sink.failure) throw sink.failure;
        cancel = () => {};
        const proxy = await sink.file();
        const evidence = await probeEvidence(proxy, {
          engine,
        });
        const shape = evidence.streams?.video;
        /** @type {ProxyRecord} */
        const record = {
          made_from: fingerprint,
          recipe: PROXY_RECIPE,
          width: shape?.width ?? 0,
          height: shape?.height ?? 0,
          ...(shape?.frame_rate ? { frame_rate: shape.frame_rate } : {}),
          ...(evidence.duration_ticks === undefined
            ? {}
            : { duration_ticks: evidence.duration_ticks }),
          ...(evidence.streams?.audio
            ? { audio_sample_rate: evidence.streams.audio.sample_rate }
            : {}),
          ...(sound === every && every.sounds.length > 0
            ? { audio_streams: await probeAudioStreams(proxy) }
            : {}),
        };
        if (
          !record.width ||
          !record.height ||
          (fingerprint.streams?.audio && record.audio_sample_rate === undefined)
        )
          throw new EditorError(
            "unsupported_media",
            `Cannot make a proxy of ${file.name}: the converted file lacks its ${record.width && record.height ? "audio" : "video"}`,
            "proxy",
          );
        return { record, file: sink.onDisk ? null : proxy };
      } catch (error) {
        clearTimeout(stallTimer);
        await sink.discard().catch(() => {});
        throw error;
      }
    };
    const refused = (error) =>
      signal?.aborted ||
      error instanceof LostSoundError ||
      (error instanceof EditorError && error.code !== "unsupported_media");
    const preferred = await preferredEncoding(video, await engine(), target);
    const convertWith = async (sound) => {
      if (preferred)
        try {
          return await convert(sound, preferred);
        } catch (error) {
          if (refused(error)) throw error;
        }
      try {
        return await convert(sound, {});
      } catch (error) {
        if (error instanceof EditorError || refused(error)) throw error;
        // The browser may have chosen a hardware decoder or encoder that fails.
        return await convert(sound, {
          hardwareAcceleration: "prefer-software",
        }).catch((again) => {
          throw refused(again) ? again : error;
        });
      }
    };
    if (await canConvert(every))
      try {
        return await convertWith(every);
      } catch (error) {
        if (signal?.aborted || !(error instanceof LostSoundError)) throw error;
      }
    return await convertWith(await soundOfDefault());
  } finally {
    signal?.removeEventListener("abort", onAbort);
    input.dispose();
  }
}

/**
 * When the edit list of `video` ends before its pictures do, in seconds; `null` for a video shown to
 * its last picture. Refuses one of several parts, of which mediabunny converts only the first.
 * @param {import("./media-end.js").MediaFile} file
 * @param {import("mediabunny").InputVideoTrack} video
 * @returns {Promise<number | null>}
 */
async function picturesEnd(file, video) {
  const [edit, ...others] = await readPictureEdits(file, video);
  if (others.length > 0 || edit.laterUnits !== 0)
    throw new EditorError(
      "unsupported_media",
      `${file.name} plays several parts of its video one after another (its edit list); the browser cannot make a proxy of it`,
      "proxy",
    );
  const last = await new EncodedPacketSink(video).getPacket(Infinity, {
    metadataOnly: true,
  });
  return last !== null && last.timestamp >= edit.endSeconds
    ? edit.endSeconds
    : null;
}

/**
 * The region of `video` to convert, since mediabunny does not apply a container's crop, nor does
 * every decoder apply the stream's at the left; `null` for the whole picture. Where the stream has
 * one, a picture decoded as the conversion does tells.
 * @param {import("./media-end.js").MediaFile} file
 * @param {import("mediabunny").InputVideoTrack} video
 * @param {import("./media-end.js").EngineWasm} engine
 * @param {{ hardwareAcceleration?: HardwareAcceleration }} decoding
 * @returns {Promise<import("mediabunny").CropRectangle | null>}
 */
async function shownRegion(file, video, engine, { hardwareAcceleration }) {
  const crop = await streamCrop(file, video, engine, orUnstated);
  const packets = new EncodedPacketSink(video);
  const stated = await streamVisiblePart(video, packets, engine, orUnstated);
  const first = stated?.left
    ? await new VideoSampleSink(video, { hardwareAcceleration })
        .getSample(await video.getFirstTimestamp())
        .catch(() => null)
    : null;
  first?.close();
  const hidden = first
    ? shownHiddenColumns(first.visibleRect.width, stated)
    : 0;
  if (!crop && hidden === 0) return null;
  const { width, height } =
    first?.visibleRect ??
    (await streamVisibleSize(video, packets, engine, undefined, orUnstated));
  const stored = [
    { hidden: crop?.top ?? 0, of: height },
    { hidden: crop?.right ?? 0, of: width },
    { hidden: crop?.bottom ?? 0, of: height },
    { hidden: (crop?.left ?? 0) + hidden, of: width },
  ];
  const turns = (await video.getRotation()) / 90;
  const turned = stored.map((_, side) => stored[(side + 4 - turns) % 4]);
  const [top, right, bottom, left] = (await video.getFlip())
    ? [turned[0], turned[3], turned[2], turned[1]]
    : turned;
  const shown = {
    width: first?.displayWidth ?? (await video.getDisplayWidth()),
    height: first?.displayHeight ?? (await video.getDisplayHeight()),
  };
  const cut = (side, length) => Math.ceil((side.hidden * length) / side.of);
  const region = {
    left: cut(left, shown.width),
    top: cut(top, shown.height),
    width: shown.width - cut(left, shown.width) - cut(right, shown.width),
    height: shown.height - cut(top, shown.height) - cut(bottom, shown.height),
  };
  return region.width > 0 && region.height > 0 ? region : null;
}

/**
 * `sample` on a canvas in memory, unless it is a picture as decoded. Chrome's encoders read a canvas
 * on the GPU whose width is no multiple of 4 without its last two columns, and stretch the others
 * over its width.
 * @param {import("mediabunny").VideoSample} sample
 */
function inMemory(sample) {
  if (/^(I4|NV)/.test(sample.format ?? "")) return sample;
  const { displayWidth: width, displayHeight: height } = sample;
  const context = new OffscreenCanvas(width, height).getContext("2d", {
    willReadFrequently: true,
  });
  if (!context) return sample;
  sample.draw(context, 0, 0);
  return context.canvas;
}

// mediabunny's `hardwareAcceleration` is for the decoder and the encoder alike.
async function preferredEncoding(video, engine, { width, height }) {
  try {
    const packets = new EncodedPacketSink(video);
    const hardwareAcceleration = await accelerationFor(
      video,
      await streamVisiblePart(video, packets, engine),
      "prefer-hardware",
    );
    const config = await video.getDecoderConfig();
    const [decodes, encodes] = await Promise.all([
      VideoDecoder.isConfigSupported({ ...config, hardwareAcceleration }),
      canEncodeVideo("avc", { width, height, hardwareAcceleration }),
    ]);
    return decodes.supported && encodes
      ? { codec: "avc", hardwareAcceleration }
      : null;
  } catch {
    return null;
  }
}

/**
 * Where a proxy is written: the file `unfinished` in the proxy directory, or memory within
 * `memory`. `target` takes the muxer's writes, `file()` reads what they made, and `discard()` stops
 * writing.
 */
async function openOutput(unfinished, memory) {
  const directory = await proxyDirectory();
  /** @type {FileSystemFileHandle | null} */
  let handle = null;
  let writable = null;
  if (directory)
    try {
      handle = await directory.getFileHandle(unfinished, { create: true });
      if (typeof handle.createWritable === "function")
        writable = await handle.createWritable();
    } catch {
      writable = null;
    }
  if (writable && handle) {
    const written = handle;
    const destination = new WritableFileDestination(writable);
    /** @type {Promise<void> | null} */
    let discarding = null;
    return {
      onDisk: true,
      target: new StreamTarget(destination.writable, { chunked: false }),
      get failure() {
        const failure = destination.failure;
        return failure
          ? proxyNotKept(failure.code === "STORAGE_QUOTA_EXCEEDED", failure)
          : null;
      },
      onOverflow: () => {},
      file: () => written.getFile(),
      discard: () => (discarding ??= destination.abort().catch(() => {})),
    };
  }
  // An empty file a browser without `createWritable` could not fill.
  if (handle) await directory?.removeEntry(unfinished).catch(() => {});
  const target = new BufferTarget();
  const sink = {
    onDisk: false,
    target,
    /** @type {EditorError | null} */
    failure: null,
    onOverflow: () => {},
    file: async () =>
      new File([target.buffer], "proxy.mp4", { type: "video/mp4" }),
    discard: async () => {},
  };
  target.onwrite = (_start, end) => {
    if (sink.failure) return;
    sink.failure = memoryRefusal(end, memory);
    if (sink.failure) sink.onOverflow();
  };
  return sink;
}

/**
 * Why a proxy of `bytes` cannot be kept in memory, or `null`.
 * @param {number} bytes
 * @param {ProxyMemory} memory
 */
export function memoryRefusal(bytes, { limit, others }) {
  if (bytes <= (limit - others) / MEMORY_OUTPUT_COPIES) return null;
  const megabytes = (count) => `${Math.round(count / 1e6)} MB`;
  return new EditorError(
    "resource_limit",
    `This browser cannot keep proxies on disk, and the proxies kept in memory may take at most ${megabytes(limit)} together, the copies made while one is written included. ${others ? `The others take ${megabytes(others)}: remove some, or preview` : "Preview"} from the original instead.`,
    "proxy",
  );
}

export function proxyWithoutVideo(file) {
  return new EditorError(
    "unsupported_media",
    `${file.name} has no video to proxy`,
    "proxy",
  );
}

export function proxyNotKept(outOfSpace, cause) {
  return new EditorError(
    outOfSpace ? "storage_quota_exceeded" : "proxy_write_failed",
    `The proxy could not be kept: ${cause.message}`,
    "proxy",
  );
}
