use super::{compile_json, facts};
use crate::diagnose_json;
use serde_json::{Value, json};

fn spec() -> Value {
    json!({"canvas": "1080p", "duration": 3, "body": {"type": "stack", "children": [
        {"type": "shape", "fill": "#102030", "shapes": [{"shape": "ellipse"}]},
        {"type": "media", "path": "wide.mp4"},
        {"type": "captions",
            "cues": [{"start": 0, "end": 2, "text": "Hi", "speaker": "Ann"}],
            "speakers": {"Ann": {"color": "#ff0000"}}},
        {"type": "layout", "root": {"gap": {"mode": "constant", "value": "8px"}}},
        {"type": "comparison_grid", "items": [{"path": "grid1.mp4"}, {"path": "grid2.mp4"}]},
    ]}})
}

const ROWS: [(&str, &str, &str, &str); 6] = [
    (
        "/body/children/0/shapes/0",
        r#"["ellipse"]"#,
        "spec.body.children[0].shapes[0]",
        "Expected an object but found an array.",
    ),
    (
        "/body/children/2/speakers/Ann",
        r##"["#ff0000"]"##,
        "spec.body.children[2].speakers.Ann",
        "Expected an object but found an array.",
    ),
    (
        "/body/children/2/speakers/Ann",
        "[]",
        "spec.body.children[2].speakers.Ann",
        "Expected an object but found an array.",
    ),
    (
        "/body/children/2/cues/0",
        r#"[0, 2, "Hi"]"#,
        "spec.body.children[2].cues[0]",
        "Expected an object but found an array.",
    ),
    (
        "/body/children/3/root/gap",
        r#"["constant", "8px"]"#,
        "spec.body.children[3].root.gap",
        "",
    ),
    (
        "/body/children/4/items/0/label",
        "null",
        "spec.body.children[4].items[0].label",
        "Expected",
    ),
];

fn changed(pointer: &str, value: &str) -> String {
    let mut spec = spec();
    let (parent, key) = pointer.rsplit_once('/').expect("a pointer");
    let value: Value = serde_json::from_str(value).expect("JSON");
    match spec.pointer_mut(parent).expect(parent) {
        Value::Array(items) => items[key.parse::<usize>().expect("an index")] = value,
        Value::Object(fields) => drop(fields.insert(key.to_owned(), value)),
        other => panic!("{pointer} is in {other}"),
    }
    spec.to_string()
}

#[test]
fn a_spec_in_a_form_its_schema_lacks_is_refused_at_its_place() {
    let facts = facts();
    compile_json(&spec().to_string(), &facts.to_string(), &[]).expect("the spec compiles");
    let compiled: Vec<&str> = ROWS
        .iter()
        .filter(|(pointer, value, ..)| {
            compile_json(&changed(pointer, value), &facts.to_string(), &[]).is_ok()
        })
        .map(|(_, value, ..)| *value)
        .collect();
    assert!(compiled.is_empty(), "these compile: {compiled:?}");
    for (pointer, value, path, message) in ROWS {
        let text = changed(pointer, value);
        let refusal = compile_json(&text, &facts.to_string(), &[]).expect_err(pointer);
        assert_eq!(refusal.path, path, "{refusal}");
        assert!(refusal.message.starts_with(message), "{refusal}");
        let report = diagnose_json("spec", &text, &json!({"facts": facts}).to_string());
        let report: Value = serde_json::from_str(&report.expect("a report")).expect("JSON");
        assert_eq!(report["valid"], false, "{pointer}: {report}");
    }
}

#[test]
fn a_template_that_binds_to_a_form_the_schema_lacks_is_refused() {
    for (kind, body, at) in [
        ("video", "body", "template.body"),
        ("node", "node", "template.node"),
    ] {
        let template = |shape: Value| {
            let mut template = json!({
                "template": {"id": "acme/card", "version": 1, "kind": kind},
                "params": [],
            });
            template[body] = json!({"type": "shape", "shapes": [shape]});
            template.to_string()
        };
        let report = |shape: Value| -> Value {
            let report = diagnose_json("template", &template(shape), "").expect("a report");
            serde_json::from_str(&report).expect("JSON")
        };
        let fitting = report(json!({"shape": "ellipse"}));
        assert_eq!(fitting["valid"], true, "{kind}: {fitting}");
        let listed = report(json!(["ellipse"]));
        assert_eq!(listed["valid"], false, "{kind}: {listed}");
        assert_eq!(
            listed["diagnostics"][0]["path"],
            format!("{at}.shapes[0]"),
            "{kind}: {listed}"
        );
    }
}
