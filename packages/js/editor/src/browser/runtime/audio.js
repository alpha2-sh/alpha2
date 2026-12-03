// Timeline audio. The engine owns the mix (gain, fades, panning, buses, limiter); this module only
// moves samples, so preview and export cannot drift apart.
//
// Preview needs `SharedArrayBuffer`, so the page must be cross-origin isolated (COOP/COEP).
// Without isolation, preview is silent and export still writes engine-mixed audio.

import {
  AudioPlaybackClock,
  AudioPump,
  AudioRingBuffer,
  canShareAudioMemory,
} from "alpha2/audio-timeline";
import {
  Alpha2AudioWorkletHost,
  configureEngineMixedAudio,
  disposeAudioWorklet,
  loadAlpha2AudioWorkletWasm,
  resetAudioWorklet,
  useAudioRing,
} from "alpha2/audio-worklet";
import { MediabunnyAudioDecoder } from "alpha2/mediabunny";
import { EditorError } from "../../core/document.js";
import * as engineBinding from "alpha2/wasm";

const TICKS_PER_SECOND = 120_000n;
/** Most planes an audio upload carries (the engine's limit). */
const MAX_PLANES = 24;
const PREFETCH_TICKS = 2n * TICKS_PER_SECOND;
/** How much of a source is kept behind the earliest tick a mix reads (backward prefetch). */
const KEEP_BEHIND_TICKS = PREFETCH_TICKS;
/** How far that point moves forward before the source is trimmed again. */
const TRIM_STEP_TICKS = PREFETCH_TICKS;

/** Sorts a source's needed tick ranges, joining those closer than a prefetch into one window. */
function coalesceRanges(ranges) {
  const sorted = [...ranges].sort((a, b) =>
    a.start < b.start ? -1 : a.start > b.start ? 1 : 0,
  );
  const merged = [];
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

function minBigInt(a, b) {
  return a < b ? a : b;
}

/** One audio stream of a source as `audioNeeds` names it; `stream` is undefined for the default. */
function laneKey(sourceId, stream) {
  return stream === undefined ? sourceId : JSON.stringify([sourceId, stream]);
}

/**
 * Sources that contribute to the mix, with their browser-side asset. A video file with a sound
 * track declares `has_audio`, so its clip on a video track is mixed without a separate audio clip.
 */
export function audibleSources(project, library) {
  const items = [];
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
  #library;
  #onError;
  /** Silent streams by `laneKey`, each with the file found unplayable and the planes uploaded. */
  #silentLanes = new Map();
  #engine = null;
  #sampleRate = 48_000;
  #generation = 0;
  #controller = new AbortController();
  /** Open decoders by `laneKey`. */
  #decoders = new Map();
  /** Per source stream (`laneKey`), the earliest tick the previous request needed. */
  #lastStarts = new Map();
  /** Per source, the tick the engine's audio was last trimmed below (or would have been). */
  #trimmed = new Map();
  /** The earliest tick each running `supply` needs, per source. */
  #inFlight = new Set();

  constructor(library, { onError } = {}) {
    this.#library = library;
    this.#onError = onError ?? null;
  }

  configure(engine, project) {
    this.#controller.abort(new DOMException("Project reloaded", "AbortError"));
    this.#controller = new AbortController();
    this.#engine = engine;
    this.#sampleRate = project.settings.sample_rate;
    this.#generation += 1;
    this.#lastStarts.clear();
    this.#trimmed.clear();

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

  /**
   * Uploads what the engine needs for `frames` samples from `startSample`. `forceSources` are
   * uploaded again even where the engine holds a window; `silentSources` are uploaded as silence
   * that covers any channel map.
   */
  async supply(
    startSample,
    frames,
    { signal, forceSources = [], silentSources = new Set() } = {},
  ) {
    const engine = this.#engine;
    if (!engine) throw new Error("audio supplier has no loaded project");
    throwIfAborted(signal);
    const generation = this.#generation;
    const combined = combineSignals(this.#controller.signal, signal);
    let running = null;
    try {
      const needs = JSON.parse(engine.audioNeeds(BigInt(startSample), frames));
      const forced = new Set(forceSources);
      const byLane = new Map();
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
      const earliest = new Map();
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
            await this.#supplyRange(sourceId, stream, start, end, window, {
              forced: forced.has(sourceId),
              silent: silentSources.has(sourceId),
              generation,
              signal: combined.signal,
            });
          }
        }),
      );
    } finally {
      if (running) this.#inFlight.delete(running);
      combined.dispose();
    }
  }

  /**
   * Drops what the engine holds of `sourceId` well before `start`, short of the earliest tick any
   * running mix needs. Runs once per `TRIM_STEP_TICKS` of progress; seeking back resets it.
   */
  #trim(sourceId, start) {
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
    this.#engine.trimAudioBefore(sourceId, before);
    this.#trimmed.set(sourceId, before);
  }

  async #supplyRange(
    sourceId,
    stream,
    startTicks,
    endTicks,
    decodeWindow,
    { forced, silent, generation, signal },
  ) {
    const engine = this.#engine;
    const requiredStart = Math.max(
      0,
      ticksToSampleFloor(startTicks, this.#sampleRate) - 2,
    );
    const requiredEnd = ticksToSampleCeil(endTicks, this.#sampleRate) + 2;
    // The engine extends, replaces and drops windows itself, so ask what it holds.
    const uploadSilence = (planes) =>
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
    if (
      !forced &&
      JSON.parse(engine.audioRetainedWindows(sourceId, stream)).some(
        (window) =>
          window.startSample <= requiredStart &&
          window.endSample >= requiredEnd,
      )
    )
      return;

    const asset = this.#library.get(sourceId);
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
    let block;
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
      const planes = this.#silence(lane, sourceId, stream, asset, error);
      if (planes === null) throw error;
      uploadSilence(planes);
      return;
    }
    throwIfAborted(signal);
    if (generation !== this.#generation) return;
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
  #silence(lane, sourceId, stream, asset, error) {
    const code = error?.code;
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
    this.#onError(
      new EditorError(
        "audio_unavailable",
        `The sound of ${sourceId}${which} cannot be played here (${error.message}); it plays silent`,
        "play",
        sourceId,
        true,
        { cause: error },
      ),
    );
    return planes;
  }

  async close() {
    this.#controller.abort();
    this.#generation += 1;
    const closing = [...this.#decoders.values()].map((entry) =>
      entry.promise.then((decoder) => decoder.close()).catch(() => {}),
    );
    this.#decoders.clear();
    this.#engine = null;
    await Promise.allSettled(closing);
  }

  async #decode(
    sourceId,
    stream,
    asset,
    startTicks,
    endTicks,
    generation,
    signal,
  ) {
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
          stream === undefined ? {} : { stream },
        ),
      };
      // A failed open is not kept, so the next supply opens again (or plays silent).
      const opened = entry;
      opened.promise.catch(() => {
        if (this.#decoders.get(lane) === opened) this.#decoders.delete(lane);
      });
      this.#decoders.set(lane, entry);
    }
    const decoder = await entry.promise;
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
export function mixBlock(engine, startSample, frames, playing = true) {
  const flat = engine.renderAudio(BigInt(startSample), frames, playing);
  const channels = engine.audioChannels();
  const planes = [];
  for (let channel = 0; channel < channels; channel += 1) {
    planes.push(flat.subarray(channel * frames, (channel + 1) * frames));
  }
  return planes;
}

