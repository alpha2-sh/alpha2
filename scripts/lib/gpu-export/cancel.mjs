// Every form of cancel must leave nothing behind and report no GPU error.

import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { basename, dirname, extname, join } from "node:path";
import { pathToFileURL } from "node:url";

import { hostCommand } from "../host-command.mjs";
import { hostGpuError } from "../host-gpu-errors.mjs";
import {
  CANCEL_FRAME,
  FRAMES,
  partialOf,
  TEARDOWN_PROBLEM,
  TIMEOUT_MS,
  withoutStartReport,
  withServeSession,
} from "./harness.mjs";

// Sends a cancel after the first frame and prints `{ state, code, status }`.
const CANCEL_CLIENT = `import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { frameReader, encodeFrame } from ${JSON.stringify(pathToFileURL(join(import.meta.dirname, "..", "host-frames.mjs")).href)};
const request = JSON.parse(readFileSync(0, "utf8"));
const host = spawn(process.argv[1], process.argv.slice(2), { stdio: ["pipe", "pipe", "inherit"] });
const summary = { state: null, code: null, status: null };
let sent = false;
const reader = frameReader((message) => {
  if (message.type === "progress" && message.completed > 0 && !sent) {
    sent = true;
    host.stdin.write(encodeFrame({ requestId: request.requestId + ":cancel", operation: "cancel", target: request.requestId }));
  } else if (message.requestId === request.requestId + ":cancel") {
    summary.state = message.result?.state ?? null;
  } else if (message.requestId === request.requestId && "ok" in message) {
    summary.code = message.ok ? "ok" : message.error.code;
    host.stdin.end();
  }
});
host.stdout.on("data", (chunk) => reader.push(chunk));
host.on("exit", (code, signal) => {
  summary.status = code ?? signal;
  process.stdout.write(JSON.stringify(summary) + "\\n");
});
host.stdin.write(encodeFrame(request));`;

