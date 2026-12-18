//! Plugin manifest diagnostics against the manifest parser's verdict.

use alpha2_diagnose::{Applicability, Options, Path, Report, read};
use alpha2_engine::extract::{
    MANIFEST_CODES, MAX_MANIFEST_BYTES, PluginManifest, diagnose_manifest,
};
use serde_json::Value;

fn repository_file(relative: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn check_one_judge(report: &Report, text: &str, label: &str) {
    let engine = PluginManifest::from_json(text).is_ok();
    let recovered = report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code.starts_with("syntax."));
    assert_eq!(
        report.valid,
        engine && !recovered,
        "{label}: verdict\n{report:#?}"
    );
    assert_eq!(
        report.has_errors(),
        !report.valid,
        "{label}\n{text}\n{report:#?}"
    );
    if let Some(tree) = read::json(text, &Path::root("plugin_manifest")).tree {
        for diagnostic in &report.diagnostics {
            assert!(
                tree.at(&diagnostic.path).is_some(),
                "{label}: {} names {}",
                diagnostic.code,
                diagnostic.path
            );
        }
    }
}

fn manifests() -> Vec<(String, String)> {
    let corpus: Vec<Value> =
        serde_json::from_str(&repository_file("tests/cases/plugin-manifest-corpus.json"))
            .expect("corpus");
    corpus
        .iter()
        .map(|case| {
            let text = match &case["manifest"] {
                Value::String(text) => text.clone(),
                other => serde_json::to_string_pretty(other).expect("manifest"),
            };
            (case["name"].as_str().expect("name").to_owned(), text)
        })
        .collect()
}

#[test]
fn one_judge_over_the_manifest_corpus_and_its_mutations() {
    for (name, text) in manifests() {
        let report = diagnose_manifest(&text, &Options::default());
        check_one_judge(&report, &text, &name);
        let mutated = [
            ("cut", text[..text.len() / 2].to_owned()),
            ("trailing comma", text.replacen('}', ",}", 1)),
            (
                "renamed field",
                text.replacen("\"artifacts\"", "\"artifact\"", 1),
            ),
            (
                "number for text",
                text.replacen("\"version\": \"", "\"version\": 1, \"x\": \"", 1),
            ),
        ];
        for (mutation, text) in mutated {
            let report = diagnose_manifest(&text, &Options::default());
            check_one_judge(&report, &text, &format!("{name}, {mutation}"));
        }
    }
}

#[test]
fn a_refusal_is_placed_at_the_value_it_names() {
    let refused: Vec<(String, String)> = manifests()
        .into_iter()
        .filter(|(_, text)| PluginManifest::from_json(text).is_err())
        .collect();
    let at_root = refused
        .iter()
        .filter(|(_, text)| {
            diagnose_manifest(text, &Options::default())
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.path.segments().is_empty())
        })
        .count();
    assert!(
        at_root * 10 <= refused.len(),
        "{at_root} of {}",
        refused.len()
    );
}

#[test]
fn an_oversized_manifest_is_refused_before_it_is_read() {
    let text = format!("{{\"id\": \"{}\"}}", "x".repeat(MAX_MANIFEST_BYTES));
    let report = diagnose_manifest(&text, &Options::default());
    assert!(!report.valid);
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].code, "manifest.too_large");
}

#[test]
fn another_abi_version_is_refused_alone() {
    let report = diagnose_manifest(
        r#"{"id": "a.b", "abi": "alpha2-plugin/2", "kind": 1}"#,
        &Options::default(),
    );
    assert!(!report.valid);
    let codes: Vec<(&str, String)> = report
        .diagnostics
        .iter()
        .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.path.to_string()))
        .collect();
    assert_eq!(
        codes,
        [("manifest.unsupported_abi", "plugin_manifest.abi".to_owned())]
    );
    let typo = diagnose_manifest(r#"{"abi": "alpha2-plugn/1"}"#, &Options::default());
    assert!(
        typo.diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code != "manifest.unsupported_abi")
    );
}

