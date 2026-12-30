import {
  MAX_EASING_POINTS,
  MAX_EASING_STEPS,
  MAX_GRADIENT_STOPS,
  TICKS_PER_SECOND,
  type Animated,
  type Easing,
  type EasingPoint,
  type Extrapolation,
  type FrameRate,
  type Interpolation,
  type Keyframe,
  type MediaTime,
  type StepPosition,
  type Vec2,
} from "../generated/project-schema.js";
import { MAX_JSON_DEPTH } from "../json-text.js";
import { timeHandlesValid } from "../curve-kernel.js";

/** A signed position or duration in timeline ticks. */
export type Ticks = MediaTime;

/** The control points of a CSS `cubic-bezier(x1, y1, x2, y2)` curve. */
export type CubicBezier = Omit<
  Extract<Easing, { readonly type: "cubic_bezier" }>,
  "type"
>;

/**
 * A CSS `cubic-bezier` curve, usable as an {@link Easing} or {@link Interpolation}. `x1` and `x2`
 * must not run the curve backwards in time (`timeHandlesValid`), which CSS's `0..=1` never does;
 * `y1` and `y2` may overshoot.
 */
export function cubicBezier(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
): Extract<Easing, { readonly type: "cubic_bezier" }> {
  return { type: "cubic_bezier", x1, y1, x2, y2 };
}

/**
 * A `value_bezier` interpolation: a cubic Bezier in (time, value) whose control points lie `leave`
 * above this keyframe's value and `arrive` above the next one's, in the value's own unit. It can
 * move between two equal keyframes. With `x1` and `x2` (given together) the control points sit at
 * those fractions of the segment; without them at one third and two thirds, a cubic Hermite
 * segment. For an animated number or a `float` effect parameter only.
 */
export function valueBezier(
  leave: number,
  arrive: number,
  x1?: number,
  x2?: number,
): Extract<Interpolation, { readonly type: "value_bezier" }> {
  if ((x1 === undefined) !== (x2 === undefined))
    throw new TypeError("a value curve takes x1 and x2 together or neither");
  return x1 === undefined || x2 === undefined
    ? { type: "value_bezier", leave, arrive }
    : { type: "value_bezier", x1, leave, x2, arrive };
}

/**
 * CSS `steps(count, position)`, usable as an {@link Easing} or {@link Interpolation}: `count`
 * equal steps, rising at the `end` of each (the default), at the `start`, at neither end (`none`,
 * which needs two steps) or at `both`.
 */
export function steps(
  count: number,
  position: StepPosition = "end",
): Extract<Easing, { readonly type: "steps" }> {
  return position === "end"
    ? { type: "steps", count }
    : { type: "steps", count, position };
}

/**
 * CSS `linear()`, usable as an {@link Easing} or {@link Interpolation}: straight lines from
 * (0, 0) through `points` to (1, 1). Each point is `{ x, y }` or `[x, y]`, with `x` rising
 * strictly between 0 and 1; `y` may leave `0..=1`. At most `MAX_EASING_POINTS`.
 */
export function easingPoints(
  points: readonly (EasingPoint | readonly [x: number, y: number])[],
): Extract<Easing, { readonly type: "points" }> {
  return {
    type: "points",
    points: points.map((point) =>
      "x" in point ? point : { x: point[0], y: point[1] },
    ),
  };
}

/**
 * A two-component value, a position or a vector effect parameter as one animated number per
 * component, each with its own keyframes, curves and extrapolation or its own data binding: two
 * channels for a `Vec2`, a position or a `vec2` parameter, four for a `vec4`.
 */
export function split(
  x: Animated<number>,
  y: Animated<number>,
): {
  readonly mode: "split";
  readonly channels: readonly [Animated<number>, Animated<number>];
};

export function split(...channels: Animated<number>[]): {
  readonly mode: "split";
  readonly channels: readonly Animated<number>[];
};

