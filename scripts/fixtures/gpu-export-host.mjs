#!/usr/bin/env node
// A protocol-only host for the GPU export harness's tests; GPU_EXPORT_FIXTURE picks the scenario.
import { createHash } from "node:crypto";
import { appendFileSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { deflateRawSync } from "node:zlib";

import { encodeFrame, frameReader, HOST_MAGIC } from "../lib/host-frames.mjs";

const scenario = process.env.GPU_EXPORT_FIXTURE ?? "clean";
const cancelAt = process.env.ALPHA2_EXPORT_CANCEL_AT_FRAME;
const hang = () => setInterval(() => {}, 1 << 30);
const reason = "Fixture Adapter reports no D3D12 video encoder for h264";
const unavailable = scenario.startsWith("unavailable");
if (process.env.GPU_EXPORT_FIXTURE_LOG !== undefined) {
  appendFileSync(
    process.env.GPU_EXPORT_FIXTURE_LOG,
    `${process.argv[2]}${cancelAt === undefined ? "" : " cancel"}\n`,
  );
}

const clean = [
  "alpha2-host export: frames 10/100",
  "alpha2 native export: 12 parked decoder surfaces released",
  "alpha2-host: native export was cancelled at frame 12",
];
const cancelLines = {
  clean,
  // Teardown diagnostics, exiting 1 like a clean cancel.
  "decode-left-running": [
    clean[0],
    clean[1],
    "alpha2 native decode worker left running: a decode shard is stuck in the decoder",
    clean[2],
  ],
  "encode-panicked": [
    clean[0],
    "thread 'alpha2-encode' panicked at crates/host/src/encode.rs:1:1:",
    "alpha2 native encode worker panicked during cleanup",
    clean[1],
    clean[2],
  ],
  "cleanup-failed": [
    clean[0],
    "alpha2 native export cleanup failed: the muxer could not abort",
    clean[1],
    clean[2],
  ],
  "unknown-parked": [
    clean[0],
    "alpha2 native export: unknown parked decoder surfaces released",
    clean[2],
  ],
  crash: clean,
  hang: [clean[0]],
}[scenario];

function crash() {
  // Windows has no SIGSEGV; a crash exits with STATUS_ACCESS_VIOLATION.
  if (process.platform === "win32") process.exit(0xc0000005);
  process.kill(process.pid, "SIGSEGV");
}

function capabilities() {
  return {
    capabilities: {
      encode: {
        gpuOutputPath: unavailable
          ? { available: false, reason }
          : { available: true, encoder: "h264_fixture", videoCodec: "h264" },
        video: [{ id: "h264" }],
      },
    },
  };
}

function writeRenderCacheFrame(directory, width, height) {
  const planes = Buffer.alloc(
    width * height + 2 * Math.ceil(width / 2) * Math.ceil(height / 2),
    128,
  );
  const header = Buffer.alloc(64);
  header.write("A2RC", 0, "latin1");
  header.writeUInt32LE(3, 4);
  header.writeUInt32LE(width, 8);
  header.writeUInt32LE(height, 12);
  header.writeBigUInt64LE(BigInt(planes.length), 24);
  createHash("sha256").update(planes).digest().copy(header, 32);
  mkdirSync(join(directory, "fixture"), { recursive: true });
  writeFileSync(
    join(directory, "fixture", "0.frame"),
    Buffer.concat([header, deflateRawSync(planes)]),
  );
}

function serve() {
  if (scenario === "hang-capabilities") return hang();
  process.stdout.write(
    Buffer.concat([
      HOST_MAGIC,
      encodeFrame({ type: "state", state: "ready", reason: "started" }),
    ]),
  );
  const answer = (message) => process.stdout.write(encodeFrame(message));
  const running = new Map();
  const reader = frameReader(
    (request) => {
      const { requestId } = request;
      if (request.operation === "capabilities") {
        answer({ requestId, ok: true, result: capabilities() });
      } else if (request.operation === "cancel") {
        const target = running.get(request.target);
        answer({
          requestId,
          ok: true,
          result: { state: target === undefined ? "unknown" : "running" },
        });
        if (target !== undefined) {
          running.delete(request.target);
          answer({
            requestId: request.target,
            ok: false,
            error: { code: "CANCELLED", message: "the export was cancelled" },
          });
        }
      } else if (unavailable) {
        if (scenario === "unavailable-broken")
          writeFileSync(request.output, "fixture");
        answer({
          requestId,
          ok: false,
          error: {
            code: "GPU_OUTPUT_UNAVAILABLE",
            message: `GPU-resident output is required but unavailable: ${reason}`,
          },
        });
      } else if (cancelAt !== undefined) {
        process.stderr.write(`${cancelLines.join("\n")}\n`);
        if (scenario === "crash") crash();
        else if (scenario === "hang") hang();
        else
          answer({
            requestId,
            ok: false,
            error: {
              code: "CANCELLED",
              message: "native export was cancelled at frame 12",
            },
          });
      } else if (request.endTicks > 10 * 120_000) {
        running.set(requestId, request);
        answer({ type: "progress", requestId, completed: 1, total: 100 });
      } else {
        writeFileSync(request.output, "fixture");
        if (request.renderCache)
          writeRenderCacheFrame(
            request.renderCache.directory,
            request.project.settings.width,
            request.project.settings.height,
          );
        answer({
          requestId,
          ok: true,
          result: {
            videoPipeline:
              request.inputPolicy === "cpu-readback"
                ? "readback"
                : "gpu-resident",
            renderCache: request.renderCache ? { writes: 1 } : null,
          },
        });
      }
    },
    { magic: false },
  );
  process.stdin.on("data", (chunk) => reader.push(chunk));
}

function exportOnce() {
  const args = process.argv.slice(2);
  const output = args[args.indexOf("--out") + 1];
  const encoderIndex = args.indexOf("--video-encoder");
  const requestedEncoder = encoderIndex >= 0 ? args[encoderIndex + 1] : null;
  if (unavailable) {
    writeFileSync(output, "fixture");
    console.log(
      JSON.stringify({
        ok: true,
        result: {
          videoPipeline: "readback",
          performance: { videoPipeline: "readback" },
          gpuOutputPathUnavailable: scenario === "unavailable" ? reason : null,
          frames: 100,
        },
      }),
    );
  } else if (cancelAt === undefined) {
    writeFileSync(output, "fixture");
    const readback = process.env.ALPHA2_GPU_ENCODE === "0";
    console.log(
      JSON.stringify({
        ok: true,
        result: {
          videoPipeline: readback ? "readback" : "gpu-resident",
          videoEncoder: readback
            ? (requestedEncoder ?? "h264_nvenc")
            : "h264_fixture",
          videoEncoderHardware: readback,
          fps: 100,
        },
      }),
    );
  } else {
    process.stderr.write(`${cancelLines.join("\n")}\n`);
    if (scenario === "crash") crash();
    else if (scenario === "hang") hang();
    else process.exitCode = 1;
  }
}

if (process.argv[2] === "serve") serve();
else exportOnce();
