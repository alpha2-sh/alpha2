import {
  MAX_CLIP_MASKS,
  MAX_DASH_ENTRIES,
  MAX_FLEX_FACTOR,
  MAX_PATH_SUBPATHS,
  MAX_PATH_VERTICES,
  MAX_POLYSTAR_POINTS,
  MAX_SHAPE_DEPTH,
  MAX_SHAPE_ITEMS,
  MIN_POLYSTAR_POINTS,
  type Vec2,
} from "../generated/project-schema.js";
import {
  animationValues,
  finiteNumber,
  isRecord,
  splitChannels,
  text,
  validPaint,
  validScalarAnimation,
  validVec2,
  validVec2Animation,
} from "./primitives.js";

export function validVisual(visual: unknown): boolean {
  if (visual === undefined) return true;
  return (
    isRecord(visual) &&
    (visual.anchor === undefined || validVec2(visual.anchor)) &&
    (visual.position === undefined || validPointAnimation(visual.position)) &&
    (visual.scale === undefined || validVec2Animation(visual.scale)) &&
    (visual.rotation_degrees === undefined ||
      validScalarAnimation(visual.rotation_degrees)) &&
    (visual.opacity === undefined || validScalarAnimation(visual.opacity, 0, 1))
  );
}

export interface ShapeIssue {
  readonly at: string;
  readonly problem: string;
}

/** Mirrors `ShapeProblem`'s wording. */
export const SHAPE_PROBLEM = {
  tooManyItems: "has more items than a shapes generator may hold",
  tooDeep: "nests groups too deeply",
  pathTooLarge: "has more subpaths or vertices than a path may hold",
  invalidDash: "has an invalid dash pattern",
  invalidKeyframes: "has invalid keyframes",
  outOfRange: "has a value out of range",
  pathKeyframesDiffer: "has path keyframes that differ in structure",
  paintKeyframesDiffer: "has paint keyframes that differ in kind or stops",
  pathDataOutsideMask: "follows data, which only a mask's path may",
  pathRepeatsAChannel: "names a vertex's channel more than once",
} as const;

export function generatorShapeIssue(
  generator: unknown,
): ShapeIssue | undefined {
  return isRecord(generator) && generator.type === "shapes"
    ? shapeItemsIssue(generator.items)
    : undefined;
}

export function shapeProblem(owner: string, issue: ShapeIssue): string {
  return `${owner} has an invalid shape: ${issue.at} ${issue.problem}`;
}

/** Mirrors `validate_shape_items`: the first problem of a content tree in document order. */
export function shapeItemsIssue(items: unknown): ShapeIssue | undefined {
  const counted = { count: 0 };
  return shapeGroupIssue(items, "items", 1, counted);
}

export function shapeGroupIssue(
  items: unknown,
  at: string,
  depth: number,
  counted: { count: number },
): ShapeIssue | undefined {
  if (depth > MAX_SHAPE_DEPTH) return { at, problem: SHAPE_PROBLEM.tooDeep };
  const list = Array.isArray(items) ? (items as readonly unknown[]) : [];
  for (const [index, item] of list.entries()) {
    const here = `${at}[${index}]`;
    counted.count += 1;
    if (counted.count > MAX_SHAPE_ITEMS) {
      return { at: here, problem: SHAPE_PROBLEM.tooManyItems };
    }
    const issue = shapeItemIssue(item, here, depth, counted);
    if (issue) return issue;
  }
  return undefined;
}

function shapeItemIssue(
  item: unknown,
  at: string,
  depth: number,
  counted: { count: number },
): ShapeIssue | undefined {
  if (!isRecord(item)) return { at, problem: SHAPE_PROBLEM.outOfRange };
  switch (item.type) {
    case "group":
      return (
        shapeTransformIssue(item.transform, `${at}.transform`) ??
        shapeGroupIssue(item.items, `${at}.items`, depth + 1, counted)
      );
    case "rectangle":
    case "ellipse":
    case "polystar":
    case "path":
      return isRecord(item.path) && item.path.mode === "data"
        ? { at: `${at}.path`, problem: SHAPE_PROBLEM.pathDataOutsideMask }
        : shapeGeometryIssue(item, at);
    case "fill":
      return (
        animatedPaintIssue(item.paint, `${at}.paint`) ??
        shapeScalarIssue(item.opacity, `${at}.opacity`, unitValue)
      );
    case "stroke":
      return strokeIssue(item, at);
    case "trim":
      return (
        shapeScalarIssue(item.start, `${at}.start`, unitValue) ??
        shapeScalarIssue(item.end, `${at}.end`, unitValue) ??
        shapeScalarIssue(item.offset, `${at}.offset`, anyValue)
      );
    default:
      return { at, problem: SHAPE_PROBLEM.outOfRange };
  }
}

