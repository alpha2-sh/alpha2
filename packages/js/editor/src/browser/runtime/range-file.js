import { CustomSource, BlobSource } from "mediabunny";

import { raceAbort } from "alpha2/abort";
import { markReadFailure } from "./read-failure.js";

import { EditorError } from "../../core/document.js";

const RANGE_FILE = "alpha2.range-file";
const BLOCK_BYTES = 256 * 1024;
const MAX_CACHED_READ_BYTES = 16 * 1024 * 1024;
export const DEFAULT_RANGE_CACHE_BYTES = 384 * 1024 * 1024;
const MAX_READ_AHEAD_HEADS = 3;
const FIRST_READ_AHEAD_BLOCKS = 4;
const MAX_READ_AHEAD_BLOCKS = 32;
const READ_AHEAD_STEP_BLOCKS = 4;
const MAX_READ_AHEAD_FETCHES = 2;
const HEAD_REACH_BLOCKS = 4;

/**
 * @typedef {{ readonly key: string, readonly index: number, readonly bytes: Uint8Array }} CachedBlock
 * @typedef {{ readonly fetch: BlockFetch, readonly bytes: Promise<Uint8Array> }} PendingBlock
 */

/** @type {Map<string, CachedBlock>} */
const cached = new Map();
/** @type {Map<string, PendingBlock>} */
const pending = new Map();
let cachedBytes = 0;
let cacheLimit = DEFAULT_RANGE_CACHE_BYTES;

const blockKey = (key, index) => `${key}\n${index}`;

function keepBlock(key, index, bytes) {
  const id = blockKey(key, index);
  forgetBlock(id);
  cached.set(id, { key, index, bytes });
  cachedBytes += bytes.length;
  evictBlocks();
}

function forgetBlock(id) {
  const block = cached.get(id);
  if (!block) return;
  cached.delete(id);
  cachedBytes -= block.bytes.length;
}

function evictBlocks() {
  for (const id of cached.keys()) {
    if (cachedBytes <= cacheLimit) return;
    forgetBlock(id);
  }
}

function cachedBlock(key, index) {
  const id = blockKey(key, index);
  const block = cached.get(id);
  if (!block) return undefined;
  cached.delete(id);
  cached.set(id, block);
  return block.bytes;
}

/**
 * Names the bytes a file reads: its URL, whole size and version. Files with one key share their
 * cached blocks.
 * @param {{ url: string, size: number, version?: string, offset?: number, total?: number }} file
 */
export function rangeKeyOf(file) {
  const total = file.total ?? (file.offset ?? 0) + file.size;
  return `${file.url}\n${total}\n${file.version}`;
}

/**
 * The cached blocks of `file`, least recently read first, for another realm's `keepRangeBlocks`.
 * @returns {{ index: number, bytes: Uint8Array<ArrayBuffer> }[]}
 */
export function rangeBlocksOf(file) {
  const key = rangeKeyOf(file);
  return [...cached.values()]
    .filter((block) => block.key === key)
    .map(({ index, bytes }) => ({ index, bytes }));
}

/** As `rangeBlocksOf`, dropping them here. */
export function takeRangeBlocksOf(file) {
  const blocks = rangeBlocksOf(file);
  dropRangeBlocks(file);
  return blocks;
}

/** Caches blocks another realm read of `file`. */
export function keepRangeBlocks(file, blocks) {
  const key = rangeKeyOf(file);
  for (const { index, bytes } of blocks) keepBlock(key, index, bytes);
}

/** Drops the cached blocks of `file`, and does not keep those being fetched. */
export function dropRangeBlocks(file) {
  const key = rangeKeyOf(file);
  for (const [id, block] of cached) if (block.key === key) forgetBlock(id);
  for (const { fetch } of pending.values())
    if (fetch.key === key) fetch.keeps = false;
}

/** Bounds this realm's block cache, evicting the blocks read longest ago. */
export function setRangeCacheBytes(limit) {
  cacheLimit = limit;
  evictBlocks();
}

export function rangeCacheBytes() {
  return cachedBytes;
}

