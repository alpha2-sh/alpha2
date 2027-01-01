use super::*;
use crate::sample_point;
use alpha2_model::{
    EasingPoint, SegmentShape, StepPosition, Steps, ValueBezier, time_handles_valid,
};

const NONE: SampleContext<'static> = SampleContext::NONE;

const MODES: [Extrapolation; 5] = [
    Extrapolation::Hold,
    Extrapolation::Linear,
    Extrapolation::Repeat,
    Extrapolation::RepeatOffset,
    Extrapolation::PingPong,
];

fn keyed(points: &[(i64, f32, Interpolation)]) -> Animated<f32> {
    extrapolated(points, Extrapolation::Hold, Extrapolation::Hold)
}

fn extrapolated(
    points: &[(i64, f32, Interpolation)],
    before: Extrapolation,
    after: Extrapolation,
) -> Animated<f32> {
    Animated::Keyframes {
        keyframes: points
            .iter()
            .map(|(time, value, interpolation)| Keyframe {
                time: MediaTime(*time),
                value: *value,
                interpolation: interpolation.clone(),
            })
            .collect(),
        before,
        after,
    }
}

fn keyed_from(keyframes: Vec<Keyframe<f32>>) -> Animated<f32> {
    Animated::Keyframes {
        keyframes,
        before: Extrapolation::Hold,
        after: Extrapolation::Hold,
    }
}

fn keys_of(animation: &Animated<f32>) -> &[Keyframe<f32>] {
    match animation {
        Animated::Keyframes { keyframes, .. } => keyframes,
        _ => panic!("a keyed value"),
    }
}

fn at(animation: &Animated<f32>, tick: i64) -> f64 {
    f64::from(sample_scalar(animation, MediaTime(tick), &NONE))
}

fn ticks(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime(start), MediaTime(end)).expect("an ascending range")
}

const fn timing(x1: f32, y1: f32, x2: f32, y2: f32) -> Interpolation {
    Interpolation::CubicBezier(CubicBezier::new(x1, y1, x2, y2))
}

const fn value(curve: ValueBezier) -> Interpolation {
    Interpolation::ValueBezier(curve)
}

fn well_formed(animation: &Animated<f32>) -> bool {
    let keyframes = keys_of(animation);
    keyframes.len() <= MAX_KEYFRAMES
        && keyframes.windows(2).all(|pair| pair[0].time < pair[1].time)
        && keyframes
            .iter()
            .all(|key| key.value.is_finite() && key.interpolation.is_valid())
}

struct Seeded(u64);

impl Seeded {
    #[expect(
        clippy::cast_precision_loss,
        reason = "53 bits of the state as a fraction"
    )]
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1_u64 << 53) as f64
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "test values well inside f32"
    )]
    fn within(&mut self, low: f64, high: f64) -> f32 {
        (low + (high - low) * self.next()) as f32
    }

    #[expect(clippy::cast_possible_truncation, reason = "a small whole number")]
    fn whole(&mut self, low: i64, high: i64) -> i64 {
        #[expect(clippy::cast_precision_loss, reason = "a small whole number")]
        let span = (high - low) as f64;
        low + (span * self.next()) as i64
    }

    fn time_handles(&mut self) -> (f32, f32) {
        loop {
            let (x1, x2) = (self.within(0.0, 4.0 / 3.0), self.within(-1.0 / 3.0, 1.0));
            let steady = (0..=64).all(|step| {
                let u = f64::from(step) / 64.0;
                let rest = 1.0 - u;
                rest * rest * f64::from(x1)
                    + 2.0 * rest * u * (f64::from(x2) - f64::from(x1))
                    + u * u * (1.0 - f64::from(x2))
                    > 0.05
            });
            if time_handles_valid(x1, x2) && steady {
                return (x1, x2);
            }
        }
    }

    fn interpolation(&mut self) -> Interpolation {
        match self.whole(0, 7) {
            0 => Interpolation::Hold,
            1 => Interpolation::Linear,
            5 => {
                let position = [
                    StepPosition::End,
                    StepPosition::Start,
                    StepPosition::None,
                    StepPosition::Both,
                ][usize::try_from(self.whole(0, 4)).expect("an index")];
                let least = if position == StepPosition::None { 2 } else { 1 };
                Interpolation::Steps(Steps {
                    count: u32::try_from(self.whole(least, 9)).expect("a count"),
                    position,
                })
            }
            6 => {
                let mut x = 0.0;
                let points = (0..self.whole(0, 5))
                    .map(|_| {
                        x += self.within(0.05, 0.19);
                        EasingPoint {
                            x,
                            y: self.within(-0.5, 1.5),
                        }
                    })
                    .collect();
                Interpolation::Points { points }
            }
            2 => {
                let (x1, x2) = self.time_handles();
                timing(x1, self.within(-1.0, 2.0), x2, self.within(-1.0, 2.0))
            }
            3 => value(ValueBezier::unweighted(
                self.within(-50.0, 50.0),
                self.within(-50.0, 50.0),
            )),
            _ => {
                let (x1, x2) = self.time_handles();
                value(ValueBezier::weighted(
                    x1,
                    self.within(-50.0, 50.0),
                    x2,
                    self.within(-50.0, 50.0),
                ))
            }
        }
    }

    fn animation(&mut self, count: i64, longest: i64) -> Vec<(i64, f32, Interpolation)> {
        let mut time = self.whole(-500, 500);
        (0..count)
            .map(|_| {
                time += self.whole(2, longest);
                (time, self.within(-100.0, 100.0), self.interpolation())
            })
            .collect()
    }
}

fn spread(animation: &Animated<f32>) -> f64 {
    let keyframes = keys_of(animation);
    let whole = ticks(
        keyframes[0].time.ticks(),
        keyframes[keyframes.len() - 1].time.ticks() + 1,
    );
    let [low, high] = range(animation, whole);
    (high - low).max(1.0)
}

#[test]
fn segments_give_both_bezier_kinds_the_same_control_points() {
    let timed = keyed(&[
        (100, 2.0, timing(0.25, 0.1, 0.25, 1.0)),
        (400, -4.0, timing(1.2, -0.5, 0.9, 1.5)),
        (1000, 1.0, Interpolation::Linear),
        (1300, 3.0, Interpolation::Hold),
        (1500, 5.0, Interpolation::Linear),
    ]);
    let mut valued = timed.clone();
    to_value_curves(&mut valued);
    let (timed, valued) = (segments(&timed), segments(&valued));
    assert_eq!(timed.len(), 4);
    assert_eq!(
        timed.iter().map(|segment| segment.kind).collect::<Vec<_>>(),
        [
            SegmentKind::Timing,
            SegmentKind::Timing,
            SegmentKind::Linear,
            SegmentKind::Hold
        ]
    );
    assert_eq!(
        valued
            .iter()
            .map(|segment| segment.kind)
            .collect::<Vec<_>>(),
        [
            SegmentKind::Value,
            SegmentKind::Value,
            SegmentKind::Value,
            SegmentKind::Hold
        ]
    );
    for (timed, valued) in timed.iter().zip(&valued).take(2) {
        assert_eq!((timed.start, timed.end), (valued.start, valued.end));
        let (timed, valued) = (
            timed.controls.expect("a bezier kind"),
            valued.controls.expect("a bezier kind"),
        );
        for (timed, valued) in timed.iter().zip(valued) {
            assert!((timed.0 - valued.0).abs() < 1e-6 * timed.0.abs().max(1.0));
            assert!((timed.1 - valued.1).abs() < 1e-6 * timed.1.abs().max(1.0));
        }
    }
    assert_eq!(timed[0].start, (100, 2.0));
    assert_eq!(timed[0].end, (400, -4.0));
    let [first, second] = timed[0].controls.expect("a bezier kind");
    assert!((first.0 - 175.0).abs() < 1e-9 && (first.1 - 1.4).abs() < 1e-6);
    assert!((second.0 - 175.0).abs() < 1e-9 && (second.1 + 4.0).abs() < 1e-6);
    assert_eq!(timed[2].controls, None);
    assert_eq!(timed[3].controls, None);
    let [third, two_thirds] = valued[2].controls.expect("a line as a curve");
    assert!((third.0 - 1100.0).abs() < 1e-3 && (two_thirds.0 - 1200.0).abs() < 1e-3);
    assert!((third.1 - 5.0 / 3.0).abs() < 1e-6 && (two_thirds.1 - 7.0 / 3.0).abs() < 1e-6);
    assert_eq!(segments(&Animated::Constant { value: 1.0 }), Vec::new());
}

