import {
  MAX_ANIMATOR_OFFSET,
  MAX_ANIMATOR_SCALE,
  MAX_BLOCK_ELLIPSIS_BYTES,
  MAX_CAPTION_FONT_SIZE,
  MAX_CAPTION_NAME_BYTES,
  MAX_CAPTION_STYLES,
  MAX_CUES_AT_ONCE,
  MAX_CLASS_NAME_BYTES,
  MAX_DASH_ENTRIES,
  MAX_EMBOLDEN,
  MAX_FONT_FAMILY_BYTES,
  MAX_FONT_SCALE,
  MAX_FONT_WEIGHT,
  MAX_HIGHLIGHT_TRANSITION,
  MAX_LETTER_SPACING,
  MAX_LINE_HEIGHT,
  MAX_NTH_STEP,
  MAX_RANGE_INDEX,
  MAX_RANGE_PERCENT,
  MAX_REVEAL_FEATHER,
  MAX_RUN_CLASSES,
  MAX_SPEAKER_LABEL_BYTES,
  MAX_TEXT_ANIMATORS,
  MAX_TEXT_BORDER_WIDTH,
  MAX_TEXT_BOX_MIN_SIZE,
  MAX_TEXT_BOX_OFFSET,
  MAX_TEXT_CONTENT_BYTES,
  MAX_TEXT_DASH_ENTRY,
  MAX_TEXT_DASH_OFFSET,
  MAX_TEXT_FONT_SELECTIONS,
  MAX_TEXT_PADDING,
  MAX_TEXT_POSITION,
  MAX_TEXT_RUN_SHADOW_LISTS,
  MAX_TEXT_RUNS,
  MAX_TEXT_SHADOW_BLUR,
  MAX_TEXT_SHADOW_OFFSET,
  MAX_TEXT_SHADOWS,
  MAX_TEXT_STROKE_EXTENT,
  MAX_TEXT_STROKES,
  MAX_WIGGLES_PER_SECOND,
  MIN_FONT_SCALE,
  MIN_FONT_WEIGHT,
  MIN_LETTER_SPACING,
  MIN_LINE_HEIGHT,
  MIN_RANGE_PERCENT,
  type Vec2,
} from "../generated/project-schema.js";
import {
  animationValues,
  finiteNumber,
  isRecord,
  present,
  safeInteger,
  splitChannels,
  textInsetsSides,
  validCurve,
  validPaint,
  validRange,
  validRgba,
  validScalarAnimation,
  validVec2,
} from "./primitives.js";
import { paintStructure } from "./shapes.js";

/** Mirrors the `position` and `anchor` check of `TextStyle::is_valid`. */
function textPosition(value: unknown): boolean {
  return (
    validVec2(value) &&
    Math.abs((value as Vec2).x) <= MAX_TEXT_POSITION &&
    Math.abs((value as Vec2).y) <= MAX_TEXT_POSITION
  );
}

