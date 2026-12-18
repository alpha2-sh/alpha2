use super::*;

const RAMP: &str = r#"{ "mode": "keyframes", "keyframes": [
    { "time": 0, "value": 0, "interpolation": { "type": "linear" } },
    { "time": 100, "value": 1, "interpolation": { "type": "linear" } } ] }"#;

#[test]
fn curve_services_match_the_pinned_answers() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/curve_services.json"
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
fn a_value_no_project_can_hold_is_refused() {
    let descending = RAMP.replace(r#""time": 100"#, r#""time": 0"#);
    for call in [curve_segments, to_value_curves, to_timing_curves] {
        let error = call(&descending).expect_err("keyframes that do not ascend");
        assert!(error.starts_with("invalid curve: "), "{error}");
        assert!(
            call("{")
                .expect_err("not JSON")
                .starts_with("invalid curve: ")
        );
    }
    assert!(sample_curve(&descending, &[0]).is_err());
    assert!(curve_range(&descending, 0.0, 10.0).is_err());
    assert!(insert_key(&descending, 50.0, None, None).is_err());
    assert!(materialize_curve(&descending, 0.0, 10.0).is_err());
    assert!(auto_tangents(&descending, "flat", None).is_err());
}

#[test]
fn a_refused_edit_says_why() {
    assert_eq!(
        insert_key(RAMP, 100.0, None, None).expect_err("on a key"),
        "invalid curve: a keyframe already lies at the time"
    );
    assert_eq!(
        insert_key(RAMP, 101.0, None, None).expect_err("past the keys"),
        "invalid curve: the time lies outside the keyframes"
    );
    assert!(insert_key(RAMP, 0.5, None, None).is_err());
    assert_eq!(
        curve_range(RAMP, 10.0, 0.0).expect_err("a backwards range"),
        "invalid curve: the range ends before it starts"
    );
    assert_eq!(
        auto_tangents(RAMP, "sharp", None).expect_err("an unknown mode"),
        "invalid curve: a tangent mode is smooth, monotone, flat or linear, not sharp"
    );
    let repeating = RAMP.replace(
        r#""mode": "keyframes""#,
        r#""mode": "keyframes", "after": "repeat""#,
    );
    assert_eq!(
        materialize_curve(&repeating, 0.0, 20_000_000.0).expect_err("too many passes"),
        "invalid curve: the result would hold too many keyframes"
    );
    let level = r#"{ "mode": "keyframes", "keyframes": [
        { "time": 0, "value": 1, "interpolation": { "type": "value_bezier", "leave": 1, "arrive": 1 } },
        { "time": 100, "value": 1, "interpolation": { "type": "linear" } } ] }"#;
    assert_eq!(
        to_timing_curves(level).expect_err("a level value curve"),
        "invalid curve: a part of the segment has no timing curve"
    );
    assert!(
        insert_point_key(
            r#"{ "mode": "constant", "value": { "x": 0, "y": 0 } }"#,
            5.0,
            16,
            9
        )
        .is_err()
    );
    assert!(
        insert_point_key(
            r#"{ "mode": "constant", "value": { "x": 0, "y": 0 } }"#,
            5.0,
            0,
            9
        )
        .is_err()
    );
}

