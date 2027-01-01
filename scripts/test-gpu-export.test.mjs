import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import test from "node:test";

const root = resolve(import.meta.dirname, "..");
const script = join(root, "scripts", "test-gpu-export.mjs");

function harness(platform, args = []) {
  const env = { ...process.env };
  delete env.ALPHA2_HOST_BINARY;
  delete env.ALPHA2_REQUIRE;
  // os.tmpdir() on win32 reads TEMP.
  env.TEMP = tmpdir();
  const preload = `data:text/javascript,Object.defineProperty(process,"platform",{value:${JSON.stringify(platform)}})`;
  return spawnSync(process.execPath, ["--import", preload, script, ...args], {
    cwd: root,
    env,
    encoding: "utf8",
  });
}

const windowsHost = join(root, "target", "release", "alpha2-host.exe");
const fixtureHost = join(root, "scripts", "fixtures", "gpu-export-host.mjs");
const TIMING = / \(\d+\.\d{2}s\)$/;

test(
  "the default host on Windows is the alpha2-host.exe cargo builds",
  {
    skip:
      existsSync(windowsHost) &&
      "a release alpha2-host.exe is built here, so the harness runs it",
  },
  () => {
    const run = harness("win32", ["--skip-build"]);
    assert.equal(run.status, 1, run.stderr);
    assert.equal(
      run.stdout.split("\n")[0].replace(TIMING, ""),
      `FAIL ${windowsHost} does not exist. Run \`cargo build --release -p alpha2-host --features test-hooks\` first, or pass --host.`,
      run.stderr,
    );
  },
);

test("a precondition that does not hold is a FAIL line, not an uncaught error", () => {
  for (const args of [
    ["--host", join(root, "no-such-host")],
    ["--bogus"],
    ["--shard", "3/2"],
    ["--shard", "1"],
    ["--repeats", "x"],
    ["--expect-unavailable", "--shard", "1/2"],
  ]) {
    const run = harness(process.platform, args);
    assert.equal(run.status, 1);
    assert.match(run.stdout, /^FAIL /, `${args}: ${run.stderr}`);
    assert.doesNotMatch(run.stderr, /\n\s+at /, "a stack trace");
  }
});

test("a GPU error the host reports fails the run on any backend, not only Vulkan's", async () => {
  const { hostGpuError } = await import("./lib/host-gpu-errors.mjs");
  for (const [line, expected] of [
    [
      "alpha2-host uncaptured GPU validation error: Texture usage is invalid",
      "uncaptured GPU validation error",
    ],
    [
      "alpha2-host uncaptured GPU out-of-memory error: allocation failed",
      "uncaptured GPU out-of-memory error",
    ],
    [
      "alpha2-host GPU device lost (Unknown): Metal command buffer error",
      "GPU device lost",
    ],
    [
      "ALPHA2_ERROR: GPU device lost: it completed submitted work without running it",
      "GPU device lost",
    ],
    [
      "GPU_TIMEOUT: GPU work did not complete within the wait timeout",
      "GPU work did not complete within",
    ],
    [
      "Validation Error: [ VUID-vkDestroyDevice-device-05137 ]",
      "VUID-vkDestroyDevice-device-05137",
    ],
    ["vkQueueSubmit failed: VK_ERROR_DEVICE_LOST", "VK_ERROR_DEVICE_LOST"],
  ]) {
    assert.equal(
      hostGpuError(`alpha2-host export: frames 10/100\n${line}\n`),
      expected,
      line,
    );
  }
  assert.equal(
    hostGpuError(
      "alpha2-host export: frames 100/100\nalpha2 native export encoder: h264_vulkan (hardware, GPU-resident)\n",
    ),
    null,
  );
});

function fixtureEnv() {
  const env = { ...process.env };
  delete env.ALPHA2_REQUIRE;
  return env;
}

function againstFixture(
  scenario,
  env = {},
  args = ["--repeats", "1"],
  platform = process.platform,
) {
  const started = Date.now();
  const preload = `data:text/javascript,Object.defineProperty(process,"platform",{value:${JSON.stringify(platform)}})`;
  const run = spawnSync(
    process.execPath,
    ["--import", preload, script, "--host", fixtureHost, ...args],
    {
      cwd: root,
      env: {
        ...fixtureEnv(),
        TEMP: tmpdir(),
        GPU_EXPORT_FIXTURE: scenario,
        ...env,
      },
      encoding: "utf8",
      // Bounds the test; a harness waiting forever on a hung host is the bug.
      timeout: 60_000,
      killSignal: "SIGKILL",
    },
  );
  const lines = (run.stdout ?? "").split("\n");
  const index = lines.findIndex((line) => / a cancel at frame 10 /.test(line));
  return {
    run,
    seconds: (Date.now() - started) / 1000,
    cancel: index < 0 ? null : lines.slice(index, index + 2).join("\n"),
  };
}

