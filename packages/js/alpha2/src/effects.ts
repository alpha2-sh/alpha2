import type { AudioSpeaker } from "./media.js";
import type { ChromaSiting } from "./hdr-frames.js";
import type { AudioNodeRef, EffectResourceKind } from "./project.js";
import type { ProjectUpdate } from "./project-parts.js";
import type { EngineVideoCodec } from "./rate-control.js";

/** An effect filters one input; a transition blends two; a generator draws from none. */
export type EffectKind = "effect" | "transition" | "generator";
/**
 * GPU tier: `a` is a full `WebGPU` adapter, `b` a downlevel one. Effects with `tierMin: "a"` do not
 * compile on tier `b`.
 */
export type CapabilityTier = "a" | "b";

/** A resource an effect reads; `name` is its shader binding name. */
export interface EffectResourceSpec {
  readonly name: string;
  readonly kind: EffectResourceKind;
}

/** An extra image an effect samples; an effect node binds it under `inputs.<name>`. */
export interface EffectInputSpec {
  readonly name: string;
}

/** Host-loaded bytes for one project effect resource. */
export type EffectResourceData = {
  readonly id: string;
  readonly kind: EffectResourceKind;
  /** UTF-8 `.cube` contents. */
  readonly data: string;
};

/** Engine-owned authoring metadata for one built-in effect. */
export interface BuiltinEffectCatalogEntry {
  readonly id: string;
  readonly version: number;
  readonly kind: EffectKind;
  readonly inputs: readonly EffectInputSpec[];
  readonly label: string;
  /** What it draws, in a sentence or two; for a direction, angle or centre, which way is which. */
  readonly description: string;
  readonly group: string;
  readonly params: readonly BuiltinEffectCatalogParameter[];
  readonly resources: readonly EffectResourceSpec[];
  /**
   * Transitions only: whether drawing two pictures under one matte or mask through it gives the
   * same as drawing the matte or mask over their transition.
   */
  readonly coverage_commutes?: boolean;
}

/** One parameter of a built-in effect. Every field is present, whatever its `type`. */
export type BuiltinEffectCatalogParameter = CatalogParameter<EffectParameter>;

type CatalogParameter<P> = P extends EffectParameter
  ? Omit<P, "min" | "max" | "step" | "enumValues"> & {
      readonly label: string;
      readonly description: string;
      /** `null` where the parameter has no such limit. */
      readonly min: number | null;
      readonly max: number | null;
      /** The step of an editor's control; `null` where none is suggested. */
      readonly step: number | null;
      /** The names of an enum's values; empty for the other types. */
      readonly enumValues: readonly string[];
      /** Whether keyframes interpolate; enum and bool keyframes only hold. */
      readonly animatable: boolean;
    }
  : never;

/** Discoverable catalog shared by native and WebAssembly hosts. */
export interface BuiltinEffectCatalog {
  readonly effects: readonly BuiltinEffectCatalogEntry[];
  readonly transitions: readonly BuiltinEffectCatalogEntry[];
  readonly generators: readonly BuiltinEffectCatalogEntry[];
}

interface ParameterBase {
  readonly name: string;
}

export interface FloatParameter extends ParameterBase {
  readonly type: "float";
  readonly default: number;
  readonly min?: number;
  readonly max?: number;
  readonly step?: number;
  readonly unit: "normalized" | "degrees";
}

export interface Vec2Parameter extends ParameterBase {
  readonly type: "vec2";
  readonly default: readonly [number, number];
  readonly min?: number;
  readonly max?: number;
  readonly step?: number;
  readonly unit: "normalized";
}

/** Four non-color numbers, such as per-channel thresholds; keyframed per component. */
export interface Vec4Parameter extends ParameterBase {
  readonly type: "vec4";
  readonly default: readonly [number, number, number, number];
  readonly min?: number;
  readonly max?: number;
  readonly step?: number;
  readonly unit: "normalized";
}

/** Straight sRGB RGBA in 0..1; keyframes interpolate premultiplied. */
export interface ColorParameter extends ParameterBase {
  readonly type: "color";
  readonly default: readonly [number, number, number, number];
  readonly unit: "color";
}

export interface EnumParameter extends ParameterBase {
  readonly type: "enum";
  readonly default: number;
  readonly unit: "enum";
  readonly enumValues: readonly string[];
}