export function split(...channels: Animated<number>[]): {
  readonly mode: "split";
  readonly channels: readonly Animated<number>[];
} {
  return { mode: "split", channels };
}

/**
 * `keyframes` as an animated value, with what it does before the first and after the last:
 * `hold` (the default, left out), `linear`, `repeat`, `repeat_offset` or `ping_pong`.
 */
export function keyed<T>(
  keyframes: readonly Keyframe<T>[],
  sides: {
    readonly before?: Extrapolation;
    readonly after?: Extrapolation;
  } = {},
): Extract<Animated<T>, { readonly mode: "keyframes" }> {
  return {
    mode: "keyframes",
    keyframes,
    ...(sides.before === undefined || sides.before === "hold"
      ? {}
      : { before: sides.before }),
    ...(sides.after === undefined || sides.after === "hold"
      ? {}
      : { after: sides.after }),
  };
}

/** Keeps a keyframe's value until the next keyframe. */
export const HOLD: Interpolation = { type: "hold" };

export function constant<T>(value: T): Animated<T> {
  return { mode: "constant", value };
}

/**
 * The tick nearest `seconds`, ties away from zero, as the engine reads seconds. Rounding guarantees
 * `secondsToTicks(ticksToSeconds(t)) === t`.
 */
export function secondsToTicks(seconds: number): Ticks {
  const scaled = seconds * TICKS_PER_SECOND;
  return Math.sign(scaled) * Math.round(Math.abs(scaled));
}

export function ticksToSeconds(ticks: Ticks): number {
  return ticks / TICKS_PER_SECOND;
}

/** The tick at or before sample `samples`, matching the engine's `sample_ticks_floor`. */
export function samplesToTicks(samples: number, sampleRate: number): Ticks {
  if (sampleRate <= 0) return 0;
  return Math.floor((samples * TICKS_PER_SECOND) / sampleRate);
}

/** Converts timeline ticks to the sample index containing them. */
export function ticksToSamples(ticks: Ticks, sampleRate: number): number {
  if (sampleRate <= 0) return 0;
  return Math.floor((ticks * sampleRate) / TICKS_PER_SECOND);
}

// Validation caches. Deep-frozen plain data cannot change, so an edit pays only for what it
// changed. Only passes are cached; problems are always rewalked.
export const immutable = new WeakSet<object>();

// Deep-frozen plain arrays and objects with data properties only (a getter could answer
// differently next time). Results are memoized in `immutable`.
export function sealed(value: unknown): boolean {
  return sealedWithin(value, MAX_JSON_DEPTH);
}

function cloneable(leaf: unknown): boolean {
  return typeof leaf !== "function" && typeof leaf !== "symbol";
}

function sealedWithin(value: unknown, levels: number): boolean {
  if (typeof value !== "object" || value === null) return cloneable(value);
  if (immutable.has(value)) return true;
  if (levels === 0 || !Object.isFrozen(value)) return false;
  const array = Array.isArray(value);
  const prototype: unknown = Object.getPrototypeOf(value);
  if (
    array
      ? prototype !== Array.prototype
      : prototype !== Object.prototype && prototype !== null
  )
    return false;
  const keys = Reflect.ownKeys(value);
  if (
    array
      ? keys.length !== (value as unknown[]).length + 1
      : keys.length !== Object.keys(value).length
  )
    return false;
  for (const key of keys) {
    if (array && key === "length") continue;
    const descriptor = Object.getOwnPropertyDescriptor(value, key)!;
    if (!("value" in descriptor) || !sealedWithin(descriptor.value, levels - 1))
      return false;
  }
  immutable.add(value);
  return true;
}

