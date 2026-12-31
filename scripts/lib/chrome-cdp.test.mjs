import assert from "node:assert/strict";
import test from "node:test";

import { spawn } from "node:child_process";
import { EventEmitter } from "node:events";
import { chmod, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, posix, win32 } from "node:path";

import { BrowserStartError } from "./browser-errors.mjs";
import {
  browserForCheck,
  Cdp,
  chromeArguments,
  chromeExecutable,
  chromeGpuMode,
  edgeExecutable,
  fromThisMachine,
  gpuProcessEnvironment,
  gpuProcessRecord,
  openChromeSession,
  runWithGpuProcessRerun,
  reportSkippedBrowser,
  runChromePage,
  servedFile,
  skippedCasesSummary,
  stopChrome,
} from "./chrome-cdp.mjs";

const only =
  (...paths) =>
  (candidate) =>
    paths.includes(candidate);

test("Chrome or Chromium is found where each platform installs it", () => {
  for (const path of [
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium-browser",
    "/snap/bin/chromium",
  ])
    assert.equal(
      chromeExecutable({ env: {}, platform: "linux", exists: only(path) }),
      path,
    );
  assert.equal(
    chromeExecutable({
      env: {},
      platform: "linux",
      exists: only("/snap/bin/chromium", "/usr/bin/google-chrome"),
    }),
    "/usr/bin/google-chrome",
  );
  const windows = {
    PROGRAMFILES: "C:\\Program Files",
    "PROGRAMFILES(X86)": "C:\\Program Files (x86)",
    LOCALAPPDATA: "C:\\Users\\a\\AppData\\Local",
  };
  for (const path of [
    "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
    "C:\\Users\\a\\AppData\\Local\\Google\\Chrome\\Application\\chrome.exe",
  ])
    assert.equal(
      chromeExecutable({ env: windows, platform: "win32", exists: only(path) }),
      path,
    );
  assert.equal(
    chromeExecutable({
      env: {},
      platform: "darwin",
      exists: only("/Applications/Chromium.app/Contents/MacOS/Chromium"),
    }),
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
  );
  assert.equal(
    chromeExecutable({
      env: { HOME: "/Users/a" },
      platform: "darwin",
      exists: only(
        "/Users/a/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      ),
    }),
    "/Users/a/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  );
  assert.equal(
    chromeExecutable({
      env: { ALPHA2_PARITY_CHROME: "/opt/chrome" },
      platform: "linux",
      exists: () => false,
    }),
    "/opt/chrome",
  );
});

test("Edge is found where Windows and macOS install it", () => {
  const windows = {
    PROGRAMFILES: "C:\\Program Files",
    "PROGRAMFILES(X86)": "C:\\Program Files (x86)",
  };
  for (const path of [
    "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
    "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
  ])
    assert.equal(
      edgeExecutable({ env: windows, platform: "win32", exists: only(path) }),
      path,
    );
  const mac = "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge";
  assert.equal(
    edgeExecutable({ env: {}, platform: "darwin", exists: only(mac) }),
    mac,
  );
  assert.equal(
    edgeExecutable({
      env: {},
      platform: "linux",
      exists: only("/usr/bin/microsoft-edge-stable"),
    }),
    "/usr/bin/microsoft-edge-stable",
  );
  assert.equal(
    edgeExecutable({ env: { ALPHA2_EDGE: "/opt/edge" }, exists: () => false }),
    "/opt/edge",
  );
  assert.equal(
    edgeExecutable({ env: windows, platform: "win32", exists: only() }),
    null,
  );
  assert.match(
    reportSkippedBrowser("the check", "suite", windows, {
      platform: "win32",
      exists: only(
        "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
      ),
    }),
    /no Chrome found; set ALPHA2_PARITY_CHROME to a Chrome executable, or run Edge with --browser edge$/,
  );
  assert.match(
    reportSkippedBrowser("the check", "suite", windows, {
      platform: "win32",
      exists: only(),
    }),
    /a Chrome executable$/,
  );
});

test("chrome picks the machine GPU on macOS and Windows and SwiftShader on Linux unless the run names a mode", () => {
  const swiftShader = {
    mode: "swiftshader",
    flags: ["--enable-unsafe-swiftshader", "--use-angle=swiftshader"],
  };
  assert.deepEqual(chromeGpuMode({ env: {}, platform: "linux" }), swiftShader);
  assert.deepEqual(chromeGpuMode({ env: {}, platform: "darwin" }), {
    mode: "machine",
    flags: ["--use-angle=metal"],
  });
  assert.deepEqual(chromeGpuMode({ env: {}, platform: "win32" }), {
    mode: "machine",
    flags: [],
  });
  for (const platform of /** @type {NodeJS.Platform[]} */ ([
    "linux",
    "darwin",
    "win32",
  ])) {
    assert.deepEqual(
      chromeGpuMode({ env: { ALPHA2_CHROME_GPU: "swiftshader" }, platform }),
      swiftShader,
    );
    assert.deepEqual(
      chromeGpuMode({ env: { ALPHA2_CHROME_GPU: "none" }, platform }),
      {
        mode: "none",
        flags: ["--disable-gpu", "--disable-software-rasterizer"],
      },
    );
    assert.deepEqual(
      chromeGpuMode({
        env: {
          ALPHA2_CHROME_GPU: "none",
          ALPHA2_CHROME_GPU_FLAGS:
            " --use-angle=vulkan  --enable-features=Vulkan ",
        },
        platform,
      }),
      {
        mode: "custom",
        flags: ["--use-angle=vulkan", "--enable-features=Vulkan"],
      },
    );
    assert.deepEqual(
      chromeGpuMode({ env: { ALPHA2_CHROME_GPU_FLAGS: "" }, platform }),
      { mode: "custom", flags: [] },
    );
    assert.deepEqual(
      chromeGpuMode({ env: { ALPHA2_BROWSER_SETTINGS: "stock" }, platform }),
      { mode: "stock", flags: [] },
    );
    assert.throws(
      () => chromeGpuMode({ env: { ALPHA2_CHROME_GPU: "hardware" }, platform }),
      /unknown ALPHA2_CHROME_GPU "hardware": expected machine, swiftshader, none/,
    );
  }
  const headed = {
    ALPHA2_CHROME_GPU: "machine",
    ALPHA2_BROWSER_HEADED: "1",
    DISPLAY: ":1",
  };
  const dri3 = () => ({ tool: true, opened: true, dri3: true });
  assert.deepEqual(
    chromeGpuMode({ env: headed, platform: "linux", extensions: dri3 }),
    {
      mode: "machine",
      flags: [
        "--use-angle=vulkan",
        "--enable-features=Vulkan,VulkanFromANGLE",
        "--ignore-gpu-blocklist",
      ],
    },
  );
  const startError = (pattern) => (error) =>
    error instanceof BrowserStartError && pattern.test(error.message);
  for (const env of [
    { ALPHA2_CHROME_GPU: "machine", DISPLAY: ":1" },
    { ALPHA2_CHROME_GPU: "machine", ALPHA2_BROWSER_HEADED: "1" },
  ])
    assert.throws(
      () => chromeGpuMode({ env, platform: "linux", extensions: dri3 }),
      startError(/needs a headed browser on a DRI3 display/),
    );
  assert.throws(
    () =>
      chromeGpuMode({
        env: headed,
        platform: "linux",
        extensions: () => ({ tool: true, opened: true, dri3: false }),
      }),
    startError(/DISPLAY :1 has no DRI3 \(Xvfb\)/),
  );
  assert.throws(
    () =>
      chromeGpuMode({
        env: headed,
        platform: "linux",
        extensions: () => ({ tool: true, opened: false, dri3: false }),
      }),
    startError(/DISPLAY :1 cannot be opened/),
  );
  assert.equal(
    chromeGpuMode({
      env: headed,
      platform: "linux",
      extensions: () => ({ tool: false, opened: false, dri3: false }),
    }).mode,
    "machine",
  );
  assert.throws(
    () =>
      chromeGpuMode({
        env: { ALPHA2_BROWSER_SETTINGS: "user" },
        platform: "linux",
      }),
    /unknown ALPHA2_BROWSER_SETTINGS "user": expected harness, stock/,
  );
});

test("stock settings pass no harness or GPU flag", () => {
  const gpuFlags = ["--use-angle=metal"];
  const profile = "/tmp/alpha2-chrome-x";
  const stock = chromeArguments({
    settings: "stock",
    gpuFlags,
    headed: false,
    profile,
    platform: "linux",
  });
  assert.deepEqual(stock, [
    "--headless=new",
    "--disable-backgrounding-occluded-windows",
    "--no-first-run",
    "--password-store=basic",
    "--remote-debugging-port=0",
    "--user-data-dir=/tmp/alpha2-chrome-x",
    "about:blank",
  ]);
  const harness = chromeArguments({
    settings: "harness",
    gpuFlags,
    headed: true,
    profile,
  });
  assert.ok(!harness.includes("--headless=new"));
  for (const flag of [
    "--no-sandbox",
    "--disable-gpu-sandbox",
    "--enable-unsafe-webgpu",
    "--disable-domain-blocking-for-3d-apis",
    "--autoplay-policy=no-user-gesture-required",
    "--use-angle=metal",
  ]) {
    assert.ok(harness.includes(flag), flag);
    assert.ok(!stock.includes(flag), flag);
  }
});

test("only Windows Chrome is told to stay in the process that was started", () => {
  const flags = (platform) =>
    chromeArguments({
      settings: "stock",
      gpuFlags: [],
      headed: false,
      profile: "x",
      platform,
    });
  assert.ok(flags("win32").includes("--do-not-de-elevate"));
  assert.ok(!flags("darwin").includes("--do-not-de-elevate"));
});

test(
  "a start error carries the tail of Chrome's stderr",
  { skip: process.platform === "win32" && "the fake Chrome is a shell script" },
  async () => {
    const directory = await mkdtemp(join(tmpdir(), "alpha2-fake-chrome-"));
    try {
      const command = join(directory, "chrome");
      await writeFile(
        command,
        '#!/bin/sh\nfor i in $(seq 1 20); do echo "line $i" >&2; done\nexit 2\n',
      );
      await chmod(command, 0o755);
      await assert.rejects(
        runChromePage(command, "about:blank", { timeoutMs: 5_000 }),
        (error) => {
          assert.ok(error instanceof BrowserStartError);
          const lines = Array.from(
            { length: 10 },
            (_, index) => `line ${index + 11}`,
          );
          assert.equal(
            error.message,
            `Chrome exited 2; Chrome said: ${lines.join(" | ")}`,
          );
          return true;
        },
      );
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
  },
);

test("a Chrome that exits before its endpoint fails with a start error", async () => {
  // Node refuses Chrome's flags and exits 9 without the DevTools line.
  await assert.rejects(
    runChromePage(process.execPath, "about:blank", { timeoutMs: 5_000 }),
    (error) =>
      error instanceof BrowserStartError &&
      /Chrome exited 9/.test(error.message),
  );
  await assert.rejects(
    runChromePage(join(tmpdir(), "alpha2-no-such-chrome"), "about:blank", {
      timeoutMs: 5_000,
    }),
    (error) =>
      error instanceof BrowserStartError &&
      /could not start/.test(error.message),
  );
});

test("without Chrome a check skips its browser half unless the run requires it", () => {
  /** @type {import("./chrome-cdp.mjs").BrowserLookup} */
  const none = { platform: "linux", exists: () => false };
  assert.equal(browserForCheck({ ...none, env: {} }), null);
  assert.throws(
    () => browserForCheck({ ...none, env: { ALPHA2_REQUIRE: "wasm,browser" } }),
    /no Chrome found.*browser is required by ALPHA2_REQUIRE/,
  );
  assert.equal(
    browserForCheck({
      platform: "linux",
      exists: only("/snap/bin/chromium"),
      env: { ALPHA2_REQUIRE: "browser" },
    }),
    "/snap/bin/chromium",
  );
});

test("a run's end lists each case the browser could not run, with its reason", () => {
  assert.equal(skippedCasesSummary([]), "");
  assert.equal(
    skippedCasesSummary([
      {
        name: "webgpu-video-frame",
        reason: "this browser lost WebGPU importing a VideoFrame (Destroyed)",
      },
      {
        name: "audio-decoder",
        reason: "this browser has no WebCodecs AudioDecoder",
      },
    ]),
    [
      "2 case(s) skipped: this browser cannot run them; ALPHA2_REQUIRE fails the ones it names",
      "  webgpu-video-frame: this browser lost WebGPU importing a VideoFrame (Destroyed)",
      "  audio-decoder: this browser has no WebCodecs AudioDecoder",
      "",
    ].join("\n"),
  );
});

test("a static server sends the repository's files on Windows as on POSIX, and nothing outside it", () => {
  for (const [
    path,
    root,
    sep,
  ] of /** @type {[typeof win32, string, string][]} */ ([
    [win32, "C:\\work\\alpha2", "\\"],
    [posix, "/work/alpha2", "/"],
  ])) {
    const inside = (...parts) => [root, ...parts].join(sep);
    for (const [pathname, expected] of [
      [
        "/packages/js/alpha2/wasm/alpha2_wasm.js",
        inside("packages", "js", "alpha2", "wasm", "alpha2_wasm.js"),
      ],
      [
        "/tests/cases/host-parity-complex-project.json",
        inside("tests", "cases", "host-parity-complex-project.json"),
      ],
      [
        "/node_modules/mediabunny/dist/mediabunny.mjs",
        inside("node_modules", "mediabunny", "dist", "mediabunny.mjs"),
      ],
      [
        "/tests/name%20with%20space.json",
        inside("tests", "name with space.json"),
      ],
      ["/..hidden", null],
      ["/.git/config", null],
      ["/.private/notes.md", null],
      ["/packages/.cache/file.js", null],
      ["/%2egit/config", null],
      ["/../secret", null],
      ["/tests/../../secret", null],
      ["/%2e%2e/secret", null],
      ["/%E0%A4%A", null],
    ]) {
      assert.equal(
        servedFile(root, pathname, path),
        expected,
        `${root} ${pathname}`,
      );
    }
  }
  // `relative` cannot climb to another drive, but it is still outside.
  assert.equal(servedFile("C:\\work\\alpha2", "/D:/secret", win32), null);
});

test("a static server answers only requests addressed to this machine", () => {
  for (const host of [
    "127.0.0.1:8080",
    "localhost:8080",
    "LOCALHOST:8080",
    "[::1]:8080",
  ])
    assert.equal(fromThisMachine(host, 8080), true, host);
  for (const host of [
    "attacker.example:8080",
    "127.0.0.1:8081",
    "localhost",
    "127.0.0.1.attacker.example:8080",
    undefined,
  ])
    assert.equal(fromThisMachine(host, 8080), false, String(host));
});

// These start a real Chrome.
const chrome = chromeExecutable();
const page = (script) =>
  `data:text/html,${encodeURIComponent(`<title>pending</title><script>${script}</script>`)}`;

async function settled(start, watchdogMs) {
  let opened = null;
  const outcome = await Promise.race([
    start(() => {
      opened = Date.now();
    }).then(
      (value) => ({ value }),
      (error) => ({ error: error.message }),
    ),
    new Promise((resolve) =>
      setTimeout(() => resolve({ hung: true }), watchdogMs).unref(),
    ),
  ]);
  return {
    ...outcome,
    seconds: opened === null ? null : (Date.now() - opened) / 1000,
  };
}

test(
  "a page whose main thread never yields times out",
  { skip: chrome === null && "no Chrome on this machine" },
  async () => {
    const timeoutMs = 3_000;
    const outcome = await settled(
      (onPage) =>
        runChromePage(
          /** @type {string} */ (chrome),
          page("setTimeout(() => { for (;;) {} }, 200);"),
          {
            timeoutMs,
            onPage,
          },
        ),
      90_000,
    );
    assert.equal(outcome.hung, undefined, "the check never ended");
    assert.match(outcome.error, /browser page timed out/);
    // Generous so only a check that outlives its timeout fails.
    assert.ok(outcome.seconds < timeoutMs / 1000 + 10, `${outcome.seconds} s`);
  },
);

test(
  "a renderer that crashes ends the page with that reason",
  { skip: chrome === null && "no Chrome on this machine" },
  async () => {
    const timeoutMs = 20_000;
    const outcome = await settled(
      (opened) =>
        runChromePage(/** @type {string} */ (chrome), page(""), {
          timeoutMs,
          onPage: (cdp, sessionId) => {
            opened();
            cdp.send("Page.crash", {}, sessionId).catch(() => {});
          },
        }),
      90_000,
    );
    assert.equal(outcome.hung, undefined, "the check never ended");
    assert.match(outcome.error, /crashed|closed/);
    assert.ok(outcome.seconds < timeoutMs / 1000 + 10, `${outcome.seconds} s`);
  },
);

test(
  "a page that reports returns its report",
  { skip: chrome === null && "no Chrome on this machine" },
  async () => {
    const outcome = await settled(
      (onPage) =>
        runChromePage(
          /** @type {string} */ (chrome),
          page(
            "document.title = encodeURIComponent(JSON.stringify({ ok: true }));",
          ),
          { timeoutMs: 10_000, onPage },
        ),
      90_000,
    );
    assert.equal(outcome.value, encodeURIComponent('{"ok":true}'));
  },
);

test(
  "a closed session leaves nothing in the temp folder",
  {
    skip:
      (process.platform !== "linux" &&
        "only Linux lets the temp folder follow TMPDIR into the profile") ||
      (chrome === null && "no Chrome on this machine"),
  },
  async () => {
    const shortEnoughForChromesSocket = "/tmp/alpha2-chrome-temp-";
    const directory = await mkdtemp(shortEnoughForChromesSocket);
    const { TMPDIR } = process.env;
    process.env.TMPDIR = directory;
    try {
      const session = await openChromeSession(/** @type {string} */ (chrome));
      try {
        await session.runPage(
          page(
            "document.title = encodeURIComponent(JSON.stringify({ ok: true }));",
          ),
          { timeoutMs: 30_000 },
        );
      } finally {
        await session.close();
      }
      assert.deepEqual(await readdir(directory), []);
    } finally {
      if (TMPDIR === undefined) delete process.env.TMPDIR;
      else process.env.TMPDIR = TMPDIR;
      await rm(directory, { recursive: true, force: true });
    }
  },
);

function recordingSpawn() {
  const calls = [];
  const spawnProcess = (command, args) => {
    calls.push([command, ...args]);
    const killer = new EventEmitter();
    setImmediate(() => killer.emit("exit", 0));
    return killer;
  };
  return { calls, spawnProcess };
}

test("stopping a Chrome that already exited on Windows ends no process tree", async () => {
  // The PID may be reused by now, so `taskkill /T` must not run.
  const child = spawn(process.execPath, ["-e", "process.exit(1)"], {
    stdio: ["ignore", "ignore", "pipe"],
  });
  await new Promise((resolveExit) => child.once("exit", resolveExit));
  const { calls, spawnProcess } = recordingSpawn();
  await stopChrome(child, { platform: "win32", spawnProcess });
  assert.deepEqual(calls, []);
});

test("stopping a running Chrome on Windows ends its process tree", async () => {
  const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], {
    stdio: ["ignore", "ignore", "pipe"],
  });
  const { calls, spawnProcess } = recordingSpawn();
  await stopChrome(child, { platform: "win32", spawnProcess });
  assert.deepEqual(calls, [
    ["taskkill", "/T", "/F", "/PID", String(child.pid)],
  ]);
  assert.ok(child.exitCode !== null || child.signalCode !== null);
});

test("a changed GPU process id marks the page as environment", () => {
  const changed = gpuProcessRecord({ startPid: 40, endPid: 52, exits: 0 });
  assert.equal(changed.restarted, true);
  const marked = gpuProcessEnvironment(changed, { error: "device lost" });
  assert.ok(marked);
  assert.equal(marked.capability, "browser-gpu-process");
  assert.match(marked.skipped, /^gpu-process-restarted: .*from 40 to 52/);
  assert.equal(marked.page, "device lost");
  assert.equal(marked.ok, undefined);
  const logged = gpuProcessRecord({ startPid: 52, endPid: 52, exits: 1 });
  const loggedSkip = gpuProcessEnvironment(logged, { ok: true });
  assert.ok(loggedSkip);
  assert.match(loggedSkip.skipped, /logged 1 GPU process exit/);
  for (const record of [
    gpuProcessRecord({ startPid: null, endPid: 52, exits: 0 }),
    gpuProcessRecord({ startPid: 40, endPid: undefined, exits: 0 }),
    gpuProcessRecord({ startPid: 40, endPid: 40, exits: 0 }),
  ]) {
    assert.equal(record.restarted, false);
    assert.equal(gpuProcessEnvironment(record, { ok: true }), null);
  }
  assert.equal(gpuProcessEnvironment(undefined, { ok: true }), null);
});

test("a page's own result decides, and a failure during a GPU process restart reruns once", async () => {
  const restart = gpuProcessRecord({ startPid: 40, endPid: 52, exits: 1 });
  const lost = gpuProcessRecord({
    startPid: null,
    endPid: 52,
    exits: 1,
    exitsBeforePage: 1,
  });
  const clean = gpuProcessRecord({ startPid: 40, endPid: 40, exits: 0 });
  const runs = (...attempts) => {
    const queue = [...attempts];
    const run = async () => {
      run.count += 1;
      return queue.shift();
    };
    run.count = 0;
    return run;
  };

  const okDuring = runs({ result: { ok: true }, gpuProcess: restart });
  assert.deepEqual(await runWithGpuProcessRerun(okDuring), {
    ok: true,
    gpuProcess: restart,
  });
  assert.equal(okDuring.count, 1);

  const twice = runs(
    { result: { error: "device lost" }, gpuProcess: restart },
    { error: new Error("browser page timed out"), gpuProcess: restart },
  );
  const failed = await runWithGpuProcessRerun(twice);
  assert.equal(twice.count, 2);
  assert.equal(failed.skipped, undefined);
  assert.match(
    failed.error,
    /failed in two browsers; .*browser page timed out/,
  );
  assert.deepEqual(failed.attempts, [
    { page: { error: "device lost" }, gpuProcess: restart },
    { page: "browser page timed out", gpuProcess: restart },
  ]);

  const recovered = await runWithGpuProcessRerun(
    runs(
      { error: new Error("browser page timed out"), gpuProcess: restart },
      { result: { ok: true, frames: 3 }, gpuProcess: clean },
    ),
  );
  assert.deepEqual(recovered, {
    ok: true,
    frames: 3,
    gpuProcess: clean,
    firstAttempt: { page: "browser page timed out", gpuProcess: restart },
  });

  const lostTwice = await runWithGpuProcessRerun(
    runs(
      { error: new Error("browser page timed out"), gpuProcess: lost },
      { result: { error: "no adapter" }, gpuProcess: lost },
    ),
  );
  assert.equal(lostTwice.capability, "browser-gpu-process");
  assert.match(lostTwice.skipped, /^gpu-process-lost: /);

  // Without a restart, the page's failure is the case's and a thrown error stays thrown.
  const plain = runs({ result: { error: "wrong pixels" }, gpuProcess: clean });
  assert.deepEqual(await runWithGpuProcessRerun(plain), {
    error: "wrong pixels",
  });
  assert.equal(plain.count, 1);
  await assert.rejects(
    runWithGpuProcessRerun(runs({ error: new Error("crashed") })),
    /crashed/,
  );

  // Exits a case declares as its own are no restart.
  const caused = runs({
    result: { error: "wrong pixels" },
    gpuProcess: restart,
  });
  assert.deepEqual(await runWithGpuProcessRerun(caused, 1), {
    error: "wrong pixels",
    gpuProcess: restart,
  });
  assert.equal(caused.count, 1);
  const beyond = runs(
    { result: { error: "device lost" }, gpuProcess: { ...restart, exits: 2 } },
    { result: { ok: true }, gpuProcess: { ...restart, exits: 1 } },
  );
  assert.equal((await runWithGpuProcessRerun(beyond, 1)).ok, true);
  assert.equal(beyond.count, 2);
});

test("stopping Chrome waits for every process it reported", async () => {
  const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], {
    stdio: ["ignore", "ignore", "pipe"],
  });
  let polls = 0;
  const asked = [];
  const alive = async (pid) => {
    asked.push(pid);
    if (pid === 7) return ++polls <= 3;
    return false;
  };
  const started = Date.now();
  await stopChrome(child, { pids: [7, 8], alive });
  assert.equal(polls, 4);
  assert.ok(asked.includes(8));
  assert.ok(child.exitCode !== null || child.signalCode !== null);
  const stuck = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], {
    stdio: ["ignore", "ignore", "pipe"],
  });
  const before = Date.now();
  await stopChrome(stuck, { pids: [9], alive: async () => true, waitMs: 600 });
  assert.ok(Date.now() - before < 3_000);
  assert.ok(Date.now() - started < 10_000);
});