#[test]
fn every_manifest_code_is_emitted_and_every_emitted_code_is_listed() {
    use alpha2_diagnose::codes::{SHAPE, SYNTAX, catalog};
    let listed: std::collections::BTreeSet<&str> = catalog(&[SYNTAX, SHAPE, MANIFEST_CODES])
        .expect("the manifest codes make a catalog")
        .into_iter()
        .map(|code| code.name)
        .collect();
    let mut texts: Vec<String> = manifests().into_iter().map(|(_, text)| text).collect();
    texts.push(format!(
        "{{\"id\": \"{}\"}}",
        "x".repeat(MAX_MANIFEST_BYTES)
    ));
    let mut emitted = std::collections::BTreeSet::new();
    for text in &texts {
        for diagnostic in diagnose_manifest(text, &Options::default()).diagnostics {
            assert!(
                listed.contains(diagnostic.code.as_str()),
                "{} is in no table",
                diagnostic.code
            );
            emitted.insert(diagnostic.code);
        }
    }
    let unreached: Vec<&str> = MANIFEST_CODES
        .iter()
        .map(|code| code.name)
        .filter(|name| !emitted.contains(*name))
        .collect();
    assert!(unreached.is_empty(), "never emitted: {unreached:?}");
}

#[test]
fn the_manifest_cases_of_the_diagnose_corpus() {
    let corpus: Vec<Value> =
        serde_json::from_str(&repository_file("tests/cases/diagnose-corpus.json")).expect("corpus");
    let mut ran = 0;
    for case in corpus
        .iter()
        .filter(|case| case["document"] == "plugin_manifest")
    {
        ran += 1;
        let name = case["name"].as_str().expect("name");
        let text = case["text"].as_str().expect("text");
        let report = diagnose_manifest(text, &Options::default());
        check_one_judge(&report, text, name);
        assert_eq!(Some(report.valid), case["valid"].as_bool(), "{name}");
        if let Some(errors) = case["errors"].as_u64() {
            let found = report.diagnostics.iter().filter(|d| d.is_error()).count();
            assert_eq!(found as u64, errors, "{name}: {report:#?}");
        }
        for expected in case["expect"].as_array().expect("expect") {
            let found = report
                .diagnostics
                .iter()
                .find(|diagnostic| {
                    diagnostic.code == expected["code"]
                        && diagnostic.path.to_string() == expected["path"]
                })
                .unwrap_or_else(|| panic!("{name}: no {expected}\n{report:#?}"));
            if let Some(needle) = expected["help_has"].as_str() {
                assert!(
                    found.help.iter().any(|line| line.contains(needle)),
                    "{name}"
                );
            }
            if let Some(fix) = expected.get("fix") {
                let fix: Applicability = serde_json::from_value(fix.clone()).expect("fix");
                assert!(
                    found.fixes.iter().any(|each| each.applicability == fix),
                    "{name}"
                );
            }
        }
    }
    assert!(ran >= 2);
}

#[test]
fn a_manifest_under_the_byte_cap_is_judged_whatever_its_escaped_rewrite_takes() {
    let (_, text) = manifests()
        .into_iter()
        .find(|(name, _)| name == "complete")
        .expect("the complete manifest");
    let mut manifest: Value = serde_json::from_str(&text).expect("manifest");
    manifest["descriptor"]["params_schema"]["description"] =
        Value::String("\u{6587}".repeat(220_000));
    let text = manifest.to_string();
    assert!(text.len() > 600 * 1024 && text.len() < MAX_MANIFEST_BYTES);
    PluginManifest::from_json(&text).expect("the engine reads it");
    let report = diagnose_manifest(&text, &Options::default());
    assert!(report.valid, "{report:#?}");
    assert!(report.diagnostics.is_empty(), "{report:#?}");
}

fn corpus_manifest(name: &str) -> Value {
    let corpus: Vec<Value> =
        serde_json::from_str(&repository_file("tests/cases/plugin-manifest-corpus.json"))
            .expect("corpus");
    corpus
        .into_iter()
        .find(|case| case["name"] == name)
        .map(|case| case["manifest"].clone())
        .expect("a corpus case")
}

#[test]
fn a_refusal_is_placed_inside_the_element_it_refuses() {
    let mut named_like_an_output = corpus_manifest("when-without-lazy");
    named_like_an_output["resources"][0]["name"] = "objects".into();
    let mut second_output_bad = corpus_manifest("when-without-lazy");
    second_output_bad["resources"][0]["lazy"] = true.into();
    second_output_bad["descriptor"]["outputs"] = serde_json::json!([
        {"name": "pose", "kind": "points", "channels": ["x", "y"]},
        {"name": "text", "kind": "words", "channels": ["a"]},
    ]);
    let mut misplaced = Vec::new();
    for (manifest, inside) in [
        (named_like_an_output, "plugin_manifest.resources[0]"),
        (second_output_bad, "plugin_manifest.descriptor.outputs[1]"),
    ] {
        let text = serde_json::to_string_pretty(&manifest).expect("manifest");
        let refusal = PluginManifest::from_json(&text).expect_err("the parser refuses it");
        let placed = diagnose_manifest(&text, &Options::default())
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "manifest.refused")
            .map(|diagnostic| diagnostic.path.to_string())
            .collect::<Vec<_>>();
        if placed.len() != 1 || !placed[0].starts_with(inside) {
            misplaced.push(format!("{refusal}: {placed:?}, wanted inside {inside}"));
        }
    }
    assert!(misplaced.is_empty(), "{misplaced:#?}");
}

