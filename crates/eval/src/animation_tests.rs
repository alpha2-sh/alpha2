use super::*;
use alpha2_model::{CubicBezier, Interpolation, PointKeyframe, ValueBezier};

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

use crate::keyed::{Placed, placed};
use alpha2_model::Extrapolation;

const EXTRAPOLATIONS: [Extrapolation; 5] = [
    Extrapolation::Hold,
    Extrapolation::Linear,
    Extrapolation::Repeat,
    Extrapolation::RepeatOffset,
    Extrapolation::PingPong,
];

fn extrapolated<T: Clone>(
    points: &[(i64, T, Interpolation)],
    before: Extrapolation,
    after: Extrapolation,
) -> Animated<T> {
    Animated::Keyframes {
        keyframes: keys(points),
        before,
        after,
    }
}

const FIRST: i64 = 1_000;
const PERIOD: i64 = 600;
const LAST: i64 = FIRST + PERIOD;

fn mixed_curve() -> Vec<(i64, f32, Interpolation)> {
    vec![
        (FIRST, 0.25, Interpolation::Linear),
        (
            FIRST + 100,
            1.5,
            Interpolation::CubicBezier(CubicBezier::new(0.25, 0.1, 0.25, 1.0)),
        ),
        (
            FIRST + 250,
            -0.75,
            value_curve(ValueBezier::weighted(0.4, 0.5, 0.8, 0.25)),
        ),
        (FIRST + 400, 2.0, Interpolation::Hold),
        (
            FIRST + 450,
            0.5,
            value_curve(ValueBezier::unweighted(-1.0, 2.0)),
        ),
        (LAST, 3.0, Interpolation::Hold),
    ]
}

struct Seeded(u64);

impl Seeded {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 16
    }

    fn time(&mut self, low: i64, high: i64) -> i64 {
        let span = u64::try_from(high - low).expect("an ascending range");
        low + i64::try_from(self.next() % span).expect("inside the range")
    }
}

#[test]
fn a_repeating_value_has_its_keyed_range_as_period() {
    let animation = extrapolated(&mixed_curve(), Extrapolation::Repeat, Extrapolation::Repeat);
    let mut seeded = Seeded(7);
    for _ in 0..10_000 {
        let time = seeded.time(FIRST - 50 * PERIOD, FIRST + 50 * PERIOD);
        assert_eq!(
            scalar(&animation, time).to_bits(),
            scalar(&animation, time + PERIOD).to_bits(),
            "{time}"
        );
    }
    assert_eq!(
        scalar(&animation, LAST).to_bits(),
        scalar(&animation, FIRST).to_bits()
    );
    assert_eq!(scalar(&animation, LAST).to_bits(), 0.25_f32.to_bits());
}

#[test]
fn repeat_before_the_first_key_mirrors_repeat_after_the_last() {
    let held = keyed(&mixed_curve());
    let before = extrapolated(&mixed_curve(), Extrapolation::Repeat, Extrapolation::Hold);
    let after = extrapolated(&mixed_curve(), Extrapolation::Hold, Extrapolation::Repeat);
    for distance in 1..=3 * PERIOD {
        let back = PERIOD - 1 - (distance - 1) % PERIOD;
        assert_eq!(
            scalar(&before, FIRST - distance).to_bits(),
            scalar(&held, FIRST + back).to_bits(),
            "{distance} before"
        );
        assert_eq!(
            scalar(&after, LAST + distance).to_bits(),
            scalar(&held, FIRST + distance % PERIOD).to_bits(),
            "{distance} after"
        );
    }
    assert_eq!(scalar(&before, LAST + 5).to_bits(), 3.0_f32.to_bits());
    assert_eq!(scalar(&before, LAST).to_bits(), 3.0_f32.to_bits());
    assert_eq!(scalar(&after, FIRST - 5).to_bits(), 0.25_f32.to_bits());
}

#[test]
fn ping_pong_is_continuous_and_has_twice_the_period() {
    let held = keyed(&mixed_curve());
    let animation = extrapolated(
        &mixed_curve(),
        Extrapolation::PingPong,
        Extrapolation::PingPong,
    );
    for distance in 0..=PERIOD {
        let inside = scalar(&held, LAST - distance).to_bits();
        assert_eq!(scalar(&animation, LAST + distance).to_bits(), inside);
        assert_eq!(
            scalar(&animation, FIRST - PERIOD + distance).to_bits(),
            inside
        );
    }
    let mut seeded = Seeded(11);
    for _ in 0..2_000 {
        let time = seeded.time(FIRST - 20 * PERIOD, FIRST + 20 * PERIOD);
        assert_eq!(
            scalar(&animation, time).to_bits(),
            scalar(&animation, time + 2 * PERIOD).to_bits(),
            "{time}"
        );
    }
    assert_eq!(scalar(&animation, LAST).to_bits(), 3.0_f32.to_bits());
    assert_eq!(scalar(&animation, FIRST).to_bits(), 0.25_f32.to_bits());
}

