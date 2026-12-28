// Evidence of an imported file's media, recorded in the project so any host can later tell whether
// media it finds is the same. Matching fingerprints is the engine's decision (`alpha2/assets`).
import { sha256Blob } from "alpha2/assets";
import {
  colorMetadataFromVideoColorSpace,
  sampleAspectForStream,
  visibleSizeForStream,
} from "alpha2/hdr-frames";
import { defaultAudioTrack, defaultVideoTrack } from "alpha2/mediabunny";
import { validFrameRate } from "alpha2/project";
import { ALL_FORMATS, EncodedPacketSink, Input } from "mediabunny";
import { engineLoader, mediaEndTicks } from "./media-end.js";
import { mediaSource } from "./range-file.js";
import { orUnstated } from "./read-failure.js";

/**
 * The fingerprint of `file` as media of `kind`. `size` is an image's decoded size; video and audio
 * are probed, and `audio` is the sound a trial decode gave. `engine` loads the wasm module for a
 * file whose length needs it. `hash` computes the content hash (`sha256Blob` on this thread by default); `null`
 * records none, so the file is not read whole.
 * @param {File} file
 * @param {string} kind
 * @param {{ signal?: AbortSignal, onProgress?: (bytes: number) => void, size?: { width: number, height: number }, audio?: SoundShape | null, engine?: () => Promise<import("./media-end.js").EngineWasm>, hash?: ((file: Blob, options: { signal?: AbortSignal, onProgress?: (bytes: number) => void }) => Promise<string>) | null }} [options]
 * @returns {Promise<import("alpha2/project").MediaFingerprint>}
 */
export async function fingerprintFile(file, kind, options = {}) {
  const hash = options.hash === undefined ? sha256Blob : options.hash;
  const fingerprint = {
    ...(hash === null
      ? {}
      : {
          content_sha256: await hash(file, {
            signal: options.signal,
            onProgress: options.onProgress,
          }),
        }),
    byte_length: file.size,
    modified_ms: file.lastModified,
  };
  if (kind === "image" && options.size)
    return {
      ...fingerprint,
      streams: {
        video: { width: options.size.width, height: options.size.height },
      },
    };
  if (kind !== "video" && kind !== "audio") return fingerprint;
  return { ...fingerprint, ...(await probeEvidence(file, options)) };
}

/** @typedef {{ channels: number, sample_rate: number }} SoundShape */

/**
 * What the demuxer sees: the shapes of the default tracks, duration and declared color. `audio` is
 * recorded in place of a header that leaves out its spectral band replication or parametric stereo.
 * Rejects when the file could not be read.
 * @param {import("./media-end.js").MediaFile} file
 * @param {{ audio?: SoundShape | null, engine?: () => Promise<import("./media-end.js").EngineWasm> }} [options]
 */
export async function probeEvidence(
  file,
  { audio: decoded = null, engine = engineLoader() } = {},
) {
  const input = new Input({
    source: mediaSource(file),
    formats: ALL_FORMATS,
  });
  try {
    const video = await defaultVideoTrack(input);
    const audio = await defaultAudioTrack(input);
    const streams = {};
    let color;
    if (video) {
      const rate = rationalRate(await orUnstated(presentedRate(video)));
      const shown = await displaySize(video);
      streams.video = {
        width: shown.width,
        height: shown.height,
        ...(rate ? { frame_rate: rate } : {}),
      };
      const space = await orUnstated(video.getColorSpace());
      if (
        space &&
        (space.primaries || space.transfer || space.matrix || space.fullRange)
      )
        color = colorMetadataFromVideoColorSpace(space);
    }
    if (audio) {
      const header = {
        channels: audio.numberOfChannels,
        sample_rate: audio.sampleRate,
      };
      streams.audio =
        decoded && decodesTo(header, decoded)
          ? { channels: decoded.channels, sample_rate: decoded.sample_rate }
          : header;
    }
    const duration_ticks = await mediaEndTicks(input, file, engine);
    return {
      ...(video || audio ? { streams } : {}),
      ...(duration_ticks === null ? {} : { duration_ticks }),
      ...(color ? { color } : {}),
    };
  } finally {
    input.dispose();
  }
}

/**
 * ISO/IEC 14496-3 4.6.18 and 8.6.4: band replication doubles a header's rate, parametric stereo
 * makes its one channel two.
 * @param {SoundShape} header
 * @param {SoundShape} decoded
 */
