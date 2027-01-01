import {
  MAX_PROJECT_JSON_BYTES,
  TICKS_PER_SECOND,
} from "../generated/project-schema.js";
import { PROJECT_SHAPE } from "../generated/project-shape.js";
import {
  hasLoneSurrogate,
  MAX_JSON_DEPTH,
  type JsonSpelling,
} from "../json-text.js";
import {
  parseHex,
  parseInsets,
  parseLength,
  parseOffset,
  parsePlacement,
  parseSize,
  parseTrackList,
  type Parsed,
} from "../layout-values.js";
import {
  finiteNumber,
  isRecord,
  sealFresh,
  sealed,
  validFrameRate,
  exceedsBytes,
} from "./primitives.js";

const readShapes = new WeakMap<object, { node: ShapeNode; read: unknown }>();

function rememberShape(node: ShapeNode, value: object, read: unknown): void {
  if (!sealed(value)) return;
  if (read !== value) {
    if (typeof read !== "object" || read === null) return;
    if (!sealFresh(read) && !sealed(read)) return;
  }
  readShapes.set(value, { node, read });
}

// The engine measures UTF-8 bytes. Each UTF-16 unit encodes to 1 to 3 bytes, so most documents
// are decided without encoding the whole string.
export function exceedsParseBudget(json: string): boolean {
  if (json.length > MAX_PROJECT_JSON_BYTES) return true;
  if (json.length * 3 <= MAX_PROJECT_JSON_BYTES) return false;
  return new TextEncoder().encode(json).length > MAX_PROJECT_JSON_BYTES;
}

export type ShapeNode = Readonly<Record<string, unknown>>;

export const shapeRoot = PROJECT_SHAPE as ShapeNode;

/**
 * Walks the generated schema and returns shape problems plus the document as the engine reads it,
 * with `format: "float"` numbers rounded to 32 bits. Reports at most one problem per value. The
 * walk must cover exactly the keywords the generator emits.
 */
export function shapeProblems(
  value: unknown,
  spelling: JsonSpelling | undefined,
  reuse: boolean,
): { problems: string[]; read: unknown } {
  const problems: string[] = [];
  reusingShapes = reuse;
  try {
    const read = checkShape(shapeRoot, value, "project", problems, spelling);
    return { problems: tooDeep ? [TOO_DEEP] : problems, read };
  } finally {
    reusingShapes = false;
    shapeDepth = 0;
    tooDeep = false;
  }
}

let reusingShapes = false;

export function withReusingShapes<T>(reuse: boolean, walk: () => T): T {
  const previous = reusingShapes;
  reusingShapes = reuse;
  try {
    return walk();
  } finally {
    reusingShapes = previous;
  }
}

// Arrays and objects the shape walk is inside; past `MAX_JSON_DEPTH` it stops descending.
let shapeDepth = 0;

let tooDeep = false;

export const TOO_DEEP = `project JSON nests deeper than ${MAX_JSON_DEPTH} levels`;

/** Runs `walk` one container deeper, or reports the depth problem without running it. */
function nested<T>(value: T, problems: string[], walk: () => T): T {
  if (tooDeep || shapeDepth >= MAX_JSON_DEPTH) {
    tooDeep = true;
    problems.push(TOO_DEEP);
    return value;
  }
  shapeDepth += 1;
  try {
    return walk();
  } finally {
    shapeDepth -= 1;
  }
}

// Cross-field rules the schema cannot state but the engine's parser enforces.
const FRAME_RATE_SHAPE = (shapeRoot.$defs as Record<string, ShapeNode>)
  .FrameRate;

const TIME_RANGE_SHAPE = (shapeRoot.$defs as Record<string, ShapeNode>)
  .TimeRange;

const EFFECT_KEYFRAME_SHAPE = (shapeRoot.$defs as Record<string, ShapeNode>)
  .Keyframe_EffectValue;

const EFFECT_ANIMATION_SHAPE = (shapeRoot.$defs as Record<string, ShapeNode>)
  .Animated_EffectValue;