class FakeSocket extends EventTarget {
  sent = [];
  closed = false;

  send(data) {
    this.sent.push(JSON.parse(data));
  }

  emitMessage(payload) {
    this.dispatchEvent(
      new MessageEvent("message", { data: JSON.stringify(payload) }),
    );
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.dispatchEvent(new Event("close"));
  }
}

test("Cdp routes events and target crashes only to the owning session", async () => {
  const socket = new FakeSocket();
  const cdp = new Cdp(socket);
  cdp.watchSession("s1");
  cdp.watchSession("s2");
  const seen1 = [];
  const seen2 = [];
  cdp.onSessionEvent("s1", (message) => seen1.push(message.method));
  cdp.onSessionEvent("s2", (message) => seen2.push(message.method));

  const call1 = cdp.send("Runtime.evaluate", { expression: "1" }, "s1");
  const call2 = cdp.send("Runtime.evaluate", { expression: "2" }, "s2");
  const within1 = cdp.within(new Promise(() => {}), 5_000, "setup", "s1");

  socket.emitMessage({ method: "Page.loadEventFired", sessionId: "s2" });
  assert.deepEqual(seen1, []);
  assert.deepEqual(seen2, ["Page.loadEventFired"]);

  socket.emitMessage({ method: "Inspector.targetCrashed", sessionId: "s1" });
  await assert.rejects(call1, /the browser page crashed/);
  await assert.rejects(within1, /the browser page crashed/);
  await assert.rejects(
    cdp.send("Runtime.evaluate", {}, "s1"),
    /the browser page crashed/,
  );

  const id2 = socket.sent.find((entry) => entry.sessionId === "s2").id;
  socket.emitMessage({ id: id2, result: { result: { value: "ok" } } });
  assert.deepEqual(await call2, { result: { value: "ok" } });
  assert.equal(cdp.closed, false);

  const pendingAfter = cdp.send("Runtime.evaluate", {}, "s2");
  socket.close();
  assert.equal(cdp.closed, true);
  await assert.rejects(pendingAfter, /Chrome closed the DevTools connection/);
});

