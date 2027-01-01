//! A plugin's manifest, naming its identity, artifacts, resources and extractor descriptor.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use alpha2_diagnose::{Path, Segment, forms};
use alpha2_media::shown_url;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use super::Descriptor;
#[cfg(feature = "schema")]
use super::descriptor::PLAIN_TEXT_PATTERN;
use super::descriptor::plain_text;

/// The longest manifest text accepted.
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
/// Most artifacts one manifest lists.
pub const MAX_PLUGIN_ARTIFACTS: usize = 64;
/// Most resources one manifest lists.
pub const MAX_PLUGIN_RESOURCES: usize = 64;
/// The longest artifact a manifest may pin, in bytes.
pub const MAX_PLUGIN_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;
/// The longest resource a manifest may pin, in bytes: what a wasm module's memory can address.
pub const MAX_PLUGIN_RESOURCE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// The most bytes a manifest's resources may pin together.
pub const MAX_PLUGIN_RESOURCES_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// A plugin's manifest.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    /// Reverse-DNS id, equal to the descriptor's.
    pub id: String,
    /// The package's semantic version.
    pub version: String,
    /// The plugin ABI, `alpha2-plugin/1`.
    #[cfg_attr(feature = "schema", schemars(extend("const" = alpha2_plugin_abi::ABI)))]
    pub abi: String,
    /// The contract the plugin implements.
    pub kind: PluginKind,
    /// The code, one artifact per target.
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub artifacts: Vec<PluginArtifact>,
    /// Files the plugin reads through `resource()`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<PluginResource>,
    /// What an interface shows about the plugin. The engine ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<PluginAbout>,
    /// The descriptor `describe()` returns.
    pub descriptor: Descriptor,
}

/// The longest `about.name`, in characters.
pub const MAX_ABOUT_NAME_CHARS: usize = 80;
/// The longest `about.summary`, in characters.
pub const MAX_ABOUT_SUMMARY_CHARS: usize = 400;
/// The longest `about.author`, in characters.
pub const MAX_ABOUT_AUTHOR_CHARS: usize = 80;
/// The longest `about.homepage`, in characters.
pub const MAX_ABOUT_HOMEPAGE_CHARS: usize = 2048;
/// The longest `about.license`, in characters.
pub const MAX_ABOUT_LICENSE_CHARS: usize = 256;

/// What an interface shows about a plugin: plain text, never markup, without control characters.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PluginAbout {
    /// The plugin's name.
    #[cfg_attr(
        feature = "schema",
        schemars(length(min = 1, max = MAX_ABOUT_NAME_CHARS), regex(pattern = PLAIN_TEXT_PATTERN))
    )]
    pub name: String,
    /// What it does, in a sentence or two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(length(max = MAX_ABOUT_SUMMARY_CHARS), regex(pattern = PLAIN_TEXT_PATTERN))
    )]
    pub summary: Option<String>,
    /// Who makes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(length(max = MAX_ABOUT_AUTHOR_CHARS), regex(pattern = PLAIN_TEXT_PATTERN))
    )]
    pub author: Option<String>,
    /// Its web page, an `https:` URL of printable ASCII.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(length(max = MAX_ABOUT_HOMEPAGE_CHARS), regex(pattern = HOMEPAGE_PATTERN))
    )]
    pub homepage: Option<String>,
    /// Its license, an SPDX license expression such as `MIT OR Apache-2.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(length(max = MAX_ABOUT_LICENSE_CHARS), regex(pattern = LICENSE_PATTERN))
    )]
    pub license: Option<String>,
}

#[cfg(feature = "schema")]
const HOMEPAGE_PATTERN: &str = "^https://[!-~]+$";
#[cfg(feature = "schema")]
const LICENSE_PATTERN: &str = r"^[A-Za-z0-9.+:() -]+$";

impl PluginAbout {
    fn validate(&self) -> Result<(), Refusal> {
        let text = |field: &'static str, value: &str, min: usize, max: usize| {
            if plain_text(value, min, max) {
                Ok(())
            } else {
                Err(Refusal::at(
                    &["about", field],
                    format!(
                        "about.{field} is not {min} to {max} characters without control characters"
                    ),
                ))
            }
        };
        text("name", &self.name, 1, MAX_ABOUT_NAME_CHARS)?;
        if let Some(summary) = &self.summary {
            text("summary", summary, 0, MAX_ABOUT_SUMMARY_CHARS)?;
        }
        if let Some(author) = &self.author {
            text("author", author, 0, MAX_ABOUT_AUTHOR_CHARS)?;
        }
        if let Some(homepage) = &self.homepage {
            let rest = homepage.strip_prefix("https://").unwrap_or_default();
            if homepage.len() > MAX_ABOUT_HOMEPAGE_CHARS
                || rest.is_empty()
                || !rest.bytes().all(|byte| matches!(byte, b'!'..=b'~'))
            {
                return Err(Refusal::at(
                    &["about", "homepage"],
                    format!(
                        "about.homepage is not an https: URL of printable ASCII, at most \
                         {MAX_ABOUT_HOMEPAGE_CHARS} characters"
                    ),
                ));
            }
        }
        if let Some(license) = &self.license
            && (license.len() > MAX_ABOUT_LICENSE_CHARS || !spdx_expression(license))
        {
            return Err(Refusal::at(
                &["about", "license"],
                format!(
                    "about.license {license:?} is not an SPDX license expression of at most \
                     {MAX_ABOUT_LICENSE_CHARS} characters"
                ),
            ));
        }
        Ok(())
    }
}

