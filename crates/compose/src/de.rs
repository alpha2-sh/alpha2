//! Spec parsing that reports where in the spec an error lies.
//!
//! `serde_path_to_error` does not follow paths into the buffered content of tagged or
//! untagged enums, which is where a spec's nodes are. Those enums parse by hand here: each
//! picks its variant by tag or JSON type, parses it with its own path, and passes that path
//! up in the error message for the level above to join.

use alpha2_diagnose::forms;
use alpha2_diagnose::schema::{Schema, SchemaId};
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::ComposeError;
use crate::diagnose::{path_of, spec_schema};
use crate::spec::{
    Anim, BoxChild, Canvas, EasingChoice, Ellipsis, FrameRateChoice, Inset, LayoutSize, Loudness,
    MediaItem, Node, PaintChoice, Size, SolidColor, Stop, ThemeChoice, TransitionChoice,
};

/// Marks a message that carries the path below the value that failed.
const MARK: char = '\u{0}';

/// A problem and where it lies, below some value.
pub(crate) struct Located {
    /// `serde_path_to_error`'s form: `children[2].text`, or `.` for the value itself.
    pub path: String,
    pub message: String,
}

/// `inner` (a path below `outer`) joined to `outer`.
pub(crate) fn join(outer: &str, inner: &str) -> String {
    match (outer, inner) {
        (".", inner) => inner.to_owned(),
        (outer, ".") => outer.to_owned(),
        (outer, inner) if inner.starts_with('[') => format!("{outer}{inner}"),
        (outer, inner) => format!("{outer}.{inner}"),
    }
}

/// Parses `value` as `T`, the path through any enum included.
pub(crate) fn from_value<T: DeserializeOwned>(value: Value) -> Result<T, Located> {
    serde_path_to_error::deserialize(value).map_err(|error| {
        let outer = error.path().to_string();
        let message = error.into_inner().to_string();
        match message
            .strip_prefix(MARK)
            .and_then(|rest| rest.split_once(MARK))
        {
            Some((inner, message)) => Located {
                path: join(&outer, inner),
                message: message.to_owned(),
            },
            None => Located {
                path: outer,
                message: without_type_name(message),
            },
        }
    })
}

pub(crate) fn from_value_at<T: DeserializeOwned>(
    value: Value,
    root: &str,
) -> Result<T, ComposeError> {
    from_value(value)
        .map_err(|located| ComposeError::new(&join(root, &located.path), located.message))
}

pub(crate) fn form_refusal(
    text: &str,
    at: impl FnOnce(&Schema) -> SchemaId,
    root: &str,
) -> Option<ComposeError> {
    let schema = spec_schema();
    let found = forms::check(schema, at(schema), text, &path_of(root, "spec"))?;
    Some(ComposeError::new(&found.path.to_string(), found.message))
}

fn without_type_name(message: String) -> String {
    [", expected struct ", ", expected internally tagged enum "]
        .iter()
        .find_map(|expected| message.split_once(expected))
        .map(|(found, _)| format!("{found}, expected an object"))
        .unwrap_or(message)
}

/// A JSON text as a value, refusing an object that gives a name more than once, which JSON
/// leaves to the reader (RFC 8259, section 4).
pub(crate) fn json(text: &str) -> Result<Value, Located> {
    let whole = |error: serde_json::Error| Located {
        path: ".".to_owned(),
        message: error.to_string(),
    };
    let mut reader = serde_json::Deserializer::from_str(text);
    let Unique(value) = serde_path_to_error::deserialize(&mut reader).map_err(|error| {
        let outer = error.path().to_string();
        let error = error.into_inner();
        let message = error.to_string();
        let position = format!(" at line {} column {}", error.line(), error.column());
        match message
            .strip_suffix(&position)
            .and_then(|message| message.strip_prefix(MARK))
            .and_then(|rest| rest.split_once(MARK))
        {
            Some((key, message)) => Located {
                path: join(&outer, key),
                message: message.to_owned(),
            },
            None => whole(error),
        }
    })?;
    reader.end().map_err(whole)?;
    Ok(value)
}

struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueVisitor).map(Unique)
    }
}

struct UniqueVisitor;

impl<'de> serde::de::Visitor<'de> for UniqueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(Unique(value)) = seq.next_element()? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut object = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if object.contains_key(&key) {
                return Err(A::Error::custom(format!(
                    "{MARK}{key}{MARK}the field \"{key}\" is given more than once"
                )));
            }
            let Unique(value) = map.next_value()?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}