const fakeChromeCdpScript = `
import { createHash } from "node:crypto";
import { appendFileSync } from "node:fs";
import { createServer } from "node:http";

const logPath = process.env.FAKE_CHROME_LOG;
const note = (entry) => appendFileSync(logPath, JSON.stringify(entry) + "\\n");
let nextId = 0;
const sessions = new Map();

function encodeTextFrame(text) {
  const payload = Buffer.from(text, "utf8");
  if (payload.length < 126) {
    return Buffer.concat([Buffer.from([0x81, payload.length]), payload]);
  }
  const header = Buffer.alloc(4);
  header[0] = 0x81;
  header[1] = 126;
  header.writeUInt16BE(payload.length, 2);
  return Buffer.concat([header, payload]);
}

function parseFrames(buffer, onMessage) {
  let offset = 0;
  while (offset + 2 <= buffer.length) {
    const first = buffer[offset];
    const second = buffer[offset + 1];
    const masked = (second & 0x80) !== 0;
    let length = second & 0x7f;
    let cursor = offset + 2;
    if (length === 126) {
      if (cursor + 2 > buffer.length) break;
      length = buffer.readUInt16BE(cursor);
      cursor += 2;
    } else if (length === 127) {
      if (cursor + 8 > buffer.length) break;
      length = Number(buffer.readBigUInt64BE(cursor));
      cursor += 8;
    }
    const maskBytes = masked ? 4 : 0;
    if (cursor + maskBytes + length > buffer.length) break;
    const mask = masked ? buffer.subarray(cursor, cursor + 4) : null;
    cursor += maskBytes;
    const payload = Buffer.from(buffer.subarray(cursor, cursor + length));
    if (mask) {
      for (let i = 0; i < payload.length; i += 1) payload[i] ^= mask[i % 4];
    }
    offset = cursor + length;
    if ((first & 0x0f) === 0x01) onMessage(payload.toString("utf8"));
  }
  return buffer.subarray(offset);
}

const server = createServer();
server.on("upgrade", (request, socket) => {
  const key = request.headers["sec-websocket-key"];
  const accept = createHash("sha1")
    .update(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11")
    .digest("base64");
  socket.write(
    "HTTP/1.1 101 Switching Protocols\\r\\n" +
      "Upgrade: websocket\\r\\n" +
      "Connection: Upgrade\\r\\n" +
      "Sec-WebSocket-Accept: " + accept + "\\r\\n\\r\\n",
  );
  const send = (payload) => socket.write(encodeTextFrame(JSON.stringify(payload)));
  let buffer = Buffer.alloc(0);
  socket.on("data", (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    buffer = parseFrames(buffer, (raw) => {
      const msg = JSON.parse(raw);
      note({ method: msg.method, params: msg.params, sessionId: msg.sessionId ?? null });
      if (msg.method === "Browser.getVersion") {
        send({ id: msg.id, result: { product: "Chrome/130.0.0.0", userAgent: "FakeChrome" } });
        return;
      }
      if (msg.method === "SystemInfo.getProcessInfo") {
        send({ id: msg.id, result: { processInfo: [{ id: process.pid, type: "browser" }, { id: 9001, type: "gpu" }] } });
        return;
      }
      if (msg.method === "Target.createBrowserContext") {
        send({ id: msg.id, result: { browserContextId: "ctx-" + (++nextId) } });
        return;
      }
      if (msg.method === "Target.createTarget") {
        send({ id: msg.id, result: { targetId: "tgt-" + (++nextId) } });
        return;
      }
      if (msg.method === "Target.attachToTarget") {
        const sid = "sid-" + (++nextId);
        sessions.set(sid, { url: "about:blank", title: "pending" });
        send({ id: msg.id, result: { sessionId: sid } });
        return;
      }
      if (msg.method === "Page.navigate") {
        const state = sessions.get(msg.sessionId);
        state.url = msg.params.url;
        send({ id: msg.id, result: {} });
        if (state.url.includes("crash")) {
          setTimeout(() => send({ method: "Inspector.targetCrashed", sessionId: msg.sessionId }), 30);
        } else if (state.url.includes("gpu-exit")) {
          process.stderr.write("GPU process exited unexpectedly: exit_code=1\\n");
          state.title = encodeURIComponent(JSON.stringify({ ok: true, url: state.url }));
        } else if (state.url.includes("hang")) {
          state.title = "pending";
        } else {
          setTimeout(() => {
            state.title = encodeURIComponent(JSON.stringify({ ok: true, url: state.url }));
          }, 50);
        }
        return;
      }
      if (msg.method === "Runtime.evaluate") {
        const state = sessions.get(msg.sessionId);
        send({ id: msg.id, result: { result: { value: state?.title ?? "" } } });
        return;
      }
      send({ id: msg.id, result: {} });
    });
  });
});

server.listen(0, "127.0.0.1", () => {
  const { port } = server.address();
  process.stderr.write("DevTools listening on ws://127.0.0.1:" + port + "/devtools/browser/fake\\n");
});
`;