export const unitValue = (value: number): boolean => value >= 0 && value <= 1;

export const nonNegativeValue = (value: number): boolean => value >= 0;

export const flexFactor = (value: number): boolean =>
  value >= 0 && value <= MAX_FLEX_FACTOR;

export const anyValue = (): boolean => true;

// Keyframe problems first, then values. A missing value takes its (valid) default.
function shapeScalarIssue(
  animation: unknown,
  at: string,
  check: (value: number) => boolean,
): ShapeIssue | undefined {
  if (animation === undefined) return undefined;
  const values = animationValues<unknown>(animation);
  if (values === undefined) {
    return { at, problem: SHAPE_PROBLEM.invalidKeyframes };
  }
  return values.every((value) => finiteNumber(value) && check(value))
    ? undefined
    : { at, problem: SHAPE_PROBLEM.outOfRange };
}

function shapeVec2Issue(
  animation: unknown,
  at: string,
  check: (value: Vec2) => boolean,
): ShapeIssue | undefined {
  if (animation === undefined) return undefined;
  const channels = splitChannels(animation);
  if (channels !== undefined)
    return splitIssue(channels, at, (value) => check({ x: value, y: value }));
  const values = animationValues<unknown>(animation);
  if (values === undefined) {
    return { at, problem: SHAPE_PROBLEM.invalidKeyframes };
  }
  return values.every((value) => validVec2(value) && check(value as Vec2))
    ? undefined
    : { at, problem: SHAPE_PROBLEM.outOfRange };
}

/** Mirrors `split` in the model's value checks. */
function splitIssue(
  channels: readonly unknown[],
  at: string,
  check: (value: number) => boolean,
): ShapeIssue | undefined {
  if (channels.length !== 2) return { at, problem: SHAPE_PROBLEM.outOfRange };
  for (const [index, channel] of channels.entries()) {
    const values = animationValues<unknown>(channel);
    const here = `${at}.channels[${index}]`;
    if (values === undefined)
      return { at: here, problem: SHAPE_PROBLEM.invalidKeyframes };
    if (!values.every((value) => finiteNumber(value) && check(value)))
      return { at: here, problem: SHAPE_PROBLEM.outOfRange };
  }
  return undefined;
}

/** Mirrors `valid_point_animation`. */
function validPointAnimation(animation: unknown): boolean {
  return shapePointIssue(animation, "") === undefined;
}

function shapePointIssue(
  animation: unknown,
  at: string,
): ShapeIssue | undefined {
  if (animation === undefined) return undefined;
  const channels = splitChannels(animation);
  if (channels !== undefined) return splitIssue(channels, at, () => true);
  if (isRecord(animation) && animation.mode === "path") {
    const subpaths = isRecord(animation.path) ? animation.path.subpaths : [];
    const vertices: readonly unknown[] =
      Array.isArray(subpaths) && isRecord(subpaths[0])
        ? ((subpaths[0].vertices as readonly unknown[] | undefined) ?? [])
        : [];
    const finite = vertices.every(
      (vertex) =>
        isRecord(vertex) &&
        validVec2(vertex.point) &&
        (vertex.in_tangent === undefined || validVec2(vertex.in_tangent)) &&
        (vertex.out_tangent === undefined || validVec2(vertex.out_tangent)),
    );
    if (!finite) return { at, problem: SHAPE_PROBLEM.outOfRange };
    return validScalarAnimation(animation.distance)
      ? undefined
      : { at: `${at}.distance`, problem: SHAPE_PROBLEM.invalidKeyframes };
  }
  const values = animationValues<unknown>(animation);
  if (values === undefined) {
    return { at, problem: SHAPE_PROBLEM.invalidKeyframes };
  }
  const keyframes =
    isRecord(animation) && Array.isArray(animation.keyframes)
      ? (animation.keyframes as readonly unknown[])
      : [];
  const tangents = keyframes.every(
    (keyframe) =>
      isRecord(keyframe) &&
      (keyframe.in_tangent === undefined || validVec2(keyframe.in_tangent)) &&
      (keyframe.out_tangent === undefined || validVec2(keyframe.out_tangent)),
  );
  return tangents && values.every(validVec2)
    ? undefined
    : { at, problem: SHAPE_PROBLEM.outOfRange };
}

const nonNegativeSize = (value: Vec2): boolean => value.x >= 0 && value.y >= 0;

