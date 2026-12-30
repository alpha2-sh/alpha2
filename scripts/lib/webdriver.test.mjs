// A scripted Node driver stands in for safaridriver and geckodriver; real Firefox runs if present.
import assert from "node:assert/strict";
import test from "node:test";

import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { BrowserStartError } from "./browser-errors.mjs";
import { browserForRun, PAGE_BROWSERS } from "./browser-page.mjs";
import {
  firefoxCandidates,
  firefoxExecutable,
  openWebDriverSession,
  runWebDriverPage,
  webDriverBrowser,
} from "./webdriver.mjs";

const only =
  (...paths) =>
  (candidate) =>
    paths.includes(candidate);

test("a WebDriver browser runs the driver named for it, else the one on PATH, else none", () => {
  const env = { PATH: "/opt/a:/usr/local/bin:/usr/bin" };
  const safari = webDriverBrowser("safari", {
    env,
    platform: "darwin",
    exists: only("/usr/bin/safaridriver"),
  });
  assert.equal(safari.driver, "/usr/bin/safaridriver");
  assert.deepEqual(safari.driverArguments(4444), ["-p", "4444"]);
  assert.deepEqual(safari.capabilities, { browserName: "safari" });
  const firefox = webDriverBrowser("firefox", {
    env: { ...env, ALPHA2_FIREFOX: "/opt/firefox/firefox" },
    platform: "linux",
    exists: only("/usr/local/bin/geckodriver", "/usr/bin/geckodriver"),
  });
  assert.equal(firefox.driver, "/usr/local/bin/geckodriver");
  assert.deepEqual(firefox.driverArguments(4444), ["--port", "4444"]);
  const options = firefox.capabilities["moz:firefoxOptions"];
  assert.equal(options.binary, "/opt/firefox/firefox");
  assert.deepEqual(options.args, ["-headless"]);
  assert.equal(options.prefs["dom.webgpu.enabled"], true);
  assert.equal(options.prefs["media.autoplay.default"], 0);
  assert.equal(
    webDriverBrowser("firefox", {
      env: { ...env, ALPHA2_GECKODRIVER: "/elsewhere/geckodriver" },
      platform: "linux",
      exists: only("/usr/bin/geckodriver"),
    }).driver,
    "/elsewhere/geckodriver",
  );
  assert.equal(
    webDriverBrowser("firefox", {
      env: { Path: "C:\\tools;C:\\bin" },
      platform: "win32",
      exists: only("C:\\bin\\geckodriver.exe"),
    }).driver,
    "C:\\bin\\geckodriver.exe",
  );
  assert.throws(
    () =>
      webDriverBrowser("safari", { env, platform: "darwin", exists: only() }),
    /no safaridriver found for safari: put it on PATH or set ALPHA2_SAFARIDRIVER/,
  );
  assert.throws(
    () => webDriverBrowser("edge", { env, platform: "linux", exists: only() }),
    /unknown WebDriver browser edge/,
  );
});

test("Firefox runs headed only when the run asks for it", () => {
  /**
   * @param {NodeJS.ProcessEnv} env
   * @param {NodeJS.Platform} [platform]
   */
  const firefox = (env, platform = "linux") =>
    webDriverBrowser("firefox", {
      env: { ALPHA2_GECKODRIVER: "/opt/geckodriver", ...env },
      platform,
      exists: only(),
    }).capabilities["moz:firefoxOptions"];
  assert.deepEqual(firefox({}).args, ["-headless"]);
  assert.deepEqual(
    firefox({ ALPHA2_BROWSER_HEADED: "1", DISPLAY: ":0" }).args,
    [],
  );
  assert.deepEqual(
    firefox({ ALPHA2_BROWSER_HEADED: "1", WAYLAND_DISPLAY: "wayland-0" }).args,
    [],
  );
  assert.deepEqual(firefox({ ALPHA2_BROWSER_HEADED: "1" }, "darwin").args, []);
  assert.throws(
    () => firefox({ ALPHA2_BROWSER_HEADED: "1" }),
    (error) =>
      error instanceof BrowserStartError &&
      /needs DISPLAY or WAYLAND_DISPLAY/.test(error.message),
  );
  assert.equal(firefox({}).prefs["dom.webgpu.enabled"], true);
  assert.equal(firefox({ ALPHA2_BROWSER_SETTINGS: "stock" }).prefs, undefined);
});

