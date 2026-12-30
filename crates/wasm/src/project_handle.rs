//! Questions about a project, answered without a renderer.

use alpha2_engine::EngineProject;
use alpha2_model::ProjectParts;
use wasm_bindgen::prelude::*;

use crate::edit::refused;
use crate::web::{internal_error, invalid_input, invalid_state, typed_error};

/// A project held to ask about, which `alpha2/project-handle` wraps. It draws nothing and takes
/// parts, so asking again after an edit parses only what changed.
#[wasm_bindgen]
#[derive(Debug, Default)]
pub struct WebProjectHandle {
    parts: Option<ProjectParts>,
    evaluated: Option<Evaluated>,
}

#[derive(Debug)]
struct Evaluated {
    snapshot: EngineProject,
    current: bool,
}

#[wasm_bindgen]
impl WebProjectHandle {
    /// A handle without a project.
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Holds the project `json` instead, and none of its parts.
    ///
    /// # Errors
    /// As `loadProject`; the project held stays.
    #[wasm_bindgen(js_name = loadProject)]
    pub fn load_project(&mut self, json: &str) -> Result<(), JsValue> {
        self.hold(ProjectParts::load(None, json, &[], &[]).map_err(|error| typed_error(&error))?);
        Ok(())
    }

    /// `loadProject` for a project in parts, as `WebEffectRegistry.syncProject` takes it.
    ///
    /// # Errors
    /// As `WebEffectRegistry.syncProject`; the project held and its parts stay.
    #[wasm_bindgen(js_name = syncProject)]
    pub fn sync_project(
        &mut self,
        #[wasm_bindgen(
            unchecked_param_type = "{ readonly project: string; readonly leftOut: string; readonly parts: readonly { readonly key: number; readonly json: string; readonly leftOut?: string }[] }"
        )]
        update: &JsValue,
    ) -> Result<(), JsValue> {
        let parts = crate::project_update::load_update(self.parts.as_ref(), update)?;
        self.hold(parts);
        Ok(())
    }

    /// `evaluateLayers` of the project held.
    ///
    /// # Errors
    /// `INVALID_STATE` without a project, else as `evaluateLayers`.
    #[wasm_bindgen(js_name = layersAt)]
    pub fn layers_at(&mut self, tick: f64) -> Result<String, JsValue> {
        let time = alpha2_eval::services::time(tick).map_err(invalid_input)?;
        self.snapshot()?
            .layers_json(time)
            .map_err(|error| typed_error(&error))
    }

    /// `lintProject` of the project held.
    ///
    /// # Errors
    /// `INVALID_STATE` without a project.
    pub fn lint(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.held()?.project().lint()).map_err(internal_error)
    }

    /// The values a `bake` of `targets`, a JSON array, writes into the project held, which stays
    /// as it is: a JSON array of the document's JSON of each, in the order of `targets`.
    ///
    /// # Errors
    /// `INVALID_STATE` without a project, else as `applyEdit` refuses that `bake`.
    #[wasm_bindgen(js_name = bakedValues)]
    pub fn baked_values(&self, targets: &str) -> Result<String, JsValue> {
        alpha2_eval::edit::baked_values_json(self.held()?.project(), targets).map_err(refused)
    }
}

impl WebProjectHandle {
    fn hold(&mut self, parts: ProjectParts) {
        self.parts = Some(parts);
        if let Some(evaluated) = &mut self.evaluated {
            evaluated.current = false;
        }
    }

    fn held(&self) -> Result<&ProjectParts, JsValue> {
        self.parts
            .as_ref()
            .ok_or_else(|| invalid_state("the project handle holds no project yet"))
    }

    fn snapshot(&mut self) -> Result<&EngineProject, JsValue> {
        let project = self.held()?.project().clone();
        let snapshot = match self.evaluated.take() {
            Some(evaluated) if evaluated.current => evaluated.snapshot,
            previous => EngineProject::of_valid_after(
                project,
                previous.as_ref().map(|previous| &previous.snapshot),
            )
            .map_err(|error| typed_error(&error))?,
        };
        Ok(&self
            .evaluated
            .insert(Evaluated {
                snapshot,
                current: true,
            })
            .snapshot)
    }
}
