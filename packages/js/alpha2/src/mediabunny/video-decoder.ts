import {
  EncodedPacketSink,
  Input,
  type InputVideoTrack,
  type Source,
  type VideoSample,
} from "mediabunny";
import { INPUT_FORMATS } from "./input-formats.js";
import { throwIfAborted } from "../abort.js";
import type {
  ChromaSiting,
  ContainerCrop,
  SampleAspect,
  VideoHeaderBinding,
  VisiblePart,
} from "../chroma-siting.js";
import {
  decodeFailureOf,
  decodesKeyChunkAlone,
  isDataFailure,
  withDecoderFallback,
} from "../decoder-fallback.js";
import {
  dropPending,
  nextSampleOrStall,
  type SamplePlace,
} from "../decoder-stall.js";
import type { OpaquePicture } from "../frame-supply.js";
import { isUnreadableFrame, withReadbackRetries } from "../frame-intake.js";
import {
  DecodeUnavailableError,
  decodeRefusalMessage,
  shownAs,
  type TrackDecodeFacts,
} from "../hdr-frames.js";
import {
  type BrowserDecodedFrame,
  type BrowserVideoDecoder,
  type BrowserVideoDecoderOptions,
  type DecoderRefillRequest,
  microsecondsToTicks,
  readVideoOrientation,
  validateStallTimeout,
  type VideoOrientation,
} from "../media.js";
import { mediaSource } from "../media-source.js";
import { type KeyPicture, KeyPictures, PictureSink } from "./picture-sink.js";
import {
  accelerationFor,
  streamChromaSiting,
  streamCrop,
  streamSampleAspect,
  streamVisiblePart,
  streamVisibleSize,
  videoDecodeRefusal,
  videoTrackFacts,
} from "./probe.js";
import {
  DEFAULT_STALL_TIMEOUT_MS,
  defaultVideoTrack,
  type MediabunnyInput,
  type PictureClock,
  readPictureClock,
  TICKS_PER_SECOND,
  ticksOfSeconds,
} from "./shared.js";

const MAX_BACKWARD_STEP_TICKS = 240_000n;
const MAX_STEP_WITHOUT_KEYFRAME_LOOKUP_TICKS = 60_000n;
const NEAREST_FRAME_DISTANCE = 4n;
const PASSED_FRAMES_KEPT = 5n;
const PASSED_TICKS_KEPT = 30_000n;
const PICTURE_TIME_ROUNDING_TICKS = 12n;
const UNKNOWN_FRAME_MICROSECONDS = 33_333;
const DEFAULT_MAX_DECODED_FRAME_BYTES = 64 * 1024 * 1024;
// See the same limit in media.ts: each frame holds a decoder surface from a small fixed pool.
const DEFAULT_MAX_CACHED_FRAMES = 2;
const MIN_CACHED_FRAMES = 2;
const DEFAULT_MAX_REVERSE_FRAME_BYTES = 128 * 1024 * 1024;

/**
 * Limits for {@link MediabunnyVideoDecoder.open}, on top of the shared decoder options. None bounds
 * what mediabunny decodes ahead: about 4 frames.
 */
export interface MediabunnyVideoDecoderOptions extends BrowserVideoDecoderOptions {
  /**
   * Bytes of copied frames for backward playback (default 128 MiB); copies hold no decoder
   * surfaces.
   */
  readonly maxReverseFrameBytes?: number;
  /** Default `"no-preference"`; a failing decoder is replaced once by a software one. */
  readonly hardwareAcceleration?: HardwareAcceleration;
}

interface OpenedVideoTrack {
  readonly input: Input;
  readonly track: InputVideoTrack;
  readonly decoding?: VideoTrackDecoding;
  readonly refusal?: TrackDecodeFacts;
}

interface VideoTrackDecoding {
  readonly packets: EncodedPacketSink;
  readonly keyframes: KeyframeIndex;
  readonly chromaSiting: ChromaSiting;
  readonly streamColor: VideoColorSpaceInit;
  readonly sampleAspect: SampleAspect | undefined;
  readonly crop: ContainerCrop | undefined;
  readonly stated: VisiblePart | undefined;
  readonly orientation: VideoOrientation;
  readonly clock: PictureClock;
  readonly opaquePicture: OpaquePicture | null;
}

interface VideoInputLease {
  readonly opened: OpenedVideoTrack;
  release(): void;
}

let leaseVideoInput: (
  input: MediabunnyVideoInput,
  binding: VideoHeaderBinding,
) => Promise<VideoInputLease>;

/**
 * One container whose primary video track several {@link MediabunnyVideoDecoder}s read, so its
 * header is read once. The container is read by {@link MediabunnyVideoInput.open} or the first
 * decoder; a read that fails is tried again by the next.
 */
export class MediabunnyVideoInput {
  readonly resource: MediabunnyInput;
  #opening?: Promise<OpenedVideoTrack>;
  #input?: Input;
  #leases = 0;
  #disposed = false;

  static {
    leaseVideoInput = (input, binding) => input.#lease(binding);
  }

  constructor(resource: MediabunnyInput) {
    this.resource = resource;
  }

