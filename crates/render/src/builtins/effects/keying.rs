//! The "Keying" group: effects that make parts of a picture transparent.

use alpha2_shaders::{ALPHA_ADJUST, LUMA_KEY, MATTE_CHOKER, SET_MATTE, SPILL_SUPPRESS};

use crate::builtins::{boolean, choice, chroma_key_definition, float, float_step, simple_effect};
use crate::{EffectDef, InputSpec};

pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        chroma_key_definition(),
        simple_effect(
            "luma-key",
            LUMA_KEY,
            vec![
                choice("key_out", 0, &["dark", "bright"]).describe(
                    "Which end is removed: `dark` removes pixels whose gray is below \
                     `threshold`, `bright` removes pixels whose gray is above 1 minus \
                     `threshold`.",
                ),
                float("threshold", 0.1, 0.0, 1.0).describe(
                    "Gray distance from black (`dark`) or from white (`bright`), on a 0 to 1 \
                     scale, within which pixels become fully transparent.",
                ),
                float("softness", 0.1, 0.0, 1.0).describe(
                    "Width of the gray band past `threshold` over which pixels fade back to \
                     opaque; 0 is a hard cut.",
                ),
            ],
        )
        .describe(
            "Makes the dark or the bright parts of the picture transparent by their gray \
             (BT.709 luminance, sRGB-encoded); colors are kept and only alpha falls.",
        ),
        simple_effect(
            "spill-suppress",
            SPILL_SUPPRESS,
            vec![
                choice("screen", 0, &["green", "blue"]).describe(
                    "Screen color whose spill is removed: `green` limits the green channel, \
                     `blue` the blue channel.",
                ),
                float("amount", 1.0, 0.0, 1.0).describe(
                    "How much of the limit applies: 0 leaves the picture, 1 limits the channel \
                     fully.",
                ),
            ],
        )
        .describe(
            "Removes the green or blue cast a screen leaves on a keyed subject: the screen's \
             channel is held at most at the average of the other two, on sRGB-encoded values. \
             Alpha is kept.",
        ),
        simple_effect(
            "alpha-adjust",
            ALPHA_ADJUST,
            vec![
                float("black", 0.0, 0.0, 1.0)
                    .describe("Alpha at or below which pixels become fully transparent."),
                float("white", 1.0, 0.0, 1.0)
                    .describe("Alpha at or above which pixels become fully opaque."),
                float("gamma", 1.0, 0.1, 10.0).describe(
                    "Curve on the stretched alpha: above 1 makes partly transparent pixels more \
                     opaque, below 1 more transparent, 1 is a straight line.",
                ),
                boolean("invert", false).describe(
                    "When true, the alpha is inverted last: transparent pixels become opaque \
                     black and opaque ones transparent.",
                ),
            ],
        )
        .describe(
            "Applies levels to alpha alone: the alpha between `black` and `white` is stretched \
             to fully transparent through fully opaque, curved by a gamma and optionally \
             inverted. Color is kept.",
        ),
        simple_effect(
            "matte-choker",
            MATTE_CHOKER,
            vec![
                float("choke", 0.5, -1.0, 1.0).describe(
                    "Positive shrinks the matte toward the lowest alpha within `radius`, \
                     negative spreads it toward the highest; the size of the value mixes from \
                     the original (0) to the full change (1 or -1).",
                ),
                float_step("radius", 0.003, 0.0, 0.03, 0.0005).describe(
                    "How far around each pixel the alpha is sampled, which is how far an edge \
                     can move, as a fraction of the output height; 0 changes nothing.",
                ),
            ],
        )
        .describe(
            "Shrinks or spreads the edges of the picture's alpha by sampling a ring around each \
             pixel; a spread edge takes the color of the pixels it grows from.",
        ),
        set_matte_definition(),
    ]
}

fn set_matte_definition() -> EffectDef {
    EffectDef {
        inputs: vec![InputSpec {
            name: "matte".into(),
        }],
        ..simple_effect(
            "set-matte",
            SET_MATTE,
            vec![
                choice("mode", 0, &["alpha", "luma"]).describe(
                    "What of the matte covers: `alpha` uses its alpha; `luma` uses its BT.709 \
                     luminance in linear light times its alpha, so white covers and black hides.",
                ),
                boolean("invert", false).describe(
                    "When true, the coverage is inverted: the picture shows where the matte does \
                     not cover it.",
                ),
            ],
        )
        .describe(
            "Keeps the picture only where its matte input covers it, by the matte's alpha or \
             luminance, like a track matte; color and alpha are scaled together.",
        )
    }
}