function freezePlain<T>(value: T): T {
  if (typeof value !== "object" || value === null) return value;
  const entered = new Set<object>();
  const pending: { readonly node: object; readonly leaving: boolean }[] = [
    { node: value, leaving: false },
  ];
  while (pending.length) {
    const { node, leaving } = pending.pop()!;
    if (leaving) {
      sealFresh(node);
      continue;
    }
    if (entered.has(node)) continue;
    entered.add(node);
    if (ArrayBuffer.isView(node)) continue;
    pending.push({ node, leaving: true });
    for (const child of Array.isArray(node)
      ? (node as unknown[])
      : (Object.values(node) as unknown[]))
      if (typeof child === "object" && child !== null && !immutable.has(child))
        pending.push({ node: child, leaving: false });
  }
  return value;
}

export function sealFresh(node: object): boolean {
  Object.freeze(node);
  if (!holdsOnlyImmutable(node)) return false;
  immutable.add(node);
  return true;
}

function holdsOnlyImmutable(node: object): boolean {
  const held = (child: unknown) =>
    typeof child !== "object" || child === null
      ? cloneable(child)
      : immutable.has(child);
  if (!Array.isArray(node)) {
    const prototype: unknown = Object.getPrototypeOf(node);
    return (
      (prototype === Object.prototype || prototype === null) &&
      Object.values(node).every(held)
    );
  }
  for (let index = 0; index < node.length; index++) {
    const child: unknown = node[index];
    if (child === undefined || !held(child)) return false;
  }
  return true;
}

/**
 * `JSON.parse(text)`, deep-frozen. For a value that is validated more than once, such as a project
 * that is edited: `validateProject` walks each part of it a single time.
 *
 * @throws {SyntaxError} When `text` is not JSON.
 */
export function parseFrozenJson(text: string): unknown {
  return freezePlain(JSON.parse(text) as unknown);
}

/**
 * A deep-frozen structured clone of `value`, checked once like the result of
 * {@link parseFrozenJson}. A part that already is deep-frozen plain data is kept, not cloned. A
 * part that is no plain array or object, such as a `Map`, is cloned, and it and what holds it are
 * checked each time.
 *
 * @throws {DOMException} When `value` holds something that cannot be cloned.
 */
export function frozenCopy<T>(value: T): T {
  return freezePlain(cloneOpen(value));
}

function cloneOpen<T>(value: T): T {
  const clones = new Map<object, object>();
  const pending: { readonly from: object; readonly to: object }[] = [];
  const cloned = (part: unknown): unknown => {
    if (typeof part !== "object" || part === null)
      return cloneable(part) ? part : structuredClone(part);
    const known = clones.get(part);
    if (known) return known;
    if (sealed(part)) return part;
    const prototype: unknown = Object.getPrototypeOf(part);
    const plain = Array.isArray(part)
      ? prototype === Array.prototype
      : prototype === Object.prototype || prototype === null;
    const to: object = !plain
      ? structuredClone(part)
      : Array.isArray(part)
        ? part.slice()
        : {};
    clones.set(part, to);
    if (plain) pending.push({ from: part, to });
    return to;
  };
  const clone = cloned(value) as T;
  while (pending.length) {
    const { from, to } = pending.pop()!;
    if (Array.isArray(from)) {
      const list = to as unknown[];
      for (let index = 0; index < list.length; index += 1) {
        const item = list[index];
        const copy = cloned(item);
        if (copy !== item) list[index] = copy;
      }
    } else
      for (const [name, item] of Object.entries(from))
        if (name === "__proto__")
          Object.defineProperty(to, name, {
            value: cloned(item),
            enumerable: true,
            writable: true,
            configurable: true,
          });
        else (to as Record<string, unknown>)[name] = cloned(item);
  }
  return clone;
}

/**
 * Whether `rate` has positive 32-bit `num` and `den` and at most {@link TICKS_PER_SECOND} frames
 * per second.
 */
export function validFrameRate(rate: unknown): rate is FrameRate {
  return (
    isRecord(rate) &&
    positiveInteger(rate.num) &&
    positiveInteger(rate.den) &&
    rate.num <= MAX_U32 &&
    rate.den <= MAX_U32 &&
    rate.num <= TICKS_PER_SECOND * rate.den
  );
}

const MAX_U32 = 0xffff_ffff;

