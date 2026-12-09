//! The "Wipes" group: an edge sweeping one picture off the other.

use alpha2_shaders::{
    GRADIENT_WIPE, HEART, HORIZONTAL_CLOSE, HORIZONTAL_OPEN, PINWHEEL, SCREEN_MELT, SQUARES_WIRE,
    STATIC_WIPE, VERTICAL_CLOSE, VERTICAL_OPEN, WIND, WINDOW_BLINDS, WINDOW_SLICE, WIPE_DOWN,
    WIPE_LEFT, WIPE_RIGHT, WIPE_UP, ZOOM_LEFT_WIPE, ZOOM_RIGHT_WIPE,
};

use crate::EffectDef;
use crate::builtins::{
    boolean, choice, degrees, float, float_step, original_transition, transition, vec2_range,
};

#[allow(clippy::too_many_lines)]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        transition("wipe-up", WIPE_UP, "wipeUp.glsl", "Jake Nelson", Vec::new()).describe(
            "Wipes a hard horizontal edge from the bottom of the frame to the top, uncovering the \
             incoming picture below it. Both pictures stay still.",
        ),
        transition(
            "wipe-down",
            WIPE_DOWN,
            "wipeDown.glsl",
            "Jake Nelson",
            Vec::new(),
        )
        .describe(
            "Wipes a hard horizontal edge from the top of the frame to the bottom, uncovering the \
             incoming picture above it. Both pictures stay still.",
        ),
        transition(
            "wipe-left",
            WIPE_LEFT,
            "wipeLeft.glsl",
            "Jake Nelson",
            Vec::new(),
        )
        .describe(
            "Wipes a hard vertical edge from the right side of the frame to the left, uncovering \
             the incoming picture to its right. Both pictures stay still.",
        ),
        transition(
            "wipe-right",
            WIPE_RIGHT,
            "wipeRight.glsl",
            "Jake Nelson",
            Vec::new(),
        )
        .describe(
            "Wipes a hard vertical edge from the left side of the frame to the right, uncovering \
             the incoming picture to its left. Both pictures stay still.",
        ),
        transition(
            "window-blinds",
            WINDOW_BLINDS,
            "windowblinds.glsl",
            "Fabien Benetou",
            Vec::new(),
        )
        .describe(
            "Crossfades through horizontal blinds: alternate horizontal bands run ahead of the \
             rest, briefly overshooting the incoming picture's colors, and grow more numerous and \
             thinner as the transition runs until they even out over the last fifth.",
        ),
        transition(
            "window-slice",
            WINDOW_SLICE,
            "windowslice.glsl",
            "gre",
            vec![
                float("count", 10.0, 1.0, 100.0).describe(
                    "Number of vertical slices across the width of the frame; a fractional count \
                     leaves a partial slice at the right edge.",
                ),
                float("smoothness", 0.5, 0.0, 1.0).describe(
                    "Width of the band of half-open slices behind the front, as a fraction of the \
                     frame width: 0 turns the transition into a plain left-to-right wipe, 1 has \
                     slices opening across the whole frame at once.",
                ),
            ],
        )
        .describe(
            "Opens the frame like vertical blinds from left to right: as a soft front sweeps \
             right, each slice reveals the incoming picture from its right side toward its left. \
             Both pictures stay still.",
        ),
        transition(
            "wind",
            WIND,
            "wind.glsl",
            "gre",
            vec![
                float("size", 0.2, 0.0001, 1.0).describe(
                    "How ragged and soft the front is, as a fraction of the frame width: each row \
                     is offset at random by up to this much and blends over the same width; near \
                     0 gives a straight, sharp edge.",
                ),
                boolean("reversed", false).describe(
                    "True blows the incoming picture in from the right edge toward the left \
                     instead of from the left.",
                ),
            ],
        )
        .describe(
            "Blows the incoming picture in from the left edge toward the right as a ragged front \
             of horizontal streaks, each pixel row offset at random. The randomness is per output \
             pixel row, so a half-scale preview shows the streaks twice as coarse.",
        ),
        transition(
            "pinwheel",
            PINWHEEL,
            "pinwheel.glsl",
            "Mr Speaker",
            vec![float("speed", 2.0, 0.0, 20.0).describe(
                "How far the pinwheel turns over the transition, in radians (2 is about 115 \
                 degrees), clockwise on screen; 0 keeps the blades' starting edges still while \
                 they widen counter-clockwise.",
            )],
        )
        .describe(
            "Reveals the incoming picture in eight pinwheel blades around the centre of the frame \
             that widen while the pinwheel turns; the blades meet and fill the frame at about 79% \
             of the way through.",
        ),
        transition("heart", HEART, "heart.glsl", "gre", Vec::new()).describe(
            "Grows the incoming picture inside an upright heart shape from a point just below the \
             centre of the frame until it covers the whole frame. Both pictures stay still.",
        ),
        transition(
            "horizontal-open",
            HORIZONTAL_OPEN,
            "HorizontalOpen.glsl",
            "martiniti",
            Vec::new(),
        )
        .describe(
            "Opens a horizontal slit across the middle of the frame that widens up and down with \
             soft edges, showing the incoming picture inside it. Both pictures stay still.",
        ),
        transition(
            "horizontal-close",
            HORIZONTAL_CLOSE,
            "HorizontalClose.glsl",
            "martiniti",
            Vec::new(),
        )
        .describe(
            "Closes in from the top and bottom edges toward the horizontal centre line with soft \
             edges, the incoming picture covering the outgoing one from both sides. Both pictures \
             stay still.",
        ),
        transition(
            "vertical-open",
            VERTICAL_OPEN,
            "VerticalOpen.glsl",
            "martiniti",
            Vec::new(),
        )
        .describe(
            "Opens a vertical slit down the middle of the frame that widens left and right with \
             soft edges, showing the incoming picture inside it. Both pictures stay still.",
        ),
        transition(
            "vertical-close",
            VERTICAL_CLOSE,
            "VerticalClose.glsl",
            "martiniti",
            Vec::new(),
        )
        .describe(
            "Closes in from the left and right edges toward the vertical centre line with soft \
             edges, the incoming picture covering the outgoing one from both sides. Both pictures \
             stay still.",
        ),
        transition(
            "screen-melt",
            SCREEN_MELT,
            "DoomScreenTransition.glsl",
            "Zeh Fernando",
            vec![
                float_step("bars", 30.0, 2.0, 200.0, 1.0).describe(
                    "Number of vertical columns across the width, rounded to a whole number \
                     (at least 2).",
                ),
                float("amplitude", 2.0, 0.0, 10.0).describe(
                    "How much faster than the slowest columns the others fall: 0 drops every \
                     column together as one sliding picture; larger values spread their \
                     landing times further apart.",
                ),
                float("noise", 0.1, 0.0, 1.0).describe(
                    "Mix between a smooth wave of column speeds across the frame (0) and a fixed \
                     random speed per column (1).",
                ),
                float("frequency", 0.5, 0.0, 10.0).describe(
                    "How quickly the wave of column speeds varies from column to column; 0 makes \
                     the wave part the same for every column.",
                ),
                float("drip_scale", 0.5, 0.0, 1.0).describe(
                    "Extra speed for the columns near the middle of the width, none at the left \
                     and right edges, so the melt drips first in the middle; 0 turns it off.",
                ),
            ],
        )
        .describe(
            "Melts the outgoing picture down the screen in vertical columns that slide down at \
             different speeds, uncovering the still incoming picture from the top; every column \
             has left the frame by the end.",
        ),
        transition(
            "squares-wire",
            SQUARES_WIRE,
            "squareswire.glsl",
            "gre",
            vec![
                vec2_range("squares", [10.0, 10.0], 1.0, 100.0, 1.0).describe(
                    "Grid size: x is the number of cells across, y the number of cells down; \
                     both are rounded to whole numbers.",
                ),
                vec2_range("direction", [1.0, -0.5], -1.0, 1.0, 0.1).describe(
                    "Direction the front travels, with x to the right and y UP the screen; only \
                     the direction counts, not the length, and [0, 0] uses the default. The \
                     default [1, -0.5] sweeps from the top-left corner toward the right and \
                     down.",
                ),
                float("smoothness", 1.6, 0.0, 5.0).describe(
                    "Width of the band of growing squares, relative to the frame's extent along \
                     `direction`: 0 pops each square to full size as the front passes, 1.6 has \
                     squares growing across more than the whole frame at once.",
                ),
            ],
        )
        .describe(
            "Reveals the incoming picture through a grid of squares, one centred in each cell, \
             that grow until they fill their cells as a front sweeps across the frame. Both \
             pictures stay still.",
        ),
        transition(
            "static-wipe",
            STATIC_WIPE,
            "static_wipe.glsl",
            "Ben Lucas",
            vec![
                boolean("up_to_down", true).describe(
                    "True moves the edge from the top of the frame to the bottom; false moves it \
                     from the bottom to the top.",
                ),
                float("max_static_span", 0.5, 0.0, 1.0).describe(
                    "How far the static reaches on each side of the edge at the midpoint, as a \
                     fraction of the frame height; it shrinks to nothing at the start and end, \
                     and 0 gives a plain wipe.",
                ),
            ],
        )
        .describe(
            "Wipes a horizontal edge across the frame with a band of opaque gray TV static around \
             it that is widest at the midpoint. The static is per output pixel and changes every \
             frame, so a half-scale preview shows it twice as coarse.",
        ),
        transition(
            "zoom-left-wipe",
            ZOOM_LEFT_WIPE,
            "ZoomLeftWipe.glsl",
            "Handk",
            vec![float("zoom_quickness", 0.5, 0.01, 0.5).describe(
                "Progress by which the zoom in and back out is over: 0.5 spreads it across the \
                 whole first half, smaller values make it quicker and then hold the outgoing \
                 picture at normal size until the wipe.",
            )],
        )
        .describe(
            "Zooms the outgoing picture in to 2x on its centre and back out during the first \
             half, then wipes a hard vertical edge from the right side of the frame to the left, \
             uncovering the incoming picture.",
        ),
        transition(
            "zoom-right-wipe",
            ZOOM_RIGHT_WIPE,
            "ZoomRigthWipe.glsl",
            "Handk",
            vec![float("zoom_quickness", 0.5, 0.01, 0.5).describe(
                "Progress by which the zoom in and back out is over: 0.5 spreads it across the \
                 whole first half, smaller values make it quicker and then hold the outgoing \
                 picture at normal size until the wipe.",
            )],
        )
        .describe(
            "Zooms the outgoing picture in to 2x on its centre and back out during the first \
             half, then wipes a hard vertical edge from the left side of the frame to the right, \
             uncovering the incoming picture.",
        ),
        original_transition(
            "gradient-wipe",
            GRADIENT_WIPE,
            vec![
                choice(
                    "pattern",
                    0,
                    &["linear", "radial", "conic", "diamond", "noise"],
                )
                .describe(
                    "Shape of the wipe: `linear` crosses the frame with a straight edge along \
                     `angle`; `radial` grows a circle from `center`; `conic` sweeps around \
                     `center` like a clock hand, counter-clockwise from `angle`; `diamond` grows \
                     a diamond from `center`; `noise` switches cloud-like blotches in order of a \
                     noise value.",
                ),
                degrees("angle", 0.0, -360.0, 360.0).describe(
                    "In degrees, counter-clockwise on screen from pointing right. For `linear`, \
                     the direction the edge travels (0 moves it from left to right, 90 from \
                     bottom to top); for `conic`, the direction from `center` where the sweep \
                     starts. Other patterns ignore it.",
                ),
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Centre of the `radial`, `conic` and `diamond` shapes, as a fraction of the \
                     frame width (x, from the left) and height (y, from the top); for `noise` it \
                     only shifts the pattern, and `linear` ignores it.",
                ),
                float("softness", 0.1, 0.0, 1.0).describe(
                    "Width of the soft blend between the pictures, as a fraction of the whole \
                     wipe: 0 is a hard edge, 1 blends across the entire gradient.",
                ),
                float_step("noise_scale", 0.1, 0.01, 1.0, 0.005).describe(
                    "Size of the `noise` blotches, as a fraction of the frame height; other \
                     patterns ignore it.",
                ),
                float_step("seed", 0.0, 0.0, 1000.0, 1.0).describe(
                    "Whole number picking the `noise` pattern; each value gives a different one, \
                     and other patterns ignore it.",
                ),
                boolean("reversed", false).describe(
                    "True runs the order backwards: `linear` travels the opposite way, `radial` \
                     and `diamond` close in from the edges toward `center`, `conic` sweeps \
                     clockwise, and `noise` switches the other blotches first.",
                ),
            ],
        )
        .describe(
            "Switches each pixel from the outgoing to the incoming picture when progress passes \
             its value in a gradient, so the edge takes the chosen shape; shapes keep their \
             proportions on any frame, and both pictures stay still. The `noise` pattern can \
             finish a little before the end.",
        ),
    ]
}
