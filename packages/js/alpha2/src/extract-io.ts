import {
  ALL_FORMATS,
  EncodedPacketSink,
  Input,
  type InputVideoTrack,
  type VideoSample,
  VideoSampleSink,
} from "mediabunny";

import type { ChromaSiting, SampleAspect } from "./chroma-siting.js";
import { decodeFailureOf, withDecoderFallback } from "./decoder-fallback.js";
import type { AudioTap } from "./effects.js";
import type { ExtractSourceDecode } from "./extractor.js";
import type { ColorMetadata } from "./generated/project-schema.js";
import { isUnreadableFrame, withReadbackRetries } from "./frame-intake.js";
import {
  codecName,
  DecodeUnavailableError,
  decodeRefusalMessage,
  NonPlanarVideoFrameError,
  PlanarDecodeUnavailableError,
  type PlanarYuvFrame,
  readPlanarYuvFrame,
  shownAs,
  type TrackDecodeFacts,
} from "./hdr-frames.js";
import { microsecondsToTicks, readVideoOrientation } from "./media.js";
import { mediaSource } from "./media-source.js";
import {
  type AudioDecoderBinding,
  MediabunnyAudioDecoder,
  type MediabunnyInput,
  streamChromaSiting,
  streamSampleAspect,
  videoDecodeRefusal,
  videoTrackFacts,
} from "./mediabunny.js";
import {
  defaultVideoTrack,
  trackPresentationSlack,
} from "./mediabunny/shared.js";
import type {
  TimelineAudio,
  TimelineFrame,
  WasmStepSession,
} from "./extract.js";

export const TICKS_PER_SECOND = 120_000;

export function coded(code: string, message: string, cause?: unknown): Error {
  return Object.assign(new Error(message, { cause }), { code });
}

export class SourceFrames {
  readonly #id: string;
  readonly #input: Input;
  readonly #track: InputVideoTrack;
  readonly #orientation: { rotationDegrees: number; mirror: boolean };
  readonly #chromaSiting: ChromaSiting;
  readonly #streamColor: VideoColorSpaceInit;
  readonly #sampleAspect: SampleAspect | undefined;
  readonly #slack: bigint;
  #sink: VideoSampleSink;
  #acceleration: ExtractSourceDecode["hardwareAcceleration"];
  #softwareRefusal: string | undefined;
  #decodedAny = false;
  #frameFormat: string | undefined;
  #forward: AsyncGenerator<VideoSample, void, unknown> | undefined;