#[test]
fn inserting_a_key_changes_no_sampled_value() {
    let mut seeded = Seeded(0x5eed_0101);
    let mut worst: f64 = 0.0;
    for _ in 0..1000 {
        let count = seeded.whole(2, 9);
        let before = keyed(&seeded.animation(count, 4000));
        let (first, last) = {
            let keyframes = keys_of(&before);
            (
                keyframes[0].time.ticks(),
                keyframes[keyframes.len() - 1].time.ticks(),
            )
        };
        let time = loop {
            let time = seeded.whole(first + 1, last);
            if keys_of(&before).iter().all(|key| key.time.ticks() != time) {
                break time;
            }
        };
        let mut after = before.clone();
        insert_key(&mut after, MediaTime(time), Domain::ANY).expect("a time between two keys");
        assert!(keys_of(&after).len() > keys_of(&before).len());
        assert!(keys_of(&after).iter().any(|key| key.time.ticks() == time));
        assert!(well_formed(&after), "{after:?}");
        assert_eq!(
            at(&after, time).to_bits(),
            at(&before, time).to_bits(),
            "the new key holds the old value"
        );
        let scale = keys_of(&before).iter().fold(spread(&before), |scale, key| {
            scale.max(f64::from(key.value.abs()))
        });
        for step in 0..=2000 {
            let tick = first + (last - first) * step / 2000;
            let error = (at(&after, tick) - at(&before, tick)).abs() / scale;
            worst = worst.max(error);
            assert!(
                error < 1e-6,
                "{before:?} with a key at {time}, sampled at {tick}: {} {}",
                at(&after, tick),
                at(&before, tick)
            );
        }
    }
    println!("worst change of an inserted key, relative to the curve's size: {worst:e}");
}

#[test]
fn a_key_cut_where_an_opacity_overshoots_keeps_the_project_valid() {
    let json = r#"{ "schema_version": 1, "id": "p", "name": "P",
      "settings": { "width": 16, "height": 16, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
      "sources": [ { "id": "v", "kind": "video", "locator": "v.mp4" } ],
      "timeline": { "tracks": [ { "id": "t", "name": "T", "kind": "video", "clips": [
        { "id": "c", "source_id": "v", "timeline_range": { "start": 0, "end": 120000 },
          "source_range": { "start": 0, "end": 120000 },
          "visual": { "opacity": { "mode": "keyframes", "keyframes": [
            { "time": 0, "value": 0, "interpolation": { "type": "cubic_bezier",
              "x1": 0.25, "y1": 0, "x2": 0.75, "y2": 1.5 } },
            { "time": 120000, "value": 1, "interpolation": { "type": "linear" } } ] } } } ] } ] } }"#;
    let project = alpha2_model::Project::from_json(json).expect("a valid project");
    let original = project.timeline.tracks[0].clips[0].visual.opacity.clone();
    let mut opacity = original.clone();
    assert_eq!(
        insert_key(&mut opacity, MediaTime(99_000), Domain::UNIT),
        Err(CurveError::OutsideRange)
    );
    assert_eq!(opacity, original);
    let mut unbounded = original.clone();
    insert_key(&mut unbounded, MediaTime(99_000), Domain::ANY).expect("an unbounded number");
    assert!(keys_of(&unbounded)[1].value > 1.0);
    let mut cut = project.clone();
    let opacity = &mut cut.timeline.tracks[0].clips[0].visual.opacity;
    insert_key(opacity, MediaTime(60_000), Domain::UNIT).expect("a key below one");
    assert_eq!(keys_of(opacity).len(), 3);
    assert_eq!(cut.validate(), Ok(()));
}

#[test]
fn inserting_a_key_is_refused_where_no_segment_is() {
    let mut constant = Animated::Constant { value: 1.0 };
    assert_eq!(
        insert_key(&mut constant, MediaTime(5), Domain::ANY),
        Err(CurveError::NotKeyed)
    );
    let mut empty = Animated::<f32>::Keyframes {
        keyframes: Vec::new(),
        before: Extrapolation::Hold,
        after: Extrapolation::Hold,
    };
    assert_eq!(
        insert_key(&mut empty, MediaTime(5), Domain::ANY),
        Err(CurveError::Empty)
    );
    let mut animation = keyed(&[
        (10, 0.0, Interpolation::Linear),
        (20, 1.0, Interpolation::Linear),
    ]);
    let untouched = animation.clone();
    for (time, error) in [
        (9, CurveError::OutsideKeys),
        (21, CurveError::OutsideKeys),
        (10, CurveError::OnAKey),
        (20, CurveError::OnAKey),
    ] {
        assert_eq!(
            insert_key(&mut animation, MediaTime(time), Domain::ANY),
            Err(error)
        );
        assert_eq!(animation, untouched);
    }
    assert_eq!(
        CurveError::OnAKey.to_string(),
        "a keyframe already lies at the time"
    );
}

#[test]
fn inserting_a_key_between_equal_values_writes_value_curves() {
    let mut animation = keyed(&[
        (0, 1.5, timing(0.3, -0.5, 0.7, 1.5)),
        (100, 1.5, Interpolation::Linear),
    ]);
    let before = animation.clone();
    insert_key(&mut animation, MediaTime(40), Domain::ANY).expect("no level segment for a number");
    let keyframes = keys_of(&animation);
    assert_eq!(keyframes.len(), 3);
    assert_eq!(keyframes[1].value.to_bits(), 1.5_f32.to_bits());
    for key in &keyframes[..2] {
        assert!(
            matches!(key.interpolation, Interpolation::ValueBezier(_)),
            "{key:?}"
        );
    }
    assert!(well_formed(&animation));
    for tick in 0..=100 {
        assert_eq!(at(&animation, tick).to_bits(), at(&before, tick).to_bits());
    }
}

#[test]
fn a_part_that_ends_where_it_began_keeps_its_bulge() {
    let overshoot = CubicBezier::new(0.3, 2.5, 0.7, 0.0);
    let returns = (1..1000)
        .map(|step| f64::from(step) / 1000.0)
        .find(|progress| *progress > 0.5 && overshoot.apply(*progress) <= 1.0)
        .expect("the curve comes back to its end value");
    let low = narrow(overshoot.apply(returns));
    let key = |time: i64, value: f32, interpolation: Interpolation| Keyframe {
        time: MediaTime(time),
        value,
        interpolation,
    };
    let level = [
        key(0, low, Interpolation::CubicBezier(overshoot)),
        key(1000, low, Interpolation::Linear),
    ];
    let parts = part_keys(&level[0], &level[1], 0, 500);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].value.to_bits(), low.to_bits());
    assert!(matches!(
        parts[0].interpolation,
        Interpolation::ValueBezier(_)
    ));
    let whole = [
        key(0, 0.0, Interpolation::CubicBezier(overshoot)),
        key(1000, 1.0, Interpolation::Linear),
    ];
    let parts = part_keys(&whole[0], &whole[1], 250, 750);
    let (from, to) = (parts[0].value, segment_value(&whole[0], &whole[1], 750));
    let Interpolation::CubicBezier(curve) = parts[0].interpolation else {
        panic!("a part that moves keeps its timing curve: {parts:?}");
    };
    for step in 0..=100 {
        let local = f64::from(step) / 100.0;
        let shown = f64::from(from) + (f64::from(to) - f64::from(from)) * curve.apply(local);
        assert!((shown - overshoot.apply(0.25 + 0.5 * local)).abs() < 1e-6);
    }
}

fn point_key(
    time: i64,
    value: (f32, f32),
    interpolation: Interpolation,
    out_tangent: (f32, f32),
    in_tangent: (f32, f32),
) -> PointKeyframe {
    PointKeyframe {
        time: MediaTime(time),
        value: Vec2::new(value.0, value.1),
        interpolation,
        out_tangent: Vec2::new(out_tangent.0, out_tangent.1),
        in_tangent: Vec2::new(in_tangent.0, in_tangent.1),
    }
}

fn point_keys(animation: &AnimatedPoint) -> &[PointKeyframe] {
    match animation {
        AnimatedPoint::Keyframes { keyframes, .. } => keyframes,
        _ => panic!("a keyed position"),
    }
}

#[test]
fn inserting_a_position_key_keeps_the_path_and_the_speed() {
    const ASPECT: f64 = 16.0 / 9.0;
    let curved = AnimatedPoint::keyed(vec![
        point_key(
            0,
            (0.1, 0.2),
            timing(0.42, 0.0, 0.58, 1.0),
            (0.3, -0.2),
            (0.0, 0.0),
        ),
        point_key(
            1200,
            (0.8, 0.6),
            Interpolation::Linear,
            (0.1, 0.3),
            (-0.2, -0.4),
        ),
        point_key(
            2000,
            (0.3, 0.9),
            Interpolation::Linear,
            (0.0, 0.0),
            (0.2, 0.1),
        ),
    ]);
    let mut worst: f64 = 0.0;
    for time in [1, 300, 777, 1199, 1201, 1600, 1999] {
        let mut cut = curved.clone();
        insert_point_key(&mut cut, MediaTime(time), ASPECT).expect("a time between two keys");
        let keyframes = point_keys(&cut);
        assert_eq!(keyframes.len(), 4);
        assert!(keyframes.windows(2).all(|pair| pair[0].time < pair[1].time));
        assert!(keyframes.iter().all(|key| key.interpolation.is_valid()));
        for tick in (0..=2000).step_by(5).chain([time]) {
            let (old, new) = (
                sample_point(&curved, MediaTime(tick), ASPECT, &NONE),
                sample_point(&cut, MediaTime(tick), ASPECT, &NONE),
            );
            let error = f64::from((old.x - new.x).abs().max((old.y - new.y).abs()));
            worst = worst.max(error);
            assert!(
                error < 1e-6,
                "a key at {time}, sampled at {tick}: {old:?} {new:?}"
            );
        }
    }
    println!("worst move of a position after a key is inserted: {worst:e}");
}