async function fetchRange(file, first, last, signal) {
  const { url } = file;
  const response = await fetch(url, {
    headers: { range: `bytes=${first}-${last}` },
    signal,
  });
  const contentRange = response.headers.get("content-range") ?? "";
  const total = /^bytes (?:\d+-\d+|\*)\/(\d+)$/.exec(contentRange)?.[1];
  const etag = response.headers.get("etag");
  if (
    (total !== undefined && Number(total) !== file.total) ||
    (response.status === 206 &&
      file.version.startsWith('"') &&
      etag?.startsWith('"') &&
      etag !== file.version)
  ) {
    await response.body?.cancel().catch(() => {});
    dropRangeBlocks(file);
    throw new EditorError(
      "media_changed",
      `The file at ${url} is no longer the one that was imported. Import it again`,
      "read",
    );
  }
  const range = /^bytes (\d+)-(\d+)\//.exec(contentRange);
  if (
    response.status !== 206 ||
    Number(range?.[1]) !== first ||
    Number(range?.[2]) !== last
  ) {
    await response.body?.cancel().catch(() => {});
    throw new Error(
      `${url} answered bytes ${first}-${last} with ${response.status} ${contentRange}`.trim(),
    );
  }
  return response;
}

class BlockFetch {
  #holds = 0;
  #stop = new AbortController();
  #file;
  /** @type {{ resolve: (bytes: Uint8Array) => void, reject: (error: unknown) => void }[]} */
  #blocks = [];
  done = false;
  keeps = true;

  constructor(file, first, last, ahead) {
    this.key = rangeKeyOf(file);
    this.first = first;
    this.last = last;
    this.ahead = ahead;
    this.#file = file;
    for (let index = first; index <= last; index += 1) {
      const bytes = new Promise((resolve, reject) =>
        this.#blocks.push({ resolve, reject }),
      );
      bytes.catch(() => {});
      pending.set(blockKey(this.key, index), { fetch: this, bytes });
    }
    void this.#run().catch((error) => this.#settle(error));
  }

  hold() {
    this.#holds += 1;
    let held = true;
    return () => {
      if (!held) return;
      held = false;
      this.#holds -= 1;
      if (this.#holds > 0 || this.done) return;
      this.#settle(new DOMException("The read was given up", "AbortError"));
      this.#stop.abort();
    };
  }

  #settle(error) {
    if (this.done) return;
    this.done = true;
    for (let index = this.first; index <= this.last; index += 1) {
      const id = blockKey(this.key, index);
      if (pending.get(id)?.fetch === this) pending.delete(id);
      this.#blocks[index - this.first].reject(error);
    }
  }

  #deliver(index, bytes) {
    if (this.done) return;
    const id = blockKey(this.key, index);
    if (pending.get(id)?.fetch === this) pending.delete(id);
    if (this.keeps) keepBlock(this.key, index, bytes);
    this.done = index === this.last;
    this.#blocks[index - this.first].resolve(bytes);
  }

  async #run() {
    const start = this.first * BLOCK_BYTES;
    const end = Math.min((this.last + 1) * BLOCK_BYTES, this.#file.total);
    const response = await fetchRange(
      this.#file,
      start,
      end - 1,
      this.#stop.signal,
    );
    const body = response.body.getReader();
    let index = this.first;
    let received = 0;
    let filled = 0;
    let block = new Uint8Array(Math.min(BLOCK_BYTES, end - start));
    for (;;) {
      const { done, value } = await body.read();
      if (done) break;
      received += value.length;
      if (received > end - start) {
        body.cancel().catch(() => {});
        break;
      }
      for (let at = 0; at < value.length;) {
        const part = value.subarray(at, at + block.length - filled);
        block.set(part, filled);
        filled += part.length;
        at += part.length;
        if (filled < block.length) continue;
        this.#deliver(index, block);
        index += 1;
        filled = 0;
        block = new Uint8Array(
          Math.min(BLOCK_BYTES, Math.max(0, end - index * BLOCK_BYTES)),
        );
      }
    }
    if (received !== end - start)
      throw new Error(
        `${this.#file.url} sent ${received} bytes for a range of ${end - start}`,
      );
  }
}

function fetchMissing(file, first, last, ahead) {
  const key = rangeKeyOf(file);
  const started = [];
  for (let index = first; index <= last; index += 1) {
    const missing = (at) =>
      at <= last &&
      !cached.has(blockKey(key, at)) &&
      !pending.has(blockKey(key, at));
    if (!missing(index)) continue;
    const start = index;
    while (missing(index + 1)) index += 1;
    started.push(new BlockFetch(file, start, index, ahead));
  }
  return started;
}

