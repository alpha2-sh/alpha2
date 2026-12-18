use alpha2_model::{
    Animated, CubicBezier, EasingPoint, Extrapolation, Interpolation, Keyframe, LoopMode,
    StepPosition, Steps, TimeKeyframe, TimeMap, ValueBezier,
};
use alpha2_time::{FrameRate, MediaTime, TimeRange};

use crate::{
    ClipTimes, Direction, SampleContext, Stretch, TimeCurve, picture_source_time, sample_scalar,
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

fn rate(num: u32, den: u32) -> FrameRate {
    FrameRate::new(num, den).expect("rate")
}

fn key(time: i64, source_time: i64, interpolation: Interpolation) -> TimeKeyframe {
    TimeKeyframe {
        time: MediaTime(time),
        source_time: MediaTime(source_time),
        interpolation,
    }
}

fn curve(keyframes: Vec<TimeKeyframe>) -> TimeMap {
    ending(keyframes, Extrapolation::Hold, Extrapolation::Hold)
}

fn ending(keyframes: Vec<TimeKeyframe>, before: Extrapolation, after: Extrapolation) -> TimeMap {
    TimeMap::Curve {
        keyframes,
        before,
        after,
    }
}

fn line(keys: &[(i64, i64)]) -> Vec<TimeKeyframe> {
    keys.iter()
        .map(|(time, value)| key(*time, *value, Interpolation::Linear))
        .collect()
}

fn shown(timeline: TimeRange, source: TimeRange, map: &TimeMap, tick: i64) -> i64 {
    picture_source_time(timeline, source, map, rate(30, 1), MediaTime(tick))
        .expect("a source time")
        .ticks()
}

fn named(map: &TimeMap, tick: i64) -> i64 {
    TimeCurve::of(map)
        .expect("a curve")
        .shown(tick)
        .expect("a tick")
}

#[test]
fn a_linear_time_curve_over_the_clip_is_the_forward_clip() {
    let spans = [
        ((0, 120_000), (0, 120_000)),
        ((60_000, 180_000), (12_000, 72_000)),
        ((0, 60_000), (10_000, 250_000)),
        ((40_000, 300_000), (10_000, 130_000)),
        ((0, 58_000), (0, 116_000)),
        ((40_001, 58_000), (10_000, 46_000)),
        ((7, 1_000), (3_600_000_000, 3_600_000_997)),
    ];
    for pair in [(30, 1), (90, 1), (30_000, 1_001), (24, 1)] {
        let rate = rate(pair.0, pair.1);
        for (timeline, source) in spans {
            let map = curve(line(&[(timeline.0, source.0), (timeline.1, source.1)]));
            let (timeline, source) = (range(timeline.0, timeline.1), range(source.0, source.1));
            for tick in timeline.start().ticks()..timeline.end().ticks() {
                let at = MediaTime(tick);
                assert_eq!(
                    picture_source_time(timeline, source, &map, rate, at),
                    picture_source_time(timeline, source, &TimeMap::Forward, rate, at),
                    "{timeline:?} {source:?} at {tick}"
                );
            }
        }
    }
}

#[test]
fn a_level_time_curve_shows_one_instant() {
    let (timeline, source) = (range(100, 5_000), range(1_000, 9_000));
    let freeze = TimeMap::Freeze {
        source_time: MediaTime(4_321),
    };
    for interpolation in [
        Interpolation::Linear,
        Interpolation::Hold,
        Interpolation::CubicBezier(CubicBezier::new(0.4, 2.0, 0.6, -1.0)),
        Interpolation::Steps(Steps {
            count: 3,
            position: StepPosition::Both,
        }),
        Interpolation::Points {
            points: vec![EasingPoint { x: 0.5, y: 3.0 }],
        },
    ] {
        let map = curve(vec![
            key(300, 4_321, interpolation.clone()),
            key(4_000, 4_321, Interpolation::Linear),
        ]);
        for tick in 100..5_000 {
            assert_eq!(
                shown(timeline, source, &map, tick),
                shown(timeline, source, &freeze, tick),
                "{interpolation:?} at {tick}"
            );
        }
    }
}

#[test]
fn a_falling_time_curve_shows_the_instants_it_names() {
    let (timeline, source) = (range(0, 40_000), range(0, 40_000));
    let map = curve(line(&[(0, 36_000), (36_000, 0)]));
    for frame in 0..10 {
        assert_eq!(
            shown(timeline, source, &map, frame * 4_000),
            36_000 - frame * 4_000
        );
    }
    assert_eq!(shown(timeline, source, &map, 1), 35_999);
    assert_eq!(shown(timeline, source, &map, 39_999), 0);
    let from_the_end = curve(line(&[(0, 40_000), (40_000, 0)]));
    assert_eq!(
        shown(timeline, source, &from_the_end, 0),
        39_999,
        "a key at the source's end shows its last tick"
    );
    assert_eq!(shown(timeline, source, &from_the_end, 1), 39_999);
    assert_eq!(shown(timeline, source, &from_the_end, 2), 39_998);
}

#[test]
fn a_time_curve_holds_outside_its_keys() {
    let (timeline, source) = (range(0, 1_000), range(0, 1_000));
    let map = curve(line(&[(200, 50), (600, 850)]));
    assert_eq!(shown(timeline, source, &map, 0), 50);
    assert_eq!(shown(timeline, source, &map, 199), 50);
    assert_eq!(shown(timeline, source, &map, 201), 52);
    assert_eq!(shown(timeline, source, &map, 600), 850);
    assert_eq!(shown(timeline, source, &map, 999), 850);
}

#[test]
fn a_repeating_line_over_one_pass_is_the_repeating_loop() {
    let repeat = TimeMap::Loop {
        mode: LoopMode::Repeat,
    };
    for (timeline, source) in [
        ((0, 60_000), (0, 20_000)),
        ((40_001, 300_000), (10_000, 46_007)),
        ((5, 900), (1_000, 1_001)),
    ] {
        let map = ending(
            line(&[
                (timeline.0, source.0),
                (timeline.0 + source.1 - source.0, source.1),
            ]),
            Extrapolation::Hold,
            Extrapolation::Repeat,
        );
        let (timeline, source) = (range(timeline.0, timeline.1), range(source.0, source.1));
        for tick in timeline.start().ticks()..timeline.end().ticks() {
            assert_eq!(
                shown(timeline, source, &map, tick),
                shown(timeline, source, &repeat, tick),
                "{timeline:?} {source:?} at {tick}"
            );
        }
    }
}

#[test]
fn each_end_kind_reads_as_it_does_on_a_number_curve() {
    let keys = [(64, 40), (128, 104), (160, 24), (192, 88)];
    for before in ENDS {
        for after in ENDS {
            let map = ending(line(&keys), before, after);
            let number = Animated::Keyframes {
                keyframes: keys
                    .iter()
                    .map(|(time, value)| Keyframe {
                        time: MediaTime(*time),
                        #[expect(clippy::cast_precision_loss, reason = "small whole values")]
                        value: *value as f32,
                        interpolation: Interpolation::Linear,
                    })
                    .collect(),
                before,
                after,
            };
            for tick in -700..1_000 {
                let value = sample_scalar(&number, MediaTime(tick), &SampleContext::NONE);
                #[expect(clippy::cast_possible_truncation, reason = "a whole number")]
                let expected = f64::from(value).floor() as i64;
                assert_eq!(
                    named(&map, tick),
                    expected,
                    "{before:?} {after:?} at {tick}"
                );
            }
        }
    }
    let repeat = ending(line(&keys), Extrapolation::Hold, Extrapolation::Repeat);
    assert_eq!(
        named(&repeat, 192),
        40,
        "the last key's own time starts over"
    );
    assert_eq!(named(&repeat, 191), 86);
    let offset = ending(
        line(&keys),
        Extrapolation::Hold,
        Extrapolation::RepeatOffset,
    );
    assert_eq!(named(&offset, 192), 88);
    assert_eq!(named(&offset, 192 + 128), 136);
    let back = ending(line(&keys), Extrapolation::Hold, Extrapolation::PingPong);
    assert_eq!(named(&back, 192), 88);
    assert_eq!(named(&back, 193), 86);
}

#[test]
fn a_linear_end_goes_on_at_the_end_speed() {
    let (timeline, source) = (range(0, 10_000), range(0, 9_000));
    let straight = ending(
        line(&[(4_000, 3_000), (4_300, 3_700)]),
        Extrapolation::Linear,
        Extrapolation::Linear,
    );
    for tick in [0, 1, 3_999, 4_001, 4_300, 4_301, 5_000, 6_871] {
        let exact = 3_000 + ((i128::from(tick) - 4_000) * 700).div_euclid(300);
        assert_eq!(
            shown(timeline, source, &straight, tick),
            i64::try_from(exact).expect("a tick").clamp(0, 8_999),
            "at {tick}"
        );
    }
    assert_eq!(shown(timeline, source, &straight, 9_999), 8_999, "clamped");
    assert_eq!(shown(timeline, source, &straight, 0), 0, "clamped");
    let bezier = ValueBezier::unweighted(100.0, -50.0);
    let bent = ending(
        vec![
            key(4_000, 3_000, Interpolation::ValueBezier(bezier)),
            key(4_300, 3_600, Interpolation::Linear),
        ],
        Extrapolation::Linear,
        Extrapolation::Linear,
    );
    assert_eq!(named(&bent, 4_300 + 200), 3_600 + 100);
    assert_eq!(named(&bent, 4_000 - 30), 3_000 - 30);
    assert_eq!(named(&bent, 4_000 - 31), 3_000 - 31);
    let eased = ending(
        vec![
            key(
                0,
                1_000,
                Interpolation::CubicBezier(CubicBezier::new(0.5, 0.0, 0.5, 1.0)),
            ),
            key(100, 2_000, Interpolation::Linear),
        ],
        Extrapolation::Linear,
        Extrapolation::Linear,
    );
    assert_eq!(named(&eased, 500), 2_000, "a flat end stays");
    assert_eq!(named(&eased, -500), 1_000);
}

#[test]
fn line_and_step_segments_are_exact_in_ticks() {
    const TEN_HOURS: i64 = 10 * 3_600 * 120_000;
    let (t0, t1) = (TEN_HOURS + 7, TEN_HOURS + 7 + 1_000_003);
    let (s0, s1) = (TEN_HOURS * 3 + 11, TEN_HOURS * 3 + 11 + 777_777);
    let straight = curve(line(&[(t0, s0), (t1, s1)]));
    let falling = curve(line(&[(t0, s1), (t1, s0)]));
    let stepped = |position| {
        curve(vec![
            key(t0, s0, Interpolation::Steps(Steps { count: 7, position })),
            key(t1, s1, Interpolation::Linear),
        ])
    };
    let exact = |elapsed: i64, change: i64, length: i64| {
        i64::try_from((i128::from(elapsed) * i128::from(change)).div_euclid(i128::from(length)))
            .expect("a tick")
    };
    for elapsed in (0..1_000_003).step_by(997).chain([1, 2, 1_000_002]) {
        let tick = t0 + elapsed;
        assert_eq!(
            named(&straight, tick),
            s0 + exact(elapsed, 777_777, 1_000_003)
        );
        assert_eq!(
            named(&falling, tick),
            s1 + exact(elapsed, -777_777, 1_000_003)
        );
        let step = exact(elapsed, 7, 1_000_003);
        assert_eq!(
            named(&stepped(StepPosition::End), tick),
            s0 + exact(step, 777_777, 7)
        );
        assert_eq!(
            named(&stepped(StepPosition::Start), tick),
            if elapsed == 0 {
                s0
            } else {
                s0 + exact(step + 1, 777_777, 7)
            }
        );
        assert_eq!(
            named(&stepped(StepPosition::None), tick),
            s0 + exact(step, 777_777, 6)
        );
        assert_eq!(
            named(&stepped(StepPosition::Both), tick),
            if elapsed == 0 {
                s0
            } else {
                s0 + exact(step + 1, 777_777, 8)
            }
        );
    }
}

#[test]
fn curved_segments_floor_the_kernels_value() {
    const HOUR: i64 = 3_600 * 120_000;
    let (t0, length) = (HOUR * 5 + 3, 240_001);
    let (s0, s1) = (HOUR * 7 + 5, HOUR * 7 + 5 + 400_000);
    #[expect(clippy::cast_precision_loss, reason = "ticks below 2^53")]
    let (from, to) = (s0 as f64, s1 as f64);
    #[expect(clippy::cast_possible_truncation, reason = "a tick")]
    let floor = |value: f64| value.floor() as i64;
    let timing = CubicBezier::new(0.3, -0.4, 0.2, 1.6);
    let value = ValueBezier::unweighted(250_000.0, 120_000.5);
    let weighted = ValueBezier::weighted(0.8, -90_000.0, 0.3, 30_000.25);
    let points = vec![
        EasingPoint { x: 0.25, y: 0.75 },
        EasingPoint { x: 0.5, y: -0.25 },
    ];
    let of = |interpolation| {
        curve(vec![
            key(t0, s0, interpolation),
            key(t0 + length, s1, Interpolation::Linear),
        ])
    };
    for elapsed in (1..length).step_by(389) {
        #[expect(clippy::cast_precision_loss, reason = "ticks below 2^53")]
        let progress = elapsed as f64 / length as f64;
        let tick = t0 + elapsed;
        assert_eq!(
            named(&of(Interpolation::CubicBezier(timing)), tick),
            floor(from + (to - from) * timing.apply(progress))
        );
        assert_eq!(
            named(&of(Interpolation::ValueBezier(value)), tick),
            floor(value.value_between(from, to, progress))
        );
        assert_eq!(
            named(&of(Interpolation::ValueBezier(weighted)), tick),
            floor(weighted.value_between(from, to, progress))
        );
        assert_eq!(
            named(
                &of(Interpolation::Points {
                    points: points.clone()
                }),
                tick
            ),
            floor(from + (to - from) * alpha2_model::easing_points_at(&points, progress))
        );
    }
}

#[test]
fn a_value_curve_between_narrow_ends_keeps_its_bits() {
    let curve = ValueBezier::weighted(0.25, 0.5, 0.5, -1.25);
    for progress in [0.0, 0.1, 0.37, 0.5, 0.99, 1.0] {
        assert_eq!(
            curve.value(0.3, 7.7, progress).to_bits(),
            curve
                .value_between(f64::from(0.3_f32), f64::from(7.7_f32), progress)
                .to_bits()
        );
        assert_eq!(
            curve.slope(0.3, 7.7, progress).to_bits(),
            curve
                .slope_between(f64::from(0.3_f32), f64::from(7.7_f32), progress)
                .to_bits()
        );
    }
}

#[test]
fn values_outside_the_source_range_clamp() {
    let (timeline, source) = (range(0, 1_000), range(500, 900));
    let over = curve(vec![
        key(
            0,
            500,
            Interpolation::ValueBezier(ValueBezier::unweighted(2_000.0, -3_000.0)),
        ),
        key(1_000, 900, Interpolation::Linear),
    ]);
    let values: Vec<i64> = (0..1_000)
        .map(|tick| shown(timeline, source, &over, tick))
        .collect();
    assert!(values.iter().all(|value| (500..900).contains(value)));
    assert!(values.contains(&899) && values.contains(&500));
    assert!(named(&over, 300) > 900 && named(&over, 900) < 500);
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: u64) -> i64 {
        i64::try_from(self.next() % limit).expect("a small number")
    }

    #[expect(clippy::cast_precision_loss, reason = "a random fraction")]
    fn unit(&mut self) -> f32 {
        (self.next() % 10_001) as f32 / 10_000.0
    }

    fn interpolation(&mut self, change: f32) -> Interpolation {
        match self.below(9) {
            0 => Interpolation::Hold,
            1 | 2 => Interpolation::Linear,
            3 => Interpolation::Steps(Steps {
                count: u32::try_from(self.below(5)).expect("small") + 2,
                position: [
                    StepPosition::Start,
                    StepPosition::End,
                    StepPosition::None,
                    StepPosition::Both,
                ][usize::try_from(self.below(4)).expect("small")],
            }),
            4 => Interpolation::CubicBezier(CubicBezier::new(
                self.unit(),
                self.unit() * 4.0 - 1.5,
                self.unit(),
                self.unit() * 4.0 - 1.5,
            )),
            5 => {
                let first = self.unit() * 0.5 + 0.01;
                Interpolation::Points {
                    points: vec![
                        EasingPoint {
                            x: first,
                            y: self.unit() * 3.0 - 1.0,
                        },
                        EasingPoint {
                            x: first + 0.3,
                            y: self.unit() * 3.0 - 1.0,
                        },
                    ],
                }
            }
            6 => Interpolation::ValueBezier(ValueBezier::unweighted(
                (self.unit() * 6.0 - 3.0) * change.abs().max(40.0),
                (self.unit() * 6.0 - 3.0) * change.abs().max(40.0),
            )),
            _ => Interpolation::ValueBezier(ValueBezier::weighted(
                self.unit(),
                (self.unit() * 6.0 - 3.0) * change.abs().max(40.0),
                self.unit(),
                (self.unit() * 6.0 - 3.0) * change.abs().max(40.0),
            )),
        }
    }

    fn curve(&mut self) -> TimeMap {
        let count = self.below(5) + 2;
        let mut time = self.below(200) - 60;
        let mut keys = Vec::new();
        let mut value = 1_000 + self.below(400);
        for _ in 0..count {
            let next = if self.below(5) == 0 {
                value
            } else {
                1_000 + self.below(400)
            };
            #[expect(clippy::cast_precision_loss, reason = "small whole values")]
            let interpolation = self.interpolation((next - value) as f32);
            keys.push(key(time, value, interpolation));
            let longest = if self.below(4) == 0 { 6 } else { 300 };
            time += 1 + self.below(longest);
            value = next;
        }
        let end = |random: &mut Self| ENDS[usize::try_from(random.below(5)).expect("small")];
        ending(keys, end(self), end(self))
    }
}

