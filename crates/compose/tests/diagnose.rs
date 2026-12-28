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

fn compose_cases() -> Vec<(String, String, Value)> {
    let corpus: Vec<Value> =
        serde_json::from_str(&repository_file("tests/cases/diagnose-corpus.json")).expect("corpus");
    corpus
        .into_iter()
        .filter(|case| matches!(case["document"].as_str(), Some("spec" | "template")))
        .map(|case| {
            let options = if case["options"].is_null() {
                json!({})
            } else {
                case["options"].clone()
            };
            (
                case["document"].as_str().expect("document").to_owned(),
                case["text"].as_str().expect("text").to_owned(),
                options,
            )
        })
        .collect()
}

fn emitted_codes() -> std::collections::BTreeSet<String> {
    let mut reports = Vec::new();
    let golden = golden();
    let parsed = spec_options(&json!({"facts": golden["facts"]}));
    for case in golden["cases"].as_array().expect("cases") {
        reports.push(diagnose_spec(&case["spec"].to_string(), &parsed));
        for (_, text) in mutations(&case["spec"]) {
            reports.push(diagnose_spec(&text, &parsed));
        }
    }
    let templates: Vec<Value> =
        serde_json::from_str(&alpha2_compose::templates_json()).expect("templates");
    for template in &templates {
        reports.push(diagnose_template(
            &template.to_string(),
            &TemplateOptions::default(),
        ));
    }
    for (document, text, options) in compose_cases() {
        reports.push(if document == "spec" {
            diagnose_spec(&text, &spec_options(&options))
        } else {
            diagnose_template(
                &text,
                &serde_json::from_value(options).expect("template options"),
            )
        });
    }
    reports
        .into_iter()
        .flat_map(|report| report.diagnostics)
        .map(|diagnostic| diagnostic.code)
        .collect()
}

#[test]
fn every_compose_code_is_emitted_and_every_emitted_code_is_listed() {
    use alpha2_diagnose::codes::{SHAPE, SYNTAX, catalog};
    let emitted = emitted_codes();
    let listed: std::collections::BTreeSet<&str> =
        catalog(&[SYNTAX, SHAPE, alpha2_compose::diagnose::CODES])
            .expect("the compose codes make a catalog")
            .into_iter()
            .map(|code| code.name)
            .collect();
    for code in &emitted {
        assert!(listed.contains(code.as_str()), "{code} is in no table");
    }
    let unreached: Vec<&str> = alpha2_compose::diagnose::CODES
        .iter()
        .map(|code| code.name)
        .filter(|name| !emitted.contains(*name))
        .collect();
    assert!(unreached.is_empty(), "never emitted: {unreached:?}");
}

#[test]
fn every_reference_names_a_definition_of_the_reference_set() {
    let index: Value =
        serde_json::from_str(&repository_file("schema/reference/index.json")).expect("index");
    let mut known = std::collections::BTreeSet::new();
    for topic in index["topics"].as_array().expect("topics") {
        for group in topic["groups"].as_array().expect("groups") {
            for definition in group["definitions"].as_array().expect("definitions") {
                let names = std::iter::once(&definition["name"])
                    .chain(definition["also"].as_array().into_iter().flatten());
                for name in names {
                    known.insert((
                        topic["topic"].as_str().expect("topic").to_owned(),
                        name.as_str().expect("name").to_owned(),
                    ));
                }
            }
        }
    }
    let corpus: Vec<Value> =
        serde_json::from_str(&repository_file("tests/cases/diagnose-corpus.json")).expect("corpus");
    let options = alpha2_model::diagnose::DiagnoseOptions {
        limit: usize::MAX,
        ..Default::default()
    };
    let mut reports: Vec<Report> = corpus
        .iter()
        .filter(|case| case["document"] == "project")
        .filter_map(|case| case["text"].as_str())
        .map(|text| alpha2_model::diagnose_project(text, &options))
        .collect();
    for (document, text, options) in compose_cases() {
        reports.push(if document == "spec" {
            diagnose_spec(&text, &spec_options(&options))
        } else {
            diagnose_template(
                &text,
                &serde_json::from_value(options).expect("template options"),
            )
        });
    }
    let golden = golden();
    let parsed = spec_options(&json!({"facts": golden["facts"]}));
    for case in golden["cases"].as_array().expect("cases") {
        for (_, text) in mutations(&case["spec"]) {
            reports.push(diagnose_spec(&text, &parsed));
        }
    }
    let mut checked = 0;
    for report in &reports {
        for diagnostic in &report.diagnostics {
            assert!(
                known.contains(&("diagnostics".to_owned(), diagnostic.code.clone())),
                "{} is not in the reference set",
                diagnostic.code
            );
            if let Some(reference) = &diagnostic.reference {
                checked += 1;
                assert!(
                    known.contains(&(reference.topic.clone(), reference.definition.clone())),
                    "{}: {}/{} is not in the reference set",
                    diagnostic.code,
                    reference.topic,
                    reference.definition
                );
            }
        }
    }
    assert!(checked > 0);
}

