//! The "Stylize" group: looks laid over a picture.

use alpha2_shaders::{
    CRT, EDGE_DETECT, EMBOSS, EXPANDED_EFFECT, FILM_GRAIN, GLITCH_EFFECT, HALFTONE, LENS_FLARE,
    LETTERBOX, LIGHT_LEAK, LIGHT_SWEEP, OIL_PAINT, OUTLINE, RGB_SPLIT, VHS, VIGNETTE,
};

use crate::EffectDef;
use crate::builtins::{
    DROP_SHADOW_ID, GLINT_ID, boolean, choice, color, degrees, float, float_step, glow_definition,
    simple_effect, vec2_range,
};

#[expect(clippy::too_many_lines, reason = "the catalog group is one list")]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        simple_effect(
            "vignette",
            VIGNETTE,
            vec![
                float("amount", 0.45, 0.0, 1.0).describe(
                    "How dark the outside gets: 0 leaves the picture as it is, 1 fades it to \
                     black.",
                ),
                float("radius", 0.72, 0.0, 1.5).describe(
                    "Distance from the centre where the darkening is half done, as a fraction \
                     of the centre-to-corner distance: 1 puts it at the corners.",
                ),
                float("softness", 0.45, 0.01, 1.0).describe(
                    "Half the width of the fade from untouched to fully darkened, in the same \
                     unit as `radius`: small values give a hard edge.",
                ),
                vec2_range("center", [0.5, 0.5], -0.5, 1.5, 0.01).describe(
                    "The vignette's centre in picture fractions, (0, 0) top-left and (1, 1) \
                     bottom-right; distances are measured from it.",
                ),
                float("roundness", 0.0, 0.0, 1.0).describe(
                    "Shape of the vignette: 0 follows the picture's aspect (oval on a wide \
                     picture), 1 is a circle; between blends the two.",
                ),
                color("color", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color the outside fades toward, its alpha a strength; black darkens as \
                     without it.",
                ),
            ],
        )
        .describe(
            "Darkens the picture toward its edges and corners by scaling its sRGB-encoded color \
             down, or fades it toward `color`. By default the shape follows the picture's \
             aspect, so it is oval on a wide picture; `roundness` makes it a circle and \
             `center` moves it. Alpha is kept.",
        ),
        glow_definition(),
        simple_effect(
            "film-grain",
            FILM_GRAIN,
            vec![
                float("amount", 0.18, 0.0, 1.0).describe(
                    "Strength of the grain: each grain brightens or darkens all channels by up \
                     to half this value; 0 leaves the picture as it is.",
                ),
                float("size", 1.4, 0.5, 6.0).describe(
                    "Width of one grain in project pixels, so a half-scale preview shows the \
                     same grain at half the pixel count.",
                ),
                float("colored", 0.0, 0.0, 1.0).describe(
                    "How far each channel takes its own grain: 0 is monochrome grain, 1 \
                     independent grain per channel.",
                ),
                float("response", 0.0, 0.0, 1.0).describe(
                    "How far the grain follows the tones: 0 is uniform, 1 strongest in the \
                     mid-tones and none in pure black and white.",
                ),
            ],
        )
        .describe(
            "Adds random grain over the picture, monochrome unless `colored` is set, with a new \
             pattern at every point in time. Works on straight sRGB-encoded color; alpha is kept and fully \
             transparent pixels stay clear.",
        ),
        simple_effect(
            "rgb-split",
            RGB_SPLIT,
            vec![
                choice("mode", 0, &["linear", "radial"]).describe(
                    "`linear` shifts the red and blue copies in opposite directions along \
                     `angle`; `radial` shrinks the red copy toward the centre and enlarges the \
                     blue copy, so the split grows toward the edges.",
                ),
                float_step("amount", 0.005, 0.0, 0.05, 0.0005).describe(
                    "How far the channels separate: in `linear`, each copy's shift as a \
                     fraction of the picture's height; in `radial`, the shift grows from 0 at \
                     the centre to twice this fraction of the picture's size at its edges.",
                ),
                degrees("angle", 0.0, -360.0, 360.0).describe(
                    "Direction the blue copy moves in `linear` mode, in degrees \
                     counter-clockwise on screen from rightward; the red copy moves the opposite \
                     way. Not used by `radial`.",
                ),
            ],
        )
        .describe(
            "Separates the red and blue channels into offset copies, like chromatic aberration; \
             green stays in place. Alpha covers all three copies.",
        ),
        simple_effect(
            "glitch",
            GLITCH_EFFECT,
            vec![
                float("amount", 0.5, 0.0, 1.0).describe(
                    "Share of rows that jump (half of this value) and how far they jump (up to \
                     a tenth of the picture's width at 1); 0 leaves the picture as it is.",
                ),
                float_step("block_size", 0.05, 0.005, 0.5, 0.005).describe(
                    "Height of each row of blocks, as a fraction of the picture's height.",
                ),
                float_step("speed", 10.0, 0.0, 60.0, 1.0)
                    .describe("New random patterns per second; 0 holds one pattern still."),
                float_step("color_split", 0.01, 0.0, 0.05, 0.0005).describe(
                    "How far red shifts left and blue shifts right in jumping rows, as a \
                     fraction of the picture's height; 0 keeps the colors together.",
                ),
                float_step("seed", 0.0, 0.0, 1000.0, 1.0)
                    .describe("Picks a different random pattern; rounded to a whole number."),
            ],
        )
        .with_time_scale("speed")
        .describe(
            "Makes random horizontal rows of the picture jump sideways with their red and blue \
             channels split apart, changing pattern over time like a damaged digital signal.",
        ),
        crt_definition(),
        vhs_definition(),
        simple_effect(
            "halftone",
            HALFTONE,
            vec![
                choice("mode", 0, &["mono", "color"]).describe(
                    "`mono` draws black dots on white paper, larger where the picture is \
                     darker; `color` draws red, green and blue dots on black, each larger where \
                     its channel is brighter.",
                ),
                float_step("cells", 80.0, 10.0, 400.0, 1.0).describe(
                    "Number of dot cells across the picture's width; fewer cells give larger \
                     dots.",
                ),
                degrees("angle", 45.0, -90.0, 90.0).describe(
                    "Rotation of the dot grid in degrees, counter-clockwise on screen: 0 lines \
                     the dots up in rows and columns, 45 on diagonals.",
                ),
                color("ink", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color of the dots in `mono` mode; its alpha is the dots' opacity.",
                ),
                color("paper", [1.0, 1.0, 1.0, 1.0]).describe(
                    "Color between the dots in `mono` mode; alpha 0 leaves only the dots.",
                ),
            ],
        )
        .describe(
            "Redraws the picture as a printed grid of round dots, each sized by the color at its \
             cell's centre; `mono` mode prints `ink` on `paper`. The source's alpha is kept, \
             scaled by the ink and paper alphas.",
        ),
        simple_effect(
            "emboss",
            EMBOSS,
            vec![
                degrees("angle", 135.0, -360.0, 360.0).describe(
                    "Direction of the relief in degrees, counter-clockwise on screen from \
                     rightward (135 is up-left): edges where the picture gets brighter toward \
                     this direction turn light, edges where it gets darker turn dark.",
                ),
                float_step("distance", 0.0015, 0.0, 0.01, 0.0001).describe(
                    "Distance from each pixel to the two points it compares, as a fraction of \
                     the picture's height; larger values give wider ridges.",
                ),
                float("strength", 1.0, 0.0, 5.0).describe(
                    "Multiplies the relief: 0 gives flat mid gray (or the unchanged colors with \
                     `keep_color`).",
                ),
                boolean("keep_color", false).describe(
                    "When true, the relief is added to the picture's own colors instead of to \
                     mid gray.",
                ),
            ],
        )
        .describe(
            "Turns the picture into a gray relief by comparing the brightness on either side of \
             each pixel along one direction; the edges of transparent areas stand out too. \
             Alpha is kept.",
        ),
        simple_effect(
            "edge-detect",
            EDGE_DETECT,
            vec![
                float_step("width", 0.001, 0.0002, 0.01, 0.0001).describe(
                    "Distance between the compared samples, as a fraction of the picture's \
                     height; larger values give thicker lines.",
                ),
                float("strength", 1.0, 0.0, 5.0).describe(
                    "Multiplies the brightness of the lines; 0 gives black (white when \
                     inverted).",
                ),
                boolean("invert", false).describe(
                    "When true, draws dark lines on white and makes the whole picture opaque.",
                ),
                boolean("colored", false).describe(
                    "When true, each color channel keeps its own edges, giving colored lines \
                     instead of gray ones.",
                ),
            ],
        )
        .describe(
            "Draws the picture's edges as bright lines on black, using a Sobel filter that \
             also finds the edges of transparent areas. Alpha is kept unless `invert` is on.",
        ),
        drop_shadow_definition(),
        outline_definition(),
        simple_effect(
            "light-leak",
            LIGHT_LEAK,
            vec![
                color("color", [1.0, 0.55, 0.2, 1.0]).describe(
                    "Color of the light as straight sRGB RGBA; its alpha scales the light's \
                     strength.",
                ),
                float("intensity", 0.6, 0.0, 2.0).describe(
                    "Brightness of the light: 0 adds nothing, values above 1 burn the middle of \
                     the blobs out to the full color.",
                ),
                vec2_range("position", [0.15, 0.2], -0.5, 1.5, 0.01).describe(
                    "Centre of the main blob as [x, y] fractions of the picture, from (0, 0) at \
                     the top-left corner to (1, 1) at the bottom-right; values outside 0..1 put \
                     it beyond the frame. A smaller second blob sits a quarter of the width to \
                     the right and a tenth of the height below.",
                ),
                float("size", 0.6, 0.05, 2.0)
                    .describe("Radius of the blobs, as a fraction of the picture's height."),
                float_step("speed", 0.2, 0.0, 5.0, 0.01)
                    .describe("How fast the blobs drift around `position`; 0 holds them still."),
                float_step("seed", 0.0, 0.0, 1000.0, 1.0)
                    .describe("Picks a different drift path; rounded to a whole number."),
            ],
        )
        .with_time_scale("speed")
        .describe(
            "Screens two soft blobs of colored light over the picture that drift slowly over \
             time, like light leaking into a film camera. Alpha is kept, so transparent pixels \
             stay clear.",
        ),
        letterbox_definition(),
        simple_effect(
            "oil-paint",
            OIL_PAINT,
            vec![float_step("radius", 0.004, 0.0, 0.015, 0.0005).describe(
                "Size of the brush patches, as a fraction of the picture's height; 0 leaves \
                     the picture as it is.",
            )],
        )
        .describe(
            "Repaints the picture in flat, painterly patches while keeping edges sharp, using a \
             Kuwahara filter. Alpha is filtered with the color.",
        ),
        glint_definition(),
        lens_flare_definition(),
        light_sweep_definition(),
    ]
}

