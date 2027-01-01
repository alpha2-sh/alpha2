// Reads a still image by the same rules as native decoding, so preview and browser and native
// exports match: upright per Exif `Orientation`, in stored sRGB code values with no ICC conversion
// (the engine treats SDR input as sRGB and native decoding has no colour management), and at its
// own size.

import { blobOf, readingFile } from "./range-file.js";

/** The longest side the engine decodes, renders, or composes (`MAX_FRAME_DIMENSION`). */
export const MAX_STILL_DIMENSION = 16_384;
/** The largest area the engine decodes, renders, or composes (`MAX_FRAME_PIXELS`). */
const MAX_STILL_PIXELS = 67_108_864;
const NATIVE_EXIF_BYTES = 64 * 1024;

const UPRIGHT_TRANSFORMS = {
  2: (width) => [-1, 0, 0, 1, width, 0],
  3: (width, height) => [-1, 0, 0, -1, width, height],
  4: (_, height) => [1, 0, 0, -1, 0, height],
  5: () => [0, 1, 1, 0, 0, 0],
  6: (_, height) => [0, 1, -1, 0, height, 0],
  7: (width, height) => [0, -1, -1, 0, height, width],
  8: (width) => [0, -1, 1, 0, 0, width],
};

const isPng = (view) => view.getUint32(0) === 0x89504e47;
const isWebP = (view) =>
  view.getUint32(0) === 0x52494646 && view.getUint32(8) === 0x57454250;
const PNG_EXIF = 0x65584966;
const WEBP_EXIF = 0x45584946;

function exifChunk(bytes) {
  const view = new DataView(bytes.buffer);
  const png = isPng(view);
  let start = png ? 8 : 12;
  while (start + 8 <= bytes.length) {
    const length = view.getUint32(png ? start : start + 4, !png);
    const end = start + 8 + length;
    if (end > bytes.length) return null;
    if (
      view.getUint32(png ? start + 4 : start) === (png ? PNG_EXIF : WEBP_EXIF)
    )
      return { png, start, data: bytes.subarray(start + 8, end), end };
    start = end + (png ? 4 : length % 2);
  }
  return null;
}

// Chrome 158 and Firefox 162 turn no WebP by its Exif, and no PNG whose Exif starts "Exif\0\0".
async function withoutExif(blob, engine) {
  const head = new DataView(await blob.slice(0, 12).arrayBuffer());
  if (head.byteLength < 12 || !(isPng(head) || isWebP(head)))
    return { blob, orientation: 1 };
  const chunk = exifChunk(new Uint8Array(await blob.arrayBuffer()));
  if (!chunk) return { blob, orientation: 1 };
  const { png, start, data, end } = chunk;
  const { exifOrientation } = await engine();
  return {
    blob: new Blob(
      png
        ? [blob.slice(0, start), blob.slice(end + 4)]
        : [blob.slice(0, start), "SKIP", blob.slice(start + 4)],
      { type: blob.type },
    ),
    orientation: exifOrientation(data.subarray(0, NATIVE_EXIF_BYTES)),
  };
}

function turned(bitmap, orientation) {
  const matrix = UPRIGHT_TRANSFORMS[orientation];
  if (!matrix) return bitmap;
  const { width, height } = bitmap;
  const canvas =
    orientation < 5
      ? new OffscreenCanvas(width, height)
      : new OffscreenCanvas(height, width);
  const context = canvas.getContext("2d", {
    colorSpace: "srgb",
    willReadFrequently: true,
  });
  context.setTransform(...matrix(width, height));
  context.drawImage(bitmap, 0, 0);
  bitmap.close();
  return canvas.transferToImageBitmap();
}

/**
 * Decodes an image upright without colour management, rejecting one larger than the engine takes.
 * `engine` loads the wasm module, called only for a PNG or WebP with Exif metadata.
 * @param {Blob | import("../types.js").RangeFile} file
 * @param {() => Promise<import("./media-end.js").EngineWasm>} engine
 * @returns {Promise<ImageBitmap>}
 */
export async function decodeStill(file, engine) {
  const { bitmap, orientation } = await readingFile(file, async () => {
    const { blob, orientation } = await withoutExif(await blobOf(file), engine);
    return {
      orientation,
      bitmap: await createImageBitmap(blob, {
        imageOrientation: "from-image",
        colorSpaceConversion: "none",
      }),
    };
  });
  const { width, height } = bitmap;
  if (
    width > MAX_STILL_DIMENSION ||
    height > MAX_STILL_DIMENSION ||
    width * height > MAX_STILL_PIXELS
  ) {
    bitmap.close();
    throw new RangeError(
      `the picture is ${width}x${height}, larger than the ${MAX_STILL_DIMENSION} pixels a side or ${MAX_STILL_PIXELS} pixels alpha2 decodes`,
    );
  }
  return turned(bitmap, orientation);
}

/** A decoded still's pixels at its own size, in straight alpha, as a raster frame. */
export function stillRaster(bitmap) {
  const { width, height } = bitmap;
  const canvas = new OffscreenCanvas(width, height);
  const context = canvas.getContext("2d", {
    colorSpace: "srgb",
    willReadFrequently: true,
  });
  context.drawImage(bitmap, 0, 0);
  const { data } = context.getImageData(0, 0, width, height, {
    colorSpace: "srgb",
  });
  return {
    kind: "raster-frame",
    width,
    height,
    pixels: new Uint8Array(data.buffer, data.byteOffset, data.byteLength),
    alpha: "straight",
    physicalTimeMicroseconds: 0,
  };
}