  /** Reads the container's header. Rejects when it has no video track or cannot be read. */
  async open(binding: VideoHeaderBinding): Promise<void> {
    (await this.#lease(binding)).release();
  }

  /** Closes the container now, or when the last decoder reading it closes. Nothing opens it again. */
  dispose(): void {
    this.#disposed = true;
    this.#closeUnread();
  }

  async #lease(binding: VideoHeaderBinding): Promise<VideoInputLease> {
    if (this.#disposed) throw new Error("mediabunny video input is disposed");
    this.#leases += 1;
    let released = false;
    const release = (): void => {
      if (released) return;
      released = true;
      this.#leases -= 1;
      this.#closeUnread();
    };
    const opening = (this.#opening ??= openVideoTrack(this.resource, binding));
    try {
      const opened = await opening;
      this.#input = opened.input;
      return { opened, release };
    } catch (error) {
      if (this.#opening === opening) this.#opening = undefined;
      release();
      throw error;
    }
  }

  #closeUnread(): void {
    if (!this.#disposed || this.#leases > 0) return;
    this.#input?.dispose();
    this.#input = undefined;
    this.#opening = undefined;
  }
}

async function opaquePictureOf(
  track: InputVideoTrack,
  packets: EncodedPacketSink,
  { rotationDegrees }: VideoOrientation,
  sampleAspect: SampleAspect | undefined,
  crop: ContainerCrop | undefined,
  binding: VideoHeaderBinding,
): Promise<OpaquePicture | null> {
  if (await track.canBeTransparent()) return null;
  const { width, height } = await streamVisibleSize(
    track,
    packets,
    binding,
    crop,
  );
  const { num, den } = sampleAspect ?? { num: 1, den: 1 };
  return rotationDegrees % 180 === 0
    ? { width, height, pixelAspect: [num, den] }
    : { width: height, height: width, pixelAspect: [den, num] };
}

async function openVideoTrack(
  resource: MediabunnyInput,
  binding: VideoHeaderBinding,
): Promise<OpenedVideoTrack> {
  const source: Source = mediaSource(resource);
  const input = new Input({ source, formats: INPUT_FORMATS });
  try {
    const track = await defaultVideoTrack(input);
    if (track === null) throw new Error("mediabunny input has no video track");
    const refusal = await videoDecodeRefusal(resource, track);
    if (refusal !== undefined) return { input, track, refusal };
    const orientation = await readVideoOrientation(resource, track);
    const clock = await readPictureClock(resource, track, binding);
    const packets = new EncodedPacketSink(track);
    const crop = await streamCrop(resource, track, binding);
    const sampleAspect = await streamSampleAspect(
      track,
      packets,
      binding,
      crop,
    );
    const decoding = {
      packets,
      keyframes: new KeyframeIndex(new KeyPictures(track, clock)),
      chromaSiting: await streamChromaSiting(track, packets, binding),
      streamColor: await track.getColorSpace(),
      sampleAspect,
      crop,
      stated: await streamVisiblePart(track, packets, binding),
      orientation,
      clock,
      opaquePicture: await opaquePictureOf(
        track,
        packets,
        orientation,
        sampleAspect,
        crop,
        binding,
      ),
    };
    return { input, track, decoding };
  } catch (error) {
    input.dispose();
    throw error;
  }
}

/**
 * Optional mediabunny demux/decode adapter for alpha2's decoder contract. Forward requests share
 * one sequential decode; a backward run (reversed clip, ping-pong loop) decodes windows of frames
 * copied out of the decoder, so each keyframe interval is decoded a few times instead of per frame.
 */
export class MediabunnyVideoDecoder implements BrowserVideoDecoder {
  /** The track's displayed shape when it cannot have alpha, for `FrameSupply`'s `opaqueOf`. */
  readonly opaquePicture: OpaquePicture | null;
  readonly #sourceId: string;
  readonly #releaseInput: () => void;
  readonly #track: InputVideoTrack;
  #sink: PictureSink;
  readonly #openedAcceleration: HardwareAcceleration;
  #hardwareAcceleration: HardwareAcceleration;
  #softwareFallback?: string;
  #decodedAny = false;
  readonly #packets: EncodedPacketSink;
  readonly #keyframes: KeyframeIndex;
  readonly #chromaSiting: ChromaSiting;
  readonly #streamColor: VideoColorSpaceInit;
  readonly #sampleAspect: SampleAspect | undefined;
  readonly #crop: ContainerCrop | undefined;
  readonly #stated: VisiblePart | undefined;
  readonly #stallTimeoutMs: number;
  #iterator?: AsyncIterator<VideoSample>;
  #place: SamplePlace<VideoSample> = {};
  #generation?: number;
  #lastTargetTicks?: bigint;
  #cursorTicks?: bigint;
  #startTicks?: bigint;
  #scrubbedTicks?: bigint;
  #leadTicks?: bigint;
  #nearestTicks?: bigint;
  #givenTicks?: bigint;
  #headSinceSeek = false;
  #keyframeNext = false;
  #backwardSteps = 0;
  #closed = false;
  readonly #orientation: VideoOrientation;
  readonly #cache: MediabunnyFrameWindow;
  readonly #reverse: ReverseFrameWindow;
  readonly #clock: PictureClock;
  readonly #slack: bigint;
  #reverseCacheHits = 0;
  #reverseWindowsBuilt = 0;

  private constructor(
    sourceId: string,
    track: InputVideoTrack,
    {
      packets,
      keyframes,
      chromaSiting,
      streamColor,
      sampleAspect,
      crop,
      stated,
      orientation,
      clock,
      opaquePicture,
    }: VideoTrackDecoding,
    releaseInput: () => void,
    hardwareAcceleration: HardwareAcceleration,
    limits: Required<
      Pick<
        MediabunnyVideoDecoderOptions,
        | "maxCachedFrameBytes"
        | "maxCachedFrames"
        | "maxReverseFrameBytes"
        | "stallTimeoutMs"
      >
    >,
  ) {
    this.opaquePicture = opaquePicture;
    this.#sourceId = sourceId;
    this.#releaseInput = releaseInput;
    this.#track = track;
    this.#openedAcceleration = hardwareAcceleration;
    this.#hardwareAcceleration = hardwareAcceleration;
    this.#clock = clock;
    this.#sink = this.#newSink();
    this.#packets = packets;
    this.#keyframes = keyframes;
    this.#chromaSiting = chromaSiting;
    this.#streamColor = streamColor;
    this.#sampleAspect = sampleAspect;
    this.#crop = crop;
    this.#stated = stated;
    this.#orientation = orientation;
    this.#stallTimeoutMs = limits.stallTimeoutMs;
    this.#slack = clock.slack;
    this.#cache = new MediabunnyFrameWindow(
      limits.maxCachedFrameBytes,
      limits.maxCachedFrames,
      clock.slack,
    );
    this.#reverse = new ReverseFrameWindow(
      limits.maxReverseFrameBytes,
      clock.slack,
    );
  }

  /**
   * Opens `resource`'s primary video track; of a {@link MediabunnyVideoInput}, the container it
   * shares, which stays the caller's to dispose. Rejects with a `RangeError` for invalid options,
   * and when there is no video track or this browser cannot decode it; with `"prefer-software"` and
   * no software decoder, with `code: "software_decode_unavailable"`.
   */
  static async open(
    sourceId: string,
    resource: MediabunnyInput | MediabunnyVideoInput,
    binding: VideoHeaderBinding,
    options: MediabunnyVideoDecoderOptions = {},
  ): Promise<MediabunnyVideoDecoder> {
    if (
      "maxReadyFrameBytes" in options &&
      options.maxReadyFrameBytes !== undefined
    )
      throw new RangeError(
        "maxReadyFrameBytes is not an option of the mediabunny decoder: mediabunny decides how many frames it decodes ahead",
      );
    const limits = {
      maxCachedFrameBytes:
        options.maxCachedFrameBytes ?? DEFAULT_MAX_DECODED_FRAME_BYTES,
      maxCachedFrames: options.maxCachedFrames ?? DEFAULT_MAX_CACHED_FRAMES,
      maxReverseFrameBytes:
        options.maxReverseFrameBytes ?? DEFAULT_MAX_REVERSE_FRAME_BYTES,
      stallTimeoutMs: options.stallTimeoutMs ?? DEFAULT_STALL_TIMEOUT_MS,
    };
    for (const [name, value] of Object.entries(limits)) {
      if (!Number.isSafeInteger(value) || value <= 0)
        throw new RangeError(`${name} must be a positive safe integer`);
    }
    if (limits.maxCachedFrames < MIN_CACHED_FRAMES)
      throw new RangeError(
        `maxCachedFrames must be at least ${MIN_CACHED_FRAMES}`,
      );
    validateStallTimeout(limits.stallTimeoutMs);
    const shared = resource instanceof MediabunnyVideoInput;
    const input = shared ? resource : new MediabunnyVideoInput(resource);
    const lease = await leaseVideoInput(input, binding);
    if (!shared) input.dispose();
    try {
      const { track, decoding, refusal } = lease.opened;
      if (decoding === undefined) {
        const facts = refusal ?? (await videoTrackFacts(track));
        throw new DecodeUnavailableError(
          decodeRefusalMessage(sourceId, facts),
          facts,
        );
      }
      // `canDecode` does not ask for a software decoder, so a hardware-only codec would open and
      // then fail on its first read.
      if (
        options.hardwareAcceleration === "prefer-software" &&
        typeof VideoDecoder !== "undefined"
      ) {
        const config = await track.getDecoderConfig();
        const support =
          config === null
            ? { supported: false }
            : await VideoDecoder.isConfigSupported({
                ...config,
                hardwareAcceleration: "prefer-software",
              });
        if (support.supported !== true)
          throw Object.assign(
            new Error(
              `this browser has no software decoder for ${config?.codec ?? track.codec ?? "the video track"}`,
            ),
            { code: "software_decode_unavailable" },
          );
      }
      return new MediabunnyVideoDecoder(
        sourceId,
        track,
        decoding,
        () => lease.release(),
        await accelerationFor(
          track,
          decoding.stated,
          options.hardwareAcceleration ?? "no-preference",
        ),
        limits,
      );
    } catch (error) {
      lease.release();
      throw error;
    }
  }

  get cachedFrameBytes(): number {
    return this.#cache.bytes + this.#reverse.bytes;
  }

  get reverseCacheHits(): number {
    return this.#reverseCacheHits;
  }

  get reverseWindowsBuilt(): number {
    return this.#reverseWindowsBuilt;
  }

  /** Why decoding moved to software after the browser's first pick failed, if it did. */
  get softwareFallback(): string | undefined {
    return this.#softwareFallback;
  }

  /**
   * The frame presented at the request's time. A decoder failure (Chromium's VA-API decoders report
   * `EncodingError`) retries once with a software decoder; if that fails, rejects with
   * {@link DecodeUnavailableError} when no frame was ever decoded, else with the failure, and the
   * next request decodes with the acceleration the decoder was opened with. A `device-recovery`
   * request also returns a decoder that fell back to that acceleration.
   *
   * An aborted request leaves the decoder where it got to, and a later one goes on from there when
   * that is shorter than starting at a keyframe.
   *
   * `onNearest` is called before the answer when decoding starts more than four frames before the
   * request's time, with the frame it starts at, whose `frame` the callback must close: a keyframe,
   * or the last frame of an aborted request. A keyframe is given once until decoding starts at
   * another one, and either only when it is nearer to the request's time than the last frame the
   * decoder gave. With `onNearest` the decoder also keeps copies of up to five frames before the
   * answer, within `maxReverseFrameBytes`, so that small steps back decode nothing.
   */
  async refill(
    request: DecoderRefillRequest,
    signal?: AbortSignal,
    onNearest?: (nearest: BrowserDecodedFrame) => void,
  ): Promise<BrowserDecodedFrame> {
    if (
      request.reason === "device-recovery" &&
      !this.#closed &&
      this.#hardwareAcceleration !== this.#openedAcceleration
    )
      await this.#useAcceleration(this.#openedAcceleration);
    try {
      return await withDecoderFallback(
        () => this.#refill(request, signal, onNearest),
        this.#closed ||
          this.#hardwareAcceleration === "prefer-software" ||
          signal?.aborted === true
          ? undefined
          : async (cause) => {
              await this.#useAcceleration("prefer-software");
              this.#softwareFallback = `${cause.name}: ${cause.message}`;
            },
        () => this.#useAcceleration(this.#openedAcceleration),
      );
    } catch (error) {
      if (
        this.#decodedAny ||
        this.#closed ||
        signal?.aborted === true ||
        (isDataFailure(error) && (await this.#decodesFirstPacket()))
      )
        throw error;
      throw decodeFailureOf(
        error,
        this.#sourceId,
        await videoTrackFacts(this.#track),
        false,
      );
    }
  }

  async #decodesFirstPacket(): Promise<boolean> {
    const config = await this.#track.getDecoderConfig();
    const first = await this.#packets.getFirstKeyPacket();
    return (
      config !== null &&
      first !== null &&
      (await decodesKeyChunkAlone(
        config,
        () => first.toEncodedVideoChunk(),
        this.#stallTimeoutMs,
      ))
    );
  }

  async #useAcceleration(acceleration: HardwareAcceleration): Promise<void> {
    await this.#resetIterator();
    this.#cache.clear();
    this.#reverse.clear();
    this.#backwardSteps = 0;
    this.#hardwareAcceleration = acceleration;
    if (acceleration === this.#openedAcceleration)
      this.#softwareFallback = undefined;
    this.#sink = this.#newSink();
  }

  async #refill(
    request: DecoderRefillRequest,
    signal?: AbortSignal,
    onNearest?: (nearest: BrowserDecodedFrame) => void,
  ): Promise<BrowserDecodedFrame> {
    const shown = await this.#refillShown(request, signal, onNearest);
    if (request.following !== true) return shown;
    try {
      const frame = await this.#frameAfter(
        shown.decodedTimeTicks,
        request.generation,
        signal,
      );
      return {
        ...shown,
        following:
          frame === null
            ? null
            : { frame, decodedTimeTicks: ticksFromVideoFrame(frame) },
      };
    } catch (error) {
      shown.frame.close();
      throw error;
    }
  }

  async #frameAfter(
    shown: bigint,
    generation: number,
    signal?: AbortSignal,
  ): Promise<VideoFrame | null> {
    if (this.#reverse.isCopying(shown)) await this.#reverse.copied;
    const reversed = this.#reverse.after(shown);
    if (reversed !== undefined) return reversed;
    if (this.#cache.startsAfter(shown) || !this.#isComplete(shown)) {
      await this.#endIterator();
      this.#cache.clear();
    }
    for (;;) {
      const kept = this.#cache.after(shown);
      if (kept !== undefined) return kept;
      if (this.#cache.endsAt(shown)) return null;
      if (this.#iterator === undefined) {
        this.#cache.clear();
        const start = await this.#keyframeStart(shown + this.#slack);
        this.#requireOpen();
        this.#startAt(start, generation);
        this.#skipTo(shown);
        this.#cursorTicks = shown;
      }
      const next = await this.#nextForward(signal);
      if (next.done) {
        this.#iterator = undefined;
        this.#cache.markEnd();
        return this.#cache.after(shown) ?? null;
      }
      const sample = next.value;
      try {
        this.#requireOpen();
        const frame = this.#frameOf(sample);
        this.#addForwardKeepingPassed(frame);
        this.#decodedAny = true;
        frame.close();
        this.#headSinceSeek = false;
        this.#keyframeNext = false;
        throwIfAborted(signal);
      } finally {
        sample.close();
      }
    }
  }

  async #refillShown(
    request: DecoderRefillRequest,
    signal?: AbortSignal,
    onNearest?: (nearest: BrowserDecodedFrame) => void,
  ): Promise<BrowserDecodedFrame> {
    this.#requireOpen();
    if (request.sourceId !== this.#sourceId) {
      throw new Error(`decoder source mismatch: ${request.sourceId}`);
    }
    throwIfAborted(signal);
    if (
      this.#generation !== undefined &&
      this.#generation !== request.generation
    ) {
      await this.#resetIterator();
      this.#cache.clear();
      this.#reverse.clear();
      this.#backwardSteps = 0;
    }
    const target =
      this.#leadTicks !== undefined && request.mediaTimeTicks < this.#leadTicks
        ? this.#leadTicks
        : request.mediaTimeTicks;
    const last = this.#lastTargetTicks;
    const backward = last !== undefined && target < last;
    // A longer jump back (scrubbing) lands beyond any window the last one left.
    if (last !== undefined && target !== last)
      this.#backwardSteps =
        backward && last - target <= MAX_BACKWARD_STEP_TICKS
          ? this.#backwardSteps + 1
          : 0;
    const answer = (presented: PresentedFrame): BrowserDecodedFrame => {
      const decodedTimeTicks = ticksFromVideoFrame(presented.frame);
      this.#givenTicks = decodedTimeTicks;
      return {
        sourceId: this.#sourceId,
        requestedTimeTicks: request.mediaTimeTicks,
        decodedTimeTicks,
        generation: request.generation,
        frame: presented.frame,
        rotationDegrees: this.#orientation.rotationDegrees,
        mirror: this.#orientation.mirror,
        chromaSiting: this.#chromaSiting,
        streamColor: this.#streamColor,
      };
    };
    if (this.#reverse.isCopying(target)) {
      await this.#reverse.copied;
      this.#requireOpen();
      throwIfAborted(signal);
    }
    const windowed =
      this.#reverse.presentedAt(target) ??
      (this.#isComplete(target) ? this.#cache.presentedAt(target) : undefined);
    if (windowed !== undefined) {
      this.#lastTargetTicks = target;
      this.#reverseCacheHits += 1;
      return answer(windowed);
    }
    const seek =
      request.reason === "seek" || request.reason === "device-recovery";
    // One step back is a seek (a loop's wrap); two in a row is a backward run.
    if (!seek && this.#backwardSteps >= 2) {
      await this.#fillReverseWindow(target, signal, request.following === true);
      this.#generation = request.generation;
      this.#lastTargetTicks = target;
      const reversed = this.#reverse.presentedAt(target);
      if (reversed !== undefined) return answer(reversed);
    }
    const scrubs = onNearest !== undefined;
    const neededFrom = scrubs ? target - PASSED_TICKS_KEPT : target;
    this.#skipTo(neededFrom);
    let start: KeyframeStart | undefined;
    let mustSeek =
      seek ||
      this.#iterator === undefined ||
      this.#generation !== request.generation ||
      this.#cursorTicks === undefined ||
      target <= this.#cursorTicks ||
      !this.#isComplete(target) ||
      this.#cache.startsAfter(target);
    if (
      !mustSeek &&
      this.#cursorTicks !== undefined &&
      target - this.#cursorTicks > MAX_STEP_WITHOUT_KEYFRAME_LOOKUP_TICKS
    ) {
      start = await this.#keyframeStart(target + this.#slack);
      this.#requireOpen();
      mustSeek =
        ticksOfSeconds(start.shownSeconds) > this.#cursorTicks + this.#slack;
    }
    if (mustSeek) {
      await this.#resetIterator();
      this.#cache.clear();
      // Starting at the keyframe makes the stall timeout measure the decoder, not the GOP length.
      start ??= await this.#keyframeStart(target + this.#slack);
      this.#requireOpen();
      this.#startAt(start, request.generation);
      this.#skipTo(neededFrom);
    }
    const giveNearest = (nearest: VideoFrame): boolean => {
      const ticks = ticksFromVideoFrame(nearest);
      if (
        onNearest === undefined ||
        target - ticks <= frameTicks(nearest) * NEAREST_FRAME_DISTANCE ||
        !this.#nearerThanGiven(ticks, target)
      ) {
        nearest.close();
        return false;
      }
      onNearest(answer({ frame: nearest }));
      return true;
    };
    const left =
      !mustSeek && last === undefined ? this.#cache.newest() : undefined;
    if (left !== undefined) giveNearest(left);
    this.#lastTargetTicks = target;
    this.#cursorTicks = target;
    if (scrubs) this.#scrubbedTicks = target;
    for (;;) {
      if (this.#iterator === undefined) {
        throw new RangeError(
          "mediabunny source ended before the requested frame",
        );
      }
      const next = await this.#nextForward(signal);
      if (next.done) {
        this.#iterator = undefined;
        this.#cache.markEnd();
        const presented = this.#cache.presentedAt(target, true);
        if (presented !== undefined) return answer(presented);
        throw new RangeError(
          "mediabunny source ended before the requested frame",
        );
      }
      const sample = next.value;
      try {
        this.#requireOpen();
        const frame = this.#frameOf(sample);
        const ticks = ticksFromVideoFrame(frame);
        this.#addForwardKeepingPassed(frame);
        this.#decodedAny = true;
        frame.close();
        const head = this.#headSinceSeek;
        const atKeyframe = this.#keyframeNext;
        this.#headSinceSeek = false;
        this.#keyframeNext = false;
        if (signal?.aborted === true) this.#leaveCursor();
        throwIfAborted(signal);
        const presented = this.#cache.presentedAt(target);
        if (presented !== undefined) return answer(presented);
        if (atKeyframe && ticks !== this.#nearestTicks)
          this.#nearestTicks = giveNearest(this.#frameOf(sample))
            ? ticks
            : undefined;
        if (ticks > target + this.#slack) {
          // From the first keyframe, a late first frame means the stream starts there; from any
          // other keyframe it is a bad key index and answers this request only.
          if (head) this.#leadTicks = ticks;
          const first = this.#cache.presentedAt(ticks);
          if (first !== undefined) return answer(first);
        }
      } finally {
        sample.close();
      }
    }
  }

  #startAt(start: KeyframeStart, generation: number): void {
    this.#sink = this.#newSink();
    this.#iterator = this.#sink.samplesFrom(start)[Symbol.asyncIterator]();
    this.#place = {};
    this.#generation = generation;
    this.#headSinceSeek = start.head;
    this.#keyframeNext = true;
    this.#startTicks = ticksOfSeconds(start.shownSeconds);
  }

  #newSink(): PictureSink {
    return new PictureSink(this.#track, this.#clock, {
      hardwareAcceleration: this.#hardwareAcceleration,
    });
  }

