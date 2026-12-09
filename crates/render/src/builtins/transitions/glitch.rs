//! The "Glitch" group: digital breakup and signal noise.

use alpha2_shaders::{
    DROP_ZONE_FLICKER, GLITCH, GLITCH_DISPLACE, OLD_TV_LOST_SIGNAL, PARAMETRIC_GLITCH, STATIC_FADE,
    STRIP_DATAMOSH_GLITCH, TV_STATIC,
};

use crate::EffectDef;
use crate::builtins::{float, float_step, original_transition, transition};

#[expect(clippy::too_many_lines, reason = "the catalog group is one list")]
pub(in crate::builtins) fn definitions() -> Vec<EffectDef> {
    vec![
        transition(
            "strip-datamosh-glitch",
            STRIP_DATAMOSH_GLITCH,
            "StripDatamoshGlitch.glsl",
            "bread",
            vec![
                float("strength", 1.0, 0.0, 2.0).describe(
                    "Scales all the damage (tears, drags, channel split, smears, noise, \
                     scanlines and flashes); 0 leaves a plain cross-fade.",
                ),
                float_step("horizontal_bars", 42.0, 1.0, 200.0, 1.0).describe(
                    "Density of the torn horizontal bands, in rows per frame height; wider bands \
                     come at about 0.4 x and hairlines at about 3.4 x this density.",
                ),
                float_step("vertical_slits", 18.0, 1.0, 100.0, 1.0).describe(
                    "Density of the vertical slits that drag the picture up or down, in columns \
                     per frame width.",
                ),
                float("tear", 0.18, 0.0, 1.0).describe(
                    "Largest sideways shift of a torn band, as a fraction of the frame width; the \
                     outgoing and incoming pictures tear in opposite directions.",
                ),
                float("chroma", 0.032, 0.0, 0.2).describe(
                    "Sideways distance between the red and blue channels, as a fraction of the \
                     frame width; it grows inside the torn bands, and 0 keeps the channels \
                     aligned.",
                ),
                float("residue", 0.62, 0.0, 1.0).describe(
                    "How much the torn bands show smeared, shifted slices of both pictures \
                     instead of the cross-fade; 0 turns the smears off.",
                ),
                float("noise_amount", 0.16, 0.0, 1.0).describe(
                    "Strength of the blocky noise grain, on square cells 1/210 of the frame \
                     height; 0 turns it off.",
                ),
                float("scan_amount", 0.13, 0.0, 1.0).describe(
                    "How much fine rolling scanlines darken the picture; 0 turns them off.",
                ),
                float("flash_amount", 0.2, 0.0, 1.0).describe(
                    "Brightness of the white flashes on random frames near the middle; 0 turns \
                     them off.",
                ),
            ],
        )
        .describe(
            "Cross-fades the pictures through datamosh damage that peaks mid-way: horizontal \
             bands tear sideways and switch at their own moments, vertical slits drag, color \
             channels split, with noise, scanlines and flashes. The pattern changes 30 times \
             over the transition, whatever its length.",
        ),
        transition(
            "drop-zone-flicker",
            DROP_ZONE_FLICKER,
            "Drop_Zone_Flicker.glsl",
            "bread",
            vec![
                float_step("frame_rate", 24.0, 1.0, 60.0, 1.0).describe(
                    "Steps of the 24-step sequence per transition: 24 plays it once to the end; \
                     below 24 it is cut short, so the incoming picture is not fully shown at the \
                     end; above 24 it finishes early and holds on the incoming picture.",
                ),
                float("rgb_offset", 0.014, 0.0, 0.1).describe(
                    "Sideways distance between the red and blue channels on the glitch steps, as \
                     a fraction of the frame width; 0 keeps them aligned.",
                ),
                float("block_amount", 0.72, 0.0, 1.0).describe(
                    "How much blocks of the frame switch ahead of or behind the rest on the \
                     glitch steps; 0 switches the whole frame evenly.",
                ),
                float("ghost_amount", 0.62, 0.0, 1.0).describe(
                    "Strength of the outgoing picture flashing back as a translucent ghost on \
                     the glitch steps; 0 turns it off.",
                ),
                float("red_cyan", 0.58, 0.0, 1.0).describe(
                    "Strength of the red wash on the left side and the cyan wash across the \
                     middle and right on the glitch steps; 0 turns them off.",
                ),
                float("scanline", 0.075, 0.0, 0.5).describe(
                    "Strength of the fine horizontal scanlines on the glitch steps; 0 turns them \
                     off.",
                ),
            ],
        )
        .describe(
            "Switches between the pictures in a scripted 24-step flicker: the incoming picture \
             breaks in by blocks, drops back to the outgoing one and returns, with shake, \
             channel split, red and cyan washes and scanlines on the glitch steps.",
        ),
        transition(
            "glitch-displace",
            GLITCH_DISPLACE,
            "GlitchDisplace.glsl",
            "Matt DesLauriers",
            Vec::new(),
        )
        .describe(
            "Displaces each picture by the colors of the other: the outgoing picture washes \
             toward a bright gray of the displaced pictures, then near the midpoint the \
             incoming picture takes over, first warped by the outgoing picture's red and green \
             values, and settles into place.",
        ),
        transition(
            "old-tv-lost-signal",
            OLD_TV_LOST_SIGNAL,
            "old_tv_lost_signal.glsl",
            "mernking gitlab: Godswork",
            Vec::new(),
        )
        .describe(
            "Cross-fades the pictures like a failing analog signal: a random few of 120 thin \
             horizontal bands per frame height shift sideways and flicker every frame, over \
             faint scanlines, strongest mid-way.",
        ),
        transition(
            "static-fade",
            STATIC_FADE,
            "StaticFade.glsl",
            "Ben Lucas",
            vec![
                float_step("n_noise_pixels", 200.0, 1.0, 1000.0, 1.0).describe(
                    "Number of static cells across the frame and down it, so the cells take the \
                     frame's aspect ratio; larger values make finer static.",
                ),
                float("static_luminosity", 0.8, 0.0, 1.0).describe(
                    "Brightness of the static: each cell's red, green and blue are random values \
                     up to this; 0 makes it black.",
                ),
            ],
        )
        .describe(
            "Covers the outgoing picture with spreading cells of colored static until the frame \
             is all static around the midpoint, then cuts to the incoming picture and lets the \
             static clear. The static is opaque, its cells are fixed and their colors change \
             every frame.",
        ),
        transition(
            "tv-static",
            TV_STATIC,
            "TVStatic.glsl",
            "Brandon Anzaldi",
            vec![float("offset", 0.05, 0.0, 0.5).describe(
                "Fraction of the transition at each end that shows a picture: the outgoing one \
                 for the first `offset`, the incoming one for the last; 0.5 cuts straight \
                 between them with no static.",
            )],
        )
        .describe(
            "Cuts from the outgoing picture to full-frame gray TV static and then to the \
             incoming picture. The static is opaque, changes every frame and is per output \
             pixel, so a half-scale preview shows it twice as coarse.",
        ),
        transition(
            "parametric-glitch",
            PARAMETRIC_GLITCH,
            "parametric_glitch.glsl",
            "Yoni Maltsman @friendlyspinach",
            vec![
                float("amp_x", 1.0, 0.0, 10.0).describe(
                    "Horizontal scale of the warp: larger values wrap it more often, breaking \
                     the outgoing picture into finer sideways fragments; 0 only squeezes it \
                     toward the left edge.",
                ),
                float("amp_y", 1.0, 0.0, 10.0).describe(
                    "Vertical scale of the warp: larger values wrap it more often, breaking the \
                     outgoing picture into finer up and down fragments; 0 only squeezes it \
                     toward the bottom edge.",
                ),
            ],
        )
        .describe(
            "Cross-fades to the incoming picture while the outgoing one breaks apart: each of \
             its pixels is displaced by an amount that depends on its own color and position \
             and grows over the transition.",
        ),
        original_transition(
            "glitch",
            GLITCH,
            vec![
                float("amount", 1.0, 0.0, 1.0).describe(
                    "Strength of the breakup: how many rows jump at a time, how far (up to an \
                     eighth of the frame width) and how far their channels split; 0 leaves a \
                     clean row-by-row cut.",
                ),
                float_step("block_size", 0.05, 0.005, 0.5, 0.005).describe(
                    "Height of each row, as a fraction of the frame height, counted from the \
                     top edge.",
                ),
                float_step("seed", 0.0, 0.0, 1000.0, 1.0).describe(
                    "Chooses the random pattern: each whole number gives different row timings \
                     and jumps.",
                ),
            ],
        )
        .describe(
            "Switches the pictures row by row, each row at its own random moment, while rows \
             jump sideways with their red and blue channels split, strongest mid-way. The jumps \
             change 24 times over the transition.",
        ),
    ]
}