fn moved_by_a_position_cut(arc: &AnimatedPoint, at: i64) -> Vec<(i64, Vec2, Vec2)> {
    let mut cut = arc.clone();
    insert_point_key(&mut cut, MediaTime(at), 1.0).expect("a cut on the arc");
    (0..=120_000)
        .step_by(6_000)
        .filter_map(|tick| {
            let (old, new) = (
                sample_point(arc, MediaTime(tick), 1.0, &NONE),
                sample_point(&cut, MediaTime(tick), 1.0, &NONE),
            );
            let error = (old.x - new.x).abs().max((old.y - new.y).abs());
            (error >= 1e-4).then_some((tick, old, new))
        })
        .collect()
}

#[test]
fn a_position_key_cut_inside_a_timing_that_turns_back_keeps_the_path() {
    let there_and_back = Interpolation::Points {
        points: vec![
            EasingPoint { x: 0.3, y: 1.0 },
            EasingPoint { x: 0.6, y: 0.2 },
        ],
    };
    let arc = AnimatedPoint::keyed(vec![
        point_key(0, (0.0, 0.0), there_and_back, (0.0, 0.5), (0.0, 0.0)),
        point_key(
            120_000,
            (1.0, 0.0),
            Interpolation::Linear,
            (0.0, 0.0),
            (0.0, 0.5),
        ),
    ]);
    let mut cut = arc.clone();
    assert_eq!(
        insert_point_key(&mut cut, MediaTime(72_000), 1.0),
        Err(CurveError::OffThePath)
    );
    assert_eq!(cut, arc);
}

#[test]
fn a_position_key_cut_before_an_end_overshoot_keeps_the_path() {
    let arc = AnimatedPoint::keyed(vec![
        point_key(
            0,
            (0.0, 0.0),
            timing(0.25, 0.0, 0.75, 1.5),
            (0.0, 0.5),
            (0.0, 0.0),
        ),
        point_key(
            120_000,
            (1.0, 0.0),
            Interpolation::Linear,
            (0.0, 0.0),
            (0.0, 0.5),
        ),
    ]);
    let moved = moved_by_a_position_cut(&arc, 30_000);
    assert!(moved.is_empty(), "ticks, original and cut: {moved:?}");
}

#[test]
fn a_position_key_on_a_straight_or_held_segment_adds_no_tangents() {
    let straight = AnimatedPoint::keyed(vec![
        point_key(0, (0.0, 0.0), Interpolation::Linear, (0.0, 0.0), (0.0, 0.0)),
        point_key(100, (1.0, 0.5), Interpolation::Hold, (0.0, 0.0), (0.0, 0.0)),
        point_key(
            200,
            (0.0, 1.0),
            Interpolation::Linear,
            (0.0, 0.0),
            (0.0, 0.0),
        ),
    ]);
    let mut cut = straight.clone();
    insert_point_key(&mut cut, MediaTime(25), 1.0).expect("a straight segment");
    let added = &point_keys(&cut)[1];
    assert_eq!(added.value, Vec2::new(0.25, 0.125));
    assert!(
        point_keys(&cut)
            .iter()
            .all(|key| { key.out_tangent.is_zero() && key.in_tangent.is_zero() })
    );
    insert_point_key(&mut cut, MediaTime(150), 1.0).expect("a held segment");
    let held = &point_keys(&cut)[3];
    assert_eq!(held.value, Vec2::new(1.0, 0.5));
    assert_eq!(held.interpolation, Interpolation::Hold);
    for tick in 0..=200 {
        assert_eq!(
            sample_point(&cut, MediaTime(tick), 1.0, &NONE),
            sample_point(&straight, MediaTime(tick), 1.0, &NONE),
            "{tick}"
        );
    }
}

#[test]
fn a_position_key_is_refused_off_the_path_and_on_a_level_part() {
    let overshooting = AnimatedPoint::keyed(vec![
        point_key(
            0,
            (0.0, 0.0),
            timing(0.3, 2.5, 0.7, 0.0),
            (0.2, 0.0),
            (0.0, 0.0),
        ),
        point_key(
            100,
            (1.0, 0.0),
            Interpolation::Linear,
            (0.0, 0.0),
            (0.0, -0.2),
        ),
    ]);
    let mut cut = overshooting.clone();
    assert_eq!(
        insert_point_key(&mut cut, MediaTime(50), 1.0),
        Err(CurveError::OffThePath)
    );
    assert_eq!(cut, overshooting);
    let mut constant = AnimatedPoint::Constant {
        value: Vec2::new(0.5, 0.5),
    };
    assert_eq!(
        insert_point_key(&mut constant, MediaTime(50), 1.0),
        Err(CurveError::NotKeyed)
    );
}

#[test]
fn a_key_without_a_value_axis_cuts_the_timing_curve_alone() {
    let ease = CubicBezier::new(0.42, 0.0, 0.58, 1.0);
    let mut animation = Animated::keyed(vec![
        Keyframe {
            time: MediaTime(0),
            value: "a".to_owned(),
            interpolation: Interpolation::CubicBezier(ease),
        },
        Keyframe {
            time: MediaTime(100),
            value: "b".to_owned(),
            interpolation: Interpolation::Linear,
        },
    ]);
    insert_eased_key(&mut animation, MediaTime(25), "between".to_owned()).expect("a cut");
    let Animated::Keyframes { keyframes, .. } = &animation else {
        panic!("a keyed value");
    };
    assert_eq!(keyframes[1].value, "between");
    let (Interpolation::CubicBezier(leading), Interpolation::CubicBezier(trailing)) =
        (&keyframes[0].interpolation, &keyframes[1].interpolation)
    else {
        panic!("two timing curves: {keyframes:?}");
    };
    let cut = ease.apply(0.25);
    for step in 0..=50 {
        let local = f64::from(step) / 50.0;
        assert!((cut * leading.apply(local) - ease.apply(0.25 * local)).abs() < 1e-6);
        let rest = cut + (1.0 - cut) * trailing.apply(local);
        assert!((rest - ease.apply(0.25 + 0.75 * local)).abs() < 1e-6);
    }
    let mut level = Animated::keyed(vec![
        Keyframe {
            time: MediaTime(0),
            value: 1_u8,
            interpolation: value(ValueBezier::unweighted(0.0, 0.0)),
        },
        Keyframe {
            time: MediaTime(100),
            value: 2_u8,
            interpolation: Interpolation::Linear,
        },
    ]);
    assert_eq!(
        insert_eased_key(&mut level, MediaTime(25), 3),
        Err(CurveError::LevelSegment)
    );
}

#[test]
fn to_value_curves_and_back_is_the_identity_where_the_keys_differ() {
    let mut seeded = Seeded(0x5eed_0102);
    let within_a_step = |back: f32, original: f32, anchor: f32| {
        (back - original).abs() <= 2.0 * f32::EPSILON * (original - anchor).abs().max(1.0)
    };
    for _ in 0..500 {
        let (x1, x2) = seeded.time_handles();
        let curve = CubicBezier::new(x1, seeded.within(-2.0, 3.0), x2, seeded.within(-2.0, 3.0));
        let original = keyed(&[
            (
                0,
                seeded.within(-10.0, 10.0),
                Interpolation::CubicBezier(curve),
            ),
            (500, seeded.within(20.0, 40.0), Interpolation::Hold),
            (900, 0.0, Interpolation::Linear),
        ]);
        let mut converted = original.clone();
        to_value_curves(&mut converted);
        assert!(matches!(
            keys_of(&converted)[0].interpolation,
            Interpolation::ValueBezier(_)
        ));
        assert_eq!(keys_of(&converted)[1].interpolation, Interpolation::Hold);
        for tick in (0..=500).step_by(7) {
            let scale = spread(&original);
            assert!((at(&converted, tick) - at(&original, tick)).abs() < 1e-6 * scale);
        }
        to_timing_curves(&mut converted).expect("keys that differ");
        let Interpolation::CubicBezier(back) = keys_of(&converted)[0].interpolation else {
            panic!("a timing curve again");
        };
        assert_eq!((back.x1, back.x2), (curve.x1, curve.x2));
        assert!(
            within_a_step(back.y1, curve.y1, 0.0) && within_a_step(back.y2, curve.y2, 1.0),
            "{curve:?} came back as {back:?}"
        );
    }
    let mut level = keyed(&[
        (0, 2.0, value(ValueBezier::unweighted(1.0, 1.0))),
        (100, 2.0, Interpolation::Linear),
    ]);
    let untouched = level.clone();
    assert_eq!(to_timing_curves(&mut level), Err(CurveError::LevelSegment));
    assert_eq!(level, untouched);
}

fn slope_keys() -> Vec<(i64, f32, Interpolation)> {
    vec![
        (0, 0.0, Interpolation::Linear),
        (100, 1.0, timing(0.42, 0.0, 0.58, 1.0)),
        (300, 4.0, Interpolation::Linear),
        (400, 2.0, Interpolation::Linear),
    ]
}

fn handles(animation: &Animated<f32>) -> Vec<(f32, f32)> {
    let keyframes = keys_of(animation);
    keyframes[..keyframes.len() - 1]
        .iter()
        .map(|key| match key.interpolation {
            Interpolation::ValueBezier(curve) => {
                assert_eq!(curve.weights(), None, "an unweighted curve");
                (curve.leave, curve.arrive)
            }
            ref other => panic!("a value curve: {other:?}"),
        })
        .collect()
}

