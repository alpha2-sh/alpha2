export {
  type PictureGrid,
  pictureGrid,
  type PictureGridBinding,
} from "./picture-grid.js";

const MAX_STEP_WITHOUT_KEYFRAME_LOOKUP_TICKS = 60_000n;
const MAX_STEP_WITHOUT_KNOWN_KEYFRAMES_TICKS = 240_000n;

/** Presentation slack for an unknown time resolution (0.5 ms plus one tick); also the cap. */
export const PRESENTATION_SLACK_TICKS = 61n;

/** Most leading packets read for {@link roundingQuantum}. Matches the engine. */
export const ROUNDING_SCAN_FRAMES = 64;

/** Packet bytes (16 MiB) after which no more leading packets are read. */
export const ROUNDING_SCAN_BYTES = 16 * 1024 * 1024;

/**
 * The unit a stream's timestamps are rounded to, in units of its time resolution (1 for 29.97 fps
 * in ms, whose frames last 33 and 34), or 0 when none shows. Mirrors the engine's
 * `rounding_quantum`. Throws `RangeError` for a timestamp that is not a safe integer.
 */
export function roundingQuantum(timestamps: readonly number[]): number {
  for (const timestamp of timestamps)
    if (!Number.isSafeInteger(timestamp))
      throw new RangeError("a timestamp must be a safe integer");
  const sorted = [...new Set(timestamps)].sort((a, b) => a - b);
  const intervals = sorted
    .slice(1)
    .map((timestamp, index) => BigInt(timestamp) - BigInt(sorted[index]));
  const first = intervals[0];
  if (first === undefined) return 0;
  let quantum = 0n;
  let shortest = first;
  for (const interval of intervals) {
    if (interval < shortest) shortest = interval;
    let a = quantum;
    let b = interval > first ? interval - first : first - interval;
    while (b !== 0n) [a, b] = [b, a % b];
    quantum = a;
  }
  if (quantum === 0n || quantum * 2n >= shortest) return 0;
  if (!fitsOnePeriod(sorted.map(BigInt), intervals, shortest, quantum))
    return 0;
  return Number(quantum);
}

/** Mirrors `fits_one_period` of the engine's `rounding_quantum`. */
function fitsOnePeriod(
  sorted: readonly bigint[],
  intervals: readonly bigint[],
  shortest: bigint,
  unit: bigint,
): boolean {
  const first = sorted[0];
  if (sorted.some((time) => (((time - first) % unit) + unit) % unit !== 0n))
    return false;
  let sum = 0n;
  let count = 0n;
  for (const interval of intervals) {
    if (interval - shortest <= unit) {
      sum += interval;
      count += 1n;
    }
  }
  const frames = [0n];
  for (const interval of intervals) {
    frames.push(
      frames[frames.length - 1] + (interval * 2n * count + sum) / (2n * sum),
    );
  }
  let low: [bigint, bigint] | undefined;
  let high: [bigint, bigint] | undefined;
  const below = (a: [bigint, bigint], b: [bigint, bigint]) =>
    a[0] * b[1] < b[0] * a[1];
  for (let j = 0; j < sorted.length; j++) {
    for (let k = j + 1; k < sorted.length; k++) {
      const span = sorted[k] - sorted[j];
      const frameCount = frames[k] - frames[j];
      if (frameCount <= 0n) return false;
      const from: [bigint, bigint] = [span - unit, frameCount];
      const to: [bigint, bigint] = [span + unit, frameCount];
      if (low === undefined || below(low, from)) low = from;
      if (high === undefined || below(to, high)) high = to;
    }
  }
  return low !== undefined && high !== undefined && !below(high, low);
}

/**
 * The samples an audio stream's frames start at: every `period` samples from `anchor`. Lets frames
 * with millisecond-rounded timestamps (Matroska, WebM) land on the same samples after a seek as in
 * a straight decode.
 */
export interface AudioFrameGrid {
  readonly anchor: number;
  readonly period: number;
  readonly startTolerance: number;
  /** Wider than `startTolerance` because dropping codec delay (Opus pre-skip) rounds again. */
  readonly trimmedTolerance: number;
}

/** Most whole-sample periods `audioFrameGrid` tries. Mirrors `audio_frame_grid`. */
const MAX_GRID_CANDIDATES = 4096n;

/**
 * The frame grid an audio stream's first packet timestamps show at `sampleRate`, for timestamps in
 * whole units of `1 / timeResolution` seconds. Matches the engine's `audio_frame_grid`. Returns
 * `undefined` when the timestamps do not fix a grid (too few, mixed frame lengths, a missing
 * packet, sub-sample rounding) or the resolution or rate is not a positive integer.
 * Throws `RangeError` for a timestamp that is not a safe integer.
 */
export function audioFrameGrid(
  timestamps: readonly number[],
  timeResolution: number,
  sampleRate: number,
): AudioFrameGrid | undefined {
  if (
    !Number.isSafeInteger(timeResolution) ||
    timeResolution <= 0 ||
    !Number.isSafeInteger(sampleRate) ||
    sampleRate <= 0
  )
    return undefined;
  const quantum = roundingQuantum(timestamps);
  const sorted = [...new Set(timestamps)]
    .sort((a, b) => a - b)
    .map((timestamp) => BigInt(timestamp));
  const count = BigInt(sorted.length);
  if (count < 3n) return undefined;
  const den = BigInt(timeResolution);
  // Samples of a unit, times `den`; the rounding unit in samples, times `den` (two half units).
  const unit = BigInt(sampleRate);
  const rounding = unit * BigInt(Math.max(quantum, 1));
  if (rounding < 2n * den) return undefined;
  const floorDiv = (a: bigint, b: bigint) => {
    const quotient = a / b;
    return a % b !== 0n && a < 0n !== b < 0n ? quotient - 1n : quotient;
  };
  const trimmed = floorDiv(rounding + den, den);
  const span = (sorted[sorted.length - 1] - sorted[0]) * unit;
  const frames = count - 1n;
  let shortest = floorDiv(span - rounding, den * frames);
  if (shortest < 2n * trimmed + 1n) shortest = 2n * trimmed + 1n;
  const longest = floorDiv(span + rounding, den * frames) + 1n;
  if (longest - shortest >= MAX_GRID_CANDIDATES) return undefined;
  let best: { period: bigint; low: bigint; high: bigint } | undefined;
  for (let period = shortest; period <= longest; period += 1n) {
    let low: bigint | undefined;
    let high: bigint | undefined;
    sorted.forEach((timestamp, index) => {
      const center = 2n * timestamp * unit - 2n * BigInt(index) * period * den;
      if (low === undefined || center - rounding > low) low = center - rounding;
      if (high === undefined || center + rounding < high)
        high = center + rounding;
    });
    if (low === undefined || high === undefined || low > high) continue;
    if (best === undefined || high - low > best.high - best.low)
      best = { period, low, high };
  }
  if (best === undefined) return undefined;
  return {
    anchor: Number(floorDiv(best.low + best.high + 2n * den, 4n * den)),
    period: Number(best.period),
    startTolerance: Number(floorDiv(rounding + 2n * den, 2n * den)),
    trimmedTolerance: Number(trimmed),
  };
}

/**
 * Where a frame of `frames` samples with timestamp sample `at` starts: on `grid` when within its
 * tolerance, otherwise at `at`. A short frame is taken as start-trimmed (Opus pre-skip), so its end
 * goes on the grid.
 */
export function placeOnAudioFrameGrid(
  grid: AudioFrameGrid,
  at: number,
  frames: number,
): number {
  const shiftOnto = (position: number) => {
    const offset =
      (((position - grid.anchor) % grid.period) + grid.period) % grid.period;
    return offset * 2 <= grid.period ? -offset : grid.period - offset;
  };
  if (frames >= 1 && frames < grid.period) {
    const shift = shiftOnto(at + frames);
    if (Math.abs(shift) <= grid.trimmedTolerance) return at + shift;
  }
  const shift = shiftOnto(at);
  return Math.abs(shift) <= grid.startTolerance ? at + shift : at;
}

/**
 * How much later than a requested time a decoded frame's timestamp may be and still be the frame
 * shown at it, in ticks: half the timestamp rounding unit, rounded up, plus one tick.
 * `timeResolution` is mediabunny's `getTimeResolution()`, `quantum` from {@link roundingQuantum}
 * (0 for none). Unknown resolutions get {@link PRESENTATION_SLACK_TICKS}.
 */
export function presentationSlackTicks(
  timeResolution?: number,
  quantum = 0,
): bigint {
  if (
    timeResolution === undefined ||
    !Number.isFinite(timeResolution) ||
    timeResolution <= 0
  )
    return PRESENTATION_SLACK_TICKS;
  const shown = Number.isSafeInteger(quantum) && quantum > 0;
  const units = shown ? BigInt(quantum) : 1n;
  // Half the rounding in ticks, rounded up: 120 000 * units / (2 * resolution).
  const half = Number.isInteger(timeResolution)
    ? (60_000n * units + BigInt(timeResolution) - 1n) / BigInt(timeResolution)
    : BigInt(Math.ceil((60_000 * Number(units)) / timeResolution));
  const slack = half + 1n;
  return shown || slack < PRESENTATION_SLACK_TICKS
    ? slack
    : PRESENTATION_SLACK_TICKS;
}
const MAX_QUEUED_CHUNKS = 8;
const MAX_SAMPLE_ENTRY_BYTES = 64 * 1024;
const OUT_OF_BAND_SETTINGS: ReadonlyMap<string, string> = new Map([
  ["avc1", "avcC"],
  ["hvc1", "hvcC"],
]);
const DEFAULT_MAX_DECODED_FRAME_BYTES = 64 * 1024 * 1024;
// The presented frame and the one after. Each holds a hardware decoder surface from a small fixed
// pool, and holding more stalls some Windows decoders.
const DEFAULT_MAX_CACHED_FRAMES = 2;
const MIN_CACHED_FRAMES = 2;
const DEFAULT_STALL_TIMEOUT_MS = 5_000;
/** About 24.8 days; timers misfire past a signed 32-bit delay. */
export const MAX_STALL_TIMEOUT_MS = 2_147_483_647;

