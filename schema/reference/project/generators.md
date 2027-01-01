# Generators, shapes and paths

Generated sources, vector shapes and paths, and the paints that fill them.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## Generator

The picture of a generated source.

A generated picture has the canvas's size and aspect. Positions are normalized, `(0, 0)`
top-left to `(1, 1)` bottom-right, and lengths are fractions of the shorter side, so the
picture is the same at any render resolution. A fill never changes over time; text
changes only through its style's animators; shapes, layouts and effects may change.

### type: "fill"

Paint over the whole picture.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `paint` | [`Paint`](#paint) | required |  | What covers the picture. |

### type: "shapes"

Shapes drawn from an ordered content tree, as an After Effects or Lottie shape layer draws
them. Every value in the tree may be keyframed in picture time.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `items` | [`ShapeItem`](#shapeitem)`[]` | required | items <= 1024 | The content tree, front first. See `ShapeItem`. |

### type: "text"

Text on a transparent picture, laid out and placed by its style as caption cues are, and
drawn with the host's registered fonts.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `style` | [`TextStyle`](text.md#textstyle) | default `{"align":"center","anchor":{"x":0.5,"y":1},"background":null,"fill":{"color":{"alpha":1,"blue":1,"green":1,"red":1},"type":"solid"},"font_size":0.05,"font_weight":400,"letter_spacing":0,"line_height":1.2,"max_width":0.9,"position":{"x":0.5,"y":0.92}}` |  | How it looks and where it lies. The font size is at most `MAX_TEXT_GENERATOR_FONT_SIZE` (1). |
| `text` | [`TextContent`](text.md#textcontent) | required |  | The text, a string or runs; `\n` starts a line. Non-empty, at most `MAX_TEXT_CONTENT_BYTES` (4096) bytes. Run times are picture time. |

### type: "layout"

Boxes laid out by CSS flexbox around their text and shapes, with the engine's fonts. Any
value in the tree may be keyframed in picture time. See `LayoutNode`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `root` | [`LayoutNode`](layout.md#layoutnode) | required |  | The root box: the whole picture. |

### type: "effect"

A generator effect drawn over the whole picture: a built-in generator of
`schema/effects.v1.json` or one the host registers.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `effect` | [`ClipEffect`](effects.md#clipeffect) | required |  | The versioned generator and its parameters, which may be keyframed in picture time and take no data. |

## Paint

A color or gradient.

Gradients interpolate premultiplied stops in linear light, so a gradient between two colors
passes through their physical mix and a stop fading to transparent does not darken its
neighbor. A bare color is read as a solid paint; paints are written back tagged.

| Form | Limits | Text |
|---|---|---|
| `{ color, type }` |  | One color. |
| `{ end, spread, start, stops, type }` |  | Colors along the line from `start` to `end`, constant across it. |
| `{ center, radius, spread, stops, type }` |  | Colors along the radius of a circle. |
| `{ angle_degrees, center, stops, type }` |  | Colors around a point: offsets 0 to 1 are one clockwise turn. |
| [`Rgba`](animation.md#rgba) |  | A straight (not premultiplied), sRGB-encoded color with alpha, each component in `0..=1`. |

### Form { color, type }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `color` | [`Rgba`](animation.md#rgba) | required |  | The color. |
| `type` | `"solid"` | required |  |  |

### Form { end, spread, start, stops, type }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `end` | [`Vec2`](animation.md#vec2) | required |  | Where offset 1 lies. Distinct from `start`. |
| `spread` | [`Spread`](#spread) | default `"pad"` |  | What lies beyond the first and last offsets. |
| `start` | [`Vec2`](animation.md#vec2) | required |  | Where offset 0 lies. |
| `stops` | [`GradientStop`](#gradientstop)`[]` | required | items <= 16 | Two to `MAX_GRADIENT_STOPS` (16) stops. |
| `type` | `"linear_gradient"` | required |  |  |

### Form { center, radius, spread, stops, type }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`Vec2`](animation.md#vec2) | required |  | Where offset 0 lies. |
| `radius` | `number` | required |  | The distance of offset 1 from the center, as a fraction of the picture's shorter side. Positive. |
| `spread` | [`Spread`](#spread) | default `"pad"` |  | What lies beyond the first and last offsets. |
| `stops` | [`GradientStop`](#gradientstop)`[]` | required | items <= 16 | Two to `MAX_GRADIENT_STOPS` (16) stops. |
| `type` | `"radial_gradient"` | required |  |  |

### Form { angle_degrees, center, stops, type }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `angle_degrees` | `number` | default `0` |  | Where offset 0 lies, in degrees clockwise from straight up. |
| `center` | [`Vec2`](animation.md#vec2) | required |  | The point the gradient turns around. |
| `stops` | [`GradientStop`](#gradientstop)`[]` | required | items <= 16 | Two to `MAX_GRADIENT_STOPS` (16) stops. |
| `type` | `"conic_gradient"` | required |  |  |

## GradientStop

One color of a gradient.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `color` | [`Rgba`](animation.md#rgba) | required |  | Color at that position. |
| `offset` | `number` | required |  | Position along the gradient, in `0..=1`, not before the previous stop. |

## Spread

What a linear or radial gradient shows outside its first and last stops.

| Value | Text |
|---|---|
| `"pad"` | The end colors continue. |
| `"repeat"` | The gradient starts again. |
| `"reflect"` | The gradient runs back and forth. |

## ShapeItem

One entry of a shapes generator's content tree.

A group is read front to back. Geometry accumulates in its group; a fill or stroke paints
the geometry listed before it in the same group (nested groups included), and a trim cuts
and replaces that geometry. Earlier paints draw on top of later ones, as in After Effects
and Lottie.

### type: "group"

Items drawn together through one transform and opacity. Their geometry also counts as the
enclosing group's for paints and trims after the group.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `items` | [`ShapeItem`](#shapeitem)`[]` | required | items <= 1024 | The group's items, front first. |
| `transform` | [`ShapeTransform`](#shapetransform) | default `{"anchor":{"mode":"constant","value":{"x":0,"y":0}},"opacity":{"mode":"constant","value":1},"position":{"mode":"constant","value":{"x":0,"y":0}},"rotation_degrees":{"mode":"constant","value":0},"scale":{"mode":"constant","value":{"x":1,"y":1}}}` |  | Where the group lies, and how opaque it is. |

### type: "rectangle"

A rectangle, optionally with rounded corners.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`AnimatedPoint`](animation.md#animatedpoint) | required |  | Center. |
| `corner_radius` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Corner radius, as a fraction of the shorter side. Non-negative; capped at half the rectangle. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Clockwise rotation about the center, in degrees. |
| `size` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`>` | required |  | Full width and height before rotation: x a fraction of the picture's width, y of its height. Non-negative. |

### type: "ellipse"

An ellipse.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`AnimatedPoint`](animation.md#animatedpoint) | required |  | Center. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Clockwise rotation about the center, in degrees. |
| `size` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`>` | required |  | Full width and height before rotation: x a fraction of the picture's width, y of its height. Non-negative. |

### type: "polystar"

A regular polygon or star.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`AnimatedPoint`](animation.md#animatedpoint) | required |  | Center. |
| `inner_radius` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | A star's distance of its inner corners from the center. Non-negative. |
| `inner_roundness` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | How round a star's inner corners are, in `0..=1`. |
| `kind` | [`PolystarKind`](#polystarkind) | required |  | A polygon or a star. |
| `outer_radius` | [`Animated`](animation.md#animated)`<number>` | required |  | Distance of the points from the center, as a fraction of the shorter side. Non-negative. |
| `outer_roundness` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | How round the outer corners are, in `0..=1`: 0 sharp, 1 a smooth curve through them. |
| `points` | [`Animated`](animation.md#animated)`<number>` | required |  | Number of points (polygon corners or star tips), from `MIN_POLYSTAR_POINTS` (3) to `MAX_POLYSTAR_POINTS` (100). A fraction is dropped when drawn, as Lottie does, so an animated count changes one whole point at a time. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Clockwise rotation about the center, in degrees. |

### type: "path"

A Bezier path.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `path` | [`AnimatedPath`](#animatedpath) | required |  | The path. |

### type: "fill"

Paints the inside of the geometry listed before it in its group, as one compound path
under `rule`. Open paths are closed for it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `opacity` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Opacity in `0..=1`. |
| `paint` | [`Keyframed`](animation.md#keyframed)`<`[`Paint`](#paint)`>` | required |  | What covers it. |
| `rule` | [`FillRule`](#fillrule) | default `"nonzero"` |  | Which regions of the compound path are inside. |

### type: "stroke"

Strokes the geometry listed before it in its group.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `cap` | [`LineCap`](#linecap) | default `"butt"` |  | How open ends look. |
| `dash` | [`Dash`](#dash)` \| null` | default `null` |  | Dashes, or a solid stroke when absent. |
| `join` | [`LineJoin`](#linejoin) | default `"miter"` |  | How segments meet. |
| `miter_limit` | `number` | default `4` |  | Longest a miter join reaches, as a multiple of half the width, before it is beveled. At least 1. |
| `opacity` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Opacity in `0..=1`. |
| `paint` | [`Keyframed`](animation.md#keyframed)`<`[`Paint`](#paint)`>` | required |  | What covers the stroke. |
| `width` | [`Animated`](animation.md#animated)`<number>` | required |  | Full width, as a fraction of the shorter side. Non-negative; zero draws nothing. |

### type: "trim"

Keeps part of the geometry listed before it in its group, by length.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `end` | [`Animated`](animation.md#animated)`<number>` | required |  | Where it ends, in `0..=1`. Nothing is kept unless it is after `start`. |
| `mode` | [`TrimMode`](#trimmode) | default `"together"` |  | Whether the span is of all the geometry together or of each part. |
| `offset` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Turns the span is shifted by; it wraps around a closed path. |
| `start` | [`Animated`](animation.md#animated)`<number>` | required |  | Where the kept span starts, as a fraction of the length, in `0..=1`. |

## ShapeGeometry

A geometry alone, as a mask's outline is.

### type: "rectangle"

A rectangle, optionally with rounded corners.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`AnimatedPoint`](animation.md#animatedpoint) | required |  | Center. |
| `corner_radius` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Corner radius, as a fraction of the shorter side. Non-negative; capped at half the rectangle. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Clockwise rotation about the center, in degrees. |
| `size` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`>` | required |  | Full width and height before rotation: x a fraction of the picture's width, y of its height. Non-negative. |

### type: "ellipse"

An ellipse.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`AnimatedPoint`](animation.md#animatedpoint) | required |  | Center. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Clockwise rotation about the center, in degrees. |
| `size` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`>` | required |  | Full width and height before rotation: x a fraction of the picture's width, y of its height. Non-negative. |

### type: "polystar"

A regular polygon or star.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `center` | [`AnimatedPoint`](animation.md#animatedpoint) | required |  | Center. |
| `inner_radius` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | A star's distance of its inner corners from the center. Non-negative. |
| `inner_roundness` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | How round a star's inner corners are, in `0..=1`. |
| `kind` | [`PolystarKind`](#polystarkind) | required |  | A polygon or a star. |
| `outer_radius` | [`Animated`](animation.md#animated)`<number>` | required |  | Distance of the points from the center, as a fraction of the shorter side. Non-negative. |
| `outer_roundness` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | How round the outer corners are, in `0..=1`: 0 sharp, 1 a smooth curve through them. |
| `points` | [`Animated`](animation.md#animated)`<number>` | required |  | Number of points (polygon corners or star tips), from `MIN_POLYSTAR_POINTS` (3) to `MAX_POLYSTAR_POINTS` (100). A fraction is dropped when drawn, as Lottie does, so an animated count changes one whole point at a time. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Clockwise rotation about the center, in degrees. |

### type: "path"

A Bezier path.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `path` | [`AnimatedPath`](#animatedpath) | required |  | The path. |

## ShapeTransform

A group's placement. In pixel space: translate by `position`, rotate, scale, then
translate by minus `anchor`, so `anchor` lands on `position`. The default is identity.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `anchor` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`>` | default `{"mode":"constant","value":{"x":0,"y":0}}` |  | The point of the items that is placed at `position`. |
| `opacity` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Opacity of the group as a whole, in `0..=1`; overlapping items are composited first and faded together. |
| `position` | [`AnimatedPoint`](animation.md#animatedpoint) | default `{"mode":"constant","value":{"x":0,"y":0}}` |  | Where `anchor` is placed. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Clockwise rotation, in degrees. |
| `scale` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`>` | default `{"mode":"constant","value":{"x":1,"y":1}}` |  | Per-axis scale; 1 leaves the items unscaled. Stroke widths scale with it. |

## PolystarKind

What kind of figure a polystar is.

| Value | Text |
|---|---|
| `"star"` | Points joined by inner corners. |
| `"polygon"` | Points joined by straight sides. |

## AnimatedPath

A path that is constant, controlled by sorted keyframes, or (in a mask) following one `points` channel per vertex.

### mode: "constant"

A value without animation.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | [`Path`](#path) | required |  | Value used at every timestamp. |

### mode: "keyframes"

Values evaluated from their keyframe sequence.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `after` | [`ExtrapolationWithoutOffset`](animation.md#extrapolationwithoutoffset) | optional |  | What the value does after the last keyframe. |
| `before` | [`ExtrapolationWithoutOffset`](animation.md#extrapolationwithoutoffset) | optional |  | What the value does before the first keyframe. |
| `keyframes` | [`Keyframe`](animation.md#keyframe)`<`[`Path`](#path)`>[]` | required | items <= 100000 | Strictly ascending keyframes. |

### mode: "data"

A path that follows channels of a `points` data set at render time, one vertex per channel
joined by straight segments: the `data` mode of a mask's path geometry.

Each vertex reads its channel as a position bound with the same `data`, `via` and `space`
would, so it holds through lost samples and follows the reader's time map.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `channels` | `string[]` | required | items >= 3, items <= 64 | The vertices' channels in order, distinct. |
| `closed` | `boolean` | optional |  | Whether a segment joins the last vertex back to the first. |
| `data` | [`DataSetId`](data.md#datasetid) | required |  | The data set, a `points` one. |
| `space` | [`DataSpace`](data.md#dataspace)` \| null` | optional |  | Where the vertices are read, as for a point. |
| `via` | [`DataVia`](data.md#datavia)` \| null` | optional |  | The reader whose time map gives source time, as for a point. |

## Path

One or more subpaths.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `subpaths` | [`Subpath`](#subpath)`[]` | required | items <= 256 | The subpaths, at most `MAX_PATH_SUBPATHS` (256), with at most `MAX_PATH_VERTICES` (4096) vertices in total. |

## Subpath

A run of vertices joined by cubic Bezier segments.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `closed` | `boolean` | default `false` |  | Whether a segment joins the last vertex back to the first. |
| `vertices` | [`PathVertex`](#pathvertex)`[]` | required | items <= 4096 | The vertices, in order. |

## PathVertex

A path vertex and its tangents. The segment from `a` to `b` is the cubic Bezier through
`a.point`, `a.point + a.out_tangent`, `b.point + b.in_tangent` and `b.point`; zero tangents
make it straight.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `in_tangent` | [`Vec2`](animation.md#vec2) | default `{"x":0,"y":0}` |  | The control point of the segment ending here, relative to `point`. |
| `out_tangent` | [`Vec2`](animation.md#vec2) | default `{"x":0,"y":0}` |  | The control point of the segment starting here, relative to `point`. |
| `point` | [`Vec2`](animation.md#vec2) | required |  | Where the vertex lies. |

## FillRule

Which regions of a path are inside it.

| Value | Text |
|---|---|
| `"nonzero"` | Where the outline winds around a point at all. |
| `"evenodd"` | Where it winds around a point an odd number of times. |

## LineCap

How an open stroke ends.

| Value | Text |
|---|---|
| `"butt"` | Flat at the end point. |
| `"round"` | A half circle past the end point. |
| `"square"` | A half square past the end point. |

## LineJoin

How stroke segments meet at a vertex.

| Value | Text |
|---|---|
| `"miter"` | Extended edges meeting at a point, up to the miter limit. |
| `"round"` | A circular arc. |
| `"bevel"` | A straight cut across the corner. |

## Dash

A dash pattern.

A pattern shorter than half a pixel, or with more than 100,000 dashes in one stroke or 200,000
in one picture, is drawn as an even stroke at the share of the line its dashes cover.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `offset` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | How far into the pattern the stroke starts. |
| `pattern` | [`Animated`](animation.md#animated)`<number>[]` | required | items <= 16 | Alternating dash and gap lengths, as fractions of the shorter side: one to `MAX_DASH_ENTRIES` (16) non-negative entries, not all zero. An odd count repeats once more to pair up. A dash of length 0 draws a dot with a `round` or `square` cap and nothing with `butt`. |

## TrimMode

What a trim measures.

| Value | Text |
|---|---|
| `"together"` | One span over the length of every subpath end to end, in order. |
| `"individually"` | A span of each subpath alone. |
