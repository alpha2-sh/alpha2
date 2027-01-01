//! The engine's time rules as a table: `tests/golden/time-rules-corpus.json`.
//!
//! TypeScript ports of these rules test against this table. This test recomputes it through the
//! engine and fails on drift; `ALPHA2_UPDATE_GOLDENS=1` rewrites it.

use alpha2_engine::{EngineProject, Exporter, QualityProfile};
use alpha2_eval::{ClipTimes, Direction, picture_source_time, source_range_to_timeline};
use alpha2_media::VideoCodec;
use alpha2_media::sample_ticks_floor;
use alpha2_model::{
    CubicBezier, EasingPoint, Extrapolation, Interpolation, LoopMode, MAX_EASING_STEPS, Project,
    ProjectId, ProjectSettings, StepPosition, Steps, TimeKeyframe, TimeMap, ValueBezier,
    easing_points_at, easing_points_valid, time_handles_valid,
};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};
use serde_json::{Value, json};

const RATES: [(u32, u32); 13] = [
    (30, 1),
    (24, 1),
    (25, 1),
    (30_000, 1_001),
    (24_000, 1_001),
    (60_000, 1_001),
    (48_000, 1_001),
    (90, 1),
    (72, 1),
    (144, 1),
    (165, 1),
    (18, 1),
    (7, 1),
];

fn rate((num, den): (u32, u32)) -> FrameRate {
    FrameRate::new(num, den).expect("rate")
}

fn rate_json(rate: FrameRate) -> Value {
    json!({ "num": rate.numerator(), "den": rate.denominator() })
}

fn start(rate: FrameRate, frame: i64) -> i64 {
    rate.frame_start(frame).expect("frame start").ticks()
}

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime::from_ticks(start), MediaTime::from_ticks(end)).expect("range")
}

/// Ticks around the first frame starts, with the frame each falls in and its start.
fn frames() -> Value {
    RATES
        .into_iter()
        .map(|pair| {
            let rate = rate(pair);
            let mut ticks: Vec<i64> = (0..=12)
                .chain([1_000, 100_000])
                .flat_map(|frame| {
                    let at = start(rate, frame);
                    [at - 1, at, at + 1]
                })
                .filter(|tick| *tick >= 0)
                .collect();
            ticks.sort_unstable();
            ticks.dedup();
            let cases = ticks
                .into_iter()
                .map(|tick| {
                    let frame = rate
                        .frame_at_or_before(MediaTime::from_ticks(tick))
                        .expect("frame");
                    json!({ "tick": tick, "frame": frame, "frameStart": start(rate, frame) })
                })
                .collect::<Vec<_>>();
            json!({ "rate": rate_json(rate), "cases": cases })
        })
        .collect()
}

/// Export requests with their widened range, frame count and audio samples.
fn exports() -> Value {
    let project = |rate: FrameRate, sample_rate: u32| {
        EngineProject::new(Project::new(
            ProjectId::new("time-rules".to_owned()).expect("id"),
            "time rules",
            ProjectSettings::new(64, 36, rate, sample_rate).expect("settings"),
        ))
        .expect("project")
    };
    let mut cases = Vec::new();
    for pair in RATES {
        let rate = rate(pair);
        let requests = [
            (start(rate, 1), start(rate, 5)),
            (start(rate, 1) + 1, start(rate, 5) - 1),
            (start(rate, 7), start(rate, 8)),
            (0, 1),
            (2_000, 4_000),
            (1_333, 6_666),
            (2_502, 12_512),
            (833, 4_166),
            (120_000, 240_000),
        ];
        for sample_rate in [44_100, 48_000] {
            let snapshot = project(rate, sample_rate);
            for (start, end) in requests {
                let exporter = Exporter::new(
                    &snapshot,
                    range(start, end),
                    rate,
                    QualityProfile::export(),
                    VideoCodec::H264,
                )
                .expect("export");
                let effective = exporter.effective_range();
                let audio = exporter.audio_window(sample_rate).expect("audio window");
                cases.push(json!({
                    "rate": rate_json(rate),
                    "sampleRate": sample_rate,
                    "start": start,
                    "end": end,
                    "effectiveStart": effective.start().ticks(),
                    "effectiveEnd": effective.end().ticks(),
                    "total": exporter.progress().total,
                    "audioStartSample": audio.start_sample,
                    "audioFrames": audio.frames,
                }));
            }
        }
    }
    Value::Array(cases)
}

