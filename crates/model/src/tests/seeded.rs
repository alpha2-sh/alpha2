//! Seeded mistakes in valid documents, found where they were made and repaired by their fixes.

use alpha2_diagnose::{Applicability, Diagnostic, Fix, Path, Report, fix, read};
use serde_json::Value;

use super::shared_corpora::expand_repeats;
use crate::diagnose::{DiagnoseOptions, diagnose_project};

const SEED: u64 = 0x5eed_d1a6_0057_1c00;

const LARGEST_SEEDED_DOCUMENT: usize = 256 * 1024;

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
    BareValue,
    SecondsForTicks,
    WrongEnumValue,
    UnknownId,
    RemovedField,
    TrailingComma,
    CutText,
    CodeFence,
}

impl Class {
    const ALL: [Self; 10] = [
        Self::MisspeltField,
        Self::OtherCaseField,
        Self::BareValue,
        Self::SecondsForTicks,
        Self::WrongEnumValue,
        Self::UnknownId,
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
            Self::MisspeltField
            | Self::BareValue
            | Self::SecondsForTicks
            | Self::WrongEnumValue
            | Self::UnknownId => Some(Applicability::Likely),
            Self::RemovedField | Self::CutText => None,
        }
    }
}

#[derive(Clone, Debug)]
enum Step {
    Key(String),
    Index(usize),
}

fn to_path(steps: &[Step]) -> Path {
    let mut path = Path::root("project");
    for step in steps {
        path = match step {
            Step::Key(key) => path.key(key.clone()),
            Step::Index(index) => path.index(*index),
        };
    }
    path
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

fn respelt(class: Class, key: &str) -> Option<String> {
    if class == Class::MisspeltField {
        misspelt(key)
    } else {
        camel(key)
    }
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

fn fields_with_any_key() -> Vec<String> {
    let shape: Value =
        serde_json::from_str(include_str!("../project-shape.json")).expect("shape JSON");
    let mut names = Vec::new();
    let mut stack = vec![&shape];
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(object) => {
                if let Some(Value::Object(properties)) = object.get("properties") {
                    for (name, property) in properties {
                        let open = |schema: &Value| {
                            schema
                                .get("additionalProperties")
                                .is_some_and(Value::is_object)
                                || schema
                                    .get("$ref")
                                    .and_then(Value::as_str)
                                    .and_then(|reference| reference.strip_prefix("#/$defs/"))
                                    .and_then(|name| shape["$defs"].get(name))
                                    .is_some_and(|definition| {
                                        definition
                                            .get("additionalProperties")
                                            .is_some_and(Value::is_object)
                                    })
                        };
                        if open(property) && !names.contains(name) {
                            names.push(name.clone());
                        }
                    }
                }
                stack.extend(object.values());
            }
            Value::Array(items) => stack.extend(items),
            _ => {}
        }
    }
    names
}

fn enum_values() -> Vec<String> {
    let shape: Value =
        serde_json::from_str(include_str!("../project-shape.json")).expect("shape JSON");
    let mut values = Vec::new();
    let mut stack = vec![&shape];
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

struct Mistake {
    text: String,
    place: Option<Path>,
}

fn is_key(steps: &[Step], open: &[String]) -> Option<String> {
    let Some(Step::Key(key)) = steps.last() else {
        return None;
    };
    let parent_open = matches!(
        steps.len().checked_sub(2).map(|at| &steps[at]),
        Some(Step::Key(parent)) if open.contains(parent)
    );
    (!parent_open).then(|| key.clone())
}

fn text_mistake(class: Class, text: &str, random: &mut Random) -> Option<Mistake> {
    match class {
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
            let at = closes[random.below(closes.len())];
            let mut broken = text.to_owned();
            broken.insert(at, ',');
            Some(Mistake {
                text: broken,
                place: None,
            })
        }
        Class::CutText => {
            let mut at = text.len() / 10 + random.below(text.len() * 8 / 10);
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            Some(Mistake {
                text: text[..at].to_owned(),
                place: None,
            })
        }
        Class::CodeFence => Some(Mistake {
            text: format!("Here is the project:\n```json\n{text}\n```\n"),
            place: None,
        }),
        _ => None,
    }
}

