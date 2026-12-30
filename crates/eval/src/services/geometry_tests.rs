use super::*;

const SQUARE: &str = r#"{ "subpaths": [ { "closed": true, "vertices": [
    { "point": { "x": 0.25, "y": 0.25 } }, { "point": { "x": 0.75, "y": 0.25 } },
    { "point": { "x": 0.75, "y": 0.75 } }, { "point": { "x": 0.25, "y": 0.75 } } ] } ] }"#;

fn items() -> String {
    format!(
        r#"[ {{ "type": "path", "path": {{ "mode": "constant", "value": {SQUARE} }} }},
             {{ "type": "fill", "paint": {{ "mode": "constant", "value": {{ "type": "solid",
                "color": {{ "red": 1, "green": 0, "blue": 0, "alpha": 1 }} }} }} }} ]"#
    )
}

#[test]
fn bounds_and_hits_answer_in_normalized_coordinates() {
    let bounds: Value =
        serde_json::from_str(&shape_bounds(&items(), 0.0, 200, 100).expect("bounds"))
            .expect("JSON");
    assert_eq!(bounds[0]["at"], "items[0]");
    assert_eq!(bounds[0]["bounds"]["x0"], 0.25);
    assert_eq!(bounds[1]["at"], "items[1]");
    assert_eq!(
        hit_test(&items(), 0.0, (200, 100), (0.5, 0.5)).expect("hit"),
        Some("items[1]".into())
    );
    assert_eq!(
        hit_test(&items(), 0.0, (200, 100), (0.1, 0.5)).expect("miss"),
        None
    );
    assert_eq!(
        hit_test_all(&items(), 0.0, (200, 100), (0.5, 0.5)).expect("hits"),
        ["items[1]"]
    );
    assert_eq!(
        hit_test_all(&items(), 0.0, (200, 100), (0.1, 0.5)),
        Ok(Vec::new())
    );
}

#[test]
fn lengths_trims_and_nearest_points_are_in_pixels() {
    // 100 x 50 pixels a side on a 200 x 100 picture.
    let lengths: Vec<f64> =
        serde_json::from_str(&path_length(SQUARE, 200, 100).expect("lengths")).expect("JSON");
    assert_eq!(lengths, [300.0]);
    let nearest: Value =
        serde_json::from_str(&nearest_point(SQUARE, (200, 100), (0.5, 0.1)).expect("nearest"))
            .expect("JSON");
    assert_eq!(nearest["segment"], 0);
    assert!((nearest["distance"].as_f64().expect("distance") - 15.0).abs() < 1e-6);
    let trimmed: Path =
        serde_json::from_str(&trim_path(SQUARE, (200, 100), (0.0, 0.5, 0.0)).expect("trimmed"))
            .expect("a path");
    let last = trimmed.subpaths[0].vertices.last().expect("vertices").point;
    // Half of 300 px from the top-left corner: along the top (100) and down the right (50).
    assert_eq!((last.x, last.y), (0.75, 0.75));
    let resampled: Path =
        serde_json::from_str(&resample_path(SQUARE, (200, 100), &[6]).expect("resampled"))
            .expect("a path");
    assert_eq!(resampled.subpaths[0].vertices.len(), 6);
}

#[test]
fn a_rectangle_converts_to_a_path_of_its_outline() {
    let rectangle = r#"{ "type": "rectangle",
        "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
        "size": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } } }"#;
    let converted: Path =
        serde_json::from_str(&to_path(rectangle, 0.0, 200, 100).expect("a path")).expect("JSON");
    let points: Vec<(f32, f32)> = converted.subpaths[0]
        .vertices
        .iter()
        .map(|vertex| (vertex.point.x, vertex.point.y))
        .collect();
    assert_eq!(
        points,
        [(0.75, 0.25), (0.75, 0.75), (0.25, 0.75), (0.25, 0.25)]
    );
    assert!(converted.subpaths[0].closed);
}

#[test]
fn a_motion_path_follows_the_tangents() {
    let point = r#"{ "mode": "keyframes", "keyframes": [
        { "time": 0, "value": { "x": 0.25, "y": 0.5 }, "interpolation": { "type": "linear" },
          "out_tangent": { "x": 0, "y": -0.4 } },
        { "time": 1000, "value": { "x": 0.75, "y": 0.5 }, "interpolation": { "type": "hold" },
          "in_tangent": { "x": 0, "y": -0.4 } } ] }"#;
    let polyline: Vec<Value> =
        serde_json::from_str(&motion_path(point, 200, 100).expect("a polyline")).expect("JSON");
    assert_eq!(polyline.len(), 33);
    let middle = &polyline[16];
    assert!((middle["x"].as_f64().expect("x") - 0.5).abs() < 1e-9);
    assert!(middle["y"].as_f64().expect("y") < 0.3);
}

