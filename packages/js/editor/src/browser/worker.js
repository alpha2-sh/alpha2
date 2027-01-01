import { Alpha2WasmError, serializeError } from "alpha2/worker-error";
import { withinActiveTime } from "alpha2/active-clock";
import { SourcePixels } from "./runtime/sources.js";
import {
  dropRangeBlocks,
  isRangeFile,
  keepRangeBlocks,
  reviveAssetFiles,
  reviveRangeFile,
} from "./runtime/range-file.js";
import { extensionWasmUrls } from "./runtime/extension-import.js";
import { AudioWindowSupplier, mixBlock } from "./runtime/audio.js";
import {
  PartsRefused,
  ProjectHandovers,
  projectFacts,
} from "./runtime/project-loads.js";

const INSTALLED = Symbol.for("alpha2.editorWorker");
/** How long `WorkerPreview.dispose()` waits for the worker's reply before terminating it. */
const DISPOSE_REPLY_MS = 1000;
/**
 * Active milliseconds the worker may take for a request once it answered those before it, by type;
 * others take the default.
 */
const REQUEST_TIMEOUT_MS = Object.freeze({
  init: 60_000,
  "replace-project": 60_000,
});
const DEFAULT_REQUEST_TIMEOUT_MS = 30_000;

/**
 * Serves the editor's preview protocol (`createWorkerPreview`) on `scope`, a dedicated worker's
 * global. Requests run one at a time in arrival order. A `cancel` or `replace-project` stops the
 * render in flight and drops seeks that arrived before it. Requests from another session or an
 * older revision are answered with an error. A second call on the same scope returns the first
 * call's handle and leaves its handler in place.
 * @param {import("./types.js").EditorWorkerScope} scope
 * @returns {{ dispose(): Promise<void> }} Waits for queued requests, releases the engine and
 *   decoders, and detaches the message handler.
 */
export function installEditorWorker(scope) {
  // Bundles whose lazy engine chunk imports the worker's entry chunk evaluate the entry again in
  // some browsers; a fresh handler there would answer every request after `init` as stale.
  const installed = scope[INSTALLED];
  if (installed) return installed;
  const handle = serveEditorWorker(scope);
  scope[INSTALLED] = handle;
  return handle;
}

