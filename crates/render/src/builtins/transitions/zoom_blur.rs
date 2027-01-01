//! The "Zoom & Blur" group: zooms, spins and blurs between the pictures.

use alpha2_shaders::{
    DEFOCUS_BLUR, DREAMY_ZOOM, LINEAR_BLUR, MOSAIC_TILES, REVOLVE, ROTATE_SCALE_FADE,
    ROTATE_SCALE_VANISH, SCALE_IN, SIMPLE_ZOOM_OUT, WHIP_PAN, ZOOM_BLUR, ZOOM_IN_CIRCLES,
    ZOOM_IN_OUT,
};

use crate::EffectDef;
use crate::builtins::{
    boolean, choice, color, degrees, float, float_step, original_transition, transition, vec2_range,
};

// A table of data, one entry per transition.
#[allow(clippy::too_many_lines)]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        transition(
            "defocus-blur",
            DEFOCUS_BLUR,
            "DefocusBlur.glsl",
            "Sergey Kosarevsky",
            vec![float("blur_size", 0.02, 0.0, 0.2).describe(
                "Radius of the blur disc at the midpoint, as a fraction of the frame height; 0 \
                 gives a plain crossfade.",
            )],
        )
        .describe(
            "Crossfades from the outgoing to the incoming picture while blurring both with a \
             round, lens-like blur that grows to its largest at the midpoint and sharpens again \
             by the end.",
        ),
        transition(
            "dreamy-zoom",
            DREAMY_ZOOM,
            "DreamyZoom.glsl",
            "Zeh Fernando",
            vec![
                degrees("rotation", 13.5, -180.0, 180.0).describe(
                    "How far each picture turns, in degrees: the outgoing picture turns this far \
                     into the midpoint and the incoming one turns the same amount out of it; \
                     positive is clockwise on screen.",
                ),
                float("scale", 1.2, 0.1, 5.0).describe(
                    "Magnification at the midpoint: 1.2 enlarges the pictures 1.2 times about \
                     the centre of the frame, 1 keeps their size, below 1 shrinks them with \
                     their edge pixels stretched outward around them.",
                ),
            ],
        )
        .describe(
            "Turns and zooms the outgoing picture into the centre of the frame while it brightens \
             to a white flash at the midpoint, then turns and zooms the incoming picture back out \
             of the flash to rest.",
        ),
        transition(
            "revolve",
            REVOLVE,
            "Revolve_Left.glsl",
            "bread",
            vec![
                vec2_range("center", [0.46, 0.52], 0.0, 1.0, 0.01).describe(
                    "Pivot of the spin and zoom, as a fraction of the frame width (x, from the \
                     left) and height (y, from the BOTTOM): the default [0.46, 0.52] is just \
                     left of and above the middle.",
                ),
                float("direction", -1.0, -1.0, 1.0).describe(
                    "Sense and share of the turn: -1 turns clockwise on screen, 1 \
                     counter-clockwise, values between scale the turn down, and 0 only zooms.",
                ),
                // Upstream's 1.95 and 2.85 radians.
                degrees("max_rotation", 111.727, 0.0, 360.0).describe(
                    "Turn of the whole frame at the peak of the motion, in degrees; `direction` \
                     sets its sense.",
                ),
                degrees("swirl", 163.293, 0.0, 720.0).describe(
                    "Extra turn at `center` on top of `max_rotation`, in degrees, fading to none \
                     0.96 frame heights away, which twists the middle into a swirl.",
                ),
                float("peak_zoom", 2.22, 0.1, 5.0).describe(
                    "Magnification about `center` at the peak of the motion: 1 does not zoom, \
                     below 1 shrinks the picture and stretches its border pixels outward.",
                ),
                float("barrel", 0.38, 0.0, 2.0).describe(
                    "Barrel (fisheye) distortion at the peak of the motion, bulging the middle \
                     and squeezing the edges; 0 turns it off.",
                ),
                float("motion_blur", 1.0, 0.0, 3.0).describe(
                    "Length of the motion blur that smears each pixel along its path: 0 is \
                     sharp, 3 is three times the default length.",
                ),
                float("switch_start", 0.3, 0.0, 1.0).describe(
                    "Progress at which the crossfade from the outgoing to the incoming picture \
                     begins. When `switch_end` is lower, the lower of the two starts it.",
                ),
                float("switch_end", 0.5, 0.0, 1.0).describe(
                    "Progress at which the crossfade to the incoming picture is complete; equal \
                     to `switch_start` it is a hard cut.",
                ),
                float("shadow", 0.16, 0.0, 1.0).describe(
                    "How much the border of the frame darkens while it moves, strongest at the \
                     corners and at the peak of the motion; 0 turns it off, 1 reaches black.",
                ),
            ],
        )
        .describe(
            "Spins and zooms the frame around `center` with a swirl, barrel distortion, motion \
             blur and a darkened border, switching from the outgoing to the incoming picture \
             mid-motion. The motion builds from about 10% of the way through, peaks near 43% and \
             has settled by 72%.",
        ),
        transition(
            "linear-blur",
            LINEAR_BLUR,
            "LinearBlur.glsl",
            "gre",
            vec![float("intensity", 0.1, 0.0, 1.0).describe(
                "Blur size at the midpoint: the square blur box is half this fraction of the \
                 frame height wide; 0 gives a plain crossfade.",
            )],
        )
        .describe(
            "Crossfades from the outgoing to the incoming picture while blurring both with a \
             square box blur, equal in every direction, that is strongest at the midpoint.",
        ),
        transition(
            "mosaic-tiles",
            MOSAIC_TILES,
            "Mosaic.glsl",
            "Xaychru",
            vec![
                float_step("end_x", 2.0, -5.0, 5.0, 1.0).describe(
                    "Horizontal position of the tile the camera ends on, in tiles from the \
                     starting tile, positive to the right; rounded to a whole number.",
                ),
                float_step("end_y", -1.0, -5.0, 5.0, 1.0).describe(
                    "Vertical position of the tile the camera ends on, in tiles from the \
                     starting tile, positive UP the screen; rounded to a whole number, and the \
                     default -1 ends one tile below.",
                ),
            ],
        )
        .describe(
            "Zooms out from the upright outgoing picture onto a wall of tiles, each a copy of the \
             outgoing or incoming picture chosen at random and turned by a random quarter turn, \
             pans across it (three tiles wide at the midpoint) and zooms in on the end tile, which \
             shows the incoming picture upright. When the start tile is also the end tile, it \
             fades from the outgoing to the incoming picture over the middle fifth of the \
             transition.",
        ),
        transition(
            "rotate-scale-fade",
            ROTATE_SCALE_FADE,
            "rotate_scale_fade.glsl",
            "Fernando Kuteken",
            vec![
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Pivot of the spin and zoom, as a fraction of the frame width (x, from the \
                     left) and height (y, from the BOTTOM).",
                ),
                float("rotations", 1.0, -5.0, 5.0).describe(
                    "Number of full turns over the transition: positive turns clockwise on \
                     screen, negative counter-clockwise, 0 does not turn.",
                ),
                float("scale", 8.0, 0.1, 20.0).describe(
                    "Magnification at the midpoint: 8 enlarges the picture 8 times about \
                     `center`, 1 keeps its size, below 1 shrinks it with `back_color` around it.",
                ),
                color("back_color", [0.15, 0.15, 0.15, 1.0]).describe(
                    "Color shown where the turned picture does not cover the frame, straight \
                     sRGB RGBA; the alpha is used, so 0 leaves those areas transparent.",
                ),
            ],
        )
        .describe(
            "Spins the picture around `center` while zooming in to `scale` at the midpoint and \
             back out, crossfading from the outgoing to the incoming picture over the whole \
             transition.",
        ),
        transition(
            "rotate-scale-vanish",
            ROTATE_SCALE_VANISH,
            "RotateScaleVanish.glsl",
            "Mark Craig",
            vec![
                boolean("fade_in_second", true).describe(
                    "True puts `back_color` around the turning picture; false puts the other \
                     picture there. Either way the whole frame also fades evenly to the other \
                     picture over the transition.",
                ),
                boolean("reverse_effect", false).describe(
                    "True runs the effect backwards: the incoming picture grows from a point at \
                     the centre while turning, and the outgoing picture fades out.",
                ),
                boolean("reverse_rotation", false).describe(
                    "True reverses the turn: the shrinking picture turns clockwise instead of \
                     counter-clockwise (with `reverse_effect`, the growing picture turns \
                     counter-clockwise instead of clockwise).",
                ),
                color("back_color", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color around the turning picture when `fade_in_second` is on, straight sRGB \
                     RGBA; the alpha is used.",
                ),
            ],
        )
        .describe(
            "Shrinks the outgoing picture to nothing at the centre of the frame while it turns \
             one full turn counter-clockwise, and fades the incoming picture in over the whole \
             transition.",
        ),
        transition(
            "scale-in",
            SCALE_IN,
            "scale-in.glsl",
            "haiyoucuv",
            Vec::new(),
        )
        .describe(
            "Crossfades to the incoming picture while it zooms out from a close-up of its centre \
             to its normal size; the outgoing picture stays still.",
        ),
        transition(
            "simple-zoom-out",
            SIMPLE_ZOOM_OUT,
            "SimpleZoomOut.glsl",
            "Tianshuo",
            vec![
                float("zoom_quickness", 0.8, 0.2, 1.0).describe(
                    "Share of the transition, at its end, over which the incoming picture zooms \
                     out: 0.2 is only the last fifth, 1 the whole transition, so larger values \
                     give a slower zoom.",
                ),
                boolean("fade", true).describe(
                    "True crossfades from the outgoing picture during the zoom; false cuts to \
                     the incoming picture as the zoom begins.",
                ),
            ],
        )
        .describe(
            "Zooms the incoming picture out from its centre point to its normal size over the end \
             of the transition, over the still outgoing picture.",
        ),
        transition(
            "zoom-in-circles",
            ZOOM_IN_CIRCLES,
            "ZoomInCircles.glsl",
            "dycm8009",
            Vec::new(),
        )
        .describe(
            "Splits the outgoing picture into a centre disc and concentric rings around the \
             centre of the frame, each ring zoomed in a little more than the one inside it; over \
             the last fifth the rings rush outward and the disc, crossfaded to the incoming \
             picture, fills the frame.",
        ),
        transition(
            "zoom-in-out",
            ZOOM_IN_OUT,
            "zoomInOut.glsl",
            "OllyOllyOlly",
            Vec::new(),
        )
        .describe(
            "Zooms deep into the centre of the outgoing picture, crossfades around the midpoint \
             to the incoming picture zoomed in just as far, and zooms back out to it.",
        ),
        original_transition(
            "zoom-blur",
            ZOOM_BLUR,
            vec![
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Point the blur streaks toward, as a fraction of the frame width (x, from \
                     the left) and height (y, from the top).",
                ),
                float("strength", 0.4, 0.0, 1.0).describe(
                    "Length of the streaks at the midpoint, as a fraction of each pixel's \
                     distance to `center`: 0 is sharp, 1 streaks all the way to it.",
                ),
            ],
        )
        .describe(
            "Blurs both pictures in streaks toward `center`, most at the midpoint, and switches \
             from the outgoing to the incoming picture with a soft crossfade around the middle \
             of the transition.",
        ),
        original_transition(
            "whip-pan",
            WHIP_PAN,
            vec![
                choice("direction", 0, &["left", "right", "up", "down"]).describe(
                    "Way the pictures move on screen: `left` pushes them left with the incoming \
                     picture entering from the right edge, `right` the reverse, `up` pushes them \
                     up with the incoming picture entering from the bottom, `down` the reverse.",
                ),
                float("blur", 0.5, 0.0, 1.0).describe(
                    "Length of the motion blur at the midpoint, as a fraction of the frame width \
                     (`left`, `right`) or height (`up`, `down`): 1 smears over half the frame, 0 \
                     keeps the pictures sharp.",
                ),
            ],
        )
        .describe(
            "Pushes the outgoing picture off the frame with the incoming one following right \
             behind it, both blurred along the motion, most at the midpoint, like a fast camera \
             pan.",
        ),
    ]
}
