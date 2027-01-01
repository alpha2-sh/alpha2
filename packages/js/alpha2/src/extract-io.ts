import type { AudioDecoderBinding, MediabunnyInput } from "./audio-binding.js";
import type { VideoHeaderBinding } from "./chroma-siting.js";
import { coded } from "./coded-error.js";
import type { AudioTap } from "./effects.js";
import type {
  TimelineAudio,
  TimelineFrame,
  WasmStepSession,
} from "./extract.js";
import type { ColorMetadata } from "./generated/project-schema.js";
import { SourceAudio } from "./source-audio.js";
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
  readonly binding: VideoHeaderBinding;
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
  audio: Map<string, SourceAudio>,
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
        providers.binding,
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
    let sound = audio.get(id);
    if (sound === undefined) {
      sound = await SourceAudio.open(id, resource(id), binding, need.stream);
      audio.set(id, sound);
    }
    const { channels, samples, speakers } = await sound.block(
      need.startSample ?? 0,
      need.frames ?? 0,
      need.rate ?? 48_000,
      providers.signal,
    );
    session.supplyAudio(
      channels,
      samples,
      speakers === undefined ? undefined : JSON.stringify(speakers),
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