fn scan(
    timeline: TimeRange,
    source: TimeRange,
    map: &TimeMap,
    low: i64,
    high: i64,
) -> Vec<TimeRange> {
    let mut ranges: Vec<TimeRange> = Vec::new();
    for tick in timeline.start().ticks()..timeline.end().ticks() {
        if !(low..high).contains(&shown(timeline, source, map, tick)) {
            continue;
        }
        match ranges.last_mut() {
            Some(last) if last.end().ticks() == tick => {
                *last = range(last.start().ticks(), tick + 1);
            }
            _ => ranges.push(range(tick, tick + 1)),
        }
    }
    ranges
}

fn moves_one_way(timeline: TimeRange, source: TimeRange, map: &TimeMap, stretch: &Stretch) {
    let values: Vec<i64> = (stretch.from..stretch.to)
        .map(|tick| shown(timeline, source, map, tick))
        .collect();
    let rises = values.windows(2).all(|pair| pair[0] <= pair[1]);
    let falls = values.windows(2).all(|pair| pair[0] >= pair[1]);
    match stretch.direction {
        Direction::Rising => assert!(rises && !falls, "{map:?}\n{stretch:?} {values:?}"),
        Direction::Falling => assert!(falls && !rises, "{map:?}\n{stretch:?} {values:?}"),
        Direction::Still => assert!(rises && falls, "{map:?}\n{stretch:?} {values:?}"),
    }
    assert_eq!(
        (stretch.low, stretch.high),
        (
            *values.iter().min().expect("a tick"),
            *values.iter().max().expect("a tick")
        ),
        "{map:?}\n{stretch:?}"
    );
}