test("a clean cancel passes the cancel check", () => {
  const { cancel } = againstFixture("clean");
  assert.match(cancel ?? "", /^ok a cancel at frame 10 leaves nothing behind/);
});

function hostsStarted(args, env = {}, platform = process.platform) {
  const log = join(
    mkdtempSync(join(tmpdir(), "alpha2-gpu-export-test-")),
    "hosts.log",
  );
  writeFileSync(log, "");
  const { run } = againstFixture(
    "clean",
    { GPU_EXPORT_FIXTURE_LOG: log, ...env },
    args,
    platform,
  );
  const hosts = readFileSync(log, "utf8").trim().split("\n");
  rmSync(dirname(log), { recursive: true, force: true });
  const count = (kind) => hosts.filter((host) => host === kind).length;
  return {
    run,
    serve: count("serve") + count("serve cancel"),
    servedCancels: count("serve cancel"),
    exports: count("export"),
    cancels: count("export cancel"),
  };
}

test("by default 4 cancels run in their own process and 16 in one serve session", () => {
  const started = hostsStarted([]);
  const { run } = started;
  assert.match(
    run.stdout,
    /^ok a cancel at frame 10 leaves nothing behind, 4 times \(\d+\.\d{2}s\)$/m,
  );
  assert.match(
    run.stdout,
    /^ok a cancel at frame 10 in one serve session leaves nothing behind, 16 times \(\d+\.\d{2}s\)$/m,
  );
  assert.match(run.stdout, /^ok the cancelling serve session ends cleanly/m);
  assert.match(run.stdout, /^ok the serve session ends cleanly/m);
  assert.deepEqual(
    {
      serve: started.serve,
      servedCancels: started.servedCancels,
      cancels: started.cancels,
      exports: started.exports,
    },
    {
      serve: 3,
      servedCancels: 1,
      cancels: 4,
      exports: 1,
    },
    run.stdout,
  );
});

test("--standalone-cancels and --repeats split the cancels between processes and a session", () => {
  const split = hostsStarted(["--repeats", "5", "--standalone-cancels", "2"]);
  assert.match(
    split.run.stdout,
    /^ok a cancel at frame 10 leaves nothing behind, 2 times/m,
  );
  assert.match(
    split.run.stdout,
    /^ok a cancel at frame 10 in one serve session leaves nothing behind, 3 times/m,
  );
  assert.equal(split.cancels, 2);
  assert.equal(split.servedCancels, 1);

  const standalone = hostsStarted([
    "--repeats",
    "3",
    "--standalone-cancels",
    "9",
  ]);
  assert.match(
    standalone.run.stdout,
    /^ok a cancel at frame 10 leaves nothing behind, 3 times/m,
  );
  assert.doesNotMatch(standalone.run.stdout, /in one serve session/);
  assert.equal(standalone.cancels, 3);
  assert.equal(standalone.servedCancels, 0);

  const served = hostsStarted(["--repeats", "2", "--standalone-cancels", "0"]);
  assert.doesNotMatch(
    served.run.stdout,
    /^\S+ a cancel at frame 10 leaves nothing behind/m,
  );
  assert.match(
    served.run.stdout,
    /^ok a cancel at frame 10 in one serve session leaves nothing behind, 2 times/m,
  );
  assert.equal(served.cancels, 0);
});

test("a served cancel whose teardown went wrong or whose host died fails the session's check", () => {
  for (const [scenario, reason] of /** @type {[string, RegExp][]} */ ([
    ["decode-left-running", /decode worker left running/],
    ["encode-panicked", /panicked/],
    ["cleanup-failed", /cleanup failed/],
    ["unknown-parked", /unknown parked decoder surfaces/],
    [
      "crash",
      /the serve process exited \S+ before it answered the export request/,
    ],
    [
      "hang",
      /the export request to .* did not finish within 2 s and was killed/,
    ],
  ])) {
    const { run } = againstFixture(
      scenario,
      { ALPHA2_GPU_EXPORT_TIMEOUT_MS: "2000" },
      ["--repeats", "2", "--standalone-cancels", "0"],
    );
    assert.equal(run.error, undefined, `${scenario}: the harness itself hung`);
    assert.equal(run.status, 1, scenario);
    const lines = run.stdout.split("\n");
    const at = lines.findIndex((line) => /in one serve session/.test(line));
    assert.match(
      lines.slice(at, at + 2).join("\n"),
      /^FAIL a cancel at frame 10 in one serve session leaves nothing behind, 2 times \(\d+\.\d{2}s\)\n {2}/,
      `${scenario}: ${run.stdout}`,
    );
    assert.match(lines[at + 1], reason, scenario);
  }
});

