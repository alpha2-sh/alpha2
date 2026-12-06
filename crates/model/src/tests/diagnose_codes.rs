//! The project document's code tables against the codes its diagnoses construct.

use std::collections::BTreeSet;

use alpha2_diagnose::codes::{SHAPE, SYNTAX, catalog};

use super::shared_corpora::expand_repeats;
use crate::MAX_PROJECT_JSON_BYTES;
use crate::diagnose::codes::{LINT, LINT_VARIANTS, LOAD, MODEL, MODEL_VARIANTS};
use crate::diagnose::{DiagnoseOptions, diagnose_project};

fn read(relative: &str) -> serde_json::Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    serde_json::from_str(&std::fs::read_to_string(path).expect(relative)).expect(relative)
}

fn corpus_texts() -> Vec<String> {
    let mut texts = Vec::new();
    let validation = expand_repeats(read("tests/cases/project-validation-corpus.json"));
    for case in validation.as_array().expect("cases") {
        texts.push(match case.get("json") {
            Some(json) => json.as_str().expect("json text").to_owned(),
            None => case["project"].to_string(),
        });
    }
    for case in read("tests/cases/lint-corpus.json")
        .as_array()
        .expect("cases")
    {
        texts.push(case["project"].to_string());
    }
    for case in read("tests/cases/diagnose-corpus.json")
        .as_array()
        .expect("cases")
    {
        if case["document"] == "project"
            && let Some(text) = case.get("text").and_then(serde_json::Value::as_str)
        {
            texts.push(text.to_owned());
        }
    }
    texts
}

fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for character in name.chars() {
        if character.is_ascii_uppercase() {
            if !out.is_empty() {
                out.push('_');
            }
            out.push(character.to_ascii_lowercase());
        } else {
            out.push(character);
        }
    }
    out
}

#[test]
fn a_variant_code_is_its_layer_and_the_variant_in_snake_case() {
    for (layer, variants) in [("model", MODEL_VARIANTS), ("lint", LINT_VARIANTS)] {
        for (variant, code) in variants {
            assert_eq!(code.name, format!("{layer}.{}", snake_case(variant)));
        }
    }
    assert_eq!(MODEL.len(), MODEL_VARIANTS.len());
    assert_eq!(LINT.len(), LINT_VARIANTS.len());
}

#[test]
fn every_load_code_is_emitted() {
    let options = DiagnoseOptions::default();
    let codes = |text: &str| -> Vec<String> {
        diagnose_project(text, &options)
            .diagnostics
            .into_iter()
            .map(|diagnostic| diagnostic.code)
            .collect()
    };
    let too_large = " ".repeat(MAX_PROJECT_JSON_BYTES + 1);
    let validation = expand_repeats(read("tests/cases/project-validation-corpus.json"));
    let parser_only = validation
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "generated-hex-color-invalid")
        .map(|case| case["project"].to_string())
        .expect("a case only the parser refuses");
    let emitted: BTreeSet<String> = [
        codes(&too_large),
        codes(r#"{"schema_version": 2}"#),
        codes(&parser_only),
    ]
    .into_iter()
    .flatten()
    .filter(|code| code.starts_with("load."))
    .collect();
    let listed: BTreeSet<String> = LOAD.iter().map(|code| code.name.to_owned()).collect();
    assert_eq!(emitted, listed);
}

#[test]
fn every_emitted_code_is_listed() {
    let listed: BTreeSet<&str> = catalog(&[SYNTAX, SHAPE, LOAD, MODEL, LINT])
        .expect("the project codes make a catalog")
        .into_iter()
        .map(|code| code.name)
        .collect();
    let options = DiagnoseOptions {
        limit: usize::MAX,
        ..DiagnoseOptions::default()
    };
    for text in corpus_texts() {
        for diagnostic in diagnose_project(&text, &options).diagnostics {
            assert!(
                listed.contains(diagnostic.code.as_str()),
                "{} is in no table",
                diagnostic.code
            );
        }
    }
}
