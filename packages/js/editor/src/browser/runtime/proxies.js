// Proxies: lighter copies of a source's video, kept in OPFS under the original's content hash so a
// reopened project previews before its files are relinked. The engine decides whether a proxy may
// stand in for its source. Proxies stream to their file while encoding; only a browser without
// writable OPFS keeps them in memory, for this page and within a size limit.
import {
  ALL_FORMATS,
  BufferTarget,
  Conversion,
  Input,
  Mp4OutputFormat,
  Output,
  StreamTarget,
  canEncodeAudio,
} from "mediabunny";
import {
  MEMORY_OUTPUT_COPIES,
  WritableFileDestination,
} from "alpha2/export-destination";
import { defaultAudioTrack, defaultVideoTrack } from "alpha2/mediabunny";
import { MAX_CANVAS_DIMENSION } from "alpha2/project";
import { EditorError } from "../../core/document.js";
import { mediaSource } from "./range-file.js";
import { displaySize, probeEvidence } from "./fingerprint.js";
import { engineLoader } from "./media-end.js";
import { DEFAULT_MEMORY_OUTPUT_LIMIT } from "./output.js";
import {
  holdProxy,
  keptProxies,
  proxyDirectory,
  removeKeptProxies,
  removeUnfinishedProxies,
  unfinishedProxyName,
  whenProxyUnheld,
  whileMakingProxy,
} from "./proxy-storage.js";

/** A proxy's longer displayed edge, in pixels, unless its maker asks for another. */
const PROXY_LONG_EDGE = 960;

/**
 * `longEdge`, or {@link PROXY_LONG_EDGE} when left out. Throws `EditorError`
 * `invalid_proxy_long_edge` unless it is a whole number a proxy can have.
 * @param {unknown} [longEdge]
 * @param {string} [id] The source the proxy is for, for the error.
 * @returns {number}
 */
export function resolveProxyLongEdge(longEdge = PROXY_LONG_EDGE, id) {
  if (
    typeof longEdge === "number" &&
    Number.isInteger(longEdge) &&
    longEdge >= 2 &&
    longEdge <= MAX_CANVAS_DIMENSION
  )
    return longEdge;
  throw new EditorError(
    "invalid_proxy_long_edge",
    `A proxy's longEdge must be a whole number from 2 to ${MAX_CANVAS_DIMENSION}`,
    "proxy",
    id,
  );
}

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

/**
 * How long a proxy conversion may go without progress before it fails as `proxy_stalled`. Some
 * browser encoders stop emitting chunks without an error.
 */
const PROXY_STALL_MS = 30_000;

/**
 * @typedef {{
 *   made_from: import("alpha2/project").MediaFingerprint,
 *   width: number,
 *   height: number,
 *   frame_rate?: { num: number, den: number },
 *   duration_ticks?: number,
 *   audio_sample_rate?: number,
 * }} ProxyRecord
 */

/**
 * Keeps proxies by their original's SHA-256, in OPFS where writable, else in this page's memory
 * within {@link DEFAULT_MEMORY_OUTPUT_LIMIT} by default.
 */
export class ProxyStore {
  /** @type {Map<string, { record: ProxyRecord, file: File }>} */
  #memory = new Map();
  #memoryLimit;
  #stallMs;
  #engine;

  /** `engine` loads the wasm module, which reads the headers of a video. */
  constructor({
    memoryLimit = DEFAULT_MEMORY_OUTPUT_LIMIT,
    stallMs = PROXY_STALL_MS,
    engine = engineLoader(),
  } = {}) {
    this.#memoryLimit = memoryLimit;
    this.#stallMs = stallMs;
    this.#engine = engine;
  }

  /** Holds the proxy of `hash` in use until `release()` so no page removes it (see `holdProxy`). */
  hold(hash) {
    return holdProxy(hash);
  }

  /** The proxy made from the media with `hash`, if one is kept. */
  async find(hash) {
    return this.#memory.get(hash) ?? this.#findOnDisk(hash);
  }

