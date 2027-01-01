//! Templates are compose documents with typed parameters, bound to data into plain specs.
//!
//! A template is a compose document with a `template` header and `params`. Binding validates
//! the data, then replaces `{"$param": name}` values, `{{name}}` in strings, and the `$if`,
//! `$switch` and `$each` directives, and expands `owner/name` template nodes, leaving a spec
//! with no `$` left in it. Binding is logic-less and works on the JSON before it is parsed, so
//! every compose field can be a parameter. One binding makes at most [`MAX_BOUND_VALUES`] values,
//! and with its templates expanded nests no deeper than the JSON reader reads: 127 levels.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::rc::Rc;

use alpha2_diagnose::read::MAX_DEPTH as MAX_LEVELS;
use alpha2_diagnose::schema::Schema;
use alpha2_diagnose::shape::Finding;
use alpha2_diagnose::{Code, Diagnostic, Findings, Path, Segment, Severity};
use serde_json::{Map, Value, json};

use crate::ComposeError;
use crate::diagnose::{
    TEMPLATE_BIND, TEMPLATE_HEADER, TEMPLATE_LITERAL_COLOR, TEMPLATE_LITERAL_MEDIA,
    TEMPLATE_LITERAL_TEXT, TEMPLATE_PARAM_TYPE, TEMPLATE_PARAMS, TEMPLATE_SPEC,
    TEMPLATE_UNKNOWN_PARAM, TEMPLATE_UNUSED_PARAM, path_of,
};

/// Template nodes nest at most this deep.
const MAX_OPEN_TEMPLATES: usize = 16;

/// Values one binding may make in template bodies and copy from defaults. A string counts one
/// per 64 bytes, and so does a key past its first 64.
pub const MAX_BOUND_VALUES: usize = 100_000;

/// Bytes of a string that count as one bound value.
const STRING_BYTES_PER_VALUE: usize = 64;

const LINE_BREAK: char = '\n';

const PARAM_KEYS: [&str; 6] = [
    "name",
    "type",
    "title",
    "description",
    "default",
    "required",
];

/// Keys whose string values are names, not text, so `{{...}}` in them is left alone.
const NAME_KEYS: [&str; 2] = ["type", "id"];

/// Keys whose string values are text a viewer reads, checked for literal copy in templates.
const TEXT_KEYS: [&str; 8] = [
    "text", "subtitle", "title", "name", "role", "label", "cta", "caption",
];

/// Keys whose string values are files, checked for literal media in templates.
const FILE_KEYS: [&str; 4] = ["path", "file", "logo", "fit_to"];

/// What binding takes besides the template and its data.
#[derive(Clone, Debug, Default)]
pub struct BindOptions {
    /// A theme for a video template, replacing the one it names.
    pub theme: Option<Value>,
    /// Node templates the document may name, by their header ids.
    pub templates: Vec<Value>,
}

/// A template's header.
#[derive(Clone, Debug)]
struct Header {
    id: String,
    version: u64,
    kind: Kind,
    title: Option<String>,
    description: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Video,
    Node,
}

/// One declared parameter.
#[derive(Clone, Debug)]
struct Param {
    name: String,
    kind: ParamKind,
    title: Option<String>,
    description: Option<String>,
    default: Option<Value>,
    required: bool,
}

#[derive(Clone, Debug)]
enum ParamKind {
    Text {
        min_chars: Option<u64>,
        max_chars: Option<u64>,
        multiline: bool,
    },
    Media {
        accept: Vec<String>,
        rules: Map<String, Value>,
    },
    Audio {
        rules: Map<String, Value>,
    },
    Number {
        min: Option<f64>,
        max: Option<f64>,
    },
    Bool,
    Enum(Vec<String>),
    Color,
    Font,
    List {
        min_items: Option<u64>,
        max_items: Option<u64>,
        item: Vec<Param>,
    },
    /// A compose node: what a wrapping template (a reveal, a frame) draws its effect on.
    Node,
}

impl ParamKind {
    const fn name(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Media { .. } => "media",
            Self::Audio { .. } => "audio",
            Self::Number { .. } => "number",
            Self::Bool => "bool",
            Self::Enum(_) => "enum",
            Self::Color => "color",
            Self::Font => "font",
            Self::List { .. } => "list",
            Self::Node => "node",
        }
    }
}

struct Trail {
    text: String,
    ends: Vec<usize>,
}

impl Trail {
    fn new(root: &str) -> Self {
        Self {
            text: root.to_owned(),
            ends: Vec::new(),
        }
    }

    fn key(&mut self, key: &str) {
        self.push(format_args!(".{key}"));
    }

    fn index(&mut self, index: usize) {
        self.push(format_args!("[{index}]"));
    }

    fn template(&mut self, id: &str) {
        self.push(format_args!("<{id}>"));
    }

    fn push(&mut self, segment: fmt::Arguments<'_>) {
        self.ends.push(self.text.len());
        self.text
            .write_fmt(segment)
            .expect("a string takes any text");
    }

    fn pop(&mut self) {
        let end = self.ends.pop().expect("a segment for each pop");
        self.text.truncate(end);
    }

    fn under<T>(
        &mut self,
        key: &str,
        read: impl FnOnce(&mut Self) -> Result<T, ComposeError>,
    ) -> Result<T, ComposeError> {
        self.key(key);
        let read = read(self)?;
        self.pop();
        Ok(read)
    }

    fn render(&self) -> &str {
        &self.text
    }

    fn field(&self, key: &str) -> String {
        format!("{}.{key}", self.text)
    }
}

fn error(path: &str, message: impl Into<String>) -> ComposeError {
    ComposeError::new(path, message)
}

fn header(document: &Value) -> Result<Option<Header>, ComposeError> {
    let Some(value) = document.get("template") else {
        return Ok(None);
    };
    let path = "template.template";
    let object = value
        .as_object()
        .ok_or_else(|| error(path, "a template header is an object"))?;
    if let Some(field) = object
        .keys()
        .find(|field| !["id", "version", "kind", "title", "description"].contains(&field.as_str()))
    {
        return Err(error(
            &format!("{path}.{field}"),
            "not a template header field",
        ));
    }
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| error(&format!("{path}.id"), "a template has an `owner/name` id"))?;
    let parts = id.split('/').collect::<Vec<_>>();
    let well_named = |part: &&str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    };
    if parts.len() != 2 || !parts.iter().all(well_named) {
        return Err(error(
            &format!("{path}.id"),
            format!("\"{id}\" is not `owner/name` in lower-case letters, digits, `-` and `_`"),
        ));
    }
    let version = object
        .get("version")
        .and_then(Value::as_u64)
        .filter(|version| *version > 0)
        .ok_or_else(|| {
            error(
                &format!("{path}.version"),
                "a version is a positive integer",
            )
        })?;
    let kind = match object.get("kind").and_then(Value::as_str) {
        Some("video") | None => Kind::Video,
        Some("node") => Kind::Node,
        Some(other) => {
            return Err(error(
                &format!("{path}.kind"),
                format!("a template is a `video` or a `node`, not \"{other}\""),
            ));
        }
    };
    let text = |field: &str| object.get(field).and_then(Value::as_str).map(str::to_owned);
    Ok(Some(Header {
        id: id.to_owned(),
        version,
        kind,
        title: text("title"),
        description: text("description"),
    }))
}

fn parse_params(value: Option<&Value>, trail: &mut Trail) -> Result<Vec<Param>, ComposeError> {
    params(value, trail, &mut Budget::default())
}

fn params(
    value: Option<&Value>,
    trail: &mut Trail,
    budget: &mut Budget,
) -> Result<Vec<Param>, ComposeError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let list = value
        .as_array()
        .ok_or_else(|| error(trail.render(), "`params` is a list"))?;
    let mut seen = BTreeSet::new();
    let mut parsed = Vec::with_capacity(list.len());
    for (index, entry) in list.iter().enumerate() {
        trail.index(index);
        let param = param(entry, trail, budget)?;
        if !seen.insert(param.name.clone()) {
            return Err(error(
                &trail.field("name"),
                format!("{} is declared twice", param.name),
            ));
        }
        parsed.push(param);
        trail.pop();
    }
    Ok(parsed)
}

