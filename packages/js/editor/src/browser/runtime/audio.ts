// Timeline audio. The engine owns the mix (gain, fades, panning, buses, limiter); this module only
// moves samples, so preview and export cannot drift apart.
//
// Preview needs `SharedArrayBuffer`, so the page must be cross-origin isolated (COOP/COEP).
// Without isolation, preview is silent and export still writes engine-mixed audio.

import { callListener } from "../../core/notify.js";
import {
  AudioPlaybackClock,
  AudioPump,
  AudioRingBuffer,
  canShareAudioMemory,
  loopedSample,
} from "alpha2/audio-timeline";
import type {
  AudioLatencySource,
  AudioPumpRange,
  TimelineAudioSource,
} from "alpha2/audio-timeline";
import {
  Alpha2AudioWorkletHost,
  configureEngineMixedAudio,
  disposeAudioWorklet,
  loadAlpha2AudioWorkletWasm,
  resetAudioWorklet,
  useAudioRing,
} from "alpha2/audio-worklet";
import { raceAbort } from "alpha2/abort";
import { ActiveStopwatch, type ActiveClock } from "alpha2/active-clock";
import type { AudioStreamFacts } from "alpha2/assets";
import { MediabunnyAudioDecoder } from "alpha2/mediabunny";
import type { AudioSpeaker, BrowserAudioBlock } from "alpha2/media";
import type { AudioNodeRef } from "alpha2/project";
import { EditorError } from "../../core/document.js";
import type { AudioLevels, RuntimeAssets } from "../types.js";
import type { MediaFile } from "./assets.js";
import * as engineBinding from "alpha2/wasm";

const TICKS_PER_SECOND = 120_000n;
/** Most planes an audio upload carries (the engine's limit). */
const MAX_PLANES = 24;
const PREFETCH_TICKS = 2n * TICKS_PER_SECOND;
/** How much of a source is kept behind the earliest tick a mix reads (backward prefetch). */
const KEEP_BEHIND_TICKS = PREFETCH_TICKS;
/** How far that point moves forward before the source is trimmed again. */
const TRIM_STEP_TICKS = PREFETCH_TICKS;
const MAX_IDLE_SOURCES = 4;
const IDLE_CLOSE_MS = 10_000;
const PREPARED_FRAMES = 128;
const PREPARE_AHEAD_SECONDS = 3;
const PREPARE_STEP_SECONDS = 0.25;
const PREPARE_STEP_TICKS = TICKS_PER_SECOND / 4n;

export interface AudioProjectLike {
  readonly settings: { readonly sample_rate: number };
  readonly sources: readonly {
    readonly id: string;
    readonly kind: string;
    readonly has_audio?: boolean;
  }[];
}

export interface AudioAssetLike {
  readonly file?: MediaFile;
  readonly hasAudio?: boolean;
  readonly audioDecodable?: boolean;
  readonly audioBuffer?: AudioBuffer | null;
  readonly audioStreams?: readonly AudioStreamFacts[];
}

export interface AudioAssetLookup {
  get(id: string): AudioAssetLike | null | undefined;
}

export interface AudioSupplyEngine {
  audioNeeds(startSample: bigint, frames: number): string;
  audioNeedsAhead(startSample: bigint, frames: number): string;
  audioRetainedWindows(sourceId: string, stream?: number): string;
  trimAudioBefore(sourceId: string, beforeTicks: bigint): void;
  releaseAudioSource(sourceId: string): boolean;
  uploadAudioBlock(
    sourceId: string,
    startSample: bigint,
    sampleRate: number,
    channelsOrSpeakers: number | readonly AudioSpeaker[],
    samples: Float32Array,
    endOfStream: boolean,
    stream?: number,
  ): void;
}

export interface AudioMixEngine extends AudioSupplyEngine {
  renderAudio(
    startSample: bigint,
    frames: number,
    playing: boolean,
  ): Float32Array;
  audioChannels(): number;
  audioMissingSources(): string;
  setAudioContinuity(mode: string): void;
  setAudioLevels(enabled: boolean): void;
  audioLevels(): string;
  resetAudio(): void;
}

export interface AudioWindowSupplierOptions {
  readonly onError?: (error: unknown) => void;
  readonly clock?: ActiveClock;
}

export interface AudioSupplyOptions {
  readonly signal?: AbortSignal;
  readonly forceSources?: Iterable<string>;
  readonly silentSources?: ReadonlySet<string>;
}

export interface EngineAudioMixerOptions {
  readonly enabled?: boolean;
  readonly onInterrupted?: (state: AudioContextState) => void;
}

interface TickRange {
  start: bigint;
  end: bigint;
}

interface AudioNeedRecord {
  readonly sourceId: string;
  readonly stream?: number;
  readonly startTicks: string | number;
  readonly endTicks: string | number;
}

interface AudioRetainedWindow {
  readonly startSample: number;
  readonly endSample: number;
}

interface RawAudioLevelRecord {
  readonly node: AudioNodeRef | null;
  readonly startSample: number;
  readonly frames: number;
  readonly peak: readonly [number, number];
  readonly rms: readonly [number, number];
}

interface DecoderEntry {
  readonly sourceId: string;
  readonly file: MediaFile;
  readonly promise: Promise<MediabunnyAudioDecoder>;
}

interface SilentLaneEntry {
  readonly file: MediaFile;
  readonly planes: number;
}

/** Sorts a source's needed tick ranges, joining those closer than a prefetch into one window. */
function coalesceRanges(ranges: readonly TickRange[]): TickRange[] {
  const sorted = [...ranges].sort((a, b) =>
    a.start < b.start ? -1 : a.start > b.start ? 1 : 0,
  );
  const merged: TickRange[] = [];
  for (const range of sorted) {
    const last = merged.at(-1);
    if (last && range.start - last.end <= PREFETCH_TICKS) {
      if (range.end > last.end) last.end = range.end;
    } else {
      merged.push({ ...range });
    }
  }
  return merged;
}

function minBigInt(a: bigint, b: bigint): bigint {
  return a < b ? a : b;
}

