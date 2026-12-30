/**
 * Builders and measurement for `{ "type": "layout" }` generators (CSS flexbox and grid boxes).
 *
 * {@link measureLayout} computes every box's position and overflow in wasm with the engine's fonts.
 * The builders ({@link box}, {@link text}, {@link shape}, {@link image}, {@link layout}) take
 * CSS-like props: plain values become constants, and tuples expand to sides objects or vectors, in
 * keyframes too. A number length is
 * a fraction of the picture's shorter side, `"12px"` is project canvas pixels, and `"50%"` is a
 * percent of the parent's content box. Text style props may be set on any box and are inherited.
 * The output is a plain document; an unreadable CSS value string throws the parser's message.
 */

import type { PictureSize } from "./geometry.js";
import {
  parseHex,
  parseInsets,
  parseLength,
  parseOffset,
  parsePlacement,
  parseSize,
  parseTrackList,
  type Parsed,
} from "./layout-values.js";
import type {
  AlignContent,
  AlignItems,
  Animated,
  ClipBlendMode,
  Keyframed,
  Display,
  FlexDirection,
  FlexWrap,
  FontSynthesis,
  Generator,
  GridAutoFlow,
  JustifyContent,
  LayoutClipPath,
  LayoutImage,
  LayoutNode,
  ObjectFit,
  Overflow,
  Paint,
  Position,
  Rgba,
  ShapeItem,
  TextAlign,
  TextShadow,
  TextStroke,
  Ticks,
  Vec2,
} from "./project.js";

/** The `WasmTextMeasurer` method {@link measureLayout} uses. */
export interface LayoutBinding {
  measureLayout(
    generatorJson: string,
    width: number,
    height: number,
    time: number,
    canvasWidth?: number,
    canvasHeight?: number,
  ): string;
}

/** Rectangle in picture fractions, `(0, 0)` top-left to `(1, 1)` bottom-right. */
export interface LayoutRect {
  readonly left: number;
  readonly top: number;
  readonly right: number;
  readonly bottom: number;
}

/** A node's layout boxes, before the clip transform and node visuals. */
export interface NodeBounds {
  /** Path from the root, like `root.children[1]`. */
  readonly at: string;
  readonly border: LayoutRect;
  readonly content: LayoutRect;
  /**
   * Text (at its fitted size, once clamped) is taller than the content box or splits a word, or
   * an in-flow child reaches past the padding box. Rendering draws it anyway, except a text box
   * over 16,384 pixels a side, which the text host refuses and frames fail on.
   */
  readonly overflow: boolean;
  /** `null` for non-text nodes. */
  readonly lineCount: number | null;
  /** `null` for non-text nodes and empty text. */
  readonly baselines: Baselines | null;
  /**
   * The font size drawn, fitted by `font_size_fit`, as a fraction of the picture's shorter side.
   * `null` for non-text nodes.
   */
  readonly fontSize: number | null;
  /** `line_clamp` cut the text's lines. */
  readonly truncated: boolean;
  /**
   * The most the text's animators can widen its advances, when they reserve some: its lines break
   * at its content width over this.
   */
  readonly advanceHeadroom?: number;
}

/** First and last alphabetic baselines, as fractions of the picture height. */
export interface Baselines {
  readonly first: number;
  readonly last: number;
}

/** Every node's bounds, root first, in document order. */
export interface LayoutBounds {
  readonly nodes: readonly NodeBounds[];
}

/**
 * Lays out `generator` (or a bare root node) on `picture` at `time` with `binding`'s fonts. Measure
 * at the drawn size, since lines can break differently at other sizes. `"<n>px"` lengths are pixels
 * of `canvas`, which defaults to `picture`; pass the project size when measuring a scaled preview.
 *
 * @throws An `INVALID_INPUT` error for a layout the model rejects, a picture or canvas outside 1 to
 * 16384 pixels a side, or a non-integer tick time; a text error when the layout has text and the
 * measurer has no fonts.
 */
export function measureLayout(
  binding: LayoutBinding,
  generator: Generator | LayoutNode,
  picture: PictureSize,
  time: Ticks = 0,
  canvas: PictureSize = picture,
): LayoutBounds {
  const document =
    "type" in generator && generator.type === "layout"
      ? generator
      : layout(generator as LayoutNode);
  return JSON.parse(
    binding.measureLayout(
      JSON.stringify(document),
      picture.width,
      picture.height,
      time,
      canvas.width,
      canvas.height,
    ),
  ) as LayoutBounds;
}

