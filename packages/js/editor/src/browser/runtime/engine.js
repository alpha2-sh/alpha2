import { PlaybackClock, WebEffectRegistry } from "alpha2/wasm";
import { loadEngineWasm } from "./wasm.js";
import { raceAbort } from "alpha2/abort";
import { FrameSupply } from "alpha2/frame-supply";
import { lossReportFromJson, restored2dCanvas } from "alpha2/gpu-recovery";
import { createRenderer } from "alpha2/renderer-choice";
import { secondsToTicks } from "alpha2/project";
import { wasmTrapCode } from "alpha2/worker-error";
import { registerCaptionFonts } from "./caption-fonts.js";
import { ProjectLoads, drawnResourceIds } from "./project-loads.js";
import { EditorError } from "../../core/document.js";

/** Frames' worth of rendered results the preview keeps; see `setResultCacheBudget`. */
const QUIET_BEFORE_PREPARING_MS = 100;
const RESULT_CACHE_FRAMES = 6;

/** The diagnostics panel refreshes at this rate, not at the render rate. */
const DIAGNOSTICS_INTERVAL_MS = 250;

const PREPARE_AHEAD_SECONDS = 1;
const PREPARE_CHECK_SECONDS = 0.25;
const LONGEST_PLAYBACK_STEP_SECONDS = 0.25;

const NOT_RENDERED = Object.freeze({ rendered: false, unchanged: false });

const closeFrames = ({ frame, following }) => {
  frame?.close();
  following?.frame.close();
};

const effectKey = (definition) => `${definition.id}@${definition.version}`;

/**
 * The wasm renderer of one preview or export: owns the engine instance, its frame supply, and a
 * render queue that collapses to the newest request.
 */
export class Engine {
  #registry = null;
  #projectLoads = null;
  #crashed = false;
  #project = null;
  #supply = null;
  #revision = 0;
  #generation = 0;
  #superseded = null;
  #stopped = new AbortController();
  #pending = null;
  #loop = null;
  #lastFrameAt = 0;
  #lastDiagnosticsAt = -Infinity;
  #fps = [];
  #effectResources = new Map();
  #effects = new Set();
  /** Cumulative: frames the player drew, and frames equal to the one shown. */
  #renders = 0;
  #unchanged = 0;
  /** What `supply` uploaded for the export frame not rendered yet. */
  #exportUploads = [];
  #lastRendered = Infinity;
  #prepareCheckedAt = -Infinity;
  #prepareAsked = new Set();
  #idle = false;
  #loads = 0;
  #effectsLeft = false;
  #preparing = false;
  #prepareTimer = 0;

  /**
   * @param {HTMLCanvasElement | OffscreenCanvas} canvas
   * @param {any} sources
   * @param {any} library
   * @param {import("../types.js").RuntimeAssets} [runtimeAssets]
   * @param {{ unreadableFrames?: string, videoConversion?: "engine" | "browser", opaqueEngineFrames?: "refuse" | "present-degraded", renderer?: "auto" | "gpu" | "cpu", cpuReason?: string, wasmModule?: WebAssembly.Module }} [options]
   */
  constructor(
    canvas,
    sources,
    library,
    runtimeAssets = {},
    {
      unreadableFrames,
      videoConversion,
      opaqueEngineFrames,
      renderer = "auto",
      cpuReason,
      wasmModule,
    } = {},
  ) {
    /** `"auto"` (hardware GPU, else CPU), `"gpu"` or `"cpu"`, as `createRenderer` takes them. */
    this.renderer = renderer;
    this.cpuReason = cpuReason;
    this.rendererChoice = null;
    this.runtimeAssets = runtimeAssets;
    this.wasmModule = wasmModule;
    this.unreadableFrames = unreadableFrames;
    this.videoConversion = videoConversion;
    this.opaqueEngineFrames = opaqueEngineFrames;
    this.canvas = canvas;
    this.sources = sources;
    this.library = library;
    this.kind = "wasm";
    this.traceUploads = false;
    /** Which preview draws with this renderer, as its diagnostics report it. */
    this.backend = "main-thread";
    this.lastDiagnostics = null;
    this.lastRenderMs = 0;
    this.onDiagnostics = null;
  }

  async loadWasm() {
    await loadEngineWasm(this.wasmModule ?? this.runtimeAssets.wasmUrl);
  }

