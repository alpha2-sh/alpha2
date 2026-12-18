import { CustomSource, BlobSource } from "mediabunny";

const RANGE_FILE = "alpha2.range-file";

/**
 * The bytes of network files read in this realm, in blocks shared by every `RangeFile` of a URL:
 * a file's decoders, audio and probes read the same bytes once, and a seek back reads what an
 * earlier read brought. Least recently used blocks go past `RANGE_CACHE_BYTES`.
 */
const BLOCK_BYTES = 256 * 1024;
export const RANGE_CACHE_BYTES = 384 * 1024 * 1024;
/**
 * What a playback reader (`RangeFile.playbackReader`) asks for ahead of its reads, in the
 * background. It starts at one chunk after a seek and doubles while each read goes on from the
 * last, up to a share of the file: playback reads within bytes it already has, and a seek
 * fetches little it does not read.
 */
const READ_AHEAD_SHARE = 16;
const READ_AHEAD_MIN_BYTES = 4 * 1024 * 1024;
const READ_AHEAD_MAX_BYTES = 32 * 1024 * 1024;
/** How far behind its read-ahead a playback read may go and still be the same playback. */
const LEAVING_SLACK_BYTES = 1024 * 1024;
/** What a read-ahead asks for in one request, and the first read-ahead after a seek. */
const READ_AHEAD_CHUNK_BYTES = 2 * 1024 * 1024;
/**
 * A file no larger than this (a proxy, say) is read ahead of by a share of it from every read,
 * a seek's included, as the bytes it plays are likely to be read again: cuts land in it again and
 * again. A larger one starts small after a seek. Half the cache, so a file read this way keeps
 * room for the others.
 */
export const SMALL_FILE_BYTES = RANGE_CACHE_BYTES / 2;

/** Cached blocks by `blockKey`, least recently used first. */
const blocks = new Map();
/** Blocks being fetched by `blockKey`: the promise of their bytes and where the fetch ends. */
const fetching = new Map();
/** The read-ahead of each URL in flight, and the stretch it covers: one at a time per file. */
const readingAhead = new Map();
/** Per URL: where its playback reads last ended, and how far ahead they read. */
const playback = new Map();
let cachedBytes = 0;

const blockKey = (url, index) => `${index}\u0000${url}`;

/** Why a block a read-ahead was fetching did not come: the reads went elsewhere and it stopped. */
class Superseded extends Error {
  constructor(url) {
    super(`${url}: the read-ahead stopped`);
    this.name = "Superseded";
  }
}

/** Why a block a read-ahead was fetching did not come: its request failed (`cause`). */
class AheadFailed extends Error {
  constructor(url, cause) {
    super(`${url}: the read-ahead failed`, { cause });
    this.name = "AheadFailed";
  }
}

function keep(key, bytes) {
  const known = blocks.get(key);
  if (known) cachedBytes -= known.length;
  blocks.delete(key);
  blocks.set(key, bytes);
  cachedBytes += bytes.length;
  for (const [oldest, block] of blocks) {
    if (cachedBytes <= RANGE_CACHE_BYTES) break;
    blocks.delete(oldest);
    cachedBytes -= block.length;
  }
}

/**
 * The blocks of `url` this realm holds, to hand to another realm (`keepRangeBlocks`): a file whose
 * container one realm read is not fetched again by the realm that decodes it.
 * @param {string} url
 * @returns {Array<[number, Uint8Array]>}
 */
export function rangeBlocksOf(url) {
  const prefix = `\u0000${url}`;
  const held = [];
  for (const [key, bytes] of blocks)
    if (key.endsWith(prefix))
      held.push([Number(key.slice(0, key.indexOf("\u0000"))), bytes]);
  return held;
}

/**
 * Keeps blocks of `url` another realm read (`rangeBlocksOf`), as if this realm had fetched them.
 * @param {string} url
 * @param {ReadonlyArray<readonly [number, Uint8Array]>} held
 */
export function keepRangeBlocks(url, held) {
  for (const [index, bytes] of held) {
    const key = blockKey(url, index);
    if (!blocks.has(key)) keep(key, bytes);
  }
}