#[test]
fn repeat_offset_continues_where_the_last_pass_ended() {
    let turn = [
        (FIRST, 0.0, Interpolation::Linear),
        (LAST, 360.0, Interpolation::Hold),
    ];
    let animation = extrapolated(
        &turn,
        Extrapolation::RepeatOffset,
        Extrapolation::RepeatOffset,
    );
    for pass in -4..=4_i16 {
        let start = FIRST + i64::from(pass) * PERIOD;
        assert_eq!(scalar(&animation, start), 360.0 * f32::from(pass));
        assert_eq!(
            scalar(&animation, start + PERIOD / 2),
            360.0 * f32::from(pass) + 180.0
        );
        #[expect(clippy::cast_possible_truncation, reason = "a few turns")]
        let before_the_wrap = (360.0 * 599.0 / 600.0 + 360.0 * f64::from(pass)) as f32;
        assert_eq!(scalar(&animation, start + PERIOD - 1), before_the_wrap);
    }
    let uneven = extrapolated(
        &mixed_curve(),
        Extrapolation::RepeatOffset,
        Extrapolation::RepeatOffset,
    );
    let held = keyed(&mixed_curve());
    for pass in [-3_i16, -1, 1, 2] {
        for offset in [0, 1, 99, 250, 451, PERIOD - 1] {
            let wide = f64::from(scalar(&held, FIRST + offset))
                + f64::from(pass) * (f64::from(3.0_f32) - f64::from(0.25_f32));
            #[expect(clippy::cast_possible_truncation, reason = "a small value")]
            let expected = wide as f32;
            let time = FIRST + i64::from(pass) * PERIOD + offset;
            assert!(
                (scalar(&uneven, time) - expected).abs() <= f32::EPSILON * 16.0,
                "pass {pass} offset {offset}"
            );
        }
    }
}

#[test]
fn linear_extrapolation_continues_at_the_end_slope() {
    let ends = |first: Interpolation, last: Interpolation| {
        extrapolated(
            &[
                (FIRST, 1.0, first),
                (FIRST + 100, 3.0, Interpolation::Linear),
                (FIRST + 300, 2.0, last),
                (FIRST + 400, 6.0, Interpolation::Hold),
            ],
            Extrapolation::Linear,
            Extrapolation::Linear,
        )
    };
    let near = |value: f32, expected: f32| (value - expected).abs() < 1e-5;

    let straight = ends(Interpolation::Linear, Interpolation::Linear);
    assert!(near(scalar(&straight, FIRST - 50), 0.0));
    assert!(near(scalar(&straight, FIRST + 450), 8.0));

    let eased = Interpolation::CubicBezier(CubicBezier::new(0.25, 0.5, 0.5, 0.75));
    let curved = ends(eased.clone(), eased);
    assert!(near(scalar(&curved, FIRST - 50), 1.0 - 2.0 * 2.0 * 0.5));
    assert!(near(scalar(&curved, FIRST + 450), 6.0 + 4.0 * 0.5 * 0.5));

    let vertical = Interpolation::CubicBezier(CubicBezier::new(0.0, 0.5, 1.0, 0.25));
    let steep = ends(vertical.clone(), vertical);
    assert!(near(scalar(&steep, FIRST - 50), 1.0 - 2.0 * 0.25 * 0.5));
    assert!(near(scalar(&steep, FIRST + 450), 6.0 + 4.0 * 0.5 * 0.5));

    let both = Interpolation::CubicBezier(CubicBezier::new(0.0, 0.5, 0.0, 0.25));
    let chord = ends(
        both,
        Interpolation::CubicBezier(CubicBezier::new(1.0, 0.5, 1.0, 0.25)),
    );
    assert!(near(scalar(&chord, FIRST - 50), 0.0));
    assert!(near(scalar(&chord, FIRST + 450), 8.0));

    let held = ends(Interpolation::Hold, Interpolation::Hold);
    assert_eq!(scalar(&held, FIRST - 50).to_bits(), 1.0_f32.to_bits());
    assert_eq!(scalar(&held, FIRST + 450).to_bits(), 6.0_f32.to_bits());

    let weighted = value_curve(ValueBezier::weighted(0.25, 1.5, 0.5, -3.0));
    let valued = ends(weighted.clone(), weighted);
    assert!(near(scalar(&valued, FIRST - 50), 1.0 - (1.5 / 0.25) * 0.5));
    assert!(near(scalar(&valued, FIRST + 450), 6.0 + (3.0 / 0.5) * 0.5));

    let hermite = value_curve(ValueBezier::unweighted(1.5, -3.0));
    let thirds = ends(hermite.clone(), hermite);
    assert!(near(scalar(&thirds, FIRST - 50), 1.0 - 4.5 * 0.5));
    assert!(near(scalar(&thirds, FIRST + 450), 6.0 + 9.0 * 0.5));

    let upright = value_curve(ValueBezier::weighted(0.0, 1.5, 1.0, -3.0));
    let legs = ends(upright.clone(), upright);
    assert!(near(scalar(&legs, FIRST - 50), 1.0 - (2.0 - 3.0) * 0.5));
    assert!(near(scalar(&legs, FIRST + 450), 6.0 + (4.0 - 1.5) * 0.5));

    for animation in [&straight, &curved, &valued, &thirds] {
        for (edge, value) in [(FIRST, 1.0_f32), (FIRST + 400, 6.0)] {
            assert_eq!(scalar(animation, edge).to_bits(), value.to_bits());
            assert!((scalar(animation, edge - 1) - value).abs() < 0.2);
            assert!((scalar(animation, edge + 1) - value).abs() < 0.2);
        }
    }
}

fn point_key(time: i64, value: Vec2, out_tangent: Vec2, in_tangent: Vec2) -> PointKeyframe {
    PointKeyframe {
        time: MediaTime(time),
        value,
        interpolation: Interpolation::Linear,
        out_tangent,
        in_tangent,
    }
}