  #skipTo(target: bigint): void {
    this.#sink.skipTo(
      Number(target - PICTURE_TIME_ROUNDING_TICKS) / TICKS_PER_SECOND,
    );
  }

  #isComplete(target: bigint): boolean {
    const from = this.#sink.completeFrom;
    return from === -Infinity || target > ticksOfSeconds(from);
  }

  async #nextForward(
    signal: AbortSignal | undefined,
  ): Promise<IteratorResult<VideoSample>> {
    const iterator = this.#iterator;
    if (iterator === undefined) throw new Error("no forward decode is open");
    try {
      for (;;) {
        const next = await this.#nextSample(iterator, signal, this.#place);
        if (next.done === true || !this.#sink.isHidden(next.value)) return next;
        this.#decodedAny = true;
        next.value.close();
        this.#requireOpen();
      }
    } catch (error) {
      if (this.#place.pending !== undefined) this.#leaveCursor();
      else {
        this.#iterator = undefined;
        this.#generation = undefined;
        this.#lastTargetTicks = undefined;
        this.#cursorTicks = undefined;
        this.#cache.clear();
      }
      throw error;
    }
  }

  #leaveCursor(): void {
    this.#lastTargetTicks = undefined;
    this.#cursorTicks = this.#cache.newestTicks ?? this.#startTicks;
  }

  #addForwardKeepingPassed(added: VideoFrame): void {
    const shown = this.#scrubbedTicks;
    for (const { frame, ticks, end } of this.#cache.add(added)) {
      const steps = frameTicks(frame) * PASSED_FRAMES_KEPT;
      const kept = steps < PASSED_TICKS_KEPT ? steps : PASSED_TICKS_KEPT;
      if (
        shown === undefined ||
        ticks > shown ||
        ticks < shown - kept ||
        !this.#isComplete(ticks)
      ) {
        frame.close();
        continue;
      }
      this.#reverse.copyPassed(frame, ticks, end);
    }
  }

  #nearerThanGiven(ticks: bigint, target: bigint): boolean {
    const given = this.#givenTicks;
    if (given === undefined) return true;
    const distance = given < target ? target - given : given - target;
    return target - ticks < distance;
  }

  async flush(): Promise<void> {
    await this.#resetIterator();
    this.#cache.clear();
    this.#reverse.clear();
    this.#backwardSteps = 0;
  }

  #frameOf(sample: VideoSample): VideoFrame {
    return shownAs(
      sample.toVideoFrame(),
      this.#sampleAspect,
      this.#crop,
      this.#stated,
    );
  }

  #requireOpen(): void {
    if (this.#closed) throw new Error("mediabunny decoder is closed");
  }

  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    void this.#endIterator().catch(() => {});
    this.#cache.clear();
    this.#reverse.clear();
    this.#releaseInput();
  }

  /** Drops the previous window and the forward cursor, then decodes and copies a new window. */
  async #fillReverseWindow(
    target: bigint,
    signal: AbortSignal | undefined,
    following: boolean,
  ): Promise<void> {
    await this.#resetIterator();
    this.#cache.clear();
    this.#reverse.clear();
    const start = await this.#keyframeStart(target);
    this.#requireOpen();
    this.#sink = this.#newSink();
    const iterator = this.#sink.samplesFrom(start)[Symbol.asyncIterator]();
    let floor: bigint | undefined;
    try {
      for (;;) {
        this.#requireOpen();
        throwIfAborted(signal);
        const next = await this.#nextSample(iterator, signal);
        if (next.done) {
          this.#reverse.seal();
          break;
        }
        const sample = next.value;
        this.#decodedAny = true;
        if (this.#sink.isHidden(sample)) {
          sample.close();
          continue;
        }
        try {
          const ticks = microsecondsToTicks(sample.microsecondTimestamp);
          if (ticks > target + this.#slack) {
            this.#reverse.end(ticks);
            if (following)
              await this.#reverse.add(this.#frameOf(sample), ticks);
            break;
          }
          if (floor === undefined) {
            floor = target - this.#reverse.span(sample);
            this.#skipTo(floor);
          }
          if (ticks >= floor)
            await this.#reverse.add(this.#frameOf(sample), ticks);
        } finally {
          sample.close();
        }
      }
    } catch (error) {
      if (!(error instanceof UnreadableFrameError)) throw error;
      // The forward path answers this request; it decodes and reads frames again.
      this.#reverse.clear();
      this.#backwardSteps = 0;
      return;
    } finally {
      await iterator.return?.();
    }
    this.#reverseWindowsBuilt += 1;
  }

  /** A hardware decoder with all surfaces held waits silently, so every read has a stall limit. */
  #nextSample(
    iterator: AsyncIterator<VideoSample>,
    signal?: AbortSignal,
    place?: SamplePlace<VideoSample>,
  ): Promise<IteratorResult<VideoSample>> {
    return nextSampleOrStall(iterator, {
      place,
      stallMs: this.#stallTimeoutMs,
      signal,
      sourceId: this.#sourceId,
      kind: "video",
    });
  }

  async #keyframeStart(target: bigint): Promise<KeyframeStart> {
    const seconds = Number(target) / TICKS_PER_SECOND;
    const key = await this.#keyframes.before(seconds);
    const from = key ?? (await this.#keyframes.first());
    const head = key === null;
    return from === null || from.shownSeconds > seconds
      ? { edit: 0, shownSeconds: seconds, storedSeconds: seconds, head }
      : { ...from, head };
  }

  async #endIterator(): Promise<void> {
    const iterator = this.#iterator;
    this.#iterator = undefined;
    dropPending(this.#place);
    await iterator?.return?.();
  }

  async #resetIterator(): Promise<void> {
    await this.#endIterator();
    this.#generation = undefined;
    this.#lastTargetTicks = undefined;
    this.#cursorTicks = undefined;
    this.#headSinceSeek = false;
  }
}

