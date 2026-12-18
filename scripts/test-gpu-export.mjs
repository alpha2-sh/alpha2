#!/usr/bin/env node

// GPU-resident export and cancellation with a release host (skips as `gpu-resident`).
// `--expect-unavailable` checks a machine without the path. Cases are in scripts/lib/gpu-export/.

import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { required } from "./lib/capabilities.mjs";
import { executable } from "./lib/cargo-target.mjs";
import { runAvailable } from "./lib/gpu-export/available.mjs";
import { createHarness, elapsedSince } from "./lib/gpu-export/harness.mjs";
import { parseShard } from "./lib/gpu-export/shard.mjs";
import { runUnavailable } from "./lib/gpu-export/unavailable.mjs";

const started = performance.now();
const scratch = mkdtempSync(join(tmpdir(), "alpha2-gpu-export-"));
let harness = null;
let preconditionFailed = false;

try {
  harness = createHarness(parseArgs(process.argv.slice(2)), scratch);
  if (harness.options.expectUnavailable) await runUnavailable(harness);
  else await runAvailable(harness);
} catch (error) {
  process.stdout.write(`FAIL ${error.message}${elapsedSince(started)}\n`);
  preconditionFailed = true;
} finally {
  rmSync(scratch, { recursive: true, force: true });
}

process.exit(!preconditionFailed && (harness?.failures ?? 0) === 0 ? 0 : 1);

/**
 * @param {string[]} argv
 * @returns {{ host: string, repeats: number, standaloneCancels: number,
 *   shard: { index: number, count: number } | null, skipBuild: boolean,
 *   expectUnavailable: boolean }}
 */
function parseArgs(argv) {
  /** @type {{ host: string | null, repeats: number, standaloneCancels: number,
   *   shard: { index: number, count: number } | null, skipBuild: boolean,
   *   expectUnavailable: boolean }} */
  const parsed = {
    host: null,
    repeats: 20,
    standaloneCancels: 4,
    shard: null,
    skipBuild: false,
    expectUnavailable: false,
  };
  const count = (flag, value) => {
    const number = Number(value);
    if (!/^\d+$/.test(value ?? "")) {
      throw new Error(
        `${flag} takes a whole number, got ${value ?? "nothing"}`,
      );
    }
    return number;
  };
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    if (flag === "--host") parsed.host = resolve(argv[(index += 1)]);
    else if (flag === "--repeats")
      parsed.repeats = count(flag, argv[(index += 1)]);
    else if (flag === "--standalone-cancels")
      parsed.standaloneCancels = count(flag, argv[(index += 1)]);
    else if (flag === "--shard") parsed.shard = parseShard(argv[(index += 1)]);
    else if (flag === "--skip-build") parsed.skipBuild = true;
    else if (flag === "--expect-unavailable") parsed.expectUnavailable = true;
    else throw new Error(`unknown argument ${flag}`);
  }
  if (parsed.expectUnavailable && required("gpu-resident")) {
    throw new Error(
      "--expect-unavailable asserts there is no GPU-resident path, and ALPHA2_REQUIRE names " +
        "gpu-resident, that there is one: pass one of them",
    );
  }
  if (parsed.expectUnavailable && parsed.shard !== null) {
    throw new Error("--shard splits the checks of a host that has the path");
  }
  const given = parsed.host ?? process.env.ALPHA2_HOST_BINARY;
  if (given === undefined && !parsed.skipBuild) {
    const build = spawnSync(
      "cargo",
      ["build", "--release", "-p", "alpha2-host", "--features", "test-hooks"],
      { stdio: ["ignore", "inherit", "inherit"] },
    );
    if (build.status !== 0) {
      throw new Error(
        `cargo build --release -p alpha2-host --features test-hooks exited ${build.status ?? build.error ?? build.signal}`,
      );
    }
  }
  const host = resolve(given ?? executable("alpha2-host", "release"));
  if (!existsSync(host)) {
    throw new Error(
      `${host} does not exist. Run \`cargo build --release -p alpha2-host --features test-hooks\` first, ` +
        "or pass --host.",
    );
  }
  return { ...parsed, host };
}