#[test]
fn stretches_cover_the_clip_and_move_one_way() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let source = range(1_000, 1_400);
    for _ in 0..3_000 {
        let map = random.curve();
        let start = random.below(300) - 100;
        let timeline = range(start, start + 1 + random.below(1_200));
        let times = ClipTimes::new(timeline, source, &map, rate(30, 1)).expect("stretches");
        let stretches = times.stretches();
        assert_eq!(stretches[0].from, timeline.start().ticks(), "{map:?}");
        assert_eq!(
            stretches[stretches.len() - 1].to,
            timeline.end().ticks(),
            "{map:?}"
        );
        for pair in stretches.windows(2) {
            assert_eq!(pair[0].to, pair[1].from, "{map:?}");
        }
        for stretch in stretches {
            assert!(stretch.from < stretch.to, "{map:?}");
            moves_one_way(timeline, source, &map, stretch);
        }
    }
}

#[test]
fn the_preimage_is_every_tick_that_shows_the_interval() {
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let source = range(1_000, 1_400);
    for _ in 0..1_500 {
        let map = random.curve();
        let start = random.below(300) - 100;
        let timeline = range(start, start + 1 + random.below(1_200));
        let times = ClipTimes::new(timeline, source, &map, rate(30, 1)).expect("stretches");
        for _ in 0..6 {
            let low = 980 + random.below(440);
            let widest = if random.below(3) == 0 { 3 } else { 200 };
            let high = low + 1 + random.below(widest);
            assert_eq!(
                times
                    .timeline_ranges(MediaTime(low), MediaTime(high))
                    .expect("ranges"),
                scan(timeline, source, &map, low, high),
                "{map:?}\n{timeline:?} {low}..{high}"
            );
        }
    }
}

