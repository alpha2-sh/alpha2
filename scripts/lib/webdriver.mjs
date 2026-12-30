// Safari and Firefox over W3C WebDriver, with the same `document.title` page contract as
// `chrome-cdp.mjs`.

import { spawn, spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { createServer } from "node:net";
import { posix, win32 } from "node:path";

import { track, untrack } from "./browser-cleanup.mjs";
import { BrowserStartError } from "./browser-errors.mjs";
import { browserSettingsMode, stopChrome } from "./chrome-cdp.mjs";

const REQUEST_TIMEOUT_MS = 30_000;
const START_TIMEOUT_MS = 60_000;
// A first Firefox launch on a fresh CI machine can take over 60 s.
const SESSION_TIMEOUT_MS = 180_000;

const BROWSERS = {
  safari: {
    executable: "safaridriver",
    variable: "ALPHA2_SAFARIDRIVER",
    portArguments: (port) => ["-p", String(port)],
    capabilities: () => ({ browserName: "safari" }),
    sessionHint:
      "Safari automation needs `safaridriver --enable` run once, Develop > Allow Remote Automation in Safari, and an unlocked console session",
  },
  firefox: {
    executable: "geckodriver",
    variable: "ALPHA2_GECKODRIVER",
    portArguments: (port) => ["--port", String(port)],
    capabilities: ({ env, platform, exists }) => {
      const headed = env.ALPHA2_BROWSER_HEADED === "1";
      if (
        headed &&
        platform === "linux" &&
        !env.DISPLAY &&
        !env.WAYLAND_DISPLAY
      )
        throw new BrowserStartError(
          "a headed Firefox (ALPHA2_BROWSER_HEADED=1) needs DISPLAY or WAYLAND_DISPLAY",
        );
      const binary = firefoxExecutable({ env, platform, exists });
      return {
        browserName: "firefox",
        "moz:firefoxOptions": {
          ...(binary === null ? {} : { binary }),
          // Headless Firefox on macOS has no WebGPU adapter.
          args: headed ? [] : ["-headless"],
          ...(browserSettingsMode(env) === "stock"
            ? {}
            : {
                prefs: {
                  "dom.webgpu.enabled": true,
                  "gfx.webgpu.ignore-blocklist": true,
                  "media.autoplay.default": 0,
                  "media.autoplay.block-webaudio": false,
                },
              }),
        },
      };
    },
    sessionHint:
      "set ALPHA2_FIREFOX to a Firefox executable if geckodriver cannot find one",
  },
};

/**
 * ALPHA2_FIREFOX, else the first installed Firefox, else null (geckodriver then searches).
 *
 * @param {import("./chrome-cdp.mjs").BrowserLookup} [lookup]
 * @returns {string | null}
 */
export function firefoxExecutable({
  env = process.env,
  platform = process.platform,
  exists = existsSync,
} = {}) {
  if (env.ALPHA2_FIREFOX) return env.ALPHA2_FIREFOX;
  return firefoxCandidates(platform, env).find((path) => exists(path)) ?? null;
}

// On Linux /usr/bin/firefox and /snap/bin/firefox are launcher scripts, which geckodriver refuses.
export function firefoxCandidates(
  platform = process.platform,
  env = process.env,
) {
  if (platform === "darwin")
    return ["/Applications/Firefox.app/Contents/MacOS/firefox"];
  if (platform === "win32")
    return [env.PROGRAMFILES ?? env.ProgramFiles].flatMap((root) =>
      root ? [win32.join(root, "Mozilla Firefox", "firefox.exe")] : [],
    );
  return [
    "/usr/lib/firefox/firefox",
    "/snap/firefox/current/usr/lib/firefox/firefox",
  ];
}

export const WEBDRIVER_BROWSERS = Object.freeze(Object.keys(BROWSERS));

/**
 * The driver is ALPHA2_SAFARIDRIVER or ALPHA2_GECKODRIVER, else the first on PATH.
 *
 * @returns {{ name: string, driver: string, driverArguments: (port: number) => string[],
 *   capabilities: object, sessionHint: string }}
 * @param {string} name
 * @param {import("./chrome-cdp.mjs").BrowserLookup} [lookup]
 */
export function webDriverBrowser(
  name,
  { env = process.env, platform = process.platform, exists = existsSync } = {},
) {
  const browser = BROWSERS[name];
  if (browser === undefined)
    throw new Error(
      `unknown WebDriver browser ${name}: expected one of ${WEBDRIVER_BROWSERS.join(", ")}`,
    );
  const driver =
    env[browser.variable] ||
    onPath(
      platform === "win32" ? `${browser.executable}.exe` : browser.executable,
      { env, platform, exists },
    );
  if (!driver)
    throw new Error(
      `no ${browser.executable} found for ${name}: put it on PATH or set ${browser.variable}`,
    );
  return {
    name,
    driver,
    driverArguments: browser.portArguments,
    capabilities: browser.capabilities({ env, platform, exists }),
    sessionHint: browser.sessionHint,
  };
}

function onPath(file, { env, platform, exists }) {
  const paths = platform === "win32" ? win32 : posix;
  const path = env.PATH ?? env.Path ?? "";
  for (const directory of path.split(paths.delimiter).filter(Boolean)) {
    const candidate = paths.join(directory, file);
    if (exists(candidate)) return candidate;
  }
  return null;
}

/** Safari refuses automation while the console is locked. */
export function macConsoleLocked(
  readIoreg = () =>
    spawnSync("ioreg", ["-n", "Root", "-d1"], {
      encoding: "utf8",
      timeout: 10_000,
    }).stdout ?? "",
) {
  return /"CGSSessionScreenIsLocked"\s*=\s*Yes/.test(readIoreg());
}

const DEFAULT_RECYCLE_EVERY = 30;
const HIDDEN_POLL_MS = 1_000;

const WATCH_HIDDEN = `
const browserSays = () => Object.getOwnPropertyDescriptor(Document.prototype, "visibilityState").get.call(document);
const seen = (globalThis.alpha2Visibility ??= (() => {
  const watch = { hidden: false };
  document.addEventListener("visibilitychange", () => { watch.hidden ||= browserSays() === "hidden"; });
  return watch;
})());
seen.hidden ||= browserSays() === "hidden";
return seen.hidden ? "hidden" : "visible";`;

const HIDDEN_PAGE =
  "the page was hidden while it ran (another window covered the browser's, or the display was off), and a hidden page gets no animation frames";

/** @param {string} title */
function reportFailed(title) {
  try {
    return JSON.parse(decodeURIComponent(title)).ok === false;
  } catch {
    return false;
  }
}

/**
 * @typedef {{
 *   timeoutMs?: number,
 *   onBrowser?: (capabilities: object) => void,
 * }} WebDriverPageOptions
 *
 * @typedef {{
 *   readonly maxConcurrency: 1,
 *   readonly tainted: boolean,
 *   runPage: (url: string, options?: WebDriverPageOptions) => Promise<string>,
 *   close: () => Promise<void>,
 * }} WebDriverSession
 */

/**
 * Starts one WebDriver process and browser session for sequential page runs. A failed or timed-out
 * page tears down the broken driver so the next `runPage` lazily starts a fresh one. Callers must
 * call `close()`.
 *
 * @param {ReturnType<typeof webDriverBrowser>} browser
 * @param {object} [options]
 * @param {number} [options.sessionTimeoutMs] Default 180 s.
 * @param {string} [options.platform]
 * @param {() => string} [options.readIoreg]
 * @param {number} [options.recycleEvery] Restart cleanly after this many pages (default 30; 0 disables).
 * @returns {Promise<WebDriverSession>} Rejects with `BrowserStartError` when the driver or session
 *   cannot start, or Safari's console is locked.
 */
export async function openWebDriverSession(
  browser,
  {
    sessionTimeoutMs = SESSION_TIMEOUT_MS,
    platform = process.platform,
    readIoreg,
    recycleEvery = DEFAULT_RECYCLE_EVERY,
  } = {},
) {
  /**
   * @typedef {{
   *   child: import("node:child_process").ChildProcess,
   *   cleanup: import("./browser-cleanup.mjs").TrackedBrowser,
   *   driver: Driver,
   *   session: string,
   *   capabilities: object,
   * }} ActiveDriver
   */

  const teardown = async (/** @type {ActiveDriver | null} */ handle) => {
    if (handle === null) return;
    if (handle.session !== null)
      await handle.driver
        .command("DELETE", `/session/${handle.session}`, undefined, 10_000)
        .catch(() => {});
    await stopChrome(handle.child);
    untrack(handle.cleanup);
  };

  /** @returns {Promise<ActiveDriver>} */
  const start = async () => {
    if (
      browser.name === "safari" &&
      platform === "darwin" &&
      macConsoleLocked(readIoreg)
    )
      throw new BrowserStartError(
        "the Mac's console is locked; Safari automation needs an unlocked console session",
      );
    const port = await freePort();
    // A process group on POSIX, so ending it ends the browser too.
    const child = spawn(browser.driver, browser.driverArguments(port), {
      stdio: ["ignore", "pipe", "pipe"],
      detached: process.platform !== "win32",
      windowsHide: true,
    });
    const cleanup = track({ child, group: process.platform !== "win32" });
    // geckodriver logs to stdout, safaridriver to stderr.
    let output = "";
    for (const stream of [child.stdout, child.stderr]) {
      stream.setEncoding("utf8");
      stream.on("data", (chunk) => {
        output = (output + chunk).slice(-2_000);
      });
    }
    const driver = new Driver(`http://127.0.0.1:${port}`, child, () => output);
    let session = null;
    try {
      await driver.ready(START_TIMEOUT_MS);
      const started = await driver.newSession(browser, sessionTimeoutMs);
      session = started.id;
      return {
        child,
        cleanup,
        driver,
        session,
        capabilities: started.capabilities,
      };
    } catch (error) {
      if (session !== null)
        await driver
          .command("DELETE", `/session/${session}`, undefined, 10_000)
          .catch(() => {});
      await stopChrome(child);
      untrack(cleanup);
      throw new BrowserStartError(error.message, { cause: error });
    }
  };

  /** @type {ActiveDriver | null} */
  let active = await start();
  let pagesRun = 0;
  let tainted = false;
  let closed = false;
  /** @type {Promise<void> | null} */
  let closing = null;
  let queue = Promise.resolve();

  const resetBetweenPages = async (/** @type {ActiveDriver} */ handle) => {
    await handle.driver
      .command(
        "POST",
        `/session/${handle.session}/execute/sync`,
        {
          script:
            "try { localStorage.clear(); } catch {} try { sessionStorage.clear(); } catch {} return true;",
          args: [],
        },
        10_000,
      )
      .catch(() => {});
    await handle.driver.command(
      "POST",
      `/session/${handle.session}/url`,
      { url: "about:blank" },
      10_000,
    );
  };

  const runOne = async (
    /** @type {string} */ url,
    /** @type {WebDriverPageOptions} */ { timeoutMs = 30_000, onBrowser } = {},
  ) => {
    if (closed) throw new Error("the WebDriver session is closed");
    if (
      active !== null &&
      (tainted || (recycleEvery > 0 && pagesRun >= recycleEvery))
    ) {
      const stale = active;
      active = null;
      pagesRun = 0;
      await teardown(stale);
    }
    if (active === null) {
      active = await start();
      pagesRun = 0;
      tainted = false;
    } else if (pagesRun > 0) {
      try {
        await resetBetweenPages(active);
      } catch {
        const broken = active;
        active = null;
        pagesRun = 0;
        await teardown(broken);
        active = await start();
        tainted = false;
      }
    }
    const current = active;
    onBrowser?.(current.capabilities);
    const target = new URL(url);
    if (target.hostname === "127.0.0.1") target.hostname = "localhost";
    const deadline = Date.now() + timeoutMs;
    const remaining = () => Math.max(1, deadline - Date.now());
    try {
      // Safari cancels a waited navigation at its page-load timeout, so navigate from script and
      // poll the title.
      await current.driver.command(
        "POST",
        `/session/${current.session}/execute/sync`,
        {
          script:
            "const url = arguments[0]; setTimeout(() => { location.href = url; }, 0); return true;",
          args: [target.href],
        },
        Math.min(REQUEST_TIMEOUT_MS, remaining()),
      );
      let title = "pending";
      let hidden = false;
      let watchedAt = -Infinity;
      const watchHidden = async () => {
        watchedAt = Date.now();
        const answer = await current.driver
          .command(
            "POST",
            `/session/${current.session}/execute/sync`,
            { script: WATCH_HIDDEN, args: [] },
            Math.min(REQUEST_TIMEOUT_MS, remaining()),
          )
          .catch(() => null);
        hidden ||= answer === "hidden";
      };
      while (Date.now() < deadline) {
        if (Date.now() - watchedAt >= HIDDEN_POLL_MS) await watchHidden();
        try {
          title =
            (await current.driver.command(
              "GET",
              `/session/${current.session}/title`,
              undefined,
              Math.min(REQUEST_TIMEOUT_MS, remaining()),
            )) ?? "";
        } catch (error) {
          // A busy main thread may answer nothing, so wait no longer than the page has left.
          if (error instanceof RequestTimeout) break;
          throw error;
        }
        if (title.startsWith("%7B") || title.startsWith("%7b")) {
          if (reportFailed(title)) {
            await watchHidden();
            if (hidden)
              throw new Error(
                `${HIDDEN_PAGE}; it reported ${decodeURIComponent(title)}`,
              );
          }
          pagesRun += 1;
          return title;
        }
        await new Promise((resolveTimer) => setTimeout(resolveTimer, 100));
      }
      throw new Error(
        `browser page timed out at ${title} after ${timeoutMs / 1000} s${hidden ? `: ${HIDDEN_PAGE}` : ""}`,
      );
    } catch (error) {
      tainted = true;
      if (active === current) {
        active = null;
        pagesRun = 0;
      }
      await teardown(current);
      throw error;
    }
  };

  return {
    maxConcurrency: 1,
    get tainted() {
      return tainted || closed;
    },
    runPage(url, options) {
      const next = queue.then(() => runOne(url, options));
      queue = next.then(
        () => {},
        () => {},
      );
      return next;
    },
    close() {
      if (closing !== null) return closing;
      closed = true;
      tainted = true;
      closing = queue.then(async () => {
        const current = active;
        active = null;
        pagesRun = 0;
        await teardown(current);
      });
      return closing;
    },
  };
}

/**
 * Opens `url` in a new driver session and waits for the page to report; the driver is ended in
 * every case. 127.0.0.1 is opened as localhost, which these browsers treat as a secure context.
 *
 * @param {ReturnType<typeof webDriverBrowser>} browser
 * @param {string} url
 * @param {object} [options]
 * @param {number} [options.timeoutMs] Default 30 s.
 * @param {number} [options.sessionTimeoutMs] Default 180 s.
 * @param {(capabilities: object) => void} [options.onBrowser]
 * @param {string} [options.platform]
 * @param {() => string} [options.readIoreg]
 * @returns {Promise<string>} The page's title. Rejects with `BrowserStartError` when the driver
 *   or session cannot start, or Safari's console is locked.
 */
export async function runWebDriverPage(
  browser,
  url,
  {
    timeoutMs = 30_000,
    sessionTimeoutMs = SESSION_TIMEOUT_MS,
    onBrowser,
    platform = process.platform,
    readIoreg,
  } = {},
) {
  const session = await openWebDriverSession(browser, {
    sessionTimeoutMs,
    platform,
    readIoreg,
  });
  try {
    return await session.runPage(url, { timeoutMs, onBrowser });
  } finally {
    await session.close();
  }
}

function freePort() {
  return new Promise((resolvePort, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = /** @type {import("node:net").AddressInfo} */ (
        server.address()
      );
      server.close(() => resolvePort(port));
    });
  });
}