// SPDX 2.3 annex D license expressions; the ids are not looked up.
fn spdx_expression(text: &str) -> bool {
    let spaced = text.replace('(', " ( ").replace(')', " ) ");
    let tokens = spaced.split_ascii_whitespace().collect::<Vec<_>>();
    let mut at = 0;
    spdx_or(&tokens, &mut at, 0) && at == tokens.len()
}

const SPDX_MAX_NESTING: usize = 32;

fn spdx_id(token: &str) -> bool {
    !matches!(token, "AND" | "OR" | "WITH" | "(" | ")")
        && !token.is_empty()
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':'))
}

fn spdx_or(tokens: &[&str], at: &mut usize, depth: usize) -> bool {
    spdx_and(tokens, at, depth)
        && loop {
            if tokens.get(*at) != Some(&"OR") {
                break true;
            }
            *at += 1;
            if !spdx_and(tokens, at, depth) {
                break false;
            }
        }
}

fn spdx_and(tokens: &[&str], at: &mut usize, depth: usize) -> bool {
    spdx_term(tokens, at, depth)
        && loop {
            if tokens.get(*at) != Some(&"AND") {
                break true;
            }
            *at += 1;
            if !spdx_term(tokens, at, depth) {
                break false;
            }
        }
}

fn spdx_term(tokens: &[&str], at: &mut usize, depth: usize) -> bool {
    let Some(&token) = tokens.get(*at) else {
        return false;
    };
    *at += 1;
    if token == "(" {
        if depth >= SPDX_MAX_NESTING
            || !spdx_or(tokens, at, depth + 1)
            || tokens.get(*at) != Some(&")")
        {
            return false;
        }
        *at += 1;
        return true;
    }
    if !spdx_id(token.strip_suffix('+').unwrap_or(token)) {
        return false;
    }
    if tokens.get(*at) == Some(&"WITH") {
        *at += 1;
        let exception = tokens.get(*at).is_some_and(|token| spdx_id(token));
        *at += 1;
        return exception;
    }
    true
}

/// The contract a plugin implements.
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    /// An extractor that emits project data sets.
    Extractor,
    /// A processor that emits derived audio or matte video media.
    Processor,
}

/// One build of a plugin.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PluginArtifact {
    /// `wasm32`, or the Rust target triple a native artifact is built for.
    pub target: String,
    /// What kind of code it is.
    #[serde(rename = "type")]
    pub kind: ArtifactKind,
    /// Where it is: a path under the manifest's own directory, or an absolute `https:` URL.
    pub url: String,
    /// SHA-256 of its bytes, 64 lowercase hexadecimal digits.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^[0-9a-f]{64}$")))]
    pub sha256: String,
    /// Its length in bytes.
    #[cfg_attr(feature = "schema", schemars(range(max = MAX_PLUGIN_ARTIFACT_BYTES)))]
    pub bytes: u64,
}

/// What kind of code an artifact is.
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    /// A core wasm module.
    Wasm,
    /// A C-ABI dynamic library.
    Cdylib,
    /// A static library an app links at build time.
    Staticlib,
}

/// The most resource slots one manifest declares, inside [`MAX_PLUGIN_RESOURCES`].
pub const MAX_PLUGIN_SLOTS: usize = 16;
/// The most file name suffixes one slot's `accept` lists.
pub const MAX_SLOT_ACCEPT: usize = 16;
/// The longest file name suffix in a slot's `accept`, in bytes.
pub const MAX_SLOT_ACCEPT_BYTES: usize = 64;
/// The longest slot name, in bytes.
pub const MAX_SLOT_NAME_BYTES: usize = 64;
/// Most parameter keys one lazy resource's `when` predicate may name.
pub const MAX_RESOURCE_WHEN_KEYS: usize = 16;
/// Most scalar values one key in a lazy resource's `when` predicate may list.
pub const MAX_RESOURCE_WHEN_VALUES: usize = 16;

/// A scalar parameter value in a lazy resource's `when` predicate.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamScalar {
    /// A string value.
    String(String),
    /// A finite JSON number.
    Number(f64),
    /// A boolean value.
    Bool(bool),
}

impl ParamScalar {
    /// Whether `value` equals this scalar under JSON scalar semantics.
    #[must_use]
    #[expect(clippy::float_cmp, reason = "exact JSON scalar equality")]
    pub fn matches_json(&self, value: &serde_json::Value) -> bool {
        match (self, value) {
            (Self::String(expected), serde_json::Value::String(actual)) => expected == actual,
            (Self::Number(expected), serde_json::Value::Number(actual)) => {
                expected.is_finite()
                    && actual
                        .as_f64()
                        .is_some_and(|actual| actual.is_finite() && *expected == actual)
            }
            (Self::Bool(expected), serde_json::Value::Bool(actual)) => expected == actual,
            _ => false,
        }
    }
}