/** Mirrors `validate_captions`, worded as the engine words it. */
export function captionsProblem(
  track: Record<string, unknown>,
  clips: readonly unknown[],
  transitions: readonly unknown[],
  trackId: string,
): string | undefined {
  const invalid = `track ${trackId} has invalid captions`;
  if (track.kind !== "caption")
    return track.captions == null ? undefined : invalid;
  const captions = track.captions;
  if (!isRecord(captions) || clips.length > 0 || transitions.length > 0) {
    return invalid;
  }
  const cues = captions.cues ?? [];
  const styles = captions.styles ?? {};
  const encoder = new TextEncoder();
  const name = (value: unknown) =>
    typeof value === "string" &&
    value.length > 0 &&
    encoder.encode(value).length <= MAX_CAPTION_NAME_BYTES;
  if (
    !Array.isArray(cues) ||
    (captions.from_words != null && cues.length > 0) ||
    !validTextStyle(captions.style ?? {}, MAX_CAPTION_FONT_SIZE) ||
    (captions.speaker_label != null &&
      !validSpeakerLabel(captions.speaker_label)) ||
    !isRecord(styles) ||
    Object.keys(styles).length > MAX_CAPTION_STYLES ||
    !Object.keys(styles).every(name)
  ) {
    return invalid;
  }
  let previousStart = 0;
  const cuesValid = cues.every((cue: unknown) => {
    if (!isRecord(cue) || !validRange(cue.timeline_range)) return false;
    const range = cue.timeline_range as { start: number; end: number };
    const valid =
      range.start >= previousStart &&
      validTextContent(cue.text, encoder) &&
      (cue.speaker == null || name(cue.speaker)) &&
      runTimesLieIn(cue.text, range.end - range.start);
    previousStart = range.start;
    return valid;
  });
  if (!cuesValid) return invalid;
  const crowded = timeOfTooManyAtOnce(
    (cues as { timeline_range: { start: number; end: number } }[]).map(
      (cue) => cue.timeline_range,
    ),
  );
  if (crowded !== undefined) {
    return `track ${trackId} shows more than ${MAX_CUES_AT_ONCE} caption cues at tick ${crowded}`;
  }
  for (const [index, cue] of (cues as Record<string, unknown>[]).entries()) {
    const own = cue.style;
    if (typeof own === "string" && !Object.hasOwn(styles, own)) {
      return `cue ${index} of track ${trackId} names style ${JSON.stringify(own)}, which the track does not have`;
    }
    const patchName =
      typeof own === "string"
        ? own
        : typeof cue.speaker === "string" && Object.hasOwn(styles, cue.speaker)
          ? cue.speaker
          : undefined;
    const merged =
      patchName === undefined
        ? isRecord(captions.style)
          ? captions.style
          : {}
        : patchedStyle(captions.style ?? {}, styles[patchName]);
    const label = captions.speaker_label;
    const drawn =
      isRecord(label) &&
      typeof cue.speaker === "string" &&
      Array.isArray(cue.text)
        ? [{ text: "", style: label.style }, ...(cue.text as unknown[])]
        : cue.text;
    if (
      (patchName !== undefined &&
        !validTextStyle(merged, MAX_CAPTION_FONT_SIZE)) ||
      invalidRunStyle(drawn, fontSelection(merged)) !== undefined
    ) {
      return `cue ${index} of track ${trackId} has a style out of range once its patch is applied`;
    }
  }
  return undefined;
}

function timeOfTooManyAtOnce(
  ranges: readonly { start: number; end: number }[],
): number | undefined {
  const ends = ranges.map((range) => range.end).sort((a, b) => a - b);
  let ended = 0;
  for (const [index, { start }] of ranges.entries()) {
    while (ends[ended] <= start) ended += 1;
    if (index + 1 - ended > MAX_CUES_AT_ONCE) return start;
  }
  return undefined;
}

/** Mirrors `SpeakerLabel::is_valid`. */
function validSpeakerLabel(label: unknown): boolean {
  if (!isRecord(label)) return false;
  const text = label.text;
  return (
    (text === undefined ||
      (typeof text === "string" &&
        text.length > 0 &&
        new TextEncoder().encode(text).length <= MAX_SPEAKER_LABEL_BYTES &&
        !text.includes("\n"))) &&
    (label.style === undefined || validRunStyle(label.style))
  );
}

function runTimesLieIn(text: unknown, duration: number): boolean {
  if (!Array.isArray(text)) return true;
  return text.every((run: unknown) => {
    if (!isRecord(run) || run.time == null) return true;
    const time = run.time as Record<string, unknown>;
    return (
      finiteNumber(time.start) &&
      finiteNumber(time.end) &&
      time.start >= 0 &&
      time.end <= duration
    );
  });
}

/** Mirrors `TextStylePatch::apply`; `null` clears the fields that can be cleared. */
function patchedStyle(base: unknown, patch: unknown): Record<string, unknown> {
  const merged: Record<string, unknown> = isRecord(base) ? { ...base } : {};
  if (!isRecord(patch)) return merged;
  for (const [field, value] of Object.entries(patch)) {
    if (value === undefined) continue;
    if (value === null) delete merged[field];
    else merged[field] = value;
  }
  return merged;
}