export interface BoolParameter extends ParameterBase {
  readonly type: "bool";
  readonly default: boolean;
  readonly unit: "bool";
}

export type EffectParameter =
  | FloatParameter
  | Vec2Parameter
  | Vec4Parameter
  | ColorParameter
  | EnumParameter
  | BoolParameter;

/**
 * Data-only runtime shader contract accepted by the wasm binding and the native host alike; a
 * field the contract does not have, at the top level or in an input, parameter or resource, is
 * refused.
 */
export interface EffectDefinition {
  /** Registered and referenced from projects as `id@version`. */
  readonly id: string;
  readonly version: number;
  /**
   * Entry-point contract for `wgslBody` (`uv` top-left `(0, 0)`, premultiplied sRGB colors):
   * - `"effect"`: `effect(uv: vec2f, src: vec4f) -> vec4f`.
   * - `"transition"`: `transition(uv: vec2f) -> vec4f` using `from_color(uv)`, `to_color(uv)`,
   *   and `progress()`.
   * - `"generator"`: `generate(uv: vec2f) -> vec4f` using `time()` and `time_ticks()`.
   */
  readonly kind: EffectKind;
  /**
   * Up to 8 extra images, for `kind: "effect"` only. The shader reads each with
   * `sample_<name>(uv) -> vec4f` (premultiplied, sRGB-encoded, edge-clamped like `sample_src`) and
   * `size_<name>() -> vec2f` in texels. The body must not redeclare `input_<name>`, `sample_<name>`
   * or `size_<name>`.
   */
  readonly inputs?: readonly EffectInputSpec[];
  readonly params?: readonly EffectParameter[];
  readonly resources?: readonly EffectResourceSpec[];
  /**
   * WGSL inserted into the engine's effect shader; compile errors reject registration. A body that
   * never names `time`, `time_ticks` or `runtime` cannot read the time, so its result is reused
   * across frames while its inputs and parameters stay the same.
   */
  readonly wgslBody: string;
  readonly tierMin?: CapabilityTier;
  readonly license?: string;
}

/** A compiled effect awaiting registration. */
export interface WasmCompiledEffect {
  /** `id@version`. */
  readonly id: string;
}

/** Minimal shape of the generated wasm-bindgen class. */
export interface WasmEffectRegistry {
  /**
   * Compiles one effect definition without holding the binding while the browser compiles.
   * Rejects with `EFFECT_ERROR` and the shader's diagnostics. The CPU renderer only validates the
   * definition, since it cannot draw runtime effects.
   */
  compileEffect(definitionJson: string): Promise<WasmCompiledEffect>;
  /** Returns `id@version`; throws `EFFECT_ERROR` if that id was registered meanwhile. */
  registerCompiledEffect(compiled: WasmCompiledEffect): string;
  unregisterEffect(id: string, version: number): boolean;
  clearEffects(): void;
  /**
   * Registered runtime effects the loaded project can draw, as `id@version`. On the CPU renderer
   * any of them makes rendering and export fail with `EFFECT_ERROR`.
   */
  projectRuntimeEffects(): string[];
  builtinCatalog(): string;
  registerLut3d(id: string, cube: string): void;
  unregisterEffectResource(id: string): boolean;
  clearEffectResources(): void;
}

/** See `WasmCanvasRenderer.setAudioContinuity`. */
export type AudioContinuity = "exact" | "continue-small-gaps";

/**
 * A track's or bus's signal read beside the mix: after its fader and pan (`post_fader`, the
 * default) or after its effects and before them (`pre_fader`). `setAudioTaps` takes a JSON array
 * of these.
 */
export interface AudioTap {
  readonly node: AudioNodeRef;
  readonly tap?: "post_fader" | "pre_fader";
}

/**
 * The level of one track, one bus or the master output over one block. `peak` and `rms` are
 * 32-bit values written with the fewest digits that give them back; `Math.fround` restores the
 * engine's value.
 */
export interface NodeLevels {
  /** The track or bus; `null` is the master output, after the limiter. */
  readonly node: AudioNodeRef | null;
  /**
   * The timeline sample of the first sample measured. A track or bus is measured where it is
   * mixed, which is ahead of the block by the latency of what follows it.
   */
  readonly startSample: number;
  readonly frames: number;
  /** The largest sample magnitude of the left and right channel, after the fader and pan. */
  readonly peak: readonly [number, number];
  /** The root mean square of the left and right channel, after the fader and pan. */
  readonly rms: readonly [number, number];
}