fn param(entry: &Value, trail: &mut Trail, budget: &mut Budget) -> Result<Param, ComposeError> {
    let object = entry
        .as_object()
        .ok_or_else(|| error(trail.render(), "a parameter is an object"))?;
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| {
            let mut chars = name.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
        .ok_or_else(|| {
            error(
                &trail.field("name"),
                "a parameter's name is a letter or `_`, then letters, digits or `_`",
            )
        })?
        .to_owned();
    let kind = param_kind(object, trail, budget)?;
    let fields = Fields { object, trail };
    let default = object.get("default").cloned();
    let param = Param {
        name,
        kind,
        title: fields.text("title")?,
        description: fields.text("description")?,
        required: fields.flag("required")?.unwrap_or(default.is_none()),
        default,
    };
    if let Some(default) = &param.default {
        trail.under("default", |trail| {
            check_value(&param, default, trail, budget)
        })?;
    }
    Ok(param)
}

struct Fields<'a> {
    object: &'a Map<String, Value>,
    trail: &'a Trail,
}

impl Fields<'_> {
    fn read<T>(
        &self,
        field: &str,
        takes: &str,
        read: impl FnOnce(&Value) -> Option<T>,
    ) -> Result<Option<T>, ComposeError> {
        let given = self.object.get(field).filter(|value| !value.is_null());
        given
            .map(|value| {
                read(value).ok_or_else(|| {
                    error(
                        &self.trail.field(field),
                        format!("{field} takes {takes}, not {value}"),
                    )
                })
            })
            .transpose()
    }

    fn count(&self, field: &str) -> Result<Option<u64>, ComposeError> {
        self.read(field, "a whole number, 0 or more", Value::as_u64)
    }

    fn number(&self, field: &str) -> Result<Option<f64>, ComposeError> {
        self.read(field, "a number", Value::as_f64)
    }

    fn flag(&self, field: &str) -> Result<Option<bool>, ComposeError> {
        self.read(field, "true or false", Value::as_bool)
    }

    fn text(&self, field: &str) -> Result<Option<String>, ComposeError> {
        self.read(field, "text", |value| value.as_str().map(str::to_owned))
    }

    fn range<T: PartialOrd + std::fmt::Display>(
        &self,
        least: (&str, Option<T>),
        most: (&str, Option<T>),
    ) -> Result<(Option<T>, Option<T>), ComposeError> {
        if let (Some(low), Some(high)) = (&least.1, &most.1)
            && low > high
        {
            return Err(error(
                &self.trail.field(least.0),
                format!("{} is {low}, above {}, which is {high}", least.0, most.0),
            ));
        }
        Ok((least.1, most.1))
    }

    fn counts(&self, least: &str, most: &str) -> Result<(Option<u64>, Option<u64>), ComposeError> {
        let fewest = self.count(least)?;
        if let Some(fewest) = fewest.filter(|fewest| *fewest > MAX_BOUND_VALUES as u64) {
            return Err(error(
                &self.trail.field(least),
                format!("{fewest} is more than a binding makes ({MAX_BOUND_VALUES} values)"),
            ));
        }
        self.range((least, fewest), (most, self.count(most)?))
    }

    fn numbers(&self, least: &str, most: &str) -> Result<(Option<f64>, Option<f64>), ComposeError> {
        self.range((least, self.number(least)?), (most, self.number(most)?))
    }

    fn only(&self, kind: &str, rules: &[&str]) -> Result<(), ComposeError> {
        let mut fields = self.object.keys().map(String::as_str);
        match fields.find(|field| !PARAM_KEYS.contains(field) && !rules.contains(field)) {
            None => Ok(()),
            Some(field) => Err(error(
                &self.trail.field(field),
                format!(
                    "{field} is not a field of a {kind} parameter; they are {}",
                    [&PARAM_KEYS, rules].concat().join(", ")
                ),
            )),
        }
    }
}

fn param_kind(
    object: &Map<String, Value>,
    trail: &mut Trail,
    budget: &mut Budget,
) -> Result<ParamKind, ComposeError> {
    let kind = object.get("type").and_then(Value::as_str);
    let fields = Fields { object, trail };
    let only = |rules: &[&str]| fields.only(kind.unwrap_or_default(), rules);
    Ok(match kind {
        Some("text") => {
            only(&["min_chars", "max_chars", "multiline"])?;
            let (min_chars, max_chars) = fields.counts("min_chars", "max_chars")?;
            ParamKind::Text {
                min_chars,
                max_chars,
                multiline: fields.flag("multiline")?.unwrap_or(false),
            }
        }
        Some("media") => {
            let names = [
                "aspect",
                "min_width",
                "min_height",
                "min_duration",
                "max_duration",
            ];
            only(&[&["accept"], &names[..]].concat())?;
            fields.read("aspect", "a number or text", |value| {
                (value.is_number() || value.is_string()).then_some(())
            })?;
            fields.count("min_width")?;
            fields.count("min_height")?;
            fields.numbers("min_duration", "max_duration")?;
            ParamKind::Media {
                accept: fields
                    .read("accept", "a list of `image` and `video`", accepted)?
                    .unwrap_or_else(|| vec!["image".to_owned(), "video".to_owned()]),
                rules: rules(object, &names),
            }
        }
        Some("audio") => {
            let names = ["min_duration", "max_duration"];
            only(&names)?;
            fields.numbers("min_duration", "max_duration")?;
            ParamKind::Audio {
                rules: rules(object, &names),
            }
        }
        Some("number") => {
            only(&["min", "max"])?;
            let (min, max) = fields.numbers("min", "max")?;
            ParamKind::Number { min, max }
        }
        Some("enum") => {
            only(&["values"])?;
            let takes = "a list of choices, each a string or `{value, title}`";
            let values = fields
                .read("values", takes, choices)?
                .filter(|values| !values.is_empty())
                .ok_or_else(|| error(&trail.field("values"), "an enum lists its values"))?;
            ParamKind::Enum(values)
        }
        Some("list") => {
            only(&["min_items", "max_items", "item"])?;
            let (min_items, max_items) = fields.counts("min_items", "max_items")?;
            ParamKind::List {
                min_items,
                max_items,
                item: trail.under("item", |trail| params(object.get("item"), trail, budget))?,
            }
        }
        Some(plain @ ("bool" | "color" | "font" | "node")) => {
            only(&[])?;
            match plain {
                "bool" => ParamKind::Bool,
                "color" => ParamKind::Color,
                "font" => ParamKind::Font,
                _ => ParamKind::Node,
            }
        }
        other => {
            return Err(error(
                &trail.field("type"),
                format!(
                    "{} is not a parameter type; the types are text, media, audio, number, bool, \
                     enum, color, font, list and node",
                    other.map_or_else(|| "nothing".to_owned(), |name| format!("\"{name}\""))
                ),
            ));
        }
    })
}

fn accepted(kinds: &Value) -> Option<Vec<String>> {
    let kinds = kinds.as_array()?.iter().map(Value::as_str);
    kinds
        .map(|kind| kind.filter(|kind| ["image", "video"].contains(kind)))
        .map(|kind| kind.map(str::to_owned))
        .collect()
}

fn choices(values: &Value) -> Option<Vec<String>> {
    let choice = |value: &Value| match value {
        Value::String(choice) => Some(choice.clone()),
        Value::Object(fields)
            if fields
                .keys()
                .all(|field| ["value", "title"].contains(&field.as_str()))
                && fields.get("title").is_none_or(Value::is_string) =>
        {
            fields.get("value")?.as_str().map(str::to_owned)
        }
        _ => None,
    };
    values.as_array()?.iter().map(choice).collect()
}

fn rules(object: &Map<String, Value>, names: &[&str]) -> Map<String, Value> {
    object
        .iter()
        .filter(|(field, _)| names.contains(&field.as_str()))
        .map(|(field, value)| (field.clone(), value.clone()))
        .collect()
}

fn wrong_type(param: &Param, value: &Value, path: &str) -> ComposeError {
    error(
        path,
        format!(
            "{} takes a {} value, not {value}",
            param.name,
            param.kind.name()
        ),
    )
}

