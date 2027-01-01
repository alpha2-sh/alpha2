// Evidence of an imported file's media, recorded in the project so any host can later tell whether
// media it finds is the same. Matching fingerprints is the engine's decision (`alpha2/assets`).
import { sha256Blob } from "alpha2/assets";
import {
  colorMetadataFromVideoColorSpace,
  squarePixelSize,
} from "alpha2/hdr-frames";
import {
  INPUT_FORMATS,
  defaultAudioTrack,
  defaultVideoTrack,
  streamCrop,
  streamSampleAspect,
  streamSound,
  streamVisibleSize,
} from "alpha2/mediabunny";
import { EncodedPacketSink, Input } from "mediabunny";
import { engineLoader, mediaSpanTicks } from "./media-end.js";
import { mediaSource } from "./range-file.js";
import { orUnstated } from "./read-failure.js";

/**
 * The fingerprint of `file` as media of `kind`. `size` is an image's decoded size; video and audio
 * are probed, and `audio` is the sound a trial decode gave. `engine` loads the wasm module, which
 * video and some files' lengths need. `hash` computes the content hash (`sha256Blob` on this thread by default); `null`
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

/** @typedef {import("./sound-shape.js").SoundShape} SoundShape */

/**
 * What the demuxer sees: the shapes of the default tracks, start, duration and declared color. `audio` is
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
    formats: INPUT_FORMATS,
  });
  try {
    const video = await defaultVideoTrack(input);
    const audio = await defaultAudioTrack(input);
    const streams = {};
    let color;
    if (video) {
      const binding = await engine();
      const rate = await orUnstated(measuredRate(video, binding));
      const shown = await displaySize(file, video, binding);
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
      const sound = await streamSound(
        audio,
        new EncodedPacketSink(audio),
        await engine(),
        orUnstated,
      );
      const header = {
        channels: sound.channels,
        sample_rate: sound.sampleRate,
      };
      streams.audio =
        decoded && decodesTo(header, decoded)
          ? { channels: decoded.channels, sample_rate: decoded.sample_rate }
          : header;
    }
    const { start, end } = await mediaSpanTicks(input, file, engine);
    return {
      streams,
      ...(end === null ? {} : { duration_ticks: end }),
      ...(start === null ? {} : { start_ticks: start }),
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
 * A video track's displayed size in square pixels, rotated as shown, as every host computes it
 * ({@link streamVisibleSize}, {@link streamSampleAspect}). Rejects when the file could not be read.
 * @param {import("./media-end.js").MediaFile} file
 * @param {import("mediabunny").InputVideoTrack} track
 * @param {import("alpha2/mediabunny").VideoHeaderBinding} binding
 * @returns {Promise<{ width: number, height: number }>}
 */
export async function displaySize(file, track, binding) {
  const packets = new EncodedPacketSink(track);
  const crop = await streamCrop(file, track, binding, orUnstated);
  const visible = await streamVisibleSize(
    track,
    packets,
    binding,
    crop,
    orUnstated,
  );
  const { width, height } = squarePixelSize(
    visible.width,
    visible.height,
    await streamSampleAspect(track, packets, binding, crop, orUnstated),
  );
  return track.rotation % 180 === 0
    ? { width, height }
    : { width: height, height: width };
}

/**
 * The rate `track` presents its first frames at, as the engine's `FrameRateMeter` measures it from
 * packet times; declared rates differ between demuxers. `null` when the times give none.
 * @param {import("mediabunny").InputVideoTrack} track
 * @param {import("./media-end.js").EngineWasm} binding
 * @returns {Promise<import("alpha2/project").FrameRate | null>}
 */
async function measuredRate(track, binding) {
  const meter = new binding.FrameRateMeter();
  try {
    for await (const packet of new EncodedPacketSink(track).packets(
      undefined,
      undefined,
      { metadataOnly: true },
    ))
      if (!meter.push(packet.timestamp)) break;
    return JSON.parse(meter.rate() ?? "null");
  } finally {
    meter.free();
  }
}
