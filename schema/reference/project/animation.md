# Animation and values

Animated values, keyframes, interpolation and easing, and the value types they hold.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## Animated

A value that is constant, controlled by sorted keyframes, split into one animated number per
component, or following a data set.

Generic: `Animated<T>`, where `T` is one of [`EffectValue`](effects.md#effectvalue), [`Vec2`](#vec2), `number`.

### mode: "constant"

A value without animation.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | `T` | required |  | Value used at every timestamp. |

### mode: "keyframes"

Values evaluated from their keyframe sequence.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `after` | [`Extrapolation`](#extrapolation) | optional |  | What the value does after the last keyframe. |
| `before` | [`Extrapolation`](#extrapolation) | optional |  | What the value does before the first keyframe. |
| `keyframes` | [`Keyframe`](#keyframe)`<T>[]` | required | items <= 100000 | Strictly ascending keyframes. |

### mode: "split"

One animated number per component, each with its own keyframes, curves and
extrapolation, or its own data binding.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `channels` | [`Animated`](#animated)`<number>[]` | required | items >= 2, items <= 4 | The components in order: `x` then `y`, or an effect vector's components. |

### mode: "data"

A channel of a data set, followed at render time.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `channel` | `string` | required |  | The channel followed. |
| `data` | [`DataSetId`](data.md#datasetid) | required |  | The data set, a `points` or `scalars` one. |
| `measure` | [`DataMeasure`](data.md#datameasure) | optional |  | Whether a point is read as a position or as a width and height (points only; an extent takes no `offset`). |
| `offset` | `[number, number] \| null` | optional |  | `[x, y]` added after the space mapping, in that space's normalized units (points only). |
| `remap` | [`DataRemap`](data.md#dataremap)` \| null` | optional |  | A linear map of the value (scalars only). |
| `space` | [`DataSpace`](data.md#dataspace)` \| null` | optional |  | Where a point is read (points with `via` only, where it is required). |
| `via` | [`DataVia`](data.md#datavia)` \| null` | optional |  | The reader whose time map gives source time: required for a source-anchored set, forbidden for a timeline-anchored one. |

## Keyframed

A value that is constant or controlled by sorted keyframes.

Generic: `Keyframed<T>`, where `T` is one of [`Insets`](layout.md#insets), [`LayoutLength`](layout.md#layoutlength), [`LayoutOffset`](layout.md#layoutoffset), [`LayoutSize`](layout.md#layoutsize), [`Paint`](generators.md#paint), [`Rgba`](#rgba), [`TextContent`](text.md#textcontent), [`TextInsets`](text.md#textinsets), [`Vec2`](#vec2), `number`.

`after` (`mode: "keyframes"`) depends on `T`: [`ExtrapolationWithoutOffset`](#extrapolationwithoutoffset) where `T` is [`Insets`](layout.md#insets), [`LayoutLength`](layout.md#layoutlength), [`LayoutOffset`](layout.md#layoutoffset), [`LayoutSize`](layout.md#layoutsize), [`Paint`](generators.md#paint), [`Rgba`](#rgba), [`TextInsets`](text.md#textinsets); [`HoldExtrapolation`](#holdextrapolation) where `T` is [`TextContent`](text.md#textcontent); [`Extrapolation`](#extrapolation) where `T` is [`Vec2`](#vec2), `number`.

`before` (`mode: "keyframes"`) depends on `T`: [`ExtrapolationWithoutOffset`](#extrapolationwithoutoffset) where `T` is [`Insets`](layout.md#insets), [`LayoutLength`](layout.md#layoutlength), [`LayoutOffset`](layout.md#layoutoffset), [`LayoutSize`](layout.md#layoutsize), [`Paint`](generators.md#paint), [`Rgba`](#rgba), [`TextInsets`](text.md#textinsets); [`HoldExtrapolation`](#holdextrapolation) where `T` is [`TextContent`](text.md#textcontent); [`Extrapolation`](#extrapolation) where `T` is [`Vec2`](#vec2), `number`.

### mode: "constant"

A value without animation.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | `T` | required |  | Value used at every timestamp. |

### mode: "keyframes"

Values evaluated from their keyframe sequence.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `after` | [`ExtrapolationWithoutOffset`](#extrapolationwithoutoffset)` \| `[`HoldExtrapolation`](#holdextrapolation)` \| `[`Extrapolation`](#extrapolation) | optional |  | What the value does after the last keyframe. |
| `before` | [`ExtrapolationWithoutOffset`](#extrapolationwithoutoffset)` \| `[`HoldExtrapolation`](#holdextrapolation)` \| `[`Extrapolation`](#extrapolation) | optional |  | What the value does before the first keyframe. |
| `keyframes` | [`Keyframe`](#keyframe)`<T>[]` | required | items <= 100000 | Strictly ascending keyframes. |

## Keyframe

One timestamped control value.

Generic: `Keyframe<T>`, where `T` is one of [`EffectValue`](effects.md#effectvalue), [`Insets`](layout.md#insets), [`LayoutLength`](layout.md#layoutlength), [`LayoutOffset`](layout.md#layoutoffset), [`LayoutSize`](layout.md#layoutsize), [`Paint`](generators.md#paint), [`Path`](generators.md#path), [`Rgba`](#rgba), [`TextContent`](text.md#textcontent), [`TextInsets`](text.md#textinsets), [`Vec2`](#vec2), `number`.

`interpolation` depends on `T`: [`Interpolation`](#interpolation) where `T` is [`EffectValue`](effects.md#effectvalue), `number`; [`TimingInterpolation`](#timinginterpolation) where `T` is [`Insets`](layout.md#insets), [`LayoutLength`](layout.md#layoutlength), [`LayoutOffset`](layout.md#layoutoffset), [`LayoutSize`](layout.md#layoutsize), [`Paint`](generators.md#paint), [`Path`](generators.md#path), [`Rgba`](#rgba), [`TextContent`](text.md#textcontent), [`TextInsets`](text.md#textinsets), [`Vec2`](#vec2).

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `interpolation` | [`Interpolation`](#interpolation)` \| `[`TimingInterpolation`](#timinginterpolation) | required |  | Interpolation from this keyframe to its successor. |
| `time` | [`MediaTime`](timeline.md#mediatime) | required |  | Timestamp of this value. Timeline time, except composition time in a composition node's settings and picture time in a shapes or layout generator's tree. |
| `value` | `T` | required |  | Value at `time`. |

## Styled

A text style value: the bare value, or an object with `mode` that is constant or controlled by sorted keyframes. A constant is written bare.

Generic: `Styled<T>`, where `T` is one of [`Paint`](generators.md#paint), [`Rgba`](#rgba), [`TextInsets`](text.md#textinsets), [`Vec2`](#vec2), `number`.

| Form | Limits | Text |
|---|---|---|
| `T` |  | The value, written bare. |
| [`Keyframed`](#keyframed)`<T>` |  | The value as an object with `mode`: `constant` or `keyframes`. |

## AnimatedPoint

A position that can move along curves between its keyframes.

Its JSON is an `Animated<Vec2>` plus optional spatial tangents per keyframe. With them,
the value travels the cubic Bezier through this keyframe's `out_tangent` and the next's
`in_tangent`, at the speed its timing curve sets along the arc length. Without them it
moves in a straight line.

### mode: "constant"

A value without animation.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | [`Vec2`](#vec2) | required |  | Value used at every timestamp. |

### mode: "keyframes"

Values evaluated from their keyframe sequence.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `after` | [`Extrapolation`](#extrapolation) | optional |  | What the value does after the last keyframe. `linear` continues along the path's end tangent. |
| `before` | [`Extrapolation`](#extrapolation) | optional |  | What the value does before the first keyframe. `linear` continues along the path's start tangent. |
| `keyframes` | [`PointKeyframe`](#pointkeyframe)`[]` | required | items <= 100000 | Strictly ascending keyframes. |

### mode: "split"

One animated number per axis, each with its own keyframes, curves and extrapolation, or
its own data binding. The value has no spatial path of its own: it is wherever the two
numbers put it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `channels` | `[`[`Animated`](#animated)`<number>, `[`Animated`](#animated)`<number>]` | required |  | The `x` value, then the `y` value. |

### mode: "path"

A point a fraction of the way along a path.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `distance` | [`Animated`](#animated)`<number>` | required |  | The fraction of the path's length travelled, measured as it shows on screen. Clamped to `0..=1` on an open path; on a closed one it wraps, so 1.25 is a quarter of the way round again. |
| `path` | `object` | required |  | The path, in the position's own space: one subpath of 2 to `MAX_MOTION_PATH_VERTICES` (256) vertices. |
| `path.subpaths` | `[object]` | required |  | The one subpath. |
| `path.subpaths[].closed` | `boolean` | default `false` |  | Whether a segment joins the last vertex back to the first. |
| `path.subpaths[].vertices` | [`PathVertex`](generators.md#pathvertex)`[]` | required | items >= 2, items <= 256 | The vertices, in order. |

### mode: "data"

A channel of a data set, followed at render time.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `channel` | `string` | required |  | The channel followed. |
| `data` | [`DataSetId`](data.md#datasetid) | required |  | The data set, a `points` or `scalars` one. |
| `measure` | [`DataMeasure`](data.md#datameasure) | optional |  | Whether a point is read as a position or as a width and height (points only; an extent takes no `offset`). |
| `offset` | `[number, number] \| null` | optional |  | `[x, y]` added after the space mapping, in that space's normalized units (points only). |
| `remap` | [`DataRemap`](data.md#dataremap)` \| null` | optional |  | A linear map of the value (scalars only). |
| `space` | [`DataSpace`](data.md#dataspace)` \| null` | optional |  | Where a point is read (points with `via` only, where it is required). |
| `via` | [`DataVia`](data.md#datavia)` \| null` | optional |  | The reader whose time map gives source time: required for a source-anchored set, forbidden for a timeline-anchored one. |

## PointKeyframe

One keyframe of an `AnimatedPoint`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `in_tangent` | [`Vec2`](#vec2) | optional |  | The curve's second control point from the previous keyframe, relative to this value. |
| `interpolation` | [`TimingInterpolation`](#timinginterpolation) | required |  | Interpolation from this keyframe to its successor: how fast the value travels along the way. |
| `out_tangent` | [`Vec2`](#vec2) | optional |  | The curve's first control point toward the next keyframe, relative to this value. |
| `time` | [`MediaTime`](timeline.md#mediatime) | required |  | Timestamp of this value, as a `Keyframe`'s. |
| `value` | [`Vec2`](#vec2) | required |  | Value at `time`. |

## Interpolation

Interpolation from one keyframe to the next.

Values interpolate numerically: a rotation from 0 to 720 degrees turns twice. A host that
wants the shortest path normalizes its keyframe values.

### type: "hold"

Keep this keyframe's value until the next keyframe.

No fields.

### type: "linear"

Move to the next value at a constant rate.

No fields.

### type: "cubic_bezier"

Move to the next value along a CSS `cubic-bezier()` timing curve.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `x1` | `number` | required |  | Horizontal coordinate of the first control point. |
| `x2` | `number` | required |  | Horizontal coordinate of the second control point. |
| `y1` | `number` | required |  | Vertical coordinate of the first control point. |
| `y2` | `number` | required |  | Vertical coordinate of the second control point. |

### type: "value_bezier"

Move to the next value along a value curve, which can move between equal values. Numbers
only: an animated number, or an effect parameter between `float` keyframes.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `arrive` | `number` | required |  | The second control point's value minus the next keyframe's value. |
| `leave` | `number` | required |  | The first control point's value minus this keyframe's value. |
| `x1` | `number \| null` | optional |  | Time of the first control point as a fraction of the segment. Given with `x2` or not at all; the pair is any for which the curve never runs backwards in time. |
| `x2` | `number \| null` | optional |  | Time of the second control point as a fraction of the segment. Given with `x1` or not at all. |

### type: "steps"

Move to the next value in equal steps, as CSS `steps()`. A step starts on the first tick
at or after its exact time.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `count` | `integer` | required | format uint32, >= 1, <= 65536 | How many steps: 1 to `MAX_EASING_STEPS` (65536), and at least 2 where `position` is `none`. |
| `position` | [`StepPosition`](#stepposition) | optional |  | Where the curve rises. |

### type: "points"

Move to the next value along straight lines through a table of points, as CSS
`linear()`: from `(0, 0)` through each point to `(1, 1)`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `points` | [`EasingPoint`](#easingpoint)`[]` | required | items <= 256 | The points between the two ends, rising strictly in `x`; at most `MAX_EASING_POINTS` (256). |

## TimingInterpolation

Interpolation from one keyframe to the next for a value that is not a number: every kind but
the value curve.

### type: "hold"

Keep this keyframe's value until the next keyframe.

No fields.

### type: "linear"

Move to the next value at a constant rate.

No fields.

### type: "cubic_bezier"

Move to the next value along a CSS `cubic-bezier()` timing curve.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `x1` | `number` | required |  | Horizontal coordinate of the first control point. |
| `x2` | `number` | required |  | Horizontal coordinate of the second control point. |
| `y1` | `number` | required |  | Vertical coordinate of the first control point. |
| `y2` | `number` | required |  | Vertical coordinate of the second control point. |

### type: "steps"

Move to the next value in equal steps, as CSS `steps()`. A step starts on the first tick
at or after its exact time.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `count` | `integer` | required | format uint32, >= 1, <= 65536 | How many steps: 1 to `MAX_EASING_STEPS` (65536), and at least 2 where `position` is `none`. |
| `position` | [`StepPosition`](#stepposition) | optional |  | Where the curve rises. |

### type: "points"

Move to the next value along straight lines through a table of points, as CSS
`linear()`: from `(0, 0)` through each point to `(1, 1)`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `points` | [`EasingPoint`](#easingpoint)`[]` | required | items <= 256 | The points between the two ends, rising strictly in `x`; at most `MAX_EASING_POINTS` (256). |

## Easing

A timing curve from linear progress to eased progress, without a hold.

Transitions use it directly; keyframe `Interpolation` adds `hold`.

### type: "linear"

Progress advances at a constant rate.

No fields.

### type: "cubic_bezier"

Progress follows a CSS `cubic-bezier()` curve.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `x1` | `number` | required |  | Horizontal coordinate of the first control point. |
| `x2` | `number` | required |  | Horizontal coordinate of the second control point. |
| `y1` | `number` | required |  | Vertical coordinate of the first control point. |
| `y2` | `number` | required |  | Vertical coordinate of the second control point. |

### type: "steps"

Progress rises in equal steps, as CSS `steps()`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `count` | `integer` | required | format uint32, >= 1, <= 65536 | How many steps: 1 to `MAX_EASING_STEPS` (65536), and at least 2 where `position` is `none`. |
| `position` | [`StepPosition`](#stepposition) | optional |  | Where the curve rises. |

### type: "points"

Progress follows straight lines through a table of points, as CSS `linear()`: from
`(0, 0)` through each point to `(1, 1)`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `points` | [`EasingPoint`](#easingpoint)`[]` | required | items <= 256 | The points between the two ends, rising strictly in `x`; at most `MAX_EASING_POINTS` (256). |

## EasingPoint

One point of a `points` curve.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `x` | `number` | required |  | Linear progress, strictly between 0 and 1. |
| `y` | `number` | required |  | The output there; it may leave `0..=1`. |

## StepPosition

Where a `steps` curve rises, as the CSS `steps()` positions.

| Value | Text |
|---|---|
| `"start"` | The first rise is at the start, so the curve never shows 0 (`jump-start`). |
| `"end"` | The last rise is at the end, so the curve never shows 1 before it (`jump-end`). |
| `"none"` | No rise at either end: the first step shows 0 and the last shows 1 (`jump-none`). |
| `"both"` | A rise at both ends: the curve shows neither 0 nor 1 (`jump-both`). |

## Extrapolation

What a keyframed value does before its first keyframe or after its last.

With one keyframe every choice holds its value.

| Value | Text |
|---|---|
| `"hold"` | Keeps the nearest keyframe's value. |
| `"linear"` | Continues at the slope the curve has at that end. Not for values that only hold. |
| `"repeat"` | Repeats the keyed range. After the last keyframe the range is an exact period: the last keyframe's own time already shows the first keyframe's value. |
| `"repeat_offset"` | Repeats the keyed range, each pass starting where the last ended. Numbers and vectors only. |
| `"ping_pong"` | Repeats the keyed range forward and backward in turn. |

## ExtrapolationWithoutOffset

What a keyframed value that has no difference to add does before its first keyframe or after its
last: every choice but `repeat_offset`.

| Value | Text |
|---|---|
| `"hold"` | Keeps the nearest keyframe's value. |
| `"linear"` | Continues at the slope the curve has at that end. Not for values that only hold. |
| `"repeat"` | Repeats the keyed range. After the last keyframe the range is an exact period: the last keyframe's own time already shows the first keyframe's value. |
| `"ping_pong"` | Repeats the keyed range forward and backward in turn. |

## HoldExtrapolation

What a keyframed value that only holds does before its first keyframe or after its last: `hold`,
`repeat` or `ping_pong`.

| Value | Text |
|---|---|
| `"hold"` | Keeps the nearest keyframe's value. |
| `"repeat"` | Repeats the keyed range. After the last keyframe the range is an exact period: the last keyframe's own time already shows the first keyframe's value. |
| `"ping_pong"` | Repeats the keyed range forward and backward in turn. |

## Vec2

A two-dimensional value in normalized output coordinates.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `x` | `number` | required |  | Horizontal component. |
| `y` | `number` | required |  | Vertical component. |

## Rgba

A straight (not premultiplied), sRGB-encoded color with alpha, each component in `0..=1`.

Read from the object or CSS hex (`"#rgb"`, `"#rgba"`, `"#rrggbb"`, `"#rrggbbaa"`, any
case). Always written back as the object, since components need not be multiples of 1/255.

| Form | Limits | Text |
|---|---|---|
| `{ alpha, blue, green, red }` |  |  |
| `string` | pattern `^#([0-9a-fA-F]{3}\|[0-9a-fA-F]{4}\|[0-9a-fA-F]{6}\|[0-9a-fA-F]{8})$` |  |

### Form { alpha, blue, green, red }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `alpha` | `number` | required |  | Coverage. |
| `blue` | `number` | required |  | Blue component. |
| `green` | `number` | required |  | Green component. |
| `red` | `number` | required |  | Red component. |

## Rgb

An opaque color as a color picker shows it: straight, sRGB-encoded components in `0..=1`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `blue` | `number` | required |  | Blue component. |
| `green` | `number` | required |  | Green component. |
| `red` | `number` | required |  | Red component. |
