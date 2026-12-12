// The conformance table against a real alpha2-host; `npm run test:node-e2e` builds it first.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import test from "node:test";

import { Alpha2NodeClient } from "../../dist/index.js";
import { executable } from "../../../../../scripts/lib/cargo-target.mjs";
import { prepackedPlugin } from "../../../../../scripts/lib/prepacked-plugins.mjs";
import {
  dataHash,
  digestValues,
} from "../../../../../scripts/lib/surface-conformance.mjs";

const root = resolve(import.meta.dirname, "..", "..", "..", "..", "..");
const hostPath =
  process.env.ALPHA2_HOST_BINARY ?? executable("alpha2-host", "debug");
const client = new Alpha2NodeClient({
  hostPath,
  renderer: "cpu",
  plugins: { root: "any" },
});
const scratch = await mkdtemp(join(tmpdir(), "alpha2-conformance-"));
test.after(async () => {
  client.close();
  await rm(scratch, { recursive: true, force: true });
});

const table = JSON.parse(
  await readFile(resolve(root, "tests/cases/surface-conformance.json"), "utf8"),
);

function withoutTargetDirectory() {
  const env = { ...process.env };
  delete env.CARGO_TARGET_DIR;
  return env;
}

/** Packs the plugin crate at `path` (from the repository root) once: manifest path and SHA-256. */
const packed = new Map();
async function plugin(path) {
  const prepacked = prepackedPlugin(path);
  if (prepacked !== undefined && !packed.has(path))
    packed.set(path, {
      manifest: prepacked.manifest,
      sha256: prepacked.sha256,
    });
  if (!packed.has(path)) {
    const out = join(scratch, path);
    const plugins = join(root, "plugins");
    const run = spawnSync(
      "cargo",
      [
        "run",
        "--release",
        "--manifest-path",
        join(plugins, "Cargo.toml"),
        "--target-dir",
        join(plugins, "target"),
        "-p",
        "alpha2-plugin-pack",
        "--",
        join(root, path),
        "--out",
        out,
      ],
      { stdio: "inherit", env: withoutTargetDirectory() },
    );
    assert.equal(run.status, 0, `${path} packs`);
    const manifest = join(out, "manifest.json");
    packed.set(path, {
      manifest,
      sha256: createHash("sha256")
        .update(await readFile(manifest))
        .digest("hex"),
    });
  }
  return packed.get(path);
}

test("the host's edit operation answers each edit case as pinned", async () => {
  for (const fixture of table.edit) {
    const project = table.projects[fixture.project];
    const { expected } = fixture;
    if (expected.refusal !== undefined) {
      await assert.rejects(
        client.edit(project, fixture.request),
        (error) =>
          error.code === expected.code && error.refusal === expected.refusal,
        fixture.name,
      );
      continue;
    }
    const edited = await client.edit(project, fixture.request);
    assert.equal(
      createHash("sha256").update(edited.projectJson).digest("hex"),
      expected.project_sha256,
      fixture.name,
    );
    assert.deepEqual(edited.report, expected.report, fixture.name);
    assert.deepEqual(edited.project, JSON.parse(edited.projectJson));
  }
});

test("each extract case hashes as pinned", async () => {
  for (const fixture of table.extract) {
    const request = {
      project: table.projects[fixture.project],
      assets: Object.fromEntries(
        Object.entries(fixture.assets).map(([id, path]) => [
          id,
          join(root, path),
        ]),
      ),
      request: fixture.request,
    };
    if (fixture.refused !== undefined) {
      await assert.rejects(
        client.extract(request, { describe: () => fixture.extractor.client }),
        (error) => error.message.includes(fixture.refused),
        fixture.name,
      );
      continue;
    }
    const result =
      fixture.extractor.plugin === undefined
        ? await client.extract(request, {
            describe: () => fixture.extractor.client,
            video(frame, out) {
              out.sample("digest", frame.time, digestValues(frame.data));
            },
            audio(block, out) {
              const bytes = new Uint8Array(
                block.samples.buffer,
                block.samples.byteOffset,
                block.samples.byteLength,
              );
              out.sample("digest", block.start, digestValues(bytes));
            },
          })
        : await client.extract({
            ...request,
            plugin: await plugin(fixture.extractor.plugin),
          });
    assert.equal(await dataHash(result.dataSets), fixture.sha256, fixture.name);
  }
});