// Mirrors `AnimatedValue::extrapolates` for effect values.
function effectExtrapolationProblem(
  value: unknown,
  path: string,
  problems: string[],
): void {
  if (!isRecord(value) || value.mode !== "keyframes") return;
  const types = (value.keyframes as readonly Record<string, ShapeNode>[]).map(
    (keyframe) => keyframe.value.type,
  );
  for (const side of ["before", "after"]) {
    const word = value[side];
    if (
      word === "linear" &&
      types.some((type) => type === "enum" || type === "bool")
    ) {
      problems.push(
        `${path}.${side} must not be "linear" for values that only hold`,
      );
      return;
    }
    if (
      word === "repeat_offset" &&
      types.some((type) => !["float", "vec2", "vec4"].includes(type as string))
    ) {
      problems.push(
        `${path}.${side} must not be "repeat_offset" for values without a difference to add`,
      );
      return;
    }
  }
}

export function resolveShape(node: ShapeNode): ShapeNode {
  let current = node;
  while (typeof current.$ref === "string") {
    const name = current.$ref.slice("#/$defs/".length);
    current = (shapeRoot.$defs as Record<string, ShapeNode>)[name];
  }
  return current;
}

function describeValue(value: unknown): string {
  return JSON.stringify(value) ?? String(value);
}

// Ranges of the Rust integer types behind each schema `format`.
const INTEGER_FORMATS: Readonly<
  Record<string, { readonly min: bigint; readonly max: bigint }>
> = {
  uint16: { min: 0n, max: 2n ** 16n - 1n },
  uint32: { min: 0n, max: 2n ** 32n - 1n },
  uint64: { min: 0n, max: 2n ** 64n - 1n },
  int64: { min: -(2n ** 63n), max: 2n ** 63n - 1n },
};

/**
 * Checks `value` against `node` and returns it as the engine reads it. `texts` are the source
 * spellings of a number its value does not round-trip (`JsonSpelling.numbers`).
 */
export function checkShape(
  node: ShapeNode,
  value: unknown,
  path: string,
  problems: string[],
  spelling: JsonSpelling | undefined,
  texts?: readonly string[],
): unknown {
  if (!reusingShapes || typeof value !== "object" || value === null)
    return walkShape(node, value, path, problems, spelling, texts);
  const known = readShapes.get(value);
  if (known?.node === node) return known.read;
  const before = problems.length;
  const read = walkShape(node, value, path, problems, spelling, texts);
  if (problems.length === before && Object.isFrozen(value))
    rememberShape(node, value, read);
  return read;
}

// Defs with CSS-style or alternative spellings are normalized to one form, with problems worded
// as `alpha2_model::layout_values` words them.
export const SHAPE_DEFS = shapeRoot.$defs as Record<string, ShapeNode>;

const STYLED_SHAPES = new Set(
  Object.entries(SHAPE_DEFS)
    .filter(([name]) => name.startsWith("Styled_"))
    .map(([, shape]) => shape),
);

type ShapeReader = (
  value: unknown,
  path: string,
  problems: string[],
  spelling: JsonSpelling | undefined,
) => unknown;

function parsedOr<T>(
  parsed: Parsed<T>,
  path: string,
  problems: string[],
  value: unknown,
): unknown {
  if (parsed.ok) return parsed.value;
  problems.push(`${path}: ${parsed.error}`);
  return value;
}

// A number is a fraction; a string is `"<n>px"` or, with `percent`, `"<n>%"`.
function readLayoutLength(percent: boolean): ShapeReader {
  return (value, path, problems) => {
    if (typeof value === "number")
      return { unit: "fraction", value: Math.fround(value) };
    if (typeof value === "string")
      return parsedOr(
        percent ? parseLength(value) : parseSize(value),
        path,
        problems,
        value,
      );
    problems.push(`${path} must be number or string`);
    return value;
  };
}