fn lens_flare_definition() -> EffectDef {
    simple_effect(
        "lens-flare",
        LENS_FLARE,
        vec![
            vec2_range("center", [0.3, 0.3], -1.0, 2.0, 0.01).describe(
                "Where the light source is, as [x, y] fractions of the picture from (0, 0) at \
                 the top-left corner to (1, 1) at the bottom-right; outside 0..1 the source is \
                 off the frame and its ghosts still cross it.",
            ),
            float("intensity", 1.0, 0.0, 2.0)
                .describe("Brightness of the whole flare; 0 draws nothing."),
            float("size", 0.3, 0.01, 1.0).describe(
                "Scale of every part of the flare; at 1 the halo fades out over about a third \
                 of the picture's height from the source.",
            ),
            color("color", [1.0, 0.9, 0.75, 1.0]).describe(
                "Tint multiplied into every part of the flare; its alpha scales the brightness.",
            ),
            float("streak", 0.3, 0.0, 1.0)
                .describe("Brightness of the horizontal streak through the source; 0 draws none."),
            float_step("ghosts", 5.0, 0.0, 8.0, 1.0).describe(
                "How many of the eight ghosts are drawn, nearest the source first; a fraction \
                 fades the last one in.",
            ),
        ],
    )
    .describe(
        "A camera lens flare: a bright core and halo, a faint ring, a horizontal streak and up \
         to eight ghosts along the line from the source through the frame's centre, screened \
         over the picture. Alpha is kept, so the flare shows only where the picture is.",
    )
}