/// Curves (including steep ones whose Newton step leaves the curve) across and beyond `0..=1`.
fn curves() -> Value {
    let curves = [
        CubicBezier::new(0.42, 0.0, 1.0, 1.0),
        CubicBezier::new(0.0, 0.0, 0.58, 1.0),
        CubicBezier::new(0.42, 0.0, 0.58, 1.0),
        CubicBezier::new(0.25, 0.1, 0.25, 1.0),
        CubicBezier::new(0.0, 0.0, 0.0, 1.0),
        CubicBezier::new(0.0, 1.0, 0.05, 1.0),
        CubicBezier::new(0.0, 0.0, 0.05, 1.0),
        CubicBezier::new(0.001, 0.0, 0.0, 1.0),
        CubicBezier::new(1.0, 0.0, 1.0, 1.0),
        CubicBezier::new(0.95, 0.0, 1.0, 1.0),
        CubicBezier::new(0.68, -0.6, 0.32, 1.6),
        CubicBezier::new(0.0, 0.0, 1.0, 1.0),
        CubicBezier::new(1.0, 1.0, 0.0, 0.0),
    ];
    let progress = corpus_progress();
    curves
        .into_iter()
        .map(|curve| {
            let cases = progress
                .iter()
                .map(|&progress| json!([progress, curve.apply(progress)]))
                .collect::<Vec<_>>();
            json!({ "curve": curve, "cases": cases })
        })
        .collect()
}

fn curve_parts() -> Value {
    let curves = [
        CubicBezier::new(0.42, 0.0, 0.58, 1.0),
        CubicBezier::new(0.25, 0.1, 0.25, 1.0),
        CubicBezier::new(0.68, -0.6, 0.32, 1.6),
        CubicBezier::new(0.9, 0.0, 0.0, 1.0),
        CubicBezier::new(1.136, 0.0, 0.909, 1.0),
        CubicBezier::new(1.0 / 3.0, -0.5, -0.3, 1.5),
        CubicBezier::new(1.0, 0.0, 0.0, 1.0),
        CubicBezier::new(1.158_834, 0.0, 0.189_979_2, 1.0),
        CubicBezier::new(1.024_330_5, 0.0, 0.024_937_632, 1.0),
        CubicBezier::new(1.314_426_5, 0.0, 0.520_689_8, 1.0),
    ];
    let parts = [
        (0.0, 0.6),
        (0.6, 1.0),
        (0.25, 0.75),
        (0.118_733_479_972_921_61, 0.633_899_603_442_490_6),
        (0.252_035_191_274_769_03, 0.518_508_255_491_048_4),
        (0.356_038_346_734_669_83, 0.819_884_351_285_051_1),
        (0.4, 0.4),
    ];
    let mut cases = Vec::new();
    for curve in curves {
        assert!(curve.is_valid(), "{curve:?}");
        for (from, to) in parts {
            let part = curve.between(from, to);
            cases.push(json!({ "curve": curve, "from": from, "to": to, "part": part }));
        }
    }
    Value::Array(cases)
}

fn steps() -> Value {
    let mut cases = Vec::new();
    for position in [
        StepPosition::End,
        StepPosition::Start,
        StepPosition::None,
        StepPosition::Both,
    ] {
        for count in [1, 2, 3, 7, MAX_EASING_STEPS] {
            let steps = Steps { count, position };
            if !steps.is_valid() {
                continue;
            }
            let progress = corpus_progress()
                .into_iter()
                .map(|progress| json!([progress, steps.apply(progress)]))
                .collect::<Vec<_>>();
            let ticks = [1_i64, 7, 12, 4_000, 120_000, 1 << 40]
                .into_iter()
                .map(|length| {
                    let rise = |index: i64| {
                        (i128::from(index) * i128::from(length) + i128::from(count) - 1)
                            .div_euclid(i128::from(count))
                    };
                    let last = i64::from(count) - 1;
                    let mut elapsed: Vec<i128> = [1, last / 2, last]
                        .into_iter()
                        .flat_map(|index| [rise(index) - 1, rise(index)])
                        .chain([0, 1, i128::from(length) - 1, i128::from(length)])
                        .filter(|elapsed| (0..=i128::from(length)).contains(elapsed))
                        .collect();
                    elapsed.sort_unstable();
                    elapsed.dedup();
                    let amounts = elapsed
                        .into_iter()
                        .map(|elapsed| {
                            let index = steps.index(elapsed, i128::from(length));
                            json!([i64::try_from(elapsed).expect("a tick"), steps.amount(index)])
                        })
                        .collect::<Vec<_>>();
                    json!({ "length": length, "cases": amounts })
                })
                .collect::<Vec<_>>();
            cases.push(json!({ "steps": steps, "progress": progress, "ticks": ticks }));
        }
    }
    Value::Array(cases)
}

fn points() -> Value {
    let point = |x: f32, y: f32| EasingPoint { x, y };
    let tables = [
        vec![],
        vec![point(0.5, 0.25)],
        vec![point(0.25, 0.5), point(0.5, -0.25), point(0.75, 1.5)],
        vec![point(0.1, 0.9), point(0.11, 0.1), point(0.999, 1.0)],
        vec![point(1.0 / 3.0, 2.0 / 3.0), point(2.0 / 3.0, 1.0 / 3.0)],
    ];
    tables
        .into_iter()
        .map(|points| {
            assert!(easing_points_valid(&points), "{points:?}");
            let cases = corpus_progress()
                .into_iter()
                .chain(points.iter().map(|point| f64::from(point.x)))
                .map(|progress| json!([progress, easing_points_at(&points, progress)]))
                .collect::<Vec<_>>();
            json!({ "points": points, "cases": cases })
        })
        .collect()
}