/** Mirrors `TextStyle::is_valid`. */
export function validTextStyle(style: unknown, maxFontSize: number): boolean {
  if (!isRecord(style)) return false;
  const within = (value: unknown, low: number, high: number, open = false) =>
    finiteNumber(value) && (open ? value > low : value >= low) && value <= high;
  const background = style.background;
  const family = style.font_family;
  return (
    (family == null ||
      (typeof family === "string" &&
        family.length > 0 &&
        new TextEncoder().encode(family).length <= MAX_FONT_FAMILY_BYTES)) &&
    within(style.font_size ?? 0.05, 0, maxFontSize, true) &&
    (style.fill === undefined || validTextFill(style.fill)) &&
    within(style.line_height ?? 1.2, MIN_LINE_HEIGHT, MAX_LINE_HEIGHT) &&
    within(style.letter_spacing ?? 0, MIN_LETTER_SPACING, MAX_LETTER_SPACING) &&
    validFontWeight(style.font_weight ?? 400) &&
    validEmbolden(style.embolden ?? 0) &&
    within(style.max_width ?? 0.9, 0, 1, true) &&
    (style.max_height == null || within(style.max_height, 0, 1, true)) &&
    (style.font_size_fit == null ||
      validFontSizeFit(style.font_size_fit, maxFontSize)) &&
    (style.line_clamp == null || validLineClamp(style.line_clamp)) &&
    (style.position === undefined || textPosition(style.position)) &&
    (style.anchor === undefined || textPosition(style.anchor)) &&
    (style.strokes === undefined || validTextStrokes(style.strokes)) &&
    (style.shadows === undefined || validTextShadows(style.shadows)) &&
    (style.animators === undefined ||
      validTextAnimators(style.animators, false)) &&
    (style.animator_pivot === undefined ||
      validAnimatorPivot(style.animator_pivot)) &&
    (background == null ||
      (validTextBackground(background) &&
        !(
          isRecord(background) &&
          background.follow === "units" &&
          background.extent === "block" &&
          style.animator_grouping !== "all"
        ))) &&
    (style.highlight == null || validTextHighlight(style.highlight))
  );
}

/** Mirrors `FontSizeFit::is_valid`. */
function validFontSizeFit(fit: unknown, maxFontSize: number): boolean {
  if (!isRecord(fit)) return false;
  const size = (value: unknown): value is number =>
    finiteNumber(value) && value > 0 && value <= maxFontSize;
  return (
    size(fit.min) && (fit.max == null || (size(fit.max) && fit.min <= fit.max))
  );
}

/** Mirrors `LineClamp::is_valid` and `BlockEllipsis::is_valid`. */
export function validLineClamp(clamp: unknown): boolean {
  if (!isRecord(clamp)) return false;
  const ellipsis = clamp.block_ellipsis;
  if (clamp.max_lines === 0) return false;
  if (!isRecord(ellipsis)) return true;
  const mark = ellipsis.string;
  return (
    typeof mark === "string" &&
    mark.length > 0 &&
    new TextEncoder().encode(mark).length <= MAX_BLOCK_ELLIPSIS_BYTES &&
    !/[\p{Cc}\u2028\u2029]/u.test(mark)
  );
}

/** Mirrors `TextHighlight::is_valid`. */
function validTextHighlight(highlight: unknown): boolean {
  if (!isRecord(highlight)) return false;
  const transition = highlight.transition ?? 0;
  return (
    ![highlight.color, highlight.padding, highlight.radius].some(
      keyedStyleValue,
    ) &&
    validTextBackground({
      color: highlight.color,
      padding: highlight.padding,
      radius: highlight.radius,
      border: highlight.border,
    }) &&
    Number.isInteger(transition) &&
    (transition as number) >= 0 &&
    (transition as number) <= MAX_HIGHLIGHT_TRANSITION &&
    (highlight.easing === undefined || validCurve(highlight.easing))
  );
}

/** Mirrors `TextBoxBleed::any`. */
function boxBleeds(background: Record<string, unknown>): boolean {
  const bleed = background.bleed;
  return isRecord(bleed) && Object.values(bleed).some((edge) => edge === true);
}

