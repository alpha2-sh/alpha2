//! Keyframe curve services for the web (`alpha2_eval::services::curves`).

use crate::web::invalid_input;
use alpha2_eval::services::{canvas_size, count, curves as service};
use wasm_bindgen::prelude::*;

/// The segments of an animated number as JSON `[{ kind, start, end, controls }]`.
///
/// # Errors
/// Rejects a value that is not a valid animated number.
#[wasm_bindgen(js_name = curveSegments)]
pub fn curve_segments(animation_json: &str) -> Result<String, JsValue> {
    service::curve_segments(animation_json).map_err(invalid_input)
}

/// The value and velocity at each time, as JSON `[[value, velocity]]`.
///
/// # Errors
/// Rejects a value that is not a valid animated number.
#[wasm_bindgen(js_name = sampleCurve)]
pub fn sample_curve(animation_json: &str, times: &[i64]) -> Result<String, JsValue> {
    service::sample_curve(animation_json, times).map_err(invalid_input)
}

/// The least and greatest value over a range of ticks, as JSON `[low, high]`.
///
/// # Errors
/// Rejects a value that is not a valid animated number, or a bad range.
#[wasm_bindgen(js_name = curveRange)]
pub fn curve_range(animation_json: &str, start: f64, end: f64) -> Result<String, JsValue> {
    service::curve_range(animation_json, start, end).map_err(invalid_input)
}

/// The animated number with a keyframe added that changes no value. `min` and `max` bound the
/// values the property accepts; an absent one is unbounded.
///
/// # Errors
/// Rejects a value that is not a valid animated number, a time outside its keyframes or on
/// one, a value already at the keyframe limit, a bound that is not a finite 32-bit number or a
/// `min` above `max`, and a cut whose added keyframes hold a value outside `min..=max`.
#[wasm_bindgen(js_name = insertKey)]
pub fn insert_key(
    animation_json: &str,
    time: f64,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<String, JsValue> {
    service::insert_key(animation_json, time, min, max).map_err(invalid_input)
}

/// The position with a keyframe added that changes neither its path nor its speed.
///
/// # Errors
/// As `insertKey`, and where the timing curve overshoots at the time, runs past the cut value on
/// either side of it or off the path between the keyframes, or a part of it has no timing curve.
#[wasm_bindgen(js_name = insertPointKey)]
pub fn insert_point_key(
    point_json: &str,
    time: f64,
    width: f64,
    height: f64,
) -> Result<String, JsValue> {
    let (width, height) = canvas_size(width, height).map_err(invalid_input)?;
    service::insert_point_key(point_json, time, width, height).map_err(invalid_input)
}

/// The animated number with timing curves and straight lines as value curves.
///
/// # Errors
/// Rejects a value that is not a valid animated number.
#[wasm_bindgen(js_name = toValueCurves)]
pub fn to_value_curves(animation_json: &str) -> Result<String, JsValue> {
    service::to_value_curves(animation_json).map_err(invalid_input)
}

/// The animated number with value curves as timing curves.
///
/// # Errors
/// Rejects a value that is not a valid animated number, or one with a value curve between
/// two equal keyframes.
#[wasm_bindgen(js_name = toTimingCurves)]
pub fn to_timing_curves(animation_json: &str) -> Result<String, JsValue> {
    service::to_timing_curves(animation_json).map_err(invalid_input)
}

/// The animated number with handles computed from its keyframes.
///
/// # Errors
/// Rejects a value that is not a valid animated number, or an unknown mode.
#[wasm_bindgen(js_name = autoTangents)]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes an optional array by value"
)]
pub fn auto_tangents(
    animation_json: &str,
    mode: &str,
    keys: Option<Vec<i64>>,
) -> Result<String, JsValue> {
    service::auto_tangents(animation_json, mode, keys.as_deref()).map_err(invalid_input)
}

/// A value curve from a speed and an influence at each end.
///
/// # Errors
/// Rejects a segment without length and numbers that are not finite.
#[wasm_bindgen(js_name = curveFromSpeedInfluence)]
pub fn curve_from_speed_influence(
    seconds: f64,
    leave_speed: f64,
    leave_influence: f64,
    arrive_speed: f64,
    arrive_influence: f64,
) -> Result<String, JsValue> {
    service::curve_from_speed_influence(
        seconds,
        (leave_speed, leave_influence),
        (arrive_speed, arrive_influence),
    )
    .map_err(invalid_input)
}

