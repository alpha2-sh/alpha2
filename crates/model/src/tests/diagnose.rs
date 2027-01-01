//! Project diagnostics against the validation corpus and the diagnose corpus.

use alpha2_diagnose::fix;
use alpha2_diagnose::{Applicability, Diagnostic, Edit, Fix, Path, Report, read, write};

use super::shared_corpora::expand_repeats;
use super::{ClipId, MediaTime, SourceId, TimeRange};
use crate::diagnose::{DiagnoseOptions, diagnose_project, project_shape};

fn repository() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read_repository(relative: &str) -> String {
    std::fs::read_to_string(repository().join(relative)).expect(relative)
}

fn all() -> DiagnoseOptions {
    DiagnoseOptions {
        limit: usize::MAX,
        ..DiagnoseOptions::default()
    }
}

fn assert_one_judge(name: &str, text: &str, report: &Report) {
    let accepted = crate::Project::from_json(text).is_ok();
    assert_eq!(report.valid, accepted, "{name}: verdict\n{report:#?}");
    let errors: Vec<&Diagnostic> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect();
    if accepted {
        assert!(
            errors.is_empty(),
            "{name}: errors on an accepted document: {errors:#?}"
        );
        return;
    }
    assert!(!errors.is_empty(), "{name}: refused without an error");
    let tree = read::json(text, &Path::root("project")).tree;
    for error in errors {
        let resolves = tree
            .as_ref()
            .is_some_and(|tree| tree.at(&error.path).is_some());
        assert!(
            resolves,
            "{name}: {} names no value: {error:#?}",
            error.path
        );
    }
}

#[test]
fn the_embedded_shape_compiles() {
    assert!(project_shape().is_some());
}

#[test]
fn the_validation_corpus_has_one_judge() {
    let cases = expand_repeats(
        serde_json::from_str(&read_repository(
            "tests/cases/project-validation-corpus.json",
        ))
        .expect("corpus JSON"),
    );
    for case in cases.as_array().expect("case array") {
        let name = case["name"].as_str().expect("case name");
        let text = match case.get("json") {
            Some(json) => json.as_str().expect("json text").to_owned(),
            None => serde_json::to_string(&case["project"]).expect("project JSON"),
        };
        let report = diagnose_project(&text, &all());
        assert_one_judge(name, &text, &report);
    }
}

#[test]
fn what_only_the_parser_knows_is_placed() {
    let expected = [
        (
            "node-id-with-the-path-separator",
            "project.compositions[0].nodes[0].id",
        ),
        ("generated-layout-length-with-a-space", ""),
        ("generated-layout-percent-gap", ""),
        ("generated-layout-five-sides", ""),
        ("generated-hex-color-invalid", ""),
        ("text-box-padding-px-refused", ""),
    ];
    let cases = expand_repeats(
        serde_json::from_str(&read_repository(
            "tests/cases/project-validation-corpus.json",
        ))
        .expect("corpus JSON"),
    );
    for (name, path) in expected {
        let case = cases
            .as_array()
            .expect("case array")
            .iter()
            .find(|case| case["name"] == name)
            .unwrap_or_else(|| panic!("{name} is in the corpus"));
        let text = serde_json::to_string(&case["project"]).expect("project JSON");
        let report = diagnose_project(&text, &all());
        let error = report
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.is_error())
            .unwrap_or_else(|| panic!("{name}: an error"));
        assert!(
            error.path.segments().len() > 2,
            "{name}: placed only at {}",
            error.path
        );
        if !path.is_empty() {
            assert_eq!(error.path.to_string(), path, "{name}");
        }
        assert!(error.span.is_some(), "{name}: a place in the text");
    }
}