export type Value<T> = T | Keyframed<T>;

/** A fraction of the picture's shorter side, or `"12px"`. No percent. */
export type Size = number | `${number}px`;

/** A {@link Size}, or a percent of the parent's content box. */
export type Length = Size | `${number}%`;

/**
 * One size for all sides, a CSS shorthand (`"8px 16px"`), a `[top, right, bottom, left]` tuple, or
 * a sides object (missing sides are 0).
 */
export type Sides =
  | number
  | string
  | readonly [Size, Size, Size, Size]
  | {
      readonly top?: Size;
      readonly right?: Size;
      readonly bottom?: Size;
      readonly left?: Size;
    };

/** A components object or CSS hex string (`"#1e2230"`). */
export type Color = Rgba;

export type Fill = Paint | Color;

/** A CSS `translate` string (`"10px 20px"`), an `[x, y]` tuple, or `{ x, y }`. */
export type Offset =
  string | readonly [Size, Size] | { readonly x: Size; readonly y: Size };

/** Text style, inherited by descendant boxes as in CSS. */
export interface TextStyleProps {
  readonly font_family?: string;
  readonly font_size?: Value<Size>;
  /** In `[1, 1000]`. Not animated. */
  readonly font_weight?: number;
  /** Whether a bold weight the matched face lacks is drawn emboldened. Default `none`. */
  readonly font_synthesis_weight?: FontSynthesis;
  /** Outline growth on each side as a fraction of the font size, in `[0, 0.1]`. Not animated. */
  readonly embolden?: number;
  /** A color, or a gradient over the text's layout box; keyframes animate it. */
  readonly fill?: Fill | Keyframed<Paint>;
  readonly line_height?: number;
  /** Space after each character as a fraction of the font size, in `[-0.5, 1]`. Not animated. */
  readonly letter_spacing?: number;
  readonly text_align?: TextAlign;
  /** Innermost first; widths are fractions of the font size. */
  readonly strokes?: readonly TextStroke[];
  /** First on top; lengths are fractions of the font size. */
  readonly shadows?: readonly TextShadow[];
  readonly font_size_fit?: LayoutNode["font_size_fit"];
  readonly line_clamp?: LayoutNode["line_clamp"];
  readonly text_animators?: LayoutNode["text_animators"];
  readonly text_animator_grouping?: LayoutNode["text_animator_grouping"];
  readonly text_animator_pivot?: LayoutNode["text_animator_pivot"];
}

/** A box's CSS fields, with shorthand forms accepted. */
export interface BoxProps extends TextStyleProps {
  readonly display?: Display;
  readonly flex_direction?: FlexDirection;
  readonly flex_wrap?: FlexWrap;
  /** CSS syntax, such as `"1fr 2fr"` or `"repeat(3, minmax(100px, 1fr))"`. */
  readonly grid_template_columns?: string;
  readonly grid_template_rows?: string;
  readonly grid_auto_columns?: string;
  readonly grid_auto_rows?: string;
  readonly grid_auto_flow?: GridAutoFlow;
  readonly gap?: Value<Size>;
  readonly row_gap?: Value<Size>;
  readonly column_gap?: Value<Size>;
  readonly justify_content?: JustifyContent;
  readonly align_items?: AlignItems;
  readonly align_content?: AlignContent;
  readonly justify_items?: AlignItems;
  readonly padding?: Value<Sides>;
  readonly background?: Value<Fill>;
  readonly border?: {
    readonly width: Value<Size>;
    readonly paint: Value<Fill>;
  };
  readonly border_radius?: Value<Size>;
  readonly overflow?: Overflow;
  readonly width?: Value<Length>;
  readonly height?: Value<Length>;
  readonly min_width?: Value<Length>;
  readonly min_height?: Value<Length>;
  readonly max_width?: Value<Length>;
  readonly max_height?: Value<Length>;
  readonly aspect_ratio?: number;
  readonly margin?: Value<Sides>;
  readonly flex_grow?: Value<number>;
  readonly flex_shrink?: Value<number>;
  readonly flex_basis?: Value<Length>;
  readonly align_self?: AlignItems;
  readonly justify_self?: AlignItems;
  /** CSS syntax, such as `2`, `"1 / 3"` or `"span 2"`. */
  readonly grid_column?: number | string;
  readonly grid_row?: number | string;
  readonly position?: Position;
  readonly inset?: {
    readonly left?: Value<Length>;
    readonly top?: Value<Length>;
    readonly right?: Value<Length>;
    readonly bottom?: Value<Length>;
  };
  readonly opacity?: Value<number>;
  readonly translate?: Value<Offset>;
  /** One number scales both axes. */
  readonly scale?:
    | Value<Vec2 | number | readonly [number, number]>
    | Extract<Animated<Vec2>, { readonly mode: "split" }>;
  readonly rotation_degrees?: Value<number>;
  readonly blend_mode?: ClipBlendMode;
  readonly clip_path?: LayoutClipPath;
}

