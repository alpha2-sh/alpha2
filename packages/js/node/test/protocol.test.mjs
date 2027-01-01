import assert from "node:assert/strict";
import {
  chmod,
  cp,
  mkdtemp,
  mkdir,
  readFile,
  realpath,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { readdirSync, readFileSync } from "node:fs";
import { PassThrough } from "node:stream";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import test, { after, afterEach } from "node:test";

import {
  Alpha2AbortError,
  Alpha2GpuInitializationError,
  Alpha2NodeClient as KeptHostsClient,
  Alpha2ProjectValidationError,
  exportProject,
  getCapabilities,
  hostExecutableName,
  resolveHostBinary,
  still,
  stills,
} from "../dist/index.js";
import {
  encodeMessage,
  HOST_MAGIC,
  HostWire,
  MAX_HEADER_BYTES,
} from "../dist/host-wire.js";
import {
  createRequest,
  describeExit,
  loaderRefused,
  parseHostMessage,
  windowsPolicyBlocked,
} from "../dist/protocol.js";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { failureOf } from "alpha2/export-failure";
import { hostTarget, installOpenH264 } from "../dist/index.js";
import { OPENH264_TARGETS } from "../dist/install.js";
import { optionValues } from "./client-options.check.ts";
import { assertScalesBelow } from "../../../../scripts/lib/timing.mjs";
import { decideRetry, RETRY_PROFILES } from "alpha2/export-retry";

const scratchDirectories = [];
const loggingHostPids = [];

/** The module fake hosts import for their protocol I/O. */
const IO = JSON.stringify(new URL("./fake-host-io.mjs", import.meta.url).href);

const clients = new Set();

/** Ends the hosts each test's clients keep, before the test's directory is removed. */
class Alpha2NodeClient extends KeptHostsClient {
  constructor(options) {
    super(options);
    clients.add(this);
  }
}

afterEach(async () => {
  const open = [...clients];
  clients.clear();
  await Promise.all(open.map((client) => client.close()));
});

async function scratch(prefix) {
  const directory = await mkdtemp(join(tmpdir(), prefix));
  scratchDirectories.push(directory);
  return directory;
}

after(async () => {
  // Windows cannot remove a working directory.
  process.chdir(tmpdir());
  for (const file of loggingHostPids) {
    for (const pid of (await startsIn(file)).map(Number)) {
      if (alive(pid)) process.kill(pid);
      await waitUntil(() => !alive(pid), `logging host ${pid} to exit`);
    }
  }
  await Promise.all(
    scratchDirectories.map((directory) =>
      rm(directory, {
        recursive: true,
        force: true,
        maxRetries: 20,
        retryDelay: 100,
      }),
    ),
  );
});

test("shared Rust and Node protocol corpus agrees", async () => {
  const fixtures = JSON.parse(
    await readFile(
      new URL(
        "../../../../tests/cases/host-protocol-corpus.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  for (const fixture of fixtures) {
    assert.equal(typeof fixture.request.requestId, "string", fixture.name);
    assert.equal(typeof fixture.request.operation, "string", fixture.name);
    if (fixture.requestValid) {
      const { protocolVersion, operation, requestId, ...payload } =
        fixture.request;
      assert.deepEqual(
        createRequest(operation, requestId, payload),
        fixture.request,
        fixture.name,
      );
    }
    for (const message of fixture.messages) {
      assert.deepEqual(
        parseHostMessage(JSON.stringify(message)),
        message,
        fixture.name,
      );
      assert.deepEqual(await readFrames(encodeMessage(message).data), {
        messages: [message],
        invalid: [],
      });
    }
  }
});

/** What a wire reads from `frames` written after the magic. */
async function readFrames(frames) {
  const output = new PassThrough();
  const read = { messages: [], invalid: [] };
  const wire = new HostWire(new PassThrough(), output, {
    message: (message) => read.messages.push(message),
    invalid: (cause) => read.invalid.push(cause.message),
    diagnostic: () => {},
    foreign: () => {},
  });
  output.write(Buffer.concat([HOST_MAGIC, frames]));
  await new Promise((resolve) => setImmediate(resolve));
  wire.close();
  return read;
}

test("a header at the host's response limit is awaited and one byte more is refused", async () => {
  assert.equal(MAX_HEADER_BYTES, 256 * 1024 * 1024);
  for (const bytes of [MAX_HEADER_BYTES, MAX_HEADER_BYTES + 1]) {
    const prefix = Buffer.alloc(8);
    prefix.writeUInt32LE(bytes, 0);
    const read = await readFrames(prefix);
    assert.deepEqual(read.messages, []);
    assert.deepEqual(
      read.invalid,
      bytes > MAX_HEADER_BYTES ? [`a frame header of ${bytes} bytes`] : [],
    );
  }
});

test("the client refuses every invalid export request of the corpus before a host starts", async () => {
  const fixtures = JSON.parse(
    await readFile(
      new URL(
        "../../../../tests/cases/host-protocol-corpus.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  const root = await scratch("alpha2-node-corpus-");
  const starts = join(root, "starts");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, STARTED_HOST(starts)),
    concurrency: 1,
  });
  const cases = fixtures.filter(
    (fixture) =>
      !fixture.requestValid && fixture.request.operation === "export",
  );
  assert.ok(cases.length >= 8, String(cases.length));
  for (const fixture of cases) {
    const { protocolVersion, operation, requestId, project, ...fields } =
      fixture.request;
    const error = await client
      .exportProject(exportRequest("/tmp/never-written.mp4", fields))
      .then(
        () => assert.fail(`${fixture.name}: the export resolved`),
        (cause) => cause,
      );
    assert.ok(
      ["INVALID_INPUT", "INVALID_REQUEST"].includes(fixture.expectedErrorCode),
      fixture.name,
    );
    assert.equal(
      error.code,
      "INVALID_INPUT",
      `${fixture.name}: ${error.message}`,
    );
    assert.equal(failureOf(error).code, "INVALID_INPUT", fixture.name);
  }
  assert.deepEqual(await startsIn(starts), []);
});

test("two stills spelled as one file are refused before a host starts", async () => {
  const root = await scratch("alpha2-node-stills-");
  const starts = join(root, "starts");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, STARTED_HOST(starts)),
  });
  const { project } = exportRequest("");
  for (const [first, second] of [
    ["Frame.png", "frame.png"],
    // e-acute composed, and as e and a combining acute accent.
    ["\u00e9.png", "e\u0301.png"],
    ["a.png", "./sub/../a.png"],
  ]) {
    const error = await client
      .stills({
        project,
        assets: {},
        stills: [
          { time: 0, output: join(root, first) },
          { time: 1, output: join(root, second) },
        ],
      })
      .then(
        () => assert.fail(`${first} and ${second}: the stills resolved`),
        (cause) => cause,
      );
    assert.equal(error.code, "INVALID_INPUT", error.message);
    assert.match(error.message, /two stills write one file/);
  }
  assert.deepEqual(await startsIn(starts), []);
});

test("media, resource and font fields not shaped as the host reads them are refused before a host starts", async () => {
  const root = await scratch("alpha2-node-shapes-");
  const starts = join(root, "starts");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, STARTED_HOST(starts)),
  });
  const refusals = [
    [{ fonts: "/staging/fonts/Inter.ttf" }, /fonts/],
    [{ fonts: 5 }, /fonts/],
    [{ fonts: [""] }, /fonts/],
    [{ assets: undefined }, /assets/],
    [{ assets: ["/a.mov"] }, /assets/],
    [{ frames: { seq: "/a.png" } }, /frames for source seq/],
    [{ frames: { seq: ["/a.png", 3] } }, /frames for source seq/],
    [{ frames: [] }, /frames must map/],
    [{ proxies: { a: "/a.proxy.mov" } }, /proxies for source a/],
    [{ proxies: { a: [{ path: "" }] } }, /proxies for source a/],
    [{ resources: { label: "/badge.png" } }, /resources\.label/],
    [{ effectAssets: { lut: 7 } }, /effect asset path for lut/],
    [{ effects: {} }, /effects/],
  ];
  for (const [fields, message] of refusals) {
    const error = await client
      .exportProject(exportRequest(join(root, "never.mp4"), fields))
      .then(
        () => assert.fail(`${JSON.stringify(fields)}: the export resolved`),
        (cause) => cause,
      );
    assert.equal(error.name, "Alpha2HostError", String(error));
    assert.equal(error.code, "INVALID_INPUT", error.message);
    assert.match(error.message, message);
  }
  for (const fields of [
    { assets: [] },
    { frames: { seq: "/a.png" } },
    { proxies: { a: [{}] } },
  ])
    await assert.rejects(
      client.conform({ project: exportRequest("").project, ...fields }),
      { code: "INVALID_INPUT" },
      JSON.stringify(fields),
    );
  assert.equal(
    await client.exportProject(
      exportRequest(join(root, "gap.mp4"), {
        frames: { seq: ["/a.png", null] },
      }),
    ),
    join(root, "gap.mp4"),
  );
  assert.deepEqual(await startsIn(starts), ["unset"]);
});

test("media readiness is the host's conform check, not a guess made here", async () => {
  process.chdir(await scratch("alpha2-node-readiness-"));
  const client = new Alpha2NodeClient({
    hostPath: process.execPath,
    concurrency: 1,
  });
  const base = exportRequest("/tmp/never-written.mp4");
  await assert.rejects(
    client.exportProject({
      ...base,
      project: {
        ...base.project,
        sources: [{ id: "clip-a", kind: "video", locator: "a.mp4" }],
      },
    }),
    (error) => error.code !== "MISSING_INPUT" && error.code !== "INVALID_INPUT",
  );
  await assert.rejects(
    client.exportProject({ ...base, assets: { "clip-a": "" } }),
    (error) => error.code === "INVALID_INPUT" && /clip-a/.test(error.message),
  );
  await assert.rejects(
    client.exportProject({ ...base, media: "draft" }),
    (error) => error.code === "INVALID_INPUT" && /media/.test(error.message),
  );
});

test("a CONFORM_FAILED error carries the host's report", async () => {
  const { parseHostMessage } = await import("../dist/protocol.js");
  const report = {
    purpose: "export_original",
    ready: false,
    sources: [
      {
        source_id: "clip-a",
        selection: { media: "unavailable" },
        issues: [{ kind: "offline", blocking: true }],
      },
    ],
  };
  const message = parseHostMessage(
    JSON.stringify({
      protocolVersion: 2,
      requestId: "r",
      ok: false,
      error: { code: "CONFORM_FAILED", message: "not ready", details: report },
      hostState: "ready",
    }),
  );
  assert.deepEqual(message.error.details, report);
});

test("conform sends the purpose in the spelling the report uses", async () => {
  const root = await scratch("alpha2-node-purpose-");
  const log = join(root, "requests");
  const hostPath = await fakeHost(
    root,
    `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
serve((request) => {
  appendFileSync(${JSON.stringify(log)}, JSON.stringify(request) + "\\n");
  respond(request, { ok: true, result: { catalog: { assets: [] }, report: { purpose: request.purpose, ready: true, sources: [] } } });
});
`,
  );
  const client = new Alpha2NodeClient({ hostPath });
  const project = exportRequest("x.mp4").project;
  const answered = await client.conform({ project, purpose: "preview_proxy" });
  await client.conform({ project, purpose: answered.report.purpose });
  await client.conform({ project });
  const sent = (await readFile(log, "utf8"))
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line).purpose);
  assert.deepEqual(sent, ["preview_proxy", "preview_proxy", "export_original"]);
});

test("a loudness target without a ceiling leaves the ceiling to the host", async () => {
  const root = await scratch("alpha2-node-loudness-");
  const log = join(root, "requests");
  const hostPath = await fakeHost(
    root,
    `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
serve((request) => {
  appendFileSync(${JSON.stringify(log)}, JSON.stringify(request.loudness) + "\\n");
  respond(request, { ok: true, result: {} });
});
`,
  );
  const client = new Alpha2NodeClient({ hostPath });
  await client.exportProject(
    exportRequest(join(root, "out.mp4"), { loudness: { targetLufs: -16 } }),
  );
  assert.deepEqual(JSON.parse(await readFile(log, "utf8")), {
    targetLufs: -16,
  });
  await assert.rejects(
    client.exportProject(
      exportRequest(join(root, "out.mp4"), {
        loudness: { targetLufs: -16, truePeakCeilingDbtp: 1 },
      }),
    ),
    { code: "INVALID_INPUT" },
  );
});

test("binary resolution maps Electron ASAR paths to unpacked resources", async () => {
  const root = await scratch("alpha2-node-test-");
  const unpacked = join(root, "app.asar.unpacked", "bin");
  await mkdir(unpacked, { recursive: true });
  const executable = join(
    unpacked,
    process.platform === "win32" ? "alpha2-host.exe" : "alpha2-host",
  );
  await writeFile(executable, "fixture");
  assert.equal(
    resolveHostBinary({
      hostPath: join(root, "app.asar", "bin", executable.split(/[\\/]/).at(-1)),
    }),
    executable,
  );
});

test("the host executable is named for its platform", () => {
  assert.equal(hostExecutableName("win32"), "alpha2-host.exe");
  assert.equal(hostExecutableName("darwin"), "alpha2-host");
  assert.equal(hostExecutableName("linux"), "alpha2-host");
  assert.equal(
    hostExecutableName(),
    process.platform === "win32" ? "alpha2-host.exe" : "alpha2-host",
  );
});

test("binary resolution finds the platform's executable in Electron resources and ALPHA2_HOST_PATH, and a blank ALPHA2_HOST_PATH is unset", async () => {
  const root = await scratch("alpha2-node-resolve-");
  const name = hostExecutableName();
  const resources = join(root, "resources");
  await mkdir(join(resources, "bin"), { recursive: true });
  await writeFile(join(resources, name), "fixture");
  assert.equal(
    resolveHostBinary({ resourcesPath: resources }),
    join(resources, name),
  );
  await writeFile(join(resources, "bin", name), "fixture");
  assert.equal(
    resolveHostBinary({ resourcesPath: resources }),
    join(resources, "bin", name),
  );
  const saved = process.env.ALPHA2_HOST_PATH;
  process.env.ALPHA2_HOST_PATH = join("resources", name);
  try {
    assert.equal(
      resolveHostBinary({ cwd: root, resourcesPath: join(root, "none") }),
      join(resources, name),
    );
    process.env.ALPHA2_HOST_PATH = join("resources", "missing");
    assert.throws(() => resolveHostBinary({ cwd: root }), {
      code: "HOST_NOT_FOUND",
    });
    for (const blank of ["", " "]) {
      process.env.ALPHA2_HOST_PATH = blank;
      assert.equal(
        resolveHostBinary({ cwd: root, resourcesPath: resources }),
        join(resources, "bin", name),
        JSON.stringify(blank),
      );
    }
    for (const hostPath of ["", " "])
      assert.throws(() => resolveHostBinary({ cwd: root, hostPath }), {
        code: "INVALID_INPUT",
        message: "hostPath must not be empty",
      });
  } finally {
    if (saved === undefined) delete process.env.ALPHA2_HOST_PATH;
    else process.env.ALPHA2_HOST_PATH = saved;
  }
});

test("binary resolution does not look in a cargo target directory, and its not-found message names the native archive", async () => {
  // realpath: the module loader resolves symlinks (macOS /var is /private/var).
  const root = await realpath(await scratch("alpha2-node-checkout-"));
  const name = hostExecutableName();
  const packageDirectory = join(root, "packages", "js", "node");
  await cp(
    resolve(import.meta.dirname, "..", "dist"),
    join(packageDirectory, "dist"),
    { recursive: true },
  );
  await symlink(
    resolve(import.meta.dirname, "..", "..", "..", "..", "node_modules"),
    join(root, "node_modules"),
    "junction",
  );
  await mkdir(join(root, "target", "release"), { recursive: true });
  await writeFile(join(root, "target", "release", name), "fixture");
  const { resolveHostBinary: resolveInCheckout } = await import(
    pathToFileURL(join(packageDirectory, "dist", "index.js")).href
  );
  const saved = { path: process.env.PATH, host: process.env.ALPHA2_HOST_PATH };
  process.env.PATH = "";
  delete process.env.ALPHA2_HOST_PATH;
  try {
    const options = { cwd: root, resourcesPath: join(root, "none") };
    assert.throws(
      () => resolveInCheckout(options),
      (error) => {
        assert.equal(error.code, "HOST_NOT_FOUND");
        assert.match(error.message, /github\.com\/alpha2-sh\/alpha2\/releases/);
        assert.ok(error.message.includes(`bin/${name}`), error.message);
        return true;
      },
    );
    await mkdir(join(packageDirectory, "bin"));
    await writeFile(join(packageDirectory, "bin", name), "fixture");
    assert.equal(
      resolveInCheckout(options),
      join(packageDirectory, "bin", name),
    );
  } finally {
    process.env.PATH = saved.path;
    if (saved.host === undefined) delete process.env.ALPHA2_HOST_PATH;
    else process.env.ALPHA2_HOST_PATH = saved.host;
  }
});

test("project validation error remains a typed host error", () => {
  const error = new Alpha2ProjectValidationError([
    "project id must not be empty",
  ]);
  assert.equal(error.code, "INVALID_INPUT");
  assert.deepEqual(error.problems, ["project id must not be empty"]);
});

test("cancellation settles only after the host process exits", async () => {
  const root = await scratch("alpha2-node-lifecycle-");
  const exitMarker = join(root, "exited");
  const pidFile = join(root, "host.pid");
  const executable = await fakeHost(
    root,
    `import { writeFileSync } from "node:fs";
import { progress, serve } from ${IO};
const exitMarker = ${JSON.stringify(exitMarker)};
writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));
// POSIX only: the host takes a while to exit after SIGTERM, and the client must wait for it. Windows has no SIGTERM; the client's kill ends the process at once.
process.on("SIGTERM", () => {
  setTimeout(() => {
    writeFileSync(exitMarker, "exited");
    process.exit(0);
  }, 100);
});
setInterval(() => {}, 1_000);
// Ignores the cancel and the end of its input.
serve((request) => progress(request, { completed: 0, total: 1 }), { onEnd: () => {} });
`,
  );

  const controller = new AbortController();
  const client = new Alpha2NodeClient({
    hostPath: executable,
    concurrency: 1,
  });
  await assert.rejects(
    client.exportProject(
      exportRequest(join(root, "output.mp4"), {
        signal: controller.signal,
        onProgress: () => controller.abort(),
      }),
    ),
    (error) => error instanceof Alpha2AbortError,
  );
  assertExited(Number(await readFile(pidFile, "utf8")));
  if (process.platform !== "win32")
    assert.equal(await readFile(exitMarker, "utf8"), "exited");
});

/**
 * Logs `start` and `request` lines and answers after `answerMs`. With `ignoreTerm` it survives
 * SIGTERM and the end of its input.
 */
const QUEUE_HOST = (
  log,
  { answerMs = 0, ignoreTerm = false } = {},
) => `import { appendFileSync } from "node:fs";
import { basename } from "node:path";
import { progress, respond, serve } from ${IO};
const record = (line) => appendFileSync(${JSON.stringify(log)}, line + "\\n");
record("start " + process.pid);
process.on("SIGTERM", () => { if (!${ignoreTerm}) process.exit(0); });
if (${ignoreTerm}) setInterval(() => {}, 1_000);
serve((request) => {
  record("request " + basename(request.output));
  progress(request, { phase: "frames", completed: 0, total: 1 });
  setTimeout(() => respond(request, { ok: true, result: { output: request.output } }), ${answerMs});
}, ${ignoreTerm} ? { onEnd: () => {} } : {});
`;

test(
  "an export aborted while it waits for a slot never starts, and the next one still runs",
  { timeout: 10_000 },
  async () => {
    const root = await scratch("alpha2-node-queued-abort-");
    const log = join(root, "log");
    const hostPath = await fakeHost(root, QUEUE_HOST(log, { answerMs: 400 }));
    const client = new Alpha2NodeClient({ hostPath, concurrency: 1 });
    const a = client.exportProject(exportRequest("a.mp4"));
    let aSettled = false;
    a.then(
      () => (aSettled = true),
      () => (aSettled = true),
    );
    const controller = new AbortController();
    const b = client.exportProject(
      exportRequest("b.mp4", { signal: controller.signal }),
    );
    const c = client.exportProject(exportRequest("c.mp4"));
    setTimeout(() => controller.abort(), 50);
    await assert.rejects(b, (error) => error instanceof Alpha2AbortError);
    // a answers 400 ms after its request, so b settles first unless it waited.
    assert.equal(aSettled, false, "the abort waited for the slot");
    assert.deepEqual(await Promise.all([a, c]), ["a.mp4", "c.mp4"]);
    const requests = (await startsIn(log)).filter((line) =>
      line.startsWith("request"),
    );
    assert.deepEqual(requests, ["request a.mp4", "request c.mp4"]);
  },
);

test(
  "a host that stays up through SIGTERM is killed, and the abort settles once it has gone",
  { timeout: 30_000 },
  async () => {
    const root = await scratch("alpha2-node-escalate-");
    const log = join(root, "log");
    const hostPath = await fakeHost(
      root,
      QUEUE_HOST(log, { answerMs: 60_000, ignoreTerm: true }),
    );
    const controller = new AbortController();
    let aborted;
    const settled = await new Alpha2NodeClient({ hostPath })
      .exportProject(
        exportRequest("out.mp4", {
          signal: controller.signal,
          onProgress: () => {
            aborted = Date.now();
            controller.abort();
          },
        }),
      )
      .then(
        () => assert.fail("the export resolved"),
        (cause) => cause,
      );
    const waited = Date.now() - aborted;
    assert.ok(settled instanceof Alpha2AbortError, String(settled));
    // Cancel timeout plus shutdown timeout; the bound only catches an abort that never settles.
    assert.ok(
      waited >= 4_900 && waited < 10_000 + 10_000,
      `settled ${waited} ms after the abort`,
    );
    const pid = Number((await startsIn(log))[0].split(" ")[1]);
    assertExited(pid);
  },
);

test("an abort seen only once the host is ready is refused before the request is written, and the host is kept", async () => {
  const root = await scratch("alpha2-node-abort-at-start-");
  const log = join(root, "log");
  const hostPath = await fakeHost(root, QUEUE_HOST(log));
  let reads = 0;
  const signal = {
    get aborted() {
      reads += 1;
      return reads >= 3;
    },
    addEventListener() {},
    removeEventListener() {},
  };
  const client = new Alpha2NodeClient({ hostPath });
  await assert.rejects(
    client.exportProject(exportRequest("out.mp4", { signal })),
    (error) => error instanceof Alpha2AbortError,
  );
  assert.equal(reads, 3);
  assert.deepEqual(
    (await startsIn(log)).filter((line) => line.startsWith("request")),
    [],
  );
  assert.equal(
    await client.exportProject(exportRequest("next.mp4")),
    "next.mp4",
  );
  const lines = await startsIn(log);
  assert.equal(lines.length, 2, lines.join());
  assert.match(lines[0], /^start /);
  assert.equal(lines[1], "request next.mp4");
});

test("a host whose first request is aborted while it starts serves the next one", async () => {
  const root = await scratch("alpha2-node-aborts-at-start-");
  const log = join(root, "log");
  const hostPath = await fakeHost(
    root,
    `await new Promise((resolve) => setTimeout(resolve, 500));
await import("./queue.mjs");
`,
  );
  await writeFile(join(root, "queue.mjs"), QUEUE_HOST(log));
  const client = new Alpha2NodeClient({ hostPath, concurrency: 1 });
  for (const name of ["0.mp4", "1.mp4"])
    await assert.rejects(
      client.exportProject(
        exportRequest(name, { signal: AbortSignal.timeout(150) }),
      ),
      (error) => error instanceof Alpha2AbortError,
    );
  assert.equal(
    await client.exportProject(exportRequest("kept.mp4")),
    "kept.mp4",
  );
  const lines = await startsIn(log);
  assert.equal(lines.filter((line) => line.startsWith("start")).length, 1);
});