/// Checks `value` against `param` where it can be checked without facts about files.
fn check_value(
    param: &Param,
    value: &Value,
    trail: &mut Trail,
    budget: &mut Budget,
) -> Result<(), ComposeError> {
    let wrong = || wrong_type(param, value, trail.render());
    match &param.kind {
        ParamKind::Text {
            min_chars,
            max_chars,
            multiline,
        } => {
            let text = value.as_str().ok_or_else(wrong)?;
            let count = text.chars().count() as u64;
            if min_chars.is_some_and(|min| count < min) || max_chars.is_some_and(|max| count > max)
            {
                return Err(error(
                    trail.render(),
                    format!(
                        "{} takes {}{} characters, not {count}",
                        param.name,
                        min_chars.map_or_else(String::new, |min| format!("at least {min} ")),
                        max_chars.map_or_else(String::new, |max| format!("at most {max}"))
                    ),
                ));
            }
            if !multiline && text.contains(LINE_BREAK) {
                return Err(error(trail.render(), format!("{} is one line", param.name)));
            }
        }
        ParamKind::Media { .. } | ParamKind::Audio { .. } | ParamKind::Font => {
            if value.as_str().is_none_or(str::is_empty) {
                return Err(wrong());
            }
        }
        ParamKind::Number { min, max } => {
            let number = value.as_f64().ok_or_else(wrong)?;
            if min.is_some_and(|min| number < min) || max.is_some_and(|max| number > max) {
                return Err(error(
                    trail.render(),
                    format!("{} is out of its range: {number}", param.name),
                ));
            }
        }
        ParamKind::Bool => {
            value.as_bool().ok_or_else(wrong)?;
        }
        ParamKind::Enum(values) => {
            let chosen = value.as_str().ok_or_else(wrong)?;
            if !values.iter().any(|value| value == chosen) {
                return Err(error(
                    trail.render(),
                    format!(
                        "{} is one of {}, not \"{chosen}\"",
                        param.name,
                        values.join(", ")
                    ),
                ));
            }
        }
        ParamKind::Color => {
            serde_json::from_value::<crate::spec::SolidColor>(value.clone())
                .map_err(|_| wrong())?;
        }
        ParamKind::Node => {
            if value.get("type").and_then(Value::as_str).is_none() {
                return Err(wrong());
            }
        }
        ParamKind::List {
            min_items,
            max_items,
            item,
        } => {
            let items = check_items(param, (*min_items, *max_items), value, trail.render())?;
            resolve_items(item, items, trail, budget)?;
        }
    }
    Ok(())
}

fn check_items<'v>(
    param: &Param,
    (min_items, max_items): (Option<u64>, Option<u64>),
    value: &'v Value,
    path: &str,
) -> Result<&'v [Value], ComposeError> {
    let items = value
        .as_array()
        .ok_or_else(|| wrong_type(param, value, path))?;
    let count = items.len() as u64;
    if min_items.is_some_and(|min| count < min) || max_items.is_some_and(|max| count > max) {
        return Err(error(
            path,
            format!(
                "{} holds a number of items out of its range: {count}",
                param.name
            ),
        ));
    }
    Ok(items)
}

fn resolve_items(
    item: &[Param],
    entries: &[Value],
    trail: &mut Trail,
    budget: &mut Budget,
) -> Result<Vec<Value>, ComposeError> {
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            trail.index(index);
            let resolved = resolve(item, entry, trail, budget)?;
            trail.pop();
            Ok(Value::Object(resolved))
        })
        .collect()
}

/// The data for `params`: each given value checked, each missing one defaulted, refused when
/// required, or absent.
fn resolve(
    params: &[Param],
    data: &Value,
    trail: &mut Trail,
    budget: &mut Budget,
) -> Result<Map<String, Value>, ComposeError> {
    let empty = Map::new();
    let given = match data {
        Value::Null => &empty,
        Value::Object(object) => object,
        _ => {
            return Err(error(
                trail.render(),
                "data is an object of parameter values",
            ));
        }
    };
    let known = params
        .iter()
        .map(|param| param.name.as_str())
        .collect::<BTreeSet<_>>();
    if let Some(unknown) = given.keys().find(|name| !known.contains(name.as_str())) {
        let names = params
            .iter()
            .map(|param| param.name.as_str())
            .collect::<Vec<_>>();
        return Err(error(
            &trail.field(unknown),
            format!(
                "{unknown} is not a parameter; they are {}",
                if names.is_empty() {
                    "none".to_owned()
                } else {
                    names.join(", ")
                }
            ),
        ));
    }
    let mut resolved = Map::new();
    for param in params {
        trail.key(&param.name);
        let value = given
            .get(&param.name)
            .filter(|value| !value.is_null())
            .map(|value| (value, true))
            .or_else(|| param.default.as_ref().map(|value| (value, false)));
        match value {
            Some((value, given)) => {
                if !given {
                    budget.make(cost(value, budget.room()), trail.render())?;
                }
                let value = if let ParamKind::List {
                    min_items,
                    max_items,
                    item,
                } = &param.kind
                {
                    let entries =
                        check_items(param, (*min_items, *max_items), value, trail.render())?;
                    Value::Array(resolve_items(item, entries, trail, budget)?)
                } else {
                    if given {
                        check_value(param, value, trail, budget)?;
                    }
                    value.clone()
                };
                resolved.insert(param.name.clone(), value);
            }
            None if param.required => {
                return Err(error(trail.render(), format!("{} is required", param.name)));
            }
            None => {}
        }
        trail.pop();
    }
    Ok(resolved)
}

enum Directive<'a> {
    Param {
        name: &'a str,
    },
    If {
        name: &'a str,
        then: Option<&'a Value>,
        otherwise: Option<&'a Value>,
    },
    Switch {
        name: &'a str,
        cases: Option<&'a Map<String, Value>>,
        default: Option<&'a Value>,
    },
    Each {
        name: &'a str,
        alias: &'a str,
        node: &'a Value,
    },
}

impl<'a> Directive<'a> {
    const FIELDS: [(&'static str, &'static [&'static str], &'static str); 4] = [
        ("$param", &[], "a parameter"),
        ("$if", &["then", "else"], "a parameter"),
        ("$switch", &["cases", "default"], "an enum parameter"),
        ("$each", &["as", "node"], "a list parameter"),
    ];

    fn read(object: &'a Map<String, Value>, trail: &Trail) -> Result<Option<Self>, ComposeError> {
        let Some((directive, fields, named, name)) = Self::FIELDS
            .into_iter()
            .find_map(|(key, fields, named)| Some((key, fields, named, object.get(key)?)))
        else {
            return Ok(None);
        };
        let name = name
            .as_str()
            .ok_or_else(|| error(trail.render(), format!("`{directive}` names {named}")))?;
        let given = object.keys().map(String::as_str);
        for field in given.filter(|field| *field != directive) {
            if fields.is_empty() {
                return Err(error(
                    trail.render(),
                    format!("a `{directive}` object has no other fields"),
                ));
            }
            if !fields.contains(&field) {
                return Err(error(
                    &trail.field(field),
                    format!(
                        "{field} is not a field of `{directive}`; they are {}",
                        fields.join(", ")
                    ),
                ));
            }
        }
        Ok(Some(match directive {
            "$param" => Self::Param { name },
            "$if" => Self::If {
                name,
                then: object.get("then"),
                otherwise: object.get("else"),
            },
            "$switch" => Self::Switch {
                name,
                cases: object
                    .get("cases")
                    .map(|cases| {
                        cases.as_object().ok_or_else(|| {
                            error(&trail.field("cases"), "`cases` holds a value per choice")
                        })
                    })
                    .transpose()?,
                default: object.get("default"),
            },
            _ => Self::Each {
                name,
                alias: object
                    .get("as")
                    .and_then(Value::as_str)
                    .ok_or_else(|| error(trail.render(), "`$each` names each item with `as`"))?,
                node: object
                    .get("node")
                    .ok_or_else(|| error(trail.render(), "`$each` repeats a `node`"))?,
            },
        }))
    }
}

fn check_directives(value: &Value, trail: &mut Trail) -> Result<(), ComposeError> {
    match value {
        Value::Object(object) => {
            Directive::read(object, trail)?;
            for (field, inner) in object {
                trail.under(field, |trail| check_directives(inner, trail))?;
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                trail.index(index);
                check_directives(item, trail)?;
                trail.pop();
            }
        }
        _ => {}
    }
    Ok(())
}

/// What evaluating a piece of the template gives.
enum Eval {
    Value(Value),
    Absent,
    /// Several values, spliced into the list that holds them.
    Splice(Vec<Value>),
}

/// The values in scope: parameters at the root, and one `$each` item in each frame over it.
#[derive(Default)]
struct Scope<'a> {
    values: Map<String, Value>,
    /// An `$each` item: its alias, the item, and its index as `{alias}.$index` reads it.
    item: Option<(&'a str, &'a Value, Value)>,
    parent: Option<&'a Scope<'a>>,
    /// Set inside a template body, the only place directives and `{{name}}` are evaluated.
    template: bool,
}

