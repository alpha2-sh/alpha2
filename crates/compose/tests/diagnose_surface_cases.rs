//! The reports every surface must answer for `tests/cases/diagnose-surface-cases.json`.
//! `ALPHA2_UPDATE_GOLDENS=1` rewrites them.

use serde_json::Value;

const CASES: &str = "tests/cases/diagnose-surface-cases.json";

fn repository() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn answer(case: &Value) -> Value {
    let text = case["text"].as_str().expect("text");
    let options = case["options"].to_string();
    let report = match case["document"].as_str().expect("document") {
        "project" => serde_json::to_string(&alpha2_model::diagnose_project(
            text,
            &serde_json::from_str(&options).expect("project options"),
        ))
        .expect("a report serializes"),
        document => alpha2_compose::diagnose_json(document, text, &options).expect("a report"),
    };
    serde_json::from_str(&report).expect("report JSON")
}

#[test]
fn every_surface_case_has_the_engine_s_report() {
    let path = repository().join(CASES);
    let mut cases: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&path).expect(CASES)).expect("cases");
    let mut stale = Vec::new();
    for case in &mut cases {
        let report = answer(case);
        if case["report"] != report {
            stale.push(case["name"].as_str().expect("name").to_owned());
            case["report"] = report;
        }
    }
    let documents: Vec<&str> = cases
        .iter()
        .filter_map(|case| case["document"].as_str())
        .collect();
    assert!(documents.contains(&"project") && documents.contains(&"spec"));
    if std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        let mut text = serde_json::to_string_pretty(&cases).expect("cases serialize");
        text.push('\n');
        std::fs::write(&path, text).expect(CASES);
        return;
    }
    assert!(
        stale.is_empty(),
        "stale surface cases {stale:?}; rerun with ALPHA2_UPDATE_GOLDENS=1"
    );
}