/** Mirrors `ShapeGeometry::validate`. */
export function shapeGeometryIssue(
  geometry: Record<string, unknown>,
  at: string,
): ShapeIssue | undefined {
  switch (geometry.type) {
    case "rectangle":
      return (
        shapePointIssue(geometry.center, `${at}.center`) ??
        shapeVec2Issue(geometry.size, `${at}.size`, nonNegativeSize) ??
        shapeScalarIssue(
          geometry.corner_radius,
          `${at}.corner_radius`,
          nonNegativeValue,
        ) ??
        shapeScalarIssue(
          geometry.rotation_degrees,
          `${at}.rotation_degrees`,
          anyValue,
        )
      );
    case "ellipse":
      return (
        shapePointIssue(geometry.center, `${at}.center`) ??
        shapeVec2Issue(geometry.size, `${at}.size`, nonNegativeSize) ??
        shapeScalarIssue(
          geometry.rotation_degrees,
          `${at}.rotation_degrees`,
          anyValue,
        )
      );
    case "polystar":
      return (
        shapePointIssue(geometry.center, `${at}.center`) ??
        shapeScalarIssue(
          geometry.points,
          `${at}.points`,
          (points) =>
            points >= MIN_POLYSTAR_POINTS && points <= MAX_POLYSTAR_POINTS,
        ) ??
        shapeScalarIssue(
          geometry.outer_radius,
          `${at}.outer_radius`,
          nonNegativeValue,
        ) ??
        shapeScalarIssue(
          geometry.inner_radius,
          `${at}.inner_radius`,
          nonNegativeValue,
        ) ??
        shapeScalarIssue(
          geometry.outer_roundness,
          `${at}.outer_roundness`,
          unitValue,
        ) ??
        shapeScalarIssue(
          geometry.inner_roundness,
          `${at}.inner_roundness`,
          unitValue,
        ) ??
        shapeScalarIssue(
          geometry.rotation_degrees,
          `${at}.rotation_degrees`,
          anyValue,
        )
      );
    case "path":
      return isRecord(geometry.path) && geometry.path.mode === "data"
        ? pathDataIssue(geometry.path, `${at}.path`)
        : animatedPathIssue(geometry.path, `${at}.path`);
    default:
      return { at, problem: SHAPE_PROBLEM.outOfRange };
  }
}

function shapeTransformIssue(
  transform: unknown,
  at: string,
): ShapeIssue | undefined {
  if (!isRecord(transform)) return undefined;
  return (
    shapeVec2Issue(transform.anchor, `${at}.anchor`, () => true) ??
    shapePointIssue(transform.position, `${at}.position`) ??
    shapeVec2Issue(transform.scale, `${at}.scale`, () => true) ??
    shapeScalarIssue(
      transform.rotation_degrees,
      `${at}.rotation_degrees`,
      anyValue,
    ) ??
    shapeScalarIssue(transform.opacity, `${at}.opacity`, unitValue)
  );
}

function strokeIssue(
  stroke: Record<string, unknown>,
  at: string,
): ShapeIssue | undefined {
  const issue =
    animatedPaintIssue(stroke.paint, `${at}.paint`) ??
    shapeScalarIssue(stroke.width, `${at}.width`, nonNegativeValue) ??
    shapeScalarIssue(stroke.opacity, `${at}.opacity`, unitValue);
  if (issue) return issue;
  const miter = stroke.miter_limit ?? 4;
  if (!finiteNumber(miter) || miter < 1) {
    return { at: `${at}.miter_limit`, problem: SHAPE_PROBLEM.outOfRange };
  }
  if (stroke.dash == null) return undefined;
  const dash = isRecord(stroke.dash) ? stroke.dash : {};
  const pattern = Array.isArray(dash.pattern)
    ? (dash.pattern as readonly unknown[])
    : [];
  const patternAt = `${at}.dash.pattern`;
  if (pattern.length === 0 || pattern.length > MAX_DASH_ENTRIES) {
    return { at: patternAt, problem: SHAPE_PROBLEM.invalidDash };
  }
  for (const [index, entry] of pattern.entries()) {
    const entryIssue = shapeScalarIssue(
      entry,
      `${patternAt}[${index}]`,
      nonNegativeValue,
    );
    if (entryIssue) return entryIssue;
  }
  // The pattern needs some positive entry to have a length to repeat over.
  const positive = pattern.some((entry) =>
    (animationValues<number>(entry) ?? []).some((value) => value > 0),
  );
  if (!positive) return { at: patternAt, problem: SHAPE_PROBLEM.invalidDash };
  return shapeScalarIssue(dash.offset, `${at}.dash.offset`, anyValue);
}

function pathDataIssue(
  path: Record<string, unknown>,
  at: string,
): ShapeIssue | undefined {
  const channels = Array.isArray(path.channels) ? path.channels : [];
  return new Set(channels).size === channels.length
    ? undefined
    : { at, problem: SHAPE_PROBLEM.pathRepeatsAChannel };
}

