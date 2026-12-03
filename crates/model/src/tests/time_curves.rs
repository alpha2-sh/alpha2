use super::*;
use crate::{
    Extrapolation, Interpolation, MAX_KEYFRAMES, ModelError, TimeKeyframe, TimeMap, TimeMapProblem,
    TimelineValue,
};

fn key(time: i64, source_time: i64) -> TimeKeyframe {
    TimeKeyframe {
        time: MediaTime(time),
        source_time: MediaTime(source_time),
        interpolation: Interpolation::Linear,
    }
}

fn curve(keys: &[(i64, i64)]) -> TimeMap {
    ending(keys, Extrapolation::Hold, Extrapolation::Hold)
}

fn ending(keys: &[(i64, i64)], before: Extrapolation, after: Extrapolation) -> TimeMap {
    TimeMap::Curve {
        keyframes: keys
            .iter()
            .map(|(time, value)| key(*time, *value))
            .collect(),
        before,
        after,
    }
}

fn key_times(map: &TimeMap) -> Vec<i64> {
    let TimeMap::Curve { keyframes, .. } = map else {
        panic!("a curve");
    };
    keyframes.iter().map(|key| key.time.ticks()).collect()
}

fn problem_of(map: TimeMap) -> Option<TimeMapProblem> {
    let mut project = project();
    project.timeline.tracks[0].clips[0].time_map = map;
    match project.validate() {
        Ok(()) => None,
        Err(ModelError::InvalidTimeMap { problem, .. }) => Some(problem),
        Err(other) => panic!("another error: {other}"),
    }
}

#[test]
fn a_time_curve_reads_and_writes_as_written() {
    let text = concat!(
        r#"{"type":"curve","keyframes":["#,
        r#"{"time":0,"source_time":0,"interpolation":{"type":"hold"}},"#,
        r#"{"time":10,"source_time":5,"interpolation":{"type":"linear"}},"#,
        r#"{"time":20,"source_time":9,"interpolation":{"type":"cubic_bezier","x1":0.25,"y1":0.1,"x2":0.25,"y2":1.0}},"#,
        r#"{"time":30,"source_time":40,"interpolation":{"type":"value_bezier","leave":12.0,"arrive":-3.5}},"#,
        r#"{"time":40,"source_time":20,"interpolation":{"type":"value_bezier","x1":0.5,"leave":1.0,"x2":0.75,"arrive":0.0}},"#,
        r#"{"time":50,"source_time":60,"interpolation":{"type":"steps","count":4,"position":"start"}},"#,
        r#"{"time":60,"source_time":70,"interpolation":{"type":"points","points":[{"x":0.5,"y":0.25}]}},"#,
        r#"{"time":70,"source_time":80,"interpolation":{"type":"linear"}}"#,
        r#"],"before":"ping_pong","after":"repeat_offset"}"#,
    );
    let map: TimeMap = serde_json::from_str(text).expect("a curve");
    assert_eq!(serde_json::to_string(&map).expect("JSON"), text);
    let held = r#"{"type":"curve","keyframes":[{"time":0,"source_time":0,"interpolation":{"type":"linear"}},{"time":9,"source_time":9,"interpolation":{"type":"linear"}}]}"#;
    let map: TimeMap = serde_json::from_str(held).expect("a curve");
    assert_eq!(
        serde_json::to_string(&map).expect("JSON"),
        held,
        "hold ends are left out"
    );
    for unknown in [
        r#"{"type":"curve","keyframes":[],"speed":2}"#,
        r#"{"type":"curve","keyframes":[{"time":0,"source_time":0,"interpolation":{"type":"linear"},"value":1}]}"#,
        r#"{"type":"curve"}"#,
    ] {
        assert!(
            serde_json::from_str::<TimeMap>(unknown).is_err(),
            "{unknown}"
        );
    }
}

