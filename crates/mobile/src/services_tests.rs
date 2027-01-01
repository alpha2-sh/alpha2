use super::*;
use crate::{EngineConfig, FontFile};

fn tests_file(name: &str) -> std::path::PathBuf {
    std::env::var_os("ALPHA2_TESTS_DIR")
        .map_or_else(
            || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests"),
            std::path::PathBuf::from,
        )
        .join(name)
}

fn golden(name: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(tests_file(&format!("golden/{name}"))).expect("golden");
    serde_json::from_str(&text).expect("JSON")
}

fn answers(text: &str) -> serde_json::Value {
    serde_json::from_str(text).expect("JSON")
}

fn session_with(font: &str, face_index: u32) -> Arc<Alpha2> {
    let engine = Alpha2::new(EngineConfig::default());
    engine
        .set_fonts(vec![FontFile {
            bytes: std::fs::read(tests_file(font)).expect("font"),
            face_index,
        }])
        .expect("fonts");
    engine
}

fn agree<T: PartialEq + std::fmt::Debug>(
    mobile: Result<T, Alpha2Error>,
    engine: Result<T, String>,
) {
    let engine = engine.expect("the engine function answers");
    assert_eq!(mobile.expect("the mobile service answers"), engine);
}

const RAMP: &str = r#"{ "mode": "keyframes", "keyframes": [
    { "time": 0, "value": 0, "interpolation": { "type": "linear" } },
    { "time": 100, "value": 1, "interpolation": { "type": "linear" } } ] }"#;

const POSITION: &str = r#"{ "mode": "keyframes", "keyframes": [
    { "time": 0, "value": { "x": 0.2, "y": 0.5 }, "interpolation": { "type": "linear" },
      "out_tangent": { "x": 0.1, "y": -0.3 } },
    { "time": 1000, "value": { "x": 0.8, "y": 0.4 }, "interpolation": { "type": "hold" } } ] }"#;

const ON_A_PATH: &str = r#"{ "mode": "path",
    "path": { "subpaths": [ { "closed": false, "vertices": [
        { "point": { "x": 0.25, "y": 0.25 }, "out_tangent": { "x": 0.15, "y": 0 } },
        { "point": { "x": 0.75, "y": 0.75 }, "in_tangent": { "x": 0, "y": -0.3 } } ] } ] },
    "distance": { "mode": "keyframes", "keyframes": [
        { "time": 0, "value": 0, "interpolation": { "type": "linear" } },
        { "time": 1000, "value": 1, "interpolation": { "type": "linear" } } ] } }"#;

const CURVE_PATH: &str = r#"{ "subpaths": [ { "closed": false, "vertices": [
    { "point": { "x": 0.1, "y": 0.8 }, "out_tangent": { "x": 0.2, "y": -0.6 } },
    { "point": { "x": 0.9, "y": 0.2 }, "in_tangent": { "x": -0.3, "y": 0.1 } } ] } ] }"#;

const ITEMS: &str = r#"[ { "type": "path", "path": { "mode": "constant", "value":
    { "subpaths": [ { "closed": true, "vertices": [
        { "point": { "x": 0.25, "y": 0.25 } }, { "point": { "x": 0.75, "y": 0.25 } },
        { "point": { "x": 0.75, "y": 0.6 } }, { "point": { "x": 0.25, "y": 0.6 } } ] } ] } } },
    { "type": "fill", "paint": { "mode": "constant", "value": { "type": "solid",
        "color": { "red": 1, "green": 0, "blue": 0, "alpha": 1 } } } } ]"#;

const TIME_CURVE: &str = r#"{ "type": "curve", "keyframes": [
    { "time": 0, "source_time": 1000, "interpolation": { "type": "linear" } },
    { "time": 100, "source_time": 1300, "interpolation": { "type": "linear" } } ] }"#;

fn clip() -> String {
    format!(
        r#"{{ "timeline_range": {{ "start": 0, "end": 100 }},
             "source_range": {{ "start": 1000, "end": 1300 }}, "time_map": {TIME_CURVE} }}"#
    )
}

#[test]
fn the_mobile_services_answer_the_parity_cases() {
    assert_eq!(
        answers(&curve_parity_answers()),
        golden("curve_services.json")
    );
    assert_eq!(
        answers(&time_curve_parity_answers()),
        golden("time_curve_services.json")
    );
    assert_eq!(
        answers(&geometry_parity_answers()),
        golden("geometry_queries.json")
    );
}