function frameTicks(frame: VideoFrame): bigint {
  const { duration } = frame;
  return microsecondsToTicks(
    duration !== null && duration > 0 ? duration : UNKNOWN_FRAME_MICROSECONDS,
  );
}

interface FoundKey extends KeyPicture {
  untilSeconds: number;
}

class KeyframeIndex {
  readonly #pictures: KeyPictures;
  #found: FoundKey[] = [];

  constructor(pictures: KeyPictures) {
    this.#pictures = pictures;
  }

  first(): Promise<KeyPicture | null> {
    return this.#pictures.first();
  }

  async before(seconds: number): Promise<KeyPicture | null> {
    const at = this.#pictures.editAt(seconds);
    const known = this.#found
      .filter(
        ({ edit, shownSeconds }) => edit === at && shownSeconds <= seconds,
      )
      .at(-1);
    if (known !== undefined && seconds <= known.untilSeconds) return known;
    const key = await this.#pictures.before(seconds);
    if (key === null) return null;
    const again = this.#found.find(
      ({ edit, storedSeconds }) =>
        edit === key.edit && storedSeconds === key.storedSeconds,
    );
    if (again !== undefined) {
      again.untilSeconds = Math.max(again.untilSeconds, seconds);
      return again;
    }
    const found = { ...key, untilSeconds: seconds };
    this.#found = [...this.#found, found].sort(
      (a, b) => a.shownSeconds - b.shownSeconds,
    );
    return found;
  }
}

