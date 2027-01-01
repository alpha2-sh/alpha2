import {
  AudioSampleSink,
  EncodedPacketSink,
  Input,
  type InputAudioTrack,
  type InputVideoTrack,
  type Source,
  VideoSampleSink,
} from "mediabunny";
import { INPUT_FORMATS } from "./input-formats.js";
import { withinActiveTime } from "../active-clock.js";
import type { AudioStreamFacts } from "../assets.js";
import {
  type AudioLayoutBinding,
  readAudioSpeakers,
  speakersWithLfe,
} from "../audio-layout.js";
import {
  type ChromaSiting,
  chromaSitingForStream,
  type ContainerCrop,
  needsFirstPacket,
  type PictureSize,
  type SampleAspect,
  sampleAspectForStream,
  type VideoHeaderBinding,
  visiblePartForStream,
  type VisiblePart,
} from "../chroma-siting.js";
import type { ColorMetadata } from "../generated/project-schema.js";
import {
  colorMetadataFromVideoColorSpace,
  DecodeUnavailableError,
  decodeRefusalMessage,
  isPlanarVideoFrame,
  needsPlanes,
  PlanarDecodeUnavailableError,
  type TrackDecodeFacts,
  withinCrop,
} from "../hdr-frames.js";
import {
  type AudioSpeaker,
  isRangeReader,
  audioSettingsChange,
  readContainerCrop,
  videoSettingsChange,
} from "../media.js";
import { mediaSource } from "../media-source.js";
import {
  bufferBytes,
  byteLength,
  byteReader,
  defaultAudioTrack,
  defaultVideoTrack,
  type MediabunnyInput,
} from "./shared.js";

const DEFAULT_PROBE_TIMEOUT_MS = 5_000;
const AUDIO_TRIAL_DECODE_MS = 2_000;

/** -80 dBFS. */
const SILENT_PLANE_RMS = 1e-4;

type StreamHeader = readonly [
  codec: string | null,
  description: AllowSharedBufferSource | undefined,
  firstPacket: Uint8Array | undefined,
];

/** What a read of a track's header settles to: null for what the file does not state. */
export type HeaderRead = <T>(reading: Promise<T>) => Promise<T | null>;

const nullOnFailure: HeaderRead = (reading) => reading.catch(() => null);

async function streamHeader(
  track: InputVideoTrack,
  packets: EncodedPacketSink,
  binding: VideoHeaderBinding,
  read = nullOnFailure,
): Promise<StreamHeader> {
  const config = await read(track.getDecoderConfig());
  const description = config?.description ?? undefined;
  const codec = config?.codec ?? track.codec;
  const first = needsFirstPacket(binding, codec, description)
    ? await read(packets.getFirstPacket())
    : null;
  return [codec, description, first?.data];
}

export async function streamChromaSiting(
  track: InputVideoTrack,
  packets: EncodedPacketSink,
  binding: VideoHeaderBinding,
): Promise<ChromaSiting> {
  return chromaSitingForStream(
    binding,
    ...(await streamHeader(track, packets, binding)),
  );
}

/**
 * What the container of `track` crops of its pictures, which mediabunny leaves in them, `undefined`
 * for nothing. A `read` that rejects makes a failed read an error, where the default takes it as not
 * stated.
 */
export async function streamCrop(
  resource: MediabunnyInput,
  track: InputVideoTrack,
  binding: VideoHeaderBinding,
  read = nullOnFailure,
): Promise<ContainerCrop | undefined> {
  return (await read(readContainerCrop(resource, track, binding))) ?? undefined;
}

/**
 * The shape of `track`'s samples, `undefined` for square ones: the container's ratio when it
 * declares a non-square one, else the H.264 or HEVC parameter sets' (FFmpeg's
 * `av_guess_sample_aspect_ratio`), since mediabunny reads only the container's. `crop` and `read`
 * are those of {@link streamCrop}.
 */
export async function streamSampleAspect(
  track: InputVideoTrack,
  packets: EncodedPacketSink,
  binding: VideoHeaderBinding,
  crop: ContainerCrop | undefined,
  read = nullOnFailure,
): Promise<SampleAspect | undefined> {
  const declared =
    crop?.sampleAspect ?? (await read(track.getPixelAspectRatio()));
  if (declared && declared.num !== declared.den) return declared;
  return sampleAspectForStream(
    binding,
    ...(await streamHeader(track, packets, binding, read)),
  );
}