#[test]
fn a_position_extrapolates_along_its_path_and_offsets_by_its_travel() {
    let path = |before, after| AnimatedPoint::Keyframes {
        keyframes: vec![
            point_key(
                FIRST,
                Vec2::new(0.0, 0.0),
                Vec2::new(0.0, 0.5),
                Vec2::default(),
            ),
            point_key(
                LAST,
                Vec2::new(1.0, 1.0),
                Vec2::default(),
                Vec2::new(-0.5, 0.0),
            ),
        ],
        before,
        after,
    };
    let at =
        |animation: &AnimatedPoint, time: i64| sample_point(animation, MediaTime(time), 1.0, &NONE);
    let held = path(Extrapolation::Hold, Extrapolation::Hold);

    let continued = path(Extrapolation::Linear, Extrapolation::Linear);
    let after = at(&continued, LAST + PERIOD / 2);
    assert!(after.x > 1.2 && (after.y - 1.0).abs() < 1e-6, "{after:?}");
    let before = at(&continued, FIRST - PERIOD / 2);
    assert!(before.y < -0.2 && before.x.abs() < 1e-6, "{before:?}");

    let offset = path(Extrapolation::RepeatOffset, Extrapolation::RepeatOffset);
    for pass in [-2_i16, -1, 1, 3] {
        for step in [0, 150, 599] {
            let inside = at(&held, FIRST + step);
            let moved = at(&offset, FIRST + i64::from(pass) * PERIOD + step);
            assert!(
                (moved.x - (inside.x + f32::from(pass))).abs() < 1e-5
                    && (moved.y - (inside.y + f32::from(pass))).abs() < 1e-5,
                "pass {pass} step {step}: {moved:?} {inside:?}"
            );
        }
    }

    let repeated = path(Extrapolation::Repeat, Extrapolation::PingPong);
    assert_eq!(at(&repeated, FIRST - 450), at(&held, FIRST + 150));
    assert_eq!(at(&repeated, LAST + 450), at(&held, FIRST + 150));
    assert_eq!(at(&held, LAST + 450), Vec2::new(1.0, 1.0));
}

#[test]
fn a_single_key_holds_whatever_its_extrapolation() {
    for before in EXTRAPOLATIONS {
        for after in EXTRAPOLATIONS {
            let number = extrapolated(&[(FIRST, 0.75, Interpolation::Linear)], before, after);
            let position = AnimatedPoint::Keyframes {
                keyframes: vec![point_key(
                    FIRST,
                    Vec2::new(0.25, 0.5),
                    Vec2::new(1.0, 1.0),
                    Vec2::new(1.0, 1.0),
                )],
                before,
                after,
            };
            for time in [i64::MIN, FIRST - 1, FIRST, FIRST + 1, i64::MAX] {
                assert_eq!(scalar(&number, time).to_bits(), 0.75_f32.to_bits());
                assert_eq!(
                    sample_point(&position, MediaTime(time), 1.0, &NONE),
                    Vec2::new(0.25, 0.5)
                );
            }
        }
    }
    let none = extrapolated::<f32>(&[], Extrapolation::Repeat, Extrapolation::Linear);
    assert_eq!(scalar(&none, FIRST).to_bits(), 0.0_f32.to_bits());
}

#[test]
fn mapping_a_time_never_overflows() {
    let spans = [
        (0, 1),
        (i64::MIN, i64::MAX),
        (0, i64::MAX),
        (i64::MIN, 0),
        (i64::MAX - 1, i64::MAX),
        (i64::MIN, i64::MIN + 1),
    ];
    let times = [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX];
    for (first, last) in spans {
        for before in EXTRAPOLATIONS {
            for after in EXTRAPOLATIONS {
                for time in times {
                    match placed(
                        MediaTime(first),
                        MediaTime(last),
                        MediaTime(time),
                        before,
                        after,
                    ) {
                        Placed::Inside { time: mapped, .. } => {
                            assert!((first..=last).contains(&mapped.ticks()));
                        }
                        Placed::Beyond { ticks } => assert!(ticks != 0),
                    }
                    let animation = extrapolated(
                        &[
                            (first, 1.0, Interpolation::Linear),
                            (last, 2.0, Interpolation::Hold),
                        ],
                        before,
                        after,
                    );
                    assert!(scalar(&animation, time).is_finite());
                }
            }
        }
    }
    assert_eq!(
        placed(
            MediaTime(i64::MIN),
            MediaTime(i64::MIN + 1),
            MediaTime(i64::MAX),
            Extrapolation::Hold,
            Extrapolation::RepeatOffset,
        ),
        Placed::Inside {
            time: MediaTime(i64::MIN),
            passes: i64::MAX
        }
    );
}

