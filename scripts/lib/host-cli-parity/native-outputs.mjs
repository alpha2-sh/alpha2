// Native checks on encoded files: pipelined vs synchronous exports, decoder cursors, `serve` vs the
// one-shot CLI, and quality-level resolution.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

import { frameReader, encodeFrame } from "../host-frames.mjs";
import {
  assetPath,
  audioAssetPath,
  audioProjectPath,
  executable,
  extensionsArguments,
  extensionsProjectPath,
  PINNED_RATE,
  PINNED_RATE_ARGUMENTS,
  projectPath,
  root,
  sharedSourceAssetPath,
  sharedSourceProjectPath,
} from "./fixtures.mjs";
import { packagedWasm, run, runJson } from "./processes.mjs";

async function overlappingProviderChecks(scratch) {
  const project = JSON.parse(await readFile(extensionsProjectPath, "utf8"));
  const overlay = (id, source, x, y) => ({
    id,
    source_id: source,
    timeline_range: { start: 0, end: 48_000 },
    source_range: { start: 0, end: 48_000 },
    visual: {
      position: { mode: "constant", value: { x, y } },
      anchor: { x: 0.5, y: 0.5 },
      scale: { mode: "constant", value: { x: 0.5, y: 0.5 } },
      rotation_degrees: { mode: "constant", value: 0 },
      opacity: { mode: "constant", value: 1 },
    },
  });
  project.timeline.tracks.push(
    ...[
      overlay("over-gif", "gif", 0.25, 0.75),
      overlay("over-apng", "apng", 0.75, 0.75),
      overlay("over-seq", "seq", 0.25, 0.25),
    ].map((clip) => ({
      id: `track-${clip.id}`,
      name: clip.id,
      kind: "video",
      clips: [clip],
    })),
  );
  const projectFile = join(scratch, "overlapping-providers.json");
  await writeFile(projectFile, JSON.stringify(project));
  const exportArguments = (output) => [
    "export",
    "--project",
    projectFile,
    ...extensionsArguments,
    "--out",
    output,
    "--video-codec",
    "mpeg4-part2",
    ...PINNED_RATE_ARGUMENTS,
    "--no-audio",
  ];
  const synchronousOutput = join(scratch, "overlapping-synchronous.mp4");
  await run(executable, exportArguments(synchronousOutput), {
    ALPHA2_EXPORT_PIPELINE: "off",
  });
  const synchronous = await readFile(synchronousOutput);
  const shards = [];
  for (const concurrency of [1, 2, 4]) {
    const output = join(scratch, `overlapping-concurrency-${concurrency}.mp4`);
    const { result } = await runJson(executable, exportArguments(output), {
      ALPHA2_DECODE_CONCURRENCY: String(concurrency),
    });
    assert.equal(result.performance.decodeReadPeak, 4);
    shards.push(result.performance.decodeConcurrency);
    assert.deepEqual(
      await readFile(output),
      synchronous,
      `provider decode shards at concurrency ${concurrency} must preserve output bytes`,
    );
  }
  console.log(
    `verified overlapping provider sources on ${shards.join("/")} decode shards`,
  );
}

function servedExport(request) {
  const child = spawn(executable, ["serve"], {
    cwd: root,
    stdio: ["pipe", "pipe", "inherit"],
  });
  const response = new Promise((resolveResponse, reject) => {
    const reader = frameReader((message) => {
      if (message.type === "progress") return;
      if (message.requestId !== "parity-serve") return;
      if (message.ok) resolveResponse(message.result);
      else reject(new Error(`${message.error.code}: ${message.error.message}`));
    });
    child.stdout.on("data", (chunk) => reader.push(chunk));
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code !== 0) reject(new Error(`alpha2-host serve exited ${code}`));
    });
  });
  child.stdin.end(
    encodeFrame({
      operation: "export",
      requestId: "parity-serve",
      ...request,
    }),
  );
  return response;
}

