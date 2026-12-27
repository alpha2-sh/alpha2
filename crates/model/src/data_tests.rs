use crate::{BindingProblem, DataProblem, ModelError, Project};
use serde_json::{Value, json};

/// The shared test project as JSON, with an audio track, a composition shown by the clip and a
/// shapes source, so every clock has a place.
fn base() -> Value {
    let mut project = serde_json::to_value(crate::tests::project()).expect("serializes");
    project["sources"].as_array_mut().expect("sources").extend([
        json!({ "id": "music", "locator": "asset://music", "kind": "audio" }),
        json!({ "id": "other", "locator": "asset://other", "kind": "video" }),
        json!({ "id": "shapes", "locator": "", "kind": "generated",
                "generator": { "type": "shapes", "items": [
                    { "type": "rectangle", "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                      "size": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } } },
                    { "type": "fill", "paint": { "mode": "constant", "value": { "type": "solid", "color": "#ff0000" } } }
                ] } }),
    ]);
    project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .push(json!({
            "id": "track-music", "name": "Music", "kind": "audio",
            "clips": [{ "id": "clip-music", "source_id": "music",
                        "timeline_range": { "start": 0, "end": 120_000 },
                        "source_range": { "start": 0, "end": 120_000 } }]
        }));
    project["compositions"] = json!([{
        "id": "comp",
        "nodes": [
            { "id": "clip", "op": { "type": "clip" } },
            { "id": "media", "op": { "type": "media", "source_id": "source-a" } },
            { "id": "blur", "op": { "type": "effect", "input": "clip",
                "effect": { "id": "alpha2.effect.gaussian-blur", "version": 1, "params": {} } } },
            { "id": "move", "op": { "type": "transform", "input": "blur" } }
        ],
        "output": "move"
    }]);
    project["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({ "id": "comp" });
    project
}

fn points(id: &str, anchor: &Value) -> Value {
    json!({ "id": id, "anchor": anchor, "kind": "points", "interpolation": "hold",
            "channels": ["nose", "chin"], "times": [0, 4004],
            "values": [0.4, 0.3, 0.5, 0.6, null, null, 0.5, 0.7] })
}

fn scalars(id: &str, anchor: &Value) -> Value {
    json!({ "id": id, "anchor": anchor, "kind": "scalars", "interpolation": "linear",
            "channels": ["rms"], "times": [0, 4004, 8008], "values": [0.1, null, 0.3] })
}

fn source(id: &str) -> Value {
    json!({ "type": "source", "source_id": id })
}

fn timeline() -> Value {
    json!({ "type": "timeline" })
}

fn load(project: &Value) -> Result<Project, String> {
    Project::from_json(&project.to_string()).map_err(|error| error.to_string())
}

fn model_error(project: &Value) -> ModelError {
    match Project::from_json(&project.to_string()) {
        Err(crate::ProjectLoadError::InvalidProject(error)) => error,
        other => panic!("expected a model error, got {other:?}"),
    }
}

fn with_data(sets: Vec<Value>) -> Value {
    let mut project = base();
    project["data"] = Value::Array(sets);
    project
}

fn data_problem(project: &Value) -> DataProblem {
    match model_error(project) {
        ModelError::InvalidDataSet { problem, .. } => problem,
        other => panic!("expected a data set error, got {other}"),
    }
}

fn binding_problem(project: &Value) -> (String, BindingProblem) {
    match model_error(project) {
        ModelError::InvalidDataBinding { at, problem, .. } => (at, problem),
        other => panic!("expected a binding error, got {other}"),
    }
}

#[test]
fn every_kind_round_trips() {
    let project = with_data(vec![
        points("face", &source("source-a")),
        scalars("loud", &source("music")),
        json!({ "id": "shake", "anchor": source("source-a"), "kind": "similarity",
                "interpolation": "hold", "times": [0, 4004],
                "values": [0.01, -0.02, 1.5, 1.0, null, null, null, null] }),
        json!({ "id": "words", "anchor": source("music"), "kind": "words", "words": [
            { "start": 0, "end": 6000, "text": "hello", "speaker": "A" },
            { "start": 6000, "end": 9000, "text": "there" } ] }),
        json!({ "id": "silence", "anchor": timeline(), "kind": "intervals", "intervals": [
            { "start": 0, "end": 0, "label": "beat" },
            { "start": 1000, "end": 9000, "score": 0.25 } ],
            "made_by": { "extractor": "com.example.vad", "version": 2, "params": { "k": 1 },
                         "plugin": { "version": "1.0.0", "artifact_sha256": "a".repeat(64),
                                     "manifest_sha256": "b".repeat(64),
                                     "supplied": [{ "name": "model/a.onnx", "sha256": "c".repeat(64), "bytes": 3 }] } } }),
    ]);
    let loaded = load(&project).expect("valid");
    let again = load(&serde_json::to_value(&loaded).expect("serializes")).expect("valid");
    assert_eq!(loaded, again);
    assert_eq!(loaded.data.len(), 5);
}

#[test]
fn a_kind_refuses_fields_of_another_kind() {
    let mut set = points("face", &source("source-a"));
    set["words"] = json!([]);
    assert!(
        load(&with_data(vec![set]))
            .unwrap_err()
            .contains("no field `words`")
    );
    let mut set = scalars("loud", &source("music"));
    set.as_object_mut().expect("object").remove("channels");
    assert!(
        load(&with_data(vec![set]))
            .unwrap_err()
            .contains("needs `channels`")
    );
    let mut set = json!({ "id": "s", "anchor": source("source-a"), "kind": "similarity",
                          "interpolation": "hold", "times": [], "values": [] });
    set["channels"] = json!(["x"]);
    assert!(
        load(&with_data(vec![set]))
            .unwrap_err()
            .contains("no field `channels`")
    );
}

#[test]
fn ids_must_be_unique_and_short() {
    let project = with_data(vec![
        points("face", &source("source-a")),
        scalars("face", &source("music")),
    ]);
    assert!(matches!(
        model_error(&project),
        ModelError::DuplicateDataSetId(_)
    ));
    let long = "x".repeat(crate::MAX_DATA_ID_BYTES + 1);
    assert_eq!(
        data_problem(&with_data(vec![points(&long, &source("source-a"))])),
        DataProblem::IdTooLong
    );
}

#[test]
fn too_many_sets_are_refused() {
    let sets = (0..=crate::MAX_DATA_SETS)
        .map(|index| scalars(&format!("s{index}"), &timeline()))
        .collect::<Vec<_>>();
    assert!(matches!(
        Project::from_json(&with_data(sets.clone()).to_string()),
        Err(crate::ProjectLoadError::Json(_))
    ));
    let mut project =
        Project::from_json(&with_data(sets[1..].to_vec()).to_string()).expect("at the limit");
    project
        .data
        .push(serde_json::from_value(sets[0].clone()).expect("set"));
    assert!(matches!(
        project.validate(),
        Err(ModelError::TooManyDataSets { .. })
    ));
}

#[test]
fn anchors_need_a_media_source() {
    assert!(matches!(
        data_problem(&with_data(vec![points("p", &source("missing"))])),
        DataProblem::UnknownSource(_)
    ));
    assert!(matches!(
        data_problem(&with_data(vec![points("p", &source("shapes"))])),
        DataProblem::SourceWithoutMedia(_)
    ));
}

#[test]
fn channels_are_counted_and_named() {
    let mut set = scalars("s", &timeline());
    set["channels"] = json!([]);
    set["values"] = json!([]);
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::ChannelCount
    );
    let mut set = points("p", &timeline());
    set["channels"] = json!(["a", "a"]);
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::ChannelName
    );
    let mut set = points("p", &timeline());
    set["channels"] = json!(["", "b"]);
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::ChannelName
    );
    let all = (0..crate::MAX_DATA_CHANNELS)
        .map(|index| format!("c{index}"))
        .collect::<Vec<_>>();
    let mut set = scalars("s", &timeline());
    set["values"] = json!(vec![0.0; all.len() * 3]);
    set["channels"] = json!(all);
    let mut project = Project::from_json(&with_data(vec![set]).to_string()).expect("at the limit");
    let crate::DataValues::Scalars(samples) = &mut project.data[0].values else {
        panic!("scalars");
    };
    samples.channels.push("one-more".to_owned());
    samples.values.extend([Some(0.0); 3]);
    assert!(matches!(
        project.validate(),
        Err(ModelError::InvalidDataSet {
            problem: DataProblem::ChannelCount,
            ..
        })
    ));
}