  async start() {
    if (!("VideoFrame" in globalThis) || !("OffscreenCanvas" in globalThis)) {
      throw new Error(
        "WebCodecs and OffscreenCanvas are required by this demo",
      );
    }
    await this.loadWasm();
    const { wasm, choice } = await createRenderer(
      WebEffectRegistry,
      this.canvas,
      this.renderer,
    );
    this.#registry = wasm;
    this.#projectLoads = new ProjectLoads(wasm);
    this.rendererChoice =
      choice.renderer === "cpu" && this.cpuReason !== undefined
        ? { ...choice, rendererReason: this.cpuReason }
        : choice;
    this.#effectResources = new Map();
    this.#sizeResultCache();
    this.#supply = new FrameSupply(this.#registry, {
      ...(this.unreadableFrames === undefined
        ? {}
        : { unreadableFrames: this.unreadableFrames }),
      ...(this.videoConversion === undefined
        ? {}
        : { videoConversion: this.videoConversion }),
      ...(this.opaqueEngineFrames === undefined
        ? {}
        : { opaqueEngineFrames: this.opaqueEngineFrames }),
    });
    // `engine.traceUploads = true` in the console logs every source upload, to tell a host decode
    // bug from an engine one when a clip shows another clip's picture.
    this.#supply.onUpload = (entry) => {
      if (this.traceUploads) console.debug("[alpha2 upload]", entry);
    };
    const effectCatalog = JSON.parse(this.#registry.builtinCatalog());
    this.catalog = effectCatalog;
    return {
      registeredEffects:
        effectCatalog.effects.length +
        effectCatalog.transitions.length +
        effectCatalog.generators.length,
      failures: [],
      effectCatalog,
    };
  }

  /**
   * Sizes the result cache for revisits (stills, paused or scrubbed-back frames) to about six
   * half-float frames at the canvas size.
   */
  #sizeResultCache() {
    this.#registry.setResultCacheBudget(
      RESULT_CACHE_FRAMES * this.canvas.width * this.canvas.height * 8,
    );
  }

  /**
   * Turns per-pass GPU and CPU timing on or off (off by default); passes appear in
   * `lastDiagnostics`.
   */
  setPassTiming(enabled) {
    this.#registry?.setPassTiming(enabled);
  }

  /**
   * Sets the preview resolution scale (1 renders at the document's size) and returns the loaded
   * project's render size as `[width, height]`, or null with no project. Throws for a scale the
   * engine refuses.
   */
  setPreviewScale(scale) {
    if (!this.#registry) throw new Error("the renderer is not initialized");
    this.#registry.setPreviewScale(scale);
    this.#revision += 1;
    return this.previewSize;
  }

  setPreviewShutterSamples(samples) {
    if (!this.#registry) throw new Error("the renderer is not initialized");
    this.#registry.setPreviewShutterSamples(samples ?? undefined);
    this.#revision += 1;
  }

  get previewSize() {
    if (!this.#registry || !this.#project) return null;
    return Array.from(this.#registry.previewSize);
  }

  /**
   * The renderer's part of the capability report: GPU, color, playback, and `renderer` (which
   * renderer draws and whether it runs runtime effects).
   */
  capabilityReport() {
    if (!this.#registry) return null;
    const choice = this.rendererChoice;
    return {
      ...JSON.parse(this.#registry.capabilityReport()),
      renderer: {
        renderer: choice?.renderer ?? "gpu",
        rendererReason: choice?.rendererReason ?? null,
        backend: choice?.backend ?? null,
        adapter: choice?.adapter ?? null,
        runtimeEffects: (choice?.renderer ?? "gpu") === "gpu",
      },
    };
  }

  /** The `GpuLossReport` after a GPU loss; undefined before a loss and on the CPU renderer. */
  lossReport() {
    if (!this.deviceLost) return undefined;
    return lossReportFromJson(this.#registry.lossReport);
  }

  /** A clock for one run of playback; see the engine's `PlaybackPolicy`. */
  playbackClock(policy, frameRate, rate, tick, now) {
    return new PlaybackClock(
      policy,
      frameRate.num,
      frameRate.den,
      rate,
      tick,
      now,
    );
  }

  audible(policy, rate) {
    return PlaybackClock.audible(policy, rate);
  }

  get ready() {
    return this.#registry !== null;
  }

  get deviceLost() {
    if (this.#crashed) return false;
    try {
      return this.#registry?.deviceLost ?? false;
    } catch {
      this.#crashed = true;
      return false;
    }
  }

  /** Whether the wasm module trapped in this engine, which draws nothing after it. */
  get crashed() {
    return this.#crashed;
  }

  #noteCrash(error) {
    for (const reason of [error, error?.cause])
      if (wasmTrapCode(reason) !== undefined) this.#crashed = true;
  }

  /**
   * Cumulative: raw source video copied through script memory, and frames that could not be read
   * back and how they were recovered.
   */
  get sourceTransfer() {
    return {
      ...(this.#supply?.sourceTransfer ?? {
        planarCopyFrames: 0,
        planarCopyBytes: 0,
      }),
      ...this.#readbackRecovery(),
    };
  }

  #readbackRecovery() {
    return (
      this.#supply?.readbackRecovery ?? {
        unreadableFrames: 0,
        readbackRetries: 0,
        redecodedFrames: 0,
        presentedFrames: 0,
      }
    );
  }

  get wasm() {
    return this.#registry;
  }

  get audioEngine() {
    return this.#registry;
  }

  get project() {
    return this.#project;
  }

  /**
   * Loads `project` and syncs its LUT resources with the library, registering only those the
   * project draws (`drawnEffectResources`). Bumps the revision so in-flight renders for the old
   * project are dropped. In a worker `project` is its `projectFacts`, and `sent` is what the page
   * sent of it.
   *
   * Throws `missing_asset` for a drawn resource the library lacks and `invalid_effect_resource` for
   * one the engine cannot parse. Resources registered before the failure stay known, so the next
   * load neither leaks nor repeats them.
   */
  loadProject(project, operation = "preview", sent = null) {
    if (!this.#registry) throw new Error("the renderer is not initialized");
    try {
      this.#load(project, operation, sent);
    } catch (error) {
      this.#noteCrash(error);
      throw error;
    }
  }

  #load(project, operation, sent) {
    const drawn = new Set(
      sent ? project.drawnResources : drawnResourceIds(project),
    );
    // Parsing a LUT is costly and edits rarely change one, so unchanged resources stay.
    for (const id of drawn) {
      const asset = this.library.get(id);
      if (!asset || asset.kind !== "lut3d")
        throw new EditorError(
          "missing_asset",
          `Relink ${id} before ${operation}`,
          operation,
          id,
        );
      if (this.#effectResources.get(id) === asset.text) continue;
      try {
        this.#registry.registerLut3d(id, asset.text);
      } catch (error) {
        throw new EditorError(
          "invalid_effect_resource",
          `${asset.name ?? id} is not a 3D LUT the engine reads: ${error instanceof Error ? error.message : String(error)}`,
          operation,
          id,
          true,
          { cause: error },
        );
      }
      this.#effectResources.set(id, asset.text);
    }
    for (const id of [...this.#effectResources.keys()]) {
      if (drawn.has(id)) continue;
      this.#registry.unregisterEffectResource(id);
      this.#effectResources.delete(id);
    }
    if (sent) this.#projectLoads.receive(sent);
    else this.#projectLoads.load(project);
    this.#project = project;
    this.#revision += 1;
    this.#registry.resetPlayer();
    this.#forgetPrepared();
    this.#loads += 1;
    this.#effectsLeft = true;
    this.#prepareEffects();
  }

  setIdle(idle) {
    this.#idle = idle;
    this.#prepareEffects();
  }

  #prepareEffects(wait = QUIET_BEFORE_PREPARING_MS) {
    clearTimeout(this.#prepareTimer);
    if (!this.#idle || !this.#effectsLeft || this.#preparing) return;
    this.#prepareTimer = setTimeout(() => void this.#prepareEffect(), wait);
  }

  async #prepareEffect() {
    if (!this.#registry || this.#crashed || this.#loop) return;
    const loads = this.#loads;
    this.#preparing = true;
    let found = false;
    try {
      found = await this.#registry.prepareNextEffect();
    } catch (error) {
      this.#noteCrash(error);
    }
    this.#preparing = false;
    if (!found && loads === this.#loads) this.#effectsLeft = false;
    this.#prepareEffects(0);
  }

  /**
   * The registered runtime effects the loaded project can draw, as `id@version`. The CPU renderer
   * registers them but refuses to render or export a project that draws one.
   */
  projectRuntimeEffects() {
    if (!this.#registry) throw new Error("the renderer is not initialized");
    return this.#registry.projectRuntimeEffects();
  }

  /**
   * Compiles runtime effect definitions on this renderer's device and registers them, all or none.
   * An `id@version` already held is skipped, since a definition never changes under its version.
   * Throws `invalid_effect` naming the first refused definition, with its diagnostics.
   */
  async registerEffects(definitions, operation = "preview") {
    if (!this.#registry) throw new Error("the renderer is not initialized");
    const fresh = definitions.filter(
      (definition) => !this.#effects.has(effectKey(definition)),
    );
    const refusal = (definition, error) =>
      new EditorError(
        "invalid_effect",
        `Effect ${effectKey(definition)} is not one the engine runs: ${error instanceof Error ? error.message : String(error)}`,
        operation,
        effectKey(definition),
        true,
        { cause: error },
      );
    // `compileEffect` throws for definitions it refuses before compiling; otherwise its promise
    // rejects with the shader's diagnostics.
    const compiled = await Promise.allSettled(
      fresh.map(async (definition) =>
        this.#registry.compileEffect(JSON.stringify(definition)),
      ),
    );
    const failed = compiled.findIndex(({ status }) => status === "rejected");
    if (failed !== -1) {
      for (const result of compiled)
        if (result.status === "fulfilled") result.value.free?.();
      throw refusal(fresh[failed], compiled[failed].reason);
    }
    const registered = [];
    for (const [index, definition] of fresh.entries()) {
      try {
        this.#registry.registerCompiledEffect(compiled[index].value);
      } catch (error) {
        for (const later of compiled.slice(index + 1)) later.value.free?.();
        for (const done of registered)
          this.#registry.unregisterEffect(done.id, done.version);
        throw refusal(definition, error);
      }
      registered.push(definition);
    }
    for (const definition of registered)
      this.#effects.add(effectKey(definition));
  }

  /**
   * Registers caption fonts in fallback order; SVG text uses them too, as on the native host.
   * Returns the fonts the engine could not parse as `{ font, error }`; those are left out.
   */
  setCaptionFonts(fonts) {
    if (!this.#registry) throw new Error("the renderer is not initialized");
    const refused = registerCaptionFonts(this.#registry, fonts);
    const left = new Set(refused.map(({ font }) => font));
    this.sources.setFonts?.(fonts.filter((font) => !left.has(font)));
    this.#revision += 1;
    return refused;
  }

  /** Families that drawn texts asked for and no caption font had, sorted, as spelled. */
  get unmatchedFontFamilies() {
    return this.#registry?.unmatchedFontFamilies ?? [];
  }

  resize(width, height) {
    if (!this.#registry || this.#crashed) return;
    // Assigning `canvas.width` resets the drawing buffer and surface, so skip an unchanged size.
    if (this.canvas.width === width && this.canvas.height === height) return;
    this.canvas.width = width;
    this.canvas.height = height;
    try {
      this.#registry.resizeSurface?.(width, height);
    } catch (error) {
      // A lost renderer has no surface to size; the next render recovers and rebuilds it.
      if (error?.code !== "GPU_DEVICE_LOST") throw error;
    }
    this.#sizeResultCache();
    this.#revision += 1;
  }

  /**
   * Uploads the sources the engine needs at a timestamp without rendering, for export, where the
   * engine owns the frame schedule. Uploads stay until `beginExportFrame` renders their frame;
   * retiring them earlier could make a frame evict its own first uploads and wait forever.
   */
  async supply(seconds, { context, signal }) {
    if (!this.#registry) throw new Error("the renderer is not initialized");
    await this.sources.release(context.liveSourceIds);
    const supplied = await this.#supply.supply(
      BigInt(secondsToTicks(seconds)),
      {
        width: context.width,
        height: context.height,
        contentOf: this.#contentOf,
        liveSourceIds: context.liveSourceIds,
        opaqueOf: this.#opaqueOf,
        getLayer: context.getLayer,
        pixelsFor: (layer, at, options) =>
          this.sources.pixelsFor(layer, at, { ...options, signal }),
        retainVideoConsumers: this.sources.retainConsumers,
        isCurrent: () => signal?.aborted !== true,
      },
    );
    if (supplied) this.#exportUploads.push(...supplied.uploaded);
    return Boolean(supplied);
  }

  /**
   * The frame at `ticks` drawn at `width` x `height` from the sources it shows, uploaded for it
   * and retired after, as straight-alpha sRGB RGBA8. Only the CPU renderer reads frames this way.
   */
  async readRgbaAt(ticks, width, height, { context }) {
    if (!this.#registry) throw new Error("the renderer is not initialized");
    await this.supply(Number(ticks) / 120000, { context });
    try {
      return this.#registry.readRgbaAt(BigInt(ticks), width, height);
    } finally {
      this.#supply.retire(this.#exportUploads);
      this.#exportUploads = [];
    }
  }

  /**
   * Renders the next export frame. Once a ticket is not `waiting`, the engine has consumed the
   * frame's uploads, so they are retired here.
   */
  beginExportFrame() {
    if (!this.#registry) throw new Error("the renderer is not initialized");
    const ticket = this.#registry.beginExportFrame();
    if (ticket.kind !== "waiting") {
      this.#supply.retire(this.#exportUploads);
      this.#exportUploads = [];
    }
    return ticket;
  }

  /**
   * A source's content identity is the runtime asset the library opens for it, so a relink,
   * provider setting or proxy re-uploads only that source. An SVG's also includes its fonts (see
   * `SourcePixels.contentOf`).
   */
  #contentOf = (id) => {
    const asset = this.library.get(id) ?? null;
    return this.sources.contentOf ? this.sources.contentOf(asset) : asset;
  };

  #opaqueOf = (id) => {
    const asset = this.library.get(id);
    return asset ? this.sources.opaqueOf?.(asset) : null;
  };

  /** Invalidates outstanding playback renders, for example on seek or pause. */
  invalidate() {
    this.#generation += 1;
    this.#superseded?.abort();
    return this.#generation;
  }

  get generation() {
    return this.#generation;
  }

  /**
   * Requests one frame. Concurrent requests collapse to the newest so scrubbing never queues stale
   * frames. Resolves `{ rendered, unchanged }`: `rendered` is false when superseded, and
   * `unchanged` means the frame equals the one shown, so nothing was drawn or presented. With
   * `capture`, the GPU has finished the picture when this resolves and when `onProvisional` is
   * called, and nothing else is drawn until the promise `onProvisional` returns settled. With
   * `redraw`, the frame is drawn even when it equals the one shown.
   */
  render(
    seconds,
    {
      generation = null,
      context,
      onProvisional,
      capture = false,
      redraw = false,
    } = {},
  ) {
    if (!this.#registry)
      return Promise.reject(new Error("the renderer is not initialized"));
    return new Promise((resolve, reject) => {
      if (this.#pending) {
        this.#pending.seconds = seconds;
        this.#pending.generation = generation;
        this.#pending.context = context;
        this.#pending.onProvisional = onProvisional;
        this.#pending.capture ||= capture;
        this.#pending.redraw ||= redraw;
        this.#pending.waiters.push({ resolve, reject });
      } else {
        this.#pending = {
          seconds,
          generation,
          context,
          onProvisional,
          capture,
          redraw,
          waiters: [{ resolve, reject }],
        };
      }
      if (!this.#loop) this.#loop = this.#drain();
    });
  }

  async #drain() {
    try {
      while (this.#pending) {
        const request = this.#pending;
        this.#pending = null;
        try {
          const rendered = await this.#renderOnce(request);
          request.waiters.forEach(({ resolve }) => resolve(rendered));
        } catch (error) {
          this.#noteCrash(error);
          request.waiters.forEach(({ resolve, reject }) =>
            this.#stopped.signal.aborted
              ? resolve(NOT_RENDERED)
              : reject(error),
          );
        }
      }
    } finally {
      this.#loop = null;
      if (this.#pending) this.#loop = this.#drain();
      else this.#prepareEffects();
    }
  }

  #pixelsFor = (layer, seconds, options) => {
    const stopped = this.#stopped.signal;
    const signal = options.signal
      ? AbortSignal.any([options.signal, stopped])
      : stopped;
    return raceAbort(
      this.sources.pixelsFor(layer, seconds, { ...options, signal }),
      stopped,
      closeFrames,
    );
  };

  async #renderOnce({
    seconds,
    generation,
    context,
    onProvisional,
    capture,
    redraw,
  }) {
    const revision = this.#revision;
    const isCurrent = () =>
      !this.#stopped.signal.aborted &&
      revision === this.#revision &&
      (generation === null || generation === this.#generation);
    if (!isCurrent()) return NOT_RENDERED;
    if (this.rendererChoice.renderer === "cpu") {
      await restored2dCanvas(this.canvas);
      if (!isCurrent()) return NOT_RENDERED;
    }
    if (redraw) this.#registry.resetPlayer();
    await this.sources.release(context.liveSourceIds);
    const started = performance.now();
    const superseded = onProvisional ? new AbortController() : null;
    if (!isCurrent()) superseded?.abort();
    this.#superseded = superseded;
    let nearestDrawn = false;
    const showNearest = async () => {
      nearestDrawn = true;
      if (capture) await this.#registry.submittedWorkDone();
      if (isCurrent()) await onProvisional();
    };
    const playback = await this.#supply
      .render(BigInt(secondsToTicks(seconds)), {
        width: context.width,
        height: context.height,
        contentOf: this.#contentOf,
        liveSourceIds: context.liveSourceIds,
        opaqueOf: this.#opaqueOf,
        getLayer: context.getLayer,
        pixelsFor: this.#pixelsFor,
        retainVideoConsumers: this.sources.retainConsumers,
        isCurrent,
        ...(superseded
          ? { signal: superseded.signal, onProvisional: showNearest }
          : {}),
      })
      .finally(() => {
        this.#superseded = null;
      });
    if (!playback) {
      if (nearestDrawn) this.#registry.resetPlayer();
      return NOT_RENDERED;
    }
    const unchanged = playback.unchanged === true;
    if (unchanged) this.#unchanged += 1;
    else {
      if (capture) await this.#registry.submittedWorkDone();
      this.#renders += 1;
    }
    this.lastRenderMs = performance.now() - started;
    this.#sampleDiagnostics();
    this.#prepareAhead(seconds, context);
    return {
      rendered: true,
      unchanged,
      degradedSources: playback.degradedSources ?? [],
    };
  }

  #forgetPrepared() {
    this.#prepareCheckedAt = -Infinity;
    this.#prepareAsked.clear();
  }

  #prepareAhead(seconds, context) {
    const step = seconds - this.#lastRendered;
    this.#lastRendered = seconds;
    if (step === 0) return;
    if (step < 0 || step > LONGEST_PLAYBACK_STEP_SECONDS) {
      this.#forgetPrepared();
      return;
    }
    if (seconds - this.#prepareCheckedAt < PREPARE_CHECK_SECONDS) return;
    this.#prepareCheckedAt = seconds;
    let upcoming;
    try {
      upcoming = this.#supply.upcomingNeeds(
        BigInt(secondsToTicks(seconds)),
        BigInt(secondsToTicks(seconds + PREPARE_AHEAD_SECONDS)),
        (cursor) => this.#prepareAsked.has(cursor),
      );
    } catch {
      // The frame that needs them reports it.
      return;
    }
    for (const { need, cursor, consumerId, continues } of upcoming) {
      this.#prepareAsked.add(cursor);
      const layer = context.getLayer(need.sourceId);
      if (layer)
        void this.sources.prepare(layer, Number(need.mediaTimeTicks) / 120000, {
          consumerId,
          sourceId: need.sourceId,
          continues,
        });
    }
  }

  #sampleDiagnostics() {
    const now = performance.now();
    if (this.#lastFrameAt)
      this.#fps.push(1000 / Math.max(1e-3, now - this.#lastFrameAt));
    this.#lastFrameAt = now;
    if (this.#fps.length > 45) this.#fps.shift();
    if (!this.#registry?.diagnostics) return;
    // Serializing a snapshot every frame would slow the critical path.
    if (now - this.#lastDiagnosticsAt < DIAGNOSTICS_INTERVAL_MS) return;
    this.#lastDiagnosticsAt = now;
    const diagnostics = JSON.parse(this.#registry.diagnostics());
    diagnostics.preview = { surface: "html-canvas" };
    diagnostics.host = {
      fps: Number(this.fps.toFixed(1)),
      renderMs: Number(this.lastRenderMs.toFixed(2)),
      uploadedFrames: this.#registry.uploadedFrameCount,
      renders: this.#renders,
      unchanged: this.#unchanged,
      renderSize: [this.canvas.width, this.canvas.height],
      backend: this.backend,
      readbackRecovery: this.#readbackRecovery(),
      ...this.#projectLoads.counts,
    };
    this.lastDiagnostics = diagnostics;
    this.onDiagnostics?.(diagnostics);
  }

  get fps() {
    if (this.#fps.length === 0) return 0;
    return (
      this.#fps.reduce((total, value) => total + value, 0) / this.#fps.length
    );
  }

  resetFpsWindow() {
    this.#fps = [];
    this.#lastFrameAt = 0;
  }

  stop() {
    this.#stopped.abort();
    this.invalidate();
  }

  async dispose() {
    this.stop();
    this.#revision += 1;
    await this.#loop;
    this.free();
  }

  free() {
    const registry = this.#registry;
    this.#registry = null;
    clearTimeout(this.#prepareTimer);
    try {
      registry?.free();
    } catch (error) {
      if (!this.#crashed) throw error;
    }
  }
}
