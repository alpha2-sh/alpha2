use alpha2_model::{
    CubicBezier, EasingPoint, Extrapolation, Interpolation, StepPosition, Steps, TimeKeyframe,
    TimeMap, ValueBezier,
};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};

use crate::curves::{AutoTangent, CurveError, from_slopes};
use crate::{
    Direction, TimeCurve, clip_stretches, insert_time_key, sample_time_curve, time_auto_tangents,
};

const ENDS: [Extrapolation; 5] = [
    Extrapolation::Hold,
    Extrapolation::Linear,
    Extrapolation::Repeat,
    Extrapolation::RepeatOffset,
    Extrapolation::PingPong,
];

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime(start), MediaTime(end)).expect("ordered range")
}

fn rate() -> FrameRate {
    FrameRate::new(30, 1).expect("rate")
}

fn key(time: i64, source_time: i64, interpolation: Interpolation) -> TimeKeyframe {
    TimeKeyframe {
        time: MediaTime(time),
        source_time: MediaTime(source_time),
        interpolation,
    }
}

fn curve(keyframes: Vec<TimeKeyframe>) -> TimeMap {
    TimeMap::Curve {
        keyframes,
        before: Extrapolation::Hold,
        after: Extrapolation::Hold,
    }
}

fn keys(map: &TimeMap) -> &[TimeKeyframe] {
    let TimeMap::Curve { keyframes, .. } = map else {
        panic!("a curve");
    };
    keyframes
}

fn shown(map: &TimeMap, tick: i64) -> i64 {
    TimeCurve::of(map)
        .expect("a curve")
        .shown(tick)
        .expect("a tick")
}

fn kinds() -> Vec<Interpolation> {
    let steps = |position| Interpolation::Steps(Steps { count: 7, position });
    let table = |points: &[(f32, f32)]| Interpolation::Points {
        points: points
            .iter()
            .map(|(x, y)| EasingPoint { x: *x, y: *y })
            .collect(),
    };
    vec![
        Interpolation::Linear,
        Interpolation::Hold,
        steps(StepPosition::Start),
        steps(StepPosition::End),
        steps(StepPosition::None),
        steps(StepPosition::Both),
        Interpolation::CubicBezier(CubicBezier::new(0.42, 0.0, 0.58, 1.0)),
        Interpolation::CubicBezier(CubicBezier::new(0.3, 2.5, 0.7, 0.0)),
        Interpolation::CubicBezier(CubicBezier::new(0.3, -0.6, 0.7, 1.6)),
        table(&[(0.3, 0.1), (0.8, 0.95)]),
        table(&[(0.25, 1.5), (0.625, -0.5)]),
        Interpolation::ValueBezier(ValueBezier::unweighted(30_000.0, -2_000.0)),
        Interpolation::ValueBezier(ValueBezier::unweighted(-90_000.0, -120_000.0)),
        Interpolation::ValueBezier(ValueBezier::weighted(0.2, 5_000.0, 0.6, 40_000.0)),
    ]
}

#[test]
fn an_inserted_key_leaves_every_instant_within_a_tick() {
    let (first, middle, last) = (0, 9_001, 12_000);
    let all = range(i64::MIN / 4, i64::MAX / 4);
    for kind in kinds() {
        for (from, to) in [(10_000, 250_007), (250_007, 10_000), (10_000, 10_000)] {
            let before = curve(vec![
                key(first, from, kind.clone()),
                key(middle, to, Interpolation::Linear),
                key(last, 77_777, Interpolation::Linear),
            ]);
            for time in [1, 17, 3_000, 4_500, 4_501, 6_001, 9_000, 9_002, 11_999] {
                let mut after = before.clone();
                assert_eq!(insert_time_key(&mut after, MediaTime(time), all), Ok(()));
                assert_eq!(after.problem(range(first, last), all), None);
                assert!(keys(&after).len() > keys(&before).len());
                let added = keys(&after)
                    .iter()
                    .find(|key| key.time == MediaTime(time))
                    .expect("a keyframe at the time");
                assert_eq!(
                    added.source_time.ticks(),
                    shown(&before, time),
                    "{kind:?} from {from} to {to} at {time}"
                );
                for tick in first..=last {
                    let moved = shown(&after, tick) - shown(&before, tick);
                    assert!(
                        moved.abs() <= 1,
                        "{kind:?} from {from} to {to}: a keyframe at {time} moves {tick} by {moved}"
                    );
                }
            }
            for time in [first, middle, last] {
                let mut after = before.clone();
                assert_eq!(insert_time_key(&mut after, MediaTime(time), all), Ok(()));
                assert_eq!(after, before);
            }
        }
    }
}