/// A serde error carrying `located`'s path up.
#[allow(clippy::needless_pass_by_value)]
fn carry<E: serde::de::Error>(located: Located) -> E {
    E::custom(format!("{MARK}{}{MARK}{}", located.path, located.message))
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

fn node(mut value: Value) -> Result<Node, Located> {
    let here = |message: String| Located {
        path: ".".to_owned(),
        message,
    };
    let Value::Object(map) = &mut value else {
        return Err(here(format!(
            "a node is an object with a `type`, not {}",
            kind_of(&value)
        )));
    };
    let tag = match map.remove("type") {
        Some(Value::String(tag)) => tag,
        Some(other) => {
            return Err(Located {
                path: "type".to_owned(),
                message: format!("a node's type is a string, not {}", kind_of(&other)),
            });
        }
        None => return Err(here("a node has a `type`".to_owned())),
    };
    match tag.as_str() {
        "sequence" => from_value(value).map(Node::Sequence),
        "stack" => from_value(value).map(Node::Stack),
        "grid" => from_value(value).map(Node::Grid),
        "media" => from_value(value).map(Node::Media),
        "text" => from_value(value).map(Node::Text),
        "color" => from_value(value).map(Node::Color),
        "generator" => from_value(value).map(Node::Generator),
        "captions" => from_value(value).map(Node::Captions),
        "layout" => from_value(value).map(Node::Layout),
        "audio" => from_value(value).map(Node::Audio),
        "raw" => from_value(value).map(Node::Raw),
        "slideshow" => from_value(value).map(Node::Slideshow),
        "captioned_video" => from_value(value).map(Node::CaptionedVideo),
        "music_bed" => from_value(value).map(Node::MusicBed),
        "counter" => from_value(value).map(Node::Counter),
        "group" => from_value(value).map(Node::Group),
        "adjustment" => from_value(value).map(Node::Adjustment),
        "shape" => from_value(value).map(Node::Shape),
        "matte" => from_value(value).map(Node::Matte),
        "mask" => from_value(value).map(Node::Mask),
        "box" => from_value(value).map(Node::Box),
        other => Err(Located {
            path: "type".to_owned(),
            message: format!(
                "unknown node type \"{other}\"; the types are {}",
                NODE_TYPES.join(", ")
            ),
        }),
    }
}

/// Every node type, as specs write them.
pub(crate) const NODE_TYPES: [&str; 28] = [
    "sequence",
    "stack",
    "grid",
    "media",
    "text",
    "color",
    "generator",
    "captions",
    "layout",
    "audio",
    "raw",
    "slideshow",
    "captioned_video",
    "title",
    "title_card",
    "lower_third",
    "end_card",
    "comparison_grid",
    "reframe",
    "logo",
    "music_bed",
    "counter",
    "group",
    "adjustment",
    "shape",
    "matte",
    "mask",
    "box",
];

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        node(Value::deserialize(deserializer)?).map_err(carry)
    }
}

/// Parses `value` by its JSON type: a string with `string`, anything else with `other`.
fn by_type<T, E: serde::de::Error>(
    value: Value,
    string: impl FnOnce(String) -> T,
    other: impl FnOnce(Value) -> Result<T, Located>,
) -> Result<T, E> {
    match value {
        Value::String(text) => Ok(string(text)),
        value => other(value).map_err(carry),
    }
}

fn object<T: DeserializeOwned>(value: Value, expected: &str) -> Result<T, Located> {
    if value.is_object() {
        from_value(value)
    } else {
        Err(not(expected, &value))
    }
}

impl<'de> Deserialize<'de> for MediaItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        by_type(Value::deserialize(deserializer)?, Self::Path, |value| {
            node(value).map(|node| Self::Node(Box::new(node)))
        })
    }
}

impl<'de> Deserialize<'de> for Canvas {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        by_type(Value::deserialize(deserializer)?, Self::Preset, |value| {
            object(value, "a preset name or a canvas object").map(Self::Custom)
        })
    }
}

impl<'de> Deserialize<'de> for ThemeChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        by_type(Value::deserialize(deserializer)?, Self::Named, |value| {
            object(value, "a theme name or a theme object")
                .map(|theme| Self::Custom(Box::new(theme)))
        })
    }
}

impl<'de> Deserialize<'de> for TransitionChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        by_type(Value::deserialize(deserializer)?, Self::Named, |value| {
            object(value, "a transition name or a transition object").map(Self::Given)
        })
    }
}

impl<'de> Deserialize<'de> for EasingChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        by_type(Value::deserialize(deserializer)?, Self::Named, |value| {
            if value.get("type").and_then(Value::as_str) == Some("spring") {
                from_value(value).map(Self::Spring)
            } else {
                object(value, "an easing name or an easing object").map(Self::Curve)
            }
        })
    }
}

