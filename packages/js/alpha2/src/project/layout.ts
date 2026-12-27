import type {
  GridEdge,
  Length,
  TrackBreadth,
  TrackComponent,
  TrackSize,
} from "../layout-values.js";
import {
  MAX_ASPECT_RATIO,
  MAX_FONT_FAMILY_BYTES,
  MAX_GRID_TRACKS,
  MAX_LAYOUT_DEPTH,
  MAX_LAYOUT_FONT_SIZE,
  MAX_LAYOUT_FRACTION,
  MAX_LAYOUT_ISOLATED,
  MAX_LAYOUT_NODES,
  MAX_LAYOUT_PERCENT,
  MAX_LAYOUT_PX,
  MAX_LAYOUT_TEXTS,
  MAX_LETTER_SPACING,
  MAX_LINE_HEIGHT,
  MAX_TEXT_CONTENT_BYTES,
  MIN_ASPECT_RATIO,
  MIN_LETTER_SPACING,
  MIN_LINE_HEIGHT,
} from "../generated/project-schema.js";
import {
  animatedPaintIssue,
  anyValue,
  flexFactor,
  nonNegativeValue,
  SHAPE_PROBLEM,
  shapeGeometryIssue,
  shapeGroupIssue,
  shapeProblem,
  unitValue,
  type ShapeIssue,
} from "./shapes.js";
import {
  animationValues,
  finiteNumber,
  firstPresent,
  isRecord,
  present,
  splitChannels,
  text,
  validVec2,
  type Canvas,
} from "./primitives.js";
import { EFFECT_BINDING_NAME } from "./effects.js";
import {
  invalidRunStyle,
  textFillSharesStructure,
  validAnimatorPivot,
  validEmbolden,
  validFontWeight,
  validLineClamp,
  validTextAnimators,
  validTextFillValues,
  validTextShadows,
  validTextStrokes,
  type FontSelection,
} from "./text.js";

/** Mirrors `LayoutProblem`'s wording. */
const LAYOUT_PROBLEM = {
  tooManyNodes: "has more nodes than a layout may hold",
  tooDeep: "nests nodes too deeply",
  tooManyTexts: "has more text nodes than a layout may hold",
  tooManyIsolated:
    "has more nodes with opacity, transforms, blend mode, clip path, or hidden overflow than a layout may hold",
  mixedContent: "has more than one of children, text, and shape",
  displayOnLeaf: "sets display on a node with text or shape content",
  containerFieldOnLeaf:
    "sets a container field on a node with text or shape content",
  rootItemField: "sets a size, margin, position, or item field on the root",
  gridFieldOnFlex: (field: string) =>
    `sets ${field}, a grid container field, without display grid`,
  flexFieldOnGrid: (field: string) =>
    `sets ${field}, a flex container field, on a grid container`,
  flexItemFieldInGrid: (field: string) =>
    `sets ${field}, a flex item field, in a grid container`,
  gridItemFieldInFlex: (field: string) =>
    `sets ${field}, a grid item field, in a flex container`,
  tooManyTracks: "has more than 64 tracks",
  repeatCount: "repeats tracks a number of times outside 1 to 64",
  repeatInAutoTracks: "uses repeat() in implicit track sizes",
  autoRepeatNeedsFixedTracks:
    "repeats auto-fill or auto-fit beside another, or with a track without a fixed size",
  gridLineOutOfRange:
    "names a grid line outside -65 to 65 or line 0, or a span outside 1 to 64",
  invalidKeyframes: "has invalid keyframes",
  outOfRange: "has a value out of range",
  lengthKeyframesDiffer: "has size keyframes that differ in kind",
  paintKeyframesDiffer: "has paint keyframes that differ in kind or stops",
  textKeyframesInterpolate: "has text keyframes that do not hold",
  textRunNotStatic: "has a run with a class, a time or a keyframed font scale",
  imageWithOtherContent: "has an image and children, text, or shape",
  containerFieldOnImage:
    "sets display or a container field on a node with an image",
  unknownImageInput: "shows an input its generator node does not name",
  imageWithoutInputs:
    "shows an image, which a generated source has no inputs to give",
} as const;

// Problems in a shape node's items (`shape` set) are reported as shape problems, like the engine.
interface LayoutIssue extends ShapeIssue {
  readonly shape?: boolean;
}