fn corpus_progress() -> Vec<f64> {
    [-0.5, 0.0, 0.001, 0.005, 0.01, 0.05]
        .into_iter()
        .chain((1..64).map(|step| f64::from(step) / 64.0))
        .chain([0.95, 0.99, 0.995, 0.999, 1.0, 1.5])
        .collect()
}

fn value_curves() -> Value {
    let curves = [
        ValueBezier::unweighted(0.0, 0.0),
        ValueBezier::unweighted(1.0 / 3.0, -1.0 / 3.0),
        ValueBezier::unweighted(0.6, 0.6),
        ValueBezier::unweighted(-2.5, 4.0),
        ValueBezier::weighted(0.42, 0.0, 0.58, 0.0),
        ValueBezier::weighted(0.25, 0.1, 0.25, -0.75),
        ValueBezier::weighted(0.4, 0.25, 0.8, -0.1),
        ValueBezier::weighted(1.136, 0.5, 0.909, 0.5),
        ValueBezier::weighted(1.0 / 3.0, 2.0, -0.3, -2.0),
        ValueBezier::weighted(0.0, 1.5, 1.0, -1.5),
        ValueBezier::weighted(0.0, 0.0, 0.05, 3.0),
        ValueBezier::weighted(1.0, -1.0, 1.0, 0.0),
    ];
    let progress = corpus_progress();
    let mut cases = Vec::new();
    for curve in curves {
        assert!(curve.is_valid(), "{curve:?}");
        for (from, to) in [(0.0_f32, 1.0_f32), (1.0, 1.0), (-3.5, 2.25)] {
            let values = progress
                .iter()
                .map(|&progress| json!([progress, curve.value(from, to, progress)]))
                .collect::<Vec<_>>();
            cases.push(json!({ "curve": curve, "from": from, "to": to, "cases": values }));
        }
    }
    Value::Array(cases)
}

fn time_handles() -> Value {
    const COUNT: u16 = 129;
    let coordinate = |index: u16| f32::from(index) / 64.0 - 0.5;
    let rows: Vec<String> = (0..COUNT)
        .map(|x1| {
            (0..COUNT)
                .map(|x2| {
                    if time_handles_valid(coordinate(x1), coordinate(x2)) {
                        '1'
                    } else {
                        '0'
                    }
                })
                .collect()
        })
        .collect();
    json!({ "first": coordinate(0), "step": 1.0 / 64.0, "valid": rows })
}

/// Source instants shown by clips of every time map and speed around each frame start.
fn source_times() -> Value {
    let maps = [
        TimeMap::Forward,
        TimeMap::Reverse,
        TimeMap::Freeze {
            source_time: MediaTime::from_ticks(50_000),
        },
        TimeMap::Loop {
            mode: LoopMode::Repeat,
        },
        TimeMap::Loop {
            mode: LoopMode::PingPong,
        },
    ];
    let spans = [
        ((0, 120_000), (0, 120_000)),
        ((60_000, 180_000), (12_000, 72_000)),
        ((0, 60_000), (10_000, 250_000)),
        ((40_000, 300_000), (10_000, 130_000)),
        // Starting and ending inside frames, twice as fast.
        ((0, 58_000), (0, 116_000)),
        ((40_001, 58_000), (10_000, 46_000)),
    ];
    let mut cases = Vec::new();
    for pair in [(30, 1), (90, 1), (30_000, 1_001), (24, 1)] {
        let rate = rate(pair);
        for map in &maps {
            for (timeline, source) in spans {
                let (timeline, source) = (range(timeline.0, timeline.1), range(source.0, source.1));
                let first = rate
                    .frame_at_or_before(timeline.start())
                    .expect("first frame");
                let last = rate
                    .frame_at_or_before(MediaTime::from_ticks(timeline.end().ticks() - 1))
                    .expect("last frame");
                // First and last frames, every seventh between, and both sides of each loop pass.
                let passes = (timeline.start().ticks()..timeline.end().ticks())
                    .step_by(
                        usize::try_from(source.duration().expect("span").ticks()).expect("span"),
                    )
                    .flat_map(|boundary| {
                        let frame = rate
                            .frame_at_or_before(MediaTime::from_ticks(boundary))
                            .expect("frame");
                        [boundary - 1, boundary, start(rate, frame + 1)]
                    });
                let mut ticks: Vec<i64> = (first..=last)
                    .filter(|frame| frame - first < 4 || last - frame < 4 || frame % 7 == 0)
                    .map(|frame| start(rate, frame))
                    .flat_map(|tick| [tick, tick + 1])
                    .chain(passes)
                    .chain([timeline.end().ticks() - 1])
                    .filter(|tick| timeline.contains(MediaTime::from_ticks(*tick)))
                    .collect();
                ticks.sort_unstable();
                ticks.dedup();
                let times = ticks
                    .into_iter()
                    .map(|tick| {
                        let shown = picture_source_time(
                            timeline,
                            source,
                            map,
                            rate,
                            MediaTime::from_ticks(tick),
                        )
                        .expect("source time");
                        json!([tick, shown.ticks()])
                    })
                    .collect::<Vec<_>>();
                cases.push(json!({
                    "rate": rate_json(rate),
                    "timeline": { "start": timeline.start().ticks(), "end": timeline.end().ticks() },
                    "source": { "start": source.start().ticks(), "end": source.end().ticks() },
                    "timeMap": map,
                    "cases": times,
                }));
            }
        }
    }
    Value::Array(cases)
}

