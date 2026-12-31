//! Sequences with a count limit, refused while the document is parsed: reading stops at the
//! first element over the limit, so an over-long sequence never allocates its length.
//!
//! Use as `#[serde(deserialize_with = "crate::bounded::seq::<_, _, { LIMIT }>")]` beside
//! `#[cfg_attr(feature = "schema", schemars(length(max = LIMIT)))]`, which states the same limit
//! as `maxItems`. `validate()` keeps its count checks for projects built in memory.

use serde::de::{Deserialize, Deserializer, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;
use std::thread::LocalKey;

use crate::{
    LayoutNode, MAX_LAYOUT_DEPTH, MAX_LAYOUT_NODES, MAX_SHAPE_DEPTH, MAX_SHAPE_ITEMS, ShapeItem,
};

thread_local! {
    #[cfg_attr(
        target_os = "android",
        allow(
            clippy::missing_const_for_thread_local,
            reason = "clippy misreads the emulated-TLS expansion on Android"
        )
    )]
    static LAYOUT_NESTING: Cell<usize> = const { Cell::new(0) };
    #[cfg_attr(
        target_os = "android",
        allow(
            clippy::missing_const_for_thread_local,
            reason = "clippy misreads the emulated-TLS expansion on Android"
        )
    )]
    static SHAPE_NESTING: Cell<usize> = const { Cell::new(0) };
}

/// Elements reserved before any is read, whatever length the input claims.
const FIRST_CAPACITY: usize = 1_024;

struct Bounded<T, const MAX: usize>(Vec<T>);

impl<'de, T: Deserialize<'de>, const MAX: usize> Deserialize<'de> for Bounded<T, MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Elements<T, const MAX: usize>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>, const MAX: usize> Visitor<'de> for Elements<T, MAX> {
            type Value = Vec<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "a sequence of at most {MAX} elements")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
                let hint = seq.size_hint().unwrap_or(0);
                let mut elements = Vec::with_capacity(hint.min(MAX).min(FIRST_CAPACITY));
                while elements.len() < MAX {
                    match seq.next_element()? {
                        Some(element) => elements.push(element),
                        None => return Ok(elements),
                    }
                }
                if seq.next_element::<IgnoredAny>()?.is_some() {
                    return Err(A::Error::invalid_length(MAX + 1, &self));
                }
                Ok(elements)
            }
        }

        deserializer
            .deserialize_seq(Elements::<T, MAX>(PhantomData))
            .map(Self)
    }
}

/// Reads a sequence of at most `MAX` elements.
pub(crate) fn seq<'de, D, T, const MAX: usize>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Bounded::<T, MAX>::deserialize(deserializer).map(|bounded| bounded.0)
}

struct Nested {
    nesting: &'static LocalKey<Cell<usize>>,
    before: usize,
}

impl Nested {
    fn enter(nesting: &'static LocalKey<Cell<usize>>) -> (Self, usize) {
        let before = nesting.get();
        nesting.set(before + 1);
        (Self { nesting, before }, before + 1)
    }
}

impl Drop for Nested {
    fn drop(&mut self) {
        self.nesting.set(self.before);
    }
}

fn seq_within_depth<'de, D, T, const MAX: usize>(
    deserializer: D,
    nesting: &'static LocalKey<Cell<usize>>,
    deepest: usize,
    stand_in: Option<fn() -> T>,
) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let (_level, level) = Nested::enter(nesting);
    if level <= deepest {
        let boxed = Bounded::<Box<T>, MAX>::deserialize(deserializer)?.0;
        return Ok(boxed.into_iter().map(|element| *element).collect());
    }
    if crate::tagged::reads_directly() {
        return Err(D::Error::custom("nested deeper than a direct read goes"));
    }
    let skipped = Bounded::<IgnoredAny, MAX>::deserialize(deserializer)?
        .0
        .len();
    Ok(stand_in
        .filter(|_| skipped > 0)
        .map(|stand_in| stand_in())
        .into_iter()
        .collect())
}

pub(crate) fn layout_children<'de, D>(deserializer: D) -> Result<Vec<LayoutNode>, D::Error>
where
    D: Deserializer<'de>,
{
    seq_within_depth::<D, LayoutNode, MAX_LAYOUT_NODES>(
        deserializer,
        &LAYOUT_NESTING,
        MAX_LAYOUT_DEPTH - 1,
        Some(LayoutNode::default),
    )
}

pub(crate) fn shape_group_items<'de, D>(deserializer: D) -> Result<Vec<ShapeItem>, D::Error>
where
    D: Deserializer<'de>,
{
    seq_within_depth::<D, ShapeItem, MAX_SHAPE_ITEMS>(
        deserializer,
        &SHAPE_NESTING,
        MAX_SHAPE_DEPTH - 1,
        None,
    )
}

/// Reads an optional sequence of at most `MAX` elements.
pub(crate) fn option_seq<'de, D, T, const MAX: usize>(
    deserializer: D,
) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<Bounded<T, MAX>>::deserialize(deserializer).map(|bounded| bounded.map(|b| b.0))
}

/// Reads a map of at most `MAX` entries; a repeated key counts once, as it is kept once.
pub(crate) fn map<'de, D, K, V, const MAX: usize>(
    deserializer: D,
) -> Result<BTreeMap<K, V>, D::Error>
where
    D: Deserializer<'de>,
    K: Deserialize<'de> + Ord,
    V: Deserialize<'de>,
{
    struct Entries<K, V, const MAX: usize>(PhantomData<(K, V)>);

    impl<'de, K, V, const MAX: usize> Visitor<'de> for Entries<K, V, MAX>
    where
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
    {
        type Value = BTreeMap<K, V>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "a map of at most {MAX} entries")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<BTreeMap<K, V>, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some((key, value)) = access.next_entry()? {
                entries.insert(key, value);
                if entries.len() > MAX {
                    return Err(A::Error::invalid_length(MAX + 1, &self));
                }
            }
            Ok(entries)
        }
    }

    deserializer.deserialize_map(Entries::<K, V, MAX>(PhantomData))
}

struct UniqueValue(Value);

impl<'de> Deserialize<'de> for UniqueValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AnyValue;

        impl<'de> Visitor<'de> for AnyValue {
            type Value = Value;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any valid JSON value")
            }

            fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
                Ok(value.into())
            }

            fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
                Ok(value.into())
            }

            fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
                Ok(value.into())
            }

            fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
                Ok(value.into())
            }

            fn visit_str<E>(self, value: &str) -> Result<Value, E> {
                Ok(value.into())
            }

            fn visit_string<E>(self, value: String) -> Result<Value, E> {
                Ok(value.into())
            }

            fn visit_none<E>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }

            fn visit_unit<E>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }

            fn visit_some<D: Deserializer<'de>>(self, value: D) -> Result<Value, D::Error> {
                unique_value(value)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
                let hint = seq.size_hint().unwrap_or(0);
                let mut items = Vec::with_capacity(hint.min(FIRST_CAPACITY));
                while let Some(UniqueValue(item)) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Value::Array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
                let mut fields = Map::new();
                while let Some(name) = access.next_key::<String>()? {
                    if fields.contains_key(&name) {
                        return Err(A::Error::custom(format!("duplicate field `{name}`")));
                    }
                    let UniqueValue(field) = access.next_value()?;
                    fields.insert(name, field);
                }
                Ok(Value::Object(fields))
            }
        }

        deserializer.deserialize_any(AnyValue).map(Self)
    }
}

pub(crate) fn unique_value<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
    UniqueValue::deserialize(deserializer).map(|value| value.0)
}
