/** Generic texture metadata shared with image and video host inputs. */
export interface HostTextureDescriptor {
  /** Positive version identifying these pixels; a new version means new content. */
  readonly contentVersion: bigint;
  readonly width: number;
  readonly height: number;
  readonly premultiplication: "premultiplied" | "straight" | "opaque";
  readonly colorSpace: "srgb" | "linear-srgb";
}

/** Layout facts retained beside a generic host texture. */
export interface BrowserTextTexture {
  readonly texture: HostTextureDescriptor;
  /** The layout box's left edge in the texture; equal side margins hold overhanging ink. */
  readonly layoutX: number;
  /** The layout box's top edge in the texture, with the same margin below it. */
  readonly layoutY: number;
  readonly layoutWidth: number;
  readonly layoutHeight: number;
  /** Distance from the layout box's top to the first line's baseline. */
  readonly firstBaseline: number;
  readonly ascent: number;
  readonly descent: number;
  readonly lineCount: number;
  /** Tightly packed, premultiplied RGBA8 rows for renderer upload. */
  readonly rgba8: Uint8ClampedArray;
  /** The background boxes alone when `splitBackground` was set; `rgba8` then excludes them. */
  readonly background?: Uint8ClampedArray;
  /**
   * When a run names a `caster` past 0, one plane per caster up to the largest named, packed like
   * `rgba8`: the glyphs, strokes and decorations of that caster's runs alone (runs without one
   * are caster 0), no boxes, so a page can cast each plane's own shadows under `rgba8`.
   */
  readonly casters?: readonly Uint8ClampedArray[];
  /**
   * When the background bleeds, its boxes as `[left, top, right, bottom]` in texture pixels,
   * boxes that overlap once their bleeding edges run on merged into one. They are left out of
   * `rgba8` and `background`; the page draws them beneath, each bleeding edge run on to its
   * frame, with the background's look.
   */
  readonly bleed?: readonly (readonly [number, number, number, number])[];
}

/** Browser-owned text layout and raster style. */
export interface BrowserTextRequest {
  /** The text to draw, at most {@link MAX_TEXT_BYTES} as UTF-8; `\n` starts a new paragraph. */
  readonly text: string;
  /** Positive cache key; a cached version returns the cached texture unchanged. */
  readonly contentVersion: bigint;
  /** Font families in fallback order, at least one. CSS generic family names stay keywords. */
  readonly fontFamilies: readonly string[];
  /** Font size in pixels, above zero and at most {@link MAX_TEXT_DIMENSION}. */
  readonly fontSize: number;
  /** Wrap width in pixels, at most {@link MAX_TEXT_DIMENSION}; zero or absent disables wrapping. */
  readonly maxWidth?: number;
  /** Line height in font-size multiples (default 1.2), up to {@link MAX_TEXT_LINE_HEIGHT}. */
  readonly lineHeight?: number;
  /** Canvas `textAlign`; text runs left to right, so `start` is `left`. */
  readonly align?: CanvasTextAlign;
  /** A CSS color (default opaque white). */
  readonly color?: string;
  /**
   * Emoji drawing (default `color`). `monochrome` uses text presentation where one exists;
   * `replace` draws one U+FFFD per emoji grapheme, as the portable host does.
   */
  readonly emojiPolicy?: "color" | "monochrome" | "replace";
}

// Quoting these would turn them into literal family names.
const GENERIC_FAMILIES = new Set([
  "serif",
  "sans-serif",
  "monospace",
  "cursive",
  "fantasy",
  "system-ui",
  "ui-serif",
  "ui-sans-serif",
  "ui-monospace",
  "ui-rounded",
  "math",
  "emoji",
  "fangsong",
]);

function cssFontFamilies(families: readonly string[]): string {
  return families
    .map((name) => {
      const keyword = name.toLowerCase();
      if (GENERIC_FAMILIES.has(keyword)) return keyword;
      return `"${name.replace(/[\\"]/g, "\\$&").replace(/\n/g, "\\a ")}"`;
    })
    .join(", ");
}

const TEXT_ALIGNS = new Set(["start", "end", "left", "right", "center"]);