function readFields(
  value: Record<string, unknown>,
  path: string,
  problems: string[],
  fields: readonly string[],
  required: boolean,
  read: ShapeReader,
  spelling: JsonSpelling | undefined,
): Record<string, unknown> {
  for (const name of spelling?.repeated.get(value) ?? []) {
    if (fields.includes(name))
      problems.push(`${path} has duplicate field ${describeValue(name)}`);
  }
  for (const key of Object.keys(value)) {
    if (!fields.includes(key))
      problems.push(`${path} has unknown field ${describeValue(key)}`);
  }
  const out: Record<string, unknown> = {};
  for (const field of fields) {
    if (value[field] === undefined) {
      if (required) problems.push(`${path}.${field} is required`);
      else out[field] = { unit: "fraction", value: 0 };
      continue;
    }
    out[field] = read(value[field], `${path}.${field}`, problems, spelling);
  }
  return out;
}

const readSize = readLayoutLength(false);

const SIDES = ["top", "right", "bottom", "left"] as const;

const SHAPE_READERS = new Map<ShapeNode, ShapeReader>([
  [
    SHAPE_DEFS.Rgba,
    (value, path, problems, spelling) => {
      if (typeof value === "string")
        return parsedOr(parseHex(value), path, problems, value);
      const object = (SHAPE_DEFS.Rgba.anyOf as ShapeNode[])[0];
      return checkShape(object, value, path, problems, spelling);
    },
  ],
  [
    SHAPE_DEFS.Paint,
    (value, path, problems, spelling) => {
      // An untagged color paints solid.
      if (
        typeof value === "string" ||
        (isRecord(value) && !("type" in value))
      ) {
        const color = checkShape(
          SHAPE_DEFS.Rgba,
          value,
          path,
          problems,
          spelling,
        );
        return { type: "solid", color };
      }
      const tagged = (SHAPE_DEFS.Paint.oneOf as ShapeNode[]).filter(
        (variant) => variant.$ref === undefined,
      );
      return checkVariants(tagged, value, path, problems, spelling, undefined);
    },
  ],
  [SHAPE_DEFS.LayoutLength, readLayoutLength(true)],
  [SHAPE_DEFS.LayoutSize, readSize],
  [
    SHAPE_DEFS.Insets,
    (value, path, problems, spelling) => {
      const sides = (lengths: readonly unknown[]) =>
        Object.fromEntries(SIDES.map((side, index) => [side, lengths[index]]));
      if (typeof value === "number")
        return sides(
          Array(4).fill({ unit: "fraction", value: Math.fround(value) }),
        );
      if (typeof value === "string") {
        const parsed = parseInsets(value);
        return parsed.ok
          ? sides(parsed.value)
          : parsedOr(parsed, path, problems, value);
      }
      if (isRecord(value))
        return readFields(
          value,
          path,
          problems,
          SIDES,
          false,
          readSize,
          spelling,
        );
      problems.push(`${path} must be number, string, or object`);
      return value;
    },
  ],
  [
    SHAPE_DEFS.LayoutOffset,
    (value, path, problems, spelling) => {
      if (typeof value === "string")
        return parsedOr(parseOffset(value), path, problems, value);
      if (isRecord(value))
        return readFields(
          value,
          path,
          problems,
          ["x", "y"],
          true,
          readSize,
          spelling,
        );
      problems.push(`${path} must be string or object`);
      return value;
    },
  ],
  [
    SHAPE_DEFS.TrackList,
    (value, path, problems) => {
      if (typeof value === "string")
        return parsedOr(parseTrackList(value), path, problems, value);
      problems.push(`${path} must be string`);
      return value;
    },
  ],
  [
    SHAPE_DEFS.GridPlacement,
    (value, path, problems) => {
      if (typeof value === "number" || typeof value === "string")
        return parsedOr(parsePlacement(value), path, problems, value);
      problems.push(`${path} must be integer or string`);
      return value;
    },
  ],
]);