/** Sources the most recent mix could not read, as reported by the engine. */
export function missingAudioSources(engine) {
  try {
    return JSON.parse(engine.audioMissingSources());
  } catch {
    return [];
  }
}

const RING_SECONDS = 0.5;
const PUMP_INTERVAL_MS = 40;
/** Mixes in a row that may wait for the same missing sources before they play silent. */
const MAX_WAITING_MIXES = 3;

/**
 * Preview transport for engine-mixed audio. A timer keeps the shared ring ahead of the audio
 * thread; the worklet applies no second master chain.
 */
export class EngineAudioMixer {
  /**
   * `onInterrupted` is called after the mixer stops because output stopped under playing audio
   * (context suspended or interrupted by the system, as when another app takes the device).
   */
  constructor(runtimeAssets = {}, { enabled = true, onInterrupted } = {}) {
    this.runtimeAssets = runtimeAssets;
    this.#enabled = enabled;
    this.#onInterrupted = onInterrupted ?? null;
  }
  #enabled = true;
  #clock = null;
  #onInterrupted = null;
  /** User A/V offset in milliseconds, for output delay the browser does not report. */
  #offsetMs = 0;
  get tick() {
    return this.#clock ? Number(this.#clock.timelineTicks) : null;
  }

  /** Where the playing clock's output latency comes from (`AudioLatencySource`), else null. */
  get latencySource() {
    return this.#clock?.latencySource ?? null;
  }