export const SIDE_NAMES = ["top", "right", "bottom", "left"] as const;

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

const utf8Encoder = new TextEncoder();

export function utf8Bytes(value: string): number {
  return utf8Encoder.encode(value).length;
}

export function exceedsBytes(value: string, maximum: number): boolean {
  if (value.length > maximum) return true;
  return value.length * 3 > maximum && utf8Bytes(value) > maximum;
}

export function finiteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

export function safeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value);
}

// `fallback` when absent or `null`, `undefined` when mistyped.
export function optionalFinite(
  value: unknown,
  fallback: number,
): number | undefined {
  if (value === undefined || value === null) return fallback;
  return finiteNumber(value) ? value : undefined;
}

export function positiveInteger(value: unknown): value is number {
  return safeInteger(value) && value > 0;
}

export function validRange(range: unknown): boolean {
  return (
    isRecord(range) &&
    safeInteger(range.start) &&
    safeInteger(range.end) &&
    range.end > range.start
  );
}

export const MAX_U64 = 2n ** 64n - 1n;

export function rangeStart(range: unknown): number {
  return isRecord(range) && finiteNumber(range.start) ? range.start : 0;
}

export function animationValues<T>(
  animation: unknown,
): readonly T[] | undefined {
  if (!isRecord(animation)) return undefined;
  if (animation.mode === "constant") return [animation.value as T];
  // A binding holds no authored value; `dataProblems` checks it.
  if (animation.mode === "data") return [];
  if (animation.mode !== "keyframes" || !Array.isArray(animation.keyframes)) {
    return undefined;
  }
  const keyframes = animation.keyframes as readonly unknown[];
  if (keyframes.length === 0) return undefined;
  const values: T[] = [];
  let previous: number | undefined;
  for (const keyframe of keyframes) {
    if (!isRecord(keyframe) || !safeInteger(keyframe.time)) return undefined;
    if (previous !== undefined && keyframe.time <= previous) return undefined;
    if (!validCurve(keyframe.interpolation)) return undefined;
    previous = keyframe.time;
    values.push(keyframe.value as T);
  }
  return values;
}

export function validCurve(curve: unknown): boolean {
  if (!isRecord(curve)) return false;
  const timed = () =>
    finiteNumber(curve.x1) &&
    finiteNumber(curve.x2) &&
    timeHandlesValid(curve.x1, curve.x2);
  if (curve.type === "cubic_bezier")
    return [curve.y1, curve.y2].every(finiteNumber) && timed();
  if (curve.type === "value_bezier") {
    const unweighted = curve.x1 == null && curve.x2 == null;
    return (
      [curve.leave, curve.arrive].every(finiteNumber) && (unweighted || timed())
    );
  }
  if (curve.type === "steps") {
    const least = curve.position === "none" ? 2 : 1;
    return (
      Number.isInteger(curve.count) &&
      (curve.count as number) >= least &&
      (curve.count as number) <= MAX_EASING_STEPS
    );
  }
  if (curve.type === "points") {
    const points = curve.points;
    if (!Array.isArray(points) || points.length > MAX_EASING_POINTS)
      return false;
    let previous = 0;
    for (const point of points as unknown[]) {
      if (!isRecord(point) || !finiteNumber(point.x) || !finiteNumber(point.y))
        return false;
      const x = Math.fround(point.x);
      if (!(x > previous && x < 1)) return false;
      previous = x;
    }
  }
  return true;
}

export function validScalarAnimation(
  animation: unknown,
  low = -Infinity,
  high = Infinity,
): boolean {
  if (animation === undefined) return true;
  const values = animationValues<unknown>(animation);
  return (
    values !== undefined &&
    values.every(
      (value) => finiteNumber(value) && value >= low && value <= high,
    )
  );
}

export function validRgb(value: unknown): boolean {
  return (
    isRecord(value) &&
    [value.red, value.green, value.blue].every(
      (component) =>
        finiteNumber(component) && component >= 0 && component <= 1,
    )
  );
}