/**
 * Throws `RangeError` unless `value` is whole milliseconds in 1..{@link MAX_STALL_TIMEOUT_MS}.
 *
 * @internal
 */
export function validateStallTimeout(value: number): void {
  if (
    !Number.isSafeInteger(value) ||
    value <= 0 ||
    value > MAX_STALL_TIMEOUT_MS
  )
    throw new RangeError(
      `stallTimeoutMs must be a whole number of milliseconds from 1 to ${MAX_STALL_TIMEOUT_MS}`,
    );
}

export type DecoderRefillReason =
  "prefetch" | "seek" | "evicted" | "device-recovery";

/** A request for the frame of one source presented at a time, shared by every video decoder. */
export interface DecoderRefillRequest {
  readonly sourceId: string;
  /** Source time, in ticks (120 000 per second). */
  readonly mediaTimeTicks: bigint;
  /** `seek` and `device-recovery` always restart decoding from a keyframe. */
  readonly reason: DecoderRefillReason;
  /** A request from a newer generation drops the cursor and cache; older frames are stale. */
  readonly generation: number;
  /** Each consumer ({@link decoderConsumerId}) keeps its own decode cursor. */
  readonly consumerId?: string;
  /** `"software"` decodes on the CPU, for a host that cannot take the browser decoder's frame. */
  readonly decode?: "default" | "software";
  /**
   * Set when the clip mixes frames: the answer carries the frame after the one it shows
   * ({@link BrowserDecodedFrame.following}).
   */
  readonly following?: true;
}

/** The frame after a decoded one; the receiver must close `frame`. */
export interface FollowingVideoFrame {
  readonly frame: VideoFrame;
  /** PTS of the frame. */
  readonly decodedTimeTicks: bigint;
}

/** The owner of a decode cursor: a clip, or a composition step that reads the source itself. */
export function decoderConsumerId(
  clipId: string,
  readerId?: string | null,
): string {
  return readerId ? `${clipId}\u0000${readerId}` : clipId;
}

/** Mirrored left to right when `mirror` is set, then rotated clockwise by `rotationDegrees`. */
export interface VideoOrientation {
  readonly rotationDegrees: 0 | 90 | 180 | 270;
  readonly mirror: boolean;
}

/** Shown as stored. */
export const UPRIGHT: VideoOrientation = Object.freeze({
  rotationDegrees: 0,
  mirror: false,
});

/**
 * Media read in byte ranges rather than held whole, such as a file a URL serves. `read` resolves
 * bytes `[start, end)`, `0 <= start <= end <= size`.
 */
export interface RangeReader {
  readonly size: number;
  readonly name?: string;
  /** Set by a reader that caches what it read and reads ahead itself, so callers do not. */
  readonly keepsBytes?: boolean;
  read(start: number, end: number): Promise<Uint8Array>;
}

/** Whether `value` is a {@link RangeReader} rather than a `Blob` or bytes. */
export function isRangeReader(value: unknown): value is RangeReader {
  return (
    typeof value === "object" &&
    value !== null &&
    !(value instanceof Blob) &&
    !(value instanceof ArrayBuffer) &&
    !ArrayBuffer.isView(value) &&
    typeof (value as RangeReader).read === "function" &&
    typeof (value as RangeReader).size === "number"
  );
}

export type ContainerBytes = Blob | ArrayBuffer | ArrayBufferView | RangeReader;

const MAX_HEADER_SCAN_BYTES = 64 * 1024 * 1024;

/** What {@link readVideoOrientation} reads of a track; mediabunny's `InputVideoTrack` has it. */
export interface OrientedTrack {
  /** The track's place among the file's video tracks, counted from 1. */
  readonly number: number;
  /** Row-major 3x3, for row vectors. */
  getTransformationMatrix(): Promise<readonly number[]>;
}

/**
 * How `track` of `container` is shown, mirror included, read as `FFmpeg` reads it: from the matrix
 * mediabunny gives, and in Matroska and WebM from the projection pose, which `FFmpeg` takes only
 * when it turns or mirrors the picture in its own plane.
 */
export async function readVideoOrientation(
  container: ContainerBytes,
  track: OrientedTrack,
): Promise<VideoOrientation> {
  const reader = new ByteReader(container);
  if (await startsMatroska(reader))
    return matroskaOrientation(reader, track.number);
  const [a = 1, b = 0, , c = 0, d = 1] = await track.getTransformationMatrix();
  return matrixOrientation([a, b, c, d]);
}

/**
 * What `container` crops of the pictures of `track`, `undefined` for nothing. Rejects when the file
 * could not be read.
 */
export async function readContainerCrop(
  container: ContainerBytes,
  track: Pick<OrientedTrack, "number">,
  binding: VideoHeaderBinding,
): Promise<ContainerCrop | undefined> {
  const reader = new ByteReader(container);
  const matroska = await startsMatroska(reader);
  const header = matroska
    ? (await matroskaVideoTrack(reader, track.number))?.entry
    : (await isobmffTrack(reader, "vide", track.number))?.sampleEntries;
  if (
    header === undefined ||
    header.end - header.start > MAX_SAMPLE_ENTRY_BYTES
  )
    return undefined;
  const crop = binding.containerCrop(
    matroska ? "matroska" : "mp4",
    await reader.read(header.start, header.end - header.start),
  );
  return crop === undefined ? undefined : (JSON.parse(crop) as ContainerCrop);
}

async function startsMatroska(reader: ByteReader): Promise<boolean> {
  const head = await reader.read(0, 4);
  return head.length === 4 && readU32(head, 0) === EBML_MAGIC;
}

function startsIsobmff(head: Uint8Array): boolean {
  return (
    head.length >= 8 &&
    ["ftyp", "moov", "mdat", "free", "wide", "skip"].includes(ascii(head, 4, 8))
  );
}

/**
 * Whether video track `number` (mediabunny's `InputTrack.number`) of an MP4 or QuickTime file has
 * sample entries that need differently configured decoders, as videos joined without encoding have.
 * mediabunny keeps one entry of a track. H.264 entries that differ in their level alone, and codecs
 * that carry their settings in the stream, do not count.
 */
export async function videoSettingsChange(
  container: ContainerBytes,
  number: number,
): Promise<boolean> {
  const reader = new ByteReader(container);
  const table = (await isobmffTrack(reader, "vide", number))?.sampleEntries;
  if (table === undefined || table.end - table.start > MAX_SAMPLE_ENTRY_BYTES)
    return false;
  const bytes = await reader.read(table.start, table.end - table.start);
  return new Set(await decoderSettings(bytes)).size > 1;
}

/** One range of media that an MP4 or QuickTime track plays, in units of the track's timescale. */
export interface TrackEdit {
  /** Where the range plays in the movie. */
  readonly start: number;
  /** Where it ends in the movie; `Infinity` when the file leaves that open. */
  readonly end: number;
  /** The composition time of the media that plays at `start`. */
  readonly mediaTime: number;
}

/** The edit list of a track (ISO/IEC 14496-12, 8.6.6), without its empty edits. */
export interface TrackEdits {
  readonly timescale: number;
  readonly edits: readonly TrackEdit[];
}

/**
 * The edits of track `number` of an MP4 or QuickTime file, or `undefined` when the file has no
 * edit list for it, or one that plays media at another rate. Fragments follow the first edit alone,
 * whose end the file then leaves open.
 */
export async function editList(
  container: ContainerBytes,
  handler: "vide" | "soun",
  number: number,
): Promise<TrackEdits | undefined> {
  const reader = new ByteReader(container);
  const track = await isobmffTrack(reader, handler, number);
  const edts = track && (await child(reader, track.trak, "edts"));
  const elst = edts && (await child(reader, edts, "elst"));
  if (track === undefined || elst === undefined) return undefined;
  const mdia = await child(reader, track.trak, "mdia");
  const mdhd = mdia && (await child(reader, mdia, "mdhd"));
  const mvhd = await child(reader, track.moov, "mvhd");
  const timescale = mdhd && (await timescaleOf(reader, mdhd));
  const movieTimescale = mvhd && (await timescaleOf(reader, mvhd));
  if (!timescale || !movieTimescale) return undefined;
  const fragmented = (await child(reader, track.moov, "mvex")) !== undefined;
  const entries = await editEntries(reader, elst);
  const onTrack = (movieTime: number): number =>
    Math.round((movieTime / movieTimescale) * timescale);
  const edits: TrackEdit[] = [];
  let movieTime = 0;
  for (const [index, { duration, mediaTime, rate }] of entries.entries()) {
    const start = onTrack(movieTime);
    movieTime += duration;
    if (mediaTime === EMPTY_EDIT) continue;
    if (rate !== NORMAL_RATE) return undefined;
    const open = fragmented || (duration === 0 && index === entries.length - 1);
    edits.push({ start, end: open ? Infinity : onTrack(movieTime), mediaTime });
    if (fragmented) break;
  }
  return edits.length === 0 ? undefined : { timescale, edits };
}

const EMPTY_EDIT = -1;
const NORMAL_RATE = 0x0001_0000;

interface EditEntry {
  readonly duration: number;
  readonly mediaTime: number;
  readonly rate: number;
}

async function editEntries(
  reader: ByteReader,
  elst: Box,
): Promise<readonly EditEntry[]> {
  const head = await reader.read(elst.start, 8);
  if (head.length < 8) return [];
  const wide = head[0] === 1;
  const size = wide ? 20 : 12;
  const count = Math.min(
    readU32(head, 4),
    Math.floor((elst.end - elst.start - 8) / size),
    MAX_BOXES_PER_LEVEL,
  );
  const bytes = await reader.read(elst.start + 8, count * size);
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return Array.from({ length: Math.floor(bytes.length / size) }, (_, index) => {
    const at = index * size;
    return wide
      ? {
          duration: Number(view.getBigUint64(at)),
          mediaTime: Number(view.getBigInt64(at + 8)),
          rate: view.getUint32(at + 16),
        }
      : {
          duration: view.getUint32(at),
          mediaTime: view.getInt32(at + 4),
          rate: view.getUint32(at + 8),
        };
  });
}

async function timescaleOf(reader: ByteReader, header: Box): Promise<number> {
  const head = await reader.read(header.start, 24);
  const at = head[0] === 1 ? 20 : 12;
  return head.length < at + 4 ? 0 : readU32(head, at);
}

