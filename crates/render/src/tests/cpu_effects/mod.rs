//! CPU effect kernels against the GPU shaders: every built-in effect and internal pass at its
//! defaults and range ends.

use alpha2_time::MediaTime;

mod blur;
mod color;
mod distort;
mod keying;
mod stylize;

use super::cpu_parity::{Parity, Side, TestPicture, Tolerance, test_card};
use crate::builtins::{GAUSSIAN_BLUR_PASS_ID, GLOW_THRESHOLD_ID};
use crate::{
    BlendMode, CHROMA_KEY_ID, EffectId, EffectInputs, EffectParams, EffectResources, EffectRuntime,
    GAUSSIAN_BLUR_ID, GLOW_ID, GraphError, GraphLayer, KEY_MIX_BACKDROP, KEY_MIX_EFFECT_ID,
    KEY_MIX_MASK, KEY_MIX_OPACITY, KEY_MIX_UNMASKED_EFFECT_ID, LUT_3D_ID, LayerTransform,
    Lut3dData, MASK_COMBINE_EFFECT_IDS, MASK_COMBINE_NAMES, ParamValue, RenderGraph, RenderNodeId,
    RenderSize, TRACK_MATTE_EFFECT_ID,
};

pub(super) fn size() -> RenderSize {
    RenderSize::new(96, 64).expect("size")
}

pub(super) fn float(value: f32) -> ParamValue {
    ParamValue::Float(value)
}

fn effect(name: &str) -> EffectId {
    EffectId::new(format!("alpha2.effect.{name}"), 1)
}

pub(super) type Params = Vec<(&'static str, ParamValue)>;

pub(super) fn params(values: &Params) -> EffectParams<'static> {
    values
        .iter()
        .fold(EffectParams::new(), |params, (name, value)| {
            params.with(*name, value.clone())
        })
}

/// A premultiplied colored picture whose alpha covers every value: a diagonal ramp with a hole
/// and hard steps.
fn coverage_picture(size: RenderSize, turn: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(size.width as usize * size.height as usize * 4);
    for y in 0..size.height {
        for x in 0..size.width {
            let (u, v) = ((x + turn * 17) % size.width, (y + turn * 11) % size.height);
            let ramp = (u * 255 / size.width + v * 128 / size.height).min(255);
            let hole = (u / 12 + v / 9 + turn).is_multiple_of(5);
            let alpha = if hole { 0 } else { ramp };
            let color = [
                (u * 255 / size.width),
                255 - (v * 255 / size.height),
                if (u / 6 + v / 6) % 2 == 0 { 220 } else { 30 },
            ];
            for channel in color {
                #[allow(clippy::cast_possible_truncation)]
                pixels.push((channel * alpha / 255) as u8);
            }
            #[allow(clippy::cast_possible_truncation)]
            pixels.push(alpha as u8);
        }
    }
    pixels
}

/// A source whose content covers only part of the picture.
fn small_layer(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
) -> Result<RenderNodeId, GraphError> {
    graph.add_composite(vec![GraphLayer {
        source,
        visual: LayerTransform {
            position: [0.4, 0.55],
            anchor: [0.5, 0.5],
            scale: [0.35, 0.4],
            rotation_degrees: 0.0,
            opacity: 1.0,
        },
        blend_mode: BlendMode::Normal,
    }])
}

/// Checks `effect` on `picture`, whole and as a small layer, for each of `cases`.
fn check_effect(
    parity: &Parity,
    picture: &TestPicture,
    effect: &EffectId,
    cases: &[(Params, Tolerance)],
    runtime: EffectRuntime,
) {
    // Non-zero times go in the name so each time's pictures and reports stay apart.
    let at = match runtime.time.ticks() {
        0 => String::new(),
        ticks => format!("-at-{ticks}"),
    };
    for (index, (values, tolerance)) in cases.iter().enumerate() {
        for small in [false, true] {
            let name = format!(
                "{}-{index}{}{at}",
                effect.as_str().rsplit('.').next().unwrap_or("effect"),
                if small { "-small" } else { "" }
            );
            parity.check(&name, size(), *tolerance, |graph, side| {
                let mut source = graph.add_source(picture.view(side));
                if small {
                    source = small_layer(graph, source)?;
                }
                graph.add_effect(effect.clone(), source, params(values), runtime)
            });
        }
    }
}

