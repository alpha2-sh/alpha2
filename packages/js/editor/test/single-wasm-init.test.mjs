import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";

import { createEditor } from "../dist/index.js";
import { wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const corpus = new URL("../../../../tests/corpus/", import.meta.url);

class Stub2dContext {
  constructor(canvas) {
    this.canvas = canvas;
  }
  putImageData() {}
  clearRect() {}
  fillRect() {}
}

class StubCanvas {
  constructor(width = 64, height = 36) {
    this.width = width;
    this.height = height;
    this.clientWidth = width;
    this.clientHeight = height;
    this.#ctx = new Stub2dContext(this);
  }
  #ctx;
  getContext(kind) {
    return kind === "2d" ? this.#ctx : null;
  }
  addEventListener() {}
  removeEventListener() {}
}

test(
  "an import overlapping bindPreview instantiates the engine wasm once at the configured URL",
  { skip },
  async () => {
    const wasmBytes = await readFile(
      join(wasmDirectory, "alpha2_wasm_bg.wasm"),
    );
    const audioBytes = await readFile(
      new URL("audio-only-aac-priming.m4a", corpus),
    );
    const customUrl = "https://cdn.example.test/assets/alpha2_wasm_bg.wasm";

    const origFetch = globalThis.fetch;
    const origInstantiate = WebAssembly.instantiate;
    const origInstantiateStreaming = WebAssembly.instantiateStreaming;
    const origVideoFrame = globalThis.VideoFrame;
    const origOffscreenCanvas = globalThis.OffscreenCanvas;
    const origImageData = globalThis.ImageData;
    const origDocument = globalThis.document;

    let releaseFetch;
    const fetchGate = new Promise((resolve) => {
      releaseFetch = resolve;
    });
    let fetchStarted;
    const firstFetchStarted = new Promise((resolve) => {
      fetchStarted = resolve;
    });
    const fetchedUrls = [];
    let instantiations = 0;

    globalThis.fetch = async (input) => {
      const url = typeof input === "string" ? input : String(input);
      fetchedUrls.push(url);
      fetchStarted();
      await fetchGate;
      if (url !== customUrl)
        throw new Error(`unexpected wasm fetch URL: ${url}`);
      return new Response(wasmBytes, {
        status: 200,
        headers: { "content-type": "application/wasm" },
      });
    };
    WebAssembly.instantiate = (...args) => {
      instantiations += 1;
      return origInstantiate.apply(WebAssembly, args);
    };
    if (origInstantiateStreaming) {
      WebAssembly.instantiateStreaming = (...args) => {
        instantiations += 1;
        return origInstantiateStreaming.apply(WebAssembly, args);
      };
    }
    globalThis.VideoFrame = class {};
    globalThis.OffscreenCanvas = StubCanvas;
    globalThis.ImageData = class {
      constructor(data, width, height) {
        this.data = data;
        this.width = width;
        this.height = height;
      }
    };
    globalThis.document = {
      hidden: false,
      addEventListener() {},
      removeEventListener() {},
      createElement: () => new StubCanvas(),
    };

    try {
      const { createBrowserBridge } = await import("../dist/browser/index.js");
      const editor = createEditor();
      const bridge = createBrowserBridge({
        editor,
        audio: false,
        renderer: "cpu",
        runtimeAssets: { wasmUrl: customUrl },
      });
      const canvas = new StubCanvas();
      const audioFile = new File([audioBytes], "voice.m4a", {
        type: "audio/mp4",
      });

      const bindingPreview = bridge.bindPreview(canvas);
      const importing = bridge.importFiles([audioFile]);

      await firstFetchStarted;
      await new Promise((resolve) => setTimeout(resolve, 25));
      releaseFetch();

      const [preview, imported] = await Promise.all([
        bindingPreview,
        importing,
      ]);

      assert.deepEqual(fetchedUrls, [customUrl]);
      assert.equal(instantiations, 1);
      assert.equal(imported.assetIds.length, 1);
      assert.equal(editor.document.assets[imported.assetIds[0]]?.kind, "audio");

      await preview.dispose();
      await bridge.dispose();
      editor.dispose();
    } finally {
      globalThis.fetch = origFetch;
      WebAssembly.instantiate = origInstantiate;
      if (origInstantiateStreaming)
        WebAssembly.instantiateStreaming = origInstantiateStreaming;
      if (origVideoFrame === undefined) delete globalThis.VideoFrame;
      else globalThis.VideoFrame = origVideoFrame;
      if (origOffscreenCanvas === undefined) delete globalThis.OffscreenCanvas;
      else globalThis.OffscreenCanvas = origOffscreenCanvas;
      if (origImageData === undefined) delete globalThis.ImageData;
      else globalThis.ImageData = origImageData;
      if (origDocument === undefined) delete globalThis.document;
      else globalThis.document = origDocument;
    }
  },
);
