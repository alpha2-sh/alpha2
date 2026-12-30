import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { createEditor } from "../../dist/index.js";
import { wasmDirectory, wasmSkip } from "./wasm.mjs";

const WASM_URL = "https://example.test/alpha2_wasm_bg.wasm";

export class Canvas {
  pixels = null;

  constructor(width = 64, height = 36) {
    Object.assign(this, { width, height });
  }
  getContext(kind) {
    if (kind === "2d")
      return {
        canvas: this,
        putImageData: ({ data }) => (this.pixels = Buffer.from(data)),
        clearRect() {},
        drawImage: ({ pixels }) => (this.pixels = pixels),
      };
    if (kind === "bitmaprenderer")
      return {
        transferFromImageBitmap: ({ pixels }) => (this.pixels = pixels),
      };
    return null;
  }
}

globalThis.OffscreenCanvas = Canvas;
globalThis.VideoFrame ??= class VideoFrame {};
globalThis.requestAnimationFrame = (step) =>
  setTimeout(() => step(performance.now()), 1);
globalThis.cancelAnimationFrame = clearTimeout;
globalThis.ImageData ??= class ImageData {
  constructor(data, width, height) {
    Object.assign(this, { data, width, height });
  }
};
globalThis.createImageBitmap = async ({ pixels }) => ({ pixels, close() {} });
globalThis.fetch = async (url) => {
  assert.equal(String(url), WASM_URL);
  return new Response(
    readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
    { headers: { "content-type": "application/wasm" } },
  );
};

export async function cpuPreview(document) {
  const { createBrowserBridge } = await import("../../dist/browser/index.js");
  const reported = [];
  const editor = createEditor({ document });
  const canvas = new Canvas();
  const bridge = createBrowserBridge({
    editor,
    audio: false,
    renderer: "cpu",
    runtimeAssets: { wasmUrl: WASM_URL },
    onError: (error) => reported.push(error),
  });
  await bridge.bindPreview(canvas);
  assert.equal(await bridge.seek(0), true);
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
