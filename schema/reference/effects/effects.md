# Effects

The built-in effects of the groups Color, Keying, Blur & Sharpen, Stylize, Distort, with their parameters.

In a compose spec an effect is an [`EffectUse`](../compose/motion.md#effectuse) in a node's `effects`, with `effect` set to the compose name each entry gives and its parameters by name.

A host may also register its own effects as WGSL (runtime effects), which a document names the same way, by `id` and `version`. Their body reads its parameters as `params.<name>` and may call `time()` (seconds) and `time_ticks()` (exact ticks) of the time its parameters are sampled at, `resolution()`, `ratio()`, `render_scale()` and, in a transition, `progress()`, `from_color(uv)` and `to_color(uv)`; parameter types are `float`, `vec2`, `vec4`, `color`, `enum` and `bool`. The repository's `docs/runtime-effects.md` states the whole contract, with an example that moves by `time()`.

Generated from `schema/effects.v1.json`; see [the set's README](../README.md).

## alpha2.effect.color-controls

Color Controls, in the group Color, version 1. Compose name: `color-controls`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `exposure` | Exposure | `float` | -3 to 3 | 0.01 | `0` | normalized | yes |  |  |
| `contrast` | Contrast | `float` | 0 to 2 | 0.01 | `1` | normalized | yes |  |  |
| `saturation` | Saturation | `float` | 0 to 2 | 0.01 | `1` | normalized | yes |  |  |
| `temperature` | Temperature | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  |  |
| `tint` | Tint | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  |  |

## alpha2.effect.lut-3d

3D LUT, in the group Color, version 1. Compose name: `lut-3d`.

Resources: `lut` (lut3d).

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `strength` | Strength | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.effect.invert

Invert, in the group Color, version 1. Compose name: `invert`.

Turns the picture into its negative: each sRGB-encoded channel becomes one minus itself. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far each channel moves toward its inverse: 0 leaves the picture, 1 is the full negative. |

## alpha2.effect.black-and-white

Black & White, in the group Color, version 1. Compose name: `black-and-white`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |
| `red` | Red | `float` | -2 to 3 | 0.01 | `0.2126` | normalized | yes |  |  |
| `green` | Green | `float` | -2 to 3 | 0.01 | `0.7152` | normalized | yes |  |  |
| `blue` | Blue | `float` | -2 to 3 | 0.01 | `0.0722` | normalized | yes |  |  |

## alpha2.effect.sepia

Sepia, in the group Color, version 1. Compose name: `sepia`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.effect.duotone

Duotone, in the group Color, version 1. Compose name: `duotone`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shadows` | Shadows | `color` |  |  | `[0.08,0.05,0.25,1]` | color | yes |  |  |
| `highlights` | Highlights | `color` |  |  | `[1,0.85,0.55,1]` | color | yes |  |  |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.effect.gradient-map

Gradient Map, in the group Color, version 1. Compose name: `gradient-map`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shadows` | Shadows | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |
| `midtones` | Midtones | `color` |  |  | `[0.5,0.5,0.5,1]` | color | yes |  |  |
| `highlights` | Highlights | `color` |  |  | `[1,1,1,1]` | color | yes |  |  |
| `midpoint` | Midpoint | `float` | 0.05 to 0.95 | 0.01 | `0.5` | normalized | yes |  |  |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.effect.posterize

Posterize, in the group Color, version 1. Compose name: `posterize`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `levels` | Levels | `float` | 2 to 64 | 1 | `6` | normalized | yes |  |  |

## alpha2.effect.threshold

Threshold, in the group Color, version 1. Compose name: `threshold`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `level` | Level | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
| `softness` | Softness | `float` | 0 to 0.5 | 0.01 | `0` | normalized | yes |  |  |

## alpha2.effect.levels

Levels, in the group Color, version 1. Compose name: `levels`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `channel` | Channel | `enum` |  |  | `0` | enum | no | `all` (0), `red` (1), `green` (2), `blue` (3) |  |
| `input_black` | Input Black | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  |  |
| `input_white` | Input White | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |
| `gamma` | Gamma | `float` | 0.1 to 10 | 0.01 | `1` | normalized | yes |  |  |
| `output_black` | Output Black | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  |  |
| `output_white` | Output White | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.effect.hue-saturation

Hue/Saturation, in the group Color, version 1. Compose name: `hue-saturation`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `hue` | Hue | `float` | -180 to 180 | 1 | `0` | degrees | yes |  |  |
| `saturation` | Saturation | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  |  |
| `lightness` | Lightness | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  |  |

## alpha2.effect.vibrance

Vibrance, in the group Color, version 1. Compose name: `vibrance`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  |  |

## alpha2.effect.channel-mixer

Channel Mixer, in the group Color, version 1. Compose name: `channel-mixer`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `red` | Red | `vec4` | -2 to 2 | 0.01 | `[1,0,0,0]` | normalized | yes |  |  |
| `green` | Green | `vec4` | -2 to 2 | 0.01 | `[0,1,0,0]` | normalized | yes |  |  |
| `blue` | Blue | `vec4` | -2 to 2 | 0.01 | `[0,0,1,0]` | normalized | yes |  |  |
| `monochrome` | Monochrome | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.effect.lift-gamma-gain

Lift Gamma Gain, in the group Color, version 1. Compose name: `lift-gamma-gain`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `lift` | Lift | `vec4` | -1 to 1 | 0.005 | `[0,0,0,0]` | normalized | yes |  |  |
| `gamma` | Gamma | `vec4` | -1 to 1 | 0.005 | `[0,0,0,0]` | normalized | yes |  |  |
| `gain` | Gain | `vec4` | -1 to 1 | 0.005 | `[0,0,0,0]` | normalized | yes |  |  |

## alpha2.effect.color-isolate

Color Isolate, in the group Color, version 1. Compose name: `color-isolate`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `hue` | Hue | `float` | 0 to 360 | 1 | `120` | degrees | yes |  |  |
| `range` | Range | `float` | 0 to 180 | 1 | `30` | degrees | yes |  |  |
| `softness` | Softness | `float` | 0 to 180 | 1 | `20` | degrees | yes |  |  |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.effect.solarize

Solarize, in the group Color, version 1. Compose name: `solarize`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `threshold` | Threshold | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |

## alpha2.effect.fill

Fill, in the group Color, version 1. Compose name: `fill`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  |  |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.effect.chroma-key

Chroma Key, in the group Keying, version 1. Compose name: `chroma-key`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `key_color` | Key Color | `color` |  |  | `[0,1,0,1]` | color | yes |  |  |
| `threshold` | Threshold | `float` | 0 to 1.7320508 | 0.01 | `0.35` | normalized | yes |  |  |
| `softness` | Softness | `float` | 1.1920929e-7 to 1 | 0.01 | `0.1` | normalized | yes |  |  |
| `spill_suppression` | Spill Suppression | `float` | 0 to 1 | 0.01 | `0.2` | normalized | yes |  |  |
| `distance_mode` | Distance Mode | `enum` |  |  | `0` | enum | no | `rgb` (0), `chroma` (1) |  |

## alpha2.effect.luma-key

Luma Key, in the group Keying, version 1. Compose name: `luma-key`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `key_out` | Key Out | `enum` |  |  | `0` | enum | no | `dark` (0), `bright` (1) |  |
| `threshold` | Threshold | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  |  |
| `softness` | Softness | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  |  |

## alpha2.effect.spill-suppress

Spill Suppress, in the group Keying, version 1. Compose name: `spill-suppress`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `screen` | Screen | `enum` |  |  | `0` | enum | no | `green` (0), `blue` (1) |  |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |

## alpha2.effect.alpha-adjust

Alpha Adjust, in the group Keying, version 1. Compose name: `alpha-adjust`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `black` | Black | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  |  |
| `white` | White | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |
| `gamma` | Gamma | `float` | 0.1 to 10 | 0.01 | `1` | normalized | yes |  |  |
| `invert` | Invert | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.effect.matte-choker

Matte Choker, in the group Keying, version 1. Compose name: `matte-choker`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `choke` | Choke | `float` | -1 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
| `radius` | Radius | `float` | 0 to 0.03 | 0.0005 | `0.003` | normalized | yes |  |  |

## alpha2.effect.set-matte

Set Matte, in the group Keying, version 1. Compose name: `set-matte`.

Image inputs: `matte`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `alpha` (0), `luma` (1) |  |
| `invert` | Invert | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.effect.gaussian-blur

Gaussian Blur, in the group Blur & Sharpen, version 1. Compose name: `gaussian-blur`.

Blurs the picture with a Gaussian of the same width in every direction.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `radius` | Radius | `float` | 0 to 1 | 0.001 | `0.012` | normalized | yes |  | Twice the standard deviation of the blur, as a fraction of the picture's shorter side; 0 leaves the picture as it is. |

## alpha2.effect.sharpen

Sharpen, in the group Blur & Sharpen, version 1. Compose name: `sharpen`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 3 | 0.01 | `0.6` | normalized | yes |  |  |

## alpha2.effect.directional-blur

Directional Blur, in the group Blur & Sharpen, version 1. Compose name: `directional-blur`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `length` | Length | `float` | 0 to 0.5 | 0.001 | `0.02` | normalized | yes |  |  |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  |  |

## alpha2.effect.radial-blur

Radial Blur, in the group Blur & Sharpen, version 1. Compose name: `radial-blur`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `zoom` (0), `spin` (1) |  |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  |  |
| `angle` | Angle | `float` | 0 to 90 | 1 | `10` | degrees | yes |  |  |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |

## alpha2.effect.unsharp-mask

Unsharp Mask, in the group Blur & Sharpen, version 1. Compose name: `unsharp-mask`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 5 | 0.01 | `1` | normalized | yes |  |  |
| `radius` | Radius | `float` | 0 to 0.1 | 0.0005 | `0.004` | normalized | yes |  |  |
| `threshold` | Threshold | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  |  |

## alpha2.effect.tilt-shift

Tilt Shift, in the group Blur & Sharpen, version 1. Compose name: `tilt-shift`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `blur` | Blur | `float` | 0 to 0.2 | 0.001 | `0.02` | normalized | yes |  |  |
| `position` | Position | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
| `angle` | Angle | `float` | -90 to 90 | 1 | `0` | degrees | yes |  |  |
| `focus` | Focus | `float` | 0 to 1 | 0.01 | `0.15` | normalized | yes |  |  |
| `falloff` | Falloff | `float` | 0.001 to 1 | 0.005 | `0.25` | normalized | yes |  |  |

## alpha2.effect.lens-blur

Lens Blur, in the group Blur & Sharpen, version 1. Compose name: `lens-blur`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `radius` | Radius | `float` | 0 to 0.02 | 0.0005 | `0.008` | normalized | yes |  |  |
| `highlights` | Highlights | `float` | 0 to 10 | 0.01 | `0` | normalized | yes |  |  |

## alpha2.effect.surface-blur

Surface Blur, in the group Blur & Sharpen, version 1. Compose name: `surface-blur`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `radius` | Radius | `float` | 0 to 0.02 | 0.0005 | `0.004` | normalized | yes |  |  |
| `threshold` | Threshold | `float` | 0.001 to 1 | 0.005 | `0.1` | normalized | yes |  |  |

## alpha2.effect.vignette

Vignette, in the group Stylize, version 1. Compose name: `vignette`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.45` | normalized | yes |  |  |
| `radius` | Radius | `float` | 0 to 1.5 | 0.01 | `0.72` | normalized | yes |  |  |
| `softness` | Softness | `float` | 0.01 to 1 | 0.01 | `0.45` | normalized | yes |  |  |

## alpha2.effect.glow

Glow, in the group Stylize, version 1. Compose name: `glow`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `threshold` | Threshold | `float` | 0 to 1 | 0.01 | `0.6` | normalized | yes |  |  |
| `intensity` | Intensity | `float` | 0 to 3 | 0.01 | `0.8` | normalized | yes |  |  |
| `radius` | Radius | `float` | 0 to 0.06 | 0.001 | `0.012` | normalized | yes |  |  |

## alpha2.effect.film-grain

Film Grain, in the group Stylize, version 1. Compose name: `film-grain`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.18` | normalized | yes |  |  |
| `size` | Size | `float` | 0.5 to 6 | 0.01 | `1.4` | normalized | yes |  |  |

## alpha2.effect.rgb-split

RGB Split, in the group Stylize, version 1. Compose name: `rgb-split`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `linear` (0), `radial` (1) |  |
| `amount` | Amount | `float` | 0 to 0.05 | 0.0005 | `0.005` | normalized | yes |  |  |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  |  |

## alpha2.effect.glitch

Glitch, in the group Stylize, version 1. Compose name: `glitch`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
| `block_size` | Block Size | `float` | 0.005 to 0.5 | 0.005 | `0.05` | normalized | yes |  |  |
| `speed` | Speed | `float` | 0 to 60 | 1 | `10` | normalized | yes |  |  |
| `color_split` | Color Split | `float` | 0 to 0.05 | 0.0005 | `0.01` | normalized | yes |  |  |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  |  |

## alpha2.effect.crt

CRT, in the group Stylize, version 1. Compose name: `crt`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `curvature` | Curvature | `float` | 0 to 0.5 | 0.01 | `0.1` | normalized | yes |  |  |
| `scanlines` | Scanlines | `float` | 0 to 1 | 0.01 | `0.35` | normalized | yes |  |  |
| `line_count` | Line Count | `float` | 50 to 1080 | 1 | `240` | normalized | yes |  |  |
| `mask` | Mask | `float` | 0 to 1 | 0.01 | `0.2` | normalized | yes |  |  |
| `vignette` | Vignette | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  |  |

## alpha2.effect.vhs

VHS, in the group Stylize, version 1. Compose name: `vhs`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
| `noise` | Noise | `float` | 0 to 1 | 0.01 | `0.15` | normalized | yes |  |  |
| `bleed` | Bleed | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
| `speed` | Speed | `float` | 0 to 10 | 0.05 | `1` | normalized | yes |  |  |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  |  |

## alpha2.effect.halftone

Halftone, in the group Stylize, version 1. Compose name: `halftone`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `mono` (0), `color` (1) |  |
| `cells` | Cells | `float` | 10 to 400 | 1 | `80` | normalized | yes |  |  |
| `angle` | Angle | `float` | -90 to 90 | 1 | `45` | degrees | yes |  |  |

## alpha2.effect.emboss

Emboss, in the group Stylize, version 1. Compose name: `emboss`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `angle` | Angle | `float` | -360 to 360 | 1 | `135` | degrees | yes |  |  |
| `distance` | Distance | `float` | 0 to 0.01 | 0.0001 | `0.0015` | normalized | yes |  |  |
| `strength` | Strength | `float` | 0 to 5 | 0.01 | `1` | normalized | yes |  |  |
| `keep_color` | Keep Color | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.effect.edge-detect

Edge Detect, in the group Stylize, version 1. Compose name: `edge-detect`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `width` | Width | `float` | 0.0002 to 0.01 | 0.0001 | `0.001` | normalized | yes |  |  |
| `strength` | Strength | `float` | 0 to 5 | 0.01 | `1` | normalized | yes |  |  |
| `invert` | Invert | `bool` |  |  | `false` | bool | no |  |  |
| `colored` | Colored | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.effect.drop-shadow

Drop Shadow, in the group Stylize, version 1. Compose name: `drop-shadow`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |
| `opacity` | Opacity | `float` | 0 to 1 | 0.01 | `0.6` | normalized | yes |  |  |
| `angle` | Angle | `float` | -360 to 360 | 1 | `-45` | degrees | yes |  |  |
| `distance` | Distance | `float` | 0 to 0.2 | 0.0005 | `0.01` | normalized | yes |  |  |
| `softness` | Softness | `float` | 0 to 0.2 | 0.0005 | `0.01` | normalized | yes |  |  |
| `shadow_only` | Shadow Only | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.effect.outline

Outline, in the group Stylize, version 1. Compose name: `outline`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  |  |
| `width` | Width | `float` | 0 to 0.03 | 0.0005 | `0.004` | normalized | yes |  |  |

## alpha2.effect.light-leak

Light Leak, in the group Stylize, version 1. Compose name: `light-leak`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[1,0.55,0.2,1]` | color | yes |  |  |
| `intensity` | Intensity | `float` | 0 to 2 | 0.01 | `0.6` | normalized | yes |  |  |
| `position` | Position | `vec2` | -0.5 to 1.5 | 0.01 | `[0.15,0.2]` | normalized | yes |  |  |
| `size` | Size | `float` | 0.05 to 2 | 0.01 | `0.6` | normalized | yes |  |  |
| `speed` | Speed | `float` | 0 to 5 | 0.01 | `0.2` | normalized | yes |  |  |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  |  |

## alpha2.effect.letterbox

Letterbox, in the group Stylize, version 1. Compose name: `letterbox`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `aspect` | Aspect | `float` | 1 to 4 | 0.01 | `2.39` | normalized | yes |  |  |
| `color` | Color | `color` |  |  | `[0,0,0,1]` | color | yes |  |  |

## alpha2.effect.oil-paint

Oil Paint, in the group Stylize, version 1. Compose name: `oil-paint`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `radius` | Radius | `float` | 0 to 0.015 | 0.0005 | `0.004` | normalized | yes |  |  |

## alpha2.effect.pixelate

Pixelate, in the group Distort, version 1. Compose name: `pixelate`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `blocks` | Blocks | `float` | 2 to 400 | 1 | `48` | normalized | yes |  |  |
| `shape` | Shape | `enum` |  |  | `0` | enum | no | `square` (0), `hexagon` (1) |  |

## alpha2.effect.crop

Crop, in the group Distort, version 1. Compose name: `crop`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `top_left` | Top Left | `vec2` | 0 to 1 | 0.005 | `[0,0]` | normalized | yes |  |  |
| `bottom_right` | Bottom Right | `vec2` | 0 to 1 | 0.005 | `[0,0]` | normalized | yes |  |  |
| `feather` | Feather | `float` | 0 to 0.2 | 0.002 | `0.004` | normalized | yes |  |  |

## alpha2.effect.mirror

Mirror, in the group Distort, version 1. Compose name: `mirror`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `axis` | Axis | `enum` |  |  | `0` | enum | no | `horizontal` (0), `vertical` (1) |  |
| `keep_second_half` | Keep Second Half | `bool` |  |  | `false` | bool | no |  |  |

## alpha2.effect.swirl

Swirl, in the group Distort, version 1. Compose name: `swirl`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `radius` | Radius | `float` | 0 to 2 | 0.01 | `0.4` | normalized | yes |  |  |
| `angle` | Angle | `float` | -1080 to 1080 | 1 | `180` | degrees | yes |  |  |
| `edge` | Edge | `enum` |  |  | `0` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.bulge

Bulge, in the group Distort, version 1. Compose name: `bulge`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `radius` | Radius | `float` | 0 to 2 | 0.01 | `0.4` | normalized | yes |  |  |
| `strength` | Strength | `float` | -1 to 1 | 0.01 | `0.5` | normalized | yes |  |  |
| `edge` | Edge | `enum` |  |  | `0` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.wave-warp

Wave Warp, in the group Distort, version 1. Compose name: `wave-warp`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 0.2 | 0.0005 | `0.01` | normalized | yes |  |  |
| `wavelength` | Wavelength | `float` | 0.01 to 2 | 0.01 | `0.2` | normalized | yes |  |  |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  |  |
| `speed` | Speed | `float` | -10 to 10 | 0.05 | `0` | normalized | yes |  |  |
| `phase` | Phase | `float` | -360 to 360 | 1 | `0` | degrees | yes |  |  |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.ripple

Ripple, in the group Distort, version 1. Compose name: `ripple`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `amplitude` | Amplitude | `float` | 0 to 0.1 | 0.0005 | `0.01` | normalized | yes |  |  |
| `wavelength` | Wavelength | `float` | 0.005 to 1 | 0.001 | `0.05` | normalized | yes |  |  |
| `speed` | Speed | `float` | -10 to 10 | 0.05 | `1` | normalized | yes |  |  |
| `decay` | Decay | `float` | 0 to 10 | 0.01 | `2` | normalized | yes |  |  |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.lens-distortion

Lens Distortion, in the group Distort, version 1. Compose name: `lens-distortion`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `k1` | K1 | `float` | -1 to 1 | 0.01 | `0.2` | normalized | yes |  |  |
| `k2` | K2 | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  |  |
| `zoom` | Zoom | `float` | 0.5 to 2 | 0.01 | `1` | normalized | yes |  |  |
| `edge` | Edge | `enum` |  |  | `0` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.polar-coordinates

Polar Coordinates, in the group Distort, version 1. Compose name: `polar-coordinates`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `rect_to_polar` (0), `polar_to_rect` (1) |  |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |  |
| `edge` | Edge | `enum` |  |  | `0` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.offset

Offset, in the group Distort, version 1. Compose name: `offset`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shift` | Shift | `vec2` | -1 to 1 | 0.001 | `[0,0]` | normalized | yes |  |  |
| `edge` | Edge | `enum` |  |  | `2` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.corner-pin

Corner Pin, in the group Distort, version 1. Compose name: `corner-pin`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `top_left` | Top Left | `vec2` | -1 to 2 | 0.001 | `[0,0]` | normalized | yes |  |  |
| `top_right` | Top Right | `vec2` | -1 to 2 | 0.001 | `[1,0]` | normalized | yes |  |  |
| `bottom_right` | Bottom Right | `vec2` | -1 to 2 | 0.001 | `[1,1]` | normalized | yes |  |  |
| `bottom_left` | Bottom Left | `vec2` | -1 to 2 | 0.001 | `[0,1]` | normalized | yes |  |  |

## alpha2.effect.shake

Shake, in the group Distort, version 1. Compose name: `shake`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 0.2 | 0.0005 | `0.02` | normalized | yes |  |  |
| `frequency` | Frequency | `float` | 0.1 to 30 | 0.1 | `8` | normalized | yes |  |  |
| `rotation` | Rotation | `float` | 0 to 30 | 1 | `0` | degrees | yes |  |  |
| `zoom` | Zoom | `float` | 1 to 2 | 0.005 | `1.05` | normalized | yes |  |  |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  |  |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.turbulent-displace

Turbulent Displace, in the group Distort, version 1. Compose name: `turbulent-displace`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 0.2 | 0.0005 | `0.02` | normalized | yes |  |  |
| `size` | Size | `float` | 0.01 to 2 | 0.01 | `0.2` | normalized | yes |  |  |
| `complexity` | Complexity | `float` | 1 to 4 | 1 | `3` | normalized | yes |  |  |
| `evolution` | Evolution | `float` | 0 to 5 | 0.01 | `0` | normalized | yes |  |  |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  |  |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.displacement-map

Displacement Map, in the group Distort, version 1. Compose name: `displacement-map`.

Image inputs: `map`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `channel_x` | Channel X | `enum` |  |  | `0` | enum | no | `red` (0), `green` (1), `blue` (2), `alpha` (3), `luma` (4) |  |
| `channel_y` | Channel Y | `enum` |  |  | `1` | enum | no | `red` (0), `green` (1), `blue` (2), `alpha` (3), `luma` (4) |  |
| `amount_x` | Amount X | `float` | -0.2 to 0.2 | 0.0005 | `0.02` | normalized | yes |  |  |
| `amount_y` | Amount Y | `float` | -0.2 to 0.2 | 0.0005 | `0.02` | normalized | yes |  |  |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.kaleidoscope

Kaleidoscope, in the group Distort, version 1. Compose name: `kaleidoscope`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `segments` | Segments | `float` | 2 to 32 | 1 | `6` | normalized | yes |  |  |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  |  |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  |  |
| `edge` | Edge | `enum` |  |  | `3` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) |  |

## alpha2.effect.tile

Tile, in the group Distort, version 1. Compose name: `tile`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `tiles` | Tiles | `vec2` | 0.1 to 32 | 0.1 | `[2,2]` | normalized | yes |  |  |
| `offset` | Offset | `vec2` | -1 to 1 | 0.01 | `[0,0]` | normalized | yes |  |  |
| `mirror` | Mirror | `bool` |  |  | `false` | bool | no |  |  |