#[test]
fn extrapolated_values_equal_the_keyed_range_at_the_mapped_time() {
    let held = keyed(&mixed_curve());
    let (first, last, period) = (i128::from(FIRST), i128::from(LAST), i128::from(PERIOD));
    let inside = |offset: i128| {
        scalar(
            &held,
            i64::try_from(first + offset).expect("inside the keys"),
        )
    };
    for mode in [
        Extrapolation::Hold,
        Extrapolation::Repeat,
        Extrapolation::RepeatOffset,
        Extrapolation::PingPong,
    ] {
        let animation = extrapolated(&mixed_curve(), mode, mode);
        let mut seeded = Seeded(u64::from(mode as u8) + 1);
        for _ in 0..10_000 {
            let time = seeded.time(FIRST - 40 * PERIOD, FIRST + 40 * PERIOD);
            let at = i128::from(time);
            let outside =
                at < first || at > last || (at == last && mode != Extrapolation::PingPong);
            let expected = if !outside || mode == Extrapolation::Hold {
                inside((at - first).clamp(0, period))
            } else if mode == Extrapolation::PingPong {
                let offset = (at - first).rem_euclid(2 * period);
                inside(if offset <= period {
                    offset
                } else {
                    2 * period - offset
                })
            } else {
                let value = f64::from(inside((at - first).rem_euclid(period)));
                let passes = (at - first).div_euclid(period);
                #[expect(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    reason = "at most forty passes of a small value"
                )]
                if mode == Extrapolation::RepeatOffset {
                    (value + passes as f64 * (3.0 - 0.25)) as f32
                } else {
                    value as f32
                }
            };
            let sampled = scalar(&animation, time);
            if mode == Extrapolation::RepeatOffset {
                assert!((sampled - expected).abs() <= 1e-4, "{mode:?} at {time}");
            } else {
                assert_eq!(sampled.to_bits(), expected.to_bits(), "{mode:?} at {time}");
            }
        }
    }
}

fn stepped_and_eased() -> Vec<(i64, f32, Interpolation)> {
    vec![
        (FIRST, 0.125, Interpolation::Linear),
        (FIRST + 100, 0.25, Interpolation::Hold),
        (
            FIRST + 350,
            0.5,
            Interpolation::CubicBezier(CubicBezier::new(0.25, 0.1, 0.25, 1.0)),
        ),
        (LAST, 0.75, Interpolation::Hold),
    ]
}

fn typed<T>(
    numbers: &[(i64, f32, Interpolation)],
    make: impl Fn(f32) -> T,
    before: Extrapolation,
    after: Extrapolation,
) -> Animated<T> {
    Animated::Keyframes {
        keyframes: numbers
            .iter()
            .map(|(time, value, interpolation)| Keyframe {
                time: MediaTime(*time),
                value: make(*value),
                interpolation: interpolation.clone(),
            })
            .collect(),
        before,
        after,
    }
}

fn one_vertex(x: f32) -> Path {
    Path {
        subpaths: vec![alpha2_model::Subpath {
            closed: false,
            vertices: vec![alpha2_model::PathVertex {
                point: Vec2::new(x, 0.0),
                ..alpha2_model::PathVertex::default()
            }],
        }],
    }
}

#[test]
fn every_sampler_extrapolates_alike() {
    use alpha2_model::Rgba;

    let numbers = stepped_and_eased();
    let modes = [
        Extrapolation::Hold,
        Extrapolation::Linear,
        Extrapolation::Repeat,
        Extrapolation::PingPong,
    ];
    for (before, after) in modes
        .into_iter()
        .flat_map(|before| modes.map(|after| (before, after)))
    {
        let number = extrapolated(&numbers, before, after);
        let vector = typed(&numbers, |x| Vec2::new(x, x), before, after);
        let position = AnimatedPoint::from(vector.clone());
        let effect = typed(&numbers, EffectValue::Float, before, after);
        let color = typed(&numbers, |x| Rgba::new(x, 0.0, 0.0, 1.0), before, after);
        let solid = |x| Paint::Solid {
            color: Rgba::new(x, 0.0, 0.0, 1.0),
        };
        let paint = typed(&numbers, solid, before, after);
        let path = typed(&numbers, one_vertex, before, after);
        let size = typed(&numbers, LayoutSize::Fraction, before, after);
        let length = typed(&numbers, LayoutLength::Fraction, before, after);
        let offset = typed(
            &numbers,
            |x| LayoutOffset {
                x: LayoutSize::Fraction(x),
                y: LayoutSize::Fraction(x),
            },
            before,
            after,
        );
        let mut seeded = Seeded(3);
        for _ in 0..400 {
            let ticks = seeded.time(FIRST - 4 * PERIOD, FIRST + 5 * PERIOD);
            let time = MediaTime(ticks);
            let expected = scalar(&number, ticks);
            let label = format!("{before:?} {after:?} at {ticks}");
            let same = |value: f32| (value - expected).abs() <= 1e-6;
            assert!(same(sample_vec2(&vector, time, &NONE).x), "vec2 {label}");
            assert!(
                same(sample_point(&position, time, 1.0, &NONE).y),
                "point {label}"
            );
            let EffectValue::Float(float) = sample_effect_param(&effect, time, &NONE).value else {
                panic!("a float");
            };
            assert!(same(float), "effect {label}");
            assert!(same(sample_size(&size, time)), "size {label}");
            assert!(same(sample_length(&length, time).value()), "length {label}");
            assert!(same(sample_offset(&offset, time).x), "offset {label}");
            #[expect(clippy::cast_possible_truncation, reason = "a small coordinate")]
            let vertex = sample_path(&path, time).subpaths[0].vertices[0].point.x as f32;
            assert!(same(vertex), "path {label}");
            let clamped = expected.clamp(0.0, 1.0);
            assert!(
                (sample_rgba(&color, time).red - clamped).abs() <= 1e-6,
                "color {label}"
            );
            let Paint::Solid { color: painted } = sample_paint(&paint, time) else {
                panic!("a solid paint");
            };
            assert!((painted.red - clamped).abs() <= 1e-6, "paint {label}");
        }
    }
}