#[test]
fn a_turn_is_cut_at_the_first_tick_of_its_extreme() {
    let (timeline, source) = (range(0, 2_000), range(0, 10_000));
    let hill = curve(vec![
        key(
            0,
            5_000,
            Interpolation::ValueBezier(ValueBezier::unweighted(8.0, 8.0)),
        ),
        key(2_000, 5_000, Interpolation::Linear),
    ]);
    let times = ClipTimes::new(timeline, source, &hill, rate(30, 1)).expect("stretches");
    let [up, down] = times.stretches() else {
        panic!("two stretches: {:?}", times.stretches());
    };
    assert_eq!(
        (up.direction, down.direction),
        (Direction::Rising, Direction::Falling)
    );
    let top = (0..2_000)
        .map(|tick| shown(timeline, source, &hill, tick))
        .max()
        .expect("a tick");
    let reaches_the_top =
        |from: i64, to: i64| (from..to).any(|tick| shown(timeline, source, &hill, tick) == top);
    assert!(reaches_the_top(down.from, down.to));
    assert_eq!(down.high, top);
    assert_eq!(up.to, down.from);
    let peak = curve(line(&[(0, 0), (1_000, 9_000), (2_000, 0)]));
    let times = ClipTimes::new(timeline, source, &peak, rate(30, 1)).expect("stretches");
    let [up, down] = times.stretches() else {
        panic!("two stretches: {:?}", times.stretches());
    };
    assert_eq!((up.to, down.from, down.high), (1_000, 1_000, 9_000));
}

