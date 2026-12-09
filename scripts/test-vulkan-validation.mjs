#!/usr/bin/env node

// Runs hardware-decoded GPU-resident exports and `alpha2 probe-hwdecode` behind the Khronos layer
// with synchronization validation; fails on any hazard or unknown message.
//
// Needs a 1.4 layer (1.3.x crashes FFmpeg's video sessions) on VK_LAYER_PATH and LD_LIBRARY_PATH.
// One log file per export, since the layer truncates the file it opens.

import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { parseShard, inShard } from "./lib/gpu-export/shard.mjs";
import { readFrames, encodeFrame } from "./lib/host-frames.mjs";
import { harnessTiming } from "./lib/test-report.mjs";
import {
  checkValidationLog,
  DECODE_KNOWN,
  findValidationLayer,
  KNOWN,
} from "./lib/vulkan-validation-log.mjs";

const root = resolve(import.meta.dirname, "..");
const host =
  process.env.ALPHA2_HOST_BINARY ?? join(root, "target/release/alpha2-host");
const native =
  process.env.ALPHA2_NATIVE_BINARY ?? join(root, "target/release/alpha2");
// Exports run many times slower behind the layer.
const TIMEOUT_MS = Number(process.env.ALPHA2_GPU_EXPORT_TIMEOUT_MS ?? 600_000);

const CASES = [
  {
    name: "h264-hardware",
    fixture: "h264-long-gop.mp4",
    decode: "hardware-required",
  },
  // H.264 High 10 exercises first-frame hardware failure, software fallback and decoder teardown
  // before device destruction.
  { name: "h264-high10-fallback", fixture: "h264-high10.mp4", decode: "auto" },
  // At the output's size and color, decoder surfaces go straight to the encoder with no graph.
  {
    name: "h264-yuv-transcode",
    fixture: "h264-bt709-transcode.mp4",
    decode: "hardware-required",
    size: [256, 144],
    // A range ending mid-frame would show the background in its last frame.
    ticks: 60_000,
    transcode: "yuv-repack",
  },
  {
    name: "hevc-main10-hardware",
    fixture: "hevc-main10-padded.mp4",
    decode: "hardware-required",
  },
];

// Leftovers from several exports on one device add up and show at vkDestroyDevice.
const SERVES = [
  { name: "serve-h264-hardware", fixture: "h264-long-gop.mp4", exports: 3 },
];

// The decode probe encodes nothing, so encoder messages fail it. hevc-main10-padded.mp4 exercises
// P010 views.
const PROBES = [
  { name: "probe-h264", fixture: "h264-long-gop.mp4", frames: 8 },
  { name: "probe-hevc-main10", fixture: "hevc-main10-padded.mp4", frames: 8 },
];

let itemStarted = performance.now();
const options = parseArgs(process.argv.slice(2));
const layer = findValidationLayer(process.env.VK_LAYER_PATH);
if (layer.problem !== undefined) {
  emit(`FAIL ${layer.problem}\n`);
  process.exit(1);
}
if (!options.skipBuild) {
  for (const [given, args] of /** @type {[string | undefined, string[]][]} */ ([
    [process.env.ALPHA2_HOST_BINARY, ["-p", "alpha2-host"]],
    [
      process.env.ALPHA2_NATIVE_BINARY,
      ["-p", "alpha2-native", "--features", "hwdecode"],
    ],
  ])) {
    if (given !== undefined) continue;
    const build = spawnSync("cargo", ["build", "--release", ...args], {
      stdio: ["ignore", "inherit", "inherit"],
    });
    if (build.status !== 0) {
      emit(
        `FAIL cargo build --release ${args.join(" ")} exited ${build.status ?? build.error ?? build.signal}\n`,
      );
      process.exit(1);
    }
  }
}
if (!existsSync(host)) {
  emit(`FAIL no host at ${host}; run cargo build --release -p alpha2-host\n`);
  process.exit(1);
}
if (!existsSync(native)) {
  emit(
    `FAIL no alpha2 CLI at ${native}; run cargo build --release -p alpha2-native --features hwdecode\n`,
  );
  process.exit(1);
}

const scratch = mkdtempSync(join(tmpdir(), "alpha2-vulkan-validation-"));
const logs =
  process.env.ALPHA2_VALIDATION_LOGS ?? join(root, "target/vulkan-validation");
