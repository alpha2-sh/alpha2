import { TICKS_PER_SECOND } from "alpha2/project";
import { ADTS, EncodedPacketSink, MP3, OGG } from "mediabunny";
import { isRangeFile } from "./range-file.js";
import { isReadFailure, orUnstated } from "./read-failure.js";

const MAX_COUNTED_REMOTE_BYTES = 64 * 1024 * 1024;
const MP3_HEAD_BYTES = 128 * 1024;
const MP3_TAIL_BYTES = 160;
const MAX_OGG_PAGE_BYTES = 65_307;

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
 * Where the last presented packet of `file` ends, in ticks, measured as docs/media-facts.md says;
 * null when it cannot be measured. Rejects when the file could not be read. `input` reads `file`;
 * `engine` loads the wasm module, called only for a file whose demuxer leaves the end open.
 * @param {import("mediabunny").Input} input
 * @param {MediaFile} file
 * @param {() => Promise<EngineWasm>} engine
 * @returns {Promise<number | null>}
 */
export async function mediaEndTicks(input, file, engine) {
  try {
    const tracks = (await input.getTracks()).filter(
      (track) => track.isVideoTrack() || track.isAudioTrack(),
    );
    const readable =
      !isRangeFile(file) || file.size <= MAX_COUNTED_REMOTE_BYTES;
    const format = await input.getFormat();
    const ends = await Promise.all(
      tracks.map((track) => {
        if (format === MP3) return mp3End(track, file, readable, engine);
        if (format === ADTS && !readable) return null;
        if (format === OGG) return oggEnd(track, file);
        return lastPacketEnd(track, engine);
      }),
    );
    if (ends.some((end) => end === null)) return null;
    const ticks = Math.round(Math.max(...ends) * TICKS_PER_SECOND);
    return ticks > 0 && Number.isSafeInteger(ticks) ? ticks : null;
  } catch (error) {
    if (isReadFailure(error)) throw error;
    return null;
  }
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
 * @param {() => Promise<EngineWasm>} engine
 */
async function lastPacketEnd(track, engine) {
  const last = await lastPacket(track);
  if (last === null) return 0;
  const packet = await new EncodedPacketSink(track).getPacket(Infinity);
  if (packet === null) return cutTrackEnd(track);
  if (last.duration > 0 || !track.isAudioTrack())
    return last.timestamp + last.duration;
  const config = await orUnstated(track.getDecoderConfig());
  const { audioPacketSeconds } = await engine();
  const seconds = audioPacketSeconds(
    String(track.codec ?? track.internalCodecId),
    bytesOf(config?.description),
    track.sampleRate,
    track.numberOfChannels,
    packet.data,
  );
  return last.timestamp + (seconds ?? 0);
}

/**
 * Where a track ends whose index lists packets the file does not hold: after the packets before
 * the first missing one in decode order.
 * @param {import("mediabunny").InputTrack} track
 */
async function cutTrackEnd(track) {
  const sink = new EncodedPacketSink(track);
  const listed = [];
  let packet = await sink.getFirstPacket({ metadataOnly: true });
  while (packet !== null) {
    listed.push(packet);
    packet = await sink.getNextPacket(packet, { metadataOnly: true });
  }
  let held = 0;
  let missing = listed.length;
  while (held < missing) {
    const middle = Math.floor((held + missing) / 2);
    if ((await sink.getPacket(listed[middle].timestamp)) === null)
      missing = middle;
    else held = middle + 1;
  }
  return listed
    .slice(0, held)
    .reduce((end, each) => Math.max(end, each.timestamp + each.duration), 0);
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
  return last && end(last.timestamp, last.timestamp + last.duration);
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
  let granule = null;
  for (let at = 0; at + 27 <= tail.length; at += 1) {
    if (view.getUint32(at) !== 0x4f676753 || tail[at + 4] !== 0) continue;
    if (view.getUint32(at + 14, true) !== track.id) continue;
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