export function generatorLayoutIssue(
  generator: unknown,
  canvas?: Canvas,
): LayoutIssue | undefined {
  return isRecord(generator) && generator.type === "layout"
    ? layoutIssue(generator.root, canvas)
    : undefined;
}

/** Mirrors `Generator::check_image_inputs`. */
export function generatorImageIssue(
  generator: unknown,
  inputs: Record<string, unknown> | undefined,
): LayoutIssue | undefined {
  if (!isRecord(generator) || generator.type !== "layout") return undefined;
  const visit = (value: unknown, at: string): LayoutIssue | undefined => {
    const node = isRecord(value) ? value : {};
    if (isRecord(node.image)) {
      if (inputs === undefined)
        return {
          at: `${at}.image`,
          problem: LAYOUT_PROBLEM.imageWithoutInputs,
        };
      if (!Object.hasOwn(inputs, text(node.image.input)))
        return {
          at: `${at}.image.input`,
          problem: LAYOUT_PROBLEM.unknownImageInput,
        };
    }
    const children = Array.isArray(node.children)
      ? (node.children as readonly unknown[])
      : [];
    for (const [index, child] of children.entries()) {
      const issue = visit(child, `${at}.children[${index}]`);
      if (issue) return issue;
    }
    return undefined;
  };
  return visit(generator.root, "root");
}

export function layoutProblem(owner: string, issue: LayoutIssue): string {
  return issue.shape === true
    ? shapeProblem(owner, issue)
    : `${owner} has an invalid layout: ${issue.at} ${issue.problem}`;
}

const LAYOUT_FLEX_CONTAINER_FIELDS = ["flex_direction", "flex_wrap"] as const;

const LAYOUT_GRID_CONTAINER_FIELDS = [
  "grid_template_columns",
  "grid_template_rows",
  "grid_auto_columns",
  "grid_auto_rows",
  "grid_auto_flow",
  "justify_items",
] as const;

const LAYOUT_CONTAINER_FIELDS = [
  ...LAYOUT_FLEX_CONTAINER_FIELDS,
  ...LAYOUT_GRID_CONTAINER_FIELDS,
  "gap",
  "row_gap",
  "column_gap",
  "justify_content",
  "align_items",
  "align_content",
] as const;

const LAYOUT_FLEX_ITEM_FIELDS = [
  "flex_grow",
  "flex_shrink",
  "flex_basis",
] as const;

const LAYOUT_GRID_ITEM_FIELDS = [
  "grid_column",
  "grid_row",
  "justify_self",
] as const;

const LAYOUT_ITEM_FIELDS = [
  "width",
  "height",
  "min_width",
  "min_height",
  "max_width",
  "max_height",
  "aspect_ratio",
  "margin",
  ...LAYOUT_FLEX_ITEM_FIELDS,
  ...LAYOUT_GRID_ITEM_FIELDS,
  "align_self",
  "position",
  "inset",
] as const;

const LAYOUT_SIZE_FIELDS = [
  "width",
  "height",
  "min_width",
  "min_height",
  "max_width",
  "max_height",
] as const;

const LAYOUT_VISUAL_FIELDS = [
  "opacity",
  "translate",
  "scale",
  "rotation_degrees",
] as const;

function lengthOf(value: unknown): Length | undefined {
  return isRecord(value) && typeof value.unit === "string"
    ? (value as unknown as Length)
    : undefined;
}

/**
 * Mirrors `validate_layout`: the first problem of a layout tree in preorder. With `canvas`, pixel
 * font sizes are checked against the layout text limit.
 */
export function layoutIssue(
  root: unknown,
  canvas?: Canvas,
): LayoutIssue | undefined {
  const node = isRecord(root) ? root : {};
  if (LAYOUT_ITEM_FIELDS.some((field) => present(node[field]))) {
    return { at: "root", problem: LAYOUT_PROBLEM.rootItemField };
  }
  const counts = { nodes: 0, texts: 0, isolated: 0, shapes: { count: 0 } };
  const shorterSide =
    canvas === undefined ? undefined : Math.min(canvas[0], canvas[1]);
  return layoutNodeIssue(root, "root", 1, counts, {
    shorterSide,
    parent: undefined,
    family: undefined,
    weight: 400,
  });
}

