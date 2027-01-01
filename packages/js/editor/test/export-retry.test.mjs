import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { ExportFailureError } from "alpha2/export-failure";
import { createEditor, EditorError } from "../dist/index.js";
import {
  ExportJob,
  releaseArtifact,
  requireExportFrameRate,
} from "../dist/browser/jobs.js";

const failure = (code, extra = {}) =>
  new ExportFailureError({
    code,
    message: `${code} happened`,
    origin: "browser",
    operation: "export",
    backend: "browser-webgpu",
    phase: "render",
    resource: "unknown",
    frameIndex: 5,
    ...extra,
  });
const artifact = { kind: "blob", blob: new Blob(["mp4"]), name: "a.mp4" };
const noWait = { retry: { backoffMs: () => 0 } };

function job(backend, options = noWait) {
  const editor = createEditor();
  return new ExportJob(
    editor.revision,
    editor.document,
    backend,
    () => {},
    options,
  );
}

const corpus = JSON.parse(
  await readFile(
    new URL("../../../../tests/cases/retry-decisions.json", import.meta.url),
    "utf8",
  ),
);

test("the job loop follows the retry decisions corpus", async () => {
  for (const { name, history, options, decision } of corpus.cases) {
    const attempts = [];
    const delays = [];
    const exported = job(
      {
        async run(_doc, _signal, _progress, attempt) {
          attempts.push(attempt);
          const failed = history[attempt.number - 1];
          if (failed === undefined) return artifact;
          throw failure(failed.failure.code, {
            origin: "native-host",
            ...failed.failure,
          });
        },
      },
      {
        retry: { ...options, pageGpuLosses: options.pageGpuLosses ?? 0 },
        sleep: async (ms) => {
          delays.push(ms);
        },
      },
    );
    const settled = await exported.result.then(
      () => undefined,
      (error) => error,
    );
    const ran = attempts.map(({ profile, renderer, videoEncoder }) => ({
      profile: profile.name,
      renderer,
      videoEncoder,
    }));
    assert.deepEqual(
      ran.slice(0, history.length),
      history.map(({ profile, renderer, videoEncoder }) => ({
        profile,
        renderer,
        videoEncoder,
      })),
      `${name}: attempts`,
    );
    if (decision.retry) {
      assert.equal(settled, undefined, name);
      assert.deepEqual(
        { delayMs: delays.at(-1), ...ran[history.length] },
        {
          delayMs: decision.delayMs,
          profile: decision.profile,
          renderer: decision.renderer,
          videoEncoder: decision.videoEncoder,
        },
        name,
      );
    } else {
      assert.equal(attempts.length, history.length, name);
      assert.equal(settled.failure.code, decision.failureCode, name);
    }
  }
});

test("a lost device is retried whole on a fresh run, and the job records why", async () => {
  const attempts = [];
  const seen = [];
  const backend = {
    async run(doc, _signal, progress, attempt) {
      attempts.push({ doc, attempt });
      progress({ phase: "rendering", fraction: 0.5 });
      if (attempt.number === 1) throw failure("DEVICE_LOST");
      return artifact;
    },
  };
  const exported = job(backend);
  exported.subscribe((value) => seen.push(value.phase));
  assert.equal(await exported.result, artifact);
  assert.equal(attempts.length, 2);
  assert.equal(attempts[1].doc, attempts[0].doc);
  assert.equal(attempts[1].attempt.profile.name, "default");
  assert.equal(attempts[1].attempt.previous.code, "DEVICE_LOST");
  assert.equal(attempts[1].attempt.id, `${exported.id}/2`);
  const [first, second] = exported.attempts;
  assert.equal(first.outcome, "failed");
  assert.equal(first.failure.code, "DEVICE_LOST");
  assert.equal(first.failure.attemptId, `${exported.id}/1`);
  assert.equal(first.decision.retry, true);
  assert.equal(second.outcome, "succeeded");
  assert.ok(seen.includes("retrying"));
  assert.equal(exported.progress.phase, "completed");
  assert.equal(exported.progress.attempt, 2);
});

