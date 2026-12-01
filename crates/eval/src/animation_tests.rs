use super::*;
use alpha2_model::{CubicBezier, Interpolation};

const NONE: SampleContext<'static> = SampleContext::NONE;

fn keys<T: Clone>(points: &[(i64, T, Interpolation)]) -> Vec<Keyframe<T>> {
    points
        .iter()
        .map(|(time, value, interpolation)| Keyframe {
            time: MediaTime(*time),
            value: value.clone(),
            interpolation: interpolation.clone(),
        })
        .collect()
}

fn keyed<T: Clone>(points: &[(i64, T, Interpolation)]) -> Animated<T> {
    Animated::keyed(keys(points))
}

fn value_curve(curve: ValueBezier) -> Interpolation {
    Interpolation::ValueBezier(curve)
}

fn scalar(animation: &Animated<f32>, time: i64) -> f32 {
    sample_scalar(animation, MediaTime(time), &NONE)
}

fn de_casteljau(points: [f64; 4], u: f64) -> f64 {
    let lerp = |a: f64, b: f64| a + (b - a) * u;
    let first = [
        lerp(points[0], points[1]),
        lerp(points[1], points[2]),
        lerp(points[2], points[3]),
    ];
    lerp(lerp(first[0], first[1]), lerp(first[1], first[2]))
}

#[test]
fn a_value_curve_moves_between_two_equal_keys() {
    let curved = keyed(&[
        (0, 1.0, value_curve(ValueBezier::unweighted(0.6, 0.6))),
        (1_000, 1.0, Interpolation::Hold),
    ]);
    assert!((scalar(&curved, 500) - (1.0 + 0.75 * 0.6)).abs() < 1e-6);
    assert!(scalar(&curved, 250) > 1.0 && scalar(&curved, 750) > 1.0);

    let eased = keyed(&[
        (
            0,
            1.0,
            Interpolation::CubicBezier(CubicBezier::new(0.3, -0.5, 0.7, 1.5)),
        ),
        (1_000, 1.0, Interpolation::Hold),
    ]);
    for time in (0..=1_000).step_by(50) {
        assert_eq!(scalar(&eased, time).to_bits(), 1.0_f32.to_bits());
    }
}

#[test]
fn an_unweighted_value_curve_is_the_hermite_cubic() {
    let (from, to, leave, arrive) = (-3.5_f32, 2.25_f32, 1.75_f32, -0.5_f32);
    let curve = ValueBezier::unweighted(leave, arrive);
    let (start_slope, end_slope) = (3.0 * f64::from(leave), -3.0 * f64::from(arrive));
    let animation = keyed(&[
        (0, from, value_curve(curve)),
        (256, to, Interpolation::Hold),
    ]);
    for step in 0..=256_i32 {
        let t = f64::from(step) / 256.0;
        let (square, cube) = (t * t, t * t * t);
        let hermite = (2.0 * cube - 3.0 * square + 1.0) * f64::from(from)
            + (cube - 2.0 * square + t) * start_slope
            + (-2.0 * cube + 3.0 * square) * f64::from(to)
            + (cube - square) * end_slope;
        assert!((curve.value(from, to, t) - hermite).abs() < 1e-12, "{t}");
        assert!(
            (f64::from(scalar(&animation, i64::from(step))) - hermite).abs() < 1e-6,
            "{t}"
        );
    }
}

#[test]
fn a_weighted_value_curve_is_the_bezier_through_its_control_points() {
    let curves = [
        ValueBezier::weighted(0.4, 0.25, 0.8, -0.1),
        ValueBezier::weighted(0.25, -2.0, 0.25, 3.0),
        ValueBezier::weighted(1.136, 2.0, 0.909, -1.0),
        ValueBezier::weighted(1.0 / 3.0, 0.5, 2.0 / 3.0, 0.5),
    ];
    for curve in curves {
        let (x1, x2) = curve.weights().expect("weighted");
        for (from, to) in [(0.0_f32, 1.0_f32), (1.0, 1.0), (-3.5, 2.25)] {
            let values = [
                f64::from(from),
                f64::from(from) + f64::from(curve.leave),
                f64::from(to) + f64::from(curve.arrive),
                f64::from(to),
            ];
            for step in 1..256 {
                let u = f64::from(step) / 256.0;
                let progress = de_casteljau([0.0, f64::from(x1), f64::from(x2), 1.0], u);
                let expected = de_casteljau(values, u);
                let value = curve.value(from, to, progress);
                assert!(
                    (value - expected).abs() < 1e-9,
                    "{curve:?} {from}..{to} at {u}: {value} {expected}"
                );
            }
        }
    }
}

