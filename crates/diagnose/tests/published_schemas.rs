//! The walker against the published schemas and the shared validation corpus.

use std::path::PathBuf;

use alpha2_diagnose::schema::{Import, Schema};
use alpha2_diagnose::shape::{self, CheckOptions, Finding};
use alpha2_diagnose::{Node, Path, read};

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tree(relative: &str) -> Node {
    let text = std::fs::read_to_string(repository().join(relative)).expect(relative);
    let read = read::json(&text, &Path::root("schema"));
    assert!(read.diagnostics.is_empty(), "{relative}");
    read.tree.expect("tree")
}

fn project_schema() -> Schema {
    Schema::compile(&tree("schema/project.v1.schema.json"), "project").expect("project schema")
}

#[test]
fn every_published_schema_compiles() {
    let project = tree("schema/project.v1.schema.json");
    Schema::compile(&project, "project").expect("project");
    Schema::compile_with(
        &tree("schema/compose.v1.schema.json"),
        "compose",
        &[Import {
            tree: &project,
            topic: "project",
        }],
    )
    .expect("compose");
    Schema::compile(&tree("schema/compose-core.v1.schema.json"), "compose").expect("compose core");
    Schema::compile(&tree("schema/plugin-manifest.v1.json"), "plugin_manifest")
        .expect("plugin manifest");
}

#[test]
fn an_unknown_keyword_is_refused_with_its_place() {
    let read = read::json(
        r##"{"$defs": {"A": {"type": "object", "patternProperties": {}}}, "$ref": "#/$defs/A"}"##,
        &Path::root("schema"),
    );
    let error = Schema::compile(&read.tree.unwrap(), "test").unwrap_err();
    assert_eq!(error.path.to_string(), "schema.$defs.A.patternProperties");
}

fn expand_repeats(value: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    fn is_repeat(value: &Value) -> bool {
        value
            .as_object()
            .is_some_and(|object| object.contains_key("$repeat"))
    }
    fn instantiate(template: &Value, index: u64) -> Value {
        match template {
            Value::String(text) => Value::String(text.replace("{i}", &index.to_string())),
            Value::Array(elements) => Value::Array(
                elements
                    .iter()
                    .map(|element| instantiate(element, index))
                    .collect(),
            ),
            Value::Object(_) if is_repeat(template) => template.clone(),
            Value::Object(object) => match object.get("$index") {
                Some(counter) if object.len() == 1 => {
                    let start = counter["start"].as_i64().expect("$index start");
                    let step = counter["step"].as_i64().expect("$index step");
                    Value::from(start + step * i64::try_from(index).expect("index"))
                }
                _ => Value::Object(
                    object
                        .iter()
                        .map(|(key, field)| (key.clone(), instantiate(field, index)))
                        .collect(),
                ),
            },
            _ => template.clone(),
        }
    }
    match value {
        Value::Array(elements) => Value::Array(
            elements
                .into_iter()
                .flat_map(|element| {
                    if is_repeat(&element) {
                        let count = element["$repeat"].as_u64().expect("$repeat count");
                        (0..count)
                            .map(|index| expand_repeats(instantiate(&element["item"], index)))
                            .collect()
                    } else {
                        vec![expand_repeats(element)]
                    }
                })
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, field)| (key, expand_repeats(field)))
                .collect(),
        ),
        other => other,
    }
}

struct Case {
    name: String,
    rejected_by: Option<String>,
    problems: Vec<String>,
    text: String,
}

fn corpus() -> Vec<Case> {
    let text =
        std::fs::read_to_string(repository().join("tests/cases/project-validation-corpus.json"))
            .expect("corpus");
    let cases = expand_repeats(serde_json::from_str(&text).expect("corpus JSON"));
    cases
        .as_array()
        .expect("cases")
        .iter()
        .map(|case| Case {
            name: case["name"].as_str().expect("name").to_owned(),
            rejected_by: case["rejected_by"].as_str().map(str::to_owned),
            problems: case["problems"]
                .as_array()
                .map(|problems| {
                    problems
                        .iter()
                        .map(|problem| problem.as_str().unwrap().to_owned())
                        .collect()
                })
                .unwrap_or_default(),
            text: case.get("json").map_or_else(
                || serde_json::to_string(&case["project"]).expect("project"),
                |json| json.as_str().expect("json text").to_owned(),
            ),
        })
        .collect()
}

