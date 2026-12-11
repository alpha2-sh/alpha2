import type {
  Insets,
  Keyframed,
  LayoutOffset,
  LayoutSize,
  Paint,
  Project,
  Rgba,
  Styled,
  TextBackground,
  TextContent,
  TextHighlight,
  VisualProperties,
} from "../generated/project-schema.js";
import {
  parseHex,
  parseInsets,
  parseOffset,
  type Length,
} from "../layout-values.js";
import { shortestFloat32 } from "../float32.js";
import { isRecord, SIDE_NAMES, textInsetsSides } from "./primitives.js";
import {
  checkShape,
  resolveShape,
  SHAPE_DEFS,
  shapeRoot,
  withReusingShapes,
  type ShapeNode,
} from "./schema.js";

/** A color as the engine writes it: the object form, never hex. */
export type RgbaObject = Exclude<Rgba, string>;

/** A paint as the engine writes it: tagged, its colors objects. */
export type CanonicalPaint = CanonicalPart<Exclude<Paint, Rgba>>;

/** Padding or margin as the engine writes it, with all four sides. */
export interface CanonicalInsets {
  readonly top: LayoutSize;
  readonly right: LayoutSize;
  readonly bottom: LayoutSize;
  readonly left: LayoutSize;
}

/** A layout node's `translate` as the engine writes it. */
export type CanonicalOffset = Exclude<LayoutOffset, string>;

// Type identity; mutual assignability would match unrelated all-optional object types.
type Same<A, B> =
  (<G>() => G extends A ? 1 : 2) extends <G>() => G extends B ? 1 : 2
    ? true
    : false;

/**
 * `T` in the forms the engine writes, as {@link canonicalProject} returns them. Lengths and grid
 * values keep their CSS spelling.
 */
export type Canonical<T> =
  CanonicalValue<Exclude<T, null | undefined>> | Extract<T, null | undefined>;

type CanonicalValue<T> = [T] extends [never]
  ? never
  : Same<T, Rgba> extends true
    ? RgbaObject
    : Same<T, Paint> extends true
      ? CanonicalPaint
      : Same<T, Styled<Rgba>> extends true
        ? RgbaObject | CanonicalPart<Keyframed<Rgba>>
        : Same<T, Styled<Paint>> extends true
          ? CanonicalPaint | CanonicalPart<Keyframed<Paint>>
          : Same<T, TextHighlight> extends true
            ? Omit<CanonicalPart<TextHighlight>, "color"> & {
                readonly color: RgbaObject | CanonicalPaint;
              }
            : Same<T, TextBackground> extends true
              ? Omit<CanonicalPart<TextBackground>, "color"> & {
                  readonly color:
                    | RgbaObject
                    | CanonicalPaint
                    | CanonicalPart<Keyframed<Paint>>;
                }
              : Same<T, Insets> extends true
                ? CanonicalInsets
                : Same<T, LayoutOffset> extends true
                  ? CanonicalOffset
                  : Same<T, VisualProperties> extends true
                    ? CanonicalPart<
                        Required<Omit<VisualProperties, "correction">> &
                          Pick<VisualProperties, "correction">
                      >
                    : CanonicalPart<T>;

type CanonicalPart<T> = T extends string | number | boolean | bigint
  ? T
  : { readonly [K in keyof T]: Canonical<T[K]> };

export type CanonicalProject = Canonical<Project>;

/** The whole text of a caption cue or text generator, with runs joined. */
export function textOf(content: TextContent | Canonical<TextContent>): string {
  return typeof content === "string"
    ? content
    : content.map((run: { readonly text: string }) => run.text).join("");
}

/**
 * Converts a CSS hex color to the object form, with 32-bit components spelled shortest.
 *
 * @throws A `TypeError` for a string that is not CSS hex.
 */
export function canonicalRgba(color: Rgba): RgbaObject {
  if (typeof color !== "string") return color;
  const parsed = parseHex(color);
  if (!parsed.ok) throw new TypeError(parsed.error);
  const { red, green, blue, alpha } = parsed.value;
  return {
    red: shortestFloat32(red),
    green: shortestFloat32(green),
    blue: shortestFloat32(blue),
    alpha: shortestFloat32(alpha),
  };
}

/**
 * Converts a paint to the tagged form the engine writes; a bare color becomes a solid paint.
 *
 * @throws A `TypeError` for a color string that is not CSS hex.
 */
