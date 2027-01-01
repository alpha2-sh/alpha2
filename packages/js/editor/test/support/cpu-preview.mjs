import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { createEditor } from "../../dist/index.js";
import { wasmDirectory, wasmSkip } from "./wasm.mjs";

export const WASM_URL = "https://example.test/alpha2_wasm_bg.wasm";

class Bitmap {
  constructor(pixels) {
    this.pixels = pixels;
  }
  close() {}
}

export class Canvas extends EventTarget {
  static all = new Set();
  static lost = false;
  pixels = null;
  kind = null;
  copies = 0;

  static loseGpuProcess() {
    Canvas.lost = true;
    for (const canvas of Canvas.all) canvas.pixels = null;
  }
  static restoreContexts() {
    Canvas.lost = false;
    for (const canvas of Canvas.all)
      if (canvas.kind === "2d")
        canvas.dispatchEvent(new Event("contextrestored"));
  }

  constructor(width = 64, height = 36) {
    super();
    Object.assign(this, { width, height });
    Canvas.all.add(this);
  }
  getContext(kind) {
    this.kind ??= kind;
    if (kind !== this.kind) return null;
    const draw = (pixels) => {
      if (!Canvas.lost) this.pixels = pixels;
    };
    if (kind === "2d")
      return {
        canvas: this,
        isContextLost: () => Canvas.lost,
        putImageData: ({ data }) => draw(Buffer.from(data)),
        clearRect() {},
        fillRect() {},
        drawImage: ({ pixels }) => draw(pixels),
      };
    if (kind === "bitmaprenderer")
      return {
        transferFromImageBitmap: ({ pixels }) => {
          this.copies += 1;
          this.pixels = pixels;
        },
      };
    return null;
  }
  transferToImageBitmap() {
    const bitmap = new Bitmap(this.pixels);
    this.pixels = null;
    return bitmap;
  }
}

globalThis.OffscreenCanvas = Canvas;
globalThis.VideoFrame ??= class VideoFrame {};
globalThis.Worker ??= class Worker {};
globalThis.requestAnimationFrame = (step) =>
  setTimeout(() => step(performance.now()), 1);
globalThis.cancelAnimationFrame = clearTimeout;
globalThis.ImageData ??= class ImageData {
  constructor(data, width, height) {
    Object.assign(this, { data, width, height });
  }
};
globalThis.createImageBitmap = async ({ pixels }) => new Bitmap(pixels);
globalThis.fetch = async (url) => {
  assert.equal(String(url), WASM_URL);
  return new Response(
    readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    { headers: { "content-type": "application/wasm" } },
  );
};

const posted = (message, receive) => {
  const { bitmap } = message.value ?? {};
  const data = structuredClone(
    bitmap
      ? { ...message, value: { ...message.value, bitmap: null } }
      : message,
  );
  if (bitmap) data.value.bitmap = bitmap;
  setTimeout(() => receive()?.({ data }), 0);
};

export async function inProcessWorker(requests = []) {
  const { installEditorWorker } = await import("../../dist/browser/worker.js");
  return () => {
    const scope = {
      postMessage: (message) => posted(message, () => worker.onmessage),
    };
    const worker = {
      postMessage(message) {
        requests.push(message);
        posted(message, () => scope.onmessage);
      },
      terminate: () => void installed.dispose(),
    };
    const installed = installEditorWorker(scope);
    return worker;
  };
}

export async function cpuPreview(document, { requests } = {}) {
  const { createBrowserBridge } = await import("../../dist/browser/index.js");
  const reported = [];
  const editor = createEditor({ document });
  const canvas = new Canvas();
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    renderer: "cpu",
    runtimeAssets: {
      wasmUrl: WASM_URL,
      ...(requests ? { workerFactory: await inProcessWorker(requests) } : {}),
    },
    onError: (error) => reported.push(error),
  });
  await bridge.bindPreview(canvas);
  assert.equal(await bridge.seek(0), true);
  assert.equal(bridge.previewBackend, requests ? "worker" : "main-thread");
  return {
    editor,
    bridge,
    canvas,
    reported,
    async close() {
      await bridge.dispose();
      editor.dispose();
    },
  };
}

export const skip = wasmSkip(import.meta.url);
export const FRAME = 4_000;
export const constant = (value) => ({ mode: "constant", value });
export const range = (start, frames) => ({
  start: start * FRAME,
  end: (start + frames) * FRAME,
});
export const clip = (id, source_id, start, frames, more = {}) => ({
  id,
  source_id,
  timeline_range: range(start, frames),
  source_range: range(0, frames),
  time_map: { type: "forward" },
  ...more,
});
export const solid = (red) => ({
  type: "solid",
  color: { red, green: 0.2, blue: 0.3, alpha: 1 },
});
export const fill = (red) => ({ type: "fill", paint: solid(red) });
export const settings = {
  width: 64,
  height: 36,
  frame_rate: { num: 30, den: 1 },
  sample_rate: 48_000,
};
