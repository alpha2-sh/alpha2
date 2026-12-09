import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { prepackedPlugin } from "./prepacked-plugins.mjs";

function packs(t) {
  const dir = mkdtempSync(join(tmpdir(), "alpha2-prepacked-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const write = (group, name, artifacts, files = artifacts) => {
    const pack = join(dir, group, name);
    mkdirSync(join(pack, "x86_64-unknown-linux-gnu"), { recursive: true });
    for (const artifact of files) writeFileSync(join(pack, artifact.url), "");
    const text = JSON.stringify({ artifacts });
    writeFileSync(join(pack, "manifest.json"), text);
    return createHash("sha256").update(text).digest("hex");
  };
  return { dir, write };
}

const wasm = { type: "wasm", target: "wasm32", url: "a.wasm" };
const native = {
  type: "cdylib",
  target: "x86_64-unknown-linux-gnu",
  url: "x86_64-unknown-linux-gnu/liba.so",
};

test("a pack with a native artifact is found under plugins/ or bare", (t) => {
  const { dir, write } = packs(t);
  const sha256 = write("fixtures", "digest", [wasm, native]);
  const env = { ALPHA2_PLUGINS_DIR: dir };
  for (const path of ["plugins/fixtures/digest", "fixtures/digest"]) {
    const found = prepackedPlugin(path, { env });
    assert.ok(found);
    assert.equal(found.dir, join(dir, "fixtures", "digest"));
    assert.equal(found.manifest, join(found.dir, "manifest.json"));
    assert.equal(found.sha256, sha256);
    assert.equal(found.artifact("wasm"), join(found.dir, "a.wasm"));
    assert.equal(
      found.artifact("cdylib", "x86_64-unknown-linux-gnu"),
      join(found.dir, native.url),
    );
    assert.equal(found.artifact("cdylib", "aarch64-apple-darwin"), undefined);
  }
});

test("a wasm-only pack counts only when native is not asked for", (t) => {
  const { dir, write } = packs(t);
  write("first-party", "beats", [wasm]);
  const env = { ALPHA2_PLUGINS_DIR: dir };
  assert.equal(prepackedPlugin("first-party/beats", { env }), undefined);
  assert.ok(prepackedPlugin("first-party/beats", { env, native: false }));
});

test("no variable, no manifest or a listed file missing finds nothing", (t) => {
  const { dir, write } = packs(t);
  write("fixtures", "scripted", [wasm, native], [wasm]);
  assert.equal(prepackedPlugin("fixtures/digest", { env: {} }), undefined);
  const env = { ALPHA2_PLUGINS_DIR: dir };
  assert.equal(prepackedPlugin("fixtures/digest", { env }), undefined);
  assert.equal(prepackedPlugin("fixtures/scripted", { env }), undefined);
});
