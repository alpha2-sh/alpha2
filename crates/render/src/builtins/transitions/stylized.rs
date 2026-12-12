//! The "Stylized" group: looks laid over a cross-fade.

use core::f32::consts::TAU;

use alpha2_shaders::{
    ADVANCED_MOSAIC, BLOCK_DISSOLVE, BURN, BURN_NOISE, BUTTERFLY_WAVE_SCRAWLER, CIRCLE_CROP,
    COLOR_PHASE, COLOUR_DISTANCE, CRAZY_PARAMETRIC_FUN, CROSSHATCH, DIRECTIONAL_WARP, EDGE,
    FADE_COLOR, FADE_GRAYSCALE, FILM_BURN, FLY_EYE, HEXAGONALIZE, KALEIDOSCOPE, LUMA_BURN,
    LUMINANCE_MELT, MORPH, OVEREXPOSURE, PERLIN, POLKA_DOTS_CURTAIN, POWER_KALEIDO, RANDOM_NOISE,
    RANDOM_SQUARES, RIPPLE, SIMPLE_ZOOM, SQUEEZE, SWIRL, UNDULATING_BURN_OUT, WATER_DROP,
};

use crate::EffectDef;
use crate::builtins::{
    boolean, choice, color, float, float_step, thresholds, transition, vec2_range,
};

