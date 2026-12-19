use alpha2_model::{
    CubicBezier, Extrapolation, Interpolation, LoopMode, TimeKeyframe, TimeMap, ValueBezier,
};
use alpha2_time::{FrameRate, MediaTime, TimeRange};

use crate::curves::SegmentKind;
use crate::{
    Direction, SpeedPoint, TimeCurve, TimeCurveError, clip_stretches, picture_source_time,
    sample_time_curve, time_curve_from_speeds, time_curve_segments,
};

const HANDLE_SLACK: f64 = 0.125;

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime(start), MediaTime(end)).expect("ordered range")
}

fn rate() -> FrameRate {
    FrameRate::new(30, 1).expect("rate")
}

fn points(points: &[(i64, f64)]) -> Vec<SpeedPoint> {
    points
        .iter()
        .map(|(time, speed)| SpeedPoint {
            time: MediaTime(*time),
            speed: *speed,
        })
        .collect()
}

fn made(source_start: i64, speeds: &[(i64, f64)]) -> (TimeMap, [i64; 2]) {
    let (map, reach) =
        time_curve_from_speeds(MediaTime(source_start), &points(speeds)).expect("a curve");
    let reach = reach.map(MediaTime::ticks);
    let (first, last) = (keys(&map)[0].time, keys(&map)[keys(&map).len() - 1].time);
    assert_eq!(
        map.problem(
            range(first.ticks(), last.ticks()),
            range(reach[0], reach[1] + 1)
        ),
        None
    );
    (map, reach)
}

fn keys(map: &TimeMap) -> &[TimeKeyframe] {
    let TimeMap::Curve { keyframes, .. } = map else {
        panic!("a curve");
    };
    keyframes
}

fn position(map: &TimeMap, tick: i64) -> f64 {
    TimeCurve::of(map).expect("a curve").position(wide(tick)).0
}

fn speed(map: &TimeMap, tick: i64) -> f64 {
    let all = range(i64::MIN / 4, i64::MAX / 4);
    sample_time_curve(all, all, map, rate(), &[MediaTime(tick)])[0].speed
}

#[expect(clippy::cast_precision_loss, reason = "test ticks are small")]
fn wide(tick: i64) -> f64 {
    tick as f64
}

fn close(value: f64, expected: f64, tolerance: f64) {
    assert!(
        (value - expected).abs() <= tolerance,
        "{value} is not within {tolerance} of {expected}"
    );
}

fn within_a_tick(map: &TimeMap, tick: i64, integral: f64) {
    let off = position(map, tick) - integral;
    assert!(
        (-1.0 - HANDLE_SLACK..=HANDLE_SLACK).contains(&off),
        "{off} ticks from the integral at {tick}"
    );
}

#[test]
fn a_constant_speed_gives_a_line() {
    for (start, length, ratio) in [
        (600, 240_000, 1.5),
        (0, 120_000, 1.0),
        (77, 90_001, 0.25),
        (1_000, 33, 4.0),
    ] {
        let (first, last) = (1_000, 1_000 + length);
        let (map, reach) = made(start, &[(first, ratio), (last, ratio)]);
        let end = keys(&map)[1].source_time.ticks();
        assert_eq!(
            keys(&map)
                .iter()
                .map(|key| &key.interpolation)
                .collect::<Vec<_>>(),
            [&Interpolation::Linear, &Interpolation::Linear]
        );
        assert_eq!(reach, [start, end]);
        let (timeline, source) = (range(first, last), range(start, end));
        for tick in (first..last).step_by(7).chain([last - 1]) {
            assert_eq!(
                picture_source_time(timeline, source, &map, rate(), MediaTime(tick)),
                picture_source_time(timeline, source, &TimeMap::Forward, rate(), MediaTime(tick)),
                "at {tick}"
            );
        }
    }
}

