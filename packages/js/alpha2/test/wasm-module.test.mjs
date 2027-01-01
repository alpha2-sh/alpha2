import assert from "node:assert/strict";
import test from "node:test";

import { loadCompose } from "alpha2/compose";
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

test("a module given a compiler compiles a URL itself and keeps the module it instantiated", async () => {
  const glue = fakeGlue();
  const compiled = new WebAssembly.Module(
    Uint8Array.of(0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00),
  );
  const asked = [];
  const module = new WasmModule(async () => glue, {
    compile: async (url) => {
      asked.push(String(url));
      return compiled;
    },
  });
  assert.equal(module.module, null);
  await module.load(new URL("https://example.test/engine.wasm"));
  assert.deepEqual(asked, ["https://example.test/engine.wasm"]);
  assert.deepEqual(glue.inits, [compiled]);
  assert.equal(module.module, compiled);
});

test("a module handed a compiled module instantiates it without compiling", async () => {
  const glue = fakeGlue();
  const compiled = new WebAssembly.Module(
    Uint8Array.of(0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00),
  );
  const module = new WasmModule(async () => glue, {
    compile: async () => assert.fail("nothing to compile"),
  });
  await module.load(compiled);
  assert.deepEqual(glue.inits, [compiled]);
  assert.equal(module.module, compiled);
  const plain = new WasmModule(async () => fakeGlue());
  await plain.load("engine.wasm");
  assert.equal(plain.module, null);
});

const EMPTY = Uint8Array.of(0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00);

function answering(t, type, body) {
  t.mock.method(console, "warn", () => {});
  return t.mock.method(
    globalThis,
    "fetch",
    async () => new Response(body, { headers: { "content-type": type } }),
  );
}

test("an address that answers a web page is named as one", async (t) => {
  answering(t, "text/html; charset=utf-8", "<!doctype html><title>App</title>");
  const page =
    /https:\/\/example\.test\/a\.wasm answered a web page \(text\/html\).*dependency bundling/;
  await assert.rejects(compileWasm("https://example.test/a.wasm"), page);
  await assert.rejects(
    loadCompose(new URL("https://example.test/a.wasm")),
    page,
  );
  await assert.rejects(loadCompose(), (error) => {
    assert.match(error.message, /did not compile: .*dependency bundling/);
    assert(error.cause instanceof WebAssembly.CompileError);
    return true;
  });
});

test("a wasm file loads whatever type but a web page's it is served with", async (t) => {
  for (const type of ["application/wasm", "application/octet-stream"]) {
    answering(t, type, EMPTY);
    assert(
      (await compileWasm("https://example.test/a.wasm")) instanceof
        WebAssembly.Module,
    );
    t.mock.restoreAll();
  }
});

test("a broken file that is no web page keeps the engine's own error", async (t) => {
  answering(t, "application/octet-stream", EMPTY.slice(0, 6));
  for (const load of [compileWasm, loadCompose])
    await assert.rejects(
      load("https://example.test/a.wasm"),
      WebAssembly.CompileError,
    );
});