test("module calls with the same host path and concurrency share one pool, whatever decode mode each asks for", async () => {
  const root = await scratch("alpha2-node-concurrency-");
  const lock = join(root, "host.lock");
  const overlap = join(root, "overlap");
  const modes = join(root, "modes");
  const executable = await fakeHost(
    root,
    `import { appendFileSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { respond, serve } from ${IO};
appendFileSync(${JSON.stringify(modes)}, (process.env.ALPHA2_VIDEO_DECODE ?? "unset") + "\\n");
const lock = ${JSON.stringify(lock)};
const overlap = ${JSON.stringify(overlap)};
// The lock names its holder: a host ended without running its exit (Windows ends hosts at once, with no SIGTERM) leaves it behind, and a dead holder is no overlap.
const alive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};
let ownsLock = false;
try {
  writeFileSync(lock, String(process.pid), { flag: "wx" });
  ownsLock = true;
} catch {
  const holder = Number(readFileSync(lock, "utf8"));
  if (!holder || alive(holder)) writeFileSync(overlap, "overlap");
  else {
    writeFileSync(lock, String(process.pid));
    ownsLock = true;
  }
}
const exit = () => {
  if (ownsLock) rmSync(lock, { force: true });
  process.exit(0);
};
process.on("SIGTERM", () => setTimeout(exit, 50));
// Each host drains after one request, so every call starts a host of its own.
serve((request) => {
  const result = request.operation === "capabilities" ? { status: "ready", capabilities: {}, effectCatalog: {} } : { output: request.output };
  setTimeout(() => respond(request, { ok: true, result, hostState: "draining" }), 100);
}, { onEnd: exit });
`,
  );

  const options = { hostPath: executable, concurrency: 1 };
  await Promise.all([
    exportProject(exportRequest(join(root, "first.mp4")), options),
    exportProject(exportRequest(join(root, "second.mp4")), options),
    exportProject(exportRequest(join(root, "third.mp4")), {
      ...options,
      videoDecode: "software",
    }),
    exportProject(
      exportRequest(join(root, "fourth.mp4"), { videoDecode: "auto" }),
      { ...options, videoDecode: "software" },
    ),
    getCapabilities({ ...options, videoDecode: "hardware-required" }),
  ]);
  await assert.rejects(readFile(overlap), { code: "ENOENT" });
  assert.deepEqual((await startsIn(modes)).sort(), [
    "auto",
    "hardware-required",
    "software",
    "unset",
    "unset",
  ]);
});

test("an export sends the files its SVG and Lottie sources name as resources", async () => {
  const root = await scratch("alpha2-node-resources-");
  const recorded = join(root, "request.json");
  const executable = await fakeHost(
    root,
    `import { writeFileSync } from "node:fs";
import { respond, serve } from ${IO};
// Module calls share one client across tests, so this host takes no later test's request.
serve((request) => {
  writeFileSync(${JSON.stringify(recorded)}, JSON.stringify(request));
  respond(request, { ok: true, result: { output: request.output }, hostState: "draining" });
});
`,
  );
  const options = { hostPath: executable, concurrency: 1 };
  const resources = { label: { "art/badge.png": "/media/badge.png" } };
  await exportProject(
    exportRequest(join(root, "with.mp4"), { resources }),
    options,
  );
  // A path without a drive is resolved on Windows; on POSIX it is already absolute.
  assert.deepEqual(JSON.parse(await readFile(recorded, "utf8")).resources, {
    label: { "art/badge.png": resolve("/media/badge.png") },
  });
  await exportProject(exportRequest(join(root, "without.mp4")), options);
  assert.deepEqual(JSON.parse(await readFile(recorded, "utf8")).resources, {});
});

test("an export without video sends includeVideo, its PCM codec and its stems with absolute outputs", async () => {
  const root = await scratch("alpha2-node-audio-only-");
  const recorded = join(root, "request.json");
  const executable = await fakeHost(
    root,
    `import { writeFileSync } from "node:fs";
import { respond, send, serve } from ${IO};
serve((request) => {
  writeFileSync(${JSON.stringify(recorded)}, JSON.stringify(request));
  send({ type: "progress", requestId: request.requestId, phase: "loudness", completed: 24000, total: 48000 });
  send({ type: "progress", requestId: request.requestId, phase: "samples", completed: 24000, total: 48000 });
  respond(request, { ok: true, result: { output: request.output, frames: 0, videoPipeline: null, audioFrames: 48000, stems: [] }, hostState: "draining" });
});
`,
  );
  const client = new Alpha2NodeClient({ hostPath: executable, concurrency: 1 });
  const progress = [];
  let result;
  await client.exportProject(
    exportRequest(join(root, "mix.wav"), {
      includeVideo: false,
      audioCodec: "pcm-s24",
      stems: [
        { node: { track: "dialogue" }, output: "stems/dialogue.wav" },
        {
          node: { bus: "music" },
          tap: "pre_fader",
          output: join(root, "music.m4a"),
          audioCodec: "aac",
          audioQuality: { bitrate: 96_000 },
        },
      ],
      onProgress: (report) => progress.push(report),
      onResult: (value) => (result = value),
    }),
  );
  const request = JSON.parse(await readFile(recorded, "utf8"));
  assert.equal(request.includeVideo, false);
  assert.equal(request.includeAudio, true);
  assert.equal(request.audioCodec, "pcm-s24");
  assert.equal("videoCodec" in request, false);
  assert.deepEqual(request.stems, [
    { node: { track: "dialogue" }, output: resolve("stems/dialogue.wav") },
    {
      node: { bus: "music" },
      tap: "pre_fader",
      output: join(root, "music.m4a"),
      audioCodec: "aac",
      audioQuality: { bitrate: 96_000 },
    },
  ]);
  assert.deepEqual(progress, [
    { phase: "loudness", completed: 24_000, total: 48_000 },
    { phase: "samples", completed: 24_000, total: 48_000 },
  ]);
  assert.equal(result.videoPipeline, null);
  assert.equal(result.audioFrames, 48_000);

  await client.exportProject(exportRequest(join(root, "video.mp4")));
  const withVideo = JSON.parse(await readFile(recorded, "utf8"));
  assert.equal("includeVideo" in withVideo, false);
  assert.equal("stems" in withVideo, false);
});

test("an export without video and stems the host would refuse are refused before a host starts", async () => {
  const root = await scratch("alpha2-node-audio-refusals-");
  const starts = join(root, "starts");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, STARTED_HOST(starts)),
    concurrency: 1,
  });
  const stem = (output, fields = {}) => ({
    node: { track: "a" },
    output,
    ...fields,
  });
  const refusals = [
    [
      "/tmp/alpha2-out.mp4",
      { includeVideo: false, includeAudio: false },
      "includeVideo: false writes the export's audio alone and needs includeAudio: true",
    ],
    [
      "/tmp/alpha2-out.wav",
      {},
      "wav holds sound only; it takes an output without video",
    ],
    [
      "/tmp/alpha2-out.m4a",
      {},
      '".m4a" names a mp4 output without video; a mp4 output with video ends in .mp4, .m4v',
    ],
    [
      "/tmp/alpha2-out.mkv",
      { includeVideo: false, videoCodec: "h264" },
      "video codec h264 was named for an output without video",
    ],
    [
      "/tmp/alpha2-out.wav",
      { includeVideo: false, alpha: true },
      "alpha describes the export's video, and includeVideo is false",
    ],
    [
      "/tmp/alpha2-out.wav",
      { includeVideo: false, bitDepth: 10 },
      "bitDepth describes the export's video, and includeVideo is false",
    ],
    [
      "/tmp/alpha2-out.wav",
      { includeVideo: false, videoEncoder: "libx264" },
      "videoEncoder describes the export's video, and includeVideo is false",
    ],
    [
      "/tmp/alpha2-out.mp4",
      { includeVideo: false, audioCodec: "pcm-s16" },
      "mp4 does not offer audio codec pcm-s16; it offers aac, opus",
    ],
    [
      "/tmp/alpha2-out.mp4",
      { includeVideo: "no" },
      "includeVideo must be true or false",
    ],
    [
      "/tmp/alpha2-out.mp4",
      { includeAudio: false, stems: [stem("/tmp/alpha2-a.wav")] },
      "stems are written from the export's audio and need includeAudio: true",
    ],
    [
      "/tmp/alpha2-out.mp4",
      { stems: [stem("/tmp/alpha2-a.flac")] },
      'stems[0].output: the output extension ".flac" names no container; use one of .mp4, .m4v, .m4a, .mov, .mkv, .webm, .wav',
    ],
    [
      "/tmp/alpha2-out.mp4",
      { stems: [stem("/tmp/alpha2-a.wav", { audioCodec: "aac" })] },
      "stems[0].audioCodec: wav does not offer audio codec aac; it offers pcm-f32, pcm-s24, pcm-s16",
    ],
    [
      "/tmp/alpha2-out.mp4",
      { stems: [stem("/tmp/alpha2-a.wav"), stem("")] },
      "stems[1].output must not be empty",
    ],
    [
      "/tmp/alpha2-out.mp4",
      { stems: [{ node: { clip: "a" }, output: "/tmp/alpha2-a.wav" }] },
      "stems[0].node must be { track: id } or { bus: id }, one of them",
    ],
    [
      "/tmp/alpha2-out.mp4",
      { stems: [stem("/tmp/alpha2-a.wav", { tap: "post" })] },
      "stems[0].tap must be post_fader or pre_fader",
    ],
    [
      "/tmp/alpha2-out.mp4",
      {
        stems: Array.from({ length: 33 }, (_, index) =>
          stem(`/tmp/alpha2-${index}.wav`),
        ),
      },
      "stems has 33 entries; an export writes at most 32",
    ],
    [
      "/tmp/alpha2-out.mp4",
      { stems: [stem("/tmp/alpha2-a.m4a", { audioQuality: "loud" })] },
      "audioQuality",
    ],
  ];
  for (const [output, fields, message] of refusals) {
    const error = await client
      .exportProject(exportRequest(output, fields))
      .then(
        () => assert.fail(`${JSON.stringify(fields)}: the export resolved`),
        (cause) => cause,
      );
    assert.equal(error.code, "INVALID_INPUT", JSON.stringify(fields));
    assert.ok(
      error.message.includes(message),
      `${JSON.stringify(fields)}: ${error.message}`,
    );
  }
  assert.deepEqual(await startsIn(starts), []);
});

test("a failed export keeps the host's failure report and its stderr", async () => {
  // The fake host answers only after stderr is flushed, since macOS pipe writes are async.
  const root = await scratch("alpha2-node-failure-");
  const executable = await fakeHost(
    root,
    `import { progress, respond, serve } from ${IO};
serve((request) => {
  process.stderr.write("x".repeat(40_000) + "\\nalpha2-host uncaptured GPU out-of-memory error: staging\\n", () => {
    progress(request, { phase: "frames", completed: 3, total: 9 });
    respond(request, { ok: false, error: {
      code: "ALPHA2_ERROR",
      message: "GPU texture readback failed: map-failed",
      failure: { code: "OUT_OF_MEMORY", origin: "native-host", operation: "export", backend: "native", phase: "readback", stage: "map-failed", frameIndex: 4, resource: "gpu", diagnostics: { videoPipeline: "readback" } },
    } });
  });
});
`,
  );
  const phases = [];
  const client = new Alpha2NodeClient({ hostPath: executable });
  await assert.rejects(
    client.exportProject(
      exportRequest(join(root, "output.mp4"), {
        onProgress: (progress) => phases.push(progress.phase),
      }),
    ),
    (error) => {
      assert.equal(error.code, "ALPHA2_ERROR");
      assert.equal(error.failure.code, "OUT_OF_MEMORY");
      assert.equal(error.failure.phase, "readback");
      assert.equal(error.failure.frameIndex, 4);
      assert.equal(error.failure.diagnostics.videoPipeline, "readback");
      assert.match(error.failure.stderr, /out-of-memory error: staging/);
      assert.ok(Buffer.byteLength(error.stderr) <= 16_384);
      return true;
    },
  );
  assert.deepEqual(phases, ["frames"]);
});

test("the stderr an error keeps is at most 16 KiB of UTF-8, from a whole character", async () => {
  const root = await scratch("alpha2-node-stderr-bytes-");
  const line = "오류: /미디어/서울/촬영본.mov 를 읽을 수 없습니다 😀\n";
  const hostPath = await fakeHost(
    root,
    `import { respond, serve } from ${IO};
serve((request) => {
  process.stderr.write(${JSON.stringify(line)}.repeat(2000) + "the last line\\n", () => {
    respond(request, { ok: false, error: { code: "ALPHA2_ERROR", message: "failed" } });
  });
});
`,
  );
  const error = await new Alpha2NodeClient({ hostPath })
    .exportProject(exportRequest(join(root, "out.mp4")))
    .then(
      () => assert.fail("the export resolved"),
      (cause) => cause,
    );
  for (const stderr of [error.stderr, error.failure.stderr]) {
    const bytes = Buffer.byteLength(stderr);
    assert.ok(bytes <= 16_384 && bytes > 16_300, `${bytes} bytes`);
    assert.ok(!stderr.includes("\uFFFD"), "a character was cut");
    assert.ok(stderr.endsWith("the last line\n"));
  }
});

test("stderr the host wrote before answering is kept when it is read after the answer", async () => {
  // On macOS stdout is often read before the last stderr chunk; this host writes it last.
  const root = await scratch("alpha2-node-stderr-late-");
  const hostPath = await fakeHost(
    root,
    `import { respond, serve } from ${IO};
serve((request) => {
  process.stderr.write("x".repeat(40_000) + "\\n");
  respond(request, { ok: false, error: { code: "ALPHA2_ERROR", message: "GPU texture readback failed: map-failed" } }, () => {
    process.stderr.write("alpha2-host uncaptured GPU out-of-memory error: staging\\n");
  });
});
`,
  );
  const error = await new Alpha2NodeClient({ hostPath })
    .exportProject(exportRequest(join(root, "out.mp4")))
    .then(
      () => assert.fail("the export resolved"),
      (cause) => cause,
    );
  assert.equal(error.code, "ALPHA2_ERROR");
  for (const stderr of [error.stderr, error.failure.stderr])
    assert.ok(
      stderr.endsWith("out-of-memory error: staging\n"),
      `the tail ends ${JSON.stringify(stderr.slice(-80))}`,
    );
});

test("output before the magic is kept as diagnostics, and a host that never writes the magic is INVALID_RESPONSE", async () => {
  // A library may print to stdout before the host takes it over.
  const root = await scratch("alpha2-node-preamble-");
  const banner =
    "Validation Error: [ VUID-StandaloneSpirv-None-10684 ] vkCreateShaderModule";
  const ready = await new Alpha2NodeClient({
    hostPath: await fakeHost(
      join(root, "ready"),
      `import { respond, serve } from ${IO};
process.stdout.write(${JSON.stringify(banner)} + "\\n\\x89A2HOS");
serve((request) => respond(request, { ok: true, result: { status: "ready" } }));
`,
    ),
  }).getCapabilities();
  assert.equal(ready.status, "ready");
  const exited = await new Alpha2NodeClient({
    hostPath: await fakeHost(
      join(root, "exited"),
      `process.stdout.write(${JSON.stringify(banner)} + "\\n", () => process.exit(1));
`,
    ),
  })
    .exportProject(exportRequest(join(root, "out.mp4")))
    .then(
      () => assert.fail("the export resolved"),
      (cause) => cause,
    );
  assert.equal(exited.code, "HOST_EXITED");
  assert.ok(exited.stderr.includes(banner), exited.stderr);
  const flooded = new Alpha2NodeClient({
    hostPath: await fakeHost(
      join(root, "flooded"),
      `process.stdout.write("x".repeat(1024 * 1024 + 16));
setInterval(() => {}, 1_000);
`,
    ),
  });
  await assert.rejects(flooded.getCapabilities(), (error) => {
    assert.equal(error.code, "INVALID_RESPONSE");
    assert.match(error.message, /without the protocol's magic/);
    return true;
  });
});

test("a frame the host writes in pieces is read whole", async () => {
  const root = await scratch("alpha2-node-split-frames-");
  const hostPath = await fakeHost(
    root,
    `import { HOST_VERSION, MAGIC, frame, requests } from ${IO};
const ready = frame({ protocolVersion: 2, type: "state", state: "ready", reason: "started", details: { hostVersion: HOST_VERSION } });
const bytes = Buffer.concat([MAGIC, ready]);
const trickle = (data, done) => {
  if (data.length === 0) return done();
  process.stdout.write(data.subarray(0, 3), () => setTimeout(() => trickle(data.subarray(3), done), 1));
};
trickle(bytes, () => {
  requests((request) => {
    const answer = frame({ protocolVersion: 2, requestId: request.requestId, ok: true, result: { status: "ready", note: "\u00e9".repeat(5000) }, hostState: "ready" });
    // One write ends mid-header and the next carries the rest.
    process.stdout.write(answer.subarray(0, 11), () => setTimeout(() => process.stdout.write(answer.subarray(11)), 20));
  });
});
`,
  );
  const report = await new Alpha2NodeClient({ hostPath }).getCapabilities();
  assert.equal(report.note, "\u00e9".repeat(5000));
});

test("a header whose attachment list does not match the frame is INVALID_RESPONSE", async () => {
  const root = await scratch("alpha2-node-bad-attachments-");
  const cases = [
    [
      `[{ type: "image/png", bytes: 3 }]`,
      4,
      /lists 3 attachment bytes and the frame has 4/,
    ],
    [`[{ type: "", bytes: 4 }]`, 4, /invalid attachment list/],
    [`undefined`, 4, /lists 0 attachment bytes and the frame has 4/],
  ];
  for (const [index, [listed, bytes, message]] of cases.entries()) {
    const hostPath = await fakeHost(
      join(root, String(index)),
      `import { frame, sendBytes, serve } from ${IO};
serve((request) => {
  const header = { protocolVersion: 2, requestId: request.requestId, ok: true, result: {}, hostState: "ready", attachments: ${listed} };
  sendBytes(frame(header, [{ data: Buffer.alloc(${bytes}) }]));
});
`,
    );
    await assert.rejects(
      new Alpha2NodeClient({ hostPath }).getCapabilities(),
      (error) => {
        assert.equal(error.code, "INVALID_RESPONSE", listed);
        assert.match(error.message, message);
        return true;
      },
    );
  }
});

test("a still without an output comes back as the PNG bytes of its attachment", async () => {
  const root = await scratch("alpha2-node-still-attachment-");
  const recorded = join(root, "request.json");
  const hostPath = await fakeHost(
    root,
    `import { writeFileSync } from "node:fs";
import { respond, serve } from ${IO};
serve((request) => {
  writeFileSync(${JSON.stringify(recorded)}, JSON.stringify(request));
  const png = (time) => Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47]), Buffer.from(String(time))]);
  const attachments = [];
  const stills = request.stills.map(({ time, output }) => {
    if (output !== undefined) return { output, frameTime: time, width: 16, height: 16, publish: { method: "rename" } };
    attachments.push({ type: "image/png", data: png(time) });
    return { output: null, frameTime: time, width: 16, height: 16, attachment: attachments.length - 1 };
  });
  respond(request, { ok: true, result: { stills, renderer: "cpu" } }, undefined, attachments);
});
`,
  );
  const client = new Alpha2NodeClient({ hostPath });
  const { project } = exportRequest("");
  const written = join(root, "written.png");
  const result = await client.stills({
    project,
    assets: {},
    stills: [{ time: 4000 }, { time: 0, output: written }, { time: 8000 }],
  });
  assert.deepEqual(JSON.parse(await readFile(recorded, "utf8")).stills, [
    { time: 4000 },
    { time: 0, output: written },
    { time: 8000 },
  ]);
  const [first, file, last] = result.stills;
  assert.equal(first.output, null);
  assert.ok(first.png instanceof Uint8Array);
  assert.equal(Buffer.from(first.png).toString("latin1"), "\x89PNG4000");
  assert.equal("attachment" in first, false);
  assert.equal(file.output, written);
  assert.equal(file.png, undefined);
  assert.equal(Buffer.from(last.png).toString("latin1"), "\x89PNG8000");
  const one = await client.still({ project, assets: {}, time: 0 });
  assert.equal(Buffer.from(one.stills[0].png).toString("latin1"), "\x89PNG0");
});

test("a host that dies mid-export is HOST_EXITED, with no cause claimed", async () => {
  const root = await scratch("alpha2-node-exited-");
  const executable = await fakeHost(
    root,
    `import { progress, serve } from ${IO};
serve((request) => {
  progress(request, { phase: "finalizing", completed: 9, total: 9 }, () => {
    process.stderr.write("last words\\n", () => process.kill(process.pid, "SIGKILL"));
  });
});
`,
  );
  const client = new Alpha2NodeClient({ hostPath: executable });
  await assert.rejects(
    client.exportProject(exportRequest(join(root, "output.mp4"))),
    (error) => {
      assert.equal(error.code, "HOST_EXITED");
      // Windows reports a killed process by its exit code, with no signal.
      if (process.platform === "win32") {
        assert.equal(error.signal, null);
        assert.notEqual(error.exitCode, 0);
      } else assert.equal(error.signal, "SIGKILL");
      assert.equal(error.failure.code, "HOST_EXITED");
      assert.equal(error.failure.resource, "unknown");
      assert.equal(error.failure.phase, "mux");
      assert.match(error.failure.stderr, /last words/);
      return true;
    },
  );
});

test(
  "a host the kernel's out-of-memory killer ended is HOST_OOM_KILLED, class OUT_OF_MEMORY",
  { skip: process.platform === "win32" && "Windows has no SIGKILL" },
  async () => {
    const root = await scratch("alpha2-node-oom-");
    const events = join(root, "memory.events");
    await writeFile(
      events,
      "low 0\nhigh 0\nmax 3\noom 1\noom_kill 1\noom_group_kill 0\n",
    );
    const executable = await fakeHost(
      root,
      `import { readFileSync, writeFileSync } from "node:fs";
import { progress, serve } from ${IO};
serve((request) => {
  progress(request, { phase: "frames", completed: 3, total: 9 }, () => {
    if (process.env.RAISE_OOM_KILL === "1") {
      const path = process.env.ALPHA2_TEST_MEMORY_EVENTS;
      writeFileSync(path, readFileSync(path, "utf8").replace("oom_kill 1", "oom_kill 2"));
    }
    process.kill(process.pid, "SIGKILL");
  });
});
`,
    );
    process.env.ALPHA2_TEST_MEMORY_EVENTS = events;
    try {
      process.env.RAISE_OOM_KILL = "1";
      const killed = new Alpha2NodeClient({ hostPath: executable });
      await assert.rejects(
        killed.exportProject(exportRequest(join(root, "output.mp4"))),
        (error) => {
          assert.equal(error.code, "HOST_OOM_KILLED");
          assert.equal(error.signal, "SIGKILL");
          assert.equal(error.failure.code, "OUT_OF_MEMORY");
          assert.equal(error.failure.resource, "cpu");
          assert.equal(error.failure.origin, "node");
          return true;
        },
      );
      process.env.RAISE_OOM_KILL = "0";
      const ended = new Alpha2NodeClient({ hostPath: executable });
      await assert.rejects(
        ended.exportProject(exportRequest(join(root, "again.mp4"))),
        { code: "HOST_EXITED" },
      );
    } finally {
      delete process.env.ALPHA2_TEST_MEMORY_EVENTS;
      delete process.env.RAISE_OOM_KILL;
    }
  },
);

test("a host the loader refuses to start is HOST_LOAD_FAILED, which no retry mends", async () => {
  // glibc's ld.so exits 127 with this when a linked library is missing or of another major.
  const root = await scratch("alpha2-node-loader-");
  const words =
    "/opt/alpha2/bin/alpha2-host: error while loading shared libraries: libavcodec.so.62: cannot open shared object file: No such file or directory";
  const executable = await fakeHost(
    root,
    `process.stderr.write(${JSON.stringify(words + "\n")}, () => process.exit(127));\n`,
  );
  const client = new Alpha2NodeClient({ hostPath: executable });
  for (const call of [
    () => client.exportProject(exportRequest(join(root, "output.mp4"))),
    () => client.getCapabilities(),
  ]) {
    const error = await call().then(
      () => assert.fail("the request resolved"),
      (cause) => cause,
    );
    assert.equal(error.code, "HOST_LOAD_FAILED");
    assert.match(error.message, /libavcodec\.so\.62/);
    assert.equal(error.exitCode, 127);
    assert.equal(failureOf(error)?.code, "INVALID_INPUT");
    assert.equal(failureOf(error)?.phase, "prepare");
    assert.equal(retried(error), false);
  }
});

const DYING_HOST = (
  words,
  before = "",
) => `import { writeFileSync } from "node:fs";
import { serve } from ${IO};
serve(() => process.stderr.write(${JSON.stringify(words + "\n")}, () => {
  ${before}
  if (process.platform === "win32") process.exit(1);
  process.kill(process.pid, "SIGKILL");
}));
`;

for (const words of [
  "tool: error while loading shared libraries: libfoo.so",
  "driver: GPU_INIT_FAILED",
])
  test(`a log line does not decide why a host that was ready died: ${words}`, async () => {
    const root = await scratch("alpha2-node-misleading-");
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(root, DYING_HOST(words)),
    });
    await assert.rejects(
      client.exportProject(exportRequest(join(root, "output.mp4"))),
      (error) => {
        assert.equal(error.code, "HOST_EXITED");
        assert.ok(error.message.includes(words), error.message);
        return true;
      },
    );
  });