#[test]
fn a_linear_ramp_is_its_exact_quadratic() {
    let (start, first, length) = (1_234, 500, 360_001);
    for (leave, arrive) in [(0.3, 2.7), (2.7, 0.3), (0.0, 1.0), (1.0, -0.5)] {
        let (map, _) = made(start, &[(first, leave), (first + length, arrive)]);
        assert_eq!(keys(&map).len(), 2);
        assert_eq!(keys(&map)[0].source_time, MediaTime(start));
        for elapsed in 0..=length {
            let elapsed_wide = wide(elapsed);
            let integral = wide(start)
                + leave * elapsed_wide
                + (arrive - leave) * elapsed_wide * elapsed_wide / (2.0 * wide(length));
            within_a_tick(&map, first + elapsed, integral);
        }
        let curve = TimeCurve::of(&map).expect("a curve");
        close(curve.position(wide(first)).1, leave, 1e-6);
        close(speed(&map, first + length), arrive, 1e-6);
        close(
            speed(&map, first + length / 2),
            f64::midpoint(leave, arrive),
            1e-5,
        );
    }
}

#[test]
fn rounding_does_not_add_up() {
    let mut seed = 0x9e37_79b9_u64;
    let mut next = |limit: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i64::try_from((seed >> 33) % limit).expect("small")
    };
    let mut speeds = vec![(0, 3)];
    for _ in 0..600 {
        let (time, _) = speeds[speeds.len() - 1];
        speeds.push((time + 1 + 2 * next(40_000), next(41)));
    }
    let given: Vec<(i64, f64)> = speeds
        .iter()
        .map(|(time, eighths)| (*time, wide(*eighths) / 8.0))
        .collect();
    let (map, _) = made(1_000, &given);
    assert_eq!(keys(&map).len(), speeds.len());
    let mut sixteenths = 0_i64;
    for (index, key) in keys(&map).iter().enumerate() {
        if index > 0 {
            let (from, to) = (speeds[index - 1], speeds[index]);
            sixteenths += (from.1 + to.1) * (to.0 - from.0);
        }
        assert_eq!(key.time.ticks(), speeds[index].0);
        assert_eq!(
            key.source_time.ticks(),
            1_000 + sixteenths.div_euclid(16),
            "key {index}"
        );
    }
}

#[test]
fn a_negative_speed_falls() {
    let (map, reach) = made(500_000, &[(0, -1.0), (120_000, -1.0)]);
    assert_eq!(reach, [380_000, 500_000]);
    assert_eq!(position(&map, 30_000).to_bits(), 470_000.0_f64.to_bits());
    let source = range(0, 1_000_000);
    let stretches = clip_stretches(range(0, 120_000), source, &map, rate()).expect("stretches");
    assert_eq!(
        stretches
            .iter()
            .map(|stretch| stretch.direction)
            .collect::<Vec<_>>(),
        [Direction::Falling]
    );

    let (map, reach) = made(500_000, &[(0, 1.0), (240_000, -1.0)]);
    assert_eq!(reach, [500_000, 560_000]);
    assert_eq!(keys(&map)[1].source_time, MediaTime(500_000));
    let stretches = clip_stretches(range(0, 240_000), source, &map, rate()).expect("stretches");
    assert_eq!(
        stretches
            .iter()
            .map(|stretch| stretch.direction)
            .collect::<Vec<_>>(),
        [Direction::Rising, Direction::Falling]
    );
    assert_eq!(stretches[0].high.max(stretches[1].high), 560_000);
    close(wide(stretches[0].to), 120_000.0, 3.0);
}

#[test]
fn a_zero_speed_holds() {
    let (map, reach) = made(7_000, &[(0, 0.0), (60_000, 0.0)]);
    assert_eq!(reach, [7_000, 7_000]);
    let curve = TimeCurve::of(&map).expect("a curve");
    for tick in [-90_000, 0, 1, 30_000, 60_000, 900_000] {
        assert_eq!(curve.shown(tick), Some(7_000), "at {tick}");
        assert_eq!(speed(&map, tick).to_bits(), 0.0_f64.to_bits());
    }

    let (map, reach) = made(7_000, &[(0, 1.0), (60_000, 0.0)]);
    assert_eq!(reach, [7_000, 37_000]);
    let curve = TimeCurve::of(&map).expect("a curve");
    for tick in [60_000, 60_001, 240_000, 86_400_000] {
        assert_eq!(curve.shown(tick), Some(37_000), "at {tick}");
    }
}