/** Generated wasm renderer surface, shared by the GPU and CPU renderers. */
export interface WasmCanvasRenderer extends WasmEffectRegistry {
  /**
   * Absent means `"gpu"`. The CPU renderer registers runtime effects but refuses a project that
   * draws one with `EFFECT_ERROR`.
   */
  readonly renderer?: "gpu" | "cpu";
  /** Absent on the CPU renderer. */
  readonly backend?: "webgpu" | "webgl2";
  /** Browser-reported adapter name; may be empty. */
  readonly adapter?: string;
  /**
   * After a loss, JSON `{ hung, gpuMs, measured, submissions, watchdogMs, timeTicks, frameIndex,
   * effects, predictedMs }` with `timeTicks` as a decimal string; `undefined` before any loss and
   * on the CPU renderer.
   */
  readonly lossReport?: string;
  /** A lost renderer rejects export readbacks and must be recreated. Never set on the CPU. */
  readonly deviceLost: boolean;
  readonly uploadedFrameCount: number;
  readonly uploadedFrameBytes: bigint;
  readonly supportsExternalVideoFrame: boolean;
  /**
   * Loads a project document and ends a running export. Uploaded frames and audio stay for sources
   * that did not change. The audio mix starts fresh, except under `"continue-small-gaps"`
   * ({@link setAudioContinuity}), where an unchanged audio graph (tracks, buses, routing, effects,
   * clips with effects, which faders are animated) keeps its effects' state; call
   * {@link resetAudio} to clear it.
   */
  loadProject(projectJson: string): void;
  /**
   * {@link loadProject} for a project a `ProjectCutter` (`alpha2/project-parts`) cut for this
   * renderer, with the same outcome as the complete text: parts the last `syncProject` used are not
   * sent again. Throws `INVALID_INPUT` when a part is unknown or does not fit or the project does not
   * load, and then keeps the project and parts it has; the caller loads the complete text instead,
   * after which `loadProject` has forgotten every part.
   */
  syncProject(update: ProjectUpdate): void;
  /**
   * States which sources have only pictures without alpha, as a JSON object of `OpaquePicture` by
   * source ID, replacing the last one: `{"a": {"width": 1920, "height": 1080}}`. Clips, transitions
   * and captions under a clip that shows such a source over the whole canvas are then neither
   * needed nor drawn; no picture changes. Kept over {@link loadProject} for sources that did not
   * change, and may be called during an export. Throws `INVALID_INPUT` for anything else.
   */
  setOpaqueSources(sourcesJson: string): void;
  /**
   * How many sources of the last {@link setOpaqueSources} still hold: {@link loadProject} drops
   * those that changed.
   */
  readonly opaqueSourceCount: number;
  /**
   * Supplies the frame of a source the loaded project declares at `mediaTimeTicks`, as
   * `frameNeeds` names it; every `upload*` method shares this contract. Determinism and the result
   * cache hold for frames that are the source's decoded media, not for pixels the application
   * draws itself. `reduction` is the need's: how many times smaller than the output the picture
   * is stored (1, 2, 4, 8 or 16, 1 when absent), and never more than the project allows.
   */
  uploadVideoFrame(
    sourceId: string,
    mediaTimeTicks: bigint,
    frame: VideoFrame,
    reduction?: number,
  ): FrameUploadReceipt;
  uploadPresentedVideoFrame(
    sourceId: string,
    mediaTimeTicks: bigint,
    frame: VideoFrame,
    outputWidth: number,
    outputHeight: number,
    rotationDegrees: number,
    mirror: boolean,
    reduction?: number,
  ): FrameUploadReceipt;
  /** `uploadPresentedVideoFrame` for a bitmap made with `premultiplyAlpha: "none"`. */
  uploadPresentedImageBitmap(
    sourceId: string,
    mediaTimeTicks: bigint,
    bitmap: ImageBitmap,
    outputWidth: number,
    outputHeight: number,
    rotationDegrees: number,
    mirror: boolean,
    reduction?: number,
  ): FrameUploadReceipt;
  uploadRgbaFrame(
    sourceId: string,
    mediaTimeTicks: bigint,
    width: number,
    height: number,
    pixels: Uint8Array,
  ): FrameUploadReceipt;
  /** Planar YUV converted with the project's color pipeline, which controls tone mapping. */
  uploadYuvFrame(
    sourceId: string,
    mediaTimeTicks: bigint,
    format: string,
    codedWidth: number,
    codedHeight: number,
    data: Uint8Array,
    layout: Uint32Array,
    visibleRect: Uint32Array,
    /** Display size before rotation; carries the pixel aspect ratio. */
    displayWidth: number,
    displayHeight: number,
    colorJson: string,
    chromaSiting: ChromaSiting,
    outputWidth: number,
    outputHeight: number,
    rotationDegrees: number,
    mirror: boolean,
    reduction?: number,
  ): FrameUploadReceipt;
  /**
   * Compiles the next built-in effect of the loaded project that has not been drawn yet, for a host
   * with time to spare, and resolves to whether it found one.
   */
  prepareNextEffect(): Promise<boolean>;
  /** Whether the loaded project declares `sourceId` HDR. */
  hdrSource(sourceId: string): boolean;
  /** Project-declared color for `sourceId`, as JSON. */
  sourceColorMetadata(sourceId: string): string | undefined;
  uploadRgbaImage(
    sourceId: string,
    width: number,
    height: number,
    pixels: Uint8Array,
  ): FrameUploadReceipt;
  aliasVideoFrame(
    sourceId: string,
    existingMediaTimeTicks: bigint,
    requestedMediaTimeTicks: bigint,
  ): boolean;
  /**
   * Makes the frame uploaded at `followingMediaTimeTicks` the frame after the one at
   * `mediaTimeTicks`, which a clip that mixes frames draws with it. The two are presented at
   * `presentedAtTicks` and `atTicks` of source time. `false` when either time holds no frame.
   */
  followVideoFrame(
    sourceId: string,
    mediaTimeTicks: bigint,
    followingMediaTimeTicks: bigint,
    presentedAtTicks: bigint,
    atTicks: bigint,
  ): boolean;
  /**
   * Records that no frame follows the one at `mediaTimeTicks`, which a clip that mixes frames
   * then shows alone. `false` when the time holds no frame.
   */
  holdVideoFrame(sourceId: string, mediaTimeTicks: bigint): boolean;
  releaseFrame(sourceId: string, mediaTimeTicks: bigint): boolean;
  releaseFrameGeneration(generation: bigint): boolean;
  /** Whether the still for `sourceId` is still upload `generation`; the engine may evict stills. */
  holdsImage(sourceId: string, generation: bigint): boolean;
  /** Releases a source's frames and still, such as after its media changed. */
  releaseSourceFrames(sourceId: string): boolean;
  clearFrames(): void;
  /** Releases one source's frames before a time in that source's media timeline. */
  trimFramesBefore(sourceId: string, mediaTimeTicks: bigint): void;
  readonly retiredFrameCount: number;
  /** JSON clip/source/timestamp needs; decoder cursors are scoped by clip ID. */
  frameNeeds(timeTicks: bigint): string;
  /**
   * {@link frameNeeds}, and keeps the frame's sources from eviction until it is drawn, another
   * frame is held, or an export begins or ends; drawing another time leaves it held. Throws
   * `RESOURCE_LIMIT` when they do not fit the limit for one frame (4 GiB on a GPU, 2 GiB on the
   * CPU renderer), with `failure.requestedBytes` and `failure.sources`; no source is then held.
   */
  holdFrame(timeTicks: bigint): string;
  renderAt(timeTicks: bigint): string;
  /**
   * Upload project-rate planar audio (`samples` = 1..24 concatenated planes) at `startSample`.
   * - `layout`: speaker list per plane, or channel count using FFmpeg's default layout.
   * - `endsSource`: marks end of source (missing samples block mixing rather than reading silence).
   * - `stream`: optional audio stream ID from {@link audioNeeds}.
   * - Replaces overlapping windows and joins adjacent ones; throws `RESOURCE_LIMIT` (>600 s or
   *   512 MiB) or `INVALID_INPUT`.
   */
  uploadAudioBlock(
    sourceId: string,
    startSample: bigint,
    sampleRate: number,
    layout: number | readonly AudioSpeaker[],
    samples: Float32Array,
    endsSource?: boolean,
    stream?: number,
  ): void;
  /** Maximum samples per channel per {@link renderAudio} call. */
  readonly audioMaxBlock: number;
  /**
   * Mixes up to {@link audioMaxBlock} samples per channel and returns the channels concatenated.
   * A longer block throws `INVALID_INPUT` (not fatal).
   */
  renderAudio(
    startSample: bigint,
    frames: number,
    playing: boolean,
  ): Float32Array;
  /**
   * JSON `[{sourceId, stream?, startTicks, endTicks}]`: source intervals required before a sample
   * window can be mixed. `stream` is set for clips playing another audio stream than the default
   * one (`audio.stream`).
   */
  audioNeeds(startSample: bigint, frames: number): string;
  /**
   * {@link audioNeeds} for a block that playback has yet to reach, for a host that opens or decodes
   * sources early: without the settling history a seek there would replay.
   */
  audioNeedsAhead(startSample: bigint, frames: number): string;
  /**
   * Starts (from empty) or stops loudness metering before the master limiter. Starting resets the
   * normalization gain so the mix is measured as authored.
   */
  setLoudnessMetering(enabled: boolean): void;
  /** JSON `LoudnessReport` (`alpha2/loudness`) since metering started, or `null`. */
  loudnessReport(): string;
  /**
   * Static gain in dB before the master limiter; 0 removes it, as do starting metering and
   * `endExport`.
   */
  setNormalizationGainDb(gainDb: number): void;
  /**
   * Starts (from empty) or stops loudness metering of the mix as written, after the master
   * limiter. The normalization gain stays.
   */
  setOutputLoudnessMetering(enabled: boolean): void;
  /**
   * JSON `LoudnessReport` (`alpha2/loudness`, without `limiterThreshold`) of the mix as written
   * since output metering started, or `null`.
   */
  outputLoudnessReport(): string;
  /**
   * Appends an OpenType font to the text fallback stack. The same fonts as the export host give
   * identical text.
   */
  addFont(family: string, bytes: Uint8Array, faceIndex: number): void;
  /** Appends every face of an OpenType file (including `.ttc` collections) in file order. */
  addFontFile(family: string, bytes: Uint8Array): void;
  /**
   * Families that drawn texts asked for and no registered font had, sorted, as spelled, since the
   * last `clearFonts`.
   */
  readonly unmatchedFontFamilies: string[];
  clearFonts(): void;
  /** JSON source ids the last `renderAudio` call could not mix. */
  audioMissingSources(): string;
  /**
   * Chooses the tracks and buses to read beside the mix: JSON of {@link AudioTap}s. Taps do not
   * change the mix; an unmuted tapped track or bus is mixed whatever is soloed, and a muted one
   * taps silence. Setting taps resets the audio renderer. Throws `INVALID_INPUT` (not fatal) for
   * a track or bus the project lacks and for more than 32 taps.
   */
  setAudioTaps(taps: string): void;
  /**
   * One channel of tap `index` from the last `renderAudio` call, sample for sample in line with
   * the mix; empty for a tap or channel there is none of.
   */
  audioTapChannel(index: number, channel: number): Float32Array;
  /** Turns the measuring of levels on or off. Levels do not change the mix. */
  setAudioLevels(enabled: boolean): void;
  /**
   * JSON of the {@link NodeLevels} of the last `renderAudio` call: every track and bus that is
   * mixed, tracks first, then the master. Empty while levels are off and for a block that missed
   * a source.
   */
  audioLevels(): string;
  audioChannels(): number;
  audioSampleRate(): number;
  audioRetainedFrames(): number;
  audioRetainedBytes(): number;
  /**
   * JSON `[{startSample, endSample}]` of the retained half-open windows of a source's `stream`
   * (absent for the default one), newest first.
   */
  audioRetainedWindows(sourceId: string, stream?: number): string;
  releaseAudioSource(sourceId: string): boolean;
  clearAudioSources(): void;
  /**
   * Drops one source's audio ending before a time in its media timeline. Call it during playback,
   * a few seconds behind the earliest time still mixed, to bound memory.
   */
  trimAudioBefore(sourceId: string, ticks: bigint): void;
  resetAudio(): void;
  /**
   * How `renderAudio` handles a block that does not continue the previous one, outside an export.
   * `"exact"` (default) replays up to 30 s of settling history, matching a fresh renderer.
   * `"continue-small-gaps"` (live preview) continues across steps of up to {@link audioMaxBlock}
   * samples, replays less than half of that history on larger jumps or after {@link resetAudio}
   * (what is left out is 122 dB down), and {@link loadProject} keeps the state of an unchanged
   * audio graph. Exports are always exact. Changing the policy resets the audio; an unknown name
   * throws `INVALID_INPUT`.
   */
  setAudioContinuity(policy: AudioContinuity): void;
  /**
   * Starts a deterministic offscreen export over a half-open timeline range. A zero rate uses the
   * project's. Frames are packed with the chroma siting `codec` implies.
   *
   * Until `endExport`, an audio block with a missing source returns silence without advancing, so
   * it can be rendered again after the upload. `loadProject` ends the export.
   */
  beginExport(
    startTicks: bigint,
    endTicks: bigint,
    rateNum: number,
    rateDen: number,
    codec: EngineVideoCodec,
  ): void;
  /** Renders the next export frame. Waiting never advances the cursor. */
  exportFrame(): Promise<ExportFrameResult>;
  beginExportFrame(): ExportFrameTicket;
  /**
   * Renders one timestamp outside any export, packed for `codec`; results carry no frame index.
   * An odd 4:2:0 size throws `INVALID_INPUT`. `pixels` is an `FFmpeg` pixel format (`yuva420p`
   * keeps alpha with no background, `yuv420p10le` is 10-bit); default I420.
   */
  beginExportAt(
    timeTicks: bigint,
    codec: EngineVideoCodec,
    pixels?: string,
  ): ExportAtTicket;
  /**
   * JSON `{ completed, total, effectiveRange: { startTicks, endTicks }, audioWindow: { startSample,
   * frames } }`; ticks and `startSample` are decimal strings. See `Alpha2Exporter.effectiveRange`
   * and `audioWindow`.
   */
  exportProgress(): string;
  endExport(): void;
  diagnostics?(): string;
  /** Per-pass timing, off by default because it costs a clock read and GPU timestamp resources. */
  setPassTiming?(enabled: boolean): void;
  resizeSurface?(width: number, height: number): void;
  resetPlayer(): void;
  free?(): void;
}