test(
  "an OOM-killed host that logged a loader's words is HOST_OOM_KILLED",
  { skip: process.platform === "win32" && "Windows has no SIGKILL" },
  async () => {
    const root = await scratch("alpha2-node-misleading-oom-");
    const events = join(root, "memory.events");
    await writeFile(events, "oom_kill 1\n");
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(
        root,
        DYING_HOST(
          "tool: error while loading shared libraries: libfoo.so",
          `writeFileSync(${JSON.stringify(events)}, "oom_kill 2\\n");`,
        ),
      ),
    });
    await withEnv("ALPHA2_TEST_MEMORY_EVENTS", events, () =>
      assert.rejects(
        client.exportProject(exportRequest(join(root, "output.mp4"))),
        { code: "HOST_OOM_KILLED" },
      ),
    );
  },
);

test("the GPU exit code alone is a failed GPU start, before and after ready", async () => {
  const root = await scratch("alpha2-node-gpu-exit-");
  for (const [name, source] of [
    ["starting", "process.exit(70);"],
    ["ready", `import { serve } from ${IO};\nserve(() => process.exit(70));\n`],
  ])
    await assert.rejects(
      new Alpha2NodeClient({
        hostPath: await fakeHost(join(root, name), source),
      }).getCapabilities(),
      { code: "GPU_INIT_FAILED" },
    );
});

test("the loader's refusal is told apart from a host that started and died", () => {
  const refused = [
    // glibc: a missing library, and one of another version.
    [
      127,
      null,
      "alpha2-host: error while loading shared libraries: libswscale.so.9: cannot open shared object file: No such file or directory\n",
    ],
    [
      127,
      null,
      "./alpha2-host: /usr/lib/x86_64-linux-gnu/libavcodec.so.62: version `LIBAVCODEC_62' not found (required by ./alpha2-host)\n",
    ],
    [
      127,
      null,
      "./alpha2-host: symbol lookup error: ./alpha2-host: undefined symbol: av_frame_side_data_get_c\n",
    ],
    // musl.
    [
      127,
      null,
      "Error loading shared library libavcodec.so.62: No such file or directory (needed by /usr/bin/alpha2-host)\n",
    ],
    // macOS dyld aborts the process.
    [
      null,
      "SIGABRT",
      "dyld[4242]: Library not loaded: @rpath/libavcodec.62.dylib\n  Referenced from: <UUID> /opt/alpha2/bin/alpha2-host\n  Reason: tried: '/opt/alpha2/lib/libavcodec.62.dylib' (no such file)\n",
    ],
    [
      null,
      "SIGABRT",
      "dyld[4242]: Symbol not found: _av_frame_side_data_get_c\n",
    ],
    // Windows exits with STATUS_DLL_NOT_FOUND or STATUS_ENTRYPOINT_NOT_FOUND, reported unsigned.
    [0xc0000135, null, ""],
    [0xc0000139, null, ""],
  ];
  // The signal is what the platform reports beside the words; the words decide.
  for (const [code, , stderr] of refused)
    assert.equal(loaderRefused(code, stderr), true, stderr || code);
  const started = [
    [null, "SIGKILL", "last words\n"],
    [1, null, "alpha2-host: stream did not contain valid UTF-8\n"],
    [127, null, ""],
    [
      134,
      null,
      "thread 'main' panicked at 'error while loading the project'\n",
    ],
    [0xc0000005, null, ""],
  ];
  for (const [code, , stderr] of started)
    assert.equal(loaderRefused(code, stderr), false, stderr || code);
});

test("a windows crash status is named", () => {
  assert.equal(
    describeExit(0xc0000409, null),
    "exit 3221226505 (0xC0000409 STATUS_STACK_BUFFER_OVERRUN)",
  );
  assert.equal(
    describeExit(0xc0000005, null),
    "exit 3221225477 (0xC0000005 STATUS_ACCESS_VIOLATION)",
  );
  assert.equal(describeExit(1, null), "exit 1");
  assert.equal(describeExit(null, "SIGKILL"), "exit SIGKILL");
  assert.equal(describeExit(null, null), "exit unknown");
});

/** Fails with `DECODE_STALLED` (reporting `resource`) unless decoding in software. */
async function stallingHost(root, { resource = "gpu" } = {}) {
  const runs = join(root, "runs");
  const executable = await fakeHost(
    root,
    `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
serve((request) => {
  const mode = process.env.ALPHA2_VIDEO_DECODE ?? "unset";
  appendFileSync(${JSON.stringify(runs)}, mode + "\\n");
  if (mode === "software") respond(request, { ok: true, result: { frames: 9 } });
  else respond(request, { ok: false, error: {
    code: "DECODE_STALLED",
    message: "decode shard 0 has been inside one decoder operation for 40001 ms",
    failure: { code: "GPU_TIMEOUT", origin: "native-host", operation: "export", backend: "native", phase: "decode", resource: ${JSON.stringify(resource)} },
  } });
});
`,
  );
  return {
    executable,
    runs: async () =>
      (await readFile(runs, "utf8")).split("\n").filter(Boolean),
  };
}

async function withoutDecodeEnv(body) {
  const saved = process.env.ALPHA2_VIDEO_DECODE;
  delete process.env.ALPHA2_VIDEO_DECODE;
  try {
    return await body();
  } finally {
    if (saved !== undefined) process.env.ALPHA2_VIDEO_DECODE = saved;
  }
}

test("an auto export whose hardware decoder stalls runs again in software", async () => {
  const root = await scratch("alpha2-node-stall-");
  const host = await stallingHost(root);
  let result;
  const client = new Alpha2NodeClient({
    hostPath: host.executable,
    videoDecode: "auto",
  });
  const output = join(root, "output.mp4");
  assert.equal(
    await client.exportProject(
      exportRequest(output, { onResult: (value) => (result = value) }),
    ),
    output,
  );
  assert.deepEqual(await host.runs(), ["auto", "software"]);
  assert.deepEqual(result, { frames: 9 });
});

test("progress marks where an export started over", async () => {
  const root = await scratch("alpha2-node-restarted-");
  const hostPath = await fakeHost(
    root,
    `import { progress, respond, serve } from ${IO};
serve((request) => {
  const report = (completed, extra = {}) =>
    progress(request, { phase: "frames", completed, total: 9, ...extra });
  if (process.env.ALPHA2_VIDEO_DECODE === "software") {
    report(0);
    report(9);
    respond(request, { ok: true, result: { frames: 9 } });
  } else {
    report(4);
    // The host's own restart on the readback path.
    report(0, { restarted: true });
    report(2);
    respond(request, { ok: false, error: { code: "DECODE_STALLED", message: "decode shard 0 has been inside one decoder operation for 40001 ms", failure: { code: "GPU_TIMEOUT", origin: "native-host", operation: "export", backend: "native", phase: "decode", resource: "gpu" } } });
  }
});
`,
  );
  const reports = [];
  const client = new Alpha2NodeClient({ hostPath, videoDecode: "auto" });
  await client.exportProject(
    exportRequest(join(root, "out.mp4"), {
      onProgress: ({ completed, restarted }) =>
        reports.push([completed, restarted === true]),
    }),
  );
  // The software rerun's first report is marked by the client.
  assert.deepEqual(reports, [
    [4, false],
    [0, true],
    [2, false],
    [0, true],
    [9, false],
  ]);
});

test("a software run after a stall that fails too keeps the stall", async () => {
  const root = await scratch("alpha2-node-stall-then-fail-");
  const hostPath = await fakeHost(
    root,
    `import { respond, serve } from ${IO};
serve((request) => {
  const send = (message) => respond(request, message);
  if (process.env.ALPHA2_VIDEO_DECODE === "software") {
    process.stderr.write("second host\\n", () => send({ ok: false, error: { code: "RESOURCE_LIMIT", message: "decode queue budget too small", failure: { code: "RESOURCE_LIMIT", origin: "native-host", operation: "export", backend: "native", phase: "decode", resource: "cpu", diagnostics: { videoPipeline: "readback" } } } }));
  } else {
    process.stderr.write("first host: decoder stuck\\n", () => send({ ok: false, error: { code: "DECODE_STALLED", message: "decode shard 0 has been inside one decoder operation for 40001 ms", failure: { code: "GPU_TIMEOUT", origin: "native-host", operation: "export", backend: "native", phase: "decode", resource: "gpu" } } }));
  }
});
`,
  );
  const client = new Alpha2NodeClient({ hostPath, videoDecode: "auto" });
  const error = await client
    .exportProject(exportRequest(join(root, "out.mp4")))
    .then(
      () => assert.fail("the export resolved"),
      (cause) => cause,
    );
  assert.equal(error.code, "RESOURCE_LIMIT");
  assert.equal(error.failure.code, "RESOURCE_LIMIT");
  assert.match(error.stderr, /second host/);
  assert.equal(error.failure.diagnostics.videoPipeline, "readback");
  assert.equal(error.cause?.code, "DECODE_STALLED");
  assert.equal(
    error.failure.diagnostics.decodeStall.hostCode,
    "DECODE_STALLED",
  );
  assert.equal(error.failure.diagnostics.decodeStall.code, "GPU_TIMEOUT");
  assert.equal(error.failure.diagnostics.decodeStall.phase, "decode");
  assert.match(error.failure.diagnostics.decodeStall.message, /40001 ms/);
  assert.match(error.failure.diagnostics.decodeStall.stderr, /decoder stuck/);
  assert.equal(retried(error), false);
});

test("an export with no decode mode runs again in software when its hardware decoder stalls", async () => {
  // The host's default is per platform (`auto` on Linux).
  const root = await scratch("alpha2-node-stall-default-");
  const host = await stallingHost(root);
  const client = new Alpha2NodeClient({ hostPath: host.executable });
  const output = join(root, "output.mp4");
  await withoutDecodeEnv(async () =>
    assert.equal(await client.exportProject(exportRequest(output)), output),
  );
  assert.deepEqual(await host.runs(), ["unset", "software"]);
});

test("a stall with only software decode sessions is reported, not retried", async () => {
  const root = await scratch("alpha2-node-stall-software-");
  const host = await stallingHost(root, { resource: "unknown" });
  const client = new Alpha2NodeClient({
    hostPath: host.executable,
    videoDecode: "auto",
  });
  await assert.rejects(
    client.exportProject(exportRequest(join(root, "output.mp4"))),
    (error) => error.code === "DECODE_STALLED",
  );
  assert.deepEqual(await host.runs(), ["auto"]);
});

test("a stall where hardware decode is required is reported, not retried", async () => {
  const root = await scratch("alpha2-node-stall-required-");
  const host = await stallingHost(root);
  const client = new Alpha2NodeClient({
    hostPath: host.executable,
    videoDecode: "hardware-required",
  });
  await assert.rejects(
    client.exportProject(exportRequest(join(root, "output.mp4"))),
    (error) => {
      assert.equal(error.code, "DECODE_STALLED");
      assert.equal(error.failure.code, "GPU_TIMEOUT");
      assert.equal(error.failure.phase, "decode");
      return true;
    },
  );
  assert.deepEqual(await host.runs(), ["hardware-required"]);
});

test("an encoder stall is reported, not run again in software", async () => {
  // The software retry does not move the encoder off the GPU, so the GPU failure stands.
  const root = await scratch("alpha2-node-encode-stall-");
  const runs = join(root, "runs");
  const executable = await fakeHost(
    root,
    `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
serve((request) => {
  appendFileSync(${JSON.stringify(runs)}, (process.env.ALPHA2_VIDEO_DECODE ?? "unset") + "\\n");
  respond(request, { ok: false, hostState: "draining", error: {
    code: "ENCODE_STALLED",
    message: "the encode worker has been inside one encoder call for 40001 ms, past the 40000 ms limit, holding a hardware encode session",
    failure: { code: "GPU_TIMEOUT", origin: "native-host", operation: "export", backend: "native", phase: "encode", resource: "gpu" },
  } });
});
`,
  );
  const client = new Alpha2NodeClient({
    hostPath: executable,
    videoDecode: "auto",
  });
  await assert.rejects(
    client.exportProject(exportRequest(join(root, "output.mp4"))),
    (error) => {
      assert.equal(error.code, "ENCODE_STALLED");
      assert.equal(error.failure.code, "GPU_TIMEOUT");
      assert.equal(error.failure.resource, "gpu");
      return true;
    },
  );
  assert.deepEqual((await readFile(runs, "utf8")).split("\n").filter(Boolean), [
    "auto",
  ]);
});

test("a render kept after a failed publish is named on the error", async () => {
  const root = await scratch("alpha2-node-publish-kept-");
  const kept = join(root, "output.a2kept.mp4");
  const executable = await fakeHost(
    root,
    `import { respond, serve } from ${IO};
serve((request) => {
  respond(request, { ok: false, error: {
    code: "OUTPUT_PUBLISH_FAILED",
    message: "cannot publish the output: denied; the finished render is kept at " + ${JSON.stringify(kept)},
    details: { keptPath: ${JSON.stringify(kept)} },
    failure: { code: "OUTPUT_IO_FAILED", origin: "native-host", operation: "export", backend: "native", phase: "mux", resource: "unknown" },
  } });
});
`,
  );
  const client = new Alpha2NodeClient({ hostPath: executable });
  await assert.rejects(
    client.exportProject(exportRequest(join(root, "output.mp4"))),
    (error) => {
      assert.equal(error.code, "OUTPUT_PUBLISH_FAILED");
      assert.equal(error.keptPath, kept);
      assert.equal(error.failure.code, "OUTPUT_IO_FAILED");
      return true;
    },
  );
});

const LOSING_HOST = (
  log,
  { held = 0, answerMs = 0 } = {},
) => `import { appendFileSync, readFileSync } from "node:fs";
import { basename } from "node:path";
import { HOST_VERSION, respond, send, serve } from ${IO};
const log = ${JSON.stringify(log)};
const lost = { kind: "encoder", name: "h264_test", on: "GPU 0", reason: String(process.pid) };
serve((request) => {
  appendFileSync(log, process.pid + " " + basename(request.output) + "\\n");
  const answer = () => {
    if (readFileSync(log, "utf8").split("\\n").length <= ${held}) return void setTimeout(answer, 10);
    send({ type: "state", state: "ready", reason: "degraded", details: { hostVersion: HOST_VERSION, degradations: [lost] } });
    setTimeout(() => respond(request, { ok: true, result: { output: request.output } }), ${answerMs});
  };
  answer();
});
`;

test("a host that lost an encoder is replaced once, and its successor with the same loss is kept", async () => {
  const root = await scratch("alpha2-node-lost-encoder-");
  const log = join(root, "log");
  const hostPath = await fakeHost(root, LOSING_HOST(log));
  const client = new Alpha2NodeClient({ hostPath, concurrency: 1 });
  const names = ["a.mp4", "b.mp4", "c.mp4", "d.mp4"];
  for (const name of names)
    assert.equal(await client.exportProject(exportRequest(name)), name);
  const served = (await startsIn(log)).map((line) => line.split(" "));
  assert.deepEqual(
    served.map(([, name]) => name),
    names,
  );
  const [first, ...kept] = served.map(([pid]) => pid);
  assert.ok(!kept.includes(first), kept.join());
  assert.equal(new Set(kept).size, 1, kept.join());
});

test("two hosts that lose an encoder at the same time are both replaced", async () => {
  const root = await scratch("alpha2-node-lost-encoders-");
  const log = join(root, "log");
  const hostPath = await fakeHost(root, LOSING_HOST(log, { held: 2 }));
  const client = new Alpha2NodeClient({ hostPath, concurrency: 2 });
  for (const pair of [
    ["a.mp4", "b.mp4"],
    ["c.mp4", "d.mp4"],
    ["e.mp4", "f.mp4"],
  ])
    await Promise.all(
      pair.map((name) => client.exportProject(exportRequest(name))),
    );
  const pids = (await startsIn(log)).map((line) => line.split(" ")[0]);
  const first = new Set(pids.slice(0, 2));
  const later = new Set(pids.slice(2));
  assert.equal(first.size, 2);
  assert.ok(
    [...later].every((pid) => !first.has(pid)),
    pids.join(),
  );
  assert.ok(later.size <= 2, pids.join());
});

test("a request that runs when the loss is announced finishes on its host", async () => {
  const root = await scratch("alpha2-node-lost-while-running-");
  const log = join(root, "log");
  const hostPath = await fakeHost(root, LOSING_HOST(log, { answerMs: 300 }));
  const client = new Alpha2NodeClient({ hostPath, concurrency: 1 });
  const names = ["a.mp4", "b.mp4"];
  assert.deepEqual(
    await Promise.all(
      names.map((name) => client.exportProject(exportRequest(name))),
    ),
    names,
  );
  const served = (await startsIn(log)).map((line) => line.split(" "));
  assert.deepEqual(
    served.map(([, name]) => name),
    names,
  );
  assert.notEqual(served[0][0], served[1][0]);
});

const STARTED_HOST = (starts) => `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
appendFileSync(${JSON.stringify(starts)}, (process.env.ALPHA2_VIDEO_DECODE ?? "unset") + "\\n");
serve((request) => {
  const result = request.operation === "capabilities" ? { status: "ready", capabilities: {}, effectCatalog: {} } : { output: request.output };
  respond(request, { ok: true, result });
});
`;

async function startsIn(starts) {
  return (await readFile(starts, "utf8").catch(() => ""))
    .split("\n")
    .filter(Boolean);
}

