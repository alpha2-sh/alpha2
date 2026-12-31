//! `ALPHA2_UPDATE_GOLDENS=1` rewrites the expected answers.

use alpha2_model::ValidProject;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{apply_json, baked_values_json};

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases/surface-conformance.json")
}

fn answer(projects: &Value, case: &Value) -> Value {
    let project = &projects[case["project"].as_str().expect("project")];
    match apply_json(&project.to_string(), &case["request"].to_string()) {
        Ok(edited) => json!({
            "project_sha256": hex(&Sha256::digest(edited.project.as_bytes())),
            "report": serde_json::from_str::<Value>(&edited.report).expect("report"),
        }),
        Err(failure) => json!({ "code": failure.code, "refusal": failure.refusal }),
    }
}

#[test]
fn every_edit_case_answers_as_pinned() {
    let mut table: Value =
        serde_json::from_slice(&std::fs::read(path()).expect("the table")).expect("json");
    let projects = table["projects"].clone();
    let update =
        std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1"));
    let mut stale = Vec::new();
    for case in table["edit"].as_array_mut().expect("edit cases") {
        let found = answer(&projects, case);
        if case["expected"] != found {
            stale.push(case["name"].as_str().unwrap_or_default().to_owned());
            case["expected"] = found;
        }
    }
    if update {
        let mut text = serde_json::to_string_pretty(&table).expect("json");
        text.push('\n');
        std::fs::write(path(), text).expect("write the table");
        return;
    }
    assert!(
        stale.is_empty(),
        "stale edit cases {stale:?}; rerun with ALPHA2_UPDATE_GOLDENS=1"
    );
}

#[test]
fn the_edit_cases_cover_every_refusal() {
    let table: Value =
        serde_json::from_slice(&std::fs::read(path()).expect("the table")).expect("json");
    let cases = table["edit"].as_array().expect("edit cases");
    let refusals = cases
        .iter()
        .filter_map(|case| case["expected"]["refusal"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(refusals.len(), 13, "{refusals:?}");
    for case in cases {
        let name = case["name"].as_str().expect("name");
        assert_eq!(
            name.starts_with("refuse-"),
            case["expected"]["refusal"].is_string(),
            "{name}"
        );
    }
}

fn at_property(document: &Value, target: &Value) -> Value {
    let named = |list: &Value, id: &Value| {
        list.as_array()
            .and_then(|entries| entries.iter().find(|entry| &entry["id"] == id))
            .cloned()
            .expect("the entry")
    };
    let tracks = &document["timeline"]["tracks"];
    let owner = if let Some(clip) = target.get("clip") {
        tracks
            .as_array()
            .expect("tracks")
            .iter()
            .flat_map(|track| track["clips"].as_array().into_iter().flatten())
            .find(|entry| &entry["id"] == clip)
            .cloned()
            .expect("the clip")
    } else if let Some(composition) = target.get("composition") {
        let nodes = named(&document["compositions"], composition)["nodes"].clone();
        named(&nodes, &target["node"])["op"].clone()
    } else if let Some(track) = target.get("track") {
        named(tracks, track)
    } else if let Some(transition) = target.get("transition") {
        let of = named(tracks, &transition["track"]);
        of["transitions"]
            .as_array()
            .expect("transitions")
            .iter()
            .find(|entry| {
                entry["from_clip"] == transition["from"] && entry["to_clip"] == transition["to"]
            })
            .cloned()
            .expect("the transition")
    } else if let Some(bus) = target.get("bus") {
        named(&document["audio"]["buses"], bus)
    } else {
        document.clone()
    };
    let property = target["property"].as_str().expect("a property");
    if property == "captions" {
        return owner["captions"]["cues"].clone();
    }
    let pointer = property
        .replace('[', "/")
        .replace(']', "")
        .replace('.', "/");
    owner
        .pointer(&format!("/{pointer}"))
        .cloned()
        .unwrap_or_else(|| panic!("no {pointer} in {owner}"))
}

#[test]
fn baked_values_are_what_the_baked_project_holds() {
    let table: Value =
        serde_json::from_slice(&std::fs::read(path()).expect("the table")).expect("json");
    let mut answered = 0;
    for case in table["edit"].as_array().expect("edit cases") {
        let (request, name) = (&case["request"], &case["name"]);
        if request["op"] != "bake" {
            continue;
        }
        let document = table["projects"][case["project"].as_str().expect("project")].to_string();
        let project = ValidProject::from_json(&document).expect("a project");
        let targets = &request["targets"];
        let whole = apply_json(&document, &request.to_string());
        let values = baked_values_json(&project, &targets.to_string());
        match (whole, values) {
            (Ok(whole), Ok(values)) => {
                let edited: Value = serde_json::from_str(&whole.project).expect("a project");
                let held = targets
                    .as_array()
                    .expect("targets")
                    .iter()
                    .map(|target| at_property(&edited, target))
                    .collect::<Vec<_>>();
                let values: Vec<Value> = serde_json::from_str(&values).expect("values");
                assert_eq!(values, held, "{name}");
                answered += held.len();
            }
            (whole, values) => {
                assert_eq!(whole.expect_err("refused"), values.expect_err("refused"));
            }
        }
    }
    assert!(answered > 10, "{answered} values");
}
