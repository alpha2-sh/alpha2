import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { VideoSample } from "mediabunny";
import { colorConversion } from "../dist/browser/runtime/proxy-frames.js";
import { testUnless, wasmDirectory, wasmSkip } from "./support/wasm.mjs";

const skip = wasmSkip(import.meta.url);
const test = testUnless(skip);
const wasm = skip ? null : await import("alpha2/wasm");
wasm?.initSync({
  module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
});
const engine = async () => wasm;

class Frame {
  #pixels;
  constructor(pixels, { format, codedWidth, codedHeight, colorSpace }) {
    this.format = format === "RGBX" ? "BGRX" : format;
    this.codedWidth = this.displayWidth = codedWidth;
    this.codedHeight = this.displayHeight = codedHeight;
    this.colorSpace = colorSpace;
    this.#pixels = Uint8Array.from(pixels, (value, at) => {
      if (format !== "RGBX") return value;
      return at % 4 === 3 ? 255 : pixels[at + 2 - 2 * (at % 4)];
    });
  }
  allocationSize() {
    return this.#pixels.length;
  }
  async copyTo(into) {
    into.set(this.#pixels);
  }
  close() {}
}
globalThis.VideoFrame ??= Frame;

const BT709 = [0.2126, 0.7152, 0.0722];
const BT601 = [0.299, 0.587, 0.114];

function yuv([red, green, blue], [kr, kg, kb] = BT709) {
  const luma = kr * red + kg * green + kb * blue;
  return [
    16 + (219 / 255) * luma,
    128 + ((224 / 255) * (blue - luma)) / (2 * (1 - kb)),
    128 + ((224 / 255) * (red - luma)) / (2 * (1 - kr)),
  ];
}

function rgbOf([y, u, v], [kr, kg, kb] = BT709) {
  const luma = ((y - 16) * 255) / 219;
  const red = luma + (((v - 128) * 255) / 224) * 2 * (1 - kr);
  const blue = luma + (((u - 128) * 255) / 224) * 2 * (1 - kb);
  return [red, (luma - kr * red - kb * blue) / kg, blue];
}

function planesOf(data, width, height) {
  const sizes = [
    [width, height],
    [Math.ceil(width / 2), Math.ceil(height / 2)],
    [Math.ceil(width / 2), Math.ceil(height / 2)],
  ];
  let from = 0;
  const planes = sizes.map(([columns, rows]) =>
    Array.from({ length: rows }, () => {
      from += columns;
      return [...data.subarray(from - columns, from)];
    }),
  );
  assert.equal(from, data.length);
  return planes;
}

const browser =
  (matrix, blue = 1) =>
  async (rgb, width, height, convert = async (sample) => sample) => {
    const given = new VideoSample(rgb, {
      format: "RGBX",
      codedWidth: width,
      codedHeight: height,
      timestamp: 1,
      duration: 2,
    });
    const taken = await convert(given);
    const shown = (codes) =>
      rgbOf([codes[0], 128 + (codes[1] - 128) * blue, codes[2]]);
    if (taken === given) {
      for (let at = 0; at < rgb.length; at += 4)
        rgb.set(
          shown(yuv([...rgb.subarray(at, at + 3)], matrix).map(Math.round)),
          at,
        );
      return rgb;
    }
    assert.equal(taken.format, "I420");
    assert.deepEqual([taken.timestamp, taken.duration], [1, 2]);
    const { primaries, transfer, matrix: says, fullRange } = taken.colorSpace;
    assert.deepEqual(
      [primaries, transfer, says, fullRange],
      ["bt709", "bt709", "bt709", false],
    );
    const data = new Uint8Array(taken.allocationSize());
    await taken.copyTo(data);
    const [y, u, v] = planesOf(data, width, height);
    for (let at = 0; at < rgb.length; at += 4) {
      const column = (at / 4) % width;
      const row = Math.floor(at / 4 / width);
      rgb.set(
        shown([
          y[row][column],
          u[row >> 1][column >> 1],
          v[row >> 1][column >> 1],
        ]),
        at,
      );
    }
    return rgb;
  };

test("a browser that converts with BT.601 gets its pictures converted, one with BT.709, that fails or without an engine does not", async () => {
  assert.equal(await colorConversion(engine, browser(BT709)), null);
  assert.equal(
    await colorConversion(engine, async () => {
      throw new Error("no encoder");
    }),
    null,
  );
  assert.equal(
    await colorConversion(async () => {
      throw new Error("no engine");
    }, browser(BT601)),
    null,
  );
  for (const blue of [1, 0.95]) {
    const convert = await colorConversion(engine, browser(BT601, blue));
    for (const color of [
      [200, 90, 60],
      [60, 90, 200],
      [90, 160, 30],
    ]) {
      const shown = await browser(BT601, blue)(
        Uint8ClampedArray.from({ length: 64 }, (_, at) => color[at & 3] ?? 255),
        4,
        4,
        convert,
      );
      for (const [channel, value] of color.entries())
        assert.ok(
          Math.abs(shown[channel] - value) <= 2,
          `${[...shown.subarray(0, 3)]}, not ${color}`,
        );
    }
  }
});

test("a picture that is no RGB is encoded as it is", async () => {
  const convert = await colorConversion(engine, browser(BT601));
  const decoded = new VideoSample(new Uint8Array(24), {
    format: "I420",
    codedWidth: 4,
    codedHeight: 4,
    timestamp: 0,
  });
  assert.equal(await convert(decoded), decoded);
});