/** Track `number` of a handler type, counted from 1 over the tracks mediabunny numbers. */
async function isobmffTrack(
  reader: ByteReader,
  handler: "vide" | "soun",
  number: number,
): Promise<
  | {
      readonly moov: Box;
      readonly trak: Box;
      readonly sampleEntries: Box;
    }
  | undefined
> {
  if (!startsIsobmff(await reader.read(0, 12))) return undefined;
  const file: Box = { type: "", start: 0, end: reader.size };
  const moov = await child(reader, file, "moov");
  if (moov === undefined) return undefined;
  let numbered = 0;
  for await (const trak of isobmffBoxes(reader, moov.start, moov.end)) {
    if (trak.type !== "trak") continue;
    const sampleEntries = await sampleEntriesOf(reader, trak, handler);
    if (sampleEntries === undefined) continue;
    numbered += 1;
    if (numbered === number) return { moov, trak, sampleEntries };
  }
  return undefined;
}

async function sampleEntriesOf(
  reader: ByteReader,
  trak: Box,
  handler: "vide" | "soun",
): Promise<Box | undefined> {
  const mdia = await child(reader, trak, "mdia");
  const hdlr = mdia && (await child(reader, mdia, "hdlr"));
  if (mdia === undefined || hdlr === undefined) return undefined;
  const type = await reader.read(hdlr.start + 8, 4);
  if (ascii(type, 0, 4) !== handler) return undefined;
  if (
    (await child(reader, trak, "tkhd")) === undefined ||
    (await child(reader, mdia, "mdhd")) === undefined
  )
    return undefined;
  let table: Box | undefined = mdia;
  for (const name of ["minf", "stbl", "stsd"])
    table = table && (await child(reader, table, name));
  if (table === undefined || table.end - table.start <= 8) return undefined;
  const count = await reader.read(table.start + 4, 4);
  return readU32(count, 0) > 0 ? table : undefined;
}

async function decoderSettings(stsd: Uint8Array): Promise<string[]> {
  const VERSION_AND_COUNT = 8;
  const VISUAL_SAMPLE_ENTRY = 78;
  const reader = new ByteReader(stsd);
  const settings: string[] = [];
  for await (const entry of isobmffBoxes(
    reader,
    VERSION_AND_COUNT,
    stsd.length,
  )) {
    const boxes = { ...entry, start: entry.start + VISUAL_SAMPLE_ENTRY };
    const name = OUT_OF_BAND_SETTINGS.get(entry.type);
    const found =
      name === undefined ? undefined : await child(reader, boxes, name);
    const config = stsd.slice(found?.start ?? 0, found?.end ?? 0);
    if (name === "avcC") clearAvcLevels(config);
    settings.push(`${entry.type} ${config.join(" ")}`);
  }
  return settings;
}

// ISO/IEC 14496-15, AVCDecoderConfigurationRecord: AVCLevelIndication is byte 3, the count of
// parameter sets byte 5, and each set follows its 16-bit length. ISO/IEC 14496-10, 7.3.2.1.1:
// level_idc is the fourth byte of a sequence parameter set.
function clearAvcLevels(config: Uint8Array): void {
  if (config.length < 7) return;
  config[3] = 0;
  let at = 6;
  for (let left = (config[5] ?? 0) & 31; left > 0; left -= 1) {
    if (at + 6 > config.length) return;
    config[at + 5] = 0;
    at += 2 + (config[at] ?? 0) * 256 + (config[at + 1] ?? 0);
  }
}

class ByteReader {
  readonly #container: ContainerBytes;
  readonly size: number;
  constructor(container: ContainerBytes) {
    this.#container = container;
    this.size =
      container instanceof Blob || isRangeReader(container)
        ? container.size
        : container.byteLength;
  }
  async read(offset: number, length: number): Promise<Uint8Array> {
    const end = Math.min(this.size, offset + length);
    if (offset >= end) return new Uint8Array(0);
    const container = this.#container;
    if (container instanceof Blob)
      return new Uint8Array(await container.slice(offset, end).arrayBuffer());
    if (isRangeReader(container)) return container.read(offset, end);
    if (container instanceof ArrayBuffer)
      return new Uint8Array(container, offset, end - offset);
    return new Uint8Array(
      container.buffer,
      container.byteOffset + offset,
      end - offset,
    );
  }
}

function readU32(bytes: Uint8Array, at: number): number {
  return new DataView(bytes.buffer, bytes.byteOffset).getUint32(at);
}

function ascii(bytes: Uint8Array, start: number, end: number): string {
  return String.fromCharCode(...bytes.subarray(start, end));
}

interface Box {
  readonly type: string;
  readonly start: number;
  readonly end: number;
}

async function* isobmffBoxes(
  reader: ByteReader,
  start: number,
  end: number,
): AsyncGenerator<Box> {
  let at = start;
  for (
    let visited = 0;
    at + 8 <= end && visited < MAX_BOXES_PER_LEVEL;
    visited++
  ) {
    const header = await reader.read(at, 16);
    if (header.length < 8) return;
    let size = readU32(header, 0);
    let headerSize = 8;
    if (size === 1) {
      if (header.length < 16) return;
      size = readU32(header, 8) * 2 ** 32 + readU32(header, 12);
      headerSize = 16;
    } else if (size === 0) size = end - at;
    if (size < headerSize || at + size > end) return;
    yield { type: ascii(header, 4, 8), start: at + headerSize, end: at + size };
    at += size;
  }
}

async function child(
  reader: ByteReader,
  parent: Box,
  type: string,
): Promise<Box | undefined> {
  for await (const box of isobmffBoxes(reader, parent.start, parent.end))
    if (box.type === type) return box;
  return undefined;
}

/** Row-major `[a, b, c, d]`: `(x, y)` shows at `(a*x + c*y, b*x + d*y)`. */
type Matrix2 = readonly [number, number, number, number];

/** Reads a display matrix as `av_display_rotation_get` does, a mirror as a flipped first column. */
function matrixOrientation(matrix: Matrix2): VideoOrientation {
  const [b, d] = [matrix[1], matrix[3]];
  const mirror = matrix[0] * d - b * matrix[2] < 0;
  // FFmpeg removes the flip by negating the first column.
  const [a, c] = mirror ? [-matrix[0], -matrix[2]] : [matrix[0], matrix[2]];
  // `av_display_rotation_get`'s counter-clockwise angle, of each axis scaled to unit length.
  const counterClockwise =
    -(Math.atan2(b / Math.hypot(b, d), a / Math.hypot(a, c)) * 180) / Math.PI;
  if (!Number.isFinite(counterClockwise)) return UPRIGHT;
  return rotationOrientation(
    mirror ? counterClockwise : -counterClockwise,
    mirror,
  );
}

function rotationOrientation(
  clockwise: number,
  mirror: boolean,
): VideoOrientation {
  const normalized = ((clockwise % 360) + 360) % 360;
  const quarter = Math.round(normalized / 90) % 4;
  if (Math.abs(normalized - Math.round(normalized / 90) * 90) >= 0.5)
    return UPRIGHT;
  return {
    rotationDegrees: ([0, 90, 180, 270] as const)[quarter],
    mirror,
  };
}

const EBML_MAGIC = 0x1a45dfa3;

/** IDs keep their length marker, as the specification writes them. */
interface Element {
  readonly id: number;
  readonly start: number;
  /** The end of its parent when the size is unknown. */
  readonly end: number;
}

interface Walk {
  left: number;
}

async function* ebmlElements(
  reader: ByteReader,
  start: number,
  end: number,
  walk: Walk,
): AsyncGenerator<Element> {
  let at = start;
  while (at < end && at < MAX_HEADER_SCAN_BYTES && walk.left > 0) {
    walk.left -= 1;
    const header = await reader.read(at, 12);
    const id = vint(header, 0, true);
    if (id === undefined) return;
    const size = vint(header, id.length, false);
    if (size === undefined) return;
    const payload = at + id.length + size.length;
    const elementEnd = size.value === undefined ? end : payload + size.value;
    if (elementEnd > end) return;
    yield { id: id.value ?? 0, start: payload, end: elementEnd };
    at = elementEnd;
  }
}

/** IDs keep their length marker; an all-ones size is unknown (`value` undefined). */
function vint(
  bytes: Uint8Array,
  at: number,
  keepMarker: boolean,
): { value: number | undefined; length: number } | undefined {
  const first = bytes[at];
  if (first === undefined || first === 0) return undefined;
  const length = Math.clz32(first) - 23;
  if (at + length > bytes.length) return undefined;
  let value = keepMarker ? first : first & (0xff >> length);
  let allOnes = value === 0xff >> length;
  for (let index = 1; index < length; index += 1) {
    const byte = bytes[at + index] ?? 0;
    value = value * 256 + byte;
    allOnes &&= byte === 0xff;
  }
  return {
    value: !keepMarker && allOnes ? undefined : value,
    length,
  };
}

// EBML integers are at most 8 bytes and floats 0, 4 or 8, so longer sizes are refused unread.
async function ebmlUnsigned(reader: ByteReader, element: Element) {
  const length = element.end - element.start;
  if (length > 8) return Number.NaN;
  const bytes = await reader.read(element.start, length);
  return bytes.reduce((value, byte) => value * 256 + byte, 0);
}

async function ebmlFloat(reader: ByteReader, element: Element) {
  const length = element.end - element.start;
  if (length === 0) return 0;
  if (length !== 4 && length !== 8) return Number.NaN;
  const bytes = await reader.read(element.start, length);
  const view = new DataView(bytes.buffer, bytes.byteOffset);
  if (length === 4) return view.getFloat32(0);
  if (length === 8) return view.getFloat64(0);
  return Number.NaN;
}

const EBML = {
  segment: 0x18538067,
  tracks: 0x1654ae6b,
  cluster: 0x1f43b675,
  trackEntry: 0xae,
  trackNumber: 0xd7,
  trackType: 0x83,
  flagEnabled: 0xb9,
  codecId: 0x86,
  contentEncodings: 0x6d80,
  contentEncoding: 0x6240,
  contentEncodingScope: 0x5032,
  contentEncodingType: 0x5033,
  contentCompression: 0x5034,
  contentCompAlgo: 0x4254,
  video: 0xe0,
  pixelWidth: 0xb0,
  pixelHeight: 0xba,
  projection: 0x7670,
  projectionType: 0x7671,
  yaw: 0x7673,
  pitch: 0x7674,
  roll: 0x7675,
};
const MATROSKA_VIDEO = 1;
const BLOCK_SCOPE = 1;
const COMPRESSION = 0;
const HEADER_STRIPPING = 3;