/// The timeline ranges at which clips of every time map show a source interval: the full
/// preimage of the picture time map.
fn source_ranges() -> Value {
    let maps = [
        TimeMap::Forward,
        TimeMap::Reverse,
        TimeMap::Freeze {
            source_time: MediaTime::from_ticks(50_000),
        },
        TimeMap::Loop {
            mode: LoopMode::Repeat,
        },
        TimeMap::Loop {
            mode: LoopMode::PingPong,
        },
    ];
    let spans = [
        ((0, 120_000), (0, 120_000)),
        ((60_000, 180_000), (12_000, 72_000)),
        ((0, 60_000), (10_000, 250_000)),
        ((40_000, 300_000), (10_000, 130_000)),
        ((40_001, 58_000), (10_000, 46_000)),
    ];
    let mut cases = Vec::new();
    for pair in [(30, 1), (30_000, 1_001), (24, 1)] {
        let rate = rate(pair);
        for map in &maps {
            for (timeline, source) in spans {
                let (timeline, source) = (range(timeline.0, timeline.1), range(source.0, source.1));
                let (start, end) = (source.start().ticks(), source.end().ticks());
                let third = (end - start) / 3;
                let intervals = [
                    (start, end),
                    (start, start + third),
                    (start + third, end - third),
                    (50_000, 50_001),
                    (end - 1, end + 10_000),
                    (end + 1, end + 2),
                ];
                let found = intervals
                    .into_iter()
                    .map(|(from, to)| {
                        let ranges = source_range_to_timeline(
                            timeline,
                            source,
                            map,
                            rate,
                            MediaTime::from_ticks(from),
                            MediaTime::from_ticks(to),
                        )
                        .expect("preimage")
                        .into_iter()
                        .map(|range| json!([range.start().ticks(), range.end().ticks()]))
                        .collect::<Vec<_>>();
                        json!({ "interval": [from, to], "ranges": ranges })
                    })
                    .collect::<Vec<_>>();
                cases.push(json!({
                    "rate": rate_json(rate),
                    "timeline": { "start": timeline.start().ticks(), "end": timeline.end().ticks() },
                    "source": { "start": source.start().ticks(), "end": source.end().ticks() },
                    "timeMap": map,
                    "cases": found,
                }));
            }
        }
    }
    Value::Array(cases)
}

fn time_key(time: i64, source_time: i64, interpolation: Interpolation) -> TimeKeyframe {
    TimeKeyframe {
        time: MediaTime::from_ticks(time),
        source_time: MediaTime::from_ticks(source_time),
        interpolation,
    }
}

type TimeCurveClip = (TimeRange, TimeRange, TimeMap);

fn time_curve(
    keyframes: Vec<TimeKeyframe>,
    before: Extrapolation,
    after: Extrapolation,
) -> TimeMap {
    TimeMap::Curve {
        keyframes,
        before,
        after,
    }
}

fn timing(x1: f32, y1: f32, x2: f32, y2: f32) -> Interpolation {
    Interpolation::CubicBezier(CubicBezier::new(x1, y1, x2, y2))
}

fn handles(leave: f32, arrive: f32) -> Interpolation {
    Interpolation::ValueBezier(ValueBezier::unweighted(leave, arrive))
}

fn weighted_handles(x1: f32, leave: f32, x2: f32, arrive: f32) -> Interpolation {
    Interpolation::ValueBezier(ValueBezier::weighted(x1, leave, x2, arrive))
}

fn curved_time_curve_clips() -> Vec<TimeCurveClip> {
    let (hold, linear) = (Extrapolation::Hold, Interpolation::Linear);
    let table = Interpolation::Points {
        points: vec![
            EasingPoint { x: 0.25, y: 0.75 },
            EasingPoint { x: 0.5, y: -0.25 },
            EasingPoint { x: 0.75, y: 1.25 },
        ],
    };
    vec![
        (
            range(0, 120_000),
            range(0, 240_000),
            time_curve(
                vec![
                    time_key(0, 0, linear.clone()),
                    time_key(20_000, 60_000, Interpolation::Hold),
                    time_key(30_000, 90_000, timing(0.42, 0.0, 0.58, 1.0)),
                    time_key(50_000, 150_000, timing(0.3, -0.6, 0.7, 1.8)),
                    time_key(70_000, 30_000, table.clone()),
                    time_key(90_001, 200_000, linear.clone()),
                    time_key(110_000, 200_000, linear.clone()),
                ],
                hold,
                hold,
            ),
        ),
        (
            range(40_001, 300_000),
            range(10_000, 130_000),
            time_curve(
                vec![
                    time_key(50_000, 20_000, handles(150_000.0, -40_000.0)),
                    time_key(
                        110_000,
                        100_000,
                        weighted_handles(0.8, -260_000.0, 0.3, 90_000.5),
                    ),
                    time_key(170_003, 40_000, handles(30.0, 30.0)),
                    time_key(230_000, 40_000, timing(0.1, 2.5, 0.9, -1.5)),
                    time_key(260_000, 40_000, table),
                    time_key(280_000, 130_000, linear),
                ],
                hold,
                hold,
            ),
        ),
    ]
}

