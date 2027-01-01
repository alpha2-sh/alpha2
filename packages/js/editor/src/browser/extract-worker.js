// Runs a plugin off the page's thread. Hosts bundling the
// `@alpha2-sh/editor/extract-worker` entry pass `runtimeAssets.extractWorkerFactory`; each run gets
// its own worker, terminated when it settles or is cancelled.
import { runExtractor } from "alpha2/extract";
import { restorePlugin } from "alpha2/plugins";
import { runProcessor } from "alpha2/process";

import { holdLife } from "./runtime/locks.js";
import { reviveRangeFile } from "./runtime/range-file.js";
import { loadEngineWasm } from "./runtime/wasm.js";
import { watchWorker } from "./runtime/worker-life.js";

/** An error as it crosses to the page: its name, message, code, details and decode facts. */
function wireError(error) {
  return {
    name: error?.name ?? "Error",
    message: String(error?.message ?? error),
    ...(typeof error?.code === "string" ? { code: error.code } : {}),
    ...(error?.details === undefined ? {} : { details: error.details }),
    ...(error?.facts === undefined ? {} : { facts: error.facts }),
  };
}

/** The error the worker reported, with the code, details and facts callers read. */
function pageError(wired) {
  const error = new Error(wired.message);
  error.name = wired.name;
  if (wired.code !== undefined) error.code = wired.code;
  if (wired.details !== undefined) error.details = wired.details;
  if (wired.facts !== undefined) error.facts = wired.facts;
  return error;
}

/**
 * Answers one `{ type: "run" }` posted to `scope` (a dedicated worker's global): runs the plugin
 * with `runExtractor`, or `runProcessor` when its `kind` is `processor`, posting
 * `{ type: "started", held }` (`held`: it holds the Web Lock `lifeLock` of the request until it
 * ends), `{ type: "progress" }` as it goes, `{ type: "frame", id, time, width, height }` for each timeline
 * frame, which the page answers with `{ type: "frame", id, rgba }` or `{ id, error }`, and `{ type: "audio", id, startSample, frames, tap }` for each block
 * of the timeline's mix, answered with `{ type: "audio", id, left, right }` or `{ id, error }`;
 * then `{ type: "done", result }` or `{ type: "failed", error }`.
 * @param {{ onmessage: ((event: MessageEvent) => void) | null, postMessage(message: unknown, transfer?: Transferable[]): void }} scope
 */
export function installExtractWorker(scope) {
  const asked = new Map();
  let nextAsked = 0;
  const askPage = (message) =>
    new Promise((resolve, reject) => {
      const id = nextAsked++;
      asked.set(id, { resolve, reject });
      scope.postMessage({ ...message, id });
    });
  scope.onmessage = async ({ data }) => {
    if (data?.type === "frame" || data?.type === "audio") {
      const pending = asked.get(data.id);
      asked.delete(data.id);
      if (data.error === undefined) pending?.resolve(data);
      else pending?.reject(pageError(data.error));
      return;
    }
    if (data?.type !== "run") return;
    scope.postMessage({ type: "started", held: await holdLife(data.lifeLock) });
    try {
      const binding = await loadEngineWasm(data.wasmUrl);
      const plugin = restorePlugin(data.plugin);
      const timelineFrame = data.timeline
        ? (time, width, height) =>
            askPage({ type: "frame", time, width, height }).then(
              ({ rgba }) => ({ width, height, rgba }),
            )
        : undefined;
      const timelineAudio = data.timelineAudio
        ? (startSample, frames, tap) =>
            askPage({ type: "audio", startSample, frames, tap })
        : undefined;
      const run = data.kind === "processor" ? runProcessor : runExtractor;
      const result = await run(
        {
          binding,
          audioBinding: binding,
          project: data.project,
          request: data.request,
          ...(data.media
            ? {
                media: Object.fromEntries(
                  Object.entries(data.media).map(([id, file]) => [
                    id,
                    reviveRangeFile(file),
                  ]),
                ),
              }
            : {}),
          ...(timelineFrame ? { timelineFrame } : {}),
          ...(timelineAudio ? { timelineAudio } : {}),
          ...(data.madeFrom ? { madeFrom: data.madeFrom } : {}),
          onProgress: (progress) =>
            scope.postMessage({ type: "progress", progress }),
        },
        plugin,
      );
      scope.postMessage({ type: "done", result });
    } catch (error) {
      scope.postMessage({ type: "failed", error: wireError(error) });
    }
  };
}

