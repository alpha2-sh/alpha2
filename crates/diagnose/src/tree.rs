//! A document as a tree of values, read from text or built by a program.

use std::fmt;

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq, Serializer};
use serde::{Deserialize, Serialize};

use crate::path::{Path, Segment};

/// A place in the text a node was read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Span {
    /// Byte offset of the first byte, in UTF-8.
    pub offset: usize,
    /// Length in bytes.
    pub length: usize,
    /// Line of the first byte, from 1.
    pub line: u32,
    /// Column of the first byte, from 1, counted in characters (Unicode scalar values).
    pub column: u32,
}

impl Span {
    /// The byte offset just past the span.
    #[must_use]
    pub const fn end(&self) -> usize {
        self.offset + self.length
    }

    /// Whether `offset` lies inside the span (its end excluded, an empty span holding its start).
    #[must_use]
    pub const fn holds(&self, offset: usize) -> bool {
        offset >= self.offset && (offset < self.end() || offset == self.offset)
    }
}

/// One value of a document and where it was read from.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// The value.
    pub value: Value,
    /// Where it was read from; `None` for a node built by a program or changed by a fix.
    pub span: Option<Span>,
}

/// The kinds of value a document holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number, kept as it was spelt.
    Number(Number),
    /// A string.
    Text(String),
    /// An array.
    List(Vec<Node>),
    /// An object, its entries in document order; a repeated key is kept.
    Map(Vec<Entry>),
}

/// One key and value of a map.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The key.
    pub key: String,
    /// Where the key was read from, its quotes included.
    pub key_span: Option<Span>,
    /// The value.
    pub value: Node,
}

/// What a number's spelling says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberKind {
    /// Digits only, with an optional minus, and not `-0`.
    Integer,
    /// A fraction, an exponent or `-0`.
    Decimal,
    /// `NaN` or an infinity, which JSON cannot spell; only a recovering reader makes one.
    NotFinite,
}

/// A number as it was spelt, so `1920.0` and `1920` stay apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Number {
    text: String,
    kind: NumberKind,
}

impl Number {
    /// A number from a JSON spelling, or `None` when `text` is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let kind = json_number_kind(text)?;
        Some(Self {
            text: text.to_owned(),
            kind,
        })
    }

    /// An integer.
    #[must_use]
    pub fn integer(value: i64) -> Self {
        Self {
            text: value.to_string(),
            kind: NumberKind::Integer,
        }
    }

    /// An unsigned integer.
    #[must_use]
    pub fn unsigned(value: u64) -> Self {
        Self {
            text: value.to_string(),
            kind: NumberKind::Integer,
        }
    }

    /// A float in its shortest spelling that reads back to it; `NaN` and infinities are kept
    /// as [`NumberKind::NotFinite`].
    #[must_use]
    pub fn float(value: f64) -> Self {
        if !value.is_finite() {
            return Self::not_finite(if value.is_nan() {
                "NaN"
            } else if value > 0.0 {
                "Infinity"
            } else {
                "-Infinity"
            });
        }
        let text = format!("{value:?}");
        let kind = json_number_kind(&text).unwrap_or(NumberKind::Decimal);
        Self { text, kind }
    }

    pub(crate) fn not_finite(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            kind: NumberKind::NotFinite,
        }
    }

    /// The spelling.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// What the spelling says.
    #[must_use]
    pub const fn kind(&self) -> NumberKind {
        self.kind
    }

    /// The value as a double (an infinity past its range, `NaN` for `NaN`).
    #[must_use]
    pub fn as_f64(&self) -> f64 {
        match self.text.as_str() {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            text => text.parse().unwrap_or(f64::NAN),
        }
    }

    /// The value when the spelling is an integer that fits in 128 bits.
    #[must_use]
    pub fn as_i128(&self) -> Option<i128> {
        (self.kind == NumberKind::Integer)
            .then(|| self.text.parse().ok())
            .flatten()
    }

    /// The value when it is a whole number, whatever the spelling (`1920.0` gives 1920).
    #[must_use]
    pub fn whole(&self) -> Option<i128> {
        match self.kind {
            NumberKind::Integer => self.as_i128(),
            NumberKind::Decimal => whole_decimal(&self.text),
            NumberKind::NotFinite => None,
        }
    }
}

