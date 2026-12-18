use super::{
    Easing, EasingPoint, MAX_EASING_POINTS, MAX_EASING_STEPS, StepPosition, Steps,
    easing_points_at, easing_points_between, easing_points_range, easing_points_reversed,
    easing_points_slope, easing_points_slope_before, easing_points_valid,
};
use crate::Interpolation;

const fn steps(count: u32, position: StepPosition) -> Steps {
    Steps { count, position }
}

fn table(points: &[(f32, f32)]) -> Vec<EasingPoint> {
    points.iter().map(|&(x, y)| EasingPoint { x, y }).collect()
}

#[test]
fn steps_follow_the_css_positions() {
    // CSS Easing Functions Level 2, the step easing function with 4 steps: the output is
    // (floor(4 * progress) + (1 for a jump at the start)) / jumps, with 4, 4, 3 and 5 jumps.
    let progresses = [0.0, 0.1, 0.25, 0.5, 0.99];
    let expected = [
        (StepPosition::End, [0.0, 0.0, 0.25, 0.5, 0.75]),
        (StepPosition::Start, [0.25, 0.25, 0.5, 0.75, 1.0]),
        (StepPosition::None, [0.0, 0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0]),
        (StepPosition::Both, [0.2, 0.2, 0.4, 0.6, 0.8]),
    ];
    for (position, outputs) in expected {
        let curve = steps(4, position);
        for (progress, output) in progresses.into_iter().zip(outputs) {
            assert_eq!(
                curve.apply(progress).to_bits(),
                f64::to_bits(output),
                "{position:?} at {progress}"
            );
            assert_eq!(
                Easing::Steps(curve).apply(progress).to_bits(),
                f64::to_bits(output)
            );
        }
        assert_eq!(curve.apply(1.0).to_bits(), 1.0_f64.to_bits());
        assert_eq!(curve.apply(7.5).to_bits(), 1.0_f64.to_bits());
        assert_eq!(curve.apply(-0.5).to_bits(), 0.0_f64.to_bits());
    }
}

#[test]
fn a_step_starts_on_the_first_whole_unit_at_or_after_its_time() {
    let thirds = steps(3, StepPosition::End);
    let indexes: Vec<i128> = (0..=10).map(|elapsed| thirds.index(elapsed, 10)).collect();
    assert_eq!(indexes, [0, 0, 0, 0, 1, 1, 1, 2, 2, 2, 2]);
    assert_eq!(thirds.index(-4, 10), 0);
    assert_eq!(thirds.index(400, 10), 2);
    let most = steps(MAX_EASING_STEPS, StepPosition::End);
    let length = i128::from(i64::MAX);
    assert_eq!(
        most.index(length - 1, length),
        i128::from(MAX_EASING_STEPS) - 1
    );
}

#[test]
fn a_step_count_fits_its_position() {
    assert!(steps(1, StepPosition::End).is_valid());
    assert!(steps(1, StepPosition::Start).is_valid());
    assert!(steps(1, StepPosition::Both).is_valid());
    assert!(!steps(1, StepPosition::None).is_valid());
    assert!(steps(2, StepPosition::None).is_valid());
    assert!(!steps(0, StepPosition::End).is_valid());
    assert!(steps(MAX_EASING_STEPS, StepPosition::End).is_valid());
    assert!(!steps(MAX_EASING_STEPS + 1, StepPosition::End).is_valid());
    assert!(!Easing::Steps(steps(0, StepPosition::End)).is_valid());
    assert!(!Interpolation::Steps(steps(1, StepPosition::None)).is_valid());
}