#[test]
fn a_misspelled_mask_outline_key_is_refused_by_the_schemas_the_walker_and_the_compiler() {
    let text = json!({"duration": 2, "body": {
        "type": "mask",
        "shapes": [{"shape": "rect", "feathr": 0.1}],
        "content": {"type": "color", "color": "#ff0000"},
    }})
    .to_string();
    let refused = alpha2_compose::compile_json(&text, "{}", &[]).expect_err("the compiler");
    assert!(refused.to_string().contains("feathr"), "{refused}");
    let closed = |schema: &Value| {
        schema["additionalProperties"] == json!(false)
            || schema["unevaluatedProperties"] == json!(false)
    };
    let open = [
        "schema/compose.v1.schema.json",
        "schema/compose-core.v1.schema.json",
    ]
    .into_iter()
    .filter(|file| {
        let schema: Value = serde_json::from_str(&repository_file(file)).expect("schema JSON");
        let mask = &schema["$defs"]["MaskShape"];
        let branches = mask["oneOf"].as_array().cloned().unwrap_or_default();
        let branches_closed = !branches.is_empty() && branches.iter().all(closed);
        !closed(mask) && !branches_closed
    })
    .collect::<Vec<_>>();
    let report = diagnose_spec(&text, &SpecOptions::default());
    let found = report
        .diagnostics
        .iter()
        .map(|diagnostic| (diagnostic.code.clone(), diagnostic.path.to_string()))
        .collect::<Vec<_>>();
    let flagged = found.contains(&(
        "shape.unknown_field".to_owned(),
        "spec.body.shapes[0].feathr".to_owned(),
    ));
    assert!(
        open.is_empty() && flagged,
        "open in {open:?}; walker findings {found:?}"
    );
}

#[test]
fn a_built_in_effect_use_reports_its_parameter_mistakes() {
    for (effects, code, at) in [
        (
            json!([{"effect": "gaussian-blur", "radiuss": 0.1}]),
            "shape.unknown_field",
            "spec.body.effects[0].radiuss",
        ),
        (
            json!([{"effect": "gaussian-blur", "radius": "x"}]),
            "shape.wrong_type",
            "spec.body.effects[0].radius",
        ),
    ] {
        let text =
            json!({"body": {"type": "adjustment", "duration": 2, "effects": effects}}).to_string();
        let report = diagnose_spec(&text, &SpecOptions::default());
        let found = report
            .diagnostics
            .iter()
            .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.path.to_string()))
            .collect::<Vec<_>>();
        assert!(found.contains(&(code, at.to_owned())), "{found:?}");
    }
}