/** One audio stream of a source as `audioNeeds` names it; `stream` is undefined for the default. */
function laneKey(sourceId: string, stream: number | undefined): string {
  return stream === undefined ? sourceId : JSON.stringify([sourceId, stream]);
}

/**
 * Sources that contribute to the mix, with their browser-side asset. A video file with a sound
 * track declares `has_audio`, so its clip on a video track is mixed without a separate audio clip.
 */
export function audibleSources(
  project: AudioProjectLike,
  library: AudioAssetLookup,
): { id: string; asset: AudioAssetLike }[] {
  const items: { id: string; asset: AudioAssetLike }[] = [];
  for (const source of project.sources) {
    if (source.kind !== "audio" && source.has_audio !== true) continue;
    const asset = library.get(source.id);
    if (asset?.hasAudio || asset?.audioBuffer)
      items.push({ id: source.id, asset });
  }
  return items;
}

/**
 * Supplies bounded source windows requested by the engine. Page-synthesized audio keeps its
 * AudioBuffer, but only the requested slice enters wasm.
 *
 * With `onError` (preview), a stream this browser cannot decode or the file does not have plays
 * silent for the rest of the session and is reported to it once; without it (export) its supply
 * rejects.
 */
export class AudioWindowSupplier {
  #library: AudioAssetLookup;
  #onError: ((error: unknown) => void) | null;
  /** Silent streams by `laneKey`, each with the file found unplayable and the planes uploaded. */
  #silentLanes = new Map<string, SilentLaneEntry>();
  #engine: AudioSupplyEngine | null = null;
  #sampleRate = 48_000;
  #generation = 0;
  #controller = new AbortController();
  readonly #opening = new AbortController();
  /** Open decoders by `laneKey`. */
  #decoders = new Map<string, DecoderEntry>();
  /** Per source stream (`laneKey`), the earliest tick the previous request needed. */
  #lastStarts = new Map<string, bigint>();
  /** Per source, the tick the engine's audio was last trimmed below (or would have been). */
  #trimmed = new Map<string, bigint>();
  #assetsAtLoad = new Map<string, AudioAssetLike>();
  /** The earliest tick each running `supply` needs, per source. */
  #inFlight = new Set<Map<string, bigint>>();
  readonly #clock: ActiveClock | undefined;
  #idleWatch: ActiveStopwatch | null = null;
  #unheardSince = new Map<string, number>();
  #heard = new Set<string>();

  constructor(
    library: AudioAssetLookup,
    { onError, clock }: AudioWindowSupplierOptions = {},
  ) {
    this.#library = library;
    this.#onError = onError ?? null;
    this.#clock = clock;
  }

  configure(engine: AudioSupplyEngine, project: AudioProjectLike): void {
    this.#controller.abort(new DOMException("Project reloaded", "AbortError"));
    this.#controller = new AbortController();
    this.#generation += 1;
    this.#lastStarts.clear();
    this.#trimmed.clear();
    this.#load(engine, project);
  }

  /**
   * Goes on with `project`, another version of the configured one, which `engine` has just loaded.
   * Running supplies continue and decoders stay open, except for sources that are gone or read
   * another file. Returns the sources that read something else than before.
   */
  update(engine: AudioSupplyEngine, project: AudioProjectLike): string[] {
    const before = this.#assetsAtLoad;
    this.#load(engine, project);
    return [...this.#assetsAtLoad]
      .filter(([id, asset]) => {
        const previous = before.get(id);
        return (
          previous?.file !== asset.file ||
          previous?.audioBuffer !== asset.audioBuffer
        );
      })
      .map(([id]) => id);
  }

  #load(engine: AudioSupplyEngine, project: AudioProjectLike): void {
    this.#engine = engine;
    this.#sampleRate = project.settings.sample_rate;
    this.#assetsAtLoad = new Map();
    for (const { id } of project.sources) {
      const asset = this.#library.get(id);
      if (asset) this.#assetsAtLoad.set(id, asset);
    }

    const audible = new Set(
      audibleSources(project, this.#library).map(({ id }) => id),
    );
    for (const [lane, entry] of this.#decoders) {
      const asset = this.#library.get(entry.sourceId);
      if (audible.has(entry.sourceId) && asset?.file === entry.file) continue;
      closeDecoder(entry.promise);
      this.#decoders.delete(lane);
    }
  }

  #assetOf(sourceId: string): AudioAssetLike | undefined {
    return this.#library.get(sourceId) ?? this.#assetsAtLoad.get(sourceId);
  }