interface KeyframeStart extends KeyPicture {
  readonly head: boolean;
}

interface PresentedFrame {
  readonly frame: VideoFrame;
}

interface PassedFrame extends PresentedFrame {
  readonly ticks: bigint;
  readonly end: bigint;
}

interface MediabunnyCachedFrame extends PresentedFrame {
  readonly ticks: bigint;
  readonly bytes: number;
}

class MediabunnyFrameWindow {
  readonly #limit: number;
  readonly #maxFrames: number;
  readonly #slack: bigint;
  /** The stream's last frame once decoding reached the end; answers every later time. */
  #endTicks?: bigint;
  #entries: MediabunnyCachedFrame[] = [];
  #bytes = 0;

  constructor(limit: number, maxFrames: number, slack: bigint) {
    this.#limit = limit;
    this.#maxFrames = maxFrames;
    this.#slack = slack;
  }

  get bytes(): number {
    return this.#bytes;
  }

  get newestTicks(): bigint | undefined {
    return this.#entries.at(-1)?.ticks;
  }

  newest(): VideoFrame | undefined {
    return this.#entries.at(-1)?.frame.clone();
  }

  add(frame: VideoFrame): readonly PassedFrame[] {
    const ticks = ticksFromVideoFrame(frame);
    const existing = this.#entries.findIndex((entry) => entry.ticks === ticks);
    const clone = frame.clone();
    const bytes = mediabunnyVideoFrameBytes(clone);
    if (existing >= 0) {
      const [replaced] = this.#entries.splice(existing, 1);
      if (replaced !== undefined) {
        this.#bytes -= replaced.bytes;
        replaced.frame.close();
      }
    }
    this.#entries.push({ ticks, frame: clone, bytes });
    this.#entries.sort((left, right) =>
      left.ticks < right.ticks ? -1 : left.ticks > right.ticks ? 1 : 0,
    );
    this.#bytes += bytes;
    const passed: PassedFrame[] = [];
    while (
      (this.#bytes > this.#limit && this.#entries.length > MIN_CACHED_FRAMES) ||
      this.#entries.length > this.#maxFrames
    ) {
      const evicted = this.#entries.shift();
      if (evicted === undefined) break;
      this.#bytes -= evicted.bytes;
      const end = this.#entries[0]?.ticks;
      if (end !== undefined)
        passed.push({ frame: evicted.frame, ticks: evicted.ticks, end });
      else evicted.frame.close();
    }
    return passed;
  }

