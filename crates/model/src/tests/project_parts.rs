use super::{PARSED_PARTS, VALIDATIONS};
use crate::{
    LeftOut, MAX_PROJECT_JSON_BYTES, ModelError, Project, ProjectLoadError, ProjectPart,
    ProjectParts, ProjectPartsError,
};
use serde_json::{Value, json};
use std::path::Path;

struct Sent {
    key: u64,
    json: String,
    left_out: Vec<LeftOut>,
}

#[derive(Default)]
struct Cutter {
    parts: Vec<Sent>,
}

impl Cutter {
    fn cut(&mut self, project: &Value) -> (String, Vec<LeftOut>) {
        let mut project = project.clone();
        let mut left_out = Vec::new();
        for place in ["/sources", "/effect_resources", "/compositions", "/data"] {
            self.cut_list(&mut project, place, &mut left_out);
        }
        let tracks = project
            .pointer("/timeline/tracks")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        for track in 0..tracks {
            let place = format!("/timeline/tracks/{track}/clips");
            self.cut_list(&mut project, &place, &mut left_out);
        }
        (project.to_string(), left_out)
    }

    fn cut_list(&mut self, from: &mut Value, place: &str, left_out: &mut Vec<LeftOut>) {
        let Some(list) = from.pointer_mut(place).and_then(Value::as_array_mut) else {
            return;
        };
        for (index, mut element) in std::mem::take(list).into_iter().enumerate() {
            let mut inner = Vec::new();
            let nested: &[&str] = match place {
                "/sources" => &["/generator/items"],
                "/compositions" => &["/nodes"],
                "/nodes" => &["/op/generator/items"],
                "/generator/items" | "/op/generator/items" | "/items" => &["/items"],
                _ => &[],
            };
            for place in nested {
                self.cut_list(&mut element, place, &mut inner);
            }
            let key = u64::try_from(self.parts.len()).expect("a key");
            self.parts.push(Sent {
                key,
                json: element.to_string(),
                left_out: inner,
            });
            left_out.push(LeftOut {
                place: place.to_owned(),
                index,
                key,
            });
        }
    }

    fn parts(&self) -> Vec<ProjectPart<'_>> {
        self.parts
            .iter()
            .map(|part| ProjectPart {
                key: part.key,
                json: &part.json,
                left_out: &part.left_out,
            })
            .collect()
    }
}

fn left_out(place: &str, index: usize, key: u64) -> LeftOut {
    LeftOut {
        place: place.to_owned(),
        index,
        key,
    }
}

fn part(key: u64, json: &str) -> ProjectPart<'_> {
    ProjectPart {
        key,
        json,
        left_out: &[],
    }
}

fn collect_projects(value: &Value, into: &mut Vec<Value>) {
    match value {
        Value::Object(fields) => {
            if ["schema_version", "sources", "timeline"]
                .iter()
                .all(|field| fields.contains_key(*field))
            {
                into.push(value.clone());
            }
            fields
                .values()
                .for_each(|field| collect_projects(field, into));
        }
        Value::Array(items) => items.iter().for_each(|item| collect_projects(item, into)),
        _ => {}
    }
}

fn fixture_projects(directory: &Path, into: &mut Vec<Value>) {
    for entry in std::fs::read_dir(directory).expect("a fixture directory") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            fixture_projects(&path, into);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "json")
            && let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            collect_projects(&super::shared_corpora::expand_repeats(value), into);
        }
    }
}

#[test]
fn every_project_fixture_loads_from_its_parts_as_from_its_text() {
    let mut projects = Vec::new();
    fixture_projects(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests"),
        &mut projects,
    );
    let (mut accepted, mut nested) = (0, 0);
    for value in &projects {
        let text = value.to_string();
        let mut cutter = Cutter::default();
        let (skeleton, left_out) = cutter.cut(value);
        let loaded = ProjectParts::load(None, &skeleton, &left_out, &cutter.parts());
        match (Project::from_json(&text), loaded) {
            (Ok(whole), Ok(parts)) => {
                assert_eq!(**parts.project(), whole);
                let again = ProjectParts::load(Some(&parts), &skeleton, &left_out, &[])
                    .expect("every part is kept");
                assert_eq!(**again.project(), whole);
                accepted += 1;
                nested += cutter
                    .parts
                    .iter()
                    .filter(|part| !part.left_out.is_empty())
                    .count();
            }
            (Err(_), Err(_)) => {}
            (whole, parts) => panic!(
                "text: {:?}, parts: {:?}\n{text}",
                whole.err(),
                parts.err().map(|error| error.to_string())
            ),
        }
    }
    assert!(accepted > 100, "{accepted} projects of {}", projects.len());
    assert!(nested > 50, "{nested} parts with parts");
}

fn clip(id: &str, start: i64) -> Value {
    json!({ "id": id, "source_id": "drawing",
        "timeline_range": { "start": start, "end": start + 10 },
        "source_range": { "start": 0, "end": 10 } })
}