impl Serialize for ParamScalar {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        const MAX_SAFE_INT: f64 = 9_007_199_254_740_991.0;
        match self {
            Self::String(text) => serializer.serialize_str(text),
            Self::Bool(flag) => serializer.serialize_bool(*flag),
            Self::Number(number) => {
                if !number.is_finite() {
                    return Err(serde::ser::Error::custom("param scalar must be finite"));
                }
                if number.fract() == 0.0 && (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(number) {
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "number is finite, integral and within safe i64 range"
                    )]
                    let int = if *number == 0.0 {
                        0_i64
                    } else {
                        *number as i64
                    };
                    serializer.serialize_i64(int)
                } else {
                    serializer.serialize_f64(*number)
                }
            }
        }
    }
}

impl<'de> Deserialize<'de> for ParamScalar {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ScalarVisitor;

        impl de::Visitor<'_> for ScalarVisitor {
            type Value = ParamScalar;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a string, finite number, or boolean")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(ParamScalar::Bool(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "JSON numbers are IEEE 754 doubles"
                )]
                Ok(ParamScalar::Number(value as f64))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "JSON numbers are IEEE 754 doubles"
                )]
                Ok(ParamScalar::Number(value as f64))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                if value.is_finite() {
                    Ok(ParamScalar::Number(value))
                } else {
                    Err(E::custom("param scalar number must be finite"))
                }
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(ParamScalar::String(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(ParamScalar::String(value))
            }
        }

        deserializer.deserialize_any(ScalarVisitor)
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for ParamScalar {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ParamScalar".into()
    }

    fn json_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A scalar parameter value: string, number or boolean.",
            "oneOf": [
                { "type": "string" },
                { "type": "number" },
                { "type": "boolean" }
            ]
        })
    }
}

/// A file a plugin reads: pinned by the manifest, or supplied by the caller at load time.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(try_from = "ResourceEntry", into = "ResourceEntry")]
pub struct PluginResource {
    /// The name the plugin asks for.
    pub name: String,
    /// Where its bytes come from.
    pub source: ResourceSource,
}

/// Where a resource's bytes come from.
#[derive(Clone, Debug, PartialEq)]
pub enum ResourceSource {
    /// A file the manifest pins by URL, SHA-256 and length.
    Pinned(PinnedResource),
    /// A file or directory the caller names when it loads the plugin.
    Supplied(SuppliedSlot),
}

/// A file the manifest pins.
#[derive(Clone, Debug, PartialEq)]
pub struct PinnedResource {
    /// Where it is: a path under the manifest's own directory, or an absolute `https:` URL.
    pub url: String,
    /// SHA-256 of its bytes, 64 lowercase hexadecimal digits.
    pub sha256: String,
    /// Its length in bytes.
    pub bytes: u64,
    /// Whether hosts defer fetching this resource until a run's parameters match `when`.
    pub lazy: bool,
    /// Parameter predicate selecting when a `lazy` resource is fetched.
    pub when: BTreeMap<String, Vec<ParamScalar>>,
}

/// A resource slot the caller fills at load time.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SuppliedSlot {
    /// What the caller names.
    pub shape: SlotShape,
    /// Whether a load without it fails. An optional slot left empty reads as an undeclared name.
    #[serde(default = "required_default", skip_serializing_if = "is_true")]
    #[cfg_attr(feature = "schema", schemars(extend("default" = true)))]
    pub required: bool,
    /// The largest single file the plugin takes from the slot, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(range(min = 1)))]
    pub max_bytes: Option<u64>,
    /// File name suffixes a picker offers, such as `.onnx`; for interfaces only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(
        feature = "schema",
        schemars(length(max = MAX_SLOT_ACCEPT), inner(length(min = 1, max = MAX_SLOT_ACCEPT_BYTES)))
    )]
    pub accept: Vec<String>,
}