test("every ok, FAIL and skip line ends with its time", () => {
  for (const platform of /** @type {NodeJS.Platform[]} */ ([
    "linux",
    "win32",
  ])) {
    const { run } = againstFixture("clean", {}, ["--repeats", "2"], platform);
    const results = run.stdout
      .split("\n")
      .filter((line) => /^(ok|FAIL|skip) /.test(line));
    assert.ok(results.length > 10, run.stdout);
    for (const line of results) assert.match(line, TIMING, line);
  }
});

test("--shard splits the check groups with nothing run twice or left out", async () => {
  const { checkGroups } = await import("./lib/gpu-export/available.mjs");
  const { inShard } = await import("./lib/gpu-export/shard.mjs");
  assert.deepEqual(checkGroups("linux"), [
    "baseline",
    "quality",
    "budget",
    "cancel",
  ]);
  assert.deepEqual(checkGroups("win32"), [
    "baseline",
    "media-foundation",
    "quality",
    "budget",
    "cancel",
  ]);
  assert.deepEqual(inShard(checkGroups("win32"), { index: 2, count: 2 }), [
    "media-foundation",
    "budget",
  ]);
  const names = (args, platform) =>
    againstFixture("clean", {}, ["--repeats", "2", ...args], platform)
      .run.stdout.split("\n")
      .filter((line) => /^(ok|FAIL|skip) /.test(line))
      .map((line) => line.replace(TIMING, "").replace(/^\S+ /, ""))
      .filter((name) => !/serve session ends cleanly$/.test(name));
  for (const platform of /** @type {NodeJS.Platform[]} */ ([
    "linux",
    "win32",
  ])) {
    const all = names([], platform);
    const shards = [1, 2, 3].map((index) =>
      names(["--shard", `${index}/3`], platform),
    );
    assert.deepEqual(shards.flat().sort(), [...all].sort(), platform);
    for (const shard of shards) assert.ok(shard.length > 0, platform);
  }
});

test("on Windows the PSNR-Y luma of each sampled frame comes from the shared serve session", () => {
  const started = hostsStarted(
    ["--repeats", "1", "--standalone-cancels", "1"],
    {},
    "win32",
  );
  assert.match(
    started.run.stdout,
    /^ok the readback path runs h264_mf for comparison \(\d+\.\d{2}s\)$/m,
  );
  assert.match(
    started.run.stdout,
    /^ok each output holds \d+ dB PSNR-Y against the planes its encoder was given \(\d+\.\d{2}s\)$/m,
  );
  assert.match(
    started.run.stdout,
    /^ {2}gpu-resident: 0 Infinity dB, 33 Infinity dB, 66 Infinity dB, 99 Infinity dB$/m,
  );
  assert.match(
    started.run.stdout,
    /^ {2}h264_mf: 0 Infinity dB, 33 Infinity dB, 66 Infinity dB, 99 Infinity dB$/m,
  );
  assert.deepEqual(
    {
      serve: started.serve,
      exports: started.exports,
      cancels: started.cancels,
    },
    { serve: 2, exports: 1, cancels: 1 },
    started.run.stdout,
  );
});

test("a cancel whose teardown went wrong fails the check, whatever its status", () => {
  for (const [scenario, reason] of /** @type {[string, RegExp][]} */ ([
    ["decode-left-running", /decode worker left running/],
    ["encode-panicked", /panicked/],
    ["cleanup-failed", /cleanup failed/],
    ["unknown-parked", /unknown parked decoder surfaces/],
    // A crash is a signal on POSIX and an access violation's status (0xC0000005) on Windows.
    ["crash", process.platform === "win32" ? /exited 3221225477\b/ : /SIGSEGV/],
  ])) {
    const { cancel, run } = againstFixture(scenario);
    assert.match(
      cancel ?? "",
      /^FAIL a cancel at frame 10/,
      `${scenario}: ${run.stdout}`,
    );
    assert.match(cancel ?? "", reason, scenario);
  }
});

