use crate::diagnose::{DiagnoseOptions, diagnose_project};
use crate::{LeftOut, Project, ProjectPart, ProjectParts};
use alpha2_diagnose::Diagnostic;
use serde_json::{Value, json};

fn linear(time: i64, value: &Value) -> Value {
    json!({"time": time, "value": value, "interpolation": {"type": "linear"}})
}

fn project() -> Value {
    let range = json!({"start": 0, "end": 120_000});
    json!({
        "schema_version": 1,
        "id": "p",
        "name": "P",
        "settings": {
            "width": 64,
            "height": 64,
            "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48_000,
            "background": {"red": 0.0, "green": 0.0, "blue": 1.0},
        },
        "sources": [
            {"id": "v", "kind": "video", "locator": "a.mp4"},
            {"id": "i", "kind": "image", "locator": "b.png"},
        ],
        "compositions": [{
            "id": "card",
            "nodes": [{"id": "box", "op": {"type": "generator", "generator": {
                "type": "layout",
                "root": {
                    "background": {
                        "mode": "constant",
                        "value": {"type": "solid", "color": "#102030"},
                    },
                    "fill": {"mode": "keyframes", "keyframes": [
                        linear(0, &json!("#ffffff")),
                        linear(60_000, &json!("#ff0000")),
                    ]},
                },
            }}}],
            "output": "box",
        }],
        "timeline": {"tracks": [
            {"id": "video", "name": "Video", "kind": "video", "clips": [{
                "id": "c",
                "source_id": "v",
                "timeline_range": range,
                "source_range": range,
                "visual": {"opacity": {"mode": "keyframes", "keyframes": [
                    linear(0, &json!(0.0)),
                    linear(60_000, &json!(1.0)),
                ]}},
            }]},
            {"id": "words", "name": "Words", "kind": "caption", "captions": {
                "style": {"fill": {"red": 1.0, "green": 0.5, "blue": 0.0, "alpha": 1.0}},
                "styles": {"Ann": {"fill": {"type": "solid", "color": "#00ff00"}}},
                "cues": [{"timeline_range": range, "text": "Hi", "speaker": "Ann"}],
            }},
        ]},
        "audio": {"buses": [{"id": "room", "effects": [{
            "type": "reverb",
            "room_size": 0.5,
            "damping": 0.5,
            "mix": {"mode": "constant", "value": 0.25},
        }]}]},
        "data": [{
            "id": "d",
            "anchor": {"type": "source", "source_id": "v"},
            "kind": "points",
            "interpolation": "hold",
            "channels": ["nose"],
            "times": [0],
            "values": [0.5, 0.5],
            "made_by": {
                "extractor": "com.example.x",
                "version": 1,
                "params": {"type": 0, "x": [1]},
            },
        }],
    })
}

const ROWS: [(&str, &str, &str); 7] = [
    (
        "/settings/frame_rate",
        "[30, 1]",
        "project.settings.frame_rate: Expected an object but found an array.",
    ),
    (
        "/settings/background",
        "[0, 0, 1]",
        "project.settings.background: ",
    ),
    (
        "/timeline/tracks/0/clips/0/timeline_range",
        "[0, 120000]",
        "project.timeline.tracks[0].clips[0].timeline_range: Expected an object but found an array.",
    ),
    (
        "/timeline/tracks/0/clips/0/visual/opacity/keyframes/1/interpolation/type",
        "0",
        "project.timeline.tracks[0].clips[0].visual.opacity.keyframes[1].interpolation.type: 0 is not",
    ),
    (
        "/sources/1/kind",
        r#"{"image": null}"#,
        "project.sources[1].kind: ",
    ),
    (
        "/compositions/0/nodes/0/op/generator/root/background",
        r##"["constant", "#102030"]"##,
        "project.compositions[0].nodes[0].op.generator.root.background: ",
    ),
    (
        "/compositions/0/nodes/0/op/generator/root/background/mode",
        "0",
        "project.compositions[0].nodes[0].op.generator.root.background.mode: 0 is not",
    ),
];

