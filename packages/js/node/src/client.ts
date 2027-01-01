import { resolve } from "node:path";

import type { AppliedEdit, EditReport, EditRequest } from "alpha2/apply-edit";
import type { DiagnosticReport } from "alpha2/diagnostics";
import type { Project } from "alpha2/project";
import { MAX_PROJECT_JSON_BYTES } from "alpha2/project";

import {
  Alpha2AbortError,
  Alpha2HostError,
  recordDecodeStall,
} from "./errors.js";
import {
  type ExtractResult,
  type Extractor,
  schemaProblem,
  takeStep,
} from "./extract.js";
import { resolveHostBinary } from "./host-binary.js";
import {
  type Extraction,
  type HostAnswer,
  type HostModes,
  HostPool,
  outsideSteps,
  clientEnvironment,
} from "./host-pool.js";
import { type Frame, encodeMessage } from "./host-wire.js";
import { openH264InstallGeneration } from "./install.js";
import { createRequest } from "./protocol.js";
import {
  URL_SCHEME,
  absolutePath,
  checkComposeAction,
  checkFontPaths,
  checkHostStartTimeout,
  checkOverwrite,
  checkPurpose,
  checkedProject,
  checkRenderer,
  checkVideoDecode,
  extractStepTimeoutFlags,
  framesPayload,
  invalidShape,
  mediaLocation,
  mediaRecord,
  nonEmptyString,
  pluginFlags,
  readerFlags,
  proxiesPayload,
  remoteMediaFlags,
  renderInputsPayload,
  requireRequest,
  validateExportRequest,
  validateMediaPaths,
  validateProxySettings,
  validateRenderInputs,
  validateStillsRequest,
} from "./requests.js";
import type {
  Alpha2NodeOptions,
  AudioExportProjectRequest,
  CapabilitiesOptions,
  ComposeAction,
  ConformRequest,
  ConformResult,
  DiagnoseRequest,
  ExportProgressCallback,
  ExportProjectRequest,
  ExtractPlugin,
  ExtractRequest,
  GenerateProxyRequest,
  GenerateProxyResult,
  HostCapabilities,
  NativeAudioExportResult,
  NativeExportResult,
  ProcessPluginRequest,
  ProcessPluginResult,
  ProcessProgress,
  RendererMode,
  ReturnedStillFrame,
  StillRequest,
  StillResult,
  StillsRequest,
  VideoDecodeMode,
} from "./types.js";

interface CapabilityProbe {
  readonly result: Promise<HostCapabilities>;
  readonly controller: AbortController;
  waiting: number;
  settled: boolean;
}

/**
 * Runs requests on `alpha2-host` sidecar processes that it keeps between requests, at most
 * `concurrency` of them, each running one request at a time. A client copies `process.env` when it
 * is made and starts every host with that copy, so a later change reaches only new clients. A host
 * serves only requests of its decode mode and renderer. A host that drains or exits is replaced
 * by a new one. Idle hosts do not keep this process alive. Every rejection is an {@link Alpha2HostError}.
 */
export class Alpha2NodeClient {
  readonly #pool: HostPool;
  readonly #videoDecode: VideoDecodeMode | undefined;
  readonly #renderer: RendererMode | undefined;
  readonly #probes = new Map<string, CapabilityProbe>();
  #probesGeneration = openH264InstallGeneration();

  /**
   * Resolves the host binary now. Throws `RangeError` for a bad `concurrency`, and
   * {@link Alpha2HostError} for invalid options (`INVALID_INPUT`) or a missing binary.
   */
  constructor(options: Alpha2NodeOptions = {}) {
    const concurrency = options.concurrency ?? 1;
    if (!Number.isSafeInteger(concurrency) || concurrency < 1) {
      throw new RangeError("concurrency must be a positive integer");
    }
    checkVideoDecode("videoDecode", options.videoDecode);
    checkRenderer("renderer", options.renderer);
    this.#pool = new HostPool(
      resolveHostBinary(options),
      concurrency,
      checkHostStartTimeout(options.hostStartTimeoutMs),
      serveFlagsOf(options),
      clientEnvironment(
        options.cacheDirectory === undefined
          ? undefined
          : resolve(options.cwd ?? process.cwd(), options.cacheDirectory),
      ),
    );
    this.#videoDecode = options.videoDecode;
    this.#renderer = options.renderer;
    droppedClients.register(this, this.#pool);
  }