class RequestTimeout extends Error {}

class Driver {
  /**
   * Why the driver is gone, once it is.
   *
   * @type {Error | null}
   */
  #failure = null;

  constructor(base, child, output) {
    this.base = base;
    this.output = output;
    child.once("error", (error) => {
      this.#failure ??= new Error(
        `the WebDriver driver could not start: ${error.message}`,
      );
    });
    child.once("exit", (code, signal) => {
      this.#failure ??= new Error(
        `the WebDriver driver exited (${signal ?? code})${this.#said()}`,
      );
    });
  }

  #said() {
    const said = this.output().trim();
    return said ? `: ${said.split("\n").slice(-3).join(" | ")}` : "";
  }

  async ready(timeoutMs) {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      if (this.#failure) throw this.#failure;
      try {
        await this.command("GET", "/status", undefined, 1_000);
        return;
      } catch (error) {
        if (this.#failure) throw this.#failure;
        if (!(error instanceof RequestTimeout) && !isRefused(error))
          throw error;
      }
      await new Promise((resolveTimer) => setTimeout(resolveTimer, 50));
    }
    throw new Error(
      `the WebDriver driver did not answer within ${timeoutMs / 1000} s${this.#said()}`,
    );
  }

  async newSession(browser, timeoutMs) {
    try {
      const value = await this.command(
        "POST",
        "/session",
        { capabilities: { alwaysMatch: browser.capabilities } },
        timeoutMs,
      );
      if (typeof value?.sessionId !== "string")
        throw new Error(`no session id in ${JSON.stringify(value)}`);
      return { id: value.sessionId, capabilities: value.capabilities ?? {} };
    } catch (error) {
      throw new Error(
        `${browser.name} did not start a WebDriver session (${error.message}${this.#said()}); ${browser.sessionHint}`,
        { cause: error },
      );
    }
  }

  async command(method, path, body, timeoutMs = REQUEST_TIMEOUT_MS) {
    if (this.#failure) throw this.#failure;
    let response;
    try {
      response = await fetch(this.base + path, {
        method,
        headers: { "content-type": "application/json; charset=utf-8" },
        body: body === undefined ? undefined : JSON.stringify(body),
        signal: AbortSignal.timeout(timeoutMs),
      });
    } catch (error) {
      if (error?.name === "TimeoutError")
        throw new RequestTimeout(
          `${method} ${path} got no answer within ${timeoutMs / 1000} s`,
        );
      if (this.#failure) throw this.#failure;
      throw error;
    }
    const text = await response.text();
    let json;
    try {
      json = JSON.parse(text);
    } catch {
      throw new Error(
        `${method} ${path} answered ${response.status} without JSON: ${text.slice(0, 200)}`,
      );
    }
    const value = json?.value;
    if (!response.ok || (value && typeof value.error === "string"))
      throw new Error(
        `${method} ${path}: ${value?.error ?? response.status}: ${value?.message ?? text.slice(0, 200)}`,
      );
    return value;
  }
}

function isRefused(error) {
  const code = error?.cause?.code ?? error?.code;
  return code === "ECONNREFUSED" || code === "ECONNRESET";
}