#[test]
fn smooth_tangents_are_catmull_rom() {
    let mut animation = keyed(&slope_keys());
    auto_tangents(&mut animation, AutoTangent::Smooth, None);
    let slopes: [f64; 4] = [0.01, 4.0 / 300.0, 1.0 / 300.0, -0.02];
    let lengths = [100.0, 200.0, 100.0];
    for (index, (leave, arrive)) in handles(&animation).into_iter().enumerate() {
        let third = lengths[index] / 3.0;
        assert!((f64::from(leave) - slopes[index] * third).abs() < 1e-6);
        assert!((f64::from(arrive) + slopes[index + 1] * third).abs() < 1e-6);
    }
    for (index, time) in [100, 300].into_iter().enumerate() {
        let sampled = sample(&animation, &[MediaTime(time)]);
        let per_second = slopes[index + 1] * 120_000.0;
        assert!((sampled[0].velocity - per_second).abs() < 1e-3 * per_second.abs());
    }
}

#[test]
fn monotone_tangents_never_leave_the_keys_range() {
    let mut seeded = Seeded(0x5eed_0103);
    for _ in 0..200 {
        let count = seeded.whole(2, 9);
        let mut time = 0;
        let points: Vec<_> = (0..count)
            .map(|_| {
                time += seeded.whole(1, 2000);
                (time, seeded.within(-100.0, 100.0), Interpolation::Linear)
            })
            .collect();
        let mut animation = keyed(&points);
        auto_tangents(&mut animation, AutoTangent::Monotone, None);
        assert!(well_formed(&animation));
        for (index, segment) in segments(&animation).into_iter().enumerate() {
            let (low, high) = (
                segment.start.1.min(segment.end.1),
                segment.start.1.max(segment.end.1),
            );
            let (left, right) = (&keys_of(&animation)[index], &keys_of(&animation)[index + 1]);
            let Interpolation::ValueBezier(curve) = left.interpolation else {
                panic!("a value curve");
            };
            for step in 0..=256 {
                let shown = curve.value(left.value, right.value, f64::from(step) / 256.0);
                assert!(
                    shown >= low - 1e-4 && shown <= high + 1e-4,
                    "{points:?} segment {index}: {shown} outside {low}..{high}"
                );
            }
        }
    }
}

#[test]
fn flat_tangents_stop_at_every_key() {
    let mut animation = keyed(&slope_keys());
    auto_tangents(&mut animation, AutoTangent::Flat, None);
    assert_eq!(handles(&animation), [(0.0, 0.0); 3]);
    let sampled = sample(&animation, &[MediaTime(100), MediaTime(300)]);
    assert!(sampled.iter().all(|sample| sample.velocity == 0.0));
}

#[test]
fn linear_tangents_draw_straight_lines() {
    let mut animation = keyed(&slope_keys());
    let straight = keyed(
        &slope_keys()
            .into_iter()
            .map(|(time, value, _)| (time, value, Interpolation::Linear))
            .collect::<Vec<_>>(),
    );
    auto_tangents(&mut animation, AutoTangent::Linear, None);
    assert_eq!(handles(&animation).len(), 3);
    for tick in 0..=400 {
        assert!(
            (at(&animation, tick) - at(&straight, tick)).abs() < 1e-5,
            "{tick}"
        );
    }
}

#[test]
fn tangents_change_only_at_the_chosen_keys_and_leave_held_segments() {
    let mut animation = keyed(&[
        (0, 0.0, timing(0.42, 0.0, 0.58, 1.0)),
        (100, 1.0, Interpolation::Linear),
        (200, 3.0, Interpolation::Hold),
        (300, 2.0, Interpolation::Linear),
        (400, 5.0, Interpolation::Linear),
    ]);
    let before = animation.clone();
    auto_tangents(&mut animation, AutoTangent::Flat, Some(&[MediaTime(100)]));
    let keyframes = keys_of(&animation);
    let Interpolation::ValueBezier(first) = keyframes[0].interpolation else {
        panic!("the segment before the chosen key becomes a value curve");
    };
    assert!(first.leave.abs() < 1e-6, "the ease left level: {first:?}");
    assert_eq!(first.arrive.to_bits(), 0.0_f32.to_bits());
    let Interpolation::ValueBezier(second) = keyframes[1].interpolation else {
        panic!("the segment after the chosen key becomes a value curve");
    };
    assert_eq!(second.leave.to_bits(), 0.0_f32.to_bits());
    assert!((f64::from(second.arrive) + 2.0 / 3.0).abs() < 1e-6);
    assert_eq!(keyframes[2].interpolation, Interpolation::Hold);
    assert_eq!(
        keyframes[3].interpolation,
        keys_of(&before)[3].interpolation
    );

    let mut held = before.clone();
    auto_tangents(&mut held, AutoTangent::Smooth, Some(&[MediaTime(200)]));
    let Interpolation::ValueBezier(arriving) = keys_of(&held)[1].interpolation else {
        panic!("the moving side of the key becomes a value curve");
    };
    assert!((f64::from(arriving.arrive) + 2.0 / 3.0).abs() < 1e-6);
    assert_eq!(keys_of(&held)[2].interpolation, Interpolation::Hold);
}

#[test]
fn speed_and_influence_give_the_handles_of_the_formula() {
    let easy_ease = from_speed_influence(2.0, (0.0, 33.33), (0.0, 33.33));
    let reference = CubicBezier::new(0.3333, 0.0, 0.6667, 1.0);
    for step in 0..=100 {
        let progress = f64::from(step) / 100.0;
        assert!(
            (easy_ease.value(0.0, 1.0, progress) - reference.apply(progress)).abs() < 1e-4,
            "{progress}"
        );
    }
    let moving = from_speed_influence(0.5, (3.0, 20.0), (-1.0, 50.0));
    assert_eq!(moving.weights(), Some((0.2, 0.5)));
    assert!((f64::from(moving.leave) - 3.0 * 0.2 * 0.5).abs() < 1e-6);
    assert!((f64::from(moving.arrive) - 1.0 * 0.5 * 0.5).abs() < 1e-6);
    assert!((moving.end_slope(0.0, 1.0, false) / 0.5 - 3.0).abs() < 1e-5);
    assert!((moving.end_slope(0.0, 1.0, true) / 0.5 + 1.0).abs() < 1e-5);
}

#[test]
fn slopes_and_handle_points_give_the_curve_through_them() {
    let hermite = from_slopes(2.0, 1.5, -0.5);
    assert_eq!(hermite.weights(), None);
    assert!((hermite.end_slope(0.0, 1.0, false) / 2.0 - 1.5).abs() < 1e-6);
    assert!((hermite.end_slope(0.0, 1.0, true) / 2.0 + 0.5).abs() < 1e-6);

    let curve = from_handle_points((10.0, 1.0), (12.0, 4.0), (17.0, -2.0), (18.0, 3.0));
    assert_eq!(curve.weights(), Some((0.25, 0.875)));
    assert_eq!((curve.leave, curve.arrive), (3.0, -5.0));
    let animation = keyed(&[(10, 1.0, value(curve)), (18, 3.0, Interpolation::Linear)]);
    let [first, second] = segments(&animation)[0].controls.expect("a value curve");
    assert_eq!((first, second), ((12.0, 4.0), (17.0, -2.0)));
}

#[test]
fn contained_handles_keep_their_direction() {
    let long = ValueBezier::weighted(2.0, 4.0, -0.5, 3.0);
    let contained = contain(long);
    assert_eq!(contained, ValueBezier::weighted(1.0, 2.0, 0.0, 2.0));
    assert!(contained.is_valid());
    let backwards = ValueBezier::weighted(-0.5, 4.0, 1.5, 3.0);
    assert_eq!(
        contain(backwards),
        ValueBezier::weighted(0.0, 0.0, 1.0, 0.0)
    );
    for inside in [
        ValueBezier::weighted(0.25, 4.0, 0.5, 3.0),
        ValueBezier::unweighted(4.0, 3.0),
    ] {
        assert_eq!(contain(inside), inside);
    }
}

fn numeric_velocity(animation: &Animated<f32>, tick: i64, reach: i64) -> f64 {
    #[expect(clippy::cast_precision_loss, reason = "a short span of ticks")]
    let seconds = reach as f64 / 120_000.0;
    (at(animation, tick) - at(animation, tick - reach)) / seconds
}

fn slow_curve() -> Vec<(i64, f32, Interpolation)> {
    vec![
        (0, 0.0, timing(0.42, 0.0, 0.58, 1.0)),
        (120_000, 2.0, Interpolation::Linear),
        (
            240_000,
            -1.0,
            value(ValueBezier::weighted(0.25, 2.0, 0.5, -1.0)),
        ),
        (360_000, 0.5, Interpolation::Hold),
        (480_000, 3.0, value(ValueBezier::unweighted(1.0, 1.0))),
        (600_000, 1.0, Interpolation::Linear),
    ]
}

#[test]
fn velocity_is_the_change_per_second_arriving_at_the_time() {
    for before in MODES {
        for after in MODES {
            let animation = extrapolated(&slow_curve(), before, after);
            let mut seeded = Seeded(0x5eed_0104);
            let times: Vec<_> = (0..300)
                .map(|_| seeded.whole(-1_500_000, 2_100_000))
                .filter(|tick| (tick - 30).rem_euclid(120_000) > 60)
                .collect();
            let sampled = sample(
                &animation,
                &times
                    .iter()
                    .map(|tick| MediaTime(*tick))
                    .collect::<Vec<_>>(),
            );
            for (tick, sampled) in times.iter().zip(sampled) {
                assert_eq!(
                    f64::from(sampled.value).to_bits(),
                    at(&animation, *tick).to_bits()
                );
                let numeric = numeric_velocity(&animation, *tick, 30);
                assert!(
                    (sampled.velocity - numeric).abs() < 2e-2 * numeric.abs().max(1.0),
                    "{before:?} {after:?} at {tick}: {} against {numeric}",
                    sampled.velocity
                );
            }
        }
    }
}