  /**
   * Uploads what the engine needs for `frames` samples from `startSample`. `forceSources` are
   * uploaded again even where the engine holds a window; `silentSources` are uploaded as silence
   * that covers any channel map.
   */
  async supply(
    startSample: number,
    frames: number,
    {
      signal,
      forceSources = [],
      silentSources = new Set<string>(),
    }: AudioSupplyOptions = {},
  ): Promise<void> {
    const engine = this.#engine;
    if (!engine) throw new Error("audio supplier has no loaded project");
    throwIfAborted(signal);
    const generation = this.#generation;
    const combined = combineSignals(this.#controller.signal, signal);
    let running: Map<string, bigint> | null = null;
    try {
      const needs = JSON.parse(
        engine.audioNeeds(BigInt(startSample), frames),
      ) as AudioNeedRecord[];
      const forced = new Set(forceSources);
      const byLane = new Map<
        string,
        { sourceId: string; stream: number | undefined; ranges: TickRange[] }
      >();
      for (const need of needs) {
        const lane = laneKey(need.sourceId, need.stream);
        const entry = byLane.get(lane) ?? {
          sourceId: need.sourceId,
          stream: need.stream,
          ranges: [],
        };
        entry.ranges.push({
          start: BigInt(need.startTicks),
          end: BigInt(need.endTicks),
        });
        byLane.set(lane, entry);
      }
      // Trimming drops every stream of a source, so it stops short of the earliest of them.
      const earliest = new Map<string, bigint>();
      for (const { sourceId, ranges } of byLane.values())
        for (const { start } of ranges)
          earliest.set(
            sourceId,
            minBigInt(earliest.get(sourceId) ?? start, start),
          );
      running = earliest;
      this.#inFlight.add(running);
      for (const [sourceId, start] of earliest) this.#trim(sourceId, start);
      // The engine replaces any window an upload overlaps, so one stream's requests run in order
      // and each prefetch stops short of the next request.
      await Promise.all(
        [...byLane].map(async ([lane, { sourceId, stream, ranges }]) => {
          const requests = coalesceRanges(ranges);
          // Reversed clips and ping-pong backward passes read backwards, so prefetch goes that way.
          const previous = this.#lastStarts.get(lane);
          const backward =
            previous !== undefined &&
            requests[0].start < previous &&
            previous - requests[0].start <= TICKS_PER_SECOND;
          this.#lastStarts.set(lane, requests[0].start);
          for (let index = 0; index < requests.length; index += 1) {
            const { start, end } = requests[index];
            const neighbour = requests[backward ? index - 1 : index + 1];
            const gap = neighbour
              ? backward
                ? start - neighbour.end
                : neighbour.start - end
              : null;
            const prefetch =
              gap === null
                ? PREFETCH_TICKS
                : minBigInt(PREFETCH_TICKS, gap / 2n);
            const window = backward
              ? { start: start > prefetch ? start - prefetch : 0n, end }
              : { start, end: end + prefetch };
            await this.#supplyRange(
              engine,
              sourceId,
              stream,
              start,
              end,
              window,
              {
                forced: forced.has(sourceId),
                silent: silentSources.has(sourceId),
                generation,
                signal: combined.signal,
              },
            );
          }
        }),
      );
    } finally {
      if (running) this.#inFlight.delete(running);
      combined.dispose();
    }
    if (generation === this.#generation)
      this.#nowHeard(new Set(running.keys()));
  }

  /**
   * Opens the streams that the block at `startSample` reads and that no `supply` has opened yet,
   * and reads their first window. What fails is met again by the `supply` that needs it.
   */
  async prepare(startSample: number, signal: AbortSignal): Promise<void> {
    const engine = this.#engine;
    if (!engine || signal.aborted) return;
    const generation = this.#generation;
    const fresh = this.#needsAt(engine, startSample).filter(
      ({ sourceId, stream }, index, needs) =>
        needs.findIndex(
          (need) => need.sourceId === sourceId && need.stream === stream,
        ) === index &&
        !this.#decoders.has(laneKey(sourceId, stream)) &&
        this.#assetOf(sourceId)?.file !== undefined &&
        ![...this.#inFlight].some((running) => running.has(sourceId)),
    );
    if (fresh.length === 0) return;
    const running = new Map(
      fresh.map(({ sourceId, start }) => [sourceId, start]),
    );
    const combined = combineSignals(this.#controller.signal, signal);
    this.#inFlight.add(running);
    try {
      await Promise.all(
        fresh.map(({ sourceId, stream, start, end }) =>
          this.#supplyRange(
            engine,
            sourceId,
            stream,
            start,
            end,
            {
              start:
                start > PREPARE_STEP_TICKS ? start - PREPARE_STEP_TICKS : 0n,
              end: end + PREFETCH_TICKS,
            },
            {
              forced: false,
              silent: false,
              generation,
              signal: combined.signal,
            },
          ),
        ),
      );
    } finally {
      this.#inFlight.delete(running);
      combined.dispose();
      if (generation === this.#generation) this.#leaveIdle(running.keys());
    }
  }

  #needsAt(
    engine: AudioSupplyEngine,
    startSample: number,
  ): (TickRange & { sourceId: string; stream: number | undefined })[] {
    const needs = JSON.parse(
      engine.audioNeedsAhead(BigInt(startSample), PREPARED_FRAMES),
    ) as AudioNeedRecord[];
    return needs.map(({ sourceId, stream, startTicks, endTicks }) => ({
      sourceId,
      stream,
      start: BigInt(startTicks),
      end: BigInt(endTicks),
    }));
  }

  #leaveIdle(sources: Iterable<string>): void {
    for (const sourceId of sources) {
      if (this.#heard.has(sourceId)) continue;
      this.#idleWatch ??= this.#watchIdle();
      this.#unheardSince.set(sourceId, this.#idleWatch.elapsed());
    }
  }

  #nowHeard(sources: Set<string>): void {
    for (const sourceId of sources) this.#unheardSince.delete(sourceId);
    const before = this.#heard;
    this.#heard = sources;
    this.#leaveIdle(before);
    this.#releaseIdle();
  }