async function audioOnlyChecks(scratch) {
  const audioProject = JSON.parse(await readFile(audioProjectPath, "utf8"));
  const assets = {
    "image-source": assetPath,
    "audio-source": audioAssetPath,
  };
  const outputs = (name) => ({
    mix: join(scratch, `${name}-mix.wav`),
    stem: join(scratch, `${name}-stem.wav`),
    encoded: join(scratch, `${name}-stem.m4a`),
  });
  const cli = outputs("cli");
  const cliResult = await runJson(
    executable,
    [
      "export",
      "--project",
      audioProjectPath,
      ...Object.entries(assets).flatMap(([id, path]) => [
        "--asset",
        `${id}=${path}`,
      ]),
      "--no-video",
      "--audio-codec",
      "pcm-s24",
      "--out",
      cli.mix,
      "--stem",
      `track:audio=${cli.stem}`,
      "--stem",
      `track:audio:pre=${cli.encoded}`,
    ],
    { ALPHA2_RENDERER: "gpu", ALPHA2_GPU_ADAPTER: "no-such-adapter" },
  );
  assert.equal(cliResult.result.renderer, null);
  assert.equal(cliResult.result.videoPipeline, null);
  assert.equal(cliResult.result.frames, 0);
  assert.equal(cliResult.result.audioCodec, "pcm-s24");
  assert.equal(cliResult.result.audioFrames, 19_200);
  const served = outputs("serve");
  const servedResult = await servedExport({
    project: audioProject,
    assets,
    startTicks: 0,
    endTicks: 48_000,
    frameRate: { num: 30, den: 1 },
    includeVideo: false,
    audioCodec: "pcm-s24",
    output: served.mix,
    stems: [
      { node: { track: "audio" }, output: served.stem },
      { node: { track: "audio" }, tap: "pre_fader", output: served.encoded },
    ],
  });
  assert.deepEqual(
    servedResult.stems.map((stem) => [stem.tap, stem.audioCodec]),
    [
      ["post_fader", "pcm-f32"],
      ["pre_fader", "aac"],
    ],
  );
  for (const name of ["mix", "stem", "encoded"])
    assert.deepEqual(
      await readFile(served[name]),
      await readFile(cli[name]),
      `serve and the one-shot CLI must write a byte-identical audio-only ${name}`,
    );
  console.log(
    "verified byte-identical --no-video/--stem and includeVideo: false/stems output, with no GPU adapter",
  );
}

/**
 * Returns the one-shot CLI's export, written by `native-pipelined-sync`.
 *
 * @param {import("./processes.mjs").ParityChecks} checks
 * @param {string} scratch
 * @param {any} project
 */
