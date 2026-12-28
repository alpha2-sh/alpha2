import test from "node:test";
import assert from "node:assert/strict";
import {
  classifyDrawError,
  isGpuLoss,
} from "../dist/browser/runtime/draw-errors.js";

const coded = (code, fields = {}) =>
  Object.assign(new Error(String(code)), { code, ...fields });

for (const [what, error, inWorker, onPage] of [
  [
    "an incomplete composition",
    coded("INCOMPLETE_COMPOSITION"),
    "composition",
    "composition",
  ],
  ["a lost GPU", coded("GPU_DEVICE_LOST", { fatal: true }), "gpu", "gpu"],
  ["a hung GPU", coded("GPU_DEVICE_HUNG"), "gpu", "gpu"],
  ["a GPU out of memory", coded("GPU_OUT_OF_MEMORY"), "gpu", "gpu"],
  ["a wasm trap", new WebAssembly.RuntimeError("trap"), "engine", "engine"],
  [
    "a trap a worker reports",
    coded("WASM_TRAP", { fatal: true }),
    "engine",
    "engine",
  ],
  [
    "a fatal error",
    coded("RENDER_WORKER_ERROR", { fatal: true }),
    "worker",
    "source",
  ],
  ["an error without a code", new Error("no code"), "worker", "source"],
  ["a thrown string", "no error", "worker", "source"],
  ["an unknown worker error", coded("worker_error"), "worker", "source"],
  ["a refused codec", coded("unsupported_codec"), "worker", "source"],
  ["a file that cannot be read", coded("unreadable_media"), "source", "source"],
  ["a failed decode", coded("PLANAR_DECODE_UNAVAILABLE"), "source", "source"],
])
  test(`${what} is sorted as ${inWorker} in a worker and as ${onPage} on the page`, () => {
    assert.equal(classifyDrawError(error, { worker: true }), inWorker);
    assert.equal(classifyDrawError(error, { worker: false }), onPage);
  });

test("any error of a renderer that lost its GPU is the GPU's, but not a trap", () => {
  const lost = { worker: false, deviceLost: true };
  assert.equal(classifyDrawError(new Error("no code"), lost), "gpu");
  assert.equal(
    classifyDrawError(new WebAssembly.RuntimeError("trap"), lost),
    "engine",
  );
});

test("only a lost or hung device is a GPU loss", () => {
  assert.deepEqual(
    [
      coded("GPU_DEVICE_LOST"),
      coded("GPU_DEVICE_HUNG"),
      coded("GPU_OUT_OF_MEMORY"),
      null,
    ].map(isGpuLoss),
    [true, true, false, false],
  );
});
