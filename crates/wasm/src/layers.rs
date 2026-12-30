//! Where each clip a frame places lies on the canvas, without rendering.

use alpha2_engine::EngineProject;
use alpha2_model::ValidProject;
use wasm_bindgen::prelude::*;

use crate::web::{invalid_input, typed_error};

/// The clips the frame at `tick` places, as JSON. Mirrors `EngineProject::layers_json`.
///
/// # Errors
/// Rejects a project that does not load, with the `loadProject` code, and a fractional tick.
#[wasm_bindgen(js_name = evaluateLayers)]
pub fn evaluate_layers(project_json: &str, tick: f64) -> Result<String, JsValue> {
    let time = alpha2_eval::services::time(tick).map_err(invalid_input)?;
    let project = ValidProject::from_json(project_json).map_err(|error| typed_error(&error))?;
    let snapshot = EngineProject::of_valid(project).map_err(|error| typed_error(&error))?;
    snapshot
        .layers_json(time)
        .map_err(|error| typed_error(&error))
}
