//! Where each clip a frame places lies on the canvas, without rendering.

use alpha2_engine::EngineProject;
use alpha2_model::Project;
use wasm_bindgen::prelude::*;

use crate::web::{invalid_input, typed_error};

/// The clips the frame at `tick` places, as `EngineProject::layers_json` answers: JSON
/// `{ time, canvas, layers }` with each layer's ids, whether it draws, its opacity and transform,
/// and the corners of its layer and of its source's contained picture on the canvas in pixels.
///
/// # Errors
/// Rejects a document that does not load as a valid project, with the code `loadProject` gives,
/// and a tick that is not a whole number.
#[wasm_bindgen(js_name = evaluateLayers)]
pub fn evaluate_layers(project_json: &str, tick: f64) -> Result<String, JsValue> {
    let time = alpha2_eval::services::time(tick).map_err(invalid_input)?;
    let project = Project::from_json(project_json).map_err(|error| typed_error(&error))?;
    let snapshot = EngineProject::new(project).map_err(|error| typed_error(&error))?;
    snapshot
        .layers_json(time)
        .map_err(|error| typed_error(&error))
}