test("memory exhaustion retries with less in flight", async () => {
  const profiles = [];
  const exported = job({
    async run(_doc, _signal, _progress, attempt) {
      profiles.push(attempt.profile);
      if (attempt.number < 3)
        throw failure(
          attempt.number === 1 ? "OUT_OF_MEMORY" : "ALLOCATION_FAILED",
        );
      return artifact;
    },
  });
  await exported.result;
  assert.deepEqual(
    profiles.map((profile) => [profile.name, profile.memoryScale]),
    [
      ["default", 1],
      ["reduced", 0.5],
      ["minimal", 0.25],
    ],
  );
});

test("a failure that persists ends after the bounded attempts, and is cleaned up once", async () => {
  let runs = 0;
  const disposed = [];
  const exported = job({
    async run() {
      runs += 1;
      throw failure("DEVICE_LOST", { frameIndex: runs });
    },
    async dispose(outcome) {
      disposed.push(outcome);
    },
  });
  await assert.rejects(exported.result, /DEVICE_LOST happened/);
  assert.equal(runs, 3);
  assert.equal(exported.progress.phase, "failed");
  assert.equal(exported.failure.code, "DEVICE_LOST");
  assert.equal(exported.failure.attemptId, `${exported.id}/3`);
  assert.match(exported.attempts[2].decision.reason, /all 3 attempts failed/);
  assert.deepEqual(disposed, [{ ok: false, cancelled: false }]);
});

test("invalid input is not retried", async () => {
  let runs = 0;
  const exported = job({
    async run() {
      runs += 1;
      throw failure("INVALID_INPUT");
    },
  });
  await assert.rejects(exported.result);
  assert.equal(runs, 1);
  assert.equal(exported.attempts[0].decision.retry, false);
});

test("an editor's own refusal is invalid input, not retried", async () => {
  // Thrown inside an attempt: an empty range by the bridge's run, unready or missing media by the
  // native asset provider.
  for (const [code, operation] of [
    ["empty_export", "export"],
    ["conform_failed", "export"],
    ["missing_asset", "native-export"],
    ["invalid_projection", "export"],
  ]) {
    let runs = 0;
    const exported = job({
      async run() {
        runs += 1;
        throw new EditorError(code, `${code} refused`, operation);
      },
    });
    const error = await exported.result.then(
      () => assert.fail(`${code} resolved`),
      (cause) => cause,
    );
    assert.equal(runs, 1, code);
    assert.equal(exported.attempts[0].failure.code, "INVALID_INPUT", code);
    assert.equal(exported.attempts[0].decision.retry, false, code);
    assert.equal(error.failure.code, "INVALID_INPUT", code);
  }
  for (const [code, expected] of [
    ["resource_limit", "RESOURCE_LIMIT"],
    ["storage_quota_exceeded", "STORAGE_QUOTA_EXCEEDED"],
  ]) {
    let runs = 0;
    const exported = job({
      async run() {
        runs += 1;
        throw new EditorError(code, `${code} refused`, "export");
      },
    });
    await assert.rejects(exported.result);
    assert.equal(runs, 1, code);
    assert.equal(exported.attempts[0].failure.code, expected, code);
  }
});

test("a late report from an ended attempt moves nothing", async () => {
  let stale;
  let release;
  const gate = new Promise((resolve) => (release = resolve));
  const exported = job({
    async run(_doc, _signal, progress, attempt) {
      if (attempt.number === 1) {
        stale = progress;
        throw failure("HOST_EXITED");
      }
      progress({ phase: "rendering", fraction: 0.2 });
      await gate;
      return artifact;
    },
  });
  // Bounded, so a job that never reports attempt 2 fails instead of polling forever.
  const deadline = Date.now() + 5_000;
  while (
    exported.progress.attempt !== 2 ||
    exported.progress.phase !== "rendering"
  ) {
    assert.ok(
      Date.now() < deadline,
      `attempt 2 never reported rendering: ${JSON.stringify(exported.progress)}`,
    );
    await new Promise((resolve) => setTimeout(resolve, 1));
  }
  stale({ phase: "finalizing", fraction: 0.99 });
  assert.equal(exported.progress.phase, "rendering");
  assert.equal(exported.progress.fraction, 0.2);
  assert.equal(exported.progress.attempt, 2);
  release();
  assert.equal(await exported.result, artifact);
});