function walkShape(
  node: ShapeNode,
  value: unknown,
  path: string,
  problems: string[],
  spelling: JsonSpelling | undefined,
  texts?: readonly string[],
): unknown {
  const schema = resolveShape(node);
  const reader = SHAPE_READERS.get(schema);
  if (reader !== undefined) return reader(value, path, problems, spelling);
  const variants = (schema.oneOf ?? schema.anyOf) as ShapeNode[] | undefined;
  if (variants !== undefined) {
    const before = problems.length;
    const read = checkVariants(
      variants,
      value,
      path,
      problems,
      spelling,
      texts,
    );
    if (schema === EFFECT_ANIMATION_SHAPE && problems.length === before)
      effectExtrapolationProblem(value, path, problems);
    if (
      STYLED_SHAPES.has(schema) &&
      problems.length === before &&
      isRecord(value) &&
      value.mode === "keyframes" &&
      (value.keyframes as readonly unknown[]).length === 0
    )
      problems.push(`${path}.keyframes must have at least 1 items`);
    return read;
  }
  if ("const" in schema && value !== schema.const) {
    problems.push(`${path} must be ${describeValue(schema.const)}`);
    return value;
  }
  if (Array.isArray(schema.enum) && !schema.enum.includes(value)) {
    problems.push(
      `${path} must be one of ${schema.enum.map(describeValue).join(", ")}`,
    );
    return value;
  }
  const types = Array.isArray(schema.type) ? schema.type : [schema.type];
  if (schema.type !== undefined && !types.some((type) => isType(type, value))) {
    problems.push(`${path} must be ${types.join(" or ")}`);
    return value;
  }
  if (
    typeof value === "number" &&
    types.includes("integer") &&
    !types.includes("number")
  ) {
    checkInteger(schema, value, texts, path, problems);
    return value;
  }
  if (typeof value === "number") {
    const read = schema.format === "float" ? Math.fround(value) : value;
    if (typeof schema.minimum === "number" && read < schema.minimum) {
      problems.push(`${path} must be at least ${schema.minimum}`);
    }
    if (typeof schema.maximum === "number" && read > schema.maximum) {
      problems.push(`${path} must be at most ${schema.maximum}`);
    }
    return read;
  } else if (typeof value === "string") {
    if (
      typeof schema.minLength === "number" &&
      value.length < schema.minLength
    ) {
      problems.push(`${path} must not be empty`);
    }
    if (
      typeof schema.maxLength === "number" &&
      exceedsBytes(value, schema.maxLength)
    ) {
      problems.push(`${path} must have at most ${schema.maxLength} bytes`);
    }
    if (
      typeof schema.pattern === "string" &&
      !new RegExp(schema.pattern, "u").test(value)
    ) {
      problems.push(`${path} must match ${schema.pattern}`);
    }
    if (hasLoneSurrogate(value)) {
      problems.push(`${path} must be well-formed Unicode`);
    }
  } else if (Array.isArray(value)) {
    return nested<unknown>(value, problems, () =>
      checkArrayShape(schema, value, path, problems, spelling),
    );
  } else if (isRecord(value)) {
    const before = problems.length;
    const read = nested<unknown>(value, problems, () =>
      checkObjectShape(schema, value, path, problems, spelling),
    );
    if (
      schema === FRAME_RATE_SHAPE &&
      problems.length === before &&
      !validFrameRate(value)
    ) {
      problems.push(
        `${path} must be at most ${TICKS_PER_SECOND} frames per second, one frame per tick`,
      );
    }
    if (
      schema === TIME_RANGE_SHAPE &&
      problems.length === before &&
      isRecord(read) &&
      (read.end as number) < (read.start as number)
    ) {
      problems.push(`${path}.end must not precede its start`);
    }
    if (
      schema === EFFECT_KEYFRAME_SHAPE &&
      problems.length === before &&
      (value.interpolation as ShapeNode).type === "value_bezier" &&
      (value.value as ShapeNode).type !== "float"
    ) {
      problems.push(
        `${path}.interpolation must be a timing curve between values that are not float`,
      );
    }
    return read;
  }
  return value;
}

interface IntegerBounds {
  readonly min?: bigint;
  readonly max?: bigint;
}

const integerBoundsByShape = new WeakMap<ShapeNode, IntegerBounds>();

