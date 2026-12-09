#!/usr/bin/env node

// Browser-only wasm cases (scripts/lib/wasm-browser/); run `npm run build` first. `--browser
// edge|safari|firefox` overrides Chrome, `--case <name>` selects one case (perf cases run only
// this way), and `--serve[=port]` serves pages for manual runs.

import { spawnSync } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { join, resolve } from "node:path";

import { browserForRun, runBrowserPage } from "./lib/browser-page.mjs";
import { probeRun } from "./lib/browser-probe.mjs";
import { recordSkip, virtualMachineEncoderStall } from "./lib/capabilities.mjs";
import {
  runWithGpuProcessRerun,
  reportSkippedBrowser,
  skippedCasesSummary,
  fromThisMachine,
  servedFile,
} from "./lib/chrome-cdp.mjs";
import {
  cases,
  pageDrivers,
  caseLaunch,
  perfCases,
  videoImportCases,
} from "./lib/wasm-browser/cases.mjs";
import { IMPORTS, page } from "./lib/wasm-browser/page.mjs";
import { prepackedPlugin } from "./lib/prepacked-plugins.mjs";
import { harnessTiming } from "./lib/test-report.mjs";
import { runCases } from "./lib/wasm-browser/run-cases.mjs";

const root = resolve(import.meta.dirname, "..");
const args = process.argv.slice(2);
const only = args.includes("--case") ? args[args.indexOf("--case") + 1] : null;
const serveArgument = args.find((arg) => arg.startsWith("--serve"));
const servePort =
  serveArgument === undefined ? null : Number(serveArgument.split("=")[1] ?? 0);

const names =
  only === null
    ? Object.keys(cases)
    : [...Object.keys(cases), ...Object.keys(perfCases)].filter(
        (name) => name === only,
      );
if (names.length === 0) {
  process.stdout.write(`FAIL no case named ${only}\n`);
  process.exit(1);
}

let browser = null;
if (servePort === null) {
  try {
    browser = browserForRun({ argv: args });
  } catch (error) {
    process.stdout.write(`FAIL ${error.message}\n`);
    process.exit(1);
  }
  if (browser === null) {
    reportSkippedBrowser("the wasm browser checks", "wasm-browser");
    process.exit(0);
  }
}
if (!existsSync(join(root, "packages/js/alpha2/wasm/alpha2_wasm_bg.wasm"))) {
  process.stdout.write(
    "FAIL the packaged wasm is missing; run npm run build\n",
  );
  process.exit(1);
}