fn stepped_and_far_time_curve_clips() -> Vec<TimeCurveClip> {
    const HOURS: i64 = 3 * 3_600 * TICKS_PER_SECOND;
    let linear = Interpolation::Linear;
    let stepped = |count, position| Interpolation::Steps(Steps { count, position });
    vec![
        (
            range(0, 70_000),
            range(0, 90_000),
            time_curve(
                vec![
                    time_key(0, 0, stepped(4, StepPosition::End)),
                    time_key(10_001, 30_000, stepped(3, StepPosition::Start)),
                    time_key(20_000, 10_000, stepped(5, StepPosition::None)),
                    time_key(30_007, 80_000, stepped(2, StepPosition::Both)),
                    time_key(40_000, 80_000, stepped(7, StepPosition::End)),
                    time_key(50_000, 1, stepped(1, StepPosition::Start)),
                    time_key(60_000, 90_000, linear.clone()),
                ],
                Extrapolation::Hold,
                Extrapolation::Hold,
            ),
        ),
        (
            range(HOURS, HOURS + 240_000),
            range(2 * HOURS + 7, 2 * HOURS + 1_000_007),
            time_curve(
                vec![
                    time_key(HOURS + 11, 2 * HOURS + 900_000, linear.clone()),
                    time_key(
                        HOURS + 77_777,
                        2 * HOURS + 123_457,
                        timing(0.25, 0.1, 0.25, 1.0),
                    ),
                    time_key(
                        HOURS + 150_000,
                        2 * HOURS + 654_321,
                        weighted_handles(0.6, 400_000.0, 0.4, -100_000.0),
                    ),
                    time_key(HOURS + 230_001, 2 * HOURS + 1_000_007, linear),
                ],
                Extrapolation::Linear,
                Extrapolation::Linear,
            ),
        ),
    ]
}

fn time_curve_clips() -> Vec<TimeCurveClip> {
    let mut clips = curved_time_curve_clips();
    clips.extend(stepped_and_far_time_curve_clips());
    let ends = [
        Extrapolation::Hold,
        Extrapolation::Linear,
        Extrapolation::Repeat,
        Extrapolation::RepeatOffset,
        Extrapolation::PingPong,
    ];
    for before in ends {
        for after in ends {
            clips.push((
                range(0, 100_000),
                range(1_000, 61_000),
                time_curve(
                    vec![
                        time_key(40_000, 21_000, handles(4_000.0, 9_000.0)),
                        time_key(47_001, 30_000, Interpolation::Linear),
                        time_key(
                            52_000,
                            24_000,
                            Interpolation::Steps(Steps {
                                count: 3,
                                position: StepPosition::End,
                            }),
                        ),
                        time_key(55_000, 27_000, timing(0.5, 0.0, 0.5, 1.0)),
                        time_key(60_000, 25_000, Interpolation::Linear),
                    ],
                    before,
                    after,
                ),
            ));
        }
    }
    clips
}

fn time_curve_ticks(timeline: TimeRange, map: &TimeMap) -> Vec<i64> {
    let TimeMap::Curve { keyframes, .. } = map else {
        panic!("a curve");
    };
    let (start, end) = (timeline.start().ticks(), timeline.end().ticks());
    let (first, last) = (
        keyframes[0].time.ticks(),
        keyframes[keyframes.len() - 1].time.ticks(),
    );
    let period = last - first;
    let passes = ((start - first).div_euclid(period)..=(end - first).div_euclid(period))
        .map(|pass| first + pass * period);
    let mut ticks: Vec<i64> = keyframes
        .iter()
        .map(|key| key.time.ticks())
        .chain(passes)
        .chain([start, end])
        .flat_map(|tick| [tick - 2, tick - 1, tick, tick + 1, tick + 2])
        .chain((start..end).step_by(usize::try_from((end - start) / 41).expect("a step")))
        .filter(|tick| timeline.contains(MediaTime::from_ticks(*tick)))
        .collect();
    ticks.sort_unstable();
    ticks.dedup();
    ticks
}

fn time_curves() -> Value {
    let cases = time_curve_clips()
        .into_iter()
        .map(|(timeline, source, map)| {
            let rate = rate((30, 1));
            let times = time_curve_ticks(timeline, &map)
                .into_iter()
                .map(|tick| {
                    let shown = picture_source_time(
                        timeline,
                        source,
                        &map,
                        rate,
                        MediaTime::from_ticks(tick),
                    )
                    .expect("source time");
                    json!([tick, shown.ticks()])
                })
                .collect::<Vec<_>>();
            json!({
                "rate": rate_json(rate),
                "timeline": { "start": timeline.start().ticks(), "end": timeline.end().ticks() },
                "source": { "start": source.start().ticks(), "end": source.end().ticks() },
                "timeMap": map,
                "cases": times,
            })
        })
        .collect();
    Value::Array(cases)
}

