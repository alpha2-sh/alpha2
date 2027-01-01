//! Whether a document is written in the forms its schema has: the JSON kinds, tags and words.
//! Ranges, counts, references and unknown fields are the business of the document's own parser
//! and checks.

use std::borrow::Cow;
use std::fmt;

use serde::Deserialize;
use serde::de::{DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;

use crate::codes::{
    SHAPE_MISSING_TAG, SHAPE_NO_FORM, SHAPE_NOT_ONE_OF, SHAPE_UNKNOWN_TAG, SHAPE_WRONG_TYPE,
};
use crate::diagnostic::{Code, Diagnostic};
use crate::path::Path;
use crate::read;
use crate::schema::{Additional, Schema, SchemaId, SchemaNode, Types};
use crate::shape::{self, CheckOptions};
use crate::tree::{Node, Value};

const FORM_CODES: [&Code; 5] = [
    &SHAPE_WRONG_TYPE,
    &SHAPE_NOT_ONE_OF,
    &SHAPE_UNKNOWN_TAG,
    &SHAPE_MISSING_TAG,
    &SHAPE_NO_FORM,
];

/// The first place where `text`, JSON that its parser has accepted, is not in a form of the
/// schema node `at`; `None` when it fits. `path` is where the text stands in its document.
#[must_use]
pub fn check(schema: &Schema, at: SchemaId, text: &str, path: &Path) -> Option<Diagnostic> {
    if surely_fits(schema, at, text) {
        return None;
    }
    let tree = read::json(text, path).tree?;
    let options = CheckOptions {
        text_length: text.len(),
        ..CheckOptions::default()
    };
    shape::check_at(schema, at, &tree, path, &options)
        .into_kept()
        .into_iter()
        .map(|finding| finding.diagnostic)
        .find(|diagnostic| FORM_CODES.iter().any(|code| code.name == diagnostic.code))
}

fn surely_fits(schema: &Schema, at: SchemaId, text: &str) -> bool {
    let mut reader = serde_json::Deserializer::from_str(text);
    Form { schema, id: at }.deserialize(&mut reader).is_ok()
}

#[derive(Clone, Copy)]
struct Form<'s> {
    schema: &'s Schema,
    id: SchemaId,
}

#[derive(Deserialize)]
struct Name<'a>(#[serde(borrow)] Cow<'a, str>);

fn unsure<E: Error>() -> E {
    E::custom("the form is not settled by one look ahead")
}

fn is_text(node: &Node, text: &str) -> bool {
    matches!(&node.value, Value::Text(known) if **known == *text)
}

impl<'s> Form<'s> {
    const fn at(self, id: SchemaId) -> Self {
        Self { id, ..self }
    }

    fn rule(self) -> Option<(SchemaId, &'s SchemaNode)> {
        let id = self.schema.resolve(self.id);
        let rule = self.schema.node(id);
        (!rule.never && rule.reference.is_none()).then_some((id, rule))
    }

    fn takes(self, kind: Types, is: &impl Fn(&Node) -> bool) -> bool {
        self.rule().is_some_and(|(id, rule)| {
            if let Some(constant) = &rule.constant {
                is(constant)
            } else if let Some(choices) = &rule.choices {
                choices.iter().any(is)
            } else if rule.forms.is_empty() {
                self.schema.types(id).intersects(kind)
            } else {
                rule.forms.iter().any(|form| self.at(*form).takes(kind, is))
            }
        })
    }

    fn knows(self, key: &str) -> bool {
        self.rule().is_some_and(|(_, rule)| {
            rule.property(key).is_some() || rule.forms.iter().any(|form| self.at(*form).knows(key))
        })
    }

    fn is_object(self) -> bool {
        self.schema.types(self.id).contains(Types::OBJECT)
    }

    fn only(self, rule: &'s SchemaNode, fits: impl Fn(Self) -> bool) -> Option<Self> {
        let mut fitting = rule
            .forms
            .iter()
            .map(|form| self.at(*form))
            .filter(|form| fits(*form));
        fitting.next().filter(|_| fitting.next().is_none())
    }

    fn scalar<E: Error>(self, kind: Types, is: impl Fn(&Node) -> bool) -> Result<(), E> {
        if self.takes(kind, &is) {
            Ok(())
        } else {
            Err(unsure())
        }
    }

    fn number<E: Error>(self, value: impl Into<Node> + Copy) -> Result<(), E> {
        self.scalar(Types::NUMBER.union(Types::INTEGER), |node| {
            node.same_value(&value.into())
        })
    }

    fn array(mut self) -> Option<&'s SchemaNode> {
        loop {
            let (id, rule) = self.rule()?;
            if rule.forms.is_empty() {
                return self.schema.types(id).contains(Types::ARRAY).then_some(rule);
            }
            self = self.only(rule, |form| {
                self.schema.types(form.id).contains(Types::ARRAY)
            })?;
        }
    }
}

struct Object<'s, 'de> {
    rule: &'s SchemaNode,
    first: Option<Cow<'de, str>>,
    held: Vec<(Cow<'de, str>, &'de RawValue)>,
    owed: Option<&'s str>,
}