// Plugin cases load every plugin crate packed for the browser, wasm only, at the path it has
// under plugins/.
const BROWSER_FIXTURES = "/plugins/target/browser-fixtures/";
let prepackedRoot = null;
if (names.some((name) => name.startsWith("plugin-"))) {
  const metadata = spawnSync(
    "cargo",
    [
      "metadata",
      "--no-deps",
      "--format-version",
      "1",
      "--manifest-path",
      join(root, "plugins", "Cargo.toml"),
    ],
    { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );
  if (metadata.status !== 0) {
    process.stdout.write("FAIL cargo metadata of plugins/ failed\n");
    process.exit(1);
  }
  const nativeOnly = new Set(
    JSON.parse(metadata.stdout)
      .packages.filter(
        (crate) => crate.metadata?.["alpha2-plugin"]?.wasm === false,
      )
      .map((crate) => resolve(crate.manifest_path, "..")),
  );
  const browserPlugins = ["first-party", "fixtures"].flatMap((group) =>
    readdirSync(join(root, "plugins", group))
      .filter(
        (name) =>
          existsSync(join(root, "plugins", group, name, "descriptor.json")) &&
          !nativeOnly.has(join(root, "plugins", group, name)),
      )
      .map((name) => join(group, name)),
  );
  if (
    browserPlugins.every(
      (plugin) => prepackedPlugin(plugin, { native: false }) !== undefined,
    )
  )
    prepackedRoot = resolve(
      /** @type {string} */ (process.env.ALPHA2_PLUGINS_DIR),
    );
  for (const plugin of prepackedRoot === null ? browserPlugins : []) {
    const packed = spawnSync(
      "cargo",
      [
        "run",
        "--quiet",
        "--release",
        "--manifest-path",
        join(root, "plugins", "Cargo.toml"),
        "-p",
        "alpha2-plugin-pack",
        "--",
        join(root, "plugins", plugin),
        "--out",
        join(root, "plugins", "target", "browser-fixtures", plugin),
        "--no-native",
      ],
      { stdio: "inherit" },
    );
    if (packed.status !== 0) {
      process.stdout.write(`FAIL plugins/${plugin} did not pack\n`);
      process.exit(1);
    }
  }
}

const server = createServer(async (request, response) => {
  if (
    !fromThisMachine(
      request.headers.host,
      /** @type {import("node:net").AddressInfo} */ (server.address()).port,
    )
  ) {
    response.writeHead(403).end();
    return;
  }
  const url = new URL(request.url ?? "/", "http://localhost");
  response.setHeader("cross-origin-opener-policy", "same-origin");
  response.setHeader("cross-origin-embedder-policy", "require-corp");
  const name = url.pathname.slice(1);
  const body = Object.hasOwn(cases, name)
    ? cases[name]
    : Object.hasOwn(perfCases, name)
      ? perfCases[name]
      : undefined;
  if (body !== undefined) {
    response.setHeader("content-type", "text/html; charset=utf-8");
    response.end(page(body(), videoImportCases.has(name)));
    return;
  }
  const WORKER_MODULES = "/worker-modules";
  const workerModule = url.pathname.startsWith(`${WORKER_MODULES}/`);
  const path =
    prepackedRoot !== null && url.pathname.startsWith(BROWSER_FIXTURES)
      ? servedFile(
          prepackedRoot,
          url.pathname.slice(BROWSER_FIXTURES.length - 1),
        )
      : servedFile(
          root,
          workerModule
            ? url.pathname.slice(WORKER_MODULES.length)
            : url.pathname,
        );
  if (path === null) {
    response.writeHead(403).end();
    return;
  }
  try {
    let bytes = await readFile(path);
    if (workerModule && /\.m?js$/.test(path))
      bytes = Buffer.from(
        bytes
          .toString("utf8")
          .replace(
            /(\bfrom\s*|\bimport\s*\(\s*|\bimport\s+)(["'])([^"'./][^"']*)\2/g,
            (whole, keyword, quote, specifier) =>
              Object.hasOwn(IMPORTS, specifier)
                ? `${keyword}${quote}${WORKER_MODULES}${IMPORTS[specifier]}${quote}`
                : whole,
          ),
      );
    const type = {
      ".wasm": "application/wasm",
      ".js": "text/javascript",
      ".mjs": "text/javascript",
      ".json": "application/json",
      ".png": "image/png",
      ".mp4": "video/mp4",
      ".webm": "video/webm",
    }[path.slice(path.lastIndexOf("."))];
    response.setHeader("content-type", type ?? "application/octet-stream");
    const range = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range ?? "");
    if (range) {
      const first = Number(range[1]);
      const last = Math.min(Number(range[2]), bytes.length - 1);
      if (first > last) {
        response
          .writeHead(416, { "content-range": `bytes */${bytes.length}` })
          .end();
        return;
      }
      response.writeHead(206, {
        "content-range": `bytes ${first}-${last}/${bytes.length}`,
      });
      response.end(bytes.subarray(first, last + 1));
      return;
    }
    response.end(bytes);
  } catch {
    response.writeHead(404).end();
  }
});
await /** @type {Promise<void>} */ (
  new Promise((resolveListen) =>
    server.listen(servePort ?? 0, "127.0.0.1", resolveListen),
  )
);
if (servePort !== null) {
  // Cross-origin isolation (for the audio cases) requires a secure context.
  const { port } = /** @type {import("node:net").AddressInfo} */ (
    server.address()
  );
  for (const name of [...Object.keys(cases), ...Object.keys(perfCases)])
    process.stdout.write(`http://localhost:${port}/${name}\n`);
  process.stdout.write("serving; stop with Ctrl-C\n");
  await new Promise(() => {});
}
let failures = 0;
const skipped = [];
try {
  const address = server.address();
  if (typeof address !== "object" || address === null)
    throw new Error("missing server address");
  await probeRun("wasm-browser", browser, {
    engineModule: "/packages/js/alpha2/wasm/alpha2_wasm.js",
  });
  /** @type {Map<string, number>} */
  const started = new Map();
  const runPage = (name) => {
    started.set(name, performance.now());
    return runWithGpuProcessRerun(
      async () => {
        let gpuProcess;
        try {
          const encoded = await runBrowserPage(
            /** @type {import("./lib/browser-page.mjs").PageBrowser} */ (
              browser
            ),
            `http://127.0.0.1:${address.port}/${name}${process.env.ALPHA2_CASE_QUERY ?? ""}`,
            {
              // A perf case exports for minutes on a slow GPU.
              timeoutMs: Number(
                process.env.ALPHA2_CASE_TIMEOUT_MS ??
                  (Object.hasOwn(perfCases, name)
                    ? 600_000
                    : (caseLaunch[name]?.timeoutMs ?? 60_000)),
              ),
              ...(Object.hasOwn(pageDrivers, name)
                ? { onPage: pageDrivers[name] }
                : {}),
              ...(caseLaunch[name]?.domainBlocking3d
                ? { domainBlocking3d: true }
                : {}),
              onGpuProcess: (record) => (gpuProcess = record),
            },
          );
          return {
            result: JSON.parse(decodeURIComponent(encoded)),
            gpuProcess,
          };
        } catch (error) {
          return { error, gpuProcess };
        }
      },
      // Exits the case causes itself (a Windows session 0 restarts it at launch) are no restart.
      caseLaunch[name]?.gpuProcessExits,
    );
  };
  const report = (name, outcome) => {
    const timing = started.has(name)
      ? harnessTiming(
          performance.now() - /** @type {number} */ (started.get(name)),
        )
      : "";
    const stalled =
      outcome.ok === true ? null : virtualMachineEncoderStall(outcome);
    const result =
      stalled === null
        ? outcome
        : { skipped: stalled, capability: "webcodecs-video" };
    if (result.skipped && !result.capability) {
      failures += 1;
      process.stdout.write(
        `FAIL ${name}: a case skipped without naming its capability: ${result.skipped}${timing}\n`,
      );
    } else if (result.skipped) {
      try {
        recordSkip({
          suite: "wasm-browser",
          test: name,
          capability: result.capability,
          reason: result.skipped,
        });
        skipped.push({ name, reason: result.skipped });
        process.stdout.write(
          `skip ${name}: [${result.capability}] ${result.skipped}${result.page === undefined ? "" : ` (the page: ${JSON.stringify(result.page)})`}${timing}\n`,
        );
      } catch (error) {
        failures += 1;
        process.stdout.write(`FAIL ${name}: ${error.message}${timing}\n`);
      }
    } else if (result.error || result.ok !== true) {
      failures += 1;
      process.stdout.write(
        `FAIL ${name}: ${result.error ?? JSON.stringify(result)}${timing}\n`,
      );
    } else {
      const { ok: _, ...details } = result;
      process.stdout.write(
        `ok ${name}${Object.keys(details).length ? ` ${JSON.stringify(details)}` : ""}${timing}\n`,
      );
    }
  };
  const stopped = await runCases(names, runPage, report);
  for (const line of stopped) process.stdout.write(`${line}\n`);
  if (stopped.length > 0) failures += 1;
} finally {
  await new Promise((resolveClose) => server.close(resolveClose));
}
process.stdout.write(skippedCasesSummary(skipped));
process.exit(failures === 0 ? 0 : 1);