  /** Sets the A/V offset in milliseconds (positive shows the picture later), playing or not. */
  setLatencyOffset(ms) {
    this.#offsetMs = ms;
    if (this.#clock) this.#clock.latencyOffsetSeconds = ms / 1000;
  }
  #context = null;
  #node = null;
  #setup = null;
  #ring = null;
  #pump = null;
  #timer = 0;
  #transport = new AbortController();
  #engine = null;
  #supplier = null;
  #sampleRate = 48000;
  #onUnderrun = null;
  #onError = null;
  #priming = false;
  #onLevels = null;
  #levelQueue = [];
  #levelTimer = 0;
  volume = 1;

  get supported() {
    return this.#enabled && canShareAudioMemory();
  }

  get context() {
    return this.#context;
  }

  /**
   * Associates a loaded project with the preview mixer. Safe to call again. Worklet creation waits
   * for `resume()`, since a suspended AudioContext may not construct an AudioWorkletProcessor
   * before a user gesture.
   */
  async attach(engine, project, supplier, onUnderrun, onError) {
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

  async #create(context) {
    const wasm = await loadAlpha2AudioWorkletWasm(
      this.runtimeAssets.audioWasmUrl,
    );
    const node = await Alpha2AudioWorkletHost.create(context, wasm, {
      processorUrl: this.runtimeAssets.workletUrl,
      numberOfInputs: 0,
      outputChannelCount: [2],
      projectSampleRate: this.#sampleRate,
    });
    node.port.addEventListener("message", (event) => {
      if (event.data?.type === "alpha2-underrun" && !this.#priming)
        this.#onUnderrun?.();
    });
    node.connect(context.destination);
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
      this.#ring = null;
      throw error;
    }
    this.#node = node;
  }

  #beginSetup(context) {
    if (this.#setup) return this.#setup;
    const setup = this.#create(context);
    this.#setup = setup;
    // A rejected setup must be retryable on a later Play, even if its caller was interrupted.
    void setup.catch(() => {
      if (this.#setup === setup) this.#setup = null;
    });
    return setup;
  }

  setMasterVolume(value) {
    this.volume = value;
  }

  /**
   * Measures levels while `listener` is set and calls it with each block's levels as the block is
   * heard (`AudioLevels`); `null` stops measuring. Levels are the project's, before the monitor
   * volume.
   */
  setLevelsListener(listener) {
    this.#onLevels = listener ?? null;
    this.#engine?.setAudioLevels(this.#onLevels !== null);
    if (this.#onLevels === null) this.#clearLevels();
  }

  #queueLevels(json) {
    const blocks = new Map();
    for (const { node, startSample, frames, peak, rms } of JSON.parse(json)) {
      const block = blocks.get(startSample) ?? {
        timelineSample: startSample,
        frames,
        nodes: [],
      };
      block.nodes.push({ node: node ?? "master", peak, rms });
      blocks.set(startSample, block);
    }
    for (const block of blocks.values()) {
      const at = this.#levelQueue.findIndex(
        (queued) => queued.timelineSample > block.timelineSample,
      );
      this.#levelQueue.splice(at < 0 ? this.#levelQueue.length : at, 0, block);
    }
    this.#scheduleLevels();
  }

  #scheduleLevels() {
    const next = this.#levelQueue[0];
    if (this.#levelTimer || !this.#clock || !next) return;
    const wait =
      ((next.timelineSample - this.#clock.sample) / this.#sampleRate) * 1000;
    this.#levelTimer = setTimeout(
      () => {
        this.#levelTimer = 0;
        this.#deliverLevels();
      },
      Math.max(0, wait),
    );
  }

  #deliverLevels() {
    const listener = this.#onLevels;
    if (!this.#clock || !listener) return;
    const heard = this.#clock.sample;
    while (
      this.#levelQueue.length > 0 &&
      this.#levelQueue[0].timelineSample <= heard
    ) {
      const levels = this.#levelQueue.shift();
      try {
        listener(levels);
      } catch (error) {
        queueMicrotask(() => {
          throw error;
        });
      }
    }
    this.#scheduleLevels();
  }

  #clearLevels() {
    if (this.#levelTimer) clearTimeout(this.#levelTimer);
    this.#levelTimer = 0;
    this.#levelQueue = [];
  }

  async resume() {
    if (!this.supported || !this.#engine) return;
    // Construct and resume before the first await to keep Play's user activation.
    let context = this.#context;
    if (!context) {
      context = new AudioContext({ sampleRate: this.#sampleRate });
      context.addEventListener("statechange", () => {
        // Only while playing; stopping clears the clock, so a stop reports once.
        if (!this.#clock || this.#context !== context) return;
        if (context.state !== "suspended" && context.state !== "interrupted")
          return;
        this.stop();
        this.#onInterrupted?.(context.state);
      });
    }
    this.#context = context;
    const resumed =
      context.state === "suspended" ? context.resume() : Promise.resolve();
    const setup = this.#node ? Promise.resolve() : this.#beginSetup(context);
    await Promise.all([resumed, setup]);
  }

  /** Starts pumping mixed audio from timeline tick `fromTick`, a non-negative integer. */
  async start(fromTick, rate = 1) {
    const startingSignal = this.#transport.signal;
    await this.resume();
    if (startingSignal.aborted) return;
    if (!this.#node || !this.#ring || !this.#engine) return;
    // Playback rate is preview-only; the engine always mixes at 1x.
    if (rate !== 1) {
      this.stop();
      return;
    }
    this.stop();
    const signal = this.#transport.signal;
    const startSample = playbackStartSample(fromTick, this.#sampleRate);
    this.#pump = new AudioPump(this.#source(signal), this.#ring, startSample, {
      blockFrames: 1024,
      targetFrames: Math.floor(this.#ring.capacity * 0.75),
    });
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
      void this.#pump?.fill().catch((error) => {
        if (error?.name === "AbortError") return;
        this.stop();
        this.#onError?.(error);
      });
    }, PUMP_INTERVAL_MS);
  }

  stop() {
    this.#clock = null;
    this.#transport.abort(
      new DOMException("Audio transport stopped", "AbortError"),
    );
    this.#transport = new AbortController();
    if (this.#timer) clearInterval(this.#timer);
    this.#timer = 0;
    this.#pump = null;
    this.#priming = false;
    this.#ring?.clear();
    this.#clearLevels();
  }

  async close() {
    this.stop();
    // Let in-flight setup settle so it cannot resurrect a closed node.
    await this.#setup?.catch(() => {});
    this.#setup = null;
    if (this.#node) disposeAudioWorklet(this.#node);
    this.#node = null;
    this.#ring = null;
    await this.#context?.close();
    this.#context = null;
    this.#supplier = null;
  }

  #source(signal) {
    const engine = this.#engine;
    const supplier = this.#supplier;
    const onError = this.#onError;
    const volume = () => this.volume;
    // Sources still missing after a forced supply, mixes in a row they held up, and the sources
    // that play silent for the rest of this start.
    let waitingFor = "",
      waits = 0;
    const silent = new Set();
    return {
      sampleRate: this.#sampleRate,
      channels: 2,
      mix: async (startSample, frames) => {
        await supplier.supply(startSample, frames, {
          signal,
          silentSources: silent,
        });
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
          this.#queueLevels(engine.audioLevels());
        // Preview volume is a monitor control, not part of the project.
        const level = volume();
        if (level !== 1) {
          for (const plane of planes) {
            for (let index = 0; index < plane.length; index += 1)
              plane[index] *= level;
          }
        }
        return { kind: "mixed", planes };
      },
    };
  }
}

function blockFromAudioBuffer(
  sourceId,
  buffer,
  startTicks,
  endTicks,
  sampleRate,
  generation,
) {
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
function streamPlanes(asset, stream) {
  const streams = asset.audioStreams ?? [];
  const facts =
    stream === undefined
      ? (streams.find((each) => each.default) ?? streams[0])
      : streams[stream];
  const channels = facts?.channels;
  return Number.isInteger(channels) && channels > 0
    ? Math.min(MAX_PLANES, channels)
    : 1;
}

function flattenPlanes(channels) {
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
export function playbackStartSample(tick, sampleRate) {
  return ticksToSampleCeil(BigInt(Math.max(0, tick)), sampleRate);
}

function ticksToSampleFloor(ticks, sampleRate) {
  return Number((ticks * BigInt(sampleRate)) / TICKS_PER_SECOND);
}

function ticksToSampleCeil(ticks, sampleRate) {
  const rate = BigInt(sampleRate);
  return Number((ticks * rate + TICKS_PER_SECOND - 1n) / TICKS_PER_SECOND);
}

function closeDecoder(promise) {
  void promise.then((decoder) => decoder.close()).catch(() => {});
}

function combineSignals(primary, secondary) {
  const controller = new AbortController();
  const abort = (signal) =>
    controller.abort(
      signal.reason ?? new DOMException("Audio decode aborted", "AbortError"),
    );
  const onPrimary = () => abort(primary);
  const onSecondary = () => abort(secondary);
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

function throwIfAborted(signal) {
  if (signal?.aborted)
    throw (
      signal.reason ?? new DOMException("Audio decode aborted", "AbortError")
    );
}