  /**
   * What the host can decode, render and encode for the given (or the client's) modes. The first
   * call per pair of modes asks a host; concurrent calls share the probe and the report is cached
   * for later calls. A failed probe is not cached.
   *
   * `options.signal` rejects this call with `Alpha2AbortError`; the probe is cancelled only when no
   * other call is waiting for it.
   */
  async getCapabilities(
    options: CapabilitiesOptions = {},
  ): Promise<HostCapabilities> {
    checkVideoDecode("videoDecode", options.videoDecode);
    checkRenderer("renderer", options.renderer);
    const { signal } = options;
    if (signal?.aborted) throw new Alpha2AbortError();
    const videoDecode = options.videoDecode ?? this.#videoDecode;
    const renderer = options.renderer ?? this.#renderer;
    const key = this.#pool.keyFor({ videoDecode, renderer });
    let probe = this.#probes.get(key);
    if (probe === undefined) {
      const controller = new AbortController();
      const result = outsideSteps(() =>
        this.#request(
          "capabilities",
          {},
          { videoDecode, renderer },
          controller.signal,
        ),
      ).then((answer) => answer.result as HostCapabilities);
      // A report from before an OpenH264 install is not kept once a newer one is asked for.
      const generation = openH264InstallGeneration();
      if (generation !== this.#probesGeneration) this.#probes.clear();
      this.#probesGeneration = generation;
      const started: CapabilityProbe = {
        result,
        controller,
        waiting: 0,
        settled: false,
      };
      probe = started;
      this.#probes.set(key, started);
      result.then(
        () => {
          started.settled = true;
        },
        () => {
          started.settled = true;
          if (this.#probes.get(key) === started) this.#probes.delete(key);
        },
      );
    }
    if (probe.settled) return probe.result;
    // Calls without a signal count too: they keep the probe alive.
    const waited = probe;
    waited.waiting += 1;
    return new Promise((resolveCall, rejectCall) => {
      const leave = (): void => {
        signal?.removeEventListener("abort", abort);
        unblock();
        waited.waiting -= 1;
      };
      const withdraw = (error: Error): void => {
        leave();
        if (waited.waiting === 0 && !waited.settled) {
          if (this.#probes.get(key) === waited) this.#probes.delete(key);
          waited.controller.abort();
        }
        rejectCall(error);
      };
      const abort = (): void => withdraw(new Alpha2AbortError());
      let unblock = (): void => {};
      try {
        unblock = this.#pool.block();
      } catch (error) {
        withdraw(error as Error);
        return;
      }
      signal?.addEventListener("abort", abort, { once: true });
      waited.result.then(
        (report) => {
          leave();
          resolveCall(report);
        },
        (error: Error) => {
          leave();
          rejectCall(error);
        },
      );
    });
  }

  /**
   * Which media a purpose would read for each source, and what blocks it, without rendering.
   * Originals are hashed only when the project recorded a hash. Rejects with
   * {@link Alpha2ProjectValidationError} for an invalid project.
   */
  async conform(request: ConformRequest): Promise<ConformResult> {
    requireRequest(request, "conform");
    const project = checkedProject(request.project);
    validateMediaPaths(request, false);
    checkPurpose(request.purpose);
    return (
      await this.#request(
        "conform",
        {
          assets: mediaRecord(request.assets),
          proxies: proxiesPayload(request.proxies),
          frames: framesPayload(request.frames),
          ...(request.remoteContentHash === undefined
            ? {}
            : { remoteContentHash: request.remoteContentHash }),
          purpose: request.purpose ?? "export_original",
        },
        { videoDecode: this.#videoDecode, renderer: this.#renderer },
        request.signal,
        project,
      )
    ).result as ConformResult;
  }

  /**
   * Compiles a compose spec or binds, lints or describes a template without a GPU, with the
   * functions `alpha2/compose` and Python's `alpha2.compose` use. `compile` takes
   * `{spec, facts?, fonts?, theme?, templates?}`, `bind` `{template, data?, theme?, templates?}`,
   * `dataSchema` `{template}`, `lint` `{template, data?, templates?}`, `requirements` `{spec}`
   * and `templates` nothing. Rejects with {@link Alpha2HostError} `INVALID_INPUT`, whose `path`
   * and `problem` name where a spec, template or data fails.
   */
  async compose(
    action: ComposeAction,
    fields: Readonly<Record<string, unknown>> = {},
    signal?: AbortSignal,
  ): Promise<Record<string, unknown>> {
    checkComposeAction(action);
    return (
      await this.#request(
        "compose",
        Array.isArray(fields.fonts)
          ? {
              ...fields,
              action,
              fonts: fields.fonts.map((font: unknown) =>
                typeof font === "string" && font !== ""
                  ? absolutePath(font)
                  : font,
              ),
            }
          : { ...fields, action },
        { videoDecode: this.#videoDecode, renderer: this.#renderer },
        signal,
      )
    ).result as Record<string, unknown>;
  }

  /**
   * Applies an edit operation (`remove_ranges`, `split_at`, `bake`) to `project` in the host,
   * without a GPU; `projectJson` is the engine's canonical text, the same bytes on every surface.
   * Rejects with {@link Alpha2HostError} `INVALID_INPUT`, whose `refusal` names why, for an
   * invalid project or operation and for every refusal.
   */
  async edit(
    project: Project,
    edit: EditRequest,
    signal?: AbortSignal,
  ): Promise<AppliedEdit> {
    requireRequest(project, "edit");
    if (edit === undefined || edit === null)
      invalidShape("edit takes an edit operation after the project");
    const answer = (
      await this.#request(
        "edit",
        { project, edit },
        { videoDecode: this.#videoDecode, renderer: this.#renderer },
        signal,
      )
    ).result as { projectJson: string; report: EditReport };
    return {
      project: JSON.parse(answer.projectJson) as Project,
      projectJson: answer.projectJson,
      report: answer.report,
    };
  }

  /**
   * Every problem in `request.text`, which need not be JSON, as the report `diagnoseProject`,
   * `diagnoseSpec` and `diagnoseTemplate` of `alpha2` give. Rejects with
   * {@link Alpha2HostError} `INVALID_INPUT` for options the host does not take or a font file
   * it cannot read.
   */
  async diagnose(
    request: DiagnoseRequest,
    signal?: AbortSignal,
  ): Promise<DiagnosticReport> {
    requireRequest(request, "diagnose");
    const { fonts, ...fields } = request;
    checkFontPaths(fonts);
    return (
      await this.#request(
        "diagnose",
        fonts === undefined
          ? fields
          : {
              ...fields,
              fonts: fonts.map(absolutePath),
            },
        { videoDecode: this.#videoDecode, renderer: this.#renderer },
        signal,
      )
    ).result as DiagnosticReport;
  }

  /**
   * Renders and encodes `request.project` to `request.output` and resolves with that path.
   *
   * Rejects with {@link Alpha2ProjectValidationError} or `INVALID_INPUT` for an invalid request,
   * {@link Alpha2ConformError} when media is not ready, {@link Alpha2AbortError} on abort, and
   * {@link Alpha2HostError} otherwise. Under `auto` decode, a hardware decoder stall
   * (`DECODE_STALLED`) retries once in software with progress restarting; if that fails too, the
   * stall is its `cause` and `failure.diagnostics.decodeStall`.
   */
  async exportProject(
    request: ExportProjectRequest | AudioExportProjectRequest,
  ): Promise<string> {
    requireRequest(request, "exportProject");
    const project = checkedProject(request.project);
    validateExportRequest(request);
    const videoDecode = request.videoDecode ?? this.#videoDecode;
    const renderer = request.renderer ?? this.#renderer;
    const inputs = renderInputsPayload(request);
    const output = absolutePath(request.output);
    const video = request.includeVideo === false ? undefined : request;
    const renderCache =
      request.renderCache === undefined
        ? undefined
        : {
            ...request.renderCache,
            directory: absolutePath(request.renderCache.directory),
          };
    const run = (
      mode: VideoDecodeMode | undefined,
      onProgress: ExportProgressCallback | undefined,
    ) =>
      this.#request(
        "export",
        {
          ...inputs,
          startTicks: request.startTicks,
          endTicks: request.endTicks,
          frameRate: request.frameRate,
          includeAudio: request.includeAudio ?? true,
          ...(request.includeVideo === false ? { includeVideo: false } : {}),
          ...(request.stems === undefined || request.stems.length === 0
            ? {}
            : {
                stems: request.stems.map((stem) => ({
                  node: stem.node,
                  ...(stem.tap === undefined ? {} : { tap: stem.tap }),
                  output: absolutePath(stem.output),
                  ...(stem.audioCodec === undefined
                    ? {}
                    : { audioCodec: stem.audioCodec }),
                  ...(stem.audioQuality === undefined
                    ? {}
                    : { audioQuality: stem.audioQuality }),
                })),
              }),
          // Omitted fields are resolved by the host from the container.
          ...(request.container === undefined
            ? {}
            : { container: request.container }),
          ...(video?.videoCodec === undefined
            ? {}
            : { videoCodec: video.videoCodec }),
          ...(video?.alpha === true ? { alpha: true } : {}),
          ...(video?.bitDepth === undefined
            ? {}
            : { bitDepth: video.bitDepth }),
          videoEncoder: video?.videoEncoder,
          inputPolicy: request.inputPolicy ?? "auto",
          strategy: request.strategy ?? "render",
          videoQuality: request.videoQuality,
          ...(request.audioCodec === undefined
            ? {}
            : { audioCodec: request.audioCodec }),
          audioQuality: request.audioQuality,
          loudness: request.loudness,
          renderCache,
          ...(request.memory === undefined ? {} : { memory: request.memory }),
          output,
          overwrite: request.overwrite ?? false,
        },
        { videoDecode: mode, renderer },
        request.signal,
        project,
        onProgress,
      );
    const answer = await this.#retryingStall(
      run,
      videoDecode,
      request.onProgress,
      (error) => error.failure?.resource === "gpu",
    );
    const result = answer.result as
      NativeExportResult | NativeAudioExportResult;
    await (
      request.onResult as
        | ((
            result: NativeExportResult | NativeAudioExportResult,
          ) => void | Promise<void>)
        | undefined
    )?.(result);
    return request.output;
  }

