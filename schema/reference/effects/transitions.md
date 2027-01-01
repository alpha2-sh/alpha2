# Transitions

The built-in transitions of the groups Classic, Wipes, Shapes, Zoom & Blur, with their parameters.

In a compose spec a transition is a [`Transition`](../compose/containers.md#transition) with `type` set to the compose name each entry gives and its parameters under `params`.

A host may also register its own transitions as WGSL (runtime effects), which a document names the same way, by `id` and `version`. Their body reads its parameters as `params.<name>` and may call `time()` (seconds) and `time_ticks()` (exact ticks) of the time its parameters are sampled at, `resolution()`, `ratio()`, `render_scale()` and, in a transition, `progress()`, `from_color(uv)` and `to_color(uv)`; parameter types are `float`, `vec2`, `vec4`, `color`, `enum` and `bool`. The repository's `docs/runtime-effects.md` states the whole contract, with an example that moves by `time()`.

Generated from `schema/effects.v1.json`; see [the set's README](../README.md).

## alpha2.transition.fade

Fade, in the group Classic, version 1. Compose name: `fade`.

Cross-fades from the outgoing picture to the incoming one, mixing their sRGB-encoded values and alpha linearly.

No parameters.

## alpha2.transition.directional

Directional, in the group Classic, version 1. Compose name: `directional`.

Pushes the outgoing picture off the frame at constant speed while the incoming picture slides in right behind it from the opposite side. With the default `direction` the incoming picture enters from the top and both move down.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[0,1]` | normalized | yes |  | Side the incoming picture enters from, with x to the right and y up; only the sign of each component counts. Positive x brings it in from the right (both pictures move left), negative x from the left; positive y from the top (both move down), negative y from the bottom; both nonzero push diagonally. [0, 0] acts as [0, 1]. |

## alpha2.transition.circle-open

Circle Open, in the group Classic, version 1. Compose name: `circle-open`.

Reveals the incoming picture through a circle that opens from the centre until it reaches the corners, or closes the outgoing picture onto the centre. The circle is measured in picture coordinates, so it is an ellipse on a non-square frame.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `smoothness` | Smoothness | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  | Width of the circle's soft edge, as a fraction of the distance from the centre to a corner: 0 is a sharp edge. |
| `opening` | Opening | `bool` |  |  | `true` | bool | no |  | When true the incoming picture appears inside a circle growing out of the centre; when false the outgoing picture shrinks inside a circle closing onto the centre, with the incoming picture around it. |

## alpha2.transition.angular

Angular, in the group Classic, version 1. Compose name: `angular`.

Sweeps a clock-hand wipe counter-clockwise around the centre, revealing the incoming picture in the growing wedge behind the hand.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `starting_angle` | Starting Angle | `float` | -360 to 360 | 1 | `90` | degrees | yes |  | Where the sweep starts, in degrees clockwise from the left (9 o'clock) about the centre: 0 starts at the left, 90 at the top, 180 at the right, 270 at the bottom. |

## alpha2.transition.pixelize

Pixelize, in the group Classic, version 1. Compose name: `pixelize`.

Cross-fades from the outgoing picture to the incoming one while the image breaks into blocks that grow up to the midpoint and shrink back to full detail at the end.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `squares_min` | Squares Min | `vec2` | 1 to 100 | 1 | `[20,20]` | normalized | yes |  | Number of blocks across the width (x) and down the height (y) at the midpoint, where they are largest. The grid follows the frame's proportions, so equal values give wide blocks on a wide frame. |
| `steps` | Steps | `float` | 0 to 200 | 1 | `50` | normalized | yes |  | How many times the block size changes over the transition; higher is smoother, and 0 changes it continuously. |

## alpha2.transition.directional-wipe

Directional Wipe, in the group Classic, version 1. Compose name: `directional-wipe`.

Wipes the incoming picture across the outgoing one behind a straight, soft edge that travels along `direction`; by default from the top-left corner toward the bottom-right.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[1,-1]` | normalized | yes |  | Way the edge travels, with x to the right and y up: [1, -1] (the default) moves it from the top-left corner toward the bottom-right, [1, 0] from left to right, [0, 1] from bottom to top. [0, 0] acts as the default. |
| `smoothness` | Smoothness | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Width of the soft edge, as a fraction of the wipe's travel across the frame: 0 is a sharp edge. |

## alpha2.transition.circle

Circle, in the group Classic, version 1. Compose name: `circle`.

Closes the outgoing picture into a circle shrinking onto `center`, with `back_color` around it, then opens the incoming picture from a circle growing out of the same point. The circle is measured in picture coordinates, so it is an ellipse on a non-square frame.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Point the circle closes onto and opens from, as a fraction of the frame with (0, 0) at the bottom-left corner and y growing upward: [0.5, 0.25] is in the lower half. |
| `back_color` | Back Color | `color` |  |  | `[0.1,0.1,0.1,1]` | color | yes |  | Color shown outside the circle, straight sRGB RGBA; its alpha is used, so a transparent color leaves the outside transparent. |

## alpha2.transition.cross-warp

Cross Warp, in the group Classic, version 1. Compose name: `cross-warp`.

Cross-fades while the outgoing picture zooms into its centre and the incoming one zooms out from its centre to full size; the change sweeps across from the right edge to the left, warping the pictures as it passes.

No parameters.

## alpha2.transition.dreamy

Dreamy, in the group Classic, version 1. Compose name: `dreamy`.

Cross-fades while both pictures ripple up and down in a wave running across the frame: the outgoing picture's ripple grows as it fades out and the incoming picture's settles as it fades in. The ripple is at most 3% of the frame height.

No parameters.

## alpha2.transition.radial

Radial, in the group Classic, version 1. Compose name: `radial`.

Sweeps the incoming picture in like a radar beam: an edge from the centre turns counter-clockwise from the left (9 o'clock), past the bottom, right and top, until it has covered the frame.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `smoothness` | Smoothness | `float` | 0.0001 to 2 | 0.01 | `1` | normalized | yes |  | Width of the soft band ahead of the sweeping edge, in radians (1 is about 57 degrees); small values give a hard edge. |

## alpha2.transition.bounce

Bounce, in the group Classic, version 1. Compose name: `bounce`.

Drops the outgoing picture out through the bottom of the frame, bouncing back up a few times, each time lower, to reveal the incoming picture above it. A shadow falls on the incoming picture just above the falling picture's top edge and fades out at the very end.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shadow_color` | Shadow Color | `color` |  |  | `[0,0,0,0.6]` | color | yes |  | Color of the shadow, straight sRGB RGBA; its alpha is the shadow's strength at the falling picture's edge, fading to none at `shadow_height`. |
| `shadow_height` | Shadow Height | `float` | 0.001 to 0.5 | 0.01 | `0.075` | normalized | yes |  | How far the shadow reaches above the falling picture's top edge, as a fraction of the frame height. |
| `bounces` | Bounces | `float` | 0 to 10 | 0.5 | `3` | normalized | yes |  | How many times the outgoing picture hits the bottom and rebounds before it is gone; 0 lets it slide out without bouncing. |

## alpha2.transition.directional-scaled

Directional Scaled, in the group Classic, version 1. Compose name: `directional-scaled`.

Pushes like `directional`, starting and stopping gently, while both pictures shrink to `scale` at the midpoint and grow back to full size; the space around shrunken pictures is transparent. With the default `direction` the incoming picture enters from the top and both move down.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[0,1]` | normalized | yes |  | Side the incoming picture enters from, with x to the right and y up; only the sign of each component counts. Positive x brings it in from the right (both pictures move left), negative x from the left; positive y from the top (both move down), negative y from the bottom; both nonzero push diagonally. [0, 0] acts as [0, 1]. |
| `scale` | Scale | `float` | 0.1 to 2 | 0.01 | `0.7` | normalized | yes |  | Size of both pictures at the midpoint, relative to full size: 0.7 shrinks them to 70%, 1 keeps them full size, above 1 enlarges them within their own frames. |

## alpha2.transition.slides

Slides, in the group Classic, version 1. Compose name: `slides`.

Shrinks the outgoing picture into `origin`, an edge, corner or the centre, uncovering the incoming picture behind it; with `slide_in`, the incoming picture grows out of `origin` instead.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `origin` | Origin | `enum` |  |  | `0` | enum | no | `top` (0), `right` (1), `bottom` (2), `left` (3), `top_right` (4), `bottom_right` (5), `bottom_left` (6), `top_left` (7), `center` (8) | Point the picture shrinks into or grows from, as seen on screen: `top`, `right`, `bottom` and `left` are the middles of those edges; `top_right`, `bottom_right`, `bottom_left` and `top_left` are the corners; `center` is the centre of the frame. |
| `slide_in` | Slide In | `bool` |  |  | `false` | bool | no |  | When true the incoming picture grows from `origin` to full size over the still outgoing picture; when false the outgoing picture shrinks into `origin` over the still incoming one. |

## alpha2.transition.fold

Fold, in the group Classic, version 1. Compose name: `fold`.

Squeezes the outgoing picture toward the right edge while the incoming picture stretches in from the left edge, each scaled horizontally to fill its part of the frame.

No parameters.

## alpha2.transition.directional-easing

Directional Easing, in the group Classic, version 1. Compose name: `directional-easing`.

Pushes like `directional`, but starting fast and easing to a stop. With the default `direction` the incoming picture enters from the top and both move down.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[0,1]` | normalized | yes |  | Side the incoming picture enters from, with x to the right and y up; only the sign of each component counts. Positive x brings it in from the right (both pictures move left), negative x from the left; positive y from the top (both move down), negative y from the bottom; both nonzero push diagonally. [0, 0] acts as [0, 1]. |

## alpha2.transition.hsv-fade

HSV Fade, in the group Classic, version 1. Compose name: `hsv-fade`.

Cross-fades in HSV: brightness and alpha mix linearly, while hue and saturation blend across the color wheel, so hues turn the shorter way round and saturation dips between far-apart hues. Colors darker than a tenth of full brightness count as gray.

No parameters.

## alpha2.transition.left-right

Left Right, in the group Classic, version 1. Compose name: `left-right`.

Slides the incoming picture in from the right edge over the outgoing picture, which shrinks toward the centre to about 70% and fades to `back_color`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color the outgoing picture fades into and that fills the space around it as it shrinks; straight sRGB RGBA, its alpha is used. |

## alpha2.transition.top-bottom

Top Bottom, in the group Classic, version 1. Compose name: `top-bottom`.

Slides the incoming picture up from the bottom edge over the outgoing picture, which shrinks toward the centre to about 70% and fades to `back_color`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color the outgoing picture fades into and that fills the space around it as it shrinks; straight sRGB RGBA, its alpha is used. |

## alpha2.transition.multiply-blend

Multiply Blend, in the group Classic, version 1. Compose name: `multiply-blend`.

Fades the outgoing picture into a multiply blend of both pictures (dark where either is dark) at the midpoint, then from that blend into the incoming picture. The product is of sRGB-encoded values and alpha.

No parameters.

## alpha2.transition.rolls

Rolls, in the group Classic, version 1. Compose name: `rolls`.

Rolls the outgoing picture off the frame by turning it 90 degrees about one of its corners, uncovering the incoming picture behind it. The picture keeps its proportions as it turns.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `corner` | Corner | `enum` |  |  | `0` | enum | no | `bottom_right` (0), `bottom_left` (1), `top_left` (2), `top_right` (3) | Corner of the frame the picture turns about, as seen on screen. |
| `rot_down` | Rot Down | `bool` |  |  | `false` | bool | no |  | Which way the far end swings: false swings it upward (counter-clockwise about a left corner, clockwise about a right corner), true swings it downward (the opposite turn). |

## alpha2.transition.split-slide-in-horizontal

Split Slide In Horizontal, in the group Classic, version 1. Compose name: `split-slide-in-horizontal`.

Slides the incoming picture in over the still outgoing picture in two halves: the top half enters from the left and the bottom half from the right.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  | When true the top half enters from the right and the bottom half from the left. |

## alpha2.transition.split-slide-in-vertical

Split Slide In Vertical, in the group Classic, version 1. Compose name: `split-slide-in-vertical`.

Slides the incoming picture in over the still outgoing picture in two halves: the left half enters from the top and the right half from the bottom.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  | When true the left half enters from the bottom and the right half from the top. |

## alpha2.transition.split-slide-out-horizontal

Split Slide Out Horizontal, in the group Classic, version 1. Compose name: `split-slide-out-horizontal`.

Slides the outgoing picture away in two halves, uncovering the still incoming picture: the top half leaves to the left and the bottom half to the right.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  | When true the top half leaves to the right and the bottom half to the left. |

## alpha2.transition.split-slide-out-vertical

Split Slide Out Vertical, in the group Classic, version 1. Compose name: `split-slide-out-vertical`.

Slides the outgoing picture away in two halves, uncovering the still incoming picture: the left half leaves through the top and the right half through the bottom.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  | When true the left half leaves through the bottom and the right half through the top. |

## alpha2.transition.split-slide-in-out-horizontal

Split Slide In Out Horizontal, in the group Classic, version 1. Compose name: `split-slide-in-out-horizontal`.

Pushes in two halves: in the top half both pictures move left, the incoming one entering from the right; in the bottom half both move right, the incoming one entering from the left.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  | When true the top half moves right and the bottom half moves left. |

## alpha2.transition.split-slide-in-out-vertical

Split Slide In Out Vertical, in the group Classic, version 1. Compose name: `split-slide-in-out-vertical`.

Pushes in two halves: in the left half both pictures move up, the incoming one entering from the bottom; in the right half both move down, the incoming one entering from the top.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  | When true the left half moves down and the right half moves up. |

## alpha2.transition.rotate

Rotate, in the group Classic, version 1. Compose name: `rotate`.

Spins both pictures one full turn clockwise about the centre while cross-fading from the outgoing to the incoming one; the corners show wrapped copies of the pictures. The turn is in picture coordinates, so a non-square picture stretches as it turns.

No parameters.

## alpha2.transition.x-axis-translation

X Axis Translation, in the group Classic, version 1. Compose name: `x-axis-translation`.

Slides the outgoing picture off to the right; the area it uncovers on the left cross-fades from the outgoing picture to the incoming one.

No parameters.

## alpha2.transition.cover

Cover, in the group Classic, version 1. Compose name: `cover`.

Slides the incoming picture in over the outgoing picture, which stays still, until it sits in place. Where the incoming picture is transparent the outgoing one shows through.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `enum` |  |  | `0` | enum | no | `left` (0), `right` (1), `up` (2), `down` (3) | Way the incoming picture moves: `left` enters from the right edge and moves left, `right` enters from the left edge, `up` enters from the bottom edge, `down` enters from the top edge. |

## alpha2.transition.uncover

Uncover, in the group Classic, version 1. Compose name: `uncover`.

Slides the outgoing picture off the frame, revealing the incoming picture, which stays still behind it. Where the outgoing picture is transparent the incoming one shows through.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `enum` |  |  | `0` | enum | no | `left` (0), `right` (1), `up` (2), `down` (3) | Way the outgoing picture moves: `left` leaves through the left edge, `right` through the right edge, `up` through the top edge, `down` through the bottom edge. |

## alpha2.transition.wipe-up

Wipe Up, in the group Wipes, version 1. Compose name: `wipe-up`.

Wipes a hard horizontal edge from the bottom of the frame to the top, uncovering the incoming picture below it. Both pictures stay still.

No parameters.

## alpha2.transition.wipe-down

Wipe Down, in the group Wipes, version 1. Compose name: `wipe-down`.

Wipes a hard horizontal edge from the top of the frame to the bottom, uncovering the incoming picture above it. Both pictures stay still.

No parameters.

## alpha2.transition.wipe-left

Wipe Left, in the group Wipes, version 1. Compose name: `wipe-left`.

Wipes a hard vertical edge from the right side of the frame to the left, uncovering the incoming picture to its right. Both pictures stay still.

No parameters.

## alpha2.transition.wipe-right

Wipe Right, in the group Wipes, version 1. Compose name: `wipe-right`.

Wipes a hard vertical edge from the left side of the frame to the right, uncovering the incoming picture to its left. Both pictures stay still.

No parameters.

## alpha2.transition.window-blinds

Window Blinds, in the group Wipes, version 1. Compose name: `window-blinds`.

Crossfades through horizontal blinds: alternate horizontal bands run ahead of the rest, briefly overshooting the incoming picture's colors, and grow more numerous and thinner as the transition runs until they even out over the last fifth.

No parameters.

## alpha2.transition.window-slice

Window Slice, in the group Wipes, version 1. Compose name: `window-slice`.

Opens the frame like vertical blinds from left to right: as a soft front sweeps right, each slice reveals the incoming picture from its right side toward its left. Both pictures stay still.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `count` | Count | `float` | 1 to 100 | 1 | `10` | normalized | yes |  | Number of vertical slices across the width of the frame; a fractional count leaves a partial slice at the right edge. |
| `smoothness` | Smoothness | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Width of the band of half-open slices behind the front, as a fraction of the frame width: 0 turns the transition into a plain left-to-right wipe, 1 has slices opening across the whole frame at once. |

## alpha2.transition.wind

Wind, in the group Wipes, version 1. Compose name: `wind`.

Blows the incoming picture in from the left edge toward the right as a ragged front of horizontal streaks, each pixel row offset at random. The randomness is per output pixel row, so a half-scale preview shows the streaks twice as coarse.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `float` | 0.0001 to 1 | 0.01 | `0.2` | normalized | yes |  | How ragged and soft the front is, as a fraction of the frame width: each row is offset at random by up to this much and blends over the same width; near 0 gives a straight, sharp edge. |
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  | True blows the incoming picture in from the right edge toward the left instead of from the left. |

## alpha2.transition.pinwheel

Pinwheel, in the group Wipes, version 1. Compose name: `pinwheel`.

Reveals the incoming picture in eight pinwheel blades around the centre of the frame that widen while the pinwheel turns; the blades meet and fill the frame at about 79% of the way through.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `speed` | Speed | `float` | 0 to 20 | 0.01 | `2` | normalized | yes |  | How far the pinwheel turns over the transition, in radians (2 is about 115 degrees), clockwise on screen; 0 keeps the blades' starting edges still while they widen counter-clockwise. |

## alpha2.transition.heart

Heart, in the group Wipes, version 1. Compose name: `heart`.

Grows the incoming picture inside an upright heart shape from a point just below the centre of the frame until it covers the whole frame. Both pictures stay still.

No parameters.

## alpha2.transition.horizontal-open

Horizontal Open, in the group Wipes, version 1. Compose name: `horizontal-open`.

Opens a horizontal slit across the middle of the frame that widens up and down with soft edges, showing the incoming picture inside it. Both pictures stay still.

No parameters.

## alpha2.transition.horizontal-close

Horizontal Close, in the group Wipes, version 1. Compose name: `horizontal-close`.

Closes in from the top and bottom edges toward the horizontal centre line with soft edges, the incoming picture covering the outgoing one from both sides. Both pictures stay still.

No parameters.

## alpha2.transition.vertical-open

Vertical Open, in the group Wipes, version 1. Compose name: `vertical-open`.

Opens a vertical slit down the middle of the frame that widens left and right with soft edges, showing the incoming picture inside it. Both pictures stay still.

No parameters.

## alpha2.transition.vertical-close

Vertical Close, in the group Wipes, version 1. Compose name: `vertical-close`.

Closes in from the left and right edges toward the vertical centre line with soft edges, the incoming picture covering the outgoing one from both sides. Both pictures stay still.

No parameters.

## alpha2.transition.screen-melt

Screen Melt, in the group Wipes, version 1. Compose name: `screen-melt`.

Melts the outgoing picture down the screen in vertical columns that slide down at different speeds, uncovering the still incoming picture from the top; every column has left the frame by the end.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `bars` | Bars | `float` | 2 to 200 | 1 | `30` | normalized | yes |  | Number of vertical columns across the width, rounded to a whole number (at least 2). |
| `amplitude` | Amplitude | `float` | 0 to 10 | 0.01 | `2` | normalized | yes |  | How much faster than the slowest columns the others fall: 0 drops every column together as one sliding picture; larger values spread their landing times further apart. |
| `noise` | Noise | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Mix between a smooth wave of column speeds across the frame (0) and a fixed random speed per column (1). |
| `frequency` | Frequency | `float` | 0 to 10 | 0.01 | `0.5` | normalized | yes |  | How quickly the wave of column speeds varies from column to column; 0 makes the wave part the same for every column. |
| `drip_scale` | Drip Scale | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Extra speed for the columns near the middle of the width, none at the left and right edges, so the melt drips first in the middle; 0 turns it off. |

## alpha2.transition.squares-wire

Squares Wire, in the group Wipes, version 1. Compose name: `squares-wire`.

Reveals the incoming picture through a grid of squares, one centred in each cell, that grow until they fill their cells as a front sweeps across the frame. Both pictures stay still.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `squares` | Squares | `vec2` | 1 to 100 | 1 | `[10,10]` | normalized | yes |  | Grid size: x is the number of cells across, y the number of cells down; both are rounded to whole numbers. |
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[1,-0.5]` | normalized | yes |  | Direction the front travels, with x to the right and y UP the screen; only the direction counts, not the length, and [0, 0] uses the default. The default [1, -0.5] sweeps from the top-left corner toward the right and down. |
| `smoothness` | Smoothness | `float` | 0 to 5 | 0.01 | `1.6` | normalized | yes |  | Width of the band of growing squares, relative to the frame's extent along `direction`: 0 pops each square to full size as the front passes, 1.6 has squares growing across more than the whole frame at once. |

## alpha2.transition.static-wipe

Static Wipe, in the group Wipes, version 1. Compose name: `static-wipe`.

Wipes a horizontal edge across the frame with a band of opaque gray TV static around it that is widest at the midpoint. The static is per output pixel and changes every frame, so a half-scale preview shows it twice as coarse.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `up_to_down` | Up To Down | `bool` |  |  | `true` | bool | no |  | True moves the edge from the top of the frame to the bottom; false moves it from the bottom to the top. |
| `max_static_span` | Max Static Span | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | How far the static reaches on each side of the edge at the midpoint, as a fraction of the frame height; it shrinks to nothing at the start and end, and 0 gives a plain wipe. |

## alpha2.transition.zoom-left-wipe

Zoom Left Wipe, in the group Wipes, version 1. Compose name: `zoom-left-wipe`.

Zooms the outgoing picture in to 2x on its centre and back out during the first half, then wipes a hard vertical edge from the right side of the frame to the left, uncovering the incoming picture.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `zoom_quickness` | Zoom Quickness | `float` | 0.01 to 0.5 | 0.01 | `0.5` | normalized | yes |  | Progress by which the zoom in and back out is over: 0.5 spreads it across the whole first half, smaller values make it quicker and then hold the outgoing picture at normal size until the wipe. |

## alpha2.transition.zoom-right-wipe

Zoom Right Wipe, in the group Wipes, version 1. Compose name: `zoom-right-wipe`.

Zooms the outgoing picture in to 2x on its centre and back out during the first half, then wipes a hard vertical edge from the left side of the frame to the right, uncovering the incoming picture.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `zoom_quickness` | Zoom Quickness | `float` | 0.01 to 0.5 | 0.01 | `0.5` | normalized | yes |  | Progress by which the zoom in and back out is over: 0.5 spreads it across the whole first half, smaller values make it quicker and then hold the outgoing picture at normal size until the wipe. |

## alpha2.transition.gradient-wipe

Gradient Wipe, in the group Wipes, version 1. Compose name: `gradient-wipe`.

Switches each pixel from the outgoing to the incoming picture when progress passes its value in a gradient, so the edge takes the chosen shape; shapes keep their proportions on any frame, and both pictures stay still. The `noise` pattern can finish a little before the end.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `pattern` | Pattern | `enum` |  |  | `0` | enum | no | `linear` (0), `radial` (1), `conic` (2), `diamond` (3), `noise` (4) | Shape of the wipe: `linear` crosses the frame with a straight edge along `angle`; `radial` grows a circle from `center`; `conic` sweeps around `center` like a clock hand, counter-clockwise from `angle`; `diamond` grows a diamond from `center`; `noise` switches cloud-like blotches in order of a noise value. |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  | In degrees, counter-clockwise on screen from pointing right. For `linear`, the direction the edge travels (0 moves it from left to right, 90 from bottom to top); for `conic`, the direction from `center` where the sweep starts. Other patterns ignore it. |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Centre of the `radial`, `conic` and `diamond` shapes, as a fraction of the frame width (x, from the left) and height (y, from the top); for `noise` it only shifts the pattern, and `linear` ignores it. |
| `softness` | Softness | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Width of the soft blend between the pictures, as a fraction of the whole wipe: 0 is a hard edge, 1 blends across the entire gradient. |
| `noise_scale` | Noise Scale | `float` | 0.01 to 1 | 0.005 | `0.1` | normalized | yes |  | Size of the `noise` blotches, as a fraction of the frame height; other patterns ignore it. |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  | Whole number picking the `noise` pattern; each value gives a different one, and other patterns ignore it. |
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  | True runs the order backwards: `linear` travels the opposite way, `radial` and `diamond` close in from the edges toward `center`, `conic` sweeps clockwise, and `noise` switches the other blotches first. |

## alpha2.transition.box

Box, in the group Shapes, version 1. Compose name: `box`.

Shrinks the outgoing picture inside a box closing onto `location`, uncovering the incoming picture around it, or with `rect_in` off reveals the incoming picture in a box growing out of `location`. The box keeps the frame's proportions.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `rect_in` | Rect In | `bool` |  |  | `true` | bool | no |  | When true the outgoing picture shrinks inside a box closing onto `location`; when false the incoming picture appears inside a box growing out of `location`. |
| `location` | Location | `enum` |  |  | `0` | enum | no | `center` (0), `left_top` (1), `left_bottom` (2), `right_top` (3), `right_bottom` (4) | Where the box closes to or grows from, as seen on screen: `center` is the centre of the frame; `left_top`, `left_bottom`, `right_top` and `right_bottom` are the corners (`left_top` is the top-left one). |

## alpha2.transition.chessboard

Chessboard, in the group Shapes, version 1. Compose name: `chessboard`.

Switches to the incoming picture square by square on a checkerboard: in the first half every other square wipes over from left to right, starting with the bottom-left square, and in the second half the remaining squares do.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `grid_num` | Grid Num | `float` | 1 to 50 | 1 | `10` | normalized | yes |  | Number of squares across the width and down the height; the squares follow the frame's proportions. |

## alpha2.transition.bow-tie

Bow Tie, in the group Shapes, version 1. Compose name: `bow-tie`.

Closes the incoming picture in from the top and bottom edges as two triangles pointing at each other until their tips meet on the horizontal centre line, then shrinks the two remaining wedges of the outgoing picture into the left and right edges.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `adjust` | Adjust | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Horizontal position where the triangle tips meet, as a fraction of the width from the left edge: 0.5 is the middle. |
| `reversed` | Reversed | `bool` |  |  | `false` | bool | no |  | When true the animation runs backward: the wedges grow out of the left and right edges first, then the triangles retreat into the top and bottom edges, so it starts on the incoming picture and ends on the outgoing one. |

## alpha2.transition.bow-tie-horizontal

Bow Tie Horizontal, in the group Shapes, version 1. Compose name: `bow-tie-horizontal`.

Reveals the incoming picture through two triangles that grow from the middles of the left and right edges, pointing inward, until they meet in the centre and cover the frame.

No parameters.

## alpha2.transition.bow-tie-vertical

Bow Tie Vertical, in the group Shapes, version 1. Compose name: `bow-tie-vertical`.

Reveals the incoming picture through two triangles that grow from the middles of the top and bottom edges, pointing inward, until they meet in the centre and cover the frame.

No parameters.

## alpha2.transition.fragment

Fragment, in the group Shapes, version 1. Compose name: `fragment`.

Breaks the outgoing picture into ten shards of a fixed irregular pattern that fly off up and to the right at different speeds, revealing the incoming picture behind them.

No parameters.

## alpha2.transition.polar-function

Polar Function, in the group Shapes, version 1. Compose name: `polar-function`.

Reveals the incoming picture through a flower-shaped iris growing from the centre: a circle with `segments` gentle lobes. It is measured in picture coordinates, so it stretches on a non-square frame.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `segments` | Segments | `float` | 1 to 20 | 1 | `5` | normalized | yes |  | Number of lobes around the iris, rounded to a whole number; one lobe always points straight up. |

## alpha2.transition.rectangle

Rectangle, in the group Shapes, version 1. Compose name: `rectangle`.

Grows a box of `bg_color` from the centre over the outgoing picture until it fills the frame, then shrinks it back onto the centre to uncover the incoming picture. The box keeps the frame's proportions.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `bg_color` | Bg Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color of the box, straight sRGB RGBA; its alpha is used. |

## alpha2.transition.rectangle-crop

Rectangle Crop, in the group Shapes, version 1. Compose name: `rectangle-crop`.

Crops the outgoing picture with a window shrinking onto the centre, with `bg_color` outside it, then uncovers the incoming picture through a window growing from the centre. The pictures do not move or scale; the window keeps the frame's proportions.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `bg_color` | Bg Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color outside the window, straight sRGB RGBA; its alpha is used. |

## alpha2.transition.star-wipe

Star Wipe, in the group Shapes, version 1. Compose name: `star-wipe`.

Reveals the incoming picture through a five-pointed star growing from `star_center`, edged with a band of `border_color`. The star is measured in picture coordinates, so it stretches on a non-square frame.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `border_thickness` | Border Thickness | `float` | 0 to 0.1 | 0.001 | `0.01` | normalized | yes |  | Width of the border band around the star, as a fraction of the frame; 0 draws no border. |
| `star_rotation` | Star Rotation | `float` | -1 to 1 | 0.01 | `0.75` | normalized | yes |  | Turn of the star, as a fraction of the 72 degrees between two points; positive turns it clockwise. 0 points a tip to the right, 0.75 (the default) points a tip straight up, 0.25 straight down. |
| `border_color` | Border Color | `color` |  |  | `[1,1,1,1]` | color | yes |  | Color of the border band, straight sRGB RGBA; its alpha is used. |
| `star_center` | Star Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Centre of the star, as a fraction of the frame with (0, 0) at the bottom-left corner and y growing upward: [0.5, 0.25] is in the lower half. |

## alpha2.transition.shape-wipe

Shape Wipe, in the group Shapes, version 1. Compose name: `shape-wipe`.

Opens an iris in the chosen `shape` from `center`, showing the incoming picture inside it, until it covers the frame; with `closing`, the outgoing picture shrinks inside the shape onto `center` instead. Shapes keep their proportions on any frame size.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shape` | Shape | `enum` |  |  | `0` | enum | no | `circle` (0), `ellipse` (1), `diamond` (2), `rectangle` (3), `star` (4), `cross` (5) | Iris shape: `circle`; `ellipse`, `diamond` and `rectangle`, whose width-to-height ratio is `aspect`; `star`, five points with one up; `cross`, a plus sign whose arms are a third as thick as they are long. |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Point the shape opens from or closes onto, as a fraction of the frame with (0, 0) at the top-left corner and y growing downward. |
| `aspect` | Aspect | `float` | 0.1 to 10 | 0.01 | `1` | normalized | yes |  | Width-to-height ratio of the `ellipse`, `diamond` and `rectangle` shapes: 1 is round or square, 2 is twice as wide as tall. Other shapes ignore it. |
| `rotation` | Rotation | `float` | -360 to 360 | 1 | `0` | degrees | yes |  | Turn of the shape about `center`, in degrees counter-clockwise on screen. |
| `softness` | Softness | `float` | 0 to 0.5 | 0.01 | `0` | normalized | yes |  | Width of the soft edge, roughly in frame heights: 0 is a sharp edge. |
| `closing` | Closing | `bool` |  |  | `false` | bool | no |  | When true the outgoing picture shrinks inside the shape onto `center`, with the incoming picture around it; when false the incoming picture appears inside a growing shape. |

## alpha2.transition.defocus-blur

Defocus Blur, in the group Zoom & Blur, version 1. Compose name: `defocus-blur`.

Crossfades from the outgoing to the incoming picture while blurring both with a round, lens-like blur that grows to its largest at the midpoint and sharpens again by the end.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `blur_size` | Blur Size | `float` | 0 to 0.2 | 0.01 | `0.02` | normalized | yes |  | Radius of the blur disc at the midpoint, as a fraction of the frame height; 0 gives a plain crossfade. |

## alpha2.transition.dreamy-zoom

Dreamy Zoom, in the group Zoom & Blur, version 1. Compose name: `dreamy-zoom`.

Turns and zooms the outgoing picture into the centre of the frame while it brightens to a white flash at the midpoint, then turns and zooms the incoming picture back out of the flash to rest.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `rotation` | Rotation | `float` | -180 to 180 | 1 | `13.5` | degrees | yes |  | How far each picture turns, in degrees: the outgoing picture turns this far into the midpoint and the incoming one turns the same amount out of it; positive is clockwise on screen. |
| `scale` | Scale | `float` | 0.1 to 5 | 0.01 | `1.2` | normalized | yes |  | Magnification at the midpoint: 1.2 enlarges the pictures 1.2 times about the centre of the frame, 1 keeps their size, below 1 shrinks them with their edge pixels stretched outward around them. |

## alpha2.transition.revolve

Revolve, in the group Zoom & Blur, version 1. Compose name: `revolve`.

Spins and zooms the frame around `center` with a swirl, barrel distortion, motion blur and a darkened border, switching from the outgoing to the incoming picture mid-motion. The motion builds from about 10% of the way through, peaks near 43% and has settled by 72%.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.46,0.52]` | normalized | yes |  | Pivot of the spin and zoom, as a fraction of the frame width (x, from the left) and height (y, from the BOTTOM): the default [0.46, 0.52] is just left of and above the middle. |
| `direction` | Direction | `float` | -1 to 1 | 0.01 | `-1` | normalized | yes |  | Sense and share of the turn: -1 turns clockwise on screen, 1 counter-clockwise, values between scale the turn down, and 0 only zooms. |
| `max_rotation` | Max Rotation | `float` | 0 to 360 | 1 | `111.727` | degrees | yes |  | Turn of the whole frame at the peak of the motion, in degrees; `direction` sets its sense. |
| `swirl` | Swirl | `float` | 0 to 720 | 1 | `163.293` | degrees | yes |  | Extra turn at `center` on top of `max_rotation`, in degrees, fading to none 0.96 frame heights away, which twists the middle into a swirl. |
| `peak_zoom` | Peak Zoom | `float` | 0.1 to 5 | 0.01 | `2.22` | normalized | yes |  | Magnification about `center` at the peak of the motion: 1 does not zoom, below 1 shrinks the picture and stretches its border pixels outward. |
| `barrel` | Barrel | `float` | 0 to 2 | 0.01 | `0.38` | normalized | yes |  | Barrel (fisheye) distortion at the peak of the motion, bulging the middle and squeezing the edges; 0 turns it off. |
| `motion_blur` | Motion Blur | `float` | 0 to 3 | 0.01 | `1` | normalized | yes |  | Length of the motion blur that smears each pixel along its path: 0 is sharp, 3 is three times the default length. |
| `switch_start` | Switch Start | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  | Progress at which the crossfade from the outgoing to the incoming picture begins. When `switch_end` is lower, the lower of the two starts it. |
| `switch_end` | Switch End | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Progress at which the crossfade to the incoming picture is complete; equal to `switch_start` it is a hard cut. |
| `shadow` | Shadow | `float` | 0 to 1 | 0.01 | `0.16` | normalized | yes |  | How much the border of the frame darkens while it moves, strongest at the corners and at the peak of the motion; 0 turns it off, 1 reaches black. |

## alpha2.transition.linear-blur

Linear Blur, in the group Zoom & Blur, version 1. Compose name: `linear-blur`.

Crossfades from the outgoing to the incoming picture while blurring both with a square box blur, equal in every direction, that is strongest at the midpoint.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `intensity` | Intensity | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Blur size at the midpoint: the square blur box is half this fraction of the frame height wide; 0 gives a plain crossfade. |

## alpha2.transition.mosaic-tiles

Mosaic Tiles, in the group Zoom & Blur, version 1. Compose name: `mosaic-tiles`.

Zooms out from the upright outgoing picture onto a wall of tiles, each a copy of the outgoing or incoming picture chosen at random and turned by a random quarter turn, pans across it (three tiles wide at the midpoint) and zooms in on the end tile, which shows the incoming picture upright. When the start tile is also the end tile, it fades from the outgoing to the incoming picture over the middle fifth of the transition.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `end_x` | End X | `float` | -5 to 5 | 1 | `2` | normalized | yes |  | Horizontal position of the tile the camera ends on, in tiles from the starting tile, positive to the right; rounded to a whole number. |
| `end_y` | End Y | `float` | -5 to 5 | 1 | `-1` | normalized | yes |  | Vertical position of the tile the camera ends on, in tiles from the starting tile, positive UP the screen; rounded to a whole number, and the default -1 ends one tile below. |

## alpha2.transition.rotate-scale-fade

Rotate Scale Fade, in the group Zoom & Blur, version 1. Compose name: `rotate-scale-fade`.

Spins the picture around `center` while zooming in to `scale` at the midpoint and back out, crossfading from the outgoing to the incoming picture over the whole transition.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Pivot of the spin and zoom, as a fraction of the frame width (x, from the left) and height (y, from the BOTTOM). |
| `rotations` | Rotations | `float` | -5 to 5 | 0.01 | `1` | normalized | yes |  | Number of full turns over the transition: positive turns clockwise on screen, negative counter-clockwise, 0 does not turn. |
| `scale` | Scale | `float` | 0.1 to 20 | 0.01 | `8` | normalized | yes |  | Magnification at the midpoint: 8 enlarges the picture 8 times about `center`, 1 keeps its size, below 1 shrinks it with `back_color` around it. |
| `back_color` | Back Color | `color` |  |  | `[0.15,0.15,0.15,1]` | color | yes |  | Color shown where the turned picture does not cover the frame, straight sRGB RGBA; the alpha is used, so 0 leaves those areas transparent. |

## alpha2.transition.rotate-scale-vanish

Rotate Scale Vanish, in the group Zoom & Blur, version 1. Compose name: `rotate-scale-vanish`.

Shrinks the outgoing picture to nothing at the centre of the frame while it turns one full turn counter-clockwise, and fades the incoming picture in over the whole transition.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `fade_in_second` | Fade In Second | `bool` |  |  | `true` | bool | no |  | True puts `back_color` around the turning picture; false puts the other picture there. Either way the whole frame also fades evenly to the other picture over the transition. |
| `reverse_effect` | Reverse Effect | `bool` |  |  | `false` | bool | no |  | True runs the effect backwards: the incoming picture grows from a point at the centre while turning, and the outgoing picture fades out. |
| `reverse_rotation` | Reverse Rotation | `bool` |  |  | `false` | bool | no |  | True reverses the turn: the shrinking picture turns clockwise instead of counter-clockwise (with `reverse_effect`, the growing picture turns counter-clockwise instead of clockwise). |
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color around the turning picture when `fade_in_second` is on, straight sRGB RGBA; the alpha is used. |

## alpha2.transition.scale-in

Scale In, in the group Zoom & Blur, version 1. Compose name: `scale-in`.

Crossfades to the incoming picture while it zooms out from a close-up of its centre to its normal size; the outgoing picture stays still.

No parameters.

## alpha2.transition.simple-zoom-out

Simple Zoom Out, in the group Zoom & Blur, version 1. Compose name: `simple-zoom-out`.

Zooms the incoming picture out from its centre point to its normal size over the end of the transition, over the still outgoing picture.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `zoom_quickness` | Zoom Quickness | `float` | 0.2 to 1 | 0.01 | `0.8` | normalized | yes |  | Share of the transition, at its end, over which the incoming picture zooms out: 0.2 is only the last fifth, 1 the whole transition, so larger values give a slower zoom. |
| `fade` | Fade | `bool` |  |  | `true` | bool | no |  | True crossfades from the outgoing picture during the zoom; false cuts to the incoming picture as the zoom begins. |

## alpha2.transition.zoom-in-circles

Zoom In Circles, in the group Zoom & Blur, version 1. Compose name: `zoom-in-circles`.

Splits the outgoing picture into a centre disc and concentric rings around the centre of the frame, each ring zoomed in a little more than the one inside it; over the last fifth the rings rush outward and the disc, crossfaded to the incoming picture, fills the frame.

No parameters.

## alpha2.transition.zoom-in-out

Zoom In Out, in the group Zoom & Blur, version 1. Compose name: `zoom-in-out`.

Zooms deep into the centre of the outgoing picture, crossfades around the midpoint to the incoming picture zoomed in just as far, and zooms back out to it.

No parameters.

## alpha2.transition.zoom-blur

Zoom Blur, in the group Zoom & Blur, version 1. Compose name: `zoom-blur`.

Blurs both pictures in streaks toward `center`, most at the midpoint, and switches from the outgoing to the incoming picture with a soft crossfade around the middle of the transition.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Point the blur streaks toward, as a fraction of the frame width (x, from the left) and height (y, from the top). |
| `strength` | Strength | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  | Length of the streaks at the midpoint, as a fraction of each pixel's distance to `center`: 0 is sharp, 1 streaks all the way to it. |

## alpha2.transition.whip-pan

Whip Pan, in the group Zoom & Blur, version 1. Compose name: `whip-pan`.

Pushes the outgoing picture off the frame with the incoming one following right behind it, both blurred along the motion, most at the midpoint, like a fast camera pan.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `enum` |  |  | `0` | enum | no | `left` (0), `right` (1), `up` (2), `down` (3) | Way the pictures move on screen: `left` pushes them left with the incoming picture entering from the right edge, `right` the reverse, `up` pushes them up with the incoming picture entering from the bottom, `down` the reverse. |
| `blur` | Blur | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Length of the motion blur at the midpoint, as a fraction of the frame width (`left`, `right`) or height (`up`, `down`): 1 smears over half the frame, 0 keeps the pictures sharp. |
