// Proxies made by a real alpha2-host; `npm run test:node-e2e` builds it first.

import assert from "node:assert/strict";
import { mkdtemp, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import test from "node:test";

import { Alpha2AbortError, Alpha2NodeClient } from "../../dist/index.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../../scripts/lib/capabilities.mjs";
import { executable } from "../../../../../scripts/lib/cargo-target.mjs";
import { typeErrors } from "../type-errors.mjs";

const root = resolve(import.meta.dirname, "..", "..", "..", "..", "..");
const hostPath =
  process.env.ALPHA2_HOST_BINARY ?? executable("alpha2-host", "debug");
const input = join(root, "tests/corpus/h264-1080p.mp4");
const client = new Alpha2NodeClient({ hostPath });
const directory = await mkdtemp(join(tmpdir(), "alpha2-host-proxy-"));
const { capabilities } = await client.getCapabilities();
const { available, reason } = capabilities.features.proxyGeneration;
const skip = available
  ? false
  : missingCapability("h264", suiteOf(import.meta.url), reason);

test.after(async () => {
  await client.close();
  await rm(directory, { recursive: true, force: true });
});

test("a proxy conforms to its original", { skip }, async () => {
  const outputPath = join(directory, "proxy.mp4");
  const phases = new Set();
  const result = await client.generateProxy({
    input,
    outputPath,
    longEdge: 640,
    onProgress: ({ phase }) => {
      phases.add(phase);
    },
  });
  assert.deepEqual([result.width, result.height], [640, 360]);
  assert.deepEqual(result.frameRate, { num: 30, den: 1 });
  assert.deepEqual(result.audioStreams, []);
  assert.equal(result.recipe, capabilities.features.proxyGeneration.recipe);
  assert.deepEqual([...phases].at(-1), "finalizing");
  assert.deepEqual(
    typeErrors(`
import type { GenerateProxyResult } from "../dist/index.js";
export const answer: GenerateProxyResult = ${JSON.stringify(result)};
`),
    [],
  );
  const { report } = await client.conform({
    project: {
      schema_version: 1,
      id: "p",
      name: "P",
      settings: {
        width: 640,
        height: 360,
        frame_rate: { num: 30, den: 1 },
        sample_rate: 48_000,
      },
      sources: [{ id: "v", kind: "video", locator: "v.mp4" }],
      timeline: {
        tracks: [
          {
            id: "t",
            kind: "video",
            name: "T",
            clips: [
              {
                id: "c",
                source_id: "v",
                timeline_range: { start: 0, end: 60_000 },
                source_range: { start: 0, end: 60_000 },
              },
            ],
          },
        ],
      },
    },
    assets: { v: input },
    proxies: { v: [{ path: result.output }] },
    purpose: "preview_proxy",
  });
  assert.equal(report.sources[0]?.usable_proxy, "v#proxy0");
});

test("an aborted proxy leaves no file", { skip }, async () => {
  const controller = new AbortController();
  await assert.rejects(
    client.generateProxy({
      input: join(root, "tests/corpus/h264-4k-long-gop.mp4"),
      outputPath: join(directory, "aborted.mp4"),
      signal: controller.signal,
      onProgress: () => controller.abort(),
    }),
    Alpha2AbortError,
  );
  await client.getCapabilities();
  assert.deepEqual(
    (await readdir(directory)).filter((name) => name.startsWith("aborted")),
    [],
  );
});
