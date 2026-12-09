import assert from "node:assert/strict";
import test from "node:test";

import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { browserForRun, openBrowserSession } from "./browser-page.mjs";

const only =
  (...paths) =>
  (candidate) =>
    paths.includes(candidate);

test("--browser edge resolves to the CDP runner with Edge's executable", () => {
  const edge =
    "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe";
  /** @type {import("./chrome-cdp.mjs").BrowserLookup} */
  const machine = {
    env: { "PROGRAMFILES(X86)": "C:\\Program Files (x86)" },
    platform: "win32",
    exists: only(edge),
  };
  assert.deepEqual(browserForRun({ argv: ["--browser", "edge"], ...machine }), {
    kind: "chrome",
    name: "edge",
    command: edge,
  });
  assert.deepEqual(
    browserForRun({
      argv: [],
      ...machine,
      env: { ...machine.env, ALPHA2_BROWSER: "edge" },
    }),
    { kind: "chrome", name: "edge", command: edge },
  );
  assert.equal(browserForRun({ argv: [], ...machine }), null);
  assert.throws(
    () =>
      browserForRun({ argv: ["--browser=edge"], ...machine, exists: only() }),
    /no Edge found: set ALPHA2_EDGE to an Edge executable/,
  );
});

const fakeWebDriver = `
import { createServer } from "node:http";
const [port] = process.argv.slice(2);
let title = "";
const reply = (response, status, value) => {
  response.writeHead(status, { "content-type": "application/json" });
  response.end(JSON.stringify({ value }));
};
createServer((request, response) => {
  let body = "";
  request.on("data", (chunk) => (body += chunk));
  request.on("end", () => {
    const parsed = body ? JSON.parse(body) : undefined;
    if (request.url === "/status") return reply(response, 200, { ready: true });
    if (request.method === "POST" && request.url === "/session")
      return reply(response, 200, { sessionId: "s1", capabilities: { browserVersion: "1.0" } });
    if (request.url.endsWith("/url")) {
      title = "";
      return reply(response, 200, null);
    }
    if (request.url.endsWith("/execute/sync")) {
      if (parsed.args.length > 0)
        title = encodeURIComponent(JSON.stringify({ ok: true, url: parsed.args[0] }));
      return reply(response, 200, true);
    }
    if (request.url.endsWith("/title")) return reply(response, 200, title);
    if (request.method === "DELETE") return reply(response, 200, null);
    reply(response, 404, { error: "unknown", message: request.url });
  });
}).listen(Number(port), "127.0.0.1");
`;

test("openBrowserSession wraps a WebDriver browser with a reusable session interface", async () => {
  const dir = await mkdtemp(join(tmpdir(), "alpha2-browser-page-"));
  try {
    const script = join(dir, "driver.mjs");
    await writeFile(script, fakeWebDriver);
    const session = await openBrowserSession(
      {
        kind: "webdriver",
        name: "firefox",
        webdriver: {
          name: "firefox",
          driver: process.execPath,
          driverArguments: (port) => [script, String(port)],
          capabilities: { browserName: "firefox" },
          sessionHint: "hint",
        },
      },
      { platform: "linux" },
    );
    try {
      assert.equal(session.kind, "webdriver");
      assert.equal(session.name, "firefox");
      assert.equal(session.maxConcurrency, 1);
      assert.equal(session.tainted, false);
      const first = JSON.parse(
        decodeURIComponent(
          await session.runPage("http://127.0.0.1:9000/one", {
            timeoutMs: 5_000,
          }),
        ),
      );
      const second = JSON.parse(
        decodeURIComponent(
          await session.runPage("http://127.0.0.1:9000/two", {
            timeoutMs: 5_000,
          }),
        ),
      );
      assert.deepEqual(first, { ok: true, url: "http://localhost:9000/one" });
      assert.deepEqual(second, { ok: true, url: "http://localhost:9000/two" });
    } finally {
      await session.close();
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