function pathIssue(path: unknown, at: string): ShapeIssue | undefined {
  const subpaths =
    isRecord(path) && Array.isArray(path.subpaths)
      ? (path.subpaths as readonly unknown[])
      : [];
  let vertices = 0;
  for (const subpath of subpaths) {
    if (isRecord(subpath) && Array.isArray(subpath.vertices)) {
      vertices += subpath.vertices.length;
    }
  }
  if (subpaths.length > MAX_PATH_SUBPATHS || vertices > MAX_PATH_VERTICES) {
    return { at, problem: SHAPE_PROBLEM.pathTooLarge };
  }
  const finite = subpaths.every(
    (subpath) =>
      isRecord(subpath) &&
      Array.isArray(subpath.vertices) &&
      (subpath.vertices as readonly unknown[]).every(
        (vertex) =>
          isRecord(vertex) &&
          validVec2(vertex.point) &&
          (vertex.in_tangent === undefined || validVec2(vertex.in_tangent)) &&
          (vertex.out_tangent === undefined || validVec2(vertex.out_tangent)),
      ),
  );
  return finite ? undefined : { at, problem: SHAPE_PROBLEM.outOfRange };
}

// Path keyframes must share each subpath's closing and vertex count.
function pathStructure(path: unknown): string {
  const subpaths =
    isRecord(path) && Array.isArray(path.subpaths)
      ? (path.subpaths as readonly unknown[])
      : [];
  return subpaths
    .map((subpath) => {
      const record = isRecord(subpath) ? subpath : {};
      const count = Array.isArray(record.vertices) ? record.vertices.length : 0;
      return `${record.closed === true}:${count}`;
    })
    .join(",");
}

function animatedPathIssue(
  animation: unknown,
  at: string,
): ShapeIssue | undefined {
  if (isRecord(animation) && animation.mode === "constant") {
    return pathIssue(animation.value, at);
  }
  const values = animationValues<unknown>(animation);
  if (values === undefined) {
    return { at, problem: SHAPE_PROBLEM.invalidKeyframes };
  }
  for (const value of values) {
    const issue = pathIssue(value, at);
    if (issue) return issue;
  }
  const first = pathStructure(values[0]);
  return values.every((value) => pathStructure(value) === first)
    ? undefined
    : { at, problem: SHAPE_PROBLEM.pathKeyframesDiffer };
}

// Paint keyframes must share kind, stop count and gradient spread.
export function paintStructure(paint: unknown): string {
  const record = isRecord(paint) && "type" in paint ? paint : { type: "solid" };
  const stops = Array.isArray(record.stops) ? record.stops.length : 1;
  const spread =
    record.type === "linear_gradient" || record.type === "radial_gradient"
      ? text(record.spread ?? "pad")
      : "";
  return `${text(record.type)}:${stops}:${spread}`;
}

export function animatedPaintIssue(
  animation: unknown,
  at: string,
): ShapeIssue | undefined {
  if (isRecord(animation) && animation.mode === "constant") {
    return validPaint(animation.value)
      ? undefined
      : { at, problem: SHAPE_PROBLEM.outOfRange };
  }
  const values = animationValues<unknown>(animation);
  if (values === undefined) {
    return { at, problem: SHAPE_PROBLEM.invalidKeyframes };
  }
  if (!values.every(validPaint)) {
    return { at, problem: SHAPE_PROBLEM.outOfRange };
  }
  const first = paintStructure(values[0]);
  return values.every((value) => paintStructure(value) === first)
    ? undefined
    : { at, problem: SHAPE_PROBLEM.paintKeyframesDiffer };
}

export function validMaskCount(masks: unknown, trackKind: unknown): boolean {
  if (masks === undefined) return true;
  if (!Array.isArray(masks)) return false;
  if (masks.length === 0) return true;
  return trackKind === "video" && masks.length <= MAX_CLIP_MASKS;
}

/** Mirrors `validate_masks`. */
export function masksIssue(masks: unknown): ShapeIssue | undefined {
  if (!Array.isArray(masks)) return undefined;
  for (const [index, mask] of (masks as readonly unknown[]).entries()) {
    const at = `masks[${index}]`;
    if (!isRecord(mask)) return { at, problem: SHAPE_PROBLEM.outOfRange };
    const outline = isRecord(mask.shape) ? mask.shape : {};
    const issue = shapeGeometryIssue(outline, `${at}.shape`);
    if (issue) return issue;
    if (mask.feather !== undefined && !validScalarAnimation(mask.feather, 0)) {
      return { at: `${at}.feather`, problem: SHAPE_PROBLEM.outOfRange };
    }
  }
  return undefined;
}