function layoutNodeIssue(
  value: unknown,
  at: string,
  depth: number,
  counts: {
    nodes: number;
    texts: number;
    isolated: number;
    shapes: { count: number };
  },
  context: {
    shorterSide: number | undefined;
    parent: string | undefined;
    family: string | undefined;
    weight: number;
  },
): LayoutIssue | undefined {
  const issue = (problem: string): LayoutIssue => ({ at, problem });
  const node = isRecord(value) ? value : {};
  counts.nodes += 1;
  if (counts.nodes > MAX_LAYOUT_NODES)
    return issue(LAYOUT_PROBLEM.tooManyNodes);
  if (depth > MAX_LAYOUT_DEPTH) return issue(LAYOUT_PROBLEM.tooDeep);
  const children = Array.isArray(node.children)
    ? (node.children as readonly unknown[])
    : [];
  const text = present(node.text);
  const shape = present(node.shape);
  const contents = Number(children.length > 0) + Number(text) + Number(shape);
  if (contents > 1) {
    return issue(LAYOUT_PROBLEM.mixedContent);
  }
  if (present(node.image)) {
    if (contents > 0) return issue(LAYOUT_PROBLEM.imageWithOtherContent);
    if (
      present(node.display) ||
      LAYOUT_CONTAINER_FIELDS.some((field) => present(node[field]))
    ) {
      return issue(LAYOUT_PROBLEM.containerFieldOnImage);
    }
  }
  if ((text || shape) && present(node.display)) {
    return issue(LAYOUT_PROBLEM.displayOnLeaf);
  }
  if (
    (text || shape) &&
    LAYOUT_CONTAINER_FIELDS.some((field) => present(node[field]))
  ) {
    return issue(LAYOUT_PROBLEM.containerFieldOnLeaf);
  }
  const display = node.display === "grid" ? "grid" : "flex";
  const mismatch =
    display === "flex"
      ? firstPresent(node, LAYOUT_GRID_CONTAINER_FIELDS)
      : firstPresent(node, LAYOUT_FLEX_CONTAINER_FIELDS);
  if (mismatch !== undefined) {
    return issue(
      display === "flex"
        ? LAYOUT_PROBLEM.gridFieldOnFlex(mismatch)
        : LAYOUT_PROBLEM.flexFieldOnGrid(mismatch),
    );
  }
  if (context.parent === "flex") {
    const field = firstPresent(node, LAYOUT_GRID_ITEM_FIELDS);
    if (field !== undefined)
      return issue(LAYOUT_PROBLEM.gridItemFieldInFlex(field));
  } else if (context.parent === "grid") {
    const field = firstPresent(node, LAYOUT_FLEX_ITEM_FIELDS);
    if (field !== undefined)
      return issue(LAYOUT_PROBLEM.flexItemFieldInGrid(field));
  }
  if (text) {
    counts.texts += 1;
    if (counts.texts > MAX_LAYOUT_TEXTS)
      return issue(LAYOUT_PROBLEM.tooManyTexts);
  }
  if (
    LAYOUT_VISUAL_FIELDS.some((field) => present(node[field])) ||
    present(node.blend_mode) ||
    present(node.clip_path) ||
    node.overflow === "hidden"
  ) {
    counts.isolated += 1;
    if (counts.isolated > MAX_LAYOUT_ISOLATED) {
      return issue(LAYOUT_PROBLEM.tooManyIsolated);
    }
  }
  const fields =
    layoutFieldsIssue(node, at) ??
    layoutGridIssue(node, at) ??
    layoutStyleIssue(node, at, context.shorterSide);
  if (fields) return fields;
  const family =
    typeof node.font_family === "string" ? node.font_family : context.family;
  const weight =
    typeof node.font_weight === "number" ? node.font_weight : context.weight;
  if (text) {
    const textIssue = layoutTextIssue(node.text, `${at}.text`, {
      family,
      weight,
      style: "normal",
    });
    if (textIssue) return textIssue;
  }
  if (shape) {
    const items = isRecord(node.shape) ? node.shape.items : undefined;
    const shapeIssue = shapeGroupIssue(
      items,
      `${at}.shape.items`,
      1,
      counts.shapes,
    );
    if (shapeIssue) return { ...shapeIssue, shape: true };
  }
  if (isRecord(node.clip_path)) {
    const outline = isRecord(node.clip_path.shape) ? node.clip_path.shape : {};
    const clipIssue = shapeGeometryIssue(outline, `${at}.clip_path.shape`);
    if (clipIssue) return { ...clipIssue, shape: true };
  }
  if (isRecord(node.image)) {
    const input = node.image.input;
    if (typeof input !== "string" || !EFFECT_BINDING_NAME.test(input)) {
      return { at: `${at}.image.input`, problem: LAYOUT_PROBLEM.outOfRange };
    }
    const position = layoutVec2Issue(
      node.image.position,
      `${at}.image.position`,
    );
    if (position) return position;
  }
  for (const [index, child] of children.entries()) {
    const childIssue = layoutNodeIssue(
      child,
      `${at}.children[${index}]`,
      depth + 1,
      counts,
      { shorterSide: context.shorterSide, parent: display, family, weight },
    );
    if (childIssue) return childIssue;
  }
  return undefined;
}