  #memoryBytesBeside(hash) {
    let bytes = 0;
    for (const [other, { file }] of this.#memory)
      if (other !== hash) bytes += file.size;
    return bytes;
  }

  async #findOnDisk(hash) {
    const directory = await proxyDirectory();
    if (!directory) return null;
    try {
      const record = JSON.parse(
        await (
          await (await directory.getFileHandle(`${hash}.json`)).getFile()
        ).text(),
      );
      const file = await (
        await directory.getFileHandle(`${hash}.mp4`)
      ).getFile();
      // Read each time, since another page may have removed it.
      return { record, file };
    } catch {
      return null;
    }
  }

  /** Each kept proxy's original hash and size in bytes, on disk or in this page's memory. */
  async list() {
    const kept = new Map(
      (await keptProxies()).map(({ hash, bytes }) => [hash, bytes]),
    );
    for (const [hash, { file }] of this.#memory)
      kept.set(hash, (kept.get(hash) ?? 0) + file.size);
    return [...kept].map(([hash, bytes]) => ({ hash, bytes }));
  }

  /**
   * Removes the proxies of `hashes` except those held in use; resolves to removed and in-use
   * hashes.
   */
  async remove(hashes) {
    const wanted = [...new Set(hashes)];
    for (const hash of wanted) this.#memory.delete(hash);
    return removeKeptProxies(wanted);
  }

  /**
   * Makes and keeps a proxy of `file` (with `fingerprint`): video scaled to `longEdge` (see
   * {@link proxyTargetSize}) with a key frame every second, original timestamps and audio sample
   * rate. Returns a kept proxy of that size for the same bytes instead. Pages of the origin take
   * turns per hash (`whileMakingProxy`). With `hold`, the answer's `hold` keeps the proxy in use
   * until released.
   *
   * A kept proxy of another size is replaced once the new one is made. While anyone holds it, this
   * page included, that is refused with `proxy_in_use` and the kept proxy stays.
   *
   * Refuses before encoding when the conversion would drop a track the fingerprint records. Rejects
   * with `signal.reason` if `signal` aborts before the proxy is kept, and with `proxy_stalled` when
   * the conversion makes no progress for {@link PROXY_STALL_MS}; neither keeps a file.
   * @param {File | import("../types.js").RangeFile} file
   * @param {import("alpha2/project").MediaFingerprint} fingerprint
   * @param {{ signal?: AbortSignal, onProgress?: (fraction: number) => void, longEdge?: number, hold?: boolean }} [options]
   * @returns {Promise<{ record: ProxyRecord, file: File, hold?: { release(): Promise<void> } }>}
   */
  async generate(
    file,
    fingerprint,
    { signal, onProgress, longEdge, hold = false } = {},
  ) {
    const edge = resolveProxyLongEdge(longEdge);
    signal?.throwIfAborted();
    const hash = fingerprint.content_sha256;
    if (!hash)
      throw new EditorError(
        "unsupported_media",
        "A proxy needs the original's hash",
        "proxy",
      );
    /** @type {Promise<{ width: number, height: number }> | null} */
    let target = null;
    const fits = async (record) => {
      const { width, height } = await (target ??= targetSizeOf(
        file,
        edge,
        this.#engine,
      ));
      return record.width === width && record.height === height;
    };
    const kept = await this.#findFitting(hash, fits, hold);
    if (kept) return kept;
    return whileMakingProxy(hash, { signal }, async (turn) => {
      const made = await this.#findFitting(hash, fits, hold);
      if (made) return made;
      const directory = turn ? await proxyDirectory() : null;
      if (directory) await removeUnfinishedProxies(directory, hash);
      const replaces = (await this.#findOnDisk(hash)) !== null;
      if (replaces && !(await whenProxyUnheld(hash, async () => {})))
        throw proxyInUse(file);
      let held = replaces ? null : await holdProxy(hash);
      const swap = async (keep) => {
        let proxy;
        let next;
        const swapped = await whenProxyUnheld(hash, async () => {
          proxy = await keep();
          // Web Locks grants queued requests in order, so no removal comes before this hold.
          next = holdProxy(hash);
        });
        if (!swapped) throw proxyInUse(file);
        held = await next;
        return proxy;
      };
      try {
        const found = await this.#make(file, fingerprint, hash, {
          signal,
          onProgress,
          longEdge: edge,
          commit: replaces ? swap : (keep) => keep(),
        });
        if (!hold || !held) return found;
        const handed = { ...found, hold: held };
        held = null;
        return handed;
      } finally {
        void held?.release();
      }
    });
  }

  async #findFitting(hash, fits, hold) {
    const kept = await this.find(hash);
    if (!kept || !(await fits(kept.record))) return null;
    if (!hold) return kept;
    const held = await holdProxy(hash);
    const read = await this.find(hash);
    if (read && (await fits(read.record))) return { ...read, hold: held };
    await held.release();
    return null;
  }

  /** Makes the proxy of `file` while holding the turn (see {@link generate}). */
  async #make(
    file,
    fingerprint,
    hash,
    { signal, onProgress, longEdge, commit },
  ) {
    signal?.throwIfAborted();
    const input = new Input({
      source: mediaSource(file, { cache: false }),
      formats: ALL_FORMATS,
    });
    // Installed before setup awaits, so an earlier abort cancels the conversion once it exists.
    let cancel = () => {};
    const onAbort = () => cancel();
    signal?.addEventListener("abort", onAbort, { once: true });
    try {
      const video = await defaultVideoTrack(input);
      if (!video) throw withoutVideo(file);
      const space = await video.getColorSpace().catch(() => null);
      // The browser's scaler tone-maps HDR its own way, so the proxy would not match the original.
      if (space?.transfer === "pq" || space?.transfer === "hlg")
        throw new EditorError(
          "unsupported_media",
          `${file.name} is HDR; the browser cannot make a proxy that keeps its color`,
          "proxy",
        );
      // Proxies have square pixels, so use the original's displayed size.
      const target = proxyTargetSize(
        await displaySize(video, await this.#engine()),
        longEdge,
      );
      const audio = await defaultAudioTrack(input);
      // AAC keeps any sample rate, else PCM; Opus would resample and the engine would refuse the
      // proxy.
      const audioCodec =
        audio &&
        (await canEncodeAudio("aac", {
          numberOfChannels: audio.numberOfChannels,
          sampleRate: audio.sampleRate,
        }).catch(() => false))
          ? "aac"
          : "pcm-s16";
      signal?.throwIfAborted();
      const sink = await this.#open(hash);
      try {
        const output = new Output({
          // No fast start: samples stream out as muxed and nothing rewrites the payload.
          format: new Mp4OutputFormat({ fastStart: false }),
          target: sink.target,
        });
        const conversion = await Conversion.init({
          input,
          output,
          tracks: "all",
          // Without it a conversion starts at the first frame, shifting an original with a late
          // one.
          trim: { start: 0 },
          video: (track) =>
            track === video
              ? {
                  width: target.width,
                  height: target.height,
                  fit: "fill",
                  keyFrameInterval: 1,
                }
              : { discard: true },
          audio: (track) =>
            track === audio ? { codec: audioCodec } : { discard: true },
          showWarnings: false,
        });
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
            track === video || (track === audio && fingerprint.streams?.audio),
        );
        if (left)
          throw new EditorError(
            "unsupported_media",
            `Cannot make a proxy of ${file.name}: this browser cannot convert its ${left.track === video ? "video" : "audio"} (${left.reason})`,
            "proxy",
          );
        // Discard before the output closes it so a cancelled proxy is never committed.
        cancel = () => {
          void sink.discard();
          void conversion.cancel();
        };
        sink.onOverflow = cancel;
        signal?.throwIfAborted();
        // Raced against the conversion, since a stalled encoder may not settle even when cancelled.
        let stalled = null;
        let stallTimer = 0;
        let failStalled = () => {};
        const stall = new Promise((_, reject) => {
          failStalled = reject;
        });
        const armStall = () => {
          clearTimeout(stallTimer);
          stallTimer = setTimeout(() => {
            stalled = new EditorError(
              "proxy_stalled",
              `The proxy of ${file.name} made no progress for ${Math.round(this.#stallMs / 1000)} s; the browser's video decoder or encoder stopped`,
              "proxy",
            );
            failStalled(stalled);
            cancel();
          }, this.#stallMs);
        };
        conversion.onProgress = (fraction) => {
          armStall();
          onProgress?.(fraction);
        };
        armStall();
        const executed = conversion.execute();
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
        // From here a failure discards the file; an abort after keeping leaves it kept.
        cancel = () => {};
        const proxy = await sink.file();
        const evidence = await probeEvidence(proxy, {
          engine: this.#engine,
        });
        const shape = evidence.streams?.video;
        /** @type {ProxyRecord} */
        const record = {
          made_from: fingerprint,
          width: shape?.width ?? 0,
          height: shape?.height ?? 0,
          ...(shape?.frame_rate ? { frame_rate: shape.frame_rate } : {}),
          ...(evidence.duration_ticks === undefined
            ? {}
            : { duration_ticks: evidence.duration_ticks }),
          ...(evidence.streams?.audio
            ? { audio_sample_rate: evidence.streams.audio.sample_rate }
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
        return { record, file: await commit(() => sink.keep(record)) };
      } catch (error) {
        await sink.discard().catch(() => {});
        throw error;
      }
    } finally {
      signal?.removeEventListener("abort", onAbort);
      input.dispose();
    }
  }

  /**
   * Where the proxy of `hash` is written: `target` takes the muxer's writes, `keep(record)` keeps
   * it, `discard()` leaves nothing. The file is written under its own name and moved to
   * `<hash>.mp4` by `keep`, so `discard` removes only what this sink wrote.
   */
  async #open(hash) {
    const directory = await proxyDirectory();
    const name = unfinishedProxyName(hash, uniqueId());
    const kept = `${hash}.mp4`;
    /** @type {FileSystemFileHandle | null} */
    let handle = null;
    let writable = null;
    if (directory)
      try {
        handle = await directory.getFileHandle(name, { create: true });
        if (typeof handle.createWritable === "function")
          writable = await handle.createWritable();
      } catch {
        writable = null;
      }
    if (writable && handle && directory) {
      const destination = new WritableFileDestination(writable);
      /** @type {Promise<void> | null} */
      let discarding = null;
      let ownsKept = false;
      return {
        target: new StreamTarget(destination.writable, { chunked: false }),
        get failure() {
          const failure = destination.failure;
          return failure
            ? notKept(failure.code === "STORAGE_QUOTA_EXCEEDED", failure)
            : null;
        },
        onOverflow: () => {},
        file: () => handle.getFile(),
        keep: async (record) => {
          const old = await this.#findOnDisk(hash);
          try {
            await replaceFile(directory, handle, name, kept, () =>
              removeIfPresent(directory, `${hash}.json`),
            );
            ownsKept = true;
            await writeRecord(directory, hash, record);
          } catch (error) {
            if (old && !ownsKept)
              await writeRecord(directory, hash, old.record).catch(() => {});
            else ownsKept = true;
            throw notKept(error?.name === "QuotaExceededError", error);
          }
          this.#memory.delete(hash);
          return (await directory.getFileHandle(kept)).getFile();
        },
        discard: () =>
          (discarding ??= (async () => {
            await destination.abort().catch(() => {});
            if (ownsKept)
              for (const left of [`${hash}.json`, kept])
                await directory.removeEntry(left).catch(() => {});
            await directory.removeEntry(name).catch(() => {});
          })()),
      };
    }
    // An empty file a browser without `createWritable` could not fill.
    if (handle) await directory?.removeEntry(name).catch(() => {});
    const overflows = (bytes) => {
      const others = this.#memoryBytesBeside(hash);
      if (bytes <= (this.#memoryLimit - others) / MEMORY_OUTPUT_COPIES)
        return null;
      const megabytes = (count) => `${Math.round(count / 1e6)} MB`;
      return new EditorError(
        "resource_limit",
        `This browser cannot keep proxies on disk, and the proxies kept in memory may take at most ${megabytes(this.#memoryLimit)} together, the copies made while one is written included. ${others ? `The others take ${megabytes(others)}: remove some, or preview` : "Preview"} from the original instead.`,
        "proxy",
      );
    };
    const target = new BufferTarget();
    /** @type {File | null} */
    let finished = null;
    const sink = {
      target,
      failure: null,
      onOverflow: () => {},
      file: async () =>
        (finished ??= new File([target.buffer], kept, { type: "video/mp4" })),
      keep: async (record) => {
        const file = await sink.file();
        const failure = overflows(file.size);
        if (failure) throw failure;
        this.#memory.set(hash, { record, file });
        return file;
      },
      discard: async () => {},
    };
    target.onwrite = (_start, end) => {
      if (sink.failure) return;
      sink.failure = overflows(end);
      if (sink.failure) sink.onOverflow();
    };
    return sink;
  }
}

async function targetSizeOf(file, longEdge, engine) {
  const input = new Input({ source: mediaSource(file), formats: ALL_FORMATS });
  try {
    const video = await defaultVideoTrack(input);
    if (!video) throw withoutVideo(file);
    return proxyTargetSize(await displaySize(video, await engine()), longEdge);
  } finally {
    input.dispose();
  }
}

function withoutVideo(file) {
  return new EditorError(
    "unsupported_media",
    `${file.name} has no video to proxy`,
    "proxy",
  );
}

function proxyInUse(file) {
  return new EditorError(
    "proxy_in_use",
    `The kept proxy of ${file.name} has another size and is in use, so it cannot be replaced now`,
    "proxy",
  );
}

function notKept(outOfSpace, cause) {
  return new EditorError(
    outOfSpace ? "storage_quota_exceeded" : "proxy_write_failed",
    `The proxy could not be kept: ${cause.message}`,
    "proxy",
  );
}

async function writeRecord(directory, hash, record) {
  const json = await (
    await directory.getFileHandle(`${hash}.json`, { create: true })
  ).createWritable();
  try {
    await json.write(JSON.stringify(record));
    await json.close();
  } catch (error) {
    await json.abort().catch(() => {});
    throw error;
  }
}

async function removeIfPresent(directory, name) {
  await directory.removeEntry(name).catch((error) => {
    if (error?.name !== "NotFoundError") throw error;
  });
}

function uniqueId() {
  return (
    globalThis.crypto?.randomUUID?.() ??
    `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`
  );
}

/**
 * Moves finished file `handle` (named `from`) over `to`, with `move` where available, else by copy
 * and remove. A failure leaves what `to` held. `beforeReplacing` runs right before `to` changes,
 * again if a refused `move` is followed by a copy.
 * @param {FileSystemDirectoryHandle} directory
 * @param {FileSystemFileHandle} handle
 * @param {string} from
 * @param {string} to
 * @param {() => Promise<void>} beforeReplacing
 */
async function replaceFile(directory, handle, from, to, beforeReplacing) {
  const move =
    /** @type {{ move?: (into: FileSystemDirectoryHandle, name: string) => Promise<void> }} */ (
      handle
    ).move;
  if (typeof move === "function") {
    await beforeReplacing();
    try {
      await move.call(handle, directory, to);
      return;
    } catch {
      // This browser's move refuses here, so copy instead.
    }
  }
  const writable = await (
    await directory.getFileHandle(to, { create: true })
  ).createWritable();
  try {
    const reader = (await handle.getFile()).stream().getReader();
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      await writable.write(value);
    }
    await beforeReplacing();
    await writable.close();
  } catch (error) {
    await writable.abort().catch(() => {});
    throw error;
  }
  await directory.removeEntry(from).catch(() => {});
}