fn eligible(
    class: Class,
    steps: &[Step],
    value: &Value,
    open: &[String],
    enums: &[String],
) -> bool {
    match class {
        Class::MisspeltField | Class::OtherCaseField => {
            is_key(steps, open).is_some_and(|key| respelt(class, &key).is_some())
        }
        Class::BareValue => value.as_object().is_some_and(|object| {
            object.len() == 2
                && object.get("value").is_some_and(Value::is_number)
                && (object.get("mode") == Some(&Value::from("constant"))
                    || object.get("type") == Some(&Value::from("float")))
        }),
        Class::SecondsForTicks => {
            let range = steps.len() >= 2
                && matches!(&steps[steps.len() - 2],
                    Step::Key(key) if key == "timeline_range" || key == "source_range");
            range && value.as_i64().is_some_and(|ticks| ticks % 120_000 != 0)
        }
        Class::WrongEnumValue => {
            is_key(steps, open).is_some_and(|key| key != "id" && !key.ends_with("_id"))
                && value.as_str().is_some_and(|text| {
                    enums.iter().any(|choice| choice == text)
                        && misspelt(text).is_some_and(|wrong| !enums.contains(&wrong))
                })
        }
        Class::UnknownId => {
            matches!(steps.last(), Some(Step::Key(key)) if key == "source_id")
                && value.as_str().is_some()
        }
        Class::RemovedField => is_key(steps, open).is_some(),
        Class::TrailingComma | Class::CutText | Class::CodeFence => false,
    }
}

fn make(
    class: Class,
    document: &Value,
    random: &mut Random,
    open: &[String],
    enums: &[String],
) -> Option<Mistake> {
    if matches!(
        class,
        Class::TrailingComma | Class::CutText | Class::CodeFence
    ) {
        let text = serde_json::to_string_pretty(document).expect("writes");
        return text_mistake(class, &text, random);
    }
    let mut all = Vec::new();
    places(document, &mut Vec::new(), &mut all);
    let candidates: Vec<&(Vec<Step>, Value)> = all
        .iter()
        .filter(|(steps, value)| eligible(class, steps, value, open, enums))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let (steps, value) = candidates[random.below(candidates.len())];
    let mut changed = document.clone();
    let place = match class {
        Class::MisspeltField | Class::OtherCaseField => {
            let to = respelt(class, &is_key(steps, open)?)?;
            rename(&mut changed, steps, &to);
            let mut place = steps[..steps.len() - 1].to_vec();
            place.push(Step::Key(to));
            to_path(&place)
        }
        Class::BareValue => {
            *at_mut(&mut changed, steps) = value["value"].clone();
            to_path(steps)
        }
        Class::SecondsForTicks => {
            #[expect(clippy::cast_precision_loss, reason = "test ticks are small")]
            let seconds = value.as_i64()? as f64 / 120_000.0;
            *at_mut(&mut changed, steps) = Value::from(seconds);
            to_path(steps)
        }
        Class::WrongEnumValue => {
            *at_mut(&mut changed, steps) = Value::from(misspelt(value.as_str()?)?);
            to_path(steps)
        }
        Class::UnknownId => {
            *at_mut(&mut changed, steps) = Value::from(format!("{}x", value.as_str()?));
            to_path(steps)
        }
        Class::RemovedField | Class::TrailingComma | Class::CutText | Class::CodeFence => {
            let Some(Step::Key(key)) = steps.last() else {
                return None;
            };
            let parent = &steps[..steps.len() - 1];
            at_mut(&mut changed, parent)
                .as_object_mut()?
                .remove(key.as_str());
            to_path(parent)
        }
    };
    Some(Mistake {
        text: serde_json::to_string_pretty(&changed).expect("writes"),
        place: Some(place),
    })
}

fn at_place(diagnostic: &Diagnostic, place: &Path) -> bool {
    diagnostic.is_error()
        && (diagnostic.path.starts_with(place)
            || place
                .parent()
                .is_some_and(|parent| diagnostic.path == parent))
}

fn model_error_around(diagnostic: &Diagnostic, place: &Path) -> bool {
    diagnostic.is_error()
        && diagnostic.code.starts_with("model.")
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
    if report
        .diagnostics
        .iter()
        .any(|diagnostic| at_place(diagnostic, place))
    {
        Found::At
    } else if report
        .diagnostics
        .iter()
        .any(|diagnostic| model_error_around(diagnostic, place))
    {
        Found::Around
    } else {
        Found::Missed
    }
}

