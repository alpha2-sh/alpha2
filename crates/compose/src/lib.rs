//! Pure compiler from intent-level [`VideoSpec`] documents into validated [`alpha2_model::Project`]s.
//!
//! [`compile`] performs no I/O: media metadata enters as [`Facts`] from [`requirements`], and
//! [`template`] resolves `$if`, `$switch`, `$each`, and `{{name}}` bindings before compilation.

mod compile;
mod de;
pub mod diagnose;
mod facts;
mod library;
mod lower;
#[cfg(feature = "schema")]
mod schema;
pub mod spec;
mod svg_path;
pub mod template;
#[cfg(test)]
mod tests;
mod theme;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use alpha2_diagnose::schema::Schema;
use alpha2_model::Project;
pub use alpha2_text::TextFont;
use serde::{Deserialize, Serialize};

pub use diagnose::{diagnose_json, diagnose_json_with_fonts, diagnose_spec, diagnose_template};
pub use facts::{Facts, MediaFacts, RequiredMedia, Requirements, kind_of_path, requirements};
#[cfg(feature = "schema")]
pub use schema::{
    COMPOSE_CORE_SCHEMA_ID, COMPOSE_SCHEMA_ID, compose_core_json_schema, compose_json_schema,
    compose_shape_json,
};
pub use spec::{COMPOSE_VERSION, VideoSpec};
pub use theme::THEMES;

/// Why a spec does not compile, and where.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComposeError {
    /// Where in the spec, as `spec.body.children[2].path`.
    pub path: String,
    /// What is wrong there.
    pub message: String,
}

impl ComposeError {
    pub(crate) fn new(path: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ComposeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for ComposeError {}

/// The loudness an export normalizes to.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LoudnessTarget {
    /// Integrated loudness, -60..=0 LUFS.
    pub target_lufs: f64,
    /// True-peak ceiling, -20..=0 dBTP. Default -1.
    #[serde(default = "default_ceiling")]
    pub true_peak_ceiling_dbtp: f64,
}

/// The true-peak ceiling a loudness target without one takes, in dBTP: EBU R128's.
pub const DEFAULT_TRUE_PEAK_CEILING_DBTP: f64 = -1.0;

const fn default_ceiling() -> f64 {
    DEFAULT_TRUE_PEAK_CEILING_DBTP
}

/// A compiled spec: the project, and what an export of it needs besides.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Compiled {
    /// The project document.
    pub project: Project,
    /// Each media source's file, by source id: an export's assets.
    pub assets: BTreeMap<String, String>,
    /// The loudness the spec asks an export to normalize to.
    pub loudness: Option<LoudnessTarget>,
    /// What the compiler did not do as asked, and why.
    pub warnings: Vec<Warning>,
}

/// Something the compiler did not do as asked, and where. Serialized as `path: message`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    /// The diagnostic code of its kind.
    pub code: &'static alpha2_diagnose::Code,
    /// Where in the spec, as `spec.body.children[2]`.
    pub path: String,
    /// What was not done, and why.
    pub message: String,
}

impl fmt::Display for Warning {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path, self.message)
    }
}

impl Serialize for Warning {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Every face of each of `files`, in fallback order, as an export registers them from the same
/// font files.
///
/// # Errors
/// Refuses, at `fonts`, a file with no face the engine draws.
pub fn font_faces(
    files: impl IntoIterator<Item = Arc<[u8]>>,
) -> Result<Vec<TextFont>, ComposeError> {
    let mut faces = Vec::new();
    for (index, bytes) in files.into_iter().enumerate() {
        let family = alpha2_text::font_family(&bytes, 0).unwrap_or_else(|| format!("font {index}"));
        let checked = alpha2_text::check_font_file(&family, &bytes).map_err(|(face, error)| {
            ComposeError::new("fonts", format!("{family} face {face}: {error}"))
        })?;
        faces.extend(checked.iter().map(|face| face.font().clone()));
    }
    Ok(faces)
}

/// Compiles `spec` with `facts` about its files.
///
/// `fonts` are the faces an export registers, in fallback order; with them, text that must fit
/// is measured and shrunk to fit, and a picture beside text in a box is placed.
///
/// A spec either compiles to a project that [`Project::from_json`] loads, or fails here.
///
/// # Errors
/// Returns where in the spec, and why, it cannot be compiled.
pub fn compile(
    spec: &VideoSpec,
    facts: &Facts,
    fonts: &[TextFont],
) -> Result<Compiled, ComposeError> {
    if let Some(loudness) = spec.loudness {
        let (target, ceiling) = match loudness {
            spec::Loudness::Lufs(target) => (target, default_ceiling()),
            spec::Loudness::Target(target) => (target.target_lufs, target.true_peak_ceiling_dbtp),
        };
        if !(-60.0..=0.0).contains(&target) || !(-20.0..=0.0).contains(&ceiling) {
            return Err(ComposeError::new(
                "spec.loudness",
                format!(
                    "{target} LUFS under {ceiling} dBTP: the target is -60..=0 LUFS and the ceiling -20..=0 dBTP"
                ),
            ));
        }
    }
    compile::compile(spec, facts, fonts)
}

/// Parses a spec from JSON, naming where an unparsable value lies.
///
/// # Errors
/// Returns the place and the parser's reason.
pub fn parse_spec(json: &str) -> Result<VideoSpec, ComposeError> {
    let spec = parse(json, "spec")?;
    de::form_refusal(json, Schema::root, "spec").map_or(Ok(spec), Err)
}

/// Parses facts from JSON.
///
/// # Errors
/// Returns the place and the parser's reason.
pub fn parse_facts(json: &str) -> Result<Facts, ComposeError> {
    parse(json, "facts")
}

fn parse<T: serde::de::DeserializeOwned>(json: &str, root: &str) -> Result<T, ComposeError> {
    de::from_value_at(json_value(json, root)?, root)
}

/// [`compile`] across a JSON boundary. The result is `{project, assets, loudness, warnings}`.
///
/// # Errors
/// Returns where in the spec or facts, and why, they do not parse or compile, and refuses a
/// project longer than a project document may be at `spec`.
///
/// # Panics
/// Never; the parts besides the project always serialize.
pub fn compile_json(spec: &str, facts: &str, fonts: &[TextFont]) -> Result<String, ComposeError> {
    let expanded = Expanded::read(spec)?;
    let facts = parse_facts(facts)?;
    let compiled = expanded.in_form(compile(&expanded.spec, &facts, fonts)?)?;
    let project = compiled
        .project
        .to_json()
        .map_err(|error| ComposeError::new("spec", error.to_string()))?;
    // The same bytes as serializing `Compiled` whole, with the project written through its cap.
    Ok(format!(
        "{{\"project\":{project},\"assets\":{},\"loudness\":{},\"warnings\":{}}}",
        part(&compiled.assets),
        part(&compiled.loudness),
        part(&compiled.warnings),
    ))
}

fn part<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("assets, loudness and warnings serialize")
}