/** Track entries of the first `Tracks` element before the first cluster. */
async function* matroskaTrackEntries(
  reader: ByteReader,
  walk: Walk,
): AsyncGenerator<Element> {
  for await (const top of ebmlElements(reader, 0, reader.size, walk)) {
    if (top.id !== EBML.segment) continue;
    for await (const level1 of ebmlElements(reader, top.start, top.end, walk)) {
      if (level1.id === EBML.cluster) return;
      if (level1.id !== EBML.tracks) continue;
      for await (const entry of ebmlElements(
        reader,
        level1.start,
        level1.end,
        walk,
      ))
        if (entry.id === EBML.trackEntry) yield entry;
      return;
    }
  }
}

interface Pose {
  type: number;
  yaw: number;
  pitch: number;
  roll: number;
}

interface MatroskaTrack {
  number?: number;
  type?: number;
  enabled: boolean;
  codec: boolean;
  width: boolean;
  height: boolean;
  encoded: boolean;
  pose?: Pose;
}

async function matroskaTrack(
  reader: ByteReader,
  entry: Element,
  walk: Walk,
): Promise<MatroskaTrack> {
  const track: MatroskaTrack = {
    enabled: true,
    codec: false,
    width: false,
    height: false,
    encoded: false,
  };
  const within = (parent: Element) =>
    ebmlElements(reader, parent.start, parent.end, walk);
  for await (const field of within(entry)) {
    if (field.id === EBML.trackNumber)
      track.number = await ebmlUnsigned(reader, field);
    else if (field.id === EBML.trackType)
      track.type = await ebmlUnsigned(reader, field);
    else if (field.id === EBML.flagEnabled)
      track.enabled =
        field.end === field.start || (await ebmlUnsigned(reader, field)) !== 0;
    else if (field.id === EBML.codecId) track.codec = field.end > field.start;
    else if (field.id === EBML.contentEncodings) {
      for await (const encoding of within(field))
        if (encoding.id === EBML.contentEncoding)
          track.encoded ||= !(await stripsHeaders(reader, encoding, walk));
    } else if (field.id === EBML.video)
      for await (const video of within(field)) {
        if (video.id === EBML.pixelWidth) track.width = true;
        else if (video.id === EBML.pixelHeight) track.height = true;
        else if (video.id === EBML.projection) {
          track.pose = { type: 0, yaw: 0, pitch: 0, roll: 0 };
          for await (const value of within(video)) {
            if (value.id === EBML.projectionType)
              track.pose.type = await ebmlUnsigned(reader, value);
            else if (value.id === EBML.yaw)
              track.pose.yaw = await ebmlFloat(reader, value);
            else if (value.id === EBML.pitch)
              track.pose.pitch = await ebmlFloat(reader, value);
            else if (value.id === EBML.roll)
              track.pose.roll = await ebmlFloat(reader, value);
          }
        }
      }
  }
  return track;
}

/** Whether a content encoding is the one kind mediabunny undoes. */
async function stripsHeaders(
  reader: ByteReader,
  encoding: Element,
  walk: Walk,
): Promise<boolean> {
  let scope = BLOCK_SCOPE;
  let type = COMPRESSION;
  let algorithm: number | undefined;
  for await (const field of ebmlElements(
    reader,
    encoding.start,
    encoding.end,
    walk,
  )) {
    if (field.id === EBML.contentEncodingScope)
      scope = await ebmlUnsigned(reader, field);
    else if (field.id === EBML.contentEncodingType)
      type = await ebmlUnsigned(reader, field);
    else if (field.id === EBML.contentCompression)
      for await (const value of ebmlElements(
        reader,
        field.start,
        field.end,
        walk,
      ))
        if (value.id === EBML.contentCompAlgo)
          algorithm = await ebmlUnsigned(reader, value);
  }
  return (
    scope === BLOCK_SCOPE &&
    type === COMPRESSION &&
    algorithm === HEADER_STRIPPING
  );
}

async function matroskaVideoTrack(
  reader: ByteReader,
  number: number,
): Promise<
  { readonly entry: Element; readonly track: MatroskaTrack } | undefined
> {
  const walk = { left: MAX_BOXES_PER_LEVEL };
  const seen = new Set<number>();
  let videoTracks = 0;
  for await (const entry of matroskaTrackEntries(reader, walk)) {
    const track = await matroskaTrack(reader, entry, walk);
    if (
      track.number === undefined ||
      !track.enabled ||
      track.encoded ||
      !track.codec ||
      seen.has(track.number)
    )
      continue;
    if (track.type !== MATROSKA_VIDEO) {
      seen.add(track.number);
      continue;
    }
    if (!track.width || !track.height) continue;
    seen.add(track.number);
    videoTracks += 1;
    if (videoTracks === number) return { entry, track };
  }
  return undefined;
}

/** FFmpeg reads a roll as a counter-clockwise turn and a 180 degree yaw as a mirror. */
async function matroskaOrientation(
  reader: ByteReader,
  number: number,
): Promise<VideoOrientation> {
  const pose = (await matroskaVideoTrack(reader, number))?.track.pose;
  if (
    pose === undefined ||
    pose.type !== 0 ||
    pose.pitch !== 0 ||
    (pose.yaw !== 0 && Math.abs(pose.yaw) !== 180) ||
    !Number.isFinite(pose.roll)
  )
    return UPRIGHT;
  return rotationOrientation(-pose.roll, pose.yaw !== 0);
}

/** A demuxer-independent encoded video source consumed by WebCodecs. */
export interface EncodedVideoSource {
  readonly config: VideoDecoderConfig;
  /** Clockwise turn after {@link mirror}; {@link readVideoOrientation} reads both. */
  readonly rotationDegrees?: 0 | 90 | 180 | 270;
  readonly mirror?: boolean;
  /** Units per second of the chunk timestamps (mediabunny's `getTimeResolution()`), if known. */
  readonly timeResolution?: number;
  /** The timestamps' rounding unit ({@link roundingQuantum}); widens the presentation slack. */
  readonly roundingQuantum?: number;
  /**
   * The frame grid the first {@link ROUNDING_SCAN_FRAMES} timestamps show ({@link pictureGrid}).
   * With it, frames are given at the times alpha2's other hosts show them, and
   * {@link timeResolution} and {@link roundingQuantum} are not used.
   */
  readonly pictureGrid?: PictureGrid;
  /** Chunks in decode order from the keyframe at or before `mediaTimeTicks` (else the first). */
  chunksFrom(
    mediaTimeTicks: bigint,
    signal: AbortSignal,
  ): AsyncIterable<EncodedVideoChunk>;
  /**
   * The presentation time in ticks of the keyframe {@link chunksFrom} starts at. With it, a request
   * more than half a second ahead seeks only when a keyframe lies in between; without it, one more
   * than two seconds ahead does.
   */
  keyframeBefore?(mediaTimeTicks: bigint, signal: AbortSignal): Promise<bigint>;
}

/** Decoded output with explicit ownership: the receiver must close `frame`. */
export interface BrowserDecodedFrame {
  readonly sourceId: string;
  readonly requestedTimeTicks: bigint;
  readonly decodedTimeTicks: bigint;
  readonly generation: number;
  readonly frame: VideoFrame;
  /** Clockwise turn applied after {@link mirror}. */
  readonly rotationDegrees?: 0 | 90 | 180 | 270;
  readonly mirror?: boolean;
  /** WebCodecs does not report it; see {@link chromaSitingForStream}. */
  readonly chromaSiting?: ChromaSiting;
  /** The color space the track declares; see `resolveFrameColor`. */
  readonly streamColor?: VideoColorSpaceInit;
  /** Set on a frame a `decode: "software"` request was answered with. */
  readonly decode?: "software";
  /**
   * The frame after this one, on the answer to a request that asked for it
   * ({@link DecoderRefillRequest.following}); `null` when this is the stream's last frame. A
   * decoder that leaves it out leaves the frame of a clip that mixes missing.
   */
  readonly following?: FollowingVideoFrame | null;
}

/** Public browser decoder contract; no optional demuxer types leak through it. */
export interface BrowserVideoDecoder {
  /**
   * Resolves to the last frame at or before `request.mediaTimeTicks` plus the presentation slack;
   * the first frame before the stream starts and the last past its end.
   */
  refill(
    request: DecoderRefillRequest,
    signal?: AbortSignal,
  ): Promise<BrowserDecodedFrame>;
  /** Drops the decode cursor and every cached frame; the next request seeks. */
  flush(): Promise<void>;
  /** Releases the decoder and its frames. Frames already returned stay the caller's. */
  close(): void;
}

/** Each must be a positive safe integer; `stallTimeoutMs` at most {@link MAX_STALL_TIMEOUT_MS}. */
export interface BrowserVideoDecoderOptions {
  /** Bytes of decoded frames cached (default 64 MiB). Never evicts below two frames. */
  readonly maxCachedFrameBytes?: number;
  /** Frames cached at most (default 2, at least 2). Each holds a decoder surface. */
  readonly maxCachedFrames?: number;
  /** Milliseconds without decoder output before the refill fails (default 5000). */
  readonly stallTimeoutMs?: number;
}

/** Limits for {@link WebCodecsVideoDecoder}, on top of the shared decoder options. */
export interface WebCodecsVideoDecoderOptions extends BrowserVideoDecoderOptions {
  /**
   * Bytes of decoded frames queued ahead of the cursor, those still in the decoder's queue included
   * (default 64 MiB). The queue holds at least one chunk and at most eight before feeding waits.
   */
  readonly maxReadyFrameBytes?: number;
}