function integerBounds(schema: ShapeNode): IntegerBounds {
  let bounds = integerBoundsByShape.get(schema);
  if (bounds) return bounds;
  const range = INTEGER_FORMATS[schema.format as string];
  let min = range?.min;
  let max = range?.max;
  if (typeof schema.minimum === "number") {
    const bound = BigInt(Math.ceil(schema.minimum));
    if (min === undefined || bound > min) min = bound;
  }
  if (typeof schema.maximum === "number") {
    const bound = BigInt(Math.floor(schema.maximum));
    if (max === undefined || bound < max) max = bound;
  }
  bounds = { min, max };
  integerBoundsByShape.set(schema, bounds);
  return bounds;
}

// The engine refuses (never rounds) integers spelled with a fraction, exponent or `-0`, and those
// outside the schema bounds or `format` range.
function checkInteger(
  schema: ShapeNode,
  value: number,
  texts: readonly string[] | undefined,
  path: string,
  problems: string[],
): void {
  const { min, max } = integerBounds(schema);
  // A safe integer's value decides; otherwise the spelling the engine would read decides.
  if (texts === undefined && Number.isSafeInteger(value)) {
    if (min !== undefined && value < Number(min)) {
      problems.push(`${path} must be at least ${min}`);
    } else if (max !== undefined && value > Number(max)) {
      problems.push(`${path} must be at most ${max}`);
    }
    return;
  }
  for (const text of texts ?? [JSON.stringify(value)]) {
    if (/[.eE]/.test(text) || text === "-0") {
      problems.push(
        `${path} must be an integer written without a fraction or exponent`,
      );
      return;
    }
    const integer = BigInt(text);
    if (min !== undefined && integer < min) {
      problems.push(`${path} must be at least ${min}`);
      return;
    }
    if (max !== undefined && integer > max) {
      problems.push(`${path} must be at most ${max}`);
      return;
    }
  }
}

function isType(type: unknown, value: unknown): boolean {
  switch (type) {
    case "null":
      return value === null;
    case "boolean":
      return typeof value === "boolean";
    case "string":
      return typeof value === "string";
    case "integer":
      return Number.isInteger(value);
    case "number":
      return finiteNumber(value);
    case "array":
      return Array.isArray(value);
    case "object":
      return isRecord(value);
    default:
      return false;
  }
}

function checkVariants(
  variants: readonly ShapeNode[],
  value: unknown,
  path: string,
  problems: string[],
  spelling: JsonSpelling | undefined,
  texts: readonly string[] | undefined,
): unknown {
  // The first fitting form wins. When none fits, report against the form the value meant.
  const tried: string[][] = [];
  for (const variant of variants) {
    const found: string[] = [];
    const read = checkShape(variant, value, path, found, spelling, texts);
    if (found.length === 0) return read;
    tried.push(found);
  }
  const resolved = variants.map(resolveShape);
  if (resolved.every((variant) => "const" in variant)) {
    const values = resolved.map((variant) => describeValue(variant.const));
    problems.push(`${path} must be one of ${values.join(", ")}`);
    return value;
  }
  const present = resolved.flatMap((variant, index) =>
    variant.type === "null" ? [] : [index],
  );
  if (value !== null && present.length === 1) {
    for (const problem of tried[present[0]]) problems.push(problem);
    return value;
  }
  const tag = tagName(resolved);
  if (tag !== undefined && isRecord(value)) {
    const index = resolved.findIndex(
      (variant) =>
        (variant.properties as Record<string, ShapeNode>)[tag].const ===
        value[tag],
    );
    if (index >= 0) {
      for (const problem of tried[index]) problems.push(problem);
      return value;
    }
    const tags = resolved.map((variant) =>
      describeValue(
        (variant.properties as Record<string, ShapeNode>)[tag].const,
      ),
    );
    problems.push(`${path}.${tag} must be one of ${tags.join(", ")}`);
    return value;
  }
  problems.push(`${path} matches none of its allowed forms`);
  return value;
}

function tagName(variants: readonly ShapeNode[]): string | undefined {
  const first = variants[0]?.properties;
  if (!isRecord(first)) return undefined;
  return Object.keys(first).find((name) =>
    variants.every((variant) => {
      const properties = variant.properties;
      return (
        isRecord(properties) &&
        isRecord(properties[name]) &&
        "const" in properties[name]
      );
    }),
  );
}

