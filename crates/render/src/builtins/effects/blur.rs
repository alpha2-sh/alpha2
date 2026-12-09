//! The "Blur & Sharpen" group.

use alpha2_shaders::{EXPANDED_EFFECT, LENS_BLUR, RADIAL_BLUR, SHARPEN, SURFACE_BLUR};

use crate::EffectDef;
use crate::builtins::{
    DIRECTIONAL_BLUR_ID, TILT_SHIFT_ID, UNSHARP_MASK_ID, choice, degrees, float, float_step,
    gaussian_blur_definition, simple_effect, vec2_range,
};

pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        gaussian_blur_definition(),
        simple_effect(
            "sharpen",
            SHARPEN,
            vec![float("amount", 0.6, 0.0, 3.0).describe(
                "How far each pixel is pushed away from the average of its neighbours: 0 leaves \
                 the picture as it is, higher values give stronger, harder edges.",
            )],
        )
        .describe(
            "Sharpens fine detail by pushing each pixel's straight sRGB-encoded color away from \
             the average of its four neighbours one project pixel away. Transparent neighbours \
             are left out of the average and alpha is kept.",
        ),
        directional_blur_definition(),
        simple_effect(
            "radial-blur",
            RADIAL_BLUR,
            vec![
                choice("mode", 0, &["zoom", "spin"]).describe(
                    "`zoom` streaks the picture along lines out from the centre, like a fast \
                     zoom; `spin` smears it along circles around the centre, like a fast \
                     rotation.",
                ),
                float("amount", 0.1, 0.0, 1.0).describe(
                    "Length of the `zoom` streak as a fraction of each pixel's distance from \
                     the centre, split evenly inward and outward; 0 leaves the picture as it \
                     is. Not used by `spin`.",
                ),
                degrees("angle", 10.0, 0.0, 90.0).describe(
                    "Width in degrees of the `spin` arc, split evenly clockwise and \
                     counter-clockwise; 0 leaves the picture as it is. Not used by `zoom`.",
                ),
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Centre of the zoom or spin as [x, y] fractions of the picture, from (0, 0) \
                     at the top-left corner to (1, 1) at the bottom-right.",
                ),
            ],
        )
        .describe(
            "Blurs the picture outward from a centre (`zoom`) or around it (`spin`); the \
             blur grows with distance from the centre and pixels at the centre stay sharp.",
        ),
        unsharp_mask_definition(),
        tilt_shift_definition(),
        simple_effect(
            "lens-blur",
            LENS_BLUR,
            vec![
                float_step("radius", 0.008, 0.0, 0.02, 0.0005).describe(
                    "Radius of the round blur, as a fraction of the picture's height; 0 leaves \
                     the picture as it is.",
                ),
                float("highlights", 0.0, 0.0, 10.0).describe(
                    "How much more bright areas count than dark ones: 0 is an even blur, higher \
                     values make bright spots spread into distinct bokeh discs.",
                ),
            ],
        )
        .describe(
            "Blurs the picture over a round disc, like an out-of-focus camera lens, and can let \
             bright spots bloom into bokeh discs. Alpha is blurred with the color.",
        ),
        simple_effect(
            "surface-blur",
            SURFACE_BLUR,
            vec![
                float_step("radius", 0.004, 0.0, 0.02, 0.0005).describe(
                    "How far the blur reaches, as a fraction of the picture's height; 0 leaves \
                     the picture as it is.",
                ),
                float_step("threshold", 0.1, 0.001, 1.0, 0.005).describe(
                    "How different in color and alpha a neighbour may be and still be blended \
                     in: low values smooth only near-equal areas and keep edges crisp, high \
                     values blur across edges like a plain blur.",
                ),
            ],
        )
        .describe(
            "Smooths flat areas such as skin or sky while keeping edges sharp: each pixel is \
             averaged only with nearby pixels of similar color and alpha.",
        ),
    ]
}

pub(crate) fn directional_blur_definition() -> EffectDef {
    EffectDef {
        id: DIRECTIONAL_BLUR_ID.into(),
        ..simple_effect(
            "directional-blur",
            EXPANDED_EFFECT,
            vec![
                float_step("length", 0.02, 0.0, 0.5, 0.001).describe(
                    "Twice the standard deviation of the blur along its line, as a fraction of \
                     the picture's shorter side; 0 leaves the picture as it is.",
                ),
                degrees("angle", 0.0, -360.0, 360.0).describe(
                    "Direction of the streak in degrees, counter-clockwise on screen from \
                     horizontal: 0 is horizontal, 90 vertical. The blur is symmetric, so an \
                     angle and the angle plus 180 look the same.",
                ),
            ],
        )
        .describe(
            "Blurs the picture along one straight line only, like motion blur, with a Gaussian \
             spread in both directions along the line. Alpha is blurred with the color.",
        )
    }
}

pub(crate) fn unsharp_mask_definition() -> EffectDef {
    EffectDef {
        id: UNSHARP_MASK_ID.into(),
        ..simple_effect(
            "unsharp-mask",
            EXPANDED_EFFECT,
            vec![
                float("amount", 1.0, 0.0, 5.0).describe(
                    "How strongly the difference from the blurred copy is added: 0 leaves the \
                     picture as it is, 1 doubles the detail.",
                ),
                float_step("radius", 0.004, 0.0, 0.1, 0.0005).describe(
                    "Twice the standard deviation of the blur the picture is compared with, as \
                     a fraction of the picture's shorter side: small values sharpen fine \
                     detail, large values boost local contrast.",
                ),
                float("threshold", 0.0, 0.0, 1.0).describe(
                    "Detail whose luminance difference from the blurred copy is below this \
                     value is sharpened less, fading to none at no difference, so noise and \
                     smooth gradients are spared; 0 sharpens everything.",
                ),
            ],
        )
        .describe(
            "Sharpens the picture by pushing each pixel's straight sRGB-encoded color away from \
             a Gaussian-blurred copy of the picture. Alpha is kept.",
        )
    }
}

pub(crate) fn tilt_shift_definition() -> EffectDef {
    EffectDef {
        id: TILT_SHIFT_ID.into(),
        ..simple_effect(
            "tilt-shift",
            EXPANDED_EFFECT,
            vec![
                float_step("blur", 0.02, 0.0, 0.2, 0.001).describe(
                    "Twice the standard deviation of the strongest blur, reached at the end of \
                     `falloff`, as a fraction of the picture's shorter side; 0 leaves the \
                     picture as it is.",
                ),
                float("position", 0.5, 0.0, 1.0).describe(
                    "Height of the sharp band's centre line where it crosses the middle of the \
                     picture, from 0 at the top to 1 at the bottom.",
                ),
                degrees("angle", 0.0, -90.0, 90.0).describe(
                    "Tilt of the sharp band in degrees, counter-clockwise on screen: 0 is \
                     horizontal, 90 vertical.",
                ),
                float("focus", 0.15, 0.0, 1.0).describe(
                    "Full width of the sharp band, measured across it, as a fraction of the \
                     picture's height.",
                ),
                float_step("falloff", 0.25, 0.001, 1.0, 0.005).describe(
                    "Distance beyond each edge of the sharp band over which the blur grows to \
                     full strength, as a fraction of the picture's height.",
                ),
            ],
        )
        .describe(
            "Gives a miniature look: a straight band stays sharp and the picture blurs more \
             and more with distance from it on both sides.",
        )
    }
}
