use super::*;

const LINE: &str = r#"{ "type": "curve", "keyframes": [
    { "time": 0, "source_time": 1000, "interpolation": { "type": "linear" } },
    { "time": 100, "source_time": 1300, "interpolation": { "type": "linear" } } ] }"#;

fn clip_of(time_map: &str) -> String {
    format!(
        r#"{{ "id": "a", "source_id": "s", "timeline_range": {{ "start": 0, "end": 100 }},
             "source_range": {{ "start": 1000, "end": 1300 }}, "time_map": {time_map} }}"#
    )
}

#[test]
fn time_curve_services_match_the_pinned_answers() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/time_curve_services.json"
    );
    let actual: serde_json::Map<String, Value> = parity_cases()
        .into_iter()
        .map(|(name, answer)| (name.to_owned(), Value::String(answer)))
        .collect();
    let actual = Value::Object(actual);
    if std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        let text = serde_json::to_string_pretty(&actual).expect("JSON") + "\n";
        std::fs::write(path, text).expect("write the golden");
        return;
    }
    let pinned: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("golden")).expect("JSON");
    assert_eq!(
        actual, pinned,
        "rerun with ALPHA2_UPDATE_GOLDENS=1 after an intended change"
    );
}

#[test]
fn each_export_answers_as_the_evaluator_does() {
    let rate = (30, 1);
    assert_eq!(
        sample_time_curve(&clip_of(LINE), rate, &[0, 50, 100]).expect("samples"),
        "[[1000.0,0.0],[1150.0,3.0],[1300.0,3.0]]"
    );
    assert_eq!(
        clip_source_times(&clip_of(LINE), rate, &[-5, 50, 99, 400]).expect("times"),
        "[1000,1150,1297,1299]"
    );
    assert_eq!(
        clip_stretches(&clip_of(LINE), rate).expect("stretches"),
        r#"[{"direction":"rising","from":0,"high":1297,"low":1000,"to":100}]"#
    );
    assert_eq!(
        clip_timeline_ranges(&clip_of(LINE), rate, &[1150, 1180, 0, 5000, 2000, 3000])
            .expect("ranges"),
        r#"[[{"end":60,"start":50}],[{"end":100,"start":0}],[]]"#
    );
    assert_eq!(
        clip_timeline_times(&clip_of(LINE), rate, &[1150, 1299]).expect("times"),
        "[[50],[]]"
    );
    assert_eq!(
        time_curve_segments(LINE).expect("segments"),
        r#"[{"controls":null,"end":{"time":100,"value":1300},"kind":"linear","start":{"time":0,"value":1000}}]"#
    );
    assert_eq!(
        time_curve_segments(r#"{ "type": "reverse" }"#).expect("segments"),
        "[]"
    );
    let keyed: TimeMap =
        serde_json::from_str(&insert_time_key(LINE, 25.0, 1000.0, 1300.0).expect("a key"))
            .expect("a time map");
    let mut expected: TimeMap = serde_json::from_str(LINE).expect("a time map");
    crate::insert_time_key(
        &mut expected,
        MediaTime(25),
        TimeRange::new(MediaTime(1000), MediaTime(1300)).expect("a range"),
    )
    .expect("a key");
    assert_eq!(keyed, expected);
    assert_eq!(
        insert_time_key(LINE, 100.0, 1000.0, 1300.0),
        to_text(&time_map(LINE).expect("a curve"))
    );
    let made = time_curve_from_speeds(
        1000.0,
        r#"[{ "time": 0, "speed": 3 }, { "time": 100, "speed": 3 }]"#,
    )
    .expect("a curve");
    assert_eq!(
        serde_json::from_str::<Value>(&made).expect("JSON"),
        json!({
            "timeMap": {
                "type": "curve",
                "before": "linear",
                "after": "linear",
                "keyframes": [
                    { "time": 0, "source_time": 1000, "interpolation": { "type": "linear" } },
                    { "time": 100, "source_time": 1300, "interpolation": { "type": "linear" } },
                ],
            },
            "reach": [1000, 1300],
        })
    );
}

#[test]
fn a_clip_or_time_map_no_project_can_hold_is_refused() {
    let descending = LINE.replace(r#""time": 100"#, r#""time": 0"#);
    let rate = (30, 1);
    for error in [
        sample_time_curve(&clip_of(&descending), rate, &[0]),
        clip_stretches(&clip_of(&descending), rate),
        clip_source_times(&clip_of(&descending), rate, &[0]),
        clip_timeline_ranges(&clip_of(&descending), rate, &[0, 1]),
        clip_timeline_times(&clip_of(&descending), rate, &[0]),
    ] {
        assert_eq!(
            error.expect_err("keyframes that do not ascend"),
            "invalid clip: keyframe 1 of the time curve is not after the one before it"
        );
    }
    for call in [
        time_curve_segments as fn(&str) -> Result<String, String>,
        |map| insert_time_key(map, 50.0, 1000.0, 1300.0),
        |map| time_auto_tangents(map, "flat", None),
    ] {
        assert_eq!(
            call(&descending).expect_err("keyframes that do not ascend"),
            "invalid time map: keyframe 1 of the time curve is not after the one before it"
        );
        assert!(
            call("{")
                .expect_err("not JSON")
                .starts_with("invalid time map: ")
        );
    }
    let outside = LINE.replace("1300", "1301");
    assert_eq!(
        clip_stretches(&clip_of(&outside), rate).expect_err("past the source"),
        "invalid clip: keyframe 1 of the time curve is outside the source range"
    );
    assert!(time_curve_segments(&outside).is_ok());
    assert!(
        clip_stretches(&clip_of(LINE), (30, 0))
            .expect_err("no frame rate")
            .starts_with("invalid frame rate: ")
    );
    assert_eq!(
        clip_timeline_ranges(&clip_of(LINE), rate, &[0, 1, 2]).expect_err("half a range"),
        "invalid clip: source ranges are pairs of ticks, not 3 numbers"
    );
}

#[test]
fn a_refused_time_edit_says_why() {
    assert_eq!(
        insert_time_key(LINE, 101.0, 1000.0, 1300.0).expect_err("past the keys"),
        "invalid time map: the time lies outside the keyframes"
    );
    assert_eq!(
        insert_time_key(r#"{ "type": "forward" }"#, 50.0, 1000.0, 1300.0).expect_err("not a curve"),
        "invalid time map: only a curve takes a keyframe"
    );
    assert!(insert_time_key(LINE, 0.5, 1000.0, 1300.0).is_err());
    assert_eq!(
        insert_time_key(LINE, 50.0, 1300.0, 1000.0).expect_err("a backwards source"),
        "invalid time map: the source range ends before it starts"
    );
    assert!(insert_time_key(LINE, 50.0, 1000.0, 1300.5).is_err());
    let overshoot = r#"{ "type": "curve", "keyframes": [
        { "time": 0, "source_time": 0,
          "interpolation": { "type": "cubic_bezier", "x1": 0.25, "y1": 0, "x2": 0.75, "y2": 1.5 } },
        { "time": 120000, "source_time": 239999, "interpolation": { "type": "linear" } } ] }"#;
    assert_eq!(
        insert_time_key(overshoot, 99_000.0, 0.0, 240_000.0).expect_err("past the source"),
        "invalid time map: a key added by the cut lies outside the accepted range"
    );
    assert!(insert_time_key(overshoot, 60_000.0, 0.0, 240_000.0).is_ok());
    assert_eq!(
        time_auto_tangents(LINE, "sharp", None).expect_err("an unknown mode"),
        "invalid curve: a tangent mode is smooth, monotone, flat or linear, not sharp"
    );
    assert_eq!(
        time_auto_tangents(r#"{ "type": "forward" }"#, "flat", None).expect("unchanged"),
        r#"{"type":"forward"}"#
    );
    assert_eq!(
        time_curve_from_speeds(0.0, r#"[{ "time": 0, "speed": 1 }]"#).expect_err("one point"),
        "invalid speed points: speed points lie at two times or more"
    );
    assert!(
        time_curve_from_speeds(0.0, r#"[{ "time": 0, "speed": null }]"#)
            .expect_err("not a number")
            .starts_with("invalid speed points: ")
    );
}