/**
 * What the H.264 or HEVC parameter sets of `track` leave of its coded pictures, `undefined` when
 * they do not say. `read` is that of {@link streamCrop}.
 */
export async function streamVisiblePart(
  track: InputVideoTrack,
  packets: EncodedPacketSink,
  binding: VideoHeaderBinding,
  read = nullOnFailure,
): Promise<VisiblePart | undefined> {
  return visiblePartForStream(
    binding,
    ...(await streamHeader(track, packets, binding, read)),
  );
}

/**
 * How to decode `track`: in software where its stream hides columns at the left and the browser
 * can, else as `asked`. VideoToolbox decodes such a stream as if only its right were cropped, and
 * nothing in the frame says so.
 */
export async function accelerationFor<
  T extends HardwareAcceleration | undefined,
>(
  track: InputVideoTrack,
  visible: VisiblePart | undefined,
  asked: T,
): Promise<T | "prefer-software"> {
  if (!visible?.left || typeof VideoDecoder === "undefined") return asked;
  const config = await track.getDecoderConfig();
  if (config === null) return asked;
  const hardwareAcceleration = "prefer-software";
  const { supported } = await VideoDecoder.isConfigSupported({
    ...config,
    hardwareAcceleration,
  });
  return supported === true ? hardwareAcceleration : asked;
}

/**
 * The size of `track`'s picture before its rotation: less the crop its H.264 or HEVC parameter sets
 * declare, where mediabunny may state the coded size, and less the container's `crop`. `crop` and
 * `read` are those of {@link streamCrop}.
 */
export async function streamVisibleSize(
  track: InputVideoTrack,
  packets: EncodedPacketSink,
  binding: VideoHeaderBinding,
  crop: ContainerCrop | undefined,
  read = nullOnFailure,
): Promise<PictureSize> {
  return withinCrop(
    (await streamVisiblePart(track, packets, binding, read)) ?? {
      width: track.codedWidth,
      height: track.codedHeight,
    },
    crop,
  );
}

function codecBitDepth(codec: string | null): number | undefined {
  if (codec === null) return undefined;
  const parts = codec.split(".");
  const family = parts[0]?.toLowerCase();
  if (family === "av01" || family === "vp09") {
    const depth = Number(parts[3]?.replace(/\D/g, ""));
    return Number.isInteger(depth) && depth > 0 ? depth : undefined;
  }
  if (family === "hvc1" || family === "hev1")
    return parts[1]?.replace(/\D/g, "") === "2" ? 10 : 8;
  if (family === "avc1" || family === "avc3") {
    const profile = Number.parseInt(parts[1]?.slice(0, 2) ?? "", 16);
    return profile === 110 || profile === 122 || profile === 244 ? 10 : 8;
  }
  return undefined;
}

/** The facts a refusal message names ({@link decodeRefusalMessage}), with `extra` over them. */
export async function videoTrackFacts(
  track: InputVideoTrack,
  extra: Partial<TrackDecodeFacts> = {},
): Promise<TrackDecodeFacts> {
  const codec =
    (await track.getCodecParameterString().catch(() => null)) ??
    track.codec ??
    null;
  const space = await track.getColorSpace().catch(() => undefined);
  const bitDepth = codecBitDepth(codec);
  return {
    kind: "video",
    codec,
    ...(bitDepth === undefined ? {} : { bitDepth }),
    transfer: space?.transfer ?? null,
    ...extra,
  };
}

/**
 * The facts a refusal names when no browser decoder reads `track` of `resource` from start to end:
 * this browser lacks the codec, or the track's coding settings change partway. `undefined` when
 * the track can be decoded.
 */
export async function videoDecodeRefusal(
  resource: MediabunnyInput,
  track: InputVideoTrack,
): Promise<TrackDecodeFacts | undefined> {
  if (await videoSettingsChange(resource, track.number))
    return videoTrackFacts(track, { changesSettings: true });
  return (await track.canDecode()) ? undefined : videoTrackFacts(track);
}

/** Rejects after `timeoutMs` of active time; a late value from `work` goes to `onLate`. */
async function withinProbeTime<T>(
  work: Promise<T>,
  timeoutMs: number,
  what: string,
  onLate: (value: T) => void,
): Promise<T> {
  let timedOut = false;
  work.then(
    (value) => {
      if (timedOut) onLate(value);
    },
    () => {},
  );
  return withinActiveTime(work, timeoutMs, () => {
    timedOut = true;
    return new Error(`${what} did not answer within ${timeoutMs} ms`);
  });
}

