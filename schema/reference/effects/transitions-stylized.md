# Stylized transitions

The built-in transitions of the groups Stylized, 3D, Glitch, with their parameters.

In a compose spec a transition is a [`Transition`](../compose/containers.md#transition) with `type` set to the compose name each entry gives and its parameters under `params`.

A host may also register its own transitions as WGSL (runtime effects), which a document names the same way, by `id` and `version`. Their body reads its parameters as `params.<name>` and may call `time()` (seconds) and `time_ticks()` (exact ticks) of the time its parameters are sampled at, `resolution()`, `ratio()`, `render_scale()` and, in a transition, `progress()`, `from_color(uv)` and `to_color(uv)`; parameter types are `float`, `vec2`, `vec4`, `color`, `enum` and `bool`. The repository's `docs/runtime-effects.md` states the whole contract, with an example that moves by `time()`.

Generated from `schema/effects.v1.json`; see [the set's README](../README.md).

## alpha2.transition.color-phase

Color Phase, in the group Stylized, version 1. Compose name: `color-phase`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `from_step` | From Step | `vec4` | 0 to 1 | 0.01 | `[0,0.2,0.4,0]` | normalized | yes |  |  |
| `to_step` | To Step | `vec4` | 0 to 1 | 0.01 | `[0.6,0.8,1,1]` | normalized | yes |  |  |

## alpha2.transition.fade-color

Fade Color, in the group Stylized, version 1. Compose name: `fade-color`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |
| `color_phase` | Color Phase | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  |  |

## alpha2.transition.fade-grayscale

Fade Grayscale, in the group Stylized, version 1. Compose name: `fade-grayscale`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `intensity` | Intensity | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  |  |

## alpha2.transition.morph

Morph, in the group Stylized, version 1. Compose name: `morph`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `strength` | Strength | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  |  |

## alpha2.transition.ripple

Ripple, in the group Stylized, version 1. Compose name: `ripple`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 200 | 1 | `100` | normalized | yes |  |  |
| `speed` | Speed | `float` | 0 to 100 | 1 | `50` | normalized | yes |  |  |

## alpha2.transition.squeeze

Squeeze, in the group Stylized, version 1. Compose name: `squeeze`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color_separation` | Color Separation | `float` | 0 to 0.5 | 0.01 | `0.04` | normalized | yes |  |  |

## alpha2.transition.simple-zoom

Simple Zoom, in the group Stylized, version 1. Compose name: `simple-zoom`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `zoom_quickness` | Zoom Quickness | `float` | 0.2 to 1 | 0.01 | `0.8` | normalized | yes |  |  |

## alpha2.transition.circle-crop

Circle Crop, in the group Stylized, version 1. Compose name: `circle-crop`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.colour-distance

Colour Distance, in the group Stylized, version 1. Compose name: `colour-distance`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `power` | Power | `float` | 0 to 20 | 0.01 | `5` | normalized | yes |  |  |

## alpha2.transition.polka-dots-curtain

Polka Dots Curtain, in the group Stylized, version 1. Compose name: `polka-dots-curtain`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `dots` | Dots | `float` | 1 to 100 | 1 | `20` | normalized | yes |  |  |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0,0]` | normalized | yes |  |  |

## alpha2.transition.directional-warp

Directional Warp, in the group Stylized, version 1. Compose name: `directional-warp`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `smoothness` | Smoothness | `float` | 0.0001 to 1 | 0.01 | `0.1` | normalized | yes |  |  |
| `direction` | Direction | `vec2` | -1 to 1 | 0.1 | `[-1,1]` | normalized | yes |  |  |

## alpha2.transition.block-dissolve

Block Dissolve, in the group Stylized, version 1. Compose name: `block-dissolve`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `block_size` | Block Size | `float` | 0.002 to 0.5 | 0.001 | `0.02` | normalized | yes |  |  |

## alpha2.transition.random-squares

Random Squares, in the group Stylized, version 1. Compose name: `random-squares`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `vec2` | 1 to 100 | 1 | `[10,10]` | normalized | yes |  |  |
| `smoothness` | Smoothness | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |

## alpha2.transition.burn-noise

Burn Noise, in the group Stylized, version 1. Compose name: `burn-noise`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `burn_color` | Burn Color | `color` |  |  | `[1,0.5,0,1]` | color | yes |  |  |

## alpha2.transition.perlin

Perlin, in the group Stylized, version 1. Compose name: `perlin`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `scale` | Scale | `float` | 0.5 to 50 | 0.01 | `4` | normalized | yes |  |  |
| `smoothness` | Smoothness | `float` | 0 to 0.5 | 0.01 | `0.01` | normalized | yes |  |  |
| `seed` | Seed | `float` | 0 to 100 | 1 | `12.9898` | normalized | yes |  |  |

## alpha2.transition.film-burn

Film Burn, in the group Stylized, version 1. Compose name: `film-burn`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `seed` | Seed | `float` | 0 to 100 | 1 | `2.31` | normalized | yes |  |  |

## alpha2.transition.overexposure

Overexposure, in the group Stylized, version 1. Compose name: `overexposure`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `strength` | Strength | `float` | 0 to 2 | 0.01 | `0.6` | normalized | yes |  |  |

## alpha2.transition.advanced-mosaic

Advanced Mosaic, in the group Stylized, version 1. Compose name: `advanced-mosaic`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `pixel_size` | Pixel Size | `float` | 1 to 200 | 1 | `50` | normalized | yes |  |  |

## alpha2.transition.burn

Burn, in the group Stylized, version 1. Compose name: `burn`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[0.9,0.4,0.2,1]` | color | yes |  |  |

## alpha2.transition.crosshatch

Crosshatch, in the group Stylized, version 1. Compose name: `crosshatch`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `threshold` | Threshold | `float` | 0.1 to 10 | 0.01 | `3` | normalized | yes |  |  |
| `fade_edge` | Fade Edge | `float` | 0 to 0.5 | 0.01 | `0.1` | normalized | yes |  |  |

## alpha2.transition.butterfly-wave-scrawler

Butterfly Wave Scrawler, in the group Stylized, version 1. Compose name: `butterfly-wave-scrawler`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 3 | 0.01 | `1` | normalized | yes |  |  |
| `waves` | Waves | `float` | 0 to 100 | 1 | `30` | normalized | yes |  |  |
| `color_separation` | Color Separation | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  |  |

## alpha2.transition.crazy-parametric-fun

Crazy Parametric Fun, in the group Stylized, version 1. Compose name: `crazy-parametric-fun`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `a` | A | `float` | 0.1 to 10 | 0.01 | `4` | normalized | yes |  |  |
| `b` | B | `float` | 0.1 to 10 | 0.01 | `1` | normalized | yes |  |  |
| `amplitude` | Amplitude | `float` | 0 to 500 | 1 | `120` | normalized | yes |  |  |
| `smoothness` | Smoothness | `float` | 0.01 to 1 | 0.01 | `0.1` | normalized | yes |  |  |

## alpha2.transition.edge

Edge, in the group Stylized, version 1. Compose name: `edge`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `edge_thickness` | Edge Thickness | `float` | 0 to 0.01 | 0.0001 | `0.001` | normalized | yes |  |  |
| `edge_brightness` | Edge Brightness | `float` | 0 to 20 | 0.01 | `8` | normalized | yes |  |  |

## alpha2.transition.fly-eye

Fly Eye, in the group Stylized, version 1. Compose name: `fly-eye`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `float` | 0 to 0.5 | 0.01 | `0.04` | normalized | yes |  |  |
| `zoom` | Zoom | `float` | 0 to 200 | 1 | `50` | normalized | yes |  |  |
| `color_separation` | Color Separation | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  |  |

## alpha2.transition.hexagonalize

Hexagonalize, in the group Stylized, version 1. Compose name: `hexagonalize`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `steps` | Steps | `float` | 0 to 200 | 1 | `50` | normalized | yes |  |  |
| `horizontal_hexagons` | Horizontal Hexagons | `float` | 1 to 100 | 1 | `20` | normalized | yes |  |  |

## alpha2.transition.kaleidoscope

Kaleidoscope, in the group Stylized, version 1. Compose name: `kaleidoscope`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `speed` | Speed | `float` | 0 to 10 | 0.01 | `1` | normalized | yes |  |  |
| `angle` | Angle | `float` | -6.2831855 to 6.2831855 | 0.01 | `1` | normalized | yes |  |  |
| `power` | Power | `float` | 0.1 to 10 | 0.01 | `1.5` | normalized | yes |  |  |

## alpha2.transition.luma-burn

Luma Burn, in the group Stylized, version 1. Compose name: `luma-burn`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `line_width` | Line Width | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  |  |
| `spread_color` | Spread Color | `color` |  |  | `[1,0,0,1]` | color | yes |  |  |
| `hot_color` | Hot Color | `color` |  |  | `[0.9,0.9,0.2,1]` | color | yes |  |  |
| `power` | Power | `float` | 0.1 to 10 | 0.01 | `5` | normalized | yes |  |  |
| `intensity` | Intensity | `float` | 0 to 5 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.transition.luminance-melt

Luminance Melt, in the group Stylized, version 1. Compose name: `luminance-melt`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `direction` | Direction | `enum` |  |  | `1` | enum | no | `up` (0), `down` (1) |  |
| `l_threshold` | L Threshold | `float` | 0 to 1 | 0.01 | `0.8` | normalized | yes |  |  |
| `above` | Above | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.power-kaleido

Power Kaleido, in the group Stylized, version 1. Compose name: `power-kaleido`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `scale` | Scale | `float` | 0.1 to 10 | 0.01 | `2` | normalized | yes |  |  |
| `z` | Z | `float` | 0.1 to 10 | 0.01 | `1.5` | normalized | yes |  |  |
| `speed` | Speed | `float` | 0 to 20 | 0.01 | `5` | normalized | yes |  |  |

## alpha2.transition.random-noise

Random Noise, in the group Stylized, version 1. Compose name: `random-noise`.

No parameters.

## alpha2.transition.swirl

Swirl, in the group Stylized, version 1. Compose name: `swirl`.

No parameters.

## alpha2.transition.undulating-burn-out

Undulating Burn Out, in the group Stylized, version 1. Compose name: `undulating-burn-out`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `smoothness` | Smoothness | `float` | 0 to 0.5 | 0.01 | `0.03` | normalized | yes |  |  |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `color` | Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.water-drop

Water Drop, in the group Stylized, version 1. Compose name: `water-drop`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 100 | 1 | `30` | normalized | yes |  |  |
| `speed` | Speed | `float` | 0 to 100 | 1 | `30` | normalized | yes |  |  |

## alpha2.transition.cube

Cube, in the group 3D, version 1. Compose name: `cube`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `persp` | Persp | `float` | 0 to 1 | 0.01 | `0.7` | normalized | yes |  |  |
| `unzoom` | Unzoom | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  |  |
| `reflection` | Reflection | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  |  |
| `floating` | Floating | `float` | 0 to 100 | 1 | `3` | normalized | yes |  |  |
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.doorway

Doorway, in the group 3D, version 1. Compose name: `doorway`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reflection` | Reflection | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  |  |
| `perspective` | Perspective | `float` | 0 to 2 | 0.01 | `0.4` | normalized | yes |  |  |
| `depth` | Depth | `float` | 1 to 10 | 0.01 | `3` | normalized | yes |  |  |
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.swap

Swap, in the group 3D, version 1. Compose name: `swap`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `reflection` | Reflection | `float` | 0 to 1 | 0.01 | `0.4` | normalized | yes |  |  |
| `perspective` | Perspective | `float` | 0 to 0.3 | 0.01 | `0.2` | normalized | yes |  |  |
| `depth` | Depth | `float` | 1 to 3 | 0.01 | `3` | normalized | yes |  |  |
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.grid-flip

Grid Flip, in the group 3D, version 1. Compose name: `grid-flip`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `vec2` | 1 to 20 | 1 | `[4,4]` | normalized | yes |  |  |
| `pause` | Pause | `float` | 0.01 to 0.45 | 0.01 | `0.1` | normalized | yes |  |  |
| `divider_width` | Divider Width | `float` | 0 to 0.5 | 0.01 | `0.05` | normalized | yes |  |  |
| `bg_color` | Bg Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |
| `randomness` | Randomness | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  |  |

## alpha2.transition.tiles-wave

Tiles Wave, in the group 3D, version 1. Compose name: `tiles-wave`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `tile_count` | Tile Count | `vec2` | 1 to 50 | 1 | `[8,8]` | normalized | yes |  |  |
| `flip_x` | Flip X | `bool` |  |  | `true` | bool | no |  |  |
| `flip_y` | Flip Y | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.transition.book-flip

Book Flip, in the group 3D, version 1. Compose name: `book-flip`.

No parameters.

## alpha2.transition.simple-flip

Simple Flip, in the group 3D, version 1. Compose name: `simple-flip`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `back_color` | Back Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.transition.page-peel

Page Peel, in the group 3D, version 1. Compose name: `page-peel`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `angle` | Angle | `float` | -360 to 360 | 1 | `135` | degrees | yes |  |  |
| `radius` | Radius | `float` | 0.01 to 0.5 | 0.005 | `0.1` | normalized | yes |  |  |
| `back_shade` | Back Shade | `float` | 0 to 1 | 0.01 | `0.6` | normalized | yes |  |  |

## alpha2.transition.strip-datamosh-glitch

Strip Datamosh Glitch, in the group Glitch, version 1. Compose name: `strip-datamosh-glitch`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `strength` | Strength | `float` | 0 to 2 | 0.01 | `1` | normalized | yes |  |  |
| `horizontal_bars` | Horizontal Bars | `float` | 1 to 200 | 1 | `42` | normalized | yes |  |  |
| `vertical_slits` | Vertical Slits | `float` | 1 to 100 | 1 | `18` | normalized | yes |  |  |
| `tear` | Tear | `float` | 0 to 1 | 0.01 | `0.18` | normalized | yes |  |  |
| `chroma` | Chroma | `float` | 0 to 0.2 | 0.01 | `0.032` | normalized | yes |  |  |
| `residue` | Residue | `float` | 0 to 1 | 0.01 | `0.62` | normalized | yes |  |  |
| `noise_amount` | Noise Amount | `float` | 0 to 1 | 0.01 | `0.16` | normalized | yes |  |  |
| `scan_amount` | Scan Amount | `float` | 0 to 1 | 0.01 | `0.13` | normalized | yes |  |  |
| `flash_amount` | Flash Amount | `float` | 0 to 1 | 0.01 | `0.2` | normalized | yes |  |  |

## alpha2.transition.drop-zone-flicker

Drop Zone Flicker, in the group Glitch, version 1. Compose name: `drop-zone-flicker`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `frame_rate` | Frame Rate | `float` | 1 to 60 | 1 | `24` | normalized | yes |  |  |
| `rgb_offset` | Rgb Offset | `float` | 0 to 0.1 | 0.001 | `0.014` | normalized | yes |  |  |
| `block_amount` | Block Amount | `float` | 0 to 1 | 0.01 | `0.72` | normalized | yes |  |  |
| `ghost_amount` | Ghost Amount | `float` | 0 to 1 | 0.01 | `0.62` | normalized | yes |  |  |
| `red_cyan` | Red Cyan | `float` | 0 to 1 | 0.01 | `0.58` | normalized | yes |  |  |
| `scanline` | Scanline | `float` | 0 to 0.5 | 0.01 | `0.075` | normalized | yes |  |  |

## alpha2.transition.glitch-displace

Glitch Displace, in the group Glitch, version 1. Compose name: `glitch-displace`.

No parameters.

## alpha2.transition.old-tv-lost-signal

Old TV Lost Signal, in the group Glitch, version 1. Compose name: `old-tv-lost-signal`.

No parameters.

## alpha2.transition.static-fade

Static Fade, in the group Glitch, version 1. Compose name: `static-fade`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `n_noise_pixels` | N Noise Pixels | `float` | 1 to 1000 | 1 | `200` | normalized | yes |  |  |
| `static_luminosity` | Static Luminosity | `float` | 0 to 1 | 0.01 | `0.8` | normalized | yes |  |  |

## alpha2.transition.tv-static

TV Static, in the group Glitch, version 1. Compose name: `tv-static`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `offset` | Offset | `float` | 0 to 0.5 | 0.01 | `0.05` | normalized | yes |  |  |

## alpha2.transition.parametric-glitch

Parametric Glitch, in the group Glitch, version 1. Compose name: `parametric-glitch`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amp_x` | Amp X | `float` | 0 to 10 | 0.01 | `1` | normalized | yes |  |  |
| `amp_y` | Amp Y | `float` | 0 to 10 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.transition.glitch

Glitch, in the group Glitch, version 1. Compose name: `glitch`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |
| `block_size` | Block Size | `float` | 0.005 to 0.5 | 0.005 | `0.05` | normalized | yes |  |  |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  |  |