/** An uploaded source texture generation and its byte cost. */
export interface FrameUploadReceipt {
  readonly generation: bigint;
  readonly retainedBytes: number;
}

/** A source frame a render needed but did not have; `mediaTimeTicks` is the time to decode. */
export interface WasmMissingFrame {
  readonly clipId: string;
  /** Composition step that reads the source; `null` when the clip reads it directly. */
  readonly readerId: string | null;
  readonly sourceId: string;
  /** Decimal string to preserve full i64 precision. */
  readonly mediaTimeTicks: string;
  /** Set when the clip mixes frames, which needs the frame after this one with it. */
  readonly following?: true;
  /** How many times smaller than the output the picture may be stored; absent means 1. */
  readonly reduction?: number;
}

/** One step of an engine-owned export. */
export type ExportFrameResult =
  | { readonly kind: "complete" }
  | {
      readonly kind: "waiting";
      readonly timeTicks: string;
      readonly missingSources: readonly string[];
      readonly missingFrames: readonly WasmMissingFrame[];
    }
  | {
      readonly kind: "rendered";
      readonly index: number;
      readonly timeTicks: string;
      readonly width: number;
      readonly height: number;
      readonly format: "I420" | "I420A" | "I420P10" | "I420AP10";
      /** BT.709 limited range; pass it to the `VideoFrame` so the encoder tags the stream. */
      readonly colorSpace: VideoColorSpaceInit;
      /** Plane offsets and strides in `pixels`. Rows may be padded. */
      readonly layout: readonly ExportPlaneLayout[];
      /** Y, U, V, then alpha, as described by `layout`. */
      readonly pixels: Uint8Array;
    };

