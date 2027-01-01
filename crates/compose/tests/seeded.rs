//! Seeded mistakes in the golden specs, found where they were made and repaired by their fixes.

use alpha2_compose::diagnose::{SpecOptions, diagnose_spec};
use alpha2_diagnose::{Applicability, Diagnostic, Fix, Path, Report, fix, read, write};
use serde_json::{Value, json};

const SEED: u64 = 0x5eed_c0de_5bec_0001;

const RUNS_PER_SPEC: usize = 3;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, count: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(count).expect("count")).expect("index")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    MisspeltField,
    OtherCaseField,
    WrongEnumValue,
    UnknownMedia,
    RemovedField,
    TrailingComma,
    CutText,
    CodeFence,
}

impl Class {
    const ALL: [Self; 8] = [
        Self::MisspeltField,
        Self::OtherCaseField,
        Self::WrongEnumValue,
        Self::UnknownMedia,
        Self::RemovedField,
        Self::TrailingComma,
        Self::CutText,
        Self::CodeFence,
    ];

    const fn fix(self) -> Option<Applicability> {
        match self {
            Self::OtherCaseField | Self::TrailingComma | Self::CodeFence => {
                Some(Applicability::Certain)
            }
            Self::MisspeltField | Self::WrongEnumValue | Self::UnknownMedia => {
                Some(Applicability::Likely)
            }
            Self::RemovedField | Self::CutText => None,
        }
    }

    const fn edits_text(self) -> bool {
        matches!(self, Self::TrailingComma | Self::CutText | Self::CodeFence)
    }
}

#[derive(Clone, Debug)]
enum Step {
    Key(String),
    Index(usize),
}

fn to_path(steps: &[Step]) -> Path {
    steps
        .iter()
        .fold(Path::root("spec"), |path, step| match step {
            Step::Key(key) => path.key(key.clone()),
            Step::Index(index) => path.index(*index),
        })
}

fn places(value: &Value, at: &mut Vec<Step>, out: &mut Vec<(Vec<Step>, Value)>) {
    out.push((at.clone(), value.clone()));
    match value {
        Value::Object(object) => {
            for (key, field) in object {
                at.push(Step::Key(key.clone()));
                places(field, at, out);
                at.pop();
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                at.push(Step::Index(index));
                places(item, at, out);
                at.pop();
            }
        }
        _ => {}
    }
}

fn at_mut<'a>(value: &'a mut Value, steps: &[Step]) -> &'a mut Value {
    steps.iter().fold(value, |value, step| match step {
        Step::Key(key) => &mut value[key.as_str()],
        Step::Index(index) => &mut value[*index],
    })
}

fn misspelt(name: &str) -> Option<String> {
    let mut chars: Vec<char> = name.chars().collect();
    if chars.len() < 4 {
        return None;
    }
    let middle = chars.len() / 2;
    if chars[middle] == chars[middle - 1] {
        chars.remove(middle);
    } else {
        chars.swap(middle, middle - 1);
    }
    Some(chars.into_iter().collect())
}

fn camel(name: &str) -> Option<String> {
    if !name.contains('_') {
        return None;
    }
    let mut out = String::new();
    let mut upper = false;
    for char in name.chars() {
        if char == '_' {
            upper = true;
        } else if upper {
            out.extend(char.to_uppercase());
            upper = false;
        } else {
            out.push(char);
        }
    }
    Some(out)
}

fn respelt(class: Class, key: &str) -> Option<String> {
    if class == Class::MisspeltField {
        misspelt(key)
    } else {
        camel(key)
    }
}

fn shape() -> Value {
    serde_json::from_str(include_str!("../src/compose-shape.json")).expect("shape JSON")
}

fn enum_values(shape: &Value) -> Vec<String> {
    let mut values = Vec::new();
    let mut stack = vec![shape];
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(object) => {
                if let Some(Value::String(constant)) = object.get("const") {
                    values.push(constant.clone());
                }
                if let Some(Value::Array(choices)) = object.get("enum") {
                    values.extend(choices.iter().filter_map(Value::as_str).map(str::to_owned));
                }
                stack.extend(object.values());
            }
            Value::Array(items) => stack.extend(items),
            _ => {}
        }
    }
    values
}

