use super::shared_corpora::expand_repeats;
use crate::diagnose::{DiagnoseOptions, diagnose_project};
use crate::project::ProjectWire;
use crate::tagged::directly_from_json;
use crate::{Project, ProjectLoadError};
use serde_json::Value;
use std::path::Path;

#[derive(Clone)]
enum Json {
    Written(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

#[derive(Clone, Copy, Debug)]
enum TagAt {
    First,
    Middle,
    Last,
    FirstButTypeLast,
}

fn written(text: &str) -> Json {
    Json::Written(text.to_owned())
}

impl Json {
    fn of(value: &Value, tag_at: TagAt) -> Self {
        match value {
            Value::Array(items) => {
                Self::Array(items.iter().map(|item| Self::of(item, tag_at)).collect())
            }
            Value::Object(object) => {
                let (tags, mut fields): (Vec<_>, Vec<_>) = object
                    .iter()
                    .map(|(key, field)| (key.clone(), Self::of(field, tag_at)))
                    .partition(|(key, _)| matches!(key.as_str(), "type" | "mode"));
                let at = match tag_at {
                    TagAt::First => 0,
                    TagAt::FirstButTypeLast if !object.contains_key("type") => 0,
                    TagAt::Middle => fields.len().div_ceil(2),
                    TagAt::FirstButTypeLast | TagAt::Last => fields.len(),
                };
                fields.splice(at..at, tags);
                Self::Object(fields)
            }
            other => Self::Written(other.to_string()),
        }
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::Written(text) => out.push_str(text),
            Self::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Self::Object(fields) => {
                out.push('{');
                for (index, (key, field)) in fields.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::from(key.as_str()).to_string());
                    out.push(':');
                    field.write(out);
                }
                out.push('}');
            }
        }
    }

    fn text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn places(&self, at: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        out.push(at.clone());
        let children: Vec<&Self> = match self {
            Self::Written(_) => Vec::new(),
            Self::Array(items) => items.iter().collect(),
            Self::Object(fields) => fields.iter().map(|(_, field)| field).collect(),
        };
        for (index, child) in children.into_iter().enumerate() {
            at.push(index);
            child.places(at, out);
            at.pop();
        }
    }

    fn at(&mut self, place: &[usize]) -> &mut Self {
        place.iter().fold(self, |json, &index| match json {
            Self::Written(_) => unreachable!("a place inside a value"),
            Self::Array(items) => &mut items[index],
            Self::Object(fields) => &mut fields[index].1,
        })
    }
}

fn buffered(text: &str) -> Result<Project, String> {
    serde_json::from_str::<ProjectWire>(text)
        .map(Project::assemble)
        .map_err(|error| error.to_string())
}

struct Read {
    directly: bool,
    accepted: bool,
}

fn read_as_derived(name: &str, text: &str) -> Read {
    let buffered = buffered(text);
    if let Ok(direct) = directly_from_json::<ProjectWire>(text).map(Project::assemble) {
        assert_eq!(Ok(&direct), buffered.as_ref(), "{name}: {text}");
        return Read {
            directly: true,
            accepted: true,
        };
    }
    let accepted = buffered.is_ok();
    match (Project::from_json_unvalidated(text), buffered) {
        (Ok(loaded), Ok(buffered)) => assert_eq!(loaded, buffered, "{name}: {text}"),
        (Err(ProjectLoadError::Json(error)), Err(buffered)) => {
            assert_eq!(error.to_string(), buffered, "{name}: {text}");
        }
        (Err(ProjectLoadError::InvalidProject(_)), _) => {}
        (Err(ProjectLoadError::Form { .. }), Ok(_)) => {
            let report = diagnose_project(text, &DiagnoseOptions::default());
            assert!(!report.valid, "{name}: {text}");
        }
        (loaded, buffered) => panic!("{name}: {loaded:?} for {buffered:?}: {text}"),
    }
    Read {
        directly: false,
        accepted,
    }
}

fn collect_projects(name: &str, value: Value, out: &mut Vec<(String, Value)>) {
    if value.get("schema_version").is_some() && value.get("timeline").is_some() {
        out.push((name.to_owned(), value));
        return;
    }
    match value {
        Value::Array(items) => {
            for (index, item) in items.into_iter().enumerate() {
                collect_projects(&format!("{name}[{index}]"), item, out);
            }
        }
        Value::Object(object) => {
            for (key, field) in object {
                collect_projects(&format!("{name}.{key}"), field, out);
            }
        }
        _ => {}
    }
}