export interface WasmTextRasterizerHandle {
  addFont(family: string, bytes: Uint8Array, faceIndex: number): void;
  addFontFile(family: string, bytes: Uint8Array): void;
  rasterize(
    requestJson: string,
    contentVersion: bigint,
  ): {
    readonly descriptor: string;
    readonly casterCount?: number;
    readonly bleed?: Float32Array;
    takeBackground?(): Uint8Array;
    takeCaster?(index: number): Uint8Array;
    takePixels(): Uint8Array;
    free?(): void;
  };
  invalidate(contentVersion: bigint): void;
  clear(): void;
  readonly cacheSize: number;
  free?(): void;
}

export interface WasmTextBinding {
  readonly WasmTextRasterizer: new () => WasmTextRasterizerHandle;
}

/** A text layout and raster style for {@link WasmTextRasterizer}. */
export interface WasmTextRequest {
  /** The text; give it or `runs`, not both. */
  readonly text?: string;
  /**
   * The text as runs, joined in order, each drawn with its own values where set and the
   * request's elsewhere, as CSS inline boxes: a larger run makes its line taller and re-wraps.
   */
  readonly runs?: readonly WasmTextRun[];
  readonly contentVersion: bigint;
  /** Logical font size in pixels. */
  readonly fontSize: number;
  /** Layout width; zero or absent disables wrapping. */
  readonly maxWidth?: number;
  /** Line height in font-size multiples (default 1.2). */
  readonly lineHeight?: number;
  /**
   * CSS-style letter spacing in pixels (default 0), within -0.5 to 1 font sizes. None is added
   * after a line's last character or within cursive scripts.
   */
  readonly letterSpacing?: number;
  /**
   * Weight for face matching, 1 to 1000 (default 400), as CSS `font-weight`. Variable faces follow
   * their `wght` axis; a face is synthetically emboldened only under `synthesizeBold`.
   */
  readonly fontWeight?: number;
  /**
   * CSS `font-synthesis-weight: auto` (default false): at a weight of 600 or more, outlines of a
   * face that cannot reach 600 are emboldened by 1/48 em on each side. Advances stay as they are;
   * color and bitmap glyphs are drawn as they are.
   */
  readonly synthesizeBold?: boolean;
  /**
   * Outline growth on each side as a fraction of the font size, 0 to 0.1 (default 0), on top of a
   * synthetic bold. Advances stay as they are; color and bitmap glyphs are drawn as they are.
   */
  readonly embolden?: number;
  readonly align?: "start" | "center" | "end";
  /** A solid color or a gradient over the layout box; also fills color glyphs' text parts. */
  readonly fill: WasmTextColor | WasmTextGradient;
  /**
   * Emoji drawing (default `color`). `color` uses color glyphs (COLR, CBDT, sbix), `monochrome`
   * draws outlines in the fill, `replace` draws one U+FFFD per emoji grapheme.
   */
  readonly emojiPolicy?: "color" | "monochrome" | "replace";
  /** Outline bands, innermost first: at most 8. */
  readonly strokes?: readonly {
    readonly color: WasmTextColor;
    readonly width: number;
  }[];
  /**
   * A box behind each line, grown by `padding` pixels: one number for every side or
   * `[top, right, bottom, left]`. `radius` rounds its corners, capped at half its shorter side; a
   * `border` lies inside it, dashed by `dash` from the end of the top-left corner clockwise, and is
   * hidden where another line's box covers it. `extent` (default `line`) is `revealed` for a box
   * from the first to the last revealed cluster of each line, or `block` for one box over the
   * layout box. `offset` moves every box and not the glyphs; a padded box
   * smaller than `minSize` (width, height) grows evenly about its centre. Edges named in `bleed`
   * run on to the page's frame: the boxes are then left out of the raster and returned in
   * {@link BrowserTextTexture.bleed} (not with `extent` `revealed`). `follow` `units` cuts each
   * line's box where its clusters' drawn motion changes and moves, fades and reveals each piece
   * with them (`extent` `line`, or `block` with `animatorGrouping` `all`; no `bleed`).
   */
  readonly background?: WasmTextBox & {
    readonly extent?: "line" | "revealed" | "block";
    readonly offset?: readonly [number, number];
    readonly minSize?: readonly [number, number];
    readonly bleed?: {
      readonly left?: boolean;
      readonly right?: boolean;
      readonly top?: boolean;
      readonly bottom?: boolean;
    };
    readonly follow?: "layout" | "units";
  };
  /**
   * A box over the run being said, drawn over the background and under the glyphs: it starts as
   * the first step's run's first line fragment and moves toward each next step's by that step's
   * `progress` (`0..=1`); the last step's other fragments show whole. Steps name runs by index.
   */
  readonly highlight?: WasmTextBox & {
    readonly steps: readonly {
      readonly run: number;
      readonly progress: number;
    }[];
  };
  /**
   * Returns the boxes as their own plane ({@link BrowserTextTexture.background}) so the page can
   * draw a shadow between them and the glyphs.
   */
  readonly splitBackground?: boolean;
  /**
   * Cuts lines as CSS `line-clamp`: at most `maxLines`, as many as fit in `maxHeight` pixels
   * (absent or non-positive for none), at least one. A cut line ends with `ellipsis` (absent for
   * U+2026, `null` for nothing).
   */
  readonly clamp?: {
    readonly maxLines?: number;
    readonly maxHeight?: number;
    readonly ellipsis?: string | null;
  };
  /**
   * The most an animation widens an advance, 1 (the default) to 10: lines wrap at `maxWidth` over
   * it and align in `maxWidth`, so a line pushed that far apart still fits.
   */
  readonly advanceHeadroom?: number;
  /** The units whose clusters scale and turn about one pivot (default `character`). */
  readonly animatorGrouping?: "character" | "word" | "line" | "all";
  /**
   * Where in each group's box (its clusters' advances by their em boxes) the pivot lies, fractions
   * from its left and top (default `[0.5, 0.5]`).
   */
  readonly animatorPivot?: readonly [number, number];
  /**
   * Turns the font's optional ligatures off, as the engine does for a text whose animators count
   * characters.
   */
  readonly separateCharacters?: boolean;
  /**
   * Pixels of the picture the text is drawn on. Past 1920x1080 a text may take more work, up to
   * four times as much from 3840x2160 on.
   */
  readonly picturePixels?: number;
  /** One animation state applied to every cluster. Tracking never re-wraps lines. */
  readonly clusterState?: WasmClusterState;
  /** One animation state per cluster, in logical order. */
  readonly clusterStates?: readonly WasmClusterState[];
}