/** Loudspeaker by `FFmpeg` channel name. `UNK` planes (unknown, ambisonic) are not mixed. */
export type AudioSpeaker =
  | "FL"
  | "FR"
  | "FC"
  | "LFE"
  | "BL"
  | "BR"
  | "FLC"
  | "FRC"
  | "BC"
  | "SL"
  | "SR"
  | "TC"
  | "TFL"
  | "TFC"
  | "TFR"
  | "TBL"
  | "TBC"
  | "TBR"
  | "DL"
  | "DR"
  | "WL"
  | "WR"
  | "SDL"
  | "SDR"
  | "LFE2"
  | "TSL"
  | "TSR"
  | "BFC"
  | "BFL"
  | "BFR"
  | "SSL"
  | "SSR"
  | "TTL"
  | "TTR"
  | "BIL"
  | "BIR"
  | "UNK";

/** A 22.2 layout's 24; sources with more are refused. */
export { MAX_AUDIO_CHANNELS } from "./generated/project-schema.js";

/** Owned project-rate planar audio returned by browser adapters. */
export interface BrowserAudioBlock {
  readonly sourceId: string;
  /**
   * First sample at `sampleRate`: in the source for a decoded block, on the project timeline for a
   * mixed one, from the output's start for an encode sink. Samples because ticks are not whole
   * samples at 44.1 kHz.
   */
  readonly startSample: bigint;
  readonly generation: number;
  readonly sampleRate: number;
  /** Speaker per plane; absent means `FFmpeg`'s default layout for the channel count. */
  readonly speakers?: readonly AudioSpeaker[];
  readonly channels: readonly Float32Array[];
}

/** Source-time interval decoded into one project-rate audio block. */
export interface AudioDecoderRefillRequest {
  readonly sourceId: string;
  readonly startMediaTimeTicks: bigint;
  readonly endMediaTimeTicks: bigint;
  readonly generation: number;
}

/** Demuxer-independent browser audio decoder. */
export interface BrowserAudioDecoder {
  /** Rejects when closed, for another source, or when `signal` aborts. */
  refill(
    request: AudioDecoderRefillRequest,
    projectSampleRate: number,
    signal?: AbortSignal,
  ): Promise<BrowserAudioBlock>;
  close(): void;
}

/** WebCodecs adapter for elementary chunks supplied by any demuxer. */
export class WebCodecsVideoDecoder implements BrowserVideoDecoder {
  readonly #sourceId: string;
  readonly #source: EncodedVideoSource;
  readonly #binding: VideoHeaderBinding;
  #decoder?: VideoDecoder;
  #iterator?: AsyncIterator<EncodedVideoChunk>;
  #ready: VideoFrame[] = [];
  #arriving: VideoFrame[] = [];
  readonly #reorders: boolean;
  #chromaSiting: ChromaSiting;
  #sitingFromKeyChunk: boolean;
  #outputWaiters: Array<() => void> = [];
  #generation?: number;
  #cursorTicks?: bigint;
  #leadTicks?: bigint;
  #firstSinceSeek = false;
  #ended = false;
  #frameBytes = 1;
  #decoderError?: Error;
  readonly #cache: VideoFrameWindow;
  readonly #maxReadyFrameBytes: number;
  readonly #stallTimeoutMs: number;
  readonly #slack: bigint;
  #readyBytes = 0;
  #activeTargetTicks?: bigint;
  #reverseCacheHits = 0;
  readonly #openedSoftware: boolean;
  #software: boolean;
  #softwareFallback?: string;
  #decodedAny = false;