// One entry per transition, in catalog order.
#[allow(clippy::too_many_lines)]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        transition(
            "color-phase",
            COLOR_PHASE,
            "colorphase.glsl",
            "gre",
            vec![
                thresholds("from_step", [0.0, 0.2, 0.4, 0.0]).describe(
                    "Progress at which each channel starts moving from the outgoing to the \
                     incoming picture, as [red, green, blue, alpha], each from 0 to 1.",
                ),
                thresholds("to_step", [0.6, 0.8, 1.0, 1.0]).describe(
                    "Progress at which each channel has fully reached the incoming picture, as \
                     [red, green, blue, alpha]; a channel whose `from_step` equals it switches \
                     at once.",
                ),
            ],
        )
        .describe(
            "Cross-fades red, green, blue and alpha each on its own schedule, so the frame \
             passes through color-shifted mixes of the outgoing and incoming pictures. Works on \
             sRGB-encoded values.",
        ),
        transition(
            "fade-color",
            FADE_COLOR,
            "fadecolor.glsl",
            "gre",
            vec![
                color("color", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color the transition passes through, as straight sRGB; its alpha is used, \
                     so a transparent color fades through transparency.",
                ),
                float("color_phase", 0.4, 0.0, 1.0).describe(
                    "How long the color holds: the outgoing picture has fully faded to it by \
                     progress 1 - `color_phase` and the incoming picture starts to appear at \
                     progress `color_phase`. 0 gives a soft dip, values above 0.5 show the \
                     plain color around the midpoint, 1 shows only the color.",
                ),
            ],
        )
        .describe(
            "Fades the outgoing picture to a solid color, then fades from the color to the \
             incoming picture.",
        ),
        transition(
            "fade-grayscale",
            FADE_GRAYSCALE,
            "fadegrayscale.glsl",
            "gre",
            vec![float("intensity", 0.3, 0.0, 1.0).describe(
                "How long the pictures stay gray: the outgoing picture is fully gray by progress \
                 1 - `intensity` and the incoming picture starts regaining color at progress \
                 `intensity`. 0 drains and restores color gradually over the whole transition, \
                 1 keeps both gray throughout.",
            )],
        )
        .describe(
            "Drains the color from the outgoing picture, cross-fades in grayscale to the \
             incoming picture and brings its color back. Gray is the Rec. 709 weighted sum of \
             the sRGB-encoded channels; alpha follows the pictures.",
        ),
        transition(
            "morph",
            MORPH,
            "morph.glsl",
            "paniq",
            vec![float("strength", 0.1, 0.0, 1.0).describe(
                "Length of the color-driven push as a fraction of the frame; 0 is a plain \
                 cross-fade.",
            )],
        )
        .describe(
            "Cross-fades while pushing each pixel along an offset taken from the colors of both \
             pictures at that point, so the outgoing picture flows apart and the incoming one \
             flows into place along its own color structure.",
        ),
        transition(
            "ripple",
            RIPPLE,
            "ripple.glsl",
            "gre",
            vec![
                float("amplitude", 100.0, 0.0, 200.0).describe(
                    "Ring density: wave phase in radians per unit of distance from the centre \
                     (in frame fractions), reached at full progress; higher values give more, \
                     tighter rings, 0 gives an even push outward with no rings.",
                ),
                float("speed", 50.0, 0.0, 100.0).describe(
                    "Phase shift of the rings at full progress, in radians; as the transition \
                     runs the rings gather toward the distance `speed` / `amplitude` from the \
                     centre (in frame fractions).",
                ),
            ],
        )
        .describe(
            "Ripples the outgoing picture in rings around the frame centre, growing with \
             progress, while the incoming picture fades in from progress 0.2. Distances are in \
             frame fractions, so the rings are ovals on non-square frames.",
        ),
        transition(
            "squeeze",
            SQUEEZE,
            "squeeze.glsl",
            "gre",
            vec![float("color_separation", 0.04, 0.0, 0.5).describe(
                "Vertical split of the outgoing picture's red and blue channels, as a fraction \
                 of its squeezed height times progress: red shifts up, blue down; 0 keeps the \
                 colors together.",
            )],
        )
        .describe(
            "Squeezes the outgoing picture vertically into the horizontal centre line, with red \
             and blue fringes, revealing the still incoming picture above and below it.",
        ),
        transition(
            "simple-zoom",
            SIMPLE_ZOOM,
            "SimpleZoom.glsl",
            "0gust1",
            vec![float("zoom_quickness", 0.8, 0.2, 1.0).describe(
                "Progress at which the outgoing picture is fully zoomed in; the cross-fade to the \
                 incoming picture starts 0.2 earlier and ends at progress 1, so lower values \
                 zoom and switch sooner.",
            )],
        )
        .describe(
            "Zooms the outgoing picture into the frame centre until it is lost, while \
             cross-fading to the still incoming picture.",
        ),
        transition(
            "circle-crop",
            CIRCLE_CROP,
            "CircleCrop.glsl",
            "fkuteken",
            vec![color("back_color", [0.0, 0.0, 0.0, 1.0]).describe(
                "Color shown around the circle, as straight sRGB; its alpha is used, so a \
                 transparent color leaves the outside transparent.",
            )],
        )
        .describe(
            "Shrinks a circle of the outgoing picture to nothing at the frame centre over \
             `back_color`, then grows a circle of the incoming picture from the centre until it \
             fills the frame. The circle stays round on any frame shape.",
        ),
        transition(
            "colour-distance",
            COLOUR_DISTANCE,
            "ColourDistance.glsl",
            "P-Seebauer",
            vec![float("power", 5.0, 0.0, 20.0).describe(
                "Exponent of the overall fade to the incoming picture: 1 is linear, higher \
                 values hold the fade back so the per-pixel switching shows longer, 0 shows the \
                 incoming picture at once.",
            )],
        )
        .describe(
            "Switches each pixel to the incoming picture once progress passes the color \
             difference between the two pictures there, so similar areas change first, while \
             an overall fade finishes the change. The difference is measured on straight \
             sRGB-encoded RGB.",
        ),
        transition(
            "polka-dots-curtain",
            POLKA_DOTS_CURTAIN,
            "PolkaDotsCurtain.glsl",
            "bobylito",
            vec![
                float("dots", 20.0, 1.0, 100.0).describe(
                    "Number of dot cells across the frame width and, separately, down its \
                     height; the dots stretch to ovals on non-square frames.",
                ),
                vec2_range("center", [0.0, 0.0], 0.0, 1.0, 0.01).describe(
                    "Point the dots grow fastest around, as [x, y] fractions of the frame, from \
                     (0, 0) at the bottom-left corner to (1, 1) at the top-right.",
                ),
            ],
        )
        .describe(
            "Reveals the incoming picture through a grid of growing dots over the outgoing \
             picture; dots near `center` grow first and fastest.",
        ),
        transition(
            "directional-warp",
            DIRECTIONAL_WARP,
            "directionalwarp.glsl",
            "pschroen",
            vec![
                float("smoothness", 0.1, 0.0001, 1.0).describe(
                    "Width of the soft, warped band at the moving edge, as a fraction of the \
                     sweep (the frame width for a horizontal `direction`); higher values give a \
                     wider, softer edge.",
                ),
                vec2_range("direction", [-1.0, 1.0], -1.0, 1.0, 0.1).describe(
                    "Direction the edge travels, as [x, y] with x positive to the right and y \
                     positive up; the incoming picture enters from the opposite side. The \
                     default [-1, 1] sweeps from the bottom-right corner to the top-left; \
                     [0, 0] falls back to it.",
                ),
            ],
        )
        .describe(
            "Wipes the incoming picture over the outgoing one with a straight soft edge; both \
             pictures are pulled toward the frame centre inside the edge band.",
        ),
        transition(
            "block-dissolve",
            BLOCK_DISSOLVE,
            "BlockDissolve.glsl",
            "nwoeanhinnogaehr",
            vec![float_step("block_size", 0.02, 0.002, 0.5, 0.001).describe(
                "Block width as a fraction of the frame width and block height as the same \
                     fraction of its height, so blocks follow the frame's aspect ratio; the \
                     grid starts at the bottom-left corner.",
            )],
        )
        .describe(
            "Switches the frame from the outgoing to the incoming picture block by block, each \
             block at its own random moment. The random order is fixed.",
        ),
        transition(
            "random-squares",
            RANDOM_SQUARES,
            "randomsquares.glsl",
            "gre",
            vec![
                vec2_range("size", [10.0, 10.0], 1.0, 100.0, 1.0).describe(
                    "Number of cells as [columns, rows]; fractions are dropped. The cells \
                     divide the frame exactly, so they are square only when columns / rows \
                     matches the frame's aspect ratio.",
                ),
                float("smoothness", 0.5, 0.0, 1.0).describe(
                    "How gradually each cell fades: each takes `smoothness` / (1 + \
                     `smoothness`) of the transition to change; 0 switches each cell at once.",
                ),
            ],
        )
        .describe(
            "Switches the frame from the outgoing to the incoming picture cell by cell, each \
             cell at its own random moment. The random order is fixed.",
        ),
        transition(
            "burn-noise",
            BURN_NOISE,
            "burn0.glsl",
            "liubailin2020@gmail.com",
            vec![color("burn_color", [1.0, 0.5, 0.0, 1.0]).describe(
                "Color of the glow along the burn front, added as light, as straight sRGB; its \
                 alpha scales the glow, which also shows over transparent areas.",
            )],
        )
        .describe(
            "Burns the outgoing picture away in cloudy patches of fixed fractal noise, \
             revealing the incoming picture, with a glowing edge along the burn front.",
        ),
        transition(
            "perlin",
            PERLIN,
            "perlin.glsl",
            "Rich Harris",
            vec![
                float("scale", 4.0, 0.5, 50.0).describe(
                    "Number of noise cells across the frame width and, separately, down its \
                     height; higher values give smaller patches.",
                ),
                float("smoothness", 0.01, 0.0, 0.5).describe(
                    "Softness of the patch edges, in noise value (0 to 1); 0 gives a hard edge.",
                ),
                float("seed", 12.9898, 0.0, 100.0).describe(
                    "Picks the noise pattern: any change gives an unrelated pattern, and the \
                     same value repeats it.",
                ),
            ],
        )
        .describe(
            "Dissolves the outgoing picture into the incoming one in smooth random patches of \
             value noise.",
        ),
        transition(
            "film-burn",
            FILM_BURN,
            "FilmBurn.glsl",
            "Anastasia Dunbar",
            vec![float("seed", 2.31, 0.0, 100.0).describe(
                "Picks the flare pattern: any change gives an unrelated pattern, and the same \
                 value repeats it.",
            )],
        )
        .describe(
            "Cuts through a film burn: warm, flickering light flares wander over the frame and \
             peak at the midpoint while the pictures blur and zoom slightly, and the switch to \
             the incoming picture happens quickly around the midpoint. The light also shows \
             over transparent areas.",
        ),
        transition(
            "overexposure",
            OVEREXPOSURE,
            "Overexposure.glsl",
            "Ben Zhang",
            vec![float("strength", 0.6, 0.0, 2.0).describe(
                "Height of the flash, added to both pictures' weights at the midpoint; 0 is a \
                 plain cross-fade, 2 blows most of the frame out to white.",
            )],
        )
        .describe(
            "Cross-fades through a bright flash: both pictures are brightened by an amount that \
             peaks at the midpoint and clips to white.",
        ),
        transition(
            "advanced-mosaic",
            ADVANCED_MOSAIC,
            "AdvancedMosaic.glsl",
            "Sergey Kosarevsky",
            vec![float_step("pixel_size", 50.0, 1.0, 200.0, 1.0).describe(
                "Block size at the midpoint, in steps of 0.5 percent of the frame width \
                     (for block width) and height (for block height): 50 gives blocks a quarter \
                     of the frame, 200 one block filling it, 1 keeps the finest 200 x 200 \
                     grid.",
            )],
        )
        .describe(
            "Pixelates the pictures into blocks, centred on the frame centre, that grow to \
             `pixel_size` at the midpoint and shrink back, while cross-fading from the \
             outgoing to the incoming picture. Even at the start and end the frame keeps a \
             200 x 200 block grid.",
        ),
        transition(
            "burn",
            BURN,
            "burn.glsl",
            "gre",
            vec![color("color", [0.9, 0.4, 0.2, 1.0]).describe(
                "Color of the light, as straight sRGB; its alpha scales the light's strength.",
            )],
        )
        .describe(
            "Cross-fades while adding a colored light that builds up on the outgoing picture \
             and fades off the incoming one, brightest at the midpoint. The light falls only \
             where the pictures are opaque and clips to white.",
        ),
        transition(
            "crosshatch",
            CROSSHATCH,
            "crosshatch.glsl",
            "pthrasher",
            vec![
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Point the hatching spreads out from, as [x, y] fractions of the frame, from \
                     (0, 0) at the bottom-left corner to (1, 1) at the top-right.",
                ),
                float("threshold", 3.0, 0.1, 10.0).describe(
                    "Divides the distance from `center` in each pixel's delay: higher values \
                     make the spread from the centre less pronounced; low values delay far \
                     pixels until the closing fade.",
                ),
                float("fade_edge", 0.1, 0.0, 0.5).describe(
                    "Progress span over which the hatching fades in at the start and the \
                     incoming picture fills in at the end; 0 makes both abrupt.",
                ),
            ],
        )
        .describe(
            "Reveals the incoming picture in random one-pixel horizontal and vertical lines \
             that spread outward from `center`. The lines are per output pixel, so a \
             half-scale preview shows them twice as coarse.",
        ),
        transition(
            "butterfly-wave-scrawler",
            BUTTERFLY_WAVE_SCRAWLER,
            "ButterflyWaveScrawler.glsl",
            "mandubian",
            vec![
                float("amplitude", 1.0, 0.0, 3.0).describe(
                    "How far the wave pattern sweeps and stretches during the transition, in \
                     radians of a sine of progress; 0 makes the shift uniform.",
                ),
                float_step("waves", 30.0, 0.0, 100.0, 1.0).describe(
                    "Number of wave bands across the frame: multiplies the wave angle; 0 makes \
                     the shift uniform.",
                ),
                float("color_separation", 0.3, 0.0, 1.0).describe(
                    "Spread of the outgoing picture's red and blue copies: red moves 1 - \
                     `color_separation` and blue 1 + `color_separation` times as far as green; \
                     0 keeps the colors together.",
                ),
            ],
        )
        .describe(
            "Cross-fades while shifting both pictures diagonally (up-right or down-left) by \
             vertical wave bands that vary across the frame: the outgoing picture scrawls \
             apart with color fringes and the incoming one settles into place.",
        ),
        transition(
            "crazy-parametric-fun",
            CRAZY_PARAMETRIC_FUN,
            "CrazyParametricFun.glsl",
            "mandubian",
            vec![
                float("a", 4.0, 0.1, 10.0).describe(
                    "Outer radius of the hypocycloid curve whose point sets the horizontal and \
                     vertical ripple frequencies; changes the pattern together with `b`.",
                ),
                float("b", 1.0, 0.1, 10.0).describe(
                    "Rolling radius of the hypocycloid curve; with `a`, sets the ripple \
                     frequencies (the second term turns `a` / `b` - 1 times as fast).",
                ),
                float_step("amplitude", 120.0, 0.0, 500.0, 1.0).describe(
                    "Ripple frequency scale, multiplying the curve's values and the distance \
                     from the centre; 0 leaves the outgoing picture undistorted.",
                ),
                float("smoothness", 0.1, 0.01, 1.0).describe(
                    "Divides the push: lower values throw pixels much farther (0.01 ten times \
                     as far as 0.1), higher values calm the distortion.",
                ),
            ],
        )
        .describe(
            "Distorts the outgoing picture with a wild ripple out from the frame centre whose \
             horizontal and vertical frequencies follow a hypocycloid curve, while the incoming \
             picture fades in from progress 0.2.",
        ),
        transition(
            "edge",
            EDGE,
            "EdgeTransition.glsl",
            "Woohyun Kim",
            vec![
                float_step("edge_thickness", 0.001, 0.0, 0.01, 0.0001).describe(
                    "Spacing of the edge-detection samples as a fraction of the frame width and \
                     height; larger values give thicker, softer outlines, 0 gives none (black).",
                ),
                float("edge_brightness", 8.0, 0.0, 20.0).describe(
                    "Gain on the edge strength before it tints the picture's color; 0 gives \
                     black, higher values brighter outlines, up to the picture's own color.",
                ),
            ],
        )
        .describe(
            "Turns the outgoing picture into glowing outlines over black in the first half, \
             then grows the incoming picture out of its own outlines in the second half. The \
             outlines carry each picture's colors and also trace alpha borders.",
        ),
        transition(
            "fly-eye",
            FLY_EYE,
            "flyeye.glsl",
            "gre",
            vec![
                float("size", 0.04, 0.0, 0.5).describe(
                    "Strength of the lens displacement as a fraction of the frame; 0 is a plain \
                     cross-fade.",
                ),
                float("zoom", 50.0, 0.0, 200.0).describe(
                    "Lens frequency in radians per frame width and height: about `zoom` / 6.28 \
                     lenses across; higher values give smaller lenses.",
                ),
                float("color_separation", 0.3, 0.0, 1.0).describe(
                    "Spread of the outgoing picture's red and blue copies: red moves 1 - \
                     `color_separation` and blue 1 + `color_separation` times as far as green; \
                     0 keeps the colors together.",
                ),
            ],
        )
        .describe(
            "Cross-fades through a grid of lens-like cells, like an insect's compound eye: the \
             outgoing picture breaks up into the cells with color fringes while the incoming one \
             settles out of them.",
        ),
        transition(
            "hexagonalize",
            HEXAGONALIZE,
            "hexagonalize.glsl",
            "Fernando Kuteken",
            vec![
                float("steps", 50.0, 0.0, 200.0).describe(
                    "Number of size steps from no hexagons to the largest, so the hexagons grow \
                     in jumps; 0 grows them smoothly.",
                ),
                float("horizontal_hexagons", 20.0, 1.0, 100.0).describe(
                    "Number of hexagons across the frame width at the midpoint, when they are \
                     largest.",
                ),
            ],
        )
        .describe(
            "Breaks the pictures into flat-colored regular hexagons that grow to their largest \
             at the midpoint and shrink back, while cross-fading from the outgoing to the \
             incoming picture.",
        ),
        transition(
            "kaleidoscope",
            KALEIDOSCOPE,
            "kaleidoscope.glsl",
            "nwoeanhinnogaehr",
            vec![
                float("speed", 1.0, 0.0, 10.0).describe(
                    "How far the folds rotate over the transition, in radians at the end; 0 \
                     keeps the pattern still.",
                ),
                float("angle", 1.0, -TAU, TAU).describe(
                    "Extra rotation added at each of the seven folds, in radians (-2 pi to \
                     2 pi); changes the shape of the pattern.",
                ),
                float("power", 1.5, 0.1, 10.0).describe(
                    "Exponent on progress for the rotation: above 1 starts slowly and speeds \
                     up, below 1 starts fast and slows down.",
                ),
            ],
        )
        .describe(
            "Folds the pictures into a turning kaleidoscope pattern that is strongest at the \
             midpoint, while cross-fading from the outgoing to the incoming picture.",
        ),
        transition(
            "luma-burn",
            LUMA_BURN,
            "dissolve.glsl",
            "hjm1fb",
            vec![
                float("line_width", 0.1, 0.0, 1.0).describe(
                    "Progress span before each pixel's switch over which it heats from \
                     `spread_color` to `hot_color`; 0 switches without a burning edge.",
                ),
                color("spread_color", [1.0, 0.0, 0.0, 1.0]).describe(
                    "Color at the cooler, outer side of the burning edge, as straight sRGB; \
                     alpha is not used.",
                ),
                color("hot_color", [0.9, 0.9, 0.2, 1.0]).describe(
                    "Color right at the burn front, just before a pixel turns into the incoming \
                     picture, as straight sRGB; alpha is not used.",
                ),
                float("power", 5.0, 0.1, 10.0).describe(
                    "Exponent applied to the burn colors' channels: above 1 darkens and \
                     saturates them, below 1 brightens them.",
                ),
                float("intensity", 1.0, 0.0, 5.0).describe(
                    "Multiplier on the burn colors after `power`, clipped to 1; 0 makes the edge \
                     black.",
                ),
            ],
        )
        .describe(
            "Burns the outgoing picture away from its darkest to its brightest parts: each \
             pixel switches to the incoming picture at a progress set by its brightness (black \
             at the midpoint, white at the end), glowing through the burn colors just before. \
             Nothing changes before progress 0.5 - `line_width`; brightness is the Rec. 601 \
             weighted sum of the sRGB-encoded channels.",
        ),
        transition(
            "luminance-melt",
            LUMINANCE_MELT,
            "luminance_melt.glsl",
            "0gust1",
            vec![
                choice("direction", 1, &["up", "down"]).describe(
                    "`up` starts the melt at the bottom-right corner and spreads it up and to \
                     the left; `down` starts it at the top-right corner and spreads it down and \
                     to the left.",
                ),
                float("l_threshold", 0.8, 0.0, 1.0).describe(
                    "Luminance, from 0 to 1, that decides which pixels of the outgoing picture \
                     melt: by default those darker than it.",
                ),
                boolean("above", false).describe(
                    "When true, pixels brighter than `l_threshold` melt instead of darker ones.",
                ),
            ],
        )
        .describe(
            "Melts the outgoing picture away in ragged vertical streaks spreading from a \
             right-hand corner: pixels on the chosen side of a luminance threshold switch to \
             the incoming picture as the melt reaches them, the rest fade over late. Luminance \
             is the Rec. 601 weighted sum of the sRGB-encoded channels. The streaks are per \
             output pixel column, so a half-scale preview shows them twice as coarse.",
        ),
        transition(
            "power-kaleido",
            POWER_KALEIDO,
            "powerKaleido.glsl",
            "Boundless",
            vec![
                float("scale", 2.0, 0.1, 10.0).describe(
                    "Size of the mirror triangle: its mirrors sit `scale` / (10 x `z`) frame \
                     heights from the centre; higher values give larger mirrored pieces.",
                ),
                float("z", 1.5, 0.1, 10.0).describe(
                    "Zooms out of the pattern: multiplies the coordinates before mirroring, so \
                     higher values show smaller, more repeated pieces.",
                ),
                float("speed", 5.0, 0.0, 20.0).describe(
                    "How far the mirror triangle turns counter-clockwise over the transition, in \
                     radians; 0 keeps it still.",
                ),
            ],
        )
        .describe(
            "Turns the pictures into a rotating three-mirror kaleidoscope that is strongest at \
             the midpoint, while cross-fading from the outgoing to the incoming picture with an \
             eased curve.",
        ),
        transition(
            "random-noise",
            RANDOM_NOISE,
            "randomNoisex.glsl",
            "towrabbit",
            Vec::new(),
        )
        .describe(
            "Switches each pixel from the outgoing to the incoming picture at its own random \
             moment, like a dissolve through static. The noise is per output pixel, so a \
             half-scale preview shows it twice as coarse.",
        ),
        transition(
            "swirl",
            SWIRL,
            "Swirl.glsl",
            "Sergey Kosarevsky",
            Vec::new(),
        )
        .describe(
            "Twists the pictures clockwise around the frame centre, most strongly near the \
             centre (up to four turns at the midpoint), then unwinds them, while cross-fading \
             from the outgoing to the incoming picture.",
        ),
        transition(
            "undulating-burn-out",
            UNDULATING_BURN_OUT,
            "undulatingBurnOut.glsl",
            "pthrasher",
            vec![
                float("smoothness", 0.03, 0.0, 0.5).describe(
                    "Softness of the blend into the incoming picture just inside the rim; 0 \
                     gives a hard rim.",
                ),
                vec2_range("center", [0.5, 0.5], 0.0, 1.0, 0.01).describe(
                    "Centre of the hole, as [x, y] fractions of the frame, from (0, 0) at the \
                     bottom-left corner to (1, 1) at the top-right.",
                ),
                color("color", [0.0, 0.0, 0.0, 1.0]).describe(
                    "Color of the band along the rim, laid at 75 percent over the outgoing \
                     picture, as straight sRGB; its alpha is used.",
                ),
            ],
        )
        .describe(
            "Burns a hole with a wavy rim outward from `center`: the incoming picture shows \
             inside, edged by a thin contrasting fringe and a band of `color`, with the outgoing \
             picture outside. Distances are in frame fractions, so the hole is an oval on \
             non-square frames.",
        ),
        transition(
            "water-drop",
            WATER_DROP,
            "WaterDrop.glsl",
            "Pawe\u{142} P\u{142}\u{f3}ciennik",
            vec![
                float("amplitude", 30.0, 0.0, 100.0).describe(
                    "Ring density inside the drop: wave phase in radians per unit of distance \
                     from the centre (in frame fractions); 0 gives no rings.",
                ),
                float("speed", 30.0, 0.0, 100.0).describe(
                    "How fast the rings move outward, in radians of phase over the transition; \
                     0 holds them still.",
                ),
            ],
        )
        .describe(
            "Drops water on the outgoing picture: a circle growing from the frame centre \
             ripples the outgoing picture inside it, while the whole frame cross-fades to the \
             incoming picture. Distances are in frame fractions, so the drop is an oval on \
             non-square frames.",
        ),
    ]
}