/** The bytes of every URL cached in this realm. */
export function rangeCacheBytes() {
  return cachedBytes;
}

export class RangeFile {
  /**
   * @param {{ url: string, name: string, size: number, type?: string, lastModified?: number, path?: string, offset?: number }} fields
   */
  constructor({ url, name, size, type = "", lastModified, path, offset = 0 }) {
    this.format = RANGE_FILE;
    this.url = url;
    this.name = name;
    this.size = size;
    this.type = type;
    this.lastModified = lastModified ?? Date.now();
    if (path !== undefined) this.path = path;
    this.offset = offset;
  }

  /** Its reads fetch whole blocks it keeps: a media input over it asks for what it reads (`RangeReader.keepsBytes`). */
  get keepsBytes() {
    return true;
  }

  async read(start, end) {
    const from = Math.max(0, Math.min(start, this.size));
    const to = Math.max(from, Math.min(end, this.size));
    if (from === to) return new Uint8Array(0);
    return this.#cached(this.offset + from, this.offset + to);
  }

  /**
   * A reader of this file (`read`, `size`, `name`) for a decoder that plays through it: once
   * `play()` is called (when the decoder has read the container), it fetches the bytes after each
   * read in the background.
   */
  playbackReader() {
    let playing = false;
    return {
      size: this.size,
      name: this.name,
      keepsBytes: true,
      play: () => {
        playing = true;
      },
      read: async (start, end) => {
        if (playing) this.#leaving(this.offset + Math.min(start, this.size));
        const bytes = await this.read(start, end);
        if (playing)
          this.#played(
            this.offset + Math.min(start, this.size),
            this.offset + Math.min(end, this.size),
          );
        return bytes;
      },
    };
  }

  /** Bytes `[first, last)` of the URL, from the blocks cached or being fetched and one request per run of the others. */
  async #cached(first, last) {
    const bound = this.offset + this.size;
    const from = Math.floor(first / BLOCK_BYTES);
    const to = Math.ceil(last / BLOCK_BYTES);
    const pieces = new Array(to - from);
    for (let index = from; index < to;) {
      const known = this.#known(index, bound, true);
      if (known) {
        pieces[index - from] = known;
        index += 1;
        continue;
      }
      let end = index + 1;
      while (end < to && !this.#known(end, bound, false)) end += 1;
      for (const [at, piece] of this.#fetchBlocks(index, end, bound).entries())
        pieces[index - from + at] = piece;
      index = end;
    }
    const outcomes = await Promise.allSettled(pieces);
    // A block a read-ahead the reads left was bringing is fetched by this read instead.
    if (
      outcomes.some(
        (outcome) =>
          outcome.status === "rejected" && outcome.reason instanceof Superseded,
      )
    )
      return this.#cached(first, last);
    // A block a read-ahead failed to bring is fetched by this read itself, once: what that
    // request answers, a failure too, is the read's.
    const aheadFailed = (outcome) =>
      outcome.status === "rejected" && outcome.reason instanceof AheadFailed;
    const again = [];
    for (let at = 0; at < outcomes.length;) {
      if (!aheadFailed(outcomes[at])) {
        at += 1;
        continue;
      }
      let end = at + 1;
      while (end < outcomes.length && aheadFailed(outcomes[end])) end += 1;
      again.push([at, this.#fetchBlocks(from + at, from + end, bound)]);
      at = end;
    }
    for (const [at, run] of again)
      outcomes.splice(at, run.length, ...(await Promise.allSettled(run)));
    const failed = outcomes.find((outcome) => outcome.status === "rejected");
    if (failed) throw failed.reason;
    const bytes = new Uint8Array(last - first);
    for (const [at, piece] of outcomes
      .map((outcome) => outcome.value)
      .entries()) {
      const blockStart = (from + at) * BLOCK_BYTES;
      const begin = Math.max(first, blockStart);
      const stop = Math.min(last, blockStart + piece.length);
      bytes.set(
        piece.subarray(begin - blockStart, stop - blockStart),
        begin - first,
      );
    }
    return bytes;
  }

  /**
   * Block `index`'s bytes, or the promise of them, when they reach as far as this file reads in
   * it; `touch` marks a cached block used.
   */
  #known(index, bound, touch) {
    const key = blockKey(this.url, index);
    const needed = Math.min(bound, (index + 1) * BLOCK_BYTES);
    const block = blocks.get(key);
    if (block && index * BLOCK_BYTES + block.length >= needed) {
      if (touch) {
        blocks.delete(key);
        blocks.set(key, block);
      }
      return block;
    }
    const pending = fetching.get(key);
    return pending && pending.stop >= needed ? pending.bytes : null;
  }

  /**
   * Fetches blocks `[start, end)` (up to `bound`) in one request: the promise of each block's
   * bytes, settled as soon as the response has brought them, so a read waits for its own blocks
   * and not for the rest of a long request.
   */
  #fetchBlocks(start, end, bound, signal) {
    const first = start * BLOCK_BYTES;
    const stop = Math.min(bound, end * BLOCK_BYTES);
    const pending = [];
    for (let index = start; index < end; index += 1) {
      const entry = { stop: Math.min(stop, (index + 1) * BLOCK_BYTES) };
      entry.bytes = new Promise((resolve, reject) => {
        entry.resolve = resolve;
        entry.reject = reject;
      });
      fetching.set(blockKey(this.url, index), entry);
      pending.push(entry);
    }
    const settle = (at, outcome) => {
      const key = blockKey(this.url, start + at);
      const entry = pending[at];
      if (fetching.get(key) === entry) fetching.delete(key);
      if (outcome instanceof Uint8Array) {
        keep(key, outcome);
        entry.resolve(outcome);
      } else entry.reject(outcome);
    };
    let settled = 0;
    const receive = async () => {
      const reader = (await this.#fetch(first, stop, signal)).body.getReader();
      const bytes = new Uint8Array(stop - first);
      let filled = 0;
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        if (filled + value.length > bytes.length) {
          await reader.cancel().catch(() => {});
          break;
        }
        bytes.set(value, filled);
        filled += value.length;
        for (
          ;
          settled < pending.length && pending[settled].stop - first <= filled;
          settled += 1
        )
          settle(
            settled,
            bytes.slice(settled * BLOCK_BYTES, pending[settled].stop - first),
          );
      }
      if (filled !== stop - first)
        throw new Error(
          `${this.url} sent ${filled} bytes for a range of ${stop - first}`,
        );
    };
    // Only a read-ahead passes `signal`: a read waiting on its blocks tells its failure from its own.
    receive().catch((error) => {
      const reason = signal?.aborted
        ? new Superseded(this.url)
        : signal
          ? new AheadFailed(this.url, error)
          : error;
      for (; settled < pending.length; settled += 1) settle(settled, reason);
    });
    return pending.map((entry) => entry.bytes);
  }

  /**
   * Records a playback read of `[first, last)`: in a large file one that starts where the last
   * ended (or within what was read ahead of it) doubles how far ahead the reads go, any other
   * starts again from one chunk; a small file is read its share ahead of every read. Then reads
   * ahead.
   */
  #played(first, last) {
    const bound = this.offset + this.size;
    const most = Math.min(
      READ_AHEAD_MAX_BYTES,
      Math.max(READ_AHEAD_MIN_BYTES, Math.floor(bound / READ_AHEAD_SHARE)),
    );
    const known = playback.get(this.url);
    const onward =
      known !== undefined &&
      first >= known.end - BLOCK_BYTES &&
      first <= known.end + known.reach;
    playback.set(this.url, {
      end: last,
      reach:
        this.size <= SMALL_FILE_BYTES
          ? most
          : onward
            ? Math.min(most, known.reach * 2)
            : Math.min(most, READ_AHEAD_CHUNK_BYTES),
    });
    this.#readAhead();
  }

  /**
   * Stops, as a read is asked for, the read-ahead the reads have left (a seek): it would share the
   * connection with that read until the read came, and only then be found stale. A read a little
   * behind the read-ahead (a decoder reading back to a sample it reorders) keeps it.
   */
  #leaving(position) {
    const running = readingAhead.get(this.url);
    if (!running) return;
    if (
      position >= running.from - LEAVING_SLACK_BYTES &&
      position < running.limit
    )
      return;
    running.stop.abort();
    readingAhead.delete(this.url);
  }

  /**
   * Fetches, in the background, the blocks missing past where the playback reads ended, as far
   * ahead as they go, unless what is there already reaches half that far. It asks for them a
   * chunk at a time and stops when the reads go elsewhere, so a seek waits behind no more than one
   * chunk of bytes it does not need, and reads ahead from there instead.
   */
  #readAhead() {
    const bound = this.offset + this.size;
    const { end: position, reach } = playback.get(this.url);
    if (position >= bound) return;
    // A read-ahead in flight that covers where the reads are goes on. One the reads left stops at
    // its next chunk: this one starts now rather than after it.
    const running = readingAhead.get(this.url);
    if (running && position >= running.from && position < running.limit) return;
    // The reads left it: what it is still fetching would only slow the reads where they went.
    running?.stop.abort();
    let start = Math.floor(position / BLOCK_BYTES);
    while (start * BLOCK_BYTES < bound && this.#known(start, bound, false))
      start += 1;
    if (start * BLOCK_BYTES >= Math.min(bound, position + reach / 2)) return;
    const limit = Math.min(bound, position + reach);
    const chunk = READ_AHEAD_CHUNK_BYTES / BLOCK_BYTES;
    const mine = { from: position, limit, stop: new AbortController() };
    readingAhead.set(this.url, mine);
    const run = async () => {
      for (let at = start; at * BLOCK_BYTES < limit;) {
        if (readingAhead.get(this.url) !== mine) return;
        while (at * BLOCK_BYTES < limit && this.#known(at, bound, false))
          at += 1;
        let end = at;
        while (
          end - at < chunk &&
          end * BLOCK_BYTES < limit &&
          !this.#known(end, bound, false)
        )
          end += 1;
        if (end === at) return;
        await Promise.all(this.#fetchBlocks(at, end, bound, mine.stop.signal));
        at = end;
      }
    };
    run()
      // A read-ahead that fails leaves its bytes to the read that needs them, which fetches them itself.
      .catch(() => {})
      .finally(() => {
        if (readingAhead.get(this.url) === mine) readingAhead.delete(this.url);
      });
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
    });
  }

  async arrayBuffer() {
    return (await this.read(0, this.size)).buffer;
  }

  bytes() {
    return this.read(0, this.size);
  }

  async text() {
    return new TextDecoder().decode(await this.read(0, this.size));
  }

  stream() {
    if (this.size === 0) return new Blob([]).stream();
    let body = null;
    return new ReadableStream({
      pull: async (controller) => {
        body ??= (
          await this.#fetch(this.offset, this.offset + this.size)
        ).body.getReader();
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

  /** Bytes `[first, stop)` of the URL. */
  async #fetch(first, stop, signal) {
    const last = stop - 1;
    const response = await fetch(this.url, {
      headers: { range: `bytes=${first}-${last}` },
      ...(signal ? { signal } : {}),
    });
    const range = /^bytes (\d+)-(\d+)\//.exec(
      response.headers.get("content-range") ?? "",
    );
    if (
      response.status !== 206 ||
      Number(range?.[1]) !== first ||
      Number(range?.[2]) !== last
    ) {
      await response.body?.cancel().catch(() => {});
      throw new Error(
        `${this.url} answered bytes ${first}-${last} with ${response.status} ${response.headers.get("content-range") ?? ""}`.trim(),
      );
    }
    return response;
  }
}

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

export function mediaSource(file) {
  const range = reviveRangeFile(file);
  // A range file fetches whole blocks, a run of them in one request, and keeps them: asking for
  // more than is read only makes the read wait for bytes it may never need.
  return range instanceof RangeFile
    ? new CustomSource({
        getSize: () => range.size,
        read: (start, end) => range.read(start, end),
        prefetchProfile: "fileSystem",
      })
    : new BlobSource(file);
}

export function blobOf(file) {
  const range = reviveRangeFile(file);
  return range instanceof RangeFile ? range.blob() : Promise.resolve(file);
}