  /** Throws `RangeError` for invalid options (see {@link WebCodecsVideoDecoderOptions}). */
  constructor(
    sourceId: string,
    source: EncodedVideoSource,
    binding: VideoHeaderBinding,
    options: WebCodecsVideoDecoderOptions = {},
  ) {
    this.#sourceId = sourceId;
    this.#source = source;
    this.#binding = binding;
    const maxCachedFrameBytes =
      options.maxCachedFrameBytes ?? DEFAULT_MAX_DECODED_FRAME_BYTES;
    this.#maxReadyFrameBytes =
      options.maxReadyFrameBytes ?? DEFAULT_MAX_DECODED_FRAME_BYTES;
    const maxCachedFrames =
      options.maxCachedFrames ?? DEFAULT_MAX_CACHED_FRAMES;
    this.#stallTimeoutMs = options.stallTimeoutMs ?? DEFAULT_STALL_TIMEOUT_MS;
    validatePositiveByteLimit(maxCachedFrameBytes, "maxCachedFrameBytes");
    validatePositiveByteLimit(this.#maxReadyFrameBytes, "maxReadyFrameBytes");
    validatePositiveByteLimit(maxCachedFrames, "maxCachedFrames");
    if (maxCachedFrames < MIN_CACHED_FRAMES)
      throw new RangeError(
        `maxCachedFrames must be at least ${MIN_CACHED_FRAMES}`,
      );
    validateStallTimeout(this.#stallTimeoutMs);
    this.#slack =
      source.pictureGrid === undefined
        ? presentationSlackTicks(source.timeResolution, source.roundingQuantum)
        : PLACED_SLACK_TICKS;
    this.#cache = new VideoFrameWindow(
      maxCachedFrameBytes,
      maxCachedFrames,
      this.#slack,
    );
    this.#reorders = reordersOutput(source.config.codec);
    this.#chromaSiting = chromaSitingForStream(
      binding,
      source.config.codec,
      source.config.description,
    );
    this.#sitingFromKeyChunk = needsFirstPacket(
      binding,
      source.config.codec,
      source.config.description,
    );
    this.#openedSoftware =
      source.config.hardwareAcceleration === "prefer-software";
    this.#software = this.#openedSoftware;
  }

  /** Why decoding moved to software after the browser's first pick failed, if it did. */
  get softwareFallback(): string | undefined {
    return this.#softwareFallback;
  }

  get cachedFrameBytes(): number {
    return this.#cache.bytes;
  }

  #readSitingFrom(chunk: EncodedVideoChunk): void {
    if (!this.#sitingFromKeyChunk || chunk.type !== "key") return;
    this.#sitingFromKeyChunk = false;
    if (typeof chunk.copyTo !== "function") return;
    const bytes = new Uint8Array(chunk.byteLength);
    chunk.copyTo(bytes);
    this.#chromaSiting = chromaSitingForStream(
      this.#binding,
      this.#source.config.codec,
      this.#source.config.description,
      bytes,
    );
  }

  get reverseCacheHits(): number {
    return this.#reverseCacheHits;
  }

  #sampleAspectOf(frame: VideoFrame): SampleAspect | undefined {
    const { displayAspectWidth, displayAspectHeight } = this.#source.config;
    const visible = frame.visibleRect;
    if (!displayAspectWidth || !displayAspectHeight || !visible)
      return undefined;
    return {
      num: displayAspectWidth * visible.height,
      den: displayAspectHeight * visible.width,
    };
  }

  /**
   * A decoder failure retries once from the keyframe with `"prefer-software"`. If that fails too,
   * rejects with `DecodeUnavailableError` when no frame was ever decoded, else with the failure,
   * and the next request decodes with the configured acceleration. A `device-recovery` request
   * also returns a decoder that fell back to that acceleration.
   */
  async refill(
    request: DecoderRefillRequest,
    signal: AbortSignal = new AbortController().signal,
  ): Promise<BrowserDecodedFrame> {
    if (request.sourceId !== this.#sourceId) {
      throw new Error(`decoder source mismatch: ${request.sourceId}`);
    }
    if (
      request.reason === "device-recovery" &&
      this.#software !== this.#openedSoftware
    )
      this.#useSoftware(this.#openedSoftware);
    try {
      return await withDecoderFallback(
        () => this.#refillOnce(request, signal),
        this.#software || signal.aborted
          ? undefined
          : (cause) => {
              this.#useSoftware(true);
              this.#softwareFallback = `${cause.name}: ${cause.message}`;
              return Promise.resolve();
            },
        () => {
          this.#useSoftware(this.#openedSoftware);
          return Promise.resolve();
        },
      );
    } catch (error) {
      if (
        this.#decodedAny ||
        signal.aborted ||
        (isDataFailure(error) && (await this.#decodesFirstChunk(signal)))
      )
        throw error;
      throw decodeFailureOf(
        error,
        this.#sourceId,
        { kind: "video", codec: this.#source.config.codec },
        false,
      );
    }
  }

  async #decodesFirstChunk(signal: AbortSignal): Promise<boolean> {
    for await (const chunk of this.#source.chunksFrom(0n, signal))
      return decodesKeyChunkAlone(
        this.#source.config,
        () => chunk,
        this.#stallTimeoutMs,
      );
    return false;
  }

  #useSoftware(software: boolean): void {
    this.#software = software;
    if (software === this.#openedSoftware) this.#softwareFallback = undefined;
    this.#resetCursor();
    this.#cache.clear();
  }

  async #refillOnce(
    request: DecoderRefillRequest,
    signal: AbortSignal,
  ): Promise<BrowserDecodedFrame> {
    const shown = await this.#refillShown(request, signal);
    if (request.following !== true) return shown;
    try {
      const frame = await this.#frameAfter(shown.decodedTimeTicks, signal);
      return {
        ...shown,
        following:
          frame === null
            ? null
            : { frame, decodedTimeTicks: microsecondsToTicks(frame.timestamp) },
      };
    } catch (error) {
      shown.frame.close();
      this.#resetCursor();
      this.#cache.clear();
      throw error;
    }
  }

  async #frameAfter(
    shown: bigint,
    signal: AbortSignal,
  ): Promise<VideoFrame | null> {
    const decoder = this.#ensureDecoder();
    for (;;) {
      throwIfAborted(signal);
      if (this.#decoderError !== undefined) throw this.#decoderError;
      const kept = this.#cache.after(shown) ?? this.#ready[0]?.clone();
      if (kept !== undefined) return kept;
      if (this.#iterator === undefined) return null;
      await this.#feed(decoder, this.#iterator, shown, signal);
    }
  }

  async #refillShown(
    request: DecoderRefillRequest,
    signal: AbortSignal,
  ): Promise<BrowserDecodedFrame> {
    throwIfAborted(signal);
    if (
      this.#generation !== undefined &&
      this.#generation !== request.generation
    ) {
      this.#resetCursor();
      this.#cache.clear();
    }
    const target =
      this.#leadTicks !== undefined && request.mediaTimeTicks < this.#leadTicks
        ? this.#leadTicks
        : request.mediaTimeTicks;
    const cached = this.#cache.presentedAt(target);
    if (cached !== undefined) {
      this.#reverseCacheHits += 1;
      return this.#answer(request, cached);
    }
    const mustSeek =
      request.reason === "seek" ||
      request.reason === "device-recovery" ||
      (this.#iterator === undefined && !this.#ended) ||
      this.#generation !== request.generation ||
      this.#cursorTicks === undefined ||
      target <= this.#cursorTicks ||
      (await this.#keyframeLiesBetween(this.#cursorTicks, target, signal));
    if (mustSeek) {
      this.#resetCursor();
      this.#cache.clear();
      const chunks = this.#source.chunksFrom(this.#storedUntil(target), signal);
      this.#iterator = chunks[Symbol.asyncIterator]();
      this.#generation = request.generation;
      this.#firstSinceSeek = true;
    }
    this.#cursorTicks = target;
    this.#activeTargetTicks = target;
    try {
      return await this.#decodeTo(request, target, signal);
    } catch (error) {
      // A failed read may have consumed a chunk, so the next request seeks.
      this.#resetCursor();
      this.#cache.clear();
      throw error;
    }
  }

  async #keyframeLiesBetween(
    cursor: bigint,
    target: bigint,
    signal: AbortSignal,
  ): Promise<boolean> {
    const step = target - cursor;
    if (this.#ended || step <= MAX_STEP_WITHOUT_KEYFRAME_LOOKUP_TICKS)
      return false;
    if (this.#source.keyframeBefore === undefined)
      return step > MAX_STEP_WITHOUT_KNOWN_KEYFRAMES_TICKS;
    const keyframe = await this.#source.keyframeBefore(
      this.#storedUntil(target),
      signal,
    );
    throwIfAborted(signal);
    return this.#shownAt(keyframe) > cursor + this.#slack;
  }

  #shownAt(stored: bigint): bigint {
    const grid = this.#source.pictureGrid;
    return grid === undefined ? stored : placeOnPictureGrid(grid, stored);
  }

  #storedUntil(target: bigint): bigint {
    const grid = this.#source.pictureGrid;
    const deadline = target + this.#slack;
    return grid === undefined
      ? deadline
      : storedUntilOnPictureGrid(grid, deadline);
  }

  #placed(frame: VideoFrame): VideoFrame {
    const stored = microsecondsToTicks(frame.timestamp);
    const shown = this.#shownAt(stored);
    if (shown === stored) return frame;
    try {
      return new VideoFrame(frame, {
        timestamp: Math.round((Number(shown) * 1_000_000) / TICKS_PER_SECOND),
        duration: frame.duration ?? undefined,
      });
    } finally {
      frame.close();
    }
  }

  async #decodeTo(
    request: DecoderRefillRequest,
    target: bigint,
    signal: AbortSignal,
  ): Promise<BrowserDecodedFrame> {
    const decoder = this.#ensureDecoder();
    for (;;) {
      throwIfAborted(signal);
      if (this.#decoderError !== undefined) throw this.#decoderError;
      const ready = this.#takeReady(target);
      if (ready !== undefined) return this.#answer(request, ready);
      if (this.#iterator === undefined)
        throw new RangeError("encoded source ended before the requested frame");
      await this.#feed(decoder, this.#iterator, target, signal);
    }
  }

  async #feed(
    decoder: VideoDecoder,
    iterator: AsyncIterator<EncodedVideoChunk>,
    target: bigint,
    signal: AbortSignal,
  ): Promise<void> {
    const next = await nextOrAbort(iterator, signal);
    if (next.done) {
      this.#iterator = undefined;
      await this.#flushAtEnd(decoder, signal);
      this.#ended = true;
      if (this.#ready.length === 0) this.#cache.markEnd();
      return;
    }
    this.#readSitingFrom(next.value);
    decoder.decode(next.value);
    await Promise.resolve();
    while (
      this.#decoder === decoder &&
      this.#decoderError === undefined &&
      decoder.decodeQueueSize > this.#mostQueued() &&
      !this.#ready.some(
        (frame) => microsecondsToTicks(frame.timestamp) >= target,
      )
    ) {
      if (
        !(await this.#waitForOutput(signal)) &&
        this.#cache.releaseAllButPresentedAt(target) === 0
      )
        throw decoderStalled(
          `video decoder ${this.#sourceId} stalled: no output for ` +
            `${this.#stallTimeoutMs} ms with ${decoder.decodeQueueSize} chunks queued; ` +
            "its surfaces are held by frames that were never closed",
          "video-decoder-stalled",
        );
    }
  }

  #mostQueued(): number {
    const fit = Math.floor(this.#maxReadyFrameBytes / this.#frameBytes);
    return Math.min(MAX_QUEUED_CHUNKS, Math.max(1, fit));
  }

  #answer(
    request: DecoderRefillRequest,
    frame: VideoFrame,
  ): BrowserDecodedFrame {
    return {
      sourceId: this.#sourceId,
      requestedTimeTicks: request.mediaTimeTicks,
      decodedTimeTicks: microsecondsToTicks(frame.timestamp),
      generation: request.generation,
      frame,
      rotationDegrees: this.#source.rotationDegrees,
      mirror: this.#source.mirror ?? false,
      chromaSiting: this.#chromaSiting,
      streamColor: this.#source.config.colorSpace,
    };
  }

  flush(): Promise<void> {
    this.#resetCursor();
    this.#cache.clear();
    return Promise.resolve();
  }

  close(): void {
    const closing = this.#iterator?.return?.();
    void closing?.catch(() => {});
    this.#iterator = undefined;
    const decoder = this.#decoder;
    this.#decoder = undefined;
    if (decoder !== undefined && decoder.state !== "closed") decoder.close();
    this.#closeReady();
    this.#cache.clear();
    this.#notifyOutput();
  }

  #ensureDecoder(): VideoDecoder {
    if (this.#decoder !== undefined) return this.#decoder;
    const decoder = new VideoDecoder({
      output: (frame) => {
        if (this.#decoder !== decoder) {
          frame.close();
          return;
        }
        this.#arrive(this.#placed(shownAs(frame, this.#sampleAspectOf(frame))));
        this.#notifyOutput();
      },
      error: (error) => {
        if (this.#decoder !== decoder) return;
        this.#decoderError = error;
        this.#notifyOutput();
      },
    });
    decoder.addEventListener("dequeue", () => this.#notifyOutput());
    decoder.configure(
      this.#software
        ? { ...this.#source.config, hardwareAcceleration: "prefer-software" }
        : this.#source.config,
    );
    this.#decoder = decoder;
    return decoder;
  }

  /**
   * Safari 16.4 to 26.3 outputs H.264 B-frames in decode order, so reordering codecs hold frames
   * back, sorted, until one arrives that is no earlier than all of them.
   */
  #arrive(frame: VideoFrame): void {
    this.#decodedAny = true;
    if (!this.#reorders) {
      this.#admit(frame);
      return;
    }
    const latest = this.#arriving.at(-1);
    if (latest !== undefined && frame.timestamp >= latest.timestamp)
      this.#releaseArriving();
    const at = this.#arriving.findIndex(
      (held) => held.timestamp > frame.timestamp,
    );
    this.#arriving.splice(at < 0 ? this.#arriving.length : at, 0, frame);
  }

  #releaseArriving(): void {
    for (const frame of this.#arriving.splice(0)) this.#admit(frame);
  }

  #admit(frame: VideoFrame): void {
    this.#ready.push(frame);
    this.#frameBytes = videoFrameBytes(frame);
    this.#readyBytes += videoFrameBytes(frame);
    this.#ready.sort((left, right) => left.timestamp - right.timestamp);
    while (
      this.#readyBytes > this.#maxReadyFrameBytes &&
      this.#ready.length > 1 &&
      this.#activeTargetTicks !== undefined &&
      microsecondsToTicks(this.#ready[0]?.timestamp ?? 0) <
        this.#activeTargetTicks
    ) {
      const discarded = this.#ready.shift();
      if (discarded === undefined) break;
      this.#readyBytes -= videoFrameBytes(discarded);
      this.#cache.add(discarded);
      this.#firstSinceSeek = false;
      discarded.close();
    }
  }

  #resetCursor(): void {
    // A return can queue behind a next that never settles; detach so cancellation never blocks.
    const closing = this.#iterator?.return?.();
    void closing?.catch(() => {});
    this.#iterator = undefined;
    const decoder = this.#decoder;
    this.#decoder = undefined;
    if (decoder !== undefined && decoder.state !== "closed") decoder.close();
    this.#closeReady();
    this.#generation = undefined;
    this.#cursorTicks = undefined;
    this.#firstSinceSeek = false;
    this.#ended = false;
    this.#decoderError = undefined;
    this.#activeTargetTicks = undefined;
  }

  async #flushAtEnd(decoder: VideoDecoder, signal: AbortSignal): Promise<void> {
    const settled = new AbortController();
    let abort: (() => void) | undefined;
    try {
      throwIfAborted(signal);
      const interrupted = new Promise<never>((_, reject) => {
        abort = () => reject(abortError(signal));
        signal.addEventListener("abort", abort, { once: true });
        void activeTimeout(this.#stallTimeoutMs, settled.signal).then(() =>
          reject(
            decoderStalled(
              `video decoder ${this.#sourceId} stalled during EOF flush after ${this.#stallTimeoutMs} ms`,
              "video-decoder-flush-stalled",
            ),
          ),
        );
      });
      await Promise.race([decoder.flush(), interrupted]);
      this.#releaseArriving();
      throwIfAborted(signal);
      if (this.#decoderError !== undefined) throw this.#decoderError;
    } catch (error) {
      // Closing rejects the native flush, which Promise.race already observes.
      this.close();
      throw error;
    } finally {
      settled.abort();
      if (abort !== undefined) signal.removeEventListener("abort", abort);
    }
  }

  /**
   * The last frame at or before the target plus the slack; deciding it needs the next frame, which
   * stays queued. A first frame after a seek that is later than the target is the stream's start.
   */
  #takeReady(targetTicks: bigint): VideoFrame | undefined {
    const deadline = targetTicks + this.#slack;
    while (this.#ready.length > 0) {
      const frame = this.#ready[0];
      if (frame === undefined) return undefined;
      const ticks = microsecondsToTicks(frame.timestamp);
      if (ticks > deadline) {
        const presented = this.#cache.presentedAt(targetTicks, true);
        if (presented !== undefined) return presented;
        if (this.#firstSinceSeek) this.#leadTicks = ticks;
        return this.#takeFront();
      }
      const taken = this.#takeFront();
      if (ticks >= targetTicks) return taken;
      taken?.close();
    }
    return this.#ended ? this.#cache.presentedAt(targetTicks, true) : undefined;
  }

  #takeFront(): VideoFrame | undefined {
    const frame = this.#ready.shift();
    if (frame !== undefined) {
      this.#readyBytes -= videoFrameBytes(frame);
      this.#cache.add(frame);
      this.#firstSinceSeek = false;
      if (this.#ended && this.#ready.length === 0) this.#cache.markEnd();
    }
    return frame;
  }

  #closeReady(): void {
    for (const frame of this.#ready.splice(0)) frame.close();
    for (const frame of this.#arriving.splice(0)) frame.close();
    this.#readyBytes = 0;
  }

  #notifyOutput(): void {
    for (const wake of this.#outputWaiters.splice(0)) wake();
  }

  #waitForOutput(signal: AbortSignal): Promise<boolean> {
    return new Promise((resolve, reject) => {
      const timer = new AbortController();
      const settle = (): void => {
        timer.abort();
        signal.removeEventListener("abort", abort);
        this.#outputWaiters = this.#outputWaiters.filter(
          (candidate) => candidate !== wake,
        );
      };
      const wake = (): void => {
        settle();
        resolve(true);
      };
      const abort = (): void => {
        settle();
        reject(abortError(signal));
      };
      void activeTimeout(this.#stallTimeoutMs, timer.signal).then(() => {
        settle();
        resolve(false);
      });
      this.#outputWaiters.push(wake);
      signal.addEventListener("abort", abort, { once: true });
    });
  }
}

