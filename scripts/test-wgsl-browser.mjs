#!/usr/bin/env node

// Usage: node scripts/test-wgsl-browser.mjs [--browser chrome|edge|safari|firefox]

import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { resolve } from "node:path";

import { browserForRun, openBrowserSession } from "./lib/browser-page.mjs";
import { probePage, probeRun } from "./lib/browser-probe.mjs";
import { reportSkippedBrowser } from "./lib/chrome-cdp.mjs";
import { harnessTiming } from "./lib/test-report.mjs";

const root = resolve(import.meta.dirname, "..");
let browser;
try {
  browser = browserForRun({ argv: process.argv.slice(2) });
} catch (error) {
  process.stdout.write(`FAIL ${error.message}\n`);
  process.exit(1);
}
if (browser === null) {
  reportSkippedBrowser("the WGSL compile check", "wgsl-browser");
  process.exit(0);
}

let modules = "[]";
const server = createServer((request, response) => {
  const url = new URL(request.url ?? "/", "http://localhost");
  if (url.pathname === "/__probe") {
    response.setHeader("cross-origin-opener-policy", "same-origin");
    response.setHeader("cross-origin-embedder-policy", "require-corp");
    response.setHeader("content-type", "text/html; charset=utf-8");
    response.end(probePage());
    return;
  }
  if (url.pathname === "/modules.json") {
    response.setHeader("content-type", "application/json");
    response.end(modules);
    return;
  }
  if (url.pathname === "/") {
    response.setHeader("content-type", "text/html; charset=utf-8");
    response.end(page(browser.name));
    return;
  }
  response.writeHead(404).end();
});
await /** @type {Promise<void>} */ (
  new Promise((resolveListen) => server.listen(0, "127.0.0.1", resolveListen))
);
let result;
let started = performance.now();
/** @type {import("./lib/browser-page.mjs").BrowserSession | null} */
let session = null;
try {
  const address = server.address();
  if (typeof address !== "object" || address === null)
    throw new Error("missing server address");
  try {
    session = await openBrowserSession(browser);
  } catch (error) {
    process.stdout.write(`FAIL browser could not start: ${error.message}\n`);
    process.exit(1);
  }
  await probeRun("wgsl-browser", browser, {
    session,
    url: `http://127.0.0.1:${address.port}/__probe`,
  });

  const listed = spawnSync(
    "cargo",
    ["run", "--quiet", "-p", "alpha2-render", "--example", "wgsl_modules"],
    { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );
  if (listed.status !== 0) {
    await session.close();
    session = null;
    process.stdout.write(`FAIL listing WGSL modules: ${listed.stderr}\n`);
    process.exit(1);
  }
  modules = listed.stdout;

  if (session.tainted) {
    await session.close();
    session = await openBrowserSession(browser);
  }
  started = performance.now();
  const encoded = await session.runPage(`http://127.0.0.1:${address.port}/`, {
    timeoutMs: 120_000,
  });
  result = JSON.parse(decodeURIComponent(encoded));
} finally {
  await session?.close();
  await new Promise((resolveClose) => server.close(resolveClose));
}

const timing = harnessTiming(performance.now() - started);
if (result.error) {
  process.stdout.write(`FAIL wgsl-modules: ${result.error}${timing}\n`);
  process.exit(1);
}
if (result.failures.length === 0)
  process.stdout.write(`ok wgsl-modules${timing}\n`);
for (const failure of result.failures) {
  process.stdout.write(`FAIL ${failure.label}${timing}\n`);
  for (const message of failure.messages)
    process.stdout.write(`  ${message}\n`);
}
process.stdout.write(
  `${result.count - result.failures.length}/${result.count} WGSL modules compile in ${result.adapter}\n`,
);
if (result.registration)
  process.stdout.write(
    `compiling ${result.registration.count} built-in effects and transitions took ${result.registration.ms.toFixed(0)} ms (shader modules and pipelines, made at first use)\n`,
  );
process.exit(result.failures.length === 0 ? 0 : 1);

function page(browserName) {
  return `<!doctype html>
<meta charset="utf-8">
<title>pending</title>
<script type="module">
const report = (value) => {
  document.title = encodeURIComponent(JSON.stringify(value));
};
try {
  const modules = await (await fetch("/modules.json")).json();
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw new Error("this browser exposes no WebGPU adapter");
  const device = await adapter.requestDevice();
  const failures = [];
  for (const { label, source } of modules) {
    device.pushErrorScope("validation");
    const module = device.createShaderModule({ label, code: source });
    const info = await module.getCompilationInfo();
    const scoped = await device.popErrorScope();
    const messages = info.messages
      .filter((message) => message.type === "error")
      .map((message) => message.lineNum + ":" + message.linePos + " " + message.message);
    if (scoped && messages.length === 0) messages.push(scoped.message);
    if (messages.length > 0) failures.push({ label, messages });
  }
  let registration = null;
  if (failures.length === 0) {
    const effects = modules.filter(({ label }) => label.startsWith("alpha2."));
    const start = performance.now();
    for (const { label, source } of effects) {
      const module = device.createShaderModule({ label, code: source });
      await device.createRenderPipelineAsync({
        label,
        layout: "auto",
        vertex: { module, entryPoint: "alpha2_vs" },
        fragment: { module, entryPoint: "alpha2_fs", targets: [{ format: "rgba16float" }] },
        primitive: { topology: "triangle-list" },
      });
    }
    registration = { count: effects.length, ms: performance.now() - start };
  }
  const description = adapter.info
    ? [adapter.info.vendor, adapter.info.architecture, adapter.info.description]
        .filter(Boolean)
        .join(" ")
    : "";
  report({
    count: modules.length,
    failures,
    registration,
    adapter: ${JSON.stringify(browserName)} + " WebGPU" + (description ? " (" + description + ")" : ""),
  });
} catch (error) {
  report({ error: String(error?.stack ?? error) });
}
</script>`;
}