/** Mirrors `TextBackground::is_valid`. */
function validTextBackground(background: unknown): boolean {
  if (!isRecord(background) || !validTextFill(background.color)) return false;
  if (boxBleeds(background) && background.extent === "revealed") return false;
  if (
    background.follow === "units" &&
    (boxBleeds(background) || background.extent === "revealed")
  )
    return false;
  const offset = (axis: unknown) =>
    finiteNumber(axis) && Math.abs(axis) <= MAX_TEXT_BOX_OFFSET;
  const minSize = background.min_size ?? { x: 0, y: 0 };
  if (
    !validStyled(
      background.offset ?? { x: 0, y: 0 },
      (value) => isRecord(value) && offset(value.x) && offset(value.y),
    ) ||
    !(
      isRecord(minSize) &&
      [minSize.x, minSize.y].every(
        (side) =>
          finiteNumber(side) && side >= 0 && side <= MAX_TEXT_BOX_MIN_SIZE,
      )
    )
  )
    return false;
  const within = (value: unknown, low: number, high: number) =>
    finiteNumber(value) && value >= low && value <= high;
  const border = background.border;
  return (
    validStyled(background.padding, (padding) => {
      const sides = textInsetsSides(padding);
      return (
        sides !== undefined &&
        sides.every((side) => within(side, 0, MAX_TEXT_PADDING))
      );
    }) &&
    validStyled(background.radius ?? 0, (radius) =>
      within(radius, 0, MAX_TEXT_PADDING),
    ) &&
    (border == null ||
      (isRecord(border) &&
        validStyled(
          border.width,
          (width) =>
            finiteNumber(width) &&
            Math.fround(width) > 0 &&
            Math.fround(width) <= Math.fround(MAX_TEXT_BORDER_WIDTH),
        ) &&
        validStyled(border.color, validRgba) &&
        (border.dash == null || validTextDash(border.dash))))
  );
}

/** Mirrors `TextDash::is_valid`. */
function validTextDash(dash: unknown): boolean {
  if (!isRecord(dash) || !Array.isArray(dash.pattern)) return false;
  const pattern = dash.pattern as readonly unknown[];
  const offset = dash.offset ?? 0;
  return (
    pattern.length >= 1 &&
    pattern.length <= MAX_DASH_ENTRIES &&
    pattern.every(
      (entry) =>
        finiteNumber(entry) && entry >= 0 && entry <= MAX_TEXT_DASH_ENTRY,
    ) &&
    pattern.some((entry) => (entry as number) > 0) &&
    finiteNumber(offset) &&
    Math.abs(offset) <= MAX_TEXT_DASH_OFFSET
  );
}

/** Mirrors `TextContent::is_valid`. */
export function validTextContent(text: unknown, encoder: TextEncoder): boolean {
  if (typeof text === "string") {
    return (
      text.length > 0 && encoder.encode(text).length <= MAX_TEXT_CONTENT_BYTES
    );
  }
  if (!Array.isArray(text) || text.length > MAX_TEXT_RUNS) return false;
  let bytes = 0;
  for (const run of text) {
    if (!isRecord(run) || typeof run.text !== "string" || run.text.length === 0)
      return false;
    bytes += encoder.encode(run.text).length;
    const classes = run.class ?? [];
    if (
      !Array.isArray(classes) ||
      classes.length > MAX_RUN_CLASSES ||
      !classes.every(validClassName)
    ) {
      return false;
    }
    const time = run.time;
    if (
      time != null &&
      !(
        isRecord(time) &&
        safeInteger(time.start) &&
        safeInteger(time.end) &&
        time.start >= 0 &&
        time.start < time.end
      )
    ) {
      return false;
    }
  }
  return bytes > 0 && bytes <= MAX_TEXT_CONTENT_BYTES;
}

export interface FontSelection {
  readonly family: string | undefined;
  readonly weight: number;
  readonly style: string;
}

export function fontSelection(style: Record<string, unknown>): FontSelection {
  return {
    family:
      typeof style.font_family === "string" ? style.font_family : undefined,
    weight: typeof style.font_weight === "number" ? style.font_weight : 400,
    style: typeof style.font_style === "string" ? style.font_style : "normal",
  };
}

