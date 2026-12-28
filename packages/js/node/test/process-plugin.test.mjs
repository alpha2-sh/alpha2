import assert from "node:assert/strict";
import { mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import test, { after } from "node:test";

import { Alpha2NodeClient } from "../dist/index.js";
import { createRequest, parseHostMessage } from "../dist/protocol.js";

const IO = JSON.stringify(new URL("./fake-host-io.mjs", import.meta.url).href);
const ORIGINAL_CWD = process.cwd();
const directories = [];

const PROJECT = {
  schema_version: 1,
  id: "process-test",
  name: "Process Test",
  settings: {
    width: 1280,
    height: 720,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48_000,
    background: { red: 0, green: 0, blue: 0 },
  },
  sources: [
    {
      id: "clip",
      kind: "video",
      locator: "clip.mp4",
    },
  ],
  timeline: { tracks: [] },
};

after(async () => {
  process.chdir(ORIGINAL_CWD);
  await Promise.all(
    directories.map((dir) => rm(dir, { recursive: true, force: true })),
  );
});

async function startFakeHost(handlerBody) {
  const directory = await realpath(
    await mkdtemp(join(tmpdir(), "alpha2-node-process-")),
  );
  directories.push(directory);
  const log = join(directory, "requests.jsonl");
  await writeFile(
    join(directory, "host.mjs"),
    `import { appendFileSync } from "node:fs";
import { progress, respond, serve } from ${IO};
serve((request) => {
  appendFileSync(${JSON.stringify(log)}, JSON.stringify(request) + "\\n");
  ${handlerBody}
});
`,
  );
  await writeFile(
    join(directory, "package.json"),
    JSON.stringify({ type: "commonjs" }),
  );
  await writeFile(
    join(directory, "serve"),
    'import(require("node:url").pathToFileURL(require("node:path").join(__dirname, "host.mjs")).href);\n',
  );
  const requests = async () =>
    (await readFile(log, "utf8"))
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line));
  return { directory, requests };
}

test("protocol accepts processPlugin requests and phase process progress messages", () => {
  const req = createRequest("processPlugin", "r-1", {
    outputs: { audio: "/tmp/out.wav" },
  });
  assert.equal(req.operation, "processPlugin");
  assert.equal(req.protocolVersion, 2);

  const staged = {
    protocolVersion: 2,
    type: "progress",
    requestId: "r-1",
    phase: "process",
    stage: "pass",
    pass: 0,
    completed: 3,
    total: null,
    covered: 4000,
    span: 120_000,
  };
  assert.deepEqual(parseHostMessage(JSON.stringify(staged)), staged);

  const simple = {
    protocolVersion: 2,
    type: "progress",
    requestId: "r-1",
    phase: "process",
    completed: 2,
    total: 10,
  };
  assert.deepEqual(parseHostMessage(JSON.stringify(simple)), simple);

  assert.throws(() =>
    parseHostMessage(
      JSON.stringify({
        protocolVersion: 2,
        type: "progress",
        requestId: "r-1",
        phase: "process",
        stage: "invalid",
        completed: 0,
        total: 1,
      }),
    ),
  );
  assert.throws(() =>
    parseHostMessage(
      JSON.stringify({
        protocolVersion: 2,
        type: "progress",
        requestId: "r-1",
        phase: "process",
        completed: 5,
        total: 4,
      }),
    ),
  );
});