/** Mirrors `checks::animated`: keyframes first, then values. */
function layoutAnimatedIssue(
  animation: unknown,
  at: string,
  check: (value: unknown) => boolean,
): LayoutIssue | undefined {
  if (!present(animation)) return undefined;
  const values = animationValues<unknown>(animation);
  if (values === undefined)
    return { at, problem: LAYOUT_PROBLEM.invalidKeyframes };
  return values.every(check)
    ? undefined
    : { at, problem: LAYOUT_PROBLEM.outOfRange };
}

function layoutVec2Issue(
  animation: unknown,
  at: string,
): LayoutIssue | undefined {
  const channels = splitChannels(animation);
  if (channels === undefined)
    return layoutAnimatedIssue(animation, at, validVec2);
  if (channels.length !== 2) return { at, problem: LAYOUT_PROBLEM.outOfRange };
  for (const [index, channel] of channels.entries()) {
    const issue = layoutScalarIssue(
      channel,
      `${at}.channels[${index}]`,
      () => true,
    );
    if (issue) return issue;
  }
  return undefined;
}

function layoutScalarIssue(
  animation: unknown,
  at: string,
  check: (value: number) => boolean,
): LayoutIssue | undefined {
  return layoutAnimatedIssue(
    animation,
    at,
    (value) => finiteNumber(value) && check(value),
  );
}

/** Mirrors `LayoutLength::in_bounds`: finite and within its unit's bound. */
function lengthInBounds(length: Length): boolean {
  const bound =
    length.unit === "px"
      ? MAX_LAYOUT_PX
      : length.unit === "percent"
        ? MAX_LAYOUT_PERCENT
        : MAX_LAYOUT_FRACTION;
  return finiteNumber(length.value) && Math.abs(length.value) <= bound;
}

function layoutSizeIssue(
  animation: unknown,
  at: string,
  check: (value: number) => boolean,
): LayoutIssue | undefined {
  return layoutAnimatedIssue(animation, at, (value) => {
    const length = lengthOf(value);
    return (
      length !== undefined && lengthInBounds(length) && check(length.value)
    );
  });
}

function layoutInsetsIssue(
  animation: unknown,
  at: string,
  check: (value: number) => boolean,
): LayoutIssue | undefined {
  return layoutAnimatedIssue(
    animation,
    at,
    (value) =>
      isRecord(value) &&
      (["top", "right", "bottom", "left"] as const).every((side) => {
        const length = lengthOf(value[side]);
        return (
          length !== undefined && lengthInBounds(length) && check(length.value)
        );
      }),
  );
}

// Checks values, then that keyframes are all percents or all lengths.
function layoutLengthIssue(
  animation: unknown,
  at: string,
  check: (value: number) => boolean,
): LayoutIssue | undefined {
  const issue = layoutSizeIssue(animation, at, check);
  if (issue || !present(animation)) return issue;
  const kinds = new Set(
    (animationValues<unknown>(animation) ?? []).map(
      (value) => lengthOf(value)?.unit === "percent",
    ),
  );
  return kinds.size > 1
    ? { at, problem: LAYOUT_PROBLEM.lengthKeyframesDiffer }
    : undefined;
}