async function readBlock(file, index, signal) {
  const key = rangeKeyOf(file);
  for (;;) {
    const kept = cachedBlock(key, index);
    if (kept) return kept;
    if (!pending.has(blockKey(key, index)))
      fetchMissing(file, index, index, false);
    const { fetch, bytes } = pending.get(blockKey(key, index));
    const release = fetch.hold();
    try {
      return await raceAbort(bytes, signal);
    } catch (error) {
      if (signal?.aborted) throw signal.reason;
      if (!fetch.ahead) throw error;
    } finally {
      release();
    }
  }
}

async function readBlocks(file, from, to, signal) {
  signal?.throwIfAborted();
  const first = Math.floor(from / BLOCK_BYTES);
  const last = Math.floor((to - 1) / BLOCK_BYTES);
  fetchMissing(file, first, last, false);
  const reads = [];
  for (let index = first; index <= last; index += 1)
    reads.push(readBlock(file, index, signal));
  const blocks = await Promise.all(reads);
  const bytes = new Uint8Array(to - from);
  for (const [at, block] of blocks.entries()) {
    const start = (first + at) * BLOCK_BYTES;
    bytes.set(
      block.subarray(Math.max(0, from - start), to - start),
      Math.max(0, start - from),
    );
  }
  return bytes;
}

/**
 * Reads a `RangeFile` for playback: once `play` was called, each place it is read from is read
 * ahead, further the longer it is read in order. It keeps one place per stream that
 * `setActiveStreams` names, three at most. `stop` gives up what was read ahead and not asked for.
 */
export class PlaybackReader {
  #file;
  #playing = false;
  #streams = 1;
  #heads = [];
  keepsBytes = true;

  constructor(file) {
    this.#file = file;
    this.name = file.name;
    this.size = file.size;
  }

  read(start, end) {
    const bytes = this.#file.read(start, end);
    if (this.#playing && end > start) this.#advance(start, end);
    return bytes;
  }

  play() {
    this.#playing = true;
  }

  stop() {
    this.#playing = false;
    for (const head of this.#heads.splice(0)) this.#leave(head);
  }

  setActiveStreams(count) {
    this.#streams = Math.max(1, Math.min(MAX_READ_AHEAD_HEADS, count));
    this.#trim();
  }

  #trim() {
    while (this.#heads.length > this.#streams) this.#leave(this.#heads.shift());
  }

  #leave(head) {
    for (const release of head.fetches.values()) release();
    head.fetches.clear();
  }

  #advance(start, end) {
    const file = this.#file;
    const blockAt = (byte) => Math.floor((file.offset + byte) / BLOCK_BYTES);
    const first = blockAt(start);
    const last = blockAt(Math.min(end, this.size) - 1);
    const found = this.#heads.findLastIndex(
      (head) =>
        first >= head.at - HEAD_REACH_BLOCKS &&
        first <= head.until + HEAD_REACH_BLOCKS,
    );
    const head =
      found === -1
        ? {
            at: last,
            until: last,
            window: FIRST_READ_AHEAD_BLOCKS,
            fetches: new Map(),
          }
        : this.#heads.splice(found, 1)[0];
    this.#heads.push(head);
    this.#trim();
    if (found !== -1 && last <= head.at) return;
    head.at = last;
    head.until = Math.max(head.until, last);
    for (const [fetch, release] of head.fetches)
      if (fetch.done) {
        release();
        head.fetches.delete(fetch);
      }
    const lastBlock = blockAt(this.size - 1);
    const until = Math.min(head.at + head.window, lastBlock);
    if (
      until <= head.until ||
      (until < lastBlock && until - head.until < READ_AHEAD_STEP_BLOCKS) ||
      head.fetches.size >= MAX_READ_AHEAD_FETCHES
    )
      return;
    for (const fetch of fetchMissing(file, head.until + 1, until, true))
      head.fetches.set(fetch, fetch.hold());
    head.until = until;
    head.window = Math.min(MAX_READ_AHEAD_BLOCKS, head.window * 2);
  }
}

export class RangeFile {
  /** @type {AbortSignal | undefined} */
  #signal;