#[test]
fn points_join_their_values_with_straight_lines() {
    let points = table(&[(0.25, 0.5), (0.5, -0.25), (0.75, 1.5)]);
    assert!(easing_points_valid(&points));
    let near = |progress: f64, output: f64| {
        assert!(
            (easing_points_at(&points, progress) - output).abs() < 1e-12,
            "{progress}: {}",
            easing_points_at(&points, progress)
        );
    };
    near(0.125, 0.25);
    near(0.375, 0.125);
    near(0.625, 0.625);
    near(0.875, 1.25);
    assert_eq!(easing_points_at(&points, 0.0).to_bits(), 0.0_f64.to_bits());
    assert_eq!(easing_points_at(&points, 1.0).to_bits(), 1.0_f64.to_bits());
    assert_eq!(easing_points_at(&points, -3.0).to_bits(), 0.0_f64.to_bits());
    assert_eq!(easing_points_at(&points, 3.0).to_bits(), 1.0_f64.to_bits());
    assert_eq!(easing_points_range(&points), [-0.25, 1.5]);
    assert!((easing_points_slope(&points, 0.0) - 2.0).abs() < 1e-12);
    assert!((easing_points_slope(&points, 0.3) + 3.0).abs() < 1e-12);
    assert!((easing_points_slope(&points, 1.0) + 2.0).abs() < 1e-12);
    assert!((easing_points_slope(&points, 0.25) + 3.0).abs() < 1e-12);
    for (progress, slope) in [
        (0.0, 2.0),
        (0.25, 2.0),
        (0.3, -3.0),
        (0.5, -3.0),
        (1.0, -2.0),
    ] {
        let before = easing_points_slope_before(&points, progress);
        assert!((before - slope).abs() < 1e-12, "{progress}: {before}");
    }
    let straight: [EasingPoint; 0] = [];
    for step in 0..=16 {
        let progress = f64::from(step) / 16.0;
        assert_eq!(
            easing_points_at(&straight, progress).to_bits(),
            progress.to_bits()
        );
    }
    assert!((easing_points_slope(&straight, 0.5) - 1.0).abs() < 1e-12);
}

#[test]
fn a_table_at_its_points_is_its_points() {
    let points = table(&[(0.1, 0.7), (0.3, -2.5), (0.9, 1.125)]);
    for point in &points {
        assert_eq!(
            easing_points_at(&points, f64::from(point.x)).to_bits(),
            f64::from(point.y).to_bits()
        );
    }
}

#[test]
fn a_table_must_rise_in_x_and_stay_inside_the_segment() {
    assert!(easing_points_valid(&[]));
    assert!(easing_points_valid(&table(&[(0.5, 9.0)])));
    assert!(!easing_points_valid(&table(&[(0.0, 0.0)])));
    assert!(!easing_points_valid(&table(&[(1.0, 1.0)])));
    assert!(!easing_points_valid(&table(&[(0.5, 0.2), (0.5, 0.4)])));
    assert!(!easing_points_valid(&table(&[(0.6, 0.2), (0.4, 0.4)])));
    assert!(!easing_points_valid(&table(&[(0.5, f32::NAN)])));
    assert!(!easing_points_valid(&table(&[(f32::NAN, 0.5)])));
    assert!(!easing_points_valid(&table(&[(0.5, f32::INFINITY)])));
    #[expect(clippy::cast_precision_loss, reason = "a small index")]
    let many = |count: usize| {
        (1..=count)
            .map(|index| EasingPoint {
                x: index as f32 / 1000.0,
                y: 0.5,
            })
            .collect::<Vec<_>>()
    };
    assert!(easing_points_valid(&many(MAX_EASING_POINTS)));
    assert!(!easing_points_valid(&many(MAX_EASING_POINTS + 1)));
    assert!(
        !Easing::Points {
            points: many(MAX_EASING_POINTS + 1)
        }
        .is_valid()
    );
    assert!(
        !Interpolation::Points {
            points: table(&[(1.5, 0.0)])
        }
        .is_valid()
    );
}