test("a decode mode that is not one is refused before a host starts", async () => {
  const root = await scratch("alpha2-node-decode-mode-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(root, STARTED_HOST(starts));
  const refused = (error) => {
    assert.equal(error.code, "INVALID_INPUT");
    assert.match(
      error.message,
      /videoDecode must be software, auto, or hardware-required/,
    );
    assert.equal(failureOf(error)?.code, "INVALID_INPUT");
    return true;
  };
  assert.throws(
    () => new Alpha2NodeClient({ hostPath, videoDecode: "hardware" }),
    refused,
  );
  await assert.rejects(
    exportProject(exportRequest(join(root, "module.mp4")), {
      hostPath,
      videoDecode: "gpu",
    }),
    refused,
  );
  await assert.rejects(
    getCapabilities({ hostPath, videoDecode: "gpu" }),
    refused,
  );
  assert.deepEqual(await startsIn(starts), []);
});

test("the plugins option becomes the serve flags of every host, and a malformed one starts none", async () => {
  const root = await scratch("alpha2-node-plugin-flags-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(
    root,
    `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
appendFileSync(${JSON.stringify(starts)}, JSON.stringify(process.argv.slice(2)) + "\\n");
serve((request) => respond(request, { ok: true, result: { status: "ready", capabilities: {}, effectCatalog: {} } }));
`,
  );
  const flagsOf = async (plugins) => {
    await rm(starts, { force: true });
    const client = new Alpha2NodeClient({ hostPath, plugins, cwd: root });
    try {
      await client.getCapabilities();
    } finally {
      await client.close();
    }
    return (await startsIn(starts)).map((line) => JSON.parse(line));
  };
  assert.deepEqual(await flagsOf(undefined), [[]]);
  assert.deepEqual(
    await flagsOf({
      mode: "native",
      origins: ["https://a.example", "https://b.example:8443"],
      root: "plugins",
    }),
    [
      [
        "--plugins",
        "native",
        "--plugin-origins",
        "https://a.example,https://b.example:8443",
        "--plugin-root",
        join(root, "plugins"),
      ],
    ],
  );
  assert.deepEqual(await flagsOf({ origins: "none", root: "none" }), [
    ["--plugin-origins", "none", "--plugin-root", "none"],
  ]);
  assert.deepEqual(await flagsOf({ origins: "manifest" }), [
    ["--plugin-origins", "manifest"],
  ]);
  assert.throws(
    () =>
      new Alpha2NodeClient({
        hostPath: process.execPath,
        remoteMedia: { origins: "manifest" },
      }),
    { code: "INVALID_INPUT" },
  );
  assert.deepEqual(
    await flagsOf({ isolation: "in-process", resourceRoot: "models" }),
    [
      [
        "--plugin-isolation",
        "in-process",
        "--plugin-resource-root",
        join(root, "models"),
      ],
    ],
  );
  assert.deepEqual(await flagsOf({ resourceRoot: "any" }), [
    ["--plugin-resource-root", "any"],
  ]);
  assert.deepEqual(await flagsOf({ gpu: "force", warmWorkers: false }), [
    ["--plugin-gpu", "force", "--plugin-warm-workers", "off"],
  ]);
  assert.deepEqual(await flagsOf({ gpu: "off", warmWorkers: true }), [
    ["--plugin-gpu", "off", "--plugin-warm-workers", "on"],
  ]);
  assert.deepEqual(await flagsOf({ gpu: "auto" }), [["--plugin-gpu", "auto"]]);
  await rm(starts, { force: true });
  for (const plugins of [
    { mode: "all" },
    { origins: [] },
    { origins: ["http://a.example"] },
    { origins: "https://a.example" },
    { root: "" },
    { isolation: "worker" },
    { resourceRoot: "" },
    { gpu: "always" },
    { warmWorkers: "on" },
    "native",
  ])
    assert.throws(
      () => new Alpha2NodeClient({ hostPath, plugins }),
      (error) =>
        error.code === "INVALID_INPUT" && /^plugins/.test(error.message),
      JSON.stringify(plugins),
    );
  assert.deepEqual(await startsIn(starts), []);
});

test("the remoteMedia option becomes the serve flags of every host, and a malformed one starts none", async () => {
  const root = await scratch("alpha2-node-media-flags-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(
    root,
    `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
appendFileSync(${JSON.stringify(starts)}, JSON.stringify(process.argv.slice(2)) + "\\n");
serve((request) => respond(request, { ok: true, result: { status: "ready", capabilities: {}, effectCatalog: {} } }));
`,
  );
  const flagsOf = async (remoteMedia) => {
    await rm(starts, { force: true });
    const client = new Alpha2NodeClient({ hostPath, remoteMedia, cwd: root });
    try {
      await client.getCapabilities();
    } finally {
      await client.close();
    }
    return (await startsIn(starts)).map((line) => JSON.parse(line));
  };
  assert.deepEqual(await flagsOf(undefined), [[]]);
  assert.deepEqual(
    await flagsOf({
      origins: ["https://media.example", "https://cdn.example:8443"],
      privateAddresses: "allow",
    }),
    [
      [
        "--media-origins",
        "https://media.example,https://cdn.example:8443",
        "--media-private-addresses",
        "allow",
      ],
    ],
  );
  assert.deepEqual(await flagsOf({ origins: "none" }), [
    ["--media-origins", "none"],
  ]);
  await rm(starts, { force: true });
  for (const remoteMedia of [
    { origins: [] },
    { origins: ["http://media.example"] },
    { origins: "https://media.example" },
    { privateAddresses: "some" },
    "listed",
  ])
    assert.throws(
      () => new Alpha2NodeClient({ hostPath, remoteMedia }),
      (error) =>
        error.code === "INVALID_INPUT" && /^remoteMedia/.test(error.message),
      JSON.stringify(remoteMedia),
    );
  assert.deepEqual(await startsIn(starts), []);
});

/** Logs `<operation> <decode mode>`; fails the first capabilities probe if `failFirst`. */
const PROBED_HOST = (
  log,
  { exportMs = 0, failFirst = false } = {},
) => `import { appendFileSync, existsSync, writeFileSync } from "node:fs";
import { respond, serve } from ${IO};
serve((request) => {
  const mode = process.env.ALPHA2_VIDEO_DECODE ?? "unset";
  appendFileSync(${JSON.stringify(log)}, request.operation + " " + mode + "\\n");
  const send = (message) => respond(request, message);
  if (request.operation === "export") {
    setTimeout(() => send({ ok: true, result: { output: request.output } }), ${exportMs});
    return;
  }
  const failed = ${JSON.stringify(log)} + ".failed";
  if (${failFirst} && !existsSync(failed)) {
    writeFileSync(failed, "");
    send({ ok: false, error: { code: "ALPHA2_ERROR", message: "probe failed" } });
  } else send({ ok: true, result: { status: "ready", capabilities: { decode: { mode } }, effectCatalog: {} } });
});
`;

test("a capability probe a caller withdraws while an export holds the slot never starts", async () => {
  const root = await scratch("alpha2-node-probe-abort-");
  const log = join(root, "requests");
  const hostPath = await fakeHost(root, PROBED_HOST(log, { exportMs: 600 }));
  const client = new Alpha2NodeClient({ hostPath, concurrency: 1 });
  const exporting = client.exportProject(exportRequest(join(root, "out.mp4")));
  let exported = false;
  exporting.then(
    () => (exported = true),
    () => (exported = true),
  );
  const controller = new AbortController();
  const probe = client.getCapabilities({ signal: controller.signal });
  setTimeout(() => controller.abort(), 50);
  await assert.rejects(probe, (error) => error instanceof Alpha2AbortError);
  assert.equal(exported, false, "the withdrawn call waited for the export");
  await exporting;
  // Slots are granted in request order.
  await client.exportProject(exportRequest(join(root, "after.mp4")));
  assert.deepEqual(await startsIn(log), ["export unset", "export unset"]);
});

test("one probe answers every capability call for a decode mode, and a failed one is not kept", async () => {
  const root = await scratch("alpha2-node-probe-shared-");
  const log = join(root, "requests");
  const hostPath = await fakeHost(root, PROBED_HOST(log, { failFirst: true }));
  const client = new Alpha2NodeClient({ hostPath, videoDecode: "auto" });
  await assert.rejects(client.getCapabilities(), { code: "ALPHA2_ERROR" });
  const withdrawn = new AbortController();
  const [first, second, third] = await Promise.allSettled([
    client.getCapabilities(),
    client.getCapabilities({ signal: withdrawn.signal }),
    client.getCapabilities(),
    Promise.resolve().then(() => withdrawn.abort()),
  ]);
  assert.equal(first.status, "fulfilled");
  assert.ok(second.reason instanceof Alpha2AbortError);
  assert.equal(third.value, first.value);
  assert.equal(await client.getCapabilities(), first.value);
  assert.equal(first.value.capabilities.decode.mode, "auto");
  const software = await client.getCapabilities({ videoDecode: "software" });
  assert.equal(software.capabilities.decode.mode, "software");
  assert.equal(
    await client.getCapabilities({ videoDecode: "software" }),
    software,
  );
  assert.deepEqual(await startsIn(log), [
    "capabilities auto",
    "capabilities auto",
    "capabilities software",
  ]);
});

/**
 * Logs `<operation> <decode mode> <renderer>` from its environment and answers at once. It drains
 * after one request: module calls share one client across tests.
 */
const RENDERER_HOST = (log) => `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
serve((request) => {
  const decode = process.env.ALPHA2_VIDEO_DECODE ?? "unset";
  const renderer = process.env.ALPHA2_RENDERER ?? "unset";
  appendFileSync(${JSON.stringify(log)}, request.operation + " " + decode + " " + renderer + "\\n");
  const result = request.operation === "capabilities"
    ? { status: "ready", renderer, rendererReason: null, capabilities: {}, effectCatalog: {} }
    : { output: request.output };
  respond(request, { ok: true, result, hostState: "draining" });
});
`;

async function withRendererEnv(value, body) {
  const saved = process.env.ALPHA2_RENDERER;
  if (value === undefined) delete process.env.ALPHA2_RENDERER;
  else process.env.ALPHA2_RENDERER = value;
  try {
    return await body();
  } finally {
    if (saved === undefined) delete process.env.ALPHA2_RENDERER;
    else process.env.ALPHA2_RENDERER = saved;
  }
}

test("a renderer that is not one is refused before a host starts", async () => {
  const root = await scratch("alpha2-node-renderer-mode-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(root, STARTED_HOST(starts));
  const refused = (error) => {
    assert.equal(error.code, "INVALID_INPUT");
    assert.match(error.message, /renderer must be auto, gpu, or cpu/);
    assert.equal(failureOf(error)?.code, "INVALID_INPUT");
    return true;
  };
  assert.throws(
    () => new Alpha2NodeClient({ hostPath, renderer: "software" }),
    refused,
  );
  const client = new Alpha2NodeClient({ hostPath });
  await assert.rejects(
    client.exportProject(
      exportRequest(join(root, "client.mp4"), { renderer: "vulkan" }),
    ),
    refused,
  );
  await assert.rejects(client.getCapabilities({ renderer: "GPU" }), refused);
  await assert.rejects(
    exportProject(exportRequest(join(root, "module.mp4")), {
      hostPath,
      renderer: "metal",
    }),
    refused,
  );
  await assert.rejects(getCapabilities({ hostPath, renderer: "" }), refused);
  assert.deepEqual(await startsIn(starts), []);
});

test("the renderer reaches the host in ALPHA2_RENDERER, per request over the client's", async () => {
  const root = await scratch("alpha2-node-renderer-env-");
  const log = join(root, "requests");
  const hostPath = await fakeHost(root, RENDERER_HOST(log));
  await withoutDecodeEnv(() =>
    withRendererEnv(undefined, async () => {
      await new Alpha2NodeClient({ hostPath }).exportProject(
        exportRequest(join(root, "unset.mp4")),
      );
      const client = new Alpha2NodeClient({
        hostPath,
        renderer: "cpu",
        videoDecode: "software",
      });
      await client.exportProject(exportRequest(join(root, "client.mp4")));
      await client.exportProject(
        exportRequest(join(root, "request.mp4"), { renderer: "gpu" }),
      );
      await client.conform({ project: exportRequest("x.mp4").project });
      await exportProject(exportRequest(join(root, "module.mp4")), {
        hostPath,
        renderer: "auto",
      });
      await exportProject(
        exportRequest(join(root, "module-request.mp4"), { renderer: "cpu" }),
        { hostPath, renderer: "gpu" },
      );
    }),
  );
  assert.deepEqual(await startsIn(log), [
    "export unset unset",
    "export software cpu",
    "export software gpu",
    "conform software cpu",
    "export unset auto",
    "export unset cpu",
  ]);
});

test("one probe answers every capability call for a renderer, and the environment's is its own", async () => {
  const root = await scratch("alpha2-node-renderer-probe-");
  const log = join(root, "requests");
  const hostPath = await fakeHost(root, RENDERER_HOST(log));
  const client = new Alpha2NodeClient({ hostPath, renderer: "cpu" });
  await withoutDecodeEnv(() =>
    withRendererEnv(undefined, async () => {
      const cpu = await client.getCapabilities();
      assert.equal(cpu.renderer, "cpu");
      assert.equal(await client.getCapabilities(), cpu);
      assert.equal(await client.getCapabilities({ renderer: "cpu" }), cpu);
      const gpu = await client.getCapabilities({ renderer: "gpu" });
      assert.equal(gpu.renderer, "gpu");
      assert.equal(await client.getCapabilities({ renderer: "gpu" }), gpu);
      // The decode mode and the renderer each start their own probe.
      const software = await client.getCapabilities({
        videoDecode: "software",
      });
      assert.notEqual(software, cpu);
      assert.equal(software.renderer, "cpu");
      const unset = new Alpha2NodeClient({ hostPath });
      const host = await unset.getCapabilities();
      assert.equal(host.renderer, "unset");
      assert.equal(await unset.getCapabilities(), host);
      const named = await withRendererEnv(
        "cpu",
        () => new Alpha2NodeClient({ hostPath }),
      );
      const environment = await named.getCapabilities();
      assert.equal(environment.renderer, "cpu");
      assert.equal(
        await named.getCapabilities({ renderer: "cpu" }),
        environment,
      );
    }),
  );
  assert.deepEqual(await startsIn(log), [
    "capabilities unset cpu",
    "capabilities unset gpu",
    "capabilities software cpu",
    "capabilities unset unset",
    "capabilities unset cpu",
  ]);
});

test("module calls that differ only in renderer share one pool", async () => {
  const root = await scratch("alpha2-node-renderer-pool-");
  const log = join(root, "requests");
  const hostPath = await fakeHost(root, RENDERER_HOST(log));
  const options = { hostPath, concurrency: 1 };
  await withoutDecodeEnv(() =>
    withRendererEnv(undefined, async () => {
      const [cpu, gpu] = await Promise.all([
        getCapabilities({ ...options, renderer: "cpu" }),
        getCapabilities({ ...options, renderer: "gpu" }),
      ]);
      assert.equal(cpu.renderer, "cpu");
      assert.equal(gpu.renderer, "gpu");
      assert.equal(await getCapabilities({ ...options, renderer: "cpu" }), cpu);
    }),
  );
  assert.deepEqual((await startsIn(log)).sort(), [
    "capabilities unset cpu",
    "capabilities unset gpu",
  ]);
});

test("an export that runs again in software after a decode stall keeps its renderer", async () => {
  const root = await scratch("alpha2-node-renderer-stall-");
  const runs = join(root, "runs");
  const hostPath = await fakeHost(
    root,
    `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
serve((request) => {
  const mode = process.env.ALPHA2_VIDEO_DECODE ?? "unset";
  appendFileSync(${JSON.stringify(runs)}, mode + " " + (process.env.ALPHA2_RENDERER ?? "unset") + "\\n");
  const send = (message) => respond(request, message);
  if (mode === "software") send({ ok: true, result: { frames: 9 } });
  else send({ ok: false, error: {
    code: "DECODE_STALLED",
    message: "decode shard 0 has been inside one decoder operation for 40001 ms",
    failure: { code: "GPU_TIMEOUT", origin: "native-host", operation: "export", backend: "native", phase: "decode", resource: "gpu" },
  } });
});
`,
  );
  const client = new Alpha2NodeClient({
    hostPath,
    videoDecode: "auto",
    renderer: "cpu",
  });
  await client.exportProject(exportRequest(join(root, "out.mp4")));
  assert.deepEqual(await startsIn(runs), ["auto cpu", "software cpu"]);
});

test("an answer to a request the host could not read is the request's answer", async () => {
  // The host answers an unreadable request with requestId "unknown".
  const root = await scratch("alpha2-node-unread-");
  const hostPath = await fakeHost(
    root,
    ANSWERING_HOST({
      requestId: "unknown",
      ok: false,
      error: {
        code: "INVALID_REQUEST",
        message:
          "the request header is 40000000 bytes; the maximum is 134217728",
      },
    }),
  );
  const error = await new Alpha2NodeClient({ hostPath })
    .exportProject(exportRequest(join(root, "out.mp4")))
    .then(
      () => assert.fail("the export resolved"),
      (cause) => cause,
    );
  assert.equal(error.code, "INVALID_REQUEST", error.message);
  assert.match(error.message, /maximum is 134217728/);
  assert.equal(failureOf(error).code, "INVALID_INPUT");
  assert.equal(retried(error), false);
});

test("a request header longer than the host reads is refused before a host starts", async () => {
  const root = await scratch("alpha2-node-long-line-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(root, STARTED_HOST(starts));
  const assets = Object.fromEntries(
    Array.from({ length: 140_000 }, (_, index) => [
      `asset-${index}`,
      `/media/${"x".repeat(1_000)}-${index}.mov`,
    ]),
  );
  await assert.rejects(
    new Alpha2NodeClient({ hostPath }).exportProject(
      exportRequest(join(root, "out.mp4"), { assets }),
    ),
    (error) =>
      error.code === "INVALID_INPUT" &&
      /the host reads at most 134217728/.test(error.message),
  );
  assert.deepEqual(await startsIn(starts), []);
});

test("a project over the engine's text budget is refused before a host starts", async () => {
  const client = new Alpha2NodeClient({
    hostPath: process.execPath,
    concurrency: 1,
  });
  const request = exportRequest("/tmp/never.mp4");
  // A valid object whose text is over 64 MiB: only the text shows it.
  request.project.name = "x".repeat(64 * 1024 * 1024);
  for (const run of [
    () => client.exportProject(request),
    () => client.conform({ project: request.project }),
  ])
    await assert.rejects(
      run(),
      (error) =>
        error instanceof Alpha2ProjectValidationError &&
        /over the 67108864 byte limit/.test(error.problems[0]),
    );
});

test("a memory budget is checked before a host starts, and sent as given", async () => {
  const client = new Alpha2NodeClient({
    hostPath: process.execPath,
    concurrency: 1,
  });
  await assert.rejects(
    client.exportProject(
      exportRequest("/tmp/never.mp4", { memory: { inFlightBytes: 0 } }),
    ),
    (error) =>
      error.code === "INVALID_INPUT" &&
      /memory\.inFlightBytes/.test(error.message),
  );
  await assert.rejects(
    client.exportProject(
      exportRequest("/tmp/never.mp4", { memory: { gpuBytes: 1 } }),
    ),
    (error) => error.code === "INVALID_INPUT" && /gpuBytes/.test(error.message),
  );
  await assert.rejects(
    client.exportProject(
      exportRequest("/tmp/never.mp4", { memory: { providerSourceBytes: 0 } }),
    ),
    (error) =>
      error.code === "INVALID_INPUT" &&
      /memory\.providerSourceBytes/.test(error.message),
  );
});

test("progress phases outside the protocol are refused", () => {
  assert.throws(() =>
    parseHostMessage(
      JSON.stringify({
        protocolVersion: 2,
        type: "progress",
        requestId: "r",
        phase: "done",
        completed: 1,
        total: 1,
      }),
    ),
  );
});

/** A host that cannot make its GPU device: once ready it reports `fatal` and exits unread. */
const FAILING_HOST = `import { ready, send } from ${IO};
ready();
send({ type: "fatal", error: { code: "GPU_INIT_FAILED", message: "no adapter", fatal: true } }, () => process.exit(70));
`;

/** Larger than a pipe buffer, so it is still partly unwritten when the host exits. */
const largeRequest = (output, overrides = {}) =>
  exportRequest(output, {
    assets: Object.fromEntries(
      Array.from({ length: 120_000 }, (_, i) => [
        `asset-${i}`,
        `/media/${"x".repeat(48)}-${i}.mov`,
      ]),
    ),
    ...overrides,
  });

test("a host that exits before reading a large request reports why, without killing this process", async () => {
  const root = await scratch("alpha2-node-epipe-");
  const executable = await fakeHost(root, FAILING_HOST);
  const client = new Alpha2NodeClient({
    hostPath: executable,
    concurrency: 1,
  });
  await assert.rejects(
    client.exportProject(largeRequest(join(root, "output.mp4"))),
    (error) => error.code === "GPU_INIT_FAILED",
  );
});

test("aborting while a large request is being written settles as an abort", async () => {
  const root = await scratch("alpha2-node-abort-start-");
  // Never reads: the request stays half written until the abort ends the host.
  const executable = await fakeHost(
    root,
    `import { ready } from ${IO};
ready();
setInterval(() => {}, 1_000);
`,
  );
  const controller = new AbortController();
  const client = new Alpha2NodeClient({
    hostPath: executable,
    concurrency: 1,
  });
  setTimeout(() => controller.abort(), 200);
  await assert.rejects(
    client.exportProject(
      largeRequest(join(root, "output.mp4"), { signal: controller.signal }),
    ),
    (error) => error instanceof Alpha2AbortError,
  );
});

function exportRequest(output, overrides = {}) {
  return {
    project: {
      schema_version: 1,
      id: "project",
      name: "Project",
      settings: {
        width: 16,
        height: 16,
        frame_rate: { num: 30, den: 1 },
        sample_rate: 48_000,
      },
      sources: [],
      timeline: { tracks: [] },
    },
    assets: {},
    startTicks: 0,
    endTicks: 1,
    frameRate: { num: 30, den: 1 },
    output,
    ...overrides,
  };
}

/**
 * Writes a fake host and makes `directory` the working directory. The client runs
 * `<this node> serve`, which loads `host.mjs`; this works the same on every platform.
 */
async function fakeHost(directory, source) {
  await mkdir(directory, { recursive: true });
  await writeFile(join(directory, "host.mjs"), source);
  // `serve` has no extension: it is CommonJS whatever package.json is above the directory.
  await writeFile(
    join(directory, "package.json"),
    JSON.stringify({ type: "commonjs" }),
  );
  await writeFile(
    join(directory, "serve"),
    'import(require("node:url").pathToFileURL(require("node:path").join(__dirname, "host.mjs")).href);\n',
  );
  process.chdir(directory);
  return process.execPath;
}

function assertExited(pid) {
  assert.ok(Number.isSafeInteger(pid) && pid > 0, `no pid: ${pid}`);
  assert.throws(() => process.kill(pid, 0), { code: "ESRCH" });
}

function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function waitUntil(condition, what) {
  const until = Date.now() + 5_000;
  while (!condition()) {
    if (Date.now() > until) assert.fail(`waited 5 s for ${what}`);
    await new Promise((resolveWait) => setTimeout(resolveWait, 20));
  }
}

/** Records its pid, sends `progress` then success, and exits when stdin ends. */
const RECORDING_HOST = (pidFile) => `import { writeFileSync } from "node:fs";
import { progress, respond, serve } from ${IO};
writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));
serve((request) => {
  progress(request, { phase: "frames", completed: 1, total: 2 });
  setTimeout(() => {
    progress(request, { phase: "frames", completed: 2, total: 2 });
    respond(request, { ok: true, result: { output: request.output, frames: 2 } });
  }, 50);
});
`;

/**
 * Runs `body` in a separate Node process so an uncaught error cannot end the test runner, and
 * reports whether the spawned host is still alive once the client is closed.
 */
async function runEmbedded(root, body, { fdLimit } = {}) {
  const pidFile = join(root, "host.pid");
  const executable = await fakeHost(root, RECORDING_HOST(pidFile));
  const script = join(root, "embedded.mjs");
  await writeFile(
    script,
    `import { existsSync, readFileSync } from "node:fs";
import { Alpha2NodeClient } from ${JSON.stringify(new URL("../dist/index.js", import.meta.url).href)};
const exportRequest = ${exportRequest.toString()};
const client = new Alpha2NodeClient({ hostPath: ${JSON.stringify(executable)}, concurrency: 1 });
const output = ${JSON.stringify(join(root, "output.mp4"))};
const outcome = await (${body})({ client, exportRequest, output });
await client.close();
await new Promise((resolve) => setTimeout(resolve, 300));
let hostAlive = false;
if (existsSync(${JSON.stringify(pidFile)})) {
  const pid = Number(readFileSync(${JSON.stringify(pidFile)}, "utf8"));
  try { process.kill(pid, 0); hostAlive = true; process.kill(pid, "SIGKILL"); } catch {}
}
process.stdout.write(JSON.stringify({ ...outcome, hostStarted: existsSync(${JSON.stringify(pidFile)}), hostAlive }) + "\\n");
`,
  );
  const { spawn } = await import("node:child_process");
  const command =
    fdLimit === undefined
      ? [process.execPath, [script]]
      : [
          "/bin/sh",
          [
            "-c",
            `ulimit -n ${fdLimit} && exec "$0" "$1"`,
            process.execPath,
            script,
          ],
        ];
  const child = spawn(command[0], command[1], {
    cwd: root,
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => (stdout += chunk));
  child.stderr.on("data", (chunk) => (stderr += chunk));
  const timer = setTimeout(() => child.kill("SIGKILL"), 15_000);
  const [code, signal] = await new Promise((resolve) =>
    child.on("close", (...args) => resolve(args)),
  );
  clearTimeout(timer);
  assert.equal(
    code,
    0,
    `the embedding process ended with ${signal ?? code}: ${stderr}${stdout}`,
  );
  return JSON.parse(stdout.trim().split("\n").at(-1));
}

const DESCRIBE_REJECTION = `(error) => ({ name: error?.constructor?.name, code: error?.code, message: String(error?.message), cause: error?.cause?.message })`;

test(
  "a host that cannot be spawned for want of descriptors is a HOST_START_FAILED rejection",
  {
    skip:
      process.platform === "win32" &&
      "the descriptor limit is set with POSIX ulimit, and /dev/null is opened to use it up",
  },
  async () => {
    const root = await scratch("alpha2-node-emfile-");
    // Exhaust descriptors so the spawn fails with EMFILE before stdio is set up.
    const outcome = await runEmbedded(
      root,
      `async ({ client, exportRequest, output }) => {
        const { openSync, closeSync } = await import("node:fs");
        const held = [];
        try { for (;;) held.push(openSync("/dev/null", "r")); } catch (error) { if (error.code !== "EMFILE") throw error; }
        let result;
        try { await client.getCapabilities(); result = { resolved: true }; }
        catch (error) { result = (${DESCRIBE_REJECTION})(error); }
        // An export with a signal fails the same way, and aborting it afterwards finds nothing left to end.
        const controller = new AbortController();
        const exported = await client.exportProject(exportRequest(output, { signal: controller.signal })).then(() => "resolved", (error) => error.code);
        controller.abort();
        for (const fd of held) closeSync(fd);
        // The slot is free and nothing is left listening: the next request runs.
        const capabilities = await client.getCapabilities().then(() => "resolved", (error) => error.code);
        return { ...result, held: held.length, exported, next: capabilities };
      }`,
      { fdLimit: 64 },
    );
    assert.ok(outcome.held > 0, JSON.stringify(outcome));
    assert.equal(outcome.name, "Alpha2HostError", JSON.stringify(outcome));
    assert.equal(outcome.code, "HOST_START_FAILED");
    assert.match(outcome.message, /EMFILE/);
    assert.equal(outcome.exported, "HOST_START_FAILED");
    assert.equal(outcome.next, "resolved");
  },
);

test(
  "a spawn that throws is a HOST_START_FAILED rejection",
  {
    skip:
      process.platform !== "linux" &&
      "an environment string over 128 KiB fails a spawn with E2BIG only on Linux (MAX_ARG_STRLEN)",
  },
  async () => {
    // spawn() throws synchronously for errors other than EACCES, EAGAIN, EMFILE, ENFILE and ENOENT.
    const root = await scratch("alpha2-node-spawn-throws-");
    const starts = join(root, "starts");
    const hostPath = await fakeHost(root, STARTED_HOST(starts));
    const saved = process.env.ALPHA2_NODE_TEST_HUGE;
    process.env.ALPHA2_NODE_TEST_HUGE = "x".repeat(256 * 1024);
    try {
      const error = await new Alpha2NodeClient({ hostPath })
        .getCapabilities()
        .then(
          () => assert.fail("the probe resolved"),
          (cause) => cause,
        );
      assert.equal(error.name, "Alpha2HostError");
      assert.equal(error.code, "HOST_START_FAILED");
      assert.match(error.message, /E2BIG/);
    } finally {
      if (saved === undefined) delete process.env.ALPHA2_NODE_TEST_HUGE;
      else process.env.ALPHA2_NODE_TEST_HUGE = saved;
    }
    assert.deepEqual(await startsIn(starts), []);
  },
);

test(
  "a batch file is refused as a host before it would start",
  {
    skip:
      process.platform !== "win32" &&
      "only Windows refuses to start a batch file without a shell",
  },
  async () => {
    const root = await scratch("alpha2-node-batch-");
    for (const name of ["alpha2-host.cmd", "alpha2-host.BAT"]) {
      const launcher = join(root, name);
      await writeFile(launcher, "@echo off\r\n");
      const error = await new Alpha2NodeClient({ hostPath: launcher })
        .exportProject(exportRequest(join(root, "never.mp4")))
        .then(
          () => assert.fail("the export resolved"),
          (cause) => cause,
        );
      assert.equal(error.code, "HOST_NOT_EXECUTABLE", name);
      assert.match(error.message, /not a batch file/);
      assert.equal(retried(error), false);
    }
  },
);

test("a request that cannot be written as JSON is refused before a host starts", async () => {
  const root = await scratch("alpha2-node-bigint-");
  const outcome = await runEmbedded(
    root,
    `async ({ client, exportRequest, output }) => {
        try {
          await client.exportProject(exportRequest(output, { proxies: { a: [{ path: "/x.mp4", madeFrom: { byte_length: 10n } }] } }));
          return { resolved: true };
        } catch (error) { return (${DESCRIBE_REJECTION})(error); }
      }`,
  );
  assert.equal(outcome.name, "Alpha2HostError", JSON.stringify(outcome));
  assert.equal(outcome.code, "INVALID_INPUT");
  assert.match(outcome.message, /JSON/);
  assert.match(outcome.cause, /BigInt/);
  assert.equal(outcome.hostStarted, false);
  assert.equal(outcome.hostAlive, false);
});

test("a project's text goes into a message without a project of its own", () => {
  const message = createRequest("still", "r-1", { stills: [] });
  const project = { name: "\u00e9\u4e2d\ud83d\ude00", sources: [] };
  const { data, headerBytes } = encodeMessage(message, JSON.stringify(project));
  assert.equal(headerBytes, data.length - 8);
  assert.deepEqual(JSON.parse(data.subarray(8).toString("utf8")), {
    ...message,
    project,
  });
  assert.throws(() => encodeMessage({ ...message, project }, "{}"), TypeError);
  assert.throws(() => encodeMessage({}, "{}"), TypeError);
});

test("a project that cannot be written as JSON is refused as INVALID_INPUT before a host starts", async () => {
  const root = await scratch("alpha2-node-project-bigint-");
  const starts = join(root, "starts");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, STARTED_HOST(starts)),
  });
  const bigint = exportRequest("out.mp4").project;
  bigint.settings.width = 16n;
  const cycle = exportRequest("out.mp4").project;
  cycle.settings.self = cycle;
  for (const project of [bigint, cycle])
    for (const call of [
      () => client.exportProject(exportRequest("out.mp4", { project })),
      () => client.still({ project, assets: {}, time: 0 }),
      () => client.conform({ project, assets: {} }),
    ])
      await assert.rejects(call(), (error) => {
        assert.ok(error instanceof Alpha2ProjectValidationError);
        assert.equal(error.code, "INVALID_INPUT");
        assert.equal(error.problems.length, 1);
        assert.match(error.problems[0], /^project cannot be written as JSON: /);
        return true;
      });
  assert.deepEqual(await startsIn(starts), []);
});

test("an async onProgress that rejects fails the export as PROGRESS_CALLBACK_FAILED", async () => {
  const root = await scratch("alpha2-node-async-progress-");
  const outcome = await runEmbedded(
    root,
    `async ({ client, exportRequest, output }) => {
        try {
          await client.exportProject(exportRequest(output, { onProgress: async () => { throw new Error("progress store down"); } }));
          return { resolved: true };
        } catch (error) { return (${DESCRIBE_REJECTION})(error); }
      }`,
  );
  assert.equal(outcome.name, "Alpha2HostError", JSON.stringify(outcome));
  assert.equal(outcome.code, "PROGRESS_CALLBACK_FAILED");
  assert.equal(outcome.cause, "progress store down");
  assert.equal(outcome.hostStarted, true);
  assert.equal(outcome.hostAlive, false);
});

test("an async onProgress still running when the host answers is waited for, and its rejection fails the export", async () => {
  const root = await scratch("alpha2-node-late-progress-");
  const outcome = await runEmbedded(
    root,
    `async ({ client, exportRequest, output }) => {
        const seen = [];
        try {
          await client.exportProject(exportRequest(output, {
            onProgress: async ({ completed }) => {
              seen.push(completed);
              if (completed === 2) {
                await new Promise((resolve) => setTimeout(resolve, 200));
                throw new Error("last write lost");
              }
            },
          }));
          return { resolved: true, seen };
        } catch (error) { return { ...(${DESCRIBE_REJECTION})(error), seen }; }
      }`,
  );
  assert.equal(
    outcome.code,
    "PROGRESS_CALLBACK_FAILED",
    JSON.stringify(outcome),
  );
  assert.equal(outcome.cause, "last write lost");
  assert.deepEqual(outcome.seen, [1, 2]);
});

test("an async onResult that rejects rejects the export with its error", async () => {
  const root = await scratch("alpha2-node-async-result-");
  const outcome = await runEmbedded(
    root,
    `async ({ client, exportRequest, output }) => {
        const progress = [];
        try {
          await client.exportProject(exportRequest(output, {
            onProgress: async ({ completed }) => { progress.push(completed); },
            onResult: async (result) => { await null; throw new Error("metrics store down: " + result.frames); },
          }));
          return { resolved: true };
        } catch (error) { return { ...(${DESCRIBE_REJECTION})(error), progress }; }
      }`,
  );
  assert.equal(outcome.name, "Error", JSON.stringify(outcome));
  assert.equal(outcome.message, "metrics store down: 2");
  assert.deepEqual(outcome.progress, [1, 2]);
  assert.equal(outcome.hostAlive, false);
});

/** Whether a reference retry policy would run `error`'s export again. */
function retried(error) {
  const failure = failureOf(error);
  assert.ok(failure, `${error.code} carries no failure`);
  return decideRetry([
    {
      failure,
      profile: RETRY_PROFILES[0],
      renderer: "gpu",
      videoEncoder: "default",
    },
  ]).retry;
}

/** Answers every request with `answer`, or for a `fatal` answer sends it and exits 70. */
const ANSWERING_HOST = (answer) => `import { respond, send, serve } from ${IO};
const answer = ${JSON.stringify(answer)};
serve((request) => {
  if (answer.type === "fatal") send(answer, () => process.exit(70));
  else respond(request, answer);
});
`;

test("a host that cannot make its GPU device is an Alpha2GpuInitializationError, whichever way it says so", async () => {
  const root = await scratch("alpha2-node-gpu-init-");
  const cases = [
    {
      name: "fatal",
      host: `import { send, serve } from ${IO};
serve(() => process.stderr.write("alpha2-host: no adapter\\n", () => send({ type: "fatal", error: { code: "GPU_INIT_FAILED", message: "could not acquire a GPU adapter" } }, () => process.exit(70))));
`,
      message: /could not acquire a GPU adapter/,
    },
    {
      name: "exit 70",
      host: `import { serve } from ${IO};
serve(() => process.stderr.write("alpha2-host: no adapter\\n", () => process.exit(70)));
`,
      message: /no adapter/,
      exitCode: 70,
    },
  ];
  for (const { name, host, message, exitCode } of cases) {
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(join(root, name.replace(" ", "-")), host),
    });
    for (const request of [
      () => client.getCapabilities(),
      () => client.exportProject(exportRequest(join(root, "out.mp4"))),
    ]) {
      const error = await request().then(
        () => assert.fail("the request resolved"),
        (cause) => cause,
      );
      assert.ok(error instanceof Alpha2GpuInitializationError, name);
      assert.equal(error.code, "GPU_INIT_FAILED", name);
      assert.match(error.message, message, name);
      assert.match(error.stderr, /alpha2-host: no adapter/, name);
      if (exitCode !== undefined) assert.equal(error.exitCode, exitCode, name);
      assert.equal(failureOf(error).hostCode, "GPU_INIT_FAILED", name);
    }
  }
  const decode = new Alpha2NodeClient({
    hostPath: await fakeHost(
      join(root, "decode"),
      ANSWERING_HOST({
        type: "fatal",
        error: {
          code: "HARDWARE_DECODE_UNAVAILABLE",
          message: "a Vulkan adapter without a video-decode queue",
        },
      }),
    ),
  });
  const error = await decode.getCapabilities().then(
    () => assert.fail("the probe resolved"),
    (cause) => cause,
  );
  assert.equal(error.code, "HARDWARE_DECODE_UNAVAILABLE");
  assert.ok(!(error instanceof Alpha2GpuInitializationError));
  assert.equal(failureOf(error).code, "INVALID_INPUT");
});

