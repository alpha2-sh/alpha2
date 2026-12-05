//! Shape geometry queries for the web (`alpha2_eval::services::geometry`).

use crate::web::invalid_input;
use alpha2_eval::services::geometry as service;
use wasm_bindgen::prelude::*;

/// Each item's normalized bounds as JSON `[{ at, bounds }]`.
///
/// # Errors
/// Rejects items that are not a valid content tree, or a bad size or time.
#[wasm_bindgen(js_name = shapeBounds)]
pub fn shape_bounds(
    items_json: &str,
    time: f64,
    width: u32,
    height: u32,
) -> Result<String, JsValue> {
    service::shape_bounds(items_json, time, width, height).map_err(invalid_input)
}

/// The front-most paint under a normalized point, or `undefined`.
///
/// # Errors
/// Rejects items that are not a valid content tree, or a bad size or time.
#[wasm_bindgen(js_name = hitTest)]
pub fn hit_test(
    items_json: &str,
    time: f64,
    width: u32,
    height: u32,
    x: f64,
    y: f64,
) -> Result<Option<String>, JsValue> {
    service::hit_test(items_json, time, (width, height), (x, y)).map_err(invalid_input)
}

/// The point of a path nearest a normalized point, as JSON or `null`.
///
/// # Errors
/// Rejects an invalid path or size.
#[wasm_bindgen(js_name = nearestPoint)]
pub fn nearest_point(
    path_json: &str,
    width: u32,
    height: u32,
    x: f64,
    y: f64,
) -> Result<String, JsValue> {
    service::nearest_point(path_json, (width, height), (x, y)).map_err(invalid_input)
}

/// Each subpath's length in pixels, as a JSON array.
///
/// # Errors
/// Rejects an invalid path or size.
#[wasm_bindgen(js_name = pathLength)]
pub fn path_length(path_json: &str, width: u32, height: u32) -> Result<String, JsValue> {
    service::path_length(path_json, width, height).map_err(invalid_input)
}

/// The part of a path a trim keeps, as a path.
///
/// # Errors
/// Rejects an invalid path, size, or span.
#[wasm_bindgen(js_name = trimPath)]
pub fn trim_path(
    path_json: &str,
    width: u32,
    height: u32,
    start: f64,
    end: f64,
    offset: f64,
) -> Result<String, JsValue> {
    service::trim_path(path_json, (width, height), (start, end, offset)).map_err(invalid_input)
}

/// A path with the given vertex count per subpath, as a path.
///
/// # Errors
/// Rejects an invalid path or size, or a count past the vertex limit.
#[wasm_bindgen(js_name = resamplePath)]
pub fn resample_path(
    path_json: &str,
    width: u32,
    height: u32,
    counts: &[u32],
) -> Result<String, JsValue> {
    service::resample_path(path_json, (width, height), counts).map_err(invalid_input)
}

/// A rectangle, ellipse, or polystar as a path of the same outline.
///
/// # Errors
/// Rejects an invalid geometry, size, or time.
#[wasm_bindgen(js_name = toPath)]
pub fn to_path(geometry_json: &str, time: f64, width: u32, height: u32) -> Result<String, JsValue> {
    service::to_path(geometry_json, time, width, height).map_err(invalid_input)
}

/// The polyline a position travels between its keyframes.
///
/// # Errors
/// Rejects an invalid position or size.
#[wasm_bindgen(js_name = motionPath)]
pub fn motion_path(point_json: &str, width: u32, height: u32) -> Result<String, JsValue> {
    service::motion_path(point_json, width, height).map_err(invalid_input)
}

/// Answers to the geometry queries the native tests pin (`tests/golden/geometry_queries.json`).
#[wasm_bindgen(js_name = geometryParityAnswers)]
#[must_use]
pub fn geometry_parity_answers() -> String {
    let answers: serde_json::Map<String, serde_json::Value> = service::parity_cases()
        .into_iter()
        .map(|(name, answer)| (name.to_owned(), serde_json::Value::String(answer)))
        .collect();
    serde_json::Value::Object(answers).to_string()
}

/// The vector coverage and scene hashes the native tests pin
/// (`tests/golden/vector_coverage.json`).
#[wasm_bindgen(js_name = vectorParityHashes)]
#[must_use]
pub fn vector_parity_hashes() -> String {
    alpha2_geometry::parity::golden_json()
}
