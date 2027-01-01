import {
  AudioSampleSource,
  EncodedPacketSink,
  MP4,
  QTFF,
  Quality,
  canEncodeAudio,
} from "mediabunny";
import {
  AudioTrackSink,
  SoundEnd,
  everySoundEdit,
  removedEncoderDelay,
} from "alpha2/mediabunny";

const MAX_AHEAD_SECONDS = 1;
const LONGEST_AAC_PACKET = 2048;

/**
 * @typedef {import("mediabunny").InputAudioTrack} AudioTrack
 * @typedef {{
 *   readonly track: AudioTrack,
 *   readonly edits: readonly import("alpha2/mediabunny").SoundEdit[],
 * }} Sound
 * @typedef {{ readonly sounds: readonly Sound[], readonly copied: boolean }} ProxySound
 */

/**
 * How `tracks` of `input`, which reads `file`, go into a proxy: all as they are, or all decoded, so
 * that they keep their order. `decoded` decodes them in any case, for a conversion that ends at
 * another time than they do.
 * @param {import("mediabunny").Input} input
 * @param {import("./media-end.js").MediaFile} file
 * @param {readonly AudioTrack[]} tracks
 * @param {boolean} decoded
 * @returns {Promise<ProxySound>}
 */
export async function proxySound(input, file, tracks, decoded) {
  const format = await input.getFormat();
  const sounds = await Promise.all(
    tracks.map(async (track) => ({
      track,
      edits: await editsToApply(file, track),
    })),
  );
  return {
    sounds,
    copied: sounds.every(
      ({ track, edits }) =>
        !decoded &&
        track.codec === "aac" &&
        edits.length === 0 &&
        (format === MP4 || format === QTFF),
    ),
  };
}

/**
 * The edits of `track` that mediabunny does not apply: all of several, and one that ends before the
 * sound does by more than its padding.
 * @param {import("./media-end.js").MediaFile} file
 * @param {AudioTrack} track
 * @returns {Promise<readonly import("alpha2/mediabunny").SoundEdit[]>}
 */
async function editsToApply(file, track) {
  const edits = await everySoundEdit(file, track);
  if (edits.length !== 1) return edits;
  const last = await new EncodedPacketSink(track).getPacket(Infinity, {
    metadataOnly: true,
  });
  const padding = LONGEST_AAC_PACKET / track.sampleRate;
  return last !== null && last.timestamp > edits[0].endSeconds + padding
    ? edits
    : [];
}

/**
 * Whether this browser can put every track of `sound` into a proxy.
 * @param {ProxySound} sound
 */
export async function canConvert({ sounds, copied }) {
  if (copied) return true;
  const decoded = await Promise.all(
    sounds.map(({ track }) => track.canDecode().catch(() => false)),
  );
  return decoded.every(Boolean);
}

/** Says that a track other than the one played by default could not be converted. */
export class LostSoundError extends Error {
  name = "LostSoundError";
}

/**
 * Runs the composable `conversion` into `output` together with `sounds`, decoded at the times of
 * their packets, which mediabunny's own conversion moves together after a pause. `heard` is the
 * track played by default; another one that fails rejects with {@link LostSoundError}.
 * @param {{
 *   readonly conversion: import("mediabunny").Conversion,
 *   readonly output: import("mediabunny").Output,
 *   readonly file: import("./media-end.js").MediaFile,
 *   readonly sounds: readonly Sound[],
 *   readonly heard: AudioTrack | null,
 *   readonly engine: import("./media-end.js").EngineWasm,
 *   readonly onProgress: (fraction: number) => void,
 * }} options
 */
export async function withDecodedSound({
  conversion,
  output,
  file,
  sounds,
  heard,
  engine,
  onProgress,
}) {
  let stopped = false;
  const tracks = [
    ...conversion.utilizedTracks,
    ...sounds.map(({ track }) => track),
  ];
  const duration = Math.max(...(await Promise.all(tracks.map(durationOf))));
  /** @type {Map<object, number>} */
  const reached = new Map([conversion, ...sounds].map((part) => [part, 0]));
  let letOn = () => {};
  /** @type {(part: object, seconds: number) => void} */
  const reach = (part, seconds) => {
    if (seconds === Infinity) reached.delete(part);
    else reached.set(part, seconds);
    letOn();
    onProgress(
      Math.min(1, Math.max(0, Math.min(...reached.values()) / duration)),
    );
  };
  const pumps = await Promise.all(
    sounds.map(async (sound) => {
      const { track, edits } = sound;
      const { numberOfChannels, sampleRate } = track;
      // AAC keeps any sample rate, else PCM; Opus would resample and the engine would refuse the
      // proxy.
      const encodesAac = await canEncodeAudio("aac", {
        numberOfChannels,
        sampleRate,
      }).catch(() => false);
      const soundEnd = new SoundEnd();
      const source = new AudioSampleSource({
        codec: encodesAac ? "aac" : "pcm-s16",
        quality: new Quality("high"),
        onEncodedPacket: (packet) => soundEnd.cut(packet),
      });
      const removed = await removedEncoderDelay(file, track);
      const pump = async () => {
        const sink = new AudioTrackSink(track, engine, edits);
        for await (const decoded of sink.samples(-removed)) {
          const sample = fromZero(decoded, removed);
          if (sample === null) continue;
          const end = sample.timestamp + sample.duration;
          try {
            while (
              !stopped &&
              end - (reached.get(conversion) ?? Infinity) > MAX_AHEAD_SECONDS
            )
              await new Promise((resolve) => {
                const before = letOn;
                letOn = () => {
                  before();
                  resolve(undefined);
                };
              });
            if (stopped) return;
            soundEnd.written(end, sampleRate);
            await source.add(sample);
          } finally {
            sample.close();
          }
          reach(sound, end);
        }
        soundEnd.complete();
        source.close();
        reach(sound, Infinity);
      };
      const language = await track.getLanguageCode();
      const metadata = {
        // mediabunny refuses any other form.
        languageCode: /^[a-z]{3}$/.test(language) ? language : undefined,
        name: (await track.getName()) ?? undefined,
        disposition: await track.getDisposition(),
      };
      return { track, source, metadata, pump };
    }),
  );
  for (const { source, metadata } of pumps)
    output.addAudioTrack(source, metadata);
  const cancel = async () => {
    if (stopped) return;
    stopped = true;
    letOn();
    await Promise.allSettled([conversion.cancel(), output.cancel()]);
  };
  const execute = async () => {
    try {
      await output.start();
      conversion.onProgress = (_, seconds) => reach(conversion, seconds);
      await Promise.all([
        conversion.execute().then(() => reach(conversion, Infinity)),
        ...pumps.map(({ track, pump }) =>
          pump().catch((cause) => {
            throw track === heard || stopped
              ? cause
              : new LostSoundError(String(cause), { cause });
          }),
        ),
      ]);
      await output.finalize();
    } catch (error) {
      void cancel();
      throw error;
    }
  };
  return { execute, cancel };
}

/** @param {import("mediabunny").InputTrack} track */
async function durationOf(track) {
  return (
    (await track.getDurationFromMetadata()) ?? (await track.computeDuration())
  );
}

/**
 * @param {import("mediabunny").AudioSample} sample
 * @param {number} later
 */
function fromZero(sample, later) {
  const start = sample.timestamp + later;
  const before = Math.max(0, Math.round(-start * sample.sampleRate));
  if (before === 0) {
    sample.setTimestamp(Math.max(0, start));
    return sample;
  }
  const rest = before < sample.numberOfFrames ? sample.trim(before) : null;
  sample.close();
  rest?.setTimestamp(0);
  return rest;
}