/** A layout generator whose root covers the whole picture. */
export function layout(root: LayoutNode): Generator {
  return { type: "layout", root };
}

/** A box, optionally holding `children`. */
export function box(
  props: BoxProps = {},
  ...children: LayoutNode[]
): LayoutNode {
  return children.length > 0
    ? { ...boxFields(props), children }
    : boxFields(props);
}

/** A box holding one paragraph of text, wrapped at its content width. */
export function text(
  content: Value<string>,
  props: Omit<BoxProps, ContainerField> = {},
): LayoutNode {
  return { ...boxFields(props), text: animated(content) };
}

/**
 * A box holding shapes, with positions normalized to its content box and lengths as fractions of
 * its shorter side. It has no intrinsic size, so give it `width` and `height`, an `aspect_ratio`,
 * or `flex_grow`.
 */
export function shape(
  items: readonly ShapeItem[],
  props: Omit<BoxProps, ContainerField> = {},
): LayoutNode {
  return { ...boxFields(props), shape: { items } };
}

/** The picture fields of an {@link image} box: CSS `object-fit` and `object-position`. */
export interface ImageProps extends Omit<BoxProps, ContainerField> {
  /** How the picture is sized in the content box. Default `fill`. */
  readonly object_fit?: ObjectFit;
  /** Where the sized picture lies in the content box, in fractions. Default `[0.5, 0.5]`. */
  readonly object_position?: Value<Vec2 | readonly [number, number]>;
}

/**
 * A box showing `input`, a picture its layout's generator node names in `inputs`, sized as CSS
 * sizes a replaced element. `object_fit` and `object_position` write the image's `fit` and
 * `position`; `position` stays the box's CSS `position`.
 */
export function image(input: string, props: ImageProps = {}): LayoutNode {
  const { object_fit, object_position, ...rest } = props;
  const picture: LayoutImage = {
    input,
    ...(object_fit === undefined ? {} : { fit: object_fit }),
    ...(object_position === undefined
      ? {}
      : {
          position: field(object_position, pointValue) as Animated<Vec2>,
        }),
  };
  return { ...boxFields(rest), image: picture };
}

type ContainerField =
  | "display"
  | "flex_direction"
  | "flex_wrap"
  | "grid_template_columns"
  | "grid_template_rows"
  | "grid_auto_columns"
  | "grid_auto_rows"
  | "grid_auto_flow"
  | "gap"
  | "row_gap"
  | "column_gap"
  | "justify_content"
  | "align_items"
  | "align_content"
  | "justify_items";

function isAnimated(value: unknown): value is Keyframed<unknown> {
  return (
    typeof value === "object" &&
    value !== null &&
    "mode" in value &&
    (value.mode === "constant" ||
      value.mode === "keyframes" ||
      value.mode === "split")
  );
}

function animated<T>(value: Value<T>): Keyframed<T> {
  return isAnimated(value) ? value : { mode: "constant", value };
}

/** Returns `value`, or throws the parser's message. */
function checked<T>(value: T, parsed: Parsed<unknown>): T {
  if (!parsed.ok) throw new TypeError(parsed.error);
  return value;
}

/** Validates string lengths; numbers pass through. */
function lengthValue<T>(value: T, percent: boolean): T {
  if (typeof value !== "string") return value;
  return checked(value, percent ? parseLength(value) : parseSize(value));
}

function sidesValue(value: Sides): unknown {
  if (typeof value === "number") return value;
  if (typeof value === "string") return checked(value, parseInsets(value));
  if (Array.isArray(value)) {
    const [top, right, bottom, left] = (value as readonly Size[]).map((side) =>
      lengthValue(side, false),
    );
    return { top, right, bottom, left };
  }
  return Object.fromEntries(
    Object.entries(value).map(([side, size]) => [
      side,
      lengthValue(size, false),
    ]),
  );
}