const fn required_default() -> bool {
    true
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
const fn is_true(value: &bool) -> bool {
    *value
}

/// What the caller names for a slot.
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SlotShape {
    /// One file, read as the resource named as the slot.
    File,
    /// A directory; each file under it is the resource `<slot>/<relative path>`.
    Directory,
}

impl PluginResource {
    /// The pin, for a pinned resource.
    #[must_use]
    pub const fn pinned(&self) -> Option<&PinnedResource> {
        match &self.source {
            ResourceSource::Pinned(pinned) => Some(pinned),
            ResourceSource::Supplied(_) => None,
        }
    }

    /// The slot, for a supplied resource.
    #[must_use]
    pub const fn slot(&self) -> Option<&SuppliedSlot> {
        match &self.source {
            ResourceSource::Pinned(_) => None,
            ResourceSource::Supplied(slot) => Some(slot),
        }
    }
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// A resource as JSON spells it: the pin's fields, or `supplied`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResourceEntry {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    lazy: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    when: Option<BTreeMap<String, Vec<ParamScalar>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    supplied: Option<SuppliedSlot>,
}

impl TryFrom<ResourceEntry> for PluginResource {
    type Error = String;

    fn try_from(entry: ResourceEntry) -> Result<Self, String> {
        Self::from_entry(entry).map_err(|(_, message)| message)
    }
}

impl PluginResource {
    fn from_entry(entry: ResourceEntry) -> Result<Self, (Option<&'static str>, String)> {
        let ResourceEntry {
            name,
            url,
            sha256,
            bytes,
            lazy,
            when,
            supplied,
        } = entry;
        let source = match (url, sha256, bytes, supplied) {
            (Some(url), Some(sha256), Some(bytes), None) => {
                let lazy = lazy.unwrap_or(false);
                if !lazy && when.is_some() {
                    return Err((
                        Some("when"),
                        format!("resource {name:?} declares when without lazy: true"),
                    ));
                }
                ResourceSource::Pinned(PinnedResource {
                    url,
                    sha256,
                    bytes,
                    lazy,
                    when: when.unwrap_or_default(),
                })
            }
            (None, None, None, Some(slot)) => {
                if lazy.is_some() || when.is_some() {
                    return Err((
                        None,
                        format!(
                            "resource {name:?} has supplied with lazy or when; only pinned \
                             resources take lazy or when"
                        ),
                    ));
                }
                ResourceSource::Supplied(slot)
            }
            (None, None, None, None) => {
                return Err((
                    None,
                    format!("resource {name:?} has neither url, sha256 and bytes nor supplied"),
                ));
            }
            (_, _, _, Some(_)) => {
                return Err((
                    None,
                    format!(
                        "resource {name:?} has supplied and a pin; a resource is one or the other"
                    ),
                ));
            }
            _ => {
                return Err((
                    None,
                    format!("resource {name:?} needs all of url, sha256 and bytes"),
                ));
            }
        };
        Ok(Self { name, source })
    }
}

impl From<PluginResource> for ResourceEntry {
    fn from(resource: PluginResource) -> Self {
        let mut entry = Self {
            name: resource.name,
            url: None,
            sha256: None,
            bytes: None,
            lazy: None,
            when: None,
            supplied: None,
        };
        match resource.source {
            ResourceSource::Pinned(PinnedResource {
                url,
                sha256,
                bytes,
                lazy,
                when,
            }) => {
                entry.url = Some(url);
                entry.sha256 = Some(sha256);
                entry.bytes = Some(bytes);
                entry.lazy = lazy.then_some(true);
                entry.when = (!when.is_empty()).then_some(when);
            }
            ResourceSource::Supplied(slot) => entry.supplied = Some(slot),
        }
        entry
    }
}

#[cfg(feature = "schema")]
mod resource_schema {
    use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};

    use super::{
        MAX_PLUGIN_RESOURCE_BYTES, MAX_RESOURCE_WHEN_KEYS, MAX_RESOURCE_WHEN_VALUES, ParamScalar,
        SuppliedSlot,
    };

    #[derive(Default)]
    struct WhenPredicate;

    impl JsonSchema for WhenPredicate {
        fn schema_name() -> std::borrow::Cow<'static, str> {
            "ResourceWhen".into()
        }

        fn json_schema(generator: &mut SchemaGenerator) -> Schema {
            json_schema!({
                "description": "Parameter predicate selecting when a lazy resource is fetched; \
                                each key names a property in descriptor.params_schema.properties \
                                and lists 1 to 16 scalar values.",
                "type": "object",
                "maxProperties": MAX_RESOURCE_WHEN_KEYS,
                "additionalProperties": {
                    "type": "array",
                    "items": generator.subschema_for::<ParamScalar>(),
                    "minItems": 1,
                    "maxItems": MAX_RESOURCE_WHEN_VALUES,
                }
            })
        }
    }

    /// A file the manifest pins by URL, SHA-256 and length.
    #[derive(JsonSchema)]
    #[schemars(deny_unknown_fields, rename = "PinnedResource")]
    #[expect(dead_code, reason = "a shape for the schema alone")]
    struct PinnedResourceEntry {
        /// The name the plugin asks for.
        #[schemars(length(min = 1))]
        name: String,
        /// Where it is: a path under the manifest's own directory, or an absolute `https:` URL.
        url: String,
        /// SHA-256 of its bytes, 64 lowercase hexadecimal digits.
        #[schemars(regex(pattern = r"^[0-9a-f]{64}$"))]
        sha256: String,
        /// Its length in bytes.
        #[schemars(range(max = MAX_PLUGIN_RESOURCE_BYTES))]
        bytes: u64,
        /// Whether hosts defer fetching this resource until a run's parameters match `when`.
        #[schemars(default)]
        lazy: bool,
        /// Parameter predicate selecting when a `lazy` resource is fetched.
        #[schemars(default)]
        when: WhenPredicate,
    }

    /// A slot the caller fills with a file or a directory when it loads the plugin.
    #[derive(JsonSchema)]
    #[schemars(deny_unknown_fields, rename = "SuppliedResource")]
    #[expect(dead_code, reason = "a shape for the schema alone")]
    struct SuppliedResourceEntry {
        /// The slot's name, which the plugin asks for.
        #[schemars(regex(pattern = r"^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$"))]
        name: String,
        /// What the caller fills it with.
        supplied: SuppliedSlot,
    }

    impl JsonSchema for super::PluginResource {
        fn schema_name() -> std::borrow::Cow<'static, str> {
            "PluginResource".into()
        }

        fn json_schema(generator: &mut SchemaGenerator) -> Schema {
            json_schema!({
                "description": "A file a plugin reads: pinned by the manifest, or a slot the \
                                caller fills at load time.",
                "oneOf": [
                    generator.subschema_for::<PinnedResourceEntry>(),
                    generator.subschema_for::<SuppliedResourceEntry>(),
                ]
            })
        }
    }
}