export async function cancelChecks(harness, { projectPath, project, assets }) {
  const { check, options, runExport, scratch } = harness;
  const standalone = Math.min(options.standaloneCancels, options.repeats);
  const served = options.repeats - standalone;
  const cliAssets = Object.entries(assets).flatMap(([id, path]) => [
    "--asset",
    `${id}=${path}`,
  ]);
  // Repeat in-flight cancellation to catch intermittent release-order failures.
  if (standalone > 0) {
    await check(
      `a cancel at frame ${CANCEL_FRAME} leaves nothing behind, ${standalone} times`,
      () => {
        for (let attempt = 1; attempt <= standalone; attempt += 1) {
          const output = join(scratch, `cancelled-${attempt}.mp4`);
          const cancelled = runExport({
            project: projectPath,
            assets: cliAssets,
            output,
            env: { ALPHA2_EXPORT_CANCEL_AT_FRAME: String(CANCEL_FRAME) },
          });
          const context = `attempt ${attempt}`;
          teardownProblem(context, cancelled.stderr);
          if (cancelled.status !== 1 || cancelled.signal !== null) {
            throw new Error(
              `${context}: a cancelled export exited ${cancelled.signal ?? cancelled.status}, expected status 1: ${cancelled.stderr.slice(-500)}`,
            );
          }
          cancelProblem(context, {
            reported: `${cancelled.stdout}${cancelled.stderr}`,
            stderr: cancelled.stderr,
            output,
          });
        }
      },
    );
  }

  if (served > 0) {
    await withServeSession(
      harness,
      {
        name: "the cancelling serve session",
        env: { ALPHA2_EXPORT_CANCEL_AT_FRAME: String(CANCEL_FRAME) },
      },
      (session) =>
        check(
          `a cancel at frame ${CANCEL_FRAME} in one serve session leaves nothing behind, ${served} times`,
          async () => {
            for (let attempt = 1; attempt <= served; attempt += 1) {
              const output = join(scratch, `served-cancelled-${attempt}.mp4`);
              const cancelled = await harness.exportOn(session, {
                project,
                assets,
                output,
              });
              const context = `attempt ${attempt}`;
              if (cancelled.ok || cancelled.error.code !== "CANCELLED") {
                throw new Error(
                  `${context}: a cancelled export answered ${JSON.stringify(cancelled.answer).slice(0, 500)}, expected CANCELLED: ${cancelled.stderr.slice(-500)}`,
                );
              }
              cancelProblem(context, {
                reported: `${cancelled.error.message}\n${cancelled.stderr}`,
                stderr: cancelled.stderr,
                output,
              });
            }
          },
        ),
    );
  }

  // A client's cancel is answered `running`, the export CANCELLED, and the host exits 0.
  await check(
    "a cancel mid-export cancels it, and it leaves nothing behind",
    () => {
      const output = join(scratch, "cancelled-by-request.mp4");
      const request = {
        operation: "export",
        requestId: "cancel-request",
        project,
        assets,
        startTicks: 0,
        endTicks: 1_800 * 120_000,
        frameRate: { num: FRAMES, den: 1 },
        includeAudio: false,
        videoCodec: harness.videoCodec,
        output,
      };
      const [host, args] = hostCommand(options.host, ["serve"]);
      const run = spawnSync(
        process.execPath,
        ["--input-type=module", "-e", CANCEL_CLIENT, host, ...args],
        {
          encoding: "utf8",
          input: JSON.stringify(request),
          timeout: TIMEOUT_MS,
          killSignal: "SIGKILL",
        },
      );
      const stderr = run.stderr ?? "";
      const last = (run.stdout ?? "").trim().split("\n").at(-1) ?? "";
      let summary = null;
      try {
        summary = JSON.parse(last);
      } catch {
        summary = null;
      }
      if (
        summary?.state !== "running" ||
        summary?.code !== "CANCELLED" ||
        summary?.status !== 0
      ) {
        throw new Error(
          `expected a running cancel, CANCELLED and exit 0, got ${last || run.error}: ${stderr.slice(-1000)}`,
        );
      }
      const partial = join(
        dirname(output),
        `${basename(output, extname(output))}.a2partial${extname(output)}`,
      );
      for (const left of [output, partial]) {
        if (existsSync(left))
          throw new Error(`a cancelled export left ${basename(left)} behind`);
      }
      const gpuError = hostGpuError(withoutStartReport(stderr));
      if (gpuError !== null) throw new Error(`the run reported ${gpuError}`);
    },
  );

  // Not on Windows, where Node's `kill()` is an unhandleable `TerminateProcess`.
  const sigterm =
    "a SIGTERM mid-export cancels it, and it leaves nothing behind";
  if (process.platform === "win32") {
    harness.skip(sigterm, "Node's kill() is TerminateProcess on Windows");
  } else
    await check(sigterm, () => {
      const output = join(scratch, "terminated.mp4");
      const terminated = runExport({
        project: projectPath,
        assets: cliAssets,
        output,
        endTicks: 1_800 * 120_000,
        terminateAfterMs: 3_000,
      });
      if (terminated.status !== 143) {
        throw new Error(
          `the host exited ${terminated.status ?? terminated.signal}, expected 143: ${terminated.stderr.slice(-1000)}`,
        );
      }
      if (!/alpha2-host export: frames [1-9]/.test(terminated.stderr)) {
        throw new Error(
          `the signal landed before any frame: ${terminated.stderr.slice(-1000)}`,
        );
      }
      if (!/native export was cancelled/.test(terminated.stderr)) {
        throw new Error(
          `the export was not cancelled: ${terminated.stderr.slice(-1000)}`,
        );
      }
      const partial = join(
        dirname(output),
        `${basename(output, extname(output))}.a2partial${extname(output)}`,
      );
      for (const left of [output, partial]) {
        if (existsSync(left))
          throw new Error(`a terminated export left ${basename(left)} behind`);
      }
      const gpuError = terminated.stderr.match(
        /VK_ERROR_[A-Z_]+|VUID-[\w-]+|validation layer|did not finish within/i,
      );
      if (gpuError) throw new Error(`the run reported ${gpuError[0]}`);
    });
}

// A bad teardown exits like a clean cancel; only its report tells them apart.
function teardownProblem(context, stderr) {
  const teardown = stderr.match(TEARDOWN_PROBLEM);
  if (teardown) {
    throw new Error(`${context}: the cancel's teardown failed: ${teardown[0]}`);
  }
}

function cancelProblem(context, { reported, stderr, output }) {
  teardownProblem(context, stderr);
  // One drain can retire several frames, so the stop frame is a floor.
  const stopped = reported.match(/cancelled at frame (\d+)/);
  if (!stopped) {
    throw new Error(
      `${context}: the error did not name the cancelled frame: ${reported.slice(-500)}`,
    );
  }
  const frame = Number(stopped[1]);
  if (frame < CANCEL_FRAME || frame >= FRAMES) {
    throw new Error(
      `${context}: stopped at frame ${frame}, expected one in [${CANCEL_FRAME}, ${FRAMES})`,
    );
  }
  if (!/\b\d+ parked decoder surfaces released/.test(stderr)) {
    throw new Error(
      `${context}: the run did not report its parked decoder surfaces`,
    );
  }
  for (const left of [output, partialOf(output)]) {
    if (existsSync(left)) {
      throw new Error(
        `${context}: a cancelled export left ${basename(left)} behind`,
      );
    }
  }
}