fn time_curve_stretches() -> Value {
    let cases = time_curve_clips()
        .into_iter()
        .map(|(timeline, source, map)| {
            let rate = rate((30, 1));
            let times = ClipTimes::new(timeline, source, &map, rate).expect("stretches");
            let stretches = times
                .stretches()
                .iter()
                .map(|stretch| {
                    let direction = match stretch.direction {
                        Direction::Rising => "rising",
                        Direction::Falling => "falling",
                        Direction::Still => "still",
                    };
                    json!([
                        stretch.from,
                        stretch.to,
                        direction,
                        stretch.low,
                        stretch.high
                    ])
                })
                .collect::<Vec<_>>();
            json!({
                "rate": rate_json(rate),
                "timeline": { "start": timeline.start().ticks(), "end": timeline.end().ticks() },
                "source": { "start": source.start().ticks(), "end": source.end().ticks() },
                "timeMap": map,
                "stretches": stretches,
            })
        })
        .collect();
    Value::Array(cases)
}

/// Samples to the tick at or before them, negative ones included.
fn samples() -> Value {
    let mut cases = Vec::new();
    for sample_rate in [8_000, 22_050, 44_100, 48_000, 96_000] {
        for sample in [
            -48_001, -3, -2, -1, 0, 1, 2, 3, 44_099, 44_100, 48_000, 123_457,
        ] {
            cases.push(json!([
                sample,
                sample_rate,
                sample_ticks_floor(sample, sample_rate)
            ]));
        }
    }
    Value::Array(cases)
}

/// Times in seconds and their ticks, rounded to the nearest tick as the native host reads them.
fn seconds() -> Value {
    let ntsc = rate((30_000, 1_001));
    let mut ticks: Vec<i64> = (0..=200)
        .map(|frame| start(ntsc, frame))
        .chain((0..200).map(|step| step * 7_919))
        .chain([-4_004, -1, 1, 58, 59, 120_119, 120_120, 9_007_199_254])
        .collect();
    ticks.sort_unstable();
    ticks.dedup();
    let scale = f64::from(u32::try_from(TICKS_PER_SECOND).expect("ticks per second"));
    ticks
        .into_iter()
        .map(|tick| {
            #[allow(clippy::cast_precision_loss)]
            let seconds = tick as f64 / scale;
            #[allow(clippy::cast_possible_truncation)]
            let read = (seconds * scale).round() as i64;
            assert_eq!(read, tick, "{seconds} s reads as its own tick");
            json!([seconds, tick])
        })
        .collect()
}

/// Rounding quantum and presentation slack for rounded and exact stream timestamps.
fn presentation_slacks() -> Value {
    let rounded = |num: i64, den: i64, base: i64, scale: i64| {
        (0..i64::try_from(alpha2_time::ROUNDING_SCAN_FRAMES).expect("frames"))
            .map(|frame| (2 * frame * den * base + num) / (2 * num) * scale)
            .collect::<Vec<_>>()
    };
    // Stills held 3, 3, 3, 4, 4 and 4 s, in `units` per second.
    let stills = |units: i64| {
        [0, 3, 6, 9, 13, 17, 21]
            .iter()
            .map(|second| second * units)
            .collect::<Vec<_>>()
    };
    let streams: [((i64, i64), Vec<i64>); 18] = [
        ((1, 1_000), rounded(30_000, 1_001, 1_000, 1)),
        ((1, 16_000), rounded(30_000, 1_001, 1_000, 16)),
        ((1, 600), rounded(30_000, 1_001, 600, 1)),
        ((1, 100), rounded(30_000, 1_001, 100, 1)),
        ((1, 600), rounded(30, 1, 600, 1)),
        ((1, 1_000), rounded(25, 1, 1_000, 1)),
        ((1, 90_000), rounded(30_000, 1_001, 90_000, 1)),
        ((1_001, 30_000), (0..64).collect()),
        ((1, 12), (0..6).collect()),
        ((1, 90_000), vec![0, 1_500, 3_000, 6_000, 7_500, 10_500]),
        ((1, 1_000), vec![0, 17, 33, 67, 83, 100, 133, 150]),
        ((1, 15_360), vec![67, 0, 33, 33, 100, 133]),
        ((1, 1_000), vec![0, 33]),
        ((0, 0), vec![0, 33, 67, 100]),
        // Unequal holds and two exact rates mixed are not a rounding; stills at 0, 3, 7, 10 and
        // 14 s are also a 3.5 s period rounded to seconds.
        ((1, 90_000), stills(90_000)),
        ((1, 1_000), stills(1_000)),
        ((1, 90_000), vec![0, 3_003, 6_757, 9_760, 13_514, 16_517]),
        ((1, 90_000), vec![0, 270_000, 630_000, 900_000, 1_260_000]),
    ];
    streams
        .into_iter()
        .map(|((num, den), timestamps)| {
            let quantum = alpha2_time::rounding_quantum(&timestamps);
            json!({
                "timeBase": { "num": num, "den": den },
                "timestamps": timestamps,
                "quantum": quantum,
                "slackTicks": alpha2_time::presentation_slack(num, den, quantum).ticks(),
            })
        })
        .collect()
}

