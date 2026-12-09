import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import {
  copyLedgerProblem,
  encoderInputCopyLedger,
} from "../gpu-export-checks.mjs";
import { budgetChecks } from "./budget.mjs";
import { cancelChecks } from "./cancel.mjs";
import {
  assertEqual,
  capabilitiesRequest,
  exportFixture,
  FRAMES,
  HEIGHT,
  readbackCodecOf,
  root,
  WIDTH,
  withServeSession,
} from "./harness.mjs";
import { compareWithMediaFoundation } from "./media-foundation.mjs";
import { qualityChecks } from "./quality.mjs";
import { recordSkip } from "../capabilities.mjs";
import { inShard } from "./shard.mjs";

/** The check groups `--shard` splits, in order. */
export function checkGroups(platform = process.platform) {
  return [
    "baseline",
    ...(platform === "win32" ? ["media-foundation"] : []),
    "quality",
    "budget",
    "cancel",
  ];
}

export async function runAvailable(harness) {
  const groups = new Set(inShard(checkGroups(), harness.options.shard));
  await withServeSession(harness, { name: "the serve session" }, (session) =>
    runOn(harness, session, groups),
  );
  process.stdout.write(
    harness.failures === 0
      ? "verified the GPU-resident export path and its cancel contract\n"
      : `${harness.failures} GPU export check(s) failed\n`,
  );
}

async function runOn(harness, session, groups) {
  const { check, scratch } = harness;
  const { answer, stderr } = await session.request(capabilitiesRequest());
  if (!answer.ok) {
    throw new Error(
      `${harness.options.host} did not answer a capabilities request: ${
        stderr.slice(-500) || JSON.stringify(answer)
      }`,
    );
  }
  // Skip on the reported capability, so an unavailable path stays distinct from a broken one.
  const reported = answer.result.capabilities;
  const gpu = reported?.encode?.gpuOutputPath ?? {};
  if (gpu.available !== true) {
    const message = `this host reports no GPU-resident output path: ${
      gpu.reason ?? "the capability is missing"
    }`;
    recordSkip({
      suite: "gpu-export",
      capability: "gpu-resident",
      reason: message,
    });
    return;
  }
  // Not H.264 everywhere: the Windows path on FFmpeg 8.0.3 encodes HEVC only.
  if (typeof gpu.videoCodec !== "string") {
    throw new Error(
      "the host reports a GPU-resident output path without its videoCodec",
    );
  }
  harness.videoCodec = gpu.videoCodec;

  const projectPath = join(scratch, "project.json");
  writeFileSync(projectPath, JSON.stringify(exportFixture(), null, 1));
  const project = JSON.parse(readFileSync(projectPath, "utf8"));
  const assets = {
    "video-source": join(root, "tests", "corpus", "long-gop.mp4"),
  };
  const readbackCodec = readbackCodecOf(reported);
  const context = {
    gpu,
    project,
    projectPath,
    assets,
    readbackCodec,
    session,
    baseline: /** @type {any} */ (null),
  };

  if (
    ["baseline", "media-foundation", "budget"].some((group) =>
      groups.has(group),
    )
  ) {
    const baseline = await harness.exportOn(session, {
      project,
      assets,
      output: join(scratch, "baseline.mp4"),
    });
    if (!baseline.ok) {
      throw new Error(
        `the baseline export failed (${baseline.error.code}: ${baseline.error.message}): ${baseline.stderr.slice(-2000)}`,
      );
    }
    context.baseline = baseline;
  }
  const { baseline } = context;

  if (groups.has("baseline")) {
    await check("the export reports the GPU-resident path", () => {
      assertEqual(
        baseline.result.videoPipeline,
        "gpu-resident",
        "videoPipeline",
      );
      assertEqual(baseline.result.videoEncoder, gpu.encoder, "videoEncoder");
      assertEqual(
        baseline.result.performance.videoPipeline,
        "gpu-resident",
        "performance.videoPipeline",
      );
      assertEqual(
        baseline.result.performance.readbackCopyBytes,
        0,
        "readbackCopyBytes",
      );
      assertEqual(
        baseline.result.performance.readbackPackMs,
        0,
        "readbackPackMs",
      );
      assertEqual(baseline.result.frames, FRAMES, "frames");
    });

    const ledger = encoderInputCopyLedger(
      gpu.inputHandoff,
      FRAMES,
      WIDTH,
      HEIGHT,
    );
    if (ledger !== null) {
      await check(
        "the gpu-copy handoff copies each frame's two planes once",
        () => {
          const problem = copyLedgerProblem(
            baseline.result.performance,
            ledger,
          );
          if (problem) throw new Error(problem);
        },
      );
    }
  }

  if (groups.has("media-foundation")) {
    await compareWithMediaFoundation(harness, {
      ...context,
      lumaCodec: readbackCodec,
    });
  }
  if (groups.has("quality")) await qualityChecks(harness, context);
  if (groups.has("budget")) await budgetChecks(harness, context);
  if (groups.has("cancel")) await cancelChecks(harness, context);
}