fn case_text(case: &serde_json::Value) -> String {
    if let Some(text) = case.get("text") {
        return text.as_str().expect("text").to_owned();
    }
    let base = read_repository(case["base"].as_str().expect("base or text"));
    let mut text = base;
    if let Some(edits) = case.get("edits") {
        let edits: Vec<Edit> = serde_json::from_value(edits.clone()).expect("edits");
        let tree = read::json(&text, &Path::root("project"))
            .tree
            .expect("base reads");
        let applied = fix::apply(&tree, &[Fix::certain("case", edits)]);
        assert_eq!(applied.applied.len(), 1, "{}: edits apply", case["name"]);
        text = write::json_pretty(&applied.tree);
    }
    if let Some(percent) = case.get("cut_percent").and_then(serde_json::Value::as_u64) {
        let percent = usize::try_from(percent).expect("percent");
        let mut at = text.len() * percent / 100;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        text.truncate(at);
    }
    text
}

fn matches(diagnostic: &Diagnostic, expected: &serde_json::Value) -> bool {
    let text = |key: &str| expected.get(key).and_then(serde_json::Value::as_str);
    text("code").is_none_or(|code| diagnostic.code == code)
        && text("path").is_none_or(|path| diagnostic.path.to_string() == path)
        && text("help_has").is_none_or(|part| {
            diagnostic.help.iter().any(|line| line.contains(part))
                || diagnostic.message.contains(part)
        })
        && text("fix").is_none_or(|kind| {
            let wanted = match kind {
                "certain" => Applicability::Certain,
                _ => Applicability::Likely,
            };
            diagnostic
                .fixes
                .iter()
                .any(|fix| fix.applicability == wanted)
        })
        && expected.get("subject").is_none_or(|subject| {
            diagnostic
                .subject
                .as_ref()
                .is_some_and(|found| serde_json::to_value(found).ok().as_ref() == Some(subject))
        })
        && expected
            .get("data")
            .and_then(serde_json::Value::as_object)
            .is_none_or(|data| {
                let found = diagnostic
                    .data
                    .as_ref()
                    .and_then(|found| serde_json::to_value(found).ok());
                data.iter().all(|(key, value)| {
                    found.as_ref().and_then(|found| found.get(key)) == Some(value)
                })
            })
}

#[test]
fn the_diagnose_corpus() {
    let cases = expand_repeats(
        serde_json::from_str(&read_repository("tests/cases/diagnose-corpus.json"))
            .expect("corpus JSON"),
    );
    let mut ran = 0;
    for case in cases.as_array().expect("case array") {
        if case["document"] != "project" {
            continue;
        }
        ran += 1;
        let name = case["name"].as_str().expect("name");
        let text = case_text(case);
        let report = diagnose_project(&text, &all());
        assert_one_judge(name, &text, &report);
        assert_eq!(
            Some(report.valid),
            case["valid"].as_bool(),
            "{name}: valid\n{report:#?}"
        );
        if let Some(count) = case.get("errors").and_then(serde_json::Value::as_u64) {
            let errors = report
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.is_error())
                .count();
            assert_eq!(errors as u64, count, "{name}: errors\n{report:#?}");
        }
        for expected in case["expect"].as_array().expect("expect") {
            assert!(
                report
                    .diagnostics
                    .iter()
                    .any(|diagnostic| matches(diagnostic, expected)),
                "{name}: no diagnostic matches {expected}\n{report:#?}"
            );
        }
        for unwanted in case
            .get("absent")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            assert!(
                !report
                    .diagnostics
                    .iter()
                    .any(|diagnostic| matches(diagnostic, unwanted)),
                "{name}: a diagnostic matches {unwanted}\n{report:#?}"
            );
        }
    }
    assert!(ran > 0);
}

#[test]
fn certain_fixes_give_back_the_document() {
    let base = read_repository("tests/cases/builder-tutorial-project.json");
    let broken = base.replace("\"width\": 1280", "\"width\": 1280.0");
    let fixed = diagnose_project(
        &format!("```json\n{broken}\n```"),
        &DiagnoseOptions { fix: true, ..all() },
    );
    assert!(fixed.valid, "{fixed:#?}");
    let fixed_tree = read::json(
        fixed.fixed.as_deref().expect("fixed text"),
        &Path::root("p"),
    )
    .tree
    .expect("fixed reads");
    let base_tree = read::json(&base, &Path::root("p"))
        .tree
        .expect("base reads");
    assert!(fixed_tree.same_value(&base_tree));
    assert_ne!(fixed.applied.expect("the fixes").len(), 0);
}

