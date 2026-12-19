import assert from "node:assert/strict";
import test from "node:test";

import { WasmModule } from "alpha2/wasm-module";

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
