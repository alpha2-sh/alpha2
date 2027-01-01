import { editList } from "alpha2/media";
import { TICKS_PER_SECOND } from "alpha2/project";
import { pictureSpanTicks, removedEncoderDelay } from "alpha2/mediabunny";
import { ADTS, EncodedPacketSink, MATROSKA, MP3, OGG, WEBM } from "mediabunny";
import { isRangeFile } from "./range-file.js";
import { isReadFailure, orUnstated } from "./read-failure.js";

const MAX_COUNTED_REMOTE_BYTES = 64 * 1024 * 1024;
const MP3_HEAD_BYTES = 128 * 1024;
const MP3_TAIL_BYTES = 160;
const MAX_OGG_PAGE_BYTES = 65_307;
// H.264 A.3.1 and HEVC A.4.2 allow 16 reordered frames.
const MAX_REORDERED_PACKETS = 17;

/**
 * @typedef {typeof import("alpha2/wasm")} EngineWasm
 * @typedef {Blob | import("../types.js").RangeFile} MediaFile
 * @typedef {{ readonly timestamp: number, readonly duration: number }} PacketTime
 */

/**
 * Loads the wasm module at `wasmUrl` when it is first asked for.
 * @param {string | URL} [wasmUrl]
 * @returns {() => Promise<EngineWasm>}
 */
export function engineLoader(wasmUrl) {
  return async () => (await import("./wasm.js")).loadEngineWasm(wasmUrl);
}

/**
 * Where the first picture or sound of `file` is and where its last one ends, in ticks, measured as
 * docs/media-facts.md says. `start` is null at 0 and below, and both are null when the end cannot be
 * measured. Rejects when the file could not be read. `input` reads `file`; `engine` loads the wasm
 * module, called only for a file with pictures or whose demuxer leaves the end open.
 * @param {import("mediabunny").Input} input
 * @param {MediaFile} file
 * @param {() => Promise<EngineWasm>} engine
 * @returns {Promise<{ start: number | null, end: number | null }>}
 */
export async function mediaSpanTicks(input, file, engine) {
  const unknown = { start: null, end: null };
  try {
    const tracks = (await input.getTracks()).filter(
      (track) => track.isVideoTrack() || track.isAudioTrack(),
    );
    const readable =
      !isRangeFile(file) || file.size <= MAX_COUNTED_REMOTE_BYTES;
    const format = await input.getFormat();
    const spans = await Promise.all(
      tracks.map(async (track) => {
        if (track.isVideoTrack()) return pictureSpan(track, file, engine);
        const end = await soundEnd(track, file, format, readable, engine);
        return end === null
          ? null
          : {
              start: ticks(await firstPresented(track, file)),
              end: ticks(end),
            };
      }),
    );
    if (spans.includes(null)) return unknown;
    const pictures = spans.filter((_, at) => tracks[at].isVideoTrack());
    const sound = spans.filter((_, at) => tracks[at].isAudioTrack());
    const end = fileEndTicks(latestEnd(pictures), latestEnd(sound));
    if (!(end > 0) || !Number.isSafeInteger(end)) return unknown;
    const start = Math.min(...spans.map((span) => span.start));
    return { start: start > 0 && start < end ? start : null, end };
  } catch (error) {
    if (isReadFailure(error)) throw error;
    return unknown;
  }
}

/** @param {number} seconds */
const ticks = (seconds) => Math.round(seconds * TICKS_PER_SECOND);

/** @param {readonly { end: number }[]} spans */
const latestEnd = (spans) => Math.max(...spans.map((span) => span.end));

/**
 * Sound that ends less than a millisecond after the last picture ends with it. Mirrors `file_end`
 * of `alpha2-host-media`.
 * @param {number} pictures
 * @param {number} sound
 */
export function fileEndTicks(pictures, sound) {
  const over = sound - pictures;
  return over > 0 && over < TICKS_PER_SECOND / 1_000
    ? pictures
    : Math.max(pictures, sound);
}

/**
 * @param {import("mediabunny").InputVideoTrack} track
 * @param {MediaFile} file
 * @param {() => Promise<EngineWasm>} engine
 */
async function pictureSpan(track, file, engine) {
  const last = await lastPresented(track, file, engine);
  if (last === null) return { start: Infinity, end: 0 };
  const first = await firstPresented(track, file);
  const span = await pictureSpanTicks(track, await engine(), first, last);
  return { start: Number(span.start), end: Number(span.end) };
}

/**
 * @param {import("mediabunny").InputAudioTrack} track
 * @param {MediaFile} file
 * @param {import("mediabunny").InputFormat} format
 * @param {boolean} readable
 * @param {() => Promise<EngineWasm>} engine
 */
async function soundEnd(track, file, format, readable, engine) {
  if (format === MP3) return mp3End(track, file, readable, engine);
  if (format === ADTS && !readable) return null;
  if (format === OGG) return oggEnd(track, file);
  const end = (await lastPresented(track, file, engine))?.end ?? 0;
  return format === MATROSKA || format === WEBM
    ? end - (await discardedAtEnd(track, file))
    : end;
}

