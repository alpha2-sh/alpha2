//! Compose spec and template diagnostics against the engine's own verdict, and the diagnose
//! corpus's compose cases.

use alpha2_compose::diagnose::{SpecOptions, TemplateOptions, diagnose_spec, diagnose_template};
use alpha2_diagnose::{Applicability, Path, Report, read};
use serde_json::{Value, json};

fn repository_file(relative: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn golden() -> Value {
    serde_json::from_str(&repository_file(
        "crates/compose/tests/old-specs.golden.json",
    ))
    .expect("golden JSON")
}

fn spec_options(options: &Value) -> SpecOptions {
    serde_json::from_value(options.clone()).expect("spec options")
}

fn engine_accepts_spec(text: &str, options: &Value) -> bool {
    let bind_options =
        json!({"theme": options.get("theme"), "templates": options.get("templates")});
    let Ok(bound) = alpha2_compose::bind_json(text, "null", &bind_options.to_string()) else {
        return false;
    };
    match options.get("facts") {
        Some(facts) => alpha2_compose::compile_json(&bound, &facts.to_string(), &[]).is_ok(),
        None => match alpha2_compose::requirements_json(&bound) {
            Err(_) => false,
            Ok(needed) => {
                let needed: Value = serde_json::from_str(&needed).expect("requirements");
                let names_files = needed["media"]
                    .as_array()
                    .is_some_and(|list| !list.is_empty())
                    || needed["texts"]
                        .as_array()
                        .is_some_and(|list| !list.is_empty());
                names_files || alpha2_compose::compile_json(&bound, "{}", &[]).is_ok()
            }
        },
    }
}

fn engine_accepts_template(text: &str, options: &Value) -> bool {
    let data = options
        .get("data")
        .map_or_else(String::new, Value::to_string);
    alpha2_compose::lint_json(text, &data, "{}").is_ok_and(|issues| {
        let issues: Vec<Value> = serde_json::from_str(&issues).expect("issues");
        !issues.iter().any(|issue| issue["severity"] == "error")
    })
}

fn check_one_judge(report: &Report, text: &str, engine: bool, label: &str) {
    let recovered = report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code.starts_with("syntax."));
    let tree = read::json(text, &Path::root(&report.document)).tree;
    assert_eq!(
        report.valid,
        engine && !recovered,
        "{label}: verdict\n{text}\n{report:#?}"
    );
    if report.valid {
        assert!(
            !report.has_errors(),
            "{label}: error on an accepted document\n{report:#?}"
        );
    } else {
        assert!(
            report.has_errors(),
            "{label}: refused without an error\n{text}\n{report:#?}"
        );
    }
    let Some(tree) = tree else {
        return;
    };
    for diagnostic in report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
    {
        if diagnostic.path.root_name() != report.document {
            continue;
        }
        assert!(
            tree.at(&diagnostic.path).is_some(),
            "{label}: {} names {} which the document does not hold",
            diagnostic.code,
            diagnostic.path
        );
    }
}

fn mutations(spec: &Value) -> Vec<(String, String)> {
    let pretty = serde_json::to_string_pretty(spec).expect("spec");
    let mut out = vec![
        ("cut".to_owned(), pretty[..pretty.len() / 2].to_owned()),
        ("trailing comma".to_owned(), pretty.replacen('}', ",}", 1)),
    ];
    let mut renamed = spec.clone();
    if let Some(body) = renamed["body"].as_object_mut()
        && let Some(key) = body.keys().find(|key| *key != "type").cloned()
    {
        let value = body.remove(&key).expect("present");
        body.insert(format!("{key}x"), value);
        out.push(("renamed field".to_owned(), renamed.to_string()));
    }
    let mut retyped = spec.clone();
    retyped["body"]["type"] = json!("stak");
    out.push(("unknown type".to_owned(), retyped.to_string()));
    let mut wrong = spec.clone();
    if let Some(body) = wrong["body"].as_object_mut()
        && let Some((key, _)) = body.iter().find(|(_, value)| value.is_number())
    {
        let key = key.clone();
        body.insert(key, json!("six"));
        out.push(("text for a number".to_owned(), wrong.to_string()));
    }
    let mut untyped = spec.clone();
    if let Some(body) = untyped["body"].as_object_mut() {
        body.remove("type");
    }
    out.push(("no type".to_owned(), untyped.to_string()));
    out
}

