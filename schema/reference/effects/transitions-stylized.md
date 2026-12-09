# Stylized transitions

The built-in transitions of the groups Stylized, 3D, Glitch, with their parameters.

In a compose spec a transition is a [`Transition`](../compose/containers.md#transition) with `type` set to the compose name each entry gives and its parameters under `params`.

A host may also register its own transitions as WGSL (runtime effects), which a document names the same way, by `id` and `version`. Their body reads its parameters as `params.<name>` and may call `time()` (seconds) and `time_ticks()` (exact ticks) of the time its parameters are sampled at, `resolution()`, `ratio()`, `render_scale()` and, in a transition, `progress()`, `from_color(uv)` and `to_color(uv)`; parameter types are `float`, `vec2`, `vec4`, `color`, `enum` and `bool`. The repository's `docs/runtime-effects.md` states the whole contract, with an example that moves by `time()`.

Generated from `schema/effects.v1.json`; see [the set's README](../README.md).

## alpha2.transition.color-phase

Color Phase, in the group Stylized, version 1. Compose name: `color-phase`.

Cross-fades red, green, blue and alpha each on its own schedule, so the frame passes through color-shifted mixes of the outgoing and incoming pictures. Works on sRGB-encoded values.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `from_step` | From Step | `vec4` | 0 to 1 | 0.01 | `[0,0.2,0.4,0]` | normalized | yes |  | Progress at which each channel starts moving from the outgoing to the incoming picture, as [red, green, blue, alpha], each from 0 to 1. |
| `to_step` | To Step | `vec4` | 0 to 1 | 0.01 | `[0.6,0.8,1,1]` | normalized | yes |  | Progress at which each channel has fully reached the incoming picture, as [red, green, blue, alpha]; a channel whose `from_step` equals it switches at once. |

## alpha2.transition.fade-color

Fade Color, in the group Stylized, version 1. Compose name: `fade-color`.

Fades the outgoing picture to a solid color, then fades from the color to the incoming picture.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color the transition passes through, as straight sRGB; its alpha is used, so a transparent color fades through transparency. |
| `color_phase` | Color Phase | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  | How long the color holds: the outgoing picture has fully faded to it by progress 1 - `color_phase` and the incoming picture starts to appear at progress `color_phase`. 0 gives a soft dip, values above 0.5 show the plain color around the midpoint, 1 shows only the color. |

## alpha2.transition.fade-grayscale

Fade Grayscale, in the group Stylized, version 1. Compose name: `fade-grayscale`.

Drains the color from the outgoing picture, cross-fades in grayscale to the incoming picture and brings its color back. Gray is the Rec. 709 weighted sum of the sRGB-encoded channels; alpha follows the pictures.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `intensity` | Intensity | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  | How long the pictures stay gray: the outgoing picture is fully gray by progress 1 - `intensity` and the incoming picture starts regaining color at progress `intensity`. 0 drains and restores color gradually over the whole transition, 1 keeps both gray throughout. |

## alpha2.transition.morph

Morph, in the group Stylized, version 1. Compose name: `morph`.

Cross-fades while pushing each pixel along an offset taken from the colors of both pictures at that point, so the outgoing picture flows apart and the incoming one flows into place along its own color structure.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `strength` | Strength | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Length of the color-driven push as a fraction of the frame; 0 is a plain cross-fade. |

## alpha2.transition.ripple

Ripple, in the group Stylized, version 1. Compose name: `ripple`.

Ripples the outgoing picture in rings around the frame centre, growing with progress, while the incoming picture fades in from progress 0.2. Distances are in frame fractions, so the rings are ovals on non-square frames.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 200 | 1 | `100` | normalized | yes |  | Ring density: wave phase in radians per unit of distance from the centre (in frame fractions), reached at full progress; higher values give more, tighter rings, 0 gives an even push outward with no rings. |
| `speed` | Speed | `float` | 0 to 100 | 1 | `50` | normalized | yes |  | Phase shift of the rings at full progress, in radians; as the transition runs the rings gather toward the distance `speed` / `amplitude` from the centre (in frame fractions). |

## alpha2.transition.squeeze

Squeeze, in the group Stylized, version 1. Compose name: `squeeze`.

Squeezes the outgoing picture vertically into the horizontal centre line, with red and blue fringes, revealing the still incoming picture above and below it.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color_separation` | Color Separation | `float` | 0 to 0.5 | 0.01 | `0.04` | normalized | yes |  | Vertical split of the outgoing picture's red and blue channels, as a fraction of its squeezed height times progress: red shifts up, blue down; 0 keeps the colors together. |

## alpha2.transition.simple-zoom

Simple Zoom, in the group Stylized, version 1. Compose name: `simple-zoom`.

Zooms the outgoing picture into the frame centre until it is lost, while cross-fading to the still incoming picture.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `zoom_quickness` | Zoom Quickness | `float` | 0.2 to 1 | 0.01 | `0.8` | normalized | yes |  | Progress at which the outgoing picture is fully zoomed in; the cross-fade to the incoming picture starts 0.2 earlier and ends at progress 1, so lower values zoom and switch sooner. |

## alpha2.transition.circle-crop

Circle Crop, in the group Stylized, version 1. Compose name: `circle-crop`.

Shrinks a circle of the outgoing picture to nothing at the frame centre over `back_color`, then grows a circle of the incoming picture from the centre until it fills the frame. The circle stays round on any frame shape.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color shown around the circle, as straight sRGB; its alpha is used, so a transparent color leaves the outside transparent. |

## alpha2.transition.colour-distance

Colour Distance, in the group Stylized, version 1. Compose name: `colour-distance`.

Switches each pixel to the incoming picture once progress passes the color difference between the two pictures there, so similar areas change first, while an overall fade finishes the change. The difference is measured on straight sRGB-encoded RGB.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `power` | Power | `float` | 0 to 20 | 0.01 | `5` | normalized | yes |  | Exponent of the overall fade to the incoming picture: 1 is linear, higher values hold the fade back so the per-pixel switching shows longer, 0 shows the incoming picture at once. |

## alpha2.transition.polka-dots-curtain

Polka Dots Curtain, in the group Stylized, version 1. Compose name: `polka-dots-curtain`.

Reveals the incoming picture through a grid of growing dots over the outgoing picture; dots near `center` grow first and fastest.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `dots` | Dots | `float` | 1 to 100 | 1 | `20` | normalized | yes |  | Number of dot cells across the frame width and, separately, down its height; the dots stretch to ovals on non-square frames. |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0,0]` | normalized | yes |  | Point the dots grow fastest around, as [x, y] fractions of the frame, from (0, 0) at the bottom-left corner to (1, 1) at the top-right. |

## alpha2.transition.directional-warp

Directional Warp, in the group Stylized, version 1. Compose name: `directional-warp`.

Wipes the incoming picture over the outgoing one with a straight soft edge; both pictures are pulled toward the frame centre inside the edge band.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `smoothness` | Smoothness | `float` | 0.0001 to 1 | 0.01 | `0.1` | normalized | yes |  | Width of the soft, warped band at the moving edge, as a fraction of the sweep (the frame width for a horizontal `direction`); higher values give a wider, softer edge. |
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[-1,1]` | normalized | yes |  | Direction the edge travels, as [x, y] with x positive to the right and y positive up; the incoming picture enters from the opposite side. The default [-1, 1] sweeps from the bottom-right corner to the top-left; [0, 0] falls back to it. |

## alpha2.transition.block-dissolve

Block Dissolve, in the group Stylized, version 1. Compose name: `block-dissolve`.

Switches the frame from the outgoing to the incoming picture block by block, each block at its own random moment. The random order is fixed.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `block_size` | Block Size | `float` | 0.002 to 0.5 | 0.001 | `0.02` | normalized | yes |  | Block width as a fraction of the frame width and block height as the same fraction of its height, so blocks follow the frame's aspect ratio; the grid starts at the bottom-left corner. |

## alpha2.transition.random-squares

Random Squares, in the group Stylized, version 1. Compose name: `random-squares`.

Switches the frame from the outgoing to the incoming picture cell by cell, each cell at its own random moment. The random order is fixed.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `vec2` | 1 to 100 | 1 | `[10,10]` | normalized | yes |  | Number of cells as [columns, rows]; fractions are dropped. The cells divide the frame exactly, so they are square only when columns / rows matches the frame's aspect ratio. |
| `smoothness` | Smoothness | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | How gradually each cell fades: each takes `smoothness` / (1 + `smoothness`) of the transition to change; 0 switches each cell at once. |

## alpha2.transition.burn-noise

Burn Noise, in the group Stylized, version 1. Compose name: `burn-noise`.

Burns the outgoing picture away in cloudy patches of fixed fractal noise, revealing the incoming picture, with a glowing edge along the burn front.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `burn_color` | Burn Color | `color` |  |  | `[1,0.5,0,1]` | color | yes |  | Color of the glow along the burn front, added as light, as straight sRGB; its alpha scales the glow, which also shows over transparent areas. |

## alpha2.transition.perlin

Perlin, in the group Stylized, version 1. Compose name: `perlin`.

Dissolves the outgoing picture into the incoming one in smooth random patches of value noise.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `scale` | Scale | `float` | 0.5 to 50 | 0.01 | `4` | normalized | yes |  | Number of noise cells across the frame width and, separately, down its height; higher values give smaller patches. |
| `smoothness` | Smoothness | `float` | 0 to 0.5 | 0.01 | `0.01` | normalized | yes |  | Softness of the patch edges, in noise value (0 to 1); 0 gives a hard edge. |
| `seed` | Seed | `float` | 0 to 100 | 1 | `12.9898` | normalized | yes |  | Picks the noise pattern: any change gives an unrelated pattern, and the same value repeats it. |

## alpha2.transition.film-burn

Film Burn, in the group Stylized, version 1. Compose name: `film-burn`.

Cuts through a film burn: warm, flickering light flares wander over the frame and peak at the midpoint while the pictures blur and zoom slightly, and the switch to the incoming picture happens quickly around the midpoint. The light also shows over transparent areas.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `seed` | Seed | `float` | 0 to 100 | 1 | `2.31` | normalized | yes |  | Picks the flare pattern: any change gives an unrelated pattern, and the same value repeats it. |

## alpha2.transition.overexposure

Overexposure, in the group Stylized, version 1. Compose name: `overexposure`.

Cross-fades through a bright flash: both pictures are brightened by an amount that peaks at the midpoint and clips to white.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `strength` | Strength | `float` | 0 to 2 | 0.01 | `0.6` | normalized | yes |  | Height of the flash, added to both pictures' weights at the midpoint; 0 is a plain cross-fade, 2 blows most of the frame out to white. |

## alpha2.transition.advanced-mosaic

Advanced Mosaic, in the group Stylized, version 1. Compose name: `advanced-mosaic`.

Pixelates the pictures into blocks, centred on the frame centre, that grow to `pixel_size` at the midpoint and shrink back, while cross-fading from the outgoing to the incoming picture. Even at the start and end the frame keeps a 200 x 200 block grid.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `pixel_size` | Pixel Size | `float` | 1 to 200 | 1 | `50` | normalized | yes |  | Block size at the midpoint, in steps of 0.5 percent of the frame width (for block width) and height (for block height): 50 gives blocks a quarter of the frame, 200 one block filling it, 1 keeps the finest 200 x 200 grid. |

## alpha2.transition.burn

Burn, in the group Stylized, version 1. Compose name: `burn`.

Cross-fades while adding a colored light that builds up on the outgoing picture and fades off the incoming one, brightest at the midpoint. The light falls only where the pictures are opaque and clips to white.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[0.9,0.4,0.2,1]` | color | yes |  | Color of the light, as straight sRGB; its alpha scales the light's strength. |

## alpha2.transition.crosshatch

Crosshatch, in the group Stylized, version 1. Compose name: `crosshatch`.

Reveals the incoming picture in random one-pixel horizontal and vertical lines that spread outward from `center`. The lines are per output pixel, so a half-scale preview shows them twice as coarse.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Point the hatching spreads out from, as [x, y] fractions of the frame, from (0, 0) at the bottom-left corner to (1, 1) at the top-right. |
| `threshold` | Threshold | `float` | 0.1 to 10 | 0.01 | `3` | normalized | yes |  | Divides the distance from `center` in each pixel's delay: higher values make the spread from the centre less pronounced; low values delay far pixels until the closing fade. |
| `fade_edge` | Fade Edge | `float` | 0 to 0.5 | 0.01 | `0.1` | normalized | yes |  | Progress span over which the hatching fades in at the start and the incoming picture fills in at the end; 0 makes both abrupt. |

## alpha2.transition.butterfly-wave-scrawler

Butterfly Wave Scrawler, in the group Stylized, version 1. Compose name: `butterfly-wave-scrawler`.

Cross-fades while shifting both pictures diagonally (up-right or down-left) by vertical wave bands that vary across the frame: the outgoing picture scrawls apart with color fringes and the incoming one settles into place.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 3 | 0.01 | `1` | normalized | yes |  | How far the wave pattern sweeps and stretches during the transition, in radians of a sine of progress; 0 makes the shift uniform. |
| `waves` | Waves | `float` | 0 to 100 | 1 | `30` | normalized | yes |  | Number of wave bands across the frame: multiplies the wave angle; 0 makes the shift uniform. |
| `color_separation` | Color Separation | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  | Spread of the outgoing picture's red and blue copies: red moves 1 - `color_separation` and blue 1 + `color_separation` times as far as green; 0 keeps the colors together. |

## alpha2.transition.crazy-parametric-fun

Crazy Parametric Fun, in the group Stylized, version 1. Compose name: `crazy-parametric-fun`.

Distorts the outgoing picture with a wild ripple out from the frame centre whose horizontal and vertical frequencies follow a hypocycloid curve, while the incoming picture fades in from progress 0.2.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `a` | A | `float` | 0.1 to 10 | 0.01 | `4` | normalized | yes |  | Outer radius of the hypocycloid curve whose point sets the horizontal and vertical ripple frequencies; changes the pattern together with `b`. |
| `b` | B | `float` | 0.1 to 10 | 0.01 | `1` | normalized | yes |  | Rolling radius of the hypocycloid curve; with `a`, sets the ripple frequencies (the second term turns `a` / `b` - 1 times as fast). |
| `amplitude` | Amplitude | `float` | 0 to 500 | 1 | `120` | normalized | yes |  | Ripple frequency scale, multiplying the curve's values and the distance from the centre; 0 leaves the outgoing picture undistorted. |
| `smoothness` | Smoothness | `float` | 0.01 to 1 | 0.01 | `0.1` | normalized | yes |  | Divides the push: lower values throw pixels much farther (0.01 ten times as far as 0.1), higher values calm the distortion. |

## alpha2.transition.edge

Edge, in the group Stylized, version 1. Compose name: `edge`.

Turns the outgoing picture into glowing outlines over black in the first half, then grows the incoming picture out of its own outlines in the second half. The outlines carry each picture's colors and also trace alpha borders.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `edge_thickness` | Edge Thickness | `float` | 0 to 0.01 | 0.0001 | `0.001` | normalized | yes |  | Spacing of the edge-detection samples as a fraction of the frame width and height; larger values give thicker, softer outlines, 0 gives none (black). |
| `edge_brightness` | Edge Brightness | `float` | 0 to 20 | 0.01 | `8` | normalized | yes |  | Gain on the edge strength before it tints the picture's color; 0 gives black, higher values brighter outlines, up to the picture's own color. |

## alpha2.transition.fly-eye

Fly Eye, in the group Stylized, version 1. Compose name: `fly-eye`.

Cross-fades through a grid of lens-like cells, like an insect's compound eye: the outgoing picture breaks up into the cells with color fringes while the incoming one settles out of them.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `float` | 0 to 0.5 | 0.01 | `0.04` | normalized | yes |  | Strength of the lens displacement as a fraction of the frame; 0 is a plain cross-fade. |
| `zoom` | Zoom | `float` | 0 to 200 | 1 | `50` | normalized | yes |  | Lens frequency in radians per frame width and height: about `zoom` / 6.28 lenses across; higher values give smaller lenses. |
| `color_separation` | Color Separation | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  | Spread of the outgoing picture's red and blue copies: red moves 1 - `color_separation` and blue 1 + `color_separation` times as far as green; 0 keeps the colors together. |

## alpha2.transition.hexagonalize

Hexagonalize, in the group Stylized, version 1. Compose name: `hexagonalize`.

Breaks the pictures into flat-colored regular hexagons that grow to their largest at the midpoint and shrink back, while cross-fading from the outgoing to the incoming picture.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `steps` | Steps | `float` | 0 to 200 | 1 | `50` | normalized | yes |  | Number of size steps from no hexagons to the largest, so the hexagons grow in jumps; 0 grows them smoothly. |
| `horizontal_hexagons` | Horizontal Hexagons | `float` | 1 to 100 | 1 | `20` | normalized | yes |  | Number of hexagons across the frame width at the midpoint, when they are largest. |

## alpha2.transition.kaleidoscope

Kaleidoscope, in the group Stylized, version 1. Compose name: `kaleidoscope`.

Folds the pictures into a turning kaleidoscope pattern that is strongest at the midpoint, while cross-fading from the outgoing to the incoming picture.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `speed` | Speed | `float` | 0 to 10 | 0.01 | `1` | normalized | yes |  | How far the folds rotate over the transition, in radians at the end; 0 keeps the pattern still. |
| `angle` | Angle | `float` | -6.2831855 to 6.2831855 | 0.01 | `1` | normalized | yes |  | Extra rotation added at each of the seven folds, in radians (-2 pi to 2 pi); changes the shape of the pattern. |
| `power` | Power | `float` | 0.1 to 10 | 0.01 | `1.5` | normalized | yes |  | Exponent on progress for the rotation: above 1 starts slowly and speeds up, below 1 starts fast and slows down. |

## alpha2.transition.luma-burn

Luma Burn, in the group Stylized, version 1. Compose name: `luma-burn`.

Burns the outgoing picture away from its darkest to its brightest parts: each pixel switches to the incoming picture at a progress set by its brightness (black at the midpoint, white at the end), glowing through the burn colors just before. Nothing changes before progress 0.5 - `line_width`; brightness is the Rec. 601 weighted sum of the sRGB-encoded channels.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `line_width` | Line Width | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Progress span before each pixel's switch over which it heats from `spread_color` to `hot_color`; 0 switches without a burning edge. |
| `spread_color` | Spread Color | `color` |  |  | `[1,0,0,1]` | color | yes |  | Color at the cooler, outer side of the burning edge, as straight sRGB; alpha is not used. |
| `hot_color` | Hot Color | `color` |  |  | `[0.9,0.9,0.2,1]` | color | yes |  | Color right at the burn front, just before a pixel turns into the incoming picture, as straight sRGB; alpha is not used. |
| `power` | Power | `float` | 0.1 to 10 | 0.01 | `5` | normalized | yes |  | Exponent applied to the burn colors' channels: above 1 darkens and saturates them, below 1 brightens them. |
| `intensity` | Intensity | `float` | 0 to 5 | 0.01 | `1` | normalized | yes |  | Multiplier on the burn colors after `power`, clipped to 1; 0 makes the edge black. |

## alpha2.transition.luminance-melt

Luminance Melt, in the group Stylized, version 1. Compose name: `luminance-melt`.

Melts the outgoing picture away in ragged vertical streaks spreading from a right-hand corner: pixels on the chosen side of a luminance threshold switch to the incoming picture as the melt reaches them, the rest fade over late. Luminance is the Rec. 601 weighted sum of the sRGB-encoded channels. The streaks are per output pixel column, so a half-scale preview shows them twice as coarse.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `enum` |  |  | `1` | enum | no | `up` (0), `down` (1) | `up` starts the melt at the bottom-right corner and spreads it up and to the left; `down` starts it at the top-right corner and spreads it down and to the left. |
| `l_threshold` | L Threshold | `float` | 0 to 1 | 0.01 | `0.8` | normalized | yes |  | Luminance, from 0 to 1, that decides which pixels of the outgoing picture melt: by default those darker than it. |
| `above` | Above | `bool` |  |  | `false` | bool | no |  | When true, pixels brighter than `l_threshold` melt instead of darker ones. |

## alpha2.transition.power-kaleido

Power Kaleido, in the group Stylized, version 1. Compose name: `power-kaleido`.

Turns the pictures into a rotating three-mirror kaleidoscope that is strongest at the midpoint, while cross-fading from the outgoing to the incoming picture with an eased curve.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `scale` | Scale | `float` | 0.1 to 10 | 0.01 | `2` | normalized | yes |  | Size of the mirror triangle: its mirrors sit `scale` / (10 x `z`) frame heights from the centre; higher values give larger mirrored pieces. |
| `z` | Z | `float` | 0.1 to 10 | 0.01 | `1.5` | normalized | yes |  | Zooms out of the pattern: multiplies the coordinates before mirroring, so higher values show smaller, more repeated pieces. |
| `speed` | Speed | `float` | 0 to 20 | 0.01 | `5` | normalized | yes |  | How far the mirror triangle turns counter-clockwise over the transition, in radians; 0 keeps it still. |

## alpha2.transition.random-noise

Random Noise, in the group Stylized, version 1. Compose name: `random-noise`.

Switches each pixel from the outgoing to the incoming picture at its own random moment, like a dissolve through static. The noise is per output pixel, so a half-scale preview shows it twice as coarse.

No parameters.

## alpha2.transition.swirl

Swirl, in the group Stylized, version 1. Compose name: `swirl`.

Twists the pictures clockwise around the frame centre, most strongly near the centre (up to four turns at the midpoint), then unwinds them, while cross-fading from the outgoing to the incoming picture.

No parameters.

## alpha2.transition.undulating-burn-out

Undulating Burn Out, in the group Stylized, version 1. Compose name: `undulating-burn-out`.

Burns a hole with a wavy rim outward from `center`: the incoming picture shows inside, edged by a thin contrasting fringe and a band of `color`, with the outgoing picture outside. Distances are in frame fractions, so the hole is an oval on non-square frames.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `smoothness` | Smoothness | `float` | 0 to 0.5 | 0.01 | `0.03` | normalized | yes |  | Softness of the blend into the incoming picture just inside the rim; 0 gives a hard rim. |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Centre of the hole, as [x, y] fractions of the frame, from (0, 0) at the bottom-left corner to (1, 1) at the top-right. |
| `color` | Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color of the band along the rim, laid at 75 percent over the outgoing picture, as straight sRGB; its alpha is used. |

## alpha2.transition.water-drop

Water Drop, in the group Stylized, version 1. Compose name: `water-drop`.

Drops water on the outgoing picture: a circle growing from the frame centre ripples the outgoing picture inside it, while the whole frame cross-fades to the incoming picture. Distances are in frame fractions, so the drop is an oval on non-square frames.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 100 | 1 | `30` | normalized | yes |  | Ring density inside the drop: wave phase in radians per unit of distance from the centre (in frame fractions); 0 gives no rings. |
| `speed` | Speed | `float` | 0 to 100 | 1 | `30` | normalized | yes |  | How fast the rings move outward, in radians of phase over the transition; 0 holds them still. |

## alpha2.transition.cube

Cube, in the group 3D, version 1. Compose name: `cube`.

Turns the pictures as two faces of a cube: the outgoing face swings away to the right while the incoming one comes round from the left, the cube pulling back mid-way over a floor that reflects it.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `persp` | Persp | `float` | 0 to 1 | 0.01 | `0.7` | normalized | yes |  | How little the far edge of each face shrinks: 0 is the strongest perspective, with the far edge narrowing to a point, and 1 keeps both edges at full height. |
| `unzoom` | Unzoom | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  | How far the cube pulls back mid-way, uncovering the floor: 0 keeps it filling the frame, 1 shows it at half size at the midpoint. |
| `reflection` | Reflection | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  | Opacity of the cube's mirror image on the floor where it meets the cube; it fades out further down, and 0 hides it. |
| `floating` | Floating | `float` | 0 to 100 | 1 | `3` | normalized | yes |  | Gap between the cube and its reflection, in about hundredths of the cube's height, so the cube seems to hover above the floor. |
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color of the floor around the cube, straight sRGB RGBA; the alpha is used, so 0 leaves the floor transparent. |

## alpha2.transition.doorway

Doorway, in the group 3D, version 1. Compose name: `doorway`.

Opens the outgoing picture like a pair of doors: its left half swings out to the left and its right half to the right, while the incoming picture comes forward from the distance through the opening, above a reflecting floor.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reflection` | Reflection | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  | Opacity of the incoming picture's mirror image on the floor below it, where it meets the picture; it fades out further down, and 0 hides it. |
| `perspective` | Perspective | `float` | 0 to 2 | 0.01 | `0.4` | normalized | yes |  | How much the doors' inner edges grow taller as they swing toward the viewer; 0 slides the two halves apart flat. |
| `depth` | Depth | `float` | 1 to 10 | 0.01 | `3` | normalized | yes |  | How far away the incoming picture starts: it begins at 1/`depth` of full size and grows to fill the frame; 1 keeps it at full size. |
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color of the floor around the incoming picture, straight sRGB RGBA; the alpha is used, so 0 leaves the floor transparent. |

## alpha2.transition.swap

Swap, in the group 3D, version 1. Compose name: `swap`.

Swaps the pictures like two cards: the outgoing card recedes against the left edge with its right side turned away, while the incoming card comes forward against the right edge. The outgoing card is in front for the first half, the incoming one after, both above a reflecting floor.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reflection` | Reflection | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  | Opacity of the cards' mirror images on the floor below them, where they meet the cards; they fade out further down, and 0 hides them. |
| `perspective` | Perspective | `float` | 0 to 0.3 | 0.01 | `0.2` | normalized | yes |  | How far the cards turn as they move: the card narrows and its far side shortens; 0 moves them flat. |
| `depth` | Depth | `float` | 1 to 3 | 0.01 | `3` | normalized | yes |  | How far back the cards go: at its farthest a card is about 1/`depth` of full size; 1 keeps them at full size. |
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color of the floor around the cards, straight sRGB RGBA; the alpha is used, so 0 leaves the floor transparent. |

## alpha2.transition.grid-flip

Grid Flip, in the group 3D, version 1. Compose name: `grid-flip`.

Splits the outgoing picture into a grid of tiles that each turn over about their vertical centre line, at random moments, to show the incoming picture. The tile order is fixed.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `vec2` | 1 to 20 | 1 | `[4,4]` | normalized | yes |  | Number of tiles: x is the columns across the frame, y the rows down it; whole numbers. |
| `pause` | Pause | `float` | 0.01 to 0.45 | 0.01 | `0.1` | normalized | yes |  | Fraction of the transition at each end spent fading the lines between the tiles in over the outgoing picture and out over the incoming one; the tiles turn in between. |
| `divider_width` | Divider Width | `float` | 0 to 0.5 | 0.01 | `0.05` | normalized | yes |  | Width of the lines between the tiles, on each side of a tile border, as a fraction of the tile's smaller side; 0 hides them. |
| `bg_color` | Bg Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color of the lines between the tiles and of the gap beside a turning tile, straight sRGB RGBA; the alpha is used. |
| `randomness` | Randomness | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Delay added to every tile's turn: each tile finishes at a random point between `randomness` and 1 + `randomness` of the turning phase, so above 0 some tiles are still mid-turn when it ends and snap flat. |

## alpha2.transition.tiles-wave

Tiles Wave, in the group 3D, version 1. Compose name: `tiles-wave`.

Turns the picture over one tile at a time, column by column from the left and from the bottom to the top within each column; each tile changes from the outgoing to the incoming picture as it turns.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `tile_count` | Tile Count | `vec2` | 1 to 50 | 1 | `[8,8]` | normalized | yes |  | Number of tiles: x is the columns across the frame, y the rows down it; whole numbers. |
| `flip_x` | Flip X | `bool` |  |  | `true` | bool | no |  | True turns each tile about its vertical centre line, so it narrows to a sliver and widens again. |
| `flip_y` | Flip Y | `bool` |  |  | `false` | bool | no |  | True turns each tile about its horizontal centre line, so it flattens to a sliver and grows again; with both off the tiles switch without turning. |

## alpha2.transition.book-flip

Book Flip, in the group 3D, version 1. Compose name: `book-flip`.

Turns the right half of the outgoing picture over like a book page, hinged on the vertical centre line: it folds over to the left, uncovering the right half of the incoming picture, and lands as the incoming picture's left half. The turning page is shaded.

No parameters.

## alpha2.transition.simple-flip

Simple Flip, in the group 3D, version 1. Compose name: `simple-flip`.

Turns the picture like a card about its vertical centre line: the outgoing picture narrows to a line at the midpoint and the incoming one widens from it, without perspective.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color beside the turning card, straight sRGB RGBA; the alpha is used, so 0 leaves it transparent. |

## alpha2.transition.page-peel

Page Peel, in the group 3D, version 1. Compose name: `page-peel`.

Peels the outgoing picture back like a sheet of paper: it curls over a cylinder that sweeps across the frame and lies face down over the part still flat, uncovering the incoming picture behind the fold.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `angle` | Angle | `float` | -360 to 360 | 1 | `135` | degrees | yes |  | Direction the peel travels, in degrees counter-clockwise from rightward on screen: 0 peels from the left edge to the right, 90 from the bottom edge upward, 135 from the bottom-right corner toward the top-left. |
| `radius` | Radius | `float` | 0.01 to 0.5 | 0.005 | `0.1` | normalized | yes |  | Radius of the curl, as a fraction of the frame height: larger values roll the sheet over a fatter cylinder. |
| `back_shade` | Back Shade | `float` | 0 to 1 | 0.01 | `0.6` | normalized | yes |  | How far the back of the turned-over sheet is washed toward white: 0 shows the picture's mirror image, 1 makes the back plain white. |

## alpha2.transition.strip-datamosh-glitch

Strip Datamosh Glitch, in the group Glitch, version 1. Compose name: `strip-datamosh-glitch`.

Cross-fades the pictures through datamosh damage that peaks mid-way: horizontal bands tear sideways and switch at their own moments, vertical slits drag, color channels split, with noise, scanlines and flashes. The pattern changes 30 times over the transition, whatever its length.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `strength` | Strength | `float` | 0 to 2 | 0.01 | `1` | normalized | yes |  | Scales all the damage (tears, drags, channel split, smears, noise, scanlines and flashes); 0 leaves a plain cross-fade. |
| `horizontal_bars` | Horizontal Bars | `float` | 1 to 200 | 1 | `42` | normalized | yes |  | Density of the torn horizontal bands, in rows per frame height; wider bands come at about 0.4 x and hairlines at about 3.4 x this density. |
| `vertical_slits` | Vertical Slits | `float` | 1 to 100 | 1 | `18` | normalized | yes |  | Density of the vertical slits that drag the picture up or down, in columns per frame width. |
| `tear` | Tear | `float` | 0 to 1 | 0.01 | `0.18` | normalized | yes |  | Largest sideways shift of a torn band, as a fraction of the frame width; the outgoing and incoming pictures tear in opposite directions. |
| `chroma` | Chroma | `float` | 0 to 0.2 | 0.01 | `0.032` | normalized | yes |  | Sideways distance between the red and blue channels, as a fraction of the frame width; it grows inside the torn bands, and 0 keeps the channels aligned. |
| `residue` | Residue | `float` | 0 to 1 | 0.01 | `0.62` | normalized | yes |  | How much the torn bands show smeared, shifted slices of both pictures instead of the cross-fade; 0 turns the smears off. |
| `noise_amount` | Noise Amount | `float` | 0 to 1 | 0.01 | `0.16` | normalized | yes |  | Strength of the blocky noise grain, on square cells 1/210 of the frame height; 0 turns it off. |
| `scan_amount` | Scan Amount | `float` | 0 to 1 | 0.01 | `0.13` | normalized | yes |  | How much fine rolling scanlines darken the picture; 0 turns them off. |
| `flash_amount` | Flash Amount | `float` | 0 to 1 | 0.01 | `0.2` | normalized | yes |  | Brightness of the white flashes on random frames near the middle; 0 turns them off. |

## alpha2.transition.drop-zone-flicker

Drop Zone Flicker, in the group Glitch, version 1. Compose name: `drop-zone-flicker`.

Switches between the pictures in a scripted 24-step flicker: the incoming picture breaks in by blocks, drops back to the outgoing one and returns, with shake, channel split, red and cyan washes and scanlines on the glitch steps.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `frame_rate` | Frame Rate | `float` | 1 to 60 | 1 | `24` | normalized | yes |  | Steps of the 24-step sequence per transition: 24 plays it once to the end; below 24 it is cut short, so the incoming picture is not fully shown at the end; above 24 it finishes early and holds on the incoming picture. |
| `rgb_offset` | Rgb Offset | `float` | 0 to 0.1 | 0.001 | `0.014` | normalized | yes |  | Sideways distance between the red and blue channels on the glitch steps, as a fraction of the frame width; 0 keeps them aligned. |
| `block_amount` | Block Amount | `float` | 0 to 1 | 0.01 | `0.72` | normalized | yes |  | How much blocks of the frame switch ahead of or behind the rest on the glitch steps; 0 switches the whole frame evenly. |
| `ghost_amount` | Ghost Amount | `float` | 0 to 1 | 0.01 | `0.62` | normalized | yes |  | Strength of the outgoing picture flashing back as a translucent ghost on the glitch steps; 0 turns it off. |
| `red_cyan` | Red Cyan | `float` | 0 to 1 | 0.01 | `0.58` | normalized | yes |  | Strength of the red wash on the left side and the cyan wash across the middle and right on the glitch steps; 0 turns them off. |
| `scanline` | Scanline | `float` | 0 to 0.5 | 0.01 | `0.075` | normalized | yes |  | Strength of the fine horizontal scanlines on the glitch steps; 0 turns them off. |

## alpha2.transition.glitch-displace

Glitch Displace, in the group Glitch, version 1. Compose name: `glitch-displace`.

Displaces each picture by the colors of the other: the outgoing picture washes toward a bright gray of the displaced pictures, then near the midpoint the incoming picture takes over, first warped by the outgoing picture's red and green values, and settles into place.

No parameters.

## alpha2.transition.old-tv-lost-signal

Old TV Lost Signal, in the group Glitch, version 1. Compose name: `old-tv-lost-signal`.

Cross-fades the pictures like a failing analog signal: a random few of 120 thin horizontal bands per frame height shift sideways and flicker every frame, over faint scanlines, strongest mid-way.

No parameters.

## alpha2.transition.static-fade

Static Fade, in the group Glitch, version 1. Compose name: `static-fade`.

Covers the outgoing picture with spreading cells of colored static until the frame is all static around the midpoint, then cuts to the incoming picture and lets the static clear. The static is opaque, its cells are fixed and their colors change every frame.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `n_noise_pixels` | N Noise Pixels | `float` | 1 to 1000 | 1 | `200` | normalized | yes |  | Number of static cells across the frame and down it, so the cells take the frame's aspect ratio; larger values make finer static. |
| `static_luminosity` | Static Luminosity | `float` | 0 to 1 | 0.01 | `0.8` | normalized | yes |  | Brightness of the static: each cell's red, green and blue are random values up to this; 0 makes it black. |

## alpha2.transition.tv-static

TV Static, in the group Glitch, version 1. Compose name: `tv-static`.

Cuts from the outgoing picture to full-frame gray TV static and then to the incoming picture. The static is opaque, changes every frame and is per output pixel, so a half-scale preview shows it twice as coarse.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `offset` | Offset | `float` | 0 to 0.5 | 0.01 | `0.05` | normalized | yes |  | Fraction of the transition at each end that shows a picture: the outgoing one for the first `offset`, the incoming one for the last; 0.5 cuts straight between them with no static. |

## alpha2.transition.parametric-glitch

Parametric Glitch, in the group Glitch, version 1. Compose name: `parametric-glitch`.

Cross-fades to the incoming picture while the outgoing one breaks apart: each of its pixels is displaced by an amount that depends on its own color and position and grows over the transition.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amp_x` | Amp X | `float` | 0 to 10 | 0.01 | `1` | normalized | yes |  | Horizontal scale of the warp: larger values wrap it more often, breaking the outgoing picture into finer sideways fragments; 0 only squeezes it toward the left edge. |
| `amp_y` | Amp Y | `float` | 0 to 10 | 0.01 | `1` | normalized | yes |  | Vertical scale of the warp: larger values wrap it more often, breaking the outgoing picture into finer up and down fragments; 0 only squeezes it toward the bottom edge. |

## alpha2.transition.glitch

Glitch, in the group Glitch, version 1. Compose name: `glitch`.

Switches the pictures row by row, each row at its own random moment, while rows jump sideways with their red and blue channels split, strongest mid-way. The jumps change 24 times over the transition.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | Strength of the breakup: how many rows jump at a time, how far (up to an eighth of the frame width) and how far their channels split; 0 leaves a clean row-by-row cut. |
| `block_size` | Block Size | `float` | 0.005 to 0.5 | 0.005 | `0.05` | normalized | yes |  | Height of each row, as a fraction of the frame height, counted from the top edge. |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  | Chooses the random pattern: each whole number gives different row timings and jumps. |