fn valid_documents() -> Vec<(String, Value)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases");
    let corpus = expand_repeats(
        serde_json::from_str(
            &std::fs::read_to_string(root.join("project-validation-corpus.json")).expect("corpus"),
        )
        .expect("corpus JSON"),
    );
    let mut documents: Vec<(String, Value)> = corpus
        .as_array()
        .expect("cases")
        .iter()
        .filter(|case| case["valid"] == true && case.get("project").is_some())
        .map(|case| {
            (
                case["name"].as_str().expect("name").to_owned(),
                case["project"].clone(),
            )
        })
        .collect();
    let mut files: Vec<_> = std::fs::read_dir(&root)
        .expect("cases dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with("-project.json"))
        })
        .collect();
    files.sort();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("project file");
        if crate::Project::from_json(&text).is_ok() {
            documents.push((
                file.display().to_string(),
                serde_json::from_str(&text).expect("project JSON"),
            ));
        }
    }
    documents
}

#[derive(Default, Debug)]
struct Tally {
    runs: usize,
    located: usize,
    around: usize,
    with_fix: usize,
    repaired: usize,
    accepted: usize,
}

fn first_fix_repairs(report: &Report, mistake: &Mistake) -> (bool, bool) {
    let Some(place) = &mistake.place else {
        return (false, false);
    };
    let tree = read::json(&mistake.text, &Path::root("project"))
        .tree
        .expect("reads");
    let fixes: Vec<Fix> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| at_place(diagnostic, place))
        .flat_map(|diagnostic| &diagnostic.fixes)
        .cloned()
        .map(|mut fix| {
            fix.applicability = Applicability::Certain;
            fix
        })
        .collect();
    let Some(first) = fixes.first() else {
        return (false, false);
    };
    let applied = fix::apply(&tree, std::slice::from_ref(first));
    let text = alpha2_diagnose::write::json(&applied.tree, &Path::root("project")).0;
    (true, crate::Project::from_json(&text).is_ok())
}

fn certain_repairs(mistake: &Mistake, original: &Value) -> bool {
    let fixed = diagnose_project(
        &mistake.text,
        &DiagnoseOptions {
            fix: true,
            ..DiagnoseOptions::default()
        },
    );
    let (Some(text), true) = (fixed.fixed.as_deref(), fixed.valid) else {
        return false;
    };
    let base = serde_json::to_string(original).expect("writes");
    let root = Path::root("project");
    match (read::json(text, &root).tree, read::json(&base, &root).tree) {
        (Some(fixed), Some(base)) => fixed.same_value(&base),
        _ => false,
    }
}

#[test]
fn seeded_mistakes_are_found_where_they_were_made() {
    let open = fields_with_any_key();
    let enums = enum_values();
    let mut random = Random(SEED);
    let documents = valid_documents();
    let mut misses = Vec::new();
    let mut tallies: Vec<(Class, Tally)> = Class::ALL
        .iter()
        .map(|&class| (class, Tally::default()))
        .collect();
    for (name, document) in &documents {
        if serde_json::to_string(document).expect("writes").len() > LARGEST_SEEDED_DOCUMENT {
            continue;
        }
        for (class, tally) in &mut tallies {
            let Some(mistake) = make(*class, document, &mut random, &open, &enums) else {
                continue;
            };
            if crate::Project::from_json(&mistake.text).is_ok() {
                tally.accepted += 1;
                continue;
            }
            tally.runs += 1;
            let report = diagnose_project(&mistake.text, &DiagnoseOptions::default());
            match located(&report, &mistake) {
                Found::At => tally.located += 1,
                Found::Around => tally.around += 1,
                Found::Missed => {
                    misses.push(format!("{class:?} in {name} at {:?}", mistake.place));
                }
            }
            match class.fix() {
                Some(Applicability::Certain) => {
                    tally.with_fix += 1;
                    if certain_repairs(&mistake, document) {
                        tally.repaired += 1;
                    } else {
                        misses.push(format!("{class:?} in {name}: no certain repair"));
                    }
                }
                Some(Applicability::Likely) => {
                    let (with_fix, repaired) = first_fix_repairs(&report, &mistake);
                    tally.with_fix += usize::from(with_fix);
                    tally.repaired += usize::from(repaired);
                }
                None => {}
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