  markEnd(): void {
    this.#endTicks = this.#entries.at(-1)?.ticks;
  }

  after(ticks: bigint): VideoFrame | undefined {
    return this.#entries.find((entry) => entry.ticks > ticks)?.frame.clone();
  }

  startsAfter(ticks: bigint): boolean {
    const first = this.#entries[0];
    return first !== undefined && first.ticks > ticks + this.#slack;
  }

  endsAt(ticks: bigint): boolean {
    return this.#endTicks === ticks;
  }

  /** A clone of the presented frame, or `undefined` when no later frame proves it yet. */
  presentedAt(target: bigint, final = false): PresentedFrame | undefined {
    const deadline = target + this.#slack;
    let index = -1;
    for (const [position, entry] of this.#entries.entries()) {
      if (entry.ticks > deadline) break;
      index = position;
    }
    const entry = this.#entries[index];
    if (entry === undefined) return undefined;
    if (
      entry.ticks < target &&
      index === this.#entries.length - 1 &&
      !final &&
      entry.ticks !== this.#endTicks
    )
      return undefined;
    return { frame: entry.frame.clone() };
  }

  clear(): void {
    for (const entry of this.#entries.splice(0)) entry.frame.close();
    this.#bytes = 0;
  }
}

interface ReverseEntry extends PresentedFrame {
  readonly start: bigint;
  /** `undefined` until the next frame is read, `null` when none follows. */
  end: bigint | null | undefined;
  readonly bytes: number;
}

/** Owned copies of consecutive decoded frames; evicts the earliest first. */
class ReverseFrameWindow {
  readonly #limit: number;
  readonly #slack: bigint;
  #entries: ReverseEntry[] = [];
  #bytes = 0;
  #copying: { readonly ticks: bigint; readonly end: bigint }[] = [];
  #copied = Promise.resolve();
  #cleared = 0;