async function firstFramePlanes(
  track: InputVideoTrack,
  hardwareAcceleration: "no-preference" | "prefer-software",
  timeoutMs: number,
): Promise<{ planar: boolean; format: VideoPixelFormat | null }> {
  const first = await new EncodedPacketSink(track).getFirstPacket({
    metadataOnly: true,
  });
  if (first === null) throw new Error("the video track has no packets");
  const sink = new VideoSampleSink(track, { hardwareAcceleration });
  const sample = await withinProbeTime(
    sink.getSample(first.timestamp),
    timeoutMs,
    "the video decoder",
    (late) => late?.close(),
  );
  if (sample === null) throw new Error("the video decoder gave no frame");
  try {
    const frame = sample.toVideoFrame();
    try {
      let planar = isPlanarVideoFrame(frame);
      if (planar) {
        try {
          frame.allocationSize();
        } catch {
          planar = false;
        }
      }
      return { planar, format: frame.format };
    } finally {
      frame.close();
    }
  } finally {
    sample.close();
  }
}

/**
 * Whether this browser hands `resource`'s video over as planes the engine reads, for sources that
 * need them (HDR, or a `declared` color). Resolves `"not-required"`, `"decoder"`, or `"software"`
 * when only a software decoder gives planar frames. Each decode waits at most `timeoutMs`
 * (default 5000). Rejects with {@link PlanarDecodeUnavailableError} when no readable frames
 * decode, and with {@link DecodeUnavailableError} when there is no video track.
 */
export async function probePlanarDecode(
  resource: MediabunnyInput,
  options: { declared: ColorMetadata | null; timeoutMs?: number },
): Promise<{ planes: "not-required" | "decoder" | "software" }> {
  const timeoutMs = options.timeoutMs ?? DEFAULT_PROBE_TIMEOUT_MS;
  const name =
    resource instanceof File || isRangeReader(resource)
      ? (resource.name ?? "the video")
      : "the video";
  const source: Source = mediaSource(resource);
  const input = new Input({ source, formats: INPUT_FORMATS });
  try {
    const track = await defaultVideoTrack(input);
    if (track === null) {
      const facts: TrackDecodeFacts = { kind: "video", codec: null };
      throw new DecodeUnavailableError(`${name} has no video track`, facts);
    }
    const facts = await videoTrackFacts(track);
    const hdr = facts.transfer === "pq" || facts.transfer === "hlg";
    const space = await track.getColorSpace().catch(() => undefined);
    if (
      !hdr &&
      !needsPlanes(
        options.declared ?? colorMetadataFromVideoColorSpace(space),
        space,
        options.declared,
      )
    )
      return { planes: "not-required" };
    const undecodable = await videoDecodeRefusal(resource, track);
    if (undecodable !== undefined)
      throw new PlanarDecodeUnavailableError(
        decodeRefusalMessage(name, undecodable),
        undecodable,
      );
    let decoded: { planar: boolean; format: VideoPixelFormat | null };
    try {
      decoded = await firstFramePlanes(track, "no-preference", timeoutMs);
    } catch (cause) {
      const refused = {
        ...facts,
        browserError: cause instanceof Error ? cause.message : String(cause),
      };
      throw new PlanarDecodeUnavailableError(
        decodeRefusalMessage(name, refused),
        refused,
        { cause },
      );
    }
    if (decoded.planar) return { planes: "decoder" };
    const config = await track.getDecoderConfig();
    const software =
      typeof VideoDecoder !== "undefined" &&
      config !== null &&
      (
        await VideoDecoder.isConfigSupported({
          ...config,
          hardwareAcceleration: "prefer-software",
        })
      ).supported === true;
    if (software) {
      const again = await firstFramePlanes(
        track,
        "prefer-software",
        timeoutMs,
      ).catch(() => undefined);
      if (again?.planar === true) return { planes: "software" };
    }
    const refused: TrackDecodeFacts = {
      ...facts,
      frameFormat: decoded.format,
      softwareDecoder: software ? "opaque" : "none",
    };
    throw new PlanarDecodeUnavailableError(
      decodeRefusalMessage(name, refused),
      refused,
    );
  } finally {
    input.dispose();
  }
}

export interface AudioTrialDecode {
  readonly channels: number;
  readonly sampleRate: number;
  readonly planeRms: readonly number[];
}