/**
 * A run of a {@link WasmTextRequest}. Sizes and spacing are pixels. Family, weight, style, size
 * and spacing shape the run apart; fill, strokes, background and decorations only paint it. A
 * face without italics is sheared when `fontStyle` asks for one. Decorations take the run's first
 * face's metrics; the background is the run's em box on each line.
 */
export interface WasmTextRun {
  readonly text: string;
  readonly fontFamily?: string;
  readonly fontWeight?: number;
  readonly synthesizeBold?: boolean;
  readonly fontStyle?: "normal" | "italic" | "oblique";
  readonly fontSize?: number;
  readonly letterSpacing?: number;
  readonly fill?: WasmTextColor | WasmTextGradient;
  readonly strokes?: readonly {
    readonly color: WasmTextColor;
    readonly width: number;
  }[];
  readonly backgroundColor?: WasmTextColor;
  /**
   * A box behind the run on each line over its advances and em box, padded, moved, rounded,
   * bordered and painted as the request's `background` (its `extent` is not read), over the
   * `backgroundColor` box. It moves nothing.
   */
  readonly background?: WasmTextBox & {
    readonly offset?: readonly [number, number];
    readonly minSize?: readonly [number, number];
  };
  /**
   * The caster plane ({@link BrowserTextTexture.casters}) that also takes the run's glyphs, 0 to
   * 4 (default 0).
   */
  readonly caster?: number;
  readonly underline?: boolean;
  readonly lineThrough?: boolean;
}

/**
 * Per-cluster animation; omitted fields are identity. Offset and tracking are pixels, rotation is
 * clockwise radians, opacity is `0..=1`. A color mix computes `color * keep + add` in premultiplied
 * linear light.
 */
