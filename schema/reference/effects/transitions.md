# Transitions

The built-in transitions of the groups Classic, Wipes, Shapes, Zoom & Blur, with their parameters.

In a compose spec a transition is a [`Transition`](../compose/containers.md#transition) with `type` set to the compose name each entry gives and its parameters under `params`.

A host may also register its own transitions as WGSL (runtime effects), which a document names the same way, by `id` and `version`. Their body reads its parameters as `params.<name>` and may call `time()` (seconds) and `time_ticks()` (exact ticks) of the time its parameters are sampled at, `resolution()`, `ratio()`, `render_scale()` and, in a transition, `progress()`, `from_color(uv)` and `to_color(uv)`; parameter types are `float`, `vec2`, `vec4`, `color`, `enum` and `bool`. The repository's `docs/runtime-effects.md` states the whole contract, with an example that moves by `time()`.

Generated from `schema/effects.v1.json`; see [the set's README](../README.md).

## alpha2.transition.fade

Fade, in the group Classic, version 1. Compose name: `fade`.

No parameters.

## alpha2.transition.directional

Directional, in the group Classic, version 1. Compose name: `directional`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[0,1]` | normalized | yes |  |  |

## alpha2.transition.circle-open

Circle Open, in the group Classic, version 1. Compose name: `circle-open`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `smoothness` | Smoothness | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  |  |
| `opening` | Opening | `bool` |  |  | `true` | bool | no |  |  |

## alpha2.transition.angular

Angular, in the group Classic, version 1. Compose name: `angular`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `starting_angle` | Starting Angle | `float` | -360 to 360 | 1 | `90` | degrees | yes |  |  |

## alpha2.transition.pixelize

Pixelize, in the group Classic, version 1. Compose name: `pixelize`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `squares_min` | Squares Min | `vec2` | 1 to 100 | 1 | `[20,20]` | normalized | yes |  |  |
| `steps` | Steps | `float` | 0 to 200 | 1 | `50` | normalized | yes |  |  |

## alpha2.transition.directional-wipe

Directional Wipe, in the group Classic, version 1. Compose name: `directional-wipe`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[1,-1]` | normalized | yes |  |  |
| `smoothness` | Smoothness | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |

## alpha2.transition.circle

Circle, in the group Classic, version 1. Compose name: `circle`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `back_color` | Back Color | `color` |  |  | `[0.1,0.1,0.1,1]` | color | yes |  |  |

## alpha2.transition.cross-warp

Cross Warp, in the group Classic, version 1. Compose name: `cross-warp`.

No parameters.

## alpha2.transition.dreamy

Dreamy, in the group Classic, version 1. Compose name: `dreamy`.

No parameters.

## alpha2.transition.radial

Radial, in the group Classic, version 1. Compose name: `radial`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `smoothness` | Smoothness | `float` | 0.0001 to 2 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.transition.bounce

Bounce, in the group Classic, version 1. Compose name: `bounce`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shadow_color` | Shadow Color | `color` |  |  | `[0,0,0,0.6]` | color | yes |  |  |
| `shadow_height` | Shadow Height | `float` | 0.001 to 0.5 | 0.01 | `0.075` | normalized | yes |  |  |
| `bounces` | Bounces | `float` | 0 to 10 | 0.5 | `3` | normalized | yes |  |  |

## alpha2.transition.directional-scaled

Directional Scaled, in the group Classic, version 1. Compose name: `directional-scaled`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[0,1]` | normalized | yes |  |  |
| `scale` | Scale | `float` | 0.1 to 2 | 0.01 | `0.7` | normalized | yes |  |  |

## alpha2.transition.slides

Slides, in the group Classic, version 1. Compose name: `slides`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `origin` | Origin | `enum` |  |  | `0` | enum | no | `top` (0), `right` (1), `bottom` (2), `left` (3), `top_right` (4), `bottom_right` (5), `bottom_left` (6), `top_left` (7), `center` (8) |  |
| `slide_in` | Slide In | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.fold

Fold, in the group Classic, version 1. Compose name: `fold`.

No parameters.

## alpha2.transition.directional-easing

Directional Easing, in the group Classic, version 1. Compose name: `directional-easing`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[0,1]` | normalized | yes |  |  |

## alpha2.transition.hsv-fade

HSV Fade, in the group Classic, version 1. Compose name: `hsv-fade`.

No parameters.

## alpha2.transition.left-right

Left Right, in the group Classic, version 1. Compose name: `left-right`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.top-bottom

Top Bottom, in the group Classic, version 1. Compose name: `top-bottom`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.multiply-blend

Multiply Blend, in the group Classic, version 1. Compose name: `multiply-blend`.

No parameters.

## alpha2.transition.rolls

Rolls, in the group Classic, version 1. Compose name: `rolls`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `corner` | Corner | `enum` |  |  | `0` | enum | no | `bottom_right` (0), `bottom_left` (1), `top_left` (2), `top_right` (3) |  |
| `rot_down` | Rot Down | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.split-slide-in-horizontal

Split Slide In Horizontal, in the group Classic, version 1. Compose name: `split-slide-in-horizontal`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.split-slide-in-vertical

Split Slide In Vertical, in the group Classic, version 1. Compose name: `split-slide-in-vertical`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.split-slide-out-horizontal

Split Slide Out Horizontal, in the group Classic, version 1. Compose name: `split-slide-out-horizontal`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.split-slide-out-vertical

Split Slide Out Vertical, in the group Classic, version 1. Compose name: `split-slide-out-vertical`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.split-slide-in-out-horizontal

Split Slide In Out Horizontal, in the group Classic, version 1. Compose name: `split-slide-in-out-horizontal`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.split-slide-in-out-vertical

Split Slide In Out Vertical, in the group Classic, version 1. Compose name: `split-slide-in-out-vertical`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.rotate

Rotate, in the group Classic, version 1. Compose name: `rotate`.

No parameters.

## alpha2.transition.x-axis-translation

X Axis Translation, in the group Classic, version 1. Compose name: `x-axis-translation`.

No parameters.

## alpha2.transition.cover

Cover, in the group Classic, version 1. Compose name: `cover`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `enum` |  |  | `0` | enum | no | `left` (0), `right` (1), `up` (2), `down` (3) |  |

## alpha2.transition.uncover

Uncover, in the group Classic, version 1. Compose name: `uncover`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `enum` |  |  | `0` | enum | no | `left` (0), `right` (1), `up` (2), `down` (3) |  |

## alpha2.transition.wipe-up

Wipe Up, in the group Wipes, version 1. Compose name: `wipe-up`.

No parameters.

## alpha2.transition.wipe-down

Wipe Down, in the group Wipes, version 1. Compose name: `wipe-down`.

No parameters.

## alpha2.transition.wipe-left

Wipe Left, in the group Wipes, version 1. Compose name: `wipe-left`.

No parameters.

## alpha2.transition.wipe-right

Wipe Right, in the group Wipes, version 1. Compose name: `wipe-right`.

No parameters.

## alpha2.transition.window-blinds

Window Blinds, in the group Wipes, version 1. Compose name: `window-blinds`.

No parameters.

## alpha2.transition.window-slice

Window Slice, in the group Wipes, version 1. Compose name: `window-slice`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `count` | Count | `float` | 1 to 100 | 1 | `10` | normalized | yes |  |  |
| `smoothness` | Smoothness | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |

## alpha2.transition.wind

Wind, in the group Wipes, version 1. Compose name: `wind`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `float` | 0.0001 to 1 | 0.01 | `0.2` | normalized | yes |  |  |
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.pinwheel

Pinwheel, in the group Wipes, version 1. Compose name: `pinwheel`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `speed` | Speed | `float` | 0 to 20 | 0.01 | `2` | normalized | yes |  |  |

## alpha2.transition.heart

Heart, in the group Wipes, version 1. Compose name: `heart`.

No parameters.

## alpha2.transition.horizontal-open

Horizontal Open, in the group Wipes, version 1. Compose name: `horizontal-open`.

No parameters.

## alpha2.transition.horizontal-close

Horizontal Close, in the group Wipes, version 1. Compose name: `horizontal-close`.

No parameters.

## alpha2.transition.vertical-open

Vertical Open, in the group Wipes, version 1. Compose name: `vertical-open`.

No parameters.

## alpha2.transition.vertical-close

Vertical Close, in the group Wipes, version 1. Compose name: `vertical-close`.

No parameters.

## alpha2.transition.screen-melt

Screen Melt, in the group Wipes, version 1. Compose name: `screen-melt`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `bars` | Bars | `float` | 2 to 200 | 1 | `30` | normalized | yes |  |  |
| `amplitude` | Amplitude | `float` | 0 to 10 | 0.01 | `2` | normalized | yes |  |  |
| `noise` | Noise | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  |  |
| `frequency` | Frequency | `float` | 0 to 10 | 0.01 | `0.5` | normalized | yes |  |  |
| `drip_scale` | Drip Scale | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |

## alpha2.transition.squares-wire

Squares Wire, in the group Wipes, version 1. Compose name: `squares-wire`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `squares` | Squares | `vec2` | 1 to 100 | 1 | `[10,10]` | normalized | yes |  |  |
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[1,-0.5]` | normalized | yes |  |  |
| `smoothness` | Smoothness | `float` | 0 to 5 | 0.01 | `1.6` | normalized | yes |  |  |

## alpha2.transition.static-wipe

Static Wipe, in the group Wipes, version 1. Compose name: `static-wipe`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `up_to_down` | Up To Down | `bool` |  |  | `true` | bool | no |  |  |
| `max_static_span` | Max Static Span | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |

## alpha2.transition.zoom-left-wipe

Zoom Left Wipe, in the group Wipes, version 1. Compose name: `zoom-left-wipe`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `zoom_quickness` | Zoom Quickness | `float` | 0.01 to 0.5 | 0.01 | `0.5` | normalized | yes |  |  |

## alpha2.transition.zoom-right-wipe

Zoom Right Wipe, in the group Wipes, version 1. Compose name: `zoom-right-wipe`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `zoom_quickness` | Zoom Quickness | `float` | 0.01 to 0.5 | 0.01 | `0.5` | normalized | yes |  |  |

## alpha2.transition.gradient-wipe

Gradient Wipe, in the group Wipes, version 1. Compose name: `gradient-wipe`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `pattern` | Pattern | `enum` |  |  | `0` | enum | no | `linear` (0), `radial` (1), `conic` (2), `diamond` (3), `noise` (4) |  |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  |  |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `softness` | Softness | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  |  |
| `noise_scale` | Noise Scale | `float` | 0.01 to 1 | 0.005 | `0.1` | normalized | yes |  |  |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  |  |
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.box

Box, in the group Shapes, version 1. Compose name: `box`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `rect_in` | Rect In | `bool` |  |  | `true` | bool | no |  |  |
| `location` | Location | `enum` |  |  | `0` | enum | no | `center` (0), `left_top` (1), `left_bottom` (2), `right_top` (3), `right_bottom` (4) |  |

## alpha2.transition.chessboard

Chessboard, in the group Shapes, version 1. Compose name: `chessboard`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `grid_num` | Grid Num | `float` | 1 to 50 | 1 | `10` | normalized | yes |  |  |

## alpha2.transition.bow-tie

Bow Tie, in the group Shapes, version 1. Compose name: `bow-tie`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `adjust` | Adjust | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.bow-tie-horizontal

Bow Tie Horizontal, in the group Shapes, version 1. Compose name: `bow-tie-horizontal`.

No parameters.

## alpha2.transition.bow-tie-vertical

Bow Tie Vertical, in the group Shapes, version 1. Compose name: `bow-tie-vertical`.

No parameters.

## alpha2.transition.fragment

Fragment, in the group Shapes, version 1. Compose name: `fragment`.

No parameters.

## alpha2.transition.polar-function

Polar Function, in the group Shapes, version 1. Compose name: `polar-function`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `segments` | Segments | `float` | 1 to 20 | 1 | `5` | normalized | yes |  |  |

## alpha2.transition.rectangle

Rectangle, in the group Shapes, version 1. Compose name: `rectangle`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `bg_color` | Bg Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.rectangle-crop

Rectangle Crop, in the group Shapes, version 1. Compose name: `rectangle-crop`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `bg_color` | Bg Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.star-wipe

Star Wipe, in the group Shapes, version 1. Compose name: `star-wipe`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `border_thickness` | Border Thickness | `float` | 0 to 0.1 | 0.001 | `0.01` | normalized | yes |  |  |
| `star_rotation` | Star Rotation | `float` | -1 to 1 | 0.01 | `0.75` | normalized | yes |  |  |
| `border_color` | Border Color | `color` |  |  | `[1,1,1,1]` | color | yes |  |  |
| `star_center` | Star Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |

## alpha2.transition.shape-wipe

Shape Wipe, in the group Shapes, version 1. Compose name: `shape-wipe`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shape` | Shape | `enum` |  |  | `0` | enum | no | `circle` (0), `ellipse` (1), `diamond` (2), `rectangle` (3), `star` (4), `cross` (5) |  |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `aspect` | Aspect | `float` | 0.1 to 10 | 0.01 | `1` | normalized | yes |  |  |
| `rotation` | Rotation | `float` | -360 to 360 | 1 | `0` | degrees | yes |  |  |
| `softness` | Softness | `float` | 0 to 0.5 | 0.01 | `0` | normalized | yes |  |  |
| `closing` | Closing | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.defocus-blur

Defocus Blur, in the group Zoom & Blur, version 1. Compose name: `defocus-blur`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `blur_size` | Blur Size | `float` | 0 to 0.2 | 0.01 | `0.02` | normalized | yes |  |  |

## alpha2.transition.dreamy-zoom

Dreamy Zoom, in the group Zoom & Blur, version 1. Compose name: `dreamy-zoom`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `rotation` | Rotation | `float` | -180 to 180 | 1 | `13.5` | degrees | yes |  |  |
| `scale` | Scale | `float` | 0.1 to 5 | 0.01 | `1.2` | normalized | yes |  |  |

## alpha2.transition.revolve

Revolve, in the group Zoom & Blur, version 1. Compose name: `revolve`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.46,0.52]` | normalized | yes |  |  |
| `direction` | Direction | `float` | -1 to 1 | 0.01 | `-1` | normalized | yes |  |  |
| `max_rotation` | Max Rotation | `float` | 0 to 360 | 1 | `111.727` | degrees | yes |  |  |
| `swirl` | Swirl | `float` | 0 to 720 | 1 | `163.293` | degrees | yes |  |  |
| `peak_zoom` | Peak Zoom | `float` | 0.1 to 5 | 0.01 | `2.22` | normalized | yes |  |  |
| `barrel` | Barrel | `float` | 0 to 2 | 0.01 | `0.38` | normalized | yes |  |  |
| `motion_blur` | Motion Blur | `float` | 0 to 3 | 0.01 | `1` | normalized | yes |  |  |
| `switch_start` | Switch Start | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  |  |
| `switch_end` | Switch End | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
| `shadow` | Shadow | `float` | 0 to 1 | 0.01 | `0.16` | normalized | yes |  |  |

## alpha2.transition.linear-blur

Linear Blur, in the group Zoom & Blur, version 1. Compose name: `linear-blur`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `intensity` | Intensity | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  |  |

## alpha2.transition.mosaic-tiles

Mosaic Tiles, in the group Zoom & Blur, version 1. Compose name: `mosaic-tiles`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `end_x` | End X | `float` | -5 to 5 | 1 | `2` | normalized | yes |  |  |
| `end_y` | End Y | `float` | -5 to 5 | 1 | `-1` | normalized | yes |  |  |

## alpha2.transition.rotate-scale-fade

Rotate Scale Fade, in the group Zoom & Blur, version 1. Compose name: `rotate-scale-fade`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `rotations` | Rotations | `float` | -5 to 5 | 0.01 | `1` | normalized | yes |  |  |
| `scale` | Scale | `float` | 0.1 to 20 | 0.01 | `8` | normalized | yes |  |  |
| `back_color` | Back Color | `color` |  |  | `[0.15,0.15,0.15,1]` | color | yes |  |  |

## alpha2.transition.rotate-scale-vanish

Rotate Scale Vanish, in the group Zoom & Blur, version 1. Compose name: `rotate-scale-vanish`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `fade_in_second` | Fade In Second | `bool` |  |  | `true` | bool | no |  |  |
| `reverse_effect` | Reverse Effect | `bool` |  |  | `false` | bool | no |  |  |
| `reverse_rotation` | Reverse Rotation | `bool` |  |  | `false` | bool | no |  |  |
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.scale-in

Scale In, in the group Zoom & Blur, version 1. Compose name: `scale-in`.

No parameters.

## alpha2.transition.simple-zoom-out

Simple Zoom Out, in the group Zoom & Blur, version 1. Compose name: `simple-zoom-out`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `zoom_quickness` | Zoom Quickness | `float` | 0.2 to 1 | 0.01 | `0.8` | normalized | yes |  |  |
| `fade` | Fade | `bool` |  |  | `true` | bool | no |  |  |

## alpha2.transition.zoom-in-circles

Zoom In Circles, in the group Zoom & Blur, version 1. Compose name: `zoom-in-circles`.

No parameters.

## alpha2.transition.zoom-in-out

Zoom In Out, in the group Zoom & Blur, version 1. Compose name: `zoom-in-out`.

No parameters.

## alpha2.transition.zoom-blur

Zoom Blur, in the group Zoom & Blur, version 1. Compose name: `zoom-blur`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `strength` | Strength | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  |  |

## alpha2.transition.whip-pan

Whip Pan, in the group Zoom & Blur, version 1. Compose name: `whip-pan`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `enum` |  |  | `0` | enum | no | `left` (0), `right` (1), `up` (2), `down` (3) |  |
| `blur` | Blur | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