  /**
   * @param {{ url: string, name: string, size: number, type?: string, lastModified?: number, path?: string, version?: string, offset?: number, total?: number }} fields
   */
  constructor({
    url,
    name,
    size,
    type = "",
    lastModified,
    path,
    version = crypto.randomUUID(),
    offset = 0,
    total = offset + size,
  }) {
    this.format = RANGE_FILE;
    this.url = url;
    this.name = name;
    this.size = size;
    this.type = type;
    this.lastModified = lastModified ?? Date.now();
    if (path !== undefined) this.path = path;
    this.offset = offset;
    this.total = total;
    this.version = version;
  }

  /** @param {AbortSignal | undefined} signal */
  withSignal(signal) {
    const file = new RangeFile(this);
    file.#signal = signal;
    return file;
  }

  async read(start, end) {
    const from = Math.max(0, Math.min(start, this.size));
    const to = Math.max(from, Math.min(end, this.size));
    if (from === to) return new Uint8Array(0);
    return markReadFailure(
      to - from <= MAX_CACHED_READ_BYTES
        ? readBlocks(this, this.offset + from, this.offset + to, this.#signal)
        : this.#readThrough(from, to),
    );
  }

  async #readThrough(from, to) {
    const response = await this.#fetch(from, to);
    const bytes = new Uint8Array(await response.arrayBuffer());
    if (bytes.length !== to - from)
      throw new Error(
        `${this.url} sent ${bytes.length} bytes for a range of ${to - from}`,
      );
    return bytes;
  }

  slice(start = 0, end = this.size, type = "") {
    const at = (value) =>
      value < 0 ? Math.max(0, this.size + value) : Math.min(value, this.size);
    const from = at(start);
    const to = Math.max(from, at(end));
    return new RangeFile({
      ...this,
      size: to - from,
      type,
      offset: this.offset + from,
    }).withSignal(this.#signal);
  }

  async arrayBuffer() {
    return (await this.read(0, this.size)).buffer;
  }

  bytes() {
    return this.read(0, this.size);
  }

  uncached() {
    return {
      size: this.size,
      read: (start, end) =>
        start === end
          ? Promise.resolve(new Uint8Array(0))
          : markReadFailure(this.#readThrough(start, end)),
    };
  }

  playbackReader() {
    return new PlaybackReader(this);
  }

  async text() {
    return new TextDecoder().decode(await this.read(0, this.size));
  }

  stream() {
    if (this.size === 0) return new Blob([]).stream();
    let body = null;
    return new ReadableStream({
      pull: async (controller) => {
        body ??= (await this.#fetch(0, this.size)).body.getReader();
        const { done, value } = await body.read();
        if (done) controller.close();
        else controller.enqueue(value);
      },
      cancel: (reason) => body?.cancel(reason),
    });
  }

  async blob() {
    return new Response(this.stream())
      .blob()
      .then((blob) => new Blob([blob], { type: this.type }));
  }

  #fetch(from, to) {
    return fetchRange(
      this,
      this.offset + from,
      this.offset + to - 1,
      this.#signal,
    );
  }
}

/**
 * @param {unknown} value
 * @returns {value is import("../types.js").RangeFile}
 */
export function isRangeFile(value) {
  return (
    typeof value === "object" && value !== null && value.format === RANGE_FILE
  );
}

export function reviveRangeFile(value) {
  return isRangeFile(value) && !(value instanceof RangeFile)
    ? new RangeFile(value)
    : value;
}

export function withoutSignal(file) {
  return file instanceof RangeFile ? file.withSignal(undefined) : file;
}

export function reviveAssetFiles(asset) {
  if (!isRangeFile(asset.file) && !asset.frameFiles) return asset;
  return {
    ...asset,
    ...(asset.file ? { file: reviveRangeFile(asset.file) } : {}),
    ...(asset.frameFiles
      ? {
          frameFiles: new Map(
            [...asset.frameFiles].map(([locator, file]) => [
              locator,
              reviveRangeFile(file),
            ]),
          ),
        }
      : {}),
  };
}

/** A mediabunny source of `file`. `cache: false` leaves a URL's bytes out of the block cache. */
export function mediaSource(file, { cache = true } = {}) {
  const range = reviveRangeFile(file);
  if (!(range instanceof RangeFile)) return new BlobSource(file);
  const reader = cache ? range : range.uncached();
  return new CustomSource({
    getSize: () => reader.size,
    read: (start, end) => reader.read(start, end),
    prefetchProfile: "network",
  });
}

export function blobOf(file) {
  const range = reviveRangeFile(file);
  return range instanceof RangeFile ? range.blob() : Promise.resolve(file);
}