test("every refusal the client makes itself carries a classified failure", async () => {
  const client = new Alpha2NodeClient({
    hostPath: process.execPath,
    concurrency: 1,
  });
  const refusals = [
    exportRequest("/tmp/never-written.mp4", { startTicks: 0, endTicks: 0 }),
    exportRequest("/tmp/never-written.mp4", {
      videoQuality: { mode: "bogus" },
    }),
    exportRequest("/tmp/never-written.mp4", { loudness: { target: "loud" } }),
    exportRequest("/tmp/never-written.mp4", { project: { id: "" } }),
  ];
  for (const request of refusals) {
    const error = await client.exportProject(request).then(
      () => assert.fail("the export resolved"),
      (cause) => cause,
    );
    assert.equal(error.code, "INVALID_INPUT", error.message);
    const failure = failureOf(error);
    assert.equal(failure?.code, "INVALID_INPUT", error.message);
    assert.equal(failure.origin, "node");
    assert.equal(failure.operation, "export");
    assert.equal(failure.phase, "prepare");
    assert.equal(failure.hostCode, "INVALID_INPUT");
    assert.equal(failure.message, error.message);
    assert.equal(retried(error), false, error.message);
  }
});

test("a host error without a failure, and a host that cannot run, are classified by their code", async () => {
  const root = await scratch("alpha2-node-failure-");
  const cases = [
    [
      { ok: false, error: { code: "INVALID_REQUEST", message: "bad line" } },
      "INVALID_REQUEST",
      "INVALID_INPUT",
      false,
    ],
    [
      { ok: false, error: { code: "UNSUPPORTED_PROTOCOL", message: "v9" } },
      "UNSUPPORTED_PROTOCOL",
      "INVALID_INPUT",
      false,
    ],
    [
      {
        type: "fatal",
        error: {
          code: "HARDWARE_DECODE_UNAVAILABLE",
          message: "no decode device",
        },
      },
      "HARDWARE_DECODE_UNAVAILABLE",
      "INVALID_INPUT",
      false,
    ],
    [
      { type: "fatal", error: { code: "GPU_INIT_FAILED", message: "none" } },
      "GPU_INIT_FAILED",
      "UNKNOWN",
      true,
    ],
  ];
  for (const [index, [answer, code, failureCode, retry]] of cases.entries()) {
    const executable = await fakeHost(
      join(root, `host-${index}`),
      ANSWERING_HOST(answer),
    );
    const client = new Alpha2NodeClient({ hostPath: executable });
    const error = await client
      .exportProject(exportRequest(join(root, `out-${index}.mp4`)))
      .then(
        () => assert.fail("the export resolved"),
        (cause) => cause,
      );
    assert.equal(error.code, code);
    const failure = failureOf(error);
    assert.equal(failure?.code, failureCode, code);
    assert.equal(failure.hostCode, code);
    assert.equal(failure.phase, "prepare");
    assert.equal(retried(error), retry, code);
  }
});

test(
  "a file that cannot be executed is refused before it would start",
  {
    skip:
      process.platform === "win32" &&
      "Windows has no execute permission: the client checks that the file exists",
  },
  async () => {
    const root = await scratch("alpha2-node-not-executable-");
    const plain = join(root, "not-executable");
    await writeFile(plain, "#!/bin/sh\n");
    await chmod(plain, 0o644);
    const error = await new Alpha2NodeClient({ hostPath: plain })
      .exportProject(exportRequest(join(root, "never.mp4")))
      .then(
        () => assert.fail("the export resolved"),
        (cause) => cause,
      );
    assert.equal(error.code, "HOST_NOT_EXECUTABLE");
    assert.equal(failureOf(error)?.code, "INVALID_INPUT");
    assert.equal(retried(error), false);
  },
);

test("every code the client makes is classified in the shared table", async () => {
  const table = JSON.parse(
    await readFile(
      new URL("../../../../tests/cases/failure-classes.json", import.meta.url),
      "utf8",
    ),
  );
  const srcDir = new URL("../src/", import.meta.url);
  const source = (
    await Promise.all(
      readdirSync(srcDir)
        .filter((name) => name.endsWith(".ts"))
        .map((name) => readFile(new URL(name, srcDir), "utf8")),
    )
  ).join("\n");
  const made = new Set(
    [
      ...source.matchAll(/new Alpha2HostError\(\s*"([A-Z_]+)"/g),
      ...source.matchAll(/super\(\s*"([A-Z_]+)"/g),
    ].map((match) => match[1]),
  );
  assert.ok(made.size >= 8, [...made].join());
  for (const code of made)
    assert.ok(
      code in table.node || code in table.protocol,
      `${code} is not in tests/cases/failure-classes.json`,
    );
});

test("parseHostMessage reads state messages and a response's host state", () => {
  const draining = {
    protocolVersion: 2,
    type: "state",
    state: "draining",
    reason: "memory",
    details: { activity: "idle", requestsServed: 3 },
  };
  assert.deepEqual(parseHostMessage(JSON.stringify(draining)), draining);
  const answered = {
    protocolVersion: 2,
    requestId: "r",
    ok: true,
    result: { state: "ready", reason: "started", details: {} },
    hostState: "ready",
  };
  assert.deepEqual(parseHostMessage(JSON.stringify(answered)), answered);
  for (const message of [
    { protocolVersion: 2, type: "ready" },
    { ...draining, state: "stopped" },
    { ...draining, reason: undefined },
    { ...draining, details: [] },
    { ...answered, hostState: "busy" },
    { ...answered, hostState: undefined },
  ])
    assert.throws(
      () => parseHostMessage(JSON.stringify(message)),
      JSON.stringify(message),
    );
});

test("parseHostMessage needs an extract progress's stage, pass and covered span", () => {
  const full = {
    protocolVersion: 2,
    type: "progress",
    requestId: "r",
    phase: "extract",
    stage: "pass",
    pass: 0,
    completed: 2,
    total: null,
    covered: 4_000,
    span: 40_000,
  };
  assert.deepEqual(parseHostMessage(JSON.stringify(full)), full);
  for (const message of [
    { ...full, stage: undefined },
    { ...full, stage: "load" },
    { ...full, pass: undefined },
    { ...full, covered: undefined },
    { ...full, span: -1 },
    { ...full, covered: 40_001 },
  ])
    assert.throws(
      () => parseHostMessage(JSON.stringify(message)),
      /invalid progress message/,
      JSON.stringify(message),
    );
});

const ENDING_HOST = `import { respond, send, serve } from ${IO};
let extract;
serve((request) => {
  if (request.operation === "extract") {
    extract = request;
    send({ type: "progress", requestId: request.requestId, phase: "extract", stage: "end", pass: 1, completed: 4, total: null, covered: 9, span: 9 });
    send({ type: "extract.step", requestId: request.requestId, seq: 0, step: "end" });
    return;
  }
  if (request.operation === "extract.ack") {
    respond(extract, { ok: true, result: { dataSets: [], timings: {} } });
    return;
  }
  respond(request, { ok: true, result: {} });
});
`;

const stepping = (client, step, milliseconds = 10_000) =>
  client.extract(
    {
      project: exportRequest().project,
      request: { extractor: "example.levels", version: 1 },
      signal: AbortSignal.timeout(milliseconds),
    },
    { ...emittingExtractor(() => {}), end: step },
  );

const NESTED_CALLS = {
  extract: (client) => stepping(client, () => {}),
  capabilities: (client) => client.getCapabilities(),
};

async function endingClients(prefix, count, concurrency) {
  const hostPath = await fakeHost(await scratch(prefix), ENDING_HOST);
  return Array.from(
    { length: count },
    () => new Alpha2NodeClient({ hostPath, concurrency }),
  );
}

for (const [operation, nested] of Object.entries(NESTED_CALLS)) {
  test(`a nested ${operation} that no host can ever take is refused at once`, async () => {
    const [client] = await endingClients("alpha2-node-nested-", 1, 1);
    const refusals = [];
    await stepping(
      client,
      async () => {
        await new Promise((next) => setTimeout(next, 5));
        await nested(client).catch((error) => refusals.push(error));
      },
      2_000,
    );
    assert.equal(refusals.length, 1);
    assert.equal(refusals[0].code, "INVALID_INPUT");
    assert.match(refusals[0].message, /another client or a higher concurrency/);
    await nested(client);
  });

  test(`a nested ${operation} that a host can take is answered`, async () => {
    const [outer, inner] = await endingClients("alpha2-node-nested-", 2, 1);
    const [wide] = await endingClients("alpha2-node-nested-", 1, 2);
    for (const [holds, asks] of [
      [outer, inner],
      [wide, wide],
    ]) {
      let answered = false;
      await stepping(holds, async () => {
        await nested(asks);
        answered = true;
      });
      assert.ok(answered);
    }
  });
}

test("a call from a step within a step is refused when both hosts wait for it", async () => {
  const [client] = await endingClients("alpha2-node-nested-deep-", 1, 2);
  const codes = [];
  await stepping(client, () =>
    stepping(client, () =>
      client.getCapabilities().catch((error) => codes.push(error.code)),
    ),
  );
  assert.deepEqual(codes, ["INVALID_INPUT"]);
});

test("of two steps that both call in, the second is refused and the first answered", async () => {
  const [client] = await endingClients("alpha2-node-nested-two-", 1, 2);
  let arrived = 0;
  let open;
  const both = new Promise((next) => {
    open = next;
  });
  const outcomes = [];
  const calling = () =>
    stepping(client, async () => {
      arrived += 1;
      if (arrived === 2) open();
      await both;
      await stepping(client, () => {}).then(
        () => outcomes.push("answered"),
        (error) => outcomes.push(error.code),
      );
    });
  await Promise.all([calling(), calling()]);
  assert.deepEqual(outcomes.sort(), ["INVALID_INPUT", "answered"]);
});

test("a call that a progress callback starts is answered after the request", async () => {
  const [client] = await endingClients("alpha2-node-nested-progress-", 1, 1);
  let report;
  await client.extract(
    {
      project: exportRequest().project,
      request: { extractor: "example.levels", version: 1 },
      onProgress: () => {
        report ??= client.getCapabilities({
          signal: AbortSignal.timeout(10_000),
        });
      },
    },
    emittingExtractor(() => {}),
  );
  assert.ok(await report);
});

test("an extract progress reaches onProgress with its stage and covered span", async () => {
  const root = await scratch("alpha2-node-extract-progress-");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, ENDING_HOST),
  });
  const heard = [];
  await client.extract(
    {
      project: exportRequest().project,
      request: { extractor: "example.levels", version: 1 },
      onProgress: (progress) => heard.push(progress),
    },
    emittingExtractor(() => {}),
  );
  assert.deepEqual(heard, [
    {
      phase: "extract",
      stage: "end",
      pass: 1,
      completed: 4,
      total: null,
      covered: 9,
      span: 9,
    },
  ]);
});

test(
  "a host that never writes is HOST_START_TIMEOUT and is killed",
  { timeout: 20_000 },
  async () => {
    const root = await scratch("alpha2-node-start-timeout-");
    const pidFile = join(root, "host.pid");
    const hostPath = await fakeHost(
      root,
      `import { writeFileSync } from "node:fs";
writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));
setTimeout(() => {}, 60_000);
`,
    );
    // Long enough for a slow machine to start the host and let it write its pid.
    const started = Date.now();
    const error = await new Alpha2NodeClient({
      hostPath,
      hostStartTimeoutMs: 3_000,
    })
      .exportProject(exportRequest(join(root, "out.mp4")))
      .then(
        () => assert.fail("the export resolved"),
        (cause) => cause,
      );
    assert.ok(Date.now() - started < 8_000, `${Date.now() - started} ms`);
    assert.equal(error.code, "HOST_START_TIMEOUT", error.message);
    assert.match(error.message, /did not start within 3000 ms/);
    assert.equal(failureOf(error)?.code, "UNKNOWN");
    assertExited(Number(await readFile(pidFile, "utf8")));
  },
);

test("a slow host that writes ready in time is not timed out", async () => {
  const root = await scratch("alpha2-node-start-ready-");
  // The answer comes after the start limit; the limit leaves a slow machine room to start the host.
  const hostPath = await fakeHost(
    root,
    `import { ready, requests, respond } from ${IO};
setTimeout(ready, 200);
requests((request) => {
  setTimeout(() => respond(request, { ok: true, result: { output: request.output } }), 3_500);
});
`,
  );
  assert.equal(
    await new Alpha2NodeClient({
      hostPath,
      hostStartTimeoutMs: 3_000,
    }).exportProject(exportRequest("slow.mp4")),
    "slow.mp4",
  );
});

test("a host that answers before its ready state is INVALID_RESPONSE", async () => {
  const root = await scratch("alpha2-node-no-ready-");
  const hostPath = await fakeHost(
    root,
    `import { requests, respond } from ${IO};
respond({ requestId: "unknown" }, { ok: true, result: {} });
requests(() => {});
`,
  );
  await assert.rejects(
    new Alpha2NodeClient({
      hostPath,
      hostStartTimeoutMs: 5_000,
    }).exportProject(exportRequest("plain.mp4")),
    (error) => {
      assert.equal(error.code, "INVALID_RESPONSE", error.message);
      assert.match(error.message, /before its ready state/);
      return true;
    },
  );
});

test("a start timeout that is not above zero is refused, and Infinity waits forever", async () => {
  const root = await scratch("alpha2-node-start-option-");
  const hostPath = await fakeHost(root, STARTED_HOST(join(root, "starts")));
  for (const hostStartTimeoutMs of [0, -1, Number.NaN, "5000", null]) {
    assert.throws(
      () => new Alpha2NodeClient({ hostPath, hostStartTimeoutMs }),
      (error) => {
        assert.equal(error.code, "INVALID_INPUT", String(hostStartTimeoutMs));
        assert.match(error.message, /hostStartTimeoutMs/);
        return true;
      },
    );
  }
  assert.equal(
    await new Alpha2NodeClient({
      hostPath,
      hostStartTimeoutMs: Number.POSITIVE_INFINITY,
    }).exportProject(exportRequest("forever.mp4")),
    "forever.mp4",
  );
});

/** Logs every request, answers a cancel as `serve` does unless `answerCancel: false`. */
const CANCELLABLE_HOST = (
  log,
  { answerCancel = true } = {},
) => `import { appendFileSync } from "node:fs";
import { progress, respond, serve } from ${IO};
const record = (line) => appendFileSync(${JSON.stringify(log)}, line + "\\n");
record("start " + process.pid);
let running;
serve((request) => {
  record(request.operation + " ");
  running = request;
  progress(request, { phase: "frames", completed: 0, total: 100 });
}, {
  onCancel: (cancel) => {
    record("cancel " + cancel.target);
    if (!${answerCancel}) return;
    respond(cancel, { ok: true, result: { target: cancel.target, state: cancel.target === running?.requestId ? "running" : "pending" } });
    setTimeout(() => {
      record("partial removed");
      respond(running, { ok: false, error: { code: "CANCELLED", message: "native export was cancelled: the client cancelled request " + running.requestId } });
    }, 100);
  },
});
`;