/// A value curve from the slope at each end.
///
/// # Errors
/// Rejects a segment without length and numbers that are not finite.
#[wasm_bindgen(js_name = curveFromSlopes)]
pub fn curve_from_slopes(seconds: f64, leave: f64, arrive: f64) -> Result<String, JsValue> {
    service::curve_from_slopes(seconds, leave, arrive).map_err(invalid_input)
}

/// A value curve from its four control points, as eight numbers.
///
/// # Errors
/// Rejects a segment without length and numbers that are not finite.
#[wasm_bindgen(js_name = curveFromHandlePoints)]
pub fn curve_from_handle_points(points: &[f64]) -> Result<String, JsValue> {
    service::curve_from_handle_points(points).map_err(invalid_input)
}

/// A value curve with its handles shortened into the segment.
///
/// # Errors
/// Rejects JSON that is not an interpolation.
#[wasm_bindgen(js_name = containCurve)]
pub fn contain_curve(interpolation_json: &str) -> Result<String, JsValue> {
    service::contain_curve(interpolation_json).map_err(invalid_input)
}

/// The animated number with its extrapolation over a range written as keyframes.
///
/// # Errors
/// Rejects a value that is not a valid animated number, a bad range, and a result past the
/// keyframe limit.
#[wasm_bindgen(js_name = materializeCurve)]
pub fn materialize_curve(animation_json: &str, start: f64, end: f64) -> Result<String, JsValue> {
    service::materialize_curve(animation_json, start, end).map_err(invalid_input)
}

/// The keyframes that show what a position on a path shows over a range of ticks.
///
/// # Errors
/// Rejects a value that is not a valid position, one not on a path or whose distance is bound
/// to data, a bad range or size, and a result past the keyframe limit.
#[wasm_bindgen(js_name = pathToKeys)]
pub fn path_to_keys(
    point_json: &str,
    start: f64,
    end: f64,
    width: f64,
    height: f64,
) -> Result<String, JsValue> {
    let (width, height) = canvas_size(width, height).map_err(invalid_input)?;
    service::path_to_keys(point_json, start, end, width, height).map_err(invalid_input)
}

/// The clockwise angle in degrees of a position's path where the position is.
///
/// # Errors
/// Rejects a value that is not a valid position, or a bad size or time.
#[wasm_bindgen(js_name = pathAngle)]
pub fn path_angle(point_json: &str, time: f64, width: f64, height: f64) -> Result<f64, JsValue> {
    let (width, height) = canvas_size(width, height).map_err(invalid_input)?;
    service::path_angle(point_json, time, width, height).map_err(invalid_input)
}

/// The easing a name stands for, as JSON.
///
/// # Errors
/// Rejects a name that is no easing's.
#[wasm_bindgen(js_name = easingPreset)]
pub fn easing_preset(name: &str) -> Result<String, JsValue> {
    service::easing_preset(name).map_err(invalid_input)
}

/// A spring's motion as JSON `{ easing, settleSeconds }`.
///
/// # Errors
/// Rejects a spring that cannot be or does not settle, and a tolerance that is not above 0.
#[wasm_bindgen(js_name = springEasing)]
pub fn spring_easing(
    mass: f64,
    stiffness: f64,
    damping: f64,
    velocity: f64,
    tolerance: f64,
    max_points: f64,
) -> Result<String, JsValue> {
    let max_points = count(max_points).map_err(invalid_input)?;
    service::spring_easing((mass, stiffness, damping, velocity), tolerance, max_points)
        .map_err(invalid_input)
}

/// Answers to the curve services the native tests pin (`tests/golden/curve_services.json`).
#[wasm_bindgen(js_name = curveParityAnswers)]
#[must_use]
pub fn curve_parity_answers() -> String {
    let answers: serde_json::Map<String, serde_json::Value> = service::parity_cases()
        .into_iter()
        .map(|(name, answer)| (name.to_owned(), serde_json::Value::String(answer)))
        .collect();
    serde_json::Value::Object(answers).to_string()
}