test("a host that hangs is killed and reported, and the run goes on", () => {
  const { cancel, run, seconds } = againstFixture("hang", {
    ALPHA2_GPU_EXPORT_TIMEOUT_MS: "2000",
  });
  assert.equal(run.error, undefined, `the harness itself hung: ${run.stdout}`);
  assert.ok(seconds < 45, `${seconds} s`);
  assert.match(cancel ?? "", /^FAIL a cancel at frame 10/, run.stdout);
  assert.match(cancel ?? "", /did not finish within 2 s.*frames 10\/100/s);
  // Windows has no SIGTERM to send a host, so the harness skips that check there.
  assert.match(
    run.stdout,
    process.platform === "win32"
      ? /^skip a SIGTERM mid-export cancels it, and it leaves nothing behind: Node's kill\(\) is TerminateProcess on Windows \(\d+\.\d{2}s\)$/m
      : /a SIGTERM mid-export cancels it/,
  );
});

test("a host that never answers its capabilities is killed and reported", () => {
  const { run, seconds } = againstFixture("hang-capabilities", {
    ALPHA2_GPU_EXPORT_TIMEOUT_MS: "2000",
  });
  assert.equal(run.error, undefined, "the harness itself hung");
  assert.ok(seconds < 45, `${seconds} s`);
  assert.equal(run.status, 1);
  assert.match(run.stdout, /^FAIL .*capabilities.*did not finish within 2 s/m);
});

test("--expect-unavailable and a required gpu-resident capability contradict each other", () => {
  for (const [args, env] of /** @type {[string[], NodeJS.ProcessEnv][]} */ ([
    [["--expect-unavailable"], { ALPHA2_REQUIRE: "gpu-resident" }],
  ])) {
    const run = spawnSync(
      process.execPath,
      [
        script,
        "--host",
        join(root, "scripts", "fixtures", "gpu-export-host.mjs"),
        ...args,
      ],
      { cwd: root, env: { ...process.env, ...env }, encoding: "utf8" },
    );
    assert.equal(run.status, 1, `${args}: ${run.stderr}`);
    assert.match(
      run.stdout,
      /^FAIL --expect-unavailable asserts there is no GPU-resident path/,
      `${args}`,
    );
  }
});

function unavailableAgainstFixture(scenario) {
  return spawnSync(
    process.execPath,
    [
      script,
      "--host",
      join(root, "scripts", "fixtures", "gpu-export-host.mjs"),
      "--expect-unavailable",
    ],
    {
      cwd: root,
      env: { ...fixtureEnv(), GPU_EXPORT_FIXTURE: scenario },
      encoding: "utf8",
      timeout: 60_000,
      killSignal: "SIGKILL",
    },
  );
}

test("--expect-unavailable passes a host that refuses the path, says why, and falls back", () => {
  const run = unavailableAgainstFixture("unavailable");
  assert.equal(run.status, 0, run.stdout);
  for (const name of [
    "the host reports no GPU-resident output path, and why",
    "an auto export completes on the readback path and says why",
    "a gpu-required export fails GPU_OUTPUT_UNAVAILABLE before any output exists",
    "the GPU encode probe keeps the host's start within its bound",
  ]) {
    assert.ok(
      run.stdout
        .split("\n")
        .some((line) => line.replace(TIMING, "") === `ok ${name}`),
      `${name}: ${run.stdout}`,
    );
  }
  assert.doesNotMatch(run.stdout, /^FAIL/m);
});