fn rectangle(width: f64) -> Value {
    json!({ "type": "rectangle",
        "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
        "size": { "mode": "constant", "value": { "x": width, "y": 0.5 } } })
}

fn document() -> Value {
    json!({ "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
        "sources": [{ "id": "drawing", "kind": "generated", "generator": { "type": "shapes", "items": [
            { "type": "group", "items": [rectangle(0.1), rectangle(0.2)] },
            rectangle(0.3)
        ] } }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video",
            "clips": [clip("a", 0), clip("b", 10), clip("c", 20)] }] },
        "data": [{ "id": "words", "anchor": { "type": "timeline" }, "kind": "words",
            "words": [{ "start": 0, "end": 10, "text": "hi" }] }] })
}

fn loaded() -> (ProjectParts, String, Vec<LeftOut>, Cutter) {
    let mut cutter = Cutter::default();
    let (skeleton, left_out) = cutter.cut(&document());
    let parts = ProjectParts::load(None, &skeleton, &left_out, &cutter.parts()).expect("loads");
    (parts, skeleton, left_out, cutter)
}

fn at<'a>(left_out: &'a mut [LeftOut], place: &str, index: usize) -> &'a mut LeftOut {
    left_out
        .iter_mut()
        .find(|part| part.place == place && part.index == index)
        .expect("a left out part")
}

#[test]
fn a_changed_clip_is_the_only_part_parsed() {
    let (before, skeleton, mut left_out, cutter) = loaded();
    let old = at(&mut left_out, "/timeline/tracks/0/clips", 1).key;
    at(&mut left_out, "/timeline/tracks/0/clips", 1).key = 100;
    let moved = clip("b", 12).to_string();
    PARSED_PARTS.set(0);
    VALIDATIONS.set(0);
    let after = ProjectParts::load(Some(&before), &skeleton, &left_out, &[part(100, &moved)])
        .expect_err("the moved clip overlaps");
    assert!(matches!(
        after,
        ProjectPartsError::Load(ProjectLoadError::InvalidProject(
            ModelError::OverlappingClips { .. }
        ))
    ));
    let renamed = clip("d", 10).to_string();
    let after = ProjectParts::load(Some(&before), &skeleton, &left_out, &[part(100, &renamed)])
        .expect("loads");
    assert_eq!((PARSED_PARTS.get(), VALIDATIONS.get()), (2, 2));
    let mut expected = document();
    expected["timeline"]["tracks"][0]["clips"][1] = clip("d", 10);
    assert_eq!(
        **after.project(),
        Project::from_json(&expected.to_string()).expect("a project")
    );
    assert!(after.holds(100) && !after.holds(old));
    assert!(before.holds(old) && !before.holds(100));
    let kept = cutter.parts.iter().filter(|part| after.holds(part.key));
    assert_eq!(kept.count(), cutter.parts.len() - 1);
}

#[test]
fn parts_inside_a_kept_part_stay_known_where_it_moves() {
    let (before, skeleton, mut parts, cutter) = loaded();
    let mut with_second = serde_json::from_str::<Value>(&skeleton).expect("JSON");
    with_second["sources"] = json!([{ "id": "first", "kind": "generated",
        "generator": { "type": "shapes", "items": [] } }]);
    at(&mut parts, "/sources", 0).index = 1;
    let moved = ProjectParts::load(Some(&before), &with_second.to_string(), &parts, &[])
        .expect("the drawing moves behind another source");
    let drawing = cutter
        .parts
        .iter()
        .find(|part| part.json.contains("drawing") && !part.left_out.is_empty())
        .expect("the source");
    let group = &drawing.left_out[0];
    let group_part = cutter
        .parts
        .iter()
        .find(|part| part.key == group.key)
        .expect("the group");
    let changed = rectangle(0.9).to_string();
    let in_group = [
        left_out("/items", 0, 200),
        left_out("/items", 1, group_part.left_out[1].key),
    ];
    let in_source = [
        left_out("/generator/items", 0, 201),
        drawing.left_out[1].clone(),
    ];
    at(&mut parts, "/sources", 1).key = 202;
    PARSED_PARTS.set(0);
    let edited = ProjectParts::load(
        Some(&moved),
        &with_second.to_string(),
        &parts,
        &[
            part(200, &changed),
            ProjectPart {
                key: 201,
                json: &group_part.json,
                left_out: &in_group,
            },
            ProjectPart {
                key: 202,
                json: &drawing.json,
                left_out: &in_source,
            },
        ],
    )
    .expect("one shape in the group changes");
    assert_eq!(PARSED_PARTS.get(), 3);
    let mut expected = document();
    expected["sources"][0]["generator"]["items"][0]["items"][0] = rectangle(0.9);
    let first = with_second["sources"][0].clone();
    expected["sources"]
        .as_array_mut()
        .expect("sources")
        .insert(0, first);
    assert_eq!(
        **edited.project(),
        Project::from_json(&expected.to_string()).expect("a project")
    );
}

