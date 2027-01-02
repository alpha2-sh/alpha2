import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

import {
  BROWSER_ERROR_CODES,
  classifyBrowserFailure,
  ExportFailureError,
  failureClassOfCode,
  failureForCode,
  failureOf,
  withSecondaryFailure,
} from "../dist/export-failure.js";
import {
  decideRetry,
  isRetryableFailure,
  RETRY_PROFILES,
} from "../dist/export-retry.js";
import { Alpha2WasmError, serializeError } from "../dist/worker-error.js";

const at = (phase, extra = {}) => ({
  phase,
  backend: "browser-webgpu",
  ...extra,
});

test("V8's allocation failure is a JavaScript allocation, not a GPU one", () => {
  const failure = classifyBrowserFailure(
    new RangeError("Array buffer allocation failed"),
    at("encode", { frameIndex: 41, requestedBytes: 3_110_400 }),
  );
  assert.equal(failure.code, "ALLOCATION_FAILED");
  assert.equal(failure.resource, "js");
  assert.equal(failure.phase, "encode");
  assert.equal(failure.frameIndex, 41);
  assert.equal(failure.requestedBytes, 3_110_400);
  assert.equal(
    classifyBrowserFailure(new RangeError("Invalid array length"), at("encode"))
      .code,
    "UNKNOWN",
  );
});

test("JavaScriptCore's and SpiderMonkey's allocation failures are JavaScript allocations too", () => {
  for (const error of [
    // JavaScriptCore
    new RangeError("Out of memory"),
    // Relayed from a worker, which keeps the name but not the type.
    Object.assign(new Error("Out of memory"), { name: "RangeError" }),
    // SpiderMonkey
    "out of memory",
  ]) {
    const failure = classifyBrowserFailure(error, at("encode"));
    assert.equal(failure.code, "ALLOCATION_FAILED", String(error));
    assert.equal(failure.resource, "js", String(error));
  }
  for (const error of [
    new Error("Out of memory"),
    new RangeError("out of memory while parsing"),
    "Out of memory",
    new RangeError("Invalid typed array length: 4294967296"),
    new RangeError("length too large"),
  ])
    assert.equal(
      classifyBrowserFailure(error, at("encode")).code,
      "UNKNOWN",
      String(error),
    );
});

test("an engine readback error keeps its class, stage, and frame", () => {
  const error = Object.assign(
    new Error("export frame readback failed to map: map-failed"),
    {
      code: "ALPHA2_ERROR",
      failure: {
        code: "READBACK_FAILED",
        phase: "readback",
        stage: "map-failed",
        resource: "unknown",
        frameIndex: 7,
        timeTicks: "28000",
        gpu: { events: [], deviceLost: false, evidence: null },
      },
    },
  );
  const failure = classifyBrowserFailure(
    error,
    at("render", { frameIndex: 9 }),
  );
  assert.equal(failure.code, "READBACK_FAILED");
  assert.equal(failure.resource, "unknown");
  assert.equal(failure.phase, "readback");
  assert.equal(failure.stage, "map-failed");
  assert.equal(failure.frameIndex, 7);
  assert.equal(failure.timeTicks, "28000");
  assert.deepEqual(failure.diagnostics.gpu.events, []);
  assert.equal(failure.origin, "browser");
});

test("an upload the export frame's working set does not fit keeps its refusal and the bytes it needs", () => {
  const error = Object.assign(
    new Error(
      "the export frame needs at least 36864 bytes of uploaded sources at once",
    ),
    {
      name: "Alpha2Error",
      code: "RESOURCE_LIMIT",
      fatal: false,
      failure: {
        code: "RESOURCE_LIMIT",
        phase: "upload",
        stage: "working-set-over-budget",
        resource: "unknown",
        requestedBytes: 36_864,
      },
    },
  );
  const failure = classifyBrowserFailure(
    error,
    at("decode", { frameIndex: 3, requestedBytes: 1 }),
  );
  assert.equal(failure.code, "RESOURCE_LIMIT");
  assert.equal(failure.phase, "upload");
  assert.equal(failure.stage, "working-set-over-budget");
  assert.equal(failure.requestedBytes, 36_864);
  assert.equal(failure.frameIndex, 3);
});

