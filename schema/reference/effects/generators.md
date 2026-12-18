# Generators

The built-in generators of the groups Noise, Patterns, with their parameters.

In a compose spec a generator is a [`GeneratorUse`](../compose/motion.md#generatoruse) in a `generator` node, with `effect` set to the compose name each entry gives and its parameters by name.

A host may also register its own generators as WGSL (runtime effects), which a document names the same way, by `id` and `version`. Their body reads its parameters as `params.<name>` and may call `time()` (seconds) and `time_ticks()` (exact ticks) of the time its parameters are sampled at, `resolution()`, `ratio()`, `render_scale()` and, in a transition, `progress()`, `from_color(uv)` and `to_color(uv)`; parameter types are `float`, `vec2`, `vec4`, `color`, `enum` and `bool`. The repository's `docs/runtime-effects.md` states the whole contract, with an example that moves by `time()`.

Generated from `schema/effects.v1.json`; see [the set's README](../README.md).

## alpha2.generator.fractal-noise

Fractal Noise, in the group Noise, version 1. Compose name: `fractal-noise`.

Draws opaque grey fractal noise as sRGB-encoded values, summing up to `complexity` layers of smooth value noise, each finer and weaker than the one before. Does not read the time; animate `evolution` to make it churn.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `kind` | Kind | `enum` |  |  | `0` | enum | no | `smooth` (0), `turbulent` (1) | `smooth` draws soft, cloud-like noise; `turbulent` folds each layer about mid grey, so thin dark creases run through brighter billows, like smoke. |
| `scale` | Scale | `float` | 0.5 to 256 | 1 | `8` | normalized | yes |  | How many cells of the coarsest layer fit across the picture's shorter side; larger values draw smaller, finer noise. |
| `stretch` | Stretch | `vec2` | 0.05 to 20 | 0.01 | `[1,1]` | normalized | yes |  | Widens the pattern along its own axes, which turn with `rotation`: x horizontally, y vertically; (2, 1) draws cells twice as wide as tall. |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  | Turns the pattern clockwise about its origin (the picture's centre moved by `offset`), in degrees; negative turns it counter-clockwise. |
| `offset` | Offset | `vec2` | -10000 to 10000 | 0.001 | `[0,0]` | normalized | yes |  | Moves the pattern and its origin away from the picture's centre, in fractions of the picture's shorter side: positive x to the right, positive y down. Each component lies within -10000 to 10000. |
| `complexity` | Complexity | `float` | 1 to 8 | 0.1 | `4` | normalized | yes |  | How many layers of noise are summed, 1 to 8; a fractional value fades the last layer in, so it can be animated smoothly. |
| `sub_influence` | Sub Influence | `float` | 0 to 1 | 0.01 | `0.5` | normalized | yes |  | Weight of each layer relative to the one before: 0 keeps only the first layer, 1 weights every layer alike. |
| `sub_scaling` | Sub Scaling | `float` | 0.25 to 1 | 0.01 | `0.5` | normalized | yes |  | Cell size of each layer relative to the one before: 0.5 halves it, smaller values add finer detail, 1 repeats the same size. |
| `evolution` | Evolution | `float` | -360000 to 360000 | 1 | `0` | degrees | yes |  | Moves through the noise in a third dimension, morphing it in place, in degrees: 360 is one cell's step, and the noise never repeats. |
| `contrast` | Contrast | `float` | 0 to 10 | 0.01 | `1` | normalized | yes |  | Scales the greys about mid grey: 0 is flat mid grey, 1 leaves them, higher values push toward black and white, clipping. |
| `brightness` | Brightness | `float` | -1 to 1 | 0.01 | `0` | normalized | yes |  | Added to every grey after `contrast`: -1 makes everything black, 1 white. |
| `seed` | Seed | `float` | 0 to 65535 | 1 | `0` | normalized | yes |  | Picks a different random pattern for each whole number. |

## alpha2.generator.cellular-noise

Cellular Noise, in the group Noise, version 1. Compose name: `cellular-noise`.

Draws opaque grey cellular (Worley) noise as sRGB-encoded values: one random point per cell, shaded by the distance to the nearest points or flat per cell. Does not read the time; animate `evolution` to make it move.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `kind` | Kind | `enum` |  |  | `0` | enum | no | `distance` (0), `edges` (1), `cells` (2) | `distance` is black at each point and brightens with the distance to the nearest one (white at one cell width); `edges` is the difference between the two nearest distances, dark along the borders between cells; `cells` fills each cell with one flat random grey. |
| `scale` | Scale | `float` | 0.5 to 256 | 1 | `8` | normalized | yes |  | How many noise cells fit across the picture's shorter side; larger values draw smaller, finer noise. |
| `jitter` | Jitter | `float` | 0 to 1 | 0.01 | `1` | normalized | yes |  | How far each point may sit from its cell's centre, as a fraction of the way to the cell's sides: 0 is a regular square grid, 1 the most irregular. |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  | Turns the pattern clockwise about its origin (the picture's centre moved by `offset`), in degrees; negative turns it counter-clockwise. |
| `offset` | Offset | `vec2` | -10000 to 10000 | 0.001 | `[0,0]` | normalized | yes |  | Moves the pattern and its origin away from the picture's centre, in fractions of the picture's shorter side: positive x to the right, positive y down. Each component lies within -10000 to 10000. |
| `evolution` | Evolution | `float` | -360000 to 360000 | 1 | `0` | degrees | yes |  | Moves every point along its own closed path within its cell, in degrees: 360 brings the pattern back to its start, so animating it loops. Has no effect when `jitter` is 0. |
| `seed` | Seed | `float` | 0 to 65535 | 1 | `0` | normalized | yes |  | Picks a different random pattern for each whole number. |
| `invert` | Invert | `bool` |  |  | `false` | bool | no |  | When true, swaps dark and light: each grey becomes one minus itself. |

## alpha2.generator.checkerboard

Checkerboard, in the group Patterns, version 1. Compose name: `checkerboard`.

Draws an antialiased checkerboard of `color_a` and `color_b` squares, a square corner at the pattern's origin. Does not read the time.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `float` | 0.001 to 1 | 0.001 | `0.125` | normalized | yes |  | Side of each square of the pattern, in fractions of the picture's shorter side. |
| `color_a` | Color A | `color` |  |  | `[1,1,1,1]` | color | yes |  | Color of the squares that include the one below and right of the origin, straight sRGB; its alpha is used, so a transparent color leaves them clear. |
| `color_b` | Color B | `color` |  |  | `[0,0,0,1]` | color | yes |  | Color of the other squares, straight sRGB; its alpha is used, so a transparent color leaves them clear. |
| `offset` | Offset | `vec2` | -10000 to 10000 | 0.001 | `[0,0]` | normalized | yes |  | Moves the pattern and its origin away from the picture's centre, in fractions of the picture's shorter side: positive x to the right, positive y down. Each component lies within -10000 to 10000. |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  | Turns the pattern clockwise about its origin (the picture's centre moved by `offset`), in degrees; negative turns it counter-clockwise. |

## alpha2.generator.grid

Grid, in the group Patterns, version 1. Compose name: `grid`.

Draws an antialiased grid of `color` lines over `background`, one line crossing at the pattern's origin. Does not read the time.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `size` | Size | `float` | 0.001 to 1 | 0.001 | `0.125` | normalized | yes |  | Side of each square of the pattern, in fractions of the picture's shorter side. |
| `line_width` | Line Width | `float` | 0 to 1 | 0.001 | `0.004` | normalized | yes |  | Width of each line, centred on the squares' borders, in fractions of the picture's shorter side; 0 draws no lines, `size` or more fills everything. |
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  | Line color, straight sRGB; its alpha is used, so lines can be translucent over `background`. |
| `background` | Background | `color` |  |  | `[0,0,0,0]` | color | yes |  | Color between the lines, straight sRGB with alpha; transparent by default. |
| `offset` | Offset | `vec2` | -10000 to 10000 | 0.001 | `[0,0]` | normalized | yes |  | Moves the pattern and its origin away from the picture's centre, in fractions of the picture's shorter side: positive x to the right, positive y down. Each component lies within -10000 to 10000. |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  | Turns the pattern clockwise about its origin (the picture's centre moved by `offset`), in degrees; negative turns it counter-clockwise. |

## alpha2.generator.radial-lines

Radial Lines, in the group Patterns, version 1. Compose name: `radial-lines`.

Speed lines: thin wedges converging on `center`, one per sector of the turn, each tapering to a point at its inner end. Which sectors draw, where each line sits in its sector and where it starts come from `seed` and `evolution`.

| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices | Description |
|---|---|---|---|---|---|---|---|---|---|
| `center` | Center | `vec2` | -1 to 2 | 0.01 | `[0.5,0.5]` | normalized | yes |  | The point the lines converge on, as [x, y] fractions of the picture from (0, 0) at the top-left corner to (1, 1) at the bottom-right; outside 0..1 it lies off the frame. |
| `count` | Count | `float` | 4 to 256 | 1 | `48` | normalized | yes |  | How many equal sectors the full turn is split into; each holds at most one line. Rounded to a whole number. |
| `inner_radius` | Inner Radius | `float` | 0 to 2 | 0.01 | `0.25` | normalized | yes |  | Distance from `center` where the lines start, as a fraction of the picture's shorter side; the area inside stays clear. |
| `length_jitter` | Length Jitter | `float` | 0 to 1 | 0.01 | `0.15` | normalized | yes |  | How much further out, at most, a line may start than `inner_radius`, in the same units; 0 starts every line on one circle. |
| `thickness` | Thickness | `float` | 0 to 1 | 0.01 | `0.3` | normalized | yes |  | Width of a line as a share of its sector far from `center`; each line widens from a point at its start toward it. 0 draws nothing. |
| `density` | Density | `float` | 0 to 1 | 0.01 | `0.6` | normalized | yes |  | Share of the sectors that draw a line: 1 every sector, 0 none. |
| `color` | Color | `color` |  |  | `[1,1,1,1]` | color | yes |  | Color of the lines; the space between them is transparent. |
| `rotation` | Rotation | `float` | -3600 to 3600 | 1 | `0` | degrees | yes |  | Turns the lines clockwise about `center`, in degrees; negative turns them counter-clockwise. |
| `evolution` | Evolution | `float` | -360000 to 360000 | 1 | `0` | degrees | yes |  | Redraws the lines, in degrees: each turn of 360 picks a new set of sectors, positions and starts, so keying it in whole turns makes the lines flicker. |
| `seed` | Seed | `float` | 0 to 65535 | 1 | `0` | normalized | yes |  | Picks a different random pattern for each whole number. |