/** Mirrors `TextContent::invalid_run_style`. */
export function invalidRunStyle(
  text: unknown,
  base: FontSelection,
): number | undefined {
  if (!Array.isArray(text)) return undefined;
  const selections = new Set<string>();
  const shadowLists = new Set<string>();
  for (const [index, run] of (text as readonly unknown[]).entries()) {
    const style = isRecord(run) && isRecord(run.style) ? run.style : undefined;
    if (isRecord(run) && run.style !== undefined && !validRunStyle(run.style))
      return index;
    const family =
      style !== undefined && Object.hasOwn(style, "font_family")
        ? style.font_family
        : base.family;
    const selection = JSON.stringify([
      typeof family === "string"
        ? family.replace(/[A-Z]/g, (letter) => letter.toLowerCase())
        : null,
      style?.font_weight ?? base.weight,
      style?.font_style ?? base.style,
    ]);
    if (!selections.has(selection)) {
      if (selections.size === MAX_TEXT_FONT_SELECTIONS) return index;
      selections.add(selection);
    }
    if (style?.shadows !== undefined) {
      const list = runShadowList(style);
      if (!shadowLists.has(list)) {
        if (shadowLists.size === MAX_TEXT_RUN_SHADOW_LISTS) return index;
        shadowLists.add(list);
      }
    }
  }
  return undefined;
}

/** Mirrors `TextContent::invalid_run_style`. */
function runShadowList(style: Record<string, unknown>): string {
  const constant = (value: unknown) =>
    isRecord(value) && value.mode === "constant" ? value.value : value;
  const sorted = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(sorted);
    if (!isRecord(value)) return value;
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((key) => [key, sorted(value[key])]),
    );
  };
  const shadows = (style.shadows as readonly unknown[]).map((shadow) => {
    const fields = shadow as Record<string, unknown>;
    return [
      constant(fields.color),
      constant(fields.offset ?? { x: 0, y: 0 }),
      constant(fields.blur ?? 0),
    ];
  });
  return JSON.stringify(sorted([shadows, style.font_scale ?? null]));
}

/** Mirrors `TextRunStyle::is_valid`. */
function validRunStyle(style: unknown): boolean {
  if (!isRecord(style)) return false;
  const family = style.font_family;
  const scale = style.font_scale;
  return (
    (family == null ||
      (typeof family === "string" &&
        family.length > 0 &&
        new TextEncoder().encode(family).length <= MAX_FONT_FAMILY_BYTES)) &&
    (style.font_weight === undefined || validFontWeight(style.font_weight)) &&
    (scale === undefined ||
      (isRecord(scale) &&
        scale.mode !== "data" &&
        validScalarAnimation(
          scale,
          Math.fround(MIN_FONT_SCALE),
          Math.fround(MAX_FONT_SCALE),
        ))) &&
    (style.letter_spacing === undefined ||
      (finiteNumber(style.letter_spacing) &&
        style.letter_spacing >= MIN_LETTER_SPACING &&
        style.letter_spacing <= MAX_LETTER_SPACING)) &&
    (style.fill === undefined || validTextFill(style.fill)) &&
    (style.strokes === undefined || validTextStrokes(style.strokes)) &&
    (style.background_color === undefined ||
      validRgba(style.background_color)) &&
    (style.background === undefined ||
      (style.background_color === undefined &&
        isRecord(style.background) &&
        (style.background.extent ?? "line") === "line" &&
        !boxBleeds(style.background) &&
        (style.background.follow ?? "layout") === "layout" &&
        validTextBackground(style.background))) &&
    (style.shadows === undefined || validTextShadows(style.shadows))
  );
}

/** Mirrors `valid_class_name`. */
function validClassName(name: unknown): boolean {
  return (
    typeof name === "string" &&
    name.length > 0 &&
    name.length <= MAX_CLASS_NAME_BYTES &&
    /^[A-Za-z0-9_-]+$/.test(name)
  );
}

