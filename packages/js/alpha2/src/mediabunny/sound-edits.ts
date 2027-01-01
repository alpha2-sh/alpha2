import type { AudioSample, InputAudioTrack } from "mediabunny";
import type { MediabunnyInput } from "../audio-binding.js";
import { editList } from "../media.js";
import { removedEncoderDelay } from "./shared.js";

/** One range of a track's sound and where it plays, in seconds of the times mediabunny gives. */
export interface SoundEdit {
  readonly startSeconds: number;
  readonly endSeconds: number;
  /** How much later the edit plays its packets than mediabunny, which places all by the first. */
  readonly laterSeconds: number;
}

/**
 * The edits of `track` of `resource` for `AudioTrackSink`, in the order they play. None for a track
 * with fewer than two, which mediabunny places itself.
 */
export async function readSoundEdits(
  resource: MediabunnyInput,
  track: InputAudioTrack,
): Promise<readonly SoundEdit[]> {
  const edits = await everySoundEdit(resource, track);
  return edits.length < 2 ? [] : edits;
}

/** The edits of `track`, also when it has only one; none without an edit list. */
export async function everySoundEdit(
  resource: MediabunnyInput,
  track: InputAudioTrack,
): Promise<readonly SoundEdit[]> {
  const list = await editList(resource, "soun", track.number);
  if (list === undefined) return [];
  const { timescale, edits } = list;
  const removed = await removedEncoderDelay(resource, track);
  const firstOffset = edits[0].start - edits[0].mediaTime;
  return edits
    .filter(({ start, end }) => start < end)
    .map(({ start, end, mediaTime }) => ({
      startSeconds: start / timescale - removed,
      endSeconds: end / timescale - removed,
      laterSeconds: (start - mediaTime - firstOffset) / timescale,
    }));
}

export function cutToEdit(
  sample: AudioSample,
  { startSeconds, endSeconds, laterSeconds }: SoundEdit,
): AudioSample | undefined {
  const { sampleRate: rate, numberOfFrames } = sample;
  const at = Math.round((sample.timestamp + laterSeconds) * rate);
  const from = Math.max(0, Math.round(startSeconds * rate) - at);
  const to = Math.min(numberOfFrames, Math.round(endSeconds * rate) - at);
  if (from === 0 && to === numberOfFrames) {
    sample.setTimestamp(at / rate);
    return sample;
  }
  const part = from < to ? sample.trim(from, to) : undefined;
  sample.close();
  part?.setTimestamp((at + from) / rate);
  return part;
}
