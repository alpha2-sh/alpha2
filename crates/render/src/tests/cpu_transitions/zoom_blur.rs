//! The "Zoom & Blur" group's transitions on the CPU against the GPU.

use super::super::cpu_parity::Side;
use super::{Pair, ParamValue, Tolerance, check};
use crate::RenderSize;

#[test]
fn defocus_blur_matches() {
    check(
        "defocus-blur",
        Tolerance::Edges,
        &[
            &[("blur_size", ParamValue::Float(0.1))],
            &[("blur_size", ParamValue::Float(0.0))],
        ],
    );
}

#[test]
fn dreamy_zoom_matches() {
    check(
        "dreamy-zoom",
        Tolerance::Edges,
        &[
            &[
                ("rotation", ParamValue::Float(-60.0)),
                ("scale", ParamValue::Float(2.5)),
            ],
            &[("scale", ParamValue::Float(0.5))],
        ],
    );
}

#[test]
fn revolve_with_crossed_switches_runs_forward() {
    let pair = Pair::white_to_black(RenderSize::new(96, 64).expect("size"));
    for switches in [[0.8, 0.2], [0.2, 0.8]] {
        let params = [
            ("switch_start", ParamValue::Float(switches[0])),
            ("switch_end", ParamValue::Float(switches[1])),
        ];
        for side in [Side::Gpu, Side::Cpu] {
            let shares = [0.01, 0.5, 0.99].map(|at| pair.blackness(side, "revolve", &params, at));
            assert!(shares[0] < 0.01, "{switches:?}: {shares:?}");
            assert!((0.4..0.6).contains(&shares[1]), "{switches:?}: {shares:?}");
            assert!(shares[2] > 0.99, "{switches:?}: {shares:?}");
        }
    }
}

#[test]
fn revolve_matches() {
    check(
        "revolve",
        Tolerance::Edges,
        &[
            &[
                ("center", ParamValue::Vec2([0.3, 0.6])),
                ("direction", ParamValue::Float(0.7)),
                ("max_rotation", ParamValue::Float(200.0)),
                ("swirl", ParamValue::Float(60.0)),
                ("peak_zoom", ParamValue::Float(0.6)),
                ("barrel", ParamValue::Float(1.2)),
                ("shadow", ParamValue::Float(0.8)),
            ],
            &[
                ("motion_blur", ParamValue::Float(3.0)),
                ("switch_start", ParamValue::Float(0.6)),
                ("switch_end", ParamValue::Float(0.2)),
            ],
            &[
                ("motion_blur", ParamValue::Float(0.0)),
                ("switch_start", ParamValue::Float(0.4)),
                ("switch_end", ParamValue::Float(0.4)),
            ],
        ],
    );
}

#[test]
fn linear_blur_matches() {
    check(
        "linear-blur",
        Tolerance::Edges,
        &[&[("intensity", ParamValue::Float(0.6))]],
    );
}

fn mean_difference(a: &[u8], b: &[u8]) -> f64 {
    let sum: u64 = a
        .iter()
        .zip(b)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let mean = sum as f64 / a.len() as f64;
    mean
}

#[test]
fn mosaic_tiles_start_on_the_upright_outgoing_picture() {
    let size = RenderSize::new(320, 180).expect("size");
    let ramps = |blue| {
        let pixels = (0..size.height).flat_map(|y| (0..size.width).map(move |x| (x, y)));
        pixels
            .flat_map(|(x, y)| {
                let share = |at: u32, side: u32| u8::try_from(at * 255 / side).expect("a byte");
                [share(x, size.width), share(y, size.height), blue, 255]
            })
            .collect::<Vec<_>>()
    };
    let (from, to) = (ramps(20), ramps(220));
    let pair = Pair::of(size, &from, &to);
    for side in [Side::Gpu, Side::Cpu] {
        let drawn = |progress| pair.drawn(side, "mosaic-tiles", &[], progress);
        assert_eq!(mean_difference(&drawn(0.0), &from), 0.0);
        let start = mean_difference(&drawn(0.002), &from);
        assert!(start < 7.0, "the start differs by {start}");
        let end = mean_difference(&drawn(0.998), &to);
        assert!(end < 7.0, "the end differs by {end}");
    }
}