#[test]
fn a_split_positions_motion_path_is_sampled_between_its_channels_key_times() {
    let point = r#"{ "mode": "split", "channels": [
        { "mode": "keyframes", "keyframes": [
            { "time": 0, "value": 0.25, "interpolation": { "type": "linear" } },
            { "time": 1000, "value": 0.75, "interpolation": { "type": "hold" } } ] },
        { "mode": "keyframes", "keyframes": [
            { "time": 0, "value": 0.5, "interpolation": { "type": "value_bezier", "leave": -0.4, "arrive": -0.4 } },
            { "time": 500, "value": 0.5, "interpolation": { "type": "hold" } } ] } ] }"#;
    let polyline: Vec<Value> =
        serde_json::from_str(&motion_path(point, 200, 100).expect("a polyline")).expect("JSON");
    assert_eq!(polyline.len(), 65);
    let at = |index: usize| {
        (
            polyline[index]["x"].as_f64().expect("x"),
            polyline[index]["y"].as_f64().expect("y"),
        )
    };
    assert_eq!(at(0), (0.25, 0.5));
    assert_eq!(at(64), (0.75, 0.5));
    let (x, y) = at(16);
    assert!((x - 0.375).abs() < 1e-3 && y < 0.25, "{x} {y}");
    let (x, y) = at(48);
    assert!(
        (x - 0.625).abs() < 1e-3 && (y - 0.5).abs() < 1e-9,
        "{x} {y}"
    );
    let constant = r#"{ "mode": "split", "channels": [
        { "mode": "constant", "value": 0.25 }, { "mode": "constant", "value": 0.5 } ] }"#;
    let still: Vec<Value> =
        serde_json::from_str(&motion_path(constant, 200, 100).expect("a point")).expect("JSON");
    assert_eq!(still.len(), 1);
}

#[test]
fn invalid_input_is_refused_with_its_reason() {
    assert!(shape_bounds("[{\"type\":\"repeater\"}]", 0.0, 10, 10).is_err());
    assert!(path_length(SQUARE, 0, 10).is_err());
    assert!(shape_bounds(&items(), 0.5, 10, 10).is_err());
    assert!(trim_path(SQUARE, (10, 10), (f64::NAN, 1.0, 0.0)).is_err());
}

/// Run with `ALPHA2_UPDATE_GOLDENS=1` to re-pin after an intended change.
#[test]
fn geometry_queries_match_the_pinned_answers() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/geometry_queries.json"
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
    assert_eq!(actual, pinned);
}

#[test]
fn a_motion_path_refuses_a_position_past_f32_range() {
    let answers: Vec<_> = [
        r#"{"mode":"constant","value":{"x":1e39,"y":0}}"#,
        r#"{"mode":"keyframes","keyframes":[
            {"time":0,"value":{"x":0,"y":0},"interpolation":{"type":"linear"}},
            {"time":1000,"value":{"x":1e39,"y":0},"interpolation":{"type":"linear"}}]}"#,
    ]
    .into_iter()
    .map(|point| {
        motion_path(point, 320, 180).map(|answer| answer.chars().take(80).collect::<String>())
    })
    .collect();
    assert!(answers.iter().all(Result::is_err), "{answers:?}");
}

#[test]
fn a_motion_path_answers_finite_coordinates_for_a_large_finite_position() {
    let answer = motion_path(
        r#"{"mode":"constant","value":{"x":3.0e38,"y":0}}"#,
        320,
        180,
    )
    .expect("a finite position");
    let points: Vec<Value> = serde_json::from_str(&answer).expect("JSON");
    let [point] = points.as_slice() else {
        panic!("one point, not {answer}");
    };
    assert!(point["x"].is_f64() && point["y"].is_f64(), "{answer}");
}

#[test]
fn queries_refuse_a_point_that_is_not_finite() {
    for (x, y) in [
        (f64::NAN, 0.5),
        (0.5, f64::INFINITY),
        (f64::NEG_INFINITY, 0.5),
    ] {
        let error = nearest_point(SQUARE, (200, 100), (x, y)).expect_err("refused");
        assert_eq!(
            error,
            format!("a point is two finite numbers, not ({x}, {y})")
        );
        let error = hit_test(&items(), 0.0, (200, 100), (x, y)).expect_err("refused");
        assert_eq!(
            hit_test_all(&items(), 0.0, (200, 100), (x, y)),
            Err(error.clone())
        );
        assert_eq!(
            error,
            format!("a point is two finite numbers, not ({x}, {y})")
        );
    }
    assert!(nearest_point(SQUARE, (200, 100), (0.5, 0.5)).is_ok());
}

#[test]
fn a_subpath_without_vertices_has_no_nearest_point() {
    assert_eq!(
        nearest_point(
            r#"{ "subpaths": [ { "closed": false, "vertices": [] } ] }"#,
            (100, 100),
            (0.1, 0.1)
        )
        .expect("nearest"),
        "null"
    );
    let square =
        &SQUARE[SQUARE.find("{ \"closed\"").expect("subpath")..SQUARE.rfind(']').expect("end")];
    let empty_first =
        format!(r#"{{ "subpaths": [ {{ "closed": false, "vertices": [] }}, {square} ] }}"#);
    let nearest: Value = serde_json::from_str(
        &nearest_point(&empty_first, (100, 100), (0.0, 0.0)).expect("nearest"),
    )
    .expect("JSON");
    assert_eq!(nearest["subpath"], 1, "{nearest}");
    assert_eq!(nearest["point"]["x"], 0.25, "{nearest}");
}