export function validVec2(value: unknown): boolean {
  return isRecord(value) && finiteNumber(value.x) && finiteNumber(value.y);
}

export function splitChannels(
  animation: unknown,
): readonly unknown[] | undefined {
  return isRecord(animation) &&
    animation.mode === "split" &&
    Array.isArray(animation.channels)
    ? (animation.channels as readonly unknown[])
    : undefined;
}

export function validVec2Animation(animation: unknown): boolean {
  const channels = splitChannels(animation);
  if (channels !== undefined)
    return (
      channels.length === 2 &&
      channels.every((channel) => validScalarAnimation(channel))
    );
  const values = animationValues<unknown>(animation);
  return values !== undefined && values.every(validVec2);
}

/** The four sides of a text box's padding, top first, or `undefined` when unreadable. */
export function textInsetsSides(value: unknown): number[] | undefined {
  if (value === undefined) return [0, 0, 0, 0];
  if (finiteNumber(value)) return [value, value, value, value];
  if (typeof value === "string") {
    const values = value
      .split(" ")
      .filter((token) => token.length > 0)
      .map(Number);
    if (values.some((side) => !Number.isFinite(side))) return undefined;
    const [top, right = top, bottom = top, left = right] = values;
    return values.length >= 1 && values.length <= 4
      ? [top, right, bottom, left]
      : undefined;
  }
  if (!isRecord(value)) return undefined;
  const sides = SIDE_NAMES.map((side) => value[side] ?? 0);
  return sides.every(finiteNumber) ? sides : undefined;
}

export function positive(value: unknown): boolean {
  return typeof value === "number" && value > 0;
}

export type Canvas = readonly [number, number];

// The model reads `null` as absent.
export function present(value: unknown): boolean {
  return value !== undefined && value !== null;
}

export function firstPresent(
  node: Record<string, unknown>,
  fields: readonly string[],
): string | undefined {
  return fields.find((field) => present(node[field]));
}

export function validPaint(paint: unknown): boolean {
  if (!isRecord(paint)) return false;
  switch (paint.type) {
    case "solid":
      return validRgba(paint.color);
    case "linear_gradient": {
      const { start, end } = paint;
      return (
        validVec2(start) &&
        validVec2(end) &&
        ((start as Vec2).x !== (end as Vec2).x ||
          (start as Vec2).y !== (end as Vec2).y) &&
        validStops(paint.stops)
      );
    }
    case "radial_gradient":
      return (
        validVec2(paint.center) &&
        finiteNumber(paint.radius) &&
        paint.radius > 0 &&
        validStops(paint.stops)
      );
    case "conic_gradient":
      return (
        validVec2(paint.center) &&
        finiteNumber(paint.angle_degrees ?? 0) &&
        validStops(paint.stops)
      );
    default:
      return false;
  }
}

function validStops(stops: unknown): boolean {
  if (
    !Array.isArray(stops) ||
    stops.length < 2 ||
    stops.length > MAX_GRADIENT_STOPS
  ) {
    return false;
  }
  let previous = 0;
  return stops.every((stop: unknown) => {
    if (!isRecord(stop) || !finiteNumber(stop.offset)) return false;
    const valid =
      stop.offset >= previous && stop.offset <= 1 && validRgba(stop.color);
    previous = stop.offset;
    return valid;
  });
}

export function validRgba(color: unknown): boolean {
  return (
    isRecord(color) &&
    [color.red, color.green, color.blue, color.alpha].every(
      (value) => finiteNumber(value) && value >= 0 && value <= 1,
    )
  );
}

export function sameReads(
  a: readonly unknown[],
  b: readonly unknown[],
): boolean {
  return a.length === b.length && a.every((read, at) => Object.is(read, b[at]));
}

export function sourceKind(
  sources: ReadonlyMap<string, unknown>,
  id: string,
): string | undefined {
  const source = sources.get(id);
  return isRecord(source) ? text(source.kind) : undefined;
}
