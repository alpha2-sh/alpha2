# Generators

The built-in generators of the groups Noise, Patterns, with their parameters.

In a compose spec a generator is a [`GeneratorUse`](../compose/motion.md#generatoruse) in a `generator` node, with `effect` set to the compose name each entry gives and its parameters by name.

Generated from `schema/effects.v1.json`; see [the set's README](../README.md).

## alpha2.generator.fractal-noise

Fractal Noise, in the group Noise, version 1. Compose name: `fractal-noise`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices |
|---|---|---|---|---|---|---|---|---|
| `kind` | Kind | `enum` |  |  | `0` | enum | no | `smooth` (0), `turbulent` (1) |
| `scale` | Scale | `float` | 0.5 to 256 | 1 | `8` | normalized | yes |  |
| `stretch` | Stretch | `vec2` | 0.05 to 20 | 0.01 | `[1,1]` | normalized | yes |  |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  |
| `offset` | Offset | `vec2` |  |  | `[0,0]` | normalized | yes |  |
| `complexity` | Complexity | `float` | 1 to 8 | 0.1 | `4` | normalized | yes |  |
| `sub_influence` | Sub Influence | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  |
| `sub_scaling` | Sub Scaling | `float` | 0.25 to 1 | 0.01 | `0.5` | normalized | yes |  |
| `evolution` | Evolution | `float` | -360000 to 360000 | 1 | `0` | degrees | yes |  |
| `contrast` | Contrast | `float` | 0 to 10 | 0.01 | `1` | normalized | yes |  |
| `brightness` | Brightness | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  |
| `seed` | Seed | `float` | 0 to 65535 | 1 | `0` | normalized | yes |  |

## alpha2.generator.cellular-noise

Cellular Noise, in the group Noise, version 1. Compose name: `cellular-noise`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices |
|---|---|---|---|---|---|---|---|---|
| `kind` | Kind | `enum` |  |  | `0` | enum | no | `distance` (0), `edges` (1), `cells` (2) |
| `scale` | Scale | `float` | 0.5 to 256 | 1 | `8` | normalized | yes |  |
| `jitter` | Jitter | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  |
| `offset` | Offset | `vec2` |  |  | `[0,0]` | normalized | yes |  |
| `evolution` | Evolution | `float` | -360000 to 360000 | 1 | `0` | degrees | yes |  |
| `seed` | Seed | `float` | 0 to 65535 | 1 | `0` | normalized | yes |  |
| `invert` | Invert | `bool` |  |  | `false` | bool | no |  |

## alpha2.generator.checkerboard

Checkerboard, in the group Patterns, version 1. Compose name: `checkerboard`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices |
|---|---|---|---|---|---|---|---|---|
| `size` | Size | `float` | 0.001 to 1 | 0.001 | `0.125` | normalized | yes |  |
| `color_a` | Color A | `color` |  |  | `[1,1,1,1]` | color | yes |  |
| `color_b` | Color B | `color` |  |  | `[0,0,0,1]` | color | yes |  |
| `offset` | Offset | `vec2` |  |  | `[0,0]` | normalized | yes |  |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  |

## alpha2.generator.grid

Grid, in the group Patterns, version 1. Compose name: `grid`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices |
|---|---|---|---|---|---|---|---|---|
| `size` | Size | `float` | 0.001 to 1 | 0.001 | `0.125` | normalized | yes |  |
| `line_width` | Line Width | `float` | 0 to 1 | 0.001 | `0.004` | normalized | yes |  |
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  |
| `background` | Background | `color` |  |  | `[0,0,0,0]` | color | yes |  |
| `offset` | Offset | `vec2` |  |  | `[0,0]` | normalized | yes |  |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  |

## alpha2.generator.radial-lines

Radial Lines, in the group Patterns, version 1. Compose name: `radial-lines`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices |
|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | -1 to 2 | 0.01 | `[0.5,0.5]` | normalized | yes |  |
| `count` | Count | `float` | 4 to 256 | 1 | `48` | normalized | yes |  |
| `inner_radius` | Inner Radius | `float` | 0 to 2 | 0.01 | `0.25` | normalized | yes |  |
| `length_jitter` | Length Jitter | `float` | 0 to 1 | 0.01 | `0.15` | normalized | yes |  |
| `thickness` | Thickness | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  |
| `density` | Density | `float` | 0 to 1 | 0.01 | `0.6` | normalized | yes |  |
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  |
| `evolution` | Evolution | `float` | -360000 to 360000 | 1 | `0` | degrees | yes |  |
| `seed` | Seed | `float` | 0 to 65535 | 1 | `0` | normalized | yes |  |