export interface ExportPlaneLayout {
  readonly offset: number;
  readonly stride: number;
}

/** Synchronous export status whose GPU mapping can remain in flight. */
export type ExportFrameTicket =
  | { readonly kind: "complete" }
  | {
      readonly kind: "waiting";
      readonly timeTicks: string;
      readonly missingSources: readonly string[];
      readonly missingFrames: readonly WasmMissingFrame[];
    }
  | {
      readonly kind: "rendered";
      readonly index: number;
      readonly timeTicks: string;
      /** GPU readback bytes held by this ticket. */
      readonly retainedBytes: number;
      readonly readback: Promise<
        Extract<ExportFrameResult, { kind: "rendered" }>
      >;
    };

/** A frame rendered by `beginExportAt`. */
export type ExportAtFrame = Omit<
  Extract<ExportFrameResult, { kind: "rendered" }>,
  "index"
>;

/** Result of `beginExportAt`; a rendered frame's GPU mapping can remain in flight. */
export type ExportAtTicket =
  | {
      readonly kind: "waiting";
      readonly timeTicks: string;
      readonly missingSources: readonly string[];
      readonly missingFrames: readonly WasmMissingFrame[];
    }
  | {
      readonly kind: "rendered";
      readonly timeTicks: string;
      /** GPU readback bytes held by this ticket. */
      readonly retainedBytes: number;
      readonly readback: Promise<ExportAtFrame>;
    };