mkdirSync(logs, { recursive: true });
let failures = 0;
let adapter;
const items = [
  ...CASES.map((testCase) => () => {
    const report = run(testCase);
    adapter ??= report?.adapter;
    return report !== null;
  }),
  ...SERVES.map((testCase) => () => serve(testCase)),
  ...PROBES.map((testCase) => () => probe(testCase, adapter)),
];
try {
  for (const item of inShard(items, options.shard)) {
    itemStarted = performance.now();
    failures += item() ? 0 : 1;
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
process.exit(failures === 0 ? 0 : 1);

function parseArgs(argv) {
  /** @type {{ shard: { index: number, count: number } | null, skipBuild: boolean }} */
  const parsed = { shard: null, skipBuild: false };
  try {
    for (let index = 0; index < argv.length; index += 1) {
      const flag = argv[index];
      if (flag === "--shard") parsed.shard = parseShard(argv[(index += 1)]);
      else if (flag === "--skip-build") parsed.skipBuild = true;
      else throw new Error(`unknown argument ${flag}`);
    }
  } catch (error) {
    emit(`FAIL ${error.message}\n`);
    process.exit(1);
  }
  return parsed;
}

function emit(text) {
  const at = text.indexOf("\n");
  const suffix = harnessTiming(performance.now() - itemStarted);
  process.stdout.write(
    at < 0
      ? `${text}${suffix}\n`
      : `${text.slice(0, at)}${suffix}${text.slice(at)}`,
  );
}

function layerEnvironment(log) {
  return {
    ...process.env,
    VK_INSTANCE_LAYERS: "VK_LAYER_KHRONOS_validation",
    VK_KHRONOS_VALIDATION_VALIDATE_SYNC: "true",
    VK_KHRONOS_VALIDATION_DEBUG_ACTION: "VK_DBG_LAYER_ACTION_LOG_MSG",
    VK_KHRONOS_VALIDATION_LOG_FILENAME: log,
    VK_KHRONOS_VALIDATION_DUPLICATE_MESSAGE_LIMIT: "1000",
  };
}

function judge(log, known) {
  const { problems, counts } = checkValidationLog(
    existsSync(log) ? readFileSync(log, "utf8") : null,
    known,
  );
  const summary = [...counts]
    .sort((a, b) => b[1] - a[1])
    .map(([id, count]) => `${count} ${id}`)
    .join(", ");
  return { problems, summary: summary || "none" };
}

function probe({ name, fixture, frames }, adapter) {
  const log = join(logs, `${name}.log`);
  rmSync(log, { force: true });
  const result = spawnSync(
    native,
    ["probe-hwdecode", join(root, "tests/corpus", fixture), String(frames)],
    {
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
      timeout: TIMEOUT_MS,
      killSignal: "SIGKILL",
      env: layerEnvironment(log),
    },
  );
  if (
    /** @type {NodeJS.ErrnoException | undefined} */ (result.error)?.code ===
    "ETIMEDOUT"
  ) {
    emit(
      `FAIL ${name}: the probe did not finish within ${TIMEOUT_MS / 1000} s and was killed\n`,
    );
    return false;
  }
  if (result.status !== 0) {
    emit(
      `FAIL ${name}: probe-hwdecode exited ${result.status ?? result.signal}\n${result.stderr.slice(-2000)}\n`,
    );
    return false;
  }
  const submissions = /interop_submissions: (\d+)/.exec(result.stdout)?.[1];
  if (!(Number(submissions) > 0)) {
    emit(
      `FAIL ${name}: the probe submitted nothing\n${result.stdout.slice(-2000)}\n`,
    );
    return false;
  }
  const { problems, summary } = judge(log, DECODE_KNOWN);
  if (problems.length !== 0) {
    emit(`FAIL ${name}: ${problems.join("; ")} (log ${log})\n`);
    return false;
  }
  emit(
    `ok ${name} (${submissions} submissions on ${adapter ?? "the host's adapter"}; known: ${summary})\n`,
  );
  return true;
}

function exportProject(size, ticks) {
  const project = JSON.parse(
    readFileSync(
      join(root, "tests/cases/host-video-export-project.json"),
      "utf8",
    ),
  );
  [project.settings.width, project.settings.height] = size;
  for (const track of project.timeline.tracks)
    for (const clip of track.clips) {
      clip.timeline_range.end = ticks;
      clip.source_range.end = ticks;
    }
  return project;
}

function serve({ name, fixture, exports }) {
  const ticks = 30_000;
  const project = exportProject([640, 360], ticks);
  const requests = Array.from({ length: exports }, (_, index) =>
    encodeFrame({
      operation: "export",
      requestId: `${name}-${index}`,
      project,
      assets: { "video-source": join(root, "tests/corpus", fixture) },
      startTicks: 0,
      endTicks: ticks,
      frameRate: {
        num: project.settings.frame_rate?.num ?? 30,
        den: project.settings.frame_rate?.den ?? 1,
      },
      includeAudio: false,
      videoCodec: "h264",
      output: join(scratch, `${name}-${index}.mp4`),
    }),
  );
  const log = join(logs, `${name}.log`);
  rmSync(log, { force: true });
  const result = spawnSync(host, ["serve"], {
    input: Buffer.concat(requests),
    maxBuffer: 64 * 1024 * 1024,
    timeout: TIMEOUT_MS * exports,
    killSignal: "SIGKILL",
    env: { ...layerEnvironment(log), ALPHA2_VIDEO_DECODE: "hardware-required" },
  });
  const stderr = result.stderr?.toString("utf8") ?? "";
  if (
    /** @type {NodeJS.ErrnoException | undefined} */ (result.error)?.code ===
    "ETIMEDOUT"
  ) {
    emit(
      `FAIL ${name}: serve did not finish within ${(TIMEOUT_MS * exports) / 1000} s and was killed\n${stderr.slice(-2000)}\n`,
    );
    return false;
  }
  if (result.status !== 0) {
    emit(
      `FAIL ${name}: serve exited ${result.status ?? result.signal}\n${stderr.slice(-2000)}\n`,
    );
    return false;
  }
  const answers = readFrames(result.stdout)
    .messages.map(({ header }) => header)
    .filter((message) => "ok" in message);
  const resident = answers.filter(
    (answer) =>
      answer.ok === true && answer.result?.videoPipeline === "gpu-resident",
  );
  if (answers.length !== exports || resident.length !== exports) {
    emit(
      `FAIL ${name}: ${resident.length} of ${exports} exports took the GPU-resident path (${answers.length} answers)\n${JSON.stringify(answers).slice(-2000)}\n`,
    );
    return false;
  }
  const { problems, summary } = judge(log, KNOWN);
  if (problems.length !== 0) {
    emit(`FAIL ${name}: ${problems.join("; ")} (log ${log})\n`);
    return false;
  }
  emit(`ok ${name} (${exports} exports in one process; known: ${summary})\n`);
  return true;
}

/**
 * @param {{ name: string, fixture: string, decode: string, size?: number[], ticks?: number,
 *   transcode?: string | null }} testCase
 */
function run({
  name,
  fixture,
  decode,
  size = [640, 360],
  ticks = 30_000,
  transcode = null,
}) {
  const project = exportProject(size, ticks);
  const projectPath = join(scratch, `${name}.json`);
  writeFileSync(projectPath, JSON.stringify(project));
  const log = join(logs, `${name}.log`);
  rmSync(log, { force: true });
  const result = spawnSync(
    host,
    [
      "export",
      "--project",
      projectPath,
      "--asset",
      `video-source=${join(root, "tests/corpus", fixture)}`,
      "--out",
      join(scratch, `${name}.mp4`),
      "--no-audio",
      "--video-codec",
      "h264",
      "--video-decode",
      decode,
    ],
    {
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
      timeout: TIMEOUT_MS,
      killSignal: "SIGKILL",
      env: layerEnvironment(log),
    },
  );
  if (
    /** @type {NodeJS.ErrnoException | undefined} */ (result.error)?.code ===
    "ETIMEDOUT"
  ) {
    emit(
      `FAIL ${name}: the export did not finish within ${TIMEOUT_MS / 1000} s and was killed\n${(result.stderr ?? "").slice(-2000)}\n`,
    );
    return null;
  }
  if (result.status !== 0) {
    emit(
      `FAIL ${name}: export exited ${result.status ?? result.signal}\n${result.stderr.slice(-2000)}\n`,
    );
    return null;
  }
  const line = result.stdout.split("\n").find((text) => text.startsWith("{"));
  const report = JSON.parse(line ?? "{}").result ?? {};
  if (report.videoPipeline !== "gpu-resident") {
    emit(
      `FAIL ${name}: the export took ${report.videoPipeline}, not the GPU-resident path\n`,
    );
    return null;
  }
  if (report.videoTranscode !== transcode) {
    emit(
      `FAIL ${name}: videoTranscode is ${report.videoTranscode}, not ${transcode} (${report.yuvTranscodeIneligible})\n`,
    );
    return null;
  }
  const { problems, summary } = judge(log, KNOWN);
  if (problems.length !== 0) {
    emit(`FAIL ${name}: ${problems.join("; ")} (log ${log})\n`);
    return null;
  }
  emit(
    `ok ${name} (${report.performance?.hardwareDecodedFrames ?? 0} hardware frames; known: ${summary})\n`,
  );
  return report;
}
