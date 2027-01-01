use serde_json::{Value, json};

use super::{SECOND, facts, project};
use crate::compile_json;

const START: i64 = 31 * SECOND + 2 * SECOND / 5;
const END: i64 = START + 3 * SECOND;

fn late_facts(start: Option<i64>) -> Value {
    let mut facts = facts();
    for (file, like) in [("late.ts", "wide.mp4"), ("late.mp3", "music.m4a")] {
        let mut late = facts["media"][like].clone();
        late["duration_ticks"] = json!(END);
        if let Some(start) = start {
            late["start_ticks"] = json!(start);
        }
        facts["media"][file] = late;
    }
    facts
}

fn compile(spec: &Value, start: Option<i64>) -> Result<alpha2_model::Project, String> {
    let compiled = compile_json(&spec.to_string(), &late_facts(start).to_string(), &[])
        .map_err(|error| error.to_string())?;
    Ok(project(&serde_json::from_str(&compiled).expect("JSON")))
}

fn read_of(project: &alpha2_model::Project, file: &str) -> [i64; 4] {
    let source = project
        .sources
        .iter()
        .find(|source| source.locator == file)
        .expect("the file is a source");
    let clip = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .find(|clip| clip.source_id == source.id)
        .expect("the file is placed");
    [clip.source_range, clip.timeline_range]
        .map(|range| [range.start().ticks(), range.end().ticks()])
        .concat()
        .try_into()
        .expect("four ticks")
}

fn beside_a_title(sound: &Value) -> Value {
    json!({"body": {"type": "text", "text": "A", "duration": 3}, "audio": [sound]})
}

#[test]
fn a_file_that_starts_late_plays_from_its_first_moment() {
    let media = |fields: Value| {
        let mut node = json!({"type": "media", "path": "late.ts"});
        for (name, value) in fields.as_object().expect("fields") {
            node[name] = value.clone();
        }
        json!({"body": node})
    };
    let sound = json!({"type": "audio", "path": "late.mp3"});
    let music = json!({"type": "music_bed", "path": "late.mp3"});
    for (spec, file, read) in [
        (media(json!({})), "late.ts", [START, END, 0, 3 * SECOND]),
        (
            media(json!({"trim_end": 32.4})),
            "late.ts",
            [START, START + SECOND, 0, SECOND],
        ),
        (
            media(json!({"trim_start": 0, "trim_end": 2})),
            "late.ts",
            [0, 2 * SECOND, 0, 2 * SECOND],
        ),
        (media(json!({"trim_start": 0})), "late.ts", [0, END, 0, END]),
        (
            beside_a_title(&sound),
            "late.mp3",
            [START, END, 0, 3 * SECOND],
        ),
        (
            beside_a_title(&music),
            "late.mp3",
            [START, END, 0, 3 * SECOND],
        ),
    ] {
        let compiled = compile(&spec, Some(START)).expect("compiles");
        assert_eq!(read_of(&compiled, file), read, "{spec}");
    }
    let whole = compile(&media(json!({})), None).expect("compiles");
    assert_eq!(read_of(&whole, "late.ts"), [0, END, 0, END]);
}

#[test]
fn slides_fitted_to_a_late_file_last_as_long_as_it_plays() {
    let spec = json!({"body": {"type": "slideshow", "fit_to": "late.mp3", "transition": "cut",
        "items": ["slides/01.jpg", "slides/02.jpg"]}});
    let compiled = compile(&spec, Some(START)).expect("compiles");
    let end = compiled
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .map(|clip| clip.timeline_range.end().ticks())
        .max();
    assert_eq!(end, Some(3 * SECOND));
}

#[test]
fn a_range_before_a_late_files_first_moment_and_a_broken_start_are_refused() {
    let early = json!({"body": {"type": "media", "path": "late.ts", "trim_end": 10}});
    assert_eq!(
        compile(&early, Some(START)).expect_err("nothing to play"),
        "spec.body: it plays nothing: it ends at 10 s of the file, not after its first picture or \
         sound (31.4 s)"
    );
    let whole = json!({"body": {"type": "media", "path": "late.ts"}});
    for start in [-1, END] {
        let error = compile(&whole, Some(start)).expect_err("refused");
        assert!(
            error.starts_with("spec.body.path: the facts give"),
            "{error}"
        );
    }
}
