import assert from "node:assert/strict";

import { testUnless, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);

const decoded = [];

class FakeBitmap {
  constructor(width, height, options) {
    this.width = width;
    this.height = height;
    this.options = options;
  }
  close() {
    this.closed = true;
  }
}

class FakeCanvas {
  constructor(width, height) {
    this.width = width;
    this.height = height;
    this.draws = [];
  }
  getContext() {
    const canvas = this;
    return {
      drawImage(image, ...rect) {
        canvas.draws.push({ image, rect });
      },
      getImageData(x, y, width, height) {
        assert.deepEqual(canvas.draws.at(-1).rect, [0, 0]);
        return { data: new Uint8ClampedArray(width * height * 4).fill(9) };
      },
      clearRect() {},
    };
  }
}

globalThis.OffscreenCanvas = FakeCanvas;
globalThis.createImageBitmap = async (file, options) => {
  decoded.push(options);
  const [width, height] = (await file.text()).split("x").map(Number);
  return new FakeBitmap(width, height, options);
};
globalThis.document = {
  createElement: () => ({
    getContext: () => ({ drawImage() {} }),
    toDataURL: () => "data:",
  }),
};

const { AssetLibrary } = await import("../dist/browser/runtime/assets.js");
const { SourcePixels } = skip
  ? {}
  : await import("../dist/browser/runtime/sources.js");
const { EditorError } = await import("../dist/index.js");

const photo = (width, height) =>
  new File([`${width}x${height}`], "photo.jpg", { type: "image/jpeg" });

test("a still decodes upright and without colour management, at its own size", async () => {
  const library = new AssetLibrary();
  const asset = await library.importFile(photo(48, 64));
  assert.deepEqual(decoded.at(-1), {
    imageOrientation: "from-image",
    colorSpaceConversion: "none",
  });
  const pixels = new SourcePixels(library);
  pixels.setOutputSize(1920, 1080);
  const raster = await pixels.pixelsFor(asset, 0);
  assert.equal(raster.kind, "raster-frame");
  assert.deepEqual([raster.width, raster.height], [48, 64]);
  assert.equal(raster.alpha, "straight");
  assert.equal(raster.pixels.length, 48 * 64 * 4);
  pixels.setOutputSize(1280, 720);
  assert.equal(await pixels.pixelsFor(asset, 0), raster);
});

test("a still larger than the engine decodes is refused at import, as natively", async () => {
  const library = new AssetLibrary();
  for (const [width, height] of [
    [16_385, 2],
    [8_193, 8_192],
  ]) {
    await assert.rejects(library.importFile(photo(width, height)), {
      code: "unreadable_media",
    });
  }
});

test("a still's thumbnail is at most 160 pixels wide or the width asked for, and never enlarged", async () => {
  const library = new AssetLibrary();
  const size = async (width, height, thumbnail) => {
    const asset = await library.importFile(photo(width, height), { thumbnail });
    return asset.thumbnail && [asset.thumbnail.width, asset.thumbnail.height];
  };
  assert.deepEqual(await size(48, 64), [48, 64]);
  assert.deepEqual(await size(48, 64, { width: 320 }), [48, 64]);
  assert.deepEqual(await size(4000, 2000), [160, 80]);
  assert.deepEqual(await size(4000, 2000, true), [160, 80]);
  assert.deepEqual(await size(4000, 2000, { width: 320 }), [320, 160]);
  assert.deepEqual(await size(4000, 1), [160, 1]);
  assert.equal(await size(4000, 2000, false), null);
  library.dispose();
});

test("a thumbnail option of another form is refused before the file is read", async () => {
  const library = new AssetLibrary();
  const before = decoded.length;
  for (const thumbnail of [
    { width: 0 },
    { width: -1 },
    { width: 1.5 },
    { width: Number.NaN },
    { width: 20_000 },
    { width: "160" },
    {},
    null,
    "160",
    160,
  ])
    await assert.rejects(
      library.importFile(photo(48, 64), { thumbnail }),
      (error) =>
        error instanceof EditorError && error.code === "invalid_thumbnail",
      JSON.stringify(thumbnail),
    );
  assert.equal(decoded.length, before);
  library.dispose();
});