  private constructor(
    id: string,
    input: Input,
    track: InputVideoTrack,
    softwareRefusal: string | undefined,
    orientation: { rotationDegrees: number; mirror: boolean },
    chromaSiting: ChromaSiting,
    streamColor: VideoColorSpaceInit,
    sampleAspect: SampleAspect | undefined,
    slack: bigint,
  ) {
    this.#id = id;
    this.#input = input;
    this.#track = track;
    this.#softwareRefusal = softwareRefusal;
    this.#acceleration =
      softwareRefusal === undefined ? "prefer-software" : "no-preference";
    this.#sink = new VideoSampleSink(track, {
      hardwareAcceleration: this.#acceleration,
    });
    this.#orientation = orientation;
    this.#chromaSiting = chromaSiting;
    this.#streamColor = streamColor;
    this.#sampleAspect = sampleAspect;
    this.#slack = slack;
  }

  static async open(
    resource: MediabunnyInput,
    id: string,
  ): Promise<SourceFrames> {
    const input = new Input({
      source: mediaSource(resource),
      formats: ALL_FORMATS,
    });
    try {
      const track = await defaultVideoTrack(input);
      if (track === null)
        throw coded("INVALID_INPUT", "the source has no video track");
      const facts = await videoDecodeRefusal(resource, track);
      if (facts !== undefined)
        throw new DecodeUnavailableError(
          decodeRefusalMessage(`source ${id}`, facts),
          facts,
        );
      const config = await track.getDecoderConfig();
      const softwareListed =
        typeof VideoDecoder === "undefined" ||
        (config !== null &&
          (await VideoDecoder.isConfigSupported({
            ...config,
            hardwareAcceleration: "prefer-software",
          }).then(
            (support) => support.supported === true,
            () => false,
          )));
      const orientation = (await readVideoOrientation(resource, track.id)) ?? {
        rotationDegrees: track.rotation,
        mirror: false,
      };
      const packets = new EncodedPacketSink(track);
      return new SourceFrames(
        id,
        input,
        track,
        softwareListed
          ? undefined
          : `no software decoder for ${codecName(config?.codec ?? track.codec ?? null)}`,
        orientation,
        await streamChromaSiting(track, packets),
        await track.getColorSpace(),
        await streamSampleAspect(track, packets),
        await trackPresentationSlack(track, packets),
      );
    } catch (error) {
      input.dispose();
      throw error;
    }
  }

  get decode(): ExtractSourceDecode {
    return {
      hardwareAcceleration: this.#acceleration,
      ...(this.#softwareRefusal === undefined
        ? {}
        : { softwareRefusal: this.#softwareRefusal }),
      ...(this.#frameFormat === undefined
        ? {}
        : { frameFormat: this.#frameFormat }),
    };
  }

  async #read<T>(read: () => Promise<T>): Promise<T> {
    if (this.#decodedAny) return read();
    try {
      return await withDecoderFallback(
        read,
        this.#acceleration === "no-preference"
          ? undefined
          : (cause) => {
              this.#softwareRefusal = `${cause.name}: ${cause.message}`;
              this.#acceleration = "no-preference";
              this.#sink = new VideoSampleSink(this.#track, {
                hardwareAcceleration: "no-preference",
              });
              return Promise.resolve();
            },
      );
    } catch (error) {
      throw decodeFailureOf(
        error,
        `source ${this.#id}`,
        await videoTrackFacts(this.#track),
        false,
      );
    }
  }

  #decoded(sample: VideoSample | null): VideoSample | null {
    if (sample !== null) this.#decodedAny = true;
    return sample;
  }

  async start(ticks: bigint, forward: boolean): Promise<VideoSample | null> {
    const first = await this.#read(async () => {
      await this.#forward?.return();
      this.#forward = this.#sink.samples(Number(ticks) / TICKS_PER_SECOND);
      return this.#forward.next();
    });
    if (!forward) {
      await this.#forward?.return();
      this.#forward = undefined;
    }
    return this.#decoded(first.done === true ? null : first.value);
  }

  async after(pts: bigint, forward: boolean): Promise<VideoSample | null> {
    if (forward) {
      const next = await this.#forward?.next();
      return next === undefined || next.done === true ? null : next.value;
    }
    if (pts <= 0n) return null;
    const sample = this.#decoded(
      await this.#read(() =>
        this.#sink.getSample(Number(pts - 1n) / TICKS_PER_SECOND),
      ),
    );
    if (sample === null) return null;
    if (ticksOf(sample) >= pts) {
      sample.close();
      return null;
    }
    return sample;
  }

  async supply(session: WasmStepSession, sample: VideoSample): Promise<void> {
    const frame = shownAs(sample.toVideoFrame(), this.#sampleAspect);
    sample.close();
    const declaration = session.sourceColorMetadata(this.#id);
    const declared =
      declaration === undefined
        ? null
        : (JSON.parse(declaration) as ColorMetadata);
    let planes: PlanarYuvFrame;
    try {
      planes = await withReadbackRetries(() =>
        readPlanarYuvFrame(frame, declared, {
          rotation: this.#orientation.rotationDegrees as 0 | 90 | 180 | 270,
          mirror: this.#orientation.mirror,
          chromaSiting: this.#chromaSiting,
          streamColor: this.#streamColor,
        }),
      );
    } catch (error) {
      if (error instanceof NonPlanarVideoFrameError) {
        const facts: TrackDecodeFacts = {
          ...(await videoTrackFacts(this.#track)),
          frameFormat: error.format,
          softwareDecoder:
            this.#acceleration === "prefer-software" ? "opaque" : "none",
        };
        throw new PlanarDecodeUnavailableError(
          decodeRefusalMessage(`source ${this.#id}`, facts),
          facts,
          { cause: error },
        );
      }
      if (isUnreadableFrame(error))
        throw coded(
          "FRAME_UNREADABLE",
          `the browser could not read back the frame of source ${this.#id} at ${microsecondsToTicks(frame.timestamp)}`,
          error,
        );
      throw error;
    } finally {
      frame.close();
    }
    this.#frameFormat ??= planes.format;
    session.supplyYuvFrame(
      microsecondsToTicks(planes.physicalTimeMicroseconds),
      this.#slack,
      planes.format,
      planes.codedWidth,
      planes.codedHeight,
      planes.data,
      Uint32Array.from(planes.layout),
      Uint32Array.from(planes.visibleRect),
      planes.displayWidth,
      planes.displayHeight,
      JSON.stringify(planes.color),
      planes.chromaSiting,
      planes.rotation ?? 0,
      planes.mirror ?? false,
    );
  }

  async close(): Promise<void> {
    await this.#forward?.return();
    this.#input.dispose();
  }
}

function ticksOf(sample: VideoSample): bigint {
  return microsecondsToTicks(sample.microsecondTimestamp);
}

export interface SessionNeed {
  readonly need:
    "source_frame" | "timeline_frame" | "source_audio" | "timeline_audio";
  readonly source?: string;
  readonly from?: "start" | "after";
  readonly time?: number;
  readonly direction?: "forward" | "backward";
  readonly size?: number;
  readonly width?: number;
  readonly height?: number;
  readonly stream?: number;
  readonly startSample?: number;
  readonly frames?: number;
  readonly rate?: number;
  readonly channels?: "mono" | "source";
  readonly tap?: AudioTap | null;
}

export interface SessionMediaProviders {
  readonly media?: Readonly<Record<string, MediabunnyInput>>;
  readonly audioBinding?: AudioDecoderBinding;
  readonly timelineFrame?: (
    time: bigint,
    width: number,
    height: number,
  ) => Promise<TimelineFrame> | TimelineFrame;
  readonly timelineAudio?: TimelineAudio;
  readonly signal?: AbortSignal;
}

export async function supplySessionNeed(
  session: WasmStepSession,
  need: SessionNeed,
  providers: SessionMediaProviders,
  sources: Map<string, SourceFrames>,
  audio: Map<string, MediabunnyAudioDecoder>,
  stopIfAborted: () => void,
): Promise<void> {
  const resource = (id: string): MediabunnyInput => {
    const found = providers.media?.[id];
    if (found === undefined)
      throw coded("MISSING_INPUT", `no media for source ${id}`);
    return found;
  };
  if (need.need === "source_frame") {
    const id = need.source ?? "";
    let frames = sources.get(id);
    if (frames === undefined) {
      frames = await SourceFrames.open(resource(id), id);
      sources.set(id, frames);
    }
    const forward = need.direction !== "backward";
    const time = BigInt(need.time ?? 0);
    const sample =
      need.from === "start"
        ? await frames.start(time, forward)
        : await frames.after(time, forward);
    if (sample === null) session.supplyEnd();
    else await frames.supply(session, sample);
  } else if (need.need === "timeline_frame") {
    if (providers.timelineFrame === undefined)
      throw coded(
        "INVALID_INPUT",
        "a timeline input needs request.timelineFrame",
      );
    const time = BigInt(need.time ?? 0);
    const frame = await providers.timelineFrame(
      time,
      need.width ?? 0,
      need.height ?? 0,
    );
    session.supplyRgbaFrame(time, frame.width, frame.height, frame.rgba);
  } else if (need.need === "source_audio") {
    const id = need.source ?? "";
    const binding = providers.audioBinding;
    if (binding === undefined)
      throw coded("INVALID_INPUT", "an audio input needs request.audioBinding");
    let decoder = audio.get(id);
    if (decoder === undefined) {
      decoder = await MediabunnyAudioDecoder.open(id, resource(id), binding, {
        ...(need.stream === undefined ? {} : { stream: need.stream }),
      });
      audio.set(id, decoder);
    }
    const rate = need.rate ?? 48_000;
    const first = BigInt(need.startSample ?? 0);
    const frames = need.frames ?? 0;
    const toTicks = (sample: bigint) =>
      (sample * BigInt(TICKS_PER_SECOND)) / BigInt(rate);
    const block = await decoder.refill(
      {
        sourceId: id,
        startMediaTimeTicks: toTicks(first),
        endMediaTimeTicks: toTicks(first + BigInt(frames)) + 1n,
        generation: 0,
      },
      rate,
      providers.signal,
    );
    const offset = Number(first - block.startSample);
    const samples = new Float32Array(frames * block.channels.length);
    block.channels.forEach((plane, channel) => {
      for (let index = 0; index < frames; index += 1) {
        const at = offset + index;
        samples[channel * frames + index] =
          at >= 0 && at < plane.length ? (plane[at] ?? 0) : 0;
      }
    });
    session.supplyAudio(
      block.channels.length,
      samples,
      block.speakers === undefined ? undefined : JSON.stringify(block.speakers),
    );
  } else {
    if (providers.timelineAudio === undefined)
      throw coded(
        "INVALID_INPUT",
        "a timeline audio input needs request.timelineAudio",
      );
    for (;;) {
      const wanted = JSON.parse(session.timelineMixWanted()) as {
        startSample: number;
        frames: number;
      } | null;
      if (wanted === null) break;
      stopIfAborted();
      const block = await providers.timelineAudio(
        BigInt(wanted.startSample),
        wanted.frames,
        need.tap ?? undefined,
      );
      session.supplyTimelineMix(block.left, block.right);
    }
    session.supplyTimelineAudio();
  }
}