#[test]
fn a_time_outside_the_keys_takes_no_key() {
    for before in ENDS {
        for after in ENDS {
            let map = TimeMap::Curve {
                keyframes: vec![
                    key(1_000, 0, Interpolation::Linear),
                    key(2_000, 5_000, Interpolation::Linear),
                ],
                before,
                after,
            };
            for time in [-40_000, 999, 2_001, 40_000] {
                let mut edited = map.clone();
                assert_eq!(
                    insert_time_key(&mut edited, MediaTime(time), range(0, 5_000)),
                    Err(CurveError::OutsideKeys)
                );
                assert_eq!(edited, map);
            }
        }
    }
    for mut map in [
        TimeMap::Forward,
        TimeMap::Reverse,
        TimeMap::Freeze {
            source_time: MediaTime(5),
        },
    ] {
        assert_eq!(
            insert_time_key(&mut map, MediaTime(1_500), range(0, 5_000)),
            Err(CurveError::NotKeyed)
        );
    }
}

fn directions(map: &TimeMap) -> Vec<Direction> {
    let (first, last) = (keys(map)[0].time, keys(map)[keys(map).len() - 1].time);
    clip_stretches(
        range(first.ticks(), last.ticks()),
        range(-1_000_000_000, 1_000_000_000),
        map,
        rate(),
    )
    .expect("stretches")
    .iter()
    .map(|stretch| stretch.direction)
    .collect()
}

#[test]
fn monotone_tangents_keep_a_rising_run_rising() {
    let steep = |sign: i64| {
        curve(vec![
            key(0, 0, Interpolation::Linear),
            key(10_000, sign * 1_000, Interpolation::Linear),
            key(20_000, sign * 200_000, Interpolation::Linear),
            key(30_000, sign * 201_000, Interpolation::Linear),
        ])
    };
    let mut smooth = steep(1);
    time_auto_tangents(&mut smooth, AutoTangent::Smooth, None);
    assert!(directions(&smooth).contains(&Direction::Falling));
    for (sign, against) in [(1, Direction::Falling), (-1, Direction::Rising)] {
        let mut monotone = steep(sign);
        time_auto_tangents(&mut monotone, AutoTangent::Monotone, None);
        assert!(
            keys(&monotone)[..3]
                .iter()
                .all(|key| matches!(key.interpolation, Interpolation::ValueBezier(_)))
        );
        assert!(!directions(&monotone).contains(&against));
    }

    let mut seed = 0x2545_f491_u64;
    let mut next = |limit: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i64::try_from((seed >> 33) % limit).expect("small")
    };
    for _ in 0..60 {
        let mut keyframes = vec![key(next(5_000), next(90_000), Interpolation::Linear)];
        for _ in 0..10 {
            let last = &keyframes[keyframes.len() - 1];
            let interpolation = match next(3) {
                0 => Interpolation::Linear,
                1 => Interpolation::CubicBezier(CubicBezier::new(0.3, 2.5, 0.7, -1.0)),
                _ => Interpolation::ValueBezier(ValueBezier::unweighted(-400_000.0, 250_000.0)),
            };
            let rise = if next(5) == 0 { 0 } else { next(300_000) };
            keyframes.push(key(
                last.time.ticks() + 1 + next(40_000),
                last.source_time.ticks() + rise,
                interpolation,
            ));
        }
        let mut map = curve(keyframes);
        time_auto_tangents(&mut map, AutoTangent::Monotone, None);
        assert!(
            !directions(&map).contains(&Direction::Falling),
            "{map:?} falls"
        );
    }
}

#[test]
fn tangents_at_chosen_keys_leave_the_other_segments() {
    let map = curve(vec![
        key(0, 0, Interpolation::Linear),
        key(10_000, 30_000, Interpolation::Linear),
        key(20_000, 40_000, Interpolation::Hold),
        key(30_000, 90_000, Interpolation::Linear),
        key(40_000, 95_000, Interpolation::Linear),
    ]);
    let mut edited = map.clone();
    time_auto_tangents(&mut edited, AutoTangent::Flat, Some(&[MediaTime(40_000)]));
    assert_eq!(keys(&edited)[..3], keys(&map)[..3]);
    let Interpolation::ValueBezier(flat) = keys(&edited)[3].interpolation else {
        panic!("a value curve");
    };
    assert!((flat.leave - 5_000.0 / 3.0).abs() <= 1e-3);
    assert_eq!(flat.arrive.to_bits(), 0.0_f32.to_bits());
    assert_eq!(flat.weights(), None);
    let mut all = map.clone();
    time_auto_tangents(&mut all, AutoTangent::Linear, None);
    assert_eq!(keys(&all)[2].interpolation, Interpolation::Hold);
    for tick in 0..=40_000 {
        assert!(
            (shown(&all, tick) - shown(&map, tick)).abs() <= 1,
            "at {tick}"
        );
    }
    let mut forward = TimeMap::Forward;
    time_auto_tangents(&mut forward, AutoTangent::Smooth, None);
    assert_eq!(forward, TimeMap::Forward);
}