#[test]
fn a_time_curve_is_valid_when_its_keys_ascend_inside_the_source_range() {
    use TimeMapProblem::{Interpolation as Curved, KeyframeCount, OutsideSource, TimeOrder};
    let end = project().timeline.tracks[0].clips[0]
        .source_range
        .end()
        .ticks();
    assert_eq!(problem_of(curve(&[(0, 0), (60_000, end)])), None);
    assert_eq!(
        problem_of(curve(&[(-500_000, 40), (900_000, 30)])),
        None,
        "keys may lie outside the timeline range and fall"
    );
    assert_eq!(
        problem_of(curve(&[(5, 7)])),
        Some(KeyframeCount { found: 1 })
    );
    assert_eq!(problem_of(curve(&[])), Some(KeyframeCount { found: 0 }));
    assert_eq!(
        problem_of(curve(&[(0, 0), (10, 5), (10, 6)])),
        Some(TimeOrder { keyframe: 2 })
    );
    assert_eq!(
        problem_of(curve(&[(0, 0), (10, 5), (9, 6)])),
        Some(TimeOrder { keyframe: 2 })
    );
    assert_eq!(
        problem_of(curve(&[(0, -1), (10, 5)])),
        Some(OutsideSource { keyframe: 0 })
    );
    assert_eq!(
        problem_of(curve(&[(0, 0), (10, end + 1)])),
        Some(OutsideSource { keyframe: 1 })
    );
    let mut bent = curve(&[(0, 0), (10, 5)]);
    let TimeMap::Curve { keyframes, .. } = &mut bent else {
        panic!("a curve");
    };
    keyframes[1].interpolation =
        Interpolation::ValueBezier(crate::ValueBezier::weighted(0.75, 0.0, 0.25, f32::NAN));
    assert_eq!(problem_of(bent), Some(Curved { keyframe: 1 }));
}

#[test]
fn a_time_curve_problem_names_the_clip_and_the_keyframe() {
    let mut project = project();
    project.timeline.tracks[0].clips[0].time_map = curve(&[(0, 0), (10, 5), (10, 6)]);
    assert_eq!(
        project.validate().expect_err("an error").to_string(),
        "keyframe 2 of clip clip-a's time curve is not after the one before it"
    );
    project.timeline.tracks[0].clips[0].time_map = curve(&[(0, 0)]);
    assert_eq!(
        project.validate().expect_err("an error").to_string(),
        format!("the time curve of clip clip-a takes 2 to {MAX_KEYFRAMES} keyframes, not 1")
    );
}

#[test]
fn a_curve_that_plays_too_many_passes_is_refused() {
    let most = i64::try_from(MAX_KEYFRAMES).expect("a count");
    let passes = |timeline: (i64, i64), keys: &[(i64, i64)], before, after| {
        let mut project = project();
        let clip = &mut project.timeline.tracks[0].clips[0];
        clip.timeline_range =
            TimeRange::new(MediaTime(timeline.0), MediaTime(timeline.1)).expect("range");
        clip.time_map = ending(keys, before, after);
        match project.validate() {
            Ok(()) => None,
            Err(ModelError::InvalidTimeMap {
                problem: TimeMapProblem::Passes { found },
                ..
            }) => Some(found),
            Err(other) => panic!("another error: {other}"),
        }
    };
    let (hold, repeats) = (Extrapolation::Hold, Extrapolation::Repeat);
    let two = [(0, 0), (1, 1)];
    assert_eq!(passes((0, most), &two, hold, repeats), None);
    assert_eq!(
        passes((0, most + 1), &two, hold, repeats),
        Some(most.unsigned_abs() + 1)
    );
    let late = [(most, 0), (most + 1, 1)];
    assert_eq!(
        passes((1, most + 1), &late, Extrapolation::PingPong, hold),
        None
    );
    assert_eq!(
        passes((0, most + 1), &late, Extrapolation::RepeatOffset, hold),
        Some(most.unsigned_abs() + 1)
    );
    assert_eq!(
        passes((0, most * 4), &two, hold, Extrapolation::Linear),
        None,
        "an end that does not repeat plays no pass"
    );
    let three = [(0, 0), (1, 1), (2, 0)];
    assert_eq!(
        passes((0, most), &three, hold, repeats),
        None,
        "half the passes of twice the segments"
    );
    assert_eq!(
        passes((0, most + 1), &three, hold, repeats),
        Some(most.unsigned_abs() + 2)
    );
}

