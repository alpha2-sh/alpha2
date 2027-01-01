//! The built-in generators, by catalog group.

use alpha2_gpu::CapabilityTier;
use alpha2_shaders::{
    CELLULAR_NOISE, CHECKERBOARD, EFFECT_HELPERS, FRACTAL_NOISE, GENERATOR_HELPERS, GRID,
    PLACED_GENERATOR, RADIAL_LINES,
};

use super::{
    ALPHA2_EFFECT_LICENSE, boolean, choice, color, degrees, float, float_step, vec2, vec2_range,
    vec4,
};
use crate::{EffectDef, EffectKind, ParamSpec};

pub(crate) const FRACTAL_NOISE_ID: &str = "alpha2.generator.fractal-noise";
pub(crate) const CELLULAR_NOISE_ID: &str = "alpha2.generator.cellular-noise";
pub(crate) const CHECKERBOARD_ID: &str = "alpha2.generator.checkerboard";
pub(crate) const GRID_ID: &str = "alpha2.generator.grid";
pub(crate) const PLACED_FRACTAL_NOISE_ID: &str = "alpha2.internal.fractal-noise";
pub(crate) const PLACED_CELLULAR_NOISE_ID: &str = "alpha2.internal.cellular-noise";
pub(crate) const PLACED_CHECKERBOARD_ID: &str = "alpha2.internal.checkerboard";
pub(crate) const PLACED_GRID_ID: &str = "alpha2.internal.grid";

pub(crate) const FRACTAL_LAYERS: u8 = 8;

pub(crate) fn fractal_origin_name(octave: u8) -> &'static str {
    [
        "origin_0", "origin_1", "origin_2", "origin_3", "origin_4", "origin_5", "origin_6",
        "origin_7",
    ][usize::from(octave)]
}