/// Whether `name` is a slot name: 1 to 64 of `A-Z a-z 0-9 . _ -`, not starting with `.`.
#[must_use]
pub fn is_slot_name(name: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    name.len() <= MAX_SLOT_NAME_BYTES
        && name.bytes().next().is_some_and(allowed)
        && name.bytes().all(|byte| allowed(byte) || byte == b'.')
}

/// One step from a manifest's root towards a value in it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlaceStep {
    /// The value of an object's key.
    Key(String),
    /// An element of an array.
    Index(usize),
}

impl From<&str> for PlaceStep {
    fn from(key: &str) -> Self {
        Self::Key(key.to_owned())
    }
}

impl From<usize> for PlaceStep {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

/// Where in a manifest a refusal lies, as the steps from its root.
pub type ManifestPlace = Vec<PlaceStep>;

/// Why a manifest was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ManifestError {
    /// The manifest names an ABI this build does not implement.
    UnsupportedAbi(String),
    /// The manifest is not one: bad JSON, a missing or malformed field, or a broken rule.
    Invalid {
        /// What is wrong.
        message: String,
        /// The value the refusal is about, when the parser knows it.
        place: Option<ManifestPlace>,
    },
}

impl ManifestError {
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
            place: None,
        }
    }
}

impl From<Refusal> for ManifestError {
    fn from(refusal: Refusal) -> Self {
        Self::Invalid {
            message: refusal.message,
            place: Some(refusal.place),
        }
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedAbi(abi) => write!(
                formatter,
                "the plugin needs ABI {abi}; this build implements {}",
                alpha2_plugin_abi::ABI
            ),
            Self::Invalid { message, .. } => {
                write!(formatter, "invalid plugin manifest: {message}")
            }
        }
    }
}

impl std::error::Error for ManifestError {}

#[derive(Debug)]
pub(crate) struct Refusal {
    pub(crate) place: ManifestPlace,
    pub(crate) message: String,
}

impl Refusal {
    pub(crate) fn at<S: Into<PlaceStep> + Clone>(place: &[S], message: impl Into<String>) -> Self {
        Self {
            place: place.iter().cloned().map(Into::into).collect(),
            message: message.into(),
        }
    }

    fn within<S: Into<PlaceStep> + Clone>(mut self, prefix: &[S]) -> Self {
        let mut place: ManifestPlace = prefix.iter().cloned().map(Into::into).collect();
        place.append(&mut self.place);
        self.place = place;
        self
    }
}

#[derive(Clone, Copy)]
enum Step<'a> {
    Key(&'a str),
    Index(usize),
}

impl From<Step<'_>> for PlaceStep {
    fn from(step: Step<'_>) -> Self {
        match step {
            Step::Key(key) => key.into(),
            Step::Index(index) => index.into(),
        }
    }
}