function layoutPaintIssue(
  animation: unknown,
  at: string,
): LayoutIssue | undefined {
  if (!present(animation)) return undefined;
  const issue = animatedPaintIssue(animation, at);
  if (issue === undefined) return undefined;
  const problem =
    issue.problem === SHAPE_PROBLEM.invalidKeyframes
      ? LAYOUT_PROBLEM.invalidKeyframes
      : issue.problem === SHAPE_PROBLEM.paintKeyframesDiffer
        ? LAYOUT_PROBLEM.paintKeyframesDiffer
        : LAYOUT_PROBLEM.outOfRange;
  return { at: issue.at, problem };
}

/** Mirrors `layout::validate_fields`, field by field in the same order. */
function layoutFieldsIssue(
  node: Record<string, unknown>,
  at: string,
): LayoutIssue | undefined {
  const field = (name: string) => `${at}.${name}`;
  const border = isRecord(node.border) ? node.border : undefined;
  for (const name of ["gap", "row_gap", "column_gap"] as const) {
    const issue = layoutSizeIssue(node[name], field(name), nonNegativeValue);
    if (issue) return issue;
  }
  const first =
    layoutInsetsIssue(node.padding, field("padding"), nonNegativeValue) ??
    layoutPaintIssue(node.background, field("background")) ??
    (border
      ? (layoutSizeIssue(
          border.width,
          field("border.width"),
          nonNegativeValue,
        ) ?? layoutPaintIssue(border.paint, field("border.paint")))
      : undefined) ??
    layoutSizeIssue(
      node.border_radius,
      field("border_radius"),
      nonNegativeValue,
    );
  if (first) return first;
  for (const name of LAYOUT_SIZE_FIELDS) {
    const issue = layoutLengthIssue(node[name], field(name), nonNegativeValue);
    if (issue) return issue;
  }
  if (
    present(node.aspect_ratio) &&
    !(
      finiteNumber(node.aspect_ratio) &&
      node.aspect_ratio >= Math.fround(MIN_ASPECT_RATIO) &&
      node.aspect_ratio <= MAX_ASPECT_RATIO
    )
  ) {
    return { at: field("aspect_ratio"), problem: LAYOUT_PROBLEM.outOfRange };
  }
  const item =
    layoutInsetsIssue(node.margin, field("margin"), anyValue) ??
    layoutScalarIssue(node.flex_grow, field("flex_grow"), flexFactor) ??
    layoutScalarIssue(node.flex_shrink, field("flex_shrink"), flexFactor) ??
    layoutLengthIssue(node.flex_basis, field("flex_basis"), nonNegativeValue);
  if (item) return item;
  if (isRecord(node.inset)) {
    for (const side of ["left", "top", "right", "bottom"] as const) {
      const issue = layoutLengthIssue(
        node.inset[side],
        field(`inset.${side}`),
        anyValue,
      );
      if (issue) return issue;
    }
  }
  return (
    layoutScalarIssue(node.opacity, field("opacity"), unitValue) ??
    layoutAnimatedIssue(node.translate, field("translate"), (value) => {
      if (!isRecord(value)) return false;
      const [x, y] = [lengthOf(value.x), lengthOf(value.y)];
      return (
        x !== undefined &&
        y !== undefined &&
        lengthInBounds(x) &&
        lengthInBounds(y)
      );
    }) ??
    layoutVec2Issue(node.scale, field("scale")) ??
    layoutScalarIssue(
      node.rotation_degrees,
      field("rotation_degrees"),
      anyValue,
    )
  );
}

function trackParts(size: TrackSize): {
  lengths: Length[];
  share: number | undefined;
} {
  const breadths =
    size.kind === "breadth"
      ? [size.breadth]
      : size.kind === "minmax"
        ? [size.min, size.max]
        : [];
  const lengths = breadths.flatMap((breadth) =>
    breadth.kind === "length" ? [breadth.length] : [],
  );
  if (size.kind === "fit-content") lengths.push(size.limit);
  const last = breadths.at(-1);
  return { lengths, share: last?.kind === "fr" ? last.share : undefined };
}

/** Mirrors `TrackSize::is_fixed`. */
function fixedTrack(size: TrackSize): boolean {
  const fixed = (breadth: TrackBreadth) => breadth.kind === "length";
  if (size.kind === "breadth") return fixed(size.breadth);
  if (size.kind === "minmax")
    return fixed(size.min) || (fixed(size.max) && size.min.kind !== "fr");
  return false;
}