function serveEditorWorker(scope) {
  let engine = null,
    pixels = null,
    audio = null,
    sessionId = null,
    bitmapOutput = false,
    currentProject = null,
    revision = -1,
    // The last posted renderer diagnostics; a seek reply carries only newer ones.
    sentDiagnostics = null,
    tail = Promise.resolve();
  const assets = new Map(),
    library = { get: (id) => assets.get(id) };
  // The canvas takes the render size (document size times preview scale); unchanged with nothing
  // loaded.
  const sizeCanvas = () => {
    const size = currentProject?.hasContent ? engine.previewSize : null;
    if (size) engine.resize(size[0], size[1]);
    return size;
  };
  const context = () => ({
    width: engine.project.settings.width,
    height: engine.project.settings.height,
    liveSourceIds: new Set(engine.project.sources.map((s) => s.id)),
    getLayer: (id) => {
      const asset = library.get(id);
      return asset?.kind === "text" ? { id, kind: "image", asset } : asset;
    },
  });
  // Counts cancels and project replacements. Requests remember the count on arrival, so work queued
  // before a cancel or replacement is dropped however long it waited.
  let epoch = 0;
  scope.onmessage = ({ data: request }) => {
    if (request.type === "cancel" || request.type === "replace-project") {
      epoch += 1;
      // The render in flight is for what this replaces, so stop it.
      engine?.invalidate();
    }
    if (request.type === "dispose" && request.sessionId === sessionId)
      engine?.stop();
    const arrived = epoch;
    tail = tail.then(async () => {
      const { requestId, type } = request;
      const response = {
        sessionId: request.sessionId,
        revision: request.revision,
        requestId,
      };
      try {
        if (type === "init") {
          if (engine) throw Error("Worker already initialized");
          sessionId = request.sessionId;
          bitmapOutput = request.bitmapOutput === true;
          pixels = new SourcePixels(library, {
            extensionWasmUrls: extensionWasmUrls(request.runtimeAssets),
          });
          const { Engine } = await import("./runtime/engine.js");
          engine = new Engine(
            request.canvas ??
              new OffscreenCanvas(request.width ?? 16, request.height ?? 16),
            pixels,
            library,
            request.runtimeAssets,
            {
              unreadableFrames: "present",
              videoConversion: request.videoConversion,
              opaqueEngineFrames: request.opaqueEngineFrames,
              renderer: request.renderer ?? "auto",
              wasmModule: request.wasmModule,
            },
          );
          audio = new AudioWindowSupplier(library);
          engine.backend = "worker";
          await engine.start();
        } else {
          if (!engine || request.sessionId !== sessionId)
            throw Error("Stale worker session");
          if (request.revision < revision) throw Error("Stale worker revision");
          if (type === "replace-project") {
            currentProject = null;
            // What the previous project sent and still uses stays, decoders included.
            const keep = new Set(request.keep ?? []);
            for (const id of [...assets.keys()])
              if (!keep.has(id)) assets.delete(id);
            await pixels.release(keep);
            for (const asset of request.assets ?? [])
              assets.set(asset.id, reviveAssetFiles(asset));
            if (request.fonts) engine.setCaptionFonts(request.fonts);
            const { project, sent } = request;
            try {
              if (project.hasContent)
                engine.loadProject(project, "preview", sent);
            } catch (error) {
              if (!(error instanceof PartsRefused)) throw error;
              scope.postMessage({
                ...response,
                ok: true,
                value: { partsRefused: true },
              });
              return;
            }
            currentProject = project;
            const renderSize = sizeCanvas();
            // Sources are fitted in document space; the render scales them.
            pixels.setOutputSize(
              project.settings.width,
              project.settings.height,
            );
            audio.configure(engine.audioEngine, project);
            revision = request.revision;
            scope.postMessage({ ...response, ok: true, value: { renderSize } });
            return;
          } else if (type === "seek") {
            const generation = engine.generation;
            const {
              rendered,
              unchanged,
              degradedSources = [],
            } = arrived !== epoch || !currentProject?.hasContent
              ? { rendered: false, unchanged: false }
              : await engine.render(request.tick / 120000, {
                  generation,
                  context: context(),
                  capture: bitmapOutput,
                  redraw: request.redraw === true,
                  ...(request.provisional === true
                    ? {
                        onProvisional: () => {
                          const nearest = bitmapOutput
                            ? engine.canvas.transferToImageBitmap()
                            : null;
                          scope.postMessage(
                            {
                              type: "provisional-frame",
                              sessionId: request.sessionId,
                              requestId,
                              ...(nearest ? { bitmap: nearest } : {}),
                            },
                            nearest ? [nearest] : [],
                          );
                        },
                      }
                    : {}),
                });
            // An unchanged frame was not presented; the surface it was copied to still shows it.
            const bitmap =
              rendered && !unchanged && bitmapOutput
                ? engine.canvas.transferToImageBitmap()
                : null;
            const engineDiagnostics =
              engine.lastDiagnostics !== sentDiagnostics
                ? engine.lastDiagnostics
                : null;
            sentDiagnostics = engine.lastDiagnostics;
            scope.postMessage(
              {
                ...response,
                ok: true,
                value: {
                  rendered,
                  unchanged,
                  degradedSources,
                  diagnostics: pixels.diagnostics,
                  ...(engineDiagnostics ? { engineDiagnostics } : {}),
                  ...(bitmap ? { bitmap } : {}),
                },
              },
              bitmap ? [bitmap] : [],
            );
            return;
          } else if (type === "set-preview-scale") {
            engine.setPreviewScale(request.scale);
            const renderSize = sizeCanvas();
            scope.postMessage({ ...response, ok: true, value: { renderSize } });
            return;
          } else if (type === "set-idle") {
            engine.setIdle(request.idle);
          } else if (type === "set-preview-shutter-samples") {
            engine.setPreviewShutterSamples(request.samples);
          } else if (type === "warm-file") {
            const file = reviveRangeFile(request.file);
            if (isRangeFile(file)) keepRangeBlocks(file, request.blocks ?? []);
            pixels.warmFile(file);
          } else if (type === "drop-file") {
            dropRangeBlocks(request.file);
            pixels.dropFile(request.file);
          } else if (type === "set-tracing") {
            if (request.passTiming !== undefined)
              engine.setPassTiming(request.passTiming);
            if (request.traceUploads !== undefined)
              engine.traceUploads = request.traceUploads;
          } else if (type === "audio-mix") {
            await audio.supply(request.startSample, request.frames);
            const planes = mixBlock(
              engine.audioEngine,
              request.startSample,
              request.frames,
              false,
            );
            const owned = planes.map((p) => p.slice());
            scope.postMessage(
              { ...response, ok: true, value: owned },
              owned.map((p) => p.buffer),
            );
            return;
          } else if (type === "resize")
            engine.resize(request.width, request.height);
          else if (type === "register-fonts")
            engine.setCaptionFonts(request.fonts);
          else if (type === "register-effects")
            await engine.registerEffects(request.effects);
          else if (type === "dispose") {
            await audio.close();
            await engine.dispose();
            await pixels.dispose();
            assets.clear();
            engine = null;
          } else if (type !== "cancel")
            throw Error(`Unknown editor worker request ${type}`);
        }
        scope.postMessage({ ...response, ok: true });
      } catch (error) {
        // What the bridge decides by: code, fatality, name and failure, plus the cause's code,
        // since a source the browser cannot hand over arrives wrapped in the frame that needed it.
        const causeCode = error?.cause?.code;
        // Read the GPU loss report before the engine is freed; the page's recovery ladder uses it.
        let lossReport;
        try {
          lossReport = engine?.lossReport();
        } catch {
          lossReport = undefined;
        }
        const serialized = serializeError(error, false, "worker_error");
        try {
          scope.postMessage({
            ...response,
            ok: false,
            error: {
              ...serialized,
              ...(typeof causeCode === "string" ? { causeCode } : {}),
              ...(lossReport === undefined ? {} : { lossReport }),
            },
          });
        } catch {
          // A field that cannot be cloned must not leave the request unanswered.
          scope.postMessage({
            ...response,
            ok: false,
            error: {
              code: "worker_error",
              message: String(serialized.message),
              fatal: serialized.fatal === true,
            },
          });
        }
      }
    });
    // One request that fails outside its handler must not stop the ones after it.
    tail = tail.catch(() => {});
  };
  return {
    async dispose() {
      engine?.stop();
      await tail;
      await audio?.close();
      await engine?.dispose();
      await pixels?.dispose();
      assets.clear();
      scope.onmessage = null;
      delete scope[INSTALLED];
    },
  };
}