#[test]
fn speed_is_the_curves_slope() {
    let key = |time: i64, source_time: i64, interpolation| TimeKeyframe {
        time: MediaTime(time),
        source_time: MediaTime(source_time),
        interpolation,
    };
    let map = TimeMap::Curve {
        keyframes: vec![
            key(0, 10_000, Interpolation::Linear),
            key(60_000, 130_000, Interpolation::Linear),
            key(
                120_000,
                160_000,
                Interpolation::ValueBezier(ValueBezier::unweighted(30_000.0, -2_000.0)),
            ),
            key(
                200_000,
                400_000,
                Interpolation::CubicBezier(CubicBezier::new(0.4, 0.1, 0.7, 0.9)),
            ),
            key(
                300_000,
                450_000,
                Interpolation::ValueBezier(ValueBezier::weighted(0.2, 5_000.0, 0.6, 40_000.0)),
            ),
            key(360_000, 300_000, Interpolation::Hold),
            key(400_000, 100_000, Interpolation::Linear),
        ],
        before: Extrapolation::Linear,
        after: Extrapolation::PingPong,
    };
    let curve = TimeCurve::of(&map).expect("a curve");
    for tick in (-50_000..1_300_000).step_by(997) {
        let offset = i64::rem_euclid(tick, 800_000);
        let folded = offset.min(800_000 - offset);
        let at_a_corner = [0, 60_000, 120_000, 200_000, 300_000, 360_000, 400_000]
            .iter()
            .any(|corner| (folded - corner).abs() <= 1);
        if at_a_corner {
            continue;
        }
        let rise = curve.position(wide(tick) + 0.5).0 - curve.position(wide(tick) - 0.5).0;
        let found = speed(&map, tick);
        close(found, rise, 1e-3 * found.abs().max(1.0));
    }
    assert_eq!(speed(&map, 60_000).to_bits(), 2.0_f64.to_bits());
    assert_eq!(curve.position(60_000.0).1.to_bits(), 0.5_f64.to_bits());
    assert_eq!(speed(&map, 30_000).to_bits(), 2.0_f64.to_bits());
    assert_eq!(speed(&map, 0).to_bits(), 2.0_f64.to_bits());
    assert_eq!(speed(&map, 380_000).to_bits(), 0.0_f64.to_bits());
    assert_eq!(speed(&map, 400_000).to_bits(), 0.0_f64.to_bits());
    assert_eq!(speed(&map, 760_000).to_bits(), (-2.0_f64).to_bits());
    assert_eq!(speed(&map, 800_000).to_bits(), (-2.0_f64).to_bits());
    assert_eq!(speed(&map, 830_000).to_bits(), 2.0_f64.to_bits());
    assert_eq!(speed(&map, 1_200_000).to_bits(), 0.0_f64.to_bits());
}