impl<'s> Form<'s> {
    fn object<'de, A: MapAccess<'de>>(mut self, map: &mut A) -> Result<Object<'s, 'de>, A::Error> {
        let mut first = map.next_key::<Name<'de>>()?.map(|name| name.0);
        let mut held = Vec::new();
        let mut tag: Option<(Cow<'de, str>, Cow<'de, str>)> = None;
        let mut owed = None;
        loop {
            let (_, rule) = self.rule().ok_or_else(unsure)?;
            if rule.forms.is_empty() {
                if !self.is_object() {
                    return Err(unsure());
                }
                return Ok(Object {
                    rule,
                    first,
                    held,
                    owed,
                });
            }
            let known = rule.tag.as_deref().or(rule.partial_tag.as_deref());
            if tag.is_none() && known.is_some() && first.as_deref() == known {
                tag = first.take().zip(Some(map.next_value::<Name<'de>>()?.0));
            }
            if let Some((key, value)) = tag.as_ref().filter(|(key, _)| Some(&**key) == known) {
                self = self
                    .only(rule, |form| {
                        self.schema
                            .tag_value(form.id, key)
                            .is_some_and(|node| is_text(node, value))
                    })
                    .ok_or_else(unsure)?;
                continue;
            }
            let form = self.only(rule, Self::is_object).or_else(|| {
                self.only(rule, |form| {
                    let mut seen = held
                        .iter()
                        .map(|(key, _)| key)
                        .chain(tag.as_ref().map(|(key, _)| key))
                        .chain(&first);
                    form.is_object() && seen.all(|key| form.knows(key))
                })
            });
            if let Some(form) = form {
                if let Some(known) = known.filter(|known| form.knows(known)) {
                    if owed.is_some_and(|other| other != known) {
                        return Err(unsure());
                    }
                    owed = Some(known);
                }
                self = form;
                continue;
            }
            if known.is_none() || tag.is_some() || first.is_none() {
                return Err(unsure());
            }
            while let Some(key) = first.take_if(|key| Some(&**key) != known) {
                held.push((key, map.next_value()?));
                first = map.next_key::<Name<'de>>()?.map(|name| name.0);
            }
        }
    }

    fn field<E: Error>(
        self,
        rule: &SchemaNode,
        key: &str,
        expected: &mut usize,
    ) -> Result<Option<Self>, E> {
        let count = rule.properties.len();
        let known = (0..count)
            .map(|offset| (*expected + offset) % count)
            .find(|index| rule.properties[*index].0 == *key);
        let field = match known {
            Some(index) => {
                *expected = index + 1;
                Additional::Schema(rule.properties[index].1)
            }
            None => rule.additional.unwrap_or(Additional::Allowed),
        };
        match field {
            Additional::Schema(id) => Ok(Some(self.at(id))),
            Additional::Allowed => Ok(None),
            Additional::Denied => Err(unsure()),
        }
    }
}

impl<'de> DeserializeSeed<'de> for Form<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Form<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a value in a form of the schema")
    }

    fn visit_unit<E: Error>(self) -> Result<(), E> {
        self.scalar(Types::NULL, |node| matches!(node.value, Value::Null))
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<(), E> {
        self.scalar(
            Types::BOOLEAN,
            |node| matches!(node.value, Value::Bool(known) if known == value),
        )
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<(), E> {
        self.number(value)
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<(), E> {
        self.number(value)
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<(), E> {
        self.number(value)
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<(), E> {
        self.scalar(Types::STRING, |node| is_text(node, text))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<(), A::Error> {
        let rule = self.array().ok_or_else(unsure)?;
        let leading = rule.prefix_items.iter().copied().map(Additional::Schema);
        for item in leading.map(Some).chain(std::iter::repeat(rule.items)) {
            let more = match item {
                Some(Additional::Schema(id)) => items.next_element_seed(self.at(id))?.is_some(),
                Some(Additional::Allowed) | None => items.next_element::<IgnoredAny>()?.is_some(),
                Some(Additional::Denied) => match items.next_element::<IgnoredAny>()? {
                    Some(_) => return Err(unsure()),
                    None => false,
                },
            };
            if !more {
                break;
            }
        }
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let Object {
            rule,
            mut first,
            held,
            mut owed,
        } = self.object(&mut map)?;
        let mut expected = 0;
        for (key, text) in held {
            if owed == Some(&*key) {
                owed = None;
            }
            if let Some(form) = self.field::<A::Error>(rule, &key, &mut expected)? {
                let mut reader = serde_json::Deserializer::from_str(text.get());
                form.deserialize(&mut reader).map_err(A::Error::custom)?;
            }
        }
        loop {
            let key = match first.take() {
                Some(key) => key,
                None => match map.next_key::<Name<'de>>()? {
                    Some(Name(key)) => key,
                    None if owed.is_some() => return Err(unsure()),
                    None => return Ok(()),
                },
            };
            if owed == Some(&*key) {
                owed = None;
            }
            match self.field::<A::Error>(rule, &key, &mut expected)? {
                Some(form) => map.next_value_seed(form)?,
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
    }
}