function fillValue(value: Fill): unknown {
  return typeof value === "string" ? checked(value, parseHex(value)) : value;
}

function styledFill(value: Fill | { readonly mode: string }): unknown {
  return isAnimated(value)
    ? field(value as Keyframed<Fill>, fillValue)
    : fillValue(value as Fill);
}

function offsetValue(value: Offset): unknown {
  if (typeof value === "string") return checked(value, parseOffset(value));
  if (Array.isArray(value)) {
    const [x, y] = value as readonly Size[];
    return { x: lengthValue(x, false), y: lengthValue(y, false) };
  }
  const { x, y } = value as { readonly x: Size; readonly y: Size };
  return { x: lengthValue(x, false), y: lengthValue(y, false) };
}

function pointValue(value: Vec2 | readonly [number, number]): Vec2 {
  if (!Array.isArray(value)) return value as Vec2;
  const [x, y] = value as readonly number[];
  return { x, y };
}

function scaleValue(value: Vec2 | number | readonly [number, number]): Vec2 {
  return typeof value === "number" ? { x: value, y: value } : pointValue(value);
}

function field<T>(value: Value<T>, map: (value: T) => unknown): unknown {
  if (!isAnimated(value)) return { mode: "constant", value: map(value) };
  const animation = value as Keyframed<T>;
  switch (animation.mode) {
    case "constant":
      return { ...animation, value: map(animation.value) };
    case "keyframes":
      return {
        ...animation,
        keyframes: animation.keyframes.map((keyframe) => ({
          ...keyframe,
          value: map(keyframe.value),
        })),
      };
    default:
      return animation;
  }
}

/** Expands shorthands in `props` to document fields. */
function boxFields(props: BoxProps): LayoutNode {
  const fields: Record<string, unknown> = {};
  for (const [name, value] of Object.entries(props)) {
    if (value === undefined) continue;
    switch (name) {
      case "flex_grow":
      case "flex_shrink":
      case "opacity":
      case "rotation_degrees":
        fields[name] = animated(value as Value<number>);
        break;
      case "gap":
      case "row_gap":
      case "column_gap":
      case "border_radius":
      case "font_size":
        fields[name] = field(value as Value<Size>, (size) =>
          lengthValue(size, false),
        );
        break;
      case "padding":
      case "margin":
        fields[name] = field(value as Value<Sides>, sidesValue);
        break;
      case "background":
        fields[name] = field(value as Value<Fill>, fillValue);
        break;
      case "border": {
        const border = value as NonNullable<BoxProps["border"]>;
        fields[name] = {
          width: field(border.width, (size) => lengthValue(size, false)),
          paint: field(border.paint, fillValue),
        };
        break;
      }
      case "width":
      case "height":
      case "min_width":
      case "min_height":
      case "max_width":
      case "max_height":
      case "flex_basis":
        fields[name] = field(value as Value<Length>, (length) =>
          lengthValue(length, true),
        );
        break;
      case "inset":
        fields[name] = Object.fromEntries(
          Object.entries(value as NonNullable<BoxProps["inset"]>)
            .filter(([, side]) => side !== undefined)
            .map(([side, length]) => [
              side,
              field(length, (inset) => lengthValue(inset, true)),
            ]),
        );
        break;
      case "grid_template_columns":
      case "grid_template_rows":
      case "grid_auto_columns":
      case "grid_auto_rows":
        fields[name] = checked(value, parseTrackList(value as string));
        break;
      case "grid_column":
      case "grid_row":
        fields[name] = checked(value, parsePlacement(value as number | string));
        break;
      case "fill":
        fields[name] = styledFill(value as Fill | Keyframed<Paint>);
        break;
      case "strokes":
        fields[name] = (value as readonly TextStroke[]).map((stroke) => ({
          ...stroke,
          color: styledFill(stroke.color),
        }));
        break;
      case "shadows":
        fields[name] = (value as readonly TextShadow[]).map((shadow) => ({
          ...shadow,
          color: styledFill(shadow.color),
        }));
        break;
      case "translate":
        fields[name] = field(value as Value<Offset>, offsetValue);
        break;
      case "scale":
        fields[name] = field(
          value as Value<Vec2 | number | readonly [number, number]>,
          scaleValue,
        );
        break;
      default:
        // Written as is; the model rejects unknown fields by name.
        fields[name] = value;
    }
  }
  return fields;
}