#[test]
fn stretches_recur_pass_by_pass() {
    use Direction::{Falling, Rising, Still};
    let source = range(0, 10_000);
    let keys = line(&[(100, 1_000), (300, 3_000), (400, 2_000)]);
    let of = |before, after, timeline: (i64, i64)| {
        let map = ending(keys.clone(), before, after);
        ClipTimes::new(range(timeline.0, timeline.1), source, &map, rate(30, 1))
            .expect("stretches")
            .stretches()
            .iter()
            .map(|stretch| (stretch.from, stretch.to, stretch.direction))
            .collect::<Vec<_>>()
    };
    let hold = Extrapolation::Hold;
    assert_eq!(
        of(hold, hold, (0, 1_000)),
        [(0, 300, Rising), (300, 400, Falling), (400, 1_000, Still)],
        "the hold before joins the rise it ends on; the last key's tick ends the fall"
    );
    assert_eq!(
        of(hold, Extrapolation::Repeat, (100, 1_000)),
        [
            (100, 300, Rising),
            (300, 400, Falling),
            (400, 600, Rising),
            (600, 700, Falling),
            (700, 900, Rising),
            (900, 1_000, Falling),
        ]
    );
    assert_eq!(
        of(hold, Extrapolation::RepeatOffset, (350, 750)),
        [
            (350, 400, Falling),
            (400, 600, Rising),
            (600, 700, Falling),
            (700, 750, Rising),
        ]
    );
    assert_eq!(
        of(hold, Extrapolation::PingPong, (100, 1_000)),
        [
            (100, 300, Rising),
            (300, 400, Falling),
            (400, 501, Rising),
            (501, 700, Falling),
            (700, 900, Rising),
            (900, 1_000, Falling),
        ],
        "a backward pass is the keyed range turned around: its top comes a tick before the cut"
    );
    assert_eq!(
        of(Extrapolation::Repeat, hold, (-250, 150)),
        [
            (-250, -200, Falling),
            (-200, 0, Rising),
            (0, 100, Falling),
            (100, 150, Rising),
        ],
        "passes before the keys are laid out as those after them"
    );
    assert_eq!(
        of(hold, Extrapolation::Linear, (300, 5_000)),
        [(300, 5_000, Falling)],
        "a linear end is one stretch, joined to the fall it continues"
    );
    assert_eq!(
        of(Extrapolation::Linear, hold, (-5_000, 200)),
        [(-5_000, 200, Rising)]
    );
}