test("Firefox is found in its default install on every platform", () => {
  /** @type {[NodeJS.Platform, NodeJS.ProcessEnv, string][]} */
  const cases = [
    ["darwin", {}, "/Applications/Firefox.app/Contents/MacOS/firefox"],
    [
      "win32",
      { PROGRAMFILES: "C:\\Program Files" },
      "C:\\Program Files\\Mozilla Firefox\\firefox.exe",
    ],
    ["linux", {}, "/usr/lib/firefox/firefox"],
    ["linux", {}, "/snap/firefox/current/usr/lib/firefox/firefox"],
  ];
  for (const [platform, env, path] of cases) {
    assert.equal(
      firefoxExecutable({ env, platform, exists: only(path) }),
      path,
    );
    assert.equal(
      webDriverBrowser("firefox", {
        env: { ...env, ALPHA2_GECKODRIVER: "/opt/geckodriver" },
        platform,
        exists: only(path),
      }).capabilities["moz:firefoxOptions"].binary,
      path,
    );
  }
  assert.equal(
    firefoxExecutable({
      env: { ALPHA2_FIREFOX: "/opt/firefox" },
      platform: "linux",
      exists: only(),
    }),
    "/opt/firefox",
  );
  assert.equal(
    firefoxExecutable({ env: {}, platform: "linux", exists: only() }),
    null,
  );
  assert.equal(
    "binary" in
      webDriverBrowser("firefox", {
        env: { ALPHA2_GECKODRIVER: "/opt/geckodriver" },
        platform: "linux",
        exists: only(),
      }).capabilities["moz:firefoxOptions"],
    false,
  );
});

test("a page check opens Chrome unless the run names Edge, Safari or Firefox", () => {
  assert.deepEqual(PAGE_BROWSERS, ["chrome", "edge", "safari", "firefox"]);
  /** @type {import("./chrome-cdp.mjs").BrowserLookup} */
  const machine = {
    env: { PATH: "/usr/bin" },
    platform: "linux",
    exists: only("/usr/bin/google-chrome", "/usr/bin/geckodriver"),
  };
  assert.deepEqual(browserForRun({ argv: [], ...machine }), {
    kind: "chrome",
    name: "chrome",
    command: "/usr/bin/google-chrome",
  });
  for (const argv of [["--browser", "firefox"], ["--browser=firefox"]]) {
    const browser = browserForRun({ argv, ...machine });
    assert.ok(browser?.kind === "webdriver");
    assert.equal(browser.name, "firefox");
    assert.equal(browser.webdriver.driver, "/usr/bin/geckodriver");
  }
  assert.equal(
    browserForRun({
      argv: [],
      ...machine,
      env: { ...machine.env, ALPHA2_BROWSER: "firefox" },
    })?.name,
    "firefox",
  );
  assert.equal(
    browserForRun({
      argv: ["--browser", "chrome"],
      ...machine,
      env: { ...machine.env, ALPHA2_BROWSER: "firefox" },
    })?.name,
    "chrome",
  );
  assert.throws(
    () => browserForRun({ argv: ["--browser", "safari"], ...machine }),
    /no safaridriver found/,
  );
  const withoutChrome = { ...machine, exists: only() };
  assert.equal(browserForRun({ argv: [], ...withoutChrome }), null);
  assert.throws(
    () => browserForRun({ argv: [], ...withoutChrome, required: true }),
    /no Chrome found.*browser is required by ALPHA2_REQUIRE/,
  );
  assert.throws(
    () => browserForRun({ argv: ["--browser", "opera"], ...machine }),
    /unknown browser "opera": --browser takes chrome, edge, safari, firefox/,
  );
});

