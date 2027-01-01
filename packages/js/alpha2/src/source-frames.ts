import {
  EncodedPacketSink,
  Input,
  type InputVideoTrack,
  type VideoSample,
} from "mediabunny";
import { INPUT_FORMATS } from "./mediabunny/input-formats.js";

import type {
  ChromaSiting,
  ContainerCrop,
  SampleAspect,
  VideoHeaderBinding,
  VisiblePart,
} from "./chroma-siting.js";
import { coded } from "./coded-error.js";
import { decodeFailureOf, withDecoderFallback } from "./decoder-fallback.js";
import type { WasmStepSession } from "./extract.js";
import type { ExtractSourceDecode } from "./extractor.js";
import { isUnreadableFrame, withReadbackRetries } from "./frame-intake.js";
import {
  type ColorMetadata,
  TICKS_PER_SECOND,
} from "./generated/project-schema.js";
import {
  codecName,
  DecodeUnavailableError,
  decodeRefusalMessage,
  NonPlanarVideoFrameError,
  needsPlanes,
  PlanarDecodeUnavailableError,
  type PlanarYuvFrame,
  readPlanarYuvFrame,
  resolveFrameColor,
  shownAs,
  type TrackDecodeFacts,
} from "./hdr-frames.js";
import { microsecondsToTicks, readVideoOrientation } from "./media.js";
import { mediaSource } from "./media-source.js";
import {
  type MediabunnyInput,
  streamChromaSiting,
  streamCrop,
  streamSampleAspect,
  streamVisiblePart,
  videoDecodeRefusal,
  videoTrackFacts,
} from "./mediabunny.js";
import { PictureSink } from "./mediabunny/picture-sink.js";
import {
  defaultVideoTrack,
  type PictureClock,
  readPictureClock,
} from "./mediabunny/shared.js";
import { PictureCursor, type PictureRun } from "./picture-cursor.js";

interface ConvertedPicture {
  readonly kind: "converted";
  readonly physicalTimeMicroseconds: number;
  readonly width: number;
  readonly height: number;
  readonly data: Uint8Array;
  readonly displayWidth: number;
  readonly displayHeight: number;
}

type SourcePicture = PlanarYuvFrame | ConvertedPicture;

export class SourceFrames {
  readonly #id: string;
  readonly #input: Input;
  readonly #track: InputVideoTrack;
  readonly #orientation: { rotationDegrees: number; mirror: boolean };
  readonly #chromaSiting: ChromaSiting;
  readonly #streamColor: VideoColorSpaceInit;
  readonly #sampleAspect: SampleAspect | undefined;
  readonly #crop: ContainerCrop | undefined;
  readonly #stated: VisiblePart | undefined;
  readonly #clock: PictureClock;
  readonly #declared: ColorMetadata | null;
  readonly #cursor: PictureCursor<VideoSample, SourcePicture>;
  #canvas: OffscreenCanvasRenderingContext2D | undefined;
  #sink: PictureSink;
  #acceleration: ExtractSourceDecode["hardwareAcceleration"];
  #softwareRefusal: string | undefined;
  #decodedAny = false;
  #frameFormat: string | undefined;