/**
 * Runs `plugin` (`loadPlugin`'s) in a worker from `factory` (running {@link installExtractWorker})
 * over `request`, as `runExtractor` or, for a `processor`, `runProcessor` would on the page.
 * `timelineFrame` draws the frames and `timelineAudio` mixes the sound a timeline input asks for, on the page. Aborting `signal`
 * terminates the worker at once, a plugin call in flight included, and rejects with its reason.
 * Resolves with `null` when the worker does not start, so the caller can run on the page instead.
 * @template Progress
 * @param {() => Worker} factory
 * @param {{
 *   wasmUrl?: string,
 *   kind: import("alpha2/plugins").PluginKind,
 *   plugin: import("alpha2/plugins").LoadedPlugin,
 *   project: import("alpha2/project").Project,
 *   request: Pick<import("alpha2/extractor").ExtractRun, "input" | "params">,
 *   media?: Readonly<Record<string, Blob | import("./types.js").RangeFile>>,
 *   timelineFrame?: (time: bigint, width: number, height: number) => Promise<{ rgba: Uint8Array }>,
 *   timelineAudio?: import("alpha2/extract").TimelineAudio,
 *   madeFrom?: unknown,
 *   onProgress?: (progress: Progress) => void,
 *   signal: AbortSignal,
 * }} options
 * @returns {Promise<unknown>}
 */
export async function runInWorker(factory, options) {
  const { transferablePlugin } = await import("alpha2/plugins");
  const { signal } = options;
  signal.throwIfAborted();
  let worker;
  try {
    worker = factory();
  } catch {
    return null;
  }
  return new Promise((resolve, reject) => {
    let started = false;
    const end = () => {
      life.end();
      signal.removeEventListener("abort", abort);
      worker.terminate();
    };
    const abort = () => {
      end();
      reject(signal.reason ?? new DOMException("Aborted", "AbortError"));
    };
    const notStarted = () => {
      end();
      resolve(null);
    };
    const workerEnded = (message) => {
      end();
      reject(new Error(`the plugin worker failed: ${message ?? "it ended"}`));
    };
    const life = watchWorker({
      onNoStart: notStarted,
      onGone: () => workerEnded(),
    });
    signal.addEventListener("abort", abort, { once: true });
    worker.onmessage = async ({ data }) => {
      if (data?.type === "started") {
        started = true;
        life.started(data.held);
      } else if (data?.type === "progress") options.onProgress?.(data.progress);
      else if (data?.type === "frame") {
        try {
          const { rgba } = await options.timelineFrame(
            data.time,
            data.width,
            data.height,
          );
          worker.postMessage({ type: "frame", id: data.id, rgba }, [
            rgba.buffer,
          ]);
        } catch (error) {
          worker.postMessage({
            type: "frame",
            id: data.id,
            error: wireError(error),
          });
        }
      } else if (data?.type === "audio") {
        try {
          const block = await options.timelineAudio(
            data.startSample,
            data.frames,
            data.tap,
          );
          const left = block.left.slice();
          const right = block.right.slice();
          worker.postMessage({ type: "audio", id: data.id, left, right }, [
            left.buffer,
            right.buffer,
          ]);
        } catch (error) {
          worker.postMessage({
            type: "audio",
            id: data.id,
            error: wireError(error),
          });
        }
      } else if (data?.type === "done") {
        end();
        resolve(data.result);
      } else if (data?.type === "failed") {
        end();
        reject(pageError(data.error));
      }
    };
    worker.onerror = (event) => {
      event?.preventDefault?.();
      if (started) workerEnded(event?.message);
      else notStarted();
    };
    try {
      worker.postMessage({
        type: "run",
        lifeLock: life.lifeLock,
        kind: options.kind,
        ...(options.wasmUrl === undefined ? {} : { wasmUrl: options.wasmUrl }),
        plugin: transferablePlugin(options.plugin),
        project: options.project,
        request: options.request,
        timeline: options.timelineFrame !== undefined,
        timelineAudio: options.timelineAudio !== undefined,
        ...(options.media ? { media: options.media } : {}),
        ...(options.madeFrom ? { madeFrom: options.madeFrom } : {}),
      });
    } catch (error) {
      end();
      reject(error);
    }
  });
}
