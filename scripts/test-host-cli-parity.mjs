// Usage: node scripts/test-host-cli-parity.mjs [--browser <name>] [--release] [--skip-build]

import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { browserForRun, openBrowserSession } from "./lib/browser-page.mjs";
import { probeRun } from "./lib/browser-probe.mjs";
import { reportSkippedBrowser } from "./lib/chrome-cdp.mjs";
import { browserChecks } from "./lib/host-cli-parity/browser-checks.mjs";
import { openParityServer } from "./lib/host-cli-parity/browser-server.mjs";
import { projectPath } from "./lib/host-cli-parity/fixtures.mjs";
import { nativeFrames } from "./lib/host-cli-parity/native-frames.mjs";
import { nativeOutputChecks } from "./lib/host-cli-parity/native-outputs.mjs";
import { parityChecks } from "./lib/host-cli-parity/processes.mjs";
import { pythonClientCheck } from "./lib/host-cli-parity/python-client.mjs";

async function main() {
  const argv = process.argv.slice(2);
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--release" || arg === "--skip-build") continue;
    if (arg === "--browser") {
      index += 1;
      continue;
    }
    if (arg.startsWith("--browser=")) continue;
    throw new Error(`unknown argument ${JSON.stringify(arg)}`);
  }
  const browser = browserForRun({ argv });
  const parityServer = browser === null ? null : await openParityServer();
  let session = null;
  const scratch = await mkdtemp(join(tmpdir(), "alpha2-host-parity-"));
  const project = JSON.parse(await readFile(projectPath, "utf8"));
  const checks = parityChecks();
  let pythonChecked;
  try {
    if (browser !== null && parityServer !== null) {
      try {
        session = await openBrowserSession(browser);
      } catch (error) {
        process.stdout.write(
          `FAIL browser could not start: ${error.message}\n`,
        );
        throw error;
      }
      await probeRun("host-parity", browser, {
        engineModule: "/packages/js/alpha2/wasm/alpha2_wasm.js",
        session,
        url: parityServer.probeUrl,
      });
    }
    const cliOutput = await nativeOutputChecks(checks, scratch, project);
    pythonChecked = await pythonClientCheck(checks, scratch, cliOutput);
    const frames = await nativeFrames(checks, scratch, cliOutput);
    if (browser !== null && parityServer !== null && session !== null) {
      await browserChecks(checks, browser, frames, {
        session,
        server: parityServer,
      });
    }
  } finally {
    await session?.close();
    await parityServer?.close();
    await rm(scratch, { recursive: true, force: true });
  }
  if (!pythonChecked)
    process.stderr.write(
      "skipped the Python client's parity: no Python imports alpha2; build packages/python/alpha2 with maturin, or set ALPHA2_PARITY_PYTHON\n",
    );
  if (browser === null)
    reportSkippedBrowser(
      "browser parity (golden, complex, shapes, effects, HDR, extensions, orientation, sink); only the native checks ran",
      "host-cli-parity",
    );
  if (checks.failed.length > 0) {
    process.stderr.write(`failed parity cases: ${checks.failed.join(", ")}\n`);
    process.exitCode = 1;
  }
}

await main();