fn whole_decimal(text: &str) -> Option<i128> {
    let (negative, unsigned) = text
        .strip_prefix('-')
        .map_or((false, text), |rest| (true, rest));
    let (mantissa, exponent) = unsigned
        .split_once(['e', 'E'])
        .map_or((unsigned, None), |(mantissa, exponent)| {
            (mantissa, Some(exponent))
        });
    let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let (integer, fraction) = (integer.as_bytes(), fraction.as_bytes());
    if !integer.iter().chain(fraction).all(u8::is_ascii_digit) {
        return None;
    }
    let digit = |index: usize| {
        integer
            .get(index)
            .or_else(|| fraction.get(index.checked_sub(integer.len())?))
            .map_or(0, |byte| byte - b'0')
    };
    let count = integer.len() + fraction.len();
    let Some(first) = (0..count).find(|index| digit(*index) != 0) else {
        return Some(0);
    };
    let last = (0..count).rev().find(|index| digit(*index) != 0)?;
    let point = i128::try_from(integer.len())
        .ok()?
        .saturating_add(exponent.map_or(Some(0), exponent_value)?);
    let (first, last) = (i128::try_from(first).ok()?, i128::try_from(last).ok()?);
    if last >= point || point - first > i128::from(MAX_I128_DIGITS) {
        return None;
    }
    let mut value: i128 = 0;
    for index in first..point {
        let digit = i128::from(digit(usize::try_from(index).ok()?));
        value = value.checked_mul(10)?;
        value = if negative {
            value.checked_sub(digit)?
        } else {
            value.checked_add(digit)?
        };
    }
    Some(value)
}

const MAX_I128_DIGITS: u8 = 39;

