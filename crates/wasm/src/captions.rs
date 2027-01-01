//! Project authoring helpers for the web, shared with native: subtitle import, caption font
//! families, and project lint.

use alpha2_model::Project;
use wasm_bindgen::prelude::*;

use crate::web::{internal_error, invalid_input, typed_error};

/// Reads a subtitle file (`format` is `srt` or `webvtt`) into caption cues, returned as JSON
/// `{ rows, skipped, notes }`.
///
/// `rows` holds one caption track's `CaptionCue`s per row, split so no cues overlap within a
/// row and no row exceeds a caption track's cue limit. `skipped` counts blocks that were not
/// cues; `notes` counts markup read but not kept (`extraVoices`, `droppedTimestamps`,
/// `droppedClasses`, `flattened`).
///
/// # Errors
/// Rejects an unknown format, a WebVTT file without its header, and cues that need more
/// caption tracks than a project holds.
#[wasm_bindgen(js_name = parseCaptions)]
pub fn parse_captions(text: &str, format: &str) -> Result<String, JsValue> {
    alpha2_model::parse_captions_json(text, format).map_err(invalid_input)
}

/// Returns the family name a caption style's `font_family` must use to select face
/// `face_index` of the font `bytes`, or `undefined` when the bytes are not a font or the face
/// names no family.
#[wasm_bindgen(js_name = fontFamily)]
#[must_use]
pub fn font_family(bytes: &[u8], face_index: u32) -> Option<String> {
    alpha2_text::font_family(bytes, face_index)
}

/// Every name in every language the font's face gives its family, in table order; a text's
/// `font_family` may be any of them. Empty when the bytes are not a font.
#[wasm_bindgen(js_name = fontFamilyNames)]
#[must_use]
pub fn font_family_names(bytes: &[u8], face_index: u32) -> Vec<String> {
    alpha2_text::font_family_names(bytes, face_index)
}

/// Whether the project may draw text, which needs a registered font: it has a caption track, or a
/// text or layout generator.
///
/// # Errors
/// Rejects a document that does not load as a valid project.
#[wasm_bindgen(js_name = projectDrawsText)]
pub fn project_draws_text(project_json: &str) -> Result<bool, JsValue> {
    Project::from_json(project_json)
        .map(|project| project.draws_text())
        .map_err(|error| typed_error(&error))
}

/// Checks that `bytes` hold face `face_index` of a font the engine can draw with, as
/// registering it would.
///
/// # Errors
/// Rejects bytes the font parser refuses, with its reason (for example a WOFF container named
/// `.ttf`).
#[wasm_bindgen(js_name = checkFont)]
pub fn check_font(bytes: &[u8], face_index: u32) -> Result<(), JsValue> {
    alpha2_text::check_font(bytes, face_index).map_err(invalid_input)
}

/// A project's non-fatal diagnostics as a JSON array of `LintIssue`s.
///
/// # Errors
/// Rejects a document that does not load as a valid project.
#[wasm_bindgen(js_name = lintProject)]
pub fn lint_project(project_json: &str) -> Result<String, JsValue> {
    let project = Project::from_json(project_json).map_err(|error| typed_error(&error))?;
    serde_json::to_string(&project.lint()).map_err(internal_error)
}