test("cancelling during the backoff starts no new attempt", async () => {
  let runs = 0;
  const disposed = [];
  let slept;
  const sleeping = new Promise((resolve) => (slept = resolve));
  const exported = job(
    {
      async run() {
        runs += 1;
        throw failure("DEVICE_LOST");
      },
      async dispose(outcome) {
        disposed.push(outcome);
      },
    },
    {
      sleep: (_ms, signal) =>
        new Promise((_resolve, reject) => {
          slept();
          signal.addEventListener("abort", () => reject(signal.reason), {
            once: true,
          });
        }),
    },
  );
  await sleeping;
  assert.equal(exported.progress.phase, "retrying");
  await exported.cancel();
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.equal(runs, 1);
  assert.equal(exported.progress.phase, "cancelled");
  await assert.rejects(exported.result, { code: "cancelled" });
  assert.deepEqual(disposed, [{ ok: false, cancelled: true }]);
});

test("a backend keeps what its attempts share, and each attempt says how much to keep in flight", async () => {
  const uploads = [];
  const requests = [];
  const disposed = [];
  let uploaded = null;
  const exported = job({
    async run(_doc, _signal, _progress, attempt) {
      if (!uploaded) {
        uploaded = { id: "upload" };
        uploads.push(attempt.id);
      }
      requests.push({
        attempt: attempt.id,
        media: uploaded.id,
        memoryScale: attempt.profile.memoryScale,
      });
      assert.deepEqual(disposed, [], "nothing is released between attempts");
      if (attempt.number === 1)
        throw failure("OUT_OF_MEMORY", { origin: "native-host" });
      return artifact;
    },
    async dispose(outcome) {
      disposed.push(outcome);
    },
  });
  assert.equal(await exported.result, artifact);
  assert.deepEqual(uploads, [`${exported.id}/1`]);
  assert.deepEqual(requests, [
    { attempt: `${exported.id}/1`, media: "upload", memoryScale: 1 },
    { attempt: `${exported.id}/2`, media: "upload", memoryScale: 0.5 },
  ]);
  assert.deepEqual(disposed, [{ ok: true, cancelled: false }]);
});