test("a quota error is storage only where the export writes", () => {
  const quota = new DOMException("quota", "QuotaExceededError");
  assert.equal(
    classifyBrowserFailure(quota, at("publish")).code,
    "STORAGE_QUOTA_EXCEEDED",
  );
  assert.equal(
    classifyBrowserFailure(quota, at("encode")).code,
    "ALLOCATION_FAILED",
  );
});

test("an encoder that fails at its last flush failed to encode", () => {
  const flush = new DOMException("Flushing error.", "EncodingError");
  const failure = classifyBrowserFailure(flush, at("mux"));
  assert.equal(failure.phase, "encode");
  const decision = decideRetry([
    {
      failure,
      profile: RETRY_PROFILES[0],
      renderer: "gpu",
      videoEncoder: "default",
    },
  ]);
  assert.equal(decision.retry && decision.videoEncoder, "software");
  for (const phase of ["decode", "upload"])
    assert.equal(classifyBrowserFailure(flush, at(phase)).phase, phase);
  assert.equal(classifyBrowserFailure(new Error("x"), at("mux")).phase, "mux");
});

test("cancellation and device loss classify; anything else stays unknown", () => {
  assert.equal(
    classifyBrowserFailure(new DOMException("x", "AbortError"), at("render"))
      .code,
    "CANCELLED",
  );
  assert.equal(
    classifyBrowserFailure(
      Object.assign(new Error("GPU device was lost"), {
        code: "GPU_DEVICE_LOST",
      }),
      at("render"),
    ).code,
    "DEVICE_LOST",
  );
  assert.equal(
    classifyBrowserFailure(new Error("out of memory?"), at("render")).code,
    "UNKNOWN",
  );
});

test("an engine code the request would meet again is invalid input, as the native host classifies it", () => {
  for (const code of [
    "INVALID_INPUT",
    "MISSING_INPUT",
    "EFFECT_ERROR",
    "INCOMPLETE_COMPOSITION",
  ]) {
    assert.equal(
      classifyBrowserFailure(
        Object.assign(new Error("refused"), { code }),
        at("prepare"),
      ).code,
      "INVALID_INPUT",
      code,
    );
  }
  for (const code of ["ALPHA2_ERROR", "ENCODE_ERROR"])
    assert.equal(
      classifyBrowserFailure(
        Object.assign(new Error("failed"), { code }),
        at("prepare"),
      ).code,
      "UNKNOWN",
      code,
    );
});

test("a classified failure passes through, and later events are secondary", () => {
  const first = classifyBrowserFailure(new Error("boom"), at("mux"));
  const error = new ExportFailureError(first);
  assert.equal(error.code, "UNKNOWN");
  assert.equal(failureOf(error), first);
  assert.equal(classifyBrowserFailure(error, at("cleanup")), first);
  const both = withSecondaryFailure(first, {
    code: "UNKNOWN",
    phase: "cleanup",
    message: "abort threw",
  });
  assert.equal(both.phase, "mux");
  assert.deepEqual(
    both.secondary.map((note) => note.phase),
    ["cleanup"],
  );
});

test("a code classifies as the shared table says, the host's own table included (S13f D6)", async () => {
  const table = JSON.parse(
    await readFile(
      new URL("../../../../tests/cases/failure-classes.json", import.meta.url),
      "utf8",
    ),
  );
  const entries = [
    ...Object.entries(table.protocol),
    ...Object.entries(table.node),
    ...Object.entries(table.browser),
  ];
  assert.ok(entries.length > 25);
  for (const [code, expected] of entries) {
    assert.deepEqual({ ...failureClassOfCode(code) }, expected, code);
    const failure = failureForCode(code, {
      message: `${code} happened`,
      origin: "node",
      phase: "prepare",
      backend: "native",
      stderr: "tail",
    });
    assert.equal(failure.code, expected.code, code);
    assert.equal(failure.resource, expected.resource, code);
    assert.equal(failure.hostCode, code);
    assert.equal(failure.operation, "export");
    assert.equal(failure.stderr, "tail");
    assert.equal(failureOf({ failure })?.code, expected.code, code);
  }
  assert.deepEqual(
    Object.keys(table.browser).sort(),
    [...BROWSER_ERROR_CODES].sort(),
  );
  for (const code of BROWSER_ERROR_CODES)
    assert.deepEqual(
      { ...failureClassOfCode(code) },
      table.browser[code],
      code,
    );
  assert.equal(failureClassOfCode("SOMETHING_NEW").code, "UNKNOWN");
  assert.equal(failureClassOfCode(undefined).code, "UNKNOWN");
  assert.equal(failureClassOfCode("toString").code, "UNKNOWN");
});

