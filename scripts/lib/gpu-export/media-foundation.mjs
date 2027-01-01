// `hevc_d3d12va` takes GPU frames only, so outputs are held to a PSNR-Y floor instead of framemd5.

import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

import {
  PSNR_Y_FLOOR_DB,
  psnr,
  psnrFloorProblems,
  renderCacheLuma,
} from "../gpu-export-checks.mjs";
import {
  assertEqual,
  HEIGHT,
  SAMPLE_FRAMES,
  TICKS_PER_FRAME,
  WIDTH,
} from "./harness.mjs";

export async function compareWithMediaFoundation(
  harness,
  { baseline, project, projectPath, assets, lumaCodec, session },
) {
  const { check, runExport, scratch, videoCodec } = harness;
  const encoder = `${videoCodec}_mf`;
  const output = join(scratch, "readback-mf.mp4");
  let readback = null;
  // Not asserted: at this size the ratio is mostly start-up.
  await check(`the readback path runs ${encoder} for comparison`, () => {
    const exported = runExport({
      project: projectPath,
      assets: Object.entries(assets).flatMap(([id, path]) => [
        "--asset",
        `${id}=${path}`,
      ]),
      output,
      extra: ["--video-encoder", encoder],
      env: { ALPHA2_GPU_ENCODE: "0", ALPHA2_VIDEO_ENCODER_HYBRID: "hardware" },
    });
    if (exported.status !== 0) {
      throw new Error(
        `the ${encoder} export failed (${exported.status}): ${exported.stderr.slice(-2000)}`,
      );
    }
    assertEqual(exported.result.videoPipeline, "readback", "videoPipeline");
    assertEqual(exported.result.videoEncoder, encoder, "videoEncoder");
    readback = exported;
    const way = exported.result.videoEncoderHardware
      ? "its hardware transform"
      : "the CPU, as no hardware transform opened";
    process.stdout.write(
      `  gpu-resident ${baseline.result.videoEncoder}: ${baseline.result.fps?.toFixed(1)} fps; ` +
        `readback ${encoder} on ${way}: ${exported.result.fps?.toFixed(1)} fps\n`,
    );
  });

  await check(
    `each output holds ${PSNR_Y_FLOOR_DB} dB PSNR-Y against the planes its encoder was given`,
    async () => {
      const reference = new Map();
      for (const frame of SAMPLE_FRAMES) {
        reference.set(
          frame,
          await renderedLuma(harness, session, {
            project,
            assets,
            frame,
            label: "source",
            lumaCodec,
          }),
        );
      }
      const outputs = [["gpu-resident", join(scratch, "baseline.mp4")]];
      if (readback !== null) outputs.push([encoder, output]);
      const problems = [];
      for (const [label, path] of outputs) {
        // Decoded by rendering it again into the render cache.
        const samples = [];
        for (const frame of SAMPLE_FRAMES) {
          const luma = await renderedLuma(harness, session, {
            project,
            assets: { "video-source": path },
            frame,
            label,
            lumaCodec,
          });
          samples.push({ frame, psnr: psnr(luma, reference.get(frame)) });
        }
        process.stdout.write(
          `  ${label}: ${samples.map((sample) => `${sample.frame} ${sample.psnr.toFixed(2)} dB`).join(", ")}\n`,
        );
        problems.push(
          ...psnrFloorProblems(samples).map(
            (problem) => `${label}: ${problem}`,
          ),
        );
      }
      if (problems.length > 0) throw new Error(problems.join("; "));
    },
  );
}

// The render cache stores the YUV planes the encoder received.
async function renderedLuma(
  harness,
  session,
  { project, assets, frame, label, lumaCodec },
) {
  const { scratch } = harness;
  const name = `luma-${label.replace(/[^\w-]/g, "_")}-${frame}`;
  const directory = join(scratch, name);
  const exported = await harness.exportOn(session, {
    project,
    assets,
    output: join(scratch, `${name}.mp4`),
    codec: lumaCodec,
    startTicks: frame * TICKS_PER_FRAME,
    endTicks: (frame + 1) * TICKS_PER_FRAME,
    settings: {
      inputPolicy: "cpu-readback",
      renderCache: { directory, backlog: "wait" },
    },
  });
  if (!exported.ok) {
    throw new Error(
      `the ${label} frame ${frame} export failed (${exported.error.code}: ${exported.error.message}): ${exported.stderr.slice(-1000)}`,
    );
  }
  const frames = readdirSync(directory, {
    recursive: true,
    encoding: "utf8",
  }).filter((path) => path.endsWith(".frame"));
  if (exported.result.renderCache?.writes !== 1 || frames.length !== 1) {
    throw new Error(
      `the ${label} frame ${frame} export baked ${frames.length} frames (renderCache ` +
        `${JSON.stringify(exported.result.renderCache)}), expected one`,
    );
  }
  const luma = renderCacheLuma(readFileSync(join(directory, frames[0])));
  if (luma.width !== WIDTH || luma.height !== HEIGHT) {
    throw new Error(
      `the ${label} frame ${frame} is ${luma.width}x${luma.height}, expected ${WIDTH}x${HEIGHT}`,
    );
  }
  return luma.y;
}
