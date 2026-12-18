//! The "Wipes" group's transitions on the CPU against the GPU.

use super::{ParamValue, Tolerance, check, check_progress};
use crate::RenderSize;

#[test]
fn horizontal_open_matches() {
    check("horizontal-open", Tolerance::Edges, &[]);
}

#[test]
fn horizontal_close_matches() {
    check("horizontal-close", Tolerance::Edges, &[]);
}

#[test]
fn vertical_open_matches() {
    check("vertical-open", Tolerance::Edges, &[]);
}

#[test]
fn vertical_close_matches() {
    check("vertical-close", Tolerance::Edges, &[]);
}

#[test]
fn screen_melt_matches() {
    check(
        "screen-melt",
        Tolerance::Edges,
        &[
            &[
                ("bars", ParamValue::Float(12.0)),
                ("amplitude", ParamValue::Float(4.0)),
                ("noise", ParamValue::Float(0.6)),
            ],
            &[
                ("bars", ParamValue::Float(50.0)),
                ("frequency", ParamValue::Float(2.0)),
                ("drip_scale", ParamValue::Float(0.0)),
            ],
        ],
    );
}

#[test]
fn squares_wire_matches() {
    check(
        "squares-wire",
        Tolerance::Edges,
        &[
            &[
                ("squares", ParamValue::Vec2([6.0, 4.0])),
                ("smoothness", ParamValue::Float(0.5)),
            ],
            &[
                ("direction", ParamValue::Vec2([-0.3, 1.0])),
                ("smoothness", ParamValue::Float(0.0)),
            ],
            &[("direction", ParamValue::Vec2([0.0, 0.0]))],
        ],
    );
}

#[test]
fn static_wipe_matches() {
    check(
        "static-wipe",
        Tolerance::Edges,
        &[
            &[("up_to_down", ParamValue::Bool(false))],
            &[("max_static_span", ParamValue::Float(0.1))],
            &[("max_static_span", ParamValue::Float(0.0))],
        ],
    );
}

#[test]
fn zoom_left_wipe_matches() {
    check(
        "zoom-left-wipe",
        Tolerance::Edges,
        &[
            &[("zoom_quickness", ParamValue::Float(0.2))],
            &[("zoom_quickness", ParamValue::Float(0.01))],
        ],
    );
}

#[test]
fn zoom_right_wipe_matches() {
    check(
        "zoom-right-wipe",
        Tolerance::Edges,
        &[
            &[("zoom_quickness", ParamValue::Float(0.2))],
            &[("zoom_quickness", ParamValue::Float(0.01))],
        ],
    );
}

#[test]
fn gradient_wipe_matches() {
    check(
        "gradient-wipe",
        Tolerance::Edges,
        &[
            &[
                ("pattern", ParamValue::Enum(1)),
                ("center", ParamValue::Vec2([0.3, 0.6])),
                ("softness", ParamValue::Float(0.0)),
            ],
            &[
                // Not 45 degrees: at 96 x 64 that seam runs through pixel centres.
                ("pattern", ParamValue::Enum(2)),
                ("angle", ParamValue::Float(40.0)),
                ("softness", ParamValue::Float(0.3)),
            ],
            &[
                ("pattern", ParamValue::Enum(3)),
                ("reversed", ParamValue::Bool(true)),
            ],
            &[
                ("pattern", ParamValue::Enum(4)),
                ("noise_scale", ParamValue::Float(0.2)),
                ("seed", ParamValue::Float(7.0)),
            ],
            &[
                ("angle", ParamValue::Float(120.0)),
                ("softness", ParamValue::Float(0.0)),
            ],
        ],
    );
}

#[test]
fn heart_at_a_tiny_progress_draws_finite_pixels() {
    let size = RenderSize::new(64, 64).expect("size");
    for progress in [1.0e-7_f32, 1.0e-8] {
        let (non_finite, composited) = super::drawn_on_cpu(size, |graph, from, to| {
            super::transition_node(graph, "heart", (from, to), &[], progress)
        });
        assert!(
            non_finite == 0 && composited.is_ok(),
            "progress {progress}: {non_finite} of {} stored halves not finite; composited {composited:?}",
            64 * 64 * 4
        );
    }
}

#[test]
fn barn_doors_opening_at_a_tiny_progress_draw_finite_pixels_on_an_odd_canvas() {
    let size = RenderSize::new(15, 15).expect("size");
    let progresses = [1.0e-8, f32::MIN_POSITIVE];
    for name in ["horizontal-open", "vertical-open"] {
        for progress in progresses {
            let (non_finite, composited) = super::drawn_on_cpu(size, |graph, from, to| {
                super::transition_node(graph, name, (from, to), &[], progress)
            });
            assert!(
                non_finite == 0 && composited.is_ok(),
                "{name} at {progress}: {non_finite} stored halves not finite; composited {composited:?}"
            );
        }
        check_progress(size, name, Tolerance::Edges, &[], &progresses);
    }
}