  #watchIdle(): ActiveStopwatch {
    const watch = new ActiveStopwatch(this.#clock);
    watch.onTick(() => this.#releaseIdle());
    return watch;
  }

  #releaseIdle(): void {
    const now = this.#idleWatch?.elapsed() ?? 0;
    let extra = this.#unheardSince.size - MAX_IDLE_SOURCES;
    for (const [sourceId, since] of this.#unheardSince) {
      if (extra <= 0 && now - since < IDLE_CLOSE_MS) break;
      extra -= 1;
      if ([...this.#inFlight].some((running) => running.has(sourceId)))
        continue;
      this.#unheardSince.delete(sourceId);
      this.#release(sourceId);
    }
    if (this.#unheardSince.size === 0) this.#forgetIdle();
  }

  #forgetIdle(): void {
    this.#idleWatch?.dispose();
    this.#idleWatch = null;
    this.#unheardSince.clear();
  }

  #release(sourceId: string): void {
    for (const [lane, entry] of this.#decoders)
      if (entry.sourceId === sourceId) {
        closeDecoder(entry.promise);
        this.#decoders.delete(lane);
        this.#lastStarts.delete(lane);
      }
    this.#trimmed.delete(sourceId);
    this.#engine?.releaseAudioSource(sourceId);
  }

  /**
   * Drops what the engine holds of `sourceId` well before `start`, short of the earliest tick any
   * running mix needs. Runs once per `TRIM_STEP_TICKS` of progress; seeking back resets it.
   */
  #trim(sourceId: string, start: bigint): void {
    const engine = this.#engine;
    if (!engine) return;
    let floor = start;
    for (const running of this.#inFlight) {
      const other = running.get(sourceId);
      if (other !== undefined) floor = minBigInt(floor, other);
    }
    const before = floor - KEEP_BEHIND_TICKS;
    if (before <= 0n) return;
    const last = this.#trimmed.get(sourceId);
    if (last !== undefined && before < last) {
      this.#trimmed.set(sourceId, before);
      return;
    }
    if (last !== undefined && before - last < TRIM_STEP_TICKS) return;
    engine.trimAudioBefore(sourceId, before);
    this.#trimmed.set(sourceId, before);
  }

  async #supplyRange(
    engine: AudioSupplyEngine,
    sourceId: string,
    stream: number | undefined,
    startTicks: bigint,
    endTicks: bigint,
    decodeWindow: TickRange,
    {
      forced,
      silent,
      generation,
      signal,
    }: {
      forced: boolean;
      silent: boolean;
      generation: number;
      signal: AbortSignal;
    },
  ): Promise<void> {
    const requiredStart = Math.max(
      0,
      ticksToSampleFloor(startTicks, this.#sampleRate) - 2,
    );
    const requiredEnd = ticksToSampleCeil(endTicks, this.#sampleRate) + 2;
    // The engine extends, replaces and drops windows itself, so ask what it holds.
    const uploadSilence = (planes: number): void =>
      engine.uploadAudioBlock(
        sourceId,
        BigInt(requiredStart),
        this.#sampleRate,
        planes,
        new Float32Array(planes * Math.max(1, requiredEnd - requiredStart)),
        false,
        stream,
      );
    if (silent) {
      uploadSilence(MAX_PLANES);
      return;
    }
    const retained = JSON.parse(
      engine.audioRetainedWindows(sourceId, stream),
    ) as AudioRetainedWindow[];
    if (
      !forced &&
      retained.some(
        (window) =>
          window.startSample <= requiredStart &&
          window.endSample >= requiredEnd,
      )
    )
      return;

    const asset = this.#assetOf(sourceId);
    if (!asset) throw new Error(`audio source ${sourceId} is unavailable`);
    // A page-made `AudioBuffer` is a single stream; another stream of it is covering silence.
    if (asset.audioBuffer && (stream ?? 0) > 0) {
      uploadSilence(MAX_PLANES);
      return;
    }
    if (asset.audioDecodable === false && !asset.audioBuffer) {
      // Undecodable here (`RuntimeAsset.audioDecodable`): silent, though the document keeps it.
      uploadSilence(streamPlanes(asset, stream));
      return;
    }
    const lane = laneKey(sourceId, stream);
    const silenced = this.#silentLanes.get(lane);
    if (silenced && silenced.file === asset.file) {
      uploadSilence(silenced.planes);
      return;
    }
    const replaced = (): boolean => {
      const current = this.#assetOf(sourceId);
      return !current || current.file !== asset.file;
    };
    let block: BrowserAudioBlock;
    try {
      block = asset.audioBuffer
        ? blockFromAudioBuffer(
            sourceId,
            asset.audioBuffer,
            decodeWindow.start,
            decodeWindow.end,
            this.#sampleRate,
            generation,
          )
        : await this.#decode(
            sourceId,
            stream,
            asset,
            decodeWindow.start,
            decodeWindow.end,
            generation,
            signal,
          );
    } catch (error) {
      if (!signal.aborted && replaced()) return;
      const planes = this.#silence(lane, sourceId, stream, asset, error);
      if (planes === null) throw error;
      uploadSilence(planes);
      return;
    }
    throwIfAborted(signal);
    if (generation !== this.#generation || replaced()) return;
    engine.uploadAudioBlock(
      sourceId,
      block.startSample,
      block.sampleRate,
      block.speakers ?? block.channels.length,
      flattenPlanes(block.channels),
      false,
      stream,
    );
  }

  /**
   * Marks `lane` silent when `error` says this browser cannot decode its stream or the file lacks
   * it, reporting it once; returns the planes its silence takes, or null to let `error` through.
   */
  #silence(
    lane: string,
    sourceId: string,
    stream: number | undefined,
    asset: AudioAssetLike,
    error: unknown,
  ): number | null {
    const code = errorCodeOf(error);
    if (
      !this.#onError ||
      !asset.file ||
      (code !== "DECODE_UNAVAILABLE" && code !== "AUDIO_STREAM_MISSING")
    )
      return null;
    const planes =
      code === "AUDIO_STREAM_MISSING"
        ? MAX_PLANES
        : streamPlanes(asset, stream);
    this.#silentLanes.set(lane, { file: asset.file, planes });
    const which = stream === undefined ? "" : ` (audio stream ${stream})`;
    const message = error instanceof Error ? error.message : String(error);
    this.#onError(
      new EditorError(
        "audio_unavailable",
        `The sound of ${sourceId}${which} cannot be played here (${message}); it plays silent`,
        "play",
        sourceId,
        true,
        { cause: error },
      ),
    );
    return planes;
  }

  async close(): Promise<void> {
    this.#controller.abort();
    this.#opening.abort();
    this.#generation += 1;
    this.#forgetIdle();
    const closing = [...this.#decoders.values()].map((entry) =>
      entry.promise.then((decoder) => decoder.close()).catch(() => {}),
    );
    this.#decoders.clear();
    this.#engine = null;
    await Promise.allSettled(closing);
  }

