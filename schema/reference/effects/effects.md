# Effects

The built-in effects of the groups Color, Keying, Blur & Sharpen, Stylize, Distort, with their parameters.

In a compose spec an effect is an [`EffectUse`](../compose/motion.md#effectuse) in a node's `effects`, with `effect` set to the compose name each entry gives and its parameters by name.

A host may also register its own effects as WGSL (runtime effects), which a document names the same way, by `id` and `version`. Their body reads its parameters as `params.<name>` and may call `time()` (seconds) and `time_ticks()` (exact ticks) of the time its parameters are sampled at, `resolution()`, `ratio()`, `render_scale()` and, in a transition, `progress()`, `from_color(uv)` and `to_color(uv)`; parameter types are `float`, `vec2`, `vec4`, `color`, `enum` and `bool`. The repository's `docs/runtime-effects.md` states the whole contract, with an example that moves by `time()`.

Generated from `schema/effects.v1.json`; see [the set's README](../README.md).

## alpha2.effect.color-controls

Color Controls, in the group Color, version 1. Compose name: `color-controls`.

Grades the picture in linear light with exposure, white balance, contrast around middle gray and saturation, then encodes it back to sRGB. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `exposure` | Exposure | `float` | -3 to 3 | 0.01 | `0` | normalized | yes |  | Brightness change in stops of linear light: +1 doubles it, -1 halves it, 0 leaves the picture. |
| `contrast` | Contrast | `float` | 0 to 2 | 0.01 | `1` | normalized | yes |  | Power applied to each channel's distance from middle gray (0.18 linear) in stops: above 1 spreads tones apart, below 1 flattens them, 0 makes the whole picture middle gray, 1 leaves it. |
| `saturation` | Saturation | `float` | 0 to 2 | 0.01 | `1` | normalized | yes |  | Distance of the color from its BT.709 luminance in linear light: 0 is black and white, 1 leaves the picture, 2 doubles the color. |
| `temperature` | Temperature | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  | White balance warmth: positive raises red and lowers blue, negative the opposite, by half a stop each per unit; 0 leaves the picture. |
| `tint` | Tint | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  | Green against magenta: positive raises green, negative lowers it, by half a stop per unit; 0 leaves the picture. |

## alpha2.effect.lut-3d

3D LUT, in the group Color, version 1. Compose name: `lut-3d`.

Recolors the picture through a 3D lookup table, the .cube file given as its lut resource: each straight sRGB-encoded color is looked up with trilinear interpolation, colors outside the table's domain clamped to its edge. Alpha is kept.

Resources: `lut` (lut3d).

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `strength` | Strength | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far each color moves toward its LUT result: 0 leaves the picture, 1 is the full LUT. |

## alpha2.effect.invert

Invert, in the group Color, version 1. Compose name: `invert`.

Turns the picture into its negative: each sRGB-encoded channel becomes one minus itself. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far each channel moves toward its inverse: 0 leaves the picture, 1 is the full negative. |

## alpha2.effect.black-and-white

Black & White, in the group Color, version 1. Compose name: `black-and-white`.

Turns the picture gray from a weighted sum of its red, green and blue in linear light, clamped to 0..1 and encoded back to sRGB; the default weights are the BT.709 luminance. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far the picture moves toward the gray version: 0 leaves it, 1 is fully black and white. |
| `red` | Red | `float` | -2 to 3 | 0.01 | `0.2126` | normalized | yes |  | Weight of the red channel (linear light) in the gray: higher makes reds lighter, negative makes them darker. |
| `green` | Green | `float` | -2 to 3 | 0.01 | `0.7152` | normalized | yes |  | Weight of the green channel (linear light) in the gray: higher makes greens lighter, negative makes them darker. |
| `blue` | Blue | `float` | -2 to 3 | 0.01 | `0.0722` | normalized | yes |  | Weight of the blue channel (linear light) in the gray: higher makes blues lighter, negative makes them darker. |

## alpha2.effect.sepia

Sepia, in the group Color, version 1. Compose name: `sepia`.

Tones the picture warm brown with the common sepia matrix on sRGB-encoded values; white becomes a pale cream. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far the picture moves toward the sepia tone: 0 leaves it, 1 is full sepia. |

## alpha2.effect.duotone

Duotone, in the group Color, version 1. Compose name: `duotone`.

Recolors the picture with two colors: each pixel's gray (BT.709 luminance, sRGB-encoded) picks a color on a straight blend from `shadows` at black to `highlights` at white. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shadows` | Shadows | `color` |  |  | `[0.08,0.05,0.25,1]` | color | yes |  | Color that black maps to, straight sRGB; its alpha is not used. |
| `highlights` | Highlights | `color` |  |  | `[1,0.85,0.55,1]` | color | yes |  | Color that white maps to, straight sRGB; its alpha is not used. |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far the picture moves toward the two-tone version: 0 leaves it, 1 is fully duotone. |

## alpha2.effect.gradient-map

Gradient Map, in the group Color, version 1. Compose name: `gradient-map`.

Recolors the picture through a three-color gradient: each pixel's gray (BT.709 luminance, sRGB-encoded) picks a color blended from `shadows` at black through `midtones` at `midpoint` to `highlights` at white. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shadows` | Shadows | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color that black maps to, straight sRGB; its alpha is not used. |
| `midtones` | Midtones | `color` |  |  | `[0.5,0.5,0.5,1]` | color | yes |  | Color that the gray at `midpoint` maps to, straight sRGB; its alpha is not used. |
| `highlights` | Highlights | `color` |  |  | `[1,1,1,1]` | color | yes |  | Color that white maps to, straight sRGB; its alpha is not used. |
| `midpoint` | Midpoint | `float` | 0.05 to 0.95 | 0.01 | `0.5` | normalized | yes |  | Gray level, from 0 black to 1 white on the sRGB-encoded scale, that maps exactly to `midtones`. |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far the picture moves toward the mapped colors: 0 leaves it, 1 is fully mapped. |

## alpha2.effect.posterize

Posterize, in the group Color, version 1. Compose name: `posterize`.

Reduces the colors to flat bands by rounding each sRGB-encoded channel to the nearest of `levels` values. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `levels` | Levels | `float` | 2 to 64 | 1 | `6` | normalized | yes |  | Number of evenly spaced values each channel keeps, black and full intensity included; rounded to a whole number, 2 leaves each channel only off or on. |

## alpha2.effect.threshold

Threshold, in the group Color, version 1. Compose name: `threshold`.

Turns the picture pure black and white: pixels whose gray (BT.709 luminance, sRGB-encoded) is above `level` become white, the others black. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `level` | Level | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Gray level, from 0 black to 1 white on the sRGB-encoded scale, above which pixels turn white. |
| `softness` | Softness | `float` | 0 to 0.5 | 0.01 | `0` | normalized | yes |  | Width of a smooth ramp from black to white centred on `level`; 0 is a hard cut. |

## alpha2.effect.levels

Levels, in the group Color, version 1. Compose name: `levels`.

Remaps tones on sRGB-encoded values, for all channels or one: the input range is stretched to 0..1, bent by a gamma and placed in the output range. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `channel` | Channel | `enum` |  |  | `0` | enum | no | `all` (0), `red` (1), `green` (2), `blue` (3) | Channels to change: `all` applies the same levels to red, green and blue; `red`, `green` or `blue` changes that channel alone. |
| `input_black` | Input Black | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  | Input value that becomes `output_black`; darker values are clipped to it. |
| `input_white` | Input White | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | Input value that becomes `output_white`; brighter values are clipped to it. |
| `gamma` | Gamma | `float` | 0.1 to 10 | 0.01 | `1` | normalized | yes |  | Midtone curve between the input points: above 1 brightens the midtones, below 1 darkens them, 1 is a straight line. |
| `output_black` | Output Black | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  | Output value for `input_black` and below; raising it lifts the blacks. |
| `output_white` | Output White | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | Output value for `input_white` and above; lowering it dims the whites. |

## alpha2.effect.hue-saturation

Hue/Saturation, in the group Color, version 1. Compose name: `hue-saturation`.

Rotates hue and scales saturation in HSV on sRGB-encoded values, then mixes the result toward white or black. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `hue` | Hue | `float` | -180 to 180 | 1 | `0` | degrees | yes |  | Hue rotation in degrees around the color wheel: positive turns red toward yellow and green, negative toward magenta and blue; 0 leaves the picture. |
| `saturation` | Saturation | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  | Relative HSV saturation change: 0 leaves the picture, 1 doubles it (capped at full), -1 removes all color, leaving each pixel the gray of its largest channel, brighter than a luminance black and white. |
| `lightness` | Lightness | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  | Mix toward white (positive) or black (negative): 1 is all white, -1 all black, 0 leaves the picture. |

## alpha2.effect.vibrance

Vibrance, in the group Color, version 1. Compose name: `vibrance`.

Raises or lowers saturation mostly in muted colors, protecting colors that are already strong; works on sRGB-encoded values around their BT.709 luminance. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  | Saturation change weighted by how muted each color is: positive adds color, negative removes it, fully saturated colors are left as they are; 0 leaves the picture. |

## alpha2.effect.channel-mixer

Channel Mixer, in the group Color, version 1. Compose name: `channel-mixer`.

Rebuilds each output channel as a weighted sum of the input red, green and blue plus a constant, on sRGB-encoded values. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `red` | Red | `vec4` | -2 to 2 | 0.01 | `[1,0,0,0]` | normalized | yes |  | Output red as weights of input red (x), green (y) and blue (z) plus a constant (w); [1, 0, 0, 0] leaves red as it is. |
| `green` | Green | `vec4` | -2 to 2 | 0.01 | `[0,1,0,0]` | normalized | yes |  | Output green as weights of input red (x), green (y) and blue (z) plus a constant (w); [0, 1, 0, 0] leaves green as it is. |
| `blue` | Blue | `vec4` | -2 to 2 | 0.01 | `[0,0,1,0]` | normalized | yes |  | Output blue as weights of input red (x), green (y) and blue (z) plus a constant (w); [0, 0, 1, 0] leaves blue as it is. |
| `monochrome` | Monochrome | `bool` |  |  | `false` | bool | no |  | When true, the output red result is used for all three channels, giving a gray picture. |

## alpha2.effect.lift-gamma-gain

Lift Gamma Gain, in the group Color, version 1. Compose name: `lift-gamma-gain`.

Grades shadows, midtones and highlights with three color wheels on sRGB-encoded values: lift raises the blacks, gamma bends the midtones, gain scales toward the whites. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `lift` | Lift | `vec4` | -1 to 1 | 0.005 | `[0,0,0,0]` | normalized | yes |  | Shadow wheel: per-channel offsets red (x), green (y), blue (z) plus a master (w) added to all three; positive raises the blacks with white held, 0 leaves them. |
| `gamma` | Gamma | `vec4` | -1 to 1 | 0.005 | `[0,0,0,0]` | normalized | yes |  | Midtone wheel: per-channel red (x), green (y), blue (z) plus a master (w) added to all three; positive brightens the midtones, negative darkens them, with black and white held; 0 leaves them. |
| `gain` | Gain | `vec4` | -1 to 1 | 0.005 | `[0,0,0,0]` | normalized | yes |  | Highlight wheel: per-channel red (x), green (y), blue (z) plus a master (w) added to all three; each channel is multiplied by 1 plus its value, so white moves most and black stays; 0 leaves it. |

## alpha2.effect.color-isolate

Color Isolate, in the group Color, version 1. Compose name: `color-isolate`.

Turns every color gray except hues near `hue`, for a color-pop look; nearly gray pixels are never kept. The gray is the BT.709 luminance, sRGB-encoded. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `hue` | Hue | `float` | 0 to 360 | 1 | `120` | degrees | yes |  | Hue to keep, in degrees on the HSV color wheel: 0 red, 60 yellow, 120 green, 180 cyan, 240 blue, 300 magenta. |
| `range` | Range | `float` | 0 to 180 | 1 | `30` | degrees | yes |  | Degrees either side of `hue` within which colors are kept fully. |
| `softness` | Softness | `float` | 0 to 180 | 1 | `20` | degrees | yes |  | Degrees beyond `range` over which kept color fades to gray; 0 is a hard cut. |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How gray the other colors become: 0 leaves the picture, 1 is fully gray. |

## alpha2.effect.solarize

Solarize, in the group Color, version 1. Compose name: `solarize`.

Inverts every sRGB-encoded channel above `threshold` and leaves the rest, like a print exposed to light while developing. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `threshold` | Threshold | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Channel value, from 0 to 1, above which a channel is inverted: 0 inverts every channel above black, 1 leaves the picture. |

## alpha2.effect.fill

Fill, in the group Color, version 1. Compose name: `fill`.

Paints the picture one flat color while keeping its alpha, so shapes and soft edges stay and only their color changes.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  | Fill color, straight sRGB; its alpha scales `amount`, so a half-transparent color fills halfway. |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far the picture moves toward the fill color: 0 leaves it, 1 replaces it (times the color's alpha). |

## alpha2.effect.shadows-highlights

Shadows/Highlights, in the group Color, version 1. Compose name: `shadows-highlights`.

Brightens or darkens the dark and bright tones separately, like the Shadows and Highlights controls of photo editors. Each pixel's sRGB-encoded color is scaled, so hue and saturation stay and pure black and white do not move. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shadows` | Shadows | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  | Positive lifts the dark tones, negative deepens them; 0 leaves them. |
| `highlights` | Highlights | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  | Positive brightens the bright tones, negative pulls them down to recover detail; 0 leaves them. |
| `tonal_width` | Tonal Width | `float` | 0.05 to 1 | 0.01 | `0.5` | normalized | yes |  | How far from each end of the luma range the adjustment reaches: small values touch only the deepest shadows and brightest highlights. |

## alpha2.effect.chroma-key

Chroma Key, in the group Keying, version 1. Compose name: `chroma-key`.

Makes pixels close to `key_color` transparent, for green and blue screens, comparing straight sRGB-encoded colors; edge pixels fade over `softness` and lose the screen's tint.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `key_color` | Key Color | `color` |  |  | `[0,1,0,1]` | color | yes |  | Screen color to remove, straight sRGB as a color picker shows it; its alpha is not used. |
| `threshold` | Threshold | `float` | 0 to 1.7320508 | 0.01 | `0.35` | normalized | yes |  | Color distance from `key_color` within which pixels become fully transparent, in 0..1 channel units (1.73 spans black to white in `rgb`). |
| `softness` | Softness | `float` | 1.1920929e-7 to 1 | 0.01 | `0.1` | normalized | yes |  | Width of the distance band past `threshold` over which pixels fade from transparent back to opaque; small values give a hard edge. |
| `spill_suppression` | Spill Suppression | `float` | 0 to 1 | 0.01 | `0.2` | normalized | yes |  | How far partly keyed edge pixels lose their color toward their gray, removing the screen's tint; 0 keeps their color. |
| `distance_mode` | Distance Mode | `enum` |  |  | `0` | enum | no | `rgb` (0), `chroma` (1) | How color distance is measured: `rgb` compares the whole color; `chroma` compares only blue and red minus the luminance, so a shift of all channels by the same amount does not change it. |

## alpha2.effect.luma-key

Luma Key, in the group Keying, version 1. Compose name: `luma-key`.

Makes the dark or the bright parts of the picture transparent by their gray (BT.709 luminance, sRGB-encoded); colors are kept and only alpha falls.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `key_out` | Key Out | `enum` |  |  | `0` | enum | no | `dark` (0), `bright` (1) | Which end is removed: `dark` removes pixels whose gray is below `threshold`, `bright` removes pixels whose gray is above 1 minus `threshold`. |
| `threshold` | Threshold | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Gray distance from black (`dark`) or from white (`bright`), on a 0 to 1 scale, within which pixels become fully transparent. |
| `softness` | Softness | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Width of the gray band past `threshold` over which pixels fade back to opaque; 0 is a hard cut. |

## alpha2.effect.spill-suppress

Spill Suppress, in the group Keying, version 1. Compose name: `spill-suppress`.

Removes the green or blue cast a screen leaves on a keyed subject: the screen's channel is held at most at the average of the other two, on sRGB-encoded values. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `screen` | Screen | `enum` |  |  | `0` | enum | no | `green` (0), `blue` (1) | Screen color whose spill is removed: `green` limits the green channel, `blue` the blue channel. |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How much of the limit applies: 0 leaves the picture, 1 limits the channel fully. |

## alpha2.effect.alpha-adjust

Alpha Adjust, in the group Keying, version 1. Compose name: `alpha-adjust`.

Applies levels to alpha alone: the alpha between `black` and `white` is stretched to fully transparent through fully opaque, curved by a gamma and optionally inverted. Color is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `black` | Black | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  | Alpha at or below which pixels become fully transparent. |
| `white` | White | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | Alpha at or above which pixels become fully opaque. |
| `gamma` | Gamma | `float` | 0.1 to 10 | 0.01 | `1` | normalized | yes |  | Curve on the stretched alpha: above 1 makes partly transparent pixels more opaque, below 1 more transparent, 1 is a straight line. |
| `invert` | Invert | `bool` |  |  | `false` | bool | no |  | When true, the alpha is inverted last: transparent pixels become opaque black and opaque ones transparent. |

## alpha2.effect.matte-choker

Matte Choker, in the group Keying, version 1. Compose name: `matte-choker`.

Shrinks or spreads the edges of the picture's alpha by sampling a ring around each pixel; a spread edge takes the color of the pixels it grows from.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `choke` | Choke | `float` | -1 to 1 | 0.01 | `0.5` | normalized | yes |  | Positive shrinks the matte toward the lowest alpha within `radius`, negative spreads it toward the highest; the size of the value mixes from the original (0) to the full change (1 or -1). |
| `radius` | Radius | `float` | 0 to 0.03 | 0.0005 | `0.003` | normalized | yes |  | How far around each pixel the alpha is sampled, which is how far an edge can move, as a fraction of the output height; 0 changes nothing. |

## alpha2.effect.set-matte

Set Matte, in the group Keying, version 1. Compose name: `set-matte`.

Keeps the picture only where its matte input covers it, by the matte's alpha or luminance, like a track matte; color and alpha are scaled together.

Image inputs: `matte`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `alpha` (0), `luma` (1) | What of the matte covers: `alpha` uses its alpha; `luma` uses its BT.709 luminance in linear light times its alpha, so white covers and black hides. |
| `invert` | Invert | `bool` |  |  | `false` | bool | no |  | When true, the coverage is inverted: the picture shows where the matte does not cover it. |

## alpha2.effect.gaussian-blur

Gaussian Blur, in the group Blur & Sharpen, version 1. Compose name: `gaussian-blur`.

Blurs the picture with a Gaussian of the same width in every direction.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `radius` | Radius | `float` | 0 to 1 | 0.001 | `0.012` | normalized | yes |  | Twice the standard deviation of the blur, as a fraction of the picture's shorter side; 0 leaves the picture as it is. |

## alpha2.effect.sharpen

Sharpen, in the group Blur & Sharpen, version 1. Compose name: `sharpen`.

Sharpens fine detail by pushing each pixel's straight sRGB-encoded color away from the average of its four neighbours one project pixel away. Transparent neighbours are left out of the average and alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 3 | 0.01 | `0.6` | normalized | yes |  | How far each pixel is pushed away from the average of its neighbours: 0 leaves the picture as it is, higher values give stronger, harder edges. |

## alpha2.effect.directional-blur

Directional Blur, in the group Blur & Sharpen, version 1. Compose name: `directional-blur`.

Blurs the picture along one straight line only, like motion blur, with a Gaussian spread in both directions along the line. Alpha is blurred with the color.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `length` | Length | `float` | 0 to 0.5 | 0.001 | `0.02` | normalized | yes |  | Twice the standard deviation of the blur along its line, as a fraction of the picture's shorter side; 0 leaves the picture as it is. |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  | Direction of the streak in degrees, counter-clockwise on screen from horizontal: 0 is horizontal, 90 vertical. The blur is symmetric, so an angle and the angle plus 180 look the same. |

## alpha2.effect.radial-blur

Radial Blur, in the group Blur & Sharpen, version 1. Compose name: `radial-blur`.

Blurs the picture outward from a centre (`zoom`) or around it (`spin`); the blur grows with distance from the centre and pixels at the centre stay sharp.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `zoom` (0), `spin` (1) | `zoom` streaks the picture along lines out from the centre, like a fast zoom; `spin` smears it along circles around the centre, like a fast rotation. |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Length of the `zoom` streak as a fraction of each pixel's distance from the centre, split evenly inward and outward; 0 leaves the picture as it is. Not used by `spin`. |
| `angle` | Angle | `float` | 0 to 90 | 1 | `10` | degrees | yes |  | Width in degrees of the `spin` arc, split evenly clockwise and counter-clockwise; 0 leaves the picture as it is. Not used by `zoom`. |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Centre of the zoom or spin as [x, y] fractions of the picture, from (0, 0) at the top-left corner to (1, 1) at the bottom-right. |

## alpha2.effect.unsharp-mask

Unsharp Mask, in the group Blur & Sharpen, version 1. Compose name: `unsharp-mask`.

Sharpens the picture by pushing each pixel's straight sRGB-encoded color away from a Gaussian-blurred copy of the picture. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 5 | 0.01 | `1` | normalized | yes |  | How strongly the difference from the blurred copy is added: 0 leaves the picture as it is, 1 doubles the detail. |
| `radius` | Radius | `float` | 0 to 0.1 | 0.0005 | `0.004` | normalized | yes |  | Twice the standard deviation of the blur the picture is compared with, as a fraction of the picture's shorter side: small values sharpen fine detail, large values boost local contrast. |
| `threshold` | Threshold | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  | Detail whose luminance difference from the blurred copy is below this value is sharpened less, fading to none at no difference, so noise and smooth gradients are spared; 0 sharpens everything. |

## alpha2.effect.tilt-shift

Tilt Shift, in the group Blur & Sharpen, version 1. Compose name: `tilt-shift`.

Gives a miniature look: a straight band stays sharp and the picture blurs more and more with distance from it on both sides.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `blur` | Blur | `float` | 0 to 0.2 | 0.001 | `0.02` | normalized | yes |  | Twice the standard deviation of the strongest blur, reached at the end of `falloff`, as a fraction of the picture's shorter side; 0 leaves the picture as it is. |
| `position` | Position | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Height of the sharp band's centre line where it crosses the middle of the picture, from 0 at the top to 1 at the bottom. |
| `angle` | Angle | `float` | -90 to 90 | 1 | `0` | degrees | yes |  | Tilt of the sharp band in degrees, counter-clockwise on screen: 0 is horizontal, 90 vertical. |
| `focus` | Focus | `float` | 0 to 1 | 0.01 | `0.15` | normalized | yes |  | Full width of the sharp band, measured across it, as a fraction of the picture's height. |
| `falloff` | Falloff | `float` | 0.001 to 1 | 0.005 | `0.25` | normalized | yes |  | Distance beyond each edge of the sharp band over which the blur grows to full strength, as a fraction of the picture's height. |

## alpha2.effect.lens-blur

Lens Blur, in the group Blur & Sharpen, version 1. Compose name: `lens-blur`.

Blurs the picture over a round disc, like an out-of-focus camera lens, and can let bright spots bloom into bokeh discs. Alpha is blurred with the color.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `radius` | Radius | `float` | 0 to 0.02 | 0.0005 | `0.008` | normalized | yes |  | Radius of the round blur, as a fraction of the picture's height; 0 leaves the picture as it is. |
| `highlights` | Highlights | `float` | 0 to 10 | 0.01 | `0` | normalized | yes |  | How much more bright areas count than dark ones: 0 is an even blur, higher values make bright spots spread into distinct bokeh discs. |

## alpha2.effect.surface-blur

Surface Blur, in the group Blur & Sharpen, version 1. Compose name: `surface-blur`.

Smooths flat areas such as skin or sky while keeping edges sharp: each pixel is averaged only with nearby pixels of similar color and alpha.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `radius` | Radius | `float` | 0 to 0.02 | 0.0005 | `0.004` | normalized | yes |  | How far the blur reaches, as a fraction of the picture's height; 0 leaves the picture as it is. |
| `threshold` | Threshold | `float` | 0.001 to 1 | 0.005 | `0.1` | normalized | yes |  | How different in color and alpha a neighbour may be and still be blended in: low values smooth only near-equal areas and keep edges crisp, high values blur across edges like a plain blur. |

## alpha2.effect.vignette

Vignette, in the group Stylize, version 1. Compose name: `vignette`.

Darkens the picture toward its edges and corners by scaling its sRGB-encoded color down, or fades it toward `color`. By default the shape follows the picture's aspect, so it is oval on a wide picture; `roundness` makes it a circle and `center` moves it. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.45` | normalized | yes |  | How dark the outside gets: 0 leaves the picture as it is, 1 fades it to black. |
| `radius` | Radius | `float` | 0 to 1.5 | 0.01 | `0.72` | normalized | yes |  | Distance from the centre where the darkening is half done, as a fraction of the centre-to-corner distance: 1 puts it at the corners. |
| `softness` | Softness | `float` | 0.01 to 1 | 0.01 | `0.45` | normalized | yes |  | Half the width of the fade from untouched to fully darkened, in the same unit as `radius`: small values give a hard edge. |
| `center` | Center | `vec2` | -0.5 to 1.5 | 0.01 | `[0.5,0.5]` | normalized | yes |  | The vignette's centre in picture fractions, (0, 0) top-left and (1, 1) bottom-right; distances are measured from it. |
| `roundness` | Roundness | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  | Shape of the vignette: 0 follows the picture's aspect (oval on a wide picture), 1 is a circle; between blends the two. |
| `color` | Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color the outside fades toward, its alpha a strength; black darkens as without it. |

## alpha2.effect.glow

Glow, in the group Stylize, version 1. Compose name: `glow`.

Adds a soft glow around the bright parts: what each sRGB-encoded channel has above `threshold` is blurred, tinted by `color` and added back. Alpha is kept, so the glow does not spread into transparent areas.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `threshold` | Threshold | `float` | 0 to 1 | 0.01 | `0.6` | normalized | yes |  | Channel value, from 0 to 1 on sRGB-encoded values, above which a channel adds to the glow; 0 makes the whole picture glow, 1 none of it. |
| `intensity` | Intensity | `float` | 0 to 3 | 0.01 | `0.8` | normalized | yes |  | Strength of the glow added back: 0 adds nothing, higher values brighten it, clipped at white. |
| `radius` | Radius | `float` | 0 to 0.06 | 0.001 | `0.012` | normalized | yes |  | Twice the standard deviation of the glow's blur, as a fraction of the picture's shorter side; 0 adds the bright parts unblurred. |
| `knee` | Knee | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  | Width of brightness over which the glow fades in around `threshold`, starting half of it below; 0 is a hard threshold. It counts up to twice `threshold`, so black never glows. |
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  | Tint of the glow added back, its alpha a strength; white keeps the picture's own colors. |

## alpha2.effect.film-grain

Film Grain, in the group Stylize, version 1. Compose name: `film-grain`.

Adds random grain over the picture, monochrome unless `colored` is set, with a new pattern at every point in time. Works on straight sRGB-encoded color; alpha is kept and fully transparent pixels stay clear.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.18` | normalized | yes |  | Strength of the grain: each grain brightens or darkens all channels by up to half this value; 0 leaves the picture as it is. |
| `size` | Size | `float` | 0.5 to 6 | 0.01 | `1.4` | normalized | yes |  | Width of one grain in project pixels, so a half-scale preview shows the same grain at half the pixel count. |
| `colored` | Colored | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  | How far each channel takes its own grain: 0 is monochrome grain, 1 independent grain per channel. |
| `response` | Response | `float` | 0 to 1 | 0.01 | `0` | normalized | yes |  | How far the grain follows the tones: 0 is uniform, 1 strongest in the mid-tones and none in pure black and white. |

## alpha2.effect.rgb-split

RGB Split, in the group Stylize, version 1. Compose name: `rgb-split`.

Separates the red and blue channels into offset copies, like chromatic aberration; green stays in place. Alpha covers all three copies.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `linear` (0), `radial` (1) | `linear` shifts the red and blue copies in opposite directions along `angle`; `radial` shrinks the red copy toward the centre and enlarges the blue copy, so the split grows toward the edges. |
| `amount` | Amount | `float` | 0 to 0.05 | 0.0005 | `0.005` | normalized | yes |  | How far the channels separate: in `linear`, each copy's shift as a fraction of the picture's height; in `radial`, the shift grows from 0 at the centre to twice this fraction of the picture's size at its edges. |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  | Direction the blue copy moves in `linear` mode, in degrees counter-clockwise on screen from rightward; the red copy moves the opposite way. Not used by `radial`. |

## alpha2.effect.glitch

Glitch, in the group Stylize, version 1. Compose name: `glitch`.

Makes random horizontal rows of the picture jump sideways with their red and blue channels split apart, changing pattern over time like a damaged digital signal.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Share of rows that jump (half of this value) and how far they jump (up to a tenth of the picture's width at 1); 0 leaves the picture as it is. |
| `block_size` | Block Size | `float` | 0.005 to 0.5 | 0.005 | `0.05` | normalized | yes |  | Height of each row of blocks, as a fraction of the picture's height. |
| `speed` | Speed | `float` | 0 to 60 | 1 | `10` | normalized | yes |  | New random patterns per second; 0 holds one pattern still. |
| `color_split` | Color Split | `float` | 0 to 0.05 | 0.0005 | `0.01` | normalized | yes |  | How far red shifts left and blue shifts right in jumping rows, as a fraction of the picture's height; 0 keeps the colors together. |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  | Picks a different random pattern; rounded to a whole number. |

## alpha2.effect.crt

CRT, in the group Stylize, version 1. Compose name: `crt`.

Makes the picture look like an old tube screen: curved glass, scanlines, an aperture mask and darkened corners. Mask stripes are one output pixel wide, so a half-scale preview shows them at a different density than the export.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `curvature` | Curvature | `float` | 0 to 0.5 | 0.01 | `0.1` | normalized | yes |  | How much the picture bulges like a curved tube; 0 keeps it flat. Corners that bend past the frame turn transparent. |
| `scanlines` | Scanlines | `float` | 0 to 1 | 0.01 | `0.35` | normalized | yes |  | Darkness of the gaps between scanlines: 0 draws no lines, 1 makes the gaps black. |
| `line_count` | Line Count | `float` | 50 to 1080 | 1 | `240` | normalized | yes |  | Number of scanlines over the picture's height, capped at one per two output pixel rows. |
| `mask` | Mask | `float` | 0 to 1 | 0.01 | `0.2` | normalized | yes |  | Strength of the aperture mask, which dims two of the three color channels in each output pixel column to form red, green and blue stripes; 0 draws no mask. |
| `vignette` | Vignette | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  | How much the corners darken: 0 not at all, 1 to black. |

## alpha2.effect.vhs

VHS, in the group Stylize, version 1. Compose name: `vhs`.

Makes the picture look like worn video tape: wobbling rows, a rolling tracking band that tears rows, color bleeding to the right and flickering grain, all moving over time. Bleed and grain are measured in output pixels, so a half-scale preview bleeds relatively twice as far.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Strength of the sideways row wobble, of the tearing inside the tracking band and of the band's brightening; 0 turns them off. |
| `noise` | Noise | `float` | 0 to 1 | 0.01 | `0.15` | normalized | yes |  | Strength of the flickering grain, one grain per output pixel; 0 draws no grain. |
| `bleed` | Bleed | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | How much color is taken from a smear a few output pixels to the left, so colors trail to the right of their shapes: 0 keeps colors in place, 1 takes all of it from the smear. |
| `speed` | Speed | `float` | 0 to 10 | 0.05 | `1` | normalized | yes |  | How fast the wobble, the tracking band and the grain change; at 1 the band rolls from top to bottom every 10 seconds, and 0 freezes everything. |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  | Picks a different random pattern; rounded to a whole number. |

## alpha2.effect.halftone

Halftone, in the group Stylize, version 1. Compose name: `halftone`.

Redraws the picture as a printed grid of round dots, each sized by the color at its cell's centre; `mono` mode prints `ink` on `paper`. The source's alpha is kept, scaled by the ink and paper alphas.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `mono` (0), `color` (1) | `mono` draws black dots on white paper, larger where the picture is darker; `color` draws red, green and blue dots on black, each larger where its channel is brighter. |
| `cells` | Cells | `float` | 10 to 400 | 1 | `80` | normalized | yes |  | Number of dot cells across the picture's width; fewer cells give larger dots. |
| `angle` | Angle | `float` | -90 to 90 | 1 | `45` | degrees | yes |  | Rotation of the dot grid in degrees, counter-clockwise on screen: 0 lines the dots up in rows and columns, 45 on diagonals. |
| `ink` | Ink | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color of the dots in `mono` mode; its alpha is the dots' opacity. |
| `paper` | Paper | `color` |  |  | `[1,1,1,1]` | color | yes |  | Color between the dots in `mono` mode; alpha 0 leaves only the dots. |

## alpha2.effect.emboss

Emboss, in the group Stylize, version 1. Compose name: `emboss`.

Turns the picture into a gray relief by comparing the brightness on either side of each pixel along one direction; the edges of transparent areas stand out too. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `angle` | Angle | `float` | -360 to 360 | 1 | `135` | degrees | yes |  | Direction of the relief in degrees, counter-clockwise on screen from rightward (135 is up-left): edges where the picture gets brighter toward this direction turn light, edges where it gets darker turn dark. |
| `distance` | Distance | `float` | 0 to 0.01 | 0.0001 | `0.0015` | normalized | yes |  | Distance from each pixel to the two points it compares, as a fraction of the picture's height; larger values give wider ridges. |
| `strength` | Strength | `float` | 0 to 5 | 0.01 | `1` | normalized | yes |  | Multiplies the relief: 0 gives flat mid gray (or the unchanged colors with `keep_color`). |
| `keep_color` | Keep Color | `bool` |  |  | `false` | bool | no |  | When true, the relief is added to the picture's own colors instead of to mid gray. |

## alpha2.effect.edge-detect

Edge Detect, in the group Stylize, version 1. Compose name: `edge-detect`.

Draws the picture's edges as bright lines on black, using a Sobel filter that also finds the edges of transparent areas. Alpha is kept unless `invert` is on.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `width` | Width | `float` | 0.0002 to 0.01 | 0.0001 | `0.001` | normalized | yes |  | Distance between the compared samples, as a fraction of the picture's height; larger values give thicker lines. |
| `strength` | Strength | `float` | 0 to 5 | 0.01 | `1` | normalized | yes |  | Multiplies the brightness of the lines; 0 gives black (white when inverted). |
| `invert` | Invert | `bool` |  |  | `false` | bool | no |  | When true, draws dark lines on white and makes the whole picture opaque. |
| `colored` | Colored | `bool` |  |  | `false` | bool | no |  | When true, each color channel keeps its own edges, giving colored lines instead of gray ones. |

## alpha2.effect.drop-shadow

Drop Shadow, in the group Stylize, version 1. Compose name: `drop-shadow`.

Draws a blurred, offset copy of the picture's alpha in a solid color under the picture. It is applied before the clip's transform, so the shadow moves and rotates with the clip.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Shadow color as straight sRGB RGBA; its alpha multiplies `opacity`. |
| `opacity` | Opacity | `float` | 0 to 1 | 0.01 | `0.6` | normalized | yes |  | Opacity of the shadow: 0 hides it, 1 makes it as solid as the picture's alpha. |
| `angle` | Angle | `float` | -360 to 360 | 1 | `-45` | degrees | yes |  | Direction the shadow is moved in degrees, counter-clockwise on screen from rightward: 0 is right, 90 up, -45 down-right. |
| `distance` | Distance | `float` | 0 to 0.2 | 0.0005 | `0.01` | normalized | yes |  | How far the shadow is moved, as a fraction of the picture's shorter side. |
| `softness` | Softness | `float` | 0 to 0.2 | 0.0005 | `0.01` | normalized | yes |  | Twice the standard deviation of the shadow's blur, as a fraction of the picture's shorter side; 0 gives a hard shadow. |
| `shadow_only` | Shadow Only | `bool` |  |  | `false` | bool | no |  | When true, draws only the shadow and leaves the picture out. |

## alpha2.effect.outline

Outline, in the group Stylize, version 1. Compose name: `outline`.

Draws a solid stroke around the outside of the picture's visible shapes, under the picture, so it shows only where the picture is transparent. Useful on text and cutouts.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  | Stroke color as straight sRGB RGBA; its alpha sets the stroke's opacity. |
| `width` | Width | `float` | 0 to 0.03 | 0.0005 | `0.004` | normalized | yes |  | How far the stroke reaches outward from the shapes' edges, as a fraction of the picture's height; 0 draws no stroke. |

## alpha2.effect.light-leak

Light Leak, in the group Stylize, version 1. Compose name: `light-leak`.

Screens two soft blobs of colored light over the picture that drift slowly over time, like light leaking into a film camera. Alpha is kept, so transparent pixels stay clear.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `color` | Color | `color` |  |  | `[1,0.55,0.2,1]` | color | yes |  | Color of the light as straight sRGB RGBA; its alpha scales the light's strength. |
| `intensity` | Intensity | `float` | 0 to 2 | 0.01 | `0.6` | normalized | yes |  | Brightness of the light: 0 adds nothing, values above 1 burn the middle of the blobs out to the full color. |
| `position` | Position | `vec2` | -0.5 to 1.5 | 0.01 | `[0.15,0.2]` | normalized | yes |  | Centre of the main blob as [x, y] fractions of the picture, from (0, 0) at the top-left corner to (1, 1) at the bottom-right; values outside 0..1 put it beyond the frame. A smaller second blob sits a quarter of the width to the right and a tenth of the height below. |
| `size` | Size | `float` | 0.05 to 2 | 0.01 | `0.6` | normalized | yes |  | Radius of the blobs, as a fraction of the picture's height. |
| `speed` | Speed | `float` | 0 to 5 | 0.01 | `0.2` | normalized | yes |  | How fast the blobs drift around `position`; 0 holds them still. |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  | Picks a different drift path; rounded to a whole number. |

## alpha2.effect.letterbox

Letterbox, in the group Stylize, version 1. Compose name: `letterbox`.

Covers the picture outside a centred window of a given aspect ratio with solid bars, transparent areas included. It is applied before the clip's transform, so the bars scale with the clip.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `aspect` | Aspect | `float` | 1 to 4 | 0.01 | `2.39` | normalized | yes |  | Width over height of the window left open, such as 2.39 for widescreen cinema: a window wider than the picture gets bars above and below, a narrower one bars at the sides. |
| `color` | Color | `color` |  |  | `[0,0,0,1]` | color | yes |  | Bar color as straight sRGB RGBA; the bars replace the picture, so an alpha below 1 lets what lies under the clip show through them. |

## alpha2.effect.oil-paint

Oil Paint, in the group Stylize, version 1. Compose name: `oil-paint`.

Repaints the picture in flat, painterly patches while keeping edges sharp, using a Kuwahara filter. Alpha is filtered with the color.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `radius` | Radius | `float` | 0 to 0.015 | 0.0005 | `0.004` | normalized | yes |  | Size of the brush patches, as a fraction of the picture's height; 0 leaves the picture as it is. |

## alpha2.effect.glint

Glint, in the group Stylize, version 1. Compose name: `glint`.

Adds star-shaped streaks of light across the bright parts, like a star filter on a lens: what each sRGB-encoded channel has above `threshold` is blurred along each arm's line, tinted by `color` and added back. Alpha is kept, so the streaks do not spread into transparent areas.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `threshold` | Threshold | `float` | 0 to 1 | 0.01 | `0.7` | normalized | yes |  | Channel value, from 0 to 1 on sRGB-encoded values, above which a channel throws streaks; 0 makes the whole picture streak, 1 none of it. |
| `knee` | Knee | `float` | 0 to 1 | 0.01 | `0.1` | normalized | yes |  | Width of brightness over which the streaks fade in around `threshold`, starting half of it below; 0 is a hard threshold. It counts up to twice `threshold`, so black never streaks. |
| `arms` | Arms | `enum` |  |  | `1` | enum | no | `two` (0), `four` (1), `six` (2), `eight` (3) | Number of streaks from each bright point, in opposite pairs spaced evenly around the circle. |
| `length` | Length | `float` | 0 to 0.5 | 0.001 | `0.15` | normalized | yes |  | Twice the standard deviation of each streak's falloff, as a fraction of the picture's shorter side; 0 adds the bright parts without streaks. |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  | Direction of the first pair of streaks in degrees, counter-clockwise on screen from horizontal: 0 is horizontal, 45 a diagonal. |
| `intensity` | Intensity | `float` | 0 to 10 | 0.01 | `2` | normalized | yes |  | Strength of the streaks added back: 0 adds nothing, higher values brighten them, clipped at white. |
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  | Tint of the streaks, its alpha a strength; white keeps the picture's own colors. |

## alpha2.effect.lens-flare

Lens Flare, in the group Stylize, version 1. Compose name: `lens-flare`.

A camera lens flare: a bright core and halo, a faint ring, a horizontal streak and up to eight ghosts along the line from the source through the frame's centre, screened over the picture. Alpha is kept, so the flare shows only where the picture is.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | -1 to 2 | 0.01 | `[0.3,0.3]` | normalized | yes |  | Where the light source is, as [x, y] fractions of the picture from (0, 0) at the top-left corner to (1, 1) at the bottom-right; outside 0..1 the source is off the frame and its ghosts still cross it. |
| `intensity` | Intensity | `float` | 0 to 2 | 0.01 | `1` | normalized | yes |  | Brightness of the whole flare; 0 draws nothing. |
| `size` | Size | `float` | 0.01 to 1 | 0.01 | `0.3` | normalized | yes |  | Scale of every part of the flare; at 1 the halo fades out over about a third of the picture's height from the source. |
| `color` | Color | `color` |  |  | `[1,0.9,0.75,1]` | color | yes |  | Tint multiplied into every part of the flare; its alpha scales the brightness. |
| `streak` | Streak | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  | Brightness of the horizontal streak through the source; 0 draws none. |
| `ghosts` | Ghosts | `float` | 0 to 8 | 1 | `5` | normalized | yes |  | How many of the eight ghosts are drawn, nearest the source first; a fraction fades the last one in. |

## alpha2.effect.light-sweep

Light Sweep, in the group Stylize, version 1. Compose name: `light-sweep`.

A band of light through `center` at `angle`, added to the picture inside its alpha and brighter on the alpha's inner edges, like a glint passing over a logo. Alpha is kept.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | -1 to 2 | 0.01 | `[0.5,0.5]` | normalized | yes |  | A point the middle of the band passes through, as [x, y] fractions of the picture from (0, 0) at the top-left corner; outside 0..1 the band starts or ends off the frame. Key it to sweep the band across. |
| `angle` | Angle | `float` | -360 to 360 | 1 | `30` | degrees | yes |  | Turn of the band in degrees, clockwise; at 0 the band is upright and moves sideways with `center`'s x. |
| `width` | Width | `float` | 0.001 to 2 | 0.01 | `0.2` | normalized | yes |  | Width of the band across, as a fraction of the picture's height. |
| `shape` | Shape | `enum` |  |  | `1` | enum | no | `linear` (0), `smooth` (1), `sharp` (2) | Profile across the band: `linear` falls off evenly to its sides, `smooth` eases out, `sharp` is a solid band with antialiased sides. |
| `intensity` | Intensity | `float` | 0 to 2 | 0.01 | `0.6` | normalized | yes |  | Light added in the middle of the band; 0 adds none. |
| `edge_intensity` | Edge Intensity | `float` | 0 to 4 | 0.01 | `1` | normalized | yes |  | Extra light on the inner edges of the picture's alpha inside the band; an opaque full-frame picture has no such edges. |
| `edge_thickness` | Edge Thickness | `float` | 0 to 0.05 | 0.0005 | `0.005` | normalized | yes |  | How far inside the alpha's edges the extra light reaches, as a fraction of the picture's height; 0 lights no edges. |
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  | Color of the light; its alpha scales it. |

## alpha2.effect.pixelate

Pixelate, in the group Distort, version 1. Compose name: `pixelate`.

Breaks the picture into flat blocks, each filled with the color at its centre, as squares or hexagons.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `blocks` | Blocks | `float` | 2 to 400 | 1 | `48` | normalized | yes |  | How many blocks fit across the picture's width, at least 2; the blocks keep their shape, so the count down the picture follows its aspect ratio. |
| `shape` | Shape | `enum` |  |  | `0` | enum | no | `square` (0), `hexagon` (1) | `square` draws a square grid starting at the top-left corner; `hexagon` draws pointy-top hexagons with one centred on the picture's centre. |

## alpha2.effect.crop

Crop, in the group Distort, version 1. Compose name: `crop`.

Cuts the picture's sides away to transparent, with a soft edge along each cut; the picture does not move or scale. Cuts that meet or cross leave nothing.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `top_left` | Top Left | `vec2` | 0 to 1 | 0.005 | `[0,0]` | normalized | yes |  | How much to cut from the left (x) and the top (y), in fractions of the picture's width and height; 0 cuts nothing. |
| `bottom_right` | Bottom Right | `vec2` | 0 to 1 | 0.005 | `[0,0]` | normalized | yes |  | How much to cut from the right (x) and the bottom (y), measured inward from those edges in fractions of the picture's width and height; 0 cuts nothing. |
| `feather` | Feather | `float` | 0 to 0.2 | 0.002 | `0.004` | normalized | yes |  | Softness of each cut edge: the fade runs this far either side of the cut line, in fractions of the picture's width (left, right) or height (top, bottom). Sides that are not cut stay sharp. |

## alpha2.effect.mirror

Mirror, in the group Distort, version 1. Compose name: `mirror`.

Reflects one half of the picture onto the other, making it symmetric about its vertical or horizontal centre line.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `axis` | Axis | `enum` |  |  | `0` | enum | no | `horizontal` (0), `vertical` (1) | `horizontal` reflects across the vertical centre line, so left and right match; `vertical` reflects across the horizontal centre line, so top and bottom match. |
| `keep_second_half` | Keep Second Half | `bool` |  |  | `false` | bool | no |  | When true, the right (or bottom) half is kept and reflected; when false, the left (or top) half is. |

## alpha2.effect.swirl

Swirl, in the group Distort, version 1. Compose name: `swirl`.

Twists the picture around a centre: most at the centre, easing smoothly to nothing at `radius`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Centre of the twist, in fractions of the picture's width (x, rightward) and height (y, downward) from its top-left corner. |
| `radius` | Radius | `float` | 0 to 2 | 0.01 | `0.4` | normalized | yes |  | Radius of the twisted circle, in picture heights; outside it the picture is untouched. |
| `angle` | Angle | `float` | -1080 to 1080 | 1 | `180` | degrees | yes |  | Turn at the centre, in degrees: positive turns the picture counter-clockwise, negative clockwise. The turn eases to 0 at `radius`. |
| `edge` | Edge | `enum` |  |  | `0` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.bulge

Bulge, in the group Distort, version 1. Compose name: `bulge`.

Magnifies or pinches the picture inside a circle around a centre, returning smoothly to normal at `radius`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Centre of the bulge, in fractions of the picture's width (x, rightward) and height (y, downward) from its top-left corner. |
| `radius` | Radius | `float` | 0 to 2 | 0.01 | `0.4` | normalized | yes |  | Radius of the affected circle, in picture heights; outside it the picture is untouched. |
| `strength` | Strength | `float` | -1 to 1 | 0.01 | `0.5` | normalized | yes |  | Positive magnifies the middle (4x at the centre at 1), negative pinches it (about 0.57x at -1); 0 leaves the picture as it is. |
| `edge` | Edge | `enum` |  |  | `0` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.wave-warp

Wave Warp, in the group Distort, version 1. Compose name: `wave-warp`.

Bends the picture with a wave travelling in one direction, shifting pixels across it; the wave is a sine unless `wave` names another shape. Reads the time: the wave moves when `speed` is not 0.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 0.2 | 0.0005 | `0.01` | normalized | yes |  | How far pixels shift at a crest, in picture heights; 0 leaves the picture as it is. |
| `wavelength` | Wavelength | `float` | 0.01 to 2 | 0.01 | `0.2` | normalized | yes |  | Distance between crests, in picture heights. |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  | Direction the wave travels, in degrees counter-clockwise from rightward: 0 travels right, 90 up. Pixels shift at right angles to it. |
| `speed` | Speed | `float` | -10 to 10 | 0.05 | `0` | normalized | yes |  | Wave cycles per second: positive moves the crests toward `angle`, negative the other way, 0 holds them still. |
| `phase` | Phase | `float` | -360 to 360 | 1 | `0` | degrees | yes |  | Shifts the wave by part of a cycle, in degrees (360 is one wavelength); positive moves the crests back against `angle`. |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |
| `wave` | Wave | `enum` |  |  | `0` | enum | no | `sine` (0), `square` (1), `triangle` (2), `sawtooth` (3), `noise` (4) | Shape of the wave: `square` shifts whole half-wavelength bands one way then the other, `sawtooth` ramps and drops back, `noise` shifts each half-wavelength band by its own random amount. Band edges are smoothed over one pixel. |

## alpha2.effect.ripple

Ripple, in the group Distort, version 1. Compose name: `ripple`.

Sends circular ripples out of a centre, pushing pixels toward and away from it, fading with distance. Reads the time: the rings move when `speed` is not 0.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Centre the rings spread from, in fractions of the picture's width (x, rightward) and height (y, downward) from its top-left corner. |
| `amplitude` | Amplitude | `float` | 0 to 0.1 | 0.0005 | `0.01` | normalized | yes |  | How far pixels move toward or away from the centre at a crest, in picture heights. |
| `wavelength` | Wavelength | `float` | 0.005 to 1 | 0.001 | `0.05` | normalized | yes |  | Distance between rings, in picture heights. |
| `speed` | Speed | `float` | -10 to 10 | 0.05 | `1` | normalized | yes |  | Ring cycles per second: positive moves the rings outward, negative inward, 0 holds them still. |
| `decay` | Decay | `float` | 0 to 10 | 0.01 | `2` | normalized | yes |  | How fast the rings fade with distance from the centre: their strength is multiplied by e^(-decay x distance), distance in picture heights; 0 keeps them full everywhere. |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.lens-distortion

Lens Distortion, in the group Distort, version 1. Compose name: `lens-distortion`.

Bends the picture about its centre like a camera lens (the Brown-Conrady radial model), as barrel or pincushion distortion, then zooms it.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `k1` | K1 | `float` | -1 to 1 | 0.01 | `0.2` | normalized | yes |  | Main radial distortion, with the corners at radius 1: positive is barrel distortion (straight lines bow outward, the picture squeezes toward the centre), negative is pincushion (lines bow inward). |
| `k2` | K2 | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  | Higher-order radial distortion acting mostly near the edges and corners, with the same sense as `k1`; shapes how the distortion grows outward. |
| `zoom` | Zoom | `float` | 0.5 to 2 | 0.01 | `1` | normalized | yes |  | Scales the result about the centre: above 1 enlarges it, below 1 shrinks it. |
| `edge` | Edge | `enum` |  |  | `0` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.polar-coordinates

Polar Coordinates, in the group Distort, version 1. Compose name: `polar-coordinates`.

Wraps the picture around its centre into a disc, or unwraps a disc into a rectangle, by swapping rectangular and polar coordinates.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `mode` | Mode | `enum` |  |  | `0` | enum | no | `rect_to_polar` (0), `polar_to_rect` (1) | `rect_to_polar` wraps the picture into a disc: its top edge meets at the centre, its bottom edge forms the rim touching the frame's sides, and left to right runs clockwise from straight below the centre. `polar_to_rect` unwraps such a disc back into a rectangle. |
| `amount` | Amount | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far the warp goes, from the untouched picture at 0 to the full mapping at 1; values between bend part way rather than cross-fade. |
| `edge` | Edge | `enum` |  |  | `0` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.offset

Offset, in the group Distort, version 1. Compose name: `offset`.

Shifts the picture across the frame; what moves out on one side comes back per `edge`, by default wrapping in from the opposite side.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `shift` | Shift | `vec2` | -1 to 1 | 0.001 | `[0,0]` | normalized | yes |  | Distance to move, in fractions of the picture's width (x, positive right) and height (y, positive down). |
| `edge` | Edge | `enum` |  |  | `2` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.corner-pin

Corner Pin, in the group Distort, version 1. Compose name: `corner-pin`.

Warps the picture in perspective so its four corners land on four chosen points; everything outside the resulting shape is transparent.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `top_left` | Top Left | `vec2` | -1 to 2 | 0.001 | `[0,0]` | normalized | yes |  | Where the picture's top-left corner lands, in fractions of the frame's width (x, rightward) and height (y, downward) from its top-left corner; values outside 0 to 1 lie beyond the frame. |
| `top_right` | Top Right | `vec2` | -1 to 2 | 0.001 | `[1,0]` | normalized | yes |  | Where the picture's top-right corner lands, in fractions of the frame's width (x, rightward) and height (y, downward) from its top-left corner; values outside 0 to 1 lie beyond the frame. |
| `bottom_right` | Bottom Right | `vec2` | -1 to 2 | 0.001 | `[1,1]` | normalized | yes |  | Where the picture's bottom-right corner lands, in fractions of the frame's width (x, rightward) and height (y, downward) from its top-left corner; values outside 0 to 1 lie beyond the frame. |
| `bottom_left` | Bottom Left | `vec2` | -1 to 2 | 0.001 | `[0,1]` | normalized | yes |  | Where the picture's bottom-left corner lands, in fractions of the frame's width (x, rightward) and height (y, downward) from its top-left corner; values outside 0 to 1 lie beyond the frame. |

## alpha2.effect.shake

Shake, in the group Distort, version 1. Compose name: `shake`.

Moves, turns and zooms the whole picture by smooth random noise, like a handheld camera; every pixel moves alike. Reads the time.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amplitude` | Amplitude | `float` | 0 to 0.2 | 0.0005 | `0.02` | normalized | yes |  | Largest shift in each direction, in picture heights; 0 turns the movement off. |
| `frequency` | Frequency | `float` | 0.1 to 30 | 0.1 | `8` | normalized | yes |  | How many new random positions per second the shake passes through; higher shakes faster. |
| `rotation` | Rotation | `float` | 0 to 30 | 1 | `0` | degrees | yes |  | Largest turn either way, in degrees; 0 keeps the picture level. |
| `zoom` | Zoom | `float` | 1 to 2 | 0.005 | `1.05` | normalized | yes |  | Constant magnification about the centre that keeps the moving edges out of view; 1 adds none. |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  | Picks a different shake for each whole number. |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.turbulent-displace

Turbulent Displace, in the group Distort, version 1. Compose name: `turbulent-displace`.

Warps the picture with fractal noise, moving each pixel by its own random offset, like heat haze. Reads the time: the noise drifts when `evolution` is not 0.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `amount` | Amount | `float` | 0 to 0.2 | 0.0005 | `0.02` | normalized | yes |  | Largest displacement, in picture heights; 0 leaves the picture as it is. |
| `size` | Size | `float` | 0.01 to 2 | 0.01 | `0.2` | normalized | yes |  | Size of the noise's largest features, in picture heights; larger values give broader, smoother warps. |
| `complexity` | Complexity | `float` | 1 to 4 | 1 | `3` | normalized | yes |  | How many layers of noise, 1 to 4, each about twice as fine and half as strong as the one before; more layers add finer detail. |
| `evolution` | Evolution | `float` | 0 to 5 | 0.01 | `0` | normalized | yes |  | How fast the noise drifts toward the top-left, in noise cells (of `size`) per second; 0 keeps it still. |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  | Picks a different noise for each whole number. |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.displacement-map

Displacement Map, in the group Distort, version 1. Compose name: `displacement-map`.

Moves each pixel by two channels of the `map` input, read at the same place in the frame; a value of 0.5 moves nothing. Color channels of transparent map areas move nothing, while `alpha` is taken as it is.

Image inputs: `map`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `channel_x` | Channel X | `enum` |  |  | `0` | enum | no | `red` (0), `green` (1), `blue` (2), `alpha` (3), `luma` (4) | Channel of the map that drives horizontal displacement: `red`, `green`, `blue`, `alpha`, or `luma` (the weighted brightness of its color). |
| `channel_y` | Channel Y | `enum` |  |  | `1` | enum | no | `red` (0), `green` (1), `blue` (2), `alpha` (3), `luma` (4) | Channel of the map that drives vertical displacement: `red`, `green`, `blue`, `alpha`, or `luma` (the weighted brightness of its color). |
| `amount_x` | Amount X | `float` | -0.2 to 0.2 | 0.0005 | `0.02` | normalized | yes |  | Horizontal displacement where the map value is 1, in picture heights: positive moves the picture left where the map is bright and right where it is dark; negative reverses it. |
| `amount_y` | Amount Y | `float` | -0.2 to 0.2 | 0.0005 | `0.02` | normalized | yes |  | Vertical displacement where the map value is 1, in picture heights: positive moves the picture up where the map is bright and down where it is dark; negative reverses it. |
| `edge` | Edge | `enum` |  |  | `1` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.kaleidoscope

Kaleidoscope, in the group Distort, version 1. Compose name: `kaleidoscope`.

Repeats one wedge of the picture around a centre, every other copy mirrored, like a kaleidoscope; neighbouring copies meet without seams.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `segments` | Segments | `float` | 2 to 32 | 1 | `6` | normalized | yes |  | How many mirrored pairs of wedges go around the centre, at least 2; each wedge spans 180 / `segments` degrees. |
| `angle` | Angle | `float` | -360 to 360 | 1 | `0` | degrees | yes |  | Turns the pattern and the wedge it copies clockwise, in degrees; at 0 the copied wedge starts pointing right from the centre and runs clockwise. |
| `center` | Center | `vec2` | 0 to 1 | 0.01 | `[0.5,0.5]` | normalized | yes |  | Centre of the pattern, in fractions of the picture's width (x, rightward) and height (y, downward) from its top-left corner. |
| `edge` | Edge | `enum` |  |  | `3` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |

## alpha2.effect.tile

Tile, in the group Distort, version 1. Compose name: `tile`.

Repeats the picture in a grid of scaled-down copies, one centred on the frame's centre.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `tiles` | Tiles | `vec2` | 0.1 to 32 | 0.1 | `[2,2]` | normalized | yes |  | Copies across (x) and down (y) the frame; values below 1 enlarge the picture instead. |
| `offset` | Offset | `vec2` | -1 to 1 | 0.01 | `[0,0]` | normalized | yes |  | Moves the tiles, in fractions of the frame's width (x, positive right) and height (y, positive down). |
| `mirror` | Mirror | `bool` |  |  | `false` | bool | no |  | When true, every other copy is flipped so neighbours meet seamlessly; when false, copies repeat and can show seams where opposite edges differ. |

## alpha2.effect.fracture

Fracture, in the group Distort, version 1. Compose name: `fracture`.

Breaks the picture into irregular shards (Voronoi cells), each moved, shaded and outlined on its own, like a shattered pane. Key `displacement` to break it apart.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `cells` | Cells | `float` | 2 to 64 | 1 | `8` | normalized | yes |  | How many shards fit across the picture's width; the shards are about as tall as they are wide. |
| `displacement` | Displacement | `float` | 0 to 0.5 | 0.01 | `0.03` | normalized | yes |  | How far, at most, each shard moves in its own direction, as a fraction of the picture's height; 0 keeps every shard in place. |
| `shade` | Shade | `float` | 0 to 1 | 0.01 | `0.25` | normalized | yes |  | How much each shard is brightened or darkened at random, as a share of its color: 0 keeps the colors, 1 ranges from black to twice as bright. |
| `edge_width` | Edge Width | `float` | 0 to 0.05 | 0.0005 | `0.003` | normalized | yes |  | Width of the lines drawn along the cracks, as a fraction of the picture's height; 0 draws none. |
| `edge_color` | Edge Color | `color` |  |  | `[1,1,1,1]` | color | yes |  | Color of the crack lines; its alpha sets how much they cover. |
| `seed` | Seed | `float` | 0 to 1000 | 1 | `0` | normalized | yes |  | Picks a different shard pattern, with different moves and shades, for each whole number. |
| `edge` | Edge | `enum` |  |  | `0` | enum | no | `transparent` (0), `clamp` (1), `repeat` (2), `mirror` (3) | What shows where the effect reads beyond the picture's edges: `transparent` leaves it clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and `mirror` tiles it with every other copy flipped. |
