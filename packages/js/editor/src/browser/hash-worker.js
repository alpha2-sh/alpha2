// Hashes an imported file off the page's thread (about 5 ms of CPU per megabyte in JavaScript).
// Hosts bundling the `@alpha2-sh/editor/hash-worker` entry pass `runtimeAssets.hashWorkerFactory`;
// each file gets its own worker, terminated on cancel.
import { sha256Blob } from "alpha2/assets";
import { holdLife } from "./runtime/locks.js";
import { reviveRangeFile } from "./runtime/range-file.js";
import { watchWorker } from "./runtime/worker-life.js";

/**
 * Answers hash requests posted to `scope` (a dedicated worker's global):
 * `{ type: "hash", file, lifeLock }` gets `{ type: "started", held }`, `{ type: "progress", bytes }`
 * while reading, then `{ type: "hashed", sha256 }`, or `{ type: "failed", message, name }` when the
 * file cannot be read. `held` tells that the worker holds the Web Lock `lifeLock` until it ends.
 * @param {{ onmessage: ((event: MessageEvent) => void) | null, postMessage(message: unknown): void }} scope
 */
export function installHashWorker(scope) {
  scope.onmessage = async ({ data }) => {
    if (data?.type !== "hash") return;
    scope.postMessage({ type: "started", held: await holdLife(data.lifeLock) });
    try {
      const sha256 = await sha256Blob(reviveRangeFile(data.file), {
        onProgress: (bytes) => scope.postMessage({ type: "progress", bytes }),
      });
      scope.postMessage({ type: "hashed", sha256 });
    } catch (error) {
      scope.postMessage({
        type: "failed",
        name: error?.name ?? "Error",
        message: String(error?.message ?? error),
      });
    }
  };
}

/**
 * The SHA-256 of `file` hashed in a worker from `factory` (running {@link installHashWorker}),
 * terminated once it answers or `signal` aborts. If the worker does not start or ends without an
 * answer, hashes on this thread with `sha256Blob` instead.
 * @param {() => Worker} factory
 * @param {Blob} file
 * @param {{ signal?: AbortSignal, onProgress?: (bytes: number) => void }} [options]
 * @returns {Promise<string>}
 */
export function hashInWorker(factory, file, { signal, onProgress } = {}) {
  signal?.throwIfAborted();
  let worker;
  try {
    worker = factory();
  } catch {
    return sha256Blob(file, { signal, onProgress });
  }
  return new Promise((resolve, reject) => {
    let answered = false;
    const end = () => {
      answered = true;
      life.end();
      signal?.removeEventListener("abort", abort);
      worker.terminate();
    };
    const abort = () => {
      end();
      reject(signal.reason ?? new DOMException("Aborted", "AbortError"));
    };
    const hashHere = () => {
      if (answered) return;
      end();
      sha256Blob(file, { signal, onProgress }).then(resolve, reject);
    };
    const life = watchWorker({ onNoStart: hashHere, onGone: hashHere });
    signal?.addEventListener("abort", abort, { once: true });
    worker.onmessage = ({ data }) => {
      if (answered) return;
      if (data?.type === "started") life.started(data.held);
      else if (data?.type === "progress") onProgress?.(data.bytes);
      else if (data?.type === "hashed") {
        end();
        resolve(data.sha256);
      } else if (data?.type === "failed") {
        end();
        reject(
          Object.assign(new Error(data.message), {
            name: data.name ?? "Error",
          }),
        );
      }
    };
    worker.onerror = (event) => {
      event?.preventDefault?.();
      hashHere();
    };
    try {
      worker.postMessage({ type: "hash", file, lifeLock: life.lifeLock });
    } catch (error) {
      end();
      reject(error);
    }
  });
}