export function canonicalPaint(paint: Paint): CanonicalPaint {
  if (typeof paint === "string" || !("type" in paint)) {
    return { type: "solid", color: canonicalRgba(paint) };
  }
  if (paint.type === "solid") {
    return { ...paint, color: canonicalRgba(paint.color) };
  }
  return {
    ...paint,
    stops: paint.stops.map((stop) => ({
      ...stop,
      color: canonicalRgba(stop.color),
    })),
  };
}

function lengthWritten(length: Length): LayoutSize {
  const value = shortestFloat32(length.value);
  return length.unit === "px" ? `${value}px` : value;
}

// The readers below leave unreadable values for validation to report, and return their input
// itself when nothing changes so unchanged parts are shared.
function rgbaRead(color: unknown): unknown {
  if (typeof color !== "string") return color;
  return parseHex(color).ok ? canonicalRgba(color) : color;
}

function paintRead(paint: unknown): unknown {
  if (typeof paint === "string" || (isRecord(paint) && !("type" in paint))) {
    const color = rgbaRead(paint);
    return isRecord(color) ? { type: "solid", color } : paint;
  }
  if (!isRecord(paint)) return paint;
  if (paint.type === "solid") {
    const color = rgbaRead(paint.color);
    return color === paint.color ? paint : { ...paint, color };
  }
  if (!Array.isArray(paint.stops)) return paint;
  const stops = paint.stops as readonly unknown[];
  const read = stops.map((stop) => {
    if (!isRecord(stop)) return stop;
    const color = rgbaRead(stop.color);
    return color === stop.color ? stop : { ...stop, color };
  });
  return read.every((stop, index) => stop === stops[index])
    ? paint
    : { ...paint, stops: read };
}

function insetsRead(value: unknown): unknown {
  if (typeof value === "number") {
    return { top: value, right: value, bottom: value, left: value };
  }
  if (typeof value === "string") {
    const parsed = parseInsets(value);
    if (!parsed.ok) return value;
    const [top, right, bottom, left] = parsed.value.map(lengthWritten);
    return { top, right, bottom, left };
  }
  if (!isRecord(value) || SIDE_NAMES.every((side) => value[side] !== undefined))
    return value;
  return Object.fromEntries([
    ...Object.entries(value),
    ...SIDE_NAMES.map((side) => [side, value[side] ?? 0]),
  ]);
}

/** Mirrors `TextInsets`'s writer: one number when every side is the same, else the sides. */
function textInsetsRead(value: unknown): unknown {
  const sides = textInsetsSides(value);
  if (sides === undefined) return value;
  const [top, right, bottom, left] = sides.map((side) => Math.fround(side));
  if (top === right && top === bottom && top === left) return sides[0];
  if (
    isRecord(value) &&
    Object.keys(value).length === 4 &&
    SIDE_NAMES.every((side) => value[side] !== undefined)
  )
    return value;
  return Object.fromEntries(
    SIDE_NAMES.map((side, index) => [side, sides[index]]),
  );
}

function offsetRead(value: unknown): unknown {
  if (typeof value !== "string") return value;
  const parsed = parseOffset(value);
  return parsed.ok
    ? { x: lengthWritten(parsed.value.x), y: lengthWritten(parsed.value.y) }
    : value;
}

/**
 * Returns `project` in the forms the engine writes ({@link Canonical}): object colors, tagged
 * paints, four-side insets and `{ x, y }` offsets. Unreadable values are left for
 * {@link validateProject} to report, so pass a valid document to get a fully canonical one.
 *
 * The input is not changed. Already-canonical parts are returned as the same objects, and frozen
 * parts seen before are not walked again.
 */
export function canonicalProject(project: Project): CanonicalProject {
  return withReusingShapes(true, () =>
    canonicalAt(shapeRoot, project),
  ) as CanonicalProject;
}

const canonicalShapes = new WeakMap<
  object,
  { node: ShapeNode; canonical: unknown }
>();

// The defs that are canonicalized, plus every def that can contain one.
const CANONICAL_DEFS: ReadonlySet<string> = (() => {
  const holding = new Set([
    "Rgba",
    "Paint",
    "Insets",
    "TextInsets",
    "LayoutOffset",
    "VisualProperties",
  ]);
  const refs = Object.entries(SHAPE_DEFS).map(
    ([name, def]) => [name, refsIn(def)] as const,
  );
  for (let grew = true; grew;) {
    grew = false;
    for (const [name, names] of refs)
      if (!holding.has(name) && names.some((ref) => holding.has(ref))) {
        holding.add(name);
        grew = true;
      }
  }
  return holding;
})();