#[test]
fn a_text_report_names_the_code_and_the_path() {
    let text = read_repository("tests/cases/builder-tutorial-project.json").replace(
        "\"image-1\",\n      \"locator\"",
        "\"image-1\",\n      \"locatr\"",
    );
    let report = diagnose_project(
        &text,
        &DiagnoseOptions {
            text: true,
            ..all()
        },
    );
    let rendered = report.text.expect("text");
    assert!(rendered.contains("shape.unknown_field"), "{rendered}");
    assert!(rendered.contains("project.sources[0].locatr"), "{rendered}");
}

#[test]
fn each_misplacement_names_a_field_its_type_does_not_have() {
    let schema = project_shape().expect("shape");
    for entry in crate::diagnose::rules::MISPLACEMENTS.0 {
        let definition = schema
            .definition(entry.definition)
            .unwrap_or_else(|| panic!("{} is a definition", entry.definition));
        let node = schema.node(schema.resolve(definition));
        assert!(
            !node.properties.is_empty(),
            "{} is an object",
            entry.definition
        );
        assert!(
            node.property(entry.field).is_none(),
            "{} has a field {}",
            entry.definition,
            entry.field
        );
    }
}

#[test]
fn fixing_many_recoveries_stays_within_the_collector_capacity() {
    let text = format!("[{}]", "1 ".repeat(200_000));
    let options = DiagnoseOptions {
        fix: true,
        ..DiagnoseOptions::default()
    };
    let report = diagnose_project(&text, &options);
    let applied = report.applied.expect("the fixes").len();
    assert!(
        applied <= alpha2_diagnose::Collector::DEFAULT_CAPACITY,
        "{applied} fixes applied"
    );
}

fn source_ids_seconds(count: usize) -> f64 {
    let sources: Vec<String> = (0..count)
        .map(|index| format!("{{\"id\":\"s{index:06}\"}}"))
        .collect();
    let text = format!("{{\"sources\":[{}]}}", sources.join(","));
    let root = Path::root("project");
    let tree = read::json(&text, &root).tree.expect("a tree");
    (0..5)
        .map(|_| {
            let started = std::time::Instant::now();
            let index = crate::diagnose::ids::IdIndex::build(&tree, &root);
            let ids = index.ids(crate::diagnose::ids::Namespace::Source);
            assert_eq!(ids.len(), count);
            started.elapsed().as_secs_f64()
        })
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn listing_a_namespace_ids_scales_linearly() {
    let small = source_ids_seconds(10_000);
    let large = source_ids_seconds(160_000);
    assert!(
        large < 100.0 * small,
        "10000 ids {small:.5} s, 160000 ids {large:.5} s"
    );
}

#[test]
fn a_document_under_the_byte_cap_is_not_too_large_for_its_escaped_rewrite() {
    let mut project = serde_json::to_value(super::project()).expect("serializes");
    project["name"] = serde_json::Value::String("\u{1F600}".repeat(6_000_000));
    let text = project.to_string();
    assert!(text.len() < crate::MAX_PROJECT_JSON_BYTES);
    assert!(!matches!(
        crate::Project::from_json(&text),
        Err(crate::ProjectLoadError::TooLarge { .. })
    ));
    let report = diagnose_project(&text, &all());
    let too_large = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "load.too_large")
        .map(|diagnostic| diagnostic.message.as_str())
        .collect::<Vec<_>>();
    assert_eq!(too_large, [] as [&str; 0], "{} bytes sent", text.len());
}

#[test]
fn a_document_over_the_byte_cap_is_too_large_by_its_own_size() {
    let mut project = serde_json::to_value(super::project()).expect("serializes");
    project["name"] = serde_json::Value::String("n".repeat(crate::MAX_PROJECT_JSON_BYTES));
    let text = project.to_string();
    let report = diagnose_project(&text, &all());
    let too_large = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "load.too_large")
        .map(|diagnostic| diagnostic.message.clone())
        .collect::<Vec<_>>();
    assert_eq!(too_large.len(), 1, "{:?}", report.diagnostics);
    assert!(
        too_large[0].contains(&text.len().to_string()),
        "{too_large:?}"
    );
}

