import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { CustomVideoEncoder, EncodedPacket, registerEncoder } from "mediabunny";
import { createEditor, createEmptyDocument } from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const WASM_URL = "https://example.test/alpha2_wasm_bg.wasm";

class Canvas {
  constructor(width = 64, height = 36) {
    Object.assign(this, { width, height, puts: 0, transferred: 0 });
  }
  getContext(kind) {
    if (kind === "2d")
      return {
        canvas: this,
        putImageData: () => (this.puts += 1),
        clearRect() {},
        drawImage: () => (this.puts += 1),
      };
    if (kind === "bitmaprenderer")
      return { transferFromImageBitmap: () => (this.transferred += 1) };
    return null;
  }
}
globalThis.OffscreenCanvas = Canvas;
globalThis.requestAnimationFrame = (step) =>
  setTimeout(() => step(performance.now()), 8);
globalThis.cancelAnimationFrame = clearTimeout;
globalThis.VideoFrame = class VideoFrame {
  constructor(data, init) {
    Object.assign(this, { colorSpace: {} }, init);
    this.displayWidth = init.codedWidth;
    this.displayHeight = init.codedHeight;
    this.visibleRect = {
      x: 0,
      y: 0,
      width: init.codedWidth,
      height: init.codedHeight,
    };
  }
  allocationSize() {
    return (this.codedWidth * this.codedHeight * 3) / 2;
  }
  async copyTo() {
    return this.layout;
  }
  clone() {
    return new VideoFrame(null, this);
  }
  close() {}
};
globalThis.VideoEncoder ??= class VideoEncoder {
  static async isConfigSupported(config) {
    return { supported: true, config };
  }
};
globalThis.ImageData ??= class ImageData {
  constructor(data, width, height) {
    Object.assign(this, { data, width, height });
  }
};
globalThis.createImageBitmap = async () => ({ close() {} });
globalThis.fetch = async (url) => {
  assert.equal(String(url), WASM_URL);
  return new Response(
    readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    { headers: { "content-type": "application/wasm" } },
  );
};
const { createBrowserBridge } = skip
  ? {}
  : await import("../dist/browser/index.js");

const crash = { times: 0, frame: 0, inside: false };
const crashing = (times, frame = 0) => Object.assign(crash, { times, frame });
function trapIfCrashing() {
  if (!crash.inside) return;
  crash.inside = false;
  throw new WebAssembly.RuntimeError("unreachable");
}
if (!skip) {
  const { WebEffectRegistry } = await import("alpha2/wasm");
  const calls = new WeakMap();
  const loading = ["loadProject", "syncProject"];
  for (const method of ["renderAt", "beginExportFrame", ...loading]) {
    const called = WebEffectRegistry.prototype[method];
    WebEffectRegistry.prototype[method] = function (...args) {
      const loads = loading.includes(method);
      if (loads !== (crash.frame === "load")) return called.apply(this, args);
      const frame = calls.get(this) ?? 0;
      calls.set(this, frame + 1);
      if (crash.times > 0 && (loads || frame >= crash.frame)) {
        crash.times -= 1;
        crash.inside = true;
      }
      const answer = called.apply(this, args);
      trapIfCrashing();
      return answer;
    };
  }
  const now = performance.now.bind(performance);
  performance.now = () => {
    trapIfCrashing();
    return now();
  };
}

class StampEncoder extends CustomVideoEncoder {
  static supports() {
    return true;
  }
  init() {
    this.configured = false;
  }
  encode(sample) {
    const meta = this.configured
      ? undefined
      : {
          decoderConfig: {
            codec: this.config.codec,
            codedWidth: 64,
            codedHeight: 36,
            description: new Uint8Array([
              1, 0x64, 0, 0x1e, 0xff, 0xe1, 0, 4, 0x67, 0x64, 0, 0x1e, 1, 0, 2,
              0x68, 0xce,
            ]),
          },
        };
    this.configured = true;
    this.onPacket(
      new EncodedPacket(
        new Uint8Array([1, 2, 3]),
        "key",
        sample.timestamp,
        sample.duration,
      ),
      meta,
    );
  }
  flush() {}
  close() {}
}
registerEncoder(StampEncoder);

