import { spawnSync } from "node:child_process";
import { readFileSync, rmSync } from "node:fs";
import { basename, dirname, extname, join, resolve } from "node:path";

import { hostCommand } from "../host-command.mjs";
import { readFrames, encodeFrame } from "../host-frames.mjs";
import { hostGpuError } from "../host-gpu-errors.mjs";
import { harnessTiming } from "../test-report.mjs";
import { openServeClient } from "./serve-client.mjs";

export const root = resolve(import.meta.dirname, "..", "..", "..");
// Enough that a cancel lands with the pipeline full rather than during ramp-up.
export const FRAMES = 100;
export const CANCEL_FRAME = 10;
// The 64x48 corpus fixture is below `h264_vulkan`'s minimum coded extent, so output is scaled up.
export const WIDTH = 256;
export const HEIGHT = 192;
export const TICKS_PER_FRAME = 120_000 / FRAMES;
export const SAMPLE_FRAMES = [0, 33, 66, 99];
export const START_SAMPLES = 3;
// A deadlocked teardown is killed and reported instead of holding the run until CI's limit.
export const TIMEOUT_MS = Number(
  process.env.ALPHA2_GPU_EXPORT_TIMEOUT_MS ?? 300_000,
);

export function createHarness(options, scratch) {
  let failures = 0;
  const harness = {
    options,
    scratch,
    videoCodec: "h264",
    get failures() {
      return failures;
    },
    async check(name, body) {
      const started = performance.now();
      try {
        await body();
        process.stdout.write(`ok ${name}${elapsedSince(started)}\n`);
      } catch (error) {
        failures += 1;
        process.stdout.write(
          `FAIL ${name}${elapsedSince(started)}\n  ${error.message}\n`,
        );
      }
    },
    skip(name, reason) {
      process.stdout.write(
        `skip ${name}: ${reason}${elapsedSince(performance.now())}\n`,
      );
    },
    async exportOn(
      session,
      {
        project,
        assets,
        output,
        codec = harness.videoCodec,
        audio = false,
        startTicks = 0,
        endTicks = 120_000,
        frameRate = { num: FRAMES, den: 1 },
        settings = {},
      },
    ) {
      rmSync(output, { force: true });
      const { answer, stderr } = await session.request({
        operation: "export",
        requestId: basename(output, extname(output)),
        project,
        assets,
        startTicks,
        endTicks,
        frameRate,
        includeAudio: audio,
        videoCodec: codec,
        output,
        ...settings,
      });
      const gpuError = hostGpuError(withoutStartReport(stderr));
      if (gpuError !== null) {
        throw new Error(
          `the export of ${basename(output)} reported ${gpuError}: ${stderr.slice(-1000)}`,
        );
      }
      return {
        ok: answer.ok === true,
        result: answer.ok === true ? (answer.result ?? {}) : {},
        error: answer.ok === true ? null : (answer.error ?? {}),
        answer,
        stderr,
      };
    },
    capabilities() {
      const { answer, stdout, stderr } = harness.serve(capabilitiesRequest());
      if (!answer?.ok) {
        throw new Error(
          `${options.host} did not answer a capabilities request: ${
            stderr.slice(-500) || stdout
          }`,
        );
      }
      return answer.result;
    },
    serve(request, env = {}) {
      const started = performance.now();
      const result = spawnSync(...hostCommand(options.host, ["serve"]), {
        input: encodeFrame(request),
        env: { ...process.env, ...env },
        timeout: TIMEOUT_MS,
        killSignal: "SIGKILL",
      });
      const ms = performance.now() - started;
      const stderr = result.stderr?.toString("utf8") ?? "";
      if (
        /** @type {NodeJS.ErrnoException | undefined} */ (result.error)
          ?.code === "ETIMEDOUT"
      ) {
        throw new Error(
          `the ${request.operation} request to ${options.host} did not finish within ${TIMEOUT_MS / 1000} s and was killed: ${stderr.slice(-1000)}`,
        );
      }
      const gpuError =
        request.operation === "export"
          ? hostGpuError(withoutStartReport(stderr))
          : null;
      if (gpuError !== null) {
        throw new Error(
          `the ${request.operation} request reported ${gpuError}: ${stderr.slice(-1000)}`,
        );
      }
      const { messages, preamble } = readFrames(
        result.stdout ?? Buffer.alloc(0),
      );
      const answer =
        messages
          .map(({ header }) => header)
          .find(
            (header) =>
              header.requestId === request.requestId && "ok" in header,
          ) ?? null;
      const stdout =
        answer === null
          ? preamble.toString("utf8").slice(0, 500)
          : JSON.stringify(answer);
      return { answer, stdout, stderr, ms };
    },
    runExport({
      project,
      assets,
      output,
      env,
      codec = harness.videoCodec,
      extra = [],
      audio = false,
      startTicks,
      endTicks = 120_000,
      frameRate = `${FRAMES}/1`,
      terminateAfterMs,
    }) {
      rmSync(output, { force: true });
      // A Node parent sends the signal so the pipes stay open; `spawnSync`'s own timeout closes
      // them first and loses the host's last lines.
      const [host, hostPrefix] = hostCommand(options.host, []);
      const [command, prefix] =
        terminateAfterMs === undefined
          ? [host, hostPrefix]
          : [
              process.execPath,
              [
                "-e",
                `const child = require("node:child_process").spawn(process.argv[1], process.argv.slice(2), { stdio: "inherit" });
setTimeout(() => child.kill("SIGTERM"), ${terminateAfterMs});
setTimeout(() => { child.kill("SIGKILL"); process.stderr.write("killed: did not finish\\n"); }, ${TIMEOUT_MS}).unref();
child.on("exit", (code, signal) => process.exit(code ?? (signal === null ? 1 : 128)));`,
                host,
                ...hostPrefix,
              ],
            ];
      const result = spawnSync(
        command,
        [
          ...prefix,
          "export",
          "--project",
          project,
          ...assets,
          "--out",
          output,
          ...(startTicks === undefined
            ? []
            : ["--start-ticks", String(startTicks)]),
          "--end-ticks",
          String(endTicks),
          "--frame-rate",
          frameRate,
          audio ? "--include-audio" : "--no-audio",
          "--video-codec",
          codec,
          ...extra,
        ],
        {
          encoding: "utf8",
          env: { ...process.env, ...env },
          timeout: TIMEOUT_MS + (terminateAfterMs === undefined ? 0 : 5_000),
          killSignal: "SIGKILL",
        },
      );
      const stderr = result.stderr ?? "";
      if (
        /** @type {NodeJS.ErrnoException | undefined} */ (result.error)
          ?.code === "ETIMEDOUT" ||
        stderr.endsWith("killed: did not finish\n")
      ) {
        throw new Error(
          `the export of ${basename(output)} did not finish within ${TIMEOUT_MS / 1000} s and was killed; its stderr ended: ${stderr.slice(-1000)}`,
        );
      }
      const gpuError = hostGpuError(withoutStartReport(stderr));
      if (gpuError !== null) {
        throw new Error(
          `the export of ${basename(output)} reported ${gpuError}: ${(result.stderr ?? "").slice(-1000)}`,
        );
      }
      let parsed = null;
      try {
        parsed = JSON.parse(result.stdout);
      } catch {
        parsed = null;
      }
      return {
        status: result.status,
        signal: result.signal,
        stdout: result.stdout ?? "",
        stderr: result.stderr ?? "",
        result: parsed?.result ?? parsed ?? {},
      };
    },
  };
  return harness;
}

