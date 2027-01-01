// The renderer a preview test's bridge makes, recording what it loads and draws. Tests steer it
// through `globalThis.stubEngine` (see preview-stubs.mjs).
import { ReceivedProject } from "./received-project.mjs";

export class Engine {
  received = new ReceivedProject();

  constructor(canvas, sources, library, runtimeAssets = {}, options = {}) {
    this.canvas = canvas;
    this.options = options;
    this.sources = sources;
    this.library = library;
    this.runtimeAssets = runtimeAssets;
    this.project = null;
    this.generation = 0;
    this.deviceLost = false;
    this.audioEngine = {};
    this.loads = [];
    this.effects = [];
    this.renders = [];
    this.catalog = null;
    this.lastDiagnostics = null;
    this.previewScale = 0.5;
    this.previewShutterSamples = 8;
    this.passTiming = false;
    globalThis.stubEngine.engines.push(this);
  }
  async loadWasm() {}
  async start() {
    await globalThis.stubEngine.start?.(this);
    const renderer =
      globalThis.stubEngine.renderer?.(this) ??
      (this.options.renderer === "cpu" ? "cpu" : "gpu");
    this.rendererChoice = {
      renderer,
      rendererReason:
        renderer === "cpu"
          ? (this.options.cpuReason ?? "stub CPU renderer")
          : null,
      backend: renderer === "cpu" ? "cpu" : "webgpu",
      adapter: null,
    };
    return {};
  }
  lossReport() {
    return this.deviceLost ? this.report : undefined;
  }
  capabilityReport() {
    const choice = this.rendererChoice;
    return {
      gpu: null,
      color: null,
      playback: null,
      renderer: choice && {
        ...choice,
        runtimeEffects: choice.renderer === "gpu",
      },
    };
  }
  loadProject(project, _operation, sent) {
    this.project = sent ? this.received.take(sent) : project;
    this.loads.push(this.project);
  }
  /** The runtime effects the test's `drawnEffects` hook says the loaded project draws. */
  projectRuntimeEffects() {
    return globalThis.stubEngine.drawnEffects?.(this) ?? [];
  }
  resize(width, height) {
    this.canvas.width = width;
    this.canvas.height = height;
  }
  setPreviewScale(scale) {
    this.previewScale = scale;
    return this.previewSize;
  }
  setPreviewShutterSamples(samples) {
    this.previewShutterSamples = samples;
  }
  get previewSize() {
    if (!this.project) return null;
    const { width, height } = this.project.settings;
    return [
      Math.round(width * this.previewScale),
      Math.round(height * this.previewScale),
    ];
  }
  setIdle(idle) {
    this.idle = idle;
  }
  setPassTiming(enabled) {
    this.passTiming = enabled;
  }
  invalidate() {
    this.generation += 1;
  }
  /**
   * A test's `registerEffects` hook may throw to refuse the whole call, as registration is all or
   * none.
   */
  async registerEffects(definitions, operation = "preview") {
    await globalThis.stubEngine.registerEffects?.(this, definitions, operation);
    this.effects.push(...definitions.map((d) => `${d.id}@${d.version}`));
  }
  setCaptionFonts(fonts) {
    this.fonts = fonts;
    return globalThis.stubEngine.setCaptionFonts?.(fonts) ?? [];
  }
  async render(seconds, options) {
    const drawn = await globalThis.stubEngine.render?.(this, seconds, options);
    if (drawn?.rendered === false) return drawn;
    const unchanged = globalThis.stubEngine.unchanged?.(this, seconds) === true;
    this.renders.push({ seconds, project: this.project, unchanged });
    if (!unchanged && this.canvas.drawn !== undefined) this.canvas.drawn += 1;
    const degradedSources =
      globalThis.stubEngine.degraded?.(this, seconds) ?? [];
    return { rendered: true, unchanged, degradedSources };
  }
  audible(policy, rate) {
    return globalThis.stubEngine.audible?.(policy, rate) ?? false;
  }
  playbackClock(policy, frameRate, rate, tick, now) {
    const custom = globalThis.stubEngine.clock;
    if (custom) return custom(policy, frameRate, rate, tick, now);
    return {
      step: (at) => ({
        tick: Math.max(
          0,
          Math.round(tick + ((at - now) / 1000) * rate * 120000),
        ),
        waitForFrame: false,
        free() {},
      }),
      free() {},
    };
  }
  stop() {}
  async dispose() {}
}
