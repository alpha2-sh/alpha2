//! A run's params held to the descriptor's `params_schema`.

use serde_json::{Map, Number, Value};

/// Where `params` breaks `schema`, as a path and reason. Covers the JSON Schema keywords descriptors
/// use: `type`, `enum`, `const`, `properties`, `required`, `additionalProperties`, `items`,
/// `minItems`, `maxItems`, `minimum`, `maximum`, `minLength` and `maxLength`; any other keyword is
/// ignored. A number without a fraction is an integer, lengths count code points, and `enum` and
/// `const` compare objects whatever their key order.
#[must_use]
pub fn params_problem(schema: &Value, params: &Map<String, Value>) -> Option<String> {
    problem(schema, Item::Object(params), "params")
}

#[derive(Clone, Copy)]
enum Item<'a> {
    Object(&'a Map<String, Value>),
    Other(&'a Value),
}

impl<'a> From<&'a Value> for Item<'a> {
    fn from(value: &'a Value) -> Self {
        value.as_object().map_or(Self::Other(value), Self::Object)
    }
}

impl Item<'_> {
    fn kind(self) -> &'static str {
        match self {
            Self::Object(_) | Self::Other(Value::Object(_)) => "object",
            Self::Other(Value::Null) => "null",
            Self::Other(Value::Bool(_)) => "boolean",
            Self::Other(Value::String(_)) => "string",
            Self::Other(Value::Array(_)) => "array",
            Self::Other(Value::Number(number)) if is_whole(number) => "integer",
            Self::Other(Value::Number(_)) => "number",
        }
    }

    fn text(self) -> String {
        let mut out = String::new();
        match self {
            Self::Object(object) => write_object(object, &mut out),
            Self::Other(value) => write_value(value, &mut out),
        }
        out
    }
}

fn problem(schema: &Value, item: Item<'_>, at: &str) -> Option<String> {
    let rules = schema.as_object()?;
    if let Some(wanted) = rules.get("type") {
        let kinds: Vec<&str> = match wanted {
            Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
            one => one.as_str().into_iter().collect(),
        };
        let actual = item.kind();
        if !kinds
            .iter()
            .any(|kind| *kind == actual || (*kind == "number" && actual == "integer"))
        {
            return Some(format!("{at} must be {}", kinds.join(" or ")));
        }
    }
    if let Some(Value::Array(choices)) = rules.get("enum") {
        let text = item.text();
        if !choices
            .iter()
            .any(|choice| Item::from(choice).text() == text)
        {
            let choices = choices
                .iter()
                .map(|choice| Item::from(choice).text())
                .collect::<Vec<_>>()
                .join(",");
            return Some(format!("{at} must be one of [{choices}]"));
        }
    }
    if let Some(only) = rules.get("const") {
        let only = Item::from(only).text();
        if item.text() != only {
            return Some(format!("{at} must be {only}"));
        }
    }
    match item {
        Item::Object(object) => object_problem(rules, object, at),
        Item::Other(value) => value_problem(rules, value, at),
    }
}

fn value_problem(rules: &Map<String, Value>, value: &Value, at: &str) -> Option<String> {
    let bound = |name: &str| rules.get(name).and_then(Value::as_f64);
    let printed = |name: &str| rules.get(name).map(|bound| Item::from(bound).text());
    match value {
        Value::Number(number) => {
            let number = number.as_f64()?;
            if bound("minimum").is_some_and(|least| number < least) {
                return Some(format!("{at} must be at least {}", printed("minimum")?));
            }
            if bound("maximum").is_some_and(|most| number > most) {
                return Some(format!("{at} must be at most {}", printed("maximum")?));
            }
            None
        }
        Value::String(text) => {
            let length = counted(text.chars().count());
            if bound("minLength").is_some_and(|least| length < least) {
                return Some(format!("{at} is too short"));
            }
            bound("maxLength")
                .is_some_and(|most| length > most)
                .then(|| format!("{at} is too long"))
        }
        Value::Array(items) => {
            let length = counted(items.len());
            if bound("minItems").is_some_and(|least| length < least) {
                return Some(format!("{at} has too few items"));
            }
            if bound("maxItems").is_some_and(|most| length > most) {
                return Some(format!("{at} has too many items"));
            }
            let rules = rules.get("items")?;
            items
                .iter()
                .enumerate()
                .find_map(|(index, item)| problem(rules, item.into(), &format!("{at}[{index}]")))
        }
        Value::Null | Value::Bool(_) | Value::Object(_) => None,
    }
}

fn object_problem(
    rules: &Map<String, Value>,
    object: &Map<String, Value>,
    at: &str,
) -> Option<String> {
    let missing = rules
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|name| !object.contains_key(*name));
    if let Some(name) = missing {
        return Some(format!("{at}.{name} is required"));
    }
    let declared = rules.get("properties").and_then(Value::as_object);
    let others = rules.get("additionalProperties");
    object.iter().find_map(|(name, item)| {
        let at = format!("{at}.{name}");
        match (declared.and_then(|declared| declared.get(name)), others) {
            (None, Some(Value::Bool(false))) => Some(format!("{at} is not allowed")),
            (Some(rules), _) | (None, Some(rules)) => problem(rules, item.into(), &at),
            (None, None) => None,
        }
    })
}

fn counted(length: usize) -> f64 {
    f64::from(u32::try_from(length).unwrap_or(u32::MAX))
}

fn is_whole(number: &Number) -> bool {
    !number.is_f64() || number.as_f64().is_some_and(|number| number.fract() == 0.0)
}

fn write_value(value: &Value, out: &mut String) {
    match value {
        Value::Object(object) => write_object(object, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(item, out);
            }
            out.push(']');
        }
        Value::Number(number) => {
            let text = number.to_string();
            out.push_str(match text.strip_suffix(".0") {
                Some("-0") => "0",
                Some(whole) => whole,
                None => &text,
            });
        }
        other => out.push_str(&other.to_string()),
    }
}

fn write_object(object: &Map<String, Value>, out: &mut String) {
    let mut entries: Vec<_> = object.iter().collect();
    entries.sort_unstable_by_key(|(name, _)| *name);
    out.push('{');
    for (index, (name, value)) in entries.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&Value::from(name.as_str()).to_string());
        out.push(':');
        write_value(value, out);
    }
    out.push('}');
}
