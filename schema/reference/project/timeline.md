# Timeline, tracks and clips

The timeline, its tracks and their clips, with time ranges, time maps and placement.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## Timeline

Timeline tracks ordered from back to front for visual tracks.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `tracks` | [`Track`](#track)`[]` | required | items <= 256 | Tracks in composition order. |

## Track

A homogeneous visual or audio timeline lane.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `audio` | [`TrackAudio`](audio.md#trackaudio) | default `{"effects":[],"gain":{"mode":"constant","value":1},"muted":false,"pan":{"mode":"constant","value":0},"solo":false}` |  | Bus controls applied to this track's mixed audio. |
| `captions` | [`Captions`](captions.md#captions)` \| null` | default `null` |  | The cues and style of a caption track; present exactly for that kind. |
| `clips` | [`Clip`](#clip)`[]` | default `[]` | items <= 4096 | Clips on this track, in authoring order; evaluation sorts by time. A caption track has none. |
| `id` | [`TrackId`](#trackid) | required |  | Stable track identity. |
| `kind` | [`TrackKind`](#trackkind) | required |  | Controls source compatibility and evaluation behavior. |
| `name` | `string` | required |  | User-visible track name. |
| `transitions` | [`ClipTransition`](#cliptransition)`[]` | default `[]` | items <= 4096 | Explicit transitions between overlapping clips on this track. |

## TrackId

A stable timeline-track identifier.

Type: `string`; length >= 1, length <= 256.

## TrackKind

The media domain accepted by a track.

| Value | Text |
|---|---|
| `"video"` | A composited visual track. |
| `"audio"` | A mixed audio track. |
| `"caption"` | Timed text, drawn over the tracks before it and under the ones after. |

## Clip

A reference to a source over independent timeline and source ranges.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `audio` | [`AudioProperties`](audio.md#audioproperties) | default `{"effects":[],"fade_in":0,"fade_in_shape":"linear","fade_out":0,"fade_out_shape":"linear","gain":{"mode":"constant","value":1},"muted":false,"pan":{"mode":"constant","value":0}}` |  | Presentation controls applied to this clip's audio. |
| `blend_mode` | [`ClipBlendMode`](#clipblendmode) | default `"normal"` |  | Artistic operation used when this clip is composited over earlier layers. |
| `cache` | [`CacheIntent`](#cacheintent) | optional |  | Whether a runtime may keep and reuse the clip's rendered picture. Never changes what renders. |
| `composition` | [`ClipComposition`](effects.md#clipcomposition)` \| null` | default `null` |  | The composition graph that builds the clip's picture from its source, with the clip's time mapping onto it. Without one the clip shows its source as is. Visual clips only. |
| `frame_interpolation` | [`FrameInterpolation`](#frameinterpolation) | optional |  | What the clip shows at a source time between two frames of its source. Has no effect on a source without frames (a still, a generated, composition or adjustment source). Clips of a video track only. |
| `id` | [`ClipId`](#clipid) | required |  | Stable clip identity. |
| `masks` | [`ShapeMask`](#shapemask)`[]` | default `[]` | items <= 8 | Shapes that limit where the clip is visible, applied in order after its composition and before its transform. At most `MAX_CLIP_MASKS` (8); visual clips only. |
| `matte` | [`Matte`](#matte)` \| null` | default `null` |  | Another visual clip whose picture sets where this clip is visible. |
| `motion_blur` | `boolean` | optional |  | Whether the motion of the clip's transform is averaged over the project's shutter. The picture placed is the one at the frame time. Has no effect on a clip without a picture. |
| `source_id` | [`SourceId`](document.md#sourceid) | required |  | Source consumed by this clip. |
| `source_range` | [`TimeRange`](#timerange) | required |  | Interval read from the source timeline. |
| `time_map` | [`TimeMap`](#timemap) | default `{"type":"forward"}` |  | How timeline time maps onto the source range. |
| `timeline_range` | [`TimeRange`](#timerange) | required |  | Destination interval on the project timeline. |
| `visual` | [`VisualProperties`](#visualproperties) | default `{"anchor":{"x":0.5,"y":0.5},"opacity":{"mode":"constant","value":1},"position":{"mode":"constant","value":{"x":0.5,"y":0.5}},"rotation_degrees":{"mode":"constant","value":0},"scale":{"mode":"constant","value":{"x":1,"y":1}}}` |  | Resolution-independent visual presentation controls. |

## ClipId

A stable timeline-clip identifier.

Type: `string`; length >= 1, length <= 256.

## TimeRange

A half-open timeline interval `[start, end)`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `end` | [`MediaTime`](#mediatime) | required |  | Exclusive end. |
| `start` | [`MediaTime`](#mediatime) | required |  | Inclusive start. |

## MediaTime

A signed position or duration in timeline ticks (120 000 per second), at most the largest integer a JavaScript number holds exactly either way.

Type: `integer`; format int64, >= -9007199254740991, <= 9007199254740991.

## TimeScale

A positive rational rate of one time against another.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `den` | `integer` | required | format uint32 | Denominator; positive. |
| `num` | `integer` | required | format uint32 | Numerator; positive. |

## TimeMap

How a clip plays its source range over its timeline range.

`forward` and `reverse` stretch the source range over the timeline range, so their speed
is the ratio of the two. A loop plays the source range at its own speed for as long as the
timeline range lasts. A curve names the source time at each timeline time, at any speed and
in either direction.

### type: "forward"

From the start of the source range to its end.

No fields.

### type: "reverse"

From the end of the source range to its start: pictures in reverse order and sound
played backwards.

No fields.

### type: "freeze"

One source instant for the whole clip, and silence.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `source_time` | [`MediaTime`](#mediatime) | required |  | The instant shown; inside the source range. |

### type: "loop"

The source range again and again, at its own speed.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `mode` | [`LoopMode`](document.md#loopmode) | required |  | How each pass follows the one before. |

### type: "curve"

Source time keyed over timeline time: speed ramps, reverse play and holds in one clip.

The picture shows the curve's value rounded down to a tick and held inside
`source_range`; a falling stretch shows the instants it names, so it is not `reverse`'s
mirror by frame. Sound follows the curve and is silent where it stands still.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `after` | [`Extrapolation`](animation.md#extrapolation) | default `"hold"` |  | What the curve does from the last keyframe on. |
| `before` | [`Extrapolation`](animation.md#extrapolation) | default `"hold"` |  | What the curve does before the first keyframe. |
| `keyframes` | [`TimeKeyframe`](#timekeyframe)`[]` | required | items <= 100000 | 2 to `MAX_KEYFRAMES` (100000) keyframes, strictly ascending in time. They may lie outside the clip's timeline range. |

## TimeKeyframe

One keyframe of a `TimeMap::Curve`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `interpolation` | [`Interpolation`](animation.md#interpolation) | required |  | Interpolation from this keyframe to its successor. A `value_bezier`'s `leave` and `arrive` are in ticks of source time. |
| `source_time` | [`MediaTime`](#mediatime) | required |  | Source time shown at `time`: on a clip from the start of its source range to its end, on a media node zero or later. |
| `time` | [`MediaTime`](#mediatime) | required |  | Time of this value: timeline time on a clip, composition time on a media node. |

## VisualProperties

Resolution-independent visual presentation controls for a clip.

Omitted fields default to the source centered on the canvas, unscaled, unrotated and opaque.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `anchor` | [`Vec2`](animation.md#vec2) | default `{"x":0.5,"y":0.5}` |  | Unanimated normalized point within the source rectangle. |
| `correction` | [`CorrectionRef`](data.md#correctionref)` \| null` | optional |  | A `similarity` data set moving the clip's own picture, applied before this transform. Clip visuals only. |
| `opacity` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Animated opacity constrained to `0..=1`. |
| `orient` | [`Orient`](#orient) | optional |  | Whether the rotation follows the direction of the position's path. |
| `position` | [`AnimatedPoint`](animation.md#animatedpoint) | default `{"mode":"constant","value":{"x":0.5,"y":0.5}}` |  | Animated normalized canvas translation, along spatial curves where keyframes have tangents. |
| `rotation_degrees` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Animated clockwise rotation in degrees. |
| `scale` | [`Animated`](animation.md#animated)`<`[`Vec2`](animation.md#vec2)`>` | default `{"mode":"constant","value":{"x":1,"y":1}}` |  | Animated per-axis scale. |

## Orient

How a transform turns with its position.

| Value | Text |
|---|---|
| `"none"` | It does not. |
| `"path"` | The direction of the position's path where the position is, is added to the rotation: that of its spatial curve between keyframes, or of the path of a `path` position. A position with no path adds nothing. |

## ClipBlendMode

Blend mode, from W3C Compositing and Blending Level 1 (CSS `mix-blend-mode`) with the
specification's formulas, plus `plus-lighter` from Level 2.

| Value | Text |
|---|---|
| `"normal"` | Preserve source color and apply source-over coverage. |
| `"multiply"` | Multiply source and backdrop components. |
| `"screen"` | Inverse-multiply source and backdrop components. |
| `"overlay"` | Multiply dark backdrop regions and screen light regions. |
| `"darken"` | The darker of source and backdrop, per channel. |
| `"lighten"` | The lighter of source and backdrop, per channel. |
| `"color_dodge"` | Brighten the backdrop to reflect the source. |
| `"color_burn"` | Darken the backdrop to reflect the source. |
| `"hard_light"` | Multiply or screen, depending on the source. |
| `"soft_light"` | Darken or lighten, depending on the source: a diffused hard light. |
| `"difference"` | The absolute difference of source and backdrop. |
| `"exclusion"` | Like difference, with lower contrast. |
| `"hue"` | The source's hue with the backdrop's saturation and luminosity. |
| `"saturation"` | The source's saturation with the backdrop's hue and luminosity. |
| `"color"` | The source's hue and saturation with the backdrop's luminosity. |
| `"luminosity"` | The source's luminosity with the backdrop's hue and saturation. |
| `"plus_lighter"` | Source and backdrop added, premultiplied color and alpha each clamped to 1 (Add or Linear Dodge in design tools). It replaces source-over rather than blending inside it. |

## ClipTransition

A two-input transition over the overlap of two visual clips.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `easing` | [`Easing`](animation.md#easing) | required |  | Timing curve applied to the transition's linear progress. The eased progress is clamped to `0..=1`. |
| `effect` | [`ClipEffect`](effects.md#clipeffect) | required |  | Versioned transition shader and named parameter values. |
| `from_clip` | [`ClipId`](#clipid) | required |  | Clip sampled as transition progress zero. |
| `timeline_range` | [`TimeRange`](#timerange) | required |  | Half-open timeline interval over which both clips must be active. |
| `to_clip` | [`ClipId`](#clipid) | required |  | Clip sampled as transition progress one. |

## ShapeMask

A shape that limits where a clip is visible.

Geometry is in the clip's source space before its transform, so the mask moves with the
clip: `(0, 0)` is the source's top-left, `(1, 1)` its bottom-right. Distances (`feather`,
`corner_radius`, polystar radii) are fractions of that space's shorter side.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `feather` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Edge softness, non-negative; zero is the outline's antialiased edge. Coverage is blurred by a Gaussian with standard deviation `0.3125 * feather`, a 10-90% ramp of `0.8 * feather`. |
| `fill_rule` | [`FillRule`](generators.md#fillrule) | default `"nonzero"` |  | Which regions of the outline are inside it. |
| `invert` | `boolean` | default `false` |  | Whether the mask keeps the outside of the shape instead of its inside. |
| `mode` | [`MaskMode`](#maskmode) | default `"add"` |  | How this mask combines with the ones before it. |
| `shape` | [`ShapeGeometry`](generators.md#shapegeometry) | required |  | The shape's outline, as a shapes generator's geometry. |

## MaskMode

How a mask combines with the coverage of the masks before it.

Coverage starts empty when the first mask adds and full otherwise, so a clip whose only
mask subtracts is visible outside the shape.

| Value | Text |
|---|---|
| `"add"` | Union: `c + m - c * m`. |
| `"subtract"` | Difference: `c * (1 - m)`. |
| `"intersect"` | Intersection: `c * m`. |

## Matte

Another visual clip whose picture sets where this clip is visible.

The matte clip is drawn, with its own transform and effects, only into the matte and is
never composited itself. Where it is not active, coverage is zero.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `mode` | [`MatteMode`](#mattemode) | required |  | What of that picture is the coverage. |
| `source` | [`ClipId`](#clipid) | required |  | The clip whose picture is the matte. |

## MatteMode

Which property of the matte clip's picture is coverage.

| Value | Text |
|---|---|
| `"alpha"` | Its alpha. |
| `"alpha_inverted"` | One minus its alpha. |
| `"luma"` | Its luminance over black: BT.709 weights on linear light, times alpha. |
| `"luma_inverted"` | One minus that luminance. |

## CacheIntent

Whether a runtime may keep and reuse a clip's rendered picture.

| Value | Text |
|---|---|
| `"auto"` | The runtime decides, keeping pictures whose inputs it can identify. |
| `"pin"` | Keep it ahead of other pictures, and bake its range when a host bakes render caches. |
| `"bypass"` | Always render it live, never reading from or writing to a cache. |

## FrameInterpolation

What is shown at a source time between two frames of a video source.

| Value | Text |
|---|---|
| `"hold"` | The frame presented at that time. |
| `"mix"` | That frame and the one after it, added in the project's blend space at weights `1 - w` and `w`, where `w` is how far the time lies from the first frame's timestamp to the second's. The source's last frame, and a runtime that cannot supply the frame after, show the frame alone. |