fn exponent_value(text: &str) -> Option<i128> {
    let (negative, digits) = match text.as_bytes() {
        [b'-', digits @ ..] => (true, digits),
        [b'+', digits @ ..] | digits => (false, digits),
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let magnitude = digits.iter().fold(0_i128, |value, digit| {
        value
            .saturating_mul(10)
            .saturating_add(i128::from(digit - b'0'))
    });
    Some(if negative { -magnitude } else { magnitude })
}

impl fmt::Display for Number {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

fn json_number_kind(text: &str) -> Option<NumberKind> {
    let bytes = text.as_bytes();
    let mut at = usize::from(bytes.first() == Some(&b'-'));
    let digits = |at: &mut usize| {
        let start = *at;
        while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
            *at += 1;
        }
        *at - start
    };
    let integer_start = at;
    let integer_digits = digits(&mut at);
    if integer_digits == 0 || (integer_digits > 1 && bytes[integer_start] == b'0') {
        return None;
    }
    let mut decimal = false;
    if bytes.get(at) == Some(&b'.') {
        at += 1;
        if digits(&mut at) == 0 {
            return None;
        }
        decimal = true;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        if digits(&mut at) == 0 {
            return None;
        }
        decimal = true;
    }
    if at != bytes.len() {
        return None;
    }
    Some(if decimal || text == "-0" {
        NumberKind::Decimal
    } else {
        NumberKind::Integer
    })
}

impl Node {
    /// A node without a place in a text.
    #[must_use]
    pub const fn new(value: Value) -> Self {
        Self { value, span: None }
    }

    /// `null`.
    #[must_use]
    pub const fn null() -> Self {
        Self::new(Value::Null)
    }

    /// A boolean.
    #[must_use]
    pub const fn bool(value: bool) -> Self {
        Self::new(Value::Bool(value))
    }

    /// An integer.
    #[must_use]
    pub fn integer(value: i64) -> Self {
        Self::new(Value::Number(Number::integer(value)))
    }

    /// A float.
    #[must_use]
    pub fn float(value: f64) -> Self {
        Self::new(Value::Number(Number::float(value)))
    }

    /// A number.
    #[must_use]
    pub const fn number(value: Number) -> Self {
        Self::new(Value::Number(value))
    }

    /// A string.
    #[must_use]
    pub fn text(value: impl Into<String>) -> Self {
        Self::new(Value::Text(value.into()))
    }

    /// An array.
    #[must_use]
    pub const fn list(items: Vec<Self>) -> Self {
        Self::new(Value::List(items))
    }

    /// An object from keys and values, in order.
    #[must_use]
    pub fn map<K: Into<String>>(entries: impl IntoIterator<Item = (K, Self)>) -> Self {
        Self::new(Value::Map(
            entries
                .into_iter()
                .map(|(key, value)| Entry {
                    key: key.into(),
                    key_span: None,
                    value,
                })
                .collect(),
        ))
    }

    /// The JSON name of the value's kind: `null`, `boolean`, `number`, `string`, `array` or
    /// `object`.
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self.value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::Text(_) => "string",
            Value::List(_) => "array",
            Value::Map(_) => "object",
        }
    }

    /// The string, when the node is one.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match &self.value {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The number, when the node is one.
    #[must_use]
    pub const fn as_number(&self) -> Option<&Number> {
        match &self.value {
            Value::Number(number) => Some(number),
            _ => None,
        }
    }

    /// The boolean, when the node is one.
    #[must_use]
    pub const fn as_bool(&self) -> Option<bool> {
        match self.value {
            Value::Bool(value) => Some(value),
            _ => None,
        }
    }

    /// The items, when the node is an array.
    #[must_use]
    pub fn as_list(&self) -> Option<&[Self]> {
        match &self.value {
            Value::List(items) => Some(items),
            _ => None,
        }
    }

    /// The entries, when the node is an object.
    #[must_use]
    pub fn as_map(&self) -> Option<&[Entry]> {
        match &self.value {
            Value::Map(entries) => Some(entries),
            _ => None,
        }
    }

    /// The value under `key` in an object; of a repeated key, the last, as JSON readers keep.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        self.as_map()?
            .iter()
            .rev()
            .find(|entry| entry.key == key)
            .map(|entry| &entry.value)
    }

    /// The entry under `key` in an object (the last of a repeated key).
    #[must_use]
    pub fn entry(&self, key: &str) -> Option<&Entry> {
        self.as_map()?.iter().rev().find(|entry| entry.key == key)
    }

    /// The node a path names, its root name ignored.
    #[must_use]
    pub fn at(&self, path: &Path) -> Option<&Self> {
        path.segments()
            .iter()
            .try_fold(self, |node, segment| node.child(segment))
    }

    /// The node a path names, for change.
    pub fn at_mut(&mut self, path: &Path) -> Option<&mut Self> {
        path.segments()
            .iter()
            .try_fold(self, |node, segment| node.child_mut(segment))
    }

    /// The child a segment names.
    #[must_use]
    pub fn child(&self, segment: &Segment) -> Option<&Self> {
        match (segment, &self.value) {
            (Segment::Key(key), Value::Map(_)) => self.get(key),
            (Segment::Index(index), Value::List(items)) => items.get(*index),
            _ => None,
        }
    }

    /// The child a segment names, for change.
    pub fn child_mut(&mut self, segment: &Segment) -> Option<&mut Self> {
        match (segment, &mut self.value) {
            (Segment::Key(key), Value::Map(entries)) => entries
                .iter_mut()
                .rev()
                .find(|entry| entry.key == *key)
                .map(|entry| &mut entry.value),
            (Segment::Index(index), Value::List(items)) => items.get_mut(*index),
            _ => None,
        }
    }

    /// The number of nodes in the tree, this one included.
    #[must_use]
    pub fn count(&self) -> usize {
        1 + match &self.value {
            Value::List(items) => items.iter().map(Self::count).sum(),
            Value::Map(entries) => entries.iter().map(|entry| entry.value.count()).sum(),
            _ => 0,
        }
    }

    /// Whether two trees hold the same document, places ignored: keys in order, repeated keys
    /// kept, numbers by their spelling.
    #[must_use]
    pub fn same_document(&self, other: &Self) -> bool {
        match (&self.value, &other.value) {
            (Value::List(left), Value::List(right)) => {
                left.len() == right.len()
                    && left
                        .iter()
                        .zip(right)
                        .all(|(left, right)| left.same_document(right))
            }
            (Value::Map(left), Value::Map(right)) => {
                left.len() == right.len()
                    && left.iter().zip(right).all(|(left, right)| {
                        left.key == right.key && left.value.same_document(&right.value)
                    })
            }
            (left, right) => left == right,
        }
    }

    /// Whether two values are equal as JSON values: numbers by value, objects by their last
    /// value per key whatever the order.
    #[must_use]
    pub fn same_value(&self, other: &Self) -> bool {
        match (&self.value, &other.value) {
            (Value::Number(left), Value::Number(right)) => {
                match (left.as_i128(), right.as_i128()) {
                    (Some(left), Some(right)) => left == right,
                    _ => left.as_f64().total_cmp(&right.as_f64()).is_eq(),
                }
            }
            (Value::List(left), Value::List(right)) => {
                left.len() == right.len()
                    && left
                        .iter()
                        .zip(right)
                        .all(|(left, right)| left.same_value(right))
            }
            (Value::Map(left), Value::Map(_)) => {
                map_keys(self) == map_keys(other)
                    && left.iter().all(|entry| {
                        self.get(&entry.key)
                            .zip(other.get(&entry.key))
                            .is_some_and(|(left, right)| left.same_value(right))
                    })
            }
            (left, right) => left == right,
        }
    }

    /// The tree with every place removed, as a program would build it.
    #[must_use]
    pub fn without_spans(mut self) -> Self {
        self.clear_spans();
        self
    }

    fn clear_spans(&mut self) {
        self.span = None;
        match &mut self.value {
            Value::List(items) => items.iter_mut().for_each(Self::clear_spans),
            Value::Map(entries) => {
                for entry in entries {
                    entry.key_span = None;
                    entry.value.clear_spans();
                }
            }
            _ => {}
        }
    }
}