test("a cancel whose cleanup cannot be confirmed rejects and leaves the job failed", async () => {
  const exported = job({
    run: (_doc, signal) =>
      new Promise((_resolve, reject) => {
        signal.addEventListener("abort", () => reject(signal.reason), {
          once: true,
        });
      }),
    async dispose() {
      throw new EditorError(
        "cancel_failed",
        "The cleanup could not be confirmed",
        "cancel",
      );
    },
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  await assert.rejects(exported.cancel(), { code: "cancel_failed" });
  await assert.rejects(exported.result, { code: "cancel_failed" });
  assert.equal(exported.progress.phase, "failed");
});

test("a failure survives a cleanup that also fails, as its secondary", async () => {
  const exported = job(
    {
      async run() {
        throw failure("READBACK_FAILED", { stderr: "readback stopped" });
      },
      async dispose() {
        throw new EditorError("cancel_failed", "host disconnected", "cancel");
      },
    },
    { retry: false },
  );
  await assert.rejects(exported.result, /READBACK_FAILED happened/);
  assert.equal(exported.progress.phase, "failed");
  assert.equal(exported.failure.code, "READBACK_FAILED");
  assert.equal(exported.failure.frameIndex, 5);
  assert.equal(exported.failure.stderr, "readback stopped");
  assert.equal(exported.failure.jobId, exported.id);
  assert.deepEqual(
    exported.failure.secondary.map(({ phase, message }) => [phase, message]),
    [["cleanup", "host disconnected"]],
  );
});

test("an export rate the engine cannot read is refused before a backend starts", () => {
  requireExportFrameRate(undefined);
  requireExportFrameRate({ num: 30_000, den: 1_001 });
  for (const frameRate of [
    29.97,
    0,
    Number.NaN,
    { num: 30_000, den: 0 },
    { num: 2.5, den: 1 },
    { num: 120_001, den: 1 },
    { num: 2 ** 32, den: 1 },
  ])
    assert.throws(
      () => requireExportFrameRate(frameRate),
      (error) =>
        error instanceof EditorError && error.code === "invalid_frame_rate",
      JSON.stringify(frameRate),
    );
});

test("every editor error code is classified as the shared table says", async () => {
  const { readFile, readdir } = await import("node:fs/promises");
  const table = JSON.parse(
    await readFile(
      new URL("../../../../tests/cases/failure-classes.json", import.meta.url),
      "utf8",
    ),
  ).editor;
  for (const [code, expected] of Object.entries(table))
    assert.equal(
      new EditorError(code, code, "test").failureCode,
      expected,
      code,
    );
  assert.equal(
    new EditorError("no_such_code", "?", "test").failureCode,
    "UNKNOWN",
  );
  // Every code the editor's sources make must be in the table.
  const root = new URL("../src/", import.meta.url);
  const made = new Set();
  for (const entry of await readdir(root, { recursive: true })) {
    if (!/\.(ts|tsx|js)$/.test(entry)) continue;
    const text = await readFile(new URL(entry, root), "utf8");
    for (const match of text.matchAll(/(?:EditorError|super)\(\s*"([a-z_]+)"/g))
      made.add(match[1]);
  }
  assert.ok(made.size >= 25, [...made].join());
  for (const code of made)
    assert.ok(
      code in table,
      `${code} is not in tests/cases/failure-classes.json`,
    );
});

test("the staging an export frame holds is the renderer's, canary included", async () => {
  // The JS mirror of the renderer's I420 staging (16-byte canary included) is checked against the
  // corpus alpha2-render's readback tests read.
  const { estimatedStagingBytes, minimumExportWorkingSet } =
    await import("../dist/browser/runtime/staging.js");
  const { readFile } = await import("node:fs/promises");
  const corpus = JSON.parse(
    await readFile(
      new URL(
        "../../../../tests/cases/staging-bytes-corpus.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  assert.ok(corpus.sizes.length >= 8);
  for (const { width, height, stagingBytes, packedBytes } of corpus.sizes) {
    assert.equal(
      estimatedStagingBytes(width, height),
      stagingBytes,
      `${width}x${height}`,
    );
    assert.equal(
      minimumExportWorkingSet(width, height),
      stagingBytes + packedBytes,
      `${width}x${height}`,
    );
  }
});

test("a retry that asks for less in flight never goes below one frame's working set", async () => {
  const { attemptOptions, DEFAULT_IN_FLIGHT_BYTES } =
    await import("../dist/browser/runtime/budget.js");
  const { minimumExportWorkingSet } =
    await import("../dist/browser/runtime/staging.js");
  const uhd8k = { width: 7680, height: 4320 };
  const frame = minimumExportWorkingSet(uhd8k.width, uhd8k.height);
  assert.ok(frame > DEFAULT_IN_FLIGHT_BYTES / 2, "an 8K frame needs more");
  const options = { videoCodec: "avc" };
  assert.equal(
    attemptOptions(options, { profile: { memoryScale: 1 } }, uhd8k),
    options,
  );
  for (const memoryScale of [0.5, 0.25])
    assert.deepEqual(
      attemptOptions(options, { profile: { memoryScale } }, uhd8k),
      { videoCodec: "avc", memory: { inFlightBytes: frame } },
    );
  const hd = { width: 1920, height: 1080 };
  assert.equal(
    attemptOptions({}, { profile: { memoryScale: 0.5 } }, hd).memory
      .inFlightBytes,
    DEFAULT_IN_FLIGHT_BYTES / 2,
  );
  assert.equal(
    attemptOptions(
      { memory: { inFlightBytes: 256 * 1024 * 1024 } },
      { profile: { memoryScale: 0.25 } },
      hd,
    ).memory.inFlightBytes,
    64 * 1024 * 1024,
  );
});

test("a cancel that arrives after the attempt finished releases what it made and disposes as cancelled", async () => {
  const released = [];
  const disposed = [];
  let finish;
  const backend = {
    // An attempt past its last cancellation check finishes anyway.
    run: () => new Promise((resolve) => (finish = resolve)),
    async dispose(outcome) {
      disposed.push(outcome);
    },
  };
  const exporting = job(backend);
  await new Promise((resolve) => setTimeout(resolve, 0));
  const cancelling = exporting.cancel();
  finish({
    kind: "file",
    name: "out.mp4",
    file: new File([], "out.mp4"),
    release: async () => {
      released.push("out.mp4");
    },
  });
  await cancelling;
  await assert.rejects(exporting.result, (error) => error.code === "cancelled");
  assert.deepEqual(released, ["out.mp4"], "the finished file is deleted");
  assert.deepEqual(disposed, [{ ok: false, cancelled: true }]);
  assert.equal(exporting.attempts[0].outcome, "cancelled");
  assert.equal(exporting.progress.phase, "cancelled");
});

test("a cancel that arrives after the attempt finished also releases its stem files", async () => {
  const released = [];
  let finish;
  const exporting = job({
    run: () => new Promise((resolve) => (finish = resolve)),
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  const cancelling = exporting.cancel();
  const file = (name) => ({
    kind: "file",
    name,
    file: new File([], name),
    release: async () => {
      released.push(name);
    },
  });
  finish({ ...file("out.mp4"), stems: [file("stem-0.wav")] });
  await cancelling;
  await assert.rejects(exporting.result, (error) => error.code === "cancelled");
  assert.deepEqual(released.sort(), ["out.mp4", "stem-0.wav"]);
});

test("releasing an export releases every stem and the main file even when one release fails", async () => {
  const released = [];
  const file = (name, failure) => ({
    kind: "file",
    name,
    file: new File([], name),
    release: async () => {
      released.push(name);
      if (failure) throw failure;
    },
  });
  const first = new Error("stem-0.wav is locked");
  await assert.rejects(
    releaseArtifact({
      ...file("out.mp4"),
      stems: [
        file("stem-0.wav", first),
        file("stem-1.wav", new Error("second")),
        file("stem-2.wav"),
      ],
    }),
    (error) => error === first,
  );
  assert.deepEqual(released, [
    "out.mp4",
    "stem-0.wav",
    "stem-1.wav",
    "stem-2.wav",
  ]);
});

function releasable() {
  const made = {
    ...artifact,
    released: 0,
    async release() {
      made.released += 1;
    },
  };
  return made;
}

test("a cancel while the backend cleans up after success cancels the job and releases its output", async () => {
  const made = releasable();
  const disposing = Promise.withResolvers();
  const cleaned = Promise.withResolvers();
  const ends = [];
  const exported = job({
    run: async () => made,
    dispose(end) {
      ends.push(end);
      disposing.resolve();
      return cleaned.promise;
    },
  });
  const phases = [];
  exported.subscribe(({ phase }) => phases.push(phase));
  await disposing.promise;
  const cancelled = exported.cancel();
  cleaned.resolve();
  await assert.rejects(exported.result, { code: "cancelled" });
  await cancelled;
  assert.equal(made.released, 1);
  assert.equal(exported.attempts[0].outcome, "cancelled");
  assert.deepEqual(phases, ["preparing", "cancelling", "cancelled"]);
  assert.deepEqual(ends, [{ ok: true, cancelled: false }]);
});

test("output of a job whose backend fails to clean up is released", async () => {
  for (const cancel of [false, true]) {
    const made = releasable();
    const exported = job({
      run: async () => made,
      async dispose() {
        if (cancel) void exported.cancel();
        throw new Error("no cleanup");
      },
    });
    await assert.rejects(
      exported.result,
      cancel ? { code: "cancelled" } : /no cleanup/,
    );
    assert.equal(made.released, 1);
    assert.equal(exported.progress.phase, cancel ? "cancelled" : "failed");
  }
});

test("a cancel once the job reports completion changes nothing", async () => {
  const made = releasable();
  const exported = job({ run: async () => made, async dispose() {} });
  const phases = [];
  exported.subscribe(({ phase }) => {
    phases.push(phase);
    if (phase === "completed") void exported.cancel();
  });
  assert.equal(await exported.result, made);
  await exported.cancel();
  assert.equal(made.released, 0);
  assert.deepEqual(phases, ["preparing", "completed"]);
  assert.equal(exported.attempts[0].outcome, "succeeded");
});