#[test]
fn a_reversed_table_plays_backwards_and_a_part_is_the_same_line() {
    let points = table(&[(0.25, 0.5), (0.5, -0.25), (0.75, 1.5)]);
    let reversed = easing_points_reversed(&points);
    assert!(easing_points_valid(&reversed));
    assert_eq!(reversed, table(&[(0.25, -0.5), (0.5, 1.25), (0.75, 0.5)]));
    for step in 0..=64 {
        let progress = f64::from(step) / 64.0;
        let backwards = 1.0 - easing_points_at(&reversed, 1.0 - progress);
        assert!((backwards - easing_points_at(&points, progress)).abs() < 1e-6);
    }
    let (start, end) = (0.125, 0.875);
    let (low, high) = (
        easing_points_at(&points, start),
        easing_points_at(&points, end),
    );
    let part = easing_points_between(&points, start, end, |y| (y - low) / (high - low))
        .expect("finite outputs");
    assert!(easing_points_valid(&part));
    assert_eq!(part.len(), 3);
    for step in 0..=64 {
        let local = f64::from(step) / 64.0;
        let shown = low + (high - low) * easing_points_at(&part, local);
        let whole = easing_points_at(&points, start + (end - start) * local);
        assert!((shown - whole).abs() < 1e-6, "{local}: {shown} {whole}");
    }
    assert_eq!(
        easing_points_between(&points, 0.3, 0.4, |y| y),
        Some(Vec::new())
    );
    assert_eq!(easing_points_between(&points, 0.0, 1.0, |y| y / 0.0), None);
}

#[test]
fn the_wire_forms_of_steps_and_points() {
    let stepped: Easing =
        serde_json::from_str(r#"{"type":"steps","count":4,"position":"start"}"#).expect("steps");
    assert_eq!(stepped, Easing::Steps(steps(4, StepPosition::Start)));
    let plain: Interpolation =
        serde_json::from_str(r#"{"type":"steps","count":3}"#).expect("steps");
    assert_eq!(plain, Interpolation::Steps(steps(3, StepPosition::End)));
    assert_eq!(
        serde_json::to_string(&plain).expect("json"),
        r#"{"type":"steps","count":3}"#
    );
    assert_eq!(
        serde_json::to_string(&Easing::Steps(steps(2, StepPosition::None))).expect("json"),
        r#"{"type":"steps","count":2,"position":"none"}"#
    );
    let text = r#"{"type":"points","points":[{"x":0.25,"y":0.5},{"x":0.75,"y":1.25}]}"#;
    let listed: Interpolation = serde_json::from_str(text).expect("points");
    assert_eq!(
        listed,
        Interpolation::Points {
            points: table(&[(0.25, 0.5), (0.75, 1.25)])
        }
    );
    assert_eq!(serde_json::to_string(&listed).expect("json"), text);
    let easing: Easing = serde_json::from_str(text).expect("points");
    assert_eq!(Interpolation::from(easing), listed);
    for refused in [
        r#"{"type":"steps"}"#,
        r#"{"type":"steps","count":2,"jump":"start"}"#,
        r#"{"type":"steps","count":2,"position":"middle"}"#,
        r#"{"type":"steps","count":-1}"#,
        r#"{"type":"steps","count":0}"#,
        r#"{"type":"steps","count":65537}"#,
        r#"{"type":"steps","count":2.5}"#,
        r#"{"type":"points"}"#,
        r#"{"type":"points","points":[{"x":0.5}]}"#,
        r#"{"type":"points","points":[{"x":0.5,"y":1,"z":0}]}"#,
    ] {
        assert!(
            serde_json::from_str::<Easing>(refused).is_err(),
            "{refused}"
        );
        assert!(
            serde_json::from_str::<Interpolation>(refused).is_err(),
            "{refused}"
        );
    }
    let long = format!(
        r#"{{"type":"points","points":[{}]}}"#,
        vec![r#"{"x":0.5,"y":0.5}"#; MAX_EASING_POINTS + 1].join(",")
    );
    assert!(serde_json::from_str::<Easing>(&long).is_err());
    assert!(serde_json::from_str::<Interpolation>(&long).is_err());
}

#[test]
fn the_end_slopes_of_steps_and_points() {
    assert_eq!(
        Interpolation::Steps(steps(4, StepPosition::Both)).end_slope(true),
        Some(0.0)
    );
    let listed = Interpolation::Points {
        points: table(&[(0.25, 0.5), (0.5, 0.75)]),
    };
    assert_eq!(listed.end_slope(false), Some(2.0));
    assert_eq!(listed.end_slope(true), Some(0.5));
}