/** Options for the binding's canvas constructors. */
export interface CanvasRendererOptions {
  /**
   * `"refuse"` rejects software adapters (fallback adapter, SwiftShader, llvmpipe, WARP) with
   * `GPU_INIT_FAILED` before binding the canvas. Default `"allow"`.
   */
  readonly softwareAdapter?: "allow" | "refuse";
}

/** Constructor shape injected by a browser host after loading wasm. */
export interface WasmEffectRegistryBinding {
  create(): Promise<WasmEffectRegistry>;
  /**
   * GPU renderer on `canvas`: WebGPU, else WebGL2, also when a WebGPU device fails to open (a
   * refusal then names both failures). A refused software adapter rejects before the canvas is
   * bound, leaving it free for the CPU renderer.
   */
  createForCanvas?(
    canvas: OffscreenCanvas,
    options?: CanvasRendererOptions,
  ): Promise<WasmCanvasRenderer>;
  createForHtmlCanvas?(
    canvas: HTMLCanvasElement,
    options?: CanvasRendererOptions,
  ): Promise<WasmCanvasRenderer>;
  /**
   * CPU renderer presenting on `canvas`'s 2D context, for browsers with no GPU path. Throws
   * `INVALID_INPUT` for a canvas that already holds a WebGL or WebGPU context.
   */
  createCpu?(canvas?: OffscreenCanvas | HTMLCanvasElement): WasmCanvasRenderer;
}