impl Scope<'_> {
    /// The value at `name`, a dotted path from a parameter or alias.
    fn lookup(&self, name: &str) -> Option<&Value> {
        let (first, rest) = name
            .split_once('.')
            .map_or((name, None), |(first, rest)| (first, Some(rest)));
        let mut scope = self;
        let mut value = loop {
            if let Some((alias, item, index)) = &scope.item
                && *alias == first
            {
                if rest == Some("$index") && item.is_object() {
                    return Some(index);
                }
                break *item;
            }
            match scope.parent {
                Some(parent) => scope = parent,
                None => break scope.values.get(first)?,
            }
        };
        for part in rest.into_iter().flat_map(|rest| rest.split('.')) {
            value = value.get(part)?;
        }
        Some(value)
    }
}

/// What `value` counts against [`MAX_BOUND_VALUES`], counted no further than `limit`.
fn cost(value: &Value, limit: usize) -> usize {
    match value {
        Value::String(text) => string_cost(text),
        Value::Array(items) => items.iter().fold(1, |total, item| {
            if total > limit {
                total
            } else {
                total + cost(item, limit - total)
            }
        }),
        Value::Object(object) => object.iter().fold(1, |total, (key, item)| {
            if total > limit {
                total
            } else {
                total + key_cost_beyond_its_value(key) + cost(item, limit - total)
            }
        }),
        _ => 1,
    }
}

fn nested_levels(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(nested_levels).max().unwrap_or(0),
        Value::Object(object) => 1 + object.values().map(nested_levels).max().unwrap_or(0),
        _ => 0,
    }
}

const fn string_cost(text: &str) -> usize {
    1 + text.len() / STRING_BYTES_PER_VALUE
}

const fn key_cost_beyond_its_value(key: &str) -> usize {
    string_cost(key) - 1
}

#[derive(Default)]
struct Budget {
    made: usize,
}

impl Budget {
    /// Counts `count` more values made at `path`, refused past [`MAX_BOUND_VALUES`].
    fn make(&mut self, count: usize, path: &str) -> Result<(), ComposeError> {
        self.made = self.made.saturating_add(count);
        if self.made > MAX_BOUND_VALUES {
            return Err(too_many_values(path));
        }
        Ok(())
    }

    fn room(&self) -> usize {
        MAX_BOUND_VALUES.saturating_sub(self.made)
    }
}

struct Known<'a> {
    document: &'a Value,
    header: Header,
    params: OnceCell<Vec<Param>>,
}

impl<'a> Known<'a> {
    const fn new(document: &'a Value, header: Header) -> Self {
        Self {
            document,
            header,
            params: OnceCell::new(),
        }
    }

    fn params(&self, trail: &mut Trail) -> Result<&[Param], ComposeError> {
        if let Some(params) = self.params.get() {
            return Ok(params);
        }
        let params = trail.under("params", |trail| {
            parse_params(self.document.get("params"), trail)
        })?;
        for (field, value) in self.document.as_object().into_iter().flatten() {
            let in_the_body = match self.header.kind {
                Kind::Node => field == "node",
                Kind::Video => field != "template" && field != "params",
            };
            if in_the_body {
                trail.under(field, |trail| check_directives(value, trail))?;
            }
        }
        Ok(self.params.get_or_init(|| params))
    }
}

#[derive(Clone, Copy)]
enum Data {
    With,
    Beside,
}

struct Binder<'a> {
    templates: BTreeMap<String, Rc<Known<'a>>>,
    stack: Vec<String>,
    open_levels: usize,
    budget: Budget,
}