fn picture_grids() -> Value {
    let frames = i64::try_from(alpha2_time::ROUNDING_SCAN_FRAMES).expect("frames");
    let nearest = |num: i64, den: i64, base: i64, scale: i64, from: i64| {
        (0..frames)
            .map(|frame| ((2 * frame * den * base + num) / (2 * num) + from) * scale)
            .collect::<Vec<_>>()
    };
    let down = (0..frames)
        .map(|frame| frame * 1_001 / 30)
        .collect::<Vec<_>>();
    let mut with_gaps = nearest(60, 1, 1_000, 1, 0);
    with_gaps.retain(|time| time % 100 != 50);
    let copied = |base: i64| {
        nearest(30_000, 1_001, 1_000, 1, 0)
            .into_iter()
            .map(|ms| (ms * base + 500) / 1_000)
            .collect::<Vec<_>>()
    };
    let streams: [(i64, Vec<i64>); 16] = [
        (1_000, nearest(30, 1, 1_000, 1, 0)),
        (1_000, nearest(30_000, 1_001, 1_000, 1, 0)),
        (1_000, nearest(24_000, 1_001, 1_000, 1, 0)),
        (1_000, nearest(60_000, 1_001, 1_000, 1, 0)),
        (1_000, nearest(144, 1, 1_000, 1, 0)),
        (1_000, nearest(30, 1, 1_000, 1, 7)),
        (1_000, down),
        (1_000, with_gaps),
        (600, nearest(30_000, 1_001, 600, 1, 0)),
        (16_000, nearest(30_000, 1_001, 1_000, 16, 0)),
        (57_600, copied(57_600)),
        (1_000, nearest(25, 1, 1_000, 1, 0)),
        (1_000, nearest(2_398, 100, 1_000, 1, 0)),
        (90_000, nearest(24_000, 1_001, 90_000, 1, 0)),
        (1_000, vec![0, 17, 33, 67, 83, 100, 133, 150]),
        (1_000, vec![0, 33]),
    ];
    streams
        .into_iter()
        .map(|(den, timestamps)| {
            let grid = alpha2_time::picture_grid(&timestamps, 1, den);
            let placements = grid.map_or_else(Vec::new, |grid| {
                timestamps
                    .iter()
                    .step_by(9)
                    .map(|&timestamp| timestamp * TICKS_PER_SECOND / den)
                    .flat_map(|at| [at - 125, at - 61, at, at + 62, at + 125, at + 432_000_000])
                    .map(|at| json!([at, grid.place(MediaTime::from_ticks(at)).ticks()]))
                    .collect()
            });
            let last_ends = grid.map_or_else(Vec::new, |grid| {
                let last = timestamps[timestamps.len() - 1] * TICKS_PER_SECOND / den;
                let period = grid.rate().frame_start(1).expect("a period").ticks();
                [
                    0,
                    -500,
                    period - 190,
                    period - 60,
                    period,
                    period + 100,
                    9 * period,
                ]
                .map(|length| {
                    let end = last + length;
                    let shown =
                        grid.last_end(MediaTime::from_ticks(last), MediaTime::from_ticks(end));
                    json!([last, end, shown.ticks()])
                })
                .to_vec()
            });
            json!({
                "timeResolution": den,
                "timestamps": timestamps,
                "grid": grid.map(|grid| json!({
                    "rate": rate_json(grid.rate()),
                    "phase": grid.phase().ticks(),
                    "halfUnit": grid.half_unit().ticks(),
                    "lead": grid.lead().ticks(),
                    "reach": grid.reach().ticks(),
                    "slack": grid.slack().ticks(),
                })),
                "placements": placements,
                "lastEnds": last_ends,
            })
        })
        .collect()
}