  /**
   * Renders frames to 8-bit sRGB RGBA PNG images, identical to what an export draws before
   * encoding, written to files or returned as `png` for entries without an output. One host serves
   * all frames.
   *
   * Rejects as {@link exportProject} does, without the decode retry.
   */
  async stills(request: StillsRequest): Promise<StillResult> {
    requireRequest(request, "stills");
    const project = checkedProject(request.project);
    validateStillsRequest(request);
    const answer = await this.#request(
      "still",
      {
        ...renderInputsPayload(request),
        stills: request.stills.map(({ time, output }) =>
          output === undefined
            ? { time }
            : { time, output: absolutePath(output) },
        ),
        overwrite: request.overwrite ?? false,
        ...(request.alpha === true ? { alpha: true } : {}),
        ...(request.size === undefined
          ? {}
          : {
              size: {
                width: request.size.width,
                height: request.size.height,
              },
            }),
      },
      {
        videoDecode: request.videoDecode ?? this.#videoDecode,
        renderer: request.renderer ?? this.#renderer,
      },
      request.signal,
      project,
    );
    return withStillImages(answer);
  }

  /** Renders one frame; {@link stills} with a single entry. */
  async still(request: StillRequest): Promise<StillResult> {
    requireRequest(request, "still");
    const { time, output, ...rest } = request;
    return this.stills({ ...rest, stills: [{ time, output }] });
  }

  /**
   * Ends every host this client has started: each finishes the request it runs, then its standard
   * input closes. Resolves once they have exited. Later requests start new hosts. A client that is
   * dropped without it ends its hosts when it is collected, with a `ResourceWarning`.
   */
  async close(): Promise<void> {
    await this.#pool.close();
  }

  /**
   * Runs `extractor`, or the plugin `request.plugin` names, over `request.request`. The host
   * decodes and presents the input; a client-side extractor gets it step by step, while a plugin
   * runs inside the host, which fetches its manifest and files, checks them against their pinned
   * hashes and runs wasm sandboxed (native code only with `allowNative`). Resolves with the data
   * sets the session validated, `made_from` set to the conformed original and, for a plugin,
   * `made_by.plugin` naming the artifact that ran.
   *
   * A client-side extractor's `request.request.params` are checked against its `params_schema`
   * first. Rejects with `INVALID_EMIT` for output the session refuses, `EXTRACTOR_FAILED` when a
   * step fails, `EXTRACTOR_TIMEOUT` when a client step takes longer than the host's step timeout
   * (begin and end have none), a `PLUGIN_*` code when a plugin is refused, does not load, traps or
   * runs past its limits, and `Alpha2AbortError` on `signal`.
   */
  async extract(
    request: ExtractRequest,
    extractor?: Extractor,
  ): Promise<ExtractResult> {
    requireRequest(request, "extract");
    const plugin = request.plugin;
    if ((extractor === undefined) === (plugin === undefined))
      throw new Alpha2HostError(
        "INVALID_INPUT",
        "extract runs either a client-side extractor or request.plugin",
      );
    if (typeof request.request !== "object" || request.request === null)
      invalidShape("request.request must say what to extract");
    const project = checkedProject(request.project);
    // A source input draws nothing, so only a timeline input needs the effect resources.
    validateRenderInputs(request, {
      assetsRequired: false,
      effectResources: request.request.input?.from === "timeline",
    });
    let runs: Readonly<Record<string, unknown>>;
    if (extractor !== undefined) {
      const descriptor = extractor.describe();
      const problem = schemaProblem(
        descriptor.params_schema,
        request.request.params ?? {},
      );
      if (problem !== undefined)
        throw new Alpha2HostError(
          "INVALID_INPUT",
          `invalid params: ${problem}`,
        );
      runs = { descriptor };
    } else {
      runs = { plugin: pluginPayload(plugin) };
    }
    const onProgress = request.onProgress;
    const answer = await this.#request(
      "extract",
      {
        ...renderInputsPayload(request),
        request: request.request,
        ...runs,
      },
      { videoDecode: this.#videoDecode, renderer: this.#renderer },
      request.signal,
      project,
      undefined,
      {
        step: (message, attachments) =>
          extractor === undefined
            ? Promise.resolve({
                error: {
                  message: "this request runs no client-side extractor",
                },
              })
            : takeStep(extractor, message, attachments),
        progress: (progress) => onProgress?.(progress),
      },
    );
    return answer.result as ExtractResult;
  }

  /**
   * Runs the processor plugin `request.plugin` inside the host over `request.input`, writing each
   * named derived-media output to its target path in `request.outputs`.
   *
   * Rejects with {@link Alpha2ProjectValidationError} or `INVALID_INPUT` for invalid inputs,
   * `INVALID_EMIT` for invalid plugin media records, a `PLUGIN_*` code when the plugin fails to
   * load or run, and {@link Alpha2AbortError} on `request.signal`.
   */
  async processPlugin(
    request: ProcessPluginRequest,
  ): Promise<ProcessPluginResult> {
    requireRequest(request, "processPlugin");
    const project = checkedProject(request.project);
    if (
      typeof request.input !== "object" ||
      request.input === null ||
      Array.isArray(request.input)
    )
      invalidShape("request.input must be an object");
    validateRenderInputs(request, {
      assetsRequired: false,
      effectResources: request.input.from === "timeline",
    });
    checkOverwrite(request.overwrite);
    const plugin = pluginPayload(request.plugin);
    if (
      request.params !== undefined &&
      (typeof request.params !== "object" ||
        request.params === null ||
        Array.isArray(request.params))
    )
      invalidShape("request.params must be an object");
    if (
      typeof request.outputs !== "object" ||
      request.outputs === null ||
      Array.isArray(request.outputs)
    )
      invalidShape("request.outputs must map output names to file paths");
    const entries = Object.entries(request.outputs);
    if (entries.length === 0)
      invalidShape("request.outputs must name at least one output path");
    const outputs: Record<string, string> = {};
    for (const [name, path] of entries) {
      if (!nonEmptyString(name) || !nonEmptyString(path))
        invalidShape("request.outputs must map non-empty names to file paths");
      outputs[name] = absolutePath(path);
    }
    const answer = await this.#request(
      "processPlugin",
      {
        ...renderInputsPayload(request),
        plugin,
        input: request.input,
        params: request.params ?? {},
        outputs,
        overwrite: request.overwrite ?? false,
      },
      { videoDecode: this.#videoDecode, renderer: this.#renderer },
      request.signal,
      project,
      undefined,
      undefined,
      request.onProgress,
    );
    return answer.result as ProcessPluginResult;
  }

  /**
   * Writes a proxy of the media file `request.input`: a lighter H.264 MP4 of its default video and
   * audio, upright and with every picture at the original's time, which `conform` accepts in the
   * original's place. Needs no project. `capabilities.features.proxyGeneration` tells whether the
   * host can.
   *
   * Rejects with `INVALID_INPUT` for an invalid request and for a file without video or in HDR,
   * {@link Alpha2ConformError} when the file cannot be read, {@link Alpha2AbortError} on abort,
   * and {@link Alpha2HostError} otherwise. A hardware decoder stall retries once in software, as
   * in {@link exportProject}.
   */
  async generateProxy(
    request: GenerateProxyRequest,
  ): Promise<GenerateProxyResult> {
    requireRequest(request, "generateProxy");
    if (!nonEmptyString(request.input))
      invalidShape("request.input must be a file path or an https URL");
    if (!nonEmptyString(request.outputPath))
      invalidShape("request.outputPath must be a file path");
    checkOverwrite(request.overwrite);
    checkVideoDecode("videoDecode", request.videoDecode);
    validateProxySettings(request);
    const payload = {
      input: mediaLocation(request.input),
      outputPath: absolutePath(request.outputPath),
      overwrite: request.overwrite ?? false,
      longEdge: request.longEdge,
      keyframeIntervalSeconds: request.keyframeIntervalSeconds,
      audio: request.audio,
    };
    const videoDecode = request.videoDecode ?? this.#videoDecode;
    const answer = await this.#retryingStall(
      (mode, onProgress) =>
        this.#request(
          "proxy",
          payload,
          { videoDecode: mode, renderer: this.#renderer },
          request.signal,
          undefined,
          onProgress,
        ),
      videoDecode,
      request.onProgress,
      () =>
        (videoDecode ?? this.#pool.environment.ALPHA2_VIDEO_DECODE) !==
        "software",
    );
    return answer.result as GenerateProxyResult;
  }

  // A decoder stuck in the driver cannot be recovered in-process, so rerun on a software decode
  // host. Software stalls would recur and `hardware-required` forbids the fallback.
  async #retryingStall(
    run: (
      mode: VideoDecodeMode | undefined,
      onProgress: ExportProgressCallback | undefined,
    ) => Promise<HostAnswer>,
    videoDecode: VideoDecodeMode | undefined,
    onProgress: ExportProgressCallback | undefined,
    inHardware: (error: Alpha2HostError) => boolean,
  ): Promise<HostAnswer> {
    try {
      return await run(videoDecode, onProgress);
    } catch (error) {
      if (
        !(error instanceof Alpha2HostError) ||
        error.code !== "DECODE_STALLED" ||
        !inHardware(error) ||
        (videoDecode ?? this.#pool.environment.ALPHA2_VIDEO_DECODE) ===
          "hardware-required"
      )
        throw error;
      try {
        return await run("software", markingRestart(onProgress));
      } catch (retryError) {
        throw recordDecodeStall(retryError, error);
      }
    }
  }

  async #request(
    operation:
      | "capabilities"
      | "export"
      | "conform"
      | "still"
      | "compose"
      | "edit"
      | "diagnose"
      | "extract"
      | "processPlugin"
      | "proxy",
    payload: Readonly<Record<string, unknown>>,
    modes: HostModes,
    signal?: AbortSignal,
    project?: string,
    onProgress?: ExportProgressCallback,
    extraction?: Extraction,
    onProcessProgress?: (progress: ProcessProgress) => void | Promise<void>,
  ): Promise<HostAnswer> {
    if (signal?.aborted) throw new Alpha2AbortError();
    const requestId = `node-${process.pid}-${Date.now()}-${nextRequestSequence++}`;
    // Serialize before a host is taken so unserializable values (BigInt, cycles) start nothing.
    let frame: Frame;
    try {
      frame = encodeMessage(
        createRequest(operation, requestId, payload),
        project,
      );
    } catch (cause) {
      throw new Alpha2HostError(
        "INVALID_INPUT",
        `the ${operation} request cannot be written as JSON: ${cause instanceof Error ? cause.message : String(cause)}`,
        { cause },
      );
    }
    // The host would create its GPU device before refusing an oversized request.
    if (frame.headerBytes > MAX_REQUEST_HEADER_BYTES)
      throw new Alpha2HostError(
        "INVALID_INPUT",
        `the ${operation} request is ${frame.headerBytes} bytes of JSON; the host reads at most ${MAX_REQUEST_HEADER_BYTES}`,
      );
    return this.#pool.request(
      frame,
      requestId,
      modes,
      signal,
      onProgress,
      extraction,
      onProcessProgress,
    );
  }
}