test("a browser error with a protocol code classifies by the same table (S13f D6)", () => {
  for (const [code, expected] of [
    ["RESOURCE_LIMIT", "RESOURCE_LIMIT"],
    ["GPU_TIMEOUT", "GPU_TIMEOUT"],
    ["GPU_DEVICE_LOST", "DEVICE_LOST"],
    ["INCOMPLETE_COMPOSITION", "INVALID_INPUT"],
    ["CANCELLED", "CANCELLED"],
    ["ALPHA2_ERROR", "UNKNOWN"],
  ]) {
    const error = Object.assign(new Error(code), { code });
    assert.equal(
      classifyBrowserFailure(error, { phase: "render" }).code,
      expected,
      code,
    );
  }
  const own = Object.assign(new Error("empty"), {
    code: "empty_export",
    failureCode: "INVALID_INPUT",
  });
  assert.equal(
    classifyBrowserFailure(own, { phase: "prepare" }).code,
    "INVALID_INPUT",
  );
});

test("a coded cause one level down classifies the failure", () => {
  const refusal = Object.assign(new Error("clip.mov is HDR video"), {
    name: "PlanarDecodeUnavailableError",
    code: "PLANAR_DECODE_UNAVAILABLE",
  });
  const outer = new Error("frame 0 could not be supplied", { cause: refusal });
  const failure = classifyBrowserFailure(outer, {
    phase: "decode",
    backend: "browser-webgpu",
  });
  assert.equal(failure.code, "INVALID_INPUT");
  assert.equal(failure.message, "frame 0 could not be supplied");
  for (const code of ["DECODE_UNAVAILABLE", "NON_PLANAR_FRAME"])
    assert.equal(
      classifyBrowserFailure(
        new Error("wrapped", {
          cause: Object.assign(new Error(code), { code }),
        }),
        { phase: "decode" },
      ).code,
      "INVALID_INPUT",
      code,
    );
  assert.equal(
    classifyBrowserFailure(new Error("x", { cause: new Error("y") }), {
      phase: "decode",
    }).code,
    "UNKNOWN",
  );
});

test("a GPU that did not open is invalid input only with evidence that the browser has none", () => {
  const refused = (evidence) =>
    Object.assign(new Error("no WebGPU adapter and no WebGL2"), {
      name: "Alpha2Error",
      code: "GPU_INIT_FAILED",
      fatal: false,
      ...(evidence
        ? { failure: { code: "INVALID_INPUT", resource: "gpu" } }
        : {}),
    });
  const classOf = (error) => {
    const failure = classifyBrowserFailure(error, at("prepare"));
    assert.equal(failure.phase, "prepare");
    return [failure.code, failure.resource, isRetryableFailure(failure)];
  };
  for (const [name, reaches] of [
    ["thrown", (error) => error],
    ["wrapped", (cause) => new Error("the export did not start", { cause })],
    [
      "relayed by a worker",
      (error) => new Alpha2WasmError(structuredClone(serializeError(error))),
    ],
  ]) {
    const permanent = ["INVALID_INPUT", "gpu", false];
    assert.deepEqual(classOf(reaches(refused(true))), permanent, name);
    const passing = ["UNKNOWN", "unknown", true];
    assert.deepEqual(classOf(reaches(refused(false))), passing, name);
  }
});

test("a cause two levels down is not read", () => {
  const refusal = Object.assign(new Error("refused"), {
    code: "PLANAR_DECODE_UNAVAILABLE",
  });
  const middle = new Error("middle", { cause: refusal });
  const outer = new Error("outer", { cause: middle });
  assert.equal(
    classifyBrowserFailure(outer, { phase: "decode" }).code,
    "UNKNOWN",
  );
});

test("a trap of the wasm module is a defect, thrown or relayed by a worker", () => {
  for (const error of [
    new WebAssembly.RuntimeError("unreachable"),
    Object.assign(new Error("unreachable"), { code: "WASM_TRAP" }),
    new Error("wrapped", {
      cause: new WebAssembly.RuntimeError("unreachable"),
    }),
  ])
    assert.equal(classifyBrowserFailure(error, at("render")).code, "DEFECT");
});
