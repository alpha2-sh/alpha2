# Layout

Boxes laid out by CSS flexbox and grid rules, and the lengths they take.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## LayoutNode

One box of a layout tree.

A box lays its children out by flexbox (the default) or grid. It is a container with
children, a leaf with text, shape or image content, and empty otherwise (a spacer or
decoration).
Each box draws background, then border, then content. Boxes draw in document order;
reversed directions and grid placement move them but do not change paint order.
A layout tree holds at most `MAX_LAYOUT_NODES` (256) nodes, `MAX_LAYOUT_DEPTH` (16) deep, with at most
`MAX_LAYOUT_TEXTS` (256) text nodes and `MAX_LAYOUT_ISOLATED` (64) isolated nodes (opacity, transform,
blend mode, clip path, or hidden overflow).

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `align_content` | [`AlignContent`](#aligncontent)` \| null` | optional |  | Where lines of a wrapping flex container, or a grid's rows, lie across the container. Default `stretch`. |
| `align_items` | [`AlignItems`](#alignitems)` \| null` | optional |  | Where children lie across the main axis, or in their grid areas' rows. Default `stretch`. |
| `align_self` | [`AlignItems`](#alignitems)` \| null` | optional |  | Where the box lies across its flex container's main axis, or in its grid area's row. `None` follows the parent's `align_items`. |
| `aspect_ratio` | `number \| null` | optional |  | Width over height. Positive. |
| `background` | [`Keyframed`](animation.md#keyframed)`<`[`Paint`](generators.md#paint)`> \| null` | optional |  | What covers the border box, rounded by `border_radius`. Positions are normalized to the border box. |
| `blend_mode` | [`ClipBlendMode`](timeline.md#clipblendmode)` \| null` | optional |  | How the box and everything in it blend with what is drawn before it inside its nearest box drawn as one group (the whole picture at the root), as CSS `mix-blend-mode`. |
| `border` | [`LayoutBorder`](#layoutborder)` \| null` | optional |  | A border inside the border box. |
| `border_radius` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutSize`](#layoutsize)`> \| null` | optional |  | The corner radius of the border box. At least 0; default 0. Capped at half the box's shorter side. |
| `children` | [`LayoutNode`](#layoutnode)`[]` | optional | items <= 256 | Boxes laid out in this one, in document (and paint) order. Not with `text` or `shape`. |
| `clip_path` | [`LayoutClipPath`](#layoutclippath)` \| null` | optional |  | The outline outside which the box and everything in it are not drawn, as CSS `clip-path: <shape> padding-box`; it moves with the box's translate, scale and rotation. |
| `column_gap` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutSize`](#layoutsize)`> \| null` | optional |  | Space between columns, in place of `gap`. At least 0. |
| `display` | [`Display`](#display)` \| null` | optional |  | How the box lays its children out. Default `flex`. Like every container field, not on a box with text or shape content. |
| `embolden` | `number \| null` | optional |  | How far each glyph's outline moves outward on each side, as a fraction of the font size, in `EMBOLDEN_RANGE`, as a text style's `embolden`. Not animated. Inherited; the root's is 0. |
| `fill` | [`Styled`](animation.md#styled)`<`[`Paint`](generators.md#paint)`> \| null` | optional |  | What paints the text's glyphs, as a text style's `fill`, bare or keyframed. Inherited; the root's is white. |
| `flex_basis` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | The main size before growing and shrinking. `None` is auto. |
| `flex_direction` | [`FlexDirection`](#flexdirection)` \| null` | optional |  | The main axis of a flex container's children. Default `row`. |
| `flex_grow` | [`Animated`](animation.md#animated)`<number> \| null` | optional |  | How much of a flex container's free space the box takes. At least 0; default 0. Like every flex item field, not in a grid. |
| `flex_shrink` | [`Animated`](animation.md#animated)`<number> \| null` | optional |  | How much the box gives up when a flex container's space runs short. At least 0; default 1. |
| `flex_wrap` | [`FlexWrap`](#flexwrap)` \| null` | optional |  | Whether a flex container's children wrap onto more lines. Default `nowrap`. |
| `font_family` | `string \| null` | optional |  | The family the box's text draws in, as a text style's `font_family`. Inherited; the root's is the host's first font. |
| `font_size` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutSize`](#layoutsize)`> \| null` | optional |  | Font size: positive, at most `MAX_LAYOUT_FONT_SIZE` (1) of the picture's shorter side. Inherited; the root's is 0.05. |
| `font_size_fit` | [`LayoutFontSizeFit`](#layoutfontsizefit)` \| null` | optional |  | The range the font size of the box's own text is fitted in so the text fits its content box, as a text style's `font_size_fit`. The box is laid out at `font_size` first, and the fit never changes its size. Not inherited. |
| `font_synthesis_weight` | [`FontSynthesis`](text.md#fontsynthesis)` \| null` | optional |  | Whether a bold the faces lack is drawn, as a text style's `font_synthesis_weight`. Inherited; the root's is `none`. |
| `font_weight` | `integer \| null` | optional | format uint16 | The weight in `[1, 1000]` used to match the family's faces, as a text style's `font_weight`. Not animated. Inherited; the root's is 400. |
| `gap` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutSize`](#layoutsize)`> \| null` | optional |  | Space between children, on both axes. At least 0; default 0. |
| `grid_auto_columns` | [`TrackList`](#tracklist)` \| null` | optional |  | The size of a grid's implicit columns. Default `auto`. |
| `grid_auto_flow` | [`GridAutoFlow`](#gridautoflow)` \| null` | optional |  | How a grid places items without a placement. Default `row`. |
| `grid_auto_rows` | [`TrackList`](#tracklist)` \| null` | optional |  | The size of a grid's implicit rows. Default `auto`. |
| `grid_column` | [`GridPlacement`](#gridplacement)` \| null` | optional |  | The box's columns in its grid, as CSS writes them (`2`, `"1 / 3"`, `"span 2"`). Default `auto`. |
| `grid_row` | [`GridPlacement`](#gridplacement)` \| null` | optional |  | The box's rows in its grid. Default `auto`. |
| `grid_template_columns` | [`TrackList`](#tracklist)` \| null` | optional |  | A grid's explicit columns, as CSS writes them (`"1fr 2fr"`, `"repeat(3, minmax(100px, 1fr))"`). Default none. |
| `grid_template_rows` | [`TrackList`](#tracklist)` \| null` | optional |  | A grid's explicit rows. Default none. |
| `height` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Border-box height. `None` is auto. |
| `image` | [`LayoutImage`](#layoutimage)` \| null` | optional |  | A picture drawn in the box's content box, as CSS draws a replaced element such as an `<img>`. Not with `children`, `text` or `shape`, and no container field. |
| `inset` | [`LayoutInset`](#layoutinset)` \| null` | optional |  | Where an `absolute` box lies in its parent's padding box. |
| `justify_content` | [`JustifyContent`](#justifycontent)` \| null` | optional |  | Where children lie along the main (for a grid, inline) axis. Default `start`. |
| `justify_items` | [`AlignItems`](#alignitems)` \| null` | optional |  | Where a grid's children lie in their grid areas' columns. Default `stretch`. |
| `justify_self` | [`AlignItems`](#alignitems)` \| null` | optional |  | Where the box lies in its grid area's column. `None` follows the parent's `justify_items`. Like every grid item field, not in a flex container. |
| `letter_spacing` | `number \| null` | optional |  | Space after each character, as a fraction of the font size, in `[-0.5, 1]`, as a text style's `letter_spacing`. Not animated. Inherited; the root's is 0. |
| `line_clamp` | [`LineClamp`](text.md#lineclamp)` \| null` | optional |  | Where the lines of the box's own text are cut and what ends the cut line, as CSS `line-clamp` and a text style's `line_clamp`. The clamp point is also at the content box's height. The box's automatic height ends at the clamp point. Not inherited. |
| `line_height` | `number \| null` | optional |  | Baseline-to-baseline distance in font sizes, in `[0.5, 3]`, as a text style's `line_height`. Inherited; the root's is 1.2. |
| `margin` | [`Keyframed`](animation.md#keyframed)`<`[`Insets`](#insets)`> \| null` | optional |  | Space outside the border, written as `padding` is. Sides may be negative; no `auto`. |
| `max_height` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Largest height. `None` is none. |
| `max_width` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Largest width. `None` is none. |
| `min_height` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Smallest height. `None` is auto. |
| `min_width` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Smallest width. `None` is auto, the CSS automatic minimum size. |
| `opacity` | [`Animated`](animation.md#animated)`<number> \| null` | optional |  | Opacity of the box and everything in it as one group, in `0..=1`. Applied after layout. |
| `overflow` | [`Overflow`](#overflow)` \| null` | optional |  | Whether content past the padding box is drawn. Default `visible`. |
| `padding` | [`Keyframed`](animation.md#keyframed)`<`[`Insets`](#insets)`> \| null` | optional |  | Space inside the border: a length, the CSS shorthand (`"8px 16px"`), or the sides object. Sides at least 0; default 0. |
| `position` | [`Position`](#position)` \| null` | optional |  | Whether the box is in its parent's flow. Default `relative`. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number> \| null` | optional |  | Clockwise rotation of the box and everything in it about its border-box center, in degrees, after layout. |
| `row_gap` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutSize`](#layoutsize)`> \| null` | optional |  | Space between rows (or lines of a wrapping row flex container), in place of `gap`. At least 0. |
| `scale` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`> \| null` | optional |  | Per-axis scale of the box and everything in it about its border-box center, after layout. |
| `shadows` | [`TextShadow`](text.md#textshadow)`[] \| null` | optional | items <= 4 | Shadows of the glyphs and strokes, as a text style's `shadows`. Inherited as a whole list (as CSS `text-shadow`); the root has none. |
| `shape` | [`LayoutShape`](#layoutshape)` \| null` | optional |  | Shapes drawn on a picture the size of the box's content box. Not with `children` or `text`. |
| `strokes` | [`TextStroke`](text.md#textstroke)`[] \| null` | optional | items <= 8 | Bands around the glyphs, as a text style's `strokes`. Inherited as a whole list; the root has none. |
| `text` | [`Keyframed`](animation.md#keyframed)`<`[`TextContent`](text.md#textcontent)`> \| null` | optional |  | The box's text, a string or runs, wrapped at its content width in the inherited style; `\n` starts a line. At most `MAX_TEXT_CONTENT_BYTES` (4096) bytes per value; may be empty. Keyframes all `hold`. A run takes a `style` with a constant `font_scale` only: no `class`, `time` or keyframes. Not with `children` or `shape`. |
| `text_align` | [`TextAlign`](text.md#textalign)` \| null` | optional |  | How lines align within the content width. Inherited; the root's is `start`. |
| `text_animator_grouping` | [`AnimatorGrouping`](text.md#animatorgrouping)` \| null` | optional |  | The units whose characters `text_animators` scale and turn about one pivot, as a text style's `animator_grouping`. Not inherited. |
| `text_animator_pivot` | [`Vec2`](animation.md#vec2)` \| null` | optional |  | Where in each group's box its pivot lies, as a text style's `animator_pivot`. Not inherited. |
| `text_animators` | [`TextAnimator`](text.md#textanimator)`[]` | optional | items <= 16 | Per-character motion of the box's own text, with any selector but `timing` and `class` (a layout text's runs have no times or classes). At most `MAX_TEXT_ANIMATORS` (16), keyed in picture time. Not inherited. They never change layout, except that one whose advance follows its scale makes the text wrap, and measure as wide, with room for its largest scale. |
| `translate` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutOffset`](#layoutoffset)`> \| null` | optional |  | Offset of the box and everything in it after layout: the object, or one or two lengths as CSS `translate` writes them. |
| `width` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Border-box width. `None` is auto. Like every item field, not on the root. |

## LayoutShape

A box's shapes, drawn as a shapes generator draws its items on a picture the size of the
box's content box. A shape box has no size of its own.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `items` | [`ShapeItem`](generators.md#shapeitem)`[]` | required | items <= 1024 | The content tree, front first. |

## Display

How a box lays its children out.

| Value | Text |
|---|---|
| `"flex"` | CSS flexbox. |
| `"grid"` | CSS grid. |

## Position

Whether a box is in its parent's flow.

| Value | Text |
|---|---|
| `"relative"` | In the flow. |
| `"absolute"` | Out of the flow, placed by `inset`. |

## FlexDirection

The main axis of a flex container.

| Value | Text |
|---|---|
| `"row"` | Left to right. |
| `"column"` | Top to bottom. |
| `"row_reverse"` | Right to left. |
| `"column_reverse"` | Bottom to top. |

## FlexWrap

Whether a flex container's children wrap.

| Value | Text |
|---|---|
| `"nowrap"` | One line. |
| `"wrap"` | As many lines as the children need. |

## JustifyContent

Where children lie along a container's main axis, or a grid's columns in it.

| Value | Text |
|---|---|
| `"start"` | Packed at the start. |
| `"center"` | Packed in the middle. |
| `"end"` | Packed at the end. |
| `"space_between"` | The first at the start, the last at the end, equal space between. |
| `"space_around"` | Equal space around each. |
| `"space_evenly"` | Equal space between each and at both ends. |

## AlignItems

Where children lie across a flex container's main axis, or in their grid areas.

| Value | Text |
|---|---|
| `"start"` | At the start. |
| `"center"` | In the middle. |
| `"end"` | At the end. |
| `"stretch"` | Across the whole line or area. |

## AlignContent

Where the lines of a wrapping flex container, or a grid's rows, lie across the container.

| Value | Text |
|---|---|
| `"start"` | Packed at the start. |
| `"center"` | Packed in the middle. |
| `"end"` | Packed at the end. |
| `"space_between"` | The first at the start, the last at the end, equal space between. |
| `"space_around"` | Equal space around each. |
| `"space_evenly"` | Equal space between each and at both ends. |
| `"stretch"` | Grown to fill the container. |

## GridAutoFlow

How a grid places items that have no placement of their own.

| Value | Text |
|---|---|
| `"row"` | Filling each row, adding rows. |
| `"column"` | Filling each column, adding columns. |
| `"row_dense"` | As `row`, filling earlier holes. |
| `"column_dense"` | As `column`, filling earlier holes. |

## GridPlacement

Where a grid item lies on one axis, as CSS writes it: 2, "1 / 3", "span 2", "2 / span 3", "auto". Lines count from 1, or from -1 at the end.

| Form | Limits | Text |
|---|---|---|
| `integer` | >= -32768, <= 32767 |  |
| `string` |  |  |

## TrackList

A grid track list as CSS writes it: "1fr 2fr 120px", "repeat(3, minmax(100px, 1fr))", "repeat(auto-fill, 160px)", "auto min-content max-content", "fit-content(200px)". A bare number is a fraction of the picture's shorter side. Named lines are not supported.

Type: `string`.

## Overflow

Whether content past a box's padding box is drawn.

| Value | Text |
|---|---|
| `"visible"` | Drawn. |
| `"hidden"` | Clipped to the padding box. |

## LayoutBorder

A border inside the border box, as wide on every side.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `paint` | [`Keyframed`](animation.md#keyframed)`<`[`Paint`](generators.md#paint)`>` | required |  | What covers the border. Positions are normalized to the border box. |
| `width` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutSize`](#layoutsize)`>` | required |  | Width. At least 0. |

## LayoutClipPath

A box's clip path: a mask outline in the box's padding box, so x is a fraction of its width,
y of its height, and a corner radius of its shorter side.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `fill_rule` | [`FillRule`](generators.md#fillrule) | default `"nonzero"` |  | Which regions of the outline are inside it. |
| `shape` | [`ShapeGeometry`](generators.md#shapegeometry) | required |  | The outline, as a shape mask's, keyed in picture time. |

## LayoutImage

A box's picture: an input of the generator node the layout belongs to, sized and placed in
the box's content box as CSS `object-fit` and `object-position` place a replaced element's
content, and cut off at the content box.

The picture's natural size is its media source's displayed size in project pixels when the
input is a `media` node of a video or image source whose fingerprint records it, and the
canvas otherwise. A box with an auto width or height takes it from the natural size, through
the natural aspect ratio when the other side is known.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `fit` | [`ObjectFit`](#objectfit)` \| null` | optional |  | How the picture is sized in the content box. Default `fill`. |
| `input` | `string` | required |  | The name of the input of the generator node that is shown: a key of its `inputs`. |
| `position` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`> \| null` | optional |  | Where the sized picture lies in the content box, as CSS `object-position` in fractions: the point at this fraction of the picture lies on the point at this fraction of the content box. Keyed in picture time. Default `{ "x": 0.5, "y": 0.5 }`, centered. |

## ObjectFit

How a box's picture is sized in its content box, as CSS `object-fit`.

| Value | Text |
|---|---|
| `"fill"` | Stretched to the content box. |
| `"contain"` | As large as fits inside the content box, keeping its aspect ratio. |
| `"cover"` | As small as covers the content box, keeping its aspect ratio; the rest is cut off. |
| `"none"` | At its natural size. |
| `"scale_down"` | As `none` or `contain`, whichever is smaller. |

## LayoutInset

Where an absolute box lies in its parent's padding box. A missing side is auto; with
neither `left` nor `right`, the box keeps its flow position on that axis.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `bottom` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Distance from the parent's bottom padding edge. |
| `left` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Distance from the parent's left padding edge. |
| `right` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Distance from the parent's right padding edge. |
| `top` | [`Keyframed`](animation.md#keyframed)`<`[`LayoutLength`](#layoutlength)`> \| null` | optional |  | Distance from the parent's top padding edge. |

## LayoutFontSizeFit

The font sizes a layout text is fitted between, as a text style's
`FontSizeFit`, in layout sizes. A `min` above `max` wins.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `max` | [`LayoutSize`](#layoutsize)` \| null` | optional |  | Largest font size, with the same limits. `None` is `font_size`, so the text only shrinks. |
| `min` | [`LayoutSize`](#layoutsize) | required |  | Smallest font size, positive and at most `MAX_LAYOUT_FONT_SIZE` (1) of the shorter side. |

## LayoutLength

A length: a number is a fraction of the layout picture's shorter side, "\<n>px" pixels of the project canvas, "\<n>%" a percent of the parent's content box along the field's axis.

| Form | Limits | Text |
|---|---|---|
| `number` |  |  |
| `string` | pattern `^ *-?(\d+\.?\d*\|\.\d+)(px\|%)? *$` |  |

## LayoutSize

A length that may not be a percent: a number is a fraction of the layout picture's shorter side, "\<n>px" pixels of the project canvas.

| Form | Limits | Text |
|---|---|---|
| `number` |  |  |
| `string` | pattern `^ *-?(\d+\.?\d*\|\.\d+)(px)? *$` |  |

## LayoutOffset

An offset, x right and y down: one or two lengths as CSS translate writes them (y 0 when missing), or {x, y}.

| Form | Limits | Text |
|---|---|---|
| `string` | pattern `^ *-?(\d+\.?\d*\|\.\d+)(px)?( +-?(\d+\.?\d*\|\.\d+)(px)?)? *$` |  |
| `{ x, y }` |  |  |

### Form { x, y }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `x` | [`LayoutSize`](#layoutsize) | required |  | A length that may not be a percent: a number is a fraction of the layout picture's shorter side, "\<n>px" pixels of the project canvas. |
| `y` | [`LayoutSize`](#layoutsize) | required |  | A length that may not be a percent: a number is a fraction of the layout picture's shorter side, "\<n>px" pixels of the project canvas. |

## Insets

A length on each side of a box: one length for every side, the CSS shorthand of one to four lengths ("8px 16px": top first, clockwise), or the sides object, missing sides 0.

| Form | Limits | Text |
|---|---|---|
| `number` |  |  |
| `string` | pattern `^ *-?(\d+\.?\d*\|\.\d+)(px)?( +-?(\d+\.?\d*\|\.\d+)(px)?){0,3} *$` |  |
| `{ bottom, left, right, top }` |  |  |

### Form { bottom, left, right, top }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `bottom` | [`LayoutSize`](#layoutsize) | optional |  | A length that may not be a percent: a number is a fraction of the layout picture's shorter side, "\<n>px" pixels of the project canvas. |
| `left` | [`LayoutSize`](#layoutsize) | optional |  | A length that may not be a percent: a number is a fraction of the layout picture's shorter side, "\<n>px" pixels of the project canvas. |
| `right` | [`LayoutSize`](#layoutsize) | optional |  | A length that may not be a percent: a number is a fraction of the layout picture's shorter side, "\<n>px" pixels of the project canvas. |
| `top` | [`LayoutSize`](#layoutsize) | optional |  | A length that may not be a percent: a number is a fraction of the layout picture's shorter side, "\<n>px" pixels of the project canvas. |