fn refused_at(manifest: &Value) -> Vec<String> {
    let text = serde_json::to_string_pretty(manifest).expect("manifest");
    assert!(PluginManifest::from_json(&text).is_err(), "{text}");
    let tree = read::json(&text, &Path::root("plugin_manifest"))
        .tree
        .expect("tree");
    diagnose_manifest(&text, &Options::default())
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "manifest.refused")
        .inspect(|diagnostic| assert!(tree.at(&diagnostic.path).is_some(), "{diagnostic:?}"))
        .map(|diagnostic| diagnostic.path.to_string())
        .collect()
}

#[test]
fn each_validator_places_its_refusal_at_the_value_it_refuses() {
    let mut cases = Vec::new();
    for (name, at) in [
        ("when-without-lazy", "plugin_manifest.resources[0].when"),
        ("id-differs-from-descriptor", "plugin_manifest.id"),
        ("version-not-semver", "plugin_manifest.version"),
        ("target-listed-twice", "plugin_manifest.artifacts[2].target"),
        ("short-hash", "plugin_manifest.artifacts[1].sha256"),
        ("absolute-path-artifact", "plugin_manifest.artifacts[0].url"),
        ("parent-escape-resource", "plugin_manifest.resources[0].url"),
        (
            "resource-name-repeated",
            "plugin_manifest.resources[1].name",
        ),
        ("file-url-resource", "plugin_manifest.resources[0].url"),
        (
            "wasm-type-on-native-target",
            "plugin_manifest.artifacts[1].type",
        ),
        (
            "descriptor-without-outputs",
            "plugin_manifest.descriptor.outputs",
        ),
        (
            "pinned-under-directory-slot",
            "plugin_manifest.resources[0].name",
        ),
        ("oversized-resources-total", "plugin_manifest.resources"),
        ("too-many-slots", "plugin_manifest.resources"),
        (
            "about-license-not-an-expression",
            "plugin_manifest.about.license",
        ),
        (
            "video-matte-output-zero-max-size",
            "plugin_manifest.descriptor.outputs[0].max_size",
        ),
        (
            "slot-name-starts-with-dot",
            "plugin_manifest.resources[0].name",
        ),
        (
            "when-unknown-param-key",
            "plugin_manifest.resources[0].when",
        ),
        ("about-homepage-not-https", "plugin_manifest.about.homepage"),
        (
            "processor-with-data-output",
            "plugin_manifest.descriptor.outputs[0].kind",
        ),
        (
            "audio-output-bad-sample-rate",
            "plugin_manifest.descriptor.outputs[0].sample_rate",
        ),
    ] {
        cases.push((name.to_owned(), corpus_manifest(name), at));
    }
    let mut without_channels = corpus_manifest("complete");
    without_channels["descriptor"]["outputs"] =
        serde_json::json!([{"name": "pose", "kind": "points"}]);
    cases.push((
        "points without channels".to_owned(),
        without_channels,
        "plugin_manifest.descriptor.outputs[0]",
    ));
    let mut misplaced = Vec::new();
    for (name, manifest, at) in cases {
        let placed = refused_at(&manifest);
        if placed.len() != 1 || !placed[0].starts_with(at) {
            misplaced.push(format!("{name}: {placed:?}, wanted {at}"));
        }
    }
    assert!(misplaced.is_empty(), "{misplaced:#?}");
}

#[test]
fn every_valid_corpus_manifest_is_refused_nowhere() {
    let corpus: Vec<Value> =
        serde_json::from_str(&repository_file("tests/cases/plugin-manifest-corpus.json"))
            .expect("corpus");
    for case in corpus.iter().filter(|case| case["valid"] == true) {
        let text = serde_json::to_string_pretty(&case["manifest"]).expect("manifest");
        let report = diagnose_manifest(&text, &Options::default());
        assert!(
            report
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.code != "manifest.refused"),
            "{}: {report:#?}",
            case["name"]
        );
    }
}
