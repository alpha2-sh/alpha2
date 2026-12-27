//! The "Distort" group: effects that move a picture's pixels.

use alpha2_shaders::{
    BULGE, CORNER_PIN, CROP, DISPLACEMENT_MAP, FRACTURE, KALEIDOSCOPE_EFFECT, LENS_DISTORTION,
    MIRROR, OFFSET, PIXELATE_EFFECT, POLAR_COORDINATES, RIPPLE_EFFECT, SHAKE, SWIRL_EFFECT, TILE,
    TURBULENT_DISPLACE, WAVE_WARP,
};

use crate::builtins::{
    boolean, choice, color, degrees, float, float_step, simple_effect, vec2_range,
};
use crate::{EffectDef, InputSpec, ParamSpec};

/// What a distortion shows where it reads past the source.
fn edge(default: u32) -> ParamSpec {
    choice(
        "edge",
        default,
        &["transparent", "clamp", "repeat", "mirror"],
    )
    .describe(
        "What shows where the effect reads beyond the picture's edges: `transparent` leaves it \
         clear, `clamp` stretches the edge pixels outward, `repeat` tiles the picture and \
         `mirror` tiles it with every other copy flipped.",
    )
}

const CHANNELS: &[&str] = &["red", "green", "blue", "alpha", "luma"];

