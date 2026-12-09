//! The "Color" group: grading and color replacement.

use alpha2_shaders::{
    BLACK_AND_WHITE, CHANNEL_MIXER, COLOR_CONTROLS, COLOR_ISOLATE, DUOTONE, FILL, GRADIENT_MAP,
    HUE_SATURATION, INVERT, LEVELS, LIFT_GAMMA_GAIN, POSTERIZE, SEPIA, SHADOWS_HIGHLIGHTS,
    SOLARIZE, THRESHOLD, VIBRANCE,
};

use crate::builtins::{
    boolean, choice, color, degrees, float, float_step, lut_3d_definition, simple_effect,
    thresholds,
};
use crate::{EffectDef, ParamSpec};

#[allow(clippy::too_many_lines)]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        simple_effect(
            "color-controls",
            COLOR_CONTROLS,
            vec![
                float("exposure", 0.0, -3.0, 3.0).describe(
                    "Brightness change in stops of linear light: +1 doubles it, -1 halves it, 0 \
                     leaves the picture.",
                ),
                float("contrast", 1.0, 0.0, 2.0).describe(
                    "Power applied to each channel's distance from middle gray (0.18 linear) in \
                     stops: above 1 spreads tones apart, below 1 flattens them, 0 makes the whole \
                     picture middle gray, 1 leaves it.",
                ),
                float("saturation", 1.0, 0.0, 2.0).describe(
                    "Distance of the color from its BT.709 luminance in linear light: 0 is black \
                     and white, 1 leaves the picture, 2 doubles the color.",
                ),
                float("temperature", 0.0, -1.0, 1.0).describe(
                    "White balance warmth: positive raises red and lowers blue, negative the \
                     opposite, by half a stop each per unit; 0 leaves the picture.",
                ),
                float("tint", 0.0, -1.0, 1.0).describe(
                    "Green against magenta: positive raises green, negative lowers it, by half a \
                     stop per unit; 0 leaves the picture.",
                ),
            ],
        )
        .describe(
            "Grades the picture in linear light with exposure, white balance, contrast around \
             middle gray and saturation, then encodes it back to sRGB. Alpha is kept.",
        ),
        lut_3d_definition(),
        simple_effect(
            "invert",
            INVERT,
            vec![float("amount", 1.0, 0.0, 1.0).describe(
                "How far each channel moves toward its inverse: 0 leaves the picture, 1 is the \
                 full negative.",
            )],
        )
        .describe(
            "Turns the picture into its negative: each sRGB-encoded channel becomes one minus \
             itself. Alpha is kept.",
        ),
        simple_effect(
            "black-and-white",
            BLACK_AND_WHITE,
            vec![
                float("amount", 1.0, 0.0, 1.0).describe(
                    "How far the picture moves toward the gray version: 0 leaves it, 1 is fully \
                     black and white.",
                ),
                float("red", 0.2126, -2.0, 3.0).describe(
                    "Weight of the red channel (linear light) in the gray: higher makes reds \
                     lighter, negative makes them darker.",
                ),
                float("green", 0.7152, -2.0, 3.0).describe(
                    "Weight of the green channel (linear light) in the gray: higher makes greens \
                     lighter, negative makes them darker.",
                ),
                float("blue", 0.0722, -2.0, 3.0).describe(
                    "Weight of the blue channel (linear light) in the gray: higher makes blues \
                     lighter, negative makes them darker.",
                ),
            ],
        )
        .describe(
            "Turns the picture gray from a weighted sum of its red, green and blue in linear \
             light, clamped to 0..1 and encoded back to sRGB; the default weights are the BT.709 \
             luminance. Alpha is kept.",
        ),
        simple_effect(
            "sepia",
            SEPIA,
            vec![float("amount", 1.0, 0.0, 1.0).describe(
                "How far the picture moves toward the sepia tone: 0 leaves it, 1 is full sepia.",
            )],
        )
        .describe(
            "Tones the picture warm brown with the common sepia matrix on sRGB-encoded values; \
             white becomes a pale cream. Alpha is kept.",
        ),
        simple_effect(
            "duotone",
            DUOTONE,
            vec![
                color("shadows", [0.08, 0.05, 0.25, 1.0])
                    .describe("Color that black maps to, straight sRGB; its alpha is not used."),
                color("highlights", [1.0, 0.85, 0.55, 1.0])
                    .describe("Color that white maps to, straight sRGB; its alpha is not used."),
                float("amount", 1.0, 0.0, 1.0).describe(
                    "How far the picture moves toward the two-tone version: 0 leaves it, 1 is \
                     fully duotone.",
                ),
            ],
        )
        .describe(
            "Recolors the picture with two colors: each pixel's gray (BT.709 luminance, \
             sRGB-encoded) picks a color on a straight blend from `shadows` at black to \
             `highlights` at white. Alpha is kept.",
        ),
        simple_effect(
            "gradient-map",
            GRADIENT_MAP,
            vec![
                color("shadows", [0.0, 0.0, 0.0, 1.0])
                    .describe("Color that black maps to, straight sRGB; its alpha is not used."),
                color("midtones", [0.5, 0.5, 0.5, 1.0]).describe(
                    "Color that the gray at `midpoint` maps to, straight sRGB; its alpha is not \
                     used.",
                ),
                color("highlights", [1.0, 1.0, 1.0, 1.0])
                    .describe("Color that white maps to, straight sRGB; its alpha is not used."),
                float("midpoint", 0.5, 0.05, 0.95).describe(
                    "Gray level, from 0 black to 1 white on the sRGB-encoded scale, that maps \
                     exactly to `midtones`.",
                ),
                float("amount", 1.0, 0.0, 1.0).describe(
                    "How far the picture moves toward the mapped colors: 0 leaves it, 1 is fully \
                     mapped.",
                ),
            ],
        )
        .describe(
            "Recolors the picture through a three-color gradient: each pixel's gray (BT.709 \
             luminance, sRGB-encoded) picks a color blended from `shadows` at black through \
             `midtones` at `midpoint` to `highlights` at white. Alpha is kept.",
        ),
        simple_effect(
            "posterize",
            POSTERIZE,
            vec![float_step("levels", 6.0, 2.0, 64.0, 1.0).describe(
                "Number of evenly spaced values each channel keeps, black and full intensity \
                 included; rounded to a whole number, 2 leaves each channel only off or on.",
            )],
        )
        .describe(
            "Reduces the colors to flat bands by rounding each sRGB-encoded channel to the \
             nearest of `levels` values. Alpha is kept.",
        ),
        simple_effect(
            "threshold",
            THRESHOLD,
            vec![
                float("level", 0.5, 0.0, 1.0).describe(
                    "Gray level, from 0 black to 1 white on the sRGB-encoded scale, above which \
                     pixels turn white.",
                ),
                float("softness", 0.0, 0.0, 0.5).describe(
                    "Width of a smooth ramp from black to white centred on `level`; 0 is a hard \
                     cut.",
                ),
            ],
        )
        .describe(
            "Turns the picture pure black and white: pixels whose gray (BT.709 luminance, \
             sRGB-encoded) is above `level` become white, the others black. Alpha is kept.",
        ),
        simple_effect(
            "levels",
            LEVELS,
            vec![
                choice("channel", 0, &["all", "red", "green", "blue"]).describe(
                    "Channels to change: `all` applies the same levels to red, green and blue; \
                     `red`, `green` or `blue` changes that channel alone.",
                ),
                float("input_black", 0.0, 0.0, 1.0).describe(
                    "Input value that becomes `output_black`; darker values are clipped to it.",
                ),
                float("input_white", 1.0, 0.0, 1.0).describe(
                    "Input value that becomes `output_white`; brighter values are clipped to it.",
                ),
                float("gamma", 1.0, 0.1, 10.0).describe(
                    "Midtone curve between the input points: above 1 brightens the midtones, \
                     below 1 darkens them, 1 is a straight line.",
                ),
                float("output_black", 0.0, 0.0, 1.0).describe(
                    "Output value for `input_black` and below; raising it lifts the blacks.",
                ),
                float("output_white", 1.0, 0.0, 1.0).describe(
                    "Output value for `input_white` and above; lowering it dims the whites.",
                ),
            ],
        )
        .describe(
            "Remaps tones on sRGB-encoded values, for all channels or one: the input range is \
             stretched to 0..1, bent by a gamma and placed in the output range. Alpha is kept.",
        ),
        simple_effect(
            "hue-saturation",
            HUE_SATURATION,
            vec![
                degrees("hue", 0.0, -180.0, 180.0).describe(
                    "Hue rotation in degrees around the color wheel: positive turns red toward \
                     yellow and green, negative toward magenta and blue; 0 leaves the picture.",
                ),
                float("saturation", 0.0, -1.0, 1.0).describe(
                    "Relative HSV saturation change: 0 leaves the picture, 1 doubles it (capped \
                     at full), -1 removes all color, leaving each pixel the gray of its largest \
                     channel, brighter than a luminance black and white.",
                ),
                float("lightness", 0.0, -1.0, 1.0).describe(
                    "Mix toward white (positive) or black (negative): 1 is all white, -1 all \
                     black, 0 leaves the picture.",
                ),
            ],
        )
        .describe(
            "Rotates hue and scales saturation in HSV on sRGB-encoded values, then mixes the \
             result toward white or black. Alpha is kept.",
        ),
        simple_effect(
            "vibrance",
            VIBRANCE,
            vec![float("amount", 0.0, -1.0, 1.0).describe(
                "Saturation change weighted by how muted each color is: positive adds color, \
                 negative removes it, fully saturated colors are left as they are; 0 leaves the \
                 picture.",
            )],
        )
        .describe(
            "Raises or lowers saturation mostly in muted colors, protecting colors that are \
             already strong; works on sRGB-encoded values around their BT.709 luminance. Alpha \
             is kept.",
        ),
        simple_effect(
            "channel-mixer",
            CHANNEL_MIXER,
            vec![
                mix_row("red", [1.0, 0.0, 0.0, 0.0]).describe(
                    "Output red as weights of input red (x), green (y) and blue (z) plus a \
                     constant (w); [1, 0, 0, 0] leaves red as it is.",
                ),
                mix_row("green", [0.0, 1.0, 0.0, 0.0]).describe(
                    "Output green as weights of input red (x), green (y) and blue (z) plus a \
                     constant (w); [0, 1, 0, 0] leaves green as it is.",
                ),
                mix_row("blue", [0.0, 0.0, 1.0, 0.0]).describe(
                    "Output blue as weights of input red (x), green (y) and blue (z) plus a \
                     constant (w); [0, 0, 1, 0] leaves blue as it is.",
                ),
                boolean("monochrome", false).describe(
                    "When true, the output red result is used for all three channels, giving a \
                     gray picture.",
                ),
            ],
        )
        .describe(
            "Rebuilds each output channel as a weighted sum of the input red, green and blue \
             plus a constant, on sRGB-encoded values. Alpha is kept.",
        ),
        simple_effect(
            "lift-gamma-gain",
            LIFT_GAMMA_GAIN,
            vec![
                wheel("lift").describe(
                    "Shadow wheel: per-channel offsets red (x), green (y), blue (z) plus a \
                     master (w) added to all three; positive raises the blacks with white held, \
                     0 leaves them.",
                ),
                wheel("gamma").describe(
                    "Midtone wheel: per-channel red (x), green (y), blue (z) plus a master (w) \
                     added to all three; positive brightens the midtones, negative darkens them, \
                     with black and white held; 0 leaves them.",
                ),
                wheel("gain").describe(
                    "Highlight wheel: per-channel red (x), green (y), blue (z) plus a master (w) \
                     added to all three; each channel is multiplied by 1 plus its value, so \
                     white moves most and black stays; 0 leaves it.",
                ),
            ],
        )
        .describe(
            "Grades shadows, midtones and highlights with three color wheels on sRGB-encoded \
             values: lift raises the blacks, gamma bends the midtones, gain scales toward the \
             whites. Alpha is kept.",
        ),
        simple_effect(
            "color-isolate",
            COLOR_ISOLATE,
            vec![
                degrees("hue", 120.0, 0.0, 360.0).describe(
                    "Hue to keep, in degrees on the HSV color wheel: 0 red, 60 yellow, 120 \
                     green, 180 cyan, 240 blue, 300 magenta.",
                ),
                degrees("range", 30.0, 0.0, 180.0)
                    .describe("Degrees either side of `hue` within which colors are kept fully."),
                degrees("softness", 20.0, 0.0, 180.0).describe(
                    "Degrees beyond `range` over which kept color fades to gray; 0 is a hard \
                     cut.",
                ),
                float("amount", 1.0, 0.0, 1.0).describe(
                    "How gray the other colors become: 0 leaves the picture, 1 is fully gray.",
                ),
            ],
        )
        .describe(
            "Turns every color gray except hues near `hue`, for a color-pop look; nearly gray \
             pixels are never kept. The gray is the BT.709 luminance, sRGB-encoded. Alpha is \
             kept.",
        ),
        simple_effect(
            "solarize",
            SOLARIZE,
            vec![float("threshold", 0.5, 0.0, 1.0).describe(
                "Channel value, from 0 to 1, above which a channel is inverted: 0 inverts every \
                 channel above black, 1 leaves the picture.",
            )],
        )
        .describe(
            "Inverts every sRGB-encoded channel above `threshold` and leaves the rest, like a \
             print exposed to light while developing. Alpha is kept.",
        ),
        simple_effect(
            "fill",
            FILL,
            vec![
                color("color", [1.0, 1.0, 1.0, 1.0]).describe(
                    "Fill color, straight sRGB; its alpha scales `amount`, so a half-transparent \
                     color fills halfway.",
                ),
                float("amount", 1.0, 0.0, 1.0).describe(
                    "How far the picture moves toward the fill color: 0 leaves it, 1 replaces \
                     it (times the color's alpha).",
                ),
            ],
        )
        .describe(
            "Paints the picture one flat color while keeping its alpha, so shapes and soft \
             edges stay and only their color changes.",
        ),
        simple_effect(
            "shadows-highlights",
            SHADOWS_HIGHLIGHTS,
            vec![
                float("shadows", 0.0, -1.0, 1.0).describe(
                    "Positive lifts the dark tones, negative deepens them; 0 leaves them.",
                ),
                float("highlights", 0.0, -1.0, 1.0).describe(
                    "Positive brightens the bright tones, negative pulls them down to recover \
                     detail; 0 leaves them.",
                ),
                float("tonal_width", 0.5, 0.05, 1.0).describe(
                    "How far from each end of the luma range the adjustment reaches: small \
                     values touch only the deepest shadows and brightest highlights.",
                ),
            ],
        )
        .describe(
            "Brightens or darkens the dark and bright tones separately, like the Shadows and \
             Highlights controls of photo editors. Each pixel's sRGB-encoded color is scaled, so \
             hue and saturation stay and pure black and white do not move. Alpha is kept.",
        ),
    ]
}

/// One channel mixer output row: red, green, blue and constant weights in `-2..=2`.
fn mix_row(name: &str, default: [f32; 4]) -> ParamSpec {
    ParamSpec {
        min: Some(-2.0),
        max: Some(2.0),
        step: Some(0.01),
        ..thresholds(name, default)
    }
}

/// A grading wheel: rgb offset plus master offset in w, each in `-1..=1`.
fn wheel(name: &str) -> ParamSpec {
    ParamSpec {
        min: Some(-1.0),
        max: Some(1.0),
        step: Some(0.005),
        ..thresholds(name, [0.0; 4])
    }
}