function decodesTo(header, decoded) {
  return (
    [1, 2].includes(decoded.sample_rate / header.sample_rate) &&
    (decoded.channels === header.channels ||
      (header.channels === 1 && decoded.channels === 2))
  );
}

/**
 * A video track's displayed size in square pixels, rotated as shown, as every host computes it: the
 * H.264 or HEVC parameter sets' crop applied, where the container may state the coded size.
 * The sample aspect ratio is the container's when it declares a non-square one, else the H.264 or
 * HEVC parameter sets' (FFmpeg's `av_guess_sample_aspect_ratio`); mediabunny reads only the
 * container's. The longer sample side grows, rounded to the nearest pixel, as in the engine's
 * `SampleAspectRatio::square_pixel_size`.
 * @param {import("mediabunny").InputVideoTrack} track
 * @returns {Promise<{ width: number, height: number }>}
 */
export async function displaySize(track) {
  const declared = await orUnstated(track.getPixelAspectRatio());
  const config = await orUnstated(track.getDecoderConfig());
  const description = config?.description ?? undefined;
  const first =
    description === undefined
      ? await orUnstated(new EncodedPacketSink(track).getFirstPacket())
      : null;
  const stream = /** @type {const} */ ([
    config?.codec ?? track.codec,
    description,
    first?.data,
  ]);
  const aspect =
    declared && declared.num !== declared.den
      ? declared
      : sampleAspectForStream(...stream);
  let { width, height } = visibleSizeForStream(...stream) ?? {
    width: track.codedWidth,
    height: track.codedHeight,
  };
  if (aspect && aspect.num > aspect.den)
    width = Math.floor(
      (width * aspect.num * 2 + aspect.den) / (2 * aspect.den),
    );
  else if (aspect && aspect.num < aspect.den)
    height = Math.floor(
      (height * aspect.den * 2 + aspect.num) / (2 * aspect.num),
    );
  return track.rotation % 180 === 0
    ? { width, height }
    : { width: height, height: width };
}

const RATE_FRAMES = 120;
const RATE_SPAN_SECONDS = 4;
const RATE_MATCH_TOLERANCE = 2.6e-4;

/**
 * The rate `track` presents its first frames at, from packet times only (durations differ between
 * demuxers). Past {@link RATE_FRAMES} packets spanning {@link RATE_SPAN_SECONDS}, packets run up to
 * the first presented after every one taken, so reordered frames stay in the span. `null` with
 * fewer than two frames or no span. Mirrors the engine's `alpha2_assets::FrameRateEvidence`
 * (checked by `tests/cases/media-evidence-corpus.json`); declared rates differ between hosts.
 * @param {import("mediabunny").InputVideoTrack} track
 * @returns {Promise<number | null>}
 */
async function presentedRate(track) {
  let count = 0;
  let first = Infinity;
  let last = -Infinity;
  for await (const packet of new EncodedPacketSink(track).packets(
    undefined,
    undefined,
    { metadataOnly: true },
  )) {
    const time = packet.timestamp;
    if (!Number.isFinite(time)) continue;
    if (
      count >= RATE_FRAMES &&
      last - first >= RATE_SPAN_SECONDS &&
      time > last
    )
      break;
    first = Math.min(first, time);
    last = Math.max(last, time);
    count += 1;
  }
  return count >= 2 && last > first ? (count - 1) / (last - first) : null;
}

/**
 * A measured frame rate as a declared rational: NTSC and whole rates within a relative 2.6e-4,
 * others to a thousandth (mirrors the engine's `alpha2_assets::rational_rate`). `null` when no
 * project rate fits (too slow to round to a frame, or a frame shorter than a tick from broken
 * timestamps), so the fingerprint records no rate rather than one the engine refuses.
 */
export function rationalRate(rate) {
  if (!Number.isFinite(rate) || rate <= 0) return null;
  const matches = (candidate) =>
    Math.abs(rate / candidate - 1) < RATE_MATCH_TOLERANCE;
  for (const base of [24, 30, 48, 60, 120]) {
    if (matches((base * 1000) / 1001)) return { num: base * 1000, den: 1001 };
  }
  const rounded = Math.round(rate);
  const rational =
    rounded > 0 && matches(rounded)
      ? { num: rounded, den: 1 }
      : { num: Math.round(rate * 1000), den: 1000 };
  return validFrameRate(rational) ? rational : null;
}