  private constructor(
    id: string,
    input: Input,
    track: InputVideoTrack,
    softwareRefusal: string | undefined,
    orientation: { rotationDegrees: number; mirror: boolean },
    chromaSiting: ChromaSiting,
    streamColor: VideoColorSpaceInit,
    sampleAspect: SampleAspect | undefined,
    crop: ContainerCrop | undefined,
    stated: VisiblePart | undefined,
    clock: PictureClock,
    declared: ColorMetadata | null,
  ) {
    this.#id = id;
    this.#input = input;
    this.#track = track;
    this.#softwareRefusal = softwareRefusal;
    this.#acceleration =
      softwareRefusal === undefined ? "prefer-software" : "no-preference";
    this.#clock = clock;
    this.#sink = new PictureSink(track, clock, {
      hardwareAcceleration: this.#acceleration,
    });
    this.#orientation = orientation;
    this.#chromaSiting = chromaSiting;
    this.#streamColor = streamColor;
    this.#sampleAspect = sampleAspect;
    this.#crop = crop;
    this.#stated = stated;
    this.#declared = declared;
    this.#cursor = new PictureCursor({
      slack: clock.slack,
      open: (from, end) => this.#open(from, end),
      timeOf: (sample) => microsecondsToTicks(sample.microsecondTimestamp),
      copy: (sample) => this.#copy(sample),
      bytesOf: (picture) => picture.data.byteLength,
    });
  }

  /** `declared` is the color the project gives the source, over what its stream says. */
  static async open(
    resource: MediabunnyInput,
    id: string,
    declared: ColorMetadata | null,
    binding: VideoHeaderBinding,
  ): Promise<SourceFrames> {
    const input = new Input({
      source: mediaSource(resource),
      formats: INPUT_FORMATS,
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
      const orientation = await readVideoOrientation(resource, track);
      const packets = new EncodedPacketSink(track);
      const crop = await streamCrop(resource, track, binding);
      return new SourceFrames(
        id,
        input,
        track,
        softwareListed
          ? undefined
          : `no software decoder for ${codecName(config?.codec ?? track.codec ?? null)}`,
        orientation,
        await streamChromaSiting(track, packets, binding),
        await track.getColorSpace(),
        await streamSampleAspect(track, packets, binding, crop),
        crop,
        await streamVisiblePart(track, packets, binding),
        await readPictureClock(resource, track, binding),
        declared,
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
              this.#sink = new PictureSink(this.#track, this.#clock, {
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

  async #open(from: bigint, end?: bigint): Promise<PictureRun<VideoSample>> {
    const run = await this.#read(async () => {
      const samples = this.#sink.samples(
        Number(from) / TICKS_PER_SECOND,
        end === undefined ? undefined : Number(end) / TICKS_PER_SECOND,
      );
      return { samples, first: await samples.next() };
    });
    const { samples } = run;
    let first: IteratorResult<VideoSample, void> | undefined = run.first;
    if (first.done !== true) this.#decodedAny = true;
    return {
      next: async () => {
        const result = first ?? (await samples.next());
        first = undefined;
        return result.done === true ? null : result.value;
      },
      close: async () => {
        if (first?.done === false) first.value.close();
        first = undefined;
        await samples.return();
      },
    };
  }

  /** The picture shown at `time`, or the next one past the picture at `time`; `null` for none. */
  frame(
    from: "start" | "after",
    time: bigint,
    forward: boolean,
  ): Promise<SourcePicture | null> {
    return this.#cursor.frame(from, time, forward);
  }

  async #copy(sample: VideoSample): Promise<SourcePicture> {
    const frame = shownAs(
      sample.toVideoFrame(),
      this.#sampleAspect,
      this.#crop,
      this.#stated,
    );
    sample.close();
    let planes: PlanarYuvFrame;
    try {
      planes = await withReadbackRetries(() =>
        readPlanarYuvFrame(frame, this.#declared, {
          rotation: this.#orientation.rotationDegrees as 0 | 90 | 180 | 270,
          mirror: this.#orientation.mirror,
          chromaSiting: this.#chromaSiting,
          streamColor: this.#streamColor,
        }),
      );
    } catch (error) {
      if (error instanceof NonPlanarVideoFrameError) {
        const color = resolveFrameColor(
          frame,
          this.#streamColor,
          this.#declared,
        );
        if (!needsPlanes(color, this.#streamColor, this.#declared)) {
          const converted = this.#convert(frame);
          this.#frameFormat ??= error.format ?? "opaque";
          return converted;
        }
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
    return planes;
  }

  #convert(frame: VideoFrame): ConvertedPicture {
    const { width, height } = frame.visibleRect ?? {
      width: frame.codedWidth,
      height: frame.codedHeight,
    };
    this.#canvas ??=
      new OffscreenCanvas(width, height).getContext("2d", {
        willReadFrequently: true,
      }) ?? undefined;
    const context = this.#canvas;
    if (context === undefined)
      throw coded(
        "FRAME_UNREADABLE",
        `the browser gave no canvas to convert the frames of source ${this.#id}`,
      );
    if (context.canvas.width !== width || context.canvas.height !== height)
      Object.assign(context.canvas, { width, height });
    context.clearRect(0, 0, width, height);
    context.drawImage(frame, 0, 0, width, height);
    const { data } = context.getImageData(0, 0, width, height);
    return {
      kind: "converted",
      physicalTimeMicroseconds: frame.timestamp,
      width,
      height,
      data: new Uint8Array(data.buffer),
      displayWidth: frame.displayWidth,
      displayHeight: frame.displayHeight,
    };
  }

  supply(session: WasmStepSession, planes: SourcePicture): void {
    const time = microsecondsToTicks(planes.physicalTimeMicroseconds);
    if (planes.kind === "converted") {
      session.supplySourceRgbaFrame(
        time,
        this.#clock.slack,
        planes.width,
        planes.height,
        planes.data,
        planes.displayWidth,
        planes.displayHeight,
        this.#orientation.rotationDegrees,
        this.#orientation.mirror,
      );
      return;
    }
    session.supplyYuvFrame(
      time,
      this.#clock.slack,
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
    await this.#cursor.close();
    this.#input.dispose();
  }
}
