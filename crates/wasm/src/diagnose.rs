//! Document diagnostics for the web, the same reports as every other surface.

use alpha2_model::{DiagnoseOptions, diagnose_project as diagnose};
use wasm_bindgen::prelude::*;

use crate::web::{internal_error, invalid_input};

fn parse_options(options: &str) -> Result<DiagnoseOptions, JsValue> {
    if options.trim().is_empty() {
        Ok(DiagnoseOptions::default())
    } else {
        serde_json::from_str(options).map_err(|error| invalid_input(format!("options: {error}")))
    }
}

/// Every problem in a project document given as text, as a JSON diagnostics report
/// (`schema/diagnostics.v1.schema.json`). `options` is `{fix?, text?, excerpt?, limit?}` as
/// JSON, or empty for the defaults. A document with problems is answered, not rejected.
///
/// # Errors
/// Rejects options that do not parse.
#[wasm_bindgen(js_name = diagnoseProject)]
pub fn diagnose_project(text: &str, options: &str) -> Result<String, JsValue> {
    let options = parse_options(options)?;
    serde_json::to_string(&diagnose(text, &options)).map_err(internal_error)
}

/// Every problem in a plugin manifest given as text, as a JSON diagnostics report
/// (`schema/diagnostics.v1.schema.json`). `options` is `{fix?, text?, excerpt?, limit?}` as
/// JSON, or empty for the defaults. A document with problems is answered, not rejected.
///
/// # Errors
/// Rejects options that do not parse.
#[wasm_bindgen(js_name = diagnosePluginManifest)]
pub fn diagnose_plugin_manifest(text: &str, options: &str) -> Result<String, JsValue> {
    let options = parse_options(options)?;
    serde_json::to_string(&alpha2_engine::extract::diagnose_manifest(text, &options))
        .map_err(internal_error)
}