fn corner_table() -> Interpolation {
    Interpolation::Points {
        points: vec![EasingPoint { x: 0.25, y: 1.0 }],
    }
}

#[test]
fn velocity_at_a_table_corner_is_the_one_the_curve_arrives_with() {
    let animation = keyed(&[
        (0, 0.0, corner_table()),
        (120_000, 1.0, Interpolation::Linear),
    ]);
    let velocities: Vec<f64> = sample(&animation, &[MediaTime(30_000), MediaTime(29_999)])
        .iter()
        .map(|sample| sample.velocity)
        .collect();
    assert!(
        velocities
            .iter()
            .all(|velocity| (velocity - 4.0).abs() < 1e-6),
        "at the corner and a tick before it: {velocities:?}"
    );
}

#[test]
fn velocity_just_after_a_table_corner_is_the_level_piece() {
    let animation = keyed(&[
        (0, 0.0, corner_table()),
        (120_000, 1.0, Interpolation::Linear),
    ]);
    assert_eq!(sample(&animation, &[MediaTime(30_001)])[0].velocity, 0.0);
    let mirrored = extrapolated(
        &[
            (0, 0.0, corner_table()),
            (120_000, 1.0, Interpolation::Linear),
        ],
        Extrapolation::Hold,
        Extrapolation::PingPong,
    );
    let returning = sample(&mirrored, &[MediaTime(210_000), MediaTime(210_001)]);
    assert_eq!(returning[0].velocity, 0.0, "{returning:?}");
    assert!((returning[1].velocity + 4.0).abs() < 1e-6, "{returning:?}");
}

#[test]
fn velocity_on_a_key_is_the_one_the_curve_arrives_with() {
    let animation = keyed(&slow_curve());
    let on_keys = sample(
        &animation,
        &[
            MediaTime(0),
            MediaTime(120_000),
            MediaTime(240_000),
            MediaTime(480_000),
            MediaTime(700_000),
        ],
    );
    assert_eq!(on_keys[0].velocity.to_bits(), 0.0_f64.to_bits());
    assert!(on_keys[1].velocity.abs() < 1e-9, "an ease arrives level");
    assert!(
        (on_keys[2].velocity + 3.0).abs() < 1e-9,
        "a line's own slope"
    );
    assert_eq!(on_keys[3].velocity.to_bits(), 0.0_f64.to_bits());
    assert_eq!(on_keys[4].velocity.to_bits(), 0.0_f64.to_bits());

    let upright = keyed(&[
        (0, 0.0, value(ValueBezier::weighted(0.0, 1.0, 1.0, 1.0))),
        (120_000, 1.0, Interpolation::Linear),
    ]);
    let sampled = sample(&upright, &[MediaTime(120_000)]);
    assert_eq!(sampled[0].velocity.to_bits(), (-f64::MAX).to_bits());
    let constant = Animated::Constant { value: 4.0 };
    assert_eq!(
        sample(&constant, &[MediaTime(7)]),
        [CurveSample {
            value: 4.0,
            velocity: 0.0
        }]
    );

    let turning = extrapolated(
        &slow_curve(),
        Extrapolation::PingPong,
        Extrapolation::PingPong,
    );
    let wrapped = extrapolated(&slow_curve(), Extrapolation::Repeat, Extrapolation::Repeat);
    let last_slope = sample(&animation, &[MediaTime(600_000)])[0].velocity;
    let first_slope = numeric_velocity(&animation, 40, 30);
    let turns = sample(&turning, &[MediaTime(0), MediaTime(1_200_000)]);
    assert!((turns[0].velocity + first_slope).abs() < 1e-2);
    assert!((turns[1].velocity + first_slope).abs() < 1e-2);
    let wraps = sample(
        &wrapped,
        &[MediaTime(0), MediaTime(600_000), MediaTime(1_200_000)],
    );
    assert!(
        wraps
            .iter()
            .all(|sample| sample.velocity.to_bits() == last_slope.to_bits())
    );
}

#[test]
fn the_range_of_a_curve_includes_what_it_shows_between_its_keys() {
    let curve = vec![
        (0, 0.0, timing(0.3, -0.8, 0.7, 1.9)),
        (40, 2.0, Interpolation::Linear),
        (70, -1.0, value(ValueBezier::weighted(0.25, 6.0, 0.5, -7.0))),
        (130, 0.5, Interpolation::Hold),
        (150, 3.0, value(ValueBezier::unweighted(4.0, 4.0))),
        (200, 1.0, Interpolation::Linear),
    ];
    for before in MODES {
        for after in MODES {
            let animation = extrapolated(&curve, before, after);
            for (start, end) in [
                (0, 201),
                (-450, 700),
                (20, 60),
                (135, 140),
                (-90, -10),
                (260, 500),
            ] {
                let [low, high] = range(&animation, ticks(start, end));
                let (mut least, mut greatest) = (f64::INFINITY, f64::NEG_INFINITY);
                for tick in start..end {
                    least = least.min(at(&animation, tick));
                    greatest = greatest.max(at(&animation, tick));
                }
                assert!(
                    low <= least + 1e-5 && high >= greatest - 1e-5,
                    "{before:?} {after:?} {start}..{end}: {low}..{high} misses {least}..{greatest}"
                );
                assert!(
                    least - low < 0.05 && high - greatest < 0.05,
                    "{before:?} {after:?} {start}..{end}: {low}..{high} is wider than {least}..{greatest}"
                );
            }
        }
    }
    assert_eq!(
        range(&Animated::Constant { value: 2.5 }, ticks(0, 10)),
        [2.5, 2.5]
    );
    assert_eq!(range(&keyed(&curve), ticks(40, 40)), [2.0, 2.0]);
}

#[test]
fn the_range_of_more_passes_than_keys_can_spell_is_still_bounded() {
    let wave = [
        (0, 0.0, value(ValueBezier::unweighted(3.0, 3.0))),
        (2, 1.0, Interpolation::Linear),
    ];
    let end = 1_000_000;
    for mode in [Extrapolation::Repeat, Extrapolation::PingPong] {
        let animation = extrapolated(&wave, Extrapolation::Hold, mode);
        let [low, high] = range(&animation, ticks(0, end));
        assert!((low - 0.0).abs() < 1e-9, "{mode:?}: {low}");
        assert!((2.75..3.0).contains(&high), "{mode:?}: {high}");
    }
    let climbing = extrapolated(
        &wave,
        Extrapolation::RepeatOffset,
        Extrapolation::RepeatOffset,
    );
    let [low, high] = range(&climbing, ticks(-end, end));
    assert!(low <= at(&climbing, -end) && low > at(&climbing, -end) - 0.5);
    assert!(high >= at(&climbing, end - 1) && high < at(&climbing, end - 1) + 0.5);
}

fn stepped_curve() -> Vec<(i64, f32, Interpolation)> {
    vec![
        (
            100,
            0.5,
            Interpolation::Steps(Steps {
                count: 3,
                position: StepPosition::Start,
            }),
        ),
        (
            105,
            2.0,
            Interpolation::Points {
                points: vec![
                    EasingPoint { x: 0.25, y: 1.5 },
                    EasingPoint { x: 0.625, y: -0.5 },
                ],
            },
        ),
        (
            110,
            0.25,
            Interpolation::Steps(Steps {
                count: 2,
                position: StepPosition::None,
            }),
        ),
        (112, 3.0, Interpolation::Linear),
    ]
}

fn short_curve() -> Vec<(i64, f32, Interpolation)> {
    vec![
        (100, 0.5, timing(0.42, 0.0, 0.58, 1.0)),
        (104, 2.0, Interpolation::Hold),
        (105, -1.0, Interpolation::Hold),
        (
            108,
            0.25,
            value(ValueBezier::weighted(0.25, 1.0, 0.5, -1.5)),
        ),
        (110, 1.5, Interpolation::Linear),
        (112, 3.0, Interpolation::Linear),
    ]
}

#[test]
fn materialized_extrapolation_samples_as_the_live_one() {
    for (curve, before, after) in [short_curve(), stepped_curve()]
        .iter()
        .flat_map(|curve| MODES.map(|before| MODES.map(|after| (curve, before, after))))
        .flatten()
    {
        {
            let live = extrapolated(curve, before, after);
            let mut spelled = live.clone();
            materialize(&mut spelled, ticks(64, 149)).expect("a few passes");
            let Animated::Keyframes {
                keyframes,
                before: spelled_before,
                after: spelled_after,
            } = &spelled
            else {
                panic!("a keyed value");
            };
            assert_eq!(
                (*spelled_before, *spelled_after),
                (Extrapolation::Hold, Extrapolation::Hold)
            );
            assert!(well_formed(&spelled), "{before:?} {after:?}: {spelled:?}");
            for key in keyframes {
                assert_eq!(
                    f64::from(key.value).to_bits(),
                    at(&live, key.time.ticks()).to_bits(),
                    "{before:?} {after:?}: the key at {:?}",
                    key.time
                );
            }
            let scale = (at(&live, 64).abs()).max(at(&live, 148).abs()).max(3.0);
            for tick in 64..149 {
                assert!(
                    (at(&spelled, tick) - at(&live, tick)).abs() < 1e-6 * scale,
                    "{before:?} {after:?} at {tick}: {} {}",
                    at(&spelled, tick),
                    at(&live, tick)
                );
            }
        }
    }
}

