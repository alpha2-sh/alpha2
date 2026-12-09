// Chrome or Edge through DevTools, Safari or Firefox through WebDriver, with one page contract.

import {
  browserForCheck,
  edgeExecutable,
  openChromeSession,
  runChromePage,
} from "./chrome-cdp.mjs";
import {
  openWebDriverSession,
  runWebDriverPage,
  webDriverBrowser,
  WEBDRIVER_BROWSERS,
} from "./webdriver.mjs";

export const PAGE_BROWSERS = Object.freeze([
  "chrome",
  "edge",
  ...WEBDRIVER_BROWSERS,
]);

/**
 * @typedef {{ kind: "chrome", name: "chrome" | "edge", command: string } |
 *   { kind: "webdriver", name: string, webdriver: ReturnType<typeof webDriverBrowser> }} PageBrowser
 * @typedef {{ argv?: string[], required?: boolean } &
 *   import("./chrome-cdp.mjs").BrowserLookup} BrowserRunOptions
 */

/**
 * @overload
 * @param {BrowserRunOptions & { required: true }} options
 * @returns {PageBrowser}
 */
/**
 * @overload
 * @param {BrowserRunOptions} [options]
 * @returns {PageBrowser | null}
 */
/**
 * `--browser <name>`, else ALPHA2_BROWSER, else Chrome. Null when Chrome is missing and not
 * required; a browser asked for by name always throws when missing.
 *
 * @param {BrowserRunOptions} [options]
 * @returns {PageBrowser | null}
 */
export function browserForRun({
  argv = process.argv,
  env = process.env,
  platform,
  exists,
  required = false,
} = {}) {
  const name = requestedBrowser(argv, env);
  if (name === "chrome") {
    const command = browserForCheck({
      env: required
        ? { ...env, ALPHA2_REQUIRE: `${env.ALPHA2_REQUIRE ?? ""},browser` }
        : env,
      platform,
      exists,
    });
    return command === null ? null : { kind: "chrome", name, command };
  }
  if (name === "edge") {
    const command = edgeExecutable({ env, platform, exists });
    if (command === null)
      throw new Error("no Edge found: set ALPHA2_EDGE to an Edge executable");
    return { kind: "chrome", name, command };
  }
  return {
    kind: "webdriver",
    name,
    webdriver: webDriverBrowser(name, { env, platform, exists }),
  };
}

function requestedBrowser(argv, env) {
  let name = env.ALPHA2_BROWSER || "chrome";
  for (const [index, arg] of argv.entries()) {
    if (arg === "--browser") name = argv[index + 1] ?? "";
    else if (arg.startsWith("--browser="))
      name = arg.slice("--browser=".length);
  }
  if (!PAGE_BROWSERS.includes(name))
    throw new Error(
      `unknown browser ${JSON.stringify(name)}: --browser takes ${PAGE_BROWSERS.join(", ")}`,
    );
  return name;
}

/** @typedef {import("./chrome-cdp.mjs").ChromePageOptions} ChromePageOptions */

/**
 * @typedef {{
 *   timeoutMs?: number,
 *   onBrowser?: (version: object) => void,
 *   onPage?: ChromePageOptions["onPage"],
 *   onGpuProcess?: ChromePageOptions["onGpuProcess"],
 *   viewport?: ChromePageOptions["viewport"],
 *   initScript?: ChromePageOptions["initScript"],
 * }} BrowserPageOptions
 *
 * @typedef {{
 *   kind: PageBrowser["kind"],
 *   name: string,
 *   maxConcurrency: number,
 *   readonly tainted: boolean,
 *   runPage: (url: string, options?: BrowserPageOptions) => Promise<string>,
 *   close: () => Promise<void>,
 * }} BrowserSession
 */

/**
 * Starts one reusable browser session behind a unified `runPage` / `close` interface. Chrome and
 * Edge isolate each page in its own DevTools `BrowserContext`; WebDriver browsers reuse one driver
 * sequentially (`maxConcurrency === 1`). Callers must call `close()`.
 *
 * @param {PageBrowser} browser
 * @param {{ domainBlocking3d?: boolean, sessionTimeoutMs?: number, platform?: string,
 *   readIoreg?: () => string, recycleEvery?: number }} [options]
 * @returns {Promise<BrowserSession>}
 */
export async function openBrowserSession(
  browser,
  {
    domainBlocking3d,
    sessionTimeoutMs,
    platform,
    readIoreg,
    recycleEvery,
  } = {},
) {
  if (browser.kind === "chrome") {
    const session = await openChromeSession(browser.command, {
      domainBlocking3d,
    });
    return {
      kind: "chrome",
      name: browser.name,
      maxConcurrency: Infinity,
      get tainted() {
        return session.tainted;
      },
      runPage(
        url,
        {
          timeoutMs,
          onBrowser,
          onPage,
          onGpuProcess,
          viewport,
          initScript,
        } = {},
      ) {
        return session.runPage(url, {
          timeoutMs,
          onBrowser,
          onPage,
          onGpuProcess,
          viewport,
          initScript,
        });
      },
      close: () => session.close(),
    };
  }
  const session = await openWebDriverSession(browser.webdriver, {
    sessionTimeoutMs,
    platform,
    readIoreg,
    recycleEvery,
  });
  return {
    kind: "webdriver",
    name: browser.name,
    maxConcurrency: session.maxConcurrency,
    get tainted() {
      return session.tainted;
    },
    runPage(url, { timeoutMs, onBrowser } = {}) {
      return session.runPage(url, { timeoutMs, onBrowser });
    },
    close: () => session.close(),
  };
}

/**
 * Resolves to the page's title. `onPage` and `onGpuProcess` apply to Chrome only.
 *
 * @param {PageBrowser} browser
 * @param {string} url
 * @param {BrowserPageOptions & { domainBlocking3d?: boolean }} [options]
 * @returns {Promise<string>}
 */
export function runBrowserPage(
  browser,
  url,
  {
    timeoutMs,
    onBrowser,
    onPage,
    onGpuProcess,
    viewport,
    initScript,
    domainBlocking3d,
  } = {},
) {
  return browser.kind === "chrome"
    ? runChromePage(browser.command, url, {
        timeoutMs,
        onBrowser,
        onPage,
        onGpuProcess,
        viewport,
        initScript,
        domainBlocking3d,
      })
    : runWebDriverPage(browser.webdriver, url, { timeoutMs, onBrowser });
}