fn rename(value: &mut Value, steps: &[Step], to: &str) {
    let (Some(Step::Key(key)), parent) = (steps.last(), &steps[..steps.len() - 1]) else {
        return;
    };
    let Value::Object(object) = at_mut(value, parent) else {
        return;
    };
    let renamed: serde_json::Map<String, Value> = std::mem::take(object)
        .into_iter()
        .map(|(name, field)| (if name == *key { to.to_owned() } else { name }, field))
        .collect();
    *object = renamed;
}

fn key_of(steps: &[Step]) -> Option<&str> {
    match steps.last() {
        Some(Step::Key(key)) => Some(key),
        _ => None,
    }
}

fn eligible(class: Class, steps: &[Step], value: &Value, enums: &[String]) -> bool {
    match class {
        Class::MisspeltField | Class::OtherCaseField => {
            key_of(steps).is_some_and(|key| respelt(class, key).is_some())
        }
        Class::WrongEnumValue => {
            key_of(steps).is_some_and(|key| key != "path")
                && value.as_str().is_some_and(|text| {
                    enums.iter().any(|choice| choice == text)
                        && misspelt(text).is_some_and(|wrong| !enums.contains(&wrong))
                })
        }
        Class::UnknownMedia => key_of(steps) == Some("path") && value.is_string(),
        Class::RemovedField => key_of(steps).is_some(),
        Class::TrailingComma | Class::CutText | Class::CodeFence => false,
    }
}

struct Mistake {
    text: String,
    place: Option<Path>,
}

fn text_mistake(class: Class, text: &str, random: &mut Random) -> Option<Mistake> {
    let text = match class {
        Class::TrailingComma => {
            let closes: Vec<usize> = text
                .match_indices('\n')
                .map(|(at, _)| at)
                .filter(|&at| {
                    let rest = text[at..].trim_start();
                    (rest.starts_with('}') || rest.starts_with(']'))
                        && !text[..at].trim_end().ends_with(['{', '[', ','])
                })
                .collect();
            if closes.is_empty() {
                return None;
            }
            let mut broken = text.to_owned();
            broken.insert(closes[random.below(closes.len())], ',');
            broken
        }
        Class::CutText => {
            let mut at = text.len() / 10 + random.below(text.len() * 8 / 10);
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            text[..at].to_owned()
        }
        _ => format!("Here is the spec:\n```json\n{text}\n```\n"),
    };
    Some(Mistake { text, place: None })
}

fn make(class: Class, spec: &Value, random: &mut Random, enums: &[String]) -> Option<Mistake> {
    if class.edits_text() {
        let text = serde_json::to_string_pretty(spec).expect("writes");
        return text_mistake(class, &text, random);
    }
    let mut all = Vec::new();
    places(spec, &mut Vec::new(), &mut all);
    let candidates: Vec<&(Vec<Step>, Value)> = all
        .iter()
        .filter(|(steps, value)| eligible(class, steps, value, enums))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let (steps, value) = candidates[random.below(candidates.len())];
    let mut changed = spec.clone();
    let place = match class {
        Class::MisspeltField | Class::OtherCaseField => {
            let to = respelt(class, key_of(steps)?)?;
            rename(&mut changed, steps, &to);
            let mut place = steps[..steps.len() - 1].to_vec();
            place.push(Step::Key(to));
            to_path(&place)
        }
        Class::WrongEnumValue => {
            *at_mut(&mut changed, steps) = Value::from(misspelt(value.as_str()?)?);
            to_path(steps)
        }
        Class::UnknownMedia => {
            *at_mut(&mut changed, steps) = Value::from(format!("x{}", value.as_str()?));
            to_path(steps)
        }
        _ => {
            let parent = &steps[..steps.len() - 1];
            at_mut(&mut changed, parent)
                .as_object_mut()?
                .remove(key_of(steps)?);
            to_path(parent)
        }
    };
    Some(Mistake {
        text: serde_json::to_string_pretty(&changed).expect("writes"),
        place: Some(place),
    })
}

fn engine_accepts(text: &str, facts: &Value) -> bool {
    alpha2_compose::bind_json(text, "null", "{}")
        .is_ok_and(|bound| alpha2_compose::compile_json(&bound, &facts.to_string(), &[]).is_ok())
}