export interface WasmClusterState {
  readonly offset?: readonly [number, number];
  readonly scale?: readonly [number, number];
  readonly rotation?: number;
  readonly opacity?: number;
  readonly fill?: WasmColorMix;
  readonly stroke?: WasmColorMix;
  /**
   * How far the strokes reach together: `keep` (`0..=1`) times their own reach plus `add` pixels,
   * each stroke scaled in proportion, at most the strokes' pixel limit.
   */
  readonly strokeWidth?: { readonly keep: number; readonly add: number };
  readonly tracking?: number;
  /**
   * How much the advance widens (default 1), up to 10: mapped about its group's pivot, a group's
   * advances push the groups after it along their line, which is re-aligned.
   */
  readonly advanceScale?: number;
  /**
   * Up to 16 straight edges that wipe the cluster's unit (its group's box, outset by the strokes)
   * in, their shares multiplied: each travels along the unit vector `direction`, shows `progress`
   * (`0..=1`) of the unit and is softened over `feather` pixels (default 0, a one-pixel step).
   */
  readonly reveals?: readonly {
    readonly direction: readonly [number, number];
    readonly progress: number;
    readonly feather?: number;
  }[];
}

/**
 * A text box's look; lengths in pixels. A gradient `color` paints each box with its positions in
 * that box's unit square; where boxes overlap, the one covering most of a pixel paints it.
 */
export interface WasmTextBox {
  readonly color: WasmTextColor | WasmTextGradient;
  readonly padding: number | readonly [number, number, number, number];
  readonly radius?: number;
  readonly border?: {
    readonly color: WasmTextColor;
    readonly width: number;
    /** At most 16 lengths, not all 0; an odd count repeats once more, as SVG. */
    readonly dash?: {
      readonly pattern: readonly number[];
      readonly offset?: number;
    };
  };
}

/** See {@link WasmClusterState}. */
export interface WasmColorMix {
  readonly keep: number;
  readonly add: readonly [number, number, number, number];
}

/** Straight (not premultiplied), sRGB-encoded RGBA, each in `0..=255`. */
export type WasmTextColor = readonly [number, number, number, number];

/**
 * A gradient over the layout box. Points are box fractions (`[0, 0]` top-left), the radius is a
 * fraction of the shorter side, the conic angle is radians clockwise from up. 2 to 16 stops with
 * straight sRGB colors in `0..=1`, interpolated in linear light.
 */
export type WasmTextGradient = (
  | {
      readonly type: "linear";
      readonly start: readonly [number, number];
      readonly end: readonly [number, number];
      readonly spread?: "pad" | "repeat" | "reflect";
    }
  | {
      readonly type: "radial";
      readonly center: readonly [number, number];
      readonly radius: number;
      readonly spread?: "pad" | "repeat" | "reflect";
    }
  | {
      readonly type: "conic";
      readonly center: readonly [number, number];
      readonly angle?: number;
    }
) & {
  readonly stops: readonly {
    readonly offset: number;
    readonly color: readonly [number, number, number, number];
  }[];
};

/**
 * The engine's portable text host (`alpha2-text`) in wasm. Given the same font bytes it draws text
 * identical to a native export, unlike {@link OffscreenTextRasterizer}. Fonts are caller-supplied
 * bytes in fallback order; system fonts are not reachable.
 */
export class WasmTextRasterizer {
  readonly #handle: WasmTextRasterizerHandle;

  constructor(binding: WasmTextBinding) {
    this.#handle = new binding.WasmTextRasterizer();
  }

  /** Appends an OpenType font to the fallback stack and drops every cached result. */
  addFont(
    family: string,
    bytes: ArrayBuffer | Uint8Array,
    faceIndex = 0,
  ): void {
    const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    this.#handle.addFont(family, view, faceIndex);
  }

  /**
   * Appends every face of a font file (each weight of a `.ttc`) to the fallback stack, as the
   * export host does, and drops every cached result.
   */
  addFontFile(family: string, bytes: ArrayBuffer | Uint8Array): void {
    const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    this.#handle.addFontFile(family, view);
  }