test("processPlugin serializes wire payload, routes progress, and parses outputs and madeBy", async () => {
  const resultFixture = {
    outputs: {
      audio: {
        kind: "audio",
        path: "/tmp/denoised.wav",
        sha256: "a".repeat(64),
        bytes: 192_044,
        frames: 48_000,
        sampleRate: 48_000,
        channels: 2,
      },
      matte: {
        kind: "video_matte",
        path: "/tmp/matte.mp4",
        sha256: "b".repeat(64),
        bytes: 8192,
        frames: 30,
        width: 256,
        height: 256,
        codec: "vp9",
      },
    },
    madeBy: {
      processor: "alpha2.denoise",
      version: 1,
      params: { quality: "fast" },
      input: {
        from: "source",
        source_id: "clip",
        range: { start: 0, end: 120_000 },
      },
      plugin: {
        version: "1.0.0",
        manifest_sha256: "c".repeat(64),
        artifact_sha256: "d".repeat(64),
      },
    },
  };
  const host = await startFakeHost(`
    progress(request, { phase: "process", stage: "begin", pass: 0, completed: 0, total: 2, covered: 0, span: 120000 });
    progress(request, { phase: "process", stage: "pass", pass: 0, completed: 1, total: 2, covered: 60000, span: 120000 });
    progress(request, { phase: "process", completed: 2, total: 2 });
    respond(request, { ok: true, result: ${JSON.stringify(resultFixture)} });
  `);
  process.chdir(host.directory);
  const client = new Alpha2NodeClient({ hostPath: process.execPath });
  const events = [];
  try {
    const result = await client.processPlugin({
      project: PROJECT,
      assets: { clip: "media/clip.mp4" },
      plugin: {
        manifest: "plugins/denoise/manifest.json",
        sha256: "c".repeat(64),
        allowNative: true,
        forceWasm: false,
        supplied: { weights: "models/w.bin" },
      },
      input: {
        from: "source",
        source_id: "clip",
        range: { start: 0, end: 120_000 },
      },
      params: { quality: "fast" },
      outputs: {
        audio: "out/denoised.wav",
        matte: "out/matte.mp4",
      },
      overwrite: true,
      onProgress: (report) => {
        events.push(report);
      },
    });
    assert.deepEqual(result, resultFixture);
    assert.deepEqual(events, [
      {
        phase: "process",
        stage: "begin",
        pass: 0,
        completed: 0,
        total: 2,
        covered: 0,
        span: 120_000,
      },
      {
        phase: "process",
        stage: "pass",
        pass: 0,
        completed: 1,
        total: 2,
        covered: 60_000,
        span: 120_000,
      },
      {
        phase: "process",
        completed: 2,
        total: 2,
      },
    ]);
    const [sent] = await host.requests();
    assert.equal(sent.operation, "processPlugin");
    assert.deepEqual(sent.plugin, {
      manifest: resolve(host.directory, "plugins/denoise/manifest.json"),
      sha256: "c".repeat(64),
      allow_native: true,
      force_wasm: false,
      supplied: { weights: resolve(host.directory, "models/w.bin") },
    });
    assert.deepEqual(sent.outputs, {
      audio: resolve(host.directory, "out/denoised.wav"),
      matte: resolve(host.directory, "out/matte.mp4"),
    });
    assert.equal(sent.overwrite, true);
    assert.deepEqual(sent.params, { quality: "fast" });
    assert.deepEqual(sent.input, {
      from: "source",
      source_id: "clip",
      range: { start: 0, end: 120_000 },
    });
  } finally {
    await client.close();
  }
});

test("processPlugin defaults params to {} and overwrite to false, and refuses invalid inputs", async () => {
  const host = await startFakeHost(`
    respond(request, { ok: true, result: { outputs: {}, madeBy: { processor: "p", version: 1, params: {}, input: {}, plugin: { version: "1.0.0", manifest_sha256: "0", artifact_sha256: "0" } } } });
  `);
  process.chdir(host.directory);
  const client = new Alpha2NodeClient({ hostPath: process.execPath });
  try {
    await client.processPlugin({
      project: PROJECT,
      plugin: {
        manifest: "https://plugins.test/manifest.json",
        sha256: "e".repeat(64),
      },
      input: { from: "source", source_id: "clip", range: { start: 0, end: 1 } },
      outputs: { audio: "out.wav" },
    });
    const [sent] = await host.requests();
    assert.equal(sent.plugin.manifest, "https://plugins.test/manifest.json");
    assert.deepEqual(sent.params, {});
    assert.equal(sent.overwrite, false);

    await assert.rejects(
      client.processPlugin({
        project: PROJECT,
        plugin: {
          manifest: "https://plugins.test/m.json",
          sha256: "e".repeat(64),
        },
        input: { from: "source", range: { start: 0, end: 1 } },
        outputs: {},
      }),
      { code: "INVALID_INPUT", message: /outputs/ },
    );

    await assert.rejects(
      client.processPlugin({
        project: PROJECT,
        plugin: { manifest: "", sha256: "e".repeat(64) },
        input: { from: "source", range: { start: 0, end: 1 } },
        outputs: { audio: "out.wav" },
      }),
      { code: "INVALID_INPUT", message: /plugin/ },
    );

    await assert.rejects(
      client.processPlugin({
        project: PROJECT,
        plugin: {
          manifest: "https://plugins.test/m.json",
          sha256: "e".repeat(64),
        },
        input: { from: "source", range: { start: 0, end: 1 } },
        outputs: { audio: "out.wav" },
        overwrite: "yes",
      }),
      { code: "INVALID_INPUT", message: /overwrite/ },
    );

    for (const fields of [
      { allowNative: "false" },
      { allowNative: 1 },
      { allowNative: null },
      { forceWasm: "0" },
      { allow_native: true },
    ])
      await assert.rejects(
        client.processPlugin({
          project: PROJECT,
          plugin: {
            manifest: "https://plugins.test/m.json",
            sha256: "e".repeat(64),
            ...fields,
          },
          input: { from: "source", range: { start: 0, end: 1 } },
          outputs: { audio: "out.wav" },
        }),
        {
          code: "INVALID_INPUT",
          message: new RegExp(`plugin.*${Object.keys(fields)[0]}`),
        },
      );
  } finally {
    await client.close();
  }
});