impl Binder<'_> {
    fn a_level_down<T>(
        &mut self,
        trail: &mut Trail,
        read: impl FnOnce(&mut Self, &mut Trail) -> Result<T, ComposeError>,
    ) -> Result<T, ComposeError> {
        if self.open_levels >= MAX_LEVELS {
            return Err(nested_too_deep(trail.render()));
        }
        self.open_levels += 1;
        let read = read(self, trail)?;
        self.open_levels -= 1;
        Ok(read)
    }

    fn eval(
        &mut self,
        value: &Value,
        scope: &Scope<'_>,
        key: Option<&str>,
        trail: &mut Trail,
    ) -> Result<Eval, ComposeError> {
        if scope.template && !matches!(value, Value::String(_)) {
            self.budget.make(1, trail.render())?;
        }
        match value {
            Value::Object(object) => self.a_level_down(trail, |binder, trail| {
                binder.eval_object(object, scope, trail)
            }),
            Value::Array(items) => self.a_level_down(trail, |binder, trail| {
                let mut out = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    trail.index(index);
                    match binder.eval(item, scope, None, trail)? {
                        Eval::Value(value) => out.push(value),
                        Eval::Absent => {}
                        Eval::Splice(values) => out.extend(values),
                    }
                    trail.pop();
                }
                Ok(Eval::Value(Value::Array(out)))
            }),
            Value::String(text) if scope.template => {
                let text = if key.is_some_and(|key| NAME_KEYS.contains(&key)) {
                    text.clone()
                } else {
                    let most = (self.budget.room() * STRING_BYTES_PER_VALUE).checked_sub(1);
                    interpolate(text, scope, trail.render(), most)?
                };
                self.budget.make(string_cost(&text), trail.render())?;
                Ok(Eval::Value(Value::String(text)))
            }
            other => Ok(Eval::Value(other.clone())),
        }
    }

    /// A `$param`, `$if`, `$switch` or `$each` object evaluated, or `None` for any other object.
    fn directive(
        &mut self,
        object: &Map<String, Value>,
        scope: &Scope<'_>,
        trail: &mut Trail,
    ) -> Result<Option<Eval>, ComposeError> {
        let Some(directive) = Directive::read(object, trail)? else {
            return Ok(None);
        };
        let eval = match directive {
            Directive::Param { name } => {
                let Some(value) = scope.lookup(name) else {
                    return Ok(Some(Eval::Absent));
                };
                let counted_for_the_directive = 1;
                let copied =
                    cost(value, self.budget.room()).saturating_sub(counted_for_the_directive);
                self.budget.make(copied, trail.render())?;
                let around_the_directive = self.open_levels - 1;
                if around_the_directive + nested_levels(value) > MAX_LEVELS {
                    return Err(nested_too_deep(trail.render()));
                }
                Eval::Value(value.clone())
            }
            Directive::If {
                name,
                then,
                otherwise,
            } => {
                let (branch, node) = if is_set(scope.lookup(name)) {
                    ("then", then)
                } else {
                    ("else", otherwise)
                };
                match node {
                    Some(node) => {
                        trail.under(branch, |trail| self.eval(node, scope, None, trail))?
                    }
                    None => Eval::Absent,
                }
            }
            Directive::Switch {
                name,
                cases,
                default,
            } => {
                let chosen = scope.lookup(name).and_then(Value::as_str);
                let case = chosen.and_then(|chosen| Some((chosen, cases?.get(chosen)?)));
                if let Some((chosen, node)) = case {
                    trail.under("cases", |trail| {
                        trail.under(chosen, |trail| self.eval(node, scope, None, trail))
                    })?
                } else if let Some(node) = default {
                    trail.under("default", |trail| self.eval(node, scope, None, trail))?
                } else {
                    Eval::Absent
                }
            }
            Directive::Each { name, alias, node } => {
                let items = scope
                    .lookup(name)
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice);
                let mut out = Vec::with_capacity(items.len());
                trail.key("node");
                for (index, item) in items.iter().enumerate() {
                    let inner = Scope {
                        values: Map::new(),
                        item: Some((alias, item, json!(index))),
                        parent: Some(scope),
                        template: scope.template,
                    };
                    match self.eval(node, &inner, None, trail)? {
                        Eval::Value(value) => out.push(value),
                        Eval::Absent => {}
                        Eval::Splice(values) => out.extend(values),
                    }
                }
                trail.pop();
                Eval::Splice(out)
            }
        };
        Ok(Some(eval))
    }

    fn eval_object(
        &mut self,
        object: &Map<String, Value>,
        scope: &Scope<'_>,
        trail: &mut Trail,
    ) -> Result<Eval, ComposeError> {
        if scope.template
            && let Some(eval) = self.directive(object, scope, trail)?
        {
            return Ok(eval);
        }
        if let Some(kind) = object.get("type").and_then(Value::as_str) {
            if kind.contains('/') {
                return self
                    .reference(kind, object, scope, Data::With, trail)
                    .map(Eval::Value);
            }
            if let Some(id) = bare_template(kind) {
                return self.bare(id, object, scope, trail).map(Eval::Value);
            }
        }
        let mut out = Map::with_capacity(object.len());
        for (field, value) in object {
            if scope.template {
                self.budget
                    .make(key_cost_beyond_its_value(field), trail.render())?;
            }
            trail.key(field);
            match self.eval(value, scope, Some(field), trail)? {
                Eval::Value(value) => {
                    out.insert(field.clone(), value);
                }
                Eval::Absent => {}
                Eval::Splice(_) => {
                    return Err(error(trail.render(), "`$each` goes in a list"));
                }
            }
            trail.pop();
        }
        Ok(Eval::Value(Value::Object(out)))
    }

    /// Binds a 1st-party template named by its bare type, whose other fields are its data.
    fn bare(
        &mut self,
        id: &str,
        object: &Map<String, Value>,
        scope: &Scope<'_>,
        trail: &mut Trail,
    ) -> Result<Value, ComposeError> {
        let (mut reference, data): (Map<_, _>, Map<_, _>) = object
            .iter()
            .filter(|(field, _)| field.as_str() != "type")
            .map(|(field, value)| (field.clone(), value.clone()))
            .partition(|(field, _)| PLACEMENT.contains(&field.as_str()));
        reference.insert("type".to_owned(), json!(id));
        reference.insert("with".to_owned(), Value::Object(data));
        self.reference(id, &reference, scope, Data::Beside, trail)
    }

    fn reference(
        &mut self,
        id: &str,
        object: &Map<String, Value>,
        scope: &Scope<'_>,
        written: Data,
        trail: &mut Trail,
    ) -> Result<Value, ComposeError> {
        if let Some(field) = object.keys().find(|field| {
            !["type", "with", "version"].contains(&field.as_str())
                && !PLACEMENT.contains(&field.as_str())
        }) {
            return Err(error(
                &trail.field(field),
                "a template node takes `with`, `version` and placement fields",
            ));
        }
        let template = Rc::clone(self.templates.get(id).ok_or_else(|| {
            error(
                &trail.field("type"),
                format!("no template \"{id}\" was given"),
            )
        })?);
        let header = &template.header;
        if header.kind != Kind::Node {
            return Err(error(
                &trail.field("type"),
                format!("{id} is a video template, not a node"),
            ));
        }
        if let Some(version) = object.get("version")
            && version.as_u64() != Some(header.version)
        {
            return Err(error(
                &trail.field("version"),
                format!("{id} is version {}, not {version}", header.version),
            ));
        }
        if self.stack.iter().any(|open| open == id) || self.stack.len() >= MAX_OPEN_TEMPLATES {
            return Err(error(
                trail.render(),
                format!(
                    "{id} names itself through its templates, or they nest deeper than {MAX_OPEN_TEMPLATES}"
                ),
            ));
        }
        let data = match object.get("with") {
            Some(with) => match trail.under("with", |trail| self.eval(with, scope, None, trail))? {
                Eval::Value(value) => value,
                _ => Value::Null,
            },
            None => Value::Null,
        };
        self.stack.push(id.to_owned());
        trail.template(id);
        let params = template.params(trail)?;
        trail.pop();
        let values = match written {
            Data::With => trail.under("with", |trail| self.values(params, &data, trail))?,
            Data::Beside => self.values(params, &data, trail)?,
        };
        trail.template(id);
        let node =
            self.a_level_down(trail, |binder, trail| binder.body(&template, values, trail))?;
        trail.pop();
        self.stack.pop();
        let mut stack = Map::new();
        stack.insert("type".to_owned(), json!("stack"));
        stack.insert("children".to_owned(), json!([node]));
        for field in PLACEMENT {
            if let Some(value) = object.get(field)
                && let Eval::Value(value) =
                    trail.under(field, |trail| self.eval(value, scope, Some(field), trail))?
            {
                stack.insert(field.to_owned(), value);
            }
        }
        Ok(Value::Object(stack))
    }

    fn expand(
        &mut self,
        params: &[Param],
        data: &Value,
        trail: &mut Trail,
    ) -> Result<Value, ComposeError> {
        let Value::Object(given) = data else {
            return Ok(data.clone());
        };
        let kinds = params
            .iter()
            .map(|param| (param.name.as_str(), &param.kind))
            .collect::<BTreeMap<_, _>>();
        let mut expanded = Map::with_capacity(given.len());
        for (name, value) in given {
            trail.key(name);
            let value = match (kinds.get(name.as_str()), value) {
                (Some(ParamKind::Node), _) => {
                    match self.eval(value, &Scope::default(), None, trail)? {
                        Eval::Value(value) => value,
                        _ => Value::Null,
                    }
                }
                (Some(ParamKind::List { item, .. }), Value::Array(entries)) => {
                    let mut items = Vec::with_capacity(entries.len());
                    for (index, entry) in entries.iter().enumerate() {
                        trail.index(index);
                        items.push(self.expand(item, entry, trail)?);
                        trail.pop();
                    }
                    Value::Array(items)
                }
                _ => value.clone(),
            };
            trail.pop();
            expanded.insert(name.clone(), value);
        }
        Ok(Value::Object(expanded))
    }

    fn values(
        &mut self,
        params: &[Param],
        data: &Value,
        trail: &mut Trail,
    ) -> Result<Map<String, Value>, ComposeError> {
        let values = resolve(params, data, trail, &mut self.budget)?;
        if !takes_nodes(params) {
            return Ok(values);
        }
        match self.expand(params, &Value::Object(values), trail)? {
            Value::Object(values) => Ok(values),
            _ => Ok(Map::new()),
        }
    }

    fn body(
        &mut self,
        template: &Known<'_>,
        values: Map<String, Value>,
        trail: &mut Trail,
    ) -> Result<Value, ComposeError> {
        let scope = Scope {
            values,
            template: true,
            ..Scope::default()
        };
        match template.header.kind {
            Kind::Node => {
                let node = template
                    .document
                    .get("node")
                    .ok_or_else(|| error(trail.render(), "a node template has a `node`"))?;
                match trail.under("node", |trail| self.eval(node, &scope, None, trail))? {
                    Eval::Value(value) => Ok(value),
                    _ => Err(error(
                        &trail.field("node"),
                        "a node template draws one node",
                    )),
                }
            }
            Kind::Video => {
                let mut body = template.document.as_object().cloned().unwrap_or_default();
                body.remove("template");
                body.remove("params");
                match self.eval(&Value::Object(body), &scope, None, trail)? {
                    Eval::Value(value) => Ok(value),
                    _ => Err(error(trail.render(), "a video template is one spec")),
                }
            }
        }
    }
}

fn takes_nodes(params: &[Param]) -> bool {
    params.iter().any(|param| match &param.kind {
        ParamKind::Node => true,
        ParamKind::List { item, .. } => takes_nodes(item),
        _ => false,
    })
}

fn nested_too_deep(path: &str) -> ComposeError {
    error(
        path,
        format!(
            "with its templates expanded, arrays and objects nest deeper than {MAX_LEVELS} levels here"
        ),
    )
}

fn too_many_values(path: &str) -> ComposeError {
    error(
        path,
        format!(
            "binding makes more than {MAX_BOUND_VALUES} values here (a string counts one per \
             {STRING_BYTES_PER_VALUE} bytes)"
        ),
    )
}