  async #decode(
    sourceId: string,
    stream: number | undefined,
    asset: AudioAssetLike,
    startTicks: bigint,
    endTicks: bigint,
    generation: number,
    signal: AbortSignal,
  ): Promise<BrowserAudioBlock> {
    if (!asset.file)
      throw new Error(`audio source ${sourceId} has no decodable file`);
    const lane = laneKey(sourceId, stream);
    let entry = this.#decoders.get(lane);
    if (!entry || entry.file !== asset.file) {
      if (entry) closeDecoder(entry.promise);
      entry = {
        sourceId,
        file: asset.file,
        // The engine's own resampler, as on native; alpha2/wasm is loaded by now.
        promise: MediabunnyAudioDecoder.open(
          sourceId,
          asset.file,
          engineBinding,
          {
            ...(stream === undefined ? {} : { stream }),
            signal: this.#opening.signal,
          },
        ),
      };
      // A failed open is not kept, so the next supply opens again (or plays silent).
      const opened = entry;
      opened.promise.catch(() => {
        if (this.#decoders.get(lane) === opened) this.#decoders.delete(lane);
      });
      this.#decoders.set(lane, entry);
    }
    const decoder = await raceAbort(entry.promise, signal);
    return decoder.refill(
      {
        sourceId,
        startMediaTimeTicks: startTicks,
        endMediaTimeTicks: endTicks,
        generation,
      },
      this.#sampleRate,
      signal,
    );
  }
}

/** Mixes one block through the engine, returning planar channels. */
export function mixBlock(
  engine: Pick<AudioMixEngine, "renderAudio" | "audioChannels">,
  startSample: number,
  frames: number,
  playing = true,
): Float32Array[] {
  const flat = engine.renderAudio(BigInt(startSample), frames, playing);
  const channels = engine.audioChannels();
  const planes: Float32Array[] = [];
  for (let channel = 0; channel < channels; channel += 1) {
    planes.push(flat.subarray(channel * frames, (channel + 1) * frames));
  }
  return planes;
}

/** Sources the most recent mix could not read, as reported by the engine. */
export function missingAudioSources(
  engine: Pick<AudioMixEngine, "audioMissingSources">,
): string[] {
  try {
    return JSON.parse(engine.audioMissingSources()) as string[];
  } catch {
    return [];
  }
}

const RING_SECONDS = 0.5;
const PUMP_INTERVAL_MS = 40;
const RENDER_QUANTUM_FRAMES = 128;
/** Mixes in a row that may wait for the same missing sources before they play silent. */
const MAX_WAITING_MIXES = 3;
const MIX_BLOCK_FRAMES = 1024;
const VOLUME_TIME_CONSTANT_SECONDS = 0.01;

interface PlayedRange {
  readonly start: number;
  readonly end: number;
  readonly loop: boolean;
}

/**
 * Preview transport for engine-mixed audio. A timer keeps the shared ring ahead of the audio
 * thread; the worklet applies no second master chain.
 */
export class EngineAudioMixer {
  readonly runtimeAssets: RuntimeAssets;
  #enabled = true;
  #clock: AudioPlaybackClock | null = null;
  #onInterrupted: ((state: AudioContextState) => void) | null = null;
  /** User A/V offset in milliseconds, for output delay the browser does not report. */
  #offsetMs = 0;
  #context: AudioContext | null = null;
  #node: AudioWorkletNode | null = null;
  #volume: GainNode | null = null;
  #setup: Promise<void> | null = null;
  #ring: AudioRingBuffer | null = null;
  #pump: AudioPump | null = null;
  #range: PlayedRange | null = null;
  #timer: ReturnType<typeof setInterval> | null = null;
  #transport = new AbortController();
  #engine: AudioMixEngine | null = null;
  #supplier: AudioWindowSupplier | null = null;
  #sampleRate = 48000;
  #onUnderrun: (() => void) | null = null;
  #onError: ((error: unknown) => void) | null = null;
  #priming = false;
  #projectVersion = 0;
  #silentSources = new Set<string>();
  #onLevels: ((levels: AudioLevels) => void) | null = null;
  #levelQueue: { readonly run: number; readonly levels: AudioLevels }[] = [];
  #levelTimer: ReturnType<typeof setTimeout> | null = null;
  volume = 1;

  /**
   * `onInterrupted` is called after the mixer stops because output stopped under playing audio
   * (context suspended or interrupted by the system, as when another app takes the device).
   */
  constructor(
    runtimeAssets: RuntimeAssets = {},
    { enabled = true, onInterrupted }: EngineAudioMixerOptions = {},
  ) {
    this.runtimeAssets = runtimeAssets;
    this.#enabled = enabled;
    this.#onInterrupted = onInterrupted ?? null;
  }