/**
 * The seconds of padding the block group of the last packet states after it, which mediabunny leaves
 * out. mediabunny numbers a Matroska packet by the byte its data begins at.
 * @param {import("mediabunny").InputAudioTrack} track
 * @param {MediaFile} file
 */
async function discardedAtEnd(track, file) {
  const last = await lastPacket(track);
  if (last === null) return 0;
  const from = last.sequenceNumber + last.byteLength;
  const bytes = await bytesAt(file, from, Math.min(from + 64, file.size));
  // Matroska (RFC 9559, 5.1.3.5): a block group's children after its Block.
  const BLOCK_DURATION = 0x9b;
  const REFERENCE_BLOCK = 0xfb;
  const DISCARD_PADDING = 0x75a2;
  const ID_BYTES = new Map([
    [BLOCK_DURATION, 1],
    [REFERENCE_BLOCK, 1],
    [DISCARD_PADDING, 2],
  ]);
  for (let at = 0; at + 3 <= bytes.length;) {
    const id = ID_BYTES.has(bytes[at])
      ? bytes[at]
      : bytes[at] * 256 + bytes[at + 1];
    const idLength = ID_BYTES.get(id);
    const size = bytes[at + (idLength ?? 0)] - 0x80;
    const body = at + (idLength ?? 0) + 1;
    if (idLength === undefined || !(size > 0 && size <= 8)) return 0;
    if (id === DISCARD_PADDING) {
      const nanoseconds = bytes
        .subarray(body, body + size)
        .reduce((sum, byte) => sum * 256 + byte, 0);
      return body + size <= bytes.length && bytes[body] < 0x80
        ? nanoseconds / 1_000_000_000
        : 0;
    }
    at = body + size;
  }
  return 0;
}

/**
 * @param {import("mediabunny").InputTrack} track
 * @param {MediaFile} file
 */
async function firstPresented(track, file) {
  const first = await firstPacketStart(track, file);
  const list = await editsOf(track, file);
  return list ? Math.max(first, list.edits[0].start / list.timescale) : first;
}

/**
 * @param {import("mediabunny").InputTrack} track
 * @param {MediaFile} file
 */
function editsOf(track, file) {
  return editList(file, track.isVideoTrack() ? "vide" : "soun", track.number);
}

/**
 * @param {import("mediabunny").InputTrack} track
 * @param {MediaFile} file
 */
async function firstPacketStart(track, file) {
  const sink = new EncodedPacketSink(track);
  const options = { metadataOnly: true };
  let packet = await sink.getFirstPacket(options);
  if (packet === null) return Infinity;
  if (track.isAudioTrack()) {
    // mediabunny counts the packets of a first page that ends the stream back from the end of the
    // page, which can trim its last packet (RFC 7845, 4.4).
    const trimmed = (await track.input.getFormat()) === OGG;
    if (trimmed && packet.timestamp < packet.duration) return 0;
    return packet.timestamp + (await removedEncoderDelay(file, track));
  }
  let first = packet.timestamp;
  for (let read = 1; read < MAX_REORDERED_PACKETS; read += 1) {
    packet = await sink.getNextPacket(packet, options);
    if (packet === null) break;
    first = Math.min(first, packet.timestamp);
  }
  return first;
}

/**
 * @param {import("mediabunny").InputTrack} track
 * @returns {Promise<PacketTime | null>}
 */
function lastPacket(track) {
  return new EncodedPacketSink(track).getPacket(Infinity, {
    metadataOnly: true,
  });
}

/**
 * @param {import("mediabunny").InputTrack} track
 * @param {MediaFile} file
 * @param {() => Promise<EngineWasm>} engine
 */
async function lastPresented(track, file, engine) {
  const removed = track.isAudioTrack()
    ? await removedEncoderDelay(file, track)
    : 0;
  /** @param {PacketTime} packet */
  const shown = async ({ timestamp, duration }) => {
    const start = timestamp + removed;
    return duration > 0 || !track.isAudioTrack()
      ? { start, end: start + duration }
      : { start, end: start + (await lastPacketSeconds(track, engine)) };
  };
  const list = await editsOf(track, file);
  if (list === undefined) {
    const last = await lastPacket(track);
    return last && shown(last);
  }
  const { timescale, edits } = list;
  const firstOffset = edits[0].start - edits[0].mediaTime;
  const packets = new EncodedPacketSink(track);
  let latest = null;
  for (const { start, end, mediaTime } of edits) {
    // mediabunny places every packet by the first edit.
    const later = start - mediaTime - firstOffset;
    const last = await packets.getPacket(
      (end - 0.5 - later) / timescale - removed,
      { metadataOnly: true },
    );
    if (last === null) continue;
    const stored = await shown(last);
    const from = Math.max(stored.start + later / timescale, start / timescale);
    const until = Math.min(stored.end + later / timescale, end / timescale);
    if (from < until && until > (latest?.end ?? 0))
      latest = { start: from, end: until };
  }
  return latest;
}