/** Limits for a {@link DecoderRefillCoordinator}. Each must be a positive safe integer. */
export interface DecoderRefillCoordinatorOptions {
  /** Concurrent refills across sources (default 2). */
  readonly maxConcurrency?: number;
  /**
   * Decoder cursors kept open across all sources (default 16). Past it the least recently used
   * cursor that is neither refilling nor retained closes; when none can, the budget is exceeded.
   */
  readonly maxCursors?: number;
  /**
   * Active milliseconds without a request after which a cursor drops its decode position and
   * cached frames, keeping the file open (default 2000).
   */
  readonly idleMs?: number;
}

/** Counters of a {@link DecoderRefillCoordinator}'s cursor budget. */
export interface DecoderRefillDiagnostics {
  readonly openCursors: number;
  /** Cursors closed to stay within `maxCursors`. */
  readonly evictions: number;
  /** Cursors flushed after `idleMs` without a request. */
  readonly idleFlushes: number;
  /** Times a cursor opened while every open one was refilling or retained. */
  readonly overBudget: number;
}

/** What a {@link DecoderRefillCoordinator} asks its opener for. */
export interface DecoderOpenOptions {
  /** An opener without a software decoder rejects with `code: "software_decode_unavailable"`. */
  readonly decode: "default" | "software";
}

interface DecoderCursor {
  readonly sourceId: string;
  /** Consumer id as given, for {@link DecoderRefillCoordinator.retain}. */
  readonly consumer: string;
  readonly decoder: Promise<BrowserVideoDecoder>;
  touched: number;
  /** Active time of the coordinator's ticker at the last request. */
  requestedAt: number;
  flushed: boolean;
}

/**
 * Runs refills on decoders it opens, one per source and consumer (plus one for software), with
 * one refill per source at a time and at most `maxConcurrency` overall. A newer generation aborts
 * requests in flight and closes their frames instead of delivering them. At most `maxCursors`
 * decoders stay open across sources, and a cursor idle for `idleMs` releases its decoder's frames.
 */
