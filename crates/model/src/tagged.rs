//! Reads an internally tagged object whose tag comes first without the copy serde's derive makes.

use serde::de::value::{CowStrDeserializer, MapAccessDeserializer};
use serde::de::{Deserialize, DeserializeOwned, DeserializeSeed, Deserializer, MapAccess, Visitor};
use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;
use std::marker::PhantomData;

thread_local! {
    #[cfg_attr(
        target_os = "android",
        allow(
            clippy::missing_const_for_thread_local,
            reason = "clippy misreads the emulated-TLS expansion on Android"
        )
    )]
    static DIRECT: Cell<bool> = const { Cell::new(false) };
}

struct Direct {
    before: bool,
}

impl Direct {
    fn enter() -> Self {
        Self {
            before: DIRECT.replace(true),
        }
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        DIRECT.set(self.before);
    }
}

pub(crate) fn reads_directly() -> bool {
    DIRECT.get()
}

pub(crate) fn directly_from_json<T: DeserializeOwned>(json: &str) -> serde_json::Result<T> {
    let _direct = Direct::enter();
    serde_json::from_str(json)
}

pub(crate) fn from_json_else_as_derived<T: DeserializeOwned>(json: &str) -> serde_json::Result<T> {
    directly_from_json(json).or_else(|_| serde_json::from_str(json))
}

pub(crate) trait Tagged<'de>: Sized {
    const TAG: &'static str;

    fn read_fields<A: MapAccess<'de>>(
        variant: &str,
        fields: &mut A,
    ) -> Option<Result<Self, A::Error>>;

    fn read_buffered<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>;
}

pub(crate) fn read<'de, T: Tagged<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    if reads_directly() {
        deserializer.deserialize_map(TagFirst(PhantomData))
    } else {
        T::read_buffered(deserializer)
    }
}

pub(crate) fn fields<'de, T: Deserialize<'de>, A: MapAccess<'de>>(
    fields: &mut A,
) -> Result<T, A::Error> {
    T::deserialize(MapAccessDeserializer::new(fields))
}

struct TagFirst<T>(PhantomData<T>);

impl<'de, T: Tagged<'de>> Visitor<'de> for TagFirst<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "an object with a `{}`", T::TAG)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut rest: A) -> Result<T, A::Error> {
        let key = rest.next_key::<Name<'de>>()?.map(|name| name.0);
        let value = if key.as_deref() == Some(T::TAG) {
            let Name(variant) = rest.next_value()?;
            if let Some(read) = T::read_fields(&variant, &mut rest) {
                return read;
            }
            Some(variant)
        } else {
            None
        };
        T::read_buffered(MapAccessDeserializer::new(Resumed { key, value, rest }))
    }
}

#[derive(serde::Deserialize)]
struct Name<'a>(#[serde(borrow)] Cow<'a, str>);

struct Resumed<'de, A> {
    key: Option<Cow<'de, str>>,
    value: Option<Cow<'de, str>>,
    rest: A,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for Resumed<'de, A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        match self.key.take() {
            Some(key) => seed.deserialize(CowStrDeserializer::new(key)).map(Some),
            None => self.rest.next_key_seed(seed),
        }
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, A::Error> {
        match self.value.take() {
            Some(value) => seed.deserialize(CowStrDeserializer::new(value)),
            None => self.rest.next_value_seed(seed),
        }
    }
}