fn map_keys(node: &Node) -> Vec<&str> {
    let mut keys: Vec<&str> = node
        .as_map()
        .unwrap_or_default()
        .iter()
        .map(|entry| entry.key.as_str())
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

impl From<bool> for Node {
    fn from(value: bool) -> Self {
        Self::bool(value)
    }
}

impl From<i64> for Node {
    fn from(value: i64) -> Self {
        Self::integer(value)
    }
}

impl From<u64> for Node {
    fn from(value: u64) -> Self {
        Self::number(Number::unsigned(value))
    }
}

impl From<usize> for Node {
    fn from(value: usize) -> Self {
        Self::number(Number::unsigned(value as u64))
    }
}

impl From<f64> for Node {
    fn from(value: f64) -> Self {
        Self::float(value)
    }
}

impl From<&str> for Node {
    fn from(value: &str) -> Self {
        Self::text(value)
    }
}

impl From<String> for Node {
    fn from(value: String) -> Self {
        Self::text(value)
    }
}

impl<T: Into<Self>> From<Vec<T>> for Node {
    fn from(items: Vec<T>) -> Self {
        Self::list(items.into_iter().map(Into::into).collect())
    }
}

impl Serialize for Node {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.value {
            Value::Null => serializer.serialize_unit(),
            Value::Bool(value) => serializer.serialize_bool(*value),
            Value::Number(number) => {
                if let Some(value) = number.as_i128() {
                    if let Ok(value) = i64::try_from(value) {
                        return serializer.serialize_i64(value);
                    }
                    if let Ok(value) = u64::try_from(value) {
                        return serializer.serialize_u64(value);
                    }
                    return serializer.serialize_i128(value);
                }
                let value = number.as_f64();
                if value.is_finite() {
                    serializer.serialize_f64(value)
                } else {
                    serializer.serialize_unit()
                }
            }
            Value::Text(text) => serializer.serialize_str(text),
            Value::List(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Value::Map(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for entry in entries {
                    map.serialize_entry(&entry.key, &entry.value)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(NodeVisitor)
    }
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Node, E> {
        Ok(Node::null())
    }

    fn visit_none<E: de::Error>(self) -> Result<Node, E> {
        Ok(Node::null())
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Node, D::Error> {
        Node::deserialize(deserializer)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Node, E> {
        Ok(Node::bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Node, E> {
        Ok(Node::integer(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Node, E> {
        Ok(Node::from(value))
    }

    fn visit_i128<E: de::Error>(self, value: i128) -> Result<Node, E> {
        Ok(Node::number(Number {
            text: value.to_string(),
            kind: NumberKind::Integer,
        }))
    }

    fn visit_u128<E: de::Error>(self, value: u128) -> Result<Node, E> {
        Ok(Node::number(Number {
            text: value.to_string(),
            kind: NumberKind::Integer,
        }))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Node, E> {
        Ok(Node::float(value))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Node, E> {
        Ok(Node::text(value))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Node, E> {
        Ok(Node::text(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Node::list(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
        let mut entries = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Node>()? {
            entries.push((key, value));
        }
        Ok(Node::map(entries))
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for Node {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Value".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "description": "Any JSON value." })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_spelling_sets_its_kind() {
        assert_eq!(Number::parse("1920").unwrap().kind(), NumberKind::Integer);
        assert_eq!(Number::parse("1920.0").unwrap().kind(), NumberKind::Decimal);
        assert_eq!(Number::parse("1e3").unwrap().kind(), NumberKind::Decimal);
        assert_eq!(Number::parse("-0").unwrap().kind(), NumberKind::Decimal);
        assert_eq!(Number::parse("-12").unwrap().kind(), NumberKind::Integer);
        for bad in ["", "-", "01", "1.", ".5", "+1", "1e", "1e+", "0x10", "NaN"] {
            assert!(Number::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn number_values() {
        assert_eq!(Number::parse("1920.0").unwrap().whole(), Some(1920));
        assert_eq!(Number::parse("1920.5").unwrap().whole(), None);
        assert_eq!(Number::parse("1920.0").unwrap().as_i128(), None);
        assert_eq!(
            Number::parse("18446744073709551616").unwrap().as_i128(),
            Some(1 << 64)
        );
        assert_eq!(Number::float(0.5).text(), "0.5");
        assert_eq!(Number::float(1.0).kind(), NumberKind::Decimal);
        assert_eq!(Number::float(f64::NAN).kind(), NumberKind::NotFinite);
    }

    #[test]
    fn a_whole_decimal_spelling_keeps_every_digit() {
        assert_eq!(
            Number::parse("123456789012345678.0").unwrap().whole(),
            Some(123_456_789_012_345_678)
        );
        assert_eq!(
            Number::parse("18446744073709551615.0").unwrap().whole(),
            Some(18_446_744_073_709_551_615)
        );
        assert_eq!(Number::parse("1920.00000000000001").unwrap().whole(), None);
    }

    #[test]
    fn whole_reads_exponents_zeros_and_the_ends_of_the_range() {
        let whole = |text: &str| Number::parse(text).unwrap().whole();
        assert_eq!(whole("1.92e3"), Some(1920));
        assert_eq!(whole("1.92E+3"), Some(1920));
        assert_eq!(whole("1.9205e3"), None);
        assert_eq!(whole("-12e-1"), None);
        assert_eq!(whole("-120e-1"), Some(-12));
        for zero in [
            "-0",
            "-0.0",
            "0e100",
            "0.0e-100",
            "0e99999999999999999999999999999999999999999",
        ] {
            assert_eq!(whole(zero), Some(0), "{zero}");
        }
        assert_eq!(whole(&format!("0.{}1e41", "0".repeat(40))), Some(1));
        assert_eq!(whole(&format!("1{}e-41", "0".repeat(41))), Some(1));
        assert_eq!(
            whole("-170141183460469231731687303715884105728.0"),
            Some(i128::MIN)
        );
        assert_eq!(
            whole("170141183460469231731687303715884105727.0"),
            Some(i128::MAX)
        );
        assert_eq!(whole("170141183460469231731687303715884105728.0"), None);
        for far in [
            "1e400",
            "1e-400",
            "1e99999999999999999999999999999999999999999",
            "1e-99999999999999999999999999999999999999999",
        ] {
            assert_eq!(whole(far), None, "{far}");
        }
        assert_eq!(Number::not_finite("Infinity").whole(), None);
    }

    #[test]
    fn get_takes_the_last_repeated_key() {
        let node = Node::map([("a", Node::integer(1)), ("a", Node::integer(2))]);
        assert_eq!(node.get("a"), Some(&Node::integer(2)));
        assert_eq!(node.count(), 3);
    }

    #[test]
    fn same_value_ignores_spelling_and_order() {
        let left = Node::map([("a", Node::integer(1)), ("b", Node::float(2.0))]);
        let right = Node::map([("b", Node::integer(2)), ("a", Node::float(1.0))]);
        assert!(left.same_value(&right));
        assert!(!left.same_document(&right));
    }

    #[test]
    fn at_follows_keys_and_indexes() {
        let node = Node::map([("a", Node::list(vec![Node::null(), Node::text("x")]))]);
        let path = Path::root("doc").key("a").index(1);
        assert_eq!(node.at(&path), Some(&Node::text("x")));
        assert_eq!(node.at(&Path::root("doc").key("b")), None);
    }
}