#[test]
fn every_time_map_has_a_speed() {
    let (timeline, source) = (range(1_000, 61_000), range(5_000, 35_000));
    let sample = |map: &TimeMap, tick: i64| {
        let sample = sample_time_curve(timeline, source, map, rate(), &[MediaTime(tick)])[0];
        (sample.source_time, sample.speed)
    };
    assert_eq!(sample(&TimeMap::Forward, 31_001), (20_000.5, 0.5));
    assert_eq!(
        sample(&TimeMap::Reverse, 31_000).1.to_bits(),
        (-0.5_f64).to_bits()
    );
    assert_eq!(
        sample(
            &TimeMap::Freeze {
                source_time: MediaTime(9_000)
            },
            31_000
        ),
        (9_000.0, 0.0)
    );
    let repeat = TimeMap::Loop {
        mode: LoopMode::Repeat,
    };
    assert_eq!(sample(&repeat, 31_000), (5_000.0, 1.0));
    assert_eq!(sample(&repeat, 40_000), (14_000.0, 1.0));
    let ping_pong = TimeMap::Loop {
        mode: LoopMode::PingPong,
    };
    assert_eq!(sample(&ping_pong, 30_000).1.to_bits(), 1.0_f64.to_bits());
    assert_eq!(sample(&ping_pong, 31_000).1.to_bits(), 1.0_f64.to_bits());
    assert_eq!(sample(&ping_pong, 31_001).1.to_bits(), (-1.0_f64).to_bits());
    assert_eq!(sample(&ping_pong, 61_001).1.to_bits(), 1.0_f64.to_bits());
    let empty = range(1_000, 1_000);
    let samples = sample_time_curve(empty, source, &TimeMap::Forward, rate(), &[MediaTime(0)]);
    assert_eq!((samples[0].source_time, samples[0].speed), (5_000.0, 0.0));
}

#[test]
fn the_first_and_last_speeds_hold_outside_the_points() {
    let (map, _) = made(
        1_000_000,
        &[(10_000, 0.5), (70_000, 2.0), (70_000, 3.0), (130_000, 1.25)],
    );
    let TimeMap::Curve { before, after, .. } = &map else {
        panic!("a curve");
    };
    assert_eq!(
        (*before, *after),
        (Extrapolation::Linear, Extrapolation::Linear)
    );
    assert_eq!(keys(&map).len(), 3);
    let last = wide(keys(&map)[2].source_time.ticks());
    for away in [1, 500, 120_000, 86_400_000] {
        close(speed(&map, 10_000 - away), 0.5, 1e-6);
        close(
            position(&map, 10_000 - away),
            1_000_000.0 - 0.5 * wide(away),
            1e-6 * wide(away) + 1.0,
        );
        close(speed(&map, 130_000 + away), 1.25, 1e-6);
        close(
            position(&map, 130_000 + away),
            last + 1.25 * wide(away),
            1e-6 * wide(away) + 1.0,
        );
    }
    close(speed(&map, 70_000), 2.0, 1e-6);
    close(speed(&map, 70_001), 3.0, 1e-4);
}

#[test]
fn a_long_ramp_is_cut_where_its_handles_would_lose_ticks() {
    let length = 2 * 3_600 * 120_000_i64;
    let (map, _) = made(0, &[(0, 0.25), (length, 8.0)]);
    let keys = keys(&map);
    assert!(keys.len() > 2);
    for pair in keys.windows(2) {
        let Interpolation::ValueBezier(curve) = pair[0].interpolation else {
            panic!("a value curve");
        };
        assert!(curve.leave.abs() <= 4_194_304.0 && curve.arrive.abs() <= 4_194_304.0);
        assert!(pair[0].time < pair[1].time);
    }
    for elapsed in (0..=length).step_by(100_003) {
        let elapsed_wide = wide(elapsed);
        let integral =
            0.25 * elapsed_wide + 7.75 * elapsed_wide * elapsed_wide / (2.0 * wide(length));
        within_a_tick(&map, elapsed, integral);
    }
}