/**
 * Drives a preview renderer in `worker`, which must run `installEditorWorker`. The caller owns the
 * worker; `dispose()` terminates it. This port renders picture and mixes audio blocks only, apart
 * from a bridge's main-thread audio output. Every call waits for `ready`, which rejects if the
 * worker cannot start its engine; a disposed preview rejects new calls, and a worker error rejects
 * every pending and later call. A request unanswered past its deadline (active time, see
 * `WorkerPreviewOptions.requestTimeoutMs`) fails the worker the same way, with a fatal
 * `worker_timeout`. `dispose()` waits at most a second for the worker's reply.
 * @param {Worker} worker
 * @param {import("./types.js").WorkerPreviewOptions} [options]
 * @returns {import("./types.js").WorkerPreview}
 */
export function createWorkerPreview(
  worker,
  {
    sessionId = crypto.randomUUID(),
    runtimeAssets = {},
    wasmModule,
    canvas,
    bitmapOutput = false,
    width = 16,
    height = 16,
    videoConversion,
    opaqueEngineFrames,
    renderer,
    requestTimeoutMs,
  } = {},
) {
  let nextId = 0,
    latestSeek = 0,
    revision = 0,
    disposed = false,
    // Set once the worker failed as a whole; every later call rejects with it at once.
    failure = null;
  const pending = new Map();
  const handovers = new ProjectHandovers();
  const rejectAll = (error) => {
    for (const waiter of pending.values()) waiter.reject(error);
    pending.clear();
  };
  worker.onmessage = ({ data }) => {
    if (data.type === "provisional-frame") {
      const waiting =
        data.sessionId === sessionId && data.requestId === latestSeek
          ? pending.get(data.requestId)
          : undefined;
      if (waiting?.onProvisional) waiting.onProvisional(data.bitmap);
      else data.bitmap?.close();
      return;
    }
    if (data.sessionId !== sessionId) {
      data.value?.bitmap?.close();
      return;
    }
    const waiter = pending.get(data.requestId);
    if (!waiter) {
      data.value?.bitmap?.close();
      return;
    }
    pending.delete(data.requestId);
    if (data.ok) waiter.resolve(data.value);
    else {
      const error = new Alpha2WasmError(data.error);
      if (typeof data.error.causeCode === "string")
        Object.defineProperty(error, "cause", {
          value: { code: data.error.causeCode },
          configurable: true,
        });
      if (data.error.lossReport !== undefined)
        Object.defineProperty(error, "lossReport", {
          value: data.error.lossReport,
          configurable: true,
        });
      waiter.reject(error);
    }
  };
  const fail = (message, code = "worker_error") => {
    failure ??= new Alpha2WasmError({ code, message, fatal: true });
    rejectAll(failure);
    return failure;
  };
  worker.onerror = (event) =>
    fail(event?.message || "The preview worker failed");
  worker.onmessageerror = () =>
    fail("A preview worker reply could not be read");
  const send = (type, body = {}, transfer = [], onProvisional = undefined) => {
    const requestId = ++nextId;
    if (type === "seek") latestSeek = requestId;
    return new Promise((resolve, reject) => {
      pending.set(requestId, { resolve, reject, onProvisional });
      try {
        worker.postMessage(
          { type, sessionId, revision, requestId, ...body },
          transfer,
        );
      } catch (error) {
        pending.delete(requestId);
        reject(error);
      }
    });
  };
  let answered = Promise.resolve();
  const call = (type, body, transfer, onProvisional) => {
    if (disposed) return Promise.reject(new Error("Worker preview disposed"));
    if (failure) return Promise.reject(failure);
    const limit =
      requestTimeoutMs ??
      REQUEST_TIMEOUT_MS[type] ??
      DEFAULT_REQUEST_TIMEOUT_MS;
    const reply = send(type, body, transfer, onProvisional);
    answered = answered
      .then(() =>
        withinActiveTime(reply, limit, () =>
          fail(
            `The preview worker did not answer ${type} within ${limit / 1000} s of active time`,
            "worker_timeout",
          ),
        ),
      )
      .catch(() => {});
    return reply;
  };
  const ready = call(
    "init",
    {
      runtimeAssets,
      ...(wasmModule ? { wasmModule } : {}),
      bitmapOutput,
      width,
      height,
      ...(videoConversion === undefined ? {} : { videoConversion }),
      ...(opaqueEngineFrames === undefined ? {} : { opaqueEngineFrames }),
      ...(renderer === undefined ? {} : { renderer }),
      ...(canvas ? { canvas } : {}),
    },
    canvas ? [canvas] : [],
  );
  return {
    ready,
    async replaceProject(
      project,
      nextRevision,
      assets = [],
      fonts = [],
      keep = [],
    ) {
      await ready;
      revision = Math.max(revision, nextRevision);
      const facts = projectFacts(project);
      const replace = (body) =>
        call("replace-project", {
          revision: nextRevision,
          project: facts,
          sent: { ...body, counts: handovers.counts },
          assets,
          fonts,
          keep,
        });
      if (!facts.hasContent) return replace({});
      const handover = handovers.of(project);
      let reply = await replace({ update: handover.parts() });
      if (reply?.partsRefused)
        reply = await replace({ text: handover.whole() });
      handover.loaded();
      return reply;
    },
    async seek(tick, { onProvisional, redraw = false } = {}) {
      await ready;
      return call(
        "seek",
        {
          tick,
          provisional: onProvisional !== undefined,
          ...(redraw ? { redraw } : {}),
        },
        [],
        onProvisional,
      );
    },
    async setPreviewScale(scale) {
      await ready;
      return call("set-preview-scale", { scale });
    },
    async setPreviewShutterSamples(samples) {
      await ready;
      return call("set-preview-shutter-samples", { samples });
    },
    async setIdle(idle) {
      await ready;
      return call("set-idle", { idle });
    },
    async setTracing(options) {
      await ready;
      return call("set-tracing", options);
    },
    async registerEffects(effects) {
      await ready;
      return call("register-effects", { effects });
    },
    async warmFile(file, { blocks = [] } = {}) {
      await ready;
      return call("warm-file", { file, blocks });
    },
    async dropFile(file) {
      await ready;
      return call("drop-file", { file });
    },
    async mix(startSample, frames) {
      await ready;
      return call("audio-mix", { startSample, frames });
    },
    cancel: () => call("cancel"),
    async dispose() {
      if (disposed) return;
      disposed = true;
      // The worker releases its engine if it answers in time; terminating frees it either way.
      if (!failure) {
        let timer = 0;
        await Promise.race([
          send("dispose").catch(() => {}),
          new Promise((resolve) => {
            timer = setTimeout(resolve, DISPOSE_REPLY_MS);
          }),
        ]);
        clearTimeout(timer);
      }
      worker.terminate();
      rejectAll(new Error("Worker disposed"));
    },
  };
}
