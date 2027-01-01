import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { CustomVideoEncoder, registerEncoder } from "mediabunny";
import { hashA, made_from, original, origin } from "./support/proxy-media.mjs";
import { testUnless, wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);
if (!skip) {
  const wasm = await import("alpha2/wasm");
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
}

let asked = () => {};
let answers = false;
class SilentEncoder extends CustomVideoEncoder {
  static supports(codec) {
    return codec === "avc" && !answers;
  }
  init() {}
  encode() {
    asked();
    return new Promise(() => {});
  }
  flush() {}
  close() {}
}
registerEncoder(SilentEncoder);

globalThis.ImageData ??= class {};
globalThis.OffscreenCanvas ??= class {
  constructor(width, height) {
    Object.assign(this, { width, height });
  }
  getContext() {
    return { canvas: this, putImageData() {}, drawImage() {} };
  }
};

test("a proxy whose H.264 encoder never answers the color probe stalls or is cancelled, and a later one is made", async () => {
  const opfs = origin();
  try {
    const { ProxyStore } = await import("../dist/browser/runtime/proxies.js");
    const input = await original(30);
    await assert.rejects(
      new ProxyStore({ stallMs: 200 }).generate(input, made_from(hashA)),
      { code: "proxy_stalled" },
    );
    const controller = new AbortController();
    const reason = new Error("panel closed");
    asked = () => controller.abort(reason);
    await assert.rejects(
      new ProxyStore().generate(input, made_from(hashA), {
        signal: controller.signal,
      }),
      (error) => error === reason,
    );
    assert.deepEqual(opfs.files(), []);
    answers = true;
    const { record } = await new ProxyStore().generate(input, made_from(hashA));
    assert.equal(record.width, 64);
  } finally {
    opfs.close();
  }
});