/**
 * @param {import("mediabunny").InputAudioTrack} track
 * @param {() => Promise<EngineWasm>} engine
 */
async function lastPacketSeconds(track, engine) {
  const packet = await new EncodedPacketSink(track).getPacket(Infinity);
  const config = await orUnstated(track.getDecoderConfig());
  const { audioPacketSeconds } = await engine();
  const seconds = audioPacketSeconds(
    String(track.codec ?? track.internalCodecId),
    bytesOf(config?.description),
    track.sampleRate,
    track.numberOfChannels,
    packet?.data ?? new Uint8Array(),
  );
  return seconds ?? 0;
}

/**
 * @param {import("mediabunny").InputTrack} track
 * @param {MediaFile} file
 * @param {boolean} readable
 * @param {() => Promise<EngineWasm>} engine
 */
async function mp3End(track, file, readable, engine) {
  const start = await id3v2End(file);
  const { mp3PresentedEnd } = await engine();
  const head = await bytesAt(file, start, start + MP3_HEAD_BYTES);
  const tail = await bytesAt(file, Math.max(start, file.size - MP3_TAIL_BYTES));
  const end = (from, to) =>
    mp3PresentedEnd(head, tail, file.size - start, from, to) ?? null;
  const counted = end();
  if (counted !== null || !readable) return counted;
  const last = await lastPacket(track);
  if (last === null || !track.isAudioTrack()) return null;
  const from = last.timestamp + (await removedEncoderDelay(file, track));
  return end(from, from + last.duration);
}

/** @param {MediaFile} file */
async function id3v2End(file) {
  let end = 0;
  for (;;) {
    const head = await bytesAt(file, end, end + 10);
    if (head.length < 10 || String.fromCharCode(...head.slice(0, 3)) !== "ID3")
      return end;
    // ID3v2.4 3.1: a size of four 7-bit bytes, and a flag for a footer of ten more.
    const size = head.slice(6).reduce((sum, byte) => sum * 128 + byte, 0);
    end += 10 + size + (head[5] & 0x10 ? 10 : 0);
  }
}

/**
 * The last page of an Ogg stream states where its last packet stops (RFC 3533 section 6, RFC 7845
 * section 4), which mediabunny does not apply to the packet.
 * @param {import("mediabunny").InputTrack} track
 * @param {MediaFile} file
 */
async function oggEnd(track, file) {
  const tail = await bytesAt(
    file,
    Math.max(0, file.size - 2 * MAX_OGG_PAGE_BYTES),
  );
  const view = new DataView(tail.buffer, tail.byteOffset, tail.byteLength);
  const serial = await oggSerial(track, file);
  let granule = null;
  for (let at = 0; at + 27 <= tail.length; at += 1) {
    if (view.getUint32(at) !== 0x4f676753 || tail[at + 4] !== 0) continue;
    if (view.getUint32(at + 14, true) !== serial) continue;
    const position = view.getBigInt64(at + 6, true);
    if (position > 0n) granule = Number(position);
  }
  const last = await lastPacket(track);
  if (granule === null || !track.isAudioTrack() || last === null)
    return last && last.timestamp + last.duration;
  const config = await orUnstated(track.getDecoderConfig());
  const head = bytesOf(config?.description);
  const preSkip = track.codec === "opus" ? head[10] | (head[11] << 8) : 0;
  const rate = track.codec === "opus" ? 48_000 : track.sampleRate;
  return (granule - preSkip) / rate;
}

/**
 * The serial number of the stream mediabunny gives `track` for: it counts the Opus and Vorbis
 * streams, whose first pages all come before any other page (RFC 3533 section 4).
 * @param {import("mediabunny").InputTrack} track
 * @param {MediaFile} file
 */
async function oggSerial(track, file) {
  const FIRST_PAGE = 2;
  let left = track.number;
  for (let at = 0; ;) {
    const page = await bytesAt(file, at, at + 27 + 255 + 8);
    if (page.length < 27 || String.fromCharCode(...page.slice(0, 4)) !== "OggS")
      return null;
    if ((page[5] & FIRST_PAGE) === 0) return null;
    const body = 27 + page[26];
    const name = String.fromCharCode(...page.slice(body, body + 8));
    if (name === "OpusHead" || name.startsWith("\x01vorbis")) left -= 1;
    if (left === 0)
      return new DataView(page.buffer, page.byteOffset).getUint32(14, true);
    at += body + page.slice(27, body).reduce((sum, size) => sum + size, 0);
  }
}

/**
 * @param {MediaFile} file
 * @param {number} from
 * @param {number} [to]
 */
async function bytesAt(file, from, to = file.size) {
  return new Uint8Array(await file.slice(from, to).arrayBuffer());
}

/** @param {AllowSharedBufferSource | undefined} source */
function bytesOf(source) {
  if (source === undefined) return new Uint8Array();
  if (ArrayBuffer.isView(source))
    return new Uint8Array(source.buffer, source.byteOffset, source.byteLength);
  return new Uint8Array(source);
}