/** The ` (X.XXs)` every result line ends with. */
export function elapsedSince(started) {
  return harnessTiming(performance.now() - started);
}

/**
 * Opens a serve session, runs `body` on it, then closes it and checks that it exited 0 with no
 * GPU error or failed teardown after its last answer.
 *
 * @template T
 * @param {any} harness
 * @param {{ name: string, env?: NodeJS.ProcessEnv }} options
 * @param {(session: ReturnType<typeof openServeClient>) => Promise<T>} body
 * @returns {Promise<T>}
 */
export async function withServeSession(harness, { name, env = {} }, body) {
  const session = openServeClient(harness.options.host, {
    env,
    timeoutMs: TIMEOUT_MS,
  });
  try {
    return await body(session);
  } finally {
    await harness.check(`${name} ends cleanly`, async () => {
      const exit = await session.close();
      const tail = withoutStartReport(exit.stderr);
      const problem =
        hostGpuError(tail) ?? tail.match(TEARDOWN_PROBLEM)?.[0] ?? null;
      if (problem !== null) {
        throw new Error(
          `after its last answer it reported ${problem}: ${exit.stderr.slice(-1000)}`,
        );
      }
      if (exit.code !== 0) {
        throw new Error(
          `it exited ${exit.code ?? exit.signal}, expected 0: ${exit.allStderr.slice(-1000)}`,
        );
      }
    });
  }
}

export const TEARDOWN_PROBLEM =
  /^.*(?:left running|panicked|cleanup failed|unknown parked decoder surfaces).*$/m;

export function assertEqual(actual, expected, label) {
  if (actual !== expected) {
    throw new Error(
      `${label} is ${JSON.stringify(actual)}, expected ${JSON.stringify(expected)}`,
    );
  }
}

export function readbackCodecOf(reported) {
  return (reported?.encode?.video ?? []).some((codec) => codec.id === "h264")
    ? "h264"
    : "mpeg4-part2";
}

export function capabilitiesRequest() {
  return { operation: "capabilities", requestId: "gpu-export-capabilities" };
}

// The start report quotes the GPU encode probe's refusals, which are not this run's errors.
export function withoutStartReport(stderr) {
  return stderr
    .split("\n")
    .filter(
      (line) =>
        !/^alpha2-host GPU (?:encode: unavailable|passed over):/.test(line),
    )
    .join("\n");
}

export function partialOf(output) {
  return join(
    dirname(output),
    `${basename(output, extname(output))}.a2partial${extname(output)}`,
  );
}

export function exportFixture() {
  const project = JSON.parse(
    readFileSync(
      join(root, "tests", "cases", "host-video-export-project.json"),
      "utf8",
    ),
  );
  project.settings.width = WIDTH;
  project.settings.height = HEIGHT;
  project.settings.frame_rate = { num: FRAMES, den: 1 };
  return project;
}

export function audioFixture() {
  const project = JSON.parse(
    readFileSync(
      join(root, "tests", "cases", "host-audio-export-project.json"),
      "utf8",
    ),
  );
  project.settings.width = WIDTH;
  project.settings.height = HEIGHT;
  return project;
}

export function align(value, granularity) {
  return Math.ceil(value / granularity) * granularity;
}