/// [`MediaFacts::from_fingerprint`] across a JSON boundary: a host's fingerprint of a file in,
/// its facts out.
///
/// # Errors
/// Returns where the fingerprint does not parse.
///
/// # Panics
/// Never; facts always serialize.
pub fn media_facts_json(fingerprint: &str) -> Result<String, ComposeError> {
    let fingerprint: alpha2_model::MediaFingerprint = parse(fingerprint, "fingerprint")?;
    Ok(
        serde_json::to_string(&MediaFacts::from_fingerprint(&fingerprint))
            .expect("facts serialize"),
    )
}

/// [`requirements`] across a JSON boundary.
///
/// # Errors
/// Returns where in the spec, and why, it does not parse.
///
/// # Panics
/// Never; requirements always serialize.
pub fn requirements_json(spec: &str) -> Result<String, ComposeError> {
    let expanded = Expanded::read(spec)?;
    let needed = expanded.in_form(requirements(&expanded.spec))?;
    Ok(serde_json::to_string(&needed).expect("requirements serialize"))
}

struct Expanded {
    spec: VideoSpec,
    refusal: Option<ComposeError>,
}

impl Expanded {
    fn read(text: &str) -> Result<Self, ComposeError> {
        let written = json_value(text, "spec")?;
        let bound = template::bind(
            &written,
            &serde_json::Value::Null,
            &template::BindOptions::default(),
        )?;
        let bound_text = bound.to_string();
        Ok(Self {
            spec: de::from_value_at(bound, "spec")?,
            refusal: written_refusal(&written, text)
                .or_else(|| de::form_refusal(&bound_text, Schema::root, "spec")),
        })
    }

    fn in_form<T>(&self, result: T) -> Result<T, ComposeError> {
        self.refusal.clone().map_or(Ok(result), Err)
    }
}

fn written_refusal(written: &serde_json::Value, text: &str) -> Option<ComposeError> {
    let template = written.get("template").is_some();
    (!template)
        .then(|| de::form_refusal(text, Schema::root, "spec"))
        .flatten()
}

fn json_value(json: &str, root: &str) -> Result<serde_json::Value, ComposeError> {
    de::json(json)
        .map_err(|located| ComposeError::new(&de::join(root, &located.path), located.message))
}

fn bind_options(options: &str) -> Result<template::BindOptions, ComposeError> {
    let options = json_value(options, "options")?;
    Ok(template::BindOptions {
        theme: options
            .get("theme")
            .filter(|theme| !theme.is_null())
            .cloned(),
        templates: options
            .get("templates")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default(),
    })
}

/// [`template::bind`] across a JSON boundary: `options` is `{theme?, templates?}`.
///
/// # Errors
/// Returns where in the template, data or options, and why, they do not bind.
pub fn bind_json(document: &str, data: &str, options: &str) -> Result<String, ComposeError> {
    let bound = template::bind(
        &json_value(document, "template")?,
        &json_value(data, "data")?,
        &bind_options(options)?,
    )?;
    Ok(bound.to_string())
}

/// [`template::data_schema`] across a JSON boundary.
///
/// # Errors
/// Returns where the template does not parse.
pub fn data_schema_json(template: &str) -> Result<String, ComposeError> {
    Ok(template::data_schema(&json_value(template, "template")?)?.to_string())
}

/// [`template::lint`] across a JSON boundary: `data` may be empty for none, and `options` is
/// `{templates?}`. Returns the diagnostics as a JSON list.
///
/// # Errors
/// Returns where the template, data or options are not JSON.
///
/// # Panics
/// Never; issues always serialize.
pub fn lint_json(template: &str, data: &str, options: &str) -> Result<String, ComposeError> {
    let data = if data.trim().is_empty() {
        None
    } else {
        Some(json_value(data, "data")?)
    };
    let issues = template::lint(
        &json_value(template, "template")?,
        data.as_ref(),
        &bind_options(options)?.templates,
    );
    Ok(serde_json::to_string(&issues).expect("issues serialize"))
}

/// The 1st-party `alpha2/` templates, as a JSON list.
#[must_use]
pub fn templates_json() -> String {
    serde_json::Value::Array(library::TEMPLATES.clone()).to_string()
}
