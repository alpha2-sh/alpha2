//! Every independent model error of a document, the first being the one `validate` returns.

use super::shared_corpora::expand_repeats;
use crate::{ModelError, Project, ProjectLoadError};

fn corpus() -> Vec<(String, String)> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases/project-validation-corpus.json");
    let text = std::fs::read_to_string(path).expect("shared validation corpus");
    let cases = expand_repeats(serde_json::from_str(&text).expect("corpus JSON"));
    cases
        .as_array()
        .expect("case array")
        .iter()
        .map(|case| {
            let document = match case.get("json") {
                Some(json) => json.as_str().expect("json text").to_owned(),
                None => serde_json::to_string(&case["project"]).expect("project JSON"),
            };
            (case["name"].as_str().expect("name").to_owned(), document)
        })
        .collect()
}

#[test]
fn the_first_collected_problem_is_the_error_from_json_returns() {
    for (name, document) in corpus() {
        let collected =
            Project::from_json_unvalidated(&document).map(|project| project.problems(1000));
        match (Project::from_json(&document), collected) {
            (Ok(_), Ok(problems)) => assert!(problems.is_empty(), "{name}: {problems:?}"),
            (Err(ProjectLoadError::InvalidProject(error)), Ok(problems)) => {
                assert_eq!(problems.first(), Some(&error), "{name}");
            }
            (
                Err(ProjectLoadError::InvalidProject(error)),
                Err(ProjectLoadError::InvalidProject(again)),
            ) => {
                assert_eq!(error, again, "{name}");
            }
            (Err(ProjectLoadError::Json(_)), Err(ProjectLoadError::Json(_)))
            | (Err(ProjectLoadError::TooLarge { .. }), Err(ProjectLoadError::TooLarge { .. })) => {}
            (loaded, collected) => panic!("{name}: {loaded:?} against {collected:?}"),
        }
    }
}

fn document(sources: &str, clips: &str) -> String {
    format!(
        r#"{{"schema_version": 1, "id": "p", "name": "P",
        "settings": {{"width": 1920, "height": 1080, "frame_rate": {{"num": 30, "den": 1}},
        "sample_rate": 48000}},
        "sources": [{sources}],
        "timeline": {{"tracks": [{{"id": "t1", "name": "T1", "kind": "video",
        "clips": [{clips}], "transitions": []}}]}}}}"#
    )
}

fn clip(id: &str, source: &str, start: i64) -> String {
    format!(
        r#"{{"id": "{id}", "source_id": "{source}",
        "timeline_range": {{"start": {start}, "end": {}}},
        "source_range": {{"start": 0, "end": 120000}}}}"#,
        start + 120_000
    )
}

#[test]
fn each_clip_reports_its_own_problem() {
    let text = document(
        r#"{"id": "v1", "kind": "video", "locator": "a.mp4"}"#,
        &[
            clip("c1", "missing-a", 0),
            clip("c2", "v1", 120_000),
            clip("c3", "missing-b", 240_000),
        ]
        .join(","),
    );
    let problems = Project::from_json_unvalidated(&text)
        .expect("parses")
        .problems(1000);
    let unknown: Vec<&str> = problems
        .iter()
        .map(|problem| match problem {
            ModelError::UnknownClipSource { source, .. } => source.as_str(),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(unknown, ["missing-a", "missing-b"]);
}

#[test]
fn a_clip_of_a_failed_source_is_not_a_second_problem() {
    let text = document(
        r#"{"id": "v1", "kind": "video", "locator": ""}"#,
        &clip("c1", "v1", 0),
    );
    let problems = Project::from_json_unvalidated(&text)
        .expect("parses")
        .problems(1000);
    assert!(
        matches!(problems.as_slice(), [ModelError::EmptyLocator { .. }]),
        "{problems:?}"
    );
}

#[test]
fn validate_stops_at_the_first_problem() {
    let text = document(
        "",
        &[clip("c1", "missing-a", 0), clip("c2", "missing-b", 120_000)].join(","),
    );
    let project = Project::from_json_unvalidated(&text).expect("parses");
    assert_eq!(project.problems(1).len(), 1);
    assert_eq!(project.validate(), Err(project.problems(1000).remove(0)));
}