/// `text` with each `{{name}}` replaced by its parameter's text, number or choice; `{{{{` is a
/// literal `{{`.
fn interpolate(
    text: &str,
    scope: &Scope<'_>,
    path: &str,
    most: Option<usize>,
) -> Result<String, ComposeError> {
    if !text.contains("{{") {
        return Ok(text.to_owned());
    }
    let most = most.ok_or_else(|| too_many_values(path))?;
    let mut out = String::with_capacity(text.len().min(most));
    let push = |out: &mut String, chunk: &str| {
        if out.len().saturating_add(chunk.len()) > most {
            return Err(too_many_values(path));
        }
        out.push_str(chunk);
        Ok(())
    };
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        push(&mut out, &rest[..start])?;
        let after = &rest[start + 2..];
        if let Some(stripped) = after.strip_prefix("{{") {
            push(&mut out, "{{")?;
            rest = stripped;
            continue;
        }
        let end = after
            .find("}}")
            .ok_or_else(|| error(path, "a `{{` has no `}}`"))?;
        let name = after[..end].trim();
        match scope.lookup(name) {
            None => {}
            Some(Value::String(value)) => push(&mut out, value)?,
            Some(Value::Number(number)) => push(&mut out, &format_number(number))?,
            Some(Value::Bool(flag)) => push(&mut out, if *flag { "true" } else { "false" })?,
            Some(_) => {
                return Err(error(
                    path,
                    format!("{{{{{name}}}}} is not text, a number or a choice"),
                ));
            }
        }
        rest = &after[end + 2..];
    }
    push(&mut out, rest)?;
    Ok(out)
}

/// A number as decimal text: whole numbers without a fraction.
fn format_number(number: &serde_json::Number) -> String {
    match number.as_f64() {
        Some(value) if value.fract() == 0.0 && value.abs() < 1e15 => format!("{value:.0}"),
        _ => number.to_string(),
    }
}

fn index(templates: &[Value]) -> Result<BTreeMap<String, Rc<Known<'_>>>, ComposeError> {
    let mut found = BTreeMap::new();
    for (position, template) in templates.iter().enumerate() {
        let header = header(template)
            .map_err(|problem| {
                error(
                    &format!("templates[{position}].{}", problem.path),
                    problem.message,
                )
            })?
            .ok_or_else(|| {
                error(
                    &format!("templates[{position}]"),
                    "a template has a `template` header",
                )
            })?;
        found.insert(header.id.clone(), Rc::new(Known::new(template, header)));
    }
    for template in crate::library::TEMPLATES.iter() {
        let header = header(template)?.expect("a built-in template has a header");
        found
            .entry(header.id.clone())
            .or_insert_with(|| Rc::new(Known::new(template, header)));
    }
    Ok(found)
}

/// Binds `document` to `data`: a template's parameters replaced and its template nodes
/// expanded, those in the data's `node` values too, giving a plain spec (or, for a node
/// template, a plain node). A document without a header has only its template nodes expanded;
/// directives and `{{name}}` exist only in template bodies. Without a header, template nodes or
/// a theme, `bind` returns `document` unchanged.
///
/// # Errors
/// Returns where in the template or data, and why, it does not bind.
pub fn bind(document: &Value, data: &Value, options: &BindOptions) -> Result<Value, ComposeError> {
    let mut binder = Binder {
        templates: index(&options.templates)?,
        stack: Vec::new(),
        open_levels: 0,
        budget: Budget::default(),
    };
    let template = header(document)?.map(|header| Known::new(document, header));
    let mut bound = match &template {
        Some(template) => {
            let mut trail = Trail::new("template");
            let params = template.params(&mut trail)?;
            let mut data_trail = Trail::new("data");
            let given = if takes_nodes(params) {
                Cow::Owned(binder.expand(params, data, &mut data_trail)?)
            } else {
                Cow::Borrowed(data)
            };
            binder.stack.push(template.header.id.clone());
            let values = binder.values(params, &given, &mut data_trail)?;
            binder.body(template, values, &mut trail)?
        }
        None => match binder.eval(document, &Scope::default(), None, &mut Trail::new("spec"))? {
            Eval::Value(value) => value,
            _ => return Err(error("spec", "a spec is one object")),
        },
    };
    if template
        .as_ref()
        .is_none_or(|template| template.header.kind == Kind::Video)
        && let Some(theme) = &options.theme
        && let Some(object) = bound.as_object_mut()
    {
        object.insert("theme".to_owned(), theme.clone());
    }
    Ok(bound)
}

pub(crate) fn bind_as_compiled(
    document: &Value,
    data: &Value,
    options: &BindOptions,
) -> Result<Value, ComposeError> {
    let bound = bind(document, data, options)?;
    bind(&bound, &Value::Null, &BindOptions::default())
}

/// Fields of a template node that place it, beside its template's data.
const PLACEMENT: [&str; 6] = ["id", "at", "duration", "inset", "enter", "exit"];

/// Node types that name a 1st-party template without its `alpha2/` owner.
pub(crate) const BARE: [(&str, &str); 7] = [
    ("title", "alpha2/title"),
    ("title_card", "alpha2/title-card"),
    ("lower_third", "alpha2/lower-third"),
    ("end_card", "alpha2/end-card"),
    ("logo", "alpha2/logo"),
    ("reframe", "alpha2/reframe"),
    ("comparison_grid", "alpha2/comparison-grid"),
];

fn bare_template(kind: &str) -> Option<&'static str> {
    BARE.iter()
        .find(|(name, _)| *name == kind)
        .map(|(_, id)| *id)
}

/// Whether `$if` takes its `then`, for a true bool or any other value that is given and not empty.
fn is_set(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(Value::Number(_)) => true,
    }
}

/// The JSON Schema (2020-12) of a template's data, with each parameter's title, description,
/// default and checks a schema can say; file rules are in `x-alpha2-media`.
///
/// # Errors
/// Returns where the template's header or parameters do not parse.
///
/// # Panics
/// Never; an object schema is always an object.
pub fn data_schema(template: &Value) -> Result<Value, ComposeError> {
    let header =
        header(template)?.ok_or_else(|| error("template", "a template has a `template` header"))?;
    let params = parse_params(template.get("params"), &mut Trail::new("template.params"))?;
    let mut schema = object_schema(&params);
    let object = schema.as_object_mut().expect("an object schema");
    object.insert(
        "$schema".to_owned(),
        json!("https://json-schema.org/draft/2020-12/schema"),
    );
    if let Some(name) = header.id.strip_prefix("alpha2/") {
        object.insert(
            "$id".to_owned(),
            json!(format!(
                "https://alpha2.sh/templates/{name}/v{}/data.json",
                header.version
            )),
        );
    }
    object.insert("title".to_owned(), json!(header.title.unwrap_or(header.id)));
    if let Some(description) = header.description {
        object.insert("description".to_owned(), json!(description));
    }
    Ok(schema)
}

/// Where a data schema's references to compose types point.
#[derive(Clone, Copy)]
enum Refs {
    /// The published compose schema, for a data schema of its own.
    Published,
    /// `#/$defs`, inside the compose schema.
    #[cfg_attr(not(feature = "schema"), allow(dead_code))]
    Local,
}

impl Refs {
    fn to(self, name: &str) -> Value {
        match self {
            Self::Published => {
                json!({"$ref": format!("{}#/$defs/{name}", crate::spec::COMPOSE_SCHEMA_ID)})
            }
            Self::Local => json!({"$ref": format!("#/$defs/{name}")}),
        }
    }
}

