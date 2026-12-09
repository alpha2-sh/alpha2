// Requested quality must reach the video and AAC encoders on both output paths.

import { statSync } from "node:fs";
import { join } from "node:path";

import { assertEqual, audioFixture, root } from "./harness.mjs";

export async function qualityChecks(
  harness,
  { project, assets, readbackCodec, session },
) {
  const { check, scratch, videoCodec } = harness;
  // MPEG-4 hits its minimum quantizer at every level on this fixture, so use an explicit low rate.
  for (const [path, settings, codec, qualities] of [
    ["gpu-resident", {}, videoCodec, ["very-low", "very-high"]],
    [
      "readback",
      { inputPolicy: "cpu-readback" },
      readbackCodec,
      readbackCodec === "h264"
        ? ["very-low", "very-high"]
        : ["20000", "very-high"],
    ],
  ]) {
    await check(
      `videoQuality reaches the encoder on the ${path} path`,
      async () => {
        const exports = [];
        for (const quality of qualities) {
          const output = join(scratch, `${path}-${quality}.mp4`);
          const exported = await harness.exportOn(session, {
            project,
            assets,
            output,
            codec,
            settings: { ...settings, videoQuality: videoQualityOf(quality) },
          });
          if (!exported.ok) {
            throw new Error(
              `${quality} export failed (${exported.error.code}: ${exported.error.message}): ${exported.stderr.slice(-2000)}`,
            );
          }
          assertEqual(exported.result.videoPipeline, path, "videoPipeline");
          const rate = exported.result.videoRateControl;
          assertEqual(
            rate?.source,
            "request",
            `${quality} videoRateControl.source`,
          );
          const level = /^\d+$/.test(quality) ? null : quality;
          assertEqual(rate?.level, level, `${quality} videoRateControl.level`);
          exports.push({ quality, rate, bytes: statSync(output).size });
        }
        const [low, high] = exports;
        if (!(low.rate.bitrate < high.rate.bitrate)) {
          throw new Error(
            `rates resolved out of order: ${JSON.stringify(exports)}`,
          );
        }
        if (!(low.bytes < high.bytes)) {
          throw new Error(
            `${codec} on the ${path} path wrote ${low.bytes} bytes at ${low.quality} and ` +
              `${high.bytes} at ${high.quality}: ${JSON.stringify(exports)}`,
          );
        }
        process.stdout.write(
          `  ${path} ${codec}: ${low.quality} ${low.rate.bitrate} bps -> ${low.bytes} B, ` +
            `${high.quality} ${high.rate.bitrate} bps -> ${high.bytes} B\n`,
        );
      },
    );
  }

  const audioProject = audioFixture();
  const audioAssets = {
    "image-source": join(root, "tests", "corpus", "cross_topology_parity.png"),
    "audio-source": join(root, "tests", "corpus", "audio-only-aac-priming.m4a"),
  };
  for (const [path, settings, codec] of [
    ["gpu-resident", {}, videoCodec],
    ["readback", { inputPolicy: "cpu-readback" }, readbackCodec],
  ]) {
    await check(
      `audioQuality reaches the AAC encoder on the ${path} path`,
      async () => {
        const exports = [];
        for (const level of ["very-low", "very-high"]) {
          const output = join(scratch, `audio-${path}-${level}.mp4`);
          const exported = await harness.exportOn(session, {
            project: audioProject,
            assets: audioAssets,
            output,
            codec,
            audio: true,
            endTicks: 48_000,
            frameRate: { num: 30, den: 1 },
            settings: {
              ...settings,
              videoQuality: videoQualityOf("2000000"),
              audioQuality: level,
            },
          });
          if (!exported.ok) {
            throw new Error(
              `${level} export failed (${exported.error.code}: ${exported.error.message}): ${exported.stderr.slice(-2000)}`,
            );
          }
          assertEqual(exported.result.videoPipeline, path, "videoPipeline");
          const rate = exported.result.audioRateControl;
          assertEqual(rate?.level, level, `${level} audioRateControl.level`);
          exports.push({ level, rate, bytes: statSync(output).size });
        }
        const [low, high] = exports;
        if (!(low.rate.bitrate < high.rate.bitrate && low.bytes < high.bytes)) {
          throw new Error(
            `audio at very-low and very-high on the ${path} path: ${JSON.stringify(exports)}`,
          );
        }
        process.stdout.write(
          `  ${path}: very-low ${low.rate.bitrate} bps -> ${low.bytes} B, ` +
            `very-high ${high.rate.bitrate} bps -> ${high.bytes} B\n`,
        );
      },
    );
  }
}

function videoQualityOf(quality) {
  return /^\d+$/.test(quality) ? { bitrate: Number(quality) } : quality;
}
