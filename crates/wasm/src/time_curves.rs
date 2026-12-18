//! Time curve services for the web (`alpha2_eval::services::time_curves`).

use crate::web::invalid_input;
use alpha2_eval::services::{frame_rate_term, time_curves as service};
use wasm_bindgen::prelude::*;

/// The time curve of a speed that is linear between points, as JSON
/// `{ timeMap, reach: [least, greatest] }`. `points_json` is `[{ time, speed }]`.
///
/// # Errors
/// Rejects points at fewer than two times or out of order, and a curve beyond ticks.
#[wasm_bindgen(js_name = timeCurveFromSpeeds)]
pub fn time_curve_from_speeds(source_start: f64, points_json: &str) -> Result<String, JsValue> {
    service::time_curve_from_speeds(source_start, points_json).map_err(invalid_input)
}

/// The source time and speed of a clip at each time, as JSON `[[source_time, speed]]`.
/// `clip_json` holds a clip's `timeline_range`, `source_range` and `time_map`.
///
/// # Errors
/// Rejects a clip whose time map is not valid on its ranges, or a bad frame rate.
#[wasm_bindgen(js_name = sampleTimeCurve)]
pub fn sample_time_curve(
    clip_json: &str,
    frame_rate_num: f64,
    frame_rate_den: f64,
    times: &[i64],
) -> Result<String, JsValue> {
    service::sample_time_curve(
        clip_json,
        frame_rate(frame_rate_num, frame_rate_den)?,
        times,
    )
    .map_err(invalid_input)
}

/// The segments of a time curve as JSON `[{ kind, start, end, controls }]`, values in ticks
/// of source time. Empty for a time map that is not a curve.
///
/// # Errors
/// Rejects a time map that is not valid.
#[wasm_bindgen(js_name = timeCurveSegments)]
pub fn time_curve_segments(time_map_json: &str) -> Result<String, JsValue> {
    service::time_curve_segments(time_map_json).map_err(invalid_input)
}

/// The stretches of a clip as JSON `[{ from, to, direction, low, high }]`.
///
/// # Errors
/// Rejects what `sampleTimeCurve` rejects.
#[wasm_bindgen(js_name = clipStretches)]
pub fn clip_stretches(
    clip_json: &str,
    frame_rate_num: f64,
    frame_rate_den: f64,
) -> Result<String, JsValue> {
    service::clip_stretches(clip_json, frame_rate(frame_rate_num, frame_rate_den)?)
        .map_err(invalid_input)
}

/// The time curve with a keyframe added at a time inside its keyframes, for a clip whose source
/// range is `sourceStart..sourceEnd` in ticks.
///
/// # Errors
/// Rejects a time map that is not a valid curve, a time outside its keyframes, a curve already
/// at the keyframe limit, a bad source range, and a cut whose added keyframes name a source
/// time outside the source range.
#[wasm_bindgen(js_name = insertTimeKey)]
pub fn insert_time_key(
    time_map_json: &str,
    time: f64,
    source_start: f64,
    source_end: f64,
) -> Result<String, JsValue> {
    service::insert_time_key(time_map_json, time, source_start, source_end).map_err(invalid_input)
}

/// The time curve with handles computed from its keyframes.
///
/// # Errors
/// Rejects a time map that is not valid, or an unknown mode.
#[wasm_bindgen(js_name = timeAutoTangents)]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes an optional array by value"
)]
pub fn time_auto_tangents(
    time_map_json: &str,
    mode: &str,
    keys: Option<Vec<i64>>,
) -> Result<String, JsValue> {
    service::time_auto_tangents(time_map_json, mode, keys.as_deref()).map_err(invalid_input)
}

/// The source tick a clip's picture shows at each time, as JSON `[ticks]`; `null` for a
/// time that maps beyond ticks.
///
/// # Errors
/// Rejects what `sampleTimeCurve` rejects.
#[wasm_bindgen(js_name = clipSourceTimes)]
pub fn clip_source_times(
    clip_json: &str,
    frame_rate_num: f64,
    frame_rate_den: f64,
    times: &[i64],
) -> Result<String, JsValue> {
    service::clip_source_times(
        clip_json,
        frame_rate(frame_rate_num, frame_rate_den)?,
        times,
    )
    .map_err(invalid_input)
}

/// The timeline ranges at which a clip's picture shows each source range, as JSON
/// `[[{ start, end }]]`. `ranges` holds a start and an end tick per source range.
///
/// # Errors
/// Rejects what `sampleTimeCurve` rejects, and an odd count of numbers in `ranges`.
#[wasm_bindgen(js_name = clipTimelineRanges)]
pub fn clip_timeline_ranges(
    clip_json: &str,
    frame_rate_num: f64,
    frame_rate_den: f64,
    ranges: &[i64],
) -> Result<String, JsValue> {
    service::clip_timeline_ranges(
        clip_json,
        frame_rate(frame_rate_num, frame_rate_den)?,
        ranges,
    )
    .map_err(invalid_input)
}

/// The timeline times at which a clip's picture reaches each source instant, as
/// JSON `[[ticks]]`, one list per instant.
///
/// # Errors
/// Rejects what `sampleTimeCurve` rejects.
#[wasm_bindgen(js_name = clipTimelineTimes)]
pub fn clip_timeline_times(
    clip_json: &str,
    frame_rate_num: f64,
    frame_rate_den: f64,
    instants: &[i64],
) -> Result<String, JsValue> {
    service::clip_timeline_times(
        clip_json,
        frame_rate(frame_rate_num, frame_rate_den)?,
        instants,
    )
    .map_err(invalid_input)
}

/// Answers to the time curve services the native tests pin
/// (`tests/golden/time_curve_services.json`).
#[wasm_bindgen(js_name = timeCurveParityAnswers)]
#[must_use]
pub fn time_curve_parity_answers() -> String {
    let answers: serde_json::Map<String, serde_json::Value> = service::parity_cases()
        .into_iter()
        .map(|(name, answer)| (name.to_owned(), serde_json::Value::String(answer)))
        .collect();
    serde_json::Value::Object(answers).to_string()
}

fn frame_rate(num: f64, den: f64) -> Result<(u32, u32), JsValue> {
    Ok((
        frame_rate_term(num).map_err(invalid_input)?,
        frame_rate_term(den).map_err(invalid_input)?,
    ))
}
