//! The "Classic" group: cross-fades, pushes and simple reveals.

use alpha2_shaders::{
    ANGULAR, BOUNCE, CIRCLE, CIRCLE_OPEN, COVER, CROSS_WARP, DIRECTIONAL, DIRECTIONAL_EASING,
    DIRECTIONAL_SCALED, DIRECTIONAL_WIPE, DREAMY, FADE, FOLD, HSV_FADE, LEFT_RIGHT, MULTIPLY_BLEND,
    PIXELIZE, RADIAL, ROLLS, ROTATE, SLIDES, SPLIT_SLIDE_IN_HORIZONTAL,
    SPLIT_SLIDE_IN_OUT_HORIZONTAL, SPLIT_SLIDE_IN_OUT_VERTICAL, SPLIT_SLIDE_IN_VERTICAL,
    SPLIT_SLIDE_OUT_HORIZONTAL, SPLIT_SLIDE_OUT_VERTICAL, TOP_BOTTOM, UNCOVER, X_AXIS_TRANSLATION,
};

use crate::builtins::{
    boolean, choice, color, degrees, float, float_step, original_transition, transition, vec2_range,
};
use crate::{EffectDef, ParamSpec};

#[allow(clippy::too_many_lines)]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        transition("fade", FADE, "fade.glsl", "gre", Vec::new()).describe(
            "Cross-fades from the outgoing picture to the incoming one, mixing their \
             sRGB-encoded values and alpha linearly.",
        ),
        transition(
            "directional",
            DIRECTIONAL,
            "Directional.glsl",
            "Gaëtan Renaudeau",
            vec![push_direction()],
        )
        .describe(
            "Pushes the outgoing picture off the frame at constant speed while the incoming \
             picture slides in right behind it from the opposite side. With the default \
             `direction` the incoming picture enters from the top and both move down.",
        ),
        transition(
            "circle-open",
            CIRCLE_OPEN,
            "circleopen.glsl",
            "gre",
            vec![
                float("smoothness", 0.3, 0.0, 1.0).describe(
                    "Width of the circle's soft edge, as a fraction of the distance from the \
                     centre to a corner: 0 is a sharp edge.",
                ),
                boolean("opening", true).describe(
                    "When true the incoming picture appears inside a circle growing out of the \
                     centre; when false the outgoing picture shrinks inside a circle closing \
                     onto the centre, with the incoming picture around it.",
                ),
            ],
        )
        .describe(
            "Reveals the incoming picture through a circle that opens from the centre until \
             it reaches the corners, or closes the outgoing picture onto the centre. The circle \
             is measured in picture coordinates, so it is an ellipse on a non-square frame.",
        ),
        transition(
            "angular",
            ANGULAR,
            "angular.glsl",
            "Fernando Kuteken",
            vec![degrees("starting_angle", 90.0, -360.0, 360.0).describe(
                "Where the sweep starts, in degrees clockwise from the left (9 o'clock) \
                     about the centre: 0 starts at the left, 90 at the top, 180 at the right, \
                     270 at the bottom.",
            )],
        )
        .describe(
            "Sweeps a clock-hand wipe counter-clockwise around the centre, revealing the \
             incoming picture in the growing wedge behind the hand.",
        ),
        transition(
            "pixelize",
            PIXELIZE,
            "pixelize.glsl",
            "gre",
            vec![
                vec2_range("squares_min", [20.0, 20.0], 1.0, 100.0, 1.0).describe(
                    "Number of blocks across the width (x) and down the height (y) at the \
                     midpoint, where they are largest. The grid follows the frame's \
                     proportions, so equal values give wide blocks on a wide frame.",
                ),
                float("steps", 50.0, 0.0, 200.0).describe(
                    "How many times the block size changes over the transition; higher is \
                     smoother, and 0 changes it continuously.",
                ),
            ],
        )
        .describe(
            "Cross-fades from the outgoing picture to the incoming one while the image breaks \
             into blocks that grow up to the midpoint and shrink back to full detail at the \
             end.",
        ),
        transition(
            "directional-wipe",
            DIRECTIONAL_WIPE,
            "directionalwipe.glsl",
            "gre",
            vec![
                vec2_range("direction", [1.0, -1.0], -1.0, 1.0, 0.1).describe(
                    "Way the edge travels, with x to the right and y up: [1, -1] (the default) \
                     moves it from the top-left corner toward the bottom-right, [1, 0] from left \
                     to right, [0, 1] from bottom to top. [0, 0] acts as the default.",
                ),
                float("smoothness", 0.5, 0.0, 1.0).describe(
                    "Width of the soft edge, as a fraction of the wipe's travel across the \
                     frame: 0 is a sharp edge.",
                ),
            ],
        )
        .describe(
            "Wipes the incoming picture across the outgoing one behind a straight, soft edge \
             that travels along `direction`; by default from the top-left corner toward the \
             bottom-right.",
        ),
        transition(
            "circle",
            CIRCLE,
            "circle.glsl",
            "Fernando Kuteken",
            vec![
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Point the circle closes onto and opens from, as a fraction of the frame \
                     with (0, 0) at the bottom-left corner and y growing upward: [0.5, 0.25] is \
                     in the lower half.",
                ),
                color("back_color", [0.1, 0.1, 0.1, 1.0]).describe(
                    "Color shown outside the circle, straight sRGB RGBA; its alpha is used, so \
                     a transparent color leaves the outside transparent.",
                ),
            ],
        )
        .describe(
            "Closes the outgoing picture into a circle shrinking onto `center`, with \
             `back_color` around it, then opens the incoming picture from a circle growing out \
             of the same point. The circle is measured in picture coordinates, so it is an \
             ellipse on a non-square frame.",
        ),
        transition(
            "cross-warp",
            CROSS_WARP,
            "crosswarp.glsl",
            "Eke Péter",
            Vec::new(),
        )
        .describe(
            "Cross-fades while the outgoing picture zooms into its centre and the incoming one \
             zooms out from its centre to full size; the change sweeps across from the right \
             edge to the left, warping the pictures as it passes.",
        ),
        transition("dreamy", DREAMY, "Dreamy.glsl", "mikolalysenko", Vec::new()).describe(
            "Cross-fades while both pictures ripple up and down in a wave running across the \
             frame: the outgoing picture's ripple grows as it fades out and the incoming \
             picture's settles as it fades in. The ripple is at most 3% of the frame height.",
        ),
        transition(
            "radial",
            RADIAL,
            "Radial.glsl",
            "Xaychru",
            vec![float("smoothness", 1.0, 0.0001, 2.0).describe(
                "Width of the soft band ahead of the sweeping edge, in radians (1 is about \
                     57 degrees); small values give a hard edge.",
            )],
        )
        .describe(
            "Sweeps the incoming picture in like a radar beam: an edge from the centre turns \
             counter-clockwise from the left (9 o'clock), past the bottom, right and top, until \
             it has covered the frame.",
        ),
        transition(
            "bounce",
            BOUNCE,
            "Bounce.glsl",
            "Adrian Purser",
            vec![
                color("shadow_color", [0.0, 0.0, 0.0, 0.6]).describe(
                    "Color of the shadow, straight sRGB RGBA; its alpha is the shadow's \
                     strength at the falling picture's edge, fading to none at \
                     `shadow_height`.",
                ),
                float("shadow_height", 0.075, 0.001, 0.5).describe(
                    "How far the shadow reaches above the falling picture's top edge, as a \
                     fraction of the frame height.",
                ),
                float_step("bounces", 3.0, 0.0, 10.0, 0.5).describe(
                    "How many times the outgoing picture hits the bottom and rebounds before it \
                     is gone; 0 lets it slide out without bouncing.",
                ),
            ],
        )
        .describe(
            "Drops the outgoing picture out through the bottom of the frame, bouncing back up \
             a few times, each time lower, to reveal the incoming picture above it. A shadow \
             falls on the incoming picture just above the falling picture's top edge and fades \
             out at the very end.",
        ),
        transition(
            "directional-scaled",
            DIRECTIONAL_SCALED,
            "DirectionalScaled.glsl",
            "Thibaut Foussard",
            vec![
                push_direction(),
                float("scale", 0.7, 0.1, 2.0).describe(
                    "Size of both pictures at the midpoint, relative to full size: 0.7 shrinks \
                     them to 70%, 1 keeps them full size, above 1 enlarges them within their \
                     own frames.",
                ),
            ],
        )
        .describe(
            "Pushes like `directional`, starting and stopping gently, while both pictures \
             shrink to `scale` at the midpoint and grow back to full size; the space around \
             shrunken pictures is transparent. With the default `direction` the incoming \
             picture enters from the top and both move down.",
        ),
        transition(
            "slides",
            SLIDES,
            "Slides.glsl",
            "Mark Craig",
            vec![
                choice(
                    "origin",
                    0,
                    &[
                        "top",
                        "right",
                        "bottom",
                        "left",
                        "top_right",
                        "bottom_right",
                        "bottom_left",
                        "top_left",
                        "center",
                    ],
                )
                .describe(
                    "Point the picture shrinks into or grows from, as seen on screen: `top`, \
                     `right`, `bottom` and `left` are the middles of those edges; `top_right`, \
                     `bottom_right`, `bottom_left` and `top_left` are the corners; `center` is \
                     the centre of the frame.",
                ),
                boolean("slide_in", false).describe(
                    "When true the incoming picture grows from `origin` to full size over the \
                     still outgoing picture; when false the outgoing picture shrinks into \
                     `origin` over the still incoming one.",
                ),
            ],
        )
        .describe(
            "Shrinks the outgoing picture into `origin`, an edge, corner or the centre, \
             uncovering the incoming picture behind it; with `slide_in`, the incoming picture \
             grows out of `origin` instead.",
        ),
        transition("fold", FOLD, "Fold.glsl", "nwoeanhinnogaehr", Vec::new()).describe(
            "Squeezes the outgoing picture toward the right edge while the incoming picture \
             stretches in from the left edge, each scaled horizontally to fill its part of the \
             frame.",
        ),
        transition(
            "directional-easing",
            DIRECTIONAL_EASING,
            "directional-easing.glsl",
            "Max Plotnikov",
            vec![push_direction()],
        )
        .describe(
            "Pushes like `directional`, but starting fast and easing to a stop. With the \
             default `direction` the incoming picture enters from the top and both move down.",
        ),
        transition(
            "hsv-fade",
            HSV_FADE,
            "HSVfade.glsl",
            "nwoeanhinnogaehr",
            Vec::new(),
        )
        .describe(
            "Cross-fades in HSV: brightness and alpha mix linearly, while hue and saturation \
             blend across the color wheel, so hues turn the shorter way round and saturation \
             dips between far-apart hues. Colors darker than a tenth of full brightness count \
             as gray.",
        ),
        transition(
            "left-right",
            LEFT_RIGHT,
            "LeftRight.glsl",
            "zhmy",
            vec![receding_back_color()],
        )
        .describe(
            "Slides the incoming picture in from the right edge over the outgoing picture, \
             which shrinks toward the centre to about 70% and fades to `back_color`.",
        ),
        transition(
            "top-bottom",
            TOP_BOTTOM,
            "TopBottom.glsl",
            "zhmy",
            vec![receding_back_color()],
        )
        .describe(
            "Slides the incoming picture up from the bottom edge over the outgoing picture, \
             which shrinks toward the centre to about 70% and fades to `back_color`.",
        ),
        transition(
            "multiply-blend",
            MULTIPLY_BLEND,
            "multiply_blend.glsl",
            "Fernando Kuteken",
            Vec::new(),
        )
        .describe(
            "Fades the outgoing picture into a multiply blend of both pictures (dark where \
             either is dark) at the midpoint, then from that blend into the incoming picture. \
             The product is of sRGB-encoded values and alpha.",
        ),
        transition(
            "rolls",
            ROLLS,
            "Rolls.glsl",
            "Mark Craig",
            vec![
                choice(
                    "corner",
                    0,
                    &["bottom_right", "bottom_left", "top_left", "top_right"],
                )
                .describe("Corner of the frame the picture turns about, as seen on screen."),
                boolean("rot_down", false).describe(
                    "Which way the far end swings: false swings it upward (counter-clockwise \
                     about a left corner, clockwise about a right corner), true swings it \
                     downward (the opposite turn).",
                ),
            ],
        )
        .describe(
            "Rolls the outgoing picture off the frame by turning it 90 degrees about one of \
             its corners, uncovering the incoming picture behind it. The picture keeps its \
             proportions as it turns.",
        ),
        split_slide(
            "split-slide-in-horizontal",
            SPLIT_SLIDE_IN_HORIZONTAL,
            "splitSlideInHorizontal.glsl",
            "Slides the incoming picture in over the still outgoing picture in two halves: the \
             top half enters from the left and the bottom half from the right.",
            "When true the top half enters from the right and the bottom half from the left.",
        ),
        split_slide(
            "split-slide-in-vertical",
            SPLIT_SLIDE_IN_VERTICAL,
            "splitSlideInVertical.glsl",
            "Slides the incoming picture in over the still outgoing picture in two halves: the \
             left half enters from the top and the right half from the bottom.",
            "When true the left half enters from the bottom and the right half from the top.",
        ),
        split_slide(
            "split-slide-out-horizontal",
            SPLIT_SLIDE_OUT_HORIZONTAL,
            "splitSlideOutHorizontal.glsl",
            "Slides the outgoing picture away in two halves, uncovering the still incoming \
             picture: the top half leaves to the left and the bottom half to the right.",
            "When true the top half leaves to the right and the bottom half to the left.",
        ),
        split_slide(
            "split-slide-out-vertical",
            SPLIT_SLIDE_OUT_VERTICAL,
            "splitSlideOutVertical.glsl",
            "Slides the outgoing picture away in two halves, uncovering the still incoming \
             picture: the left half leaves through the top and the right half through the \
             bottom.",
            "When true the left half leaves through the bottom and the right half through the \
             top.",
        ),
        split_slide(
            "split-slide-in-out-horizontal",
            SPLIT_SLIDE_IN_OUT_HORIZONTAL,
            "splitSlideInOutHorizontal.glsl",
            "Pushes in two halves: in the top half both pictures move left, the incoming one \
             entering from the right; in the bottom half both move right, the incoming one \
             entering from the left.",
            "When true the top half moves right and the bottom half moves left.",
        ),
        split_slide(
            "split-slide-in-out-vertical",
            SPLIT_SLIDE_IN_OUT_VERTICAL,
            "splitSlideInOutVertical.glsl",
            "Pushes in two halves: in the left half both pictures move up, the incoming one \
             entering from the bottom; in the right half both move down, the incoming one \
             entering from the top.",
            "When true the left half moves down and the right half moves up.",
        ),
        transition(
            "rotate",
            ROTATE,
            "rotateTransition.glsl",
            "haiyoucuv",
            Vec::new(),
        )
        .describe(
            "Spins both pictures one full turn clockwise about the centre while cross-fading \
             from the outgoing to the incoming one; the corners show wrapped copies of the \
             pictures. The turn is in picture coordinates, so a non-square picture stretches as \
             it turns.",
        ),
        transition(
            "x-axis-translation",
            X_AXIS_TRANSLATION,
            "x_axis_translation.glsl",
            "lizhongjian",
            Vec::new(),
        )
        .describe(
            "Slides the outgoing picture off to the right; the area it uncovers on the left \
             cross-fades from the outgoing picture to the incoming one.",
        ),
        original_transition(
            "cover",
            COVER,
            vec![
                choice("direction", 0, &["left", "right", "up", "down"]).describe(
                    "Way the incoming picture moves: `left` enters from the right edge and \
                     moves left, `right` enters from the left edge, `up` enters from the bottom \
                     edge, `down` enters from the top edge.",
                ),
            ],
        )
        .describe(
            "Slides the incoming picture in over the outgoing picture, which stays still, until \
             it sits in place. Where the incoming picture is transparent the outgoing one shows \
             through.",
        ),
        original_transition(
            "uncover",
            UNCOVER,
            vec![
                choice("direction", 0, &["left", "right", "up", "down"]).describe(
                    "Way the outgoing picture moves: `left` leaves through the left edge, \
                     `right` through the right edge, `up` through the top edge, `down` through \
                     the bottom edge.",
                ),
            ],
        )
        .describe(
            "Slides the outgoing picture off the frame, revealing the incoming picture, which \
             stays still behind it. Where the outgoing picture is transparent the incoming one \
             shows through.",
        ),
    ]
}

fn push_direction() -> ParamSpec {
    vec2_range("direction", [0.0, 1.0], -1.0, 1.0, 0.1).describe(
        "Side the incoming picture enters from, with x to the right and y up; only the sign of \
         each component counts. Positive x brings it in from the right (both pictures move \
         left), negative x from the left; positive y from the top (both move down), negative y \
         from the bottom; both nonzero push diagonally. [0, 0] acts as [0, 1].",
    )
}

fn receding_back_color() -> ParamSpec {
    color("back_color", [0.0, 0.0, 0.0, 1.0]).describe(
        "Color the outgoing picture fades into and that fills the space around it as it \
         shrinks; straight sRGB RGBA, its alpha is used.",
    )
}

fn split_slide(
    name: &str,
    body: &str,
    source: &str,
    description: &str,
    reversed: &str,
) -> EffectDef {
    transition(
        name,
        body,
        source,
        "OllyOllyOlly",
        vec![boolean("reversed", false).describe(reversed)],
    )
    .describe(description)
}