fn fixtures(directory: &Path, out: &mut Vec<(String, Value)>) {
    for entry in std::fs::read_dir(directory).expect("a fixture directory") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            fixtures(&path, out);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            let text = std::fs::read_to_string(&path).expect("a fixture");
            if let Ok(value) = serde_json::from_str(&text) {
                collect_projects(&path.display().to_string(), expand_repeats(value), out);
            }
        }
    }
}

const LARGEST_FIXTURE: usize = 64 * 1024;

#[test]
fn every_fixture_reads_the_same_wherever_its_tags_are() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut projects = Vec::new();
    fixtures(&root.join("tests/cases"), &mut projects);
    fixtures(
        &root.join("packages/js/editor/test/fixtures"),
        &mut projects,
    );
    assert!(projects.len() > 200, "{}", projects.len());
    for (name, project) in &projects {
        for tag_at in [
            TagAt::First,
            TagAt::Middle,
            TagAt::Last,
            TagAt::FirstButTypeLast,
        ] {
            let text = Json::of(project, tag_at).text();
            if text.len() > LARGEST_FIXTURE {
                continue;
            }
            let read = read_as_derived(name, &text);
            assert!(
                read.directly || !read.accepted || Project::from_json(&text).is_err(),
                "{name}: {tag_at:?}"
            );
        }
    }
}

const PATH: &str = r#"{"subpaths":[{"closed":true,"vertices":[
    {"point":{"x":0.1,"y":2},"in_tangent":{"x":0,"y":-0.5},"out_tangent":{"x":1e-3,"y":0}},
    {"point":{"x":0.7,"y":0.123456789}}]}]}"#;

fn drawing() -> Value {
    let half = r#"{"mode":"constant","value":0.5}"#;
    let point = r#"{"mode":"constant","value":{"x":0.5,"y":0.25}}"#;
    let path = format!(r#"{{"type":"path","path":{{"mode":"constant","value":{PATH}}}}}"#);
    let bound = r#"{"type":"path","path":{"mode":"data","data":"face","channels":["a","b","c"],
        "closed":true,"via":{"clip":"c"},"space":"picture"}}"#;
    let text = format!(
        r##"{{"schema_version":1,"id":"p","name":"P",
        "settings":{{"width":64,"height":36,"frame_rate":{{"num":30,"den":1}},"sample_rate":48000}},
        "sources":[{{"id":"s","kind":"generated","generator":{{"type":"shapes","items":[
            {{"type":"group","items":[{path},{{"type":"trim","start":{half},"end":{half},
                "mode":"individually"}}],
              "transform":{{"position":{{"mode":"split","channels":[{half},{half}]}},
                "opacity":{{"mode":"data","data":"face","channel":"a"}}}}}},
            {{"type":"path","path":{{"mode":"keyframes","before":"repeat","keyframes":[
                {{"time":0,"value":{{"subpaths":[]}},"interpolation":{{"type":"linear"}}}},
                {{"time":9,"value":{{"subpaths":[]}},"interpolation":{{"type":"cubic_bezier",
                    "x1":0.1,"y1":0,"x2":0.5,"y2":1}}}}]}}}},
            {{"type":"rectangle","center":{point},"size":{point}}},
            {{"type":"ellipse","center":{point},"size":{point}}},
            {{"type":"polystar","kind":"polygon","center":{point},"points":{half},
              "outer_radius":{half}}},
            {{"type":"fill","rule":"evenodd","paint":{{"mode":"constant","value":"#fff"}}}},
            {{"type":"stroke","width":{half},"cap":"round","dash":{{"pattern":[{half}]}},
              "paint":{{"mode":"constant","value":{{"type":"solid","color":"#000"}}}}}}
        ]}}}}],
        "timeline":{{"tracks":[{{"id":"t","name":"T","kind":"video","clips":[{{
            "id":"c","source_id":"s","timeline_range":{{"start":0,"end":10}},
            "source_range":{{"start":0,"end":10}},
            "masks":[{{"shape":{{"type":"path","path":{{"mode":"constant","value":{{"subpaths":[]}}}}}}}},{{"shape":{bound}}}]}}]}}]}}}}"##
    );
    serde_json::from_str(&text).expect("a drawing")
}