// Modes: `report`, `fail` (reports ok: false), `never` (title stays "pending"), `hidden-fail` and
// `hidden-never` (the same in a page the browser hid), `refuse` (no session), `exit`, `hang` (title
// requests never answered), `stall` (never answers the session request).
const fakeDriver = `
import { appendFileSync } from "node:fs";
import { createServer } from "node:http";
const [port, log, mode] = process.argv.slice(2);
const note = (entry) => appendFileSync(log, JSON.stringify(entry) + "\\n");
note({ pid: process.pid });
if (mode === "exit") {
  process.stderr.write("could not bind the port\\n");
  process.exit(3);
}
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
    note({ method: request.method, path: request.url, body: parsed });
    if (request.url === "/status") return reply(response, 200, { ready: true });
    if (request.method === "POST" && request.url === "/session") {
      if (mode === "refuse")
        return reply(response, 500, { error: "session not created", message: "remote automation is off" });
      if (mode === "stall") return process.stdout.write("launching the browser\\n");
      return reply(response, 200, { sessionId: "s1", capabilities: {} });
    }
    if (request.url.endsWith("/url")) {
      title = "";
      return reply(response, 200, null);
    }
    if (request.url.endsWith("/execute/sync")) {
      if (parsed.script.includes("visibilityState"))
        return reply(response, 200, mode.startsWith("hidden") ? "hidden" : "visible");
      if (parsed.args.length === 0) return reply(response, 200, true);
      if (mode.endsWith("fail"))
        title = encodeURIComponent(JSON.stringify({ ok: false, stopped: 1 }));
      else if (mode === "report" && !String(parsed.args[0]).includes("hang"))
        title = encodeURIComponent(JSON.stringify({ ok: true, url: parsed.args[0] }));
      else title = "pending";
      return reply(response, 200, true);
    }
    if (request.url.endsWith("/title")) {
      if (mode === "hang") return;
      return reply(response, 200, title);
    }
    if (request.method === "DELETE") return reply(response, 200, null);
    reply(response, 404, { error: "unknown command", message: request.url });
  });
}).listen(Number(port), "127.0.0.1");
`;

async function withFakeDriver(mode, run) {
  const dir = await mkdtemp(join(tmpdir(), "alpha2-webdriver-"));
  try {
    const script = join(dir, "driver.mjs");
    const log = join(dir, "log.jsonl");
    await writeFile(script, fakeDriver);
    await writeFile(log, "");
    const browser = {
      name: "fake",
      driver: process.execPath,
      driverArguments: (port) => [script, String(port), log, mode],
      capabilities: { browserName: "fake" },
      sessionHint: "enable the fake",
    };
    const started = Date.now();
    const outcome = await run(browser).then(
      (value) => ({ value }),
      (error) => ({ error: error.message }),
    );
    outcome.seconds = (Date.now() - started) / 1000;
    const entries = (await readFile(log, "utf8"))
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line));
    const pid = entries[0]?.pid;
    return {
      ...outcome,
      requests: entries.slice(1),
      driverRunning: pid !== undefined && isRunning(pid),
    };
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

