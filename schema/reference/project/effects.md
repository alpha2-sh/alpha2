# Effects and compositions

Effect invocations and the composition graphs that build a clip's picture.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## ClipEffect

One versioned effect invocation: a composition's effect or transition node, a timeline
transition, or an effect generator.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `id` | `string` | required |  | Stable effect definition identifier. Ids under `alpha2.` name built-ins (`schema/effects.v1.json`): validation checks such an invocation's version, kind, parameters, inputs and resources against its definition. At most 256 bytes. |
| `params` | `Record<string, `[`Animated`](animation.md#animated)`<`[`EffectValue`](#effectvalue)`>>` | default `{}` |  | Named parameter values, constant or keyframed. Omitted entries use definition defaults. A name has at most 256 bytes.<br>Keyframe times are composition times in a composition node, timeline times in a timeline transition and picture times in a generator, whose parameters take no data. A parameter's keyframes share one value type, and `enum` and `bool` keyframes only hold. Interpolated overshoot is clamped to the parameter's range; an authored value outside it is an error. |
| `resources` | `Record<string, `[`EffectResourceId`](document.md#effectresourceid)`>` | default `{}` |  | Named external resources matched against the effect definition. A name has at most 256 bytes. |
| `version` | `integer` | required | format uint32 | Exact effect definition version required by the project. |

## EffectValue

Serializable value supplied to one runtime effect parameter.

### type: "float"

One finite scalar.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | `number` | required |  | The scalar. |

### type: "vec2"

Two finite components, normally in normalized coordinates.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | `[number, number]` | required |  | The components, `[x, y]`. |

### type: "vec4"

Four finite components that are not a color, such as per-channel thresholds; they
keyframe component by component.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | `[number, number, number, number]` | required |  | The four components. |

### type: "color"

Straight (not premultiplied), sRGB-encoded RGBA in `0..=1`, as a color picker shows it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | `[number, number, number, number]` | required |  | Red, green, blue and alpha. |

### type: "enum"

Index into an effect definition's enum choices.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | `integer` | required | format uint32 | The choice's index, from 0. |

### type: "bool"

Boolean toggle.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `value` | `boolean` | required |  | Whether the toggle is on. |

## ClipComposition

A clip's use of a `Composition`, and how its time maps onto it.

Composition time is `offset + (t - clip start) * scale` for timeline time `t`, rounded
down to a tick. Moving a clip keeps its offset so the animation moves with it; trimming
its start by `d` adds `d * scale` to the offset so the rest stays in place. A negative
offset holds settings at their first keyframe and media nodes at their first frame.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `id` | [`CompositionId`](#compositionid) | required |  | The composition shown. |
| `offset` | [`MediaTime`](timeline.md#mediatime) | default `0` |  | Composition time at the clip's start. |
| `scale` | [`TimeScale`](timeline.md#timescale) | default `{"den":1,"num":1}` |  | Composition time per timeline time. |

## Composition

An acyclic graph of image operations with one selected output.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `controls` | [`CompositionControl`](#compositioncontrol)`[]` | optional | items <= 64 | The node settings a group node may set, by name. |
| `id` | [`CompositionId`](#compositionid) | required |  | Stable composition identity. |
| `inputs` | `string[]` | optional | items <= 16 | The images a group node gives it, by name, in port order; its `NodeOp::GroupInput` nodes read them. A name has at most 256 bytes. |
| `nodes` | [`CompositionNode`](#compositionnode)`[]` | default `[]` | items <= 256 | The graph's nodes. Order has no meaning; a node may name a later node as its input. |
| `output` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The node whose image is the composition's picture. A composition without one saves but cannot be rendered. |

## CompositionId

A stable composition-graph identifier.

Type: `string`; length >= 1, length <= 256.

## CompositionControl

A node setting a composition exposes to group nodes: an effect or transition parameter of
one of its nodes.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `name` | `string` | required |  | The name a group node sets it by; unique in the composition, at most 256 bytes. |
| `node` | [`NodeId`](#nodeid) | required |  | The effect or transition node. |
| `param` | `string` | required |  | The parameter of its effect. |

## CompositionNode

One image operation in a `Composition`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `bypass` | `boolean` | default `false` |  | Whether the node passes its `NodeOp::bypass_input` through unchanged. A node without inputs cannot be bypassed. |
| `id` | [`NodeId`](#nodeid) | required |  | Identity, unique within its composition. |
| `op` | [`NodeOp`](#nodeop) | required |  | What the node does, with its inputs and settings. |

## NodeId

A stable identifier of a node within one composition graph. It has no `/`, which joins the IDs of the group and media nodes a step was drawn through.

Type: `string`; length >= 1, length <= 256, pattern `^[^/]*$`.

## NodeOp

The operation of a `CompositionNode`.

Animated settings are keyed in composition time (see `ClipComposition`).

### type: "clip"

The picture of the clip showing the composition: its source at the time-mapped source
time, or what its generated source draws. For an adjustment clip, the scene composited
beneath it.

No fields.

### type: "media"

Another visual source, read at `start` plus the composition time, holding `start` before
composition time zero, or at the source time its `time_map` names. It adds no sound.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `frame_interpolation` | [`FrameInterpolation`](timeline.md#frameinterpolation) | optional |  | What the node shows at a source time between two frames of a video source. |
| `source_id` | [`SourceId`](document.md#sourceid) | required |  | The source; a video, image, or generated source. |
| `start` | [`MediaTime`](timeline.md#mediatime) | default `0` |  | Source time shown at composition time zero. Non-negative; zero with a `time_map`. |
| `time_map` | [`NodeTimeMap`](#nodetimemap)` \| null` | optional |  | Source time keyed over composition time, in place of `start`; for a composition source, the time its composition is drawn at. |

### type: "generator"

A picture the engine draws.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `generator` | [`Generator`](generators.md#generator) | required |  | What is drawn. |
| `inputs` | `Record<string, `[`NodeId`](#nodeid)` \| null>` | optional | entries <= 8 | The images a layout generator's image boxes show, by the names the boxes give; at most `MAX_GENERATOR_INPUTS` (8). Only the names an image box shows are drawn, so the others may be left unconnected. |

### type: "effect"

A registered effect: its input plus any named images it samples.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `effect` | [`ClipEffect`](#clipeffect) | required |  | The versioned effect and its parameters. |
| `input` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The image the effect processes; a bypassed node passes it through. |
| `inputs` | `Record<string, `[`NodeId`](#nodeid)` \| null>` | optional | entries <= 8 | The images the effect samples besides its input, by the names its definition declares (`sample_<name>` in its shader); at most `MAX_EFFECT_INPUTS` (8). An undeclared name, or a declared one left out, is invalid for a built-in and fails the frames that draw the node otherwise. |

### type: "transition"

A registered two-input transition at an explicit progress.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `effect` | [`ClipEffect`](#clipeffect) | required |  | The versioned transition and its parameters. |
| `from` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The image at progress zero. |
| `progress` | [`Animated`](animation.md#animated)`<number>` | required |  | Progress through the transition, in `0..=1`. |
| `to` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The image at progress one. |

### type: "transform"

The input placed on the canvas by a transform and opacity.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `input` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The image placed. |
| `motion_blur` | `boolean` | optional |  | Whether the transform's motion is averaged over the project's shutter, measured in composition time. The image placed is the one at the frame's composition time. |
| `transform` | [`VisualProperties`](timeline.md#visualproperties) | default `{"anchor":{"x":0.5,"y":0.5},"opacity":{"mode":"constant","value":1},"position":{"mode":"constant","value":{"x":0.5,"y":0.5}},"rotation_degrees":{"mode":"constant","value":0},"scale":{"mode":"constant","value":{"x":1,"y":1}}}` |  | Position, anchor, scale, rotation, and opacity. |

### type: "merge"

Ordered layers composited over transparency.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `layers` | [`MergeLayer`](#mergelayer)`[]` | default `[]` | items <= 32 | Layers from bottom to top. |

### type: "matte"

The input kept where a second image says.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `input` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The image kept. |
| `matte` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The image whose alpha or luminance is coverage. |
| `mode` | [`MatteMode`](timeline.md#mattemode) | required |  | Which property of the matte image is coverage. |

### type: "key_mix"

The backdrop replaced by the input by `k = opacity x mask alpha`, as
`(1 - k) backdrop + k input` on premultiplied values: exactly the backdrop where `k` is 0
and the input where it is 1 (Nuke's `KeyMix` with an opacity). Bypassed, it passes the
backdrop through.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `backdrop` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The picture replaced. |
| `input` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The picture that replaces it. |
| `mask` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The image whose alpha is coverage; unconnected, the coverage is `opacity` everywhere. |
| `opacity` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Scales the coverage, in `0..=1`. |

### type: "shape_mask"

The input kept inside shapes.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `input` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The image masked. |
| `masks` | [`ShapeMask`](timeline.md#shapemask)`[]` | required | items <= 8 | The shapes, combined in order; at most `MAX_CLIP_MASKS` (8). Geometry is in the input image's normalized space. |

### type: "group"

Another composition drawn in this one's time as a group: its output, with group inputs
fed from `inputs` and controls set from `controls`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `composition` | [`CompositionId`](#compositionid) | required |  | The composition drawn. |
| `controls` | `Record<string, `[`Animated`](animation.md#animated)`<`[`EffectValue`](#effectvalue)`>>` | optional |  | Values for its controls, by name; unset controls keep the composition's own value. Keyed in composition time. |
| `inputs` | `(`[`NodeId`](#nodeid)` \| null)[]` | default `[]` | items <= 16 | The image for each of its inputs, in its port order. |

### type: "group_input"

In a composition used as a group, the image the group node gives its input `index`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `index` | `integer` | required | format uint32 | The input, in the composition's port order. |

### type: "time_offset"

The input as it is `offset` later in composition time (earlier when negative): every
node it is drawn from is sampled at the shifted time, and a clip node shows the clip at
the matching timeline time. Outside the clip that is the picture of the clips joined to
it, and transparent where there is none. Clips are joined where one of a track starts at
the end of another and reads the same source on from there at the same speed and in the
same direction, as the two parts of a cut do. Offsets nest and add. The input may not
reach a group input, nor the clip node of a composition that an adjustment clip or a clip
of a composition source shows.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `input` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The image read at the shifted time. |
| `offset` | [`MediaTime`](timeline.md#mediatime) | required |  | The shift in ticks of composition time. |

## NodeTimeMap

Source time keyed over composition time: a media node's time remap.

Linear keys give a speed, a hold key a freeze, a `repeat` end a loop, and falling source
times reverse play. The node shows the curve's value rounded down to a tick and held at
zero or later; a value bound to data read through the node follows the curve too.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `after` | [`Extrapolation`](animation.md#extrapolation) | optional |  | What the curve does from the last keyframe on. |
| `before` | [`Extrapolation`](animation.md#extrapolation) | optional |  | What the curve does before the first keyframe. |
| `keyframes` | [`TimeKeyframe`](timeline.md#timekeyframe)`[]` | required | items <= 100000 | 1 to `MAX_KEYFRAMES` (100000) keyframes, strictly ascending in time. |

## MergeLayer

One layer of a `NodeOp::Merge`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `blend_mode` | [`ClipBlendMode`](timeline.md#clipblendmode) | default `"normal"` |  | How the layer blends with the layers under it. |
| `input` | [`NodeId`](#nodeid)` \| null` | default `null` |  | The layer's image. |
| `opacity` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | The layer's opacity, in `0..=1`. |