#[test]
fn values_match_times_channels_and_arity() {
    let mut set = points("p", &timeline());
    set["values"].as_array_mut().expect("values").pop();
    assert_eq!(data_problem(&with_data(vec![set])), DataProblem::ValueCount);
}

#[test]
fn times_ascend_from_zero_within_the_source() {
    let mut set = scalars("s", &timeline());
    set["times"] = json!([0, 0, 1]);
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::TimesNotAscending
    );
    let mut set = scalars("s", &timeline());
    set["times"] = json!([-1, 0, 1]);
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::NegativeTime
    );
}

#[test]
fn a_time_past_the_recorded_duration_is_stale_data_not_an_error() {
    let stale = |project: &Project| {
        project
            .lint()
            .into_iter()
            .filter(|issue| matches!(issue, crate::LintIssue::StaleData { .. }))
            .collect::<Vec<_>>()
    };
    let mut project = with_data(vec![scalars("s", &source("music"))]);
    project["sources"][1]["fingerprint"] = json!({ "duration_ticks": 8008 });
    assert_eq!(
        stale(&load(&project).expect("within the duration")),
        Vec::new()
    );
    project["sources"][1]["fingerprint"] = json!({ "duration_ticks": 5000 });
    let shorter = load(&project).expect("a shorter recorded duration still loads");
    assert_eq!(
        stale(&shorter),
        vec![crate::LintIssue::StaleData {
            data: crate::DataSetId::new("s".to_owned()).expect("id"),
            source: alpha2_media::SourceId::new("music".to_owned()).expect("id"),
        }]
    );
}

#[test]
fn a_recorded_duration_past_the_json_safe_ticks_is_refused_as_a_time_is() {
    let past = json!(9_007_199_254_740_993_i64);
    let mut project = with_data(vec![scalars("s", &source("music"))]);
    project["sources"][1]["fingerprint"] = json!({ "duration_ticks": past });
    assert!(load(&project).is_err(), "a source fingerprint loads");
    let mut set = scalars("s", &source("music"));
    set["made_from"] = json!({ "duration_ticks": past });
    assert!(
        load(&with_data(vec![set])).is_err(),
        "a made_from fingerprint loads"
    );
}

#[test]
fn a_recorded_duration_at_the_largest_json_safe_tick_loads() {
    let largest = json!(9_007_199_254_740_991_i64);
    let mut project = with_data(vec![scalars("s", &source("music"))]);
    project["sources"][1]["fingerprint"] = json!({ "duration_ticks": largest });
    let loaded = load(&project).expect("the largest JSON-safe duration loads");
    assert_eq!(
        loaded.sources[1]
            .fingerprint
            .as_ref()
            .and_then(|fingerprint| fingerprint.duration_ticks),
        Some(alpha2_time::MediaTime(9_007_199_254_740_991))
    );
}

#[test]
fn a_word_speaker_is_named_as_a_cue_speaker_is() {
    let words = |speaker: &str| {
        let project = with_data(vec![json!({ "id": "w", "anchor": { "type": "timeline" },
            "kind": "words", "words": [ { "start": 0, "end": 1_000, "text": "hi", "speaker": speaker } ] })]);
        load(&project).is_ok()
    };
    assert!(words("a"));
    assert!(words(&"s".repeat(crate::MAX_CAPTION_NAME_BYTES)));
    assert!(!words(""));
    assert!(!words(&"s".repeat(crate::MAX_CAPTION_NAME_BYTES + 1)));
}

#[test]
fn values_stay_inside_their_bounds() {
    let mut set = points("p", &timeline());
    set["values"][1] = json!(16.5);
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::InvalidValue { index: 1 }
    );
    let mut set = scalars("s", &timeline());
    set["values"][2] = json!(2e9);
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::InvalidValue { index: 2 }
    );
    let similarity = |values: Value| {
        json!({ "id": "m", "anchor": timeline(), "kind": "similarity", "interpolation": "hold",
                "times": [0], "values": values })
    };
    for (values, index) in [
        (json!([0, 0, 40000, 1]), 2),
        (json!([0, 0, 0, 0]), 3),
        (json!([0, 0, 0, 1001]), 3),
        (json!([17, 0, 0, 1]), 0),
    ] {
        assert_eq!(
            data_problem(&with_data(vec![similarity(values)])),
            DataProblem::InvalidValue { index }
        );
    }
}

#[test]
fn a_lost_marker_covers_a_whole_channel() {
    let mut set = points("p", &timeline());
    set["values"][4] = json!(0.1);
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::InvalidValue { index: 5 }
    );
    let set = json!({ "id": "m", "anchor": timeline(), "kind": "similarity",
                      "interpolation": "hold", "times": [0], "values": [null, 0, 0, 1] });
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::InvalidValue { index: 1 }
    );
}

#[test]
fn words_and_intervals_are_ordered_and_bounded() {
    let words =
        |items: Value| json!({ "id": "w", "anchor": timeline(), "kind": "words", "words": items });
    for items in [
        json!([{ "start": 10, "end": 10, "text": "a" }]),
        json!([{ "start": 0, "end": 10, "text": "" }]),
        json!([{ "start": 0, "end": 10, "text": "x".repeat(crate::MAX_DATA_LABEL_BYTES + 1) }]),
        json!([{ "start": 5, "end": 10, "text": "a" }, { "start": 0, "end": 10, "text": "b" }]),
    ] {
        assert!(matches!(
            data_problem(&with_data(vec![words(items)])),
            DataProblem::InvalidItem { .. }
        ));
    }
    let intervals = |items: Value| json!({ "id": "i", "anchor": timeline(), "kind": "intervals", "intervals": items });
    for items in [
        json!([{ "start": 10, "end": 9 }]),
        json!([{ "start": 0, "end": 9, "score": 1e10 }]),
        json!([{ "start": 0, "end": 9, "label": "x".repeat(crate::MAX_DATA_LABEL_BYTES + 1) }]),
        json!([{ "start": 0, "end": 9 }, { "start": 0, "end": 8 }]),
    ] {
        assert!(matches!(
            data_problem(&with_data(vec![intervals(items)])),
            DataProblem::InvalidItem { .. }
        ));
    }
    let mut overlapping = intervals(
        json!([{ "start": 0, "end": 9 }, { "start": 0, "end": 12 }, { "start": 3, "end": 4 }]),
    );
    overlapping["intervals"][2]["label"] = json!("inside");
    load(&with_data(vec![overlapping])).expect("overlaps are allowed");
}

#[test]
fn provenance_is_well_formed() {
    let mut set = points("p", &source("source-a"));
    set["made_by"] = json!({ "extractor": "", "version": 1 });
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::InvalidMadeBy
    );
    let hash = "a".repeat(64);
    let file = |name: &str, sha256: &str| json!({ "name": name, "sha256": sha256, "bytes": 1 });
    for plugin in [
        json!({ "version": "1", "artifact_sha256": "xyz", "manifest_sha256": hash }),
        json!({ "version": "1", "artifact_sha256": hash, "manifest_sha256": hash.to_uppercase() }),
        json!({ "version": "1", "artifact_sha256": hash, "manifest_sha256": hash,
                "supplied": [file("b", &hash), file("a", &hash)] }),
        json!({ "version": "1", "artifact_sha256": hash, "manifest_sha256": hash,
                "supplied": [file("a", &hash), file("a", &hash)] }),
        json!({ "version": "1", "artifact_sha256": hash, "manifest_sha256": hash,
                "supplied": [file("", &hash)] }),
        json!({ "version": "1", "artifact_sha256": hash, "manifest_sha256": hash,
                "supplied": [file(&"n".repeat(513), &hash)] }),
        json!({ "version": "1", "artifact_sha256": hash, "manifest_sha256": hash,
                "supplied": [file("a", "short")] }),
        json!({ "version": "1", "artifact_sha256": hash, "manifest_sha256": hash,
                "supplied": (0..1025).map(|index| file(&format!("m/{index:04}"), &hash)).collect::<Vec<_>>() }),
    ] {
        let mut set = points("p", &source("source-a"));
        set["made_by"] = json!({ "extractor": "a.b", "version": 1, "plugin": plugin });
        assert_eq!(
            data_problem(&with_data(vec![set])),
            DataProblem::InvalidMadeBy,
            "{plugin}"
        );
    }
    let mut set = points("p", &source("source-a"));
    set["made_by"] = json!({ "extractor": "a.b", "version": 1,
                             "plugin": { "version": "1", "artifact_sha256": hash } });
    assert!(Project::from_json(&with_data(vec![set]).to_string()).is_err());
    let mut set = points("p", &source("source-a"));
    set["made_from"] = json!({ "content_sha256": "nothex" });
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::InvalidMadeFrom("content_sha256")
    );
    let mut set = points("p", &timeline());
    set["made_from"] = json!({ "duration_ticks": 5 });
    assert_eq!(
        data_problem(&with_data(vec![set])),
        DataProblem::InvalidMadeFrom("anchor")
    );
}