impl PluginManifest {
    /// Reads and checks a manifest.
    ///
    /// # Errors
    /// [`ManifestError::UnsupportedAbi`] for another ABI, checked before the rest so that a
    /// manifest of a later ABI is reported as such; [`ManifestError::Invalid`] otherwise.
    pub fn from_json(text: &str) -> Result<Self, ManifestError> {
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(ManifestError::invalid(format!(
                "longer than {MAX_MANIFEST_BYTES} bytes"
            )));
        }
        Self::parse(text)
    }

    pub(crate) fn parse(text: &str) -> Result<Self, ManifestError> {
        let mut value: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| ManifestError::invalid(error.to_string()))?;
        match value.get("abi").and_then(serde_json::Value::as_str) {
            Some(abi) if abi != alpha2_plugin_abi::ABI => {
                return Err(ManifestError::UnsupportedAbi(abi.to_owned()));
            }
            _ => {}
        }
        let entries = value
            .as_object_mut()
            .and_then(|object| object.remove("resources"));
        let mut manifest: Self = serde_json::from_value(value)
            .map_err(|error| ManifestError::invalid(error.to_string()))?;
        if let Some(entries) = entries {
            manifest.resources = resources_from(entries)?;
        }
        manifest.validate()?;
        refuse_unknown_form(text)?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<(), Refusal> {
        if self.id != self.descriptor.id {
            return Err(Refusal::at(
                &["id"],
                format!(
                    "id {} differs from the descriptor's {}",
                    self.id, self.descriptor.id
                ),
            ));
        }
        if !semver(&self.version) {
            return Err(Refusal::at(
                &["version"],
                format!("version {} is not a semantic version", self.version),
            ));
        }
        super::session::descriptor_refusal(&self.descriptor, self.kind)
            .map_err(|refusal| refusal.within(&["descriptor"]))?;
        if self.artifacts.is_empty() || self.artifacts.len() > MAX_PLUGIN_ARTIFACTS {
            return Err(Refusal::at(
                &["artifacts"],
                format!("needs 1 to {MAX_PLUGIN_ARTIFACTS} artifacts"),
            ));
        }
        if self.resources.len() > MAX_PLUGIN_RESOURCES {
            return Err(Refusal::at(
                &["resources"],
                format!("lists more than {MAX_PLUGIN_RESOURCES} resources"),
            ));
        }
        let mut targets = HashSet::new();
        for (index, artifact) in self.artifacts.iter().enumerate() {
            let at = |field: &'static str, message: String| {
                Refusal::at(
                    &[Step::Key("artifacts"), Step::Index(index), Step::Key(field)],
                    message,
                )
            };
            if artifact.target.is_empty() || !targets.insert((&artifact.target, artifact.kind)) {
                return Err(at(
                    "target",
                    format!(
                        "artifact target {:?} is empty or listed twice for one type",
                        artifact.target
                    ),
                ));
            }
            if (artifact.target == WASM_TARGET) != (artifact.kind == ArtifactKind::Wasm) {
                return Err(at(
                    "type",
                    format!(
                        "artifact {}: only the wasm32 target is a wasm module",
                        shown_url(&artifact.url)
                    ),
                ));
            }
            check_file(&artifact.url, &artifact.sha256)
                .map_err(|refusal| refusal.within(&[Step::Key("artifacts"), Step::Index(index)]))?;
            if artifact.bytes > MAX_PLUGIN_ARTIFACT_BYTES {
                return Err(at(
                    "bytes",
                    format!(
                        "artifact {} is longer than {MAX_PLUGIN_ARTIFACT_BYTES} bytes",
                        shown_url(&artifact.url)
                    ),
                ));
            }
        }
        self.validate_resources()?;
        self.about.as_ref().map_or(Ok(()), PluginAbout::validate)
    }

    fn validate_resources(&self) -> Result<(), Refusal> {
        let mut names = HashSet::new();
        let mut directories = Vec::new();
        let (mut slots, mut total) = (0_usize, 0_u64);
        for (index, resource) in self.resources.iter().enumerate() {
            let entry = [Step::Key("resources"), Step::Index(index)];
            let at = |field: &'static str, message: String| {
                Refusal::at(&[entry[0], entry[1], Step::Key(field)], message)
            };
            if resource.name.is_empty() || !names.insert(&resource.name) {
                return Err(at(
                    "name",
                    format!("resource name {:?} is empty or repeated", resource.name),
                ));
            }
            match &resource.source {
                ResourceSource::Pinned(pinned) => {
                    check_file(&pinned.url, &pinned.sha256)
                        .map_err(|refusal| refusal.within(&entry))?;
                    if pinned.bytes > MAX_PLUGIN_RESOURCE_BYTES {
                        return Err(at(
                            "bytes",
                            format!(
                                "resource {} is longer than {MAX_PLUGIN_RESOURCE_BYTES} bytes",
                                resource.name
                            ),
                        ));
                    }
                    check_pinned_when(&resource.name, pinned, &self.descriptor.params_schema)
                        .map_err(|refusal| refusal.within(&entry))?;
                    total = total.saturating_add(pinned.bytes);
                }
                ResourceSource::Supplied(slot) => {
                    slots += 1;
                    check_slot(&resource.name, slot).map_err(|refusal| refusal.within(&entry))?;
                    if slot.shape == SlotShape::Directory {
                        directories.push(format!("{}/", resource.name));
                    }
                }
            }
        }
        if slots > MAX_PLUGIN_SLOTS {
            return Err(Refusal::at(
                &["resources"],
                format!("declares more than {MAX_PLUGIN_SLOTS} resource slots"),
            ));
        }
        if let Some((index, resource)) = self.resources.iter().enumerate().find(|(_, resource)| {
            resource.pinned().is_some()
                && directories
                    .iter()
                    .any(|prefix| resource.name.starts_with(prefix.as_str()))
        }) {
            return Err(Refusal::at(
                &[
                    Step::Key("resources"),
                    Step::Index(index),
                    Step::Key("name"),
                ],
                format!(
                    "pinned resource {} lies under a directory slot's names",
                    resource.name
                ),
            ));
        }
        if total > MAX_PLUGIN_RESOURCES_TOTAL_BYTES {
            return Err(Refusal::at(
                &["resources"],
                format!(
                    "the pinned resources are longer than {MAX_PLUGIN_RESOURCES_TOTAL_BYTES} \
                     bytes together"
                ),
            ));
        }
        Ok(())
    }

    /// The artifact for `target`, by kind.
    #[must_use]
    pub fn artifact(&self, target: &str, kind: ArtifactKind) -> Option<&PluginArtifact> {
        self.artifacts
            .iter()
            .find(|artifact| artifact.target == target && artifact.kind == kind)
    }
}

fn refuse_unknown_form(text: &str) -> Result<(), Refusal> {
    let schema = super::diagnose::manifest_schema();
    let root = Path::root("plugin_manifest");
    let Some(found) = forms::check(schema, schema.root(), text, &root) else {
        return Ok(());
    };
    let place: ManifestPlace = found
        .path
        .segments()
        .iter()
        .map(|segment| match segment {
            Segment::Key(key) => key.as_str().into(),
            Segment::Index(index) => (*index).into(),
        })
        .collect();
    Err(Refusal::at(&place, found.message))
}