fn light_sweep_definition() -> EffectDef {
    simple_effect(
        "light-sweep",
        LIGHT_SWEEP,
        vec![
            vec2_range("center", [0.5, 0.5], -1.0, 2.0, 0.01).describe(
                "A point the middle of the band passes through, as [x, y] fractions of the \
                 picture from (0, 0) at the top-left corner; outside 0..1 the band starts or \
                 ends off the frame. Key it to sweep the band across.",
            ),
            degrees("angle", 30.0, -360.0, 360.0).describe(
                "Turn of the band in degrees, clockwise; at 0 the band is upright and moves \
                 sideways with `center`'s x.",
            ),
            float("width", 0.2, 0.001, 2.0)
                .describe("Width of the band across, as a fraction of the picture's height."),
            choice("shape", 1, &["linear", "smooth", "sharp"]).describe(
                "Profile across the band: `linear` falls off evenly to its sides, `smooth` \
                 eases out, `sharp` is a solid band with antialiased sides.",
            ),
            float("intensity", 0.6, 0.0, 2.0)
                .describe("Light added in the middle of the band; 0 adds none."),
            float("edge_intensity", 1.0, 0.0, 4.0).describe(
                "Extra light on the inner edges of the picture's alpha inside the band; an \
                 opaque full-frame picture has no such edges.",
            ),
            float_step("edge_thickness", 0.005, 0.0, 0.05, 0.0005).describe(
                "How far inside the alpha's edges the extra light reaches, as a fraction of \
                 the picture's height; 0 lights no edges.",
            ),
            color("color", [1.0, 1.0, 1.0, 1.0])
                .describe("Color of the light; its alpha scales it."),
        ],
    )
    .describe(
        "A band of light through `center` at `angle`, added to the picture inside its alpha \
         and brighter on the alpha's inner edges, like a glint passing over a logo. Alpha is \
         kept.",
    )
}