/// Audio frame grids for rounded and exact timestamps, and where a first frame lands on each.
fn audio_frame_grids() -> Value {
    // Rounded half away from zero, like `FFmpeg`'s `av_rescale_q`.
    let rounded = |start: i64, period: i64, rate: i64, den: i64, count: i64| {
        (0..count)
            .map(|k| {
                let scaled = 2 * (start + k * period) * den;
                scaled.signum() * ((scaled.abs() + rate) / (2 * rate))
            })
            .collect::<Vec<_>>()
    };
    let frames = i64::try_from(alpha2_time::ROUNDING_SCAN_FRAMES).expect("frames");
    // Matroska's milliseconds copied into MP4 (`audio-seek-aac-remux.mp4`): 0, 1024, then 8 short.
    let remux = [0, 1_024]
        .into_iter()
        .chain((2..frames).map(|k| k * 1_024 - 8))
        .collect::<Vec<_>>();
    let mut missing = rounded(0, 1_024, 48_000, 1_000, frames);
    missing.remove(10);
    let streams: [(i64, u32, Vec<i64>); 16] = [
        // AAC in Matroska, 48 and 44.1 kHz, from its priming frame.
        (1_000, 48_000, rounded(-1_024, 1_024, 48_000, 1_000, frames)),
        (1_000, 44_100, rounded(-1_024, 1_024, 44_100, 1_000, frames)),
        // Opus in WebM, libopus's 312-sample pre-skip and FFmpeg's 120.
        (1_000, 48_000, rounded(-312, 960, 48_000, 1_000, frames)),
        (1_000, 48_000, rounded(-120, 960, 48_000, 1_000, frames)),
        (48_000, 48_000, remux),
        // A time base of the sample rate, and MPEG-TS's 1/90000.
        (48_000, 48_000, (0..frames).map(|k| k * 1_024).collect()),
        (
            90_000,
            48_000,
            (0..frames).map(|k| 126_000 + k * 1_920).collect(),
        ),
        // Vorbis's long and short blocks; a missing packet; too coarse a unit; too few.
        (1_000, 48_000, vec![0, 3, 15, 36, 58, 79, 100]),
        (1_000, 48_000, missing),
        (50, 48_000, rounded(0, 1_024, 48_000, 50, frames)),
        (1_000, 48_000, vec![0, 21]),
        // Opus's 20 ms frames, which milliseconds hold exactly.
        (1_000, 48_000, (0..frames).map(|k| k * 20).collect()),
        // Timestamps that allow too many periods to search, and the two sides of the bound.
        (1_000, 48_000, vec![0, 3_000_000, 7_000_000]),
        (1_000, 48_000, vec![0, 3_000_000_000_000, 7_000_000_000_000]),
        (12, 48_000, vec![0, 2, 5]),
        (11, 48_000, vec![0, 2, 5]),
    ];
    streams
        .into_iter()
        .map(|(den, rate, timestamps)| {
            let grid = alpha2_time::audio_frame_grid(&timestamps, 1, den, rate);
            let placements = grid.map_or_else(Vec::new, |grid| {
                let unit = i64::from(rate) / den;
                timestamps
                    .iter()
                    .take(4)
                    .flat_map(|&timestamp| {
                        let at = timestamp * i64::from(rate) / den;
                        [
                            (at, grid.period),
                            (at + unit, grid.period),
                            (at + grid.period / 3, grid.period - grid.period / 3),
                            (at + 3 * unit, grid.period),
                        ]
                    })
                    .map(|(at, frames)| json!([at, frames, grid.place(at, frames)]))
                    .collect()
            });
            json!({
                "timeResolution": den,
                "sampleRate": rate,
                "timestamps": timestamps,
                "grid": grid.map(|grid| json!({
                    "anchor": grid.anchor,
                    "period": grid.period,
                    "startTolerance": grid.start_tolerance,
                    "trimmedTolerance": grid.trimmed_tolerance,
                })),
                "placements": placements,
            })
        })
        .collect()
}

#[test]
fn the_time_rules_table_is_the_engines() {
    let table = json!({
        "description": "The engine's time rules, generated by crates/engine/tests/time_rules.rs (ALPHA2_UPDATE_GOLDENS=1 rewrites it). TypeScript ports run it: alpha2 (Alpha2Exporter, secondsToTicks, samplesToTicks, roundingQuantum, presentationSlackTicks, pictureGrid, placeOnPictureGrid, lastEndOnPictureGrid, audioFrameGrid, placeOnAudioFrameGrid, timeHandlesValid, cubicBezierAt, valueCurveAt, curveValueAt, timingCurveBetween, stepsAt, pointsAt) and @alpha2-sh/editor (frameAt, frameStart, cubicBezierAt, valueCurveAt, clipSourceTime, clipTimelineTime).",
        "frames": frames(),
        "exports": exports(),
        "curves": curves(),
        "timeHandles": time_handles(),
        "valueCurves": value_curves(),
        "curveParts": curve_parts(),
        "steps": steps(),
        "points": points(),
        "sourceTimes": source_times(),
        "sourceRangesToTimeline": source_ranges(),
        "timeCurves": time_curves(),
        "timeCurveStretches": time_curve_stretches(),
        "samplesToTicks": samples(),
        "secondsToTicks": seconds(),
        "presentationSlack": presentation_slacks(),
        "pictureGrid": picture_grids(),
        "audioFrameGrid": audio_frame_grids(),
    });
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&table).expect("serializes")
    );
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden/time-rules-corpus.json");
    if std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        std::fs::write(&path, &text).expect("writes the table");
        return;
    }
    let pinned = std::fs::read_to_string(&path).expect("tests/golden/time-rules-corpus.json");
    assert!(
        pinned == text,
        "tests/golden/time-rules-corpus.json differs from the engine's rules; rerun with ALPHA2_UPDATE_GOLDENS=1 after an intended change"
    );
}