fn resources_from(entries: serde_json::Value) -> Result<Vec<PluginResource>, ManifestError> {
    let serde_json::Value::Array(entries) = entries else {
        let message = serde_json::from_value::<Vec<ResourceEntry>>(entries)
            .err()
            .map_or_else(
                || "resources is not a list".to_owned(),
                |error| error.to_string(),
            );
        return Err(Refusal::at(&["resources"], message).into());
    };
    entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            let entry_place = [Step::Key("resources"), Step::Index(index)];
            let entry: ResourceEntry = serde_json::from_value(entry)
                .map_err(|error| Refusal::at(&entry_place, error.to_string()))?;
            PluginResource::from_entry(entry).map_err(|(field, message)| {
                let mut refusal = Refusal::at(&entry_place, message);
                refusal.place.extend(field.map(PlaceStep::from));
                refusal.into()
            })
        })
        .collect()
}

fn check_pinned_when(
    name: &str,
    pinned: &PinnedResource,
    params_schema: &serde_json::Value,
) -> Result<(), Refusal> {
    if pinned.when.is_empty() {
        return Ok(());
    }
    let at = |key: Option<&str>, message: String| match key {
        Some(key) => Refusal::at(&["when", key], message),
        None => Refusal::at(&["when"], message),
    };
    if !pinned.lazy {
        return Err(at(
            None,
            format!("resource {name:?} declares when without lazy: true"),
        ));
    }
    if pinned.when.len() > MAX_RESOURCE_WHEN_KEYS {
        return Err(at(
            None,
            format!(
                "resource {name}: when names more than {MAX_RESOURCE_WHEN_KEYS} parameter keys"
            ),
        ));
    }
    let properties = params_schema
        .get("properties")
        .and_then(serde_json::Value::as_object);
    for (key, values) in &pinned.when {
        if properties.is_none_or(|props| !props.contains_key(key)) {
            return Err(at(
                Some(key),
                format!(
                    "resource {name}: when key {key:?} is not declared in \
                     descriptor.params_schema.properties"
                ),
            ));
        }
        if values.is_empty() || values.len() > MAX_RESOURCE_WHEN_VALUES {
            return Err(at(
                Some(key),
                format!(
                    "resource {name}: when.{key} needs 1 to {MAX_RESOURCE_WHEN_VALUES} scalar \
                     values"
                ),
            ));
        }
        if values
            .iter()
            .any(|scalar| matches!(scalar, ParamScalar::Number(number) if !number.is_finite()))
        {
            return Err(at(
                Some(key),
                format!("resource {name}: when.{key} has a non-finite number"),
            ));
        }
    }
    Ok(())
}

/// The `lazy` pinned resources of `manifest` whose `when` predicate matches `request_params`
/// after filling omitted keys from `manifest.descriptor.params_schema.properties[*].default`.
#[must_use]
pub fn resolve_lazy_resources<'a>(
    manifest: &'a PluginManifest,
    request_params: &serde_json::Map<String, serde_json::Value>,
) -> Vec<&'a PluginResource> {
    let properties = manifest
        .descriptor
        .params_schema
        .get("properties")
        .and_then(serde_json::Value::as_object);
    let effective = |key: &str| -> Option<&serde_json::Value> {
        request_params.get(key).or_else(|| {
            properties
                .and_then(|props| props.get(key))
                .and_then(|schema| schema.get("default"))
        })
    };
    manifest
        .resources
        .iter()
        .filter(|resource| {
            let Some(pinned) = resource.pinned() else {
                return false;
            };
            pinned.lazy
                && pinned.when.iter().all(|(key, allowed)| {
                    effective(key).is_some_and(|value| {
                        allowed.iter().any(|scalar| scalar.matches_json(value))
                    })
                })
        })
        .collect()
}

/// The target of a wasm artifact.
pub const WASM_TARGET: &str = "wasm32";