#[test]
fn materialized_copies_of_a_repeat_are_the_same_bits() {
    let stepped = vec![
        (100, 0.5, Interpolation::Linear),
        (104, 2.0, Interpolation::Hold),
        (108, 0.25, value(ValueBezier::unweighted(1.0, -1.5))),
        (111, 1.5, Interpolation::Hold),
        (112, 3.0, Interpolation::Linear),
    ];
    for mode in [Extrapolation::Repeat, Extrapolation::RepeatOffset] {
        let live = extrapolated(&stepped, mode, mode);
        let mut spelled = live.clone();
        materialize(&mut spelled, ticks(64, 149)).expect("a few passes");
        for tick in 64..149 {
            assert_eq!(
                at(&spelled, tick).to_bits(),
                at(&live, tick).to_bits(),
                "{mode:?} at {tick}"
            );
        }
    }
}

#[test]
fn materialized_long_periods_stay_within_rounding() {
    let mut seeded = Seeded(0x5eed_0105);
    for case in 0..40 {
        let count = seeded.whole(2, 7);
        let points = seeded.animation(count, 5000);
        let (first, last) = (points[0].0, points[points.len() - 1].0);
        let (before, after) = (MODES[case % 5], MODES[(case / 5) % 5]);
        let live = extrapolated(&points, before, after);
        let period = last - first;
        let (start, end) = (first - 3 * period - 17, last + 3 * period + 17);
        let mut spelled = live.clone();
        materialize(&mut spelled, ticks(start, end)).expect("a few passes");
        assert!(well_formed(&spelled), "{spelled:?}");
        let [low, high] = range(&live, ticks(start, end));
        let scale = (high - low).max(1.0);
        for _ in 0..1000 {
            let tick = seeded.whole(start, end);
            assert!(
                (at(&spelled, tick) - at(&live, tick)).abs() < 1e-6 * scale,
                "{live:?} at {tick}: {} {}",
                at(&spelled, tick),
                at(&live, tick)
            );
        }
    }
}

#[test]
fn materialize_leaves_alone_what_the_range_does_not_reach() {
    let live = extrapolated(
        &short_curve(),
        Extrapolation::Repeat,
        Extrapolation::PingPong,
    );
    let mut inside = live.clone();
    materialize(&mut inside, ticks(100, 113)).expect("nothing to spell");
    assert_eq!(inside, live);
    let mut after_only = live.clone();
    materialize(&mut after_only, ticks(105, 130)).expect("one side");
    let Animated::Keyframes { before, after, .. } = &after_only else {
        panic!("a keyed value");
    };
    assert_eq!(
        (*before, *after),
        (Extrapolation::Repeat, Extrapolation::Hold)
    );
    for tick in 105..130 {
        assert!(
            (at(&after_only, tick) - at(&live, tick)).abs() < 1e-5,
            "{tick}"
        );
    }
    for after in [Extrapolation::Repeat, Extrapolation::RepeatOffset] {
        let wrapping = extrapolated(&short_curve(), Extrapolation::PingPong, after);
        let mut untouched = wrapping.clone();
        materialize(&mut untouched, ticks(100, 112)).expect("nothing to spell");
        assert_eq!(untouched, wrapping);
        let mut before_only = wrapping.clone();
        materialize(&mut before_only, ticks(70, 112)).expect("one side");
        let Animated::Keyframes {
            keyframes,
            before,
            after: kept,
        } = &before_only
        else {
            panic!("a keyed value");
        };
        assert_eq!((*before, *kept), (Extrapolation::Hold, after));
        assert_eq!(
            keyframes.last(),
            keys_of(&wrapping).last(),
            "the last key keeps the value its segment ends at"
        );
        for tick in 70..112 {
            assert!(
                (at(&before_only, tick) - at(&wrapping, tick)).abs() < 1e-5,
                "{after:?} at {tick}"
            );
        }
    }
    let mut constant = Animated::Constant { value: 1.0 };
    materialize(&mut constant, ticks(0, 10)).expect("nothing keyed");
    assert_eq!(constant, Animated::Constant { value: 1.0 });
}

#[test]
fn materialize_refuses_past_the_key_limit() {
    let live = extrapolated(
        &[
            (0, 0.0, Interpolation::Linear),
            (1, 1.0, Interpolation::Linear),
        ],
        Extrapolation::Hold,
        Extrapolation::PingPong,
    );
    let mut spelled = live.clone();
    assert_eq!(
        materialize(&mut spelled, ticks(0, 200_000)),
        Err(CurveError::TooManyKeys)
    );
    assert_eq!(spelled, live);
    let mut reachable = live.clone();
    materialize(&mut reachable, ticks(0, 50_000)).expect("under the limit");
    assert!(keys_of(&reachable).len() <= MAX_KEYFRAMES);
}

#[test]
fn keys_within_a_range_show_the_same_once_the_range_is_applied() {
    use alpha2_model::Domain;
    let mut seeded = Seeded(0x5eed_0106);
    let mut rewritten = 0;
    for case in 0..400 {
        let domain = match case % 3 {
            0 => Domain::PAN,
            1 => Domain::new(0.0, f32::INFINITY),
            _ => Domain::new(-0.25, 0.5),
        };
        let count = seeded.whole(2, 7);
        let mut time = seeded.whole(-50, 50);
        let points: Vec<_> = (0..count)
            .map(|_| {
                time += seeded.whole(1, 400);
                let interpolation = match seeded.interpolation() {
                    Interpolation::ValueBezier(curve) => value(ValueBezier {
                        leave: curve.leave / 40.0,
                        arrive: curve.arrive / 40.0,
                        ..curve
                    }),
                    other => other,
                };
                (time, seeded.within(-2.0, 2.0), interpolation)
            })
            .collect();
        let old = keyed(&points);
        let within = keyed_from(keys_within(keys_of(&old), domain));
        assert!(well_formed(&within), "{within:?}");
        assert!(
            keys_of(&within)
                .iter()
                .all(|key| domain.contains(key.value)),
            "{old:?} became {within:?}"
        );
        rewritten += usize::from(within != old);
        let (first, last) = (points[0].0, points[points.len() - 1].0);
        for tick in first - 3..=last + 3 {
            let clamp = |value: f64| value.clamp(f64::from(domain.min), f64::from(domain.max));
            let (shown, kept) = (clamp(at(&old, tick)), clamp(at(&within, tick)));
            assert!(
                (shown - kept).abs() < 2e-6,
                "{old:?} within {domain:?} at {tick}: {shown} {kept}\n{within:?}"
            );
        }
    }
    assert!(rewritten > 200, "{rewritten} curves left their range");
    let inside = keyed(&[
        (0, 0.25, timing(0.3, -2.0, 0.7, 3.0)),
        (100, 0.75, Interpolation::Linear),
    ]);
    assert_eq!(
        keyed_from(keys_within(keys_of(&inside), Domain::UNIT)),
        inside,
        "keys inside the range are left alone, whatever the curve between them does"
    );
}

#[test]
fn inserting_a_key_in_steps_and_tables_writes_what_each_shows() {
    let stepped = keyed(&[
        (
            0,
            0.0,
            Interpolation::Steps(Steps {
                count: 4,
                position: StepPosition::End,
            }),
        ),
        (100, 4.0, Interpolation::Linear),
    ]);
    let mut cut = stepped.clone();
    insert_key(&mut cut, MediaTime(60), Domain::ANY).expect("a time between two keys");
    let held: Vec<(i64, f32)> = keys_of(&cut)
        .iter()
        .map(|key| (key.time.ticks(), key.value))
        .collect();
    assert_eq!(
        held,
        [
            (0, 0.0),
            (25, 1.0),
            (50, 2.0),
            (60, 2.0),
            (75, 3.0),
            (100, 4.0)
        ]
    );
    assert!(
        keys_of(&cut)[..5]
            .iter()
            .all(|key| key.interpolation == Interpolation::Hold)
    );
    for tick in 0..=100 {
        assert_eq!(
            at(&cut, tick).to_bits(),
            at(&stepped, tick).to_bits(),
            "{tick}"
        );
    }
    assert_eq!(segments(&stepped)[0].kind, SegmentKind::Steps);

    let table = Interpolation::Points {
        points: vec![
            EasingPoint { x: 0.25, y: 1.5 },
            EasingPoint { x: 0.5, y: -0.5 },
            EasingPoint { x: 0.75, y: 1.0 },
        ],
    };
    let listed = keyed(&[(0, 1.0, table), (400, 3.0, Interpolation::Linear)]);
    assert_eq!(segments(&listed)[0].kind, SegmentKind::Points);
    assert_eq!(range(&listed, ticks(0, 401)), [0.0, 4.0]);
    let velocity = sample(&listed, &[MediaTime(50), MediaTime(150), MediaTime(400)]);
    assert!((velocity[0].velocity - 3600.0).abs() < 1e-6);
    assert!((velocity[1].velocity + 4800.0).abs() < 1e-6);
    assert!(velocity[2].velocity.abs() < 1e-6);
    let mut cut = listed.clone();
    insert_key(&mut cut, MediaTime(150), Domain::ANY).expect("a time between two keys");
    assert_eq!(keys_of(&cut).len(), 3);
    let tables: Vec<usize> = keys_of(&cut)[..2]
        .iter()
        .map(|key| match &key.interpolation {
            Interpolation::Points { points } => points.len(),
            other => panic!("a table: {other:?}"),
        })
        .collect();
    assert_eq!(tables, [1, 2]);
    let mut level = listed.clone();
    insert_key(&mut level, MediaTime(300), Domain::ANY).expect("a part that ends level");
    assert!(
        keys_of(&level)
            .iter()
            .any(|key| key.interpolation == Interpolation::Linear),
        "a part between equal values is written as straight lines: {level:?}"
    );
    for tick in 0..=400 {
        assert!((at(&cut, tick) - at(&listed, tick)).abs() < 1e-5, "{tick}");
        assert!(
            (at(&level, tick) - at(&listed, tick)).abs() < 1e-5,
            "{tick}"
        );
    }
    let mut converted = listed.clone();
    to_value_curves(&mut converted);
    assert_eq!(converted, listed, "a table is not a single curve");
    auto_tangents(&mut converted, AutoTangent::Smooth, None);
    assert_eq!(converted, listed);
}