#[test]
fn speeds_given_as_slopes_are_read_back() {
    #[expect(clippy::cast_precision_loss, reason = "test ticks are small")]
    let wide = |ticks: i64| ticks as f64;
    let (start, length) = (1_000, 180_000);
    let all = range(i64::MIN / 4, i64::MAX / 4);
    for (leave, arrive) in [(1.0, 1.0), (0.25, 4.0), (2.0, 0.0), (-1.0, 0.5)] {
        let per_second = wide(TICKS_PER_SECOND);
        let shape = from_slopes(
            wide(length) / per_second,
            leave * per_second,
            arrive * per_second,
        );
        #[expect(clippy::cast_possible_truncation, reason = "a whole source tick")]
        let end = 500_000 + (f64::midpoint(leave, arrive) * wide(length)) as i64;
        let map = curve(vec![
            key(start, 500_000, Interpolation::ValueBezier(shape)),
            key(start + length, end, Interpolation::Linear),
        ]);
        let position = TimeCurve::of(&map).expect("a curve").position(wide(start));
        assert!((position.1 - leave).abs() <= 1e-6, "{} leaves", position.1);
        let samples = sample_time_curve(
            all,
            all,
            &map,
            rate(),
            &[MediaTime(start + length / 2), MediaTime(start + length)],
        );
        let middle = f64::midpoint(leave, arrive);
        assert!((samples[0].speed - middle).abs() <= 1e-6, "{samples:?}");
        assert!((samples[1].speed - arrive).abs() <= 1e-6, "{samples:?}");
    }
}

#[test]
fn a_key_cut_where_the_map_overshoots_stays_inside_the_source() {
    let overshoot = Interpolation::CubicBezier(CubicBezier {
        x1: 0.25,
        y1: 0.0,
        x2: 0.75,
        y2: 1.5,
    });
    let map = curve(vec![
        key(0, 0, overshoot),
        key(120_000, 239_999, Interpolation::Linear),
    ]);
    let (timeline, source) = (range(0, 120_000), range(0, 240_000));
    assert_eq!(map.problem(timeline, source), None);
    let mut refused = map.clone();
    assert_eq!(
        insert_time_key(&mut refused, MediaTime(99_000), source),
        Err(CurveError::OutsideRange)
    );
    assert_eq!(refused, map);
    let mut cut = map.clone();
    assert_eq!(insert_time_key(&mut cut, MediaTime(60_000), source), Ok(()));
    assert_eq!(keys(&cut).len(), 3);
    assert_eq!(cut.problem(timeline, source), None);
}

#[test]
fn an_inserted_key_keeps_the_line_after_an_upright_end() {
    let upright = Interpolation::CubicBezier(CubicBezier::new(0.55, 0.0, 1.0, 0.45));
    let whole = TimeMap::Curve {
        keyframes: vec![
            key(0, 0, upright),
            key(100_000, 100_000, Interpolation::Linear),
        ],
        before: Extrapolation::Hold,
        after: Extrapolation::Linear,
    };
    let source = range(0, 1_000_000);
    let mut cut = whole.clone();
    insert_time_key(&mut cut, MediaTime(50_000), source).expect("a cut");
    let shown = |map: &TimeMap, tick: i64| {
        TimeCurve::of(map)
            .expect("a curve")
            .shown(tick)
            .expect("a source time")
    };
    for tick in (-50_000..=300_000).step_by(777) {
        let (was, is) = (shown(&whole, tick), shown(&cut, tick));
        let lengths = (tick - 100_000).max(0) / 100_000 + 1;
        assert!((was - is).abs() <= lengths, "at {tick}: {was} became {is}");
    }
    let mut short = whole.clone();
    assert_eq!(
        insert_time_key(&mut short, MediaTime(50_000), range(0, 150_000)),
        Err(CurveError::OutsideRange)
    );
    assert_eq!(short, whole);
}