/** Typed wrapper over the effect registry binding. */
export class RuntimeEffectRegistry {
  readonly #wasm: WasmEffectRegistry;

  private constructor(wasm: WasmEffectRegistry) {
    this.#wasm = wasm;
  }

  /** Creates a registry on a new binding instance; rejects when the binding cannot be created. */
  static async create(
    binding: WasmEffectRegistryBinding,
  ): Promise<RuntimeEffectRegistry> {
    return new RuntimeEffectRegistry(await binding.create());
  }

  /**
   * Compiles and registers one effect, resolving to its `id@version`. Registrations may overlap.
   *
   * Rejects with `EFFECT_ERROR` and the shader's diagnostics when it does not compile, or when the
   * same `id@version` was registered meanwhile.
   */
  async register(definition: EffectDefinition): Promise<string> {
    const compiled = await this.#wasm.compileEffect(JSON.stringify(definition));
    return this.#wasm.registerCompiledEffect(compiled);
  }

  /** Removes a host-registered effect; `false` when none was registered under `id@version`. */
  unregister(id: string, version: number): boolean {
    return this.#wasm.unregisterEffect(id, version);
  }

  /** Removes every host-registered effect; built-in effects stay. */
  clearHostEffects(): void {
    this.#wasm.clearEffects();
  }

  /** Built-in effects and transitions with authoring metadata. */
  builtinCatalog(): BuiltinEffectCatalog {
    return JSON.parse(this.#wasm.builtinCatalog()) as BuiltinEffectCatalog;
  }

  /**
   * Registers a 3D LUT under `resource.id`. Throws, changing nothing, when the `.cube` text is
   * invalid or too large for the device.
   */
  registerResource(resource: EffectResourceData): void {
    this.#wasm.registerLut3d(resource.id, resource.data);
  }

  /** Removes a registered resource; `false` when none had `id`. */
  unregisterResource(id: string): boolean {
    return this.#wasm.unregisterEffectResource(id);
  }

  clearResources(): void {
    this.#wasm.clearEffectResources();
  }
}
