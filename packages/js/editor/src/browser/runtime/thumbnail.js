import { MAX_CANVAS_DIMENSION } from "alpha2/project";
import { EditorError } from "../../core/document.js";

/** The most pixels a thumbnail is wide unless the import says otherwise. */
export const DEFAULT_THUMBNAIL_WIDTH = 160;

/**
 * The most pixels wide the thumbnail an import's `thumbnail` option asks for may be; `null` for
 * none. Throws `EditorError` `invalid_thumbnail` for anything that is not a `ThumbnailOption`.
 * @param {unknown} [option]
 * @returns {number | null}
 */
export function resolveThumbnailWidth(option) {
  if (option === undefined || option === true) return DEFAULT_THUMBNAIL_WIDTH;
  if (option === false) return null;
  const width =
    typeof option === "object" && option !== null && "width" in option
      ? option.width
      : undefined;
  if (
    typeof width === "number" &&
    Number.isInteger(width) &&
    width >= 1 &&
    width <= MAX_CANVAS_DIMENSION
  )
    return width;
  throw new EditorError(
    "invalid_thumbnail",
    `thumbnail must be true, false or { width } with a whole width from 1 to ${MAX_CANVAS_DIMENSION}`,
    "import",
  );
}

/**
 * The size of a `width` x `height` picture's thumbnail at most `maxWidth` wide, never enlarged.
 * @param {number} width
 * @param {number} height
 * @param {number} maxWidth
 * @returns {{ width: number, height: number }}
 */
export function thumbnailSize(width, height, maxWidth) {
  const shown = { width: Math.max(1, width), height: Math.max(1, height) };
  const scaled = Math.min(maxWidth, shown.width);
  return {
    width: scaled,
    height: Math.max(
      1,
      Math.min(shown.height, Math.round((scaled * shown.height) / shown.width)),
    ),
  };
}
