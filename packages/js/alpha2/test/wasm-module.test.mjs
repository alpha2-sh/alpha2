import assert from "node:assert/strict";
import test from "node:test";

import { compileWasm, WasmModule } from "alpha2/wasm-module";

function fakeGlue({ fails = 0, restarts = true } = {}) {
  const glue = {
    inits: [],
    resets: 0,
    async default(input) {
      glue.inits.push(input?.module_or_path);
      if (glue.inits.length <= fails) throw new Error("offline");
    },
  };
  if (restarts)
    glue.__wbg_reset_state_async = async () => {
      glue.resets += 1;
    };
  return glue;
}

test("a module loads once per realm and a failed load is tried again", async () => {
  const glue = fakeGlue({ fails: 1 });
  let imports = 0;
  const module = new WasmModule(async () => {
    imports += 1;
    return glue;
  });
  await assert.rejects(module.load("first.wasm"), /offline/);
  const [a, b] = await Promise.all([module.load("second.wasm"), module.load()]);
  assert.equal(a, glue);
  assert.equal(b, glue);
  assert.deepEqual(glue.inits, ["first.wasm", "second.wasm"]);
  assert.equal(imports, 2);
});

test("a restart replaces the instance asynchronously, only once loaded and built to", async () => {
  const glue = fakeGlue();
  const module = new WasmModule(async () => glue);
  await assert.rejects(module.restart(), /not loaded/);
  await module.load();
  await module.restart();
  assert.equal(glue.resets, 1);
  const fixed = new WasmModule(async () => fakeGlue({ restarts: false }));
  await fixed.load();
  await assert.rejects(fixed.restart(), /not built to restart/);
});

test("a wasm file is fetched and compiled once per URL, and a failed fetch is tried again", async () => {
  // The smallest valid module: the magic number and version.
  const bytes = new Uint8Array([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]);
  const fetched = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url) => {
    fetched.push(url);
    if (fetched.length === 1) return new Response("", { status: 503 });
    return new Response(bytes, {
      headers: { "content-type": "application/wasm" },
    });
  };
  try {
    const url = "https://cdn.example.test/once.wasm";
    await assert.rejects(compileWasm(url), /answered 503/);
    const [first, second] = await Promise.all([
      compileWasm(url),
      compileWasm(new URL(url)),
    ]);
    assert.ok(first instanceof WebAssembly.Module);
    assert.equal(second, first);
    assert.equal(await compileWasm(url), first);
    assert.deepEqual(fetched, [url, url]);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test("a wasm fetch the caller started is the one compiled, and later calls share its module", async () => {
  const bytes = new Uint8Array([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]);
  const realFetch = globalThis.fetch;
  let fetches = 0;
  globalThis.fetch = async () => {
    fetches += 1;
    throw new Error("fetched again");
  };
  try {
    const url = "https://cdn.example.test/started.wasm";
    const started = Promise.resolve(
      new Response(bytes, { headers: { "content-type": "application/wasm" } }),
    );
    const module = await compileWasm(url, started);
    assert.ok(module instanceof WebAssembly.Module);
    assert.equal(await compileWasm(url), module);
    assert.equal(fetches, 0);
  } finally {
    globalThis.fetch = realFetch;
  }
});