function isRunning(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

test("a page that reports returns its report, opened as localhost, and the session ends", async () => {
  const outcome = await withFakeDriver("report", (browser) =>
    runWebDriverPage(browser, "http://127.0.0.1:8123/webgpu-smoke?x=1", {
      timeoutMs: 10_000,
    }),
  );
  assert.equal(outcome.error, undefined);
  assert.deepEqual(JSON.parse(decodeURIComponent(outcome.value)), {
    ok: true,
    url: "http://localhost:8123/webgpu-smoke?x=1",
  });
  const asked = outcome.requests.map(({ method, path }) => `${method} ${path}`);
  assert.ok(asked.includes("POST /session"));
  assert.deepEqual(
    outcome.requests.find(({ path }) => path === "/session").body,
    { capabilities: { alwaysMatch: { browserName: "fake" } } },
  );
  const navigation = outcome.requests.find(({ path }) =>
    path.endsWith("/execute/sync"),
  );
  assert.match(navigation.body.script, /setTimeout\(.*location\.href = url/);
  assert.equal(asked.at(-1), "DELETE /session/s1");
  assert.equal(outcome.driverRunning, false, "the driver outlived the page");
});

test("a page that never reports times out, and the session ends", async () => {
  const outcome = await withFakeDriver("never", (browser) =>
    runWebDriverPage(browser, "http://127.0.0.1:8123/case", {
      timeoutMs: 1_500,
    }),
  );
  assert.match(outcome.error, /browser page timed out at pending after 1.5 s/);
  assert.ok(outcome.seconds < 10, `${outcome.seconds} s`);
  assert.equal(
    outcome.requests.map(({ method, path }) => `${method} ${path}`).at(-1),
    "DELETE /session/s1",
  );
  assert.equal(outcome.driverRunning, false);
});

test("a failure in a page the browser hid names that; a visible page's report is untouched", async () => {
  const run = (mode) =>
    withFakeDriver(mode, (browser) =>
      runWebDriverPage(browser, "http://127.0.0.1:8123/case", {
        timeoutMs: 1_500,
      }),
    );
  const failed = await run("hidden-fail");
  assert.match(
    failed.error,
    /^the page was hidden while it ran .*; it reported {"ok":false,"stopped":1}$/,
  );
  assert.equal(failed.driverRunning, false);
  const late = await run("hidden-never");
  assert.match(late.error, /timed out at pending after 1.5 s: the page was/);
  const visible = await run("fail");
  assert.deepEqual(JSON.parse(decodeURIComponent(visible.value)), {
    ok: false,
    stopped: 1,
  });
});

test("a page whose title requests go unanswered ends at its timeout", async () => {
  const outcome = await withFakeDriver("hang", (browser) =>
    runWebDriverPage(browser, "http://127.0.0.1:8123/case", {
      timeoutMs: 1_500,
    }),
  );
  assert.match(outcome.error, /browser page timed out/);
  assert.ok(outcome.seconds < 15, `${outcome.seconds} s`);
  assert.equal(outcome.driverRunning, false);
});

test("a session the browser refuses fails with its reason and what to do", async () => {
  const outcome = await withFakeDriver("refuse", (browser) =>
    runWebDriverPage(browser, "http://127.0.0.1:8123/case"),
  );
  assert.match(
    outcome.error,
    /fake did not start a WebDriver session \(POST \/session: session not created: remote automation is off\); enable the fake/,
  );
  assert.equal(outcome.driverRunning, false);
});

test("a session that never starts fails at its timeout with what the driver logged", async () => {
  const outcome = await withFakeDriver("stall", (browser) =>
    runWebDriverPage(browser, "http://127.0.0.1:8123/case", {
      sessionTimeoutMs: 1_000,
    }),
  );
  assert.match(
    outcome.error,
    /fake did not start a WebDriver session \(POST \/session got no answer within 1 s: launching the browser\); enable the fake/,
  );
  assert.ok(outcome.seconds < 10, `${outcome.seconds} s`);
  assert.equal(outcome.driverRunning, false);
});

test("a locked Mac console fails Safari before its driver starts", async () => {
  const locked = () =>
    '+-o Root  <class IORegistryEntry>\n    {\n      "IOConsoleUsers" = ({"CGSSessionScreenIsLocked"=Yes,"kCGSSessionOnConsoleKey"=Yes})\n    }\n';
  const outcome = await withFakeDriver("report", (browser) =>
    runWebDriverPage(
      { ...browser, name: "safari" },
      "http://127.0.0.1:8123/case",
      { platform: "darwin", readIoreg: locked },
    ),
  );
  assert.match(
    outcome.error,
    /^the Mac's console is locked; Safari automation needs an unlocked console session$/,
  );
  // The driver logs its pid first, so an empty log means it never started.
  assert.deepEqual(outcome.requests, []);
  assert.equal(outcome.driverRunning, false);
  assert.ok(outcome.seconds < 1, `${outcome.seconds} s`);
  const unlocked = await withFakeDriver("report", (browser) =>
    runWebDriverPage(
      { ...browser, name: "safari" },
      "http://127.0.0.1:8123/case",
      {
        platform: "darwin",
        readIoreg: () => locked().replace("=Yes", "=No"),
      },
    ),
  );
  assert.equal(unlocked.error, undefined);
});

test("a driver that dies fails the page with what it said", async () => {
  const outcome = await withFakeDriver("exit", (browser) =>
    runWebDriverPage(browser, "http://127.0.0.1:8123/case"),
  );
  assert.match(
    outcome.error,
    /the WebDriver driver exited \(3\): could not bind the port/,
  );
  assert.ok(outcome.seconds < 10, `${outcome.seconds} s`);
});

test("openWebDriverSession reuses one session across pages and restarts after failure or recycle", async () => {
  const reused = await withFakeDriver("report", async (browser) => {
    const session = await openWebDriverSession(browser, { recycleEvery: 2 });
    try {
      assert.equal(session.maxConcurrency, 1);
      const first = JSON.parse(
        decodeURIComponent(
          await session.runPage("http://127.0.0.1:8123/a", {
            timeoutMs: 5_000,
          }),
        ),
      );
      const second = JSON.parse(
        decodeURIComponent(
          await session.runPage("http://127.0.0.1:8123/b", {
            timeoutMs: 5_000,
          }),
        ),
      );
      const third = JSON.parse(
        decodeURIComponent(
          await session.runPage("http://127.0.0.1:8123/c", {
            timeoutMs: 5_000,
          }),
        ),
      );
      return { first, second, third };
    } finally {
      await session.close();
    }
  });
  assert.equal(reused.error, undefined);
  assert.equal(reused.value.first.url, "http://localhost:8123/a");
  assert.equal(reused.value.second.url, "http://localhost:8123/b");
  assert.equal(reused.value.third.url, "http://localhost:8123/c");
  const sessionCreates = reused.requests.filter(
    ({ method, path }) => method === "POST" && path === "/session",
  );
  const blankResets = reused.requests.filter(
    ({ method, path, body }) =>
      method === "POST" && path.endsWith("/url") && body?.url === "about:blank",
  );
  assert.equal(sessionCreates.length, 2);
  assert.equal(blankResets.length, 1);
  assert.equal(reused.driverRunning, false);

  const recovered = await withFakeDriver("report", async (browser) => {
    const session = await openWebDriverSession(browser);
    try {
      await assert.rejects(
        session.runPage("http://127.0.0.1:8123/hang", { timeoutMs: 300 }),
        /browser page timed out at pending/,
      );
      assert.equal(session.tainted, true);
      const after = JSON.parse(
        decodeURIComponent(
          await session.runPage("http://127.0.0.1:8123/recovered", {
            timeoutMs: 5_000,
          }),
        ),
      );
      assert.equal(session.tainted, false);
      return after;
    } finally {
      await session.close();
    }
  });
  assert.equal(recovered.error, undefined);
  assert.equal(recovered.value.url, "http://localhost:8123/recovered");
  assert.equal(
    recovered.requests.filter(
      ({ method, path }) => method === "POST" && path === "/session",
    ).length,
    2,
  );
  assert.equal(recovered.driverRunning, false);
});

test("openWebDriverSession keeps Safari concurrency at 1", async () => {
  const outcome = await withFakeDriver("report", async (browser) => {
    const session = await openWebDriverSession(
      { ...browser, name: "safari" },
      { platform: "linux" },
    );
    try {
      assert.equal(session.maxConcurrency, 1);
      return await session.runPage("http://127.0.0.1:8123/safari", {
        timeoutMs: 5_000,
      });
    } finally {
      await session.close();
    }
  });
  assert.equal(outcome.error, undefined);
  assert.equal(outcome.driverRunning, false);
});

/** @type {ReturnType<typeof webDriverBrowser> | null} */
let firefox = null;
/** @type {string | false} */
let missingFirefox = false;
try {
  firefox = webDriverBrowser("firefox");
} catch {
  missingFirefox = "no geckodriver on PATH or ALPHA2_GECKODRIVER";
}
if (firefox !== null) {
  const binary = firefoxExecutable();
  if (binary === null || !existsSync(binary))
    missingFirefox = `no Firefox at ${process.env.ALPHA2_FIREFOX ?? firefoxCandidates().join(", ")}`;
}

test(
  "a Firefox page reports through geckodriver",
  { skip: missingFirefox },
  async () => {
    const server = createServer((request, response) => {
      response.setHeader("content-type", "text/html; charset=utf-8");
      response.end(
        `<title>pending</title><script>document.title = encodeURIComponent(JSON.stringify({ ok: true, host: location.host, secure: isSecureContext }));</script>`,
      );
    });
    await /** @type {Promise<void>} */ (
      new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
    );
    try {
      const { port } = /** @type {import("node:net").AddressInfo} */ (
        server.address()
      );
      const title = await runWebDriverPage(
        /** @type {NonNullable<typeof firefox>} */ (firefox),
        `http://127.0.0.1:${port}/page`,
        { timeoutMs: 60_000 },
      );
      assert.deepEqual(JSON.parse(decodeURIComponent(title)), {
        ok: true,
        host: `localhost:${port}`,
        secure: true,
      });
    } finally {
      server.close();
    }
  },
);
