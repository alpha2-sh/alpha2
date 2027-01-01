import assert from "node:assert/strict";
import { mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import test, { after } from "node:test";

import { Alpha2AbortError, Alpha2NodeClient } from "../dist/index.js";
import { typeErrors } from "./type-errors.mjs";

const IO = JSON.stringify(new URL("./fake-host-io.mjs", import.meta.url).href);
const ORIGINAL_CWD = process.cwd();
const directories = [];

const RESULT = {
  output: "/tmp/proxy.mp4",
  recipe: "alpha2-host/1",
  width: 960,
  height: 540,
  frameRate: { num: 30_000, den: 1_001 },
  durationTicks: 1_200_000,
  audioStreams: [
    { codec: "aac", sampleRate: 48_000, channels: 2, copied: true },
  ],
  videoEncoder: "h264_nvenc",
  videoPipeline: "readback",
  hardwareDecode: false,
  hardwareFallbackReason: "unsupportedSize",
  bytes: 1_234,
  elapsedMs: 56.5,
};

after(async () => {
  process.chdir(ORIGINAL_CWD);
  await Promise.all(
    directories.map((dir) => rm(dir, { recursive: true, force: true })),
  );
});

async function withClient(handler, options, body) {
  const directory = await realpath(
    await mkdtemp(join(tmpdir(), "alpha2-node-proxy-")),
  );
  directories.push(directory);
  const log = join(directory, "requests.jsonl");
  await writeFile(
    join(directory, "host.mjs"),
    `import { appendFileSync } from "node:fs";
import { progress, respond, serve } from ${IO};
serve((request) => {
  appendFileSync(${JSON.stringify(log)}, JSON.stringify(request) + "\\n");
  if (request.operation !== "proxy") return;
  ${handler}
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
  process.chdir(directory);
  const client = new Alpha2NodeClient({
    hostPath: process.execPath,
    ...options,
  });
  try {
    await body(client, {
      directory,
      requests: async () =>
        (await readFile(log, "utf8"))
          .split("\n")
          .filter(Boolean)
          .map((line) => JSON.parse(line)),
    });
  } finally {
    await client.close();
  }
}

const ANSWER = `respond(request, { ok: true, result: ${JSON.stringify(RESULT)} });`;
const STALL = `respond(request, { ok: false, error: { code: "DECODE_STALLED", message: "stuck" } });`;

test("generateProxy sends the file, its settings and no project, and reports progress", async () => {
  await withClient(
    `progress(request, { phase: "frames", completed: 30, total: 60 });
     progress(request, { phase: "finalizing", completed: 60, total: 60 });
     ${ANSWER}`,
    {},
    async (client, host) => {
      const events = [];
      const result = await client.generateProxy({
        input: "media/clip.mov",
        outputPath: "out/clip.mp4",
        overwrite: true,
        longEdge: 1280,
        keyframeIntervalSeconds: 0.5,
        audio: "aac",
        onProgress: (report) => {
          events.push(report);
        },
      });
      assert.deepEqual(result, RESULT);
      assert.deepEqual(events, [
        { phase: "frames", completed: 30, total: 60 },
        { phase: "finalizing", completed: 60, total: 60 },
      ]);
      const [request] = await host.requests();
      const { requestId, protocolVersion, ...sent } = request;
      assert.ok(requestId);
      assert.equal(protocolVersion, 2);
      assert.deepEqual(sent, {
        operation: "proxy",
        input: resolve(host.directory, "media/clip.mov"),
        outputPath: resolve(host.directory, "out/clip.mp4"),
        overwrite: true,
        longEdge: 1280,
        keyframeIntervalSeconds: 0.5,
        audio: "aac",
      });
    },
  );
});

test("generateProxy leaves omitted settings to the host and passes a URL as it is", async () => {
  await withClient(ANSWER, {}, async (client, host) => {
    await client.generateProxy({
      input: "https://media.example/clip.mp4",
      outputPath: "clip.mp4",
    });
    const [request] = await host.requests();
    assert.equal(request.input, "https://media.example/clip.mp4");
    assert.equal(request.overwrite, false);
    for (const field of ["longEdge", "keyframeIntervalSeconds", "audio"])
      assert.equal(field in request, false, field);
  });
});

test("generateProxy refuses a request without its two paths before a host starts", async () => {
  await withClient(ANSWER, {}, async (client, host) => {
    for (const request of [
      { outputPath: "clip.mp4" },
      { input: "clip.mov" },
      { input: "", outputPath: "clip.mp4" },
      { input: "clip.mov", outputPath: "clip.mp4", overwrite: "yes" },
      { input: "clip.mov", outputPath: "clip.mp4", videoDecode: "fast" },
    ])
      await assert.rejects(client.generateProxy(request), {
        code: "INVALID_INPUT",
      });
    await assert.rejects(host.requests(), { code: "ENOENT" });
  });
});

test("generateProxy names a wrong setting before a host starts", async () => {
  await withClient(ANSWER, {}, async (client, host) => {
    const paths = { input: "clip.mov", outputPath: "clip.mp4" };
    for (const [field, values] of Object.entries({
      longEdge: [100.5, NaN, 1, 16_385, null],
      keyframeIntervalSeconds: [Infinity, NaN, 0, 61, "1"],
      audio: ["copy", "toString", null],
    }))
      for (const value of values)
        await assert.rejects(
          client.generateProxy({ ...paths, [field]: value }),
          (error) =>
            error.code === "INVALID_INPUT" && error.message.startsWith(field),
          `${field}: ${value}`,
        );
    await assert.rejects(host.requests(), { code: "ENOENT" });
  });
});

test("an aborted proxy rejects with the abort error", async () => {
  await withClient(
    `progress(request, { phase: "frames", completed: 1, total: 60 });`,
    {},
    async (client) => {
      const controller = new AbortController();
      await assert.rejects(
        client.generateProxy({
          input: "clip.mov",
          outputPath: "clip.mp4",
          signal: controller.signal,
          onProgress: () => controller.abort(),
        }),
        Alpha2AbortError,
      );
    },
  );
});

test("a stalled hardware decoder is retried once in software", async () => {
  const stallsInHardware = `if (process.env.ALPHA2_VIDEO_DECODE === "software") {
      progress(request, { phase: "frames", completed: 1, total: 60 });
      ${ANSWER}
    } else { ${STALL} }`;
  await withClient(stallsInHardware, {}, async (client, host) => {
    const events = [];
    const result = await client.generateProxy({
      input: "clip.mov",
      outputPath: "clip.mp4",
      onProgress: (report) => {
        events.push(report);
      },
    });
    assert.deepEqual(result, RESULT);
    assert.deepEqual(events, [
      { phase: "frames", completed: 1, total: 60, restarted: true },
    ]);
    assert.equal((await host.requests()).length, 2);
  });
  for (const videoDecode of ["software", "hardware-required"])
    await withClient(STALL, { videoDecode }, async (client, host) => {
      await assert.rejects(
        client.generateProxy({ input: "clip.mov", outputPath: "clip.mp4" }),
        { code: "DECODE_STALLED" },
      );
      assert.equal((await host.requests()).length, 1, videoDecode);
    });
});

test("the proxy types are the documented ones", () => {
  assert.deepEqual(
    typeErrors(`
import type { GenerateProxyRequest, GenerateProxyResult } from "../dist/index.js";

export const request: GenerateProxyRequest = {
  input: "clip.mov",
  outputPath: "clip.mp4",
  audio: "copy_or_aac",
};
export const result: GenerateProxyResult = ${JSON.stringify(RESULT)};
`),
    [],
  );
});