#[allow(clippy::too_many_lines)]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        simple_effect(
            "pixelate",
            PIXELATE_EFFECT,
            vec![
                float("blocks", 48.0, 2.0, 400.0).describe(
                    "How many blocks fit across the picture's width, at least 2; the blocks keep \
                     their shape, so the count down the picture follows its aspect ratio.",
                ),
                choice("shape", 0, &["square", "hexagon"]).describe(
                    "`square` draws a square grid starting at the top-left corner; `hexagon` \
                     draws pointy-top hexagons with one centred on the picture's centre.",
                ),
            ],
        )
        .describe(
            "Breaks the picture into flat blocks, each filled with the color at its centre, \
             as squares or hexagons.",
        ),
        simple_effect(
            "crop",
            CROP,
            vec![
                vec2_range("top_left", [0.0, 0.0], 0.0, 1.0, 0.005).describe(
                    "How much to cut from the left (x) and the top (y), in fractions of the \
                     picture's width and height; 0 cuts nothing.",
                ),
                vec2_range("bottom_right", [0.0, 0.0], 0.0, 1.0, 0.005).describe(
                    "How much to cut from the right (x) and the bottom (y), measured inward from \
                     those edges in fractions of the picture's width and height; 0 cuts nothing.",
                ),
                float_step("feather", 0.004, 0.0, 0.2, 0.002).describe(
                    "Softness of each cut edge: the fade runs this far either side of the cut \
                     line, in fractions of the picture's width (left, right) or height (top, \
                     bottom). Sides that are not cut stay sharp.",
                ),
            ],
        )
        .describe(
            "Cuts the picture's sides away to transparent, with a soft edge along each cut; the \
             picture does not move or scale. Cuts that meet or cross leave nothing.",
        ),
        simple_effect(
            "mirror",
            MIRROR,
            vec![
                choice("axis", 0, &["horizontal", "vertical"]).describe(
                    "`horizontal` reflects across the vertical centre line, so left and right \
                     match; `vertical` reflects across the horizontal centre line, so top and \
                     bottom match.",
                ),
                boolean("keep_second_half", false).describe(
                    "When true, the right (or bottom) half is kept and reflected; when false, \
                     the left (or top) half is.",
                ),
            ],
        )
        .describe(
            "Reflects one half of the picture onto the other, making it symmetric about its \
             vertical or horizontal centre line.",
        ),
        simple_effect(
            "swirl",
            SWIRL_EFFECT,
            vec![
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Centre of the twist, in fractions of the picture's width (x, rightward) and \
                     height (y, downward) from its top-left corner.",
                ),
                float("radius", 0.4, 0.0, 2.0).describe(
                    "Radius of the twisted circle, in picture heights; outside it the picture is \
                     untouched.",
                ),
                degrees("angle", 180.0, -1080.0, 1080.0).describe(
                    "Turn at the centre, in degrees: positive turns the picture \
                     counter-clockwise, negative clockwise. The turn eases to 0 at `radius`.",
                ),
                edge(0),
            ],
        )
        .describe(
            "Twists the picture around a centre: most at the centre, easing smoothly to nothing \
             at `radius`.",
        ),
        simple_effect(
            "bulge",
            BULGE,
            vec![
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Centre of the bulge, in fractions of the picture's width (x, rightward) and \
                     height (y, downward) from its top-left corner.",
                ),
                float("radius", 0.4, 0.0, 2.0).describe(
                    "Radius of the affected circle, in picture heights; outside it the picture is \
                     untouched.",
                ),
                float("strength", 0.5, -1.0, 1.0).describe(
                    "Positive magnifies the middle (4x at the centre at 1), negative pinches it \
                     (about 0.57x at -1); 0 leaves the picture as it is.",
                ),
                edge(0),
            ],
        )
        .describe(
            "Magnifies or pinches the picture inside a circle around a centre, returning \
             smoothly to normal at `radius`.",
        ),
        simple_effect(
            "wave-warp",
            WAVE_WARP,
            vec![
                float_step("amplitude", 0.01, 0.0, 0.2, 0.0005).describe(
                    "How far pixels shift at a crest, in picture heights; 0 leaves the picture \
                     as it is.",
                ),
                float("wavelength", 0.2, 0.01, 2.0)
                    .describe("Distance between crests, in picture heights."),
                degrees("angle", 0.0, -360.0, 360.0).describe(
                    "Direction the wave travels, in degrees counter-clockwise from rightward: 0 \
                     travels right, 90 up. Pixels shift at right angles to it.",
                ),
                float_step("speed", 0.0, -10.0, 10.0, 0.05).describe(
                    "Wave cycles per second: positive moves the crests toward `angle`, negative \
                     the other way, 0 holds them still.",
                ),
                degrees("phase", 0.0, -360.0, 360.0).describe(
                    "Shifts the wave by part of a cycle, in degrees (360 is one wavelength); \
                     positive moves the crests back against `angle`.",
                ),
                edge(1),
                choice(
                    "wave",
                    0,
                    &["sine", "square", "triangle", "sawtooth", "noise"],
                )
                .describe(
                    "Shape of the wave: `square` shifts whole half-wavelength bands one way then \
                     the other, `sawtooth` ramps and drops back, `noise` shifts each \
                     half-wavelength band by its own random amount. Band edges are smoothed over \
                     one pixel.",
                ),
            ],
        )
        .with_time_scale("speed")
        .describe(
            "Bends the picture with a wave travelling in one direction, shifting pixels across \
             it; the wave is a sine unless `wave` names another shape. Reads the time: the wave \
             moves when `speed` is not 0.",
        ),
        simple_effect(
            "ripple",
            RIPPLE_EFFECT,
            vec![
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Centre the rings spread from, in fractions of the picture's width (x, \
                     rightward) and height (y, downward) from its top-left corner.",
                ),
                float_step("amplitude", 0.01, 0.0, 0.1, 0.0005).describe(
                    "How far pixels move toward or away from the centre at a crest, in picture \
                     heights.",
                ),
                float_step("wavelength", 0.05, 0.005, 1.0, 0.001)
                    .describe("Distance between rings, in picture heights."),
                float_step("speed", 1.0, -10.0, 10.0, 0.05).describe(
                    "Ring cycles per second: positive moves the rings outward, negative inward, \
                     0 holds them still.",
                ),
                float("decay", 2.0, 0.0, 10.0).describe(
                    "How fast the rings fade with distance from the centre: their strength is \
                     multiplied by e^(-decay x distance), distance in picture heights; 0 keeps \
                     them full everywhere.",
                ),
                edge(1),
            ],
        )
        .with_time_scale("speed")
        .describe(
            "Sends circular ripples out of a centre, pushing pixels toward and away from it, \
             fading with distance. Reads the time: the rings move when `speed` is not 0.",
        ),
        simple_effect(
            "lens-distortion",
            LENS_DISTORTION,
            vec![
                float("k1", 0.2, -1.0, 1.0).describe(
                    "Main radial distortion, with the corners at radius 1: positive is barrel \
                     distortion (straight lines bow outward, the picture squeezes toward the \
                     centre), negative is pincushion (lines bow inward).",
                ),
                float("k2", 0.0, -1.0, 1.0).describe(
                    "Higher-order radial distortion acting mostly near the edges and corners, \
                     with the same sense as `k1`; shapes how the distortion grows outward.",
                ),
                float("zoom", 1.0, 0.5, 2.0).describe(
                    "Scales the result about the centre: above 1 enlarges it, below 1 shrinks it.",
                ),
                edge(0),
            ],
        )
        .describe(
            "Bends the picture about its centre like a camera lens (the Brown-Conrady radial \
             model), as barrel or pincushion distortion, then zooms it.",
        ),
        simple_effect(
            "polar-coordinates",
            POLAR_COORDINATES,
            vec![
                choice("mode", 0, &["rect_to_polar", "polar_to_rect"]).describe(
                    "`rect_to_polar` wraps the picture into a disc: its top edge meets at the \
                     centre, its bottom edge forms the rim touching the frame's sides, and left \
                     to right runs clockwise from straight below the centre. `polar_to_rect` \
                     unwraps such a disc back into a rectangle.",
                ),
                float("amount", 1.0, 0.0, 1.0).describe(
                    "How far the warp goes, from the untouched picture at 0 to the full mapping \
                     at 1; values between bend part way rather than cross-fade.",
                ),
                edge(0),
            ],
        )
        .describe(
            "Wraps the picture around its centre into a disc, or unwraps a disc into a \
             rectangle, by swapping rectangular and polar coordinates.",
        ),
        simple_effect(
            "offset",
            OFFSET,
            vec![
                vec2_range("shift", [0.0, 0.0], -1.0, 1.0, 0.001).describe(
                    "Distance to move, in fractions of the picture's width (x, positive right) \
                     and height (y, positive down).",
                ),
                edge(2),
            ],
        )
        .describe(
            "Shifts the picture across the frame; what moves out on one side comes back per \
             `edge`, by default wrapping in from the opposite side.",
        ),
        simple_effect(
            "corner-pin",
            CORNER_PIN,
            vec![
                vec2_range("top_left", [0.0, 0.0], -1.0, 2.0, 0.001).describe(
                    "Where the picture's top-left corner lands, in fractions of the frame's \
                     width (x, rightward) and height (y, downward) from its top-left corner; \
                     values outside 0 to 1 lie beyond the frame.",
                ),
                vec2_range("top_right", [1.0, 0.0], -1.0, 2.0, 0.001).describe(
                    "Where the picture's top-right corner lands, in fractions of the frame's \
                     width (x, rightward) and height (y, downward) from its top-left corner; \
                     values outside 0 to 1 lie beyond the frame.",
                ),
                vec2_range("bottom_right", [1.0, 1.0], -1.0, 2.0, 0.001).describe(
                    "Where the picture's bottom-right corner lands, in fractions of the frame's \
                     width (x, rightward) and height (y, downward) from its top-left corner; \
                     values outside 0 to 1 lie beyond the frame.",
                ),
                vec2_range("bottom_left", [0.0, 1.0], -1.0, 2.0, 0.001).describe(
                    "Where the picture's bottom-left corner lands, in fractions of the frame's \
                     width (x, rightward) and height (y, downward) from its top-left corner; \
                     values outside 0 to 1 lie beyond the frame.",
                ),
            ],
        )
        .describe(
            "Warps the picture in perspective so its four corners land on four chosen points; \
             everything outside the resulting shape is transparent.",
        ),
        simple_effect(
            "shake",
            SHAKE,
            vec![
                float_step("amplitude", 0.02, 0.0, 0.2, 0.0005).describe(
                    "Largest shift in each direction, in picture heights; 0 turns the movement \
                     off.",
                ),
                float_step("frequency", 8.0, 0.1, 30.0, 0.1).describe(
                    "How many new random positions per second the shake passes through; higher \
                     shakes faster.",
                ),
                degrees("rotation", 0.0, 0.0, 30.0)
                    .describe("Largest turn either way, in degrees; 0 keeps the picture level."),
                float_step("zoom", 1.05, 1.0, 2.0, 0.005).describe(
                    "Constant magnification about the centre that keeps the moving edges out of \
                     view; 1 adds none.",
                ),
                float_step("seed", 0.0, 0.0, 1000.0, 1.0)
                    .describe("Picks a different shake for each whole number."),
                edge(1),
            ],
        )
        .describe(
            "Moves, turns and zooms the whole picture by smooth random noise, like a handheld \
             camera; every pixel moves alike. Reads the time.",
        ),
        simple_effect(
            "turbulent-displace",
            TURBULENT_DISPLACE,
            vec![
                float_step("amount", 0.02, 0.0, 0.2, 0.0005).describe(
                    "Largest displacement, in picture heights; 0 leaves the picture as it is.",
                ),
                float("size", 0.2, 0.01, 2.0).describe(
                    "Size of the noise's largest features, in picture heights; larger values \
                     give broader, smoother warps.",
                ),
                float_step("complexity", 3.0, 1.0, 4.0, 1.0).describe(
                    "How many layers of noise, 1 to 4, each about twice as fine and half as \
                     strong as the one before; more layers add finer detail.",
                ),
                float_step("evolution", 0.0, 0.0, 5.0, 0.01).describe(
                    "How fast the noise drifts toward the top-left, in noise cells (of `size`) \
                     per second; 0 keeps it still.",
                ),
                float_step("seed", 0.0, 0.0, 1000.0, 1.0)
                    .describe("Picks a different noise for each whole number."),
                edge(1),
            ],
        )
        .with_time_scale("evolution")
        .describe(
            "Warps the picture with fractal noise, moving each pixel by its own random offset, \
             like heat haze. Reads the time: the noise drifts when `evolution` is not 0.",
        ),
        EffectDef {
            inputs: vec![InputSpec { name: "map".into() }],
            ..simple_effect(
                "displacement-map",
                DISPLACEMENT_MAP,
                vec![
                    choice("channel_x", 0, CHANNELS).describe(
                        "Channel of the map that drives horizontal displacement: `red`, `green`, \
                         `blue`, `alpha`, or `luma` (the weighted brightness of its color).",
                    ),
                    choice("channel_y", 1, CHANNELS).describe(
                        "Channel of the map that drives vertical displacement: `red`, `green`, \
                         `blue`, `alpha`, or `luma` (the weighted brightness of its color).",
                    ),
                    float_step("amount_x", 0.02, -0.2, 0.2, 0.0005).describe(
                        "Horizontal displacement where the map value is 1, in picture heights: \
                         positive moves the picture left where the map is bright and right where \
                         it is dark; negative reverses it.",
                    ),
                    float_step("amount_y", 0.02, -0.2, 0.2, 0.0005).describe(
                        "Vertical displacement where the map value is 1, in picture heights: \
                         positive moves the picture up where the map is bright and down where it \
                         is dark; negative reverses it.",
                    ),
                    edge(1),
                ],
            )
            .describe(
                "Moves each pixel by two channels of the `map` input, read at the same place in \
                 the frame; a value of 0.5 moves nothing. Color channels of transparent map \
                 areas move nothing, while `alpha` is taken as it is.",
            )
        },
        simple_effect(
            "kaleidoscope",
            KALEIDOSCOPE_EFFECT,
            vec![
                float_step("segments", 6.0, 2.0, 32.0, 1.0).describe(
                    "How many mirrored pairs of wedges go around the centre, at least 2; each \
                     wedge spans 180 / `segments` degrees.",
                ),
                degrees("angle", 0.0, -360.0, 360.0).describe(
                    "Turns the pattern and the wedge it copies clockwise, in degrees; at 0 the \
                     copied wedge starts pointing right from the centre and runs clockwise.",
                ),
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Centre of the pattern, in fractions of the picture's width (x, rightward) \
                     and height (y, downward) from its top-left corner.",
                ),
                edge(3),
            ],
        )
        .describe(
            "Repeats one wedge of the picture around a centre, every other copy mirrored, like \
             a kaleidoscope; neighbouring copies meet without seams.",
        ),
        simple_effect(
            "tile",
            TILE,
            vec![
                vec2_range("tiles", [2.0, 2.0], 0.1, 32.0, 0.1).describe(
                    "Copies across (x) and down (y) the frame; values below 1 enlarge the \
                     picture instead.",
                ),
                vec2_range("offset", [0.0, 0.0], -1.0, 1.0, 0.01).describe(
                    "Moves the tiles, in fractions of the frame's width (x, positive right) and \
                     height (y, positive down).",
                ),
                boolean("mirror", false).describe(
                    "When true, every other copy is flipped so neighbours meet seamlessly; when \
                     false, copies repeat and can show seams where opposite edges differ.",
                ),
            ],
        )
        .describe(
            "Repeats the picture in a grid of scaled-down copies, one centred on the frame's \
             centre.",
        ),
        simple_effect(
            "fracture",
            FRACTURE,
            vec![
                float("cells", 8.0, 2.0, 64.0).describe(
                    "How many shards fit across the picture's width; the shards are about as \
                     tall as they are wide.",
                ),
                float("displacement", 0.03, 0.0, 0.5).describe(
                    "How far, at most, each shard moves in its own direction, as a fraction of \
                     the picture's height; 0 keeps every shard in place.",
                ),
                float("shade", 0.25, 0.0, 1.0).describe(
                    "How much each shard is brightened or darkened at random, as a share of its \
                     color: 0 keeps the colors, 1 ranges from black to twice as bright.",
                ),
                float_step("edge_width", 0.003, 0.0, 0.05, 0.0005).describe(
                    "Width of the lines drawn along the cracks, as a fraction of the picture's \
                     height; 0 draws none.",
                ),
                color("edge_color", [1.0, 1.0, 1.0, 1.0])
                    .describe("Color of the crack lines; its alpha sets how much they cover."),
                float_step("seed", 0.0, 0.0, 1000.0, 1.0).describe(
                    "Picks a different shard pattern, with different moves and shades, for each \
                     whole number.",
                ),
                edge(0),
            ],
        )
        .describe(
            "Breaks the picture into irregular shards (Voronoi cells), each moved, shaded and \
             outlined on its own, like a shattered pane. Key `displacement` to break it apart.",
        ),
    ]
}