/// What a manifest's `url` names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reference<'a> {
    /// A path under the manifest's own directory, `/`-separated.
    Relative(&'a str),
    /// An absolute `https:` URL.
    Https(&'a str),
}

/// The scheme of `url`, when it starts with one (RFC 3986).
fn scheme(url: &str) -> Option<&str> {
    let (scheme, _) = url.split_once(':')?;
    let valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then_some(scheme)
}

/// Whether the WHATWG URL parser reads `segment` as `.` or `..`.
fn is_encoded_dot_segment(segment: &str) -> bool {
    matches!(
        segment.to_ascii_lowercase().replace("%2e", ".").as_str(),
        "." | ".."
    )
}

/// Reads a manifest's `url` as a path under the manifest's directory or an `https:` URL.
///
/// # Errors
/// For any other scheme, a control character, a space at either end, an absolute or drive-prefixed
/// path, a backslash, `?` or `#`, a `.` or `..` segment written with `%2e`, and a path whose `..`
/// segments climb above the manifest's directory.
pub fn reference(url: &str) -> Result<Reference<'_>, String> {
    let refused = |why: &str| Err(format!("{}: {why}", shown_url(url)));
    if url.is_empty() {
        return Err("a URL is empty".to_owned());
    }
    if url.contains(|c: char| c.is_ascii_control()) || url.starts_with(' ') || url.ends_with(' ') {
        return Err(format!(
            "{:?}: a URL takes no control characters and no space at either end",
            shown_url(url)
        ));
    }
    match scheme(url) {
        Some("https") if url["https:".len()..].starts_with("//") => {
            return Ok(Reference::Https(url));
        }
        Some("https") => return refused("an https: URL names its host after //"),
        Some(scheme) if scheme.len() == 1 => {
            return refused("a drive-prefixed path is not under the manifest");
        }
        Some(_) => return refused("only https: URLs and paths under the manifest are allowed"),
        None => {}
    }
    if url.contains(['\\', '?', '#']) {
        return refused("a path takes neither backslashes, ? nor #");
    }
    if url.starts_with('/') {
        return refused("an absolute path is not under the manifest");
    }
    let mut depth = 0_usize;
    for segment in url.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                depth = depth.checked_sub(1).ok_or_else(|| {
                    format!("{}: the path climbs above the manifest", shown_url(url))
                })?;
            }
            _ if is_encoded_dot_segment(segment) => {
                return refused("a path writes its . and .. segments without %2e");
            }
            _ => depth += 1,
        }
    }
    Ok(Reference::Relative(url))
}

fn check_slot(name: &str, slot: &SuppliedSlot) -> Result<(), Refusal> {
    if !is_slot_name(name) {
        return Err(Refusal::at(
            &["name"],
            format!(
                "slot name {name:?} is not 1 to {MAX_SLOT_NAME_BYTES} of A-Z, a-z, 0-9, '.', '_' \
                 and '-', not starting with '.'"
            ),
        ));
    }
    if slot.max_bytes == Some(0) {
        return Err(Refusal::at(
            &["supplied", "max_bytes"],
            format!("slot {name}: max_bytes is 0"),
        ));
    }
    if slot.accept.len() > MAX_SLOT_ACCEPT {
        return Err(Refusal::at(
            &["supplied", "accept"],
            format!("slot {name}: accept lists more than {MAX_SLOT_ACCEPT} suffixes"),
        ));
    }
    if let Some((index, suffix)) = slot
        .accept
        .iter()
        .enumerate()
        .find(|(_, suffix)| suffix.is_empty() || suffix.len() > MAX_SLOT_ACCEPT_BYTES)
    {
        return Err(Refusal::at(
            &[
                Step::Key("supplied"),
                Step::Key("accept"),
                Step::Index(index),
            ],
            format!(
                "slot {name}: accept suffix {suffix:?} is empty or longer than \
                 {MAX_SLOT_ACCEPT_BYTES} bytes"
            ),
        ));
    }
    Ok(())
}

fn check_file(url: &str, sha256: &str) -> Result<(), Refusal> {
    reference(url).map_err(|message| Refusal::at(&["url"], message))?;
    if sha256.len() != 64
        || !sha256
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(Refusal::at(
            &["sha256"],
            format!(
                "{}: sha256 is not 64 lowercase hexadecimal digits",
                shown_url(url)
            ),
        ));
    }
    Ok(())
}

/// `MAJOR.MINOR.PATCH` with an optional `-prerelease` and `+build`, as semver 2.0 spells them.
fn semver(version: &str) -> bool {
    let (rest, build) = version
        .split_once('+')
        .map_or((version, None), |(a, b)| (a, Some(b)));
    let (core, pre) = rest
        .split_once('-')
        .map_or((rest, None), |(a, b)| (a, Some(b)));
    let identifiers = |text: &str| {
        text.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    };
    let numbers = core.split('.').collect::<Vec<_>>();
    numbers.len() == 3
        && numbers.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
        })
        && pre.is_none_or(identifiers)
        && build.is_none_or(identifiers)
}

/// The JSON Schema of a plugin manifest.
#[cfg(feature = "schema")]
#[must_use]
pub fn plugin_manifest_json_schema() -> serde_json::Value {
    let mut schema = schemars::generate::SchemaSettings::draft2020_12()
        .for_deserialize()
        .into_generator()
        .into_root_schema_for::<PluginManifest>();
    schema.insert(
        "$id".to_owned(),
        serde_json::Value::String(PLUGIN_MANIFEST_SCHEMA_ID.to_owned()),
    );
    schema.insert(
        "title".to_owned(),
        serde_json::Value::String(format!(
            "alpha2 plugin manifest, ABI {}",
            alpha2_plugin_abi::ABI
        )),
    );
    let mut value = schema.to_value();
    alpha2_model::finish_json_schema(&mut value);
    value
}

/// Where the plugin manifest schema is published.
pub const PLUGIN_MANIFEST_SCHEMA_ID: &str = "https://alpha2.sh/schema/plugin-manifest.v1.json";

/// The plugin manifest schema without its prose, as the diagnostics walker embeds it.
#[cfg(feature = "schema")]
#[must_use]
pub fn plugin_manifest_shape_json() -> serde_json::Value {
    let mut value = plugin_manifest_json_schema();
    alpha2_model::strip_json_schema_prose(&mut value);
    value
}