#[test]
fn a_node_missing_a_required_field_is_reported_by_the_walker() {
    for (node, at) in [
        (json!({"type": "media", "duration": 2}), "spec.body"),
        (json!({"type": "sequence", "duration": 5}), "spec.body"),
    ] {
        let text = json!({"body": node}).to_string();
        let report = diagnose_spec(&text, &SpecOptions::default());
        let found = report
            .diagnostics
            .iter()
            .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.path.to_string()))
            .collect::<Vec<_>>();
        assert!(
            found.contains(&("shape.missing_field", at.to_owned())),
            "{found:?}"
        );
    }
}

#[test]
fn host_effects_template_nodes_and_valid_built_in_uses_have_no_shape_finding() {
    for body in [
        json!({"type": "adjustment", "duration": 2,
            "effects": [{"effect": "acme.glow", "strength": 2}]}),
        json!({"type": "adjustment", "duration": 2,
            "effects": [{"effect": "gaussian-blur", "radius": 0.1}]}),
        json!({"type": "generator", "duration": 2,
            "generator": {"effect": "checkerboard", "offset": [0, 0]}}),
        json!({"type": "acme/card", "with": {}}),
    ] {
        let text = json!({"body": body}).to_string();
        let report = diagnose_spec(&text, &SpecOptions::default());
        let shape = report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.starts_with("shape."))
            .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.path.to_string()))
            .collect::<Vec<_>>();
        assert!(shape.is_empty(), "{body}: {shape:?}");
    }
}

#[test]
fn a_repeated_field_is_refused_by_the_engine_and_reported_where_written() {
    let golden = golden();
    let options = json!({"facts": golden["facts"]});
    let parsed = spec_options(&options);
    for (text, code, at) in [
        (
            r#"{"body":{"duration":2,"text":"Card","text":"Card2","type":"title_card"}}"#,
            "shape.repeated_field",
            "spec.body.text",
        ),
        (
            r#"{"body":{"duration":3,"items":[{"label":"A","path":"wide.mp4","label":"B"}],"type":"comparison_grid"}}"#,
            "shape.repeated_field",
            "spec.body.items[0].label",
        ),
        (
            r#"{"body":{"duration":2,"text":"Card","type":"title_card"},"body":{"duration":2,"text":"Card","type":"title_card"}}"#,
            "shape.repeated_field",
            "spec.body",
        ),
        (
            r#"{"body":{"type":"adjustment","duration":2,"effects":[{"effect":"acme.glow","strength":1,"strength":2}]}}"#,
            "compose.refused",
            "spec.body.effects[0].strength",
        ),
    ] {
        assert!(!engine_accepts_spec(text, &options), "{text}");
        let report = diagnose_spec(text, &parsed);
        check_one_judge(&report, text, false, text);
        let found = report
            .diagnostics
            .iter()
            .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.path.to_string()))
            .collect::<Vec<_>>();
        assert!(found.contains(&(code, at.to_owned())), "{found:?}");
    }
    let error = alpha2_compose::compile_json(
        r#"{"body":{"duration":2,"text":"Card","text":"Card2","type":"title_card"}}"#,
        "{}",
        &[],
    )
    .expect_err("a repeated field");
    assert_eq!(
        error.to_string(),
        "spec.body.text: the field \"text\" is given more than once"
    );
}

#[test]
fn every_mask_outline_takes_its_mode_feather_and_invert() {
    for outline in [
        json!({"shape": "rect", "corner_radius": 0.1}),
        json!({"shape": "ellipse"}),
        json!({"shape": "polygon", "points": 5}),
        json!({"shape": "star", "points": 5}),
        json!({"shape": "path", "d": "M 0 0 L 1 0 L 1 1 Z"}),
    ] {
        let mut shape = outline.clone();
        shape["mode"] = json!("subtract");
        shape["feather"] = json!(0.05);
        shape["invert"] = json!(true);
        let text = json!({"duration": 2, "body": {
            "type": "mask",
            "shapes": [{"shape": "rect"}, shape],
            "content": {"type": "color", "color": "#ff0000"},
        }})
        .to_string();
        alpha2_compose::compile_json(&text, "{}", &[])
            .unwrap_or_else(|error| panic!("{outline}: {error}"));
        let report = diagnose_spec(&text, &SpecOptions::default());
        assert!(report.diagnostics.is_empty(), "{outline}: {report:#?}");
    }
}