  /**
   * Shapes and rasterizes `request`, cached by content version (LRU, up to 64 MiB).
   *
   * @throws RangeError when `contentVersion` is not positive; the engine throws for an invalid
   *   style and for a text over {@link MAX_TEXT_DIMENSION} on a side.
   */
  rasterize(request: WasmTextRequest): BrowserTextTexture {
    const { contentVersion, ...style } = request;
    if (contentVersion <= 0n) {
      throw new RangeError("text content version must be positive");
    }
    const raster = this.#handle.rasterize(
      JSON.stringify(style),
      contentVersion,
    );
    let descriptor: WasmTextDescriptor;
    let pixels: Uint8Array;
    let background: Uint8Array | undefined;
    const casters: Uint8ClampedArray[] = [];
    const bleed: [number, number, number, number][] = [];
    try {
      descriptor = JSON.parse(raster.descriptor) as WasmTextDescriptor;
      const boxes = raster.bleed ?? new Float32Array(0);
      for (let at = 0; at + 4 <= boxes.length; at += 4) {
        bleed.push([boxes[at], boxes[at + 1], boxes[at + 2], boxes[at + 3]]);
      }
      background = raster.takeBackground?.();
      for (let index = 0; index < (raster.casterCount ?? 0); index += 1) {
        const plane = raster.takeCaster?.(index);
        if (plane !== undefined) {
          casters.push(
            new Uint8ClampedArray(
              plane.buffer,
              plane.byteOffset,
              plane.byteLength,
            ),
          );
        }
      }
      pixels = raster.takePixels();
    } finally {
      raster.free?.();
    }
    return {
      texture: {
        contentVersion,
        width: descriptor.width,
        height: descriptor.height,
        premultiplication: "premultiplied",
        colorSpace: "srgb",
      },
      layoutX: descriptor.layoutX,
      layoutY: descriptor.layoutY,
      layoutWidth: descriptor.layoutWidth,
      layoutHeight: descriptor.layoutHeight,
      firstBaseline: descriptor.firstBaseline,
      ascent: descriptor.ascent,
      descent: descriptor.descent,
      lineCount: descriptor.lineCount,
      rgba8: new Uint8ClampedArray(
        pixels.buffer,
        pixels.byteOffset,
        pixels.byteLength,
      ),
      ...(background !== undefined && background.byteLength > 0
        ? {
            background: new Uint8ClampedArray(
              background.buffer,
              background.byteOffset,
              background.byteLength,
            ),
          }
        : {}),
      ...(casters.length > 0 ? { casters } : {}),
      ...(bleed.length > 0 ? { bleed } : {}),
    };
  }

  invalidate(contentVersion: bigint): void {
    this.#handle.invalidate(contentVersion);
  }

  /** Drops every cached texture; fonts stay loaded. */
  clear(): void {
    this.#handle.clear();
  }

  close(): void {
    this.#handle.free?.();
  }

  get cacheSize(): number {
    return this.#handle.cacheSize;
  }
}

interface WasmTextDescriptor {
  readonly width: number;
  readonly height: number;
  readonly layoutX: number;
  readonly layoutY: number;
  readonly layoutWidth: number;
  readonly layoutHeight: number;
  readonly firstBaseline: number;
  readonly ascent: number;
  readonly descent: number;
  readonly lineCount: number;
}

/** The engine call {@link OffscreenTextRasterizer} breaks lines with, from `alpha2/wasm`. */
export interface TextBreaksBinding {
  /**
   * The paragraphs of `text` and where each may break, as the portable host breaks lines: JSON
   * `[{ text, breaks }]`, `breaks` holding UTF-16 offsets into the paragraph's `text`.
   */
  textBreaks(text: string): string;
}

/**
 * OffscreenCanvas/FontFace text host. It uses the browser's shaper and system fonts, so its glyphs
 * and advances differ from a native host's; use {@link WasmTextRasterizer} where preview and export
 * must match. Lines break where the portable host breaks them: the engine gives the paragraphs and
 * break opportunities, and a line takes what fits of them by the browser's measurements.
 */
export class OffscreenTextRasterizer {
  readonly #cache = new Map<bigint, BrowserTextTexture>();
  readonly #fonts = new Set<FontFace>();
  readonly #binding: TextBreaksBinding;

  constructor(binding: TextBreaksBinding) {
    this.#binding = binding;
  }

