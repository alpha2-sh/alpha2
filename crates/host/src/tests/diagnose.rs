use std::time::Duration;

use super::requests::{SERVE_CHILD, ServeChild};
use super::*;

fn cases() -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases/diagnose-surface-cases.json");
    serde_json::from_slice(&std::fs::read(path).expect("the cases")).expect("json")
}

fn line(id: &str, fields: &Value) -> String {
    let mut line = json!({ "protocolVersion": 2, "requestId": id, "operation": "diagnose" });
    line.as_object_mut()
        .expect("an object")
        .extend(fields.as_object().expect("an object").clone());
    line.to_string()
}

fn answer(id: &str, fields: &Value) -> Result<Value, HostError> {
    let Ok(Request::Diagnose(request)) = parse_request(&line(id, fields)) else {
        panic!("{id}: a diagnose request");
    };
    crate::diagnose_request::answer(&request)
}

#[test]
fn each_surface_case_answers_the_engine_report() {
    for case in cases().as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let answered = answer(
            name,
            &json!({ "document": case["document"], "text": case["text"], "options": case["options"] }),
        )
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!(answered, case["report"], "{name}");
    }
}

#[test]
fn a_plugin_manifest_is_diagnosed() {
    let answered = answer(
        "manifest",
        &json!({ "document": "plugin_manifest", "text": "{\"abi\": " }),
    )
    .expect("an answer");
    assert_eq!(answered["document"], "plugin_manifest");
    assert_eq!(answered["valid"], false);
    assert_eq!(
        answered["diagnostics"][0]["severity"], "error",
        "{answered}"
    );
}

#[test]
fn options_that_do_not_parse_are_invalid_input() {
    for document in ["project", "spec", "template", "plugin_manifest"] {
        let error = answer(
            document,
            &json!({ "document": document, "text": "{}", "options": { "fixes": true } }),
        )
        .expect_err("refused");
        assert_eq!(error.code, "INVALID_INPUT", "{document}");
        assert!(error.message.contains("options"), "{document}: {error:?}");
    }
}

#[test]
fn fonts_are_taken_for_a_spec_only() {
    let error = parse_request(&line(
        "fonts",
        &json!({ "document": "project", "text": "{}", "fonts": ["a.ttf"] }),
    ))
    .err()
    .expect("refused");
    assert_eq!(error.code, "INVALID_REQUEST");
    let error = answer(
        "missing-font",
        &json!({ "document": "spec", "text": "{}", "fonts": ["/nonexistent/a.ttf"] }),
    )
    .expect_err("refused");
    assert_eq!(error.code, "INVALID_INPUT");
}

#[test]
fn a_served_diagnose_answers_without_a_device() {
    let case = &cases()[0];
    let mut serving = ServeChild::start(SERVE_CHILD, &[]);
    assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
    serving.write(&line(
        "diagnose",
        &json!({ "document": case["document"], "text": case["text"], "options": case["options"] }),
    ));
    let answer = serving.message(Duration::from_secs(30));
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["result"], case["report"]);
    assert_eq!(serving.finish(), Some(0));
}