const PLUGIN_KEYS = [
  "manifest",
  "sha256",
  "allowNative",
  "forceWasm",
  "supplied",
];

function pluginPayload(
  plugin: ExtractPlugin | undefined,
): Readonly<Record<string, unknown>> {
  if (!nonEmptyString(plugin?.manifest) || !nonEmptyString(plugin?.sha256))
    invalidShape("request.plugin needs its manifest and the manifest's sha256");
  const unknown = Object.keys(plugin).filter(
    (key) => !PLUGIN_KEYS.includes(key),
  );
  if (unknown.length > 0)
    invalidShape(`request.plugin has unknown keys: ${unknown.join(", ")}`);
  for (const key of ["allowNative", "forceWasm"] as const)
    if (plugin[key] !== undefined && typeof plugin[key] !== "boolean")
      invalidShape(`request.plugin.${key} must be true or false`);
  const supplied = plugin.supplied ?? {};
  if (
    typeof supplied !== "object" ||
    supplied === null ||
    Array.isArray(supplied) ||
    !Object.values(supplied).every(nonEmptyString)
  )
    invalidShape(
      "request.plugin.supplied maps resource slots to file or directory paths",
    );
  return {
    manifest: URL_SCHEME.test(plugin.manifest)
      ? plugin.manifest
      : absolutePath(plugin.manifest),
    sha256: plugin.sha256,
    allow_native: plugin.allowNative ?? false,
    force_wasm: plugin.forceWasm ?? false,
    supplied: Object.fromEntries(
      Object.entries(supplied).map(([slot, path]) => [
        slot,
        absolutePath(path),
      ]),
    ),
  };
}