fn at_place(diagnostic: &Diagnostic, place: &Path) -> bool {
    diagnostic.is_error()
        && (diagnostic.path.starts_with(place)
            || place
                .parent()
                .is_some_and(|parent| diagnostic.path == parent))
}

fn around_place(diagnostic: &Diagnostic, place: &Path) -> bool {
    diagnostic.is_error()
        && !diagnostic.path.segments().is_empty()
        && place.starts_with(&diagnostic.path)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    At,
    Around,
    Missed,
}

fn located(report: &Report, mistake: &Mistake) -> Found {
    let Some(place) = &mistake.place else {
        let syntax = report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.is_error() && diagnostic.code.starts_with("syntax."));
        return if syntax { Found::At } else { Found::Missed };
    };
    if report.diagnostics.iter().any(|d| at_place(d, place)) {
        Found::At
    } else if report.diagnostics.iter().any(|d| around_place(d, place)) {
        Found::Around
    } else {
        Found::Missed
    }
}

fn first_fix_repairs(report: &Report, mistake: &Mistake, facts: &Value) -> (bool, bool) {
    let Some(place) = &mistake.place else {
        return (false, false);
    };
    let tree = read::json(&mistake.text, &Path::root("spec"))
        .tree
        .expect("reads");
    let first: Option<Fix> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| at_place(diagnostic, place))
        .flat_map(|diagnostic| &diagnostic.fixes)
        .next()
        .cloned()
        .map(|mut fix| {
            fix.applicability = Applicability::Certain;
            fix
        });
    let Some(first) = first else {
        return (false, false);
    };
    let applied = fix::apply(&tree, std::slice::from_ref(&first));
    let text = write::json(&applied.tree, &Path::root("spec")).0;
    (true, engine_accepts(&text, facts))
}

fn certain_repairs(mistake: &Mistake, original: &Value, options: &SpecOptions) -> bool {
    let mut fixing = options.clone();
    fixing.base.fix = true;
    let fixed = diagnose_spec(&mistake.text, &fixing);
    let (Some(text), true) = (fixed.fixed.as_deref(), fixed.valid) else {
        return false;
    };
    let root = Path::root("spec");
    let base = serde_json::to_string(original).expect("writes");
    match (read::json(text, &root).tree, read::json(&base, &root).tree) {
        (Some(fixed), Some(base)) => fixed.same_value(&base),
        _ => false,
    }
}

#[derive(Default, Debug)]
struct Tally {
    runs: usize,
    accepted: usize,
    located: usize,
    around: usize,
    with_fix: usize,
    repaired: usize,
}