#[test]
fn pieces_tile_the_timeline_and_say_how_the_source_time_moves() {
    use crate::{PieceMotion, TimePiece};
    let mut random = Random(0x1234_5678_9abc_def1);
    let source = range(1_000, 1_400);
    let inside = |value: f64| (1_000.0 - 1e-6..=1_400.0 + 1e-6).contains(&value);
    #[expect(clippy::cast_precision_loss, reason = "small tick counts")]
    let real = |tick: i64| tick as f64;
    for _ in 0..2_000 {
        let map = random.curve();
        let curve = TimeCurve::of(&map).expect("a curve");
        let mut tick = random.below(300) - 400;
        let end = tick + 1_500;
        let mut previous: Option<TimePiece> = None;
        while tick < end {
            let piece = curve.piece(tick, source);
            assert!(
                piece.from <= tick && tick < piece.to,
                "{map:?}\n{piece:?} at {tick}"
            );
            if let Some(previous) = previous {
                assert_eq!(previous.to, piece.from, "{map:?}");
                let moving = |piece: &TimePiece| piece.motion != PieceMotion::Level;
                if moving(&previous) && moving(&piece) && !piece.jumps_in {
                    let before = curve.position(real(piece.from) - 1e-6).0;
                    let after = curve.position(real(piece.from)).0;
                    assert!((before - after).abs() < 0.5, "{map:?}\n{piece:?}");
                }
                assert_eq!(previous.jumps_out, piece.jumps_in, "{map:?}\n{piece:?}");
            }
            let last = piece.to.min(end) - 1;
            let ticks = [
                tick,
                tick + (last - tick) / 3,
                tick + (last - tick) / 2,
                last,
            ];
            let values = ticks.map(|tick| curve.position(real(tick) + 0.5));
            match piece.motion {
                PieceMotion::Level => {
                    let still = |(value, speed): (f64, f64)| speed == 0.0 || !inside(value);
                    for (at, between) in ticks.iter().zip(values) {
                        assert!(
                            still(between) || still(curve.position(real(*at))),
                            "{map:?}\n{piece:?} at {at}: {between:?}"
                        );
                    }
                }
                PieceMotion::Line {
                    time,
                    source_time,
                    over,
                    by,
                } => {
                    for (at, (value, speed)) in ticks.iter().zip(values) {
                        let on =
                            real(source_time) + (real(at - time) + 0.5) * real(by) / real(over);
                        assert!((value - on).abs() < 1e-6, "{map:?}\n{piece:?} at {at}");
                        assert!((speed - real(by) / real(over)).abs() < 1e-9, "{map:?}");
                        assert!(
                            inside(value - 0.5 * real(by) / real(over)),
                            "{map:?}\n{piece:?} at {at}: {value}"
                        );
                    }
                }
                PieceMotion::Curved { steepest } => {
                    let (low, high) = curve.hull(&piece, real(tick), real(last) + 0.75);
                    for (value, speed) in values {
                        assert!(
                            low - 1e-6 <= value && value <= high + 1e-6,
                            "{map:?}\n{piece:?} {value} outside {low}..{high}"
                        );
                        assert!(speed.abs() <= steepest * (1.0 + 1e-9), "{map:?}\n{piece:?}");
                    }
                }
            }
            previous = Some(piece);
            tick = piece.to;
        }
    }
}