/** Mirrors `layout::track_problem`. */
function trackProblem(
  tracks: readonly TrackComponent[],
  explicit: boolean,
): string | undefined {
  const sizes = tracks.flatMap((component) =>
    component.kind === "single" ? [component.size] : component.tracks,
  );
  const parts = sizes.map(trackParts);
  if (
    !parts.every(
      ({ lengths, share }) =>
        lengths.every(
          (length) => lengthInBounds(length) && length.value >= 0,
        ) &&
        (share === undefined || (Number.isFinite(share) && share > 0)),
    )
  ) {
    return LAYOUT_PROBLEM.outOfRange;
  }
  const repeats = tracks.flatMap((component) =>
    component.kind === "repeat" ? [component.count] : [],
  );
  if (!explicit && repeats.length > 0) return LAYOUT_PROBLEM.repeatInAutoTracks;
  if (
    repeats.some(
      (count) => typeof count === "number" && (count < 1 || count > 64),
    )
  )
    return LAYOUT_PROBLEM.repeatCount;
  const count = tracks.reduce(
    (total, component) =>
      total +
      (component.kind === "single"
        ? 1
        : (typeof component.count === "number" ? component.count : 1) *
          component.tracks.length),
    0,
  );
  if (count > MAX_GRID_TRACKS) return LAYOUT_PROBLEM.tooManyTracks;
  const automatic = repeats.filter((count) => typeof count !== "number").length;
  if (automatic > 1 || (automatic === 1 && !sizes.every(fixedTrack)))
    return LAYOUT_PROBLEM.autoRepeatNeedsFixedTracks;
  return undefined;
}

/** Mirrors `layout::validate_grid`. */
function layoutGridIssue(
  node: Record<string, unknown>,
  at: string,
): LayoutIssue | undefined {
  for (const [name, explicit] of [
    ["grid_template_columns", true],
    ["grid_template_rows", true],
    ["grid_auto_columns", false],
    ["grid_auto_rows", false],
  ] as const) {
    const tracks = node[name];
    if (!Array.isArray(tracks)) continue;
    const problem = trackProblem(tracks as TrackComponent[], explicit);
    if (problem) return { at: `${at}.${name}`, problem };
  }
  for (const name of ["grid_column", "grid_row"] as const) {
    const placement = node[name];
    if (!isRecord(placement)) continue;
    const inRange = (edge: GridEdge) =>
      edge.kind === "auto" ||
      (edge.kind === "line"
        ? edge.line !== 0 && Math.abs(edge.line) <= 65
        : edge.count >= 1 && edge.count <= 64);
    if (
      ![placement.start, placement.end].every((edge) =>
        inRange(edge as GridEdge),
      )
    ) {
      return {
        at: `${at}.${name}`,
        problem: LAYOUT_PROBLEM.gridLineOutOfRange,
      };
    }
  }
  return undefined;
}