fn findings(schema: &Schema, text: &str) -> Vec<Finding> {
    let root = Path::root("project");
    let read = read::json(text, &root);
    let tree = read.tree.expect("tree");
    shape::check(schema, &tree, &root, &CheckOptions::default()).into_kept()
}

#[test]
fn valid_projects_have_no_shape_problem() {
    let schema = project_schema();
    let mut failures = Vec::new();
    for case in corpus().iter().filter(|case| case.rejected_by.is_none()) {
        let found = findings(&schema, &case.text);
        if let Some(first) = found.first() {
            failures.push(format!(
                "{}: {} {} {}",
                case.name, first.diagnostic.code, first.diagnostic.path, first.diagnostic.message
            ));
        }
    }
    let directory = repository().join("tests/cases");
    let mut files: Vec<_> = std::fs::read_dir(&directory)
        .expect("cases")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with("-project.json"))
        .collect();
    files.sort();
    assert!(files.len() > 10);
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        if let Some(first) = findings(&schema, &text).first() {
            failures.push(format!(
                "{}: {} {} {}",
                path.display(),
                first.diagnostic.code,
                first.diagnostic.path,
                first.diagnostic.message
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn mirror_place(problem: &str) -> Option<(String, bool)> {
    let (path, rest) = problem.split_once(' ')?;
    path.starts_with("project").then(|| {
        (
            path.trim_end_matches(':').to_owned(),
            rest.starts_with("is required"),
        )
    })
}

const ONLY_THE_PARSER_KNOWS: [&str; 6] = [
    "node-id-with-the-path-separator",
    "generated-layout-length-with-a-space",
    "generated-layout-percent-gap",
    "generated-layout-five-sides",
    "generated-hex-color-invalid",
    "text-box-padding-px-refused",
];

#[test]
fn shape_rejections_are_found_where_the_mirror_finds_them() {
    let schema = project_schema();
    let mut failures = Vec::new();
    let mut checked = 0;
    for case in corpus()
        .iter()
        .filter(|case| case.rejected_by.as_deref() == Some("schema"))
        .filter(|case| !ONLY_THE_PARSER_KNOWS.contains(&case.name.as_str()))
    {
        let Some((place, required)) = case
            .problems
            .first()
            .and_then(|problem| mirror_place(problem))
        else {
            continue;
        };
        let place = if required {
            Path::parse(&place)
                .ok()
                .and_then(|path| path.parent())
                .map(|path| path.to_string())
                .unwrap_or(place)
        } else {
            place
        };
        checked += 1;
        let found = findings(&schema, &case.text);
        let hit = found.iter().any(|finding| {
            let path = finding.diagnostic.path.to_string();
            let parent = finding
                .diagnostic
                .path
                .parent()
                .map(|parent| parent.to_string());
            let mirror_parent = Path::parse(&place)
                .ok()
                .and_then(|path| path.parent())
                .map(|path| path.to_string());
            path == place
                || (matches!(
                    finding.diagnostic.code.as_str(),
                    "shape.unknown_field" | "shape.unknown_tag"
                ) && parent.as_deref() == Some(place.as_str()))
                || (finding.diagnostic.code == "shape.missing_tag"
                    && mirror_parent.as_deref() == Some(path.as_str()))
        });
        if !hit {
            failures.push(format!(
                "{}: mirror {:?}, walker {:?}",
                case.name,
                case.problems.first(),
                found
                    .iter()
                    .map(|finding| format!(
                        "{} {}",
                        finding.diagnostic.code, finding.diagnostic.path
                    ))
                    .collect::<Vec<_>>()
            ));
        }
    }
    assert!(checked > 100, "{checked}");
    assert!(
        failures.is_empty(),
        "{} of {checked}:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
