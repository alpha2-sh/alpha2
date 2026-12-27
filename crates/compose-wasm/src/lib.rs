//! Compose and its templates as a wasm module apart from the engine's, so a page that only plays
//! and exports projects does not load them.

use std::sync::Arc;

use alpha2_compose::{ComposeError, TextFont};
use wasm_bindgen::prelude::*;

fn refused(error: &ComposeError) -> JsValue {
    let thrown = js_sys::Error::new(&error.to_string());
    thrown.set_name("Alpha2Error");
    let _ = js_sys::Reflect::set(
        &thrown,
        &JsValue::from_str("code"),
        &JsValue::from_str("INVALID_INPUT"),
    );
    let _ = js_sys::Reflect::set(
        &thrown,
        &JsValue::from_str("fatal"),
        &JsValue::from_bool(false),
    );
    let _ = js_sys::Reflect::set(
        &thrown,
        &JsValue::from_str("path"),
        &JsValue::from_str(&error.path),
    );
    let _ = js_sys::Reflect::set(
        &thrown,
        &JsValue::from_str("problem"),
        &JsValue::from_str(&error.message),
    );
    thrown.into()
}

/// The files a compose spec names, as JSON `{"media": [{path, kind}], "texts": [path]}`.
///
/// # Errors
/// Rejects a spec that does not parse, naming where.
#[wasm_bindgen(js_name = composeRequirements)]
pub fn compose_requirements(spec: &str) -> Result<String, JsValue> {
    alpha2_compose::requirements_json(spec).map_err(|error| refused(&error))
}

/// A compose spec compiled with facts about its files and font files, as JSON
/// `{"project", "assets", "loudness", "warnings"}`.
///
/// # Errors
/// Rejects a spec or facts that do not compile, naming where.
#[wasm_bindgen(js_name = composeCompile)]
pub fn compose_compile(
    spec: &str,
    facts: &str,
    fonts: Vec<js_sys::Uint8Array>,
) -> Result<String, JsValue> {
    let fonts = faces(fonts)?;
    alpha2_compose::compile_json(spec, facts, &fonts).map_err(|error| refused(&error))
}

fn faces(files: Vec<js_sys::Uint8Array>) -> Result<Vec<TextFont>, JsValue> {
    alpha2_compose::font_faces(files.into_iter().map(|file| Arc::from(file.to_vec())))
        .map_err(|error| refused(&error))
}

/// A template bound to its data, or a spec with its template nodes expanded, as JSON.
/// `options` is `{"theme"?, "templates"?}`.
///
/// # Errors
/// Rejects a template, data or options that do not bind, naming where.
#[wasm_bindgen(js_name = composeBind)]
pub fn compose_bind(document: &str, data: &str, options: &str) -> Result<String, JsValue> {
    alpha2_compose::bind_json(document, data, options).map_err(|error| refused(&error))
}

/// A template's data as a JSON Schema.
///
/// # Errors
/// Rejects a template that does not parse.
#[wasm_bindgen(js_name = composeDataSchema)]
pub fn compose_data_schema(template: &str) -> Result<String, JsValue> {
    alpha2_compose::data_schema_json(template).map_err(|error| refused(&error))
}

/// A template's problems as a JSON list of diagnostics (`schema/diagnostics.v1.schema.json`);
/// `data` may be empty for none.
///
/// # Errors
/// Rejects text that is not JSON.
#[wasm_bindgen(js_name = composeLint)]
pub fn compose_lint(template: &str, data: &str, options: &str) -> Result<String, JsValue> {
    alpha2_compose::lint_json(template, data, options).map_err(|error| refused(&error))
}

/// Every problem in a compose document given as text, as a JSON diagnostics report.
///
/// `document` is `spec` or `template`. `options` is JSON `{fix?, text?, excerpt?, limit?,
/// facts?, templates?, theme?}` for a spec, `{fix?, text?, excerpt?, limit?, data?, templates?}`
/// for a template, or empty. `fonts` measure a spec's text.
///
/// # Errors
/// Rejects an unknown document kind and options that do not parse, at `options`.
#[wasm_bindgen(js_name = composeDiagnose)]
pub fn compose_diagnose(
    document: &str,
    text: &str,
    options: &str,
    fonts: Vec<js_sys::Uint8Array>,
) -> Result<String, JsValue> {
    let fonts = faces(fonts)?;
    alpha2_compose::diagnose_json_with_fonts(document, text, options, &fonts)
        .map_err(|error| refused(&error))
}

/// The 1st-party `alpha2/` templates, as a JSON list.
#[wasm_bindgen(js_name = composeTemplates)]
#[must_use]
pub fn compose_templates() -> String {
    alpha2_compose::templates_json()
}
