// A raster provider (OpenEXR, animated GIF, WebP or APNG) answers at its own size whatever it is
// asked to fit.
import test from "node:test";
import assert from "node:assert/strict";

const drawn = [];
globalThis.ImageData = class {
  constructor(data, width, height) {
    Object.assign(this, { data, width, height });
  }
};
globalThis.OffscreenCanvas = class {
  constructor(width, height) {
    Object.assign(this, { width, height });
  }
  getContext() {
    return {
      putImageData: (image) => drawn.push(image),
    };
  }
  async convertToBlob() {
    return new Blob([new Uint8Array(this.width * this.height)]);
  }
};
globalThis.FileReader = class {
  readAsDataURL(blob) {
    queueMicrotask(() => {
      this.result = `data:image/png;size=${blob.size}`;
      this.onload();
    });
  }
};

const { exrFirstFrame, readProviderSource, thumbnailOf } =
  await import("../dist/browser/runtime/extension-import.js");

/** A half float's bits for `value` in [0, 1]: exact for 0, 0.5 and 1. */
const half = (value) => ({ 0: 0, 0.5: 0x3800, 1: 0x3c00 })[value];

function frame(width, height, precision) {
  const linear = precision === "linear_f16";
  const pixels = linear
    ? new Uint16Array(width * height * 4)
    : new Uint8Array(width * height * 4);
  const one = linear ? half(1) : 255;
  for (let y = 0; y < height; y += 1)
    for (let x = 0; x < width; x += 1) {
      const at = (y * width + x) * 4;
      pixels[at + (x < width / 2 ? 0 : 2)] = one;
      pixels[at + 3] = one;
    }
  return { width, height, precision, pixels };
}

test("a raster provider's thumbnail is sampled down to 160 pixels wide before it is converted", async () => {
  for (const precision of ["rgba8", "linear_f16"]) {
    drawn.length = 0;
    const thumbnail = await thumbnailOf(frame(4096, 2160, precision));
    assert.deepEqual(
      [thumbnail.width, thumbnail.height],
      [160, 84],
      `${precision}: the thumbnail's size`,
    );
    assert.deepEqual([drawn[0].width, drawn[0].height], [160, 84]);
    assert.equal(drawn[0].data.length, 160 * 84 * 4);
    const pixel = (x, y) => [
      ...drawn[0].data.subarray((y * 160 + x) * 4, (y * 160 + x) * 4 + 4),
    ];
    assert.deepEqual(pixel(10, 40), [255, 0, 0, 255], precision);
    assert.deepEqual(pixel(150, 40), [0, 0, 255, 255], precision);
    assert.match(thumbnail.dataUrl, new RegExp(`size=${160 * 84}$`));
  }
});

test("a frame smaller than a thumbnail keeps its size", async () => {
  drawn.length = 0;
  const thumbnail = await thumbnailOf(frame(64, 36, "rgba8"));
  assert.deepEqual([thumbnail.width, thumbnail.height], [64, 36]);
  assert.deepEqual([drawn[0].width, drawn[0].height], [64, 36]);
});

function providerOf(width, height, { raster = false } = {}) {
  const fits = [];
  const source = {
    report: { width, height },
    render(_time, fit) {
      fits.push([fit.width, fit.height]);
      return raster
        ? frame(width, height, "rgba8")
        : frame(fit.width, fit.height, "rgba8");
    },
    release() {},
  };
  return {
    fits,
    extensions: { prepare: async () => {}, open: () => source },
  };
}

test("a vector source is rendered at its thumbnail's size, in its own shape and never enlarged", async () => {
  const thumbnail = async (width, height, option) => {
    const { extensions, fits } = providerOf(width, height);
    const read = await readProviderSource(
      extensions,
      { format: "svg" },
      undefined,
      { thumbnail: option },
    );
    assert.deepEqual(
      [[read.thumbnail.width, read.thumbnail.height]],
      fits,
      "the frame is not scaled again",
    );
    return fits[0];
  };
  assert.deepEqual(await thumbnail(1280, 720), [160, 90]);
  assert.deepEqual(await thumbnail(1280, 720, { width: 320 }), [320, 180]);
  assert.deepEqual(await thumbnail(720, 1280), [160, 284]);
  assert.deepEqual(await thumbnail(24, 24, { width: 320 }), [24, 24]);
});

test("a provider source without a thumbnail is opened and not rendered", async () => {
  const { extensions, fits } = providerOf(1280, 720);
  const read = await readProviderSource(
    extensions,
    { format: "svg" },
    undefined,
    { thumbnail: false },
  );
  assert.equal(read.thumbnail, null);
  assert.deepEqual(read.report, { width: 1280, height: 720 });
  assert.deepEqual(fits, []);
  const refusing = {
    prepare: async () => {},
    open() {
      throw new Error("not a document");
    },
  };
  await assert.rejects(
    readProviderSource(refusing, { format: "svg" }, undefined, {
      thumbnail: false,
    }),
    /not a document/,
  );
});

test("an OpenEXR first frame is sampled down to the width asked for", async () => {
  const { extensions } = providerOf(640, 360, { raster: true });
  const { thumbnail } = await exrFirstFrame(extensions, new Uint8Array(), {
    thumbnail: { width: 240 },
  });
  assert.deepEqual([thumbnail.width, thumbnail.height], [240, 135]);
  const none = providerOf(640, 360, { raster: true });
  const read = await exrFirstFrame(none.extensions, new Uint8Array(), {
    thumbnail: false,
  });
  assert.equal(read.thumbnail, null);
  assert.deepEqual(read.report, { width: 640, height: 360 });
  assert.deepEqual(none.fits, []);
});
