# Containers

Nodes that arrange other nodes: in turn, over each other, in a grid, as one layer or in boxes.

Generated from `schema/compose-core.v1.schema.json`; see [the set's README](../README.md).

## sequence

Children one after another, with transitions between them.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `children` | [`Node`](spec.md#node)`[]` | required |  | The children, in play order. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `transition` | [`TransitionChoice`](#transitionchoice)` \| null` | optional |  | What joins neighbors: a transition overlaps them by its duration, and their sound crosses over it. Default `none`. Any two nodes join as one picture each. A node that changes what is under it at the join (an adjustment, or a blend mode other than `normal`) is not one picture: it takes only a crossfade, which then fades each of its layers. |

## stack

Children over each other, each over the ones before.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `children` | [`Node`](spec.md#node)`[]` | required |  | The children, each drawn over the ones before and starting at its own `at`. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `stagger` | `number \| null` | optional |  | Seconds between the children's entrances. With it, the node's `enter` and `exit` move each child rather than the whole, and child `i`'s entrance (its own `enter` too) starts `i * stagger` after the child does. Only where one of them has a motion. |

## grid

Children in the cells of a grid, row by row.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `children` | [`Node`](spec.md#node)`[]` | required |  | The cells' contents, row by row. |
| `columns` | `integer \| null` | optional | format uint32 | Columns. Default: as square a grid as the children make. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `gap` | `number` | default `0` |  | Pixels between cells. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `length` | [`GridLength`](#gridlength) | default `"shortest"` |  | How long the grid lasts when its cells differ, and what a cell that ends early shows. Default `shortest`. |
| `stagger` | `number \| null` | optional |  | Seconds between the children's entrances. With it, the node's `enter` and `exit` move each child rather than the whole, and child `i`'s entrance (its own `enter` too) starts `i * stagger` after the child does. Only where one of them has a motion. |

## group

Children drawn together into one picture, which then takes an opacity, a blend mode,
effects and a transform as one layer.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `blend` | [`ClipBlendMode`](../project/timeline.md#clipblendmode)` \| null` | optional |  | How the whole meets what is under it. Default `normal`. |
| `children` | [`Node`](spec.md#node)`[]` | required |  | The children, each over the ones before, placed in the group's area. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the longest child's. |
| `effects` | [`EffectUse`](motion.md#effectuse)`[]` | optional |  | Effects on the whole, in order, before its transform. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: the group's area. |
| `opacity` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Opacity of the whole, 0..=1. Default 1. |
| `transform` | [`GroupTransform`](#grouptransform)` \| null` | optional |  | Moves, scales or turns the whole. |

## adjustment

No picture of its own: its effects apply to everything under it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `blend` | [`ClipBlendMode`](../project/timeline.md#clipblendmode)` \| null` | optional |  | How the result meets the picture under it. Default `normal`. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: what its parent gives it. |
| `effects` | [`EffectUse`](motion.md#effectuse)`[]` | optional |  | Effects on the picture under it, in order. None changes nothing. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `opacity` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | How much of the result replaces the picture under it, 0..=1. Default 1. |

## box

Boxes laid out by CSS flexbox or grid around text, shapes and any other node.

`type: "box"` and the fields of `BoxNode`:

A box laid out by CSS flexbox (the default) or grid, filling the node's area. Its fields are
the engine layout's container fields as CSS writes them (`flex_direction`, `gap`,
`"8px 16px"` paddings, `"repeat(3, 1fr)"` tracks); `background` and `border` take theme
colors.

Text, shapes, colors and boxes among its children are drawn by the layout itself; text, shapes
and colors take their place from their item fields and have no `inset` or `motion_blur`. Any
other child (a video, a group, a sequence) gets a place in the layout and is drawn there,
clipped to its rounded corners and to the boxes around it that hide their overflow; such a
place keeps still, and a box around one takes no `opacity`, transform, `blend_mode` or
`clip_path`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `background` | [`PaintChoice`](shapes.md#paintchoice)` \| null` | optional |  | What covers the box, rounded by `border_radius`. |
| `border` | [`BoxBorder`](#boxborder)` \| null` | optional |  | A border inside the box. |
| `children` | [`BoxChild`](#boxchild)`[]` | optional |  | The children, in paint order. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the longest picture child's, else what its parent gives it. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area. A nested box places itself by its item fields. |

Other fields are allowed.

## TransitionChoice

A sequence's transitions: none, the theme's, or one given.

| Form | Limits | Text |
|---|---|---|
| `string` |  | `none` for cuts, `theme` for the theme's transition, or a transition name at the theme's duration and easing, with its own parameters. |
| [`Transition`](#transition) |  | A transition. |

## Transition

The transition between two neighbors of a sequence.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `duration` | `number` | required |  | How long the neighbors overlap, in seconds. |
| `easing` | [`Easing`](../project/animation.md#easing)` \| null` | optional |  | The timing curve. Default linear. |
| `params` | `Record<string, `[`Animated`](../project/animation.md#animated)`<`[`EffectValue`](../project/effects.md#effectvalue)`>>` | optional |  | The effect's parameters by name. |
| `type` | `string` | required |  | `crossfade`, a built-in transition's short name (`wipe-left`, `circle-open`, ...), or a full effect id (`alpha2.transition.fade`). |
| `version` | `integer \| null` | optional | format uint32 | The effect definition's version. Default 1. |

## GridLength

How long a grid of clips of different lengths lasts.

| Value | Text |
|---|---|
| `"shortest"` | As long as its shortest cell. |
| `"longest_freeze"` | As long as its longest. A cell plays its own length first, then holds its last frame. |
| `"longest_loop"` | As long as its longest. A cell plays its own length first, then again from its start. |

## GroupTransform

A group's movement, about `anchor`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `anchor` | `[number, number] \| null` | optional |  | The point it scales and turns about, `[0, 0]` the area's top left to `[1, 1]` its bottom right. Default `[0.5, 0.5]`. |
| `motion_blur` | `boolean` | optional |  | Draws the movement with motion blur, averaged over the video's `shutter`. |
| `position` | [`Anim`](motion.md#anim)`<[number, number]> \| null` | optional |  | Offset in pixels, `[x, y]`. Default `[0, 0]`. |
| `rotation` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Clockwise turn in degrees. Default 0. |
| `scale` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | Size multiple. Default 1. |

## BoxChild

A box's child: a node, or `{"box": item fields, "node": node}` when it has item fields (size,
flex or grid placement, `aspect_ratio`, `border_radius`, `margin`).

| Form | Limits | Text |
|---|---|---|
| [`PlacedChild`](#placedchild) |  | A node with its item fields. |
| [`Node`](spec.md#node) |  | A node. |

## PlacedChild

A box child with item fields.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `box` | `Record<string, unknown>` | required |  | Item fields of an engine layout box, as it writes them; lengths may be theme lengths. `children`, `text`, `shape`, `image`, `type`, `position` and `inset` are refused, and so is a field that would replace one the node writes itself, or an `opacity`, `translate` or `scale` that its fades and motions change.<br>A child the layout does not draw itself (a video, a group, a sequence) takes `width`, `height`, `min_width`, `min_height`, `max_width`, `max_height`, `aspect_ratio`, `margin`, `flex_grow`, `flex_shrink`, `flex_basis`, `align_self`, `justify_self`, `grid_column`, `grid_row` and `border_radius`; any other field is refused.<br>A picture or video with only a `width` or only a `height` takes the other side from its own shape, unless it has an `aspect_ratio`, or the other side is stretched or flexed by the box it is in. A percentage `width` in a row that stretches its children takes the row's height. |
| `node` | [`Node`](spec.md#node) | required |  | The node. |

## BoxBorder

A box border.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `paint` | [`PaintChoice`](shapes.md#paintchoice) | required |  | What covers it. |
| `width` | [`LayoutSize2`](#layoutsize2) | required |  | Width, as a layout size: a fraction of the picture's shorter side or `"<n>px"`. |

## LayoutSize2

A layout size: a number is a fraction of the picture's shorter side, `"<n>px"` canvas pixels.

| Form | Limits | Text |
|---|---|---|
| `number` |  | A fraction of the picture's shorter side. |
| `string` |  | Pixels, `"<n>px"`. |