  /** The tick heard; in a looped range it counts on past the end, one length of the range a pass. */
  get tick(): number | null {
    if (!this.#clock) return null;
    const run = this.#clock.runSample;
    const samples = this.#pump?.range;
    const sample = loopedSample(run, samples);
    const passes =
      samples && this.#range && sample !== run
        ? Math.round((run - sample) / (samples.end - samples.start)) *
          (this.#range.end - this.#range.start)
        : 0;
    return (
      passes +
      Math.trunc((sample * Number(TICKS_PER_SECOND)) / this.#sampleRate)
    );
  }

  get waiting(): boolean {
    return (
      this.#clock !== null &&
      this.#context?.state === "running" &&
      (this.#ring?.available ?? 0) < RENDER_QUANTUM_FRAMES
    );
  }

  /** Where the playing clock's output latency comes from (`AudioLatencySource`), else null. */
  get latencySource(): AudioLatencySource | null {
    return this.#clock?.latencySource ?? null;
  }

  /** Sets the A/V offset in milliseconds (positive shows the picture later), playing or not. */
  setLatencyOffset(ms: number): void {
    this.#offsetMs = ms;
    if (this.#clock) this.#clock.latencyOffsetSeconds = ms / 1000;
  }

  get supported(): boolean {
    return this.#enabled && canShareAudioMemory();
  }

  get context(): AudioContext | null {
    return this.#context;
  }

  /**
   * Associates a loaded project with the preview mixer. Safe to call again. Worklet creation waits
   * for `resume()`, since a suspended AudioContext may not construct an AudioWorkletProcessor
   * before a user gesture.
   */
  async attach(
    engine: AudioMixEngine,
    project: AudioProjectLike,
    supplier: AudioWindowSupplier,
    onUnderrun?: (() => void) | null,
    onError?: ((error: unknown) => void) | null,
  ): Promise<boolean> {
    this.stop();
    if (!this.supported) return false;
    const sampleRate = project.settings.sample_rate;
    if (this.#context && this.#sampleRate !== sampleRate) await this.close();
    // Continue across gaps of a block or less instead of replaying effect history; seeks reset and
    // export is exact either way.
    engine.setAudioContinuity("continue-small-gaps");
    this.#engine = engine;
    this.#supplier = supplier;
    this.#onUnderrun = onUnderrun ?? null;
    this.#onError = onError ?? null;
    this.#sampleRate = sampleRate;
    if (this.#onLevels) engine.setAudioLevels(true);
    if (this.#node) await configureEngineMixedAudio(this.#node);
    return true;
  }

  /**
   * Plays on with `project`, another version of the playing one, which `engine` has just loaded.
   * What is already buffered is heard first. Returns `false`, changing nothing, unless sound is
   * playing from `engine` and `supplier` at the project's sample rate.
   */
  update(
    engine: AudioMixEngine,
    project: AudioProjectLike,
    supplier: AudioWindowSupplier,
  ): boolean {
    if (
      this.#pump === null ||
      this.#clock === null ||
      this.#engine !== engine ||
      this.#supplier !== supplier ||
      this.#sampleRate !== project.settings.sample_rate
    )
      return false;
    for (const id of supplier.update(engine, project))
      this.#silentSources.delete(id);
    this.#projectVersion += 1;
    return true;
  }

  async #create(context: AudioContext): Promise<void> {
    const wasm = await loadAlpha2AudioWorkletWasm(
      this.runtimeAssets.audioWasmUrl,
    );
    const node = await Alpha2AudioWorkletHost.create(context, wasm, {
      processorUrl: this.runtimeAssets.workletUrl,
      numberOfInputs: 0,
      outputChannelCount: [2],
      projectSampleRate: this.#sampleRate,
    });
    node.port.addEventListener("message", (event: MessageEvent) => {
      const data = event.data as { type?: unknown } | null;
      if (data?.type === "alpha2-underrun" && !this.#priming)
        this.#onUnderrun?.();
    });
    const volume = context.createGain();
    volume.gain.value = this.volume;
    node.connect(volume);
    volume.connect(context.destination);
    this.#ring = AudioRingBuffer.create(
      2,
      Math.ceil(this.#sampleRate * RING_SECONDS),
    );
    // Play only once the node plays the ring, or a quantum runs absent input through the master.
    try {
      await useAudioRing(node, this.#ring.transfer);
      await configureEngineMixedAudio(node);
    } catch (error) {
      disposeAudioWorklet(node);
      volume.disconnect();
      this.#ring = null;
      throw error;
    }
    this.#node = node;
    this.#volume = volume;
  }

  #beginSetup(context: AudioContext): Promise<void> {
    if (this.#setup) return this.#setup;
    const setup = this.#create(context);
    this.#setup = setup;
    // A rejected setup must be retryable on a later Play, even if its caller was interrupted.
    void setup.catch(() => {
      if (this.#setup === setup) this.#setup = null;
    });
    return setup;
  }

  setMasterVolume(value: number): void {
    this.volume = value;
    if (!this.#volume) return;
    const { gain, context } = this.#volume;
    if (this.#clock)
      gain.setTargetAtTime(
        value,
        context.currentTime,
        VOLUME_TIME_CONSTANT_SECONDS,
      );
    else gain.setValueAtTime(value, context.currentTime);
  }

  /**
   * Measures levels while `listener` is set and calls it with each block's levels as the block is
   * heard (`AudioLevels`); `null` stops measuring. Levels are the project's, before the monitor
   * volume.
   */
  setLevelsListener(listener: ((levels: AudioLevels) => void) | null): void {
    this.#onLevels = listener ?? null;
    this.#engine?.setAudioLevels(this.#onLevels !== null);
    if (this.#onLevels === null) this.#clearLevels();
  }

  #queueLevels(json: string, passed: number): void {
    const blocks = new Map<
      number,
      {
        timelineSample: number;
        frames: number;
        nodes: {
          node: AudioNodeRef | "master";
          peak: readonly [number, number];
          rms: readonly [number, number];
        }[];
      }
    >();
    const raw = JSON.parse(json) as RawAudioLevelRecord[];
    for (const { node, startSample, frames, peak, rms } of raw) {
      const block = blocks.get(startSample) ?? {
        timelineSample: startSample,
        frames,
        nodes: [],
      };
      block.nodes.push({ node: node ?? "master", peak, rms });
      blocks.set(startSample, block);
    }
    for (const levels of blocks.values()) {
      const run = levels.timelineSample + passed;
      const at = this.#levelQueue.findIndex((queued) => queued.run > run);
      this.#levelQueue.splice(at < 0 ? this.#levelQueue.length : at, 0, {
        run,
        levels,
      });
    }
    this.#scheduleLevels();
  }

  #scheduleLevels(): void {
    const next = this.#levelQueue[0];
    if (this.#levelTimer !== null || !this.#clock || !next) return;
    const wait = ((next.run - this.#clock.runSample) / this.#sampleRate) * 1000;
    this.#levelTimer = setTimeout(
      () => {
        this.#levelTimer = null;
        this.#deliverLevels();
      },
      Math.max(0, wait),
    );
  }

  #deliverLevels(): void {
    const listener = this.#onLevels;
    if (!this.#clock || !listener) return;
    const heard = this.#clock.runSample;
    while (this.#levelQueue.length > 0 && this.#levelQueue[0].run <= heard) {
      const next = this.#levelQueue.shift();
      if (!next) break;
      callListener(listener, next.levels);
    }
    this.#scheduleLevels();
  }

  #clearLevels(): void {
    if (this.#levelTimer !== null) clearTimeout(this.#levelTimer);
    this.#levelTimer = null;
    this.#levelQueue = [];
  }

  async resume(): Promise<void> {
    if (!this.supported || !this.#engine) return;
    // Construct and resume before the first await to keep Play's user activation.
    let context = this.#context;
    if (!context) {
      const created = new AudioContext({ sampleRate: this.#sampleRate });
      created.addEventListener("statechange", () => {
        // Only while playing; stopping clears the clock, so a stop reports once.
        if (!this.#clock || this.#context !== created) return;
        if (created.state !== "suspended" && created.state !== "interrupted")
          return;
        this.stop();
        this.#onInterrupted?.(created.state);
      });
      context = created;
    }
    this.#context = context;
    const resumed =
      context.state === "running" || context.state === "closed"
        ? Promise.resolve()
        : context.resume();
    const setup = this.#node ? Promise.resolve() : this.#beginSetup(context);
    await Promise.all([resumed, setup]);
  }

  /**
   * Starts pumping mixed audio from timeline tick `fromTick`, a non-negative integer. Nothing sounds
   * past the end of `range`, or it plays on from its start without a gap; `null` has no end.
   */
  async start(
    fromTick: number,
    rate = 1,
    range: PlayedRange | null = null,
  ): Promise<void> {
    const startingSignal = this.#transport.signal;
    await this.resume();
    if (startingSignal.aborted) return;
    if (
      !this.#node ||
      !this.#ring ||
      !this.#engine ||
      !this.#supplier ||
      !this.#context
    )
      return;
    // Playback rate is preview-only; the engine always mixes at 1x.
    if (rate !== 1) {
      this.stop();
      return;
    }
    this.stop();
    const signal = this.#transport.signal;
    const startSample = playbackStartSample(fromTick, this.#sampleRate);
    this.#pump = new AudioPump(
      this.#source(this.#engine, this.#supplier, signal),
      this.#ring,
      startSample,
      {
        blockFrames: MIX_BLOCK_FRAMES,
        targetFrames: Math.floor(this.#ring.capacity * 0.75),
        range: this.#samplesOf(range),
      },
    );
    this.#range = range;
    this.#ring.clear();
    this.#priming = true;
    try {
      // Cleared before the first sample from the new position reaches the worklet.
      await resetAudioWorklet(this.#node);
      if (signal.aborted) return;
      this.#engine.resetAudio();
      await this.#pump.fill();
    } catch (error) {
      // A stop or close during the first block's decode ends this start quietly.
      if (signal.aborted) return;
      // Nothing may play from a ring this start filled in part.
      this.stop();
      throw error;
    } finally {
      if (this.#transport.signal === signal) this.#priming = false;
    }
    if (signal.aborted) return;
    this.#clock = new AudioPlaybackClock(
      this.#pump,
      this.#ring,
      this.#context,
      {
        processing: Alpha2AudioWorkletHost.latency(this.#node),
        latencyOffsetSeconds: this.#offsetMs / 1000,
      },
    );
    this.#scheduleLevels();
    this.#timer = setInterval(() => {
      void this.#pump?.fill().catch((error: unknown) => {
        if (error instanceof Error && error.name === "AbortError") return;
        this.stop();
        this.#onError?.(error);
      });
    }, PUMP_INTERVAL_MS);
  }

  /**
   * Plays `range` from now on, without a break. Returns `false`, changing nothing, when sound that
   * is mixed already would be another or nothing plays: then only a new start plays it.
   */
  setRange(range: PlayedRange): boolean {
    const used = this.#range;
    const pump = this.#pump;
    if (!used || !pump || !this.#clock) return false;
    const [from, to] = [this.#samplesOf(used), this.#samplesOf(range)];
    if (
      used.loop !== range.loop ||
      (range.loop && used.start !== range.start) ||
      pump.position > from.end ||
      pump.position + MIX_BLOCK_FRAMES > to.end
    )
      return false;
    pump.setRange(to);
    this.#range = range;
    return true;
  }

  #samplesOf(range: PlayedRange): AudioPumpRange;
  #samplesOf(range: PlayedRange | null): AudioPumpRange | null;
  #samplesOf(range: PlayedRange | null): AudioPumpRange | null {
    if (range === null) return null;
    const start = playbackStartSample(range.start, this.#sampleRate);
    const end = playbackStartSample(range.end, this.#sampleRate);
    return { start, end: Math.max(start + 1, end), loop: range.loop };
  }

  stop(): void {
    this.#clock = null;
    this.#transport.abort(
      new DOMException("Audio transport stopped", "AbortError"),
    );
    this.#transport = new AbortController();
    if (this.#timer !== null) clearInterval(this.#timer);
    this.#timer = null;
    this.#pump = null;
    this.#range = null;
    this.#priming = false;
    this.#ring?.clear();
    this.#clearLevels();
  }

  async close(): Promise<void> {
    this.stop();
    // Let in-flight setup settle so it cannot resurrect a closed node.
    await this.#setup?.catch(() => {});
    this.#setup = null;
    if (this.#node) disposeAudioWorklet(this.#node);
    this.#node = null;
    this.#volume?.disconnect();
    this.#volume = null;
    this.#ring = null;
    await this.#context?.close();
    this.#context = null;
    this.#supplier = null;
  }

  #source(
    engine: AudioMixEngine,
    supplier: AudioWindowSupplier,
    signal: AbortSignal,
  ): TimelineAudioSource {
    const onError = this.#onError;
    let waitingFor = "",
      waits = 0;
    let preparedTo: number | null = null;
    const prepareAhead = (from: number): void => {
      const step = this.#sampleRate * PREPARE_STEP_SECONDS;
      const end = from + this.#sampleRate * PREPARE_AHEAD_SECONDS;
      const range = this.#pump?.range;
      for (preparedTo ??= from; preparedTo + step <= end;) {
        const at = loopedSample(preparedTo + step, range);
        if (range && at >= range.end) return;
        if (range && at < loopedSample(preparedTo, range))
          supplier.prepare(range.start, signal).catch(() => {});
        preparedTo += step;
        supplier.prepare(at, signal).catch(() => {});
      }
    };
    const silent = (this.#silentSources = new Set<string>());
    return {
      sampleRate: this.#sampleRate,
      channels: 2,
      mix: async (startSample, frames) => {
        const version = this.#projectVersion;
        const run = this.#pump?.position ?? startSample;
        const supply = (): Promise<void> =>
          supplier.supply(startSample, frames, {
            signal,
            silentSources: silent,
          });
        await supply();
        if (version !== this.#projectVersion) await supply();
        let planes = mixBlock(engine, startSample, frames, true);
        let missing = missingAudioSources(engine);
        if (missing.length > 0) {
          await supplier.supply(startSample, frames, {
            signal,
            forceSources: missing,
            silentSources: silent,
          });
          planes = mixBlock(engine, startSample, frames, true);
          missing = missingAudioSources(engine);
        }
        prepareAhead(run + frames);
        const key = JSON.stringify([...missing].sort());
        waits = missing.length > 0 && key === waitingFor ? waits + 1 : 1;
        waitingFor = missing.length > 0 ? key : "";
        if (missing.length > 0 && waits <= MAX_WAITING_MIXES)
          return { kind: "waiting", missingSources: missing };
        if (missing.length > 0) {
          // A source that never arrives would hold the other lanes back forever.
          for (const id of missing) silent.add(id);
          onError?.(
            new EditorError(
              "audio_unavailable",
              `No sound arrives from ${missing.join(", ")}; ${missing.length === 1 ? "it plays" : "they play"} silent until playback starts again`,
              "play",
              missing[0],
            ),
          );
          await supplier.supply(startSample, frames, {
            signal,
            forceSources: missing,
            silentSources: silent,
          });
          planes = mixBlock(engine, startSample, frames, true);
          waitingFor = "";
          waits = 0;
        }
        if (this.#onLevels && !signal.aborted)
          this.#queueLevels(engine.audioLevels(), run - startSample);
        return { kind: "mixed", planes };
      },
    };
  }
}

function errorCodeOf(error: unknown): unknown {
  if (typeof error !== "object" || error === null || !("code" in error))
    return undefined;
  return (error as { code?: unknown }).code;
}

function blockFromAudioBuffer(
  sourceId: string,
  buffer: AudioBuffer,
  startTicks: bigint,
  endTicks: bigint,
  sampleRate: number,
  generation: number,
): BrowserAudioBlock {
  if (buffer.sampleRate !== sampleRate)
    throw new Error(
      `generated audio ${sourceId} uses ${buffer.sampleRate} Hz, expected ${sampleRate} Hz`,
    );
  const first = Math.max(0, ticksToSampleFloor(startTicks, sampleRate) - 2);
  const last = Math.max(first + 1, ticksToSampleCeil(endTicks, sampleRate) + 2);
  const channels = Array.from(
    { length: Math.min(MAX_PLANES, buffer.numberOfChannels) },
    (_, channel) => {
      const output = new Float32Array(last - first);
      const sourceStart = Math.min(buffer.length, first);
      const sourceEnd = Math.min(buffer.length, last);
      if (sourceEnd > sourceStart) {
        output.set(
          buffer.getChannelData(channel).subarray(sourceStart, sourceEnd),
          sourceStart - first,
        );
      }
      return output;
    },
  );
  return {
    sourceId,
    startSample: BigInt(first),
    generation,
    sampleRate,
    channels,
  };
}

/**
 * Planes stream `stream` of `asset` decodes to (the default stream when undefined), from its
 * recorded facts; 1 when they are unknown.
 */
function streamPlanes(
  asset: AudioAssetLike,
  stream: number | undefined,
): number {
  const streams = asset.audioStreams ?? [];
  const facts =
    stream === undefined
      ? (streams.find((each) => each.default) ?? streams[0])
      : streams[stream];
  const channels = facts?.channels;
  return typeof channels === "number" &&
    Number.isInteger(channels) &&
    channels > 0
    ? Math.min(MAX_PLANES, channels)
    : 1;
}

function flattenPlanes(channels: readonly Float32Array[]): Float32Array {
  const frames = channels[0]?.length ?? 0;
  const flat = new Float32Array(channels.length * frames);
  for (let channel = 0; channel < channels.length; channel += 1)
    flat.set(channels[channel], channel * frames);
  return flat;
}

/**
 * The first sample at or after `tick`. The audio clock reports the tick at or before the sample
 * heard, so rounding to nearest could be heard a frame early.
 */
export function playbackStartSample(tick: number, sampleRate: number): number {
  return ticksToSampleCeil(BigInt(Math.max(0, tick)), sampleRate);
}

function ticksToSampleFloor(ticks: bigint, sampleRate: number): number {
  return Number((ticks * BigInt(sampleRate)) / TICKS_PER_SECOND);
}

function ticksToSampleCeil(ticks: bigint, sampleRate: number): number {
  const rate = BigInt(sampleRate);
  return Number((ticks * rate + TICKS_PER_SECOND - 1n) / TICKS_PER_SECOND);
}

function closeDecoder(promise: Promise<MediabunnyAudioDecoder>): void {
  void promise.then((decoder) => decoder.close()).catch(() => {});
}

function combineSignals(
  primary: AbortSignal,
  secondary?: AbortSignal,
): { signal: AbortSignal; dispose(): void } {
  const controller = new AbortController();
  const abort = (signal: AbortSignal): void =>
    controller.abort(
      signal.reason ?? new DOMException("Audio decode aborted", "AbortError"),
    );
  const onPrimary = (): void => abort(primary);
  const onSecondary = (): void => {
    if (secondary) abort(secondary);
  };
  if (primary.aborted) abort(primary);
  else primary.addEventListener("abort", onPrimary, { once: true });
  if (secondary?.aborted) abort(secondary);
  else secondary?.addEventListener("abort", onSecondary, { once: true });
  return {
    signal: controller.signal,
    dispose() {
      primary.removeEventListener("abort", onPrimary);
      secondary?.removeEventListener("abort", onSecondary);
    },
  };
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted)
    throw (
      signal.reason ?? new DOMException("Audio decode aborted", "AbortError")
    );
}
