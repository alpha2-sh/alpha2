//! The "3D" group: pictures moved as if in space.

use alpha2_shaders::{
    BOOK_FLIP, CUBE, DOORWAY, GRID_FLIP, PAGE_PEEL, SIMPLE_FLIP, SWAP, TILES_WAVE,
};

use crate::EffectDef;
use crate::builtins::{
    boolean, color, degrees, float, float_step, original_transition, transition, vec2_range,
};

#[expect(clippy::too_many_lines, reason = "the catalog group is one list")]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        transition(
            "cube",
            CUBE,
            "cube.glsl",
            "gre",
            vec![
                float("persp", 0.7, 0.0, 1.0).describe(
                    "How little the far edge of each face shrinks: 0 is the strongest \
                     perspective, with the far edge narrowing to a point, and 1 keeps both edges \
                     at full height.",
                ),
                float("unzoom", 0.3, 0.0, 1.0).describe(
                    "How far the cube pulls back mid-way, uncovering the floor: 0 keeps it filling \
                     the frame, 1 shows it at half size at the midpoint.",
                ),
                float("reflection", 0.4, 0.0, 1.0).describe(
                    "Opacity of the cube's mirror image on the floor where it meets the cube; it \
                     fades out further down, and 0 hides it.",
                ),
                float_step("floating", 3.0, 0.0, 100.0, 1.0).describe(
                    "Gap between the cube and its reflection, in about hundredths of the cube's \
                     height, so the cube seems to hover above the floor.",
                ),
                color("back_color", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color of the floor around the cube, straight sRGB RGBA; the alpha is used, so \
                     0 leaves the floor transparent.",
                ),
            ],
        )
        .describe(
            "Turns the pictures as two faces of a cube: the outgoing face swings away to the \
             right while the incoming one comes round from the left, the cube pulling back \
             mid-way over a floor that reflects it.",
        ),
        transition(
            "doorway",
            DOORWAY,
            "doorway.glsl",
            "gre",
            vec![
                float("reflection", 0.4, 0.0, 1.0).describe(
                    "Opacity of the incoming picture's mirror image on the floor below it, where \
                     it meets the picture; it fades out further down, and 0 hides it.",
                ),
                float("perspective", 0.4, 0.0, 2.0).describe(
                    "How much the doors' inner edges grow taller as they swing toward the viewer; \
                     0 slides the two halves apart flat.",
                ),
                float("depth", 3.0, 1.0, 10.0).describe(
                    "How far away the incoming picture starts: it begins at 1/`depth` of full \
                     size and grows to fill the frame; 1 keeps it at full size.",
                ),
                color("back_color", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color of the floor around the incoming picture, straight sRGB RGBA; the \
                     alpha is used, so 0 leaves the floor transparent.",
                ),
            ],
        )
        .describe(
            "Opens the outgoing picture like a pair of doors: its left half swings out to the \
             left and its right half to the right, while the incoming picture comes forward \
             from the distance through the opening, above a reflecting floor.",
        ),
        transition(
            "swap",
            SWAP,
            "swap.glsl",
            "gre",
            vec![
                float("reflection", 0.4, 0.0, 1.0).describe(
                    "Opacity of the cards' mirror images on the floor below them, where they meet \
                     the cards; they fade out further down, and 0 hides them.",
                ),
                float("perspective", 0.2, 0.0, 0.3).describe(
                    "How far the cards turn as they move: the card narrows and its far side \
                     shortens; 0 moves them flat.",
                ),
                float("depth", 3.0, 1.0, 3.0).describe(
                    "How far back the cards go: at its farthest a card is about 1/`depth` of full \
                     size; 1 keeps them at full size.",
                ),
                color("back_color", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color of the floor around the cards, straight sRGB RGBA; the alpha is used, \
                     so 0 leaves the floor transparent.",
                ),
            ],
        )
        .describe(
            "Swaps the pictures like two cards: the outgoing card recedes against the left \
             edge with its right side turned away, while the incoming card comes forward \
             against the right edge. The outgoing card is in front for the first half, the \
             incoming one after, both above a reflecting floor.",
        ),
        transition(
            "grid-flip",
            GRID_FLIP,
            "GridFlip.glsl",
            "TimDonselaar",
            vec![
                vec2_range("size", [4.0, 4.0], 1.0, 20.0, 1.0).describe(
                    "Number of tiles: x is the columns across the frame, y the rows down it; \
                     whole numbers.",
                ),
                float("pause", 0.1, 0.01, 0.45).describe(
                    "Fraction of the transition at each end spent fading the lines between the \
                     tiles in over the outgoing picture and out over the incoming one; the tiles \
                     turn in between.",
                ),
                float("divider_width", 0.05, 0.0, 0.5).describe(
                    "Width of the lines between the tiles, on each side of a tile border, as a \
                     fraction of the tile's smaller side; 0 hides them.",
                ),
                color("bg_color", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color of the lines between the tiles and of the gap beside a turning tile, \
                     straight sRGB RGBA; the alpha is used.",
                ),
                float("randomness", 0.1, 0.0, 1.0).describe(
                    "Delay added to every tile's turn: each tile finishes at a random point \
                     between `randomness` and 1 + `randomness` of the turning phase, so above 0 \
                     some tiles are still mid-turn when it ends and snap flat.",
                ),
            ],
        )
        .describe(
            "Splits the outgoing picture into a grid of tiles that each turn over about their \
             vertical centre line, at random moments, to show the incoming picture. The tile \
             order is fixed.",
        ),
        transition(
            "tiles-wave",
            TILES_WAVE,
            "TilesWave.glsl",
            "numb3r23",
            vec![
                vec2_range("tile_count", [8.0, 8.0], 1.0, 50.0, 1.0).describe(
                    "Number of tiles: x is the columns across the frame, y the rows down it; \
                     whole numbers.",
                ),
                boolean("flip_x", true).describe(
                    "True turns each tile about its vertical centre line, so it narrows to a \
                     sliver and widens again.",
                ),
                boolean("flip_y", false).describe(
                    "True turns each tile about its horizontal centre line, so it flattens to a \
                     sliver and grows again; with both off the tiles switch without turning.",
                ),
            ],
        )
        .describe(
            "Turns the picture over one tile at a time, column by column from the left and \
             from the bottom to the top within each column; each tile changes from the \
             outgoing to the incoming picture as it turns.",
        ),
        transition("book-flip", BOOK_FLIP, "BookFlip.glsl", "hong", Vec::new()).describe(
            "Turns the right half of the outgoing picture over like a book page, hinged on the \
             vertical centre line: it folds over to the left, uncovering the right half of the \
             incoming picture, and lands as the incoming picture's left half. The turning page \
             is shaded.",
        ),
        transition(
            "simple-flip",
            SIMPLE_FLIP,
            "SimpleFlip.glsl",
            "nwoeanhinnogaehr",
            vec![color("back_color", [0.0, 0.0, 0.0, 1.0]).describe(
                "Color beside the turning card, straight sRGB RGBA; the alpha is used, so 0 \
                 leaves it transparent.",
            )],
        )
        .describe(
            "Turns the picture like a card about its vertical centre line: the outgoing \
             picture narrows to a line at the midpoint and the incoming one widens from it, \
             without perspective.",
        ),
        original_transition(
            "page-peel",
            PAGE_PEEL,
            vec![
                degrees("angle", 135.0, -360.0, 360.0).describe(
                    "Direction the peel travels, in degrees counter-clockwise from rightward on \
                     screen: 0 peels from the left edge to the right, 90 from the bottom edge \
                     upward, 135 from the bottom-right corner toward the top-left.",
                ),
                float_step("radius", 0.1, 0.01, 0.5, 0.005).describe(
                    "Radius of the curl, as a fraction of the frame height: larger values roll \
                     the sheet over a fatter cylinder.",
                ),
                float("back_shade", 0.6, 0.0, 1.0).describe(
                    "How far the back of the turned-over sheet is washed toward white: 0 shows \
                     the picture's mirror image, 1 makes the back plain white.",
                ),
            ],
        )
        .describe(
            "Peels the outgoing picture back like a sheet of paper: it curls over a cylinder \
             that sweeps across the frame and lies face down over the part still flat, \
             uncovering the incoming picture behind the fold.",
        ),
    ]
}
