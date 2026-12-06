//! Asset checks for the web, shared with native (`alpha2-assets`): fingerprint matching and
//! media readiness.

use alpha2_model::Project;
use wasm_bindgen::prelude::*;

use crate::web::{invalid_input, typed_error};

/// Compares a found fingerprint with a recorded one (both JSON `MediaFingerprint`s), returning
/// a JSON `FingerprintMatch`: `identical`, `consistent`, `mismatch` with its fields, or
/// `unverified`.
///
/// # Errors
/// Rejects JSON that is not a fingerprint, or one with a malformed part (such as an uppercase
/// hash).
#[wasm_bindgen(js_name = compareFingerprints)]
pub fn compare_fingerprints(recorded: &str, found: &str) -> Result<String, JsValue> {
    alpha2_assets::compare_fingerprints_json(recorded, found).map_err(invalid_input)
}

/// Whether `project`'s media, as `catalog` describes it, is ready for `purpose` (`preview`,
/// `preview_proxy`, `thumbnail`, `remote_edit`, `export_original`, or `export_proxy`), as a
/// JSON `ConformReport`.
///
/// # Errors
/// Rejects an invalid project, catalog (including malformed fingerprints), or purpose.
#[wasm_bindgen(js_name = conformProject)]
pub fn conform_project(project: &str, catalog: &str, purpose: &str) -> Result<String, JsValue> {
    let project = Project::from_json(project).map_err(|error| typed_error(&error))?;
    alpha2_assets::conform_json(&project, catalog, purpose).map_err(invalid_input)
}

/// Returns a color pipeline's identity (JSON `ColorPipeline`) as a proxy that bakes it in
/// records it.
///
/// # Errors
/// Rejects JSON that is not a color pipeline.
#[wasm_bindgen(js_name = colorPipelineFingerprint)]
pub fn color_pipeline_fingerprint_js(pipeline: &str) -> Result<String, JsValue> {
    alpha2_assets::color_pipeline_fingerprint_json(pipeline).map_err(invalid_input)
}