#[test]
fn a_key_without_a_value_axis_cuts_a_table_and_refuses_a_staircase() {
    let table = Interpolation::Points {
        points: vec![
            EasingPoint { x: 0.25, y: 0.75 },
            EasingPoint { x: 0.75, y: 0.5 },
        ],
    };
    let words = |interpolation: Interpolation| {
        Animated::keyed(vec![
            Keyframe {
                time: MediaTime(0),
                value: 1_u8,
                interpolation,
            },
            Keyframe {
                time: MediaTime(100),
                value: 2_u8,
                interpolation: Interpolation::Linear,
            },
        ])
    };
    let mut cut = words(table.clone());
    insert_eased_key(&mut cut, MediaTime(50), 3).expect("a cut");
    let Animated::Keyframes { keyframes, .. } = &cut else {
        panic!("a keyed value");
    };
    let amount = |progress: f64| {
        let SegmentShape::Amount(amount) = table.shape(progress) else {
            panic!("an amount");
        };
        amount
    };
    let middle = amount(0.5);
    for (key, start, low, high) in [
        (&keyframes[0], 0.0, 0.0, middle),
        (&keyframes[1], 0.5, middle, 1.0),
    ] {
        for step in 0..=20 {
            let local = f64::from(step) / 20.0;
            let SegmentShape::Amount(part) = key.interpolation.shape(local) else {
                panic!("an amount");
            };
            assert!((low + (high - low) * part - amount(start + 0.5 * local)).abs() < 1e-6);
        }
    }
    let mut stepped = words(Interpolation::Steps(Steps {
        count: 4,
        position: StepPosition::End,
    }));
    assert_eq!(
        insert_eased_key(&mut stepped, MediaTime(50), 3),
        Err(CurveError::LevelSegment)
    );
}

mod path_keys {
    use super::*;
    use alpha2_model::{DataBinding, MotionPath, Path, PathVertex, Subpath};

    const ASPECT: f64 = 16.0 / 9.0;
    const END: i64 = 120_000;

    fn vertex(point: (f32, f32), in_tangent: (f32, f32), out_tangent: (f32, f32)) -> PathVertex {
        PathVertex {
            point: Vec2::new(point.0, point.1),
            in_tangent: Vec2::new(in_tangent.0, in_tangent.1),
            out_tangent: Vec2::new(out_tangent.0, out_tangent.1),
        }
    }

    fn motion(closed: bool, distance: Animated<f32>) -> MotionPath {
        MotionPath {
            path: Path {
                subpaths: vec![Subpath {
                    closed,
                    vertices: vec![
                        vertex((0.1, 0.2), (0.0, 0.0), (0.3, -0.1)),
                        vertex((0.6, 0.7), (-0.1, -0.2), (0.0, 0.0)),
                        vertex((0.9, 0.3), (0.0, 0.0), (0.05, -0.2)),
                    ],
                }],
            },
            distance,
        }
    }

    fn on_screen(position: &AnimatedPoint, tick: i64) -> (f64, f64) {
        let point = sample_point(position, MediaTime(tick), ASPECT, &NONE);
        (f64::from(point.x) * ASPECT, f64::from(point.y))
    }

    fn apart(a: (f64, f64), b: (f64, f64)) -> f64 {
        libm::hypot(a.0 - b.0, a.1 - b.1)
    }

    fn traced(name: &str, motion: &MotionPath, range: TimeRange) -> AnimatedPoint {
        let keys = path_to_keys(motion, range, ASPECT).expect("keys");
        let original = AnimatedPoint::Path(Box::new(motion.clone()));
        let mut ticks: Vec<i64> = (range.start().ticks()..range.end().ticks())
            .step_by(331)
            .collect();
        if let AnimatedPoint::Keyframes { keyframes, .. } = &keys {
            for key in keyframes {
                let tick = key.time.ticks();
                ticks.extend([tick - 1, tick, tick + 1]);
            }
        }
        ticks.retain(|tick| range.contains(MediaTime(*tick)));
        let (mut miss, mut tick_travel) = (0.0_f64, 0.0_f64);
        for tick in ticks {
            let want = on_screen(&original, tick);
            miss = miss.max(apart(want, on_screen(&keys, tick)));
            tick_travel = tick_travel.max(apart(want, on_screen(&original, tick + 1)));
        }
        assert!(
            miss <= tick_travel + 1e-6,
            "{name}: off by {miss}, a tick travels {tick_travel}"
        );
        keys
    }

    fn whole() -> TimeRange {
        TimeRange::new(MediaTime(0), MediaTime(END)).expect("a range")
    }

    #[test]
    fn keys_go_round_a_loop_that_ends_where_it_starts() {
        let distance = keyed(&[
            (0, 0.0, Interpolation::Linear),
            (END, 1.0, Interpolation::Hold),
        ]);
        let along = |vertices: Vec<PathVertex>| {
            let mut path = motion(false, distance.clone());
            path.path.subpaths[0].vertices = vertices;
            path
        };
        traced(
            "an open petal",
            &along(vec![
                vertex((0.5, 0.5), (0.0, 0.0), (-0.3, -0.5)),
                vertex((0.501, 0.5), (0.3, -0.5), (0.0, 0.0)),
            ]),
            whole(),
        );
        traced(
            "a loop in a line",
            &along(vec![
                vertex((0.2, 0.5), (0.0, 0.0), (0.1, 0.0)),
                vertex((0.5, 0.5), (-0.1, 0.0), (0.3, -0.5)),
                vertex((0.5, 0.5), (-0.3, -0.5), (0.1, 0.0)),
                vertex((0.8, 0.5), (-0.1, 0.0), (0.0, 0.0)),
            ]),
            whole(),
        );
        traced(
            "a petal",
            &along(vec![
                vertex((0.5, 0.5), (0.0, 0.0), (-0.3, -0.5)),
                vertex((0.5, 0.5), (0.3, -0.5), (0.0, 0.0)),
            ]),
            whole(),
        );
    }

    #[test]
    fn keys_stay_where_the_path_or_the_distance_stands_still() {
        let still = motion(
            false,
            keyed(&[
                (0, 0.25, Interpolation::Linear),
                (END / 2, 0.25, Interpolation::Linear),
                (END, 0.5, Interpolation::Hold),
            ]),
        );
        let AnimatedPoint::Keyframes { keyframes, .. } =
            path_to_keys(&still, whole(), ASPECT).expect("keys")
        else {
            panic!("keyed");
        };
        assert_eq!(keyframes[0].interpolation, Interpolation::Hold);

        let mut point = motion(
            false,
            keyed(&[
                (0, 0.0, Interpolation::Linear),
                (END, 1.0, Interpolation::Hold),
            ]),
        );
        point.path.subpaths[0].vertices = vec![
            vertex((0.5, 0.5), (0.0, 0.0), (0.0, 0.0)),
            vertex((0.5, 0.5), (0.0, 0.0), (0.0, 0.0)),
        ];
        let keys = path_to_keys(&point, whole(), ASPECT).expect("keys");
        for tick in (0..=END).step_by(997) {
            let at = sample_point(&keys, MediaTime(tick), ASPECT, &NONE);
            assert_eq!(at, Vec2::new(0.5, 0.5), "{tick}");
        }
    }

    #[test]
    fn keys_trace_the_path_at_its_speed() {
        let overshoot = CubicBezier::new(0.3, -0.6, 0.7, 1.6);
        let distances = [
            (
                "linear",
                keyed(&[
                    (0, 0.0, Interpolation::Linear),
                    (END, 1.0, Interpolation::Hold),
                ]),
            ),
            (
                "an overshooting timing curve",
                keyed(&[
                    (0, 0.0, Interpolation::CubicBezier(overshoot)),
                    (END, 1.0, Interpolation::Hold),
                ]),
            ),
            (
                "a value curve out and back",
                keyed(&[
                    (
                        0,
                        0.3,
                        Interpolation::ValueBezier(ValueBezier::unweighted(0.9, 0.9)),
                    ),
                    (END, 0.3, Interpolation::Hold),
                ]),
            ),
            (
                "a table that turns",
                keyed(&[
                    (
                        0,
                        0.1,
                        Interpolation::Points {
                            points: vec![
                                EasingPoint { x: 0.3, y: 1.2 },
                                EasingPoint { x: 0.6, y: 0.4 },
                            ],
                        },
                    ),
                    (END, 0.9, Interpolation::Hold),
                ]),
            ),
            (
                "steps then a hold",
                keyed(&[
                    (
                        0,
                        0.0,
                        Interpolation::Steps(Steps {
                            count: 3,
                            position: StepPosition::End,
                        }),
                    ),
                    (60_000, 0.8, Interpolation::Hold),
                    (90_000, 0.2, Interpolation::Linear),
                    (END, 0.4, Interpolation::Hold),
                ]),
            ),
        ];
        for (name, distance) in distances {
            traced(name, &motion(false, distance), whole());
        }
    }