  constructor(limit: number, slack: bigint) {
    this.#limit = limit;
    this.#slack = slack;
  }

  get bytes(): number {
    return this.#bytes;
  }

  span(sample: VideoSample): bigint {
    const bytes = sampleBytes(sample);
    const frames = Math.max(1, Math.floor(this.#limit / bytes));
    // Unknown durations count as 30 fps; a wrong guess costs copies, never a wrong frame.
    const duration =
      sample.microsecondDuration > 0
        ? sample.microsecondDuration
        : UNKNOWN_FRAME_MICROSECONDS;
    return microsecondsToTicks(frames * duration);
  }

  isCopying(target: bigint): boolean {
    const deadline = target + this.#slack;
    return this.#copying.some(
      ({ ticks, end }) => ticks <= deadline && deadline < end,
    );
  }

  get copied(): Promise<void> {
    return this.#copied;
  }

  copyPassed(decoded: VideoFrame, ticks: bigint, end: bigint): void {
    const cleared = this.#cleared;
    const span = { ticks, end };
    this.#copying.push(span);
    const copy = detachVideoFrame(decoded).finally(() => decoded.close());
    copy.catch(() => {});
    this.#copied = this.#copied.then(async () => {
      try {
        const frame = await copy;
        if (this.#cleared !== cleared) {
          frame.close();
          return;
        }
        if (this.#entries.at(-1)?.end !== ticks) this.#closeEntries();
        this.#push(frame, ticks);
        this.end(end);
      } catch {
        this.#closeEntries();
      } finally {
        this.#copying = this.#copying.filter((other) => other !== span);
      }
    });
  }