test("--expect-unavailable fails a fallback that does not say why and a refusal that left its output", () => {
  const run = unavailableAgainstFixture("unavailable-broken");
  assert.equal(run.status, 1, run.stdout);
  assert.match(
    run.stdout,
    /^FAIL an auto export completes on the readback path and says why \(\d+\.\d{2}s\)\n {2}gpuOutputPathUnavailable is null/m,
  );
  assert.match(
    run.stdout,
    /^FAIL a gpu-required export fails GPU_OUTPUT_UNAVAILABLE before any output exists \(\d+\.\d{2}s\)\n {2}the refused export left required\.mp4 behind/m,
  );
  assert.match(run.stdout, /^ok the GPU encode probe keeps the host's start/m);
});

test("--expect-unavailable on a host that has the path fails at once, naming the mode to run", () => {
  const run = unavailableAgainstFixture("clean");
  assert.equal(run.status, 1, run.stdout);
  assert.match(
    run.stdout,
    /^FAIL the host reports no GPU-resident output path, and why \(\d+\.\d{2}s\)\n {2}gpuOutputPath\.available is true, expected false: .*ALPHA2_REQUIRE=gpu-resident/m,
  );
  assert.doesNotMatch(run.stdout, /auto export|gpu-required|start within/);
});

test("the copy ledger is two plane copies per frame, of the frame's NV12 bytes, on gpu-copy only", async () => {
  const { copyLedgerProblem, encoderInputCopyLedger, nv12FrameBytes } =
    await import("./lib/gpu-export-checks.mjs");
  assert.equal(nv12FrameBytes(256, 192), 73_728);
  assert.equal(nv12FrameBytes(3, 3), 13);
  const ledger = encoderInputCopyLedger("gpu-copy", 100, 256, 192);
  assert.deepEqual(ledger, { operations: 200, bytes: 7_372_800 });
  assert.equal(encoderInputCopyLedger("direct-target", 100, 256, 192), null);
  assert.equal(encoderInputCopyLedger(null, 100, 256, 192), null);
  assert.equal(
    copyLedgerProblem(
      { encoderInputCopyOperations: 200, encoderInputCopyBytes: 7_372_800 },
      ledger,
    ),
    null,
  );
  assert.equal(copyLedgerProblem({}, null), null);
  for (const performance of [
    { encoderInputCopyOperations: 202, encoderInputCopyBytes: 7_446_528 },
    { encoderInputCopyOperations: 199, encoderInputCopyBytes: 7_372_800 },
    { encoderInputCopyOperations: 0, encoderInputCopyBytes: 0 },
    {},
  ]) {
    assert.match(
      copyLedgerProblem(performance, ledger) ?? "",
      /expected 200 of 7372800 B$/,
      JSON.stringify(performance),
    );
  }
});

test("PSNR-Y is the luma's PSNR, and every sampled frame must hold the floor", async () => {
  const { PSNR_Y_FLOOR_DB, psnr, psnrFloorProblems } =
    await import("./lib/gpu-export-checks.mjs");
  const reference = Uint8Array.from({ length: 64 }, (_, index) => index * 3);
  assert.equal(psnr(reference, reference), Infinity);
  const off = reference.map((value) => value + 1);
  assert.equal(
    psnr(off, reference).toFixed(4),
    (10 * Math.log10(255 * 255)).toFixed(4),
  );
  assert.throws(
    () => psnr(off.subarray(1), reference),
    /63 samples against 64/,
  );
  assert.throws(() => psnr(new Uint8Array(), new Uint8Array()), /0 samples/);

  assert.deepEqual(
    psnrFloorProblems([
      { frame: 0, psnr: PSNR_Y_FLOOR_DB },
      { frame: 33, psnr: Infinity },
    ]),
    [],
  );
  assert.deepEqual(
    psnrFloorProblems([
      { frame: 0, psnr: 43.8 },
      { frame: 33, psnr: 29.52 },
      { frame: 66, psnr: Number.NaN },
    ]),
    [
      `frame 33 is 29.52 dB PSNR-Y, below the ${PSNR_Y_FLOOR_DB} dB floor`,
      `frame 66 is NaN dB PSNR-Y, below the ${PSNR_Y_FLOOR_DB} dB floor`,
    ],
  );
  assert.deepEqual(psnrFloorProblems([]), ["no frame was sampled"]);
  assert.deepEqual(psnrFloorProblems([{ frame: 1, psnr: 30 }], 25), []);
});

test("a render-cache frame's luma is read from its header and planes, and a bad one is refused", async () => {
  const { createHash } = await import("node:crypto");
  const { deflateRawSync } = await import("node:zlib");
  const { renderCacheLuma } = await import("./lib/gpu-export-checks.mjs");
  const frame = ({ version = 3, planes, digestOf = planes }) => {
    const header = Buffer.alloc(64);
    header.write("A2RC", 0, "latin1");
    header.writeUInt32LE(version, 4);
    header.writeUInt32LE(5, 8);
    header.writeUInt32LE(3, 12);
    header.writeBigUInt64LE(27n, 24);
    createHash("sha256").update(digestOf).digest().copy(header, 32);
    return Buffer.concat([header, deflateRawSync(planes)]);
  };
  const planes = Buffer.from(Array.from({ length: 27 }, (_, index) => index));
  const luma = renderCacheLuma(frame({ planes }));
  assert.equal(luma.width, 5);
  assert.equal(luma.height, 3);
  assert.deepEqual([...luma.y], [...planes.subarray(0, 15)]);
  assert.throws(
    () => renderCacheLuma(frame({ planes, version: 4 })),
    /version 4; this harness reads version 3/,
  );
  assert.throws(
    () => renderCacheLuma(frame({ planes, digestOf: Buffer.alloc(27) })),
    /checksum/,
  );
  assert.throws(
    () => renderCacheLuma(frame({ planes: planes.subarray(0, 26) })),
    /of 26 B \(header 27 B\), expected 27 B/,
  );
  assert.throws(
    () => renderCacheLuma(Buffer.alloc(10)),
    /shorter than its header/,
  );
});

test("the unavailable checks hold on a host's refusal and fail on each way it can go wrong", async () => {
  const {
    gpuRequiredRefusalProblem,
    gpuWaitTimeoutMs,
    readbackFallbackProblem,
    startupProblem,
    unavailableCapabilityProblem,
  } = await import("./lib/gpu-export-checks.mjs");
  const reason = "Microsoft Basic Render Driver is a software adapter";

  assert.equal(
    unavailableCapabilityProblem({ available: false, reason }),
    null,
  );
  for (const gpu of [
    { available: true, reason: null },
    undefined,
    { available: false, reason: "" },
    { available: false, reason: "  " },
    { available: false },
  ]) {
    assert.notEqual(
      unavailableCapabilityProblem(gpu),
      null,
      JSON.stringify(gpu),
    );
  }

  const fallback = {
    status: 0,
    outputExists: true,
    result: {
      videoPipeline: "readback",
      performance: { videoPipeline: "readback" },
      gpuOutputPathUnavailable: reason,
      frames: 100,
    },
  };
  assert.equal(readbackFallbackProblem(fallback, 100), null);
  const result = (change) => ({ result: { ...fallback.result, ...change } });
  for (const [change, expected] of /** @type {[object, RegExp][]} */ ([
    [{ status: 1 }, /exited 1/],
    [{ outputExists: false }, /left no output/],
    [
      result({ videoPipeline: "gpu-resident" }),
      /videoPipeline is "gpu-resident"/,
    ],
    [result({ performance: {} }), /performance\.videoPipeline/],
    [
      result({ gpuOutputPathUnavailable: null }),
      /gpuOutputPathUnavailable is null/,
    ],
    [result({ frames: 99 }), /wrote 99 frames, expected 100/],
  ])) {
    assert.match(
      readbackFallbackProblem({ ...fallback, ...change }, 100) ?? "",
      expected,
    );
  }

  const refusal = {
    ok: false,
    error: {
      code: "GPU_OUTPUT_UNAVAILABLE",
      message: `GPU-resident output is required but unavailable: ${reason}`,
    },
  };
  const failed = (code, message) => ({ ok: false, error: { code, message } });
  assert.equal(gpuRequiredRefusalProblem(refusal, []), null);
  for (const [
    answer,
    leftBehind,
    expected,
  ] of /** @type {[unknown, string[], RegExp][]} */ ([
    [{ ok: true, result: {} }, [], /expected a refusal/],
    [null, [], /expected a refusal/],
    [
      failed("INVALID_INPUT", "x"),
      [],
      /"INVALID_INPUT", expected "GPU_OUTPUT_UNAVAILABLE"/,
    ],
    [
      failed(
        "GPU_OUTPUT_UNAVAILABLE",
        "GPU-resident output is required but unavailable: ",
      ),
      [],
      /did not say why/,
    ],
    [
      refusal,
      ["required.mp4", "required.a2partial.mp4"],
      /left required\.mp4, required\.a2partial\.mp4 behind/,
    ],
  ])) {
    assert.match(gpuRequiredRefusalProblem(answer, leftBehind) ?? "", expected);
  }

  const start = { baselineMs: 2_000, timeoutMs: 30_000, slackMs: 5_000 };
  assert.equal(startupProblem({ ...start, probedMs: 37_000 }), null);
  assert.match(
    startupProblem({ ...start, probedMs: 37_001 }) ?? "",
    /37001 ms to answer with the GPU encode probe and 2000 ms without it, over the 30000 ms probe bound plus 5000 ms/,
  );
  for (const [value, expected] of [
    [undefined, 30_000],
    ["", 30_000],
    ["0", 30_000],
    ["-5", 30_000],
    ["1.5", 30_000],
    ["abc", 30_000],
    ["1500", 1_500],
  ]) {
    assert.equal(gpuWaitTimeoutMs(value), expected, String(value));
  }
});