#[test]
fn each_curve_service_passes_its_arguments_to_the_engine_function() {
    let s = |text: &str| text.to_owned();
    agree(curve_segments(s(RAMP)), curves::curve_segments(RAMP));
    agree(
        sample_curve(s(RAMP), vec![10, 50]),
        curves::sample_curve(RAMP, &[10, 50]),
    );
    agree(
        curve_range(s(RAMP), 10.0, 60.0),
        curves::curve_range(RAMP, 10.0, 60.0),
    );
    agree(
        insert_key(s(RAMP), 30.0, Some(0.0), Some(1.0)),
        curves::insert_key(RAMP, 30.0, Some(0.0), Some(1.0)),
    );
    agree(
        insert_point_key(s(POSITION), 400.0, 320, 180),
        curves::insert_point_key(POSITION, 400.0, 320, 180),
    );
    let valued = to_value_curves(s(RAMP)).expect("value curves");
    assert_eq!(Some(valued.clone()), curves::to_value_curves(RAMP).ok());
    agree(
        to_timing_curves(valued.clone()),
        curves::to_timing_curves(&valued),
    );
    agree(
        auto_tangents(s(RAMP), s("flat"), Some(vec![100])),
        curves::auto_tangents(RAMP, "flat", Some(&[100])),
    );
    agree(
        curve_from_speed_influence(0.5, 3.0, 20.0, -1.0, 50.0),
        curves::curve_from_speed_influence(0.5, (3.0, 20.0), (-1.0, 50.0)),
    );
    agree(
        curve_from_slopes(2.0, 1.5, -0.5),
        curves::curve_from_slopes(2.0, 1.5, -0.5),
    );
    let points = [10.0, 1.0, 24.0, 4.0, 8.0, -2.0, 18.0, 3.0];
    agree(
        curve_from_handle_points(points.to_vec()),
        curves::curve_from_handle_points(&points),
    );
    let overshoot =
        r#"{ "type": "value_bezier", "x1": 1.75, "leave": 3, "x2": -0.25, "arrive": -2 }"#;
    agree(
        contain_curve(s(overshoot)),
        curves::contain_curve(overshoot),
    );
    agree(
        materialize_curve(s(RAMP), 0.0, 90.0),
        curves::materialize_curve(RAMP, 0.0, 90.0),
    );
    agree(
        path_to_keys(s(ON_A_PATH), 0.0, 1000.0, 320, 180),
        curves::path_to_keys(ON_A_PATH, 0.0, 1000.0, 320, 180),
    );
    agree(
        path_angle(s(ON_A_PATH), 250.0, 320, 180),
        curves::path_angle(ON_A_PATH, 250.0, 320, 180),
    );
    agree(
        easing_preset(s("ease-out-cubic")),
        curves::easing_preset("ease-out-cubic"),
    );
    agree(
        spring_easing(1.0, 100.0, 10.0, 2.0, 5e-4, 32),
        curves::spring_easing((1.0, 100.0, 10.0, 2.0), 5e-4, 32),
    );
}

#[test]
fn each_time_curve_service_passes_its_arguments_to_the_engine_function() {
    let s = |text: &str| text.to_owned();
    let speeds = r#"[ { "time": 0, "speed": 1 }, { "time": 600, "speed": 2 } ]"#;
    agree(
        time_curve_from_speeds(1200.0, s(speeds)),
        time_curves::time_curve_from_speeds(1200.0, speeds),
    );
    let rate = (30_000, 1_001);
    agree(
        sample_time_curve(clip(), rate.0, rate.1, vec![0, 40, 99]),
        time_curves::sample_time_curve(&clip(), rate, &[0, 40, 99]),
    );
    agree(
        time_curve_segments(s(TIME_CURVE)),
        time_curves::time_curve_segments(TIME_CURVE),
    );
    agree(
        clip_stretches(clip(), rate.0, rate.1),
        time_curves::clip_stretches(&clip(), rate),
    );
    agree(
        insert_time_key(s(TIME_CURVE), 40.0, 1000.0, 1300.0),
        time_curves::insert_time_key(TIME_CURVE, 40.0, 1000.0, 1300.0),
    );
    agree(
        time_auto_tangents(s(TIME_CURVE), s("smooth"), None),
        time_curves::time_auto_tangents(TIME_CURVE, "smooth", None),
    );
    agree(
        clip_source_times(clip(), rate.0, rate.1, vec![0, 50]),
        time_curves::clip_source_times(&clip(), rate, &[0, 50]),
    );
    agree(
        clip_timeline_ranges(clip(), rate.0, rate.1, vec![1000, 1100]),
        time_curves::clip_timeline_ranges(&clip(), rate, &[1000, 1100]),
    );
    agree(
        clip_timeline_times(clip(), rate.0, rate.1, vec![1150]),
        time_curves::clip_timeline_times(&clip(), rate, &[1150]),
    );
}