#[test]
fn a_template_with_a_repeated_field_is_refused_by_lint_and_diagnosis() {
    let template = r##"{"compose_version": 1,
        "template": {"id": "acme/card", "version": 1, "kind": "video", "title": "Card", "title": "Again"},
        "duration": 1, "body": {"type": "color", "color": "#ff0000"}}"##;
    assert!(alpha2_compose::lint_json(template, "", "{}").is_err());
    let report = diagnose_template(template, &TemplateOptions::default());
    assert!(!report.valid && report.has_errors(), "{report:#?}");
    assert!(
        report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.path.to_string() == "template.template.title"),
        "{report:#?}"
    );
}

#[test]
fn a_wrong_color_is_diagnosed_without_the_name_of_a_rust_type() {
    let text = json!({"duration": 1, "body": {"type": "text", "text": "Hi", "color": "red"}});
    let report = diagnose_spec(&text.to_string(), &SpecOptions::default());
    let [found] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(found.path.to_string(), "spec.body.color");
    assert!(
        found.message.contains("#rrggbb") || !found.help.is_empty() || !found.fixes.is_empty(),
        "{found:#?}"
    );
}

#[test]
fn a_diagnosis_points_at_the_box_field_as_written() {
    let text = json!({"duration": 1, "body": {"type": "box", "children": [
        {"type": "text", "text": "One"},
        {"box": {"flex_grow": -1}, "node": {"type": "text", "text": "Two"}}]}})
    .to_string();
    let report = diagnose_spec(&text, &SpecOptions::default());
    let [found] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(
        found.path.to_string(),
        "spec.body.children[1].box.flex_grow"
    );
    let span = found.span.expect("a place in the text");
    let start = text.find("\"flex_grow\"").expect("the field");
    assert!(span.offset >= start && span.end() <= start + "\"flex_grow\":-1".len());
}

#[test]
fn a_built_in_effect_takes_its_documented_limits() {
    use alpha2_model::EffectParamType as Type;
    let mut refused = Vec::new();
    let mut tried = 0;
    let effects = alpha2_model::builtin_effects()
        .iter()
        .filter(|effect| effect.kind == alpha2_model::EffectKind::Effect);
    for effect in effects {
        let name = effect.id.rsplit('.').next().expect("a name");
        for param in &effect.params {
            for limit in [param.min, param.max].into_iter().flatten() {
                let limit: Value = serde_json::from_str(&limit.to_string()).expect("a number");
                let written = match param.param_type {
                    Type::Float => limit.clone(),
                    Type::Vec2 => json!([limit, limit]),
                    _ => continue,
                };
                let mut used = json!({"effect": name});
                used[param.name.as_str()] = written;
                let text = json!({"duration": 1, "body": {"type": "group", "effects": [used],
                    "children": [{"type": "color", "color": "#ff0000"}]}})
                .to_string();
                if alpha2_compose::compile_json(&text, "{}", &[]).is_err() {
                    continue;
                }
                tried += 1;
                let report = diagnose_spec(&text, &spec_options(&json!({"facts": {}})));
                assert!(report.valid, "{text}");
                if report.has_errors() {
                    refused.push(format!("{name} {} {limit}", param.name));
                }
            }
        }
    }
    assert!(tried > 200, "control: {tried} limits compile");
    assert!(
        refused.is_empty(),
        "{} of {tried} limits the compiler accepts are errors of the diagnosis: {refused:#?}",
        refused.len()
    );
}
