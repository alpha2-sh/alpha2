// Native frames as the encoder receives them (ALPHA2_EXPORT_FRAMES_Y4M).

import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

import {
  complexAssets,
  complexProjectPath,
  effectsAssets,
  effectsProjectPath,
  effectsResources,
  executable,
  extensionsArguments,
  extensionsProjectPath,
  hdrAssets,
  hdrProjectPath,
  layoutAssets,
  layoutFont,
  layoutProjectPath,
  mediaExecutable,
  orientationAssets,
  orientationProjectPath,
  PINNED_RATE_ARGUMENTS,
  root,
  shapesAssets,
  shapesProjectPath,
} from "./fixtures.mjs";
import { run } from "./processes.mjs";

/**
 * @param {import("./processes.mjs").ParityChecks} checks
 * @param {string} scratch
 * @param {string} cliOutput
 */
export async function nativeFrames(checks, scratch, cliOutput) {
  const nativeFrame = join(scratch, "native.png");
  await checks.run(
    "native-frame-render",
    () => run(mediaExecutable, ["render", cliOutput, nativeFrame]),
    ["native-pipelined-sync"],
  );
  const complexFrames = join(scratch, "complex-pipelined.y4m");
  await checks.run("native-frames-complex", () =>
    run(
      executable,
      [
        "export",
        "--project",
        complexProjectPath,
        ...Object.entries(complexAssets).flatMap(([id, path]) => [
          "--asset",
          `${id}=${path}`,
        ]),
        "--out",
        join(scratch, "complex-pipelined.mp4"),
        "--video-codec",
        "mpeg4-part2",
        ...PINNED_RATE_ARGUMENTS,
        "--no-audio",
      ],
      {
        ALPHA2_EXPORT_FRAMES_Y4M: complexFrames,
        ALPHA2_EXPORT_PIPELINE: "on",
      },
    ),
  );
  const shapesFrames = join(scratch, "shapes.y4m");
  await checks.run("native-frames-shapes", () =>
    run(
      executable,
      [
        "export",
        "--project",
        shapesProjectPath,
        ...Object.entries(shapesAssets).flatMap(([id, path]) => [
          "--asset",
          `${id}=${path}`,
        ]),
        "--out",
        join(scratch, "shapes.mp4"),
        "--video-codec",
        "mpeg4-part2",
        ...PINNED_RATE_ARGUMENTS,
        "--no-audio",
      ],
      { ALPHA2_EXPORT_FRAMES_Y4M: shapesFrames },
    ),
  );
  const layoutFrames = join(scratch, "layout.y4m");
  await checks.run("native-frames-layout", () =>
    run(
      executable,
      [
        "export",
        "--project",
        layoutProjectPath,
        ...Object.entries(layoutAssets).flatMap(([id, path]) => [
          "--asset",
          `${id}=${path}`,
        ]),
        "--font",
        layoutFont,
        "--out",
        join(scratch, "layout.mp4"),
        "--video-codec",
        "mpeg4-part2",
        ...PINNED_RATE_ARGUMENTS,
        "--no-audio",
      ],
      { ALPHA2_EXPORT_FRAMES_Y4M: layoutFrames },
    ),
  );
  const effectsFrames = join(scratch, "effects.y4m");
  await checks.run("native-frames-effects", () =>
    run(
      executable,
      [
        "export",
        "--project",
        effectsProjectPath,
        ...Object.entries(effectsAssets).flatMap(([id, path]) => [
          "--asset",
          `${id}=${path}`,
        ]),
        ...Object.entries(effectsResources).flatMap(([id, path]) => [
          "--effect-asset",
          `${id}=${path}`,
        ]),
        "--out",
        join(scratch, "effects.mp4"),
        "--video-codec",
        "mpeg4-part2",
        ...PINNED_RATE_ARGUMENTS,
        "--no-audio",
      ],
      { ALPHA2_EXPORT_FRAMES_Y4M: effectsFrames },
    ),
  );
  await checks.run(
    "native-frames-pipelined-sync",
    async () => {
      // Without the video's own clip, the video is read only through the composition source.
      const complexProject = JSON.parse(
        await readFile(complexProjectPath, "utf8"),
      );
      const nestedProject = structuredClone(complexProject);
      for (const track of nestedProject.timeline.tracks) {
        track.clips = track.clips.filter((clip) => clip.id !== "video-clip");
        track.transitions = (track.transitions ?? []).filter(
          (transition) =>
            transition.from_clip !== "video-clip" &&
            transition.to_clip !== "video-clip",
        );
      }
      const nestedProjectPath = join(scratch, "nested-project.json");
      await writeFile(nestedProjectPath, JSON.stringify(nestedProject));
      for (const [name, project, prebuiltPipelined] of [
        ["complex", complexProjectPath, complexFrames],
        ["nested", nestedProjectPath, null],
      ]) {
        const frames = {};
        for (const [mode, pipeline] of [
          ["pipelined", "on"],
          ["synchronous", "off"],
        ]) {
          if (mode === "pipelined" && prebuiltPipelined !== null) {
            frames[mode] = prebuiltPipelined;
            continue;
          }
          frames[mode] = join(scratch, `${name}-${mode}.y4m`);
          await run(
            executable,
            [
              "export",
              "--project",
              project,
              ...Object.entries(complexAssets).flatMap(([id, path]) => [
                "--asset",
                `${id}=${path}`,
              ]),
              "--out",
              join(scratch, `${name}-${mode}.mp4`),
              "--video-codec",
              "mpeg4-part2",
              ...PINNED_RATE_ARGUMENTS,
              "--no-audio",
            ],
            {
              ALPHA2_EXPORT_FRAMES_Y4M: frames[mode],
              ALPHA2_EXPORT_PIPELINE: pipeline,
            },
          );
        }
        assert.deepEqual(
          await readFile(frames.synchronous),
          await readFile(frames.pipelined),
          `${name}: pipelined and synchronous frames must be identical`,
        );
      }
      console.log(
        "verified identical pipelined/synchronous frames for the complex project and media read only through a composition source",
      );
    },
    ["native-frames-complex"],
  );
  const hdrFrames = join(scratch, "hdr.y4m");
  await checks.run("native-frames-hdr", () =>
    run(
      executable,
      [
        "export",
        "--project",
        hdrProjectPath,
        ...Object.entries(hdrAssets).flatMap(([id, path]) => [
          "--asset",
          `${id}=${path}`,
        ]),
        "--out",
        join(scratch, "hdr.mp4"),
        "--video-codec",
        "mpeg4-part2",
        ...PINNED_RATE_ARGUMENTS,
        "--no-audio",
      ],
      { ALPHA2_EXPORT_FRAMES_Y4M: hdrFrames },
    ),
  );
  const orientationFrames = join(scratch, "orientation.y4m");
  await checks.run("native-frames-orientation", () =>
    run(
      executable,
      [
        "export",
        "--project",
        orientationProjectPath,
        ...Object.entries(orientationAssets).flatMap(([id, path]) => [
          "--asset",
          `${id}=${path}`,
        ]),
        "--out",
        join(scratch, "orientation.mp4"),
        "--video-codec",
        "mpeg4-part2",
        ...PINNED_RATE_ARGUMENTS,
        "--no-audio",
        // The browser decodes these in software; so does this, on any GPU.
        "--video-decode",
        "software",
      ],
      { ALPHA2_EXPORT_FRAMES_Y4M: orientationFrames },
    ),
  );
  const extensionFrames = join(scratch, "extensions.y4m");
  await checks.run("native-frames-extensions", () =>
    run(
      executable,
      [
        "export",
        "--project",
        extensionsProjectPath,
        ...extensionsArguments,
        "--out",
        join(scratch, "extensions.mp4"),
        "--video-codec",
        "mpeg4-part2",
        ...PINNED_RATE_ARGUMENTS,
        "--no-audio",
      ],
      { ALPHA2_EXPORT_FRAMES_Y4M: extensionFrames },
    ),
  );
  return {
    nativeFrame,
    complexFrames,
    shapesFrames,
    layoutFrames,
    effectsFrames,
    hdrFrames,
    orientationFrames,
    extensionFrames,
  };
}
