//! Identity of a media source.

use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::fmt;

/// The most bytes of UTF-8 in an identifier of a project document, and in the names a document
/// gives effect parameters, effect resources, and composition inputs and controls.
pub const MAX_ID_BYTES: usize = 256;

macro_rules! define_id {
    ($name:ident, $description:literal) => {
        #[doc = $description]
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                if value.len() > MAX_ID_BYTES {
                    return Err(D::Error::custom(IdError::TooLong));
                }
                Self::new(value).map_err(D::Error::custom)
            }
        }

        impl $name {
            /// Creates an identifier from a non-empty, stable external value.
            ///
            /// UUIDs and ULIDs are suitable. The engine never generates IDs; the document author
            /// owns identity.
            ///
            /// A document's identifiers have at most [`MAX_ID_BYTES`] bytes; a longer value is
            /// refused where a document is read or validated, not here.
            ///
            /// # Errors
            ///
            /// Returns [`IdError::Empty`] when `value` is empty.
            pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
                let value = value.into();
                if value.is_empty() {
                    Err(IdError::Empty)
                } else {
                    Ok(Self(value))
                }
            }

            /// Returns this identifier as its serialized string value.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        #[cfg(feature = "schema")]
        impl schemars::JsonSchema for $name {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }

            fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
                schemars::json_schema!({
                    "description": $description,
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_ID_BYTES,
                })
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

define_id!(SourceId, "A stable media-source identifier.");

/// An error returned when an identifier cannot be constructed.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum IdError {
    /// IDs must contain at least one character.
    Empty,
    /// An ID in a document has at most [`MAX_ID_BYTES`] bytes.
    TooLong,
}

impl std::error::Error for IdError {}

impl fmt::Display for IdError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("identifier must not be empty"),
            Self::TooLong => {
                write!(formatter, "identifier is longer than {MAX_ID_BYTES} bytes")
            }
        }
    }
}
