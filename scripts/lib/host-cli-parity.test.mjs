import assert from "node:assert/strict";
import test from "node:test";

import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import {
  openParityServer,
  parityPages,
} from "./host-cli-parity/browser-server.mjs";
import { hostBinaries, hostProfile } from "./host-cli-parity/fixtures.mjs";
import { parityChecks } from "./host-cli-parity/processes.mjs";
import { parseTestLog } from "./test-report.mjs";

test("hostProfile and hostBinaries honor --release, ALPHA2_HOST_PROFILE and binary overrides", () => {
  assert.equal(hostProfile([], {}), "debug");
  assert.equal(hostProfile(["--release"], {}), "release");
  assert.equal(hostProfile([], { ALPHA2_HOST_PROFILE: "release" }), "release");
  assert.throws(
    () => hostProfile([], { ALPHA2_HOST_PROFILE: "fast" }),
    /unknown ALPHA2_HOST_PROFILE "fast": expected debug or release/,
  );

  const debugBins = hostBinaries({ argv: [], env: {} });
  assert.equal(debugBins.profile, "debug");
  assert.match(debugBins.executable, /debug/);
  assert.match(debugBins.mediaExecutable, /debug/);

  const releaseBins = hostBinaries({ argv: ["--release"], env: {} });
  assert.equal(releaseBins.profile, "release");
  assert.match(releaseBins.executable, /release/);
  assert.match(releaseBins.mediaExecutable, /release/);

  const customBins = hostBinaries({
    argv: [],
    env: {
      ALPHA2_HOST_BINARY: "/opt/alpha2-host",
      ALPHA2_MEDIA_BINARY: "/opt/alpha2",
    },
  });
  assert.equal(customBins.executable, resolve("/opt/alpha2-host"));
  assert.equal(customBins.mediaExecutable, resolve("/opt/alpha2"));
});

test("openParityServer serves probe, all nine parity pages and per-page routed files over one server and shared session", async () => {
  const dir = await mkdtemp(join(tmpdir(), "alpha2-parity-server-"));
  const server = await openParityServer();
  try {
    const pngPath = join(dir, "native.png");
    const y4mA = join(dir, "a.y4m");
    const y4mB = join(dir, "b.y4m");
    await writeFile(pngPath, "png-bytes");
    await writeFile(y4mA, "y4m-a");
    await writeFile(y4mB, "y4m-b");

    const probeResponse = await fetch(server.probeUrl);
    assert.equal(probeResponse.status, 200);
    assert.equal(
      probeResponse.headers.get("cross-origin-opener-policy"),
      "same-origin",
    );
    assert.equal(
      probeResponse.headers.get("cross-origin-embedder-policy"),
      "require-corp",
    );
    assert.match(await probeResponse.text(), /alpha2_wasm\.js/);

    assert.equal(Object.keys(parityPages).length, 9);
    const seenUrls = [];
    const session = {
      kind: /** @type {const} */ ("chrome"),
      name: "chrome",
      maxConcurrency: Infinity,
      tainted: false,
      async runPage(url) {
        seenUrls.push(url);
        const pageResponse = await fetch(url);
        assert.equal(pageResponse.status, 200);
        const y4m = await fetch(`http://127.0.0.1:${server.port}/native.y4m`);
        const body = y4m.ok ? await y4m.text() : null;
        return encodeURIComponent(
          JSON.stringify({
            ok: true,
            y4m: body,
            adapter: { backend: "BrowserWebGpu" },
          }),
        );
      },
      async close() {},
    };

    const first = await server.runPage(session, pngPath, "/complex", {
      "/native.y4m": y4mA,
    });
    const second = await server.runPage(session, pngPath, "/shapes", {
      "/native.y4m": y4mB,
    });
    assert.equal(first.y4m, "y4m-a");
    assert.equal(second.y4m, "y4m-b");
    assert.deepEqual(seenUrls, [
      `http://127.0.0.1:${server.port}/complex`,
      `http://127.0.0.1:${server.port}/shapes`,
    ]);
  } finally {
    await server.close();
    await rm(dir, { recursive: true, force: true });
  }
});

/** @param {(checks: ReturnType<typeof parityChecks>) => Promise<void>} cases */
async function outputOf(cases) {
  const output = [];
  const checks = parityChecks();
  const originalWrite = process.stdout.write.bind(process.stdout);
  process.stdout.write = (chunk) => {
    output.push(String(chunk));
    return true;
  };
  try {
    await cases(checks);
  } finally {
    process.stdout.write = originalWrite;
  }
  const records = parseTestLog(output.join(""), {
    lane: "host",
    step: "parity",
  });
  return { failed: checks.failed, output: output.join(""), records };
}

test("a failed parity case holds back only the cases that read its output", async () => {
  const ran = [];
  const { failed, output, records } = await outputOf(async (checks) => {
    await checks.run("native-frames-complex", async () => {
      throw new Error("pixel mismatch");
    });
    await checks.run("browser-complex", async () => ran.push("reader"), [
      "native-frames-complex",
    ]);
    await checks.run("after-the-reader", async () => ran.push("reader"), [
      "browser-complex",
    ]);
    await checks.run("browser-sink", async () => ran.push("other"));
  });
  assert.deepEqual(ran, ["other"]);
  assert.deepEqual(failed, ["native-frames-complex"]);
  assert.match(output, /^FAIL native-frames-complex: pixel mismatch \(/m);
  assert.match(
    output,
    /^skip browser-complex: needs native-frames-complex \(/m,
  );
  assert.deepEqual(
    records.map(({ test: name, outcome }) => [name, outcome]),
    [
      ["native-frames-complex", "failed"],
      ["browser-complex", "skipped"],
      ["after-the-reader", "skipped"],
      ["browser-sink", "passed"],
    ],
  );
  for (const { seconds } of records) assert.equal(typeof seconds, "number");
});

test("passing parity cases run in order and leave nothing failed", async () => {
  const { failed, records } = await outputOf(async (checks) => {
    await checks.run("native-frame-render", async () => {});
    await checks.run("browser-parity", async () => {}, ["native-frame-render"]);
  });
  assert.deepEqual(failed, []);
  assert.deepEqual(
    records.map(({ outcome }) => outcome),
    ["passed", "passed"],
  );
});

test("a parity case cannot need one that has not run", async () => {
  await assert.rejects(
    parityChecks().run("browser-hdr", async () => {}, ["native-frames-hrd"]),
    /browser-hdr needs native-frames-hrd, which has not run/,
  );
});