    #[test]
    fn a_closed_path_wraps_and_a_repeat_is_written_out() {
        let distance = extrapolated(
            &[
                (0, -0.25, Interpolation::Linear),
                (40_000, 1.5, Interpolation::Hold),
            ],
            Extrapolation::Hold,
            Extrapolation::PingPong,
        );
        let keys = traced("ping pong", &motion(true, distance), whole());
        let AnimatedPoint::Keyframes { before, after, .. } = keys else {
            panic!("keys");
        };
        assert_eq!((before, after), (Extrapolation::Hold, Extrapolation::Hold));
    }

    #[test]
    fn keys_fall_on_the_vertices_and_the_ends() {
        let linear = keyed(&[
            (0, 0.0, Interpolation::Linear),
            (END, 1.0, Interpolation::Hold),
        ]);
        let keys = traced("linear", &motion(false, linear), whole());
        let AnimatedPoint::Keyframes { keyframes, .. } = keys else {
            panic!("keys");
        };
        let values: Vec<(f32, f32)> = keyframes
            .iter()
            .map(|key| (key.value.x, key.value.y))
            .collect();
        assert_eq!(values.len(), 3, "{values:?}");
        assert_eq!(values[0], (0.1, 0.2));
        assert!(
            (values[1].0 - 0.6).abs() < 1e-4 && (values[1].1 - 0.7).abs() < 1e-4,
            "{values:?}"
        );
        assert_eq!(values[2], (0.9, 0.3));
        assert!(keyframes[1].out_tangent.is_zero() && keyframes[2].in_tangent.is_zero());
        assert!(!keyframes[0].out_tangent.is_zero() && !keyframes[1].in_tangent.is_zero());
    }

    #[test]
    fn a_distance_round_a_closed_path_too_often_is_refused() {
        let spinning = keyed(&[
            (0, 0.0, Interpolation::Linear),
            (END, 1e9, Interpolation::Hold),
        ]);
        assert_eq!(
            path_to_keys(&motion(true, spinning), whole(), ASPECT),
            Err(CurveError::TooManyKeys)
        );
    }

    #[test]
    fn a_constant_distance_is_a_constant_position_and_data_is_refused() {
        let held = path_to_keys(
            &motion(false, Animated::Constant { value: 0.0 }),
            whole(),
            ASPECT,
        );
        assert_eq!(
            held,
            Ok(AnimatedPoint::Constant {
                value: Vec2::new(0.1, 0.2)
            })
        );
        let bound = Animated::Data(Box::new(
            serde_json::from_str::<DataBinding>(r#"{ "data": "d", "channel": "x" }"#)
                .expect("a binding"),
        ));
        assert_eq!(
            path_to_keys(&motion(false, bound), whole(), ASPECT),
            Err(CurveError::NotKeyed)
        );
    }
}

const WIDE: f64 = 16.0 / 9.0;
const LINEAR_ENDS: (Extrapolation, Extrapolation) = (Extrapolation::Linear, Extrapolation::Linear);

fn upright_segments() -> [(&'static str, Interpolation, usize); 6] {
    [
        ("upright at its end", timing(0.55, 0.0, 1.0, 0.45), 1),
        ("upright at its start", timing(0.0, 0.55, 0.45, 1.0), 1),
        ("upright at both", timing(0.0, 0.55, 1.0, 0.45), 2),
        (
            "a value curve upright at its end",
            value(ValueBezier::weighted(0.5, 0.2, 1.0, -0.6)),
            1,
        ),
        (
            "a value curve upright at its start",
            value(ValueBezier::weighted(0.0, 0.7, 0.5, 0.0)),
            1,
        ),
        ("upright at neither", timing(0.3, 0.1, 0.8, 0.9), 0),
    ]
}

#[test]
fn an_inserted_key_keeps_the_lines_after_upright_ends() {
    for (case, interpolation, lines) in upright_segments() {
        for (from, to) in [(0.0, 1.0), (4.0, -3.0)] {
            let keys = [
                (100_000, from, interpolation.clone()),
                (200_000, to, Interpolation::Linear),
            ];
            let before = extrapolated(&keys, LINEAR_ENDS.0, LINEAR_ENDS.1);
            let mut after = before.clone();
            insert_key(&mut after, MediaTime(150_000), Domain::ANY).expect("a cut");
            assert_eq!(keys_of(&after).len(), 3 + lines, "{case}");
            assert!(well_formed(&after));
            for step in -200..=500 {
                let tick = step * 1_000;
                let (was, is) = (at(&before, tick), at(&after, tick));
                assert!(
                    (was - is).abs() <= 1e-5 * was.abs().max(1.0),
                    "{case} at {tick}: {was} became {is}"
                );
            }
        }
    }
}

#[test]
fn a_key_outside_an_upright_end_is_added_only_where_it_fits() {
    let upright = timing(0.55, 0.0, 1.0, 0.45);
    let keys = |before, after| {
        extrapolated(
            &[
                (0, 0.0, upright.clone()),
                (100_000, 1.0, Interpolation::Linear),
            ],
            before,
            after,
        )
    };
    let inserted = |mut animation: Animated<f32>, domain| {
        let before = animation.clone();
        let result = insert_key(&mut animation, MediaTime(50_000), domain);
        assert!(result.is_ok() || animation == before);
        result.map(|()| keys_of(&animation).len())
    };
    let (hold, linear) = (Extrapolation::Hold, Extrapolation::Linear);
    assert_eq!(inserted(keys(hold, linear), Domain::ANY), Ok(4));
    assert_eq!(inserted(keys(linear, hold), Domain::UNIT), Ok(3));
    assert_eq!(
        inserted(keys(hold, linear), Domain::UNIT),
        Err(CurveError::OutsideRange)
    );
    for repeating in [
        Extrapolation::Repeat,
        Extrapolation::RepeatOffset,
        Extrapolation::PingPong,
    ] {
        assert_eq!(
            inserted(keys(repeating, linear), Domain::ANY),
            Err(CurveError::OutsideRange)
        );
        assert_eq!(inserted(keys(repeating, hold), Domain::ANY), Ok(3));
    }
    let mut full = (0..MAX_KEYFRAMES - 1)
        .map(|index| {
            (
                i64::try_from(index).expect("small") * 10,
                0.0,
                Interpolation::Linear,
            )
        })
        .collect::<Vec<_>>();
    let last = full.len() - 1;
    full[last].1 = 1.0;
    full[last - 1].2 = upright.clone();
    let mut full = extrapolated(&full, hold, linear);
    let time = MediaTime(i64::try_from(last).expect("small") * 10 - 5);
    assert_eq!(
        insert_key(&mut full, time, Domain::ANY),
        Err(CurveError::TooManyKeys)
    );
    assert_eq!(keys_of(&full).len(), MAX_KEYFRAMES - 1);
}

#[test]
fn an_inserted_position_key_keeps_the_lines_after_upright_ends() {
    let key = |time, x, y, interpolation, leave: (f32, f32), arrive: (f32, f32)| PointKeyframe {
        time: MediaTime(time),
        value: Vec2::new(x, y),
        interpolation,
        out_tangent: Vec2::new(leave.0, leave.1),
        in_tangent: Vec2::new(arrive.0, arrive.1),
    };
    for (case, interpolation, lines) in upright_segments() {
        if matches!(interpolation, Interpolation::ValueBezier(_)) {
            continue;
        }
        for bend in [0.0, 0.4] {
            let before = AnimatedPoint::Keyframes {
                keyframes: vec![
                    key(
                        100_000,
                        0.1,
                        0.2,
                        interpolation.clone(),
                        (0.0, bend),
                        (bend, 0.1),
                    ),
                    key(
                        200_000,
                        0.7,
                        0.9,
                        Interpolation::Linear,
                        (0.3, bend),
                        (-bend, 0.0),
                    ),
                ],
                before: Extrapolation::Linear,
                after: Extrapolation::Linear,
            };
            let mut after = before.clone();
            insert_point_key(&mut after, MediaTime(150_000), WIDE).expect("a cut");
            let AnimatedPoint::Keyframes { keyframes, .. } = &after else {
                panic!("still keyed");
            };
            assert_eq!(keyframes.len(), 3 + lines, "{case}");
            for step in -200..=500 {
                let time = MediaTime(step * 1_000);
                let was = sample_point(&before, time, WIDE, &NONE);
                let is = sample_point(&after, time, WIDE, &NONE);
                let apart = (was.x - is.x).abs().max((was.y - is.y).abs());
                assert!(
                    apart < 2e-4,
                    "{case}, {bend} at {step}: {was:?} became {is:?}"
                );
            }
        }
    }
}