#[test]
fn one_judge_over_the_golden_specs_and_their_mutations() {
    let golden = golden();
    let options = json!({"facts": golden["facts"]});
    let parsed = spec_options(&options);
    let mut refused = 0;
    for (index, case) in golden["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .enumerate()
    {
        let text = serde_json::to_string_pretty(&case["spec"]).expect("spec");
        let report = diagnose_spec(&text, &parsed);
        assert!(
            report.valid && report.diagnostics.is_empty(),
            "case {index}: {report:#?}"
        );
        for (mutation, text) in mutations(&case["spec"]) {
            let engine = engine_accepts_spec(&text, &options);
            refused += usize::from(!engine);
            let report = diagnose_spec(&text, &parsed);
            check_one_judge(&report, &text, engine, &format!("case {index}, {mutation}"));
        }
    }
    assert!(refused > 100, "{refused}");
}

#[test]
fn the_built_in_templates_have_no_error() {
    let templates: Vec<Value> =
        serde_json::from_str(&alpha2_compose::templates_json()).expect("templates");
    for template in &templates {
        let text = serde_json::to_string_pretty(template).expect("template");
        let report = diagnose_template(&text, &TemplateOptions::default());
        assert!(report.valid && !report.has_errors(), "{report:#?}");
        check_one_judge(&report, &text, true, "built-in template");
    }
}

#[derive(serde::Deserialize)]
struct Case {
    name: String,
    document: String,
    text: String,
    #[serde(default)]
    options: Value,
    valid: bool,
    #[serde(default)]
    errors: Option<usize>,
    expect: Vec<Expected>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    code: String,
    path: String,
    #[serde(default)]
    help_has: Option<String>,
    #[serde(default)]
    fix: Option<Applicability>,
}

#[test]
fn the_compose_cases_of_the_diagnose_corpus() {
    let corpus: Vec<Value> =
        serde_json::from_str(&repository_file("tests/cases/diagnose-corpus.json")).expect("corpus");
    let cases: Vec<Case> = corpus
        .into_iter()
        .filter(|case| matches!(case["document"].as_str(), Some("spec" | "template")))
        .map(|case| serde_json::from_value(case).expect("a compose case"))
        .collect();
    assert!(cases.len() >= 10);
    for case in cases {
        let text = &case.text;
        let options = if case.options.is_null() {
            json!({})
        } else {
            case.options.clone()
        };
        let (report, engine) = match case.document.as_str() {
            "spec" => (
                diagnose_spec(text, &spec_options(&options)),
                engine_accepts_spec(text, &options),
            ),
            _ => (
                diagnose_template(
                    text,
                    &serde_json::from_value(options.clone()).expect("template options"),
                ),
                engine_accepts_template(text, &options),
            ),
        };
        let name = &case.name;
        assert_eq!(report.valid, case.valid, "{name}: {report:#?}");
        check_one_judge(&report, text, engine, name);
        if case.expect.is_empty() {
            assert!(report.diagnostics.is_empty(), "{name}: {report:#?}");
        }
        if let Some(errors) = case.errors {
            let found = report
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.is_error())
                .count();
            assert_eq!(found, errors, "{name}: {report:#?}");
        }
        for expected in &case.expect {
            let found = report
                .diagnostics
                .iter()
                .find(|diagnostic| {
                    diagnostic.code == expected.code && diagnostic.path.to_string() == expected.path
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{name}: no {} at {}\n{}",
                        expected.code,
                        expected.path,
                        alpha2_diagnose::render::text(&report)
                    )
                });
            if let Some(needle) = &expected.help_has {
                assert!(
                    found.help.iter().any(|line| line.contains(needle.as_str())),
                    "{name}: help lacks {needle}: {:?}",
                    found.help
                );
            }
            if let Some(applicability) = expected.fix {
                assert!(
                    found
                        .fixes
                        .iter()
                        .any(|fix| fix.applicability == applicability),
                    "{name}: no {applicability:?} fix: {:?}",
                    found.fixes
                );
            }
        }
    }
}

#[test]
fn a_certain_fix_gives_back_the_spec() {
    let original = json!({"body": {"type": "text", "text": "Hi", "duration": 2}});
    for text in [
        "{\"body\": {\"type\": \"text\", \"text\": \"Hi\", \"duration\": 2,}}".to_owned(),
        format!("```json\n{original}\n```"),
        "{\"body\": {\"type\": \"text\", \"text\": \"Hi\", \"duration\": 2}} trailing words"
            .to_owned(),
    ] {
        let options = SpecOptions {
            base: alpha2_diagnose::Options {
                fix: true,
                ..alpha2_diagnose::Options::default()
            },
            ..SpecOptions::default()
        };
        let report = diagnose_spec(&text, &options);
        let fixed: Value =
            serde_json::from_str(report.fixed.as_deref().expect("fixed")).expect("fixed JSON");
        assert_eq!(fixed, original, "{text}");
        assert!(report.valid, "{report:#?}");
    }
}

#[test]
fn options_refuse_an_unknown_field() {
    assert!(serde_json::from_value::<SpecOptions>(json!({"fixes": true})).is_err());
    assert!(serde_json::from_value::<SpecOptions>(json!({"fix": true, "facts": {}})).is_ok());
    assert!(serde_json::from_value::<TemplateOptions>(json!({"theme": "x"})).is_err());
    let answer = alpha2_compose::diagnose_json("spec", "{\"body\": 1}", "").expect("answer");
    let report: Value = serde_json::from_str(&answer).expect("report");
    assert_eq!(report["document"], "spec");
    assert_eq!(report["valid"], false);
    assert!(alpha2_compose::diagnose_json("project", "{}", "").is_err());
}

#[test]
fn a_shared_definition_names_the_project_reference() {
    let report = diagnose_spec(
        r#"{"body": {"type": "color", "color": {"red": 1, "green": 0, "blu": 0}, "duration": 1}}"#,
        &SpecOptions::default(),
    );
    let diagnostic = report
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.reference.is_some())
        .unwrap_or_else(|| panic!("{report:#?}"));
    let reference = diagnostic.reference.as_ref().expect("reference");
    assert_eq!(
        (reference.topic.as_str(), reference.definition.as_str()),
        ("project", "Rgba"),
        "{report:#?}"
    );
}
