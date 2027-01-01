// Proxies: lighter copies of a source's video, kept in OPFS under the original's content hash so a
// reopened project previews before its files are relinked. The engine decides whether a proxy may
// stand in for its source. Proxies stream to their file while encoding; only a browser without
// writable OPFS keeps them in memory, for this page and within a size limit.
import { Input } from "mediabunny";
import { proxyMismatches } from "alpha2/assets";
import { INPUT_FORMATS, defaultVideoTrack } from "alpha2/mediabunny";
import { MAX_CANVAS_DIMENSION } from "alpha2/project";
import { EditorError } from "../../core/document.js";
import { convertInWorker } from "../proxy-worker.js";
import { displaySize } from "./fingerprint.js";
import { engineLoader } from "./media-end.js";
import { DEFAULT_MEMORY_OUTPUT_LIMIT } from "./output.js";
import {
  PROXY_LONG_EDGE,
  PROXY_RECIPE,
  convertProxy,
  memoryRefusal,
  proxyNotKept,
  proxyTargetSize,
  proxyWithoutVideo,
} from "./proxy-conversion.js";
import {
  holdProxy,
  keptProxies,
  proxyDirectory,
  removeKeptProxies,
  removeUnfinishedProxies,
  removeUnfinishedProxy,
  unfinishedProxyName,
  whenProxyUnheld,
  whileMakingProxy,
} from "./proxy-storage.js";
import { mediaSource } from "./range-file.js";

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
 * How long a proxy conversion may go without progress before it fails as `proxy_stalled`. Some
 * browser encoders stop emitting chunks without an error.
 */
const PROXY_STALL_MS = 30_000;

/** @typedef {import("../types.js").ProxyRecord} ProxyRecord */

/**
 * Keeps proxies by their original's SHA-256, in OPFS where writable, else in this page's memory
 * within {@link DEFAULT_MEMORY_OUTPUT_LIMIT} by default.
 */
export class ProxyStore {
  recipe = PROXY_RECIPE;
  /** @type {Map<string, { record: ProxyRecord, file: File }>} */
  #memory = new Map();
  #memoryLimit;
  #stallMs;
  #engine;
  #workerFactory;

  /**
   * `engine` loads the wasm module, which reads the headers of a video. `workerFactory` makes
   * workers running `installProxyWorker`, one per conversion.
   * @param {{ memoryLimit?: number, stallMs?: number, engine?: () => Promise<import("./media-end.js").EngineWasm>, workerFactory?: () => Worker }} [options]
   */
  constructor({
    memoryLimit = DEFAULT_MEMORY_OUTPUT_LIMIT,
    stallMs = PROXY_STALL_MS,
    engine = engineLoader(),
    workerFactory,
  } = {}) {
    this.#memoryLimit = memoryLimit;
    this.#stallMs = stallMs;
    this.#engine = engine;
    this.#workerFactory = workerFactory;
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
   * rate. Returns a kept proxy of that size and {@link PROXY_RECIPE} for the same bytes instead. Pages of the origin take
   * turns per hash (`whileMakingProxy`). With `hold`, the answer's `hold` keeps the proxy in use
   * until released.
   *
   * A kept proxy of another size or recipe is replaced once the new one is made. While anyone holds it, this
   * page included, that is refused with `proxy_in_use` and the kept proxy stays.
   *
   * Refuses before encoding when the conversion would drop a track the fingerprint records, and after
   * it when the engine would not read the proxy in place of the original (`details.mismatches` says
   * why). Rejects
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
      if (record.recipe !== PROXY_RECIPE) return false;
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
    const unfinished = unfinishedProxyName(hash, uniqueId());
    try {
      const { record, file: inMemory } = await this.#convert(
        {
          file,
          fingerprint,
          unfinished,
          longEdge,
          memory: {
            limit: this.#memoryLimit,
            others: this.#memoryBytesBeside(hash),
          },
          stallMs: this.#stallMs,
        },
        { signal, onProgress },
      );
      const mismatches = proxyMismatches(
        await this.#engine(),
        proxyVariant(record),
        fingerprint,
      );
      if (mismatches.length > 0)
        throw new EditorError(
          "unsupported_media",
          `Cannot make a proxy of ${file.name}: the converted file differs in ${mismatches
            .map((mismatch) => mismatch.replaceAll("_", " "))
            .join(", ")}`,
          "proxy",
          undefined,
          true,
          { details: { mismatches } },
        );
      signal?.throwIfAborted();
      return {
        record,
        file: await commit(() =>
          inMemory
            ? this.#keepInMemory(hash, record, inMemory)
            : this.#keepOnDisk(hash, record, unfinished),
        ),
      };
    } catch (error) {
      await removeUnfinishedProxy(unfinished);
      throw error;
    }
  }

  async #convert(request, options) {
    if (typeof this.#workerFactory === "function") {
      const made = await convertInWorker(this.#workerFactory, request, {
        ...options,
        engine: this.#engine,
      });
      if (made) return made;
    }
    return convertProxy(request, { ...options, engine: this.#engine });
  }

  #keepInMemory(hash, record, file) {
    const refusal = memoryRefusal(file.size, {
      limit: this.#memoryLimit,
      others: this.#memoryBytesBeside(hash),
    });
    if (refusal) throw refusal;
    this.#memory.set(hash, { record, file });
    return file;
  }

  async #keepOnDisk(hash, record, unfinished) {
    const directory = await proxyDirectory();
    const kept = `${hash}.mp4`;
    const old = await this.#findOnDisk(hash);
    let replaced = false;
    try {
      await replaceFile(
        directory,
        await directory.getFileHandle(unfinished),
        unfinished,
        kept,
        () => removeIfPresent(directory, `${hash}.json`),
      );
      replaced = true;
      await writeRecord(directory, hash, record);
    } catch (error) {
      if (old && !replaced)
        await writeRecord(directory, hash, old.record).catch(() => {});
      else
        for (const left of [`${hash}.json`, kept])
          await directory?.removeEntry(left).catch(() => {});
      throw proxyNotKept(error?.name === "QuotaExceededError", error);
    }
    this.#memory.delete(hash);
    return (await directory.getFileHandle(kept)).getFile();
  }
}

/**
 * @param {ProxyRecord} record
 * @returns {import("alpha2/assets").ProxyVariant}
 */
function proxyVariant({ recipe: _recipe, ...facts }) {
  return {
    id: "made",
    source_revision: 0,
    ...facts,
    state: { state: "ready" },
  };
}

async function targetSizeOf(file, longEdge, engine) {
  const input = new Input({
    source: mediaSource(file),
    formats: INPUT_FORMATS,
  });
  try {
    const video = await defaultVideoTrack(input);
    if (!video) throw proxyWithoutVideo(file);
    return proxyTargetSize(
      await displaySize(file, video, await engine()),
      longEdge,
    );
  } finally {
    input.dispose();
  }
}

function proxyInUse(file) {
  return new EditorError(
    "proxy_in_use",
    `The kept proxy of ${file.name} has another size or is outdated, and is in use, so it cannot be replaced now`,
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
  let reader;
  try {
    reader = (await handle.getFile()).stream().getReader();
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      await writable.write(value);
    }
    await beforeReplacing();
    await writable.close();
  } catch (error) {
    await reader?.cancel(error).catch(() => {});
    await writable.abort().catch(() => {});
    throw error;
  }
  await directory.removeEntry(from).catch(() => {});
}