/** Puts each returned PNG on its frame in place of the host's attachment index. */
function withStillImages(answer: HostAnswer): StillResult {
  const result = answer.result as StillResult;
  const stills = result.stills.map((frame) => {
    if (frame.output !== null) return frame;
    const { attachment: index, ...rest } = frame as ReturnedStillFrame & {
      attachment?: unknown;
    };
    const attachment =
      typeof index === "number" ? answer.attachments[index] : undefined;
    if (attachment?.type !== "image/png")
      throw new Alpha2HostError(
        "INVALID_RESPONSE",
        `alpha2-host returned the still at ${frame.frameTime} without its PNG attachment`,
      );
    return { ...rest, png: attachment.data };
  });
  return { ...result, stills };
}

const convenienceClients = new Map<string, Alpha2NodeClient>();

const droppedClients = new FinalizationRegistry<HostPool>((pool) => {
  pool.drop();
});

/**
 * {@link Alpha2NodeClient.getCapabilities} on a client shared by module-level calls with the same
 * `concurrency` and resolved binary.
 */
export async function getCapabilities(
  options: Alpha2NodeOptions & CapabilitiesOptions = {},
): Promise<HostCapabilities> {
  return sharedClient(options).getCapabilities({
    ...(options.signal === undefined ? {} : { signal: options.signal }),
    ...(options.videoDecode === undefined
      ? {}
      : { videoDecode: options.videoDecode }),
    ...(options.renderer === undefined ? {} : { renderer: options.renderer }),
  });
}