function put(editor, blue) {
  const known = editor.document.project.sources.length > 0;
  const span = { start: 0, end: 40000 };
  const result = editor.dispatch({
    type: "transaction",
    commands: [
      {
        type: "asset.put",
        asset: { id: "s", kind: "generated", name: "S", contentRevision: 0 },
        source: {
          id: "s",
          kind: "generated",
          generator: {
            type: "fill",
            paint: {
              type: "solid",
              color: { red: 0, green: 0, blue, alpha: 1 },
            },
          },
        },
      },
      ...(known
        ? []
        : [
            {
              type: "track.add",
              track: { id: "t", kind: "video", name: "T", clips: [] },
            },
            {
              type: "clip.insert",
              trackId: "t",
              clip: {
                id: "c",
                source_id: "s",
                timeline_range: span,
                source_range: span,
                time_map: { type: "forward" },
              },
            },
          ]),
    ],
  });
  assert.ok(result.ok, result.error?.message);
}

function session() {
  const reported = [];
  const editor = createEditor({
    document: createEmptyDocument({ width: 64, height: 36 }),
  });
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    renderer: "cpu",
    runtimeAssets: { wasmUrl: WASM_URL },
    onError: (error) => reported.push(error),
  });
  return { editor, bridge, reported };
}
const codes = (reported) => reported.map((error) => error?.code);
const settle = () => new Promise((resolve) => setTimeout(resolve, 60));
const until = async (reached) => {
  for (let waits = 0; !reached(); waits += 1) {
    assert.ok(waits < 1_000, `not reached: ${reached}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
};

async function preview() {
  crashing(0);
  const opened = session();
  put(opened.editor, 0.1);
  await opened.bridge.bindPreview(new Canvas());
  assert.equal(await opened.bridge.seek(0), true);
  assert.deepEqual(opened.reported, []);
  return {
    ...opened,
    async close() {
      crashing(0);
      await opened.bridge.dispose();
      opened.editor.dispose();
    },
  };
}

test(
  "a preview whose engine crashed once draws the frame on a new engine",
  { skip },
  async () => {
    const { bridge, reported, close } = await preview();
    crashing(1);
    assert.equal(await bridge.seek(4000), true);
    assert.equal(crash.times, 0);
    assert.equal(await bridge.seek(8000), true);
    assert.deepEqual(codes(reported), []);
    await close();
  },
);

test(
  "a preview whose engine crashed while it played plays on",
  { skip },
  async () => {
    const { bridge, reported, close } = await preview();
    await bridge.play(1, { loop: true });
    crashing(1);
    await until(() => crash.times === 0 && bridge.playing);
    assert.deepEqual(codes(reported), []);
    await close();
  },
);

for (const [where, frame] of [
  ["when it is drawn", 0],
  ["when it is loaded", "load"],
])
  test(
    `a project that crashes the engine ${where} is reported once, and the next project draws`,
    { skip },
    async () => {
      const { editor, bridge, reported, close } = await preview();
      crashing(Infinity, frame);
      put(editor, 0.2);
      await until(() => reported.length > 0);
      assert.deepEqual(codes(reported), ["preview_crashed"]);
      assert.equal(await bridge.seek(4000), false);
      await bridge.play();
      assert.equal(bridge.playing, false);
      assert.deepEqual(codes(reported), ["preview_crashed"]);
      crashing(0);
      assert.equal(await bridge.seek(4000), false);
      put(editor, 0.3);
      await settle();
      assert.equal(await bridge.seek(8000), true);
      assert.deepEqual(codes(reported), ["preview_crashed"]);
      await close();
    },
  );

test(
  "a preview whose engine crashed is made again by the next binding, and its bridge ends",
  { skip },
  async () => {
    const { bridge, reported, close } = await preview();
    crashing(Infinity);
    await assert.rejects(bridge.seek(4000), { code: "preview_crashed" });
    crashing(0);
    await bridge.bindPreview(new Canvas());
    assert.equal(await bridge.seek(4000), true);
    assert.deepEqual(codes(reported), []);
    await close();
  },
);

const CRASHING_FRAME = 5;
async function exported() {
  const { editor, bridge } = session();
  put(editor, 0.1);
  await bridge.conform("export_original");
  const { log } = console;
  console.log = () => {};
  try {
    const job = bridge.startExport({ output: { kind: "memory" } });
    await job.result.catch(() => {});
    return job;
  } finally {
    console.log = log;
    await bridge.dispose();
    editor.dispose();
  }
}

test(
  "an export whose engine crashes is tried twice and names the frame and the crash",
  { skip },
  async () => {
    crashing(0);
    const draws = await exported();
    assert.deepEqual([draws.failure, draws.attempts.length], [undefined, 1]);
    crashing(Infinity, CRASHING_FRAME);
    const { failure, attempts } = await exported();
    assert.deepEqual(
      [failure.code, failure.frameIndex, attempts.length],
      ["DEFECT", CRASHING_FRAME, 2],
    );
    crashing(0);
    const next = await exported();
    assert.deepEqual([next.failure, next.attempts.length], [undefined, 1]);
  },
);