#[test]
fn node_ids_repeated_across_compositions_are_listed_once() {
    let text = r#"{"compositions":[
        {"id":"a","nodes":[{"id":"n1"},{"id":"n2"}]},
        {"id":"b","nodes":[{"id":"n2"},{"id":"n3"},{"id":"n1"}]}
    ]}"#;
    let root = Path::root("project");
    let tree = read::json(text, &root).tree.expect("a tree");
    let index = crate::diagnose::ids::IdIndex::build(&tree, &root);
    assert_eq!(
        index.ids(crate::diagnose::ids::Namespace::Node),
        ["n1", "n2", "n3"]
    );
    assert_eq!(
        index.ids(crate::diagnose::ids::Namespace::Composition),
        ["a", "b"]
    );
}

#[test]
fn a_text_report_is_ascii_without_control_characters() {
    let mut project = serde_json::to_value(super::project()).expect("serializes");
    project["sources"]
        .as_array_mut()
        .expect("sources")
        .push(serde_json::json!({ "id": "s\u{1b}[31mX\u{202e}", "kind": "video", "locator": "unused.mp4" }));
    let text = project.to_string();
    crate::Project::from_json(&text).expect("valid");
    let report = diagnose_project(
        &text,
        &DiagnoseOptions {
            text: true,
            ..all()
        },
    );
    let rendered = report.text.expect("text");
    assert!(rendered.contains("unused_source"), "{rendered}");
    assert!(
        rendered
            .chars()
            .all(|character| character == '\n' || (' '..='~').contains(&character)),
        "{rendered:?}"
    );
}

#[test]
fn a_composition_source_repeating_the_id_its_composition_shows_is_reported() {
    use std::{sync::mpsc, thread, time::Duration};
    let card_shown_by = |id: &str| {
        format!(
            r#"{{"schema_version":1,"id":"p","name":"P",
                "settings":{{"width":64,"height":36,"frame_rate":{{"num":30,"den":1}},"sample_rate":48000}},
                "sources":[{{"id":"logo","kind":"image","locator":"logo.png"}},
                    {{"id":"{id}","kind":"composition","composition":"logo-card"}}],
                "compositions":[{{"id":"logo-card","output":"picture",
                    "nodes":[{{"id":"picture","op":{{"type":"media","source_id":"logo"}}}}]}}],
                "timeline":{{"tracks":[]}}}}"#
        )
    };
    let report = diagnose_project(&card_shown_by("card"), &all());
    assert!(report.valid, "control: {report:#?}");
    let (sender, receiver) = mpsc::channel();
    let text = card_shown_by("logo");
    thread::spawn(move || sender.send(diagnose_project(&text, &all())).ok());
    let report = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("an answer within two seconds");
    assert!(
        report
            .diagnostics
            .iter()
            .any(|found| found.code == "model.duplicate_source_id"),
        "{report:#?}"
    );
}

fn two_master_delays(time_ms: &str) -> String {
    let delay = format!(
        r#"{{"type":"delay","time_ms":{time_ms},
            "feedback":{{"mode":"constant","value":0.4}},"mix":{{"mode":"constant","value":0.25}}}}"#
    );
    format!(
        r#"{{"schema_version":1,"id":"p","name":"P",
            "settings":{{"width":64,"height":36,"frame_rate":{{"num":30,"den":1}},"sample_rate":48000}},
            "sources":[],"timeline":{{"tracks":[]}},
            "audio":{{"effects":[{delay},{delay}]}}}}"#
    )
}