#[test]
fn a_timing_curve_and_its_value_curve_sample_alike() {
    let curves = [
        CubicBezier::new(0.42, 0.0, 1.0, 1.0),
        CubicBezier::new(0.25, 0.1, 0.25, 1.0),
        CubicBezier::new(0.0, 0.0, 0.0, 1.0),
        CubicBezier::new(0.001, 0.0, 0.0, 1.0),
        CubicBezier::new(0.95, 0.0, 1.0, 1.0),
        CubicBezier::new(0.68, -0.6, 0.32, 1.6),
        CubicBezier::new(1.0, 1.0, 0.0, 0.0),
    ];
    let (from, to) = (0.25_f32, 1.5_f32);
    let change = to - from;
    for curve in curves {
        let timing = keyed(&[
            (0, from, Interpolation::CubicBezier(curve)),
            (1_000, to, Interpolation::Hold),
        ]);
        let value = keyed(&[
            (
                0,
                from,
                value_curve(ValueBezier::weighted(
                    curve.x1,
                    curve.y1 * change,
                    curve.x2,
                    (curve.y2 - 1.0) * change,
                )),
            ),
            (1_000, to, Interpolation::Hold),
        ]);
        for time in 0..=1_000 {
            let (timed, valued) = (scalar(&timing, time), scalar(&value, time));
            assert!(
                (timed - valued).abs() < 1e-6,
                "{curve:?} at {time}: {timed} {valued}"
            );
        }
    }
}

#[test]
fn the_ends_of_a_value_curve_are_the_keys_exactly() {
    let animation = keyed(&[
        (
            100,
            0.1,
            value_curve(ValueBezier::weighted(0.0, 5.0, 1.0, -7.0)),
        ),
        (200, 0.7, value_curve(ValueBezier::unweighted(3.0, 3.0))),
        (300, -0.3, Interpolation::Hold),
    ]);
    for (time, value) in [
        (0, 0.1_f32),
        (100, 0.1),
        (200, 0.7),
        (300, -0.3),
        (900, -0.3),
    ] {
        assert_eq!(
            scalar(&animation, time).to_bits(),
            value.to_bits(),
            "{time}"
        );
    }
    assert!(scalar(&animation, 101) > 0.1);
    assert!(scalar(&animation, 201) > 0.7);
}

#[test]
fn a_value_curve_overshoots_and_only_a_bounded_property_clamps_it() {
    let over = value_curve(ValueBezier::unweighted(2.0, 2.0));
    let under = value_curve(ValueBezier::unweighted(-2.0, -2.0));
    let visual = |curve: Interpolation| VisualProperties {
        rotation_degrees: keyed(&[(0, 0.5, curve.clone()), (100, 1.0, Interpolation::Hold)]),
        opacity: keyed(&[(0, 0.5, curve), (100, 1.0, Interpolation::Hold)]),
        ..VisualProperties::default()
    };
    let above = sample_visual(&visual(over), MediaTime(50), 1.0, &NONE);
    assert!((above.rotation_degrees - (0.75 + 0.75 * 2.0)).abs() < 1e-6);
    assert_eq!(above.opacity.to_bits(), 1.0_f32.to_bits());
    let below = sample_visual(&visual(under), MediaTime(50), 1.0, &NONE);
    assert!((below.rotation_degrees - (0.75 - 0.75 * 2.0)).abs() < 1e-6);
    assert_eq!(below.opacity.to_bits(), 0.0_f32.to_bits());
}

#[test]
fn a_float_effect_parameter_follows_its_value_curve() {
    let curve = ValueBezier::weighted(0.4, 0.5, 0.8, 0.25);
    let animation = keyed(&[
        (0, EffectValue::Float(0.25), value_curve(curve)),
        (1_000, EffectValue::Float(0.25), Interpolation::Hold),
    ]);
    let number = keyed(&[
        (0, 0.25, value_curve(curve)),
        (1_000, 0.25, Interpolation::Hold),
    ]);
    for time in [1, 250, 500, 999] {
        let sampled = sample_effect_param(&animation, MediaTime(time), &NONE);
        assert_eq!(
            sampled,
            EffectParamValue {
                value: EffectValue::Float(scalar(&number, time)),
                interpolated: true,
            },
            "{time}"
        );
        assert!(scalar(&number, time) > 0.25);
    }
    for time in [0, 1_000, 2_000] {
        assert_eq!(
            sample_effect_param(&animation, MediaTime(time), &NONE),
            EffectParamValue {
                value: EffectValue::Float(0.25),
                interpolated: false,
            }
        );
    }
}

#[test]
fn a_value_curve_where_no_number_is_reads_as_a_straight_line() {
    let curve = value_curve(ValueBezier::unweighted(5.0, 5.0));
    let vector = keyed(&[
        (0, Vec2::new(0.0, 2.0), curve.clone()),
        (100, Vec2::new(1.0, 4.0), Interpolation::Hold),
    ]);
    assert_eq!(
        sample_vec2(&vector, MediaTime(25), &NONE),
        Vec2::new(0.25, 2.5)
    );
    let colors = keyed(&[
        (0, EffectValue::Vec2([0.0, 2.0]), curve),
        (100, EffectValue::Vec2([1.0, 4.0]), Interpolation::Hold),
    ]);
    assert_eq!(
        sample_effect_param(&colors, MediaTime(25), &NONE).value,
        EffectValue::Vec2([0.25, 2.5])
    );
    let position = AnimatedPoint::from(vector);
    assert_eq!(
        sample_point(&position, MediaTime(25), 1.0, &NONE),
        Vec2::new(0.25, 2.5)
    );
}