impl<'de> Deserialize<'de> for Loudness {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::Number(number) => number
                .as_f64()
                .map(Self::Lufs)
                .ok_or_else(|| D::Error::custom("the loudness is a number of LUFS")),
            value => object(
                value,
                "a number of LUFS or {target_lufs, true_peak_ceiling_dbtp}",
            )
            .map(Self::Target)
            .map_err(carry),
        }
    }
}

impl<'de> Deserialize<'de> for Inset {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match &value {
            #[allow(clippy::cast_possible_truncation)]
            Value::Number(number) => number
                .as_f64()
                .map(|pixels| Self::Uniform(pixels as f32))
                .ok_or_else(|| D::Error::custom("an inset is pixels")),
            Value::Array(_) => from_value(value).map(Self::Sides).map_err(carry),
            other => Err(D::Error::custom(format!(
                "an inset is pixels, or [top, right, bottom, left] pixels, not {}",
                kind_of(other)
            ))),
        }
    }
}

impl<'de> Deserialize<'de> for FrameRateChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::Number(number) => number
                .as_f64()
                .map(Self::Number)
                .ok_or_else(|| D::Error::custom("a frame rate is a number")),
            value => object(value, "frames per second, or {num, den}")
                .map(Self::Exact)
                .map_err(carry),
        }
    }
}

fn not(expected: &str, value: &Value) -> Located {
    Located {
        path: ".".to_owned(),
        message: format!("expected {expected}, not {}", kind_of(value)),
    }
}

fn has(value: &Value, field: &str) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.contains_key(field))
}

#[allow(clippy::cast_possible_truncation)]
fn number(value: &Value) -> Option<f32> {
    value.as_f64().map(|number| number as f32)
}

impl<'de> Deserialize<'de> for SolidColor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match &value {
            Value::Object(object) if object.contains_key("$theme") => {
                from_value(value).map(Self::Theme)
            }
            Value::Object(_) | Value::String(_) => from_value(value).map(Self::Color),
            _ => Err(not(
                "a color: CSS hex, a color object or a theme color",
                &value,
            )),
        }
        .map_err(carry)
    }
}

impl<'de> Deserialize<'de> for PaintChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match &value {
            Value::Object(object) if object.contains_key("$theme") => {
                from_value(value).map(Self::Theme)
            }
            Value::Object(object) if object.contains_key("linear") => {
                from_value(value).map(Self::Linear)
            }
            Value::Object(object) if object.contains_key("radial") => {
                from_value(value).map(Self::Radial)
            }
            Value::Object(object) if object.contains_key("conic") => {
                from_value(value).map(Self::Conic)
            }
            Value::Object(_) | Value::String(_) => from_value(value).map(Self::Color),
            _ => Err(not(
                "a paint: CSS hex, a color object, a theme color or a gradient",
                &value,
            )),
        }
        .map_err(carry)
    }
}

impl<'de> Deserialize<'de> for Stop {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if has(&value, "color") || has(&value, "offset") {
            from_value(value).map(Self::At)
        } else {
            from_value(value).map(Self::Even)
        }
        .map_err(carry)
    }
}

impl<'de> Deserialize<'de> for Size {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match number(&value) {
            Some(pixels) => Ok(Self::Pixels(pixels)),
            None => object(value, "pixels or a theme length").map(Self::Theme),
        }
        .map_err(carry)
    }
}

impl<'de> Deserialize<'de> for LayoutSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        by_type(Value::deserialize(deserializer)?, Self::Pixels, |value| {
            number(&value).map(Self::Fraction).ok_or_else(|| {
                not(
                    "a fraction of the picture's shorter side or \"<n>px\"",
                    &value,
                )
            })
        })
    }
}

impl<'de> Deserialize<'de> for Ellipsis {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        by_type(Value::deserialize(deserializer)?, Self::Text, |value| {
            value
                .as_bool()
                .map(Self::Shown)
                .ok_or_else(|| not("true, false or a text", &value))
        })
    }
}

impl<'de> Deserialize<'de> for BoxChild {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if has(&value, "node") {
            from_value(value).map(Self::Placed)
        } else {
            node(value).map(Self::Plain)
        }
        .map_err(carry)
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Anim<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if has(&value, "keys") {
            from_value(value).map(Self::Keys)
        } else if has(&value, "from") {
            from_value(value).map(Self::Ramp)
        } else if value.is_array() && !accepts_array::<T>() {
            Err(not("a value, `{from, to}` or `{keys}`", &value))
        } else {
            from_value(value).map(Self::Value)
        }
        .map_err(carry)
    }
}

fn accepts_array<T: DeserializeOwned>() -> bool {
    serde_json::from_value::<T>(serde_json::json!([0, 0])).is_ok()
        || serde_json::from_value::<T>(serde_json::json!([0, 0, 0, 0])).is_ok()
}