/** Mirrors `valid_animators`. */
export function validTextAnimators(
  animators: unknown,
  runsStatic: boolean,
): boolean {
  if (!Array.isArray(animators) || animators.length > MAX_TEXT_ANIMATORS)
    return false;
  return animators.every((animator: unknown) => {
    if (!isRecord(animator) || !isRecord(animator.selector)) return false;
    const selector = animator.selector;
    if (runsStatic && (selector.type === "timing" || selector.type === "class"))
      return false;
    let selected: boolean;
    switch (selector.type) {
      case "range": {
        const [low, high] =
          selector.units === "index"
            ? [-MAX_RANGE_INDEX, 2 * MAX_RANGE_INDEX]
            : [MIN_RANGE_PERCENT, MAX_RANGE_PERCENT];
        selected =
          [selector.start, selector.end, selector.offset].every((value) =>
            validScalarAnimation(value, low, high),
          ) &&
          validScalarAnimation(selector.amount, 0, 1) &&
          (selector.easing === undefined || validCurve(selector.easing));
        break;
      }
      case "timing":
        selected =
          selector.ramp === undefined ||
          (safeInteger(selector.ramp) && selector.ramp >= 0);
        break;
      case "class":
        selected = validClassName(selector.class);
        break;
      case "nth":
        selected =
          safeInteger(selector.step) &&
          selector.step >= 1 &&
          selector.step <= MAX_NTH_STEP &&
          (selector.offset === undefined ||
            (safeInteger(selector.offset) &&
              selector.offset < selector.step)) &&
          validScalarAnimation(selector.amount, 0, 1);
        break;
      case "wave":
        selected =
          finiteNumber(selector.wavelength) &&
          Math.fround(selector.wavelength) > 0 &&
          Math.fround(selector.wavelength) <= MAX_RANGE_INDEX &&
          validScalarAnimation(selector.phase) &&
          validScalarAnimation(selector.min, -1, 1) &&
          validScalarAnimation(selector.max, -1, 1);
        break;
      case "wiggly":
        selected =
          (selector.wiggles_per_second === undefined ||
            (finiteNumber(selector.wiggles_per_second) &&
              selector.wiggles_per_second >= 0 &&
              Math.fround(selector.wiggles_per_second) <=
                MAX_WIGGLES_PER_SECOND)) &&
          (selector.correlation === undefined ||
            (finiteNumber(selector.correlation) &&
              selector.correlation >= 0 &&
              Math.fround(selector.correlation) <= 1)) &&
          validScalarAnimation(selector.min_amount, -1, 1) &&
          validScalarAnimation(selector.max_amount, -1, 1) &&
          validScalarAnimation(selector.temporal_phase) &&
          validScalarAnimation(selector.spatial_phase);
        break;
      default:
        selected = false;
    }
    return selected && validAnimatorProperties(animator.properties ?? {});
  });
}

/** Mirrors `TextAnimatorProperties::is_valid`. */
function validAnimatorProperties(properties: unknown): boolean {
  if (!isRecord(properties)) return false;
  const vec2 = (animation: unknown, low: number, high: number) => {
    if (animation === undefined) return true;
    const channels = splitChannels(animation);
    if (channels !== undefined)
      return (
        channels.length === 2 &&
        channels.every((channel) => validScalarAnimation(channel, low, high))
      );
    const values = animationValues<unknown>(animation);
    return (
      values !== undefined &&
      values.every(
        (value) =>
          isRecord(value) &&
          [value.x, value.y].every(
            (axis) => finiteNumber(axis) && axis >= low && axis <= high,
          ),
      )
    );
  };
  const color = (animation: unknown) => {
    if (animation === undefined) return true;
    const values = animationValues<unknown>(animation);
    return values !== undefined && values.every(validRgba);
  };
  return (
    vec2(properties.offset, -MAX_ANIMATOR_OFFSET, MAX_ANIMATOR_OFFSET) &&
    vec2(properties.scale, 0, MAX_ANIMATOR_SCALE) &&
    validScalarAnimation(properties.rotation_degrees) &&
    validScalarAnimation(properties.opacity, 0, 1) &&
    color(properties.fill) &&
    color(properties.stroke) &&
    validScalarAnimation(properties.stroke_width, 0, MAX_TEXT_STROKE_EXTENT) &&
    validScalarAnimation(
      properties.tracking,
      MIN_LETTER_SPACING,
      MAX_LETTER_SPACING,
    ) &&
    (properties.advance_follows_scale !== true || present(properties.scale)) &&
    (properties.reveal == null || validTextReveal(properties.reveal))
  );
}