#[test]
fn seeded_mistakes_in_specs_are_found_where_they_were_made() {
    let golden: Value =
        serde_json::from_str(include_str!("old-specs.golden.json")).expect("golden");
    let facts = golden["facts"].clone();
    let options: SpecOptions = serde_json::from_value(json!({"facts": facts})).expect("options");
    let enums = enum_values(&shape());
    let mut random = Random(SEED);
    let mut misses = Vec::new();
    let mut tallies: Vec<(Class, Tally)> = Class::ALL
        .iter()
        .map(|&class| (class, Tally::default()))
        .collect();
    for (index, case) in golden["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .enumerate()
    {
        let spec = &case["spec"];
        for _ in 0..RUNS_PER_SPEC {
            for (class, tally) in &mut tallies {
                let Some(mistake) = make(*class, spec, &mut random, &enums) else {
                    continue;
                };
                if !class.edits_text() && engine_accepts(&mistake.text, &facts) {
                    tally.accepted += 1;
                    continue;
                }
                tally.runs += 1;
                let report = diagnose_spec(&mistake.text, &options);
                match located(&report, &mistake) {
                    Found::At => tally.located += 1,
                    Found::Around => tally.around += 1,
                    Found::Missed => misses.push(format!(
                        "{class:?} in case {index} at {:?}: {report:#?}",
                        mistake.place.as_ref().map(ToString::to_string)
                    )),
                }
                match class.fix() {
                    Some(Applicability::Certain) => {
                        tally.with_fix += 1;
                        if certain_repairs(&mistake, spec, &options) {
                            tally.repaired += 1;
                        } else {
                            misses.push(format!("{class:?} in case {index}: no certain repair"));
                        }
                    }
                    Some(Applicability::Likely) => {
                        let (with_fix, repaired) = first_fix_repairs(&report, &mistake, &facts);
                        tally.with_fix += usize::from(with_fix);
                        tally.repaired += usize::from(repaired);
                    }
                    None => {}
                }
            }
        }
    }
    for (class, tally) in &tallies {
        println!(
            "{class:?}: {} runs ({} accepted, not mistakes), {} at the place, {} around it, {} \
             with a fix, {} repaired",
            tally.runs, tally.accepted, tally.located, tally.around, tally.with_fix, tally.repaired
        );
    }
    assert!(
        misses.is_empty(),
        "{} misses:\n{}",
        misses.len(),
        misses.join("\n")
    );
}

const SECOND: i64 = 120_000;
const FRAME: i64 = SECOND / 30;
const SPED_FRAME: i64 = FRAME * 8 / 3;

fn half_seconds(random: &mut Random, most: usize) -> f64 {
    f64::from(u32::try_from(random.below(most) + 1).expect("small")) / 2.0
}

fn gapless_node(random: &mut Random, depth: usize) -> Value {
    let duration = half_seconds(random, 6);
    match random.below(if depth == 0 { 6 } else { 9 }) {
        0 => json!({"type": "media", "path": "a.mp4"}),
        1 => json!({"type": "media", "path": "a.mp4", "duration": duration}),
        2 => json!({"type": "media", "path": "a.mp4", "duration": duration, "reverse": true}),
        3 => json!({"type": "media", "path": "a.mp4", "duration": 1.5, "when_long": "stretch"}),
        4 => json!({"type": "media", "path": "a.mp4", "trim_start": 1, "trim_end": 2.5}),
        5 => json!({"type": "color", "color": "#ff0000", "duration": duration}),
        6 => json!({"type": "stack", "children": [gapless_node(random, depth - 1)]}),
        7 => json!({"type": "mask", "shapes": [{"shape": "ellipse"}],
            "content": gapless_node(random, 0)}),
        _ => {
            let count = random.below(3) + 1;
            let children = (0..count)
                .map(|_| gapless_node(random, depth - 1))
                .collect::<Vec<_>>();
            json!({"type": "sequence", "children": children})
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Nothing,
    Color,
    VideoAt(i64),
}

fn shown(project: &alpha2_model::Project, first: usize, time: i64) -> Shown {
    let time = alpha2_time::MediaTime::from_ticks(time);
    let video = |clip: &alpha2_model::Clip| {
        project.sources.iter().any(|source| {
            source.id == clip.source_id && source.kind == alpha2_model::MediaKind::Video
        })
    };
    let matte = |clip: &alpha2_model::Clip| {
        project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .any(|other| {
                other
                    .matte
                    .as_ref()
                    .is_some_and(|matte| matte.source == clip.id)
            })
    };
    let found = project.timeline.tracks[first..]
        .iter()
        .flat_map(|track| &track.clips)
        .find(|clip| clip.timeline_range.contains(time) && !matte(clip));
    let Some(clip) = found else {
        return Shown::Nothing;
    };
    if !video(clip) {
        return Shown::Color;
    }
    let source_time = alpha2_eval::picture_source_time(
        clip.timeline_range,
        clip.source_range,
        &clip.time_map,
        project.settings.frame_rate,
        time,
    );
    Shown::VideoAt(source_time.expect("a time inside the clip").ticks())
}

#[test]
fn a_cell_of_a_longest_grid_goes_on_from_what_it_plays_alone() {
    let facts = json!({"media": {"a.mp4": {"width": 1280, "height": 720, "has_audio": true,
        "frame_rate": {"num": 30, "den": 1}, "duration_ticks": 4 * SECOND}}});
    let compiled = |spec: &Value| -> alpha2_model::Project {
        let text = alpha2_compose::compile_json(&spec.to_string(), &facts.to_string(), &[])
            .unwrap_or_else(|error| panic!("{spec}: {error}"));
        let compiled: Value = serde_json::from_str(&text).expect("JSON");
        serde_json::from_value(compiled["project"].clone()).expect("a project")
    };
    let mut random = Random(SEED);
    for _ in 0..400 {
        let cell = gapless_node(&mut random, 3);
        let alone = compiled(&json!({"body": cell}));
        let own = alone
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .map(|clip| clip.timeline_range.end().ticks())
            .max()
            .expect("a clip");
        let tenths = own * 10 / SECOND + i64::try_from(random.below(40)).expect("small");
        let end = tenths * SECOND / 10;
        let longest = f64::from(i32::try_from(tenths).expect("small")) / 10.0;
        for length in ["longest_freeze", "longest_loop"] {
            let grid = compiled(
                &json!({"body": {"type": "grid", "length": length, "children": [
                {"type": "color", "duration": longest},
                cell]}}),
            );
            for time in (0..end).step_by(usize::try_from(FRAME).expect("small")) {
                let (same, apart) = match time {
                    time if time < own => (time, 1),
                    _ if length == "longest_freeze" => (own - FRAME, SPED_FRAME),
                    time => (time % own, 1),
                };
                let (found, wanted) = (shown(&grid, 1, time), shown(&alone, 0, same));
                let close = match (found, wanted) {
                    (Shown::VideoAt(found), Shown::VideoAt(wanted)) => {
                        (found - wanted).abs() <= apart
                    }
                    (found, wanted) => found == wanted && found != Shown::Nothing,
                };
                assert!(
                    close,
                    "{length} at {time} of {end}: {found:?}, not {wanted:?}: {cell}"
                );
            }
        }
    }
}

fn layered_node(random: &mut Random, depth: usize) -> Value {
    let duration = half_seconds(random, 5) + 1.0;
    match random.below(if depth == 0 { 5 } else { 11 }) {
        0 => json!({"type": "media", "path": "a.mp4", "duration": duration}),
        1 => json!({"type": "media", "path": "a.mp4", "duration": duration, "reverse": true}),
        2 => json!({"type": "media", "path": "a.mp4", "duration": duration, "trim_end": 0.5}),
        3 => json!({"type": "media", "path": "a.mp4", "duration": duration, "trim_end": 1.2,
            "when_short": "loop", "exit": {"type": "slide", "duration": 0.4}}),
        4 => json!({"type": "color", "color": "#ff0000", "duration": duration}),
        5 => json!({"type": "stack", "children": [layered_node(random, depth - 1),
            {"type": "color", "color": "#00ff00", "inset": 40, "at": 0.3, "duration": 1}]}),
        6 => json!({"type": "mask", "shapes": [{"shape": "ellipse"}],
            "content": layered_node(random, 0)}),
        7 => json!({"type": "stack", "enter": {"type": "fade", "duration": 0.7},
            "children": [layered_node(random, depth - 1), layered_node(random, 0)]}),
        8 => json!({"type": "stack", "children": [layered_node(random, depth - 1),
            {"type": "adjustment", "effects": [{"effect": "invert"}], "duration": 1}]}),
        _ => {
            let children = (0..random.below(2) + 2)
                .map(|_| layered_node(random, depth - 1))
                .collect::<Vec<_>>();
            json!({"type": "sequence", "children": children,
                "transition": {"type": "crossfade", "duration": 0.5}})
        }
    }
}

#[derive(Debug)]
struct Drawn {
    of: String,
    source_time: i64,
    placed: Vec<f32>,
    matted: bool,
    composed: bool,
}

impl Drawn {
    fn is_like(&self, other: &Self) -> bool {
        let near = |(a, b): (&f32, &f32)| (a - b).abs() < 1e-3;
        self.of == other.of
            && self.source_time.abs_diff(other.source_time) <= 2
            && self.matted == other.matted
            && self.placed.iter().zip(&other.placed).all(near)
    }
}

fn drawn(
    (project, index): &(alpha2_model::Project, alpha2_eval::ActiveIndex),
    time: i64,
) -> Vec<Drawn> {
    let time = alpha2_time::MediaTime::from_ticks(time);
    let frame = alpha2_eval::evaluate(project, index, time).expect("evaluates");
    let clips = frame.visual.iter().filter(|clip| clip.drawn);
    clips
        .map(|clip| {
            let mut sources = project.sources.iter();
            let source = sources.find(|source| source.id == *clip.source_id);
            let source = source.expect("a source");
            let visual = clip.visual.as_ref().expect("a picture");
            Drawn {
                of: format!(
                    "{:?} {} {:?}",
                    source.kind, source.locator, source.generator
                ),
                source_time: clip.source_time.ticks(),
                placed: vec![
                    visual.opacity,
                    visual.position.x,
                    visual.position.y,
                    visual.scale.x,
                    visual.scale.y,
                ],
                matted: clip.matte.is_some(),
                composed: clip.source_composition.is_some(),
            }
        })
        .collect()
}

fn heard(project: &alpha2_model::Project, time: i64) -> Vec<(String, i64)> {
    let time = alpha2_time::MediaTime::from_ticks(time);
    let clips = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips);
    let mut heard = clips
        .filter(|clip| {
            clip.timeline_range.contains(time)
                && !clip.audio.muted
                && !matches!(clip.time_map, alpha2_model::TimeMap::Freeze { .. })
        })
        .filter_map(|clip| {
            let mut sources = project.sources.iter();
            let source = sources.find(|source| source.id == clip.source_id)?;
            source.is_audible().then(|| {
                let (map, rate) = (&clip.time_map, project.settings.frame_rate);
                let at = alpha2_eval::picture_source_time(
                    clip.timeline_range,
                    clip.source_range,
                    map,
                    rate,
                    time,
                );
                (
                    source.locator.clone(),
                    at.map_or(0, alpha2_time::MediaTime::ticks),
                )
            })
        })
        .collect::<Vec<_>>();
    heard.sort();
    heard
}

#[test]
fn joined_scenes_show_outside_their_joins_what_each_shows_alone() {
    let facts = json!({"media": {"a.mp4": {"width": 1280, "height": 720, "has_audio": true,
        "frame_rate": {"num": 30, "den": 1}, "duration_ticks": 4 * SECOND}}})
    .to_string();
    let compiled = |children: &[Value]| {
        let spec = json!({"body": {"type": "sequence", "children": children,
            "transition": {"type": "crossfade", "duration": 0.5}}});
        let text = alpha2_compose::compile_json(&spec.to_string(), &facts, &[])
            .unwrap_or_else(|error| panic!("{spec}: {error}"));
        let compiled: Value = serde_json::from_str(&text).expect("JSON");
        let project: alpha2_model::Project =
            serde_json::from_value(compiled["project"].clone()).expect("a project");
        let index = alpha2_eval::ActiveIndex::build(&project).expect("a valid project");
        (project, index)
    };
    let overlap = SECOND / 2;
    let mut random = Random(SEED);
    let mut compared = 0;
    for _ in 0..150 {
        let scenes = (0..random.below(3) + 2)
            .map(|_| layered_node(&mut random, 2))
            .collect::<Vec<_>>();
        let joined = compiled(&scenes);
        let mut start = 0;
        let mut leaving = None;
        for (position, scene) in scenes.iter().enumerate() {
            let alone = compiled(std::slice::from_ref(scene));
            let tracks = alone.0.timeline.tracks.iter();
            let ends = tracks.flat_map(|track| &track.clips);
            let ends = ends.map(|clip| clip.timeline_range.end().ticks());
            let length = ends.max().expect("a clip");
            let is_last = position + 1 == scenes.len();
            for time in (0..length).step_by(usize::try_from(FRAME).expect("small")) {
                let into = position > 0 && time < overlap;
                let out = !is_last && time >= length - overlap;
                if !out {
                    let mut wanted = heard(&alone.0, time);
                    if let Some((project, from)) = leaving.as_ref().filter(|_| into) {
                        wanted.extend(heard(project, time + from));
                        wanted.sort();
                    }
                    let found = heard(&joined.0, start + time);
                    assert_eq!(found, wanted, "{position} at {time}: {scenes:?}");
                }
                if into || out {
                    continue;
                }
                let (found, wanted) = (drawn(&joined, start + time), drawn(&alone, time));
                if found.iter().any(|drawn| drawn.composed) {
                    continue;
                }
                let same = found.len() == wanted.len()
                    && found.iter().zip(&wanted).all(|(a, b)| a.is_like(b));
                assert!(
                    same,
                    "{position} at {time}: {found:#?}, not {wanted:#?}: {scenes:?}"
                );
                compared += 1;
            }
            start += length - overlap;
            leaving = Some((alone.0, length - overlap));
        }
    }
    assert!(compared > 20_000, "{compared}");
}