#[test]
fn a_value_that_only_holds_repeats_like_a_held_number() {
    let held: Vec<_> = stepped_and_eased()
        .into_iter()
        .map(|(time, value, _)| (time, value, Interpolation::Hold))
        .collect();
    let modes = [
        Extrapolation::Hold,
        Extrapolation::Repeat,
        Extrapolation::PingPong,
    ];
    for (before, after) in modes
        .into_iter()
        .flat_map(|before| modes.map(|after| (before, after)))
    {
        let text = typed(&held, |x| x.to_string(), before, after);
        let number = extrapolated(&held, before, after);
        let mut seeded = Seeded(5);
        for _ in 0..400 {
            let ticks = seeded.time(FIRST - 4 * PERIOD, FIRST + 5 * PERIOD);
            assert_eq!(
                sample_hold(&text, MediaTime(ticks)),
                scalar(&number, ticks).to_string(),
                "{before:?} {after:?} at {ticks}"
            );
        }
    }
    let continued = typed(
        &held,
        |x| x.to_string(),
        Extrapolation::Linear,
        Extrapolation::Linear,
    );
    assert_eq!(sample_hold(&continued, MediaTime(FIRST - 50)), "0.125");
    assert_eq!(sample_hold(&continued, MediaTime(LAST + 50)), "0.75");
}

fn ramp(from: f32, to: f32, start: i64, end: i64) -> Animated<f32> {
    keyed(&[
        (start, from, Interpolation::Linear),
        (end, to, Interpolation::Hold),
    ])
}

#[test]
fn a_split_value_samples_each_channel_at_its_own_keys() {
    let x = ramp(0.0, 1.0, 0, 100);
    let y = extrapolated(
        &[
            (50, 2.0, value_curve(ValueBezier::unweighted(1.5, 1.5))),
            (70, 2.0, Interpolation::Hold),
        ],
        Extrapolation::Hold,
        Extrapolation::Repeat,
    );
    let scale: Animated<Vec2> = Animated::Split {
        channels: vec![x.clone(), y.clone()],
    };
    for time in [-10, 0, 25, 50, 60, 70, 85, 100, 130] {
        assert_eq!(
            sample_vec2(&scale, MediaTime(time), &NONE),
            Vec2::new(scalar(&x, time), scalar(&y, time)),
            "{time}"
        );
    }
    assert!(sample_vec2(&scale, MediaTime(60), &NONE).y > 2.0);
    let partial: Animated<Vec2> = Animated::Split {
        channels: vec![x.clone()],
    };
    assert_eq!(
        sample_vec2(&partial, MediaTime(50), &NONE),
        Vec2::new(0.5, 0.0)
    );
    assert_eq!(
        scalar(
            &Animated::Split {
                channels: vec![x, y]
            },
            50
        )
        .to_bits(),
        0.0_f32.to_bits()
    );
}

#[test]
fn a_split_position_has_no_spatial_path() {
    let x = ramp(0.0, 1.0, 0, 100);
    let y = ramp(0.0, 1.0, 0, 100);
    let split = AnimatedPoint::Split {
        channels: vec![x, y],
    };
    let curved = AnimatedPoint::keyed(vec![
        point_key(0, Vec2::new(0.0, 0.0), Vec2::new(0.0, 0.8), Vec2::default()),
        point_key(
            100,
            Vec2::new(1.0, 1.0),
            Vec2::default(),
            Vec2::new(-0.8, 0.0),
        ),
    ]);
    for aspect in [1.0, 16.0 / 9.0] {
        for time in [0, 25, 50, 75, 100] {
            let at = sample_point(&split, MediaTime(time), aspect, &NONE);
            #[expect(clippy::cast_precision_loss, reason = "a small time")]
            let straight = time as f32 / 100.0;
            assert_eq!(at, Vec2::new(straight, straight), "{time}");
        }
    }
    let bowed = sample_point(&curved, MediaTime(50), 1.0, &NONE);
    assert!((bowed.x - bowed.y).abs() > 0.1, "{bowed:?}");
}

#[test]
fn a_split_scale_with_keys_at_the_same_times_matches_per_component_curves() {
    let ease = Interpolation::CubicBezier(CubicBezier::new(0.25, 0.1, 0.25, 1.0));
    let together = keyed(&[
        (0, Vec2::new(1.0, 3.0), ease.clone()),
        (200, Vec2::new(2.0, -1.0), Interpolation::Linear),
        (300, Vec2::new(0.5, 0.5), Interpolation::Hold),
    ]);
    let channel = |read: fn(Vec2) -> f32| {
        keyed(&[
            (0, read(Vec2::new(1.0, 3.0)), ease.clone()),
            (200, read(Vec2::new(2.0, -1.0)), Interpolation::Linear),
            (300, read(Vec2::new(0.5, 0.5)), Interpolation::Hold),
        ])
    };
    let split: Animated<Vec2> = Animated::Split {
        channels: vec![channel(|value| value.x), channel(|value| value.y)],
    };
    for time in -20..=320 {
        assert_eq!(
            sample_vec2(&split, MediaTime(time), &NONE),
            sample_vec2(&together, MediaTime(time), &NONE),
            "{time}"
        );
    }
}