export async function nativeOutputChecks(checks, scratch, project) {
  const cliOutput = join(scratch, "cli.mp4");
  const synchronousOutput = join(scratch, "synchronous.mp4");
  const serveOutput = join(scratch, "serve.mp4");
  const sharedSourceOutput = join(scratch, "shared-source.mp4");
  const sharedSourceSynchronousOutput = join(
    scratch,
    "shared-source-synchronous.mp4",
  );
  const sharedSourceConcurrencyOutputs = new Map(
    [1, 2, 4].map((concurrency) => [
      concurrency,
      join(scratch, `shared-source-concurrency-${concurrency}.mp4`),
    ]),
  );
  await checks.run("native-pipelined-sync", async () => {
    await run(executable, [
      "export",
      "--project",
      projectPath,
      "--asset",
      `image-source=${assetPath}`,
      "--out",
      cliOutput,
      "--video-codec",
      "mpeg4-part2",
      ...PINNED_RATE_ARGUMENTS,
      "--no-audio",
    ]);
    await run(
      executable,
      [
        "export",
        "--project",
        projectPath,
        "--asset",
        `image-source=${assetPath}`,
        "--out",
        synchronousOutput,
        "--video-codec",
        "mpeg4-part2",
        ...PINNED_RATE_ARGUMENTS,
        "--no-audio",
      ],
      { ALPHA2_EXPORT_PIPELINE: "off" },
    );
    assert.deepEqual(
      await readFile(synchronousOutput),
      await readFile(cliOutput),
      "pipelined and synchronous exports must be byte-identical",
    );
    console.log("verified byte-identical pipelined/synchronous output");
  });

  await checks.run("native-shared-source-concurrency", async () => {
    const sharedSourceArguments = [
      "export",
      "--project",
      sharedSourceProjectPath,
      "--asset",
      `video-source=${sharedSourceAssetPath}`,
      "--video-codec",
      "mpeg4-part2",
      ...PINNED_RATE_ARGUMENTS,
      "--no-audio",
    ];
    await run(executable, [
      ...sharedSourceArguments,
      "--out",
      sharedSourceOutput,
    ]);
    await run(
      executable,
      [...sharedSourceArguments, "--out", sharedSourceSynchronousOutput],
      { ALPHA2_EXPORT_PIPELINE: "off" },
    );
    assert.deepEqual(
      await readFile(sharedSourceSynchronousOutput),
      await readFile(sharedSourceOutput),
      "shared-source clips must preserve pipeline/synchronous parity",
    );
    const synchronousSharedSource = await readFile(
      sharedSourceSynchronousOutput,
    );
    for (const [concurrency, output] of sharedSourceConcurrencyOutputs) {
      await run(executable, [...sharedSourceArguments, "--out", output], {
        ALPHA2_DECODE_CONCURRENCY: String(concurrency),
      });
      assert.deepEqual(
        await readFile(output),
        synchronousSharedSource,
        `decode concurrency ${concurrency} must preserve output bytes`,
      );
    }
    console.log("verified independent decoder cursors at concurrency 1/2/4");
  });

  await checks.run("native-overlapping-providers", () =>
    overlappingProviderChecks(scratch),
  );

  await checks.run(
    "native-serve-export",
    async () => {
      await servedExport({
        project,
        assets: { "image-source": assetPath },
        effects: [],
        startTicks: 0,
        endTicks: 5_000,
        frameRate: { num: 24, den: 1 },
        includeAudio: false,
        videoCodec: "mpeg4-part2",
        videoQuality: PINNED_RATE,
        audioCodec: "aac",
        output: serveOutput,
      });
      assert.deepEqual(
        await readFile(serveOutput),
        await readFile(cliOutput),
        "serve and one-shot CLI must produce byte-identical output",
      );
      console.log("verified byte-identical alpha2-host serve/export output");
    },
    ["native-pipelined-sync"],
  );

  await checks.run("native-audio-only", () => audioOnlyChecks(scratch));

  await checks.run("native-quality-level", async () => {
    // Naming the resolved rate back must reproduce the file byte for byte.
    const levelArguments = [
      "export",
      "--project",
      projectPath,
      "--asset",
      `image-source=${assetPath}`,
      "--video-codec",
      "mpeg4-part2",
      "--no-audio",
    ];
    const levelOutput = join(scratch, "level.mp4");
    const explicitOutput = join(scratch, "explicit.mp4");
    const levelResult = await runJson(executable, [
      ...levelArguments,
      "--video-quality",
      "medium",
      "--out",
      levelOutput,
    ]);
    const resolved = levelResult.result.videoRateControl;
    assert.ok(
      Number.isInteger(resolved?.bitrate) && resolved.bitrate > 0,
      `a level export must report its resolved rate: ${JSON.stringify(resolved)}`,
    );
    await run(executable, [
      ...levelArguments,
      "--video-quality",
      String(resolved.bitrate),
      ...(resolved.quantizer === null
        ? []
        : ["--video-quantizer", String(resolved.quantizer)]),
      "--out",
      explicitOutput,
    ]);
    assert.deepEqual(
      await readFile(explicitOutput),
      await readFile(levelOutput),
      "a level and the bitrate it resolves to must produce byte-identical output",
    );
    console.log(
      `verified level medium and its resolved ${resolved.bitrate} bps are byte-identical`,
    );

    // Both sinks call one function, so a disagreement here is two definitions, not rounding.
    const engine = await packagedWasm();
    const { width, height, frame_rate: frameRate } = project.settings;
    const browserResolved = JSON.parse(
      engine.resolveRateControl(
        "mpeg4-part2",
        width,
        height,
        frameRate.num,
        frameRate.den,
        "medium",
      ),
    );
    // Guards against silently measuring the env override instead of the level.
    assert.equal(
      resolved.source,
      "request",
      "the level must be what decided the rate, not ALPHA2_EXPORT_VIDEO_BITRATE",
    );
    assert.equal(resolved.level, "medium");
    const { bitrate, mode, quantizer } = resolved;
    assert.deepEqual(
      { bitrate, mode, quantizer },
      browserResolved,
      "native and browser sinks must resolve one level to one rate control",
    );
    console.log(
      `verified native and wasm resolve medium to ${JSON.stringify(resolved)}`,
    );
  });
  return cliOutput;
}