test(
  "an abort sends a cancel, settles once the host answers, and keeps the host",
  { timeout: 10_000 },
  async () => {
    const root = await scratch("alpha2-node-cancel-line-");
    const log = join(root, "log");
    const hostPath = await fakeHost(root, CANCELLABLE_HOST(log));
    const controller = new AbortController();
    let aborted;
    const client = new Alpha2NodeClient({ hostPath });
    const error = await client
      .exportProject(
        exportRequest("out.mp4", {
          signal: controller.signal,
          onProgress: () => {
            aborted = Date.now();
            controller.abort();
          },
        }),
      )
      .then(
        () => assert.fail("the export resolved"),
        (cause) => cause,
      );
    assert.ok(error instanceof Alpha2AbortError, String(error));
    assert.ok(Date.now() - aborted < 3_000, `${Date.now() - aborted} ms`);
    const lines = await startsIn(log);
    assert.equal(lines[1], "export ");
    assert.match(lines[2], /^cancel node-\d+-\d+-\d+$/);
    // The host answered the request, having removed its partial file.
    assert.equal(lines[3], "partial removed");
    const pid = Number(lines[0].split(" ")[1]);
    assert.ok(alive(pid), "the host was ended");
    await client.close();
    assertExited(pid);
  },
);

const FINISHING_HOST = (
  log,
) => `import { appendFileSync, writeFileSync } from "node:fs";
import { progress, respond, serve } from ${IO};
const record = (line) => appendFileSync(${JSON.stringify(log)}, line + "\\n");
let running;
const finish = () => {
  if (running.operation === "still") {
    const [first] = running.stills;
    respond(running, { ok: false, error: { code: "CANCELLED", message: "native export was cancelled; already in place: " + first.output, details: { outputsInPlace: [first.output] } } });
    return;
  }
  writeFileSync(running.output, "the finished film");
  record("published");
  respond(running, { ok: true, result: { output: running.output } });
};
serve((request) => {
  running = request;
  if (request.operation === "still") writeFileSync(request.stills[0].output, "first still");
  else progress(request, { phase: "finalizing", completed: 100, total: 100 });
  record(request.operation);
  if (request.stills?.length === 1 || request.output?.endsWith("control.mp4")) finish();
}, {
  onCancel: (cancel) => {
    record("cancel");
    respond(cancel, { ok: true, result: { target: cancel.target, state: "running" } });
    finish();
  },
});
`;

test("a cancel that arrives while the file is being finished does not hide the finished file", async () => {
  const root = await scratch("alpha2-node-cancel-finishing-");
  const log = join(root, "log");
  const hostPath = await fakeHost(root, FINISHING_HOST(log));
  const client = new Alpha2NodeClient({ hostPath });
  const control = join(root, "control.mp4");
  assert.equal(await client.exportProject(exportRequest(control)), control);

  const output = join(root, "film.mp4");
  await writeFile(output, "the earlier film");
  const controller = new AbortController();
  assert.equal(
    await client.exportProject(
      exportRequest(output, {
        overwrite: true,
        signal: controller.signal,
        onProgress: ({ phase }) => {
          if (phase === "finalizing") controller.abort();
        },
      }),
    ),
    output,
  );
  assert.deepEqual(await startsIn(log), [
    "export",
    "published",
    "export",
    "cancel",
    "published",
  ]);
  assert.equal(await readFile(output, "utf8"), "the finished film");
});

test("a failed progress callback after the file is finished names the file", async () => {
  const root = await scratch("alpha2-node-callback-finishing-");
  const log = join(root, "log");
  const hostPath = await fakeHost(root, FINISHING_HOST(log));
  const client = new Alpha2NodeClient({ hostPath });
  const failed = new Error("progress store down");
  for (const [name, onProgress] of [
    [
      "thrown.mp4",
      () => {
        throw failed;
      },
    ],
    ["rejected.mp4", () => Promise.reject(failed)],
    [
      "late.control.mp4",
      () => new Promise((_, reject) => setTimeout(() => reject(failed), 200)),
    ],
  ]) {
    const output = join(root, name);
    const error = await client
      .exportProject(exportRequest(output, { onProgress }))
      .then(
        () => assert.fail(`${name}: the export resolved`),
        (cause) => cause,
      );
    assert.equal(error.code, "PROGRESS_CALLBACK_FAILED", name);
    assert.equal(error.cause, failed, name);
    assert.deepEqual(error.details, { outputsInPlace: [output] }, name);
    assert.equal(await readFile(output, "utf8"), "the finished film", name);
  }
});

test("a cancelled still request names the stills that are already in place", async () => {
  const root = await scratch("alpha2-node-cancel-stills-");
  const log = join(root, "log");
  const hostPath = await fakeHost(root, FINISHING_HOST(log));
  const client = new Alpha2NodeClient({ hostPath });
  const { project, assets } = exportRequest("");
  const [first, second] = ["a.png", "b.png"].map((name) => join(root, name));
  const refused = (request) =>
    client.stills({ project, assets, ...request }).then(
      () => assert.fail("the stills resolved"),
      (error) => error,
    );
  const control = await refused({ stills: [{ time: 0, output: first }] });
  assert.equal(control.code, "CANCELLED");
  assert.deepEqual(control.details, { outputsInPlace: [first] });

  const controller = new AbortController();
  const pending = refused({
    stills: [
      { time: 0, output: first },
      { time: 1, output: second },
    ],
    signal: controller.signal,
  });
  while ((await startsIn(log)).length < 2)
    await new Promise((next) => setTimeout(next, 10));
  controller.abort();
  const error = await pending;
  assert.equal((await startsIn(log)).at(-1), "cancel");
  assert.equal(await readFile(first, "utf8"), "first still");
  assert.ok(error instanceof Alpha2AbortError, String(error));
  assert.deepEqual(error.details, { outputsInPlace: [first] });
});

async function whileWritesReportLate(run) {
  const write = HostWire.prototype.write;
  HostWire.prototype.write = function (written, callback) {
    write.call(
      this,
      written,
      callback && ((error) => setTimeout(() => callback(error), 1_000)),
    );
  };
  try {
    return await run();
  } finally {
    HostWire.prototype.write = write;
  }
}

test("a request the host reported on is cancelled by message although its write has not reported", async () => {
  const root = await scratch("alpha2-node-late-write-cancel-");
  const log = join(root, "log");
  const hostPath = await fakeHost(root, CANCELLABLE_HOST(log));
  const client = new Alpha2NodeClient({ hostPath });
  const controller = new AbortController();
  await assert.rejects(
    whileWritesReportLate(() =>
      client.exportProject(
        exportRequest("out.mp4", {
          signal: controller.signal,
          onProgress: () => controller.abort(),
        }),
      ),
    ),
    (error) => error instanceof Alpha2AbortError,
  );
  const lines = await startsIn(log);
  assert.match(lines[2] ?? "", /^cancel node-/, lines.join());
  assert.equal(lines[3], "partial removed");
  assert.ok(alive(Number(lines[0].split(" ")[1])), "the host was ended");
});

test("a request the host reported on is not run again when the host exits before its write has reported", async () => {
  const root = await scratch("alpha2-node-late-write-exit-");
  const log = join(root, "log");
  const hostPath = await fakeHost(
    root,
    `import { appendFileSync } from "node:fs";
import { progress, serve } from ${IO};
serve((request) => {
  appendFileSync(${JSON.stringify(log)}, request.operation + "\\n");
  progress(request, { phase: "frames", completed: 0, total: 1 }, () => process.exit(3));
});
`,
  );
  const client = new Alpha2NodeClient({ hostPath });
  const error = await whileWritesReportLate(() =>
    client.exportProject(exportRequest("out.mp4")).then(
      () => assert.fail("the export resolved"),
      (cause) => cause,
    ),
  );
  assert.equal(error.code, "HOST_EXITED", error.message);
  assert.equal(error.exitCode, 3);
  assert.deepEqual(await startsIn(log), ["export"]);
});

test(
  "a host that does not answer a cancel within the timeout is ended",
  { timeout: 30_000 },
  async () => {
    const root = await scratch("alpha2-node-cancel-timeout-");
    const log = join(root, "log");
    const hostPath = await fakeHost(
      root,
      CANCELLABLE_HOST(log, { answerCancel: false }),
    );
    const controller = new AbortController();
    let aborted;
    const error = await new Alpha2NodeClient({ hostPath })
      .exportProject(
        exportRequest("out.mp4", {
          signal: controller.signal,
          onProgress: () => {
            aborted = Date.now();
            controller.abort();
          },
        }),
      )
      .then(
        () => assert.fail("the export resolved"),
        (cause) => cause,
      );
    const waited = Date.now() - aborted;
    assert.ok(error instanceof Alpha2AbortError, String(error));
    assert.ok(waited >= 4_900 && waited < 15_000, `${waited} ms`);
    const lines = await startsIn(log);
    assert.match(lines[2], /^cancel node-/);
    assertExited(Number(lines[0].split(" ")[1]));
  },
);

test("a host Windows blocks by policy is HOST_BLOCKED, which no retry mends", async () => {
  for (const status of [
    0xc0000428, 0xc0000361, 0xc0000362, 0xc0000363, 0xc0000364, 0xc0e90002,
    0xc0e90007, 0xc0e9000a, 0xc0e9000b,
  ]) {
    assert.equal(windowsPolicyBlocked(status), true, status.toString(16));
    // Node reports a Windows status unsigned, and a negative exit code is the same status.
    assert.equal(windowsPolicyBlocked(status - 2 ** 32), true);
  }
  for (const status of [0xc0000135, 0xc0000005, 0, 1, 127, null])
    assert.equal(windowsPolicyBlocked(status), false, String(status));
  if (process.platform !== "win32") return;
  const root = await scratch("alpha2-node-blocked-");
  // STATUS_INVALID_IMAGE_HASH, as Code Integrity ends a process whose DLL it refused.
  const hostPath = await fakeHost(root, "process.exit(-1073740760);\n");
  const error = await new Alpha2NodeClient({ hostPath })
    .exportProject(exportRequest(join(root, "out.mp4")))
    .then(
      () => assert.fail("the export resolved"),
      (cause) => cause,
    );
  assert.equal(error.code, "HOST_BLOCKED", error.message);
  assert.match(error.message, /status 0xC0000428/);
  assert.match(error.message, /Smart App Control/);
  assert.equal(failureOf(error)?.code, "INVALID_INPUT");
  assert.equal(retried(error), false);
});

test(
  "a musl-style spawn ENOENT for an existing file is HOST_LOAD_FAILED",
  {
    skip:
      process.platform !== "linux" &&
      "Linux only: the loader's missing interpreter is how a glibc build fails on musl",
  },
  async () => {
    const root = await scratch("alpha2-node-musl-");
    const hostPath = join(root, "alpha2-host");
    // execve fails ENOENT for a missing interpreter exactly as for a missing ELF loader.
    await writeFile(hostPath, "#!/nonexistent/interp\n");
    await chmod(hostPath, 0o755);
    const error = await new Alpha2NodeClient({ hostPath })
      .getCapabilities()
      .then(
        () => assert.fail("the call resolved"),
        (cause) => cause,
      );
    assert.equal(error.code, "HOST_LOAD_FAILED", error.message);
    assert.match(
      error.message,
      /program interpreter \/nonexistent\/interp is missing/,
    );
    assert.match(error.message, /musl/);
    assert.equal(failureOf(error)?.code, "INVALID_INPUT");
    assert.equal(retried(error), false);
  },
);

test("the glibc refusal names the floor", async () => {
  const root = await scratch("alpha2-node-glibc-");
  const words =
    "/opt/alpha2/bin/alpha2-host: /lib/x86_64-linux-gnu/libc.so.6: version `GLIBC_2.38' not found (required by /opt/alpha2/bin/alpha2-host)";
  const hostPath = await fakeHost(
    root,
    `process.stderr.write(${JSON.stringify(words + "\n")}, () => process.exit(1));\n`,
  );
  const error = await new Alpha2NodeClient({ hostPath }).getCapabilities().then(
    () => assert.fail("the call resolved"),
    (cause) => cause,
  );
  assert.equal(error.code, "HOST_LOAD_FAILED", error.message);
  assert.match(
    error.message,
    /GLIBC_2\.38.*; this alpha2-host needs glibc 2\.\d+ or later \(this system has /s,
  );
});

/**
 * Logs `start`, `request` and `exit` lines with its pid and answers with its pid, modes and request
 * count; `behavior` is code run first for each request, which may answer and return.
 */
const POOLED_HOST = (
  log,
  behavior = "",
) => `import { appendFileSync, existsSync, writeFileSync } from "node:fs";
import { drain, respond, serve } from ${IO};
const record = (line) => appendFileSync(${JSON.stringify(log)}, line + "\\n");
record("start " + process.pid);
process.on("exit", () => record("exit " + process.pid));
let served = 0;
serve((request) => {
  served += 1;
  record("request " + process.pid);
  const result = { pid: process.pid, decode: process.env.ALPHA2_VIDEO_DECODE ?? "unset", renderer: process.env.ALPHA2_RENDERER ?? "unset", served };
  ${behavior}
  respond(request, { ok: true, result });
});
`;

async function exported(client, overrides = {}) {
  let result;
  await client.exportProject(
    exportRequest("out.mp4", {
      ...overrides,
      onResult: (value) => (result = value),
    }),
  );
  return result;
}

test("a client sends its requests one after another to the host it keeps, and close ends it", async () => {
  const root = await scratch("alpha2-node-pool-reuse-");
  const log = join(root, "log");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, POOLED_HOST(log)),
  });
  const first = await exported(client);
  const second = await exported(client);
  assert.equal(second.pid, first.pid);
  assert.equal(second.served, 2);
  const [third, fourth] = await Promise.all([
    exported(client),
    exported(client),
  ]);
  assert.deepEqual(
    [third.pid, fourth.pid, third.served + fourth.served],
    [first.pid, first.pid, 7],
  );
  await client.close();
  assertExited(first.pid);
  const after = await exported(client);
  assert.notEqual(after.pid, first.pid);
  assert.equal(after.served, 1);
});

test("a host that reports draining in a state message is sent no more requests", async () => {
  const root = await scratch("alpha2-node-pool-drain-state-");
  const log = join(root, "log");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(
      root,
      POOLED_HOST(
        log,
        `if (served === 1) setTimeout(() => drain("idle"), 50);`,
      ),
    ),
  });
  const first = await exported(client);
  // The host exits only once the client closes its stdin.
  await waitUntil(() => !alive(first.pid), "the draining host to exit");
  const second = await exported(client);
  assert.notEqual(second.pid, first.pid);
  assert.equal(second.served, 1);
});

test("a response whose host state is draining removes its host", async () => {
  const root = await scratch("alpha2-node-pool-drain-answer-");
  const log = join(root, "log");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(
      root,
      POOLED_HOST(
        log,
        `if (served === 1) return respond(request, { ok: true, result, hostState: "draining" });`,
      ),
    ),
  });
  const first = await exported(client);
  const second = await exported(client);
  assert.notEqual(second.pid, first.pid);
  assert.equal(second.served, 1);
  await waitUntil(() => !alive(first.pid), "the draining host to exit");
});

test("a host that exits while idle is replaced by a new one", async () => {
  const root = await scratch("alpha2-node-pool-idle-exit-");
  const log = join(root, "log");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(
      root,
      POOLED_HOST(
        log,
        `if (served === 1) setTimeout(() => process.exit(0), 50);`,
      ),
    ),
  });
  const first = await exported(client);
  await waitUntil(() => !alive(first.pid), "the host to exit");
  const second = await exported(client);
  assert.notEqual(second.pid, first.pid);
});

test("a request answered HOST_RETIRING is sent again to another host, a few times at most", async () => {
  const root = await scratch("alpha2-node-pool-retiring-");
  const log = join(root, "log");
  const marker = join(root, "retired");
  const retiring = `respond(request, { ok: false, hostState: "draining", error: { code: "HOST_RETIRING", message: "the host is draining and did not start the request" } });`;
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(
      root,
      POOLED_HOST(
        log,
        `if (!existsSync(${JSON.stringify(marker)})) { writeFileSync(${JSON.stringify(marker)}, ""); return ${retiring} }`,
      ),
    ),
  });
  const result = await exported(client);
  const lines = await startsIn(log);
  const requests = lines.filter((line) => line.startsWith("request"));
  assert.equal(requests.length, 2, lines.join());
  assert.notEqual(requests[0], requests[1]);
  assert.equal(requests[1], `request ${result.pid}`);

  const always = join(root, "always");
  const stubborn = new Alpha2NodeClient({
    hostPath: await fakeHost(
      always,
      POOLED_HOST(join(always, "log"), `return ${retiring}`),
    ),
  });
  await assert.rejects(stubborn.exportProject(exportRequest("out.mp4")), {
    code: "HOST_RETIRING",
  });
  assert.equal(
    (await startsIn(join(always, "log"))).filter((line) =>
      line.startsWith("request"),
    ).length,
    4,
  );
});

test("queued requests are dispatched with work that grows linearly with the queue", async () => {
  const root = await scratch("alpha2-node-pool-queue-");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, POOLED_HOST(join(root, "log"))),
    concurrency: 1,
  });
  await exported(client);
  // The large size queues 10,000 requests at once.
  await assertScalesBelow(
    "dispatching a queue of requests",
    1_250,
    (size) => size,
    (size) =>
      Promise.all(
        Array.from({ length: size }, () =>
          client.exportProject(exportRequest("out.mp4")),
        ),
      ),
  );
});

test("hosts are kept apart by decode mode and renderer", async () => {
  const root = await scratch("alpha2-node-pool-modes-");
  const log = join(root, "log");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, POOLED_HOST(log)),
    concurrency: 2,
    renderer: "cpu",
  });
  const software = await exported(client, { videoDecode: "software" });
  const auto = await exported(client, { videoDecode: "auto" });
  assert.notEqual(auto.pid, software.pid);
  assert.deepEqual(
    [software.decode, software.renderer, auto.decode, auto.renderer],
    ["software", "cpu", "auto", "cpu"],
  );
  assert.equal(
    (await exported(client, { videoDecode: "software" })).pid,
    software.pid,
  );
  const gpu = await exported(client, {
    videoDecode: "software",
    renderer: "gpu",
  });
  assert.ok(![software.pid, auto.pid].includes(gpu.pid));
  assert.equal(gpu.renderer, "gpu");
});

test("at the concurrency limit an idle host of other modes is ended before a new one starts", async () => {
  const root = await scratch("alpha2-node-pool-limit-");
  const log = join(root, "log");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, POOLED_HOST(log)),
    concurrency: 1,
  });
  const software = await exported(client, { videoDecode: "software" });
  const auto = await exported(client, { videoDecode: "auto" });
  assert.notEqual(auto.pid, software.pid);
  assert.deepEqual(
    (await startsIn(log)).filter((line) => !line.startsWith("request")),
    [`start ${software.pid}`, `exit ${software.pid}`, `start ${auto.pid}`],
  );
});

test("an idle host does not keep the process that started it alive", async () => {
  const root = await scratch("alpha2-node-pool-unref-");
  const executable = await fakeHost(root, POOLED_HOST(join(root, "log")));
  const script = join(root, "client.mjs");
  await writeFile(
    script,
    `import { Alpha2NodeClient } from ${JSON.stringify(new URL("../dist/index.js", import.meta.url).href)};
const exportRequest = ${exportRequest.toString()};
const client = new Alpha2NodeClient({ hostPath: ${JSON.stringify(executable)} });
let result;
await client.exportProject(exportRequest("out.mp4", { onResult: (value) => (result = value) }));
process.stdout.write(JSON.stringify(result) + "\\n");
`,
  );
  const { spawn } = await import("node:child_process");
  const child = spawn(process.execPath, [script], {
    cwd: root,
    stdio: ["ignore", "pipe", "inherit"],
  });
  let stdout = "";
  let answered;
  child.stdout.on("data", (chunk) => {
    stdout += chunk;
    answered ??= Date.now();
  });
  const timer = setTimeout(() => child.kill("SIGKILL"), 10_000);
  const [code] = await new Promise((resolveClose) =>
    child.on("close", (...args) => resolveClose(args)),
  );
  clearTimeout(timer);
  assert.equal(code, 0, stdout);
  const waited = Date.now() - answered;
  assert.ok(waited < 3_000, `exited ${waited} ms after the answer`);
  const { pid } = JSON.parse(stdout);
  // The host's stdin ends with its client.
  await waitUntil(() => !alive(pid), "the host to exit after its client");
});

for (const [name, onEnd] of [
  [
    "draining first",
    `drain("input-closed"); setTimeout(() => process.exit(0), 300);`,
  ],
  ["slowly", "setTimeout(() => process.exit(0), 300);"],
  ["at once", "process.exit(0);"],
])
  test(`a request of other modes ends one idle host however long that takes: ${name}`, async () => {
    const root = await scratch("alpha2-node-one-leaves-");
    const log = join(root, "log");
    const hostPath = await fakeHost(
      root,
      `import { appendFileSync } from "node:fs";
import { drain, respond, serve } from ${IO};
process.on("exit", () => appendFileSync(${JSON.stringify(log)}, "exit " + process.pid + "\\n"));
serve((request) => setTimeout(() => respond(request, { ok: true, result: { pid: process.pid } }), 300), { onEnd: () => { ${onEnd} } });
`,
    );
    const client = new Alpha2NodeClient({ hostPath, concurrency: 3 });
    const warm = await Promise.all([1, 2, 3].map(() => exported(client)));
    assert.equal(new Set(warm.map(({ pid }) => pid)).size, 3);
    await exported(client, { videoDecode: "software" });
    await new Promise((resolve) => setTimeout(resolve, 1_000));
    const exits = await startsIn(log);
    assert.equal(exits.length, 1, exits.join(", "));
    assert.ok(
      warm.some(({ pid }) => exits[0] === `exit ${pid}`),
      exits[0],
    );
    await client.close();
  });

async function withEnv(name, value, body) {
  const saved = process.env[name];
  if (value === undefined) delete process.env[name];
  else process.env[name] = value;
  try {
    return await body();
  } finally {
    if (saved === undefined) delete process.env[name];
    else process.env[name] = saved;
  }
}

test("a client's hosts keep the environment the client was made with", async () => {
  const root = await scratch("alpha2-node-pool-environment-");
  const log = join(root, "log");
  const hostPath = await fakeHost(
    root,
    POOLED_HOST(
      log,
      "result.setting = process.env.ALPHA2_NODE_TEST_SETTING; result.status = 'ready';",
    ),
  );
  const make = () => new Alpha2NodeClient({ hostPath, concurrency: 2 });
  const client = await withEnv("ALPHA2_NODE_TEST_SETTING", "old", make);
  await withEnv("ALPHA2_NODE_TEST_SETTING", "new", async () => {
    const first = await exported(client);
    assert.equal(first.setting, "old");
    process.env.ALPHA2_NODE_TEST_SETTING = "newer";
    const second = await exported(client);
    assert.deepEqual([second.pid, second.setting], [first.pid, "old"]);
    assert.equal((await exported(make())).setting, "newer");
  });
});

test("a capability report outlives a change of an unrelated variable", async () => {
  const root = await scratch("alpha2-node-pool-probe-environment-");
  const log = join(root, "log");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, POOLED_HOST(log)),
  });
  await withEnv("ALPHA2_NODE_TEST_SETTING", "old", async () => {
    const report = await client.getCapabilities();
    process.env.ALPHA2_NODE_TEST_SETTING = "new";
    assert.equal(await client.getCapabilities(), report);
  });
  const lines = await startsIn(log);
  assert.equal(lines.filter((line) => line.startsWith("start")).length, 1);
});

test("a relative cache directory is resolved where the client was made", async () => {
  const root = await scratch("alpha2-node-cache-made-");
  const hostPath = await fakeHost(join(root, "started"), CACHE_HOST);
  process.chdir(root);
  const madeIn = process.cwd();
  const client = await withEnv(
    "ALPHA2_HOST_CACHE_DIR",
    "some/cache",
    () => new Alpha2NodeClient({ hostPath }),
  );
  process.chdir("started");
  assert.equal((await exported(client)).cache, resolve(madeIn, "some/cache"));
});