export class DecoderRefillCoordinator {
  readonly #open: (
    sourceId: string,
    options: DecoderOpenOptions,
  ) => BrowserVideoDecoder | Promise<BrowserVideoDecoder>;
  readonly #deliver: (frame: BrowserDecodedFrame) => Promise<void>;
  #generation = 0;
  #controller = new AbortController();
  readonly #maxCursors: number;
  readonly #idleMs: number;
  readonly #slots: DecodeSlots;
  #sourceTails = new Map<string, Promise<void>>();
  readonly #cursors = new Map<string, DecoderCursor>();
  // Refills queued or running per cursor key; a busy cursor is never closed or flushed.
  readonly #busy = new Map<string, number>();
  #retained = new Set<string>();
  #touches = 0;
  #ticker?: ActiveStopwatch;
  #evictions = 0;
  #idleFlushes = 0;
  #overBudget = 0;
  #closed = false;

  /**
   * A rejected `open` rejects that refill; `software_decode_unavailable` becomes
   * `PlanarDecodeUnavailableError`. Throws `RangeError` for invalid options.
   */
  constructor(
    open: (
      sourceId: string,
      options: DecoderOpenOptions,
    ) => BrowserVideoDecoder | Promise<BrowserVideoDecoder>,
    deliver: (frame: BrowserDecodedFrame) => Promise<void>,
    options: DecoderRefillCoordinatorOptions = {},
  ) {
    const limits = {
      maxConcurrency: options.maxConcurrency ?? 2,
      maxCursors: options.maxCursors ?? DEFAULT_MAX_DECODER_CURSORS,
      idleMs: options.idleMs ?? DEFAULT_DECODER_IDLE_MS,
    };
    for (const [name, value] of Object.entries(limits))
      if (!Number.isSafeInteger(value) || value <= 0)
        throw new RangeError(`${name} must be a positive safe integer`);
    this.#open = open;
    this.#deliver = deliver;
    this.#slots = new DecodeSlots(limits.maxConcurrency);
    this.#maxCursors = limits.maxCursors;
    this.#idleMs = limits.idleMs;
  }

  /** Aborts requests in flight and returns the new generation number. */
  beginGeneration(): number {
    this.#controller.abort(new DOMException("Superseded", "AbortError"));
    this.#controller = new AbortController();
    return ++this.#generation;
  }

  /**
   * Declares the cursors of the current round, replacing the previous set; retained cursors are
   * never closed for the budget. A cursor is a source and a `consumerId` (absent is the source's
   * own), in both decode kinds.
   */
  retain(
    cursors: Iterable<{
      readonly sourceId: string;
      readonly consumerId?: string;
    }>,
  ): void {
    this.#retained = new Set(
      Array.from(cursors, ({ sourceId, consumerId }) =>
        retainKey(sourceId, consumerId ?? ""),
      ),
    );
    this.#enforceBudget();
  }

  get diagnostics(): DecoderRefillDiagnostics {
    return {
      openCursors: this.#cursors.size,
      evictions: this.#evictions,
      idleFlushes: this.#idleFlushes,
      overBudget: this.#overBudget,
    };
  }

  /**
   * Resolves without delivering when the request's generation is superseded; rejects with the
   * decoder's, delivery's or abort's error, and once closed.
   */
  async refill(request: DecoderRefillRequest): Promise<void> {
    if (request.generation < this.#generation) return;
    if (request.generation > this.#generation) {
      this.#controller.abort(new DOMException("Superseded", "AbortError"));
      this.#controller = new AbortController();
      this.#generation = request.generation;
    }
    const key = cursorKey(
      request.sourceId,
      request.consumerId ?? "",
      request.decode === "software",
    );
    this.#busy.set(key, (this.#busy.get(key) ?? 0) + 1);
    try {
      await this.#onSource(request.sourceId, () => this.#refillNow(request));
    } finally {
      const left = (this.#busy.get(key) ?? 1) - 1;
      if (left > 0) this.#busy.set(key, left);
      else this.#busy.delete(key);
    }
  }

  // Serializes `work` after everything queued on the source, so a close or flush never overlaps
  // a refill.
  async #onSource(sourceId: string, work: () => Promise<void>): Promise<void> {
    const previous = this.#sourceTails.get(sourceId) ?? Promise.resolve();
    const task = previous.catch(() => {}).then(work);
    this.#sourceTails.set(sourceId, task);
    try {
      await task;
    } finally {
      if (this.#sourceTails.get(sourceId) === task)
        this.#sourceTails.delete(sourceId);
    }
  }

  async #refillNow(request: DecoderRefillRequest): Promise<void> {
    await this.#slots.acquire();
    try {
      if (this.#closed) throw new Error("decoder refill coordinator is closed");
      if (request.generation !== this.#generation) return;
      throwIfAborted(this.#controller.signal);
      const software = request.decode === "software";
      const key = cursorKey(
        request.sourceId,
        request.consumerId ?? "",
        software,
      );
      const decoder = await this.#cursor(
        key,
        request.sourceId,
        request.consumerId ?? "",
        software ? "software" : "default",
      );
      let frame: BrowserDecodedFrame;
      try {
        frame = await decoder.refill(request, this.#controller.signal);
      } catch (error) {
        // A failed decoder is not kept, as a failed open is not; aborts and stalls keep it.
        if (isDecoderFailure(error) || error instanceof DecodeUnavailableError)
          this.#forget(key);
        throw error;
      }
      if (frame.generation !== this.#generation) {
        frame.frame.close();
        frame.following?.frame.close();
        return;
      }
      await this.#deliver(software ? { ...frame, decode: "software" } : frame);
    } finally {
      this.#slots.release();
    }
  }

  // Runs inside the source's queue, so the cursor it returns is not decoding for anyone else.
  #cursor(
    key: string,
    sourceId: string,
    consumer: string,
    decode: "default" | "software",
  ): Promise<BrowserVideoDecoder> {
    let cursor = this.#cursors.get(key);
    if (cursor === undefined) {
      const decoder = Promise.resolve()
        .then(() => this.#open(sourceId, { decode }))
        .catch((error: unknown) => {
          throw decode === "software"
            ? softwareRefusal(sourceId, error)
            : error;
        });
      const opened: DecoderCursor = {
        sourceId,
        consumer,
        decoder,
        touched: 0,
        requestedAt: 0,
        flushed: false,
      };
      cursor = opened;
      // A source that failed to open is opened again by the next request.
      decoder.catch(() => {
        if (this.#cursors.get(key) === opened) this.#cursors.delete(key);
      });
      this.#cursors.set(key, cursor);
    }
    cursor.touched = ++this.#touches;
    cursor.requestedAt = this.#startTicker().elapsed();
    cursor.flushed = false;
    this.#enforceBudget();
    return cursor.decoder;
  }

  #enforceBudget(): void {
    while (this.#cursors.size > this.#maxCursors) {
      let oldest: [string, DecoderCursor] | undefined;
      for (const entry of this.#cursors) {
        const [key, cursor] = entry;
        if (
          (this.#busy.get(key) ?? 0) > 0 ||
          this.#retained.has(retainKey(cursor.sourceId, cursor.consumer))
        )
          continue;
        if (oldest === undefined || cursor.touched < oldest[1].touched)
          oldest = entry;
      }
      if (oldest === undefined) {
        this.#overBudget += 1;
        return;
      }
      this.#evictions += 1;
      this.#forget(oldest[0]);
    }
  }

  #forget(key: string): void {
    const cursor = this.#cursors.get(key);
    if (cursor === undefined) return;
    this.#cursors.delete(key);
    void this.#onSource(cursor.sourceId, async () => {
      (await cursor.decoder).close();
    }).catch(() => {});
  }

  #startTicker(): ActiveStopwatch {
    if (this.#ticker === undefined) {
      const ticker = new ActiveStopwatch();
      ticker.onTick(() => this.#flushIdle(ticker));
      this.#ticker = ticker;
    }
    return this.#ticker;
  }

  #flushIdle(ticker: ActiveStopwatch): void {
    const now = ticker.elapsed();
    let waiting = false;
    for (const [key, cursor] of this.#cursors) {
      if (cursor.flushed || (this.#busy.get(key) ?? 0) > 0) continue;
      if (now - cursor.requestedAt < this.#idleMs) {
        waiting = true;
        continue;
      }
      cursor.flushed = true;
      this.#idleFlushes += 1;
      void this.#onSource(cursor.sourceId, async () => {
        if (!cursor.flushed) return;
        await (await cursor.decoder).flush();
      }).catch(() => {});
    }
    // Nothing left to flush stops the ticks until the next request.
    if (!waiting && ![...this.#busy.values()].some((count) => count > 0)) {
      ticker.dispose();
      if (this.#ticker === ticker) this.#ticker = undefined;
    }
  }

  close(): void {
    this.#closed = true;
    this.#controller.abort();
    this.#ticker?.dispose();
    this.#ticker = undefined;
    this.#slots.close();
    for (const cursor of this.#cursors.values())
      cursor.decoder.then(
        (opened) => opened.close(),
        () => {},
      );
    this.#cursors.clear();
  }
}

/** Decoder cursors a {@link DecoderRefillCoordinator} keeps open by default. */
export const DEFAULT_MAX_DECODER_CURSORS = 16;
/** Active milliseconds after which an unrequested cursor is flushed by default. */
export const DEFAULT_DECODER_IDLE_MS = 2_000;

function cursorKey(
  sourceId: string,
  consumer: string,
  software: boolean,
): string {
  return `${sourceId}\u0000${consumer}${software ? "\u0000software" : ""}`;
}

function retainKey(sourceId: string, consumer: string): string {
  return `${sourceId}\u0000${consumer}`;
}

function softwareRefusal(sourceId: string, error: unknown): unknown {
  if (
    (error as { code?: unknown } | null)?.code !== "software_decode_unavailable"
  )
    return error;
  const facts = {
    kind: "video" as const,
    codec: null,
    softwareDecoder: "none" as const,
    browserError: error instanceof Error ? error.message : String(error),
  };
  return new PlanarDecodeUnavailableError(
    decodeRefusalMessage(sourceId, facts),
    facts,
    { cause: error },
  );
}

/** Shape used to wrap mediabunny without importing its types into alpha2. */
export interface OptionalMediaAdapterFactory {
  openVideo(sourceId: string, input: unknown): Promise<BrowserVideoDecoder>;
  openAudio?(sourceId: string, input: unknown): Promise<BrowserAudioDecoder>;
}

/**
 * The tick nearest a WebCodecs microsecond timestamp. Rounds, not floors, because tick boundaries
 * arrive just below themselves (30 fps frame one is 3999.96 ticks).
 */
export function microsecondsToTicks(microseconds: number): bigint {
  const scaled = BigInt(Math.round(microseconds)) * 120_000n;
  // Half away from zero, exact in BigInt; negative timestamps are legal.
  const half = scaled < 0n ? -500_000n : 500_000n;
  return (scaled + half) / 1_000_000n;
}

async function nextOrAbort<T>(
  iterator: AsyncIterator<T>,
  signal: AbortSignal,
): Promise<IteratorResult<T>> {
  let abort: (() => void) | undefined;
  const aborted = new Promise<never>((_, reject) => {
    abort = (): void => {
      reject(abortError(signal));
    };
    signal.addEventListener("abort", abort, { once: true });
  });
  try {
    return await Promise.race([iterator.next(), aborted]);
  } finally {
    if (abort !== undefined) signal.removeEventListener("abort", abort);
  }
}

interface CachedVideoFrame {
  readonly ticks: bigint;
  readonly frame: VideoFrame;
  readonly bytes: number;
}

class VideoFrameWindow {
  readonly #limit: number;
  readonly #maxFrames: number;
  readonly #slack: bigint;
  /** The stream's last frame once decoding reached the end; answers every later time. */
  #endTicks?: bigint;
  #entries: CachedVideoFrame[] = [];
  #bytes = 0;

  constructor(limit: number, maxFrames: number, slack: bigint) {
    this.#limit = limit;
    this.#maxFrames = maxFrames;
    this.#slack = slack;
  }

  get bytes(): number {
    return this.#bytes;
  }

  add(frame: VideoFrame): void {
    const ticks = microsecondsToTicks(frame.timestamp);
    const existing = this.#entries.findIndex((entry) => entry.ticks === ticks);
    const clone = frame.clone();
    const bytes = videoFrameBytes(clone);
    if (existing >= 0) {
      const [replaced] = this.#entries.splice(existing, 1);
      if (replaced !== undefined) {
        this.#bytes -= replaced.bytes;
        replaced.frame.close();
      }
    }
    this.#entries.push({ ticks, frame: clone, bytes });
    this.#entries.sort((left, right) =>
      left.ticks < right.ticks ? -1 : left.ticks > right.ticks ? 1 : 0,
    );
    this.#bytes += bytes;
    while (
      (this.#bytes > this.#limit && this.#entries.length > MIN_CACHED_FRAMES) ||
      this.#entries.length > this.#maxFrames
    ) {
      const evicted = this.#entries.shift();
      if (evicted === undefined) break;
      this.#bytes -= evicted.bytes;
      evicted.frame.close();
    }
  }

  markEnd(): void {
    this.#endTicks = this.#entries.at(-1)?.ticks;
  }

  after(ticks: bigint): VideoFrame | undefined {
    return this.#entries.find((entry) => entry.ticks > ticks)?.frame.clone();
  }

  /** A clone of the presented frame, or `undefined` when no later frame proves it yet. */
  presentedAt(target: bigint, final = false): VideoFrame | undefined {
    const deadline = target + this.#slack;
    let index = -1;
    for (const [position, entry] of this.#entries.entries()) {
      if (entry.ticks > deadline) break;
      index = position;
    }
    const entry = this.#entries[index];
    if (entry === undefined) return undefined;
    if (
      entry.ticks < target &&
      index === this.#entries.length - 1 &&
      !final &&
      entry.ticks !== this.#endTicks
    )
      return undefined;
    return entry.frame.clone();
  }

  /** Closes every frame but the one presented at `target`. Returns how many were closed. */
  releaseAllButPresentedAt(target: bigint): number {
    const deadline = target + this.#slack;
    let kept = -1;
    for (const [position, entry] of this.#entries.entries()) {
      if (entry.ticks > deadline) break;
      kept = position;
    }
    const released = this.#entries.filter((_, position) => position !== kept);
    for (const entry of released) {
      this.#bytes -= entry.bytes;
      entry.frame.close();
    }
    this.#entries = this.#entries.filter((_, position) => position === kept);
    return released.length;
  }

  clear(): void {
    for (const entry of this.#entries.splice(0)) entry.frame.close();
    this.#bytes = 0;
  }
}

/** Codecs with B-frames, which Safari outputs out of presentation order. */
function reordersOutput(codec: string): boolean {
  const family = codec.split(".")[0]?.toLowerCase();
  return ["avc1", "avc3", "hvc1", "hev1"].includes(family ?? "");
}

function videoFrameBytes(frame: VideoFrame): number {
  const width = Math.max(1, frame.codedWidth || frame.displayWidth || 1);
  const height = Math.max(1, frame.codedHeight || frame.displayHeight || 1);
  return width * height * 4;
}

function validatePositiveByteLimit(value: number, name: string): void {
  if (!Number.isSafeInteger(value) || value <= 0) {
    throw new RangeError(`${name} must be a positive safe integer`);
  }
}
import { TICKS_PER_SECOND } from "./generated/project-schema.js";
import { abortError, throwIfAborted } from "./abort.js";
import { MAX_BOXES_PER_LEVEL } from "./header-limits.js";
import { ActiveStopwatch, activeTimeout } from "./active-clock.js";
import { DecodeSlots } from "./decode-slots.js";
import { decoderStalled } from "./decoder-stall.js";
import {
  type ChromaSiting,
  chromaSitingForStream,
  needsFirstPacket,
  type ContainerCrop,
  type SampleAspect,
  type VideoHeaderBinding,
} from "./chroma-siting.js";
import {
  DecodeUnavailableError,
  decodeRefusalMessage,
  PlanarDecodeUnavailableError,
  shownAs,
} from "./hdr-frames.js";
import {
  PLACED_SLACK_TICKS,
  type PictureGrid,
  placeOnPictureGrid,
  storedUntilOnPictureGrid,
} from "./picture-grid.js";
import {
  decodeFailureOf,
  decodesKeyChunkAlone,
  isDecoderFailure,
  isDataFailure,
  withDecoderFallback,
} from "./decoder-fallback.js";
