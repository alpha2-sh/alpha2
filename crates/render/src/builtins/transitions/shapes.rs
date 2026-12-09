//! The "Shapes" group: the incoming picture revealed through a growing shape.

use alpha2_shaders::{
    BOW_TIE, BOW_TIE_HORIZONTAL, BOW_TIE_VERTICAL, BOX, CHESSBOARD, FRAGMENT, POLAR_FUNCTION,
    RECTANGLE, RECTANGLE_CROP, SHAPE_WIPE, STAR_WIPE,
};

use crate::EffectDef;
use crate::builtins::{
    boolean, choice, color, degrees, float, float_step, original_transition, transition, vec2_range,
};

#[expect(clippy::too_many_lines, reason = "the catalog group is one list")]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        transition(
            "box",
            BOX,
            "Box.glsl",
            "lql",
            vec![
                boolean("rect_in", true).describe(
                    "When true the outgoing picture shrinks inside a box closing onto \
                     `location`; when false the incoming picture appears inside a box growing \
                     out of `location`.",
                ),
                choice(
                    "location",
                    0,
                    &[
                        "center",
                        "left_top",
                        "left_bottom",
                        "right_top",
                        "right_bottom",
                    ],
                )
                .describe(
                    "Where the box closes to or grows from, as seen on screen: `center` is the \
                     centre of the frame; `left_top`, `left_bottom`, `right_top` and \
                     `right_bottom` are the corners (`left_top` is the top-left one).",
                ),
            ],
        )
        .describe(
            "Shrinks the outgoing picture inside a box closing onto `location`, uncovering the \
             incoming picture around it, or with `rect_in` off reveals the incoming picture in \
             a box growing out of `location`. The box keeps the frame's proportions.",
        ),
        transition(
            "chessboard",
            CHESSBOARD,
            "chessboard.glsl",
            "lql",
            vec![float_step("grid_num", 10.0, 1.0, 50.0, 1.0).describe(
                "Number of squares across the width and down the height; the squares \
                     follow the frame's proportions.",
            )],
        )
        .describe(
            "Switches to the incoming picture square by square on a checkerboard: in the first \
             half every other square wipes over from left to right, starting with the \
             bottom-left square, and in the second half the remaining squares do.",
        ),
        transition(
            "bow-tie",
            BOW_TIE,
            "BowTieWithParameter.glsl",
            "KMojek",
            vec![
                float("adjust", 0.5, 0.0, 1.0).describe(
                    "Horizontal position where the triangle tips meet, as a fraction of the \
                     width from the left edge: 0.5 is the middle.",
                ),
                boolean("reversed", false).describe(
                    "When true the animation runs backward: the wedges grow out of the left and \
                     right edges first, then the triangles retreat into the top and bottom \
                     edges, so it starts on the incoming picture and ends on the outgoing one.",
                ),
            ],
        )
        .describe(
            "Closes the incoming picture in from the top and bottom edges as two triangles \
             pointing at each other until their tips meet on the horizontal centre line, then \
             shrinks the two remaining wedges of the outgoing picture into the left and right \
             edges.",
        ),
        transition(
            "bow-tie-horizontal",
            BOW_TIE_HORIZONTAL,
            "BowTieHorizontal.glsl",
            "huynx",
            Vec::new(),
        )
        .describe(
            "Reveals the incoming picture through two triangles that grow from the middles of \
             the left and right edges, pointing inward, until they meet in the centre and cover \
             the frame.",
        ),
        transition(
            "bow-tie-vertical",
            BOW_TIE_VERTICAL,
            "BowTieVertical.glsl",
            "huynx",
            Vec::new(),
        )
        .describe(
            "Reveals the incoming picture through two triangles that grow from the middles of \
             the top and bottom edges, pointing inward, until they meet in the centre and cover \
             the frame.",
        ),
        transition("fragment", FRAGMENT, "fragment.glsl", "lbl", Vec::new()).describe(
            "Breaks the outgoing picture into ten shards of a fixed irregular pattern that fly \
             off up and to the right at different speeds, revealing the incoming picture behind \
             them.",
        ),
        transition(
            "polar-function",
            POLAR_FUNCTION,
            "polar_function.glsl",
            "Fernando Kuteken",
            vec![float_step("segments", 5.0, 1.0, 20.0, 1.0).describe(
                "Number of lobes around the iris, rounded to a whole number; one lobe \
                     always points straight up.",
            )],
        )
        .describe(
            "Reveals the incoming picture through a flower-shaped iris growing from the centre: \
             a circle with `segments` gentle lobes. It is measured in picture coordinates, so \
             it stretches on a non-square frame.",
        ),
        transition(
            "rectangle",
            RECTANGLE,
            "Rectangle.glsl",
            "martiniti",
            vec![
                color("bg_color", [0.0, 0.0, 0.0, 1.0])
                    .describe("Color of the box, straight sRGB RGBA; its alpha is used."),
            ],
        )
        .describe(
            "Grows a box of `bg_color` from the centre over the outgoing picture until it fills \
             the frame, then shrinks it back onto the centre to uncover the incoming picture. \
             The box keeps the frame's proportions.",
        ),
        transition(
            "rectangle-crop",
            RECTANGLE_CROP,
            "RectangleCrop.glsl",
            "martiniti",
            vec![
                color("bg_color", [0.0, 0.0, 0.0, 1.0])
                    .describe("Color outside the window, straight sRGB RGBA; its alpha is used."),
            ],
        )
        .describe(
            "Crops the outgoing picture with a window shrinking onto the centre, with \
             `bg_color` outside it, then uncovers the incoming picture through a window growing \
             from the centre. The pictures do not move or scale; the window keeps the frame's \
             proportions.",
        ),
        transition(
            "star-wipe",
            STAR_WIPE,
            "StarWipe.glsl",
            "Ben Lucas",
            vec![
                float("border_thickness", 0.01, 0.0, 0.1).describe(
                    "Width of the border band around the star, as a fraction of the frame; 0 \
                     draws no border.",
                ),
                float("star_rotation", 0.75, -1.0, 1.0).describe(
                    "Turn of the star, as a fraction of the 72 degrees between two points; \
                     positive turns it clockwise. 0 points a tip to the right, 0.75 (the \
                     default) points a tip straight up, 0.25 straight down.",
                ),
                color("border_color", [1.0, 1.0, 1.0, 1.0])
                    .describe("Color of the border band, straight sRGB RGBA; its alpha is used."),
                vec2_range("star_center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Centre of the star, as a fraction of the frame with (0, 0) at the \
                     bottom-left corner and y growing upward: [0.5, 0.25] is in the lower half.",
                ),
            ],
        )
        .describe(
            "Reveals the incoming picture through a five-pointed star growing from \
             `star_center`, edged with a band of `border_color`. The star is measured in picture \
             coordinates, so it stretches on a non-square frame.",
        ),
        original_transition(
            "shape-wipe",
            SHAPE_WIPE,
            vec![
                choice(
                    "shape",
                    0,
                    &["circle", "ellipse", "diamond", "rectangle", "star", "cross"],
                )
                .describe(
                    "Iris shape: `circle`; `ellipse`, `diamond` and `rectangle`, whose \
                     width-to-height ratio is `aspect`; `star`, five points with one up; \
                     `cross`, a plus sign whose arms are a third as thick as they are long.",
                ),
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Point the shape opens from or closes onto, as a fraction of the frame with \
                     (0, 0) at the top-left corner and y growing downward.",
                ),
                float("aspect", 1.0, 0.1, 10.0).describe(
                    "Width-to-height ratio of the `ellipse`, `diamond` and `rectangle` shapes: \
                     1 is round or square, 2 is twice as wide as tall. Other shapes ignore it.",
                ),
                degrees("rotation", 0.0, -360.0, 360.0).describe(
                    "Turn of the shape about `center`, in degrees counter-clockwise on screen.",
                ),
                float("softness", 0.0, 0.0, 0.5).describe(
                    "Width of the soft edge, roughly in frame heights: 0 is a sharp edge.",
                ),
                boolean("closing", false).describe(
                    "When true the outgoing picture shrinks inside the shape onto `center`, \
                     with the incoming picture around it; when false the incoming picture \
                     appears inside a growing shape.",
                ),
            ],
        )
        .describe(
            "Opens an iris in the chosen `shape` from `center`, showing the incoming picture \
             inside it, until it covers the frame; with `closing`, the outgoing picture shrinks \
             inside the shape onto `center` instead. Shapes keep their proportions on any frame \
             size.",
        ),
    ]
}
