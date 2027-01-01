# Shapes, mattes and masks

Colors, generators and shapes, the paints that fill them, and mattes and masks.

Generated from `schema/compose-core.v1.schema.json`; see [the set's README](../README.md).

## color

An area painted one color.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `color` | [`SolidColor`](#solidcolor)` \| null` | optional |  | The color. Default: the theme's surface. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |

## generator

An area drawn by a generator: noise, a pattern, or a generator the host registers.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `generator` | [`GeneratorUse`](motion.md#generatoruse) | required |  | The generator: a built-in by its short name (`fractal-noise`) or any generator by its full id, under `effect`, with its parameters by name. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |

## shape

Shapes drawn with one fill and one stroke: bars, frames, dividers, badges, icons.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `fill` | [`PaintChoice`](#paintchoice)` \| null` | optional |  | What covers their inside. Default: nothing, unless there is no stroke, then the theme's accent. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: the shapes' area. |
| `opacity` | `number \| null` | optional |  | Opacity, 0..=1. Default 1. |
| `shapes` | [`Geometry`](#geometry)`[]` | required |  | The outlines, at least one. |
| `stroke` | [`Stroke`](#stroke)` \| null` | optional |  | A line along the outlines. |
| `trim` | [`Trim`](#trim)` \| null` | optional |  | Keeps part of the outlines' length. A line that draws itself has `{"end": {"from": 0, "to": 1}}`. |

## matte

A node shown only where another node's picture is.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `by` | [`Node`](spec.md#node) | required |  | Where it is shown. One picture: not a sequence. |
| `content` | [`Node`](spec.md#node) | required |  | What is shown. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: to the end of the content. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area. |
| `invert` | `boolean` | optional |  | Shows `content` where `by` is not instead. |
| `use` | [`MatteUse`](#matteuse)` \| null` | optional |  | What of `by` counts: `alpha` (default) or `luma`. |

## mask

A node shown only inside outlines.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `content` | [`Node`](spec.md#node) | required |  | What is shown. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: to the end of the content. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area. |
| `shapes` | [`MaskShape`](#maskshape)`[]` | required |  | The outlines, at least one. |

## Geometry

One outline, in its area's unit square. Masks take the same outlines.

### shape: "rect"

A rectangle, optionally with rounded corners.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `corner_radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Corner radius. Default 0. |
| `rotation` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Clockwise turn in degrees. Default 0. |
| `size` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Width and height. Default `[1, 1]`. |

### shape: "ellipse"

An ellipse.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `rotation` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Clockwise turn in degrees. Default 0. |
| `size` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Width and height. Default `[1, 1]`. |

### shape: "circle"

A circle, in pixels as round on a wide area as on a square one.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Radius as a fraction of half the area's diagonal: 1 reaches the corners from the middle. Default 0.5. |

### shape: "polygon"

A regular polygon.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `points` | `integer` | required | format uint32 | Corners, 3 or more. |
| `radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Distance of the corners from the center. Default 0.5. |
| `rotation` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Clockwise turn in degrees. Default 0. |
| `roundness` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | How round the corners are, 0..=1. Default 0. |

### shape: "star"

A star.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `inner_radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Distance of the inner corners from the center. Default 0.25. |
| `outer_radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Distance of the tips from the center. Default 0.5. |
| `points` | `integer` | required | format uint32 | Tips, 3 or more. |
| `rotation` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Clockwise turn in degrees. Default 0. |

### shape: "path"

An outline as SVG path data (`d`), in the area's unit square.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `d` | `string` | required |  | The path data: `M`, `L`, `H`, `V`, `C`, `S`, `Q`, `T`, `A` and `Z`, absolute or relative. |

## Stroke

A line along outlines.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `cap` | [`LineCap`](../project/generators.md#linecap)` \| null` | optional |  | How open ends look. Default `butt`. |
| `dash` | `number[]` | optional |  | Dash and gap lengths, as fractions of the area's shorter side. Default: solid. |
| `join` | [`LineJoin`](../project/generators.md#linejoin)` \| null` | optional |  | How segments meet. Default `miter`. |
| `paint` | [`PaintChoice`](#paintchoice)` \| null` | optional |  | What covers it. Default: the theme's text color. |
| `width` | [`Anim`](motion.md#anim)`<number>` | required |  | Width, as a fraction of the area's shorter side. |

## Trim

The part of outlines' length that is kept, from `start` to `end`, shifted by `offset` turns.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `end` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Default 1. |
| `offset` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Default 0. |
| `start` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Default 0. |

## MaskShape

One mask outline and how it combines with those before it.

### shape: "rect"

A rectangle, optionally with rounded corners.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `corner_radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Corner radius. Default 0. |
| `feather` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Edge softness, as a fraction of the area's shorter side. Default 0. |
| `invert` | `boolean` | optional |  | Keeps the outside of the outline instead. |
| `mode` | [`MaskMode`](../project/timeline.md#maskmode)` \| null` | optional |  | `add` (default; the first adds to nothing), `subtract` or `intersect`. |
| `rotation` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Clockwise turn in degrees. Default 0. |
| `size` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Width and height. Default `[1, 1]`. |

### shape: "ellipse"

An ellipse.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `feather` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Edge softness, as a fraction of the area's shorter side. Default 0. |
| `invert` | `boolean` | optional |  | Keeps the outside of the outline instead. |
| `mode` | [`MaskMode`](../project/timeline.md#maskmode)` \| null` | optional |  | `add` (default; the first adds to nothing), `subtract` or `intersect`. |
| `rotation` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Clockwise turn in degrees. Default 0. |
| `size` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Width and height. Default `[1, 1]`. |

### shape: "circle"

A circle, in pixels as round on a wide area as on a square one.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `feather` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Edge softness, as a fraction of the area's shorter side. Default 0. |
| `invert` | `boolean` | optional |  | Keeps the outside of the outline instead. |
| `mode` | [`MaskMode`](../project/timeline.md#maskmode)` \| null` | optional |  | `add` (default; the first adds to nothing), `subtract` or `intersect`. |
| `radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Radius as a fraction of half the area's diagonal: 1 reaches the corners from the middle. Default 0.5. |

### shape: "polygon"

A regular polygon.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `feather` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Edge softness, as a fraction of the area's shorter side. Default 0. |
| `invert` | `boolean` | optional |  | Keeps the outside of the outline instead. |
| `mode` | [`MaskMode`](../project/timeline.md#maskmode)` \| null` | optional |  | `add` (default; the first adds to nothing), `subtract` or `intersect`. |
| `points` | `integer` | required | format uint32 | Corners, 3 or more. |
| `radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Distance of the corners from the center. Default 0.5. |
| `rotation` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Clockwise turn in degrees. Default 0. |
| `roundness` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | How round the corners are, 0..=1. Default 0. |

### shape: "star"

A star.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Center. Default `[0.5, 0.5]`. |
| `feather` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Edge softness, as a fraction of the area's shorter side. Default 0. |
| `inner_radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Distance of the inner corners from the center. Default 0.25. |
| `invert` | `boolean` | optional |  | Keeps the outside of the outline instead. |
| `mode` | [`MaskMode`](../project/timeline.md#maskmode)` \| null` | optional |  | `add` (default; the first adds to nothing), `subtract` or `intersect`. |
| `outer_radius` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Distance of the tips from the center. Default 0.5. |
| `points` | `integer` | required | format uint32 | Tips, 3 or more. |
| `rotation` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Clockwise turn in degrees. Default 0. |

### shape: "path"

An outline as SVG path data (`d`), in the area's unit square.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `d` | `string` | required |  | The path data: `M`, `L`, `H`, `V`, `C`, `S`, `Q`, `T`, `A` and `Z`, absolute or relative. |
| `feather` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Edge softness, as a fraction of the area's shorter side. Default 0. |
| `invert` | `boolean` | optional |  | Keeps the outside of the outline instead. |
| `mode` | [`MaskMode`](../project/timeline.md#maskmode)` \| null` | optional |  | `add` (default; the first adds to nothing), `subtract` or `intersect`. |

## MatteUse

What of a matte's picture is coverage.

| Value | Text |
|---|---|
| `"alpha"` | Its opacity. |
| `"luma"` | Its brightness. |

## PaintChoice

A color, a theme color, or a gradient.

| Form | Limits | Text |
|---|---|---|
| [`ThemeColor`](spec.md#themecolor) |  | A theme color by name. |
| [`LinearPaint`](#linearpaint) |  | Colors along a line across the area. |
| [`RadialPaint`](#radialpaint) |  | Colors out from a point. |
| [`ConicPaint`](#conicpaint) |  | Colors around a point. |
| [`Rgba`](../project/animation.md#rgba) |  | One color: CSS hex or the project's color object. |

## SolidColor

One color: a theme color, CSS hex, or the project's color object.

| Form | Limits | Text |
|---|---|---|
| [`ThemeColor`](spec.md#themecolor) |  | A theme color by name. |
| [`Rgba`](../project/animation.md#rgba) |  | CSS hex or the color object. |

## LinearPaint

`{"linear": gradient}`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `linear` | [`Gradient`](#gradient) | required |  | The gradient. |

## RadialPaint

`{"radial": gradient}`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `radial` | [`Gradient`](#gradient) | required |  | The gradient. |

## ConicPaint

`{"conic": gradient}`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `conic` | [`Gradient`](#gradient) | required |  | The gradient. |

## Gradient

Colors spread over a gradient.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `angle` | `number \| null` | optional |  | A linear gradient's direction in degrees, as CSS: 0 upward, 90 rightward. A conic one's start. Default 180 for linear (downward), 0 for conic. A radial one takes none. |
| `center` | `[number, number] \| null` | optional |  | A radial or conic gradient's center. Default `[0.5, 0.5]`. A linear one takes none. |
| `radius` | `number \| null` | optional |  | A radial gradient's radius. Default 0.5. Only a radial one takes it. |
| `stops` | [`Stop`](#stop)`[]` | required |  | Two or more colors, evenly spaced unless each says its `offset` in 0..=1. |

## Stop

One gradient color.

| Form | Limits | Text |
|---|---|---|
| [`OffsetStop`](#offsetstop) |  | A color at a set position. |
| [`SolidColor`](#solidcolor) |  | A color, spaced evenly with the others. |

## OffsetStop

A gradient color at a set position.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `color` | [`SolidColor`](#solidcolor) | required |  | The color. |
| `offset` | `number` | required |  | Where along the gradient, 0..=1. |