function checkArrayShape(
  schema: ShapeNode,
  value: readonly unknown[],
  path: string,
  problems: string[],
  spelling: JsonSpelling | undefined,
): unknown[] {
  const numbers = spelling?.numbers.get(value);
  if (typeof schema.minItems === "number" && value.length < schema.minItems) {
    problems.push(`${path} must have at least ${schema.minItems} items`);
  }
  if (typeof schema.maxItems === "number" && value.length > schema.maxItems) {
    problems.push(`${path} must have at most ${schema.maxItems} items`);
  }
  const prefix = (schema.prefixItems ?? []) as readonly ShapeNode[];
  const scalar =
    prefix.length === 0 && schema.items !== undefined
      ? plainScalar(schema.items as ShapeNode)
      : undefined;
  let changed = false;
  // By index rather than `map`, so a hole is read as `undefined` and fails its item shape.
  const read: unknown[] = [];
  for (let index = 0; index < value.length; index += 1) {
    const item = value[index];
    // Valid numbers of a plain number schema need no path or generic walk.
    const quick = scalar?.(item, numbers?.get(index));
    if (quick !== undefined) {
      if (quick !== item) changed = true;
      read.push(quick);
      continue;
    }
    const itemSchema = prefix[index] ?? (schema.items as ShapeNode | undefined);
    if (itemSchema === undefined) {
      read.push(item);
      continue;
    }
    const itemRead = checkShape(
      itemSchema,
      item,
      `${path}[${index}]`,
      problems,
      spelling,
      numbers?.get(index),
    );
    if (itemRead !== item) changed = true;
    read.push(itemRead);
  }
  return !changed && reusingShapes && sealed(value)
    ? (value as unknown[])
    : read;
}

/**
 * For an item schema that is only a number, integer or null type, a reader that returns a valid
 * item as the generic walk reads it, and `undefined` for anything it leaves to that walk.
 */
function plainScalar(
  node: ShapeNode,
): ((item: unknown, texts?: readonly string[]) => unknown) | undefined {
  const known = plainScalars.get(node);
  if (known !== undefined || plainScalars.has(node)) return known ?? undefined;
  const schema = resolveShape(node);
  const types = Array.isArray(schema.type) ? schema.type : [schema.type];
  const plain =
    !SHAPE_READERS.has(schema) &&
    schema.oneOf === undefined &&
    schema.anyOf === undefined &&
    !("const" in schema) &&
    schema.enum === undefined &&
    schema.minimum === undefined &&
    schema.maximum === undefined &&
    types.every(
      (type) => type === "number" || type === "integer" || type === "null",
    ) &&
    !(types.includes("number") && types.includes("integer"));
  let reader:
    ((item: unknown, texts?: readonly string[]) => unknown) | undefined;
  if (plain) {
    const nullable = types.includes("null");
    const float = schema.format === "float";
    const { min, max } = types.includes("integer")
      ? integerBounds(schema)
      : { min: undefined, max: undefined };
    const low = min === undefined ? -Infinity : Number(min);
    const high = max === undefined ? Infinity : Number(max);
    reader = types.includes("integer")
      ? (item, texts) =>
          (nullable && item === null) ||
          (texts === undefined &&
            Number.isSafeInteger(item) &&
            (item as number) >= low &&
            (item as number) <= high)
            ? item
            : undefined
      : (item) =>
          nullable && item === null
            ? item
            : typeof item === "number" && Number.isFinite(item)
              ? float
                ? Math.fround(item)
                : item
              : undefined;
  }
  plainScalars.set(node, reader);
  return reader;
}

const plainScalars = new Map<
  ShapeNode,
  ((item: unknown, texts?: readonly string[]) => unknown) | undefined
>();

const FIELDS_NULL_CLEARS = new Map<ShapeNode, readonly string[]>([
  [SHAPE_DEFS.TextRunStyle, ["font_family"]],
  [
    SHAPE_DEFS.TextStylePatch,
    [
      "font_family",
      "max_height",
      "font_size_fit",
      "line_clamp",
      "background",
      "highlight",
    ],
  ],
]);