/**
 * {@link Alpha2NodeClient.exportProject} on a client shared by module-level calls with the same
 * `concurrency` and resolved binary, so `concurrency` holds across calls. `options.videoDecode`
 * and `options.renderer` apply where the request names none.
 */
export async function exportProject(
  request: ExportProjectRequest | AudioExportProjectRequest,
  options: Alpha2NodeOptions = {},
): Promise<string> {
  requireRequest(request, "exportProject");
  return sharedClient(options).exportProject({
    ...request,
    ...(request.videoDecode === undefined && options.videoDecode !== undefined
      ? { videoDecode: options.videoDecode }
      : {}),
    ...(request.renderer === undefined && options.renderer !== undefined
      ? { renderer: options.renderer }
      : {}),
  });
}

/** {@link Alpha2NodeClient.stills} on the shared client. */
export async function stills(
  request: StillsRequest,
  options: Alpha2NodeOptions = {},
): Promise<StillResult> {
  requireRequest(request, "stills");
  return sharedClient(options).stills({
    ...request,
    ...(request.videoDecode === undefined && options.videoDecode !== undefined
      ? { videoDecode: options.videoDecode }
      : {}),
    ...(request.renderer === undefined && options.renderer !== undefined
      ? { renderer: options.renderer }
      : {}),
  });
}