/** Mirrors `layout::validate_style`. */
function layoutStyleIssue(
  node: Record<string, unknown>,
  at: string,
  shorterSide: number | undefined,
): LayoutIssue | undefined {
  const outOfRange = (name: string): LayoutIssue => ({
    at: `${at}.${name}`,
    problem: LAYOUT_PROBLEM.outOfRange,
  });
  const family = node.font_family;
  if (
    present(family) &&
    !(
      typeof family === "string" &&
      family.length > 0 &&
      new TextEncoder().encode(family).length <= MAX_FONT_FAMILY_BYTES
    )
  ) {
    return outOfRange("font_family");
  }
  const fraction = (length: Length) =>
    length.unit !== "px"
      ? length.value
      : shorterSide === undefined
        ? 0
        : Math.fround(length.value / shorterSide);
  const fontSize = (value: unknown) => {
    const length = lengthOf(value);
    return (
      length !== undefined &&
      finiteNumber(length.value) &&
      length.value > 0 &&
      fraction(length) <= MAX_LAYOUT_FONT_SIZE
    );
  };
  const size = layoutAnimatedIssue(node.font_size, `${at}.font_size`, fontSize);
  if (size) return size;
  if (present(node.fill)) {
    if (!validTextFillValues(node.fill)) {
      return outOfRange("fill");
    }
    if (!textFillSharesStructure(node.fill)) {
      return { at: `${at}.fill`, problem: LAYOUT_PROBLEM.paintKeyframesDiffer };
    }
  }
  const lineHeight = node.line_height;
  if (
    present(lineHeight) &&
    !(
      finiteNumber(lineHeight) &&
      lineHeight >= MIN_LINE_HEIGHT &&
      lineHeight <= MAX_LINE_HEIGHT
    )
  ) {
    return outOfRange("line_height");
  }
  const letterSpacing = node.letter_spacing;
  if (
    present(letterSpacing) &&
    !(
      finiteNumber(letterSpacing) &&
      letterSpacing >= MIN_LETTER_SPACING &&
      letterSpacing <= MAX_LETTER_SPACING
    )
  ) {
    return outOfRange("letter_spacing");
  }
  if (present(node.embolden) && !validEmbolden(node.embolden)) {
    return outOfRange("embolden");
  }
  if (present(node.font_weight) && !validFontWeight(node.font_weight)) {
    return outOfRange("font_weight");
  }
  if (present(node.strokes) && !validTextStrokes(node.strokes)) {
    return outOfRange("strokes");
  }
  if (present(node.shadows) && !validTextShadows(node.shadows)) {
    return outOfRange("shadows");
  }
  if (
    present(node.text_animators) &&
    !validTextAnimators(node.text_animators, true)
  ) {
    return outOfRange("text_animators");
  }
  if (
    present(node.text_animator_pivot) &&
    !validAnimatorPivot(node.text_animator_pivot)
  ) {
    return outOfRange("text_animator_pivot");
  }
  const fit = node.font_size_fit;
  if (present(fit)) {
    const min = isRecord(fit) ? lengthOf(fit.min) : undefined;
    const max = isRecord(fit) ? lengthOf(fit.max) : undefined;
    const ordered =
      min === undefined || max === undefined
        ? true
        : shorterSide !== undefined
          ? Math.fround(fraction(min)) <= Math.fround(fraction(max))
          : min.unit === max.unit
            ? min.value <= max.value
            : true;
    if (
      !fontSize(min) ||
      (isRecord(fit) && present(fit.max) && !fontSize(max)) ||
      !ordered
    )
      return outOfRange("font_size_fit");
  }
  if (present(node.line_clamp) && !validLineClamp(node.line_clamp)) {
    return outOfRange("line_clamp");
  }
  return undefined;
}

/** Mirrors `layout::validate_text`. */
function layoutTextIssue(
  content: unknown,
  at: string,
  base: FontSelection,
): LayoutIssue | undefined {
  const keyframes = layoutAnimatedIssue(content, at, () => true);
  if (keyframes) return keyframes;
  if (
    isRecord(content) &&
    content.mode === "keyframes" &&
    (content.keyframes as readonly unknown[]).some(
      (keyframe) =>
        !isRecord(keyframe) ||
        !isRecord(keyframe.interpolation) ||
        keyframe.interpolation.type !== "hold",
    )
  ) {
    return { at, problem: LAYOUT_PROBLEM.textKeyframesInterpolate };
  }
  const values = animationValues<unknown>(content) ?? [];
  const notStatic = (value: unknown) =>
    Array.isArray(value) &&
    value.some(
      (run: unknown) =>
        isRecord(run) &&
        ((Array.isArray(run.class) && run.class.length > 0) ||
          run.time != null ||
          (isRecord(run.style) &&
            isRecord(run.style.font_scale) &&
            run.style.font_scale.mode !== "constant")),
    );
  if (values.some(notStatic)) {
    return { at, problem: LAYOUT_PROBLEM.textRunNotStatic };
  }
  const encoder = new TextEncoder();
  return layoutAnimatedIssue(content, at, (value) => {
    if (typeof value === "string")
      return encoder.encode(value).length <= MAX_TEXT_CONTENT_BYTES;
    if (!Array.isArray(value)) return false;
    let bytes = 0;
    for (const run of value as readonly unknown[]) {
      if (
        !isRecord(run) ||
        typeof run.text !== "string" ||
        run.text.length === 0
      )
        return false;
      bytes += encoder.encode(run.text).length;
    }
    return (
      bytes <= MAX_TEXT_CONTENT_BYTES &&
      invalidRunStyle(value, base) === undefined
    );
  });
}