fn bind(project: &mut Value, pointer: &str, binding: Value) {
    *project
        .pointer_mut(pointer)
        .unwrap_or_else(|| panic!("no {pointer}")) = binding;
}

const CLIP: &str = "/timeline/tracks/0/clips/0";

#[test]
fn clip_values_follow_source_data_through_a_clip() {
    let mut project = with_data(vec![
        points("face", &source("source-a")),
        scalars("loud", &source("music")),
    ]);
    let face = json!({ "mode": "data", "data": "face", "channel": "nose",
                       "via": { "clip": "clip-a" }, "space": "picture", "offset": [0, -0.1] });
    let loud = json!({ "mode": "data", "data": "loud", "channel": "rms", "via": { "clip": "clip-music" },
                       "remap": { "input": [0, 0.3], "output": [0.4, 1] } });
    project["timeline"]["tracks"][0]["clips"][0]["masks"] = json!([{
        "shape": { "type": "ellipse", "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                   "size": { "mode": "constant", "value": { "x": 0.2, "y": 0.2 } } } }]);
    bind(
        &mut project,
        &format!("{CLIP}/masks/0/shape/center"),
        face.clone(),
    );
    bind(
        &mut project,
        &format!("{CLIP}/visual/opacity"),
        loud.clone(),
    );
    project["timeline"]["tracks"][0]["clips"][0]["visual"]["scale"] = loud.clone();
    project["timeline"]["tracks"][1]["clips"][0]["audio"] =
        json!({ "gain": loud.clone(), "pan": loud.clone() });
    project["timeline"]["tracks"][1]["audio"] = json!({ "gain": loud.clone() });
    project["audio"] = json!({ "gain": loud });
    load(&project).expect("valid bindings");
}

#[test]
fn timeline_data_binds_without_via() {
    let mut project = with_data(vec![points("p", &timeline())]);
    bind(
        &mut project,
        &format!("{CLIP}/visual/position"),
        json!({ "mode": "data", "data": "p", "channel": "nose", "offset": [0.1, 0] }),
    );
    load(&project).expect("valid");
    bind(
        &mut project,
        &format!("{CLIP}/visual/position"),
        json!({ "mode": "data", "data": "p", "channel": "nose", "via": { "clip": "clip-a" }, "space": "canvas" }),
    );
    assert_eq!(binding_problem(&project).1, BindingProblem::ViaForbidden);
    bind(
        &mut project,
        &format!("{CLIP}/visual/position"),
        json!({ "mode": "data", "data": "p", "channel": "nose", "space": "canvas" }),
    );
    assert_eq!(
        binding_problem(&project).1,
        BindingProblem::FieldNotApplicable("space")
    );
}

#[test]
fn bindings_refuse_what_does_not_fit() {
    let cases = [
        (
            json!({ "mode": "data", "data": "nope", "channel": "nose" }),
            "/visual/position",
            BindingProblem::UnknownData,
        ),
        (
            json!({ "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "clip-a" }, "space": "picture" }),
            "/visual/opacity",
            BindingProblem::WrongKind(crate::DataKind::Points),
        ),
        (
            json!({ "mode": "data", "data": "face", "channel": "ear", "via": { "clip": "clip-a" }, "space": "picture" }),
            "/visual/position",
            BindingProblem::UnknownChannel,
        ),
        (
            json!({ "mode": "data", "data": "face", "channel": "nose" }),
            "/visual/position",
            BindingProblem::ViaRequired,
        ),
        (
            json!({ "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "clip-a" } }),
            "/visual/position",
            BindingProblem::SpaceRequired,
        ),
        (
            json!({ "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "ghost" }, "space": "picture" }),
            "/visual/position",
            BindingProblem::UnknownViaClip,
        ),
        (
            json!({ "mode": "data", "data": "face", "channel": "nose", "via": { "node": "media" }, "space": "picture" }),
            "/visual/position",
            BindingProblem::ViaWrongReader,
        ),
        (
            json!({ "mode": "data", "data": "loud", "channel": "rms", "via": { "clip": "clip-a" } }),
            "/visual/opacity",
            BindingProblem::ViaShowsOtherSource,
        ),
        (
            json!({ "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "clip-a" }, "space": "canvas" }),
            "/visual/position",
            BindingProblem::Cycle,
        ),
        (
            json!({ "mode": "data", "data": "loud", "channel": "rms", "via": { "clip": "clip-music" }, "space": "picture" }),
            "/visual/opacity",
            BindingProblem::FieldNotApplicable("space"),
        ),
        (
            json!({ "mode": "data", "data": "loud", "channel": "rms", "via": { "clip": "clip-music" }, "offset": [0, 0] }),
            "/visual/opacity",
            BindingProblem::FieldNotApplicable("offset"),
        ),
        (
            json!({ "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "clip-a" }, "space": "picture",
                 "remap": { "input": [0, 1], "output": [0, 1] } }),
            "/visual/position",
            BindingProblem::FieldNotApplicable("remap"),
        ),
        (
            json!({ "mode": "data", "data": "loud", "channel": "rms", "via": { "clip": "clip-music" },
                 "remap": { "input": [1, 1], "output": [0, 1] } }),
            "/visual/opacity",
            BindingProblem::InvalidRemap,
        ),
    ];
    for (binding, at, problem) in cases {
        let mut project = with_data(vec![
            points("face", &source("source-a")),
            scalars("loud", &source("music")),
        ]);
        bind(&mut project, &format!("{CLIP}{at}"), binding);
        assert_eq!(binding_problem(&project).1, problem, "at {at}");
    }
}

#[test]
fn canvas_through_an_audio_clip_is_refused() {
    let mut project = with_data(vec![points("p", &source("music"))]);
    bind(
        &mut project,
        &format!("{CLIP}/visual/position"),
        json!({ "mode": "data", "data": "p", "channel": "nose", "via": { "clip": "clip-music" }, "space": "canvas" }),
    );
    assert_eq!(binding_problem(&project).1, BindingProblem::ViaWrongReader);
}

#[test]
fn canvas_follows_must_be_acyclic() {
    let mut project = with_data(vec![
        points("a", &source("source-a")),
        points("b", &source("other")),
    ]);
    project["timeline"]["tracks"][0]["clips"][0]["composition"] = Value::Null;
    let mut second = project["timeline"]["tracks"][0]["clips"][0].clone();
    second["id"] = json!("clip-b");
    second["source_id"] = json!("other");
    project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .push(json!({
        "id": "track-b", "name": "B", "kind": "video", "clips": [second] }));
    let follow = |data: &str, clip: &str| json!({ "mode": "data", "data": data, "channel": "nose", "via": { "clip": clip }, "space": "canvas" });
    bind(
        &mut project,
        "/timeline/tracks/2/clips/0/visual/position",
        follow("a", "clip-a"),
    );
    load(&project).expect("one follow is fine");
    // Picture space on its own clip is not a dependency on its visual.
    project["timeline"]["tracks"][0]["clips"][0]["masks"] = json!([{
        "shape": { "type": "ellipse", "size": { "mode": "constant", "value": { "x": 0.2, "y": 0.2 } },
                   "center": { "mode": "data", "data": "a", "channel": "nose", "via": { "clip": "clip-a" }, "space": "picture" } } }]);
    load(&project).expect("own picture space is fine");
    bind(
        &mut project,
        &format!("{CLIP}/visual/position"),
        follow("b", "clip-b"),
    );
    assert_eq!(binding_problem(&project).1, BindingProblem::Cycle);
}

#[test]
fn composition_values_follow_through_a_media_node() {
    let mut project = with_data(vec![
        points("face", &source("source-a")),
        scalars("loud", &source("source-a")),
    ]);
    let nodes = "/compositions/0/nodes";
    bind(
        &mut project,
        &format!("{nodes}/2/op/effect/params"),
        json!({ "radius": { "mode": "data", "data": "loud", "channel": "rms", "via": { "node": "media" } } }),
    );
    project
        .pointer_mut(&format!("{nodes}/3/op"))
        .expect("transform")["transform"] = json!({
        "position": { "mode": "data", "data": "face", "channel": "nose", "via": { "node": "media" }, "space": "picture" } });
    load(&project).expect("valid");

    let mut canvas = project.clone();
    canvas
        .pointer_mut(&format!("{nodes}/3/op/transform/position"))
        .expect("position")["space"] = json!("canvas");
    assert_eq!(
        binding_problem(&canvas).1,
        BindingProblem::FieldNotApplicable("space")
    );

    for reader in ["blur", "move", "ghost"] {
        let mut not_a_reader = project.clone();
        not_a_reader
            .pointer_mut(&format!("{nodes}/3/op/transform/position"))
            .expect("position")["via"] = json!({ "node": reader });
        assert_eq!(
            binding_problem(&not_a_reader).1,
            BindingProblem::InvalidViaNode,
            "{reader}"
        );
    }

    let mut by_clip = project.clone();
    by_clip
        .pointer_mut(&format!("{nodes}/3/op/transform/position"))
        .expect("position")["via"] = json!({ "clip": "clip-a" });
    assert_eq!(binding_problem(&by_clip).1, BindingProblem::ViaWrongReader);

    let mut timeline_data = project;
    timeline_data["data"]
        .as_array_mut()
        .expect("data")
        .push(scalars("t", &timeline()));
    bind(
        &mut timeline_data,
        &format!("{nodes}/2/op/effect/params"),
        json!({ "radius": { "mode": "data", "data": "t", "channel": "rms" } }),
    );
    assert_eq!(
        binding_problem(&timeline_data).1,
        BindingProblem::ClockRefusesAnchor
    );
}

#[test]
fn effect_params_take_data_only_when_float_or_vec2() {
    let mut project = with_data(vec![
        points("face", &source("source-a")),
        scalars("loud", &source("source-a")),
    ]);
    let effect = "/compositions/0/nodes/2/op/effect";
    *project.pointer_mut(effect).expect("effect") = json!({ "id": "alpha2.effect.corner-pin", "version": 1, "params": {
        "top_left": { "mode": "data", "data": "face", "channel": "nose", "via": { "node": "media" }, "space": "picture" } } });
    load(&project).expect("corner-pin follows a point");
    let mut wrong = project.clone();
    *wrong.pointer_mut(effect).expect("effect") = json!({ "id": "alpha2.effect.gaussian-blur", "version": 1, "params": {
        "radius": { "mode": "data", "data": "face", "channel": "nose", "via": { "node": "media" }, "space": "picture" } } });
    assert_eq!(
        binding_problem(&wrong).1,
        BindingProblem::WrongKind(crate::DataKind::Points)
    );
}

#[test]
fn picture_time_places_refuse_data() {
    let mut project = with_data(vec![scalars("t", &timeline())]);
    bind(
        &mut project,
        "/sources/3/generator/items/0/size",
        json!({ "mode": "data", "data": "t", "channel": "rms" }),
    );
    let (at, problem) = binding_problem(&project);
    assert_eq!(
        (at.as_str(), problem),
        ("items[0].size", BindingProblem::ClockRefusesAnchor)
    );
}

#[test]
fn text_animator_places_refuse_data() {
    let bound = json!({ "mode": "data", "data": "t", "channel": "rms" });
    let animators = json!([{ "selector": { "type": "range", "start": bound }, "properties": { "scale": bound } }]);
    let holders = [
        (
            "/sources",
            json!({ "id": "title", "locator": "", "kind": "generated", "generator": {
                "type": "text", "text": "hi", "style": { "font_size": 0.1, "animators": animators } } }),
            "style.animators[0].selector.start",
        ),
        (
            "/sources",
            json!({ "id": "card", "locator": "", "kind": "generated", "generator": {
                "type": "layout", "root": { "text": { "mode": "constant", "value": "hi" },
                    "text_animators": animators } } }),
            "root.text_animators[0].selector.start",
        ),
        (
            "/timeline/tracks",
            json!({ "id": "subs", "name": "Subs", "kind": "caption", "captions": {
                "style": { "font_size": 0.1, "animators": animators },
                "cues": [{ "timeline_range": { "start": 0, "end": 4004 }, "text": "hi" }] } }),
            "captions.style.animators[0].selector.start",
        ),
        (
            "/timeline/tracks",
            json!({ "id": "subs", "name": "Subs", "kind": "caption", "captions": {
                "styles": { "loud": { "animators": animators } },
                "cues": [{ "timeline_range": { "start": 0, "end": 4004 }, "text": "hi",
                           "style": "loud" }] } }),
            "captions.styles.loud.animators[0].selector.start",
        ),
    ];
    for anchor in [timeline(), source("source-a")] {
        for (list, holder, at) in &holders {
            let mut project = with_data(vec![scalars("t", &anchor)]);
            project
                .pointer_mut(list)
                .and_then(Value::as_array_mut)
                .expect("a list")
                .push(holder.clone());
            assert_eq!(
                binding_problem(&project),
                ((*at).to_owned(), BindingProblem::ClockRefusesAnchor)
            );
        }
    }
}

#[test]
fn a_correction_needs_similarity_on_the_clips_source() {
    let similarity = |anchor: Value| {
        json!({ "id": "shake", "anchor": anchor, "kind": "similarity",
        "interpolation": "hold", "times": [0], "values": [0, 0, 0, 1] })
    };
    let mut project = with_data(vec![
        similarity(source("source-a")),
        points("face", &source("source-a")),
    ]);
    project["timeline"]["tracks"][0]["clips"][0]["visual"]["correction"] =
        json!({ "data": "shake" });
    load(&project).expect("valid");
    project["data"][0] = similarity(source("other"));
    assert_eq!(binding_problem(&project).1, BindingProblem::NotOwnSource);
    project["timeline"]["tracks"][0]["clips"][0]["visual"]["correction"] =
        json!({ "data": "face" });
    assert_eq!(
        binding_problem(&project).1,
        BindingProblem::WrongKind(crate::DataKind::Points)
    );
    let mut node = with_data(vec![similarity(source("source-a"))]);
    node["compositions"][0]["nodes"][3]["op"]["transform"] =
        json!({ "correction": { "data": "shake" } });
    assert_eq!(
        binding_problem(&node).1,
        BindingProblem::FieldNotApplicable("correction")
    );
}

#[test]
fn caption_tracks_take_cues_or_words() {
    let words = json!({ "id": "words", "anchor": source("music"), "kind": "words",
                        "words": [{ "start": 0, "end": 6000, "text": "hi" }] });
    let mut project = with_data(vec![words]);
    project["timeline"]["tracks"].as_array_mut().expect("tracks").push(json!({
        "id": "subs", "name": "Subs", "kind": "caption",
        "captions": { "from_words": { "data": "words", "track": "track-music", "max_chars": 42 } } }));
    load(&project).expect("valid");
    let track = "/timeline/tracks/2/captions";
    let mut both = project.clone();
    both.pointer_mut(track).expect("captions")["cues"] =
        json!([{ "timeline_range": { "start": 0, "end": 10 }, "text": "x" }]);
    assert!(matches!(
        model_error(&both),
        ModelError::InvalidCaptions { .. }
    ));
    for words in [
        json!({ "data": "words", "max_chars": 42 }),
        json!({ "data": "words", "track": "subs", "max_chars": 42 }),
        json!({ "data": "words", "track": "track-music", "max_chars": 0 }),
    ] {
        let mut project = project.clone();
        project.pointer_mut(track).expect("captions")["from_words"] = words;
        assert_eq!(
            binding_problem(&project).1,
            BindingProblem::InvalidCaptionTrack
        );
    }
}

#[test]
fn data_mode_on_other_types_fails_to_deserialize() {
    let mut project = with_data(vec![scalars("t", &timeline())]);
    bind(
        &mut project,
        "/sources/3/generator/items/1/paint",
        json!({ "mode": "data", "data": "t", "channel": "rms" }),
    );
    assert!(load(&project).unwrap_err().contains("takes no `data` mode"));
    let text = json!({ "mode": "data", "data": "t", "channel": "rms" });
    assert!(serde_json::from_value::<crate::Animated<String>>(text.clone()).is_err());
    assert!(serde_json::from_value::<crate::Animated<crate::LayoutLength>>(text.clone()).is_err());
    assert!(serde_json::from_value::<crate::Animated<f32>>(text).is_ok());
}

#[test]
fn stale_data_is_reported_by_the_hosts_comparison() {
    let mut set = points("face", &source("source-a"));
    set["made_from"] = json!({ "byte_length": 10 });
    let project = load(&with_data(vec![set, points("t", &timeline())])).expect("valid");
    let issues = project.stale_data(|_, made_from| made_from.byte_length != Some(11));
    assert_eq!(issues.len(), 1);
    assert!(
        matches!(&issues[0], crate::LintIssue::StaleData { data, .. } if data.as_str() == "face")
    );
    assert_eq!(project.stale_data(|_, _| false), Vec::new());
}

#[cfg(feature = "schema")]
mod schema {
    use serde_json::{Value, json};

    /// Every place whose schema holds a data-accepting value, as `Def.property` (enum variants as
    /// `Def[tag].property`), with the clock it is on. "holder" means the clock depends on what
    /// holds the struct (a clip, a composition node or a generator tree).
    const CLASSIFIED: &[(&str, &str)] = &[
        ("AudioProperties.gain", "timeline"),
        ("AudioProperties.pan", "timeline"),
        ("TrackAudio.gain", "timeline"),
        ("TrackAudio.pan", "timeline"),
        ("MasterAudio.gain", "timeline"),
        ("AudioBus.gain", "timeline"),
        ("AudioBus.pan", "timeline"),
        ("AudioSend.gain", "timeline"),
        ("EqBand.frequency_hz", "timeline"),
        ("EqBand.q", "timeline"),
        ("EqBand.gain_db", "timeline"),
        ("AudioEffect[compressor].threshold_db", "timeline"),
        ("AudioEffect[compressor].ratio", "timeline"),
        ("AudioEffect[compressor].knee_db", "timeline"),
        ("AudioEffect[compressor].makeup_db", "timeline"),
        ("AudioEffect[expander].threshold_db", "timeline"),
        ("AudioEffect[expander].ratio", "timeline"),
        ("AudioEffect[expander].range_db", "timeline"),
        ("AudioEffect[delay].feedback", "timeline"),
        ("AudioEffect[delay].mix", "timeline"),
        ("AudioEffect[matrix].left", "timeline"),
        ("AudioEffect[matrix].right", "timeline"),
        ("AudioEffect[ducker].threshold", "timeline"),
        ("AudioEffect[ducker].depth_db", "timeline"),
        ("AudioEffect[reverb].mix", "timeline"),
        (
            "VisualProperties.position",
            "holder: clip timeline, transform node composition",
        ),
        (
            "VisualProperties.scale",
            "holder: clip timeline, transform node composition",
        ),
        (
            "VisualProperties.rotation_degrees",
            "holder: clip timeline, transform node composition",
        ),
        (
            "VisualProperties.opacity",
            "holder: clip timeline, transform node composition",
        ),
        (
            "ClipEffect.params",
            "holder: transition timeline, effect node composition, generator picture",
        ),
        (
            "ShapeMask.feather",
            "holder: clip timeline, mask node composition",
        ),
        ("MergeLayer.opacity", "composition"),
        ("NodeOp[transition].progress", "composition"),
        ("NodeOp[key_mix].opacity", "composition"),
        ("NodeOp[group].controls", "composition"),
        (
            "ShapeGeometry[rectangle].center",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[rectangle].center", "picture"),
        (
            "ShapeGeometry[rectangle].size",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[rectangle].size", "picture"),
        (
            "ShapeGeometry[rectangle].corner_radius",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[rectangle].corner_radius", "picture"),
        (
            "ShapeGeometry[rectangle].rotation_degrees",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[rectangle].rotation_degrees", "picture"),
        (
            "ShapeGeometry[ellipse].center",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[ellipse].center", "picture"),
        (
            "ShapeGeometry[ellipse].size",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[ellipse].size", "picture"),
        (
            "ShapeGeometry[ellipse].rotation_degrees",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[ellipse].rotation_degrees", "picture"),
        (
            "ShapeGeometry[polystar].center",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[polystar].center", "picture"),
        (
            "ShapeGeometry[polystar].points",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[polystar].points", "picture"),
        (
            "ShapeGeometry[polystar].outer_radius",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[polystar].outer_radius", "picture"),
        (
            "ShapeGeometry[polystar].inner_radius",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[polystar].inner_radius", "picture"),
        (
            "ShapeGeometry[polystar].outer_roundness",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[polystar].outer_roundness", "picture"),
        (
            "ShapeGeometry[polystar].inner_roundness",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[polystar].inner_roundness", "picture"),
        (
            "ShapeGeometry[polystar].rotation_degrees",
            "holder: masks timeline or composition, or picture in generators",
        ),
        ("ShapeItem[polystar].rotation_degrees", "picture"),
        ("ShapeTransform.anchor", "picture"),
        ("ShapeTransform.position", "picture"),
        ("ShapeTransform.scale", "picture"),
        ("ShapeTransform.rotation_degrees", "picture"),
        ("ShapeTransform.opacity", "picture"),
        ("ShapeItem[fill].opacity", "picture"),
        ("ShapeItem[stroke].width", "picture"),
        ("ShapeItem[stroke].opacity", "picture"),
        ("Dash.pattern", "picture"),
        ("Dash.offset", "picture"),
        ("ShapeItem[trim].start", "picture"),
        ("ShapeItem[trim].end", "picture"),
        ("ShapeItem[trim].offset", "picture"),
        ("TextAnimatorProperties.offset", "picture: text time"),
        ("TextAnimatorProperties.scale", "picture: text time"),
        (
            "TextAnimatorProperties.rotation_degrees",
            "picture: text time",
        ),
        ("TextAnimatorProperties.opacity", "picture: text time"),
        ("TextAnimatorProperties.tracking", "picture: text time"),
        ("TextAnimatorProperties.stroke_width", "picture: text time"),
        ("TextReveal.progress", "picture: text time"),
        ("TextReveal.angle_degrees", "picture: text time"),
        ("TextReveal.feather", "picture: text time"),
        (
            "TextRunStyle.font_scale",
            "picture: text time, data refused as out of range",
        ),
        ("TextSelector[range].start", "picture: text time"),
        ("TextSelector[range].end", "picture: text time"),
        ("TextSelector[range].offset", "picture: text time"),
        ("TextSelector[range].amount", "picture: text time"),
        ("TextSelector[nth].amount", "picture: text time"),
        ("TextSelector[wave].phase", "picture: text time"),
        ("TextSelector[wave].min", "picture: text time"),
        ("TextSelector[wave].max", "picture: text time"),
        ("TextSelector[wiggly].min_amount", "picture: text time"),
        ("TextSelector[wiggly].max_amount", "picture: text time"),
        ("TextSelector[wiggly].temporal_phase", "picture: text time"),
        ("TextSelector[wiggly].spatial_phase", "picture: text time"),
        ("LayoutNode.flex_grow", "picture"),
        ("LayoutNode.flex_shrink", "picture"),
        ("LayoutNode.opacity", "picture"),
        ("LayoutNode.scale", "picture"),
        ("LayoutNode.rotation_degrees", "picture"),
        ("LayoutImage.position", "picture"),
    ];

    const ACCEPTING: &[&str] = &[
        "#/$defs/Animated_float",
        "#/$defs/Animated_Vec2",
        "#/$defs/Animated_EffectValue",
        "#/$defs/AnimatedPoint",
    ];

    fn refs_accepting(schema: &Value) -> bool {
        match schema {
            Value::Object(map) => {
                if map
                    .get("$ref")
                    .and_then(Value::as_str)
                    .is_some_and(|target| ACCEPTING.contains(&target))
                {
                    return true;
                }
                ["anyOf", "oneOf", "allOf"]
                    .iter()
                    .filter_map(|key| map.get(*key).and_then(Value::as_array))
                    .flatten()
                    .chain(
                        ["items", "additionalProperties"]
                            .iter()
                            .filter_map(|key| map.get(*key)),
                    )
                    .any(refs_accepting)
            }
            _ => false,
        }
    }

    fn places(name: &str, schema: &Value, found: &mut Vec<String>) {
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (property, value) in properties {
                if refs_accepting(value) {
                    found.push(format!("{name}.{property}"));
                }
            }
        }
        for union in ["oneOf", "anyOf"] {
            for variant in schema
                .get(union)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let tag = variant
                    .get("properties")
                    .and_then(Value::as_object)
                    .and_then(|properties| properties.values().find_map(|value| value.get("const")))
                    .and_then(Value::as_str);
                match tag {
                    Some(tag) => places(&format!("{name}[{tag}]"), variant, found),
                    None => places(name, variant, found),
                }
            }
        }
    }

    #[test]
    fn every_animated_field_is_classified() {
        let schema = crate::project_json_schema();
        let mut found = Vec::new();
        for (name, definition) in schema["$defs"].as_object().expect("definitions") {
            if name.starts_with("Animated") || name.starts_with("Data") {
                continue;
            }
            places(name, definition, &mut found);
        }
        found.sort();
        let mut classified = CLASSIFIED
            .iter()
            .map(|(place, _)| (*place).to_owned())
            .collect::<Vec<_>>();
        classified.sort();
        assert_eq!(
            found, classified,
            "a data-accepting value is not classified by its clock"
        );
    }

    /// A project holding every value keyed in timeline time: all mask outlines, a transition
    /// parameter, buses and a matte. Built without validation; only its shape matters.
    fn every_timeline_place() -> crate::Project {
        let mut project = crate::tests::project();
        let constant = |value: Value| json!({ "mode": "constant", "value": value });
        let point = constant(json!({ "x": 0.5, "y": 0.5 }));
        let number = constant(json!(1.0));
        let masks = [
            json!({ "type": "rectangle", "center": point, "size": point }),
            json!({ "type": "ellipse", "center": point, "size": point }),
            json!({ "type": "polystar", "kind": "star", "center": point, "points": number,
                    "outer_radius": number }),
            json!({ "type": "path", "path": constant(json!({ "subpaths": [] })) }),
        ];
        let mut clip = project.timeline.tracks[0].clips[0].clone();
        clip.masks = masks
            .into_iter()
            .map(|shape| serde_json::from_value(json!({ "shape": shape })).expect("mask"))
            .collect();
        clip.matte = Some(crate::Matte {
            source: clip.id.clone(),
            mode: crate::MatteMode::Alpha,
        });
        let transition = serde_json::from_value(json!({
            "from_clip": clip.id, "to_clip": clip.id,
            "timeline_range": { "start": 0, "end": 1 }, "easing": { "type": "linear" },
            "effect": { "id": "alpha2.transition.angular", "version": 1,
                        "params": { "starting_angle": constant(json!({ "type": "float", "value": 0.0 })) } }
        }))
        .expect("transition");
        project.timeline.tracks[0].clips = vec![clip];
        project.timeline.tracks[0].transitions = vec![transition];
        project.audio.buses = serde_json::from_value(json!([
            { "id": "a", "sends": [{ "to": "b" }] },
            { "id": "b" }
        ]))
        .expect("buses");
        project.timeline.tracks[0].audio.sends =
            serde_json::from_value(json!([{ "to": "a" }])).expect("sends");
        project.audio.effects = serde_json::from_value(json!([
            { "type": "eq", "bands": [{ "kind": "peaking", "frequency_hz": number, "q": number }] },
            { "type": "compressor", "threshold_db": number, "ratio": number, "attack_ms": 1.0,
              "release_ms": 1.0 },
            { "type": "ducker", "sidechain": { "bus": "a" }, "threshold": number,
              "depth_db": number, "attack_ms": 1.0, "release_ms": 1.0 },
            { "type": "reverb", "room_size": 0.5, "damping": 0.5, "mix": number },
            { "type": "expander", "threshold_db": number, "ratio": number, "attack_ms": 1.0,
              "release_ms": 1.0 },
            { "type": "delay", "time_ms": 10.0, "feedback": number, "mix": number },
            { "type": "matrix", "left": [number, number], "right": [number, number] }
        ]))
        .expect("effects");
        project
    }

    #[test]
    fn the_timeline_walker_visits_every_timeline_clock_place() {
        const KEYED_IN_TIMELINE_TIME_WITHOUT_DATA: [&str; 2] =
            ["ShapeGeometry[path].path", "Clip.time_map"];
        let mut project = every_timeline_place();
        let mut visited = std::collections::BTreeSet::new();
        project.for_each_timeline_value_mut(&mut |_, at, _| {
            visited.insert(at);
        });
        for place in KEYED_IN_TIMELINE_TIME_WITHOUT_DATA {
            assert!(visited.remove(place), "{place}");
        }
        let timeline = CLASSIFIED
            .iter()
            .filter(|(_, clock)| clock.contains("timeline"))
            .map(|(place, _)| *place)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            visited, timeline,
            "the walker and the table disagree on timeline-clock places"
        );
    }

    #[test]
    fn the_reference_walker_visits_mattes_transition_clips_and_bindings() {
        use crate::ClipReference::{Matte, TransitionFrom, TransitionTo, Via};
        use crate::TimelineValue;
        let mut project = every_timeline_place();
        let through = || {
            crate::Animated::<f32>::Data(Box::new(
                serde_json::from_value(
                    json!({ "data": "d", "channel": "c", "via": { "clip": "x" } }),
                )
                .expect("binding"),
            ))
        };
        project.timeline.tracks[0].clips[0].visual.opacity = through();
        project.timeline.tracks[0].audio.pan = through();
        project.audio.gain = through();
        project.audio.buses[0].sends[0].gain = through();
        let mut references = Vec::new();
        project.for_each_clip_reference_mut(&mut |owner, kind, clip| {
            let owner = match owner {
                crate::TimelineOwner::Clip { .. } => "clip",
                crate::TimelineOwner::Transition { .. } => "transition",
                crate::TimelineOwner::Track { .. } => "track",
                crate::TimelineOwner::Master => "master",
                crate::TimelineOwner::Bus { .. } => "bus",
            };
            references.push((owner, kind));
            *clip = crate::ClipId::new("renamed").expect("id");
        });
        assert_eq!(
            references,
            vec![
                ("clip", Matte),
                ("clip", Via),
                ("transition", TransitionFrom),
                ("transition", TransitionTo),
                ("track", Via),
                ("master", Via),
                ("bus", Via),
            ]
        );
        let mut read_through = Vec::new();
        project
            .audio
            .gain
            .via_clips(&mut |clip| read_through.push(clip.as_str().to_owned()));
        assert_eq!(read_through, ["renamed"]);
    }

    #[test]
    fn the_reference_walker_reaches_bindings_in_split_channels() {
        use crate::TimelineValue;
        let mut project = every_timeline_place();
        let through = |clip: &str| {
            crate::Animated::<f32>::Data(Box::new(
                serde_json::from_value(
                    json!({ "data": "d", "channel": "c", "via": { "clip": clip } }),
                )
                .expect("binding"),
            ))
        };
        let visual = &mut project.timeline.tracks[0].clips[0].visual;
        visual.position = crate::AnimatedPoint::Split {
            channels: vec![through("x"), through("y")],
        };
        visual.scale = crate::Animated::Split {
            channels: vec![crate::Animated::Constant { value: 1.0 }, through("z")],
        };
        let mut found = Vec::new();
        project.for_each_clip_reference_mut(&mut |_, kind, clip| {
            if kind == crate::ClipReference::Via {
                found.push(clip.as_str().to_owned());
                *clip = crate::ClipId::new(format!("{}-part", clip.as_str())).expect("id");
            }
        });
        assert_eq!(found, ["x", "y", "z"]);
        let mut renamed = Vec::new();
        let visual = &project.timeline.tracks[0].clips[0].visual;
        visual
            .position
            .via_clips(&mut |clip| renamed.push(clip.as_str().to_owned()));
        visual
            .scale
            .via_clips(&mut |clip| renamed.push(clip.as_str().to_owned()));
        assert_eq!(renamed, ["x-part", "y-part", "z-part"]);
    }

    #[test]
    fn only_accepting_types_offer_the_data_mode() {
        let schema = crate::project_json_schema();
        let offers = |name: &str| {
            schema["$defs"][name]["oneOf"]
                .as_array()
                .expect("a union")
                .iter()
                .any(|variant| {
                    variant.pointer("/properties/mode/const") == Some(&Value::from("data"))
                })
        };
        for name in [
            "Animated_float",
            "Animated_Vec2",
            "Animated_EffectValue",
            "AnimatedPoint",
            "AnimatedPath",
        ] {
            assert!(offers(name), "{name}");
        }
        for name in [
            "Keyframed_TextContent",
            "Keyframed_Paint",
            "Keyframed_Rgba",
            "Keyframed_LayoutLength",
            "Keyframed_LayoutSize",
            "Keyframed_LayoutOffset",
            "Keyframed_Insets",
        ] {
            assert!(!offers(name), "{name}");
        }
    }
}

#[test]
fn a_composition_value_reads_through_the_clip_node_of_every_clip_showing_it() {
    let mut project = with_data(vec![
        points("face", &source("source-a")),
        scalars("loud", &source("source-a")),
    ]);
    let nodes = "/compositions/0/nodes";
    bind(
        &mut project,
        &format!("{nodes}/2/op/effect/params"),
        json!({ "radius": { "mode": "data", "data": "loud", "channel": "rms", "via": { "node": "clip" } } }),
    );
    project
        .pointer_mut(&format!("{nodes}/3/op"))
        .expect("transform")["transform"] = json!({
        "position": { "mode": "data", "data": "face", "channel": "nose", "via": { "node": "clip" }, "space": "picture" } });
    load(&project).expect("valid");

    let mut canvas = project.clone();
    canvas
        .pointer_mut(&format!("{nodes}/3/op/transform/position"))
        .expect("position")["space"] = json!("canvas");
    assert_eq!(
        binding_problem(&canvas).1,
        BindingProblem::FieldNotApplicable("space")
    );

    let mut unshown = project.clone();
    unshown["timeline"]["tracks"][0]["clips"][0]
        .as_object_mut()
        .expect("clip")
        .remove("composition");
    load(&unshown).expect("a composition no clip shows takes any source");

    let mut grouped = unshown.clone();
    grouped["compositions"]
        .as_array_mut()
        .expect("compositions")
        .push(json!({ "id": "outer", "nodes": [
            { "id": "inside", "op": { "type": "group", "composition": "comp" } } ],
            "output": "inside" }));
    grouped["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .push(
            json!({ "id": "track-b", "name": "B", "kind": "video", "clips": [
            { "id": "clip-b", "source_id": "source-a",
              "timeline_range": { "start": 0, "end": 120_000 },
              "source_range": { "start": 0, "end": 120_000 },
              "composition": { "id": "outer" } },
            { "id": "clip-c", "source_id": "other",
              "timeline_range": { "start": 120_000, "end": 240_000 },
              "source_range": { "start": 0, "end": 120_000 } } ] }),
        );
    load(&grouped).expect("shown through a group by a clip of the source");
    grouped["timeline"]["tracks"][2]["clips"][1]["composition"] = json!({ "id": "outer" });
    assert_eq!(
        binding_problem(&grouped).1,
        BindingProblem::ClipShowsOtherSource(crate::ClipId::new("clip-c").expect("id"))
    );
    assert_eq!(
        model_error(&grouped).to_string(),
        "composition comp node blur effect.params.radius reads through the clip node, and clip \
         clip-c shows the composition from another source"
    );
}

#[test]
fn a_point_may_be_read_as_an_extent_and_nothing_else_may() {
    let mut project = with_data(vec![
        points("face", &source("source-a")),
        scalars("loud", &source("source-a")),
    ]);
    project["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({
        "scale": { "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "clip-a" },
                   "space": "picture", "measure": "extent" } });
    let loaded = Project::from_json(&project.to_string()).expect("valid");
    let written = serde_json::to_value(&loaded).expect("serializes");
    assert_eq!(
        written["timeline"]["tracks"][0]["clips"][0]["visual"]["scale"]["measure"],
        "extent"
    );

    let mut position = project.clone();
    position["timeline"]["tracks"][0]["clips"][0]["visual"]["scale"]["measure"] = json!("position");
    let written = serde_json::to_value(Project::from_json(&position.to_string()).expect("valid"))
        .expect("serializes");
    assert!(
        written["timeline"]["tracks"][0]["clips"][0]["visual"]["scale"]
            .get("measure")
            .is_none()
    );

    let mut with_offset = project.clone();
    with_offset["timeline"]["tracks"][0]["clips"][0]["visual"]["scale"]["offset"] =
        json!([0.1, 0.1]);
    assert_eq!(
        binding_problem(&with_offset),
        (
            "visual.scale".to_owned(),
            BindingProblem::FieldNotApplicable("offset")
        )
    );

    let mut of_scalars = project;
    of_scalars["timeline"]["tracks"][0]["clips"][0]["visual"]["scale"] = json!({
        "mode": "data", "data": "loud", "channel": "rms", "via": { "clip": "clip-a" },
        "measure": "extent" });
    assert_eq!(
        binding_problem(&of_scalars),
        (
            "visual.scale".to_owned(),
            BindingProblem::FieldNotApplicable("measure")
        )
    );
}

#[test]
fn a_mask_path_follows_one_points_channel_per_vertex() {
    let mut project = with_data(vec![
        json!({ "id": "outline", "anchor": source("source-a"), "kind": "points",
                "interpolation": "linear", "channels": ["a", "b", "c", "d"], "times": [0],
                "values": [0.2, 0.2, 0.8, 0.2, 0.8, 0.8, 0.2, 0.8] }),
        scalars("loud", &source("source-a")),
    ]);
    let path = json!({ "mode": "data", "data": "outline", "channels": ["a", "b", "c", "d"],
                       "closed": true, "via": { "clip": "clip-a" }, "space": "picture" });
    project["timeline"]["tracks"][0]["clips"][0]["masks"] =
        json!([{ "shape": { "type": "path", "path": path } }]);
    let loaded = load(&project).expect("valid");
    assert_eq!(
        serde_json::to_value(&loaded).expect("serializes")["timeline"]["tracks"][0]["clips"][0]["masks"]
            [0]["shape"]["path"],
        path
    );
    let geometry = &loaded.timeline.tracks[0].clips[0].masks[0].shape;
    assert!(geometry.is_animated());

    let with_path = |path: Value| {
        let mut project = project.clone();
        project["timeline"]["tracks"][0]["clips"][0]["masks"][0]["shape"]["path"] = path;
        project
    };
    let mut two = path.clone();
    two["channels"] = json!(["a", "b"]);
    let error = load(&with_path(two)).expect_err("two vertices");
    assert!(
        error.contains("a path takes 3 to 64 channels, not 2"),
        "{error}"
    );
    let mut twice = path.clone();
    twice["channels"] = json!(["a", "b", "a"]);
    assert!(
        matches!(
            model_error(&with_path(twice)),
            ModelError::InvalidShape { ref at, problem: crate::ShapeProblem::PathRepeatsAChannel, .. }
                if at == "masks[0].shape.path"
        ),
        "a repeated vertex"
    );

    let mut unknown = path.clone();
    unknown["channels"] = json!(["a", "b", "e"]);
    assert_eq!(
        binding_problem(&with_path(unknown)),
        (
            "masks[0].shape.path".to_owned(),
            BindingProblem::UnknownChannel
        )
    );
    let mut of_scalars = path.clone();
    of_scalars["data"] = json!("loud");
    of_scalars["channels"] = json!(["rms", "rms2", "rms3"]);
    assert_eq!(
        binding_problem(&with_path(of_scalars)),
        (
            "masks[0].shape.path".to_owned(),
            BindingProblem::WrongKind(crate::DataKind::Scalars)
        )
    );
    let mut without_space = path.clone();
    without_space
        .as_object_mut()
        .expect("a path")
        .remove("space");
    assert_eq!(
        binding_problem(&with_path(without_space)),
        (
            "masks[0].shape.path".to_owned(),
            BindingProblem::SpaceRequired
        )
    );

    let mut in_a_shape = project.clone();
    in_a_shape["sources"][3]["generator"]["items"][0] = json!({ "type": "path", "path": path });
    assert!(
        matches!(
            model_error(&in_a_shape),
            ModelError::InvalidShape { ref at, problem: crate::ShapeProblem::PathDataOutsideMask, .. }
                if at == "items[0].path"
        ),
        "{}",
        model_error(&in_a_shape)
    );

    let mut on_a_node = project;
    on_a_node["timeline"]["tracks"][0]["clips"][0]
        .as_object_mut()
        .expect("a clip")
        .remove("masks");
    let mut through_node = path;
    through_node["via"] = json!({ "node": "media" });
    on_a_node["compositions"][0]["nodes"][3] = json!({ "id": "move", "op": {
        "type": "shape_mask", "input": "blur",
        "masks": [{ "shape": { "type": "path", "path": through_node } }] } });
    load(&on_a_node).expect("a shape mask node's path follows data through a media node");
}

fn group_chain_project(depth: usize, repeats: usize, clip_count: usize, bad_clip: bool) -> Value {
    let mut project = with_data(vec![scalars("level", &source("source-a"))]);
    let mut compositions = Vec::with_capacity(depth);
    for level in (0..depth).rev() {
        let id = format!("c{level}");
        if level + 1 == depth {
            compositions.push(json!({
                "id": id,
                "output": "move",
                "nodes": [
                    { "id": "clip", "op": { "type": "clip" } },
                    { "id": "move", "op": { "type": "transform", "input": "clip", "transform": {
                        "rotation_degrees": { "mode": "data", "data": "level", "channel": "rms",
                                              "via": { "node": "clip" } }
                    } } }
                ]
            }));
        } else {
            let target = format!("c{}", level + 1);
            let node_count = if level == 0 { repeats } else { 1 };
            let nodes: Vec<Value> = (0..node_count)
                .map(|index| {
                    json!({
                        "id": format!("g{index}"),
                        "op": { "type": "group", "composition": target }
                    })
                })
                .collect();
            compositions.push(json!({ "id": id, "output": "g0", "nodes": nodes }));
        }
    }
    project["compositions"] = Value::Array(compositions);
    let clips: Vec<Value> = (0..clip_count)
        .map(|index| {
            let start = i64::try_from(index).expect("index") * 4_000;
            let source_id = if bad_clip && index + 1 == clip_count {
                "other"
            } else {
                "source-a"
            };
            json!({
                "id": format!("clip-{index}"),
                "source_id": source_id,
                "timeline_range": { "start": start, "end": start + 4_000 },
                "source_range": { "start": 0, "end": 4_000 },
                "composition": { "id": "c0" }
            })
        })
        .collect();
    project["timeline"]["tracks"][0]["clips"] = Value::Array(clips);
    project
}

#[test]
fn shown_by_deduplicates_group_targets_and_scales_linearly() {
    let depth = 16;
    let clip_count = 64;
    for repeats in [10, 200] {
        let project =
            load(&group_chain_project(depth, repeats, clip_count, false)).expect("validates");
        let mut visits = 0_usize;
        let shown = crate::data_places::compute_shown_by(&project, || visits += 1);
        assert_eq!(visits, (depth - 1) + clip_count);
        let leaf = crate::CompositionId::new(format!("c{}", depth - 1)).expect("id");
        let shown_from = alpha2_media::SourceId::new("source-a".to_owned()).expect("id");
        assert!(shown[&leaf].other_than(&shown_from).is_none());
    }

    let (_, problem) = binding_problem(&group_chain_project(depth, 50, 8, true));
    assert_eq!(
        problem,
        BindingProblem::ClipShowsOtherSource(crate::ClipId::new("clip-7").expect("id"))
    );

    let build_fan = |children: usize| -> Project {
        let mut project = with_data(vec![scalars("level", &source("source-a"))]);
        let mut compositions = Vec::with_capacity(children + 1);
        let nodes: Vec<Value> = (0..children)
            .map(|index| {
                json!({
                    "id": format!("g{index}"),
                    "op": { "type": "group", "composition": format!("leaf-{index}") }
                })
            })
            .collect();
        compositions.push(json!({ "id": "root", "output": "g0", "nodes": nodes }));
        for index in 0..children {
            compositions.push(json!({
                "id": format!("leaf-{index}"),
                "output": "clip",
                "nodes": [{ "id": "clip", "op": { "type": "clip" } }]
            }));
        }
        project["compositions"] = Value::Array(compositions);
        project["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({ "id": "root" });
        load(&project).expect("validates")
    };

    for children in [20, 100] {
        let project = build_fan(children);
        let mut visits = 0_usize;
        let _ = crate::data_places::compute_shown_by(&project, || visits += 1);
        assert_eq!(visits, children + 1);
    }
}

fn clips_over_a_fan(clip_count: usize, children: usize) -> Value {
    let mut project = group_chain_project(2, 1, clip_count, false);
    let bound = project["compositions"][0].take();
    let groups = (0..children)
        .map(|index| {
            json!({ "id": format!("g{index}"),
                    "op": { "type": "group", "composition": format!("leaf-{index}") } })
        })
        .collect::<Vec<_>>();
    let mut compositions = vec![json!({ "id": "c0", "output": "g0", "nodes": groups })];
    for index in 0..children {
        let mut leaf = if index == 0 {
            bound.clone()
        } else {
            json!({ "output": "clip", "nodes": [{ "id": "clip", "op": { "type": "clip" } }] })
        };
        leaf["id"] = json!(format!("leaf-{index}"));
        compositions.push(leaf);
    }
    project["compositions"] = Value::Array(compositions);
    project
}

#[test]
fn shown_by_work_doubles_when_clips_and_compositions_both_double() {
    let visits = |size: usize| {
        let project = load(&clips_over_a_fan(size, size / 2)).expect("validates");
        let mut visits = 0_usize;
        let _ = crate::data_places::compute_shown_by(&project, || visits += 1);
        visits
    };
    assert_eq!(visits(100), 150);
    assert_eq!(visits(200), 300);
}

#[test]
fn the_clip_named_for_another_source_is_the_first_in_document_order() {
    let named = |shown: &[(&str, &str)]| {
        let mut project = group_chain_project(3, 1, shown.len(), false);
        let group = |id: &str, target: &str| json!({ "id": id, "op": { "type": "group", "composition": target } });
        let compositions = project["compositions"]
            .as_array_mut()
            .expect("compositions");
        compositions.push(json!({ "id": "short", "output": "a", "nodes": [group("a", "c2")] }));
        compositions.push(json!({ "id": "diamond", "output": "a",
                                  "nodes": [group("a", "short"), group("b", "c1")] }));
        let mut third = project["sources"][0].clone();
        third["id"] = json!("third");
        project["sources"]
            .as_array_mut()
            .expect("sources")
            .push(third);
        for (index, (source, composition)) in shown.iter().enumerate() {
            let clip = &mut project["timeline"]["tracks"][0]["clips"][index];
            clip["source_id"] = json!(source);
            clip["composition"]["id"] = json!(composition);
        }
        match binding_problem(&project).1 {
            BindingProblem::ClipShowsOtherSource(clip) => clip.to_string(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        named(&[
            ("source-a", "c2"),
            ("third", "c0"),
            ("other", "c2"),
            ("third", "short"),
        ]),
        "clip-1"
    );
    assert_eq!(
        named(&[
            ("source-a", "diamond"),
            ("source-a", "short"),
            ("other", "diamond"),
            ("third", "c2"),
        ]),
        "clip-2"
    );
    assert_eq!(
        named(&[("other", "c0"), ("source-a", "c2"), ("third", "c2")]),
        "clip-0"
    );
}