  /**
   * Loads a font into the global `FontFaceSet` until {@link close}. Rejects when the font data
   * cannot be loaded. Cached textures are kept; bump `contentVersion` or call {@link clear}.
   */
  async loadFont(
    family: string,
    source: ArrayBuffer,
    descriptors: FontFaceDescriptors = {},
  ): Promise<FontFace> {
    const face = await new FontFace(family, source, descriptors).load();
    // WorkerGlobalScope exposes fonts directly; Window uses document.fonts.
    const owner = globalThis as typeof globalThis & {
      fonts?: FontFaceSet;
      document?: Document;
    };
    const set = owner.fonts ?? owner.document?.fonts;
    set?.add(face);
    this.#fonts.add(face);
    return face;
  }

  /**
   * Shapes and rasterizes through the browser platform, cached by content version.
   *
   * @throws RangeError when the request is invalid (see {@link BrowserTextRequest}) or the texture
   *   would exceed {@link MAX_TEXT_DIMENSION}.
   * @throws Error when no OffscreenCanvas 2D context is available.
   */
  rasterize(request: BrowserTextRequest): BrowserTextTexture {
    validateRequest(request);
    const cached = this.#cache.get(request.contentVersion);
    if (cached !== undefined) return cached;

    const fontSize = request.fontSize;
    const lineAdvance = fontSize * (request.lineHeight ?? 1.2);
    const family = cssFontFamilies(request.fontFamilies);
    const probe = new OffscreenCanvas(1, 1).getContext("2d", {
      willReadFrequently: true,
    });
    if (probe === null)
      throw new Error("OffscreenCanvas 2D context is unavailable");
    probe.font = `${fontSize}px ${family}`;
    probe.textBaseline = "alphabetic";
    const normalizedText = normalizeEmoji(
      request.text,
      request.emojiPolicy ?? "color",
    );
    const lines = wrapLines(
      probe,
      JSON.parse(this.#binding.textBreaks(normalizedText)) as Paragraph[],
      request.maxWidth ?? 0,
    );
    probe.textAlign = request.align ?? "start";
    const measured = lines.map((line) => probe.measureText(line));
    const textWidth = measured.reduce(
      (maximum, metrics) => Math.max(maximum, metrics.width),
      0,
    );
    const layoutWidth = Math.max(
      1,
      request.maxWidth && request.maxWidth > 0 ? request.maxWidth : textWidth,
    );
    // The box holds each line's nominal em, centered in its line; overhanging ink goes in an equal
    // margin on both sides so the box stays centered.
    const halfLeading = Math.max(0, lineAdvance - fontSize) / 2;
    const nominalAscent = fontSize * 0.8;
    const firstBaseline = halfLeading + nominalAscent;
    const layoutHeight = Math.max(
      1,
      (lines.length - 1) * lineAdvance + Math.max(lineAdvance, fontSize),
    );
    const boxWidth = checkedDimension(layoutWidth);
    const boxHeight = checkedDimension(layoutHeight);
    const x =
      request.align === "center"
        ? layoutWidth / 2
        : request.align === "end" || request.align === "right"
          ? layoutWidth
          : 0;
    let overflowX = 0;
    let overflowY = 0;
    let ascent = nominalAscent;
    let descent = fontSize * 0.2;
    measured.forEach((metrics, index) => {
      const baseline = firstBaseline + index * lineAdvance;
      overflowX = Math.max(
        overflowX,
        metrics.actualBoundingBoxLeft - x,
        x + metrics.actualBoundingBoxRight - boxWidth,
      );
      overflowY = Math.max(
        overflowY,
        metrics.actualBoundingBoxAscent - baseline,
        baseline + metrics.actualBoundingBoxDescent - boxHeight,
      );
      ascent = Math.max(ascent, metrics.actualBoundingBoxAscent);
      descent = Math.max(descent, metrics.actualBoundingBoxDescent);
    });
    const marginX = Math.ceil(overflowX);
    const marginY = Math.ceil(overflowY);
    const width = checkedDimension(boxWidth + 2 * marginX);
    const height = checkedDimension(boxHeight + 2 * marginY);
    const canvas = new OffscreenCanvas(width, height);
    const context = canvas.getContext("2d", { willReadFrequently: true });
    if (context === null)
      throw new Error("OffscreenCanvas 2D context is unavailable");
    context.font = `${fontSize}px ${family}`;
    context.textBaseline = "alphabetic";
    context.textAlign = request.align ?? "start";
    context.fillStyle = request.color ?? "#ffffffff";
    lines.forEach((line, index) =>
      context.fillText(
        line,
        marginX + x,
        marginY + firstBaseline + index * lineAdvance,
      ),
    );
    const image = context.getImageData(0, 0, width, height);
    premultiplyInPlace(image.data);
    const result: BrowserTextTexture = {
      texture: {
        contentVersion: request.contentVersion,
        width,
        height,
        premultiplication: "premultiplied",
        colorSpace: "srgb",
      },
      layoutX: marginX,
      layoutY: marginY,
      layoutWidth,
      layoutHeight,
      firstBaseline,
      ascent,
      descent,
      lineCount: lines.length,
      rgba8: image.data,
    };
    this.#cache.set(request.contentVersion, result);
    return result;
  }

  invalidate(contentVersion: bigint): void {
    this.#cache.delete(contentVersion);
  }

  /** Drops every cached texture; loaded fonts stay registered. */
  clear(): void {
    this.#cache.clear();
  }

  /** Removes the fonts this rasterizer loaded from the global `FontFaceSet` and drops the cache. */
  close(): void {
    const owner = globalThis as typeof globalThis & {
      fonts?: FontFaceSet;
      document?: Document;
    };
    const set = owner.fonts ?? owner.document?.fonts;
    for (const face of this.#fonts) set?.delete(face);
    this.#fonts.clear();
    this.#cache.clear();
  }

  get cacheSize(): number {
    return this.#cache.size;
  }
}

/** The largest text texture side and wrap width, in pixels. */
export const MAX_TEXT_DIMENSION = 16_384;
/** The longest text either text host draws, in UTF-8 bytes. */
export const MAX_TEXT_BYTES = 64 * 1024;
/** The largest line height either text host draws, in font-size multiples. */
export const MAX_TEXT_LINE_HEIGHT = 10;

// UTF-8 is never shorter than UTF-16 code units, so the cheap check runs first.
function textWithinLimit(text: string): boolean {
  return (
    text.length <= MAX_TEXT_BYTES &&
    new TextEncoder().encode(text).length <= MAX_TEXT_BYTES
  );
}

// Refuses what the portable host refuses, before any text is measured.
function validateRequest(request: BrowserTextRequest): void {
  if (
    request.contentVersion <= 0n ||
    typeof request.text !== "string" ||
    !textWithinLimit(request.text) ||
    request.fontFamilies.length === 0 ||
    !Number.isFinite(request.fontSize) ||
    request.fontSize <= 0 ||
    request.fontSize > MAX_TEXT_DIMENSION ||
    (request.maxWidth !== undefined &&
      (!Number.isFinite(request.maxWidth) ||
        request.maxWidth > MAX_TEXT_DIMENSION)) ||
    (request.lineHeight !== undefined &&
      (!Number.isFinite(request.lineHeight) ||
        request.lineHeight <= 0 ||
        request.lineHeight > MAX_TEXT_LINE_HEIGHT)) ||
    (request.align !== undefined && !TEXT_ALIGNS.has(request.align))
  ) {
    throw new RangeError("invalid browser text raster request");
  }
}

interface Paragraph {
  readonly text: string;
  readonly breaks: readonly number[];
}

const NON_HANGING = new Set(["\u00a0", "\u1680", "\u2007", "\u202f", "\ufeff"]);

function hangs(character: string): boolean {
  return /^\s$/u.test(character) && !NON_HANGING.has(character);
}

const SOFT_HYPHEN = "\u00ad";

function withoutHanging(text: string): string {
  let end = text.length;
  while (end > 0 && hangs(text[end - 1] ?? "")) end -= 1;
  return text.slice(0, end);
}

/**
 * Fills lines as the portable host does: at the last break opportunity that fits, else between
 * graphemes of a piece wider than the line; trailing spaces hang. Line widths sum per-piece
 * measurements, as the portable host sums cluster advances, which keeps the cost linear.
 */
function wrapLines(
  context: OffscreenCanvasRenderingContext2D,
  paragraphs: readonly Paragraph[],
  maxWidth: number,
): string[] {
  const output: string[] = [];
  const width = (piece: string) =>
    piece === "" ? 0 : context.measureText(piece).width;
  const hyphen = width("-");
  for (const { text, breaks } of paragraphs) {
    if (!(maxWidth > 0)) {
      output.push(text);
      continue;
    }
    let line = "";
    let lineWidth = 0;
    let fitting = "";
    let fittingWidth = 0;
    const end = () => {
      output.push(
        fitting.endsWith(SOFT_HYPHEN) ? `${fitting}-` : withoutHanging(fitting),
      );
      line = line.slice(fitting.length);
      lineWidth -= fittingWidth;
      fitting = "";
      fittingWidth = 0;
    };
    const cut = () => {
      output.push(withoutHanging(line));
      line = "";
      lineWidth = 0;
    };
    const bounds = [0, ...breaks, text.length];
    for (let index = 0; index + 1 < bounds.length; index += 1) {
      const piece = text.slice(bounds[index], bounds[index + 1]);
      const ink = withoutHanging(piece);
      const inkWidth = width(ink);
      const fits = () => ink === "" || lineWidth + inkWidth <= maxWidth;
      if (fitting !== "" && !fits()) end();
      if (line !== "" && !fits()) cut();
      if (fits()) {
        line += piece;
        lineWidth += ink === piece ? inkWidth : width(piece);
      } else {
        for (const grapheme of graphemes(piece)) {
          const graphemeWidth = width(grapheme);
          if (
            line !== "" &&
            withoutHanging(grapheme) !== "" &&
            lineWidth + graphemeWidth > maxWidth
          )
            cut();
          line += grapheme;
          lineWidth += graphemeWidth;
        }
      }
      if (!piece.endsWith(SOFT_HYPHEN) || lineWidth + hyphen <= maxWidth) {
        fitting = line;
        fittingWidth = lineWidth;
      }
    }
    output.push(withoutHanging(line));
  }
  return output.length === 0 ? [""] : output;
}

// Falls back to code points where `Intl.Segmenter` is missing.
function graphemes(text: string): string[] {
  const Segmenter = (
    Intl as typeof Intl & {
      Segmenter?: new (
        locale?: string,
        options?: { granularity: "grapheme" },
      ) => { segment(input: string): Iterable<{ segment: string }> };
    }
  ).Segmenter;
  if (Segmenter === undefined) return Array.from(text);
  return Array.from(
    new Segmenter(undefined, { granularity: "grapheme" }).segment(text),
    (part) => part.segment,
  );
}

function checkedDimension(value: number): number {
  const result = Math.ceil(value);
  if (
    !Number.isSafeInteger(result) ||
    result <= 0 ||
    result > MAX_TEXT_DIMENSION
  ) {
    throw new RangeError("text texture dimension is unsupported");
  }
  return result;
}

function premultiplyInPlace(pixels: Uint8ClampedArray): void {
  for (let index = 0; index < pixels.length; index += 4) {
    const alpha = pixels[index + 3] ?? 0;
    pixels[index] = Math.round(((pixels[index] ?? 0) * alpha) / 255);
    pixels[index + 1] = Math.round(((pixels[index + 1] ?? 0) * alpha) / 255);
    pixels[index + 2] = Math.round(((pixels[index + 2] ?? 0) * alpha) / 255);
  }
}

// UTS #51 emoji presentation, matching the portable host. Text-default symbols such as (c) are not
// emoji.
function isEmoji(grapheme: string): boolean {
  if (grapheme.includes("\ufe0e")) return false;
  return (
    /\p{Emoji_Presentation}/u.test(grapheme) ||
    (grapheme.includes("\ufe0f") &&
      /\p{Extended_Pictographic}|\u20e3/u.test(grapheme))
  );
}

// Only a lone pictograph can take text presentation (U+FE0E).
const LONE_PICTOGRAPH = /^(\p{Extended_Pictographic})\ufe0f?$/u;

function normalizeEmoji(
  text: string,
  policy: NonNullable<BrowserTextRequest["emojiPolicy"]>,
): string {
  if (policy === "color") return text;
  let normalized = "";
  for (const segment of graphemes(text)) {
    if (policy === "replace") {
      normalized += isEmoji(segment) ? "\ufffd" : segment;
      continue;
    }
    // A selector inside a sequence (skin tone, ZWJ, flag, keycap) would split it.
    const lone = LONE_PICTOGRAPH.exec(segment);
    normalized += lone ? `${lone[1]}\ufe0e` : segment;
  }
  return normalized;
}