#[test]
fn bend_spans_hold_exactly_the_frames_a_bend_moves_through() {
    let keys = vec![
        key(0, 0, Interpolation::Linear),
        key(
            9_000,
            9_000,
            Interpolation::CubicBezier(CubicBezier::new(0.4, 2.0, 0.6, -1.0)),
        ),
        key(20_000, 12_000, Interpolation::Hold),
        key(
            26_000,
            12_000,
            Interpolation::ValueBezier(ValueBezier::unweighted(100.0, -50.0)),
        ),
        key(40_000, 30_000, Interpolation::Linear),
    ];
    let frame_rate = rate(30, 1);
    for (before, after) in [
        (Extrapolation::Hold, Extrapolation::Hold),
        (Extrapolation::Repeat, Extrapolation::PingPong),
        (Extrapolation::RepeatOffset, Extrapolation::Linear),
    ] {
        let map = ending(keys.clone(), before, after);
        let curve = TimeCurve::of(&map).expect("a curve");
        let (from, to) = (-50_000, 150_000);
        let frames = |keep: &dyn Fn(i64) -> bool| {
            let mut frame = frame_rate
                .frame_at_or_before(MediaTime(from))
                .expect("a frame");
            let mut kept = Vec::new();
            while let Some(time) = frame_rate.frame_start(frame) {
                if time.ticks() >= to {
                    break;
                }
                if time.ticks() >= from && keep(time.ticks()) {
                    kept.push(time.ticks());
                }
                frame += 1;
            }
            kept
        };
        let walked = frames(&|tick| curve.motion_at(tick) == crate::time_curve::Motion::Bend);
        let spans = curve.bend_spans(from, to, 1_000).expect("spans");
        let spanned = frames(&|tick| {
            spans
                .iter()
                .any(|(start, end)| (*start..*end).contains(&tick))
        });
        assert!(!walked.is_empty(), "{before:?} {after:?}");
        assert_eq!(spanned, walked, "{before:?} {after:?}");
    }
    let map = ending(keys, Extrapolation::Repeat, Extrapolation::Repeat);
    let curve = TimeCurve::of(&map).expect("a curve");
    assert_eq!(curve.bend_spans(0, 40_000 * 1_000, 1_000), None);
}