function refsIn(node: unknown): string[] {
  return [
    ...JSON.stringify(node).matchAll(/"\$ref":"#\/\$defs\/([^"]+)"/g),
  ].map((match) => match[1]);
}

const holdingNodes = new WeakMap<ShapeNode, boolean>();

// Fields that cannot hold a canonicalized value are skipped.
function mayHold(node: ShapeNode): boolean {
  let holds = holdingNodes.get(node);
  if (holds === undefined) {
    holds = refsIn(node).some((ref) => CANONICAL_DEFS.has(ref));
    holdingNodes.set(node, holds);
  }
  return holds;
}

function canonicalAt(node: ShapeNode | boolean, value: unknown): unknown {
  if (typeof node !== "object" || !mayHold(node)) return value;
  if (typeof value !== "object" || value === null)
    return canonicalLeaf(node, value);
  const known = canonicalShapes.get(value);
  if (known?.node === node) return known.canonical;
  const canonical = canonicalWalk(node, value);
  if (Object.isFrozen(value)) canonicalShapes.set(value, { node, canonical });
  return canonical;
}

function canonicalLeaf(node: ShapeNode | boolean, value: unknown): unknown {
  if (typeof node !== "object" || value === null || value === undefined)
    return value;
  return canonicalWalk(node, value);
}

function canonicalWalk(node: ShapeNode, value: unknown): unknown {
  const schema = resolveShape(node);
  if (schema === SHAPE_DEFS.Rgba) return rgbaRead(value);
  if (schema === SHAPE_DEFS.Paint) return paintRead(value);
  if (schema === SHAPE_DEFS.Insets) return insetsRead(value);
  if (schema === SHAPE_DEFS.TextInsets) return textInsetsRead(value);
  if (schema === SHAPE_DEFS.LayoutOffset) return offsetRead(value);
  const variants = (schema.oneOf ?? schema.anyOf) as ShapeNode[] | undefined;
  if (variants !== undefined) {
    // Pick the first form that fits, as the parser does.
    const fits = variants.find((variant) => {
      const found: string[] = [];
      checkShape(variant, value, "", found, undefined);
      return found.length === 0;
    });
    return fits === undefined ? value : canonicalAt(fits, value);
  }
  if (typeof value !== "object" || value === null) return value;
  if (Array.isArray(value)) {
    const items = value as readonly unknown[];
    const prefix = schema.prefixItems as ShapeNode[] | undefined;
    const rest = (schema.items ?? true) as ShapeNode | boolean;
    const read = items.map((item, index) =>
      canonicalAt(
        prefix !== undefined && index < prefix.length ? prefix[index] : rest,
        item,
      ),
    );
    return read.every((item, index) => item === items[index]) ? value : read;
  }
  if (!isRecord(value)) return value;
  const properties = (schema.properties ?? {}) as Record<string, ShapeNode>;
  const extra = (schema.additionalProperties ?? true) as ShapeNode | boolean;
  let read: Record<string, unknown> | undefined;
  for (const key of Object.keys(value)) {
    const field = Object.hasOwn(properties, key) ? properties[key] : extra;
    if (typeof field !== "object" || !mayHold(field)) continue;
    const before = value[key];
    const canonical = canonicalAt(field, before);
    if (canonical !== before) (read ??= {})[key] = canonical;
  }
  // The engine writes a clip's visual whole, filling omitted fields with schema defaults.
  if (schema === SHAPE_DEFS.VisualProperties) {
    for (const [key, field] of Object.entries(properties)) {
      if (value[key] === undefined && field.default !== undefined)
        (read ??= {})[key] = structuredClone(field.default);
    }
  }
  return read === undefined ? value : { ...value, ...read };
}

/**
 * `next` with every part that equals the matching part of `previous` replaced by that part, so
 * a project an engine edit wrote keeps the objects of the project it was computed from wherever
 * the edit changed nothing. A field one side omits counts as its schema default, as the engine
 * reads it; arrays match items by string `id` when they have one, else by position. Both projects
 * must be valid. The result reads as `next` does, though parts taken from `previous` keep its
 * spelling of defaults.
 */