#[test]
fn each_geometry_service_passes_its_arguments_to_the_engine_function() {
    let s = |text: &str| text.to_owned();
    agree(
        shape_bounds(s(ITEMS), 0.0, 320, 180),
        geometry::shape_bounds(ITEMS, 0.0, 320, 180),
    );
    agree(
        hit_test(s(ITEMS), 0.0, 320, 180, 0.5, 0.3),
        geometry::hit_test(ITEMS, 0.0, (320, 180), (0.5, 0.3)),
    );
    agree(
        hit_test_all(s(ITEMS), 0.0, 320, 180, 0.5, 0.3),
        geometry::hit_test_all(ITEMS, 0.0, (320, 180), (0.5, 0.3)),
    );
    agree(
        nearest_point(s(CURVE_PATH), 320, 180, 0.4, 0.3),
        geometry::nearest_point(CURVE_PATH, (320, 180), (0.4, 0.3)),
    );
    agree(
        path_length(s(CURVE_PATH), 320, 180),
        geometry::path_length(CURVE_PATH, 320, 180),
    );
    agree(
        trim_path(s(CURVE_PATH), 320, 180, 0.25, 0.75, 0.1),
        geometry::trim_path(CURVE_PATH, (320, 180), (0.25, 0.75, 0.1)),
    );
    agree(
        resample_path(s(CURVE_PATH), 320, 180, vec![5]),
        geometry::resample_path(CURVE_PATH, (320, 180), &[5]),
    );
    let rectangle = r#"{ "type": "rectangle",
        "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.4 } },
        "size": { "mode": "constant", "value": { "x": 0.5, "y": 0.2 } } }"#;
    agree(
        to_path(s(rectangle), 0.0, 320, 180),
        geometry::to_path(rectangle, 0.0, 320, 180),
    );
    agree(
        motion_path(s(POSITION), 320, 180),
        geometry::motion_path(POSITION, 320, 180),
    );
}

#[test]
fn the_other_services_answer_as_the_engine_functions() {
    let vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:02.500\nHello\n";
    agree(
        parse_captions(vtt.into(), "webvtt".into()),
        alpha2_model::parse_captions_json(vtt, "webvtt"),
    );
    let font = std::fs::read(tests_file("fonts/Alpha2Fixture.ttf")).expect("font");
    assert_eq!(
        font_family(font.clone(), 0),
        alpha2_text::font_family(&font, 0)
    );
    assert!(check_font(font, 0).is_ok());
    let report = r#"{ "integratedLufs": -20, "truePeakDbtp": -6, "samplePeakDbfs": -6.5,
        "frames": 480000, "limiterThreshold": null }"#;
    agree(
        plan_loudness_normalization(report.into(), -14.0, -1.0),
        alpha2_engine::loudness::plan_normalization_json(report, -14.0, -1.0),
    );
    assert_eq!(builtin_catalog(), alpha2_render::builtin_catalog_json());
    let fingerprint = r#"{ "byte_length": 1000 }"#;
    agree(
        compare_fingerprints(fingerprint.into(), fingerprint.into()),
        alpha2_assets::compare_fingerprints_json(fingerprint, fingerprint),
    );
    agree(
        resolve_rate_control("hevc".into(), 1280, 720, 30, 1, "medium".into()),
        alpha2_media::resolve_rate_control_json("hevc", 1280, 720, 30, 1, "medium"),
    );
    assert_eq!(quality_levels(), alpha2_media::quality_levels_json());
    agree(
        resolve_audio_bitrate("opus".into(), "high".into()),
        alpha2_media::resolve_audio_bitrate_for("opus", "high"),
    );
    let project =
        std::fs::read_to_string(tests_file("cases/host-parity-project.json")).expect("a project");
    assert!(answers(&lint_project(project.clone()).expect("lint")).is_array());
    let catalog = r#"{ "assets": [] }"#;
    agree(
        conform_project(project.clone(), catalog.into(), "preview".into()),
        alpha2_assets::conform_json(
            &alpha2_model::Project::from_json(&project).expect("a project"),
            catalog,
            "preview",
        ),
    );
}