fn changed(pointer: &str, value: &str) -> Value {
    let mut document = project();
    *document.pointer_mut(pointer).expect(pointer) = serde_json::from_str(value).expect(value);
    document
}

fn tags_last(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(tags_last).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(fields) => {
            let (tags, others): (Vec<_>, Vec<_>) = fields
                .iter()
                .partition(|(key, _)| matches!(key.as_str(), "type" | "mode" | "kind"));
            let fields: Vec<String> = others
                .into_iter()
                .chain(tags)
                .map(|(key, field)| format!("{}:{}", Value::from(key.as_str()), tags_last(field)))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        other => other.to_string(),
    }
}

#[test]
fn a_document_in_a_form_its_schema_lacks_is_refused_where_the_report_says() {
    let accepted: Vec<&str> = ROWS
        .iter()
        .filter(|(pointer, value, _)| {
            Project::from_json(&changed(pointer, value).to_string()).is_ok()
        })
        .map(|(pointer, ..)| *pointer)
        .collect();
    assert!(accepted.is_empty(), "these load: {accepted:#?}");
    for (pointer, value, expected) in ROWS {
        let text = changed(pointer, value).to_string();
        let refusal = Project::from_json(&text).expect_err(pointer).to_string();
        assert!(refusal.contains(expected), "{pointer}: {refusal}");
        let report = diagnose_project(&text, &DiagnoseOptions::default());
        assert!(!report.valid, "{pointer}");
        let errors: Vec<String> = report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .map(|diagnostic| format!("{}: {}", diagnostic.path, diagnostic.message))
            .collect();
        assert_eq!(errors.len(), 1, "{pointer}: {errors:?}");
        assert!(refusal.ends_with(&errors[0]), "{refusal} is not {errors:?}");
    }
}

#[test]
fn a_document_in_the_forms_of_its_schema_loads_wherever_its_tags_stand() {
    let document = project();
    let loaded = Project::from_json(&document.to_string()).expect("the project loads");
    assert_eq!(
        Project::from_json(&tags_last(&document)).expect("tags last"),
        loaded
    );
}

#[test]
fn a_part_is_refused_at_its_place_in_the_project() {
    let (pointer, value, expected) = ROWS[2];
    let mut document = changed(pointer, value);
    let clip = document["timeline"]["tracks"][0]["clips"]
        .as_array_mut()
        .expect("clips")
        .remove(0)
        .to_string();
    let gap = LeftOut {
        place: "/timeline/tracks/0/clips".into(),
        index: 0,
        key: 1,
    };
    let sent = ProjectPart {
        key: 1,
        json: &clip,
        left_out: &[],
    };
    let refusal = ProjectParts::load(None, &document.to_string(), &[gap], &[sent])
        .expect_err("a list for a range")
        .to_string();
    assert!(refusal.contains(expected), "{refusal}");
}

fn places(value: &Value, pointer: &str, out: &mut Vec<String>) {
    out.push(pointer.to_owned());
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                places(item, &format!("{pointer}/{index}"), out);
            }
        }
        Value::Object(fields) => {
            for (key, field) in fields {
                places(field, &format!("{pointer}/{key}"), out);
            }
        }
        _ => {}
    }
}

#[test]
fn the_reader_and_the_report_agree_on_every_kind_at_every_place() {
    let mut all = Vec::new();
    places(&project(), "", &mut all);
    assert!(all.len() > 100, "{}", all.len());
    for pointer in &all {
        for value in ["null", "true", "0", "0.5", r#""x""#, "[]", "[0, 1]", "{}"] {
            let document = changed(pointer, value);
            for text in [document.to_string(), tags_last(&document)] {
                let loaded = Project::from_json(&text);
                let report = diagnose_project(&text, &DiagnoseOptions::default());
                let sound = !report.diagnostics.iter().any(Diagnostic::is_error);
                assert_eq!(
                    (loaded.is_ok(), loaded.is_ok()),
                    (report.valid, sound),
                    "{pointer} = {value}: {:?}, {:?}",
                    loaded.err().map(|error| error.to_string()),
                    report.diagnostics
                );
            }
        }
    }
}