/** An audio track this browser decodes, as measured by a trial decode. */
export interface DecodableAudioTrack {
  readonly channels: number;
  readonly sampleRate: number;
  readonly speakers: AudioSpeaker[] | null;
  /** The decoder delivers one silent plane more than declared (an added LFE). */
  readonly addedLfe: boolean;
  readonly trial: AudioTrialDecode;
}

/** Resolves to null for a track with no packet; rejects on decoder error or timeout. */
async function trialAudioDecode(
  track: InputAudioTrack,
): Promise<AudioTrialDecode | null> {
  const samples = new AudioSampleSink(track).samples();
  let settled = false;
  try {
    const first = await withinActiveTime(
      samples.next(),
      AUDIO_TRIAL_DECODE_MS,
      () =>
        new DOMException(
          `the audio decoder gave nothing within ${AUDIO_TRIAL_DECODE_MS / 1000} s`,
          "TimeoutError",
        ),
    );
    settled = true;
    if (first.done === true) return null;
    const sample = first.value;
    try {
      const plane = new Float32Array(sample.numberOfFrames);
      const planeRms = Array.from(
        { length: sample.numberOfChannels },
        (_, index) => {
          sample.copyTo(plane, { planeIndex: index, format: "f32-planar" });
          let sum = 0;
          for (const value of plane) sum += value * value;
          return Math.sqrt(sum / Math.max(1, plane.length));
        },
      );
      return {
        channels: sample.numberOfChannels,
        sampleRate: sample.sampleRate,
        planeRms,
      };
    } finally {
      sample.close();
    }
  } finally {
    // A decoder that never answered may never let the iterator end; leave it to input disposal.
    if (settled) await samples.return(undefined);
    else void samples.return(undefined).catch(() => {});
  }
}

const STATES_ITS_OWN_SOUND: ReadonlySet<string> = new Set([
  "ac3",
  "eac3",
  "mp3",
]);

/**
 * The channels and sample rate of `track`'s sound: of its first packet's header for AC-3, E-AC-3
 * and MP3, which MP4 and Matroska files often state wrongly, else the container's.
 */
export async function streamSound(
  track: InputAudioTrack,
  packets: EncodedPacketSink,
  binding: AudioLayoutBinding,
  read = nullOnFailure,
): Promise<{ readonly channels: number; readonly sampleRate: number }> {
  const stated = {
    channels: track.numberOfChannels,
    sampleRate: track.sampleRate,
  };
  if (track.codec === null || !STATES_ITS_OWN_SOUND.has(track.codec))
    return stated;
  const first = await read(packets.getFirstPacket());
  const sound =
    first === null ? undefined : binding.packetSound(track.codec, first.data);
  return sound === undefined ? stated : (JSON.parse(sound) as typeof stated);
}

/**
 * Whether this browser decodes `track`, by a trial decode of its first packet (Firefox's
 * `canDecode()` says true for AAC layouts it then rejects), and the channel count, rate and
 * speakers it delivers. Pass the track's decoder `description` (`null` without one) and the
 * loaded `alpha2/wasm` exports as `binding`. A mono AAC track whose config does not rule out
 * parametric stereo may decode to a stereo pair (`FL`, `FR`). An AC-3 or E-AC-3 track's silent
 * extra plane is taken as an added LFE (Edge decodes E-AC-3 5.0 as 5.1). Rejects with
 * {@link DecodeUnavailableError} when the track does not decode as declared, or when its coding
 * changes partway in `resource`, the file it is of.
 */