#[test]
fn a_part_that_does_not_fit_is_refused() {
    let (before, skeleton, left, cutter) = loaded();
    let refusal = |changed: &dyn Fn(&mut Vec<LeftOut>), parts: &[ProjectPart<'_>]| {
        let mut left = left.clone();
        changed(&mut left);
        ProjectParts::load(Some(&before), &skeleton, &left, parts)
            .expect_err("refused")
            .to_string()
    };
    let clips = "/timeline/tracks/0/clips";
    let data = left
        .iter()
        .find(|part| part.place == "/data")
        .expect("a data set")
        .key;
    assert_eq!(
        refusal(&|left| at(left, clips, 0).key = 900, &[]),
        "the project part 900 is not known"
    );
    assert_eq!(
        refusal(&|left| at(left, clips, 0).key = data, &[]),
        "no project part fits at /timeline/tracks/0/clips/0"
    );
    for (place, index) in [
        ("/timeline/tracks/1/clips", 0),
        ("/timeline/tracks/x/clips", 0),
        ("/name", 0),
        ("/nodes", 0),
        ("/data", 0),
        ("/data", 2),
    ] {
        assert_eq!(
            refusal(&|left| left.push(left_out(place, index, data)), &[]),
            format!("no project part fits at {place}/{index}")
        );
    }
    let endless = r#"{ "type": "group", "items": [] }"#;
    let itself = [left_out("/items", 0, 300)];
    let source = cutter
        .parts
        .iter()
        .find(|part| part.json.contains("drawing") && !part.left_out.is_empty())
        .expect("the source");
    let items = [left_out("/generator/items", 0, 300)];
    assert_eq!(
        refusal(
            &|left| at(left, "/sources", 0).key = 301,
            &[
                ProjectPart {
                    key: 300,
                    json: endless,
                    left_out: &itself,
                },
                ProjectPart {
                    key: 301,
                    json: &source.json,
                    left_out: &items,
                },
            ]
        ),
        "no project part fits at /items/0"
    );
}

#[test]
fn the_size_cap_counts_the_complete_text() {
    let (_, skeleton, left, cutter) = loaded();
    let parts = cutter.parts();
    let largest = parts
        .iter()
        .find(|part| part.json.contains("\"hi\""))
        .expect("the data set");
    let complete = document().to_string().len();
    let padded = |spaces: usize| format!("{}{}", largest.json, " ".repeat(spaces));
    let with = |json: &str| {
        let parts = parts
            .iter()
            .map(|part| ProjectPart {
                json: if part.key == largest.key {
                    json
                } else {
                    part.json
                },
                ..*part
            })
            .collect::<Vec<_>>();
        ProjectParts::load(None, &skeleton, &left, &parts)
    };
    let fits = MAX_PROJECT_JSON_BYTES - complete;
    let full = with(&padded(fits)).expect("exactly the cap");
    assert!(matches!(
        with(&padded(fits + 1)),
        Err(ProjectPartsError::Load(ProjectLoadError::TooLarge { .. }))
    ));
    assert!(ProjectParts::load(Some(&full), &skeleton, &left, &[]).is_ok());
    assert!(matches!(
        ProjectParts::load(Some(&full), &format!("{skeleton} "), &left, &[]),
        Err(ProjectPartsError::Load(ProjectLoadError::TooLarge { .. }))
    ));
}

#[test]
fn list_limits_hold_for_elements_that_arrive_as_parts() {
    let mut project = document();
    let words = project["data"][0].clone();
    project["data"] = (0..=crate::MAX_DATA_SETS)
        .map(|index| {
            let mut set = words.clone();
            set["id"] = json!(format!("d{index}"));
            set
        })
        .collect();
    let mut cutter = Cutter::default();
    let (skeleton, left_out) = cutter.cut(&project);
    let error = ProjectParts::load(None, &skeleton, &left_out, &cutter.parts())
        .expect_err("one set too many");
    assert!(
        matches!(&error, ProjectPartsError::Load(ProjectLoadError::Json(error))
            if error.to_string().starts_with("invalid length 1025, expected a")),
        "{error}"
    );
}

#[test]
fn nesting_is_judged_as_in_the_complete_text() {
    let nested = |levels: usize| {
        let mut params = json!({ "text": "]]]\"{{{" });
        for _ in 1..levels {
            params = json!([params]);
        }
        let mut project = document();
        project["sources"].as_array_mut().expect("sources").push(
            json!({ "id": "stem", "kind": "audio", "locator": "stem.wav",
                "made_by": { "processor": "com.example.stems", "version": 1,
                    "params": { "deep": params } } }),
        );
        project
    };
    let mut accepted = Vec::new();
    for levels in 110..130 {
        let project = nested(levels);
        let mut cutter = Cutter::default();
        let (skeleton, left_out) = cutter.cut(&project);
        let parts = ProjectParts::load(None, &skeleton, &left_out, &cutter.parts()).is_ok();
        assert_eq!(
            parts,
            Project::from_json(&project.to_string()).is_ok(),
            "{levels} levels"
        );
        if parts {
            accepted.push(levels);
        }
    }
    assert_eq!(accepted, (110..=122).collect::<Vec<_>>());
}
