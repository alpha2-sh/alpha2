//! The "Classic" group's transitions on the CPU against the GPU.

use super::super::cpu_parity::{Parity, Side};
use super::{Tolerance, check};
use crate::{EffectId, EffectParams, EffectRuntime, ParamValue, RenderGraph, RenderSize};

#[test]
fn bounce_matches() {
    check(
        "bounce",
        Tolerance::Edges,
        &[
            &[
                ("shadow_color", ParamValue::Color([0.2, 0.1, 0.6, 0.9])),
                ("shadow_height", ParamValue::Float(0.2)),
            ],
            &[("bounces", ParamValue::Float(1.5))],
        ],
    );
}

#[test]
fn directional_scaled_matches() {
    check(
        "directional-scaled",
        Tolerance::Edges,
        &[
            &[
                ("direction", ParamValue::Vec2([1.0, 0.0])),
                ("scale", ParamValue::Float(0.4)),
            ],
            &[
                ("direction", ParamValue::Vec2([-0.4, 0.7])),
                ("scale", ParamValue::Float(1.6)),
            ],
            &[("direction", ParamValue::Vec2([0.0, 0.0]))],
        ],
    );
}

#[test]
fn slides_matches() {
    check(
        "slides",
        Tolerance::Edges,
        &[
            &[
                ("origin", ParamValue::Enum(5)),
                ("slide_in", ParamValue::Bool(true)),
            ],
            &[("origin", ParamValue::Enum(8))],
            &[
                ("origin", ParamValue::Enum(3)),
                ("slide_in", ParamValue::Bool(true)),
            ],
        ],
    );
}

#[test]
fn slides_in_at_a_subnormal_progress_draws_as_at_zero() {
    let size = RenderSize::new(16, 16).expect("size");
    let stored = |progress: f32| {
        super::stored_on_cpu(size, |graph, from, to| {
            super::transition_node(
                graph,
                "slides",
                (from, to),
                &[("slide_in", ParamValue::Bool(true))],
                progress,
            )
        })
    };
    assert_eq!(stored(1.0e-42), stored(0.0));
}

#[test]
fn fold_matches() {
    check("fold", Tolerance::Edges, &[]);
}

#[test]
fn directional_easing_matches() {
    check(
        "directional-easing",
        Tolerance::Edges,
        &[
            &[("direction", ParamValue::Vec2([1.0, 0.0]))],
            &[("direction", ParamValue::Vec2([-0.4, 0.7]))],
            &[("direction", ParamValue::Vec2([0.0, 0.0]))],
        ],
    );
}

#[test]
fn hsv_fade_matches() {
    check("hsv-fade", Tolerance::Edges, &[]);
}

#[test]
fn left_right_matches() {
    check(
        "left-right",
        Tolerance::Edges,
        &[&[("back_color", ParamValue::Color([0.9, 0.3, 0.2, 0.5]))]],
    );
}

#[test]
fn top_bottom_matches() {
    check(
        "top-bottom",
        Tolerance::Edges,
        &[&[("back_color", ParamValue::Color([0.1, 0.8, 0.4, 0.0]))]],
    );
}

#[test]
fn multiply_blend_matches() {
    check("multiply-blend", Tolerance::Close, &[]);
}

#[test]
fn rolls_matches() {
    check(
        "rolls",
        Tolerance::Edges,
        &[
            &[
                ("corner", ParamValue::Enum(1)),
                ("rot_down", ParamValue::Bool(true)),
            ],
            &[("corner", ParamValue::Enum(2))],
            &[
                ("corner", ParamValue::Enum(3)),
                ("rot_down", ParamValue::Bool(true)),
            ],
        ],
    );
}

fn check_split_slide(name: &str) {
    check(
        name,
        Tolerance::Edges,
        &[&[("reversed", ParamValue::Bool(true))]],
    );
}

#[test]
fn split_slide_in_horizontal_matches() {
    check_split_slide("split-slide-in-horizontal");
}

#[test]
fn split_slide_in_vertical_matches() {
    check_split_slide("split-slide-in-vertical");
}

#[test]
fn split_slide_out_horizontal_matches() {
    check_split_slide("split-slide-out-horizontal");
}

#[test]
fn split_slide_out_vertical_matches() {
    check_split_slide("split-slide-out-vertical");
}

#[test]
fn split_slide_in_out_horizontal_matches() {
    check_split_slide("split-slide-in-out-horizontal");
}

#[test]
fn split_slide_in_out_vertical_matches() {
    check_split_slide("split-slide-in-out-vertical");
}

#[test]
fn rotate_matches() {
    check("rotate", Tolerance::Edges, &[]);
}

#[test]
fn x_axis_translation_matches() {
    check("x-axis-translation", Tolerance::Edges, &[]);
}

#[test]
fn cover_matches() {
    check(
        "cover",
        Tolerance::Edges,
        &[
            &[("direction", ParamValue::Enum(1))],
            &[("direction", ParamValue::Enum(2))],
            &[("direction", ParamValue::Enum(3))],
        ],
    );
}

#[test]
fn uncover_matches() {
    check(
        "uncover",
        Tolerance::Edges,
        &[
            &[("direction", ParamValue::Enum(1))],
            &[("direction", ParamValue::Enum(2))],
            &[("direction", ParamValue::Enum(3))],
        ],
    );
}

fn edge_card(size: RenderSize) -> Vec<u8> {
    (0..size.height)
        .flat_map(|_| 0..size.width)
        .flat_map(|x| {
            let level = if x == 0 {
                0
            } else if x == size.width - 1 {
                255
            } else {
                128
            };
            [level, level, level, 255]
        })
        .collect()
}

#[test]
fn directional_never_draws_the_opposite_frame_edge_into_an_edge_column() {
    let parity = Parity::new();
    for width in (40..=200).step_by(3) {
        let size = RenderSize::new(width, 16).expect("size");
        let card = parity.picture(size, &edge_card(size));
        for side in [Side::Gpu, Side::Cpu] {
            let mut graph = RenderGraph::new(size);
            let from = graph.add_source(card.view(side));
            let to = graph.add_source(card.view(side));
            let output = graph
                .add_transition(
                    EffectId::new("alpha2.transition.directional".into(), 1),
                    from,
                    to,
                    EffectParams::new(),
                    EffectRuntime {
                        progress: 1.0 / 3.0,
                        ratio: 2.5,
                        ..Default::default()
                    },
                )
                .expect("transition");
            graph.set_output(output).expect("output");
            let pixels = match side {
                Side::Gpu => {
                    let texture = parity.gpu.execute_graph(&graph).expect("GPU draws");
                    parity.gpu.read_rgba8(&texture).expect("readback")
                }
                Side::Cpu => parity
                    .cpu
                    .execute_graph(&graph)
                    .expect("CPU draws")
                    .read_rgba8(),
            };
            let red = |x: u32, y: u32| pixels[((y * width + x) * 4) as usize];
            let seam = 16 / 3;
            for y in (0..16).filter(|y| !(seam - 1..=seam + 1).contains(y)) {
                assert!(
                    red(0, y) < 64 && red(width - 1, y) > 192,
                    "width {width} row {y}: the edge columns drew {} and {}",
                    red(0, y),
                    red(width - 1, y)
                );
            }
        }
    }
}