#[test]
fn an_error_carries_the_services_message() {
    let refused = insert_key(RAMP.into(), 100.0, None, None).expect_err("on a key");
    assert_eq!(refused.code(), "INVALID_INPUT");
    assert!(matches!(
        &refused,
        Alpha2Error::InvalidInput { problems }
            if problems == &["invalid curve: a keyframe already lies at the time"]
    ));
    let refused = resolve_audio_bitrate("mp3".into(), "high".into()).expect_err("no such codec");
    assert!(matches!(
        &refused,
        Alpha2Error::InvalidInput { problems }
            if problems[0].starts_with("invalid rate-control request")
    ));
    let refused =
        conform_project(RAMP.into(), "{}".into(), "preview".into()).expect_err("no project");
    assert_eq!(refused.code(), "INVALID_INPUT");
    let refused = plan_loudness_normalization("null".into(), -14.0, -1.0).expect_err("no report");
    assert!(matches!(
        &refused,
        Alpha2Error::InvalidInput { problems } if problems[0].starts_with("a loudness report is")
    ));
}

fn measure_goldens(engine: &Alpha2) {
    let mut golden_text = golden("text_measure.json");
    for case in golden_text["cases"].as_array_mut().expect("cases") {
        let side = |key: &str| u32::try_from(case[key].as_u64().expect("a side")).expect("a side");
        let measured = engine
            .measure_text(case["generator"].to_string(), side("width"), side("height"))
            .expect("measures");
        assert_eq!(
            case["expected"].as_str(),
            Some(measured.as_str()),
            "{}",
            case["name"]
        );
    }
    let mut golden_layout = golden("text_layout.json");
    for case in golden_layout["cases"].as_array_mut().expect("cases") {
        let side = |key: &str| u32::try_from(case[key].as_u64().expect("a side")).expect("a side");
        let reported = engine
            .text_layout(
                case["generator"].to_string(),
                side("width"),
                side("height"),
                TextUnit::Utf16,
            )
            .expect("reports");
        assert_eq!(
            case["expected"].as_str(),
            Some(reported.as_str()),
            "{}",
            case["name"]
        );
    }
    let mut golden_nodes = golden("layout_measure.json");
    for case in golden_nodes["cases"].as_array_mut().expect("cases") {
        let side = |key: &str| u32::try_from(case[key].as_u64().expect("a side")).expect("a side");
        let canvas = case.get("canvas").map(|canvas| {
            let side = |index: usize| {
                u32::try_from(canvas[index].as_u64().expect("a canvas side")).expect("a side")
            };
            (side(0), side(1))
        });
        #[expect(
            clippy::cast_precision_loss,
            reason = "golden times are small whole ticks"
        )]
        let time = case["time"].as_i64().expect("time") as f64;
        let measured = engine
            .measure_layout(
                case["generator"].to_string(),
                side("width"),
                side("height"),
                time,
                canvas.map(|canvas| canvas.0),
                canvas.map(|canvas| canvas.1),
            )
            .expect("measures");
        assert_eq!(
            case["expected"].as_str(),
            Some(measured.as_str()),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn measurement_uses_the_fonts_set_on_the_session() {
    let font = golden("text_measure.json")["font"]
        .as_str()
        .expect("font")
        .trim_start_matches("tests/")
        .to_owned();
    let engine = session_with(&font, 0);
    measure_goldens(&engine);
    measure_goldens(&engine);
}

#[test]
fn fonts_set_later_change_the_next_measurement() {
    let generator = r#"{ "type": "text", "text": "Hi there" }"#;
    let engine = Alpha2::new(EngineConfig::default());
    let refused = engine
        .measure_text(generator.into(), 960, 540)
        .expect_err("no fonts");
    assert_eq!(refused.code(), "MISSING_INPUT");
    let font = |name: &str, face_index: u32| FontFile {
        bytes: std::fs::read(tests_file(name)).expect("font"),
        face_index,
    };
    engine
        .set_fonts(vec![font("fonts/Alpha2Fixture.ttf", 0)])
        .expect("fonts");
    let regular = engine
        .measure_text(generator.into(), 960, 540)
        .expect("measures");
    assert_eq!(
        engine
            .measure_text(generator.into(), 960, 540)
            .expect("measures"),
        regular
    );
    engine
        .set_fonts(vec![font("fonts/Alpha2FixtureStylesBold.ttf", 0)])
        .expect("fonts");
    assert_ne!(
        engine
            .measure_text(generator.into(), 960, 540)
            .expect("measures"),
        regular
    );
}

fn layers_case_project(case: &serde_json::Value) -> String {
    let path = case["project"].as_str().expect("a project path");
    std::fs::read_to_string(tests_file(
        path.strip_prefix("tests/").expect("under tests"),
    ))
    .expect("project")
}

fn player_of(project_json: String) -> Arc<crate::Player> {
    crate::Player::new(
        Alpha2::new(EngineConfig::default()),
        crate::PlayerRequest {
            project_json,
            ..crate::PlayerRequest::default()
        },
    )
    .expect("player")
}

#[test]
fn layers_answer_the_golden_through_the_function_and_the_player() {
    for case in golden("evaluated_layers.json")["cases"]
        .as_array()
        .expect("cases")
    {
        let project = layers_case_project(case);
        let time = case["time"].as_i64().expect("a time");
        let expected = case["expected"].as_str().expect("expected");
        let name = &case["name"];
        assert_eq!(
            evaluate_layers(project.clone(), time).expect("layers"),
            expected,
            "{name}"
        );
        let player = player_of(project);
        assert_eq!(player.layers_at(time).expect("layers"), expected, "{name}");
        player.end();
    }
}

#[test]
fn a_clip_under_an_opaque_fill_draws_and_is_covered_on_phones() {
    let cases = golden("evaluated_layers.json");
    let case = cases["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| {
            case["name"]
                .as_str()
                .is_some_and(|name| name.contains("under an opaque fill"))
        })
        .expect("a case");
    let player = player_of(layers_case_project(case));
    for (time, covered) in [(12_000, false), (72_000, true)] {
        let answer: serde_json::Value =
            serde_json::from_str(&player.layers_at(time).expect("layers")).expect("JSON");
        let under = &answer["layers"][0];
        assert_eq!(under["clip"], "under");
        assert_eq!(under["draws"], true);
        assert_eq!(under["covered"], covered);
    }
    player.end();
}