fn crt_definition() -> EffectDef {
    simple_effect(
        "crt",
        CRT,
        vec![
            float("curvature", 0.1, 0.0, 0.5).describe(
                "How much the picture bulges like a curved tube; 0 keeps it flat. Corners that \
                 bend past the frame turn transparent.",
            ),
            float("scanlines", 0.35, 0.0, 1.0).describe(
                "Darkness of the gaps between scanlines: 0 draws no lines, 1 makes the gaps \
                 black.",
            ),
            float_step("line_count", 240.0, 50.0, 1080.0, 1.0).describe(
                "Number of scanlines over the picture's height, capped at one per two output \
                 pixel rows.",
            ),
            float("mask", 0.2, 0.0, 1.0).describe(
                "Strength of the aperture mask, which dims two of the three color channels in \
                 each output pixel column to form red, green and blue stripes; 0 draws no mask.",
            ),
            float("vignette", 0.3, 0.0, 1.0)
                .describe("How much the corners darken: 0 not at all, 1 to black."),
        ],
    )
    .describe(
        "Makes the picture look like an old tube screen: curved glass, scanlines, an aperture \
         mask and darkened corners. Mask stripes are one output pixel wide, so a half-scale \
         preview shows them at a different density than the export.",
    )
}

fn vhs_definition() -> EffectDef {
    simple_effect(
        "vhs",
        VHS,
        vec![
            float("amount", 0.5, 0.0, 1.0).describe(
                "Strength of the sideways row wobble, of the tearing inside the tracking band \
                 and of the band's brightening; 0 turns them off.",
            ),
            float("noise", 0.15, 0.0, 1.0).describe(
                "Strength of the flickering grain, one grain per output pixel; 0 draws no \
                 grain.",
            ),
            float("bleed", 0.5, 0.0, 1.0).describe(
                "How much color is taken from a smear a few output pixels to the left, so colors \
                 trail to the right of their shapes: 0 keeps colors in place, 1 takes all of \
                 it from the smear.",
            ),
            float_step("speed", 1.0, 0.0, 10.0, 0.05).describe(
                "How fast the wobble, the tracking band and the grain change; at 1 the band rolls \
                 from top to bottom every 10 seconds, and 0 freezes everything.",
            ),
            float_step("seed", 0.0, 0.0, 1000.0, 1.0)
                .describe("Picks a different random pattern; rounded to a whole number."),
        ],
    )
    .with_time_scale("speed")
    .describe(
        "Makes the picture look like worn video tape: wobbling rows, a rolling tracking band \
         that tears rows, color bleeding to the right and flickering grain, all moving over \
         time. Bleed and grain are measured in output pixels, so a half-scale preview bleeds \
         relatively twice as far.",
    )
}

pub(crate) fn outline_definition() -> EffectDef {
    simple_effect(
        "outline",
        OUTLINE,
        vec![
            color("color", [1.0, 1.0, 1.0, 1.0]).describe(
                "Stroke color as straight sRGB RGBA; its alpha sets the stroke's opacity.",
            ),
            float_step("width", 0.004, 0.0, 0.03, 0.0005).describe(
                "How far the stroke reaches outward from the shapes' edges, as a fraction \
                 of the picture's height; 0 draws no stroke.",
            ),
        ],
    )
    .describe(
        "Draws a solid stroke around the outside of the picture's visible shapes, under the \
         picture, so it shows only where the picture is transparent. Useful on text and \
         cutouts.",
    )
}

