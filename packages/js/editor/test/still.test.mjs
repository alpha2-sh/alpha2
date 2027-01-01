import assert from "node:assert/strict";

import { readFile } from "node:fs/promises";
import { join } from "node:path";

import { testUnless, wasmDirectory, wasmSkip } from "./support/wasm.mjs";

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
      setTransform(...matrix) {
        canvas.matrix = matrix;
      },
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
  transferToImageBitmap() {
    const bitmap = new FakeBitmap(this.width, this.height);
    return Object.assign(bitmap, { matrix: this.matrix });
  }
}

let turnsPictures = false;

const bytesOf = (...parts) =>
  Buffer.concat(parts.map((part) => Buffer.from(part)));
const uint32 = (value, little) => {
  const bytes = Buffer.alloc(4);
  if (little) bytes.writeUInt32LE(value);
  else bytes.writeUInt32BE(value);
  return bytes;
};
const pngOf = (...chunks) =>
  bytesOf(
    [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
    ...chunks.map(([kind, data]) =>
      bytesOf(uint32(data.length), kind, data, [0, 0, 0, 0]),
    ),
  );
const webpOf = (...chunks) => {
  const body = bytesOf(
    "WEBP",
    ...chunks.map(([kind, data]) =>
      bytesOf(
        kind,
        uint32(data.length, true),
        data,
        data.length % 2 === 1 ? [0] : [],
      ),
    ),
  );
  return bytesOf("RIFF", uint32(body.length, true), body);
};
const exifOf = (orientation, prefix) =>
  bytesOf(
    prefix,
    "II*\0",
    [8, 0, 0, 0, 1, 0],
    [0x12, 1, 3, 0, 1, 0, 0, 0],
    [orientation, 0, 0, 0, 0, 0, 0, 0],
  );

globalThis.OffscreenCanvas = FakeCanvas;
globalThis.createImageBitmap = async (file, options) => {
  decoded.push(options);
  const text = await file.text();
  const [width, height] = text
    .match(/(\d+)x(\d+)/)
    .slice(1)
    .map(Number);
  return turnsPictures && /eXIf|EXIF/.test(text)
    ? new FakeBitmap(height, width, options)
    : new FakeBitmap(width, height, options);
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
const { loadEngineWasm } = await import("../dist/browser/runtime/wasm.js");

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

test("a PNG or WebP stands as its Exif says, whether the browser turns it or not", async () => {
  const wasm = await readFile(join(wasmDirectory, "alpha2_wasm_bg.wasm"));
  await loadEngineWasm(await WebAssembly.compile(wasm));
  const library = new AssetLibrary();
  const size = ["size", Buffer.from("400x200")];
  const pictures = {
    png: (exif) => pngOf(["eXIf", exif], size, ["IEND", []]),
    webp: (exif) => webpOf(size, ["EXIF", exif], ["tail", [1]]),
  };
  for (const [type, pictureOf] of Object.entries(pictures))
    for (const prefix of ["", "Exif\0\0"])
      for (turnsPictures of [false, true]) {
        const label = `${type} ${JSON.stringify(prefix)} ${turnsPictures}`;
        const imported = async (exif) => {
          const name = `photo.${type}`;
          const file = new File([pictureOf(exif)], name, {
            type: `image/${type}`,
          });
          const asset = await library.importFile(file);
          const { thumbnail, width, height } = asset;
          const shown = [width, height, thumbnail.width, thumbnail.height];
          return { asset, shown };
        };
        const turned = await imported(exifOf(6, prefix));
        assert.deepEqual(turned.shown, [200, 400, 160, 320], label);
        const pixels = new SourcePixels(library);
        pixels.setOutputSize(1920, 1080);
        const raster = await pixels.pixelsFor(turned.asset, 0);
        assert.deepEqual([raster.width, raster.height], [200, 400], label);
        for (const exif of [exifOf(1, prefix), exifOf(3, prefix), [1, 2, 3]])
          assert.deepEqual(
            (await imported(exif)).shown,
            [400, 200, 160, 80],
            label,
          );
      }
  turnsPictures = false;
  library.dispose();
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