/** Asks an extract's extractor for one `video` step and answers as the host would. */
const EMIT_HOST = (log) => `import { appendFileSync } from "node:fs";
import { respond, send, serve } from ${IO};
const record = (line) => appendFileSync(${JSON.stringify(log)}, line + "\\n");
record("start " + process.pid);
let extract;
serve((request) => {
  if (request.operation === "extract") {
    extract = request;
    send({ type: "extract.step", requestId: request.requestId, seq: 0, step: "video", time: 0, width: 1, height: 1, format: "luma8" }, undefined, [{ type: "application/octet-stream", data: Buffer.from([7]) }]);
    return;
  }
  if (request.operation === "extract.ack") {
    if (request.error) {
      record("ack error " + request.error.message);
      respond(extract, { ok: false, error: { code: "EXTRACTOR_FAILED", message: "the extractor failed: " + request.error.message } });
    } else {
      record("ack emits " + JSON.stringify(request.emits));
      respond(extract, { ok: true, result: { dataSets: [], timings: {} } });
    }
    return;
  }
  respond(request, { ok: true, result: { pid: process.pid } });
});
`;

function emittingExtractor(emit) {
  return {
    describe: () => ({
      id: "example.levels",
      version: 1,
      input: { media: "video", from: ["source"], format: "luma8" },
      outputs: [{ name: "level", kind: "scalars", channels: ["a"] }],
      params_schema: { type: "object" },
    }),
    video: (frame, out) => emit(out),
  };
}

test("an extractor that emits a bigint time fails the extract, and the process and host go on", async () => {
  const root = await scratch("alpha2-node-bigint-emit-");
  const log = join(root, "log");
  const executable = await fakeHost(root, EMIT_HOST(log));
  const script = join(root, "client.mjs");
  // A process without an unhandledRejection handler, as an application's default is.
  await writeFile(
    script,
    `import { Alpha2NodeClient } from ${JSON.stringify(new URL("../dist/index.js", import.meta.url).href)};
const exportRequest = ${exportRequest.toString()};
const emitting = ${emittingExtractor.toString()};
const client = new Alpha2NodeClient({ hostPath: ${JSON.stringify(executable)} });
const outcome = await client
  .extract({ project: exportRequest().project, request: { extractor: "example.levels", version: 1 } }, emitting((out) => out.sample("level", 12n, [1])))
  .then(() => ({ settled: "resolved" }), (error) => ({ settled: "rejected", code: error.code, message: error.message }));
let next;
await client.exportProject(exportRequest("out.mp4", { onResult: (value) => (next = value) }));
process.stdout.write(JSON.stringify({ ...outcome, next: next.pid }) + "\\n");
await client.close();
`,
  );
  const { spawn } = await import("node:child_process");
  const child = spawn(process.execPath, [script], {
    cwd: root,
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => (stdout += chunk));
  child.stderr.on("data", (chunk) => (stderr += chunk));
  const timer = setTimeout(() => child.kill("SIGKILL"), 10_000);
  const [code] = await new Promise((resolveClose) =>
    child.on("close", (...args) => resolveClose(args)),
  );
  clearTimeout(timer);
  assert.equal(code, 0, stderr);
  const outcome = JSON.parse(stdout);
  assert.equal(outcome.settled, "rejected");
  assert.equal(outcome.code, "EXTRACTOR_FAILED");
  assert.match(outcome.message, /time is a bigint; pass a number of ticks/);
  const lines = await startsIn(log);
  assert.equal(lines[0], `start ${outcome.next}`);
  assert.match(lines[1], /^ack error sample "level": time is a bigint/);
});

const CORPUS_NUMBERS = {
  NaN: Number.NaN,
  Infinity: Infinity,
  "-Infinity": -Infinity,
};

const corpusValue = (value) =>
  Array.isArray(value)
    ? value.map(corpusValue)
    : typeof value === "string" && value in CORPUS_NUMBERS
      ? CORPUS_NUMBERS[value]
      : value;

const CLIENT_VERSION = JSON.parse(
  await readFile(new URL("../package.json", import.meta.url), "utf8"),
).version;

const CLIENT_SCENARIOS = JSON.parse(
  await readFile(
    new URL(
      "../../../../tests/cases/client-behavior-corpus.json",
      import.meta.url,
    ),
    "utf8",
  ),
).filter((scenario) => scenario.clients?.includes("node") ?? true);

/** Logs its start and every request with its pid and working directory, and answers each. */
const PATHS_HOST = (log) => `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
const record = (entry) => appendFileSync(${JSON.stringify(log)}, JSON.stringify({ pid: process.pid, cwd: process.cwd(), ...entry }) + "\\n");
record({ start: true });
const results = {
  capabilities: { status: "ready", capabilities: {}, effectCatalog: {} },
  still: { stills: [] },
  conform: { catalog: {}, report: {} },
  extract: { dataSets: [], timings: {} },
  compose: {},
};
serve((request) => {
  record({ request });
  respond(request, { ok: true, result: results[request.operation] ?? { output: request.output } });
});
`;

function withRoot(value, root) {
  if (typeof value === "string") return value.replace("{root}", root);
  if (Array.isArray(value)) return value.map((item) => withRoot(item, root));
  if (value !== null && typeof value === "object")
    return Object.fromEntries(
      Object.entries(value).map(([key, item]) => [key, withRoot(item, root)]),
    );
  return value;
}

function atPointer(value, pointer) {
  return pointer
    .split("/")
    .slice(1)
    .reduce((node, key) => node?.[key], value);
}

const SCENARIO_CALLS = {
  export: (client, fields) =>
    client.exportProject(exportRequest(fields.output, fields)),
  still: (client, fields) =>
    client.stills({ project: exportRequest().project, ...fields }),
  conform: (client, fields) =>
    client.conform({ project: exportRequest().project, ...fields }),
  extract: (client, fields) =>
    client.extract({
      project: exportRequest().project,
      request: { extractor: "example.levels", version: 1 },
      ...fields,
      plugin: { ...fields.plugin, sha256: "0".repeat(64) },
    }),
  compose: (client, { action, ...fields }) => client.compose(action, fields),
};

/** Records its pid, writes `stdout` and `stderr` before any frame, then waits for its input. */
const PREAMBLE_HOST = (
  pids,
  { stdout = "", stderr = "" },
) => `import { appendFileSync } from "node:fs";
appendFileSync(${JSON.stringify(pids)}, process.pid + "\\n");
process.stderr.write(${JSON.stringify(stderr)});
process.stdout.write(${JSON.stringify(stdout)});
process.stdin.resume();
process.stdin.on("end", () => process.exit(0));
`;

/** Records its pid, then reports ready naming `hostVersion` (none when null) and serves. */
const VERSIONED_HOST = (
  pids,
  hostVersion,
) => `import { appendFileSync } from "node:fs";
import { requests, respond, send } from ${IO};
appendFileSync(${JSON.stringify(pids)}, process.pid + "\\n");
send({ type: "state", state: "ready", reason: "started", details: ${JSON.stringify(hostVersion === null ? {} : { hostVersion })} });
requests((request) => respond(request, { ok: true, result: { output: request.output } }));
`;

const SCHEMA_VERSION_HOST = (
  projectSchemaVersion,
) => `import { requests, respond, send } from ${IO};
const named = { release: ${JSON.stringify(CLIENT_VERSION)}, projectSchemaVersion: ${projectSchemaVersion} };
send({ type: "state", state: "ready", reason: "started", details: { hostVersion: named.release, projectSchemaVersion: named.projectSchemaVersion } });
requests((request) => respond(request, { ok: true, result: { status: "ready", capabilities: { schema: "alpha2-capabilities", version: 3, ...named }, effectCatalog: {} } }));
`;

async function refusal(client) {
  return client.exportProject(exportRequest("out.mp4")).then(
    () => assert.fail("the export resolved"),
    (cause) => cause,
  );
}

async function assertHostsEnded(pids) {
  const started = (await startsIn(pids)).map(Number);
  assert.ok(started.length > 0, "no host started");
  for (const pid of started)
    await waitUntil(() => !alive(pid), `host ${pid} ended`);
}

/** Records its pid and each request; exits 50 ms after an answer when `exits` is set. */
const MORTAL_HOST = (log, exits) =>
  POOLED_HOST(log, exits ? "setTimeout(() => process.exit(0), 50);" : "");

/**
 * The first host to start retires as a host does after a caught panic: it says it is draining
 * with reason `defect`, answers `INTERNAL` (with `report` as the failure of an export), and refuses
 * later requests until its input ends. Every other host answers with its pid.
 */
const DEFECT_HOST = (
  log,
  marker,
  report,
) => `import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { drain, respond, serve } from ${IO};
appendFileSync(${JSON.stringify(log)}, "start " + process.pid + "\\n");
if (!existsSync(${JSON.stringify(marker)})) writeFileSync(${JSON.stringify(marker)}, String(process.pid));
const first = readFileSync(${JSON.stringify(marker)}, "utf8") === String(process.pid);
let answered = false;
serve((request) => {
  appendFileSync(${JSON.stringify(log)}, "request " + process.pid + "\\n");
  if (!first) return respond(request, { ok: true, result: { pid: process.pid } });
  if (answered)
    return respond(request, { ok: false, hostState: "draining", error: { code: "HOST_RETIRING", message: "the host is draining" } });
  answered = true;
  drain("defect");
  const failure = request.operation === "export" ? { failure: ${JSON.stringify(report)} } : {};
  respond(request, { ok: false, hostState: "draining", error: { code: "INTERNAL", message: "injected panic", ...failure } });
});
`;

/** Reports ready, then exits when the first bytes of a request arrive. */
const READING_HOST = (log) => `import { appendFileSync } from "node:fs";
import { ready } from ${IO};
appendFileSync(${JSON.stringify(log)}, "start " + process.pid + "\\n");
ready();
process.stdin.once("data", () => process.exit(1));
`;

/**
 * Waits until `pid` has ended. On Linux it blocks the event loop until the process is a zombie, so
 * the client has not yet seen the exit when the next request is made, as on Windows.
 */
async function endedUnseen(pid) {
  if (process.platform !== "linux")
    return waitUntil(() => !alive(pid), "the host to end");
  const until = Date.now() + 5_000;
  const pause = new Int32Array(new SharedArrayBuffer(4));
  for (;;) {
    // The leader of a threaded process is a zombie before its other threads release the pipes.
    let ended;
    try {
      ended =
        readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1]?.[0] === "Z" &&
        readdirSync(`/proc/${pid}/task`).length === 1;
    } catch {
      return;
    }
    if (ended) return;
    if (Date.now() > until) assert.fail(`waited 5 s for host ${pid} to end`);
    Atomics.wait(pause, 0, 0, 5);
  }
}

function requestsOf(lines, pid) {
  return lines.filter((line) => line === `request ${pid}`).length;
}

/**
 * Answers, starts a sleeper that inherits its stdout and stderr, and exits, first closing its
 * stdin and waiting `exitsAfterInputClosesMs` when that is given.
 */
const ABANDONING_HOST = (
  log,
  exitsAfterInputClosesMs,
) => `import { spawn } from "node:child_process";
import { appendFileSync, closeSync } from "node:fs";
import { respond, serve } from ${IO};
const record = (line) => appendFileSync(${JSON.stringify(log)}, line + "\\n");
record("start " + process.pid);
serve((request) => {
  respond(request, { ok: true, result: { pid: process.pid } }, () => {
    const sleeper = spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], {
      stdio: ["ignore", "inherit", "inherit"],
      detached: true,
    });
    record("sleeper " + sleeper.pid);
    sleeper.unref();
    ${
      exitsAfterInputClosesMs === undefined
        ? "process.exit(0);"
        : `process.stdin.destroy();
    closeSync(0);
    record("input closed");
    setTimeout(() => process.exit(0), ${exitsAfterInputClosesMs});`
    }
  });
});
`;

/** Answers each request 20 ms after it arrives. */
const SLOW_HOST = `import { respond, serve } from ${IO};
serve((request) => setTimeout(() => respond(request, { ok: true, result: { pid: process.pid } }), 20));
`;

/** Answers with its pid and the cache directory it was started with, counting its requests. */
const CACHE_HOST = `import { respond, serve } from ${IO};
let served = 0;
serve((request) => {
  served += 1;
  const report = { pid: process.pid, served, cache: process.env.ALPHA2_HOST_CACHE_DIR ?? null };
  respond(request, { ok: true, result: request.operation === "capabilities" ? { status: "ready", ...report } : report });
});
`;

/** `printf abracadabra | bzip2 -9`, a stand-in for Cisco's archive (as in install.test.mjs). */
const STAND_IN_OPENH264 = Buffer.from(
  "425a6839314159265359236d4bd800000101803c001000200030cd00947a" +
    "9ea52c8478bb9229c284811b6a5ec0",
  "hex",
);

/** Serves the stand-in OpenH264 archive and points this platform's table entry at it. */
async function serveStandInOpenH264() {
  const target = hostTarget();
  const original = OPENH264_TARGETS[target];
  const digest = (bytes) => createHash("sha256").update(bytes).digest("hex");
  OPENH264_TARGETS[target] = {
    ...original,
    archiveSha256: digest(STAND_IN_OPENH264),
    librarySha256: digest("abracadabra"),
  };
  const server = createServer((request, response) => {
    const found = request.url === `/${OPENH264_TARGETS[target].archive}`;
    response.writeHead(found ? 200 : 404);
    response.end(found ? STAND_IN_OPENH264 : undefined);
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return {
    downloadUrl: `http://127.0.0.1:${server.address().port}`,
    restore: () => {
      OPENH264_TARGETS[target] = original;
      server.close();
    },
  };
}

const SCENARIO_DRIVERS = {
  async "cache-directory"(scenario) {
    const root = await scratch("alpha2-node-cache-directory-");
    // The fake host starts from the calling directory, so that is where relative paths point.
    const hostPath = await fakeHost(root, CACHE_HOST);
    const caller = process.cwd();
    const named = new Alpha2NodeClient({
      hostPath,
      cacheDirectory: scenario.given.option,
    });
    assert.equal(
      (await exported(named)).cache,
      resolve(caller, scenario.given.option),
    );
    const saved = process.env.ALPHA2_HOST_CACHE_DIR;
    process.env.ALPHA2_HOST_CACHE_DIR = scenario.given.environment;
    try {
      const inherited = new Alpha2NodeClient({ hostPath });
      assert.equal(
        (await exported(inherited)).cache,
        resolve(caller, scenario.given.environment),
      );
    } finally {
      if (saved === undefined) delete process.env.ALPHA2_HOST_CACHE_DIR;
      else process.env.ALPHA2_HOST_CACHE_DIR = saved;
    }
  },
  async "install-generation"(scenario) {
    const root = await scratch("alpha2-node-install-generation-");
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(root, CACHE_HOST),
    });
    const before = await client.getCapabilities();
    const served = await serveStandInOpenH264();
    try {
      const installed = await installOpenH264({
        cacheDirectory: join(root, "cache"),
        downloadUrl: served.downloadUrl,
      });
      assert.equal(installed.downloaded, true);
    } finally {
      served.restore();
    }
    const after = await client.getCapabilities();
    const exportedAfter = await exported(client);
    assert.notEqual(after.pid, before.pid);
    assert.equal(exportedAfter.pid, after.pid);
    assert.equal(new Set([before.pid, after.pid]).size, scenario.expect.hosts);
  },
  async "arrival-order"(scenario) {
    const { given } = scenario;
    const root = await scratch("alpha2-node-arrival-order-");
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(root, SLOW_HOST),
      concurrency: given.concurrency,
    });
    const completed = [];
    const keep = given.thenKeepPending;
    let submitted = 0;
    const run = (label, videoDecode) =>
      exported(client, { videoDecode }).then(() => {
        completed.push(label);
        if (label === "stream" && submitted < keep.total) return stream();
      });
    const stream = () => {
      submitted += 1;
      return run("stream", keep.videoDecode);
    };
    const all = [run("first", given.first), run("second", given.second)];
    for (let index = 0; index < keep.depth; index += 1) all.push(stream());
    await Promise.all(all);
    assert.equal(
      completed.indexOf("second") + 1,
      scenario.expect.secondCompletes,
      completed.join(" "),
    );
  },
  async "grandchild-holds-the-pipes"(scenario) {
    const root = await scratch("alpha2-node-grandchild-");
    const log = join(root, "log");
    const lingers = scenario.given.exitsAfterInputClosesMs;
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(root, ABANDONING_HOST(log, lingers)),
      concurrency: scenario.given.concurrency,
    });
    const sleepers = async () =>
      (await startsIn(log))
        .filter((line) => line.startsWith("sleeper "))
        .map((line) => Number(line.split(" ")[1]));
    try {
      const first = await exported(client);
      if (lingers === undefined)
        await waitUntil(() => !alive(first.pid), "the host to exit");
      else
        await waitUntil(
          () => readFileSync(log, "utf8").includes("input closed\n"),
          "the host to close its input",
        );
      let started = Date.now();
      const next = await exported(client);
      assert.notEqual(next.pid, first.pid);
      assert.ok(
        Date.now() - started < scenario.expect.withinMs,
        `the next request took ${Date.now() - started} ms`,
      );
      started = Date.now();
      await client.close();
      assert.ok(
        Date.now() - started < scenario.expect.closeWithinMs,
        `close took ${Date.now() - started} ms`,
      );
    } finally {
      for (const pid of await sleepers()) if (alive(pid)) process.kill(pid);
    }
  },
  async "dead-idle-host"(scenario) {
    for (const end of scenario.given.ends) {
      const root = await scratch("alpha2-node-dead-idle-host-");
      const log = join(root, "log");
      const client = new Alpha2NodeClient({
        hostPath: await fakeHost(
          root,
          MORTAL_HOST(log, end === "exits after answering"),
        ),
      });
      let first = await exported(client);
      for (
        let index = 0;
        index < scenario.given.requestsAfterEach;
        index += 1
      ) {
        if (end !== "exits after answering") process.kill(first.pid, "SIGKILL");
        if (end !== "killed") await endedUnseen(first.pid);
        const next = await exported(client).then(
          (result) => result,
          (error) => error,
        );
        if (end === "killed" && next instanceof Error) {
          assert.equal(next.code, "HOST_EXITED", next.message);
          first = await exported(client);
          continue;
        }
        assert.ok(!(next instanceof Error), String(next));
        assert.notEqual(next.pid, first.pid);
        assert.equal(
          requestsOf(await startsIn(log), first.pid),
          scenario.expect.firstHostRequests,
        );
        first = next;
      }
    }
  },
  async defect(scenario) {
    for (const operation of scenario.given.operations) {
      const root = await scratch(`alpha2-node-defect-${operation}-`);
      const log = join(root, "log");
      const client = new Alpha2NodeClient({
        hostPath: await fakeHost(
          root,
          DEFECT_HOST(
            log,
            join(root, "first-host"),
            scenario.given.failureReport.export,
          ),
        ),
      });
      const run = () =>
        operation === "export"
          ? exported(client)
          : client.conform({ project: exportRequest("").project });
      const error = await run().then(
        () => assert.fail("the first request resolved"),
        (cause) => cause,
      );
      assert.equal(error.code, scenario.expect.code, error.message);
      assert.equal(error.failure.code, scenario.expect.failureCode);
      if (operation === "export") {
        const decision = decideRetry([
          {
            failure: error.failure,
            profile: RETRY_PROFILES[0],
            renderer: "gpu",
            videoEncoder: "default",
          },
        ]);
        assert.equal(decision.retry, scenario.expect.exportRetry.retry);
        assert.equal(decision.delayMs, scenario.expect.exportRetry.delayMs);
        assert.equal(
          decision.profile.name,
          scenario.expect.exportRetry.profile,
        );
      }
      const next = await run();
      const lines = await startsIn(log);
      const [first, second] = lines
        .filter((line) => line.startsWith("start "))
        .map((line) => Number(line.split(" ")[1]));
      assert.equal(requestsOf(lines, first), scenario.expect.firstHostRequests);
      if (operation === "export") assert.equal(next.pid, second);
      assert.notEqual(second, undefined, "a second host started");
      assert.notEqual(second, first);
      if (scenario.expect.firstHostEnded)
        await waitUntil(() => !alive(first), "the retired host to end");
      await client.close();
    }
  },
  async "dies-reading"(scenario) {
    const root = await scratch("alpha2-node-dies-reading-");
    const log = join(root, "log");
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(root, READING_HOST(log)),
    });
    const { project } = exportRequest("out.mp4");
    const error = await client
      .exportProject(
        exportRequest("out.mp4", {
          project: {
            ...project,
            name: "x".repeat(scenario.given.projectNameBytes),
          },
        }),
      )
      .then(
        () => assert.fail("the export resolved"),
        (cause) => cause,
      );
    assert.equal(error.code, scenario.expect.code, error.message);
    assert.equal((await startsIn(log)).length, scenario.expect.hosts);
  },
  async "foreign-host"(scenario) {
    const root = await scratch("alpha2-node-foreign-host-");
    const pids = join(root, "pids");
    const hostPath = await fakeHost(
      root,
      PREAMBLE_HOST(pids, { stdout: scenario.given.stdout }),
    );
    const client = new Alpha2NodeClient({
      hostPath,
      hostStartTimeoutMs: scenario.given.startTimeoutMs,
    });
    const started = Date.now();
    const error = await refusal(client);
    assert.ok(
      Date.now() - started < scenario.expect.withinMs,
      `took ${Date.now() - started} ms`,
    );
    assert.equal(error.code, scenario.expect.code, error.message);
    for (const text of scenario.expect.messageContains)
      assert.ok(error.message.includes(text), error.message);
    if (scenario.expect.namesBinary)
      assert.ok(error.message.includes(hostPath), error.message);
    assert.equal(failureOf(error).code, "INVALID_INPUT");
    if (scenario.expect.hostEnded) await assertHostsEnded(pids);
  },
  async "host-version"(scenario) {
    for (const hostVersion of scenario.given.hostVersions) {
      const root = await scratch("alpha2-node-host-version-");
      const pids = join(root, "pids");
      const hostPath = await fakeHost(root, VERSIONED_HOST(pids, hostVersion));
      const client = new Alpha2NodeClient({ hostPath });
      const error = await refusal(client);
      assert.equal(error.code, scenario.expect.code, error.message);
      if (scenario.expect.namesHostVersion && hostVersion !== null)
        assert.ok(error.message.includes(hostVersion), error.message);
      if (scenario.expect.namesClientVersion)
        assert.ok(error.message.includes(CLIENT_VERSION), error.message);
      if (scenario.expect.namesBinary)
        assert.ok(error.message.includes(hostPath), error.message);
      if (scenario.expect.hostEnded) await assertHostsEnded(pids);
    }
  },
  async "schema-version"(scenario) {
    const root = await scratch("alpha2-node-schema-version-");
    const hostPath = await fakeHost(
      root,
      SCHEMA_VERSION_HOST(scenario.given.projectSchemaVersion),
    );
    const { capabilities } = await new Alpha2NodeClient({
      hostPath,
    }).getCapabilities();
    assert.equal(
      capabilities.projectSchemaVersion,
      scenario.expect.projectSchemaVersion,
    );
    if (scenario.expect.releaseIsTheClients)
      assert.equal(capabilities.release, CLIENT_VERSION);
  },
  async "start-timeout"(scenario) {
    const root = await scratch("alpha2-node-start-timeout-");
    const pids = join(root, "pids");
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(root, PREAMBLE_HOST(pids, scenario.given)),
      hostStartTimeoutMs: scenario.given.startTimeoutMs,
    });
    const error = await refusal(client);
    assert.equal(error.code, scenario.expect.code, error.message);
    for (const text of scenario.expect.stderrContains)
      assert.ok(error.stderr?.includes(text), String(error.stderr));
  },
  async "unsendable-emit"(scenario) {
    const root = await scratch("alpha2-node-unsendable-emit-");
    const log = join(root, "log");
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(root, EMIT_HOST(log)),
    });
    const servedBy = new Set();
    for (const { call, args } of scenario.given.emits) {
      const extractor = emittingExtractor((out) =>
        out[call](...corpusValue(args)),
      );
      const error = await client
        .extract(
          {
            project: exportRequest().project,
            request: { extractor: "example.levels", version: 1 },
          },
          extractor,
        )
        .then(
          () => assert.fail("the extract resolved"),
          (cause) => cause,
        );
      assert.equal(error.code, scenario.expect.code);
      assert.ok(
        error.message.includes(scenario.expect.messageContains),
        error.message,
      );
      servedBy.add((await exported(client)).pid);
    }
    const errors = (await startsIn(log)).filter((line) =>
      line.startsWith("ack error"),
    );
    assert.equal(errors.length, scenario.given.emits.length);
    assert.equal(servedBy.size, 1);
    assert.equal(scenario.expect.nextRequest, "same host");
  },
  async "request-paths"(scenario) {
    const root = await scratch("alpha2-node-request-paths-");
    const log = join(root, "log");
    const client = new Alpha2NodeClient({
      hostPath: await fakeHost(join(root, "host"), PATHS_HOST(log)),
    });
    await client.getCapabilities();
    const hostDirectory = process.cwd();
    const sent = [];
    for (const directory of scenario.given.directories) {
      await mkdir(join(root, directory));
      process.chdir(join(root, directory));
      for (const [index, request] of scenario.given.requests.entries()) {
        const given = withRoot(request.fields, root);
        const expect = scenario.expect.requests[index];
        sent.push({ cwd: process.cwd(), given, expect });
        await SCENARIO_CALLS[request.operation](client, given);
      }
    }
    const lines = (await startsIn(log)).map((line) => JSON.parse(line));
    const starts = lines.filter((line) => line.start);
    assert.equal(starts.length, scenario.expect.hosts);
    const received = lines.filter(
      (line) => line.request && line.request.operation !== "capabilities",
    );
    assert.equal(received.length, sent.length);
    received.forEach(({ pid, cwd, request }, index) => {
      assert.equal(pid, starts[0].pid);
      assert.equal(cwd, hostDirectory);
      const { cwd: caller, given, expect } = sent[index];
      for (const pointer of expect.resolved) {
        const path = atPointer(given, pointer);
        const absolute =
          process.platform === "win32"
            ? resolve(caller, path)
            : `${caller}/${path}`;
        assert.equal(atPointer(request, pointer), absolute, pointer);
      }
      for (const pointer of expect.unchanged)
        assert.deepEqual(
          atPointer(request, pointer),
          atPointer(given, pointer),
          pointer,
        );
    });
  },
};

