//! Shape geometry queries for the web (`alpha2_eval::services::geometry`).

use crate::web::invalid_input;
use alpha2_eval::services::{canvas_size, count, geometry as service};
use wasm_bindgen::prelude::*;

/// Each item's normalized bounds as JSON `[{ at, bounds }]`.
///
/// # Errors
/// Rejects items that are not a valid content tree, or a bad size or time.
#[wasm_bindgen(js_name = shapeBounds)]
pub fn shape_bounds(
    items_json: &str,
    time: f64,
    width: f64,
    height: f64,
) -> Result<String, JsValue> {
    let (width, height) = canvas_size(width, height).map_err(invalid_input)?;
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
    width: f64,
    height: f64,
    x: f64,
    y: f64,
) -> Result<Option<String>, JsValue> {
    let size = canvas_size(width, height).map_err(invalid_input)?;
    service::hit_test(items_json, time, size, (x, y)).map_err(invalid_input)
}

/// Every paint under a normalized point, front first.
///
/// # Errors
/// Rejects items that are not a valid content tree, or a bad size or time.
#[wasm_bindgen(js_name = hitTestAll)]
pub fn hit_test_all(
    items_json: &str,
    time: f64,
    width: f64,
    height: f64,
    x: f64,
    y: f64,
) -> Result<Vec<String>, JsValue> {
    let size = canvas_size(width, height).map_err(invalid_input)?;
    service::hit_test_all(items_json, time, size, (x, y)).map_err(invalid_input)
}

/// The point of a path nearest a normalized point, as JSON or `null`.
///
/// # Errors
/// Rejects an invalid path or size.
#[wasm_bindgen(js_name = nearestPoint)]
pub fn nearest_point(
    path_json: &str,
    width: f64,
    height: f64,
    x: f64,
    y: f64,
) -> Result<String, JsValue> {
    let size = canvas_size(width, height).map_err(invalid_input)?;
    service::nearest_point(path_json, size, (x, y)).map_err(invalid_input)
}

/// Each subpath's length in pixels, as a JSON array.
///
/// # Errors
/// Rejects an invalid path or size.
#[wasm_bindgen(js_name = pathLength)]
pub fn path_length(path_json: &str, width: f64, height: f64) -> Result<String, JsValue> {
    let (width, height) = canvas_size(width, height).map_err(invalid_input)?;
    service::path_length(path_json, width, height).map_err(invalid_input)
}

/// The part of a path a trim keeps, as a path.
///
/// # Errors
/// Rejects an invalid path, size, or span.
#[wasm_bindgen(js_name = trimPath)]
pub fn trim_path(
    path_json: &str,
    width: f64,
    height: f64,
    start: f64,
    end: f64,
    offset: f64,
) -> Result<String, JsValue> {
    let size = canvas_size(width, height).map_err(invalid_input)?;
    service::trim_path(path_json, size, (start, end, offset)).map_err(invalid_input)
}

/// A path with the given vertex count per subpath, as a path.
///
/// # Errors
/// Rejects an invalid path or size, or a count past the vertex limit.
#[wasm_bindgen(js_name = resamplePath)]
pub fn resample_path(
    path_json: &str,
    width: f64,
    height: f64,
    counts: &[f64],
) -> Result<String, JsValue> {
    let size = canvas_size(width, height).map_err(invalid_input)?;
    let counts = counts
        .iter()
        .map(|&value| count(value))
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid_input)?;
    service::resample_path(path_json, size, &counts).map_err(invalid_input)
}

/// A rectangle, ellipse, or polystar as a path of the same outline.
///
/// # Errors
/// Rejects an invalid geometry, size, or time.
#[wasm_bindgen(js_name = toPath)]
pub fn to_path(geometry_json: &str, time: f64, width: f64, height: f64) -> Result<String, JsValue> {
    let (width, height) = canvas_size(width, height).map_err(invalid_input)?;
    service::to_path(geometry_json, time, width, height).map_err(invalid_input)
}

/// The polyline a position travels between its keyframes.
///
/// # Errors
/// Rejects an invalid position or size.
#[wasm_bindgen(js_name = motionPath)]
pub fn motion_path(point_json: &str, width: f64, height: f64) -> Result<String, JsValue> {
    let (width, height) = canvas_size(width, height).map_err(invalid_input)?;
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