/** Mirrors `TextReveal::is_valid`. */
function validTextReveal(reveal: unknown): boolean {
  return (
    isRecord(reveal) &&
    validScalarAnimation(reveal.progress, 0, 1) &&
    validScalarAnimation(reveal.angle_degrees) &&
    validScalarAnimation(reveal.feather, 0, MAX_REVEAL_FEATHER)
  );
}

/** Mirrors `valid_animator_pivot`: each fraction of a group's box in `[0, 1]`. */
export function validAnimatorPivot(pivot: unknown): boolean {
  const fraction = (value: unknown) =>
    finiteNumber(value) && value >= 0 && value <= 1;
  return isRecord(pivot) && fraction(pivot.x) && fraction(pivot.y);
}

function styledValues(value: unknown): readonly unknown[] | undefined {
  if (!isRecord(value) || !("mode" in value)) return [value];
  if (value.mode !== "constant" && value.mode !== "keyframes") return undefined;
  return animationValues<unknown>(value);
}

function validStyled(
  value: unknown,
  check: (value: unknown) => boolean,
): boolean {
  const values = styledValues(value);
  return values !== undefined && values.every(check);
}

function keyedStyleValue(value: unknown): boolean {
  return isRecord(value) && "mode" in value;
}

export function validTextFillValues(fill: unknown): boolean {
  return validStyled(fill, (paint) =>
    isRecord(paint) && "type" in paint ? validPaint(paint) : validRgba(paint),
  );
}

export function textFillSharesStructure(fill: unknown): boolean {
  const values = styledValues(fill);
  if (values === undefined || values.length <= 1) return true;
  const first = paintStructure(values[0]);
  return values.every((paint) => paintStructure(paint) === first);
}

export function validTextFill(fill: unknown): boolean {
  return validTextFillValues(fill) && textFillSharesStructure(fill);
}

/** Mirrors `valid_strokes`. */
export function validTextStrokes(strokes: unknown): boolean {
  if (!Array.isArray(strokes) || strokes.length > MAX_TEXT_STROKES)
    return false;
  let extent = 0;
  for (const stroke of strokes) {
    if (!isRecord(stroke) || !validStyled(stroke.color, validRgba)) {
      return false;
    }
    const widths = styledValues(stroke.width);
    if (
      widths === undefined ||
      !widths.every((width) => finiteNumber(width) && Math.fround(width) > 0)
    ) {
      return false;
    }
    const widest = Math.max(
      ...widths.map((width) => Math.fround(width as number)),
    );
    extent = Math.fround(extent + widest);
  }
  return extent <= Math.fround(MAX_TEXT_STROKE_EXTENT);
}

/** Mirrors `valid_shadows`. */
export function validTextShadows(shadows: unknown): boolean {
  if (!Array.isArray(shadows) || shadows.length > MAX_TEXT_SHADOWS)
    return false;
  const offset = (value: unknown) =>
    finiteNumber(value) && Math.abs(value) <= MAX_TEXT_SHADOW_OFFSET;
  return shadows.every((shadow: unknown) => {
    if (!isRecord(shadow)) return false;
    return (
      validStyled(shadow.color, validRgba) &&
      (shadow.offset === undefined ||
        validStyled(
          shadow.offset,
          (value) => isRecord(value) && offset(value.x) && offset(value.y),
        )) &&
      validStyled(
        shadow.blur ?? 0,
        (blur) =>
          finiteNumber(blur) && blur >= 0 && blur <= MAX_TEXT_SHADOW_BLUR,
      )
    );
  });
}

export function validEmbolden(embolden: unknown): boolean {
  return (
    finiteNumber(embolden) &&
    Math.fround(embolden) >= 0 &&
    Math.fround(embolden) <= Math.fround(MAX_EMBOLDEN)
  );
}

export function validFontWeight(weight: unknown): boolean {
  return (
    Number.isInteger(weight) &&
    (weight as number) >= MIN_FONT_WEIGHT &&
    (weight as number) <= MAX_FONT_WEIGHT
  );
}