#[test]
fn a_split_keeps_the_keys_that_decide_each_part() {
    let whole = curve(&[(0, 0), (100, 10), (200, 5), (300, 40), (400, 40)]);
    let part = |window| {
        let mut map = whole.clone();
        map.keep_window(window);
        key_times(&map)
    };
    assert_eq!(part((120, 180)), [100, 200]);
    assert_eq!(part((100, 201)), [100, 200, 300]);
    assert_eq!(part((0, 100)), [0, 100]);
    assert_eq!(part((250, 400)), [200, 300, 400]);
    assert_eq!(
        part((-50, -10)),
        [0, 100],
        "a part before the keys keeps two"
    );
    assert_eq!(
        part((500, 600)),
        [300, 400],
        "a part after the keys keeps two"
    );
}

#[test]
fn a_part_a_repeat_reaches_into_keeps_every_key() {
    let keys = [(0, 0), (100, 10), (200, 5), (300, 40)];
    for end in [
        Extrapolation::Linear,
        Extrapolation::Repeat,
        Extrapolation::RepeatOffset,
        Extrapolation::PingPong,
    ] {
        let mut after = ending(&keys, Extrapolation::Hold, end);
        after.keep_window((120, 301));
        assert_eq!(key_times(&after), [0, 100, 200, 300], "{end:?} after");
        let mut inside = ending(&keys, Extrapolation::Hold, end);
        inside.keep_window((120, 180));
        assert_eq!(key_times(&inside), [100, 200], "{end:?} not reached");
        let mut before = ending(&keys, end, Extrapolation::Hold);
        before.keep_window((-1, 50));
        assert_eq!(key_times(&before), [0, 100, 200, 300], "{end:?} before");
    }
}

#[test]
fn moving_a_clip_moves_its_time_curve() {
    let mut map = curve(&[(0, 7), (100, 10), (200, 5)]);
    map.shift(-30);
    assert_eq!(map, curve(&[(-30, 7), (70, 10), (170, 5)]));
    let mut forward = TimeMap::Forward;
    forward.shift(10);
    forward.keep_window((0, 1));
    assert_eq!(forward, TimeMap::Forward);
}

#[test]
fn the_clip_walker_visits_the_time_map() {
    let mut project = project();
    project.timeline.tracks[0].clips[0].time_map = curve(&[(0, 0), (100, 10)]);
    project.for_each_timeline_value_mut(&mut |_, at, value| {
        if at == "Clip.time_map" {
            value.shift(5);
        }
    });
    assert_eq!(
        project.timeline.tracks[0].clips[0].time_map,
        curve(&[(5, 0), (105, 10)])
    );
}

#[test]
fn the_lint_names_a_time_curve_key_that_decides_no_tick() {
    use crate::LintIssue;

    let mut project = project();
    project.timeline.tracks[0].clips[0].time_map = curve(&[
        (-90_000, 0),
        (-10, 5),
        (60_000, 9),
        (200_000, 30),
        (300_000, 40),
    ]);
    let unreached: Vec<(String, i64)> = project
        .lint()
        .into_iter()
        .filter_map(|issue| match issue {
            LintIssue::UnreachedKeyframe { property, time, .. } => Some((property, time.ticks())),
            _ => None,
        })
        .collect();
    assert_eq!(
        unreached,
        [
            ("time_map".to_owned(), -90_000),
            ("time_map".to_owned(), 300_000)
        ]
    );
    project.timeline.tracks[0].clips[0].time_map = ending(
        &[(60_000, 9), (200_000, 30), (300_000, 40)],
        Extrapolation::Repeat,
        Extrapolation::Hold,
    );
    assert!(
        !project
            .lint()
            .iter()
            .any(|issue| matches!(issue, LintIssue::UnreachedKeyframe { .. })),
        "a repeat before the keys reaches each of them"
    );
}
