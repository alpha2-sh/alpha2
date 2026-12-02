import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import {
  engineTimelineAudio,
  mediaAudioSupply,
  runExtractor,
} from "../dist/extract.js";
import { recordSkip, suiteOf } from "../../../../scripts/lib/capabilities.mjs";
import {
  dataHash,
  digestValues,
} from "../../../../scripts/lib/surface-conformance.mjs";

const root = resolve(import.meta.dirname, "..", "..", "..", "..");
const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");

async function packagedWasmOrNull() {
  if (!existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"))) return null;
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const skipWithoutWasm = (t) =>
  t.skip(
    recordSkip({
      suite: suiteOf(import.meta.url),
      test: t.name,
      capability: "wasm",
      reason: "the packaged wasm is not built",
    }),
  );

const table = JSON.parse(
  readFileSync(join(root, "tests/cases/surface-conformance.json"), "utf8"),
);

async function runCase(wasm, name) {
  const fixture = table.extract.find((entry) => entry.name === name);
  const project = table.projects[fixture.project];
  const media = Object.fromEntries(
    Object.entries(fixture.assets).map(([id, path]) => [
      id,
      new Blob([readFileSync(join(root, path))]),
    ]),
  );
  const engine = wasm.WebEffectRegistry.createCpu(undefined);
  engine.loadProject(JSON.stringify(project));
  const audio = mediaAudioSupply(engine, media, wasm);
  try {
    const result = await runExtractor(
      {
        binding: wasm,
        audioBinding: wasm,
        project,
        media,
        request: fixture.request,
        timelineAudio: engineTimelineAudio(engine, audio.supply),
      },
      {
        describe: () => fixture.extractor.client,
        audio(block, out) {
          const bytes = new Uint8Array(
            block.samples.buffer,
            block.samples.byteOffset,
            block.samples.byteLength,
          );
          out.sample("digest", block.start, digestValues(bytes));
        },
      },
    );
    return { fixture, hash: await dataHash(result.dataSets) };
  } finally {
    audio.close();
    engine.free();
  }
}

test("the packaged engine supplies the timeline's sound the native host supplies", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  for (const name of ["digest-timeline-audio", "digest-timeline-audio-tap"]) {
    const { fixture, hash } = await runCase(wasm, name);
    assert.equal(hash, fixture.sha256, name);
  }
});

test("a node the project lacks is refused before anything is mixed", async (t) => {
  const wasm = await packagedWasmOrNull();
  if (wasm === null) return skipWithoutWasm(t);
  await assert.rejects(
    runCase(wasm, "timeline-audio-unknown-node"),
    (error) =>
      error.code === "INVALID_INPUT" &&
      error.message.includes("unknown bus drums"),
  );
});