for (const scenario of CLIENT_SCENARIOS)
  test(
    `client behavior scenario ${scenario.id}`,
    {
      skip:
        scenario.platforms?.includes("posix") && process.platform === "win32"
          ? "a POSIX scenario"
          : false,
    },
    async () => {
      const driver = SCENARIO_DRIVERS[scenario.kind];
      assert.ok(driver, `no driver for scenario kind ${scenario.kind}`);
      await driver(scenario);
    },
  );

test("extract sends the render inputs, and only a timeline input needs every effect asset", async () => {
  const root = await scratch("alpha2-node-extract-inputs-");
  const log = join(root, "log");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, PATHS_HOST(log)),
  });
  const project = JSON.parse(
    await readFile(
      new URL(
        "../../../../tests/cases/host-parity-effects-project.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  const extractor = {
    describe: () => ({
      id: "example.levels",
      version: 1,
      input: { media: "video", from: ["source", "timeline"], format: "rgba8" },
      params_schema: { type: "object" },
      outputs: [],
    }),
  };
  const run = (from, fields = {}) =>
    client.extract(
      {
        project,
        request: {
          extractor: "example.levels",
          version: 1,
          input: {
            from,
            ...(from === "source" ? { source_id: "video" } : {}),
            range: { start: 0, end: 4000 },
          },
          outputs: {},
        },
        assets: { video: "/media/v.mov", still: "/media/s.png" },
        ...fields,
      },
      extractor,
    );
  await run("source");
  await run("timeline", {
    effectAssets: { grade: "/media/grade.cube" },
    effects: [],
  });
  await assert.rejects(
    run("timeline"),
    (error) =>
      error.code === "MISSING_INPUT" && /resource grade/.test(error.message),
  );
  const requests = (await startsIn(log))
    .map((line) => JSON.parse(line))
    .filter((line) => line.request?.operation === "extract")
    .map((line) => line.request);
  assert.equal(requests.length, 2);
  assert.deepEqual(requests[0].effectAssets, {});
  assert.deepEqual(requests[1].effectAssets, {
    grade: resolve("/media/grade.cube"),
  });
  for (const field of ["frames", "resources", "effects", "fonts"])
    assert.ok(field in requests[1], field);
});

test("an extractor's params are refused alike with and without interface annotations", async () => {
  const corpus = JSON.parse(
    readFileSync(
      new URL(
        "../../../../tests/cases/params-schema-corpus.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  const client = new KeptHostsClient({ hostPath: process.execPath });
  try {
    for (const { name, params, problem } of corpus.cases.filter(
      (entry) => entry.problem !== null,
    ))
      for (const schema of [corpus.schema, corpus.annotated])
        await assert.rejects(
          client.extract(
            {
              project: exportRequest().project,
              request: {
                extractor: "example.levels",
                version: 1,
                params,
                input: {
                  from: "source",
                  source_id: "clip-a",
                  range: { start: 0, end: 1 },
                },
                outputs: {},
              },
            },
            {
              describe: () => ({
                id: "example.levels",
                version: 1,
                input: { media: "video", from: ["source"], format: "luma8" },
                outputs: [{ name: "level", kind: "scalars", channels: ["a"] }],
                params_schema: schema,
              }),
            },
          ),
          { code: "INVALID_INPUT", message: `invalid params: ${problem}` },
          name,
        );
  } finally {
    await client.close();
  }
});

test("remoteContentHash is sent on conform, export, still and extract only when set, and invalid values are refused", async () => {
  const root = await scratch("alpha2-node-remote-content-hash-");
  const log = join(root, "log");
  const client = new KeptHostsClient({
    hostPath: await fakeHost(root, PATHS_HOST(log)),
  });
  const base = exportRequest(join(root, "out.mp4"));
  const extractor = {
    describe: () => ({
      id: "example.levels",
      version: 1,
      input: { media: "video", from: ["source"], format: "rgba8" },
      params_schema: { type: "object" },
      outputs: [],
    }),
  };
  const extractRun = {
    extractor: "example.levels",
    version: 1,
    input: { from: "source", source_id: "clip-a", range: { start: 0, end: 1 } },
    outputs: {},
  };
  try {
    await client.conform({ project: base.project, assets: base.assets });
    await client.conform({
      project: base.project,
      assets: base.assets,
      remoteContentHash: "verify",
    });
    await client.exportProject(base);
    await client.exportProject({ ...base, remoteContentHash: "verify" });
    await client.exportProject({
      project: base.project,
      assets: base.assets,
      startTicks: base.startTicks,
      endTicks: base.endTicks,
      frameRate: base.frameRate,
      includeVideo: false,
      output: join(root, "mix.wav"),
      remoteContentHash: "skip",
    });
    await client.still({
      project: base.project,
      assets: base.assets,
      time: 0,
      output: join(root, "frame.png"),
    });
    await client.still({
      project: base.project,
      assets: base.assets,
      time: 0,
      output: join(root, "frame-verify.png"),
      remoteContentHash: "verify",
    });
    await client.extract(
      { project: base.project, assets: base.assets, request: extractRun },
      extractor,
    );
    await client.extract(
      {
        project: base.project,
        assets: base.assets,
        request: extractRun,
        remoteContentHash: "verify",
      },
      extractor,
    );
    for (const bad of ["always", "", true]) {
      await assert.rejects(
        client.conform({
          project: base.project,
          assets: base.assets,
          remoteContentHash: bad,
        }),
        { code: "INVALID_INPUT" },
      );
      await assert.rejects(
        client.exportProject({ ...base, remoteContentHash: bad }),
        { code: "INVALID_INPUT" },
      );
      await assert.rejects(
        client.still({
          project: base.project,
          assets: base.assets,
          time: 0,
          output: join(root, "bad.png"),
          remoteContentHash: bad,
        }),
        { code: "INVALID_INPUT" },
      );
      await assert.rejects(
        client.extract(
          {
            project: base.project,
            assets: base.assets,
            request: extractRun,
            remoteContentHash: bad,
          },
          extractor,
        ),
        { code: "INVALID_INPUT" },
      );
    }
  } finally {
    await client.close();
  }
  const requests = (await startsIn(log))
    .map((line) => JSON.parse(line))
    .filter((line) => line.request)
    .map((line) => line.request);
  assert.deepEqual(
    requests.map((request) => [
      request.operation,
      "remoteContentHash" in request,
      request.remoteContentHash,
    ]),
    [
      ["conform", false, undefined],
      ["conform", true, "verify"],
      ["export", false, undefined],
      ["export", true, "verify"],
      ["export", true, "skip"],
      ["still", false, undefined],
      ["still", true, "verify"],
      ["extract", false, undefined],
      ["extract", true, "verify"],
    ],
  );
});

const LOGGING_HOST = (starts, requests) => {
  const pids = `${starts}.pids`;
  loggingHostPids.push(pids);
  return `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
appendFileSync(${JSON.stringify(pids)}, process.pid + "\\n");
appendFileSync(${JSON.stringify(starts)}, JSON.stringify(process.argv.slice(2)) + "\\n");
serve((request) => {
  appendFileSync(${JSON.stringify(requests)}, JSON.stringify(request) + "\\n");
  if (request.operation === "still")
    respond(request, { ok: true, result: { renderer: "cpu", stills: request.stills.map(({ time, output }) => ({ output, frameTime: time, width: 16, height: 16, publish: { method: "rename" } })) } });
  else if (request.operation === "export")
    respond(request, { ok: true, result: { output: request.output } });
  else
    respond(request, { ok: true, result: { status: "ready", capabilities: {}, effectCatalog: {} } });
});
`;
};

test("module-level calls start their hosts with the remoteMedia option and check it", async () => {
  const root = await scratch("alpha2-node-module-media-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(starts, join(root, "requests")),
  );
  await getCapabilities({
    hostPath,
    cacheDirectory: join(root, "kept"),
    remoteMedia: { origins: ["https://media.example"] },
  });
  assert.deepEqual(
    (await startsIn(starts)).map((line) => JSON.parse(line)),
    [["--media-origins", "https://media.example"]],
  );
  await assert.rejects(
    getCapabilities({
      hostPath,
      cacheDirectory: join(root, "refused"),
      remoteMedia: { origins: "bogus" },
    }),
    (error) =>
      error.code === "INVALID_INPUT" && /^remoteMedia/.test(error.message),
  );
});

test("module-level calls share a host per plugin and remote media policy", async () => {
  const root = await scratch("alpha2-node-module-policies-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(starts, join(root, "requests")),
  );
  const cacheDirectory = join(root, "kept");
  const origins = { origins: ["https://media.example"] };
  await getCapabilities({ hostPath, cacheDirectory, remoteMedia: origins });
  await getCapabilities({
    hostPath,
    cacheDirectory,
    remoteMedia: { origins: ["https://media.example"] },
  });
  await getCapabilities({
    hostPath,
    cacheDirectory,
    remoteMedia: { origins: ["https://other.example"] },
  });
  await getCapabilities({
    hostPath,
    cacheDirectory,
    plugins: { root: "plugins" },
    cwd: root,
  });
  const lines = (await startsIn(starts)).map((line) => JSON.parse(line));
  assert.equal(lines.length, 3);
  assert.deepEqual(lines.slice(0, 2), [
    ["--media-origins", "https://media.example"],
    ["--media-origins", "https://other.example"],
  ]);
  assert.deepEqual(lines[2], ["--plugin-root", join(root, "plugins")]);
});

test("module-level calls start their hosts as a client made with the same option does", async () => {
  const root = await scratch("alpha2-node-option-paths-");
  const starts = join(root, "starts");
  const pids = join(root, "pids");
  loggingHostPids.push(pids);
  const hostPath = await fakeHost(
    root,
    `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
const { ALPHA2_VIDEO_DECODE, ALPHA2_RENDERER, ALPHA2_HOST_CACHE_DIR } = process.env;
appendFileSync(${JSON.stringify(pids)}, process.pid + "\\n");
appendFileSync(${JSON.stringify(starts)}, JSON.stringify({ flags: process.argv.slice(2), ALPHA2_VIDEO_DECODE, ALPHA2_RENDERER, ALPHA2_HOST_CACHE_DIR }) + "\\n");
serve((request) => respond(request, { ok: true, result: { status: "ready", capabilities: {}, effectCatalog: {} } }));
`,
  );
  const started = async () =>
    (await startsIn(starts)).map((line) => JSON.parse(line));
  for (const [option, value] of Object.entries(optionValues)) {
    const options = {
      hostPath,
      cwd: root,
      ...(option === "hostPath" ? {} : { [option]: value }),
    };
    await new Alpha2NodeClient(options).getCapabilities();
    await getCapabilities(options);
    const [byClient, byModule] = (await started()).slice(-2);
    assert.deepEqual(byModule, byClient, option);
  }
  const before = (await started()).length;
  const { readers } = optionValues;
  await getCapabilities({ hostPath, cwd: root, readers: { ...readers } });
  assert.equal((await started()).length, before);
  await getCapabilities({
    hostPath,
    cwd: root,
    readers: { ...readers, callTimeoutMs: 4_321 },
  });
  assert.equal((await started()).length, before + 1);
});

test("an unknown policy key is refused, also by a module-level call", async () => {
  const hostPath = process.execPath;
  for (const [policy, value, message] of [
    [
      "plugins",
      { rot: "x", gpuu: "off" },
      "plugins has unknown keys: rot, gpuu",
    ],
    ["remoteMedia", { origin: "none" }, "remoteMedia has unknown keys: origin"],
    ["readers", { memory: 1 }, "readers has unknown keys: memory"],
    [
      "readers",
      { isolation: "zzz" },
      "readers.isolation must be process or in-process",
    ],
  ]) {
    const refused = { code: "INVALID_INPUT", message };
    assert.throws(
      () => new Alpha2NodeClient({ hostPath, [policy]: value }),
      refused,
    );
    await assert.rejects(
      getCapabilities({ hostPath, [policy]: value }),
      refused,
    );
  }
});

test("a wrong option or a missing request is named before a host starts", async () => {
  const root = await scratch("alpha2-node-named-options-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(starts, join(root, "requests")),
  );
  const client = new Alpha2NodeClient({ hostPath });
  const exported = (fields) =>
    client.exportProject(exportRequest(join(root, "out.mp4"), fields));
  const { project } = exportRequest("");
  for (const [call, message] of [
    [() => exported({ frameRate: undefined }), /^frameRate must/],
    [() => exported({ frameRate: null }), /^frameRate must/],
    [() => exported({ frameRate: { num: 30 } }), /^frameRate must/],
    [() => exported({ startTicks: -5 }), /^startTicks must be 0 or more$/],
    [() => exported({ renderCache: null }), /^renderCache takes/],
    [() => client.conform({ project, purpose: "zzz" }), /^purpose must/],
    [() => client.extract({ project }, {}), /^request\.request must/],
    [() => client.compose("zzz"), /^compose takes an action/],
    [() => client.edit(project), /^edit takes an edit operation/],
    [
      () => client.diagnose({ document: "spec", text: "", fonts: "a.ttf" }),
      /^fonts must/,
    ],
    ...[
      "compose",
      "conform",
      "diagnose",
      "edit",
      "exportProject",
      "generateProxy",
      "processPlugin",
      "still",
      "stills",
    ].map((method) => [() => client[method](), new RegExp(`^${method} takes`)]),
    [() => client.extract(undefined, {}), /^extract takes/],
    [() => exportProject(), /^exportProject takes/],
    [() => still(), /^still takes/],
    [() => stills(), /^stills takes/],
  ])
    await assert.rejects(
      call(),
      (error) => error.code === "INVALID_INPUT" && message.test(error.message),
      String(message),
    );
  assert.deepEqual(await startsIn(starts), []);
});

test("the remote cache budget reaches the host", async () => {
  const root = await scratch("alpha2-node-remote-cache-");
  const requests = join(root, "requests");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(join(root, "starts"), requests),
  );
  const client = new Alpha2NodeClient({ hostPath });
  await client.exportProject(
    exportRequest(join(root, "out.mp4"), {
      memory: { remoteCacheBytes: 8 << 20 },
    }),
  );
  assert.deepEqual(JSON.parse((await startsIn(requests)).at(-1)).memory, {
    remoteCacheBytes: 8 << 20,
  });
  await assert.rejects(
    client.exportProject(
      exportRequest(join(root, "refused.mp4"), {
        memory: { remoteCacheBytes: 0 },
      }),
    ),
    (error) =>
      error.code === "INVALID_INPUT" &&
      error.message === "memory.remoteCacheBytes must be a positive byte count",
  );
});

test("the extract and plugin limits become serve flags", async () => {
  const root = await scratch("alpha2-node-limit-flags-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(starts, join(root, "requests")),
  );
  const client = new Alpha2NodeClient({
    hostPath,
    extractStepTimeoutMs: 120_000,
    plugins: {
      callTimeoutMs: 600_000,
      memoryLimitBytes: 2 ** 31,
      privateAddresses: "allow",
    },
  });
  await client.getCapabilities();
  assert.deepEqual(
    (await startsIn(starts)).map((line) => JSON.parse(line)),
    [
      [
        "--extract-step-timeout",
        "120000",
        "--plugin-call-timeout",
        "600000",
        "--plugin-memory-limit",
        String(2 ** 31),
        "--plugin-private-addresses",
        "allow",
      ],
    ],
  );
});

test("the readers option becomes serve flags and a malformed one starts no host", async () => {
  const root = await scratch("alpha2-node-reader-flags-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(starts, join(root, "requests")),
  );
  const flagsOf = async (readers) => {
    await new Alpha2NodeClient({ hostPath, readers }).getCapabilities();
    return JSON.parse((await startsIn(starts)).at(-1));
  };
  assert.deepEqual(await flagsOf(undefined), []);
  assert.deepEqual(await flagsOf({}), []);
  assert.deepEqual(
    await flagsOf({
      isolation: "process",
      memoryLimitBytes: 2 ** 26,
      callTimeoutMs: 5_000,
    }),
    [
      "--reader-isolation",
      "process",
      "--reader-memory-limit",
      String(2 ** 26),
      "--reader-call-timeout",
      "5000",
    ],
  );
  assert.deepEqual(await flagsOf({ isolation: "in-process" }), [
    "--reader-isolation",
    "in-process",
  ]);
  const started = (await startsIn(starts)).length;
  for (const [readers, named] of [
    ["process", "readers."],
    [{ isolation: "worker" }, "readers.isolation"],
    [{ memoryLimitBytes: 2 ** 26 - 1 }, "readers.memoryLimitBytes"],
    [{ memoryLimitBytes: 2 ** 27 + 0.5 }, "readers.memoryLimitBytes"],
    [{ callTimeoutMs: 0 }, "readers.callTimeoutMs"],
    [{ callTimeoutMs: Infinity }, "readers.callTimeoutMs"],
  ])
    assert.throws(
      () => new Alpha2NodeClient({ hostPath, readers }),
      (error) =>
        error.code === "INVALID_INPUT" && error.message.startsWith(named),
      JSON.stringify(readers),
    );
  assert.equal((await startsIn(starts)).length, started);
});

test("an extract step timeout of Infinity waits forever", async () => {
  const root = await scratch("alpha2-node-limit-infinity-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(starts, join(root, "requests")),
  );
  await new Alpha2NodeClient({
    hostPath,
    extractStepTimeoutMs: Infinity,
  }).getCapabilities();
  assert.deepEqual(
    (await startsIn(starts)).map((line) => JSON.parse(line)),
    [["--extract-step-timeout", "0"]],
  );
});

test("malformed extract and plugin limits are refused before a host starts", async () => {
  const root = await scratch("alpha2-node-limit-refused-");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(join(root, "starts"), join(root, "requests")),
  );
  const refused = (options, field) =>
    assert.throws(
      () => new Alpha2NodeClient({ hostPath, ...options }),
      (error) =>
        error.code === "INVALID_INPUT" && error.message.startsWith(field),
      JSON.stringify(options),
    );
  for (const value of [0, -1, 1.5, NaN, Number.MAX_SAFE_INTEGER + 1, "1"])
    refused({ extractStepTimeoutMs: value }, "extractStepTimeoutMs");
  for (const value of [0, 1.5, Infinity, NaN, Number.MAX_SAFE_INTEGER + 1])
    refused({ plugins: { callTimeoutMs: value } }, "plugins.callTimeoutMs");
  for (const value of [0, 2 ** 31 + 1, 1.5, NaN])
    refused(
      { plugins: { memoryLimitBytes: value } },
      "plugins.memoryLimitBytes",
    );
  refused(
    { plugins: { privateAddresses: "some" } },
    "plugins.privateAddresses",
  );
});

test("module-level calls start a host per extract step timeout", async () => {
  const root = await scratch("alpha2-node-module-limit-");
  const starts = join(root, "starts");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(starts, join(root, "requests")),
  );
  const cacheDirectory = join(root, "cache");
  for (const extractStepTimeoutMs of [1_000, 2_000, 1_000])
    await getCapabilities({ hostPath, cacheDirectory, extractStepTimeoutMs });
  assert.deepEqual(
    (await startsIn(starts)).map((line) => JSON.parse(line)),
    [
      ["--extract-step-timeout", "1000"],
      ["--extract-step-timeout", "2000"],
    ],
  );
});

test("a still of a project without sources needs no assets", async () => {
  const root = await scratch("alpha2-node-still-no-assets-");
  const requests = join(root, "requests");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(join(root, "starts"), requests),
  );
  const client = new Alpha2NodeClient({ hostPath });
  const { project } = exportRequest("");
  const output = join(root, "still.png");
  const result = await client.still({ project, time: 0, output });
  assert.equal(result.stills[0].output, output);
  assert.equal(
    JSON.parse((await startsIn(requests)).at(-1)).operation,
    "still",
  );
});

test("an audio-only export needs no effect asset paths", async () => {
  const root = await scratch("alpha2-node-audio-effect-assets-");
  const requests = join(root, "requests");
  const hostPath = await fakeHost(
    root,
    LOGGING_HOST(join(root, "starts"), requests),
  );
  const client = new Alpha2NodeClient({ hostPath });
  const request = exportRequest(join(root, "mix.wav"), {
    includeVideo: false,
  });
  request.project.effect_resources = [
    { id: "look", kind: "lut3d", locator: "look.cube" },
  ];
  await client.exportProject(request);
  assert.equal(
    JSON.parse((await startsIn(requests)).at(-1)).operation,
    "export",
  );
  const video = exportRequest(join(root, "out.mp4"));
  video.project.effect_resources = request.project.effect_resources;
  await assert.rejects(
    client.exportProject(video),
    (error) =>
      error.code === "MISSING_INPUT" &&
      error.message === "missing effect asset path for resource look",
  );
});

test("a request writes its project once, as a whole message would", async () => {
  const root = await scratch("alpha2-node-project-once-");
  const log = join(root, "log.jsonl");
  const client = new Alpha2NodeClient({
    hostPath: await fakeHost(root, PATHS_HOST(log)),
  });
  const { project } = exportRequest("out.mp4");
  project.name = "\u00e9\u4e2d\ud83d\ude00 \u2028";
  let writes = 0;
  const { sources } = project;
  project.sources = Object.defineProperty([...sources], "toJSON", {
    value: () => {
      writes += 1;
      return sources;
    },
  });
  for (const call of [
    () => client.exportProject(exportRequest("out.mp4", { project })),
    () => client.stills({ project, assets: {}, stills: [{ time: 0 }] }),
    () => client.conform({ project, assets: {} }),
  ]) {
    writes = 0;
    await call();
    assert.equal(writes, 1);
  }
  const sent = (await startsIn(log))
    .map((line) => JSON.parse(line).request)
    .filter((request) => request !== undefined);
  assert.equal(sent.length, 3);
  for (const request of sent)
    assert.deepEqual(request.project, { ...project, sources });
  await client.close();
});