#[test]
fn a_split_effect_vector_samples_its_channels_as_an_interpolated_value() {
    let channels = vec![
        ramp(0.0, 1.0, 0, 100),
        Animated::Constant { value: 0.25 },
        ramp(1.0, 0.0, 0, 100),
        Animated::Constant { value: 0.75 },
    ];
    let pair: Animated<EffectValue> = Animated::Split {
        channels: channels[..2].to_vec(),
    };
    assert_eq!(
        sample_effect_param(&pair, MediaTime(50), &NONE),
        EffectParamValue {
            value: EffectValue::Vec2([0.5, 0.25]),
            interpolated: true,
        }
    );
    let four: Animated<EffectValue> = Animated::Split { channels };
    assert_eq!(
        sample_effect_param(&four, MediaTime(25), &NONE),
        EffectParamValue {
            value: EffectValue::Vec4([0.25, 0.25, 0.75, 0.75]),
            interpolated: true,
        }
    );
}

use alpha2_model::{EasingPoint, StepPosition, Steps};

const fn stepped(count: u32, position: StepPosition) -> Interpolation {
    Interpolation::Steps(Steps { count, position })
}

#[test]
fn a_step_lands_on_its_own_tick() {
    let thirds = keyed(&[
        (100, 0.0_f32, stepped(3, StepPosition::End)),
        (110, 3.0, Interpolation::Linear),
    ]);
    let shown: Vec<f32> = (100..=110).map(|tick| scalar(&thirds, tick)).collect();
    assert_eq!(
        shown,
        [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 3.0],
        "a step starts on the first tick at or after its exact time"
    );
    let start = keyed(&[
        (100, 0.0_f32, stepped(2, StepPosition::Start)),
        (104, 4.0, Interpolation::Linear),
    ]);
    let shown: Vec<f32> = (100..=104).map(|tick| scalar(&start, tick)).collect();
    assert_eq!(
        shown,
        [0.0, 2.0, 4.0, 4.0, 4.0],
        "the keyframe itself shows its own value"
    );
}

#[test]
fn every_tick_of_a_stepped_segment_is_on_a_step() {
    for count in 1..=9_u32 {
        for length in 1..=40_i64 {
            for position in [
                StepPosition::End,
                StepPosition::Start,
                StepPosition::None,
                StepPosition::Both,
            ] {
                let steps = Steps { count, position };
                if !steps.is_valid() {
                    continue;
                }
                let animation = keyed(&[
                    (0, 0.0_f32, Interpolation::Steps(steps)),
                    (length, 1.0, Interpolation::Linear),
                ]);
                let jumps = f64::from(match position {
                    StepPosition::End | StepPosition::Start => count,
                    StepPosition::None => count - 1,
                    StepPosition::Both => count + 1,
                });
                for tick in 1..length {
                    #[expect(clippy::cast_precision_loss, reason = "a short span of ticks")]
                    let index = (tick as f64 * f64::from(count) / length as f64).floor();
                    let rises = match position {
                        StepPosition::End | StepPosition::None => index,
                        StepPosition::Start | StepPosition::Both => index + 1.0,
                    };
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "the value is stored as `f32`"
                    )]
                    let expected = (rises / jumps) as f32;
                    assert_eq!(
                        scalar(&animation, tick).to_bits(),
                        expected.to_bits(),
                        "steps({count}, {position:?}) over {length} ticks at {tick}"
                    );
                }
            }
        }
    }
}

#[test]
fn hold_equals_one_step_at_the_end() {
    let points = [(1000, 0.25_f32), (1600, 2.0), (1601, -1.0), (2400, 0.5)];
    let with = |interpolation: &Interpolation| {
        keyed(
            &points
                .iter()
                .map(|(time, value)| (*time, *value, interpolation.clone()))
                .collect::<Vec<_>>(),
        )
    };
    let (held, stepped) = (
        with(&Interpolation::Hold),
        with(&stepped(1, StepPosition::End)),
    );
    for tick in 900..2500 {
        assert_eq!(
            scalar(&held, tick).to_bits(),
            scalar(&stepped, tick).to_bits(),
            "{tick}"
        );
    }
}

#[test]
fn a_table_segment_follows_its_lines_and_continues_at_its_end_slopes() {
    let table = Interpolation::Points {
        points: vec![
            EasingPoint { x: 0.25, y: 1.5 },
            EasingPoint { x: 0.5, y: -0.5 },
        ],
    };
    let animation = extrapolated(
        &[(0, 2.0_f32, table), (400, 4.0, Interpolation::Linear)],
        Extrapolation::Linear,
        Extrapolation::Linear,
    );
    let near = |tick: i64, expected: f32| {
        assert!(
            (scalar(&animation, tick) - expected).abs() < 1e-5,
            "{tick}: {}",
            scalar(&animation, tick)
        );
    };
    near(50, 3.5);
    near(100, 5.0);
    near(150, 3.0);
    near(200, 1.0);
    near(300, 2.5);
    near(400, 4.0);
    near(-100, -1.0);
    near(500, 5.5);
    let stepped = extrapolated(
        &[
            (0, 2.0_f32, stepped(4, StepPosition::Both)),
            (400, 4.0, Interpolation::Linear),
        ],
        Extrapolation::Linear,
        Extrapolation::Linear,
    );
    assert_eq!(scalar(&stepped, -50).to_bits(), 2.0_f32.to_bits());
    assert_eq!(scalar(&stepped, 450).to_bits(), 4.0_f32.to_bits());
}