#[test]
fn effect_times_past_what_ticks_hold_are_reported_like_any_other_out_of_range() {
    let report = diagnose_project(&two_master_delays("1000"), &all());
    assert!(report.valid, "control: {report:#?}");
    let (sum_below_2_pow_64_ticks, sum_above) = ("7.6e16", "7.7e16");
    for time_ms in [sum_below_2_pow_64_ticks, sum_above, "1e18"] {
        let report = diagnose_project(&two_master_delays(time_ms), &all());
        assert!(!report.valid, "{time_ms}");
        assert!(
            report
                .diagnostics
                .iter()
                .any(|found| found.code == "model.invalid_master_audio"),
            "{time_ms}: {report:#?}"
        );
    }
}

#[test]
fn a_certain_fix_never_changes_another_copy_of_a_repeated_parameter() {
    let keyed = |time: &str, value: i32| {
        format!(
            r#"{{"mode": "keyframes", "keyframes": [{{"time": {time}, "value": {{"type": "float", "value": {value}}}, "interpolation": {{"type": "linear"}}}}]}}"#
        )
    };
    let base = read_repository("tests/cases/host-parity-project.json");
    let mut base: serde_json::Value = serde_json::from_str(&base).expect("the base is JSON");
    base["compositions"][0]["nodes"][1]["op"]["effect"]["params"] = "@".into();
    let project = |params: String| base.to_string().replace("\"@\"", &params);
    let last_time = |text: &str| {
        let project: serde_json::Value = serde_json::from_str(text).expect("JSON");
        project["compositions"][0]["nodes"][1]["op"]["effect"]["params"]["exposure"]["keyframes"][0]
            ["time"]
            .clone()
    };

    let control = project(format!(r#"{{"exposure": {}}}"#, keyed("1000.0", 1)));
    let fixed = diagnose_project(&control, &DiagnoseOptions { fix: true, ..all() });
    assert!(fixed.valid, "{fixed:#?}");
    assert_eq!(last_time(fixed.fixed.as_deref().expect("fixed text")), 1000);

    let repeated = project(format!(
        r#"{{"exposure": {}, "exposure": {}}}"#,
        keyed("1000.0", 1),
        keyed("2500", -1)
    ));
    assert_eq!(last_time(&repeated), 2500);
    let fixed = diagnose_project(&repeated, &DiagnoseOptions { fix: true, ..all() });
    assert_eq!(
        last_time(fixed.fixed.as_deref().expect("fixed text")),
        2500,
        "applied {:?}",
        fixed.applied
    );
}

#[test]
fn the_first_unknown_ids_get_a_close_name_and_all_get_the_same_spelling() {
    let mut project = super::project();
    let clip = project.timeline.tracks[0].clips[0].clone();
    project.timeline.tracks[0].clips = (0..70_i64)
        .map(|index| {
            let mut clip = clip.clone();
            clip.id = ClipId::new(format!("c{index}")).expect("an id");
            clip.timeline_range =
                TimeRange::new(MediaTime(index * 4_004), MediaTime((index + 1) * 4_004))
                    .expect("a range");
            let wanted = match index {
                0 | 64 => format!("sourcee-{index:02}"),
                69 => "SOURCE_00".to_owned(),
                _ => format!("nothing like it {index}"),
            };
            clip.source_id = SourceId::new(wanted).expect("an id");
            clip
        })
        .collect();
    project.sources = (0..70)
        .map(|index| {
            let mut source = project.sources[0].clone();
            source.id = SourceId::new(format!("source-{index:02}")).expect("an id");
            source
        })
        .collect();
    let text = serde_json::to_string(&project).expect("JSON");
    let report = diagnose_project(&text, &all());
    let help = |clip: usize| {
        let place = format!("project.timeline.tracks[0].clips[{clip}]");
        let of_clip = report.diagnostics.iter().find(|diagnostic| {
            let path = diagnostic.path.to_string();
            path == place || path.starts_with(&format!("{place}."))
        });
        of_clip.expect("the clip is named").help.join("\n")
    };
    assert!(
        help(0).contains("did you mean the source \"source-00\"?"),
        "{}",
        help(0)
    );
    assert!(
        help(64).contains("the source ids are \"source-00\""),
        "{}",
        help(64)
    );
    assert!(
        help(69).contains("did you mean the source \"source-00\"?"),
        "{}",
        help(69)
    );
}