/// Compose schema variants for template nodes. Each 1st-party template gets typed variants for
/// its `alpha2/` id and bare name, and one variant takes any other `owner/name`.
#[cfg(feature = "schema")]
pub(crate) fn node_schemas() -> Vec<Value> {
    let placement = |properties: &mut Map<String, Value>| {
        properties.insert("id".to_owned(), json!({"type": "string", "description": "The node's name, for other nodes to refer to."}));
        properties.insert("at".to_owned(), json!({"type": "number", "description": "Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence."}));
        properties.insert("duration".to_owned(), json!({"type": "number", "description": "Length in seconds. Default: the template's own, else what its parent gives it."}));
        let described = |name: &str, description: &str| {
            let mut schema = Refs::Local.to(name);
            schema["description"] = json!(description);
            schema
        };
        properties.insert("inset".to_owned(), described("Inset", "Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`."));
        properties.insert(
            "enter".to_owned(),
            described("Motion", "How it comes in at its start."),
        );
        properties.insert(
            "exit".to_owned(),
            described("Motion", "How it goes out, ending at its end."),
        );
    };
    let mut variants = Vec::new();
    for template in crate::library::TEMPLATES.iter() {
        let header = header(template)
            .ok()
            .flatten()
            .expect("a built-in template has a header");
        let params = parse_params(template.get("params"), &mut Trail::new("template.params"))
            .expect("a built-in template's parameters parse");
        let data = object_schema_with(&params, Refs::Local);
        let description = header.description.clone().unwrap_or_default();
        if let Some((name, _)) = BARE.iter().find(|(_, id)| *id == header.id) {
            let mut properties = data["properties"].as_object().cloned().unwrap_or_default();
            properties.insert("type".to_owned(), json!({"const": name}));
            placement(&mut properties);
            let mut required = data["required"].as_array().cloned().unwrap_or_default();
            required.insert(0, json!("type"));
            variants.push(json!({
                "type": "object",
                "description": description,
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            }));
        }
        let mut properties = Map::new();
        properties.insert("type".to_owned(), json!({"const": header.id}));
        properties.insert(
            "version".to_owned(),
            json!({"const": header.version, "description": "The template's version."}),
        );
        let mut with = data.clone();
        with["description"] = json!("The template's data.");
        properties.insert("with".to_owned(), with);
        placement(&mut properties);
        let required = if data["required"]
            .as_array()
            .is_some_and(|list| !list.is_empty())
        {
            json!(["type", "with"])
        } else {
            json!(["type"])
        };
        variants.push(json!({
            "type": "object",
            "description": description,
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }));
    }
    let mut properties = Map::new();
    properties.insert(
        "type".to_owned(),
        json!({
            "type": "string",
            "pattern": "^[a-z0-9_-]+/[a-z0-9_-]+$",
            "not": {"pattern": "^alpha2/"},
            "description": "A template's `owner/name` id; the spec is compiled with it.",
        }),
    );
    properties.insert(
        "version".to_owned(),
        json!({"type": "integer", "minimum": 1, "description": "The template's version; when given, it must be the given template's."}),
    );
    properties.insert(
        "with".to_owned(),
        json!({"type": "object", "description": "The template's data."}),
    );
    placement(&mut properties);
    variants.push(json!({
        "type": "object",
        "description": "A node template by its id, bound to `with`.",
        "properties": properties,
        "required": ["type"],
        "additionalProperties": false,
    }));
    variants
}

fn object_schema(params: &[Param]) -> Value {
    object_schema_with(params, Refs::Published)
}