export function shareUnchangedParts<T extends Project>(
  previous: Project,
  next: T,
): T {
  return shareAt(shapeRoot, previous, next) as T;
}

const idOfItem = (item: unknown): unknown =>
  isRecord(item) ? item.id : undefined;

/** Whether `value` can be an instance of variant `node`, judged by its constant fields. */
function fitsVariant(node: ShapeNode, value: unknown): boolean {
  const schema = resolveShape(node);
  if ("const" in schema) return value === schema.const;
  if (schema.type === "null") return value === null;
  if (schema.type === "array") return Array.isArray(value);
  if (schema.type === "object" || schema.properties !== undefined) {
    if (!isRecord(value)) return false;
    const properties = (schema.properties ?? {}) as Record<string, ShapeNode>;
    return Object.entries(properties).every(([key, field]) => {
      const constant = resolveShape(field);
      return !("const" in constant) || value[key] === constant.const;
    });
  }
  if (schema.type === "string") return typeof value === "string";
  if (schema.type === "number" || schema.type === "integer")
    return typeof value === "number";
  if (schema.type === "boolean") return typeof value === "boolean";
  return true;
}

/** Whether `value` is the default of `field`, or `field` has none and `value` is absent. */
function isFieldDefault(field: ShapeNode | boolean, value: unknown): boolean {
  if (typeof field !== "object" || field.default === undefined)
    return value === undefined;
  return (
    value === undefined ||
    shareAt(field, field.default, value) === field.default
  );
}

function shareAt(
  node: ShapeNode | boolean,
  previous: unknown,
  next: unknown,
): unknown {
  if (previous === next) return previous;
  if (typeof node !== "object") return next;
  const schema = resolveShape(node);
  const variants = (schema.oneOf ?? schema.anyOf) as ShapeNode[] | undefined;
  if (variants !== undefined) {
    const variant = variants.find((candidate) => fitsVariant(candidate, next));
    return variant === undefined || !fitsVariant(variant, previous)
      ? next
      : shareAt(variant, previous, next);
  }
  if (
    typeof next !== "object" ||
    next === null ||
    typeof previous !== "object" ||
    previous === null
  )
    return next;
  if (Array.isArray(next)) {
    if (!Array.isArray(previous)) return next;
    let same = next.length === previous.length;
    let nested = false;
    for (let index = 0; same && index < next.length; index++) {
      const item: unknown = next[index];
      if (typeof item === "object" && item !== null) nested = true;
      else if (item !== previous[index]) same = false;
    }
    if (same && !nested) return previous;
    const prefix = schema.prefixItems as ShapeNode[] | undefined;
    const rest = (schema.items ?? true) as ShapeNode | boolean;
    let byId: Map<unknown, unknown> | undefined;
    const items = next.map((item: unknown, index) => {
      const id = idOfItem(item);
      let counterpart: unknown = previous[index];
      if (typeof id === "string" && idOfItem(counterpart) !== id) {
        byId ??= new Map(
          previous.map((other: unknown) => [idOfItem(other), other]),
        );
        counterpart = byId.get(id);
      }
      const field =
        prefix !== undefined && index < prefix.length ? prefix[index] : rest;
      const shared =
        counterpart === undefined ? item : shareAt(field, counterpart, item);
      if (shared !== previous[index]) same = false;
      return shared;
    });
    return same ? previous : items;
  }
  if (Array.isArray(previous) || !isRecord(next) || !isRecord(previous))
    return next;
  const properties = (schema.properties ?? {}) as Record<string, ShapeNode>;
  const extra = (schema.additionalProperties ?? true) as ShapeNode | boolean;
  const fieldOf = (key: string) =>
    Object.hasOwn(properties, key) ? properties[key] : extra;
  let same = true;
  const read: Record<string, unknown> = {};
  for (const key of Object.keys(next)) {
    const value = next[key];
    if (value === undefined) continue;
    const before = previous[key];
    if (before === undefined) {
      if (!isFieldDefault(fieldOf(key), value)) same = false;
      read[key] = value;
      continue;
    }
    const shared = shareAt(fieldOf(key), before, value);
    if (shared !== before) same = false;
    read[key] = shared;
  }
  for (const key of Object.keys(previous))
    if (next[key] === undefined && !isFieldDefault(fieldOf(key), previous[key]))
      same = false;
  return same ? previous : read;
}