#[test]
fn every_sampler_takes_steps_and_tables() {
    let table = Interpolation::Points {
        points: vec![EasingPoint { x: 0.5, y: 0.25 }],
    };
    for (interpolation, at_150, x_at_300) in [
        (stepped(2, StepPosition::End), 0.0_f32, 2.0_f32),
        (table, 0.0625, 1.0),
    ] {
        let amount = keyed(&[
            (100, 0.0_f32, interpolation.clone()),
            (500, 1.0, Interpolation::Linear),
        ]);
        assert!(
            (scalar(&amount, 150) - at_150).abs() < 1e-6,
            "{interpolation:?}"
        );
        let vector = keyed(&[
            (100, Vec2::new(0.0, 10.0), interpolation.clone()),
            (500, Vec2::new(4.0, 20.0), Interpolation::Linear),
        ]);
        let sampled = sample_vec2(&vector, MediaTime(300), &NONE);
        assert!(
            (sampled.x - x_at_300).abs() < 1e-5,
            "{interpolation:?}: {sampled:?}"
        );
    }
}

use alpha2_model::{MotionPath, Orient, PathVertex, Subpath, VisualProperties};

fn vertex(point: (f32, f32), in_tangent: (f32, f32), out_tangent: (f32, f32)) -> PathVertex {
    PathVertex {
        point: Vec2::new(point.0, point.1),
        in_tangent: Vec2::new(in_tangent.0, in_tangent.1),
        out_tangent: Vec2::new(out_tangent.0, out_tangent.1),
    }
}

fn on_path(vertices: Vec<PathVertex>, closed: bool, distance: Animated<f32>) -> AnimatedPoint {
    AnimatedPoint::Path(Box::new(MotionPath {
        path: Path {
            subpaths: vec![Subpath { closed, vertices }],
        },
        distance,
    }))
}

fn quarter_turn(distance: Animated<f32>) -> AnimatedPoint {
    // A quarter of a circle of radius r is close to the cubic with handles 4/3 (sqrt(2) - 1) r.
    let handle = 0.5 * 4.0 / 3.0 * (std::f32::consts::SQRT_2 - 1.0);
    on_path(
        vec![
            vertex((0.25, 0.25), (0.0, 0.0), (handle, 0.0)),
            vertex((0.75, 0.75), (0.0, -handle), (0.0, 0.0)),
        ],
        false,
        distance,
    )
}

#[test]
fn a_position_on_a_path_travels_by_arc_length() {
    const ASPECT: f64 = 16.0 / 9.0;
    let position = quarter_turn(ramp(0.0, 1.0, 0, 160_000));
    let on_screen = |tick: i64| {
        let at = sample_point(&position, MediaTime(tick), ASPECT, &NONE);
        (f64::from(at.x) * ASPECT, f64::from(at.y))
    };
    let steps: Vec<f64> = (0..16)
        .map(|step| {
            (0..100)
                .map(|part| {
                    let tick = step * 10_000 + part * 100;
                    let (from, to) = (on_screen(tick), on_screen(tick + 100));
                    libm::hypot(to.0 - from.0, to.1 - from.1)
                })
                .sum()
        })
        .collect();
    let total: f64 = steps.iter().sum();
    for step in &steps {
        assert!(
            (step - total / 16.0).abs() < 1e-6,
            "equal steps of distance are equal lengths: {steps:?}"
        );
    }
    assert_eq!(
        sample_point(&position, MediaTime(0), ASPECT, &NONE),
        Vec2::new(0.25, 0.25)
    );
    assert_eq!(
        sample_point(&position, MediaTime(160_000), ASPECT, &NONE),
        Vec2::new(0.75, 0.75)
    );
}

#[test]
fn distance_wraps_on_a_closed_path_and_clamps_on_an_open_one() {
    let corners = || {
        vec![
            vertex((0.0, 0.0), (0.0, 0.0), (0.0, 0.0)),
            vertex((1.0, 0.0), (0.0, 0.0), (0.0, 0.0)),
            vertex((1.0, 1.0), (0.0, 0.0), (0.0, 0.0)),
            vertex((0.0, 1.0), (0.0, 0.0), (0.0, 0.0)),
        ]
    };
    let at = |closed: bool, distance: f32| {
        let position = on_path(corners(), closed, Animated::Constant { value: distance });
        sample_point(&position, MediaTime(0), 1.0, &NONE)
    };
    let near = |found: Vec2, x: f32, y: f32| {
        assert!(
            (found.x - x).abs() < 1e-6 && (found.y - y).abs() < 1e-6,
            "{found:?} is not ({x}, {y})"
        );
    };
    near(at(true, 0.125), 0.5, 0.0);
    near(at(true, 1.125), 0.5, 0.0);
    near(at(true, -0.125), 0.0, 0.5);
    near(at(true, 0.875), 0.0, 0.5);
    near(at(false, 0.5), 1.0, 0.5);
    near(at(false, 1.5), 0.0, 1.0);
    near(at(false, -4.0), 0.0, 0.0);
}

