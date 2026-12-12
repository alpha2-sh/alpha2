import { readFile } from "node:fs/promises";
import { createServer } from "node:http";

import { runBrowserPage } from "../browser-page.mjs";
import { probePage } from "../browser-probe.mjs";
import { recordSkip } from "../capabilities.mjs";
import {
  fromThisMachine,
  gpuProcessEnvironment,
  servedFile,
} from "../chrome-cdp.mjs";
import { root } from "./fixtures.mjs";
import { complexPage } from "./pages/complex.mjs";
import { extensionsPage } from "./pages/extensions.mjs";
import { hdrPage } from "./pages/hdr.mjs";
import { orientationPage } from "./pages/orientation.mjs";
import { parityPage } from "./pages/parity.mjs";
import { sinkPage } from "./pages/sink.mjs";

export const parityPages = {
  "/parity": parityPage,
  "/sink": sinkPage,
  "/complex": () =>
    complexPage("/tests/cases/host-parity-complex-project.json"),
  "/shapes": () => complexPage("/tests/cases/host-parity-shapes-project.json"),
  "/layout": () =>
    complexPage("/tests/cases/host-parity-layout-project.json", [
      "/tests/fonts/Alpha2Fixture.ttf",
    ]),
  "/effects": () =>
    complexPage("/tests/cases/host-parity-effects-project.json"),
  "/hdr": hdrPage,
  "/extensions": extensionsPage,
  "/orientation": orientationPage,
};

/**
 * Starts one HTTP server mounting `/__probe`, all nine parity pages and static repository assets,
 * reusing it across the probe and every browser parity check. Callers must call `close()`.
 *
 * @param {{ engineModule?: string }} [options]
 */
export async function openParityServer({
  engineModule = "/packages/js/alpha2/wasm/alpha2_wasm.js",
} = {}) {
  /** @type {Record<string, string>} */
  let routes = {};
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
    if (url.pathname === "/__probe") {
      response.setHeader("content-type", "text/html; charset=utf-8");
      response.end(probePage({ engineModule }));
      return;
    }
    if (parityPages[url.pathname] !== undefined) {
      response.setHeader("content-type", "text/html; charset=utf-8");
      response.end(parityPages[url.pathname]());
      return;
    }
    const routed = routes[url.pathname];
    const path = routed ?? servedFile(root, url.pathname);
    if (path === null) {
      response.writeHead(403).end();
      return;
    }
    try {
      const bytes = await readFile(path);
      response.setHeader(
        "content-type",
        path.endsWith(".wasm")
          ? "application/wasm"
          : path.endsWith(".js")
            ? "text/javascript"
            : path.endsWith(".png")
              ? "image/png"
              : path.endsWith(".mjs")
                ? "text/javascript"
                : path.endsWith(".mp4")
                  ? "video/mp4"
                  : "application/octet-stream",
      );
      response.end(bytes);
    } catch {
      response.writeHead(404).end();
    }
  });
  await /** @type {Promise<void>} */ (
    new Promise((resolveListen) => server.listen(0, "127.0.0.1", resolveListen))
  );
  const address = server.address();
  if (typeof address !== "object" || address === null)
    throw new Error("missing parity server address");
  const { port } = address;

  /**
   * ALPHA2_CASE_TIMEOUT_MS defaults to 120 s because the effects page draws over 600 frames. A page
   * not on WebGPU records a `webgpu` skip but its checks still run.
   *
   * @param {import("../browser-page.mjs").BrowserSession | import("../browser-page.mjs").PageBrowser} runner
   * @param {string} nativeFramePath
   * @param {string} [page]
   * @param {Record<string, string>} [files]
   */
  async function runPage(
    runner,
    nativeFramePath,
    page = "/parity",
    files = {},
  ) {
    routes = { "/native.png": nativeFramePath, ...files };
    const url = `http://127.0.0.1:${port}${page}`;
    /** @type {import("../chrome-cdp.mjs").GpuProcessRecord | undefined} */
    let gpuProcess;
    let result;
    const pageOptions = {
      timeoutMs: Number(process.env.ALPHA2_CASE_TIMEOUT_MS ?? 120_000),
      onGpuProcess: (record) => (gpuProcess = record),
    };
    try {
      const encoded =
        "runPage" in runner
          ? await runner.runPage(url, pageOptions)
          : await runBrowserPage(runner, url, pageOptions);
      result = JSON.parse(decodeURIComponent(encoded));
    } catch (error) {
      if (!gpuProcess?.restarted) throw error;
      result = { error: error.message };
    }
    // A page that lost its GPU process to the environment says nothing about the engine.
    const environment = gpuProcessEnvironment(gpuProcess, result);
    if (environment !== null) {
      recordSkip({
        suite: "host-cli-parity",
        test: page,
        capability: environment.capability,
        reason: environment.skipped,
      });
      throw new Error(`browser parity did not run: ${environment.skipped}`);
    }
    if (result.error) throw new Error(`browser parity failed: ${result.error}`);
    const backend = result.adapter?.backend;
    if (result.adapter !== undefined && backend !== "BrowserWebGpu")
      recordSkip({
        suite: "host-cli-parity",
        test: page,
        capability: "webgpu",
        reason: `the ${page} page's engine ran on ${backend || "no backend"}, not WebGPU`,
      });
    return result;
  }

  return {
    port,
    probeUrl: `http://127.0.0.1:${port}/__probe`,
    runPage,
    close() {
      return /** @type {Promise<void>} */ (
        new Promise((resolveClose, reject) =>
          server.close((error) => (error ? reject(error) : resolveClose())),
        )
      );
    },
  };
}

/**
 * ALPHA2_CASE_TIMEOUT_MS defaults to 120 s because the effects page draws over 600 frames. A page
 * not on WebGPU records a `webgpu` skip but its checks still run.
 */
export async function browserParity(
  browser,
  nativeFramePath,
  page = "/parity",
  files = {},
) {
  const server = await openParityServer();
  try {
    return await server.runPage(browser, nativeFramePath, page, files);
  } finally {
    await server.close();
  }
}