async function withFakeChromeCdp(run) {
  const directory = await mkdtemp(join(tmpdir(), "alpha2-fake-cdp-"));
  const previousLog = process.env.FAKE_CHROME_LOG;
  try {
    const serverScript = join(directory, "server.mjs");
    const wrapper = join(directory, "chrome");
    const logPath = join(directory, "log.jsonl");
    await writeFile(serverScript, fakeChromeCdpScript);
    await writeFile(logPath, "");
    await writeFile(
      wrapper,
      `#!/bin/sh\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(serverScript)} "$@"\n`,
    );
    await chmod(wrapper, 0o755);
    process.env.FAKE_CHROME_LOG = logPath;
    const outcome = await run(wrapper);
    const entries = (
      await (await import("node:fs/promises")).readFile(logPath, "utf8")
    )
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line));
    return { outcome, entries };
  } finally {
    if (previousLog === undefined) delete process.env.FAKE_CHROME_LOG;
    else process.env.FAKE_CHROME_LOG = previousLog;
    await rm(directory, { recursive: true, force: true });
  }
}

test(
  "openChromeSession isolates concurrent BrowserContexts, disposes on crash and timeout, and tracks GPU exits",
  { skip: process.platform === "win32" && "the fake Chrome is a shell script" },
  async () => {
    const { entries } = await withFakeChromeCdp(async (command) => {
      const session = await openChromeSession(command);
      try {
        assert.equal(session.version().product, "Chrome/130.0.0.0");
        assert.equal(session.tainted, false);

        const [okResult, crashResult] = await Promise.allSettled([
          session.runPage("http://127.0.0.1/good", { timeoutMs: 5_000 }),
          session.runPage("http://127.0.0.1/crash", { timeoutMs: 5_000 }),
        ]);
        assert.equal(okResult.status, "fulfilled");
        assert.deepEqual(JSON.parse(decodeURIComponent(okResult.value)), {
          ok: true,
          url: "http://127.0.0.1/good",
        });
        assert.equal(crashResult.status, "rejected");
        assert.match(crashResult.reason.message, /the browser page crashed/);
        assert.equal(session.tainted, false);

        await assert.rejects(
          session.runPage("http://127.0.0.1/hang", { timeoutMs: 300 }),
          /browser page timed out at pending/,
        );

        /** @type {import("./chrome-cdp.mjs").GpuProcessRecord | undefined} */
        let gpuRecord;
        const afterGpuExit = await session.runPage(
          "http://127.0.0.1/gpu-exit",
          {
            timeoutMs: 5_000,
            onGpuProcess: (record) => (gpuRecord = record),
          },
        );
        assert.equal(JSON.parse(decodeURIComponent(afterGpuExit)).ok, true);
        assert.ok(gpuRecord);
        assert.equal(gpuRecord.restarted, true);
        assert.equal(gpuRecord.exits, 1);
        assert.equal(session.gpuProcessExits(), 1);
        assert.equal(session.tainted, true);
      } finally {
        await session.close();
      }
    });

    const createdContexts = entries.filter(
      (entry) => entry.method === "Target.createBrowserContext",
    );
    const disposedContexts = entries.filter(
      (entry) => entry.method === "Target.disposeBrowserContext",
    );
    const closedTargets = entries.filter(
      (entry) => entry.method === "Target.closeTarget",
    );
    assert.equal(createdContexts.length, 4);
    assert.equal(disposedContexts.length, 4);
    assert.equal(closedTargets.length, 4);
  },
);