fn generator(name: &str, body: &str, params: Vec<ParamSpec>) -> EffectDef {
    EffectDef {
        id: format!("alpha2.generator.{name}"),
        version: 1,
        kind: EffectKind::Generator,
        inputs: Vec::new(),
        params,
        resources: Vec::new(),
        wgsl_body: format!("{EFFECT_HELPERS}\n{GENERATOR_HELPERS}\n{body}"),
        time_scale: None,
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

fn offset() -> ParamSpec {
    vec2_range("offset", [0.0, 0.0], -10_000.0, 10_000.0, 0.001).describe(
        "Moves the pattern and its origin away from the picture's centre, in fractions of the \
         picture's shorter side: positive x to the right, positive y down. Each component lies \
         within -10000 to 10000.",
    )
}

fn rotation() -> ParamSpec {
    degrees("rotation", 0.0, -3600.0, 3600.0).describe(
        "Turns the pattern clockwise about its origin (the picture's centre moved by `offset`), \
         in degrees; negative turns it counter-clockwise.",
    )
}

fn evolution() -> ParamSpec {
    degrees("evolution", 0.0, -360_000.0, 360_000.0)
}

fn seed() -> ParamSpec {
    float_step("seed", 0.0, 0.0, 65535.0, 1.0)
        .describe("Picks a different random pattern for each whole number.")
}

fn cells_across() -> ParamSpec {
    float("scale", 8.0, 0.5, 256.0).describe(
        "How many noise cells fit across the picture's shorter side; larger values draw smaller, \
         finer noise.",
    )
}

fn square_side() -> ParamSpec {
    float_step("size", 0.125, 0.001, 1.0, 0.001)
        .describe("Side of each square of the pattern, in fractions of the picture's shorter side.")
}

pub(crate) fn noise_definitions() -> Vec<EffectDef> {
    vec![
        generator(
            "fractal-noise",
            PLACED_GENERATOR,
            vec![
                choice("kind", 0, &["smooth", "turbulent"]).describe(
                    "`smooth` draws soft, cloud-like noise; `turbulent` folds each layer about \
                     mid grey, so thin dark creases run through brighter billows, like smoke.",
                ),
                cells_across().describe(
                    "How many cells of the coarsest layer fit across the picture's shorter side; \
                     larger values draw smaller, finer noise.",
                ),
                vec2_range("stretch", [1.0, 1.0], 0.05, 20.0, 0.01).describe(
                    "Widens the pattern along its own axes, which turn with `rotation`: x \
                     horizontally, y vertically; (2, 1) draws cells twice as wide as tall.",
                ),
                rotation(),
                offset(),
                float_step("complexity", 4.0, 1.0, 8.0, 0.1).describe(
                    "How many layers of noise are summed, 1 to 8; a fractional value fades the \
                     last layer in, so it can be animated smoothly.",
                ),
                float("sub_influence", 0.5, 0.0, 1.0).describe(
                    "Weight of each layer relative to the one before: 0 keeps only the first \
                     layer, 1 weights every layer alike.",
                ),
                float("sub_scaling", 0.5, 0.25, 1.0).describe(
                    "Cell size of each layer relative to the one before: 0.5 halves it, smaller \
                     values add finer detail, 1 repeats the same size.",
                ),
                evolution().describe(
                    "Moves through the noise in a third dimension, morphing it in place, in \
                     degrees: 360 is one cell's step, and the noise never repeats.",
                ),
                float("contrast", 1.0, 0.0, 10.0).describe(
                    "Scales the greys about mid grey: 0 is flat mid grey, 1 leaves them, higher \
                     values push toward black and white, clipping.",
                ),
                float("brightness", 0.0, -1.0, 1.0).describe(
                    "Added to every grey after `contrast`: -1 makes everything black, 1 white.",
                ),
                seed(),
            ],
        )
        .describe(
            "Draws opaque grey fractal noise as sRGB-encoded values, summing up to `complexity` \
             layers of smooth value noise, each finer and weaker than the one before. Does not \
             read the time; animate `evolution` to make it churn.",
        ),
        generator(
            "cellular-noise",
            PLACED_GENERATOR,
            vec![
                choice("kind", 0, &["distance", "edges", "cells"]).describe(
                    "`distance` is black at each point and brightens with the distance to the \
                     nearest one (white at one cell width); `edges` is the difference between \
                     the two nearest distances, dark along the borders between cells; `cells` \
                     fills each cell with one flat random grey.",
                ),
                cells_across(),
                float("jitter", 1.0, 0.0, 1.0).describe(
                    "How far each point may sit from its cell's centre, as a fraction of the way \
                     to the cell's sides: 0 is a regular square grid, 1 the most irregular.",
                ),
                rotation(),
                offset(),
                evolution().describe(
                    "Moves every point along its own closed path within its cell, in degrees: \
                     360 brings the pattern back to its start, so animating it loops. Has no \
                     effect when `jitter` is 0.",
                ),
                seed(),
                boolean("invert", false).describe(
                    "When true, swaps dark and light: each grey becomes one minus itself.",
                ),
            ],
        )
        .describe(
            "Draws opaque grey cellular (Worley) noise as sRGB-encoded values: one random point \
             per cell, shaded by the distance to the nearest points or flat per cell. Does not \
             read the time; animate `evolution` to make it move.",
        ),
    ]
}

pub(crate) fn pattern_definitions() -> Vec<EffectDef> {
    vec![
        generator(
            "checkerboard",
            PLACED_GENERATOR,
            vec![
                square_side(),
                color("color_a", [1.0, 1.0, 1.0, 1.0]).describe(
                    "Color of the squares that include the one below and right of the origin, \
                     straight sRGB; its alpha is used, so a transparent color leaves them clear.",
                ),
                color("color_b", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color of the other squares, straight sRGB; its alpha is used, so a \
                     transparent color leaves them clear.",
                ),
                offset(),
                rotation(),
            ],
        )
        .describe(
            "Draws an antialiased checkerboard of `color_a` and `color_b` squares, a square \
             corner at the pattern's origin. Does not read the time.",
        ),
        generator(
            "grid",
            PLACED_GENERATOR,
            vec![
                square_side(),
                float_step("line_width", 0.004, 0.0, 1.0, 0.001).describe(
                    "Width of each line, centred on the squares' borders, in fractions of the \
                     picture's shorter side; 0 draws no lines, `size` or more fills everything.",
                ),
                color("color", [1.0, 1.0, 1.0, 1.0]).describe(
                    "Line color, straight sRGB; its alpha is used, so lines can be translucent \
                     over `background`.",
                ),
                color("background", [0.0, 0.0, 0.0, 0.0]).describe(
                    "Color between the lines, straight sRGB with alpha; transparent by default.",
                ),
                offset(),
                rotation(),
            ],
        )
        .describe(
            "Draws an antialiased grid of `color` lines over `background`, one line crossing at \
             the pattern's origin. Does not read the time.",
        ),
        generator(
            "radial-lines",
            RADIAL_LINES,
            vec![
                vec2_range("center", [0.5, 0.5], -1.0, 2.0, 0.01).describe(
                    "The point the lines converge on, as [x, y] fractions of the picture from \
                     (0, 0) at the top-left corner to (1, 1) at the bottom-right; outside 0..1 \
                     it lies off the frame.",
                ),
                float_step("count", 48.0, 4.0, 256.0, 1.0).describe(
                    "How many equal sectors the full turn is split into; each holds at most one \
                     line. Rounded to a whole number.",
                ),
                float("inner_radius", 0.25, 0.0, 2.0).describe(
                    "Distance from `center` where the lines start, as a fraction of the \
                     picture's shorter side; the area inside stays clear.",
                ),
                float("length_jitter", 0.15, 0.0, 1.0).describe(
                    "How much further out, at most, a line may start than `inner_radius`, in \
                     the same units; 0 starts every line on one circle.",
                ),
                float("thickness", 0.3, 0.0, 1.0).describe(
                    "Width of a line as a share of its sector far from `center`; each line \
                     widens from a point at its start toward it. 0 draws nothing.",
                ),
                float("density", 0.6, 0.0, 1.0)
                    .describe("Share of the sectors that draw a line: 1 every sector, 0 none."),
                color("color", [1.0, 1.0, 1.0, 1.0])
                    .describe("Color of the lines; the space between them is transparent."),
                degrees("rotation", 0.0, -3600.0, 3600.0).describe(
                    "Turns the lines clockwise about `center`, in degrees; negative turns them \
                     counter-clockwise.",
                ),
                evolution().describe(
                    "Redraws the lines, in degrees: each turn of 360 picks a new set of sectors, \
                     positions and starts, so keying it in whole turns makes the lines flicker.",
                ),
                seed(),
            ],
        )
        .describe(
            "Speed lines: thin wedges converging on `center`, one per sector of the turn, each \
             tapering to a point at its inner end. Which sectors draw, where each line sits in \
             its sector and where it starts come from `seed` and `evolution`.",
        ),
    ]
}

fn placed(public: &EffectDef, id: &str, body: &str, places: Vec<ParamSpec>) -> EffectDef {
    let mut params: Vec<ParamSpec> = public
        .params
        .iter()
        .filter(|spec| !matches!(spec.name.as_str(), "offset" | "rotation"))
        .cloned()
        .collect();
    params.push(vec2("cos_sin", [1.0, 0.0]));
    params.extend(places);
    EffectDef {
        id: id.into(),
        description: None,
        ..generator("", body, params)
    }
}

pub(super) fn placed_definitions() -> Vec<EffectDef> {
    [noise_definitions(), pattern_definitions()]
        .concat()
        .iter()
        .filter_map(|public| {
            let pass = crate::placed_generator::placed_pass(&public.id)?;
            let (body, places) = match pass {
                PLACED_FRACTAL_NOISE_ID => (
                    FRACTAL_NOISE,
                    (0..FRACTAL_LAYERS)
                        .map(|octave| vec4(fractal_origin_name(octave), [0.0; 4]))
                        .collect(),
                ),
                PLACED_CELLULAR_NOISE_ID => (CELLULAR_NOISE, vec![vec4("origin", [0.0; 4])]),
                PLACED_CHECKERBOARD_ID => (CHECKERBOARD, vec![vec2("origin", [0.0, 0.0])]),
                _ => (GRID, vec![vec2("origin", [0.0, 0.0])]),
            };
            Some(placed(public, pass, body, places))
        })
        .collect()
}