#[test]
fn color_controls_match() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let grade = |exposure, contrast, saturation, temperature, tint| {
        vec![
            ("exposure", float(exposure)),
            ("contrast", float(contrast)),
            ("saturation", float(saturation)),
            ("temperature", float(temperature)),
            ("tint", float(tint)),
        ]
    };
    check_effect(
        &parity,
        &card,
        &effect("color-controls"),
        &[
            (Vec::new(), Tolerance::Close),
            (grade(0.7, 1.4, 0.4, 0.5, -0.3), Tolerance::Close),
            (grade(-3.0, 0.0, 2.0, -1.0, 1.0), Tolerance::Close),
            (grade(3.0, 2.0, 0.0, 1.0, -1.0), Tolerance::Close),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn chroma_key_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let key = |color: [f32; 4], threshold, softness, spill, mode| {
        vec![
            ("key_color", ParamValue::Color(color)),
            ("threshold", float(threshold)),
            ("softness", float(softness)),
            ("spill_suppression", float(spill)),
            ("distance_mode", ParamValue::Enum(mode)),
        ]
    };
    check_effect(
        &parity,
        &card,
        &EffectId::from_static(CHROMA_KEY_ID, 1),
        &[
            (Vec::new(), Tolerance::Close),
            (
                key([0.6, 0.4, 0.9, 1.0], 0.3, 0.2, 1.0, 0),
                Tolerance::Close,
            ),
            (
                key([0.2, 0.7, 0.15, 1.0], 0.1, 0.3, 0.5, 1),
                Tolerance::Close,
            ),
            (
                key([0.5, 0.5, 0.5, 1.0], 0.0, 1.0, 0.0, 0),
                Tolerance::Close,
            ),
            (
                key([1.0, 0.0, 1.0, 1.0], 3.0_f32.sqrt(), 1.0, 1.0, 1),
                Tolerance::Close,
            ),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn vignette_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let shade = |amount, radius, softness| {
        vec![
            ("amount", float(amount)),
            ("radius", float(radius)),
            ("softness", float(softness)),
        ]
    };
    check_effect(
        &parity,
        &card,
        &effect("vignette"),
        &[
            (Vec::new(), Tolerance::Close),
            (shade(1.0, 0.0, 0.01), Tolerance::Close),
            (shade(0.7, 1.5, 1.0), Tolerance::Close),
            (shade(0.0, 0.5, 0.5), Tolerance::Close),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn vignette_center_roundness_and_color_match() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let shade = |center: [f32; 2], roundness, color: [f32; 4]| {
        vec![
            ("amount", float(0.9)),
            ("radius", float(0.4)),
            ("softness", float(0.3)),
            ("center", ParamValue::Vec2(center)),
            ("roundness", float(roundness)),
            ("color", ParamValue::Color(color)),
        ]
    };
    check_effect(
        &parity,
        &card,
        &effect("vignette"),
        &[
            (
                shade([0.5, 0.5], 1.0, [0.0, 0.0, 0.0, 1.0]),
                Tolerance::Close,
            ),
            (
                shade([-0.5, 1.5], 0.0, [0.0, 0.0, 0.0, 1.0]),
                Tolerance::Close,
            ),
            (
                shade([0.3, 0.6], 0.5, [1.0, 0.2, 0.0, 1.0]),
                Tolerance::Close,
            ),
            (
                shade([0.5, 0.5], 0.0, [1.0, 1.0, 1.0, 0.0]),
                Tolerance::Close,
            ),
            (
                shade([1.5, -0.5], 1.0, [0.2, 0.4, 0.9, 0.6]),
                Tolerance::Close,
            ),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn sharpen_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    // At half scale the neighbours are half a texel away and sampled.
    for scale in [1.0, 0.5] {
        check_effect(
            &parity,
            &card,
            &effect("sharpen"),
            &[
                (Vec::new(), Tolerance::Close),
                (vec![("amount", float(0.0))], Tolerance::Close),
                (vec![("amount", float(3.0))], Tolerance::Close),
            ],
            EffectRuntime {
                scale,
                ..EffectRuntime::default()
            },
        );
    }
}

#[test]
fn pixelate_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    check_effect(
        &parity,
        &card,
        &effect("pixelate"),
        &[
            (Vec::new(), Tolerance::Close),
            (vec![("blocks", float(2.0))], Tolerance::Close),
            (vec![("blocks", float(13.7))], Tolerance::Close),
            (vec![("blocks", float(400.0))], Tolerance::Close),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn film_grain_matches_at_several_times() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let grain = |amount, size| vec![("amount", float(amount)), ("size", float(size))];
    for (ticks, scale) in [
        (0, 1.0),
        (12_345_678, 1.0),
        ((1_i64 << 40) + 7, 1.0),
        (0, 0.5),
        (99, 0.37),
    ] {
        check_effect(
            &parity,
            &card,
            &effect("film-grain"),
            &[
                (Vec::new(), Tolerance::Close),
                (grain(1.0, 0.5), Tolerance::Close),
                (grain(0.4, 1.5), Tolerance::Close),
                (grain(0.6, 6.0), Tolerance::Close),
            ],
            EffectRuntime {
                time: MediaTime::from_ticks(ticks),
                scale,
                ..EffectRuntime::default()
            },
        );
    }
}

#[test]
fn film_grain_colored_and_response_match() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let grain = |colored, response| {
        vec![
            ("amount", float(0.8)),
            ("size", float(1.0)),
            ("colored", float(colored)),
            ("response", float(response)),
        ]
    };
    for (ticks, scale) in [(0, 1.0), (12_345_678, 1.0), (99, 0.37)] {
        check_effect(
            &parity,
            &card,
            &effect("film-grain"),
            &[
                (grain(1.0, 0.0), Tolerance::Close),
                (grain(0.0, 1.0), Tolerance::Close),
                (grain(1.0, 1.0), Tolerance::Close),
                (grain(0.4, 0.7), Tolerance::Close),
            ],
            EffectRuntime {
                time: MediaTime::from_ticks(ticks),
                scale,
                ..EffectRuntime::default()
            },
        );
    }
}

#[test]
fn crop_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let crop = |top_left, bottom_right, feather| {
        vec![
            ("top_left", ParamValue::Vec2(top_left)),
            ("bottom_right", ParamValue::Vec2(bottom_right)),
            ("feather", float(feather)),
        ]
    };
    check_effect(
        &parity,
        &card,
        &effect("crop"),
        &[
            (Vec::new(), Tolerance::Close),
            (crop([0.1, 0.2], [0.25, 0.05], 0.05), Tolerance::Close),
            (crop([0.3, 0.0], [0.0, 0.4], 0.0), Tolerance::Close),
            (crop([0.2, 0.1], [0.3, 0.3], 0.2), Tolerance::Close),
            (crop([0.6, 0.0], [0.5, 0.0], 0.01), Tolerance::Close),
            (crop([1.0, 1.0], [0.0, 0.0], 0.0), Tolerance::Close),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn mirror_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let mirror = |axis, second| {
        vec![
            ("axis", ParamValue::Enum(axis)),
            ("keep_second_half", ParamValue::Bool(second)),
        ]
    };
    check_effect(
        &parity,
        &card,
        &effect("mirror"),
        &[
            (Vec::new(), Tolerance::Close),
            (mirror(0, true), Tolerance::Close),
            (mirror(1, false), Tolerance::Close),
            (mirror(1, true), Tolerance::Close),
        ],
        EffectRuntime::default(),
    );
}

/// A 17-point cube of a nonlinear grade over `domain`.
#[allow(clippy::cast_precision_loss)]
fn test_lut(domain_min: [f32; 3], domain_max: [f32; 3]) -> Lut3dData {
    let edge = 17_u32;
    let mut values = Vec::with_capacity((edge * edge * edge) as usize);
    for b in 0..edge {
        for g in 0..edge {
            for r in 0..edge {
                let [r, g, b] = [r, g, b].map(|value| value as f32 / (edge - 1) as f32);
                values.push([
                    (r * r * 0.8 + g * 0.15 + 0.03).min(1.2),
                    (g * 0.9 + b * b * 0.2).sqrt(),
                    1.0 - b * 0.7 - r * 0.2,
                ]);
            }
        }
    }
    Lut3dData {
        edge_length: edge,
        domain_min,
        domain_max,
        values,
    }
}

#[test]
fn lut_3d_matches() {
    let parity = Parity::new();
    for (id, lut) in [
        ("unit", test_lut([0.0; 3], [1.0; 3])),
        ("wide", test_lut([-0.1, 0.05, -0.2], [1.2, 0.9, 1.1])),
    ] {
        parity.gpu.register_lut3d(id, &lut).expect("GPU LUT");
        parity.cpu.register_lut3d(id, &lut).expect("CPU LUT");
    }
    let card = parity.picture(size(), &test_card(size(), false));
    for lut in ["unit", "wide"] {
        for (index, strength) in [1.0, 0.0, 0.45].into_iter().enumerate() {
            for small in [false, true] {
                let name = format!("lut-{lut}-{index}{}", if small { "-small" } else { "" });
                parity.check(&name, size(), Tolerance::Edges, |graph, side| {
                    let mut source = graph.add_source(card.view(side));
                    if small {
                        source = small_layer(graph, source)?;
                    }
                    graph.add_effect_with_resources(
                        EffectId::from_static(LUT_3D_ID, 1),
                        source,
                        EffectParams::new().with("strength", float(strength)),
                        EffectResources::new().with("lut", lut),
                        EffectRuntime::default(),
                    )
                });
            }
        }
    }
}

#[test]
fn gaussian_blur_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    check_effect(
        &parity,
        &card,
        &EffectId::from_static(GAUSSIAN_BLUR_ID, 1),
        &[
            (Vec::new(), Tolerance::Edges),
            (vec![("radius", float(0.0))], Tolerance::Edges),
            (vec![("radius", float(0.05))], Tolerance::Edges),
            (vec![("radius", float(0.2))], Tolerance::Edges),
            (vec![("radius", float(1.0))], Tolerance::Edges),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn single_blur_passes_match() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let (width, height) = (96.0_f32, 64.0_f32);
    let pass =
        |step: [f32; 2], sigma| vec![("step", ParamValue::Vec2(step)), ("sigma", float(sigma))];
    check_effect(
        &parity,
        &card,
        &EffectId::from_static(GAUSSIAN_BLUR_PASS_ID, 1),
        &[
            (Vec::new(), Tolerance::Edges),
            (pass([1.0 / width, 0.0], 4.0), Tolerance::Edges),
            (pass([0.0, 1.0 / height], 0.3), Tolerance::Edges),
            (pass([2.7 / width, 0.0], 2.5), Tolerance::Edges),
            (pass([0.0, 3.3 / height], 4.0), Tolerance::Edges),
            (pass([1.5 / width, 1.5 / height], 1.7), Tolerance::Edges),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn glow_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let glow = |threshold, intensity, radius| {
        vec![
            ("threshold", float(threshold)),
            ("intensity", float(intensity)),
            ("radius", float(radius)),
        ]
    };
    check_effect(
        &parity,
        &card,
        &EffectId::from_static(GLOW_ID, 1),
        &[
            (Vec::new(), Tolerance::Edges),
            (glow(0.0, 3.0, 0.06), Tolerance::Edges),
            (glow(1.0, 0.0, 0.0), Tolerance::Edges),
            (glow(0.3, 1.5, 0.03), Tolerance::Edges),
        ],
        EffectRuntime::default(),
    );
    check_effect(
        &parity,
        &card,
        &EffectId::from_static(GLOW_THRESHOLD_ID, 1),
        &[
            (Vec::new(), Tolerance::Close),
            (vec![("threshold", float(0.0))], Tolerance::Close),
            (vec![("threshold", float(1.0))], Tolerance::Close),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn glow_knee_and_color_match() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let glow = |threshold, knee, color: [f32; 4]| {
        vec![
            ("threshold", float(threshold)),
            ("intensity", float(1.5)),
            ("radius", float(0.03)),
            ("knee", float(knee)),
            ("color", ParamValue::Color(color)),
        ]
    };
    check_effect(
        &parity,
        &card,
        &EffectId::from_static(GLOW_ID, 1),
        &[
            (glow(0.5, 1.0, [1.0; 4]), Tolerance::Edges),
            (glow(0.0, 1.0, [1.0, 0.5, 0.0, 1.0]), Tolerance::Edges),
            (glow(1.0, 0.3, [0.2, 0.4, 1.0, 0.5]), Tolerance::Edges),
            (glow(0.6, 0.0, [0.0, 0.0, 0.0, 0.0]), Tolerance::Edges),
        ],
        EffectRuntime::default(),
    );
    check_effect(
        &parity,
        &card,
        &EffectId::from_static(GLOW_THRESHOLD_ID, 1),
        &[
            (
                vec![("threshold", float(0.5)), ("knee", float(1.0))],
                Tolerance::Close,
            ),
            (
                vec![("threshold", float(0.0)), ("knee", float(0.2))],
                Tolerance::Close,
            ),
            (
                vec![("threshold", float(1.0)), ("knee", float(0.5))],
                Tolerance::Close,
            ),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn glint_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let glint = |threshold, knee, arms, length, angle, color: [f32; 4]| {
        vec![
            ("threshold", float(threshold)),
            ("knee", float(knee)),
            ("arms", ParamValue::Enum(arms)),
            ("length", float(length)),
            ("angle", float(angle)),
            ("intensity", float(3.0)),
            ("color", ParamValue::Color(color)),
        ]
    };
    check_effect(
        &parity,
        &card,
        &effect("glint"),
        &[
            (Vec::new(), Tolerance::Edges),
            (glint(0.3, 0.2, 0, 0.3, 30.0, [1.0; 4]), Tolerance::Edges),
            (
                glint(0.0, 0.0, 3, 0.5, -45.0, [1.0, 0.5, 0.0, 1.0]),
                Tolerance::Edges,
            ),
            (
                glint(0.6, 1.0, 2, 0.05, 200.0, [0.2, 0.4, 1.0, 0.5]),
                Tolerance::Edges,
            ),
            (glint(1.0, 0.0, 1, 0.0, 0.0, [1.0; 4]), Tolerance::Edges),
            (
                vec![("intensity", float(10.0)), ("threshold", float(0.4))],
                Tolerance::Edges,
            ),
        ],
        EffectRuntime::default(),
    );
}

#[test]
fn track_matte_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let matte = parity.picture(size(), &coverage_picture(size(), 0));
    for luma in [false, true] {
        for inverted in [false, true] {
            for progress in [0.5, 0.0, 1.0] {
                for small in [false, true] {
                    let name = format!(
                        "track-matte-{}{}-{progress}{}",
                        if luma { "luma" } else { "alpha" },
                        if inverted { "-inverted" } else { "" },
                        if small { "-small" } else { "" }
                    );
                    parity.check(&name, size(), Tolerance::Close, |graph, side| {
                        let mut picture = graph.add_source(card.view(side));
                        let mut coverage = graph.add_source(matte.view(side));
                        if small {
                            picture = small_layer(graph, picture)?;
                            coverage = small_layer(graph, coverage)?;
                        }
                        graph.add_transition(
                            EffectId::from_static(TRACK_MATTE_EFFECT_ID, 1),
                            picture,
                            coverage,
                            EffectParams::new()
                                .with("luma", ParamValue::Bool(luma))
                                .with("inverted", ParamValue::Bool(inverted)),
                            EffectRuntime {
                                progress,
                                ..EffectRuntime::default()
                            },
                        )
                    });
                }
            }
        }
    }
}

#[test]
fn mask_combines_match() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let masks = (0..8_u32)
        .map(|turn| parity.picture(size(), &coverage_picture(size(), turn)))
        .collect::<Vec<_>>();
    // Each mask's (invert, mode), for one to eight masks.
    let cases: [&[(bool, u32)]; 9] = [
        &[(false, 0)],
        &[(true, 0)],
        &[(false, 1)],
        &[(false, 0), (false, 2)],
        &[(false, 2), (true, 1), (false, 0)],
        &[(false, 0), (false, 0), (true, 1), (false, 2)],
        &[(true, 1), (false, 0), (false, 0), (true, 2), (false, 1)],
        &[
            (false, 0),
            (false, 1),
            (false, 0),
            (false, 2),
            (true, 0),
            (false, 1),
        ],
        &[
            (false, 0),
            (false, 0),
            (false, 1),
            (true, 2),
            (false, 0),
            (false, 1),
            (true, 0),
            (false, 2),
        ],
    ];
    for (index, case) in cases.iter().enumerate() {
        for small in [false, true] {
            let name = format!("mask-combine-{index}{}", if small { "-small" } else { "" });
            parity.check(&name, size(), Tolerance::Close, |graph, side| {
                let mut source = graph.add_source(card.view(side));
                if small {
                    source = small_layer(graph, source)?;
                }
                let mut inputs = EffectInputs::new();
                let mut params = EffectParams::new();
                for (mask, (&(invert, mode), picture)) in case.iter().zip(&masks).enumerate() {
                    let names = MASK_COMBINE_NAMES[mask];
                    let mut coverage = graph.add_source(picture.view(side));
                    if small && mask % 2 == 0 {
                        coverage = small_layer(graph, coverage)?;
                    }
                    inputs.insert(names.input, coverage);
                    params.insert(names.invert, ParamValue::Bool(invert));
                    params.insert(names.mode, ParamValue::Enum(mode));
                }
                graph.add_effect_with_inputs(
                    EffectId::from_static(MASK_COMBINE_EFFECT_IDS[case.len() - 1], 1),
                    source,
                    inputs,
                    params,
                    EffectResources::new(),
                    EffectRuntime::default(),
                )
            });
        }
    }
}

#[test]
fn key_mix_matches() {
    let parity = Parity::new();
    let card = parity.picture(size(), &test_card(size(), false));
    let backdrop = parity.picture(size(), &coverage_picture(size(), 3));
    let mask = parity.picture(size(), &coverage_picture(size(), 0));
    for masked in [false, true] {
        for opacity in [1.0, 0.4, 0.0] {
            for small in [false, true] {
                let name = format!(
                    "key-mix-{}-{opacity}{}",
                    if masked { "masked" } else { "unmasked" },
                    if small { "-small" } else { "" }
                );
                parity.check(&name, size(), Tolerance::Close, |graph, side| {
                    let mut picture = graph.add_source(card.view(side));
                    let mut behind = graph.add_source(backdrop.view(side));
                    if small {
                        picture = small_layer(graph, picture)?;
                        behind = small_layer(graph, behind)?;
                    }
                    let mut inputs = EffectInputs::new();
                    inputs.insert(KEY_MIX_BACKDROP, behind);
                    let id = if masked {
                        inputs.insert(KEY_MIX_MASK, graph.add_source(mask.view(side)));
                        KEY_MIX_EFFECT_ID
                    } else {
                        KEY_MIX_UNMASKED_EFFECT_ID
                    };
                    graph.add_effect_with_inputs(
                        EffectId::from_static(id, 1),
                        picture,
                        inputs,
                        EffectParams::new().with(KEY_MIX_OPACITY, float(opacity)),
                        EffectResources::new(),
                        EffectRuntime::default(),
                    )
                });
            }
        }
    }
}

#[test]
fn effect_pictures_do_not_depend_on_the_thread_count() {
    let card = test_card(size(), false);
    let draw = |threads, id: &EffectId, values: &Params| {
        let renderer = crate::CpuRenderer::new(threads);
        let picture = crate::CpuSource::image(std::sync::Arc::new(
            crate::CpuImage::from_premultiplied_rgba8(size(), &card).expect("picture"),
        ));
        let mut graph = RenderGraph::new(size());
        let source = graph.add_source(crate::SourceView::cpu(&picture));
        let source = small_layer(&mut graph, source).expect("layer");
        let output = graph
            .add_effect(id.clone(), source, params(values), EffectRuntime::default())
            .expect("effect");
        graph.set_output(output).expect("output");
        renderer.execute_graph(&graph).expect("draws").read_rgba8()
    };
    for (id, values) in [
        (
            EffectId::from_static(GAUSSIAN_BLUR_ID, 1),
            vec![("radius", float(0.1))],
        ),
        (
            EffectId::from_static(GLOW_ID, 1),
            vec![("threshold", float(0.2))],
        ),
        (effect("color-controls"), vec![("contrast", float(1.3))]),
        (effect("film-grain"), Vec::new()),
    ] {
        let one = draw(1, &id, &values);
        assert_eq!(one, draw(3, &id, &values), "{}", id.as_str());
        assert_eq!(one, draw(8, &id, &values), "{}", id.as_str());
    }
}

/// A source larger than the graph, as a half-size preview reads it: effects sample in uv and
/// cover the whole output.
#[test]
fn effects_on_a_larger_source_match() {
    let parity = Parity::new();
    let large = RenderSize::new(192, 128).expect("size");
    let card = parity.picture(large, &test_card(large, false));
    let cases: [(EffectId, Params, Tolerance); 6] = [
        (
            EffectId::from_static(GAUSSIAN_BLUR_ID, 1),
            vec![("radius", float(0.05))],
            Tolerance::Edges,
        ),
        (
            EffectId::from_static(GAUSSIAN_BLUR_ID, 1),
            vec![("radius", float(0.004))],
            Tolerance::Edges,
        ),
        (
            EffectId::from_static(GLOW_ID, 1),
            Vec::new(),
            Tolerance::Edges,
        ),
        (effect("color-controls"), Vec::new(), Tolerance::Close),
        (effect("mirror"), Vec::new(), Tolerance::Close),
        (effect("vignette"), Vec::new(), Tolerance::Close),
    ];
    for (index, (id, values, tolerance)) in cases.iter().enumerate() {
        let name = format!(
            "larger-source-{}-{index}",
            id.as_str().rsplit('.').next().unwrap_or("effect")
        );
        parity.check(&name, size(), parity.filtered(*tolerance), |graph, side| {
            let source = graph.add_source(card.view(side));
            graph.add_effect(id.clone(), source, params(values), EffectRuntime::default())
        });
    }
}

/// Every built-in effect and internal pass has a CPU kernel; public effects are project effects.
#[test]
fn every_effect_has_a_kernel() {
    use crate::EffectCatalog as _;
    let renderer = crate::CpuRenderer::new(1);
    let unsupported = crate::CpuRenderer::unsupported_builtins();
    let mut ids = crate::builtin_effect_definitions()
        .into_iter()
        .map(|definition| definition.id)
        .collect::<Vec<_>>();
    for id in &ids {
        assert!(
            renderer.project_effect_id(id, 1).is_some(),
            "{id} is not a project effect"
        );
    }
    ids.extend(
        crate::builtins::internal_effect_definitions()
            .into_iter()
            .map(|definition| definition.id),
    );
    for id in ids {
        assert!(
            !unsupported.iter().any(|(missing, _)| *missing == id),
            "{id} has no CPU kernel"
        );
    }
}

pub(super) fn out_of_range_linear_halves(size: RenderSize) -> Vec<u8> {
    let component = |on: bool| half::f16::from_f32(if on { 2.0 } else { -0.5 }).to_bits();
    (0..size.height)
        .flat_map(|y| {
            (0..size.width).flat_map(move |x| {
                let (column, row) = (x / 8, y / 8);
                [
                    component((column + row) % 2 == 0),
                    component(column % 3 == 0),
                    component(row % 3 != 1),
                    half::f16::ONE.to_bits(),
                ]
            })
        })
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn halftone_over<'a>(
    graph: &mut RenderGraph<'a>,
    view: crate::SourceView<'a>,
    mode: u32,
) -> Result<RenderNodeId, GraphError> {
    let input = graph.add_source(view);
    graph.add_effect(
        effect("halftone"),
        input,
        params(&vec![("mode", ParamValue::Enum(mode))]),
        EffectRuntime::default(),
    )
}

#[test]
fn halftone_over_an_out_of_range_linear_frame_draws_finite_pixels() {
    let parity = Parity::new();
    let size = size();
    let halves = out_of_range_linear_halves(size);
    let presentation = crate::SourcePresentation::identity(size);
    let upload = parity
        .gpu
        .write_linear_rgba16f(
            size,
            crate::SourcePlane {
                bytes: &halves,
                stride: size.width * 8,
            },
        )
        .expect("upload");
    let (texture, pending) = parity
        .gpu
        .prepare_linear_presented(upload, size, presentation)
        .expect("presentation")
        .into_parts();
    parity
        .gpu
        .submit_pending_source(&pending.expect("pending work"));
    let source = parity
        .cpu
        .present_linear_rgba16f(std::sync::Arc::new(halves), size, 0, presentation)
        .expect("present");
    for mode in [0, 1] {
        let mut graph = RenderGraph::new(size);
        let output =
            halftone_over(&mut graph, crate::SourceView::cpu(&source), mode).expect("graph builds");
        graph.set_output(output).expect("output");
        let stored = parity
            .cpu
            .execute_graph(&graph)
            .expect("draws")
            .stored_bits();
        assert!(
            stored.iter().flatten().all(|bits| bits & 0x7c00 != 0x7c00),
            "mode {mode}"
        );
        // A dot's size steps with its cell's centre sample, which GPU filtering rounds.
        parity.check(
            &format!("halftone-out-of-range-{mode}"),
            size,
            Tolerance::Steps,
            |graph, side| match side {
                super::cpu_parity::Side::Gpu => {
                    halftone_over(graph, crate::SourceView::from(&texture), mode)
                }
                super::cpu_parity::Side::Cpu => {
                    halftone_over(graph, crate::SourceView::cpu(&source), mode)
                }
            },
        );
    }
}

fn corner_lut(far: f32) -> Lut3dData {
    let mut values = Vec::new();
    for b in [0.0_f32, 1.0] {
        for g in [0.0_f32, 1.0] {
            for r in [0.0_f32, 1.0] {
                values.push([r, g, b]);
            }
        }
    }
    values[1] = [far, 0.0, 0.0];
    Lut3dData {
        edge_length: 2,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
        values,
    }
}

#[test]
fn a_lut_value_past_the_half_float_range_is_refused() {
    let parity = Parity::new();
    for far in [65_520.0, 1.0e6, -1.0e6] {
        let lut = corner_lut(far);
        assert!(
            matches!(
                parity.gpu.register_lut3d("far", &lut),
                Err(crate::RenderError::InvalidEffectResource)
            ),
            "GPU {far}"
        );
        assert!(
            matches!(
                parity.cpu.register_lut3d("far", &lut),
                Err(crate::RenderError::InvalidEffectResource)
            ),
            "CPU {far}"
        );
    }
}

#[test]
fn a_lut_value_at_the_half_float_limit_draws_finite_pixels() {
    let parity = Parity::new();
    let lut = corner_lut(65_504.0);
    parity.gpu.register_lut3d("limit", &lut).expect("GPU LUT");
    parity.cpu.register_lut3d("limit", &lut).expect("CPU LUT");
    let card = parity.picture(size(), &test_card(size(), false));
    let mut graph = RenderGraph::new(size());
    let source = graph.add_source(card.view(super::cpu_parity::Side::Cpu));
    let output = graph
        .add_effect_with_resources(
            EffectId::from_static(LUT_3D_ID, 1),
            source,
            EffectParams::new().with("strength", float(1.0)),
            EffectResources::new().with("lut", "limit"),
            EffectRuntime::default(),
        )
        .expect("graph builds");
    graph.set_output(output).expect("output");
    let stored = parity
        .cpu
        .execute_graph(&graph)
        .expect("CPU draws")
        .stored_bits();
    assert!(
        stored.iter().flatten().all(|bits| bits & 0x7c00 != 0x7c00),
        "a stored half is not finite"
    );
}

#[test]
fn a_wide_knee_adds_no_light_to_black() {
    let parity = Parity::new();
    let size = RenderSize::new(96, 54).expect("size");
    let pixels = |opaque: [u8; 4]| {
        (0..size.width * size.height)
            .flat_map(|index| if index % 96 / 32 == 1 { opaque } else { [0; 4] })
            .collect::<Vec<u8>>()
    };
    let black = parity.picture(size, &pixels([0, 0, 0, 255]));
    let grey = parity.picture(size, &pixels([90, 90, 90, 255]));
    let draw = |picture: &TestPicture, side: Side, id: &str, threshold: f32, knee: f32| {
        let mut graph = RenderGraph::new(size);
        let source = graph.add_source(picture.view(side));
        let node = graph
            .add_effect(
                effect(id),
                source,
                EffectParams::new()
                    .with("threshold", ParamValue::Float(threshold))
                    .with("knee", ParamValue::Float(knee)),
                EffectRuntime::default(),
            )
            .expect("effect");
        graph.set_output(node).expect("output");
        match side {
            Side::Gpu => parity
                .gpu
                .read_rgba8(&parity.gpu.execute_graph(&graph).expect("GPU draws"))
                .expect("readback"),
            Side::Cpu => parity
                .cpu
                .execute_graph(&graph)
                .expect("CPU draws")
                .read_rgba8(),
        }
    };
    for id in ["glow", "glint"] {
        for (threshold, knee) in [(0.6, 0.0), (0.3, 0.6), (0.1, 0.5), (0.0, 0.2), (0.0, 1.0)] {
            for (name, side) in [("GPU", Side::Gpu), ("CPU", Side::Cpu)] {
                let label = format!("{id} on the {name}, threshold {threshold}, knee {knee}");
                let drawn = draw(&black, side, id, threshold, knee);
                assert!(
                    drawn
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|[r, g, b, _]| [r, g, b] == [&0; 3]),
                    "{label}: black is lit"
                );
                if knee >= 2.0 * threshold {
                    let counted = draw(&grey, side, id, threshold, 2.0 * threshold);
                    assert!(draw(&grey, side, id, threshold, knee) == counted, "{label}");
                }
            }
        }
    }
}