#[test]
fn layers_follow_the_last_update_at_once() {
    let cases = golden("evaluated_layers.json");
    let cases = cases["cases"].as_array().expect("cases");
    let (first, second) = (
        layers_case_project(&cases[0]),
        layers_case_project(&cases[3]),
    );
    let time = cases[3]["time"].as_i64().expect("a time");
    let layers_of = |project: &String| evaluate_layers(project.clone(), time).expect("layers");
    assert_ne!(layers_of(&first), layers_of(&second));
    let request = |project_json| crate::PlayerRequest {
        project_json,
        ..crate::PlayerRequest::default()
    };
    for by in crate::project_update::cut::By::EACH {
        let player = player_of(first.clone());
        assert_eq!(player.layers_at(time).expect("layers"), layers_of(&first));
        by.update(&player, request(second.clone())).expect("loads");
        assert_eq!(player.layers_at(time).expect("layers"), layers_of(&second));
        assert!(
            by.update(&player, request("{\"schema_version\": 1}".into()))
                .is_err()
        );
        assert_eq!(player.layers_at(time).expect("layers"), layers_of(&second));
        by.update(&player, request(first.clone())).expect("loads");
        by.update(&player, request(second.clone())).expect("loads");
        assert_eq!(player.layers_at(time).expect("layers"), layers_of(&second));
        player.end();
        by.update(&player, request(first.clone()))
            .expect("an ended player takes no update");
        assert_eq!(player.layers_at(time).expect("layers"), layers_of(&second));
    }
}