export async function probeAudioDecode(
  name: string,
  resource: MediabunnyInput,
  track: InputAudioTrack,
  stated: readonly AudioSpeaker[] | null,
  description: Uint8Array | null,
  binding: AudioLayoutBinding,
): Promise<DecodableAudioTrack> {
  const codec =
    (await track.getCodecParameterString().catch(() => null)) ??
    track.codec ??
    null;
  const { channels, sampleRate } = await streamSound(
    track,
    new EncodedPacketSink(track),
    binding,
  );
  const layout = stated?.length === channels ? stated : null;
  const facts: TrackDecodeFacts = {
    kind: "audio",
    codec,
    channels,
    ...(layout === null ? {} : { layout: [...layout] }),
  };
  const refuse = (detail: string, cause?: unknown): DecodeUnavailableError =>
    new DecodeUnavailableError(
      decodeRefusalMessage(name, { ...facts, browserError: detail }),
      { ...facts, browserError: detail },
      cause === undefined ? undefined : { cause },
    );
  if (await audioSettingsChange(resource, track.number, binding)) {
    const changing: TrackDecodeFacts = { ...facts, changesSettings: true };
    throw new DecodeUnavailableError(
      decodeRefusalMessage(name, changing),
      changing,
    );
  }
  if (!(await track.canDecode().catch(() => false)))
    throw refuse("the browser has no decoder for this audio");
  let trial: AudioTrialDecode | null;
  try {
    trial = await trialAudioDecode(track);
  } catch (error) {
    throw refuse(
      `the trial decode failed: ${String((error as Error)?.message ?? error)}`,
      error,
    );
  }
  if (trial === null)
    return {
      channels,
      sampleRate,
      speakers: layout === null ? null : [...layout],
      addedLfe: false,
      trial: { channels, sampleRate, planeRms: [] },
    };
  if (trial.channels === channels)
    return {
      channels: trial.channels,
      sampleRate: trial.sampleRate,
      speakers: layout === null ? null : [...layout],
      addedLfe: false,
      trial,
    };
  if (
    track.codec === "aac" &&
    channels === 1 &&
    trial.channels === 2 &&
    binding.aacParametricStereo(description ?? undefined) !== "absent"
  )
    return {
      channels: 2,
      sampleRate: trial.sampleRate,
      speakers: ["FL", "FR"],
      addedLfe: false,
      trial,
    };
  const withLfe =
    (track.codec === "ac3" || track.codec === "eac3") &&
    layout !== null &&
    trial.channels === channels + 1
      ? speakersWithLfe(binding, layout)
      : null;
  if (withLfe !== null && trial.planeRms[withLfe.lfePlane] <= SILENT_PLANE_RMS)
    return {
      channels: trial.channels,
      sampleRate: trial.sampleRate,
      speakers: withLfe.speakers,
      addedLfe: true,
      trial,
    };
  throw refuse(
    `the decoder delivers ${trial.channels} channels for a source that declares ${channels}`,
  );
}

/**
 * Every audio stream of `resource` in container order, as an `AssetEntry.audio_streams` lists
 * them: a clip's `audio.stream` counts over these, and `default` marks the primary track. Empty
 * without audio. `binding` is the loaded `alpha2/wasm` exports.
 */
export async function probeAudioStreams(
  resource: MediabunnyInput,
  binding: AudioLayoutBinding,
): Promise<AudioStreamFacts[]> {
  const input = new Input({
    source: mediaSource(resource),
    formats: INPUT_FORMATS,
  });
  try {
    const tracks = await input.getAudioTracks();
    const read = await defaultAudioTrack(input);
    return await Promise.all(
      tracks.map(async (track) => {
        const language = await track.getLanguageCode();
        const title = await track.getName();
        const { channels } = await streamSound(
          track,
          new EncodedPacketSink(track),
          binding,
        );
        return {
          channels,
          default: track === read,
          ...(track.codec === null ? {} : { codec: track.codec }),
          ...(language === "und" ? {} : { language }),
          ...(title ? { title } : {}),
        };
      }),
    );
  } finally {
    input.dispose();
  }
}

/**
 * {@link probeAudioDecode} on the default audio track, using the loaded `alpha2/wasm` exports in
 * `binding`; rejects with `Error` when there is none.
 */
export async function probeAudioSource(
  name: string,
  resource: MediabunnyInput,
  binding: AudioLayoutBinding,
): Promise<DecodableAudioTrack> {
  const input = new Input({
    source: mediaSource(resource),
    formats: INPUT_FORMATS,
  });
  try {
    const track = await defaultAudioTrack(input);
    if (track === null) throw new Error("mediabunny input has no audio track");
    const config = await track.getDecoderConfig();
    const description = bufferBytes(config?.description);
    const packets = new EncodedPacketSink(track);
    const { channels } = await streamSound(track, packets, binding);
    const declared = await readAudioSpeakers(
      binding,
      byteReader(resource),
      byteLength(resource),
      { number: track.number, codec: track.codec, numberOfChannels: channels },
      description,
      () => packets.getFirstPacket().then((packet) => packet?.data ?? null),
    );
    return await probeAudioDecode(
      name,
      resource,
      track,
      declared,
      description,
      binding,
    );
  } finally {
    input.dispose();
  }
}