function nullIsAbsent(
  schema: ShapeNode,
  name: string,
  property: ShapeNode,
): boolean {
  return (
    (property.default ?? null) === null &&
    !FIELDS_NULL_CLEARS.get(schema)?.includes(name)
  );
}

function checkFreeForm(value: unknown, path: string, problems: string[]): void {
  if (typeof value === "string") {
    if (hasLoneSurrogate(value))
      problems.push(`${path} must be well-formed Unicode`);
  } else if (typeof value === "number") {
    if (!Number.isFinite(value)) problems.push(`${path} must be number`);
  } else if (Array.isArray(value)) {
    const items: readonly unknown[] = value;
    nested(items, problems, () => {
      for (let index = 0; index < items.length; index += 1)
        checkFreeForm(items[index], `${path}[${index}]`, problems);
      return items;
    });
  } else if (isRecord(value)) {
    nested(value, problems, () => {
      for (const [name, item] of Object.entries(value)) {
        if (hasLoneSurrogate(name))
          problems.push(`${path} has a key that is not well-formed Unicode`);
        checkFreeForm(item, `${path}.${name}`, problems);
      }
      return value;
    });
  }
}

function checkObjectShape(
  schema: ShapeNode,
  value: Readonly<Record<string, unknown>>,
  path: string,
  problems: string[],
  spelling: JsonSpelling | undefined,
): Record<string, unknown> {
  const properties = (schema.properties ?? {}) as Record<string, ShapeNode>;
  // A map (`additionalProperties`) keeps the last repeated key, as `JSON.parse` does.
  for (const name of spelling?.repeated.get(value) ?? []) {
    if (Object.hasOwn(properties, name)) {
      problems.push(`${path} has duplicate field ${describeValue(name)}`);
    }
  }
  const numbers = spelling?.numbers.get(value);
  // `JSON.stringify` drops `undefined`, so it counts as omitted.
  for (const name of (schema.required ?? []) as readonly string[]) {
    if (value[name] === undefined) problems.push(`${path}.${name} is required`);
  }
  if (typeof schema.maxProperties === "number") {
    const present = Object.values(value).filter((item) => item !== undefined);
    if (present.length > schema.maxProperties) {
      problems.push(
        `${path} must have at most ${schema.maxProperties} properties`,
      );
    }
  }
  const extra = schema.additionalProperties;
  const read: Record<string, unknown> = {};
  // Assigning `__proto__` would replace the copy's prototype instead of adding the key.
  const keep = (name: string, item: unknown) => {
    if (name === "__proto__") {
      Object.defineProperty(read, name, {
        value: item,
        enumerable: true,
        writable: true,
        configurable: true,
      });
    } else {
      read[name] = item;
    }
  };
  let changed = false;
  for (const [name, item] of Object.entries(value)) {
    if (item === undefined) {
      changed = true;
      continue;
    }
    const property = Object.hasOwn(properties, name)
      ? properties[name]
      : undefined;
    const texts = numbers?.get(name);
    if (property !== undefined) {
      const itemRead = checkShape(
        property,
        item,
        `${path}.${name}`,
        problems,
        spelling,
        texts,
      );
      if (itemRead === null && nullIsAbsent(schema, name, property)) {
        changed = true;
        continue;
      }
      if (itemRead !== item) changed = true;
      keep(name, itemRead);
    } else if (extra === false) {
      problems.push(`${path} has unknown field ${describeValue(name)}`);
    } else if (isRecord(extra)) {
      if (hasLoneSurrogate(name)) {
        problems.push(`${path} has a key that is not well-formed Unicode`);
      }
      const itemRead = checkShape(
        extra,
        item,
        `${path}.${name}`,
        problems,
        spelling,
        texts,
      );
      if (itemRead !== item) changed = true;
      keep(name, itemRead);
    } else {
      if (extra === true) {
        if (hasLoneSurrogate(name))
          problems.push(`${path} has a key that is not well-formed Unicode`);
        checkFreeForm(item, `${path}.${name}`, problems);
      }
      keep(name, item);
    }
  }
  return !changed && reusingShapes && sealed(value) ? value : read;
}