const WRONG_VALUES: [&str; 14] = [
    "null",
    "true",
    "0",
    "1",
    "7",
    "-1",
    "0.5",
    "1e999",
    "\"\"",
    "\"path\"",
    "\"\\ud800\"",
    "[]",
    "{}",
    "[[[0]]]",
];

fn mistakes(at: &Json) -> Vec<Json> {
    let mut out: Vec<Json> = WRONG_VALUES.into_iter().map(written).collect();
    out.push(Json::Object(vec![("linear".to_owned(), written("{}"))]));
    match at {
        Json::Written(text) => {
            if let Some(word) = text
                .strip_prefix('"')
                .and_then(|text| text.strip_suffix('"'))
            {
                for content in ["{}", "null", "[]", "0"] {
                    out.push(Json::Object(vec![(word.to_owned(), written(content))]));
                }
            }
        }
        Json::Array(items) => {
            out.push(Json::Array(
                [items.clone(), vec![written("1e999")]].concat(),
            ));
            out.push(Json::Array([items.clone(), items.clone()].concat()));
        }
        Json::Object(fields) => {
            let positional: Vec<Json> = fields.iter().map(|(_, field)| field.clone()).collect();
            out.push(Json::Array(positional.clone()));
            if let [tag, rest @ ..] = positional.as_slice() {
                out.push(Json::Array(vec![tag.clone(), Json::Array(rest.to_vec())]));
            }
            for unknown in ["0", "1e999", "\"\\ud800\""] {
                for at in [0, 1, fields.len()] {
                    let mut fields = fields.clone();
                    let at = at.min(fields.len());
                    fields.insert(at, ("extra".to_owned(), written(unknown)));
                    out.push(Json::Object(fields));
                }
            }
            for index in 0..fields.len() {
                let mut missing = fields.clone();
                let field = missing.remove(index);
                out.push(Json::Object(missing.clone()));
                for at in 0..=missing.len() {
                    let mut moved = missing.clone();
                    moved.insert(at, field.clone());
                    out.push(Json::Object(moved.clone()));
                    moved.push(field.clone());
                    out.push(Json::Object(moved));
                }
            }
        }
    }
    out
}

#[test]
fn a_mistake_anywhere_in_a_drawing_is_judged_as_serde_judges_it() {
    let mut only_buffered = 0;
    let mut direct = 0;
    let mut refused = 0;
    for tag_at in [TagAt::First, TagAt::Last, TagAt::FirstButTypeLast] {
        let document = Json::of(&drawing(), tag_at);
        assert!(read_as_derived("the drawing", &document.text()).directly);
        let mut places = Vec::new();
        document.places(&mut Vec::new(), &mut places);
        for place in places {
            let mut changed = document.clone();
            for mistake in mistakes(&document.clone().at(&place).clone()) {
                *changed.at(&place) = mistake;
                let read = read_as_derived("a mistake", &changed.text());
                let count = match (read.directly, read.accepted) {
                    (true, _) => &mut direct,
                    (false, true) => &mut only_buffered,
                    (false, false) => &mut refused,
                };
                *count += 1;
            }
        }
    }
    assert!(
        direct > 1_000 && only_buffered > 10 && refused > 1_000,
        "{direct} read directly, {only_buffered} only buffered, {refused} refused"
    );
}

#[test]
fn groups_nest_as_deep_as_serde_reads_them() {
    let mut document = drawing();
    document["sources"][0]["generator"]["items"] = "the items".into();
    let text = Json::of(&document, TagAt::First).text();
    for contents in ["", r#"{"type":"trim","start":1e999}"#, r#"{"extra":1}"#] {
        for depth in [1, 30, 31, 32, 33, 34, 50, 60, 64, 100, 1_000] {
            let groups = r#"{"type":"group","items":["#.repeat(depth);
            let items = format!("[{groups}{contents}{}]", "]}".repeat(depth));
            let text = text.replace(r#""the items""#, &items);
            let read = read_as_derived(&format!("{depth} groups"), &text);
            assert_eq!(
                read.directly,
                contents.is_empty() && depth < crate::MAX_SHAPE_DEPTH
            );
        }
    }
}