fn object_schema_with(params: &[Param], refs: Refs) -> Value {
    let properties = params
        .iter()
        .map(|param| (param.name.clone(), param_schema(param, refs)))
        .collect::<Map<_, _>>();
    let required = params
        .iter()
        .filter(|param| param.required && param.default.is_none())
        .map(|param| json!(param.name))
        .collect::<Vec<_>>();
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn param_schema(param: &Param, refs: Refs) -> Value {
    let mut schema = match &param.kind {
        ParamKind::Text {
            min_chars,
            max_chars,
            multiline,
        } => json!({
            "type": "string",
            "minLength": min_chars,
            "maxLength": max_chars,
            "pattern": (!multiline).then(|| format!("^[^{}]*$", LINE_BREAK.escape_default())),
        }),
        ParamKind::Media { accept, rules } => {
            let mut media = rules.clone();
            media.insert("accept".to_owned(), json!(accept));
            json!({
                "type": "string",
                "minLength": 1,
                "format": "uri-reference",
                "x-alpha2-media": media,
            })
        }
        ParamKind::Audio { rules } => {
            json!({
                "type": "string",
                "minLength": 1,
                "format": "uri-reference",
                "x-alpha2-audio": rules,
            })
        }
        ParamKind::Number { min, max } => json!({"type": "number", "minimum": min, "maximum": max}),
        ParamKind::Bool => json!({"type": "boolean"}),
        ParamKind::Enum(values) => json!({"enum": values}),
        ParamKind::Color => refs.to("SolidColor"),
        ParamKind::Font => json!({
            "type": "string",
            "minLength": 1,
            "description": "A font family the host has.",
        }),
        ParamKind::Node => refs.to("Node"),
        ParamKind::List {
            min_items,
            max_items,
            item,
        } => json!({
            "type": "array",
            "items": object_schema_with(item, refs),
            "minItems": min_items,
            "maxItems": max_items,
        }),
    };
    let object = schema.as_object_mut().expect("an object schema");
    object.retain(|_, value| !value.is_null());
    if let Some(title) = &param.title {
        object.insert("title".to_owned(), json!(title));
    }
    if let Some(description) = &param.description {
        object.insert("description".to_owned(), json!(description));
    }
    if let Some(default) = &param.default {
        object.insert("default".to_owned(), default.clone());
    }
    schema
}

/// Problems with a template, and with `data` for it when given: its header and parameters, the
/// parameters its body names, literal content a template leaves to its data or theme, and
/// whether it binds to a spec that parses. Without data it binds to sample data.
///
/// Paths are into the template (`template.params[0]`, `template.node.children[1]`) or the
/// data (`data.title`); a diagnostic has no place in the text.
#[must_use]
pub fn lint(template: &Value, data: Option<&Value>, templates: &[Value]) -> Vec<Diagnostic> {
    let length = template.to_string().len();
    issues(template, data, templates, length)
        .found
        .into_kept()
        .into_iter()
        .map(|finding| finding.diagnostic)
        .collect()
}

pub(crate) struct Issues {
    pub found: Findings,
    pub refused: bool,
}

impl Issues {
    fn add(&mut self, code: &'static Code, path: &Path, message: impl FnOnce() -> String) {
        self.refused |= code.severity == Severity::Error;
        self.found.add(path, || {
            Finding::bare(Diagnostic::new(code, path.clone(), message()))
        });
    }

    fn fail(&mut self, code: &'static Code, problem: ComposeError) {
        self.add(code, &path_of(&problem.path, "template"), || {
            problem.message
        });
    }
}

pub(crate) fn issues(
    template: &Value,
    data: Option<&Value>,
    templates: &[Value],
    text_length: usize,
) -> Issues {
    let mut issues = Issues {
        found: Findings::for_text(text_length),
        refused: false,
    };
    let header = match header(template) {
        Ok(Some(header)) => header,
        Ok(None) => {
            issues.fail(
                &TEMPLATE_HEADER,
                error("template", "a template has a `template` header"),
            );
            return issues;
        }
        Err(problem) => {
            issues.fail(&TEMPLATE_HEADER, problem);
            return issues;
        }
    };
    let declared = match parse_params(template.get("params"), &mut Trail::new("template.params")) {
        Ok(params) => params,
        Err(problem) => {
            issues.fail(&TEMPLATE_PARAMS, problem);
            return issues;
        }
    };
    let root = Path::root("template");
    let (body, mut path) = match header.kind {
        Kind::Node => (
            template.get("node").cloned().unwrap_or(Value::Null),
            root.key("node"),
        ),
        Kind::Video => {
            let mut body = template.as_object().cloned().unwrap_or_default();
            body.remove("template");
            body.remove("params");
            (Value::Object(body), root.clone())
        }
    };
    let mut used = BTreeSet::new();
    let mut scope = declared
        .iter()
        .map(|param| param.name.clone())
        .collect::<BTreeSet<_>>();
    names(
        &body,
        &mut scope,
        &mut used,
        &mut path,
        &mut issues,
        &declared,
    );
    if let Err((code, problem)) = sample_binding(template, header.kind, &declared, data, templates)
    {
        issues.fail(code, problem);
    }
    let params = root.key("params");
    for (index, param) in declared.iter().enumerate() {
        if !used.contains(&param.name) {
            issues.add(&TEMPLATE_UNUSED_PARAM, &params.index(index), || {
                format!("{} is declared but never used", param.name)
            });
        }
    }
    content(&body, None, &mut path, &mut issues);
    issues
}

fn sample_binding(
    template: &Value,
    kind: Kind,
    declared: &[Param],
    data: Option<&Value>,
    templates: &[Value],
) -> Result<(), (&'static Code, ComposeError)> {
    let refused = |problem| (&TEMPLATE_BIND, problem);
    let sample = data
        .cloned()
        .map_or_else(|| least_data(declared), Ok)
        .map_err(refused)?;
    let options = BindOptions {
        theme: None,
        templates: templates.to_vec(),
    };
    let bound = bind_as_compiled(template, &sample, &options).map_err(refused)?;
    let parsed = match kind {
        Kind::Video => crate::parse_spec(&bound.to_string())
            .map(|_| ())
            .map_err(|problem| {
                error(
                    &rerooted(&problem.path, "spec", "template"),
                    problem.message,
                )
            }),
        Kind::Node => {
            let text = bound.to_string();
            crate::de::from_value_at::<crate::spec::Node>(bound, "template.node").and_then(|_| {
                let node = |schema: &Schema| {
                    schema
                        .definition("Node")
                        .expect("the spec's schema defines a node")
                };
                crate::de::form_refusal(&text, node, "template.node").map_or(Ok(()), Err)
            })
        }
    };
    parsed.map_err(|problem| (&TEMPLATE_SPEC, problem))
}

fn rerooted(path: &str, from: &str, to: &str) -> String {
    path.strip_prefix(from)
        .filter(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
        .map_or_else(|| path.to_owned(), |rest| format!("{to}{rest}"))
}

/// Notes the parameters `value` names, flagging names no parameter or alias has and directives
/// on parameters of the wrong type.
fn names(
    value: &Value,
    scope: &mut BTreeSet<String>,
    used: &mut BTreeSet<String>,
    path: &mut Path,
    issues: &mut Issues,
    declared: &[Param],
) {
    let mut note = |name: &str, path: &Path, want: Option<&str>, issues: &mut Issues| {
        let root = name.split('.').next().unwrap_or(name);
        used.insert(root.to_owned());
        if !scope.contains(root) {
            issues.add(&TEMPLATE_UNKNOWN_PARAM, path, || {
                format!("{name} is not a parameter")
            });
        } else if let Some(want) = want
            && let Some(param) = declared.iter().find(|param| param.name == root)
            && !name.contains('.')
            && param.kind.name() != want
        {
            issues.add(&TEMPLATE_PARAM_TYPE, path, || {
                format!("{name} is a {} parameter, not a {want}", param.kind.name())
            });
        }
    };
    match value {
        Value::Object(object) => {
            for (directive, want) in [
                ("$param", None),
                ("$if", None),
                ("$switch", Some("enum")),
                ("$each", Some("list")),
            ] {
                if let Some(name) = object.get(directive).and_then(Value::as_str) {
                    note(name, path, want, issues);
                }
            }
            let alias = object
                .get("$each")
                .and(object.get("as"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let added = alias
                .as_ref()
                .is_some_and(|alias| scope.insert(alias.clone()));
            for (field, inner) in object {
                if field.starts_with('$') && field != "$theme" {
                    continue;
                }
                path.push(Segment::Key(field.clone()));
                names(inner, scope, used, path, issues, declared);
                path.pop();
            }
            if added && let Some(alias) = alias {
                scope.remove(&alias);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                path.push(Segment::Index(index));
                names(item, scope, used, path, issues, declared);
                path.pop();
            }
        }
        Value::String(text) => {
            let mut rest = text.as_str();
            while let Some(start) = rest.find("{{") {
                let after = &rest[start + 2..];
                if let Some(stripped) = after.strip_prefix("{{") {
                    rest = stripped;
                    continue;
                }
                let Some(end) = after.find("}}") else { break };
                note(after[..end].trim(), path, None, issues);
                rest = &after[end + 2..];
            }
        }
        _ => {}
    }
}

/// Flags literal files, colors and copy, which a template takes from its data and theme.
fn content(value: &Value, key: Option<&str>, path: &mut Path, issues: &mut Issues) {
    match value {
        Value::Object(object) => {
            if object.contains_key("$param") || object.contains_key("$theme") {
                return;
            }
            if let Ok(color) = serde_json::from_value::<alpha2_model::Rgba>(value.clone())
                && object.contains_key("red")
                && !structural(color)
            {
                issues.add(&TEMPLATE_LITERAL_COLOR, path, || {
                    "a template takes colors from its theme or data".to_owned()
                });
                return;
            }
            for (field, inner) in object {
                path.push(Segment::Key(field.clone()));
                content(inner, Some(field), path, issues);
                path.pop();
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                path.push(Segment::Index(index));
                content(item, key, path, issues);
                path.pop();
            }
        }
        Value::String(text) => {
            let key = key.unwrap_or_default();
            if FILE_KEYS.contains(&key) {
                issues.add(&TEMPLATE_LITERAL_MEDIA, path, || {
                    format!("a template takes files from its data, not \"{text}\"")
                });
            } else if text.starts_with('#')
                && let Some(color) = alpha2_model::Rgba::from_hex(text)
                && !structural(color)
            {
                issues.add(&TEMPLATE_LITERAL_COLOR, path, || {
                    format!("a template takes colors from its theme or data, not {text}")
                });
            } else if TEXT_KEYS.contains(&key) && literal_copy(text) {
                issues.add(&TEMPLATE_LITERAL_TEXT, path, || {
                    format!("a template takes its words from its data, not \"{text}\"")
                });
            }
        }
        _ => {}
    }
}

/// Whether `color` is structural: transparent, or black or white at any opacity.
#[allow(clippy::float_cmp)]
fn structural(color: alpha2_model::Rgba) -> bool {
    color.alpha == 0.0
        || [color.red, color.green, color.blue]
            .iter()
            .all(|part| *part == 0.0)
        || [color.red, color.green, color.blue]
            .iter()
            .all(|part| *part == 1.0)
}

/// Whether `text`, its `{{...}}` taken out, still holds a letter or digit.
fn literal_copy(text: &str) -> bool {
    let mut rest = text;
    let mut plain = String::new();
    while let Some(start) = rest.find("{{") {
        plain.push_str(&rest[..start]);
        match rest[start + 2..].find("}}") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => {
                rest = "";
            }
        }
    }
    plain.push_str(rest);
    plain.chars().any(char::is_alphanumeric)
}

/// [`sample_data`] for `params`, or why the least data they take is more than a binding makes.
fn least_data(params: &[Param]) -> Result<Value, ComposeError> {
    sample_data(params, &mut { MAX_BOUND_VALUES }).ok_or_else(|| {
        error(
            "template.params",
            format!("the least data the parameters take makes more than {MAX_BOUND_VALUES} values"),
        )
    })
}

/// Data that satisfies `params`, for checking a template without data of its own, made only
/// while it stays within [`MAX_BOUND_VALUES`] (`room` is what is left).
fn sample_data(params: &[Param], room: &mut usize) -> Option<Value> {
    let mut data = Map::new();
    for param in params {
        if param.default.is_some() || !param.required {
            continue;
        }
        *room = room.checked_sub(1)?;
        let value = match &param.kind {
            ParamKind::Text {
                min_chars,
                max_chars,
                ..
            } => {
                let least = min_chars.unwrap_or(1).max(1);
                let length = 4.clamp(least, max_chars.unwrap_or(u64::MAX).max(least));
                let length = usize::try_from(length).unwrap_or(4);
                *room = room.checked_sub(length / STRING_BYTES_PER_VALUE)?;
                json!("x".repeat(length))
            }
            ParamKind::Media { accept, .. } => {
                json!(if accept.iter().any(|kind| kind == "video") {
                    "sample.mp4"
                } else {
                    "sample.png"
                })
            }
            ParamKind::Audio { .. } => json!("sample.m4a"),
            ParamKind::Number { min, max } => json!(min.or(*max).unwrap_or(0.0)),
            ParamKind::Bool => json!(false),
            ParamKind::Enum(values) => json!(values[0]),
            ParamKind::Color => json!("#808080"),
            ParamKind::Font => json!("sans-serif"),
            ParamKind::Node => json!({"type": "color"}),
            ParamKind::List {
                min_items, item, ..
            } => {
                let count = usize::try_from(min_items.unwrap_or(1).max(1)).unwrap_or(1);
                let mut items = Vec::with_capacity(count.min(*room));
                for _ in 0..count {
                    *room = room.checked_sub(1)?;
                    items.push(sample_data(item, room)?);
                }
                Value::Array(items)
            }
        };
        data.insert(param.name.clone(), value);
    }
    Some(Value::Object(data))
}

#[cfg(test)]
mod tests;