#[test]
fn speed_points_that_make_no_curve_are_refused() {
    let from = |speeds: &[(i64, f64)]| {
        time_curve_from_speeds(MediaTime(0), &points(speeds)).map(|(map, _)| map)
    };
    assert_eq!(from(&[]), Err(TimeCurveError::TooFewPoints));
    assert_eq!(from(&[(0, 1.0)]), Err(TimeCurveError::TooFewPoints));
    assert_eq!(
        from(&[(5, 1.0), (5, 2.0)]),
        Err(TimeCurveError::TooFewPoints)
    );
    assert_eq!(
        from(&[(0, 1.0), (10, 1.0), (9, 1.0)]),
        Err(TimeCurveError::NotAscending)
    );
    assert_eq!(
        from(&[(0, 1.0), (10, f64::NAN)]),
        Err(TimeCurveError::NotFinite)
    );
    assert_eq!(
        from(&[(0, 1.0), (10, f64::INFINITY)]),
        Err(TimeCurveError::NotFinite)
    );
    assert_eq!(
        from(&[(0, 1e300), (10, 1e300)]),
        Err(TimeCurveError::BeyondTicks)
    );
    assert_eq!(
        from(&[(0, 0.0), (i64::MAX / 2, 1e9)]),
        Err(TimeCurveError::TooManyKeys)
    );
    let crowded: Vec<(i64, f64)> = (0..=100_000).map(|index| (index, 1.0)).collect();
    assert_eq!(from(&crowded), Err(TimeCurveError::TooManyKeys));
}

#[test]
fn segments_are_control_points_in_ticks() {
    let key = |time: i64, source_time: i64, interpolation| TimeKeyframe {
        time: MediaTime(time),
        source_time: MediaTime(source_time),
        interpolation,
    };
    let segments = time_curve_segments(&[
        key(
            1_000,
            50_000,
            Interpolation::ValueBezier(ValueBezier::unweighted(900.0, -300.0)),
        ),
        key(
            4_000,
            56_000,
            Interpolation::CubicBezier(CubicBezier::new(0.25, 0.5, 0.75, 1.5)),
        ),
        key(
            8_000,
            52_000,
            Interpolation::ValueBezier(ValueBezier::weighted(0.5, 100.0, 0.75, 200.0)),
        ),
        key(10_000, 52_500, Interpolation::Hold),
        key(11_000, 60_000, Interpolation::Linear),
        key(12_000, 61_000, Interpolation::Linear),
    ]);
    assert_eq!(
        segments
            .iter()
            .map(|segment| (segment.start, segment.end, segment.kind))
            .collect::<Vec<_>>(),
        [
            ((1_000, 50_000), (4_000, 56_000), SegmentKind::Value),
            ((4_000, 56_000), (8_000, 52_000), SegmentKind::Timing),
            ((8_000, 52_000), (10_000, 52_500), SegmentKind::Value),
            ((10_000, 52_500), (11_000, 60_000), SegmentKind::Hold),
            ((11_000, 60_000), (12_000, 61_000), SegmentKind::Linear),
        ]
    );
    assert_eq!(
        segments
            .iter()
            .map(|segment| segment.controls)
            .collect::<Vec<_>>(),
        [
            Some([(2_000.0, 50_900.0), (3_000.0, 55_700.0)]),
            Some([(5_000.0, 54_000.0), (7_000.0, 50_000.0)]),
            Some([(9_000.0, 52_100.0), (9_500.0, 52_700.0)]),
            None,
            None,
        ]
    );
}

#[test]
fn the_speed_at_a_table_corner_is_the_one_the_map_arrives_with() {
    let table = Interpolation::Points {
        points: vec![alpha2_model::EasingPoint { x: 0.25, y: 1.0 }],
    };
    let map = TimeMap::Curve {
        keyframes: vec![
            TimeKeyframe {
                time: MediaTime(0),
                source_time: MediaTime(0),
                interpolation: table,
            },
            TimeKeyframe {
                time: MediaTime(120_000),
                source_time: MediaTime(120_000),
                interpolation: Interpolation::Linear,
            },
        ],
        before: Extrapolation::Hold,
        after: Extrapolation::Hold,
    };
    let speeds = [speed(&map, 30_000), speed(&map, 29_999)];
    assert!(
        speeds.iter().all(|speed| (speed - 4.0).abs() < 1e-6),
        "at the corner and a tick before it: {speeds:?}"
    );
    assert_eq!(speed(&map, 30_001), 0.0);
}