#[test]
fn mosaic_tiles_that_end_where_they_start_turn_into_the_incoming_picture() {
    let size = RenderSize::new(320, 180).expect("size");
    let fill = |color: [u8; 4]| color.repeat(size.width as usize * size.height as usize);
    let (from, to) = (fill([200, 40, 60, 255]), fill([30, 160, 210, 255]));
    let pair = Pair::of(size, &from, &to);
    let params = [
        ("end_x", ParamValue::Float(0.0)),
        ("end_y", ParamValue::Float(0.0)),
    ];
    let middle = (size.width * (size.height / 2) + size.width / 2) as usize * 4;
    for side in [Side::Gpu, Side::Cpu] {
        let center = |progress| {
            let pixels = pair.drawn(side, "mosaic-tiles", &params, progress);
            <[u8; 4]>::try_from(&pixels[middle..middle + 4]).expect("a pixel")
        };
        assert_eq!(center(0.1), from[..4]);
        assert_eq!(center(0.9), to[..4]);
        #[allow(clippy::cast_precision_loss)]
        let frames = (0..=60).map(|frame| center(frame as f32 / 60.0));
        let frames = frames.collect::<Vec<_>>();
        for pair in frames.windows(2) {
            let step = mean_difference(&pair[0], &pair[1]);
            assert!(step < 30.0, "{pair:?}");
        }
    }
}

#[test]
fn mosaic_tiles_matches() {
    check(
        "mosaic-tiles",
        Tolerance::Edges,
        &[
            &[
                ("end_x", ParamValue::Float(-3.0)),
                ("end_y", ParamValue::Float(4.0)),
            ],
            &[
                ("end_x", ParamValue::Float(0.0)),
                ("end_y", ParamValue::Float(0.0)),
            ],
        ],
    );
}

#[test]
fn rotate_scale_fade_matches() {
    check(
        "rotate-scale-fade",
        Tolerance::Edges,
        &[
            &[
                ("center", ParamValue::Vec2([0.3, 0.7])),
                ("rotations", ParamValue::Float(-2.5)),
                ("scale", ParamValue::Float(3.0)),
                ("back_color", ParamValue::Color([0.8, 0.2, 0.1, 0.5])),
            ],
            &[("scale", ParamValue::Float(0.4))],
        ],
    );
}

#[test]
fn rotate_scale_vanish_matches() {
    check(
        "rotate-scale-vanish",
        Tolerance::Edges,
        &[
            &[
                ("fade_in_second", ParamValue::Bool(false)),
                ("reverse_rotation", ParamValue::Bool(true)),
            ],
            &[
                ("reverse_effect", ParamValue::Bool(true)),
                ("back_color", ParamValue::Color([0.2, 0.6, 0.9, 0.75])),
            ],
        ],
    );
}

#[test]
fn scale_in_matches() {
    check("scale-in", Tolerance::Edges, &[]);
}

#[test]
fn simple_zoom_out_matches() {
    check(
        "simple-zoom-out",
        Tolerance::Edges,
        &[
            &[("zoom_quickness", ParamValue::Float(0.4))],
            &[
                ("zoom_quickness", ParamValue::Float(0.6)),
                ("fade", ParamValue::Bool(false)),
            ],
        ],
    );
}

#[test]
fn zoom_in_circles_matches() {
    check("zoom-in-circles", Tolerance::Edges, &[]);
}

#[test]
fn zoom_in_out_matches() {
    check("zoom-in-out", Tolerance::Edges, &[]);
}

#[test]
fn zoom_blur_matches() {
    check(
        "zoom-blur",
        Tolerance::Edges,
        &[
            &[
                ("center", ParamValue::Vec2([0.2, 0.7])),
                ("strength", ParamValue::Float(1.0)),
            ],
            &[("strength", ParamValue::Float(0.0))],
        ],
    );
}

#[test]
fn whip_pan_matches() {
    check(
        "whip-pan",
        Tolerance::Edges,
        &[
            &[
                ("direction", ParamValue::Enum(1)),
                ("blur", ParamValue::Float(1.0)),
            ],
            &[("direction", ParamValue::Enum(2))],
            &[
                ("direction", ParamValue::Enum(3)),
                ("blur", ParamValue::Float(0.0)),
            ],
        ],
    );
}