pub(crate) fn drop_shadow_definition() -> EffectDef {
    EffectDef {
        id: DROP_SHADOW_ID.into(),
        ..simple_effect(
            "drop-shadow",
            EXPANDED_EFFECT,
            vec![
                color("color", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Shadow color as straight sRGB RGBA; its alpha multiplies `opacity`.",
                ),
                float("opacity", 0.6, 0.0, 1.0).describe(
                    "Opacity of the shadow: 0 hides it, 1 makes it as solid as the picture's \
                     alpha.",
                ),
                degrees("angle", -45.0, -360.0, 360.0).describe(
                    "Direction the shadow is moved in degrees, counter-clockwise on screen from \
                     rightward: 0 is right, 90 up, -45 down-right.",
                ),
                float_step("distance", 0.01, 0.0, 0.2, 0.0005).describe(
                    "How far the shadow is moved, as a fraction of the picture's shorter side.",
                ),
                float_step("softness", 0.01, 0.0, 0.2, 0.0005).describe(
                    "Twice the standard deviation of the shadow's blur, as a fraction of the \
                     picture's shorter side; 0 gives a hard shadow.",
                ),
                boolean("shadow_only", false)
                    .describe("When true, draws only the shadow and leaves the picture out."),
            ],
        )
        .describe(
            "Draws a blurred, offset copy of the picture's alpha in a solid color under the \
             picture. It is applied before the clip's transform, so the shadow moves and rotates \
             with the clip.",
        )
    }
}

fn letterbox_definition() -> EffectDef {
    simple_effect(
        "letterbox",
        LETTERBOX,
        vec![
            float_step("aspect", 2.39, 1.0, 4.0, 0.01).describe(
                "Width over height of the window left open, such as 2.39 for widescreen \
                 cinema: a window wider than the picture gets bars above and below, a narrower \
                 one bars at the sides.",
            ),
            color("color", [0.0, 0.0, 0.0, 1.0]).describe(
                "Bar color as straight sRGB RGBA; the bars replace the picture, so an alpha \
                 below 1 lets what lies under the clip show through them.",
            ),
        ],
    )
    .describe(
        "Covers the picture outside a centred window of a given aspect ratio with solid bars, \
         transparent areas included. It is applied before the clip's transform, so the bars \
         scale with the clip.",
    )
}

pub(crate) fn glint_definition() -> EffectDef {
    EffectDef {
        id: GLINT_ID.into(),
        ..simple_effect(
            "glint",
            EXPANDED_EFFECT,
            vec![
                float("threshold", 0.7, 0.0, 1.0).describe(
                    "Channel value, from 0 to 1 on sRGB-encoded values, above which a channel \
                     throws streaks; 0 makes the whole picture streak, 1 none of it.",
                ),
                float("knee", 0.1, 0.0, 1.0).describe(
                    "Width of brightness over which the streaks fade in around `threshold`, \
                     starting half of it below; 0 is a hard threshold. It counts up to twice \
                     `threshold`, so black never streaks.",
                ),
                choice("arms", 1, &["two", "four", "six", "eight"]).describe(
                    "Number of streaks from each bright point, in opposite pairs spaced evenly \
                     around the circle.",
                ),
                float_step("length", 0.15, 0.0, 0.5, 0.001).describe(
                    "Twice the standard deviation of each streak's falloff, as a fraction of \
                     the picture's shorter side; 0 adds the bright parts without streaks.",
                ),
                degrees("angle", 0.0, -360.0, 360.0).describe(
                    "Direction of the first pair of streaks in degrees, counter-clockwise on \
                     screen from horizontal: 0 is horizontal, 45 a diagonal.",
                ),
                float("intensity", 2.0, 0.0, 10.0).describe(
                    "Strength of the streaks added back: 0 adds nothing, higher values brighten \
                     them, clipped at white.",
                ),
                color("color", [1.0, 1.0, 1.0, 1.0]).describe(
                    "Tint of the streaks, its alpha a strength; white keeps the picture's own \
                     colors.",
                ),
            ],
        )
        .describe(
            "Adds star-shaped streaks of light across the bright parts, like a star filter on a \
             lens: what each sRGB-encoded channel has above `threshold` is blurred along each \
             arm's line, tinted by `color` and added back. Alpha is kept, so the streaks do not \
             spread into transparent areas.",
        )
    }
}