#[test]
fn a_curve_from_numbers_needs_a_segment_and_finite_numbers() {
    assert!(curve_from_slopes(0.0, 1.0, 1.0).is_err());
    assert!(curve_from_slopes(1.0, f64::NAN, 1.0).is_err());
    assert!(curve_from_speed_influence(-1.0, (0.0, 33.0), (0.0, 33.0)).is_err());
    assert!(curve_from_speed_influence(1.0, (0.0, f64::INFINITY), (0.0, 33.0)).is_err());
    assert!(curve_from_handle_points(&[0.0, 0.0, 1.0, 1.0, 2.0, 2.0]).is_err());
    assert!(curve_from_handle_points(&[5.0, 0.0, 1.0, 1.0, 2.0, 2.0, 5.0, 0.0]).is_err());
    assert_eq!(
        curve_from_slopes(3.0, 1.0, 0.0).expect("a curve"),
        r#"{"type":"value_bezier","leave":1.0,"arrive":0.0}"#
    );
    assert_eq!(
        contain_curve(r#"{"type":"linear"}"#).expect("unchanged"),
        r#"{"type":"linear"}"#
    );
    assert!(contain_curve(r#"{"type":"curved"}"#).is_err());
}

#[test]
fn a_name_or_a_spring_that_is_none_is_refused() {
    assert_eq!(
        easing_preset("ease-out-cubic").expect("a preset"),
        r#"{"type":"cubic_bezier","x1":0.33333334,"y1":1.0,"x2":0.6666667,"y2":1.0}"#
    );
    let error = easing_preset("bouncy").expect_err("no such name");
    assert!(
        error.starts_with("invalid curve: no easing is named bouncy"),
        "{error}"
    );
    assert!(error.ends_with("elastic, bounce"), "{error}");
    let made: Value =
        serde_json::from_str(&spring_easing((1.0, 100.0, 10.0, 0.0), 5e-4, 64).expect("a spring"))
            .expect("JSON");
    assert_eq!(made["easing"]["type"], "points");
    assert!(
        made["settleSeconds"]
            .as_f64()
            .is_some_and(|seconds| seconds > 0.5)
    );
    assert!(spring_easing((0.0, 100.0, 10.0, 0.0), 5e-4, 64).is_err());
    assert!(spring_easing((1.0, 100.0, 10.0, 0.0), 0.0, 64).is_err());
    assert!(spring_easing((1.0, 100.0, 10.0, f64::NAN), 5e-4, 64).is_err());
}

#[test]
fn samples_are_value_and_velocity_pairs() {
    assert_eq!(
        sample_curve(RAMP, &[-5, 50, 100]).expect("samples"),
        "[[0.0,0.0],[0.5,1200.0],[1.0,1200.0]]"
    );
    assert_eq!(curve_range(RAMP, 25.0, 76.0).expect("range"), "[0.25,0.75]");
}

#[test]
fn only_a_position_on_a_path_becomes_keys() {
    let still = r#"{ "mode": "constant", "value": { "x": 0.5, "y": 0.5 } }"#;
    assert_eq!(
        path_to_keys(still, 0.0, 100.0, 320, 180).expect_err("not on a path"),
        "invalid curve: the position is not on a path"
    );
    assert!(path_to_keys(PATH_POSITION, 100.0, 0.0, 320, 180).is_err());
    assert!(path_to_keys(PATH_POSITION, 0.0, 100.0, 0, 180).is_err());
}

#[test]
fn a_key_cut_is_refused_outside_the_range_given() {
    let overshoot = r#"{ "mode": "keyframes", "keyframes": [
        { "time": 0, "value": 0,
          "interpolation": { "type": "cubic_bezier", "x1": 0.25, "y1": 0, "x2": 0.75, "y2": 1.5 } },
        { "time": 120000, "value": 1, "interpolation": { "type": "linear" } } ] }"#;
    assert_eq!(
        insert_key(overshoot, 99_000.0, Some(0.0), Some(1.0)).expect_err("past one"),
        "invalid curve: a key added by the cut lies outside the accepted range"
    );
    assert!(insert_key(overshoot, 99_000.0, Some(0.0), None).is_ok());
    assert!(insert_key(overshoot, 60_000.0, Some(0.0), Some(1.0)).is_ok());
    for (min, max) in [
        (Some(1.0), Some(0.0)),
        (Some(f64::NAN), None),
        (None, Some(f64::INFINITY)),
        (Some(-1e40), None),
        (None, Some(1e40)),
    ] {
        let error = insert_key(RAMP, 50.0, min, max).expect_err("a bad range");
        assert!(
            error.starts_with("invalid curve: "),
            "{min:?} {max:?}: {error}"
        );
    }
}