/** {@link Alpha2NodeClient.still} on the shared client. */
export async function still(
  request: StillRequest,
  options: Alpha2NodeOptions = {},
): Promise<StillResult> {
  requireRequest(request, "still");
  const { time, output, ...rest } = request;
  return stills({ ...rest, stills: [{ time, output }] }, options);
}

/** Keyed without decode mode and renderer, which travel per request, so calls share a bound. */
function sharedClient(options: Alpha2NodeOptions): Alpha2NodeClient {
  const concurrency = options.concurrency ?? 1;
  if (!Number.isSafeInteger(concurrency) || concurrency < 1) {
    throw new RangeError("concurrency must be a positive integer");
  }
  const { videoDecode, renderer, ...kept } = options;
  checkVideoDecode("videoDecode", videoDecode);
  checkRenderer("renderer", renderer);
  const hostStartTimeoutMs = checkHostStartTimeout(options.hostStartTimeoutMs);
  const binary = resolveHostBinary(options);
  const cacheDirectory =
    options.cacheDirectory === undefined
      ? undefined
      : resolve(options.cwd ?? process.cwd(), options.cacheDirectory);
  const shared = Object.fromEntries(
    Object.entries({
      ...kept,
      hostPath: binary,
      concurrency,
      hostStartTimeoutMs,
      cacheDirectory,
    }).filter(([, value]) => value !== undefined),
  ) as Alpha2NodeOptions;
  const flags = JSON.stringify(serveFlagsOf(shared));
  const key = `${concurrency}\0${hostStartTimeoutMs}\0${binary}\0${cacheDirectory ?? ""}\0${flags}`;
  let client = convenienceClients.get(key);
  if (client === undefined) {
    client = new Alpha2NodeClient(shared);
    convenienceClients.set(key, client);
  }
  return client;
}

function serveFlagsOf(options: Alpha2NodeOptions): string[] {
  return [
    ...extractStepTimeoutFlags(options.extractStepTimeoutMs),
    ...pluginFlags(options.plugins, options.cwd ?? process.cwd()),
    ...remoteMediaFlags(options.remoteMedia),
    ...readerFlags(options.readers),
  ];
}

/** `callback` with its next report marked `restarted`. */
function markingRestart(
  callback: ExportProgressCallback | undefined,
): ExportProgressCallback | undefined {
  if (callback === undefined) return undefined;
  let pending = true;
  return (progress) => {
    const marked = pending
      ? { ...progress, restarted: true as const }
      : progress;
    pending = false;
    return callback(marked);
  };
}

/** Must match the host's limit on a request's header. */
const MAX_REQUEST_HEADER_BYTES = 2 * MAX_PROJECT_JSON_BYTES;

let nextRequestSequence = 0;
