//! Reads the project updates `alpha2/project-parts` cuts.

use alpha2_model::{LeftOut, ProjectPart, ProjectParts};
use wasm_bindgen::prelude::*;
use web_sys::js_sys::{Array, Reflect};

use crate::web::{invalid_input, typed_error};

struct SentPart {
    key: u64,
    json: String,
    left_out: Vec<LeftOut>,
}

/// The project `update` (a `ProjectUpdate`) stands for at a receiver that loaded `previous`.
pub(crate) fn load_update(
    previous: Option<&ProjectParts>,
    update: &JsValue,
) -> Result<ProjectParts, JsValue> {
    let project = text(update, "project")?;
    let left_out = left_out_list(&text(update, "leftOut")?)?;
    let sent = field(update, "parts")
        .dyn_into::<Array>()
        .map_err(|_| invalid_input("a project update needs an array of parts"))?
        .iter()
        .map(|part| {
            let left_out = field(&part, "leftOut");
            Ok(SentPart {
                key: key(&part)?,
                json: text(&part, "json")?,
                left_out: if left_out.is_undefined() {
                    Vec::new()
                } else {
                    left_out_list(&text(&part, "leftOut")?)?
                },
            })
        })
        .collect::<Result<Vec<_>, JsValue>>()?;
    let parts = sent
        .iter()
        .map(|part| ProjectPart {
            key: part.key,
            json: &part.json,
            left_out: &part.left_out,
        })
        .collect::<Vec<_>>();
    ProjectParts::load(previous, &project, &left_out, &parts).map_err(|error| typed_error(&error))
}

fn field(object: &JsValue, name: &str) -> JsValue {
    Reflect::get(object, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED)
}

fn text(object: &JsValue, name: &str) -> Result<String, JsValue> {
    field(object, name)
        .as_string()
        .ok_or_else(|| invalid_input(format!("a project update needs the text `{name}`")))
}

fn left_out_list(json: &str) -> Result<Vec<LeftOut>, JsValue> {
    serde_json::from_str(json)
        .map_err(|error| invalid_input(format!("invalid list of left out project parts: {error}")))
}

fn key(part: &JsValue) -> Result<u64, JsValue> {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    field(part, "key")
        .as_f64()
        .filter(|key| key.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER).contains(key))
        .map(|key| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a whole number in range"
            )]
            let key = key as u64;
            key
        })
        .ok_or_else(|| invalid_input("a project part needs a whole number as its key"))
}
