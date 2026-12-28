import { coded } from "./coded-error.js";
import type { AudioTap } from "./effects.js";
import type {
  TimelineAudio,
  TimelineFrame,
  WasmStepSession,
} from "./extract.js";
import {
  type ColorMetadata,
  TICKS_PER_SECOND,
} from "./generated/project-schema.js";
import {
  type AudioDecoderBinding,
  MediabunnyAudioDecoder,
  type MediabunnyInput,
} from "./mediabunny.js";
import { SourceFrames } from "./source-frames.js";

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
      const declared = session.sourceColorMetadata(id);
      frames = await SourceFrames.open(
        resource(id),
        id,
        declared === undefined ? null : (JSON.parse(declared) as ColorMetadata),
      );
      sources.set(id, frames);
    }
    const planes = await frames.frame(
      need.from ?? "start",
      BigInt(need.time ?? 0),
      need.direction !== "backward",
    );
    if (planes === null) session.supplyEnd();
    else frames.supply(session, planes);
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