#[test]
fn a_path_position_with_two_vertices_and_no_tangents_is_a_straight_move() {
    let path = on_path(
        vec![
            vertex((0.1, 0.2), (0.0, 0.0), (0.0, 0.0)),
            vertex((0.9, 0.6), (0.0, 0.0), (0.0, 0.0)),
        ],
        false,
        ramp(0.0, 1.0, 0, 800),
    );
    let keyed = AnimatedPoint::keyed(vec![
        point_key(0, Vec2::new(0.1, 0.2), Vec2::default(), Vec2::default()),
        point_key(800, Vec2::new(0.9, 0.6), Vec2::default(), Vec2::default()),
    ]);
    for tick in (0..=800).step_by(50) {
        let (on_path, straight) = (
            sample_point(&path, MediaTime(tick), 1.5, &NONE),
            sample_point(&keyed, MediaTime(tick), 1.5, &NONE),
        );
        assert!(
            (on_path.x - straight.x).abs() < 1e-6 && (on_path.y - straight.y).abs() < 1e-6,
            "{tick}: {on_path:?} {straight:?}"
        );
    }
    assert!((path_angle(&path, MediaTime(400), 1.0, &NONE) - 26.565_051).abs() < 1e-4);
}

fn oriented(position: AnimatedPoint, rotation: f32) -> VisualProperties {
    VisualProperties {
        position,
        rotation_degrees: Animated::Constant { value: rotation },
        orient: Orient::Path,
        ..VisualProperties::default()
    }
}

#[test]
fn orient_adds_the_paths_angle_to_rotation() {
    let turning = oriented(quarter_turn(ramp(0.0, 1.0, 0, 1000)), 10.0);
    for (tick, angle) in [(0, 0.0), (500, 45.0), (1000, 90.0)] {
        let visual = sample_visual(&turning, MediaTime(tick), 1.0, &NONE);
        assert!(
            (visual.rotation_degrees - (10.0 + angle)).abs() < 1e-3,
            "{tick}: {}",
            visual.rotation_degrees
        );
    }
    let plain = VisualProperties {
        orient: Orient::None,
        ..turning.clone()
    };
    assert_eq!(
        sample_visual(&plain, MediaTime(500), 1.0, &NONE)
            .rotation_degrees
            .to_bits(),
        10.0_f32.to_bits()
    );
    let wide = sample_visual(&turning, MediaTime(500), 2.0, &NONE);
    assert!(
        (25.0..45.0).contains(&wide.rotation_degrees),
        "on a picture twice as wide as high the path is flatter: {}",
        wide.rotation_degrees
    );
    for still in [
        AnimatedPoint::Constant {
            value: Vec2::new(0.5, 0.5),
        },
        AnimatedPoint::Split {
            channels: vec![ramp(0.0, 1.0, 0, 1000), Animated::Constant { value: 0.5 }],
        },
    ] {
        let visual = sample_visual(&oriented(still, 10.0), MediaTime(500), 1.0, &NONE);
        assert_eq!(visual.rotation_degrees.to_bits(), 10.0_f32.to_bits());
    }
}

#[test]
fn orient_keeps_its_angle_while_the_position_holds() {
    let mut keys = vec![
        point_key(0, Vec2::new(0.2, 0.2), Vec2::default(), Vec2::default()),
        point_key(100, Vec2::new(0.8, 0.2), Vec2::default(), Vec2::default()),
        point_key(200, Vec2::new(0.8, 0.2), Vec2::default(), Vec2::default()),
        point_key(300, Vec2::new(0.8, 0.9), Vec2::default(), Vec2::default()),
    ];
    keys[1].interpolation = Interpolation::Hold;
    let position = AnimatedPoint::keyed(keys);
    let angle = |tick: i64| path_angle(&position, MediaTime(tick), 1.0, &NONE);
    for (tick, expected) in [
        (-50, 0.0),
        (0, 0.0),
        (50, 0.0),
        (100, 90.0),
        (150, 90.0),
        (200, 90.0),
        (250, 90.0),
        (300, 90.0),
        (900, 90.0),
    ] {
        assert!(
            (angle(tick) - expected).abs() < 1e-9,
            "{tick}: {}",
            angle(tick)
        );
    }
    let never = AnimatedPoint::keyed(vec![point_key(
        0,
        Vec2::new(0.5, 0.5),
        Vec2::default(),
        Vec2::default(),
    )]);
    assert_eq!(
        path_angle(&never, MediaTime(40), 1.0, &NONE).to_bits(),
        0.0_f64.to_bits()
    );
}

#[test]
fn orient_does_not_flip_when_the_value_overshoots_backwards() {
    let mut keys = vec![
        point_key(0, Vec2::new(0.2, 0.5), Vec2::default(), Vec2::default()),
        point_key(1000, Vec2::new(0.8, 0.5), Vec2::default(), Vec2::default()),
    ];
    keys[0].interpolation = Interpolation::CubicBezier(CubicBezier::new(0.3, -0.6, 0.7, 1.6));
    let position = AnimatedPoint::keyed(keys);
    let backing = sample_point(&position, MediaTime(100), 1.0, &NONE);
    assert!(backing.x < 0.2, "the easing backs up first: {backing:?}");
    for tick in (0..=1000).step_by(50) {
        let angle = path_angle(&position, MediaTime(tick), 1.0, &NONE);
        assert!(angle.abs() < 1e-9, "{tick}: {angle}");
    }
    let AnimatedPoint::Keyframes { keyframes, .. } = position else {
        panic!("keys");
    };
    let returning = AnimatedPoint::Keyframes {
        keyframes,
        before: Extrapolation::Hold,
        after: Extrapolation::PingPong,
    };
    for tick in [1500, 2500] {
        let angle = path_angle(&returning, MediaTime(tick), 1.0, &NONE);
        assert!(
            angle.abs() < 1e-9,
            "a mirrored pass keeps the path's direction: {angle}"
        );
    }
}
