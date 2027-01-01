import { EditorError } from "../core/document.js";
import { convertProxy } from "./runtime/proxy-conversion.js";
import { holdLife } from "./runtime/locks.js";
import { reviveRangeFile } from "./runtime/range-file.js";
import { watchWorker } from "./runtime/worker-life.js";

const CANCEL_GRACE_MS = 2_000;

/** @typedef {import("./runtime/proxy-conversion.js").ProxyRequest} ProxyRequest */

function wireError(error) {
  return {
    name: error?.name ?? "Error",
    message: String(error?.message ?? error),
    ...(error instanceof EditorError
      ? {
          editor: {
            code: error.code,
            operation: error.operation,
            entityId: error.entityId,
            recoverable: error.recoverable,
          },
        }
      : {}),
  };
}

function pageError({ name, message, editor }) {
  return editor
    ? new EditorError(
        editor.code,
        message,
        editor.operation,
        editor.entityId,
        editor.recoverable,
      )
    : Object.assign(new Error(message), { name });
}

/**
 * Answers one `{ type: "convert", request, wasm, lifeLock }` posted to `scope` (a dedicated worker's
 * global) with `convertProxy`: `{ type: "started", held }`, `{ type: "progress", fraction }` as it
 * goes, then `{ type: "converted", record, file }` or `{ type: "failed", error }`. `held` tells that
 * the worker holds the Web Lock `lifeLock` until it ends. `{ type: "cancel" }` stops the conversion,
 * answered as a failure once nothing is written any more.
 * @param {{ onmessage: ((event: MessageEvent) => void) | null, postMessage(message: unknown): void }} scope
 */
export function installProxyWorker(scope) {
  const cancelled = new AbortController();
  scope.onmessage = async ({ data }) => {
    if (data?.type === "cancel") {
      cancelled.abort();
      return;
    }
    if (data?.type !== "convert") return;
    scope.postMessage({ type: "started", held: await holdLife(data.lifeLock) });
    try {
      const { record, file } = await convertProxy(
        { ...data.request, file: reviveRangeFile(data.request.file) },
        {
          signal: cancelled.signal,
          onProgress: (fraction) =>
            scope.postMessage({ type: "progress", fraction }),
          engine: async () =>
            (await import("./runtime/wasm.js")).loadEngineWasm(data.wasm),
        },
      );
      scope.postMessage({ type: "converted", record, file });
    } catch (error) {
      scope.postMessage({ type: "failed", error: wireError(error) });
    }
  };
}

/**
 * Runs `convertProxy` with `request` in a worker from `factory` (running
 * {@link installProxyWorker}), which runs the module `engine` loads on the page. Aborting `signal`
 * rejects with its reason once the worker writes no more, at the latest after
 * {@link CANCEL_GRACE_MS}. Resolves with `null` when the worker does not start, so the caller can
 * convert on the page instead.
 * @param {() => Worker} factory
 * @param {ProxyRequest} request
 * @param {{ signal?: AbortSignal, onProgress?: (fraction: number) => void, engine: () => Promise<unknown> }} options
 * @returns {Promise<Awaited<ReturnType<typeof convertProxy>> | null>}
 */
export async function convertInWorker(
  factory,
  request,
  { signal, onProgress, engine },
) {
  await engine();
  const { engineWasmModule } = await import("./runtime/wasm.js");
  signal?.throwIfAborted();
  /** @type {Worker} */
  let worker;
  try {
    worker = factory();
  } catch {
    return null;
  }
  return new Promise((resolve, reject) => {
    let started = false;
    let graceTimer;
    const end = () => {
      clearTimeout(graceTimer);
      life.end();
      signal?.removeEventListener("abort", abort);
      worker.onmessage = null;
      worker.onerror = null;
      worker.terminate();
    };
    const fail = (error) => {
      end();
      reject(signal?.aborted ? signal.reason : error);
    };
    const workerEnded = (message) =>
      fail(
        new EditorError(
          "proxy_worker_failed",
          `The proxy worker failed: ${message ?? "it ended"}`,
          "proxy",
        ),
      );
    const notStarted = () => {
      end();
      resolve(null);
    };
    const life = watchWorker({
      onNoStart: () => (signal?.aborted ? fail() : notStarted()),
      onGone: () => workerEnded(),
    });
    const abort = () => {
      worker.postMessage({ type: "cancel" });
      graceTimer = setTimeout(fail, CANCEL_GRACE_MS);
    };
    signal?.addEventListener("abort", abort, { once: true });
    worker.onmessage = ({ data }) => {
      if (data?.type === "started") {
        started = true;
        life.started(data.held);
      } else if (data?.type === "progress") {
        if (!signal?.aborted) onProgress?.(data.fraction);
      } else if (data?.type === "converted") {
        if (signal?.aborted) return fail();
        end();
        resolve({ record: data.record, file: data.file });
      } else if (data?.type === "failed") fail(pageError(data.error));
    };
    worker.onerror = (event) => {
      event?.preventDefault?.();
      if (started || signal?.aborted) workerEnded(event?.message);
      else notStarted();
    };
    try {
      worker.postMessage({
        type: "convert",
        request,
        wasm: engineWasmModule() ?? undefined,
        lifeLock: life.lifeLock,
      });
    } catch (error) {
      fail(error);
    }
  });
}
