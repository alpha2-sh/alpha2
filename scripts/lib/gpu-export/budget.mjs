// The smallest workable surface budget degrades to a rendezvous channel; a smaller one is refused
// when the path is required.

import { existsSync } from "node:fs";
import { join } from "node:path";

import { align, assertEqual, FRAMES, HEIGHT, WIDTH } from "./harness.mjs";

export async function budgetChecks(
  harness,
  { gpu, project, assets, baseline, session },
) {
  const { check, scratch } = harness;
  await check("the encoder surface pool stays inside its budget", () => {
    const performance = baseline.result.performance;
    const budget = performance.gpuEncodeBudget;
    if (!budget) throw new Error("gpuEncodeBudget was never reported");
    assertEqual(
      budget.leaseBound,
      performance.encodeChannelDepth + 2,
      "gpuEncodeBudget.leaseBound",
    );
    // The pool may allocate past the lease bound for what the handoff holds, up to the ceiling.
    const leases = performance.encoderSurfaceLeasePeak;
    const allocated = performance.encoderFramesAllocated;
    if (!(leases >= 1 && leases <= budget.leaseBound)) {
      throw new Error(
        `encoderSurfaceLeasePeak ${leases} is outside 1..${budget.leaseBound}`,
      );
    }
    if (!(allocated >= leases && allocated <= budget.surfaceCeiling)) {
      throw new Error(
        `encoderFramesAllocated ${allocated} is outside ${leases}..${budget.surfaceCeiling}`,
      );
    }
    if (budget.reservedBytes > performance.inFlightByteBudget) {
      throw new Error(
        `the GPU path reserved ${budget.reservedBytes} B of a ${performance.inFlightByteBudget} B budget`,
      );
    }
    assertEqual(
      performance.encoderSurfaceAcquires,
      FRAMES,
      "encoderSurfaceAcquires",
    );
  });

  const codedBytes =
    align(WIDTH, gpu.widthAlignment) * align(HEIGHT, gpu.heightAlignment) * 1.5;
  const minimumBudget =
    Math.ceil(WIDTH * HEIGHT * 1.5) * gpu.planeRingSlots +
    Math.ceil(codedBytes) * (2 + gpu.retainedSurfaces);
  await check(
    "the smallest budget degrades to a rendezvous channel",
    async () => {
      const degraded = await harness.exportOn(session, {
        project,
        assets,
        output: join(scratch, "degraded.mp4"),
        settings: {
          inputPolicy: "gpu-required",
          memory: { inFlightBytes: minimumBudget },
        },
      });
      if (!degraded.ok) {
        throw new Error(
          `the degraded export failed (${degraded.error.code}: ${degraded.error.message}): ${degraded.stderr.slice(-2000)}`,
        );
      }
      const performance = degraded.result.performance;
      assertEqual(performance.encodeChannelDepth, 0, "encodeChannelDepth");
      assertEqual(
        performance.gpuEncodeBudget.reservedBytes,
        minimumBudget,
        "gpuEncodeBudget.reservedBytes",
      );
      if (performance.encoderSurfaceLeasePeak > 2) {
        throw new Error(
          `a rendezvous channel held ${performance.encoderSurfaceLeasePeak} surfaces; at most two can be leased`,
        );
      }
      if (
        performance.encoderFramesAllocated >
        performance.gpuEncodeBudget.surfaceCeiling
      ) {
        throw new Error(
          `a rendezvous channel allocated ${performance.encoderFramesAllocated} surfaces, over its ceiling`,
        );
      }
      // A rendezvous hand-off waits for the encoder's take, not for a stall-check interval.
      const waits = performance.encodeBackpressureCount;
      if (waits > 0 && performance.encodeQueueWaitMs / waits >= 125) {
        throw new Error(
          `a rendezvous hand-off waited ${(performance.encodeQueueWaitMs / waits).toFixed(1)} ms on average ` +
            `(encodeQueueWaitMs ${performance.encodeQueueWaitMs.toFixed(1)} over ${waits} busy hand-offs)`,
        );
      }
    },
  );

  await check(
    "a budget below that minimum refuses when the GPU path is required",
    async () => {
      const output = join(scratch, "short.mp4");
      const refused = await harness.exportOn(session, {
        project,
        assets,
        output,
        settings: {
          inputPolicy: "gpu-required",
          memory: { inFlightBytes: minimumBudget - 1 },
        },
      });
      if (refused.ok) {
        throw new Error(
          "an export whose budget cannot hold the GPU path succeeded",
        );
      }
      assertEqual(refused.error.code, "GPU_OUTPUT_UNAVAILABLE", "error.code");
      const reported = `${refused.error.message}\n${refused.stderr}`;
      if (
        !reported.includes("GPU-resident output is required but unavailable") ||
        !reported.includes("cannot hold the GPU path's plane ring")
      ) {
        throw new Error(
          `the refusal did not name the budget: ${reported.slice(-1000)}`,
        );
      }
      if (existsSync(output))
        throw new Error("the refused export left an output");
    },
  );
}