#[test]
fn layers_refuse_with_the_engines_codes() {
    let refused = evaluate_layers("{\"schema_version\": 1}".into(), 0);
    assert!(
        matches!(refused, Err(Alpha2Error::InvalidInput { .. })),
        "{refused:?}"
    );
    let cases = golden("evaluated_layers.json");
    let mut project: serde_json::Value =
        serde_json::from_str(&layers_case_project(&cases["cases"][1])).expect("JSON");
    project["compositions"][0]["output"] = serde_json::Value::Null;
    let incomplete = evaluate_layers(project.to_string(), 36_000).expect_err("refused");
    assert_eq!(incomplete.code(), "INCOMPLETE_COMPOSITION", "{incomplete}");
    let player = player_of(project.to_string());
    let incomplete = player.layers_at(36_000).expect_err("refused");
    assert_eq!(incomplete.code(), "INCOMPLETE_COMPOSITION", "{incomplete}");
    assert!(player.layers_at(0).is_ok());
    player.end();
}

#[test]
fn every_surface_case_is_answered_with_the_engines_report() {
    let text = std::fs::read_to_string(tests_file("cases/diagnose-surface-cases.json"))
        .expect("surface cases");
    let cases: Vec<serde_json::Value> = serde_json::from_str(&text).expect("JSON");
    for case in cases {
        let document = case["text"].as_str().expect("text").to_owned();
        let options = case["options"].to_string();
        let answer = match case["document"].as_str().expect("document") {
            "project" => diagnose_project(document, options),
            "plugin_manifest" => diagnose_plugin_manifest(document, options),
            #[cfg(feature = "compose")]
            "spec" => crate::compose::diagnose_spec(document, options, Vec::new()),
            #[cfg(feature = "compose")]
            "template" => crate::compose::diagnose_template(document, options),
            _ => continue,
        }
        .expect("a report");
        assert_eq!(answers(&answer), case["report"], "{}", case["name"]);
    }
}

#[test]
fn a_refused_project_lists_one_path_and_message_per_error() {
    let project = std::fs::read_to_string(tests_file("cases/builder-tutorial-project.json"))
        .expect("project");
    assert_eq!(
        crate::validate_project(project.clone()),
        Vec::<String>::new()
    );
    let broken = project
        .replacen("\"width\": 1280", "\"width\": \"wide\"", 1)
        .replacen("\"height\": 720", "\"height\": 0.5", 1);
    assert_ne!(broken, project);
    let problems = crate::validate_project(broken);
    let paths: Vec<&str> = problems
        .iter()
        .map(|problem| problem.split(':').next().unwrap_or_default())
        .collect();
    assert_eq!(
        paths,
        ["project.settings.width", "project.settings.height"],
        "{problems:?}"
    );
    assert!(matches!(
        diagnose_project("{}".to_owned(), "{\"fixx\": true}".to_owned()),
        Err(Alpha2Error::InvalidInput { .. })
    ));
}

#[test]
fn a_plugin_manifest_is_diagnosed_and_invalid_options_are_refused() {
    let corpus: Vec<serde_json::Value> = serde_json::from_str(
        &std::fs::read_to_string(tests_file("cases/plugin-manifest-corpus.json")).expect("corpus"),
    )
    .expect("JSON");
    let valid_text = corpus
        .iter()
        .find(|case| case["valid"].as_bool() == Some(true))
        .expect("valid case")["manifest"]
        .to_string();
    let valid = answers(&diagnose_plugin_manifest(valid_text.clone(), String::new()).expect("ok"));
    assert_eq!(valid["document"], "plugin_manifest");
    assert_eq!(valid["valid"], true);
    assert_eq!(valid["diagnostics"], serde_json::json!([]));

    let unsupported = answers(
        &diagnose_plugin_manifest(
            r#"{"abi": "alpha2-plugin/2"}"#.to_owned(),
            r#"{"text": true}"#.to_owned(),
        )
        .expect("ok"),
    );
    assert_eq!(unsupported["document"], "plugin_manifest");
    assert_eq!(unsupported["valid"], false);
    assert_eq!(
        unsupported["diagnostics"][0]["code"],
        "manifest.unsupported_abi"
    );
    assert!(
        unsupported["text"]
            .as_str()
            .expect("text")
            .starts_with("plugin_manifest: invalid")
    );

    let with_trailing_comma = format!("{},}}", &valid_text[..valid_text.len() - 1]);
    let fixed = answers(
        &diagnose_plugin_manifest(with_trailing_comma, r#"{"fix": true}"#.to_owned()).expect("ok"),
    );
    assert_eq!(fixed["valid"], true);
    assert!(fixed["fixed"].is_string());

    assert!(matches!(
        diagnose_plugin_manifest("{}".to_owned(), "{\"fixx\": true}".to_owned()),
        Err(Alpha2Error::InvalidInput { .. })
    ));
}