  async add(decoded: VideoFrame, ticks: bigint): Promise<void> {
    let frame: VideoFrame;
    try {
      frame = await detachVideoFrame(decoded);
    } finally {
      decoded.close();
    }
    this.#push(frame, ticks);
  }

  #push(frame: VideoFrame, ticks: bigint): void {
    this.end(ticks);
    const bytes = ownedFrameBytes(frame);
    this.#entries.push({
      start: ticks,
      end: undefined,
      frame,
      bytes,
    });
    this.#bytes += bytes;
    while (this.#bytes > this.#limit && this.#entries.length > 1) {
      const evicted = this.#entries.shift();
      if (evicted === undefined) break;
      this.#bytes -= evicted.bytes;
      evicted.frame.close();
    }
  }

  end(ticks: bigint): void {
    const newest = this.#entries.at(-1);
    if (newest !== undefined && newest.end === undefined) newest.end = ticks;
  }

  seal(): void {
    const newest = this.#entries.at(-1);
    if (newest !== undefined && newest.end === undefined) newest.end = null;
  }

  after(start: bigint): VideoFrame | null | undefined {
    const index = this.#entries.findIndex((entry) => entry.start === start);
    const entry = this.#entries[index];
    if (entry === undefined) return undefined;
    if (entry.end === null) return null;
    return this.#entries[index + 1]?.frame.clone();
  }

  presentedAt(target: bigint): PresentedFrame | undefined {
    const deadline = target + this.#slack;
    const entry = this.#entries.find(
      (candidate) =>
        candidate.start <= deadline &&
        candidate.end !== undefined &&
        (candidate.end === null || deadline < candidate.end),
    );
    return entry === undefined ? undefined : { frame: entry.frame.clone() };
  }

  clear(): void {
    this.#cleared += 1;
    this.#closeEntries();
  }

  #closeEntries(): void {
    for (const entry of this.#entries.splice(0)) entry.frame.close();
    this.#bytes = 0;
  }
}

/** A planar frame whose planes the browser would not copy out, even after retries. */
class UnreadableFrameError extends Error {}

/**
 * A copy that holds no decoder resources. Opaque (GPU) frames and layouts the copy cannot express
 * are drawn into a bitmap; a planar frame the browser refuses to copy is retried, then rejected
 * with {@link UnreadableFrameError}, since the drawn conversion would differ from a decoded frame.
 */
async function detachVideoFrame(frame: VideoFrame): Promise<VideoFrame> {
  const format = frame.format;
  if (format !== null) {
    try {
      const rect = frame.visibleRect ?? {
        x: 0,
        y: 0,
        width: frame.codedWidth,
        height: frame.codedHeight,
      };
      const buffer = new ArrayBuffer(frame.allocationSize());
      const layout = await withReadbackRetries(() => frame.copyTo(buffer));
      // `transfer` is missing from the DOM typings.
      const init: VideoFrameBufferInit & { transfer: ArrayBuffer[] } = {
        format,
        codedWidth: rect.width,
        codedHeight: rect.height,
        layout,
        timestamp: frame.timestamp,
        duration: frame.duration ?? undefined,
        displayWidth: frame.displayWidth,
        displayHeight: frame.displayHeight,
        colorSpace: frame.colorSpace.toJSON(),
        transfer: [buffer],
      };
      return new VideoFrame(buffer, init);
    } catch (error) {
      if (isUnreadableFrame(error))
        throw new UnreadableFrameError("the browser could not read a frame", {
          cause: error,
        });
      // A layout the copy cannot express falls through to a drawn copy.
    }
  }
  const bitmap = await createImageBitmap(frame);
  try {
    return new VideoFrame(bitmap, {
      timestamp: frame.timestamp,
      duration: frame.duration ?? undefined,
      displayWidth: frame.displayWidth,
      displayHeight: frame.displayHeight,
    });
  } finally {
    bitmap.close();
  }
}

function sampleBytes(sample: VideoSample): number {
  try {
    return Math.max(1, sample.allocationSize());
  } catch {
    return Math.max(1, sample.codedWidth * sample.codedHeight * 4);
  }
}

function ownedFrameBytes(frame: VideoFrame): number {
  try {
    return Math.max(1, frame.allocationSize());
  } catch {
    return mediabunnyVideoFrameBytes(frame);
  }
}

function ticksFromVideoFrame(frame: VideoFrame): bigint {
  return microsecondsToTicks(frame.timestamp);
}

function mediabunnyVideoFrameBytes(frame: VideoFrame): number {
  const width = Math.max(1, frame.codedWidth || frame.displayWidth || 1);
  const height = Math.max(1, frame.codedHeight || frame.displayHeight || 1);
  return width * height * 4;
}
