//! Text style values that read bare or keyframed.

use serde::{Deserialize, Serialize};

use crate::{Animated, AnimatedValue, Keyframe};

/// A text style value: the bare value, or an [`Animated`] value of the `constant` or `keyframes`
/// mode, told apart by a `mode` key. A constant is written bare.
///
/// Keyframes are in the holder's time, as text animators' are. A text's places are on its
/// picture clock, so the value takes no `data` and no `split` mode.
#[derive(Clone, Debug, PartialEq)]
pub struct Styled<T>(Animated<T>);

impl<T> Styled<T> {
    /// `value` at every time.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(Animated::Constant { value })
    }

    /// `animation` as a style value; `None` for a `split` or `data` value or no keyframes.
    #[must_use]
    pub fn keyed(animation: Animated<T>) -> Option<Self> {
        match &animation {
            Animated::Constant { .. } => Some(Self(animation)),
            Animated::Keyframes { keyframes, .. } if !keyframes.is_empty() => Some(Self(animation)),
            Animated::Keyframes { .. } | Animated::Split { .. } | Animated::Data(_) => None,
        }
    }

    /// The value as an animation: `constant` or `keyframes`.
    #[must_use]
    pub const fn animation(&self) -> &Animated<T> {
        &self.0
    }

    /// The value, when it is constant.
    #[must_use]
    pub const fn constant(&self) -> Option<&T> {
        match &self.0 {
            Animated::Constant { value } => Some(value),
            Animated::Keyframes { .. } | Animated::Split { .. } | Animated::Data(_) => None,
        }
    }

    /// Whether the value has keyframes.
    #[must_use]
    pub const fn varies(&self) -> bool {
        self.0.varies()
    }

    /// The constant value, or the first keyframe's. A style sampled at a time holds constants
    /// only.
    ///
    /// # Panics
    /// Never: [`Styled::keyed`] refuses every animation without a value.
    #[must_use]
    pub fn get(&self) -> &T {
        match &self.0 {
            Animated::Constant { value } => value,
            Animated::Keyframes { keyframes, .. } => {
                &keyframes
                    .first()
                    .expect("a keyed style value has keyframes")
                    .value
            }
            Animated::Split { .. } | Animated::Data(_) => {
                unreachable!("a style value is constant or keyed")
            }
        }
    }

    /// Every value the animation names: the constant, or each keyframe's.
    pub fn values(&self) -> impl Iterator<Item = &T> {
        let (constant, keyframes): (Option<&T>, &[Keyframe<T>]) = match &self.0 {
            Animated::Constant { value } => (Some(value), &[]),
            Animated::Keyframes { keyframes, .. } => (None, keyframes),
            Animated::Split { .. } | Animated::Data(_) => (None, &[]),
        };
        constant
            .into_iter()
            .chain(keyframes.iter().map(|keyframe| &keyframe.value))
    }
}

impl<T: AnimatedValue> Styled<T> {
    pub(crate) fn valid(&self, check: impl Fn(&T) -> bool) -> bool {
        match &self.0 {
            Animated::Constant { value } => check(value),
            Animated::Keyframes {
                keyframes,
                before,
                after,
            } => {
                crate::animation::valid_keyframes(keyframes, *before, *after)
                    && keyframes.iter().all(|keyframe| check(&keyframe.value))
            }
            Animated::Split { .. } | Animated::Data(_) => false,
        }
    }
}

impl Styled<crate::Paint> {
    pub(crate) fn valid_paint(&self) -> bool {
        self.valid(crate::Paint::is_valid)
            && match &self.0 {
                Animated::Keyframes { keyframes, .. } => {
                    crate::checks::paints_share_structure(keyframes)
                }
                Animated::Constant { .. } | Animated::Split { .. } | Animated::Data(_) => true,
            }
    }
}

impl<T> From<T> for Styled<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T: Default> Default for Styled<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: PartialEq> Styled<T> {
    /// Whether the value is the constant `value`.
    #[must_use]
    pub fn is(&self, value: &T) -> bool {
        self.constant() == Some(value)
    }
}

impl<'de, T: serde::de::DeserializeOwned + AnimatedValue> Deserialize<'de> for Styled<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = serde_json::Value::deserialize(deserializer)?;
        if value.get("mode").is_none() {
            return T::deserialize(value)
                .map(Self::new)
                .map_err(D::Error::custom);
        }
        let animation = Animated::<T>::deserialize(value).map_err(D::Error::custom)?;
        Self::keyed(animation).ok_or_else(|| {
            D::Error::custom(
                "a text style value takes the `constant` or `keyframes` mode, with keyframes",
            )
        })
    }
}

impl<T: Serialize> Serialize for Styled<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            Animated::Constant { value } => value.serialize(serializer),
            animation => animation.serialize(serializer),
        }
    }
}

#[cfg(feature = "schema")]
impl<T: schemars::JsonSchema + AnimatedValue> schemars::JsonSchema for Styled<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        format!("Styled_{}", T::schema_name()).into()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        format!("alpha2_model::Styled<{}>", T::schema_id()).into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut bare = generator.subschema_for::<T>();
        bare.insert("description".to_owned(), "The value, written bare.".into());
        let mut keyed = generator.subschema_for::<Keyframed<T>>();
        keyed.insert(
            "description".to_owned(),
            "The value as an object with `mode`: `constant` or `keyframes`.".into(),
        );
        schemars::json_schema!({
            "description": "A text style value: the bare value, or an object with `mode` that is \
                            constant or controlled by sorted keyframes. A constant is written bare.",
            "anyOf": [bare, keyed],
        })
    }
}

#[cfg(feature = "schema")]
struct Keyframed<T>(std::marker::PhantomData<T>);

#[cfg(feature = "schema")]
impl<T: schemars::JsonSchema + AnimatedValue> schemars::JsonSchema for Keyframed<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        format!("Keyframed_{}", T::schema_name()).into()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        format!("alpha2_model::Keyframed<{}>", T::schema_id()).into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut schema = Animated::<T>::json_schema(generator);
        if T::ACCEPTS_DATA {
            crate::schema::drop_variant(&mut schema, "mode", "split");
            crate::schema::drop_data_mode(&mut schema);
            schema.insert(
                "description".to_owned(),
                "A value that is constant or controlled by sorted keyframes.".into(),
            );
        }
        schema
    }
}

#[cfg(test)]
#[path = "styled_tests.rs"]
mod tests;
