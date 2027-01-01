# Text

Text content, its style, its boxes and the animators that move it by unit.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## TextContent

A text: one string, or runs whose texts joined are the text.

Written as `"Hello"` or `[{ "text": "Hel" }, { "text": "lo", "class": ["key"] }]`.

| Form | Limits | Text |
|---|---|---|
| `string` |  | One string; `\n` starts a line. |
| [`TextRun`](#textrun)`[]` | items <= 512 | Runs in order; their texts joined are the text. |

## TextRun

A piece of a text with its own style, that animators' Class and Timing selectors can pick.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `class` | `string[]` | optional | items <= 8 | Names Class selectors match, each 1 to 64 bytes of `A-Z`, `a-z`, `0-9`, `_` and `-`; at most `MAX_RUN_CLASSES` (8). |
| `style` | [`TextRunStyle`](#textrunstyle)` \| null` | optional |  | Changes to the holder's style for this run's characters. |
| `text` | `string` | required |  | Non-empty; `\n` starts a line. A grapheme cluster spanning two runs belongs to the run holding its first byte. |
| `time` | [`RunTime`](#runtime)` \| null` | optional |  | When the run is said, from the holder's start (a caption cue's start, or a text generator's picture time zero). A cut that removes the time a run is said keeps its text without a time; a split gives each part the runs said in it and every untimed run. |

## TextRunStyle

A run's changes to its holder's text style, as an inline box's own CSS properties. Each
field set replaces the holder's value for the run's characters; a field left out keeps it.
A change of family, weight, style, size or letter spacing shapes the run apart and can move
line breaks; fill, strokes, background and decorations only paint.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `background` | [`TextBackground`](#textbackground)` \| null` | optional |  | A box behind the run on each line over its advances and em box, padded, moved, rounded, bordered and painted as a text style's `background`, lengths in fractions of the run's size, as CSS paints an inline box's background, padding and border. Its `extent` is `line`, it does not bleed and it follows the layout; not with `background_color`. It moves nothing: padding paints over neighbors. |
| `background_color` | [`Rgba`](animation.md#rgba)` \| null` | optional |  | A box behind the run on each line, its advances wide and its em box tall, as CSS `background-color` paints an inline box. |
| `fill` | [`Styled`](animation.md#styled)`<`[`Paint`](generators.md#paint)`> \| null` | optional |  | What paints the run's glyphs; gradient positions are in the text's layout box, as the text's fill. Bare or keyframed, as the text's fill. |
| `font_family` | `string \| null` | optional |  | The family, as a text style's `font_family`; `null` draws from the fallback order alone. |
| `font_scale` | [`Animated`](animation.md#animated)`<number> \| null` | optional |  | The run's size as a multiple of the text's font size, in `[0.1, 10]`, as CSS `font-size: <n>em`. Lines are laid out again when it changes; keyframes are in the holder's time. |
| `font_style` | [`FontStyle`](#fontstyle)` \| null` | optional |  | The face style, as a text style's `font_style`. |
| `font_synthesis_weight` | [`FontSynthesis`](#fontsynthesis)` \| null` | optional |  | As a text style's `font_synthesis_weight`. |
| `font_weight` | `integer \| null` | optional | format uint16 | The weight in `[1, 1000]`, as a text style's `font_weight`. |
| `letter_spacing` | `number \| null` | optional |  | Space after each character, as a fraction of the run's size, in `[-0.5, 1]`. |
| `line_through` | `boolean \| null` | optional |  | See `TextStyle::line_through`. |
| `shadows` | [`TextShadow`](#textshadow)`[] \| null` | optional | items <= 4 | Shadows of the run's glyphs in place of the text's, as CSS `text-shadow` set on an inline box, lengths in fractions of the run's size; empty casts none. At most `MAX_TEXT_SHADOWS` (4); a text's runs set at most `MAX_TEXT_RUN_SHADOW_LISTS` (4) distinct lists, a list counted once per distinct `font_scale`. Every shadow lies beneath every glyph. |
| `strokes` | [`TextStroke`](#textstroke)`[] \| null` | optional | items <= 8 | The run's bands, as a text style's `strokes`, widths in fractions of the run's size. |
| `underline` | `boolean \| null` | optional |  | See `TextStyle::underline`. |

## TextStyle

How text looks and where it lies, for caption cues or a text `Generator`.

The font size is a fraction of the canvas's shorter side, the wrapping width a fraction
of the canvas width, and strokes, shadows and padding fractions of the font size. The
engine draws with its host's registered fonts, `font_family` first, then the rest in
fallback order.

Painting is bottom to top as in CSS: background boxes, shadows (last listed lowest),
strokes (outermost lowest), fill, then color glyphs.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `align` | [`TextAlign`](#textalign) | default `"center"` |  | How lines align within the text. |
| `anchor` | [`Vec2`](animation.md#vec2) | default `{"x":0.5,"y":1}` |  | The point of the text placed at `position`, with its background, its highlight box and its strokes at their widest, whether they are drawn at the time or not; `(0.5, 1)` is its bottom center. Each coordinate within `MAX_TEXT_POSITION` (1024). |
| `animator_grouping` | [`AnimatorGrouping`](#animatorgrouping) | optional |  | The units whose characters the animators scale and turn about one pivot. |
| `animator_pivot` | [`Vec2`](animation.md#vec2) | optional |  | Where in each group's box (the union of its characters' advances by their em boxes) the pivot lies, fractions from its left and top in `[0, 1]`, as CSS `transform-origin` percentages: `(0.5, 0.5)`, the default, is its center, `(0.5, 0.8)` its baseline's center on one line. Not animated. |
| `animators` | [`TextAnimator`](#textanimator)`[]` | optional | items <= 16 | Per-character motion and color, applied in order, at most `MAX_TEXT_ANIMATORS` (16). Keyframes are in the holder's time (since a caption cue's start, or a text generator's picture time). They never re-break lines while they play; an animator whose advance follows its scale makes the text wrap with room for its largest scale. |
| `background` | [`TextBackground`](#textbackground)` \| null` | default `null` |  | A box behind each line. |
| `embolden` | `number` | optional |  | How far each glyph's outline is grown on every side, as a fraction of its font size, in `[0, 0.1]`, on top of a synthesized bold. Advances and line breaks do not change; color and bitmap glyphs are drawn as they are. Not animated. Default 0. |
| `fill` | [`Styled`](animation.md#styled)`<`[`Paint`](generators.md#paint)`>` | default `{"color":{"alpha":1,"blue":1,"green":1,"red":1},"type":"solid"}` |  | What paints the glyphs; a color reads as a solid paint. Gradient positions are in the text's layout box, `(0, 0)` top-left to `(1, 1)` bottom-right, and a radial radius is a fraction of the box's shorter side. Default solid white. Keyframes interpolate as an animated paint does. |
| `font_family` | `string \| null` | optional |  | The family, as the font's name table gives it (typographic family, else family), matched ASCII case-insensitively. Among the faces of the family, those that carry this name themselves come first (`Foo Condensed` in the family `Foo`), then those nearest to the normal width, then the style and the weight decide. Missing glyphs and unknown families fall back to the other fonts in order; `None` uses the fallback order alone. Non-empty, at most `MAX_FONT_FAMILY_BYTES` (256) bytes. |
| `font_size` | `number` | default `0.05` |  | Font size as a fraction of the canvas's shorter side: positive, at most `MAX_CAPTION_FONT_SIZE` (0.25) on a caption track and `MAX_TEXT_GENERATOR_FONT_SIZE` (1) in a text generator. |
| `font_size_fit` | [`FontSizeFit`](#fontsizefit)` \| null` | optional |  | The range the font size is fitted in so the text fits its box. `None` draws at the font size as set. |
| `font_style` | [`FontStyle`](#fontstyle) | optional |  | The face style matched before weight, as CSS Fonts 4 matches `font-style`. A face that is neither italic nor oblique is sheared by 14 degrees when one is asked; bitmap glyphs stay upright. Default `normal`. |
| `font_synthesis_weight` | [`FontSynthesis`](#fontsynthesis) | optional |  | Whether a bold the faces lack is drawn, as CSS `font-synthesis-weight`. Default `none` (CSS defaults to `auto`). |
| `font_weight` | `integer` | default `400` | format uint16 | The weight in `[1, 1000]` used to match a family's faces, as CSS Fonts 4 matches `font-weight`. Variable faces draw at it, clamped to their `wght` axis; a face is synthetically emboldened only under `font_synthesis_weight`. |
| `highlight` | [`TextHighlight`](#texthighlight)` \| null` | optional |  | A box over the timed run being said. Needs timed runs; without them it draws nothing. |
| `letter_spacing` | `number` | default `0` |  | Space after each character, as a fraction of the font size, in `[-0.5, 1]`, added as CSS `letter-spacing` does: none after a line's last character or within cursive scripts such as Arabic. A non-zero value turns optional ligatures off. |
| `line_clamp` | [`LineClamp`](#lineclamp)` \| null` | optional |  | Where lines are cut and what ends a cut line, as CSS `line-clamp`. `None` cuts nothing. |
| `line_height` | `number` | default `1.2` |  | Baseline-to-baseline distance in font sizes, in `[0.5, 3]`. Each line's em box (0.8 font sizes above the baseline, 0.2 below) is centered in a taller line. |
| `line_through` | `boolean` | optional |  | A line through the glyphs, as CSS `text-decoration-line: line-through`, placed by the font. |
| `max_height` | `number \| null` | optional |  | Height the lines' box fits in, as a fraction of the canvas height, in `(0, 1]`, for `font_size_fit` and `line_clamp`. Text taller than it still draws past it, as CSS `max-height` lets a box with visible overflow. `None` sets no height. |
| `max_width` | `number` | default `0.9` |  | Width text wraps at, as a fraction of the canvas width, in `(0, 1]`. |
| `position` | [`Vec2`](animation.md#vec2) | default `{"x":0.5,"y":0.92}` |  | Where on the canvas the text's anchor lies, `(0, 0)` top-left to `(1, 1)` bottom-right; each coordinate within `MAX_TEXT_POSITION` (1024). |
| `shadows` | [`TextShadow`](#textshadow)`[]` | optional | items <= 4 | Shadows of the glyphs and strokes, the first on top, as CSS `text-shadow` lists them. At most `MAX_TEXT_SHADOWS` (4). |
| `strokes` | [`TextStroke`](#textstroke)`[]` | optional | items <= 8 | Bands around the glyphs, innermost first, each outside the one before. At most `MAX_TEXT_STROKES` (8), widths summing to at most `MAX_TEXT_STROKE_EXTENT` (0.5). A band takes 5 steps per pixel of the text's raster (of each character's, in an animated text), whatever its width; a frame with a text of more than 2^29 steps, those of its letters included, fails. Past 1920x1080 the limit grows with the picture, up to 2^31 from 3840x2160 on. |
| `underline` | `boolean` | optional |  | A line under the glyphs, as CSS `text-decoration-line: underline`, placed by the font. |

## TextStylePatch

Changes to a `TextStyle`. Each field set replaces the base's whole value (lists are not
merged); a field left out keeps the base's.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `align` | [`TextAlign`](#textalign)` \| null` | optional |  | See `TextStyle::align`. |
| `anchor` | [`Vec2`](animation.md#vec2)` \| null` | optional |  | See `TextStyle::anchor`. |
| `animator_grouping` | [`AnimatorGrouping`](#animatorgrouping)` \| null` | optional |  | See `TextStyle::animator_grouping`. |
| `animator_pivot` | [`Vec2`](animation.md#vec2)` \| null` | optional |  | See `TextStyle::animator_pivot`. |
| `animators` | [`TextAnimator`](#textanimator)`[] \| null` | optional | items <= 16 | See `TextStyle::animators`. |
| `background` | [`TextBackground`](#textbackground)` \| null` | optional |  | The box behind each line; `null` removes the base's. |
| `embolden` | `number \| null` | optional |  | See `TextStyle::embolden`. |
| `fill` | [`Styled`](animation.md#styled)`<`[`Paint`](generators.md#paint)`> \| null` | optional |  | See `TextStyle::fill`. |
| `font_family` | `string \| null` | optional |  | The family; `null` draws from the fallback order alone. |
| `font_size` | `number \| null` | optional |  | See `TextStyle::font_size`. |
| `font_size_fit` | [`FontSizeFit`](#fontsizefit)` \| null` | optional |  | See `TextStyle::font_size_fit`; `null` removes the base's. |
| `font_style` | [`FontStyle`](#fontstyle)` \| null` | optional |  | See `TextStyle::font_style`. |
| `font_synthesis_weight` | [`FontSynthesis`](#fontsynthesis)` \| null` | optional |  | See `TextStyle::font_synthesis_weight`. |
| `font_weight` | `integer \| null` | optional | format uint16 | See `TextStyle::font_weight`. |
| `highlight` | [`TextHighlight`](#texthighlight)` \| null` | optional |  | The box over the timed run being said; `null` removes the base's. |
| `letter_spacing` | `number \| null` | optional |  | See `TextStyle::letter_spacing`. |
| `line_clamp` | [`LineClamp`](#lineclamp)` \| null` | optional |  | See `TextStyle::line_clamp`; `null` removes the base's. |
| `line_height` | `number \| null` | optional |  | See `TextStyle::line_height`. |
| `line_through` | `boolean \| null` | optional |  | See `TextStyle::line_through`. |
| `max_height` | `number \| null` | optional |  | See `TextStyle::max_height`; `null` removes the base's. |
| `max_width` | `number \| null` | optional |  | See `TextStyle::max_width`. |
| `position` | [`Vec2`](animation.md#vec2)` \| null` | optional |  | See `TextStyle::position`. |
| `shadows` | [`TextShadow`](#textshadow)`[] \| null` | optional | items <= 4 | See `TextStyle::shadows`. |
| `strokes` | [`TextStroke`](#textstroke)`[] \| null` | optional | items <= 8 | See `TextStyle::strokes`. |
| `underline` | `boolean \| null` | optional |  | See `TextStyle::underline`. |

## TextAlign

How lines of text align within it.

| Value | Text |
|---|---|
| `"start"` | Left. |
| `"center"` | Centered. |
| `"end"` | Right. |

## FontStyle

Which faces of a family text prefers, as CSS `font-style`.

| Value | Text |
|---|---|
| `"normal"` | Upright faces, then oblique, then italic. |
| `"italic"` | Italic faces, then oblique, then upright ones sheared. |
| `"oblique"` | Oblique faces, then italic, then upright ones sheared. |

## FontSynthesis

Whether text may draw a bold its faces lack, as CSS `font-synthesis-weight`.

| Value | Text |
|---|---|
| `"none"` | Faces draw as they are. |
| `"auto"` | At a weight of 600 or more, a face whose weights (its `wght` axis, or its own weight) stay under 600 draws its outlines emboldened by 1/48 em on each side, as `FT_GlyphSlot_Embolden` emboldens. Advances, line breaks and the layout do not change; color and bitmap glyphs draw as they are. |

## FontSizeFit

The font sizes a text is fitted between, as fractions of the canvas's shorter side.

The text draws at the largest size in `[min, max]` at which no line breaks inside a word,
the lines fit the box's height, and there are no more lines than `line_clamp.max_lines`.
When no size fits, it draws at `min`. A `min` above `max` wins, as CSS `min-width` does.
Sizes are tried by bisection over `max`, `min` and the multiples of `1 / 8192` between.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `max` | `number \| null` | optional |  | Largest font size, at least `min` and at most the holder's largest font size. `None` is `font_size`, so the text only shrinks. |
| `min` | `number` | required |  | Smallest font size, positive. At most the holder's largest font size. |

## LineClamp

Lines past a clamp point are discarded, as CSS Overflow 4 `line-clamp` discards them.

The clamp point is after the last line within `max_lines` that fits the box's height, and
never before the first line. Unlike CSS, the height counts without `max-lines: auto`, so
clamped text stays inside a box that has one. A cut line is shortened to its last word end,
else its last character, at which the ellipsis fits after it. Text animators count no unit
for the ellipsis, which moves with the character before it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `block_ellipsis` | [`BlockEllipsis`](#blockellipsis) | default `"ellipsis"` |  | What ends the last kept line of cut text. Default `ellipsis`, as CSS `line-clamp` sets it. |
| `max_lines` | `integer \| null` | optional | format uint32, >= 1 | Most lines, at least 1, as CSS `max-lines`. `None` cuts at the box's height alone. |

## BlockEllipsis

What ends a line that a clamp cuts, as CSS `block-ellipsis`.

| Form | Limits | Text |
|---|---|---|
| `"no_ellipsis"` |  | No mark. The cut line keeps its own end. |
| `"ellipsis"` |  | U+2026 HORIZONTAL ELLIPSIS. |
| `{ string }` |  | This text, 1 to `MAX_BLOCK_ELLIPSIS_BYTES` (64) bytes with no control characters or line and paragraph separators. |

### Form { string }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `string` | `string` | required |  | The text drawn at the end of a cut line. |

## TextStroke

A band around the glyphs and the strokes listed before it, drawn behind them.

Each value is bare or keyframed (`Styled`).

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `color` | [`Styled`](animation.md#styled)`<`[`Rgba`](animation.md#rgba)`>` | required |  | Band color. |
| `width` | [`Styled`](animation.md#styled)`<number>` | required |  | Band width as a fraction of the font size, positive; a text's strokes sum to at most `MAX_TEXT_STROKE_EXTENT` (0.5), each keyed width counted at its largest. |

## TextDash

Dashes along a box border, as SVG `stroke-dasharray` and `stroke-dashoffset`: they start at
the end of the top-left corner and run clockwise.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `offset` | `number` | optional |  | How far into the pattern the border starts, in font sizes, in `[-16, 16]`. |
| `pattern` | `number[]` | required | items >= 1, items <= 16 | Alternating dash and gap lengths, as fractions of the font size: one to `MAX_DASH_ENTRIES` (16) entries in `[0, 4]`, not all zero. An odd count repeats once more to pair up. |

## TextShadow

A shadow of a text's glyphs and strokes, behind them.

Each value is bare or keyframed (`Styled`).

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `blur` | [`Styled`](animation.md#styled)`<number>` | default `0` |  | Blur radius in font sizes, as CSS `text-shadow` takes it (the Gaussian's standard deviation is half of it). In `[0, 1]` (`MAX_TEXT_SHADOW_BLUR` (1)). |
| `color` | [`Styled`](animation.md#styled)`<`[`Rgba`](animation.md#rgba)`>` | required |  | Shadow color. |
| `offset` | [`Styled`](animation.md#styled)`<`[`Vec2`](animation.md#vec2)`>` | default `{"x":0,"y":0}` |  | Offset in font sizes, +x right, +y down; each component in `[-1, 1]` (`MAX_TEXT_SHADOW_OFFSET` (1)). |

## TextBackground

A box behind each line of text, as CSS draws an inline box's background with
`box-decoration-break: clone`: each line's box has its own padding, radius and border.

Its color, padding, radius and border values are bare or keyframed (`Styled`).

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `bleed` | [`TextBoxBleed`](#textboxbleed) | optional |  | Edges of every box that run on to the edge of the text's frame: the canvas for a caption, the generator's picture for a text generator. With a gradient paint this is a shade behind the text. Only with `extent` `line` or `block`. Default none. |
| `border` | [`TextBoxBorder`](#textboxborder)` \| null` | optional |  | A line inside the box's edge, as a CSS border. `None` draws none. |
| `color` | [`Rgba`](animation.md#rgba)` \| `[`Styled`](animation.md#styled)`<`[`Paint`](generators.md#paint)`>` | required |  | Box paint: a color, or a gradient whose positions are in each box's unit square, as a layout box's background. A solid paint is written as its color. |
| `extent` | [`TextBoxExtent`](#textboxextent) | optional |  | Which part of each line the box spans. |
| `follow` | [`TextBoxFollow`](#textboxfollow) | optional |  | What the boxes move with. Default `layout`. |
| `min_size` | [`Vec2`](animation.md#vec2) | optional |  | The smallest box, as fractions of the font size, width and height each in `[0, 32]`, as CSS `min-width` and `min-height`: a smaller padded box grows evenly about its center. Default none. |
| `offset` | [`Styled`](animation.md#styled)`<`[`Vec2`](animation.md#vec2)`>` | optional |  | How far every box is moved from its text, as fractions of the font size, each axis in `[-2, 2]`; the glyphs stay. Default none. |
| `padding` | [`Styled`](animation.md#styled)`<`[`TextInsets`](#textinsets)`>` | default `0` |  | Space between the text and the box edge, as fractions of the font size, each side in `[0, 2]`. Keyframes interpolate each side. |
| `radius` | [`Styled`](animation.md#styled)`<number>` | optional |  | Every corner's radius, as a fraction of the font size, in `[0, 2]`; each box's radius is capped at half its shorter side, as CSS `border-radius`. Default 0. |

## TextBoxBleed

Which edges of a text box run on to the edge of the text's frame (`TextBackground::bleed`).
A bleeding edge takes no radius and no border: they lie past the frame.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `bottom` | `boolean` | default `false` |  | The bottom edge. |
| `left` | `boolean` | default `false` |  | The left edge. |
| `right` | `boolean` | default `false` |  | The right edge. |
| `top` | `boolean` | default `false` |  | The top edge. |

## TextBoxBorder

The border of a text box, drawn inside the box's edge.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `color` | [`Styled`](animation.md#styled)`<`[`Rgba`](animation.md#rgba)`>` | required |  | Line color, bare or keyframed. |
| `dash` | [`TextDash`](#textdash)` \| null` | optional |  | Dashes along the border's center line; `None` draws it solid. |
| `width` | [`Styled`](animation.md#styled)`<number>` | required |  | Width as a fraction of the font size, in `(0, 0.5]`, bare or keyframed. |

## TextBoxExtent

Which part of each line a text's background box spans, where tracking and pushing place its
characters.

| Value | Text |
|---|---|
| `"line"` | From the line's first character to its last that is not a hanging space. |
| `"revealed"` | From the first to the last revealed character that is not white space: shown, not scaled to nothing, and not hidden by a reveal. A line with none has no box; a text without animators draws as `line`. |
| `"block"` | One box over the whole layout box, `max_width` wide and as tall as the lines. |

## TextBoxFollow

What a text's boxes move with (`TextBackground::follow`).

| Value | Text |
|---|---|
| `"layout"` | The layout: animators move the glyphs and not the boxes. |
| `"units"` | The animated units, as CSS moves an inline box's background with its box: a line's box is cut where the drawn motion of its characters changes, and each piece takes the move, opacity and reveal of its characters. A cut edge has no padding, radius or border, so pieces that move alike draw the box as `layout` does. With `extent` `line`, or `block` under `animator_grouping` `all` (the box then moves with the text's first character); not with `bleed`. |

## TextInsets

A length on each side of a text box, as fractions of the font size: one number for every side, the CSS shorthand of one to four numbers ("0.1 0.3": top first, clockwise), or the sides object, missing sides 0.

| Form | Limits | Text |
|---|---|---|
| `number` |  |  |
| `string` | pattern `^ *-?(\d+\.?\d*\|\.\d+)( +-?(\d+\.?\d*\|\.\d+)){0,3} *$` |  |
| `{ bottom, left, right, top }` |  |  |

### Form { bottom, left, right, top }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `bottom` | `number` | optional |  | The bottom side, as a fraction of the font size. |
| `left` | `number` | optional |  | The left side, as a fraction of the font size. |
| `right` | `number` | optional |  | The right side, as a fraction of the font size. |
| `top` | `number` | optional |  | The top side, as a fraction of the font size. |

## TextHighlight

A box over the timed run being said, sliding from run to run, drawn over the background
boxes and under the glyphs. The run is the timed run that started last; before the first
starts there is none.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `border` | [`TextBoxBorder`](#textboxborder)` \| null` | optional |  | A line inside the box's edge, as a background's `border`. |
| `color` | [`Rgba`](animation.md#rgba)` \| `[`Paint`](generators.md#paint) | required |  | Box paint, as a background's `color`. A solid paint is written as its color. |
| `easing` | [`Easing`](animation.md#easing) | optional |  | The slide's timing curve. |
| `gap` | [`HighlightGap`](#highlightgap) | optional |  | What the box does between a run's end and the next run's start. |
| `padding` | [`TextInsets`](#textinsets) | default `0` |  | Space between the run and the box edge, as a background's `padding`. |
| `radius` | `number` | optional |  | Every corner's radius, as a background's `radius`. |
| `transition` | [`MediaTime`](timeline.md#mediatime) | optional |  | How long the box takes to slide to the next run once it starts, at most `MAX_HIGHLIGHT_TRANSITION` (1200000); 0 jumps. A change during a slide starts where the box is. |

## HighlightGap

What a highlight does after its run ends, before the next starts.

| Value | Text |
|---|---|
| `"hold"` | Stays on the run until the next starts or its holder ends. |
| `"hide"` | Is drawn only while its run lasts; a run that starts after the last one ended takes the box without sliding. |

## TextReveal

A straight edge that shows a unit up to it, as a linear wipe: across the unit's box (its
advances by its em boxes, outset by its strokes) in the direction `angle_degrees`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `angle_degrees` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | The direction the edge travels, clockwise degrees with y down: 0 reveals left to right, 90 top to bottom. Default 0. |
| `feather` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | The edge's softness in font sizes, in `[0, 1]`; 0 is a one-pixel antialiased step. Default 0. |
| `progress` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | How much of a fully selected unit shows, in `[0, 1]`: 0 hides it, 1 shows it whole. A unit selected by `w` shows `1 + w (progress - 1)`. Default 0. |

## TextUnit

The units a Range selector counts.

| Value | Text |
|---|---|
| `"characters"` | Grapheme clusters, spaces included. A text whose animators count characters is set without the font's optional ligatures, so each letter is one; joined scripts keep their forms. |
| `"characters_excluding_spaces"` | Grapheme clusters that are not white space. |
| `"words"` | UAX #29 words that hold a letter or digit; a CJK ideograph is a word. |
| `"lines"` | Laid-out lines. |

## TextAnimator

One animator: what it selects, and what it does to what it selects.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `properties` | [`TextAnimatorProperties`](#textanimatorproperties) | default `{}` |  | Applied to each character in proportion to its selection. |
| `selector` | [`TextSelector`](#textselector) | required |  | Gives each character its selection, in `[0, 1]` unless a Range selector's easing or a Wave or Wiggly selector's range leaves it. |

## AnimatorGrouping

The units whose clusters scale and turn about one pivot, as After Effects' Anchor Point
Grouping.

| Value | Text |
|---|---|
| `"character"` | Each grapheme cluster about its own pivot. |
| `"word"` | Each UAX #29 word holding a letter or digit; a cluster in no word is its own group. |
| `"line"` | Each line. |
| `"all"` | The whole text. |

## TextAnimatorProperties

What an animator does to each character, in proportion to its selection. A property left
out does nothing.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `advance_follows_scale` | `boolean` | optional |  | Whether the character's advance follows this animator's horizontal scale, pushing the characters after it along its line, which is re-aligned; lines are not re-broken, and the text wraps with room for the largest scale this can reach. Needs `scale`. |
| `fill` | [`Keyframed`](animation.md#keyframed)`<`[`Rgba`](animation.md#rgba)`> \| null` | optional |  | The fill color a fully selected character takes; a gradient fill is mixed toward it. |
| `offset` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`> \| null` | optional |  | Moves the character, in font sizes, +y down. An animated text is drawn on one raster of its box plus, on each side, the reach of a moved character's ink past the box; a frame whose raster is over 16,384 pixels on a side or 2^25 pixels fails. |
| `opacity` | [`Animated`](animation.md#animated)`<number> \| null` | optional |  | The opacity a fully selected character takes, in `[0, 1]`. |
| `reveal` | [`TextReveal`](#textreveal)` \| null` | optional |  | Wipes the character's unit (its group, as `animator_grouping` gives) in along a straight edge, cutting its fill, strokes and color glyphs alike; a fully selected unit shows `progress` of itself. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number> \| null` | optional |  | Turns the character about its center, clockwise degrees. |
| `scale` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`> \| null` | optional |  | Scales the character about its center; 1 is none. Each axis in `[0, 10]`. The scales of several animators multiply, and the product is at most 10 on each axis. |
| `stroke` | [`Keyframed`](animation.md#keyframed)`<`[`Rgba`](animation.md#rgba)`> \| null` | optional |  | The color every stroke of a fully selected character takes. |
| `stroke_width` | [`Animated`](animation.md#animated)`<number> \| null` | optional |  | How far the strokes of a fully selected character reach together, in font sizes, as After Effects' Stroke Width: the outermost stroke's extent, each stroke scaled in proportion; in `[0, 0.5]`. A character without strokes is unchanged. |
| `tracking` | [`Animated`](animation.md#animated)`<number> \| null` | optional |  | Space added after the character, in font sizes, in `[-0.5, 1]`, as letter spacing adds it. Lines are not re-broken. |

## TextSelector

How an animator selects characters.

### type: "range"

A range over the text's units, shaped at its ends, like After Effects' range selector.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `amount` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | The selection's scale, in `[0, 1]`. Default 1. |
| `based_on` | [`TextUnit`](#textunit) | default `"characters"` |  | What the range counts: characters (the default), non-space characters, words, or lines. |
| `easing` | [`Easing`](animation.md#easing) | optional |  | Eases each unit's selection, as `shape` gives it, before `amount` scales it, as After Effects' Ease High and Ease Low do. An output past `[0, 1]` carries offset, scale, rotation and tracking past their values; opacity, colors and reveal stop at theirs. Default linear. |
| `end` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":100}` |  | Where it ends, in the same range. Default 100. |
| `offset` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Added to start and end, in the same range. Default 0. |
| `order` | [`RangeOrder`](#rangeorder) | optional |  | The order the range counts units in. Default forward. |
| `seed` | `integer` | optional | format uint32 | Seeds the permutation of the `random` order. Default 0. |
| `shape` | [`RangeShape`](#rangeshape) | default `"square"` |  | How selection rises and falls across the range. |
| `start` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Where the range starts: `[-100, 200]` percent, or `[-N, 2N]` units for `N` of `MAX_RANGE_INDEX` (4096). Default 0. |
| `units` | [`RangeUnits`](#rangeunits) | default `"percent"` |  | Whether start, end and offset are percents of the units (the default) or unit indices. |

### type: "timing"

Characters of timed runs, by the run's time against the current time.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `ramp` | [`MediaTime`](timeline.md#mediatime) | default `0` |  | How long the state takes to fade in and out; zero switches. |
| `state` | [`RunState`](#runstate) | required |  | Which runs it selects: those not yet said, being said, or said. |
| `sweep` | `boolean` | default `false` |  | Splits each run's span over its characters in order, sweeping the run character by character. |

### type: "class"

Characters of runs that carry a class.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `class` | `string` | required |  | The class name. |

### type: "nth"

Every `step`th unit from `offset`, as CSS `:nth-child(an+b)` with units counted from 0.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `amount` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | The selection of each selected unit, in `[0, 1]`. Default 1. |
| `based_on` | [`TextUnit`](#textunit) | default `"characters"` |  | What it counts: characters (the default), non-space characters, words, or lines. |
| `offset` | `integer` | default `0` | format uint32 | The index of the first selected unit, below `step`. Default 0. |
| `step` | `integer` | required | format uint32 | Units from one selected unit to the next, in `[1, 4096]`. |

### type: "wave"

A periodic selection over the unit index, running from `min` to `max` and back once each
`wavelength` units. `min` and `max` in `[-1, 1]`: a negative selection moves, turns and
tracks a unit the other way and shrinks a scale toward 0, while opacity, colors and reveal
take it as 0.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `based_on` | [`TextUnit`](#textunit) | default `"characters"` |  | What it counts: characters (the default), non-space characters, words, or lines. |
| `max` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | The selection at its crest, in `[-1, 1]`. Default 1. |
| `min` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | The selection at the wave's trough, in `[-1, 1]`. Default 0. |
| `phase` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | How far the wave has moved toward later units, in cycles. Keyed with linear extrapolation it travels. Default 0. |
| `waveform` | [`TextWaveform`](#textwaveform) | default `"sine"` |  | The wave's form over one cycle. Default sine. |
| `wavelength` | `number` | required |  | Units a cycle, above 0 and at most `MAX_RANGE_INDEX` (4096). |

### type: "wiggly"

Each unit's selection wanders between `min_amount` and `max_amount` over time, as After
Effects' Wiggly selector: smooth value noise over the unit index and time, drawn from
`seed`. A negative selection acts as a Wave selector's does.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `based_on` | [`TextUnit`](#textunit) | default `"characters"` |  | What it counts: characters (the default), non-space characters, words, or lines. |
| `correlation` | `number` | default `0.5` |  | How alike neighboring units move, in `[0, 1]`: 1 moves every unit together and 0 gives each its own sequence. Default 0.5. |
| `max_amount` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | The largest selection, in `[-1, 1]`. Default 1. |
| `min_amount` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":-1}` |  | The least selection, in `[-1, 1]`. Default -1. |
| `seed` | `integer` | default `0` | format uint32 | Draws a different noise. Default 0. |
| `spatial_phase` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Moves the units across the noise, in units of uncorrelated distance. Default 0. |
| `temporal_phase` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Moves every unit along its sequence, in wiggles. Default 0. |
| `wiggles_per_second` | `number` | default `2` |  | How many new random values a second each unit moves through, in `[0, 100]`; 0 holds them. Default 2. |

## RangeShape

How selection rises and falls across a Range selector's range.

| Value | Text |
|---|---|
| `"square"` | Fully selected inside the range, partly at fractional ends. |
| `"ramp_up"` | Rising from the start to the end. Where the two meet, all after that point is selected. |
| `"ramp_down"` | Falling from the start to the end. Where the two meet, all before that point is selected. |
| `"triangle"` | Rising to the middle, falling after it. |
| `"round"` | A half circle over the range. |
| `"smooth"` | The triangle eased by smoothstep. |

## RangeOrder

The order a Range selector counts units in: each unit takes a rank, and the range runs over
ranks, so units of one rank are selected alike.

| Value | Text |
|---|---|
| `"forward"` | First to last. |
| `"reverse"` | Last to first. |
| `"from_center"` | Outward from the middle; the two middle units of an even count share the first rank. |
| `"from_edges"` | Inward from both ends; the first and last unit share the first rank. |
| `"random"` | A permutation of the units drawn from `seed`, as After Effects' Randomize Order. |

## TextWaveform

The form of a Wave selector over one cycle, which starts at the trough.

| Value | Text |
|---|---|
| `"sine"` | A raised cosine: trough at the start of the cycle, crest at its middle. |
| `"triangle"` | Straight lines from the trough to the crest at the middle and back. |
| `"square"` | The trough for the first half of the cycle, the crest for the second. |
| `"sawtooth"` | A straight rise from the trough to the crest over the cycle. |

## RangeUnits

What a Range selector's start, end and offset count in.

| Value | Text |
|---|---|
| `"percent"` | Percents of the units. |
| `"index"` | Unit indices. |

## RunState

Which runs a Timing selector selects.

| Value | Text |
|---|---|
| `"upcoming"` | Runs whose time has not started. |
| `"active"` | Runs whose time holds the current time. |
| `"spoken"` | Runs whose time has ended. |

## RunTime

A run's time span.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `end` | [`MediaTime`](timeline.md#mediatime) | required |  | When it ends; after `start`. |
| `start` | [`MediaTime`](timeline.md#mediatime) | required |  | When it starts. |
