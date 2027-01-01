//! The editor services every surface exports, under the browser module's names: JSON text in,
//! JSON text out, a refusal as `InvalidInput` with the service's message.

use std::sync::{Arc, Mutex, PoisonError};

use alpha2_engine::{EngineProject, ErrorCode};
use alpha2_eval::services::{curves, geometry, time_curves};
use alpha2_layout::json::{MeasureError, StringUnit};
use alpha2_text::TextRasterizer;
use alpha2_time::MediaTime;

use crate::error::Alpha2Error;
use crate::session::{Alpha2, LoadedFont};

/// The segments of an animated number as JSON `[{ kind, start, end, controls }]`.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid animated number.
#[uniffi::export]
pub fn curve_segments(animation_json: String) -> Result<String, Alpha2Error> {
    curves::curve_segments(&animation_json).map_err(Alpha2Error::invalid)
}

/// The value and velocity at each time in ticks, as JSON `[[value, velocity]]`.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid animated number.
#[uniffi::export]
pub fn sample_curve(animation_json: String, times: Vec<i64>) -> Result<String, Alpha2Error> {
    curves::sample_curve(&animation_json, &times).map_err(Alpha2Error::invalid)
}

/// The least and greatest value over a range of ticks, as JSON `[low, high]`.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid animated number, or a bad range.
#[uniffi::export]
pub fn curve_range(animation_json: String, start: f64, end: f64) -> Result<String, Alpha2Error> {
    curves::curve_range(&animation_json, start, end).map_err(Alpha2Error::invalid)
}

/// The animated number with a keyframe added at `time` ticks that changes no value. `min` and
/// `max` bound the values the property accepts; an absent one is unbounded.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid animated number, a time outside its keyframes
/// or on one, a value already at the keyframe limit, a bound that is not a finite 32-bit number
/// or a `min` above `max`, and a cut whose added keyframes hold a value outside `min..=max`.
#[uniffi::export]
pub fn insert_key(
    animation_json: String,
    time: f64,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<String, Alpha2Error> {
    curves::insert_key(&animation_json, time, min, max).map_err(Alpha2Error::invalid)
}

/// The position with a keyframe added that changes neither its path nor its speed.
///
/// # Errors
/// As [`insert_key`], and where the timing curve overshoots at the time, runs past the cut
/// value on either side of it or off the path between the keyframes, or a part of the position
/// has no timing curve.
#[uniffi::export]
pub fn insert_point_key(
    point_json: String,
    time: f64,
    width: u32,
    height: u32,
) -> Result<String, Alpha2Error> {
    curves::insert_point_key(&point_json, time, width, height).map_err(Alpha2Error::invalid)
}

/// The animated number with timing curves and straight lines as value curves.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid animated number.
#[uniffi::export]
pub fn to_value_curves(animation_json: String) -> Result<String, Alpha2Error> {
    curves::to_value_curves(&animation_json).map_err(Alpha2Error::invalid)
}

/// The animated number with value curves as timing curves.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid animated number, or one with a value curve
/// between two equal keyframes.
#[uniffi::export]
pub fn to_timing_curves(animation_json: String) -> Result<String, Alpha2Error> {
    curves::to_timing_curves(&animation_json).map_err(Alpha2Error::invalid)
}

/// The animated number with handles computed from its keyframes, at `keys` or at all of them.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid animated number, or an unknown mode.
#[uniffi::export]
pub fn auto_tangents(
    animation_json: String,
    mode: String,
    keys: Option<Vec<i64>>,
) -> Result<String, Alpha2Error> {
    curves::auto_tangents(&animation_json, &mode, keys.as_deref()).map_err(Alpha2Error::invalid)
}

/// A value curve from a speed and an influence at each end.
///
/// # Errors
/// `InvalidInput` for a segment without length and numbers that are not finite.
#[uniffi::export]
pub fn curve_from_speed_influence(
    seconds: f64,
    leave_speed: f64,
    leave_influence: f64,
    arrive_speed: f64,
    arrive_influence: f64,
) -> Result<String, Alpha2Error> {
    curves::curve_from_speed_influence(
        seconds,
        (leave_speed, leave_influence),
        (arrive_speed, arrive_influence),
    )
    .map_err(Alpha2Error::invalid)
}

/// A value curve from the slope at each end.
///
/// # Errors
/// `InvalidInput` for a segment without length and numbers that are not finite.
#[uniffi::export]
pub fn curve_from_slopes(seconds: f64, leave: f64, arrive: f64) -> Result<String, Alpha2Error> {
    curves::curve_from_slopes(seconds, leave, arrive).map_err(Alpha2Error::invalid)
}

/// A value curve from its four control points, as eight numbers.
///
/// # Errors
/// `InvalidInput` for a segment without length and numbers that are not finite.
#[uniffi::export]
pub fn curve_from_handle_points(points: Vec<f64>) -> Result<String, Alpha2Error> {
    curves::curve_from_handle_points(&points).map_err(Alpha2Error::invalid)
}

/// A value curve with its handles shortened into the segment.
///
/// # Errors
/// `InvalidInput` for JSON that is not an interpolation.
#[uniffi::export]
pub fn contain_curve(interpolation_json: String) -> Result<String, Alpha2Error> {
    curves::contain_curve(&interpolation_json).map_err(Alpha2Error::invalid)
}

/// The animated number with its extrapolation over a range written as keyframes.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid animated number, a bad range, and a result
/// past the keyframe limit.
#[uniffi::export]
pub fn materialize_curve(
    animation_json: String,
    start: f64,
    end: f64,
) -> Result<String, Alpha2Error> {
    curves::materialize_curve(&animation_json, start, end).map_err(Alpha2Error::invalid)
}

/// The keyframes that show what a position on a path shows over a range of ticks.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid position, one not on a path or whose distance
/// is bound to data, a bad range or size, and a result past the keyframe limit.
#[uniffi::export]
pub fn path_to_keys(
    point_json: String,
    start: f64,
    end: f64,
    width: u32,
    height: u32,
) -> Result<String, Alpha2Error> {
    curves::path_to_keys(&point_json, start, end, width, height).map_err(Alpha2Error::invalid)
}

/// The clockwise angle in degrees of a position's path where the position is.
///
/// # Errors
/// `InvalidInput` for a value that is not a valid position, or a bad size or time.
#[uniffi::export]
pub fn path_angle(
    point_json: String,
    time: f64,
    width: u32,
    height: u32,
) -> Result<f64, Alpha2Error> {
    curves::path_angle(&point_json, time, width, height).map_err(Alpha2Error::invalid)
}

/// The easing a name stands for, as JSON.
///
/// # Errors
/// `InvalidInput` for a name that is no easing's.
#[uniffi::export]
pub fn easing_preset(name: String) -> Result<String, Alpha2Error> {
    curves::easing_preset(&name).map_err(Alpha2Error::invalid)
}

/// A spring's motion as JSON `{ easing, settleSeconds }`.
///
/// # Errors
/// `InvalidInput` for a spring that cannot be or does not settle, and a tolerance not above 0.
#[uniffi::export]
pub fn spring_easing(
    mass: f64,
    stiffness: f64,
    damping: f64,
    velocity: f64,
    tolerance: f64,
    max_points: u32,
) -> Result<String, Alpha2Error> {
    curves::spring_easing((mass, stiffness, damping, velocity), tolerance, max_points)
        .map_err(Alpha2Error::invalid)
}

/// The time curve of a speed that is linear between points, as JSON
/// `{ timeMap, reach: [least, greatest] }`. `points_json` is `[{ time, speed }]`.
///
/// # Errors
/// `InvalidInput` for points at fewer than two times or out of order, and a curve beyond ticks.
#[uniffi::export]
pub fn time_curve_from_speeds(
    source_start: f64,
    points_json: String,
) -> Result<String, Alpha2Error> {
    time_curves::time_curve_from_speeds(source_start, &points_json).map_err(Alpha2Error::invalid)
}

/// The source time and speed of a clip at each time, as JSON `[[source_time, speed]]`.
/// `clip_json` holds a clip's `timeline_range`, `source_range` and `time_map`.
///
/// # Errors
/// `InvalidInput` for a clip whose time map is not valid on its ranges, or a bad frame rate.
#[uniffi::export]
pub fn sample_time_curve(
    clip_json: String,
    frame_rate_num: u32,
    frame_rate_den: u32,
    times: Vec<i64>,
) -> Result<String, Alpha2Error> {
    time_curves::sample_time_curve(&clip_json, (frame_rate_num, frame_rate_den), &times)
        .map_err(Alpha2Error::invalid)
}

/// The segments of a time curve as JSON `[{ kind, start, end, controls }]`, values in ticks of
/// source time. Empty for a time map that is not a curve.
///
/// # Errors
/// `InvalidInput` for a time map that is not valid.
#[uniffi::export]
pub fn time_curve_segments(time_map_json: String) -> Result<String, Alpha2Error> {
    time_curves::time_curve_segments(&time_map_json).map_err(Alpha2Error::invalid)
}

/// The stretches of a clip as JSON `[{ from, to, direction, low, high }]`.
///
/// # Errors
/// `InvalidInput` for what [`sample_time_curve`] refuses.
#[uniffi::export]
pub fn clip_stretches(
    clip_json: String,
    frame_rate_num: u32,
    frame_rate_den: u32,
) -> Result<String, Alpha2Error> {
    time_curves::clip_stretches(&clip_json, (frame_rate_num, frame_rate_den))
        .map_err(Alpha2Error::invalid)
}

/// The time curve with a keyframe added at a time inside its keyframes, for a clip whose source
/// range is `source_start..source_end` in ticks.
///
/// # Errors
/// `InvalidInput` for a time map that is not a valid curve, a time outside its keyframes, a
/// curve already at the keyframe limit, a bad source range, and a cut whose added keyframes name
/// a source time outside the source range.
#[uniffi::export]
pub fn insert_time_key(
    time_map_json: String,
    time: f64,
    source_start: f64,
    source_end: f64,
) -> Result<String, Alpha2Error> {
    time_curves::insert_time_key(&time_map_json, time, source_start, source_end)
        .map_err(Alpha2Error::invalid)
}

/// The time curve with handles computed from its keyframes, at `keys` or at all of them.
///
/// # Errors
/// `InvalidInput` for a time map that is not valid, or an unknown mode.
#[uniffi::export]
pub fn time_auto_tangents(
    time_map_json: String,
    mode: String,
    keys: Option<Vec<i64>>,
) -> Result<String, Alpha2Error> {
    time_curves::time_auto_tangents(&time_map_json, &mode, keys.as_deref())
        .map_err(Alpha2Error::invalid)
}

/// The source tick a clip's picture shows at each time, as JSON `[ticks]`; `null` for a time
/// that maps beyond ticks.
///
/// # Errors
/// `InvalidInput` for what [`sample_time_curve`] refuses.
#[uniffi::export]
pub fn clip_source_times(
    clip_json: String,
    frame_rate_num: u32,
    frame_rate_den: u32,
    times: Vec<i64>,
) -> Result<String, Alpha2Error> {
    time_curves::clip_source_times(&clip_json, (frame_rate_num, frame_rate_den), &times)
        .map_err(Alpha2Error::invalid)
}

/// The timeline ranges at which a clip's picture shows each source range, as JSON
/// `[[{ start, end }]]`. `ranges` holds a start and an end tick per source range.
///
/// # Errors
/// `InvalidInput` for what [`sample_time_curve`] refuses, and `ranges` of odd length.
#[uniffi::export]
pub fn clip_timeline_ranges(
    clip_json: String,
    frame_rate_num: u32,
    frame_rate_den: u32,
    ranges: Vec<i64>,
) -> Result<String, Alpha2Error> {
    time_curves::clip_timeline_ranges(&clip_json, (frame_rate_num, frame_rate_den), &ranges)
        .map_err(Alpha2Error::invalid)
}

/// The timeline times at which a clip's picture reaches each source instant, as JSON
/// `[[ticks]]`, one list per instant.
///
/// # Errors
/// `InvalidInput` for what [`sample_time_curve`] refuses.
#[uniffi::export]
pub fn clip_timeline_times(
    clip_json: String,
    frame_rate_num: u32,
    frame_rate_den: u32,
    instants: Vec<i64>,
) -> Result<String, Alpha2Error> {
    time_curves::clip_timeline_times(&clip_json, (frame_rate_num, frame_rate_den), &instants)
        .map_err(Alpha2Error::invalid)
}

/// Each item's normalized bounds as JSON `[{ at, bounds }]`.
///
/// # Errors
/// `InvalidInput` for items that are not a valid content tree, or a bad size or time.
#[uniffi::export]
pub fn shape_bounds(
    items_json: String,
    time: f64,
    width: u32,
    height: u32,
) -> Result<String, Alpha2Error> {
    geometry::shape_bounds(&items_json, time, width, height).map_err(Alpha2Error::invalid)
}

/// The front-most paint under a normalized point, as a tree path like `items[0].items[2]`.
///
/// # Errors
/// `InvalidInput` for items that are not a valid content tree, or a bad size or time.
#[uniffi::export]
pub fn hit_test(
    items_json: String,
    time: f64,
    width: u32,
    height: u32,
    x: f64,
    y: f64,
) -> Result<Option<String>, Alpha2Error> {
    geometry::hit_test(&items_json, time, (width, height), (x, y)).map_err(Alpha2Error::invalid)
}

/// Every paint under a normalized point, as tree paths, front first; the first is `hitTest`'s
/// answer.
///
/// # Errors
/// `InvalidInput` for items that are not a valid content tree, or a bad size or time.
#[uniffi::export]
pub fn hit_test_all(
    items_json: String,
    time: f64,
    width: u32,
    height: u32,
    x: f64,
    y: f64,
) -> Result<Vec<String>, Alpha2Error> {
    geometry::hit_test_all(&items_json, time, (width, height), (x, y)).map_err(Alpha2Error::invalid)
}

/// The point of a path nearest a normalized point, as JSON
/// `{ subpath, segment, t, point, distance }` or `null`.
///
/// # Errors
/// `InvalidInput` for an invalid path or size.
#[uniffi::export]
pub fn nearest_point(
    path_json: String,
    width: u32,
    height: u32,
    x: f64,
    y: f64,
) -> Result<String, Alpha2Error> {
    geometry::nearest_point(&path_json, (width, height), (x, y)).map_err(Alpha2Error::invalid)
}

/// Each subpath's length in pixels, as a JSON array.
///
/// # Errors
/// `InvalidInput` for an invalid path or size.
#[uniffi::export]
pub fn path_length(path_json: String, width: u32, height: u32) -> Result<String, Alpha2Error> {
    geometry::path_length(&path_json, width, height).map_err(Alpha2Error::invalid)
}

/// The part of a path a trim keeps, as a path.
///
/// # Errors
/// `InvalidInput` for an invalid path, size, or span.
#[uniffi::export]
pub fn trim_path(
    path_json: String,
    width: u32,
    height: u32,
    start: f64,
    end: f64,
    offset: f64,
) -> Result<String, Alpha2Error> {
    geometry::trim_path(&path_json, (width, height), (start, end, offset))
        .map_err(Alpha2Error::invalid)
}

/// A path with the given vertex count per subpath, as a path.
///
/// # Errors
/// `InvalidInput` for an invalid path or size, or a count past the vertex limit.
#[uniffi::export]
pub fn resample_path(
    path_json: String,
    width: u32,
    height: u32,
    counts: Vec<u32>,
) -> Result<String, Alpha2Error> {
    geometry::resample_path(&path_json, (width, height), &counts).map_err(Alpha2Error::invalid)
}

/// A rectangle, ellipse, or polystar as a path of the same outline.
///
/// # Errors
/// `InvalidInput` for an invalid geometry, size, or time.
#[uniffi::export]
pub fn to_path(
    geometry_json: String,
    time: f64,
    width: u32,
    height: u32,
) -> Result<String, Alpha2Error> {
    geometry::to_path(&geometry_json, time, width, height).map_err(Alpha2Error::invalid)
}

/// The polyline a position travels between its keyframes, as JSON `[{ x, y }]`.
///
/// # Errors
/// `InvalidInput` for an invalid position or size.
#[uniffi::export]
pub fn motion_path(point_json: String, width: u32, height: u32) -> Result<String, Alpha2Error> {
    geometry::motion_path(&point_json, width, height).map_err(Alpha2Error::invalid)
}

fn parity_answers(cases: Vec<(&'static str, String)>) -> String {
    let answers: serde_json::Map<String, serde_json::Value> = cases
        .into_iter()
        .map(|(name, answer)| (name.to_owned(), serde_json::Value::String(answer)))
        .collect();
    serde_json::Value::Object(answers).to_string()
}

/// Answers to the curve services every surface gives (`tests/golden/curve_services.json`).
#[uniffi::export]
#[must_use]
pub fn curve_parity_answers() -> String {
    parity_answers(curves::parity_cases())
}

/// Answers to the time curve services, as in `tests/golden/time_curve_services.json`.
#[uniffi::export]
#[must_use]
pub fn time_curve_parity_answers() -> String {
    parity_answers(time_curves::parity_cases())
}

/// Answers to the geometry queries every surface gives (`tests/golden/geometry_queries.json`).
#[uniffi::export]
#[must_use]
pub fn geometry_parity_answers() -> String {
    parity_answers(geometry::parity_cases())
}

/// Reads a subtitle file (`format` is `srt` or `webvtt`) into caption cues, as JSON
/// `{ cues, skipped, notes }`, the cues of one caption track.
///
/// # Errors
/// `InvalidInput` for an unknown format, a `WebVTT` file without its header, and a file past the
/// import limits, such as more than 256 cues shown at once.
#[uniffi::export]
pub fn parse_captions(text: String, format: String) -> Result<String, Alpha2Error> {
    alpha2_model::parse_captions_json(&text, &format).map_err(Alpha2Error::invalid)
}

/// The family name a caption style's `font_family` must use to select face `face_index` of the
/// font `bytes`; `None` when the bytes are not a font or the face names no family.
#[uniffi::export]
#[must_use]
pub fn font_family(bytes: Vec<u8>, face_index: u32) -> Option<String> {
    alpha2_text::font_family(&bytes, face_index)
}

/// Checks that `bytes` hold face `face_index` of a font the engine can draw with.
///
/// # Errors
/// `InvalidInput` with the font parser's reason.
#[uniffi::export]
pub fn check_font(bytes: Vec<u8>, face_index: u32) -> Result<(), Alpha2Error> {
    alpha2_text::check_font(&bytes, face_index)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))
}

/// The gain that brings a measured mix (a loudness report's JSON) to `target_lufs` without its
/// true peak passing `ceiling_dbtp`, as JSON `{ gainDb, integratedLufs, truePeakDbtp,
/// peakLimited, limiterLimited }`, or `null` for a silent mix.
///
/// # Errors
/// `InvalidInput` for a non-finite `target_lufs` or `ceiling_dbtp`, a report that is not a JSON
/// object with `frames`, or one whose `limiterThreshold` is neither a positive number nor `null`.
#[uniffi::export]
pub fn plan_loudness_normalization(
    report_json: String,
    target_lufs: f64,
    ceiling_dbtp: f64,
) -> Result<String, Alpha2Error> {
    alpha2_engine::loudness::plan_normalization_json(&report_json, target_lufs, ceiling_dbtp)
        .map_err(Alpha2Error::invalid)
}

/// A project's non-fatal diagnostics as a JSON array of `LintIssue`s.
///
/// # Errors
/// `InvalidInput` for a document that does not load as a valid project.
#[uniffi::export]
pub fn lint_project(project_json: String) -> Result<String, Alpha2Error> {
    let project = alpha2_model::Project::from_json(&project_json)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    serde_json::to_string(&project.lint()).map_err(|error| Alpha2Error::Failed {
        details: None,
        code: "INTERNAL".into(),
        reason: error.to_string(),
    })
}

fn parse_diagnose_options(
    options_json: &str,
) -> Result<alpha2_model::DiagnoseOptions, Alpha2Error> {
    if options_json.trim().is_empty() {
        Ok(alpha2_model::DiagnoseOptions::default())
    } else {
        serde_json::from_str(options_json)
            .map_err(|error| Alpha2Error::invalid(format!("options: {error}")))
    }
}

fn serialize_report(report: &alpha2_diagnose::Report) -> Result<String, Alpha2Error> {
    serde_json::to_string(report).map_err(|error| Alpha2Error::Failed {
        details: None,
        code: "INTERNAL".into(),
        reason: error.to_string(),
    })
}

/// Every problem in a project document given as text, as the diagnostics report's JSON (the
/// browser module's `diagnoseProject`). `options_json` is `{fix?, text?, excerpt?, limit?}`, or
/// empty for none.
///
/// # Errors
/// `InvalidInput` for options that do not parse.
#[uniffi::export]
pub fn diagnose_project(project_json: String, options_json: String) -> Result<String, Alpha2Error> {
    let options = parse_diagnose_options(&options_json)?;
    serialize_report(&alpha2_model::diagnose_project(&project_json, &options))
}

/// Every problem in a plugin manifest given as text, as the diagnostics report's JSON (the
/// browser module's `diagnosePluginManifest`). `options_json` is `{fix?, text?, excerpt?,
/// limit?}`, or empty for none.
///
/// # Errors
/// `InvalidInput` for options that do not parse.
#[uniffi::export]
pub fn diagnose_plugin_manifest(
    manifest_json: String,
    options_json: String,
) -> Result<String, Alpha2Error> {
    let options = parse_diagnose_options(&options_json)?;
    serialize_report(&alpha2_engine::extract::diagnose_manifest(
        &manifest_json,
        &options,
    ))
}

/// The engine's effect and transition authoring catalog, as JSON.
#[uniffi::export]
#[must_use]
pub fn builtin_catalog() -> String {
    alpha2_render::builtin_catalog_json()
}

/// Compares a found and a recorded JSON `MediaFingerprint`, as a JSON `FingerprintMatch`.
///
/// # Errors
/// `InvalidInput` for JSON that is not a fingerprint, or one with a malformed part.
#[uniffi::export]
pub fn compare_fingerprints(recorded: String, found: String) -> Result<String, Alpha2Error> {
    alpha2_assets::compare_fingerprints_json(&recorded, &found).map_err(Alpha2Error::invalid)
}

/// Whether `project`'s media, as `catalog` (a JSON `AssetCatalog`) describes it, is ready for
/// `purpose`, as a JSON `ConformReport`.
///
/// # Errors
/// `InvalidInput` for an invalid project, catalog, or purpose.
#[uniffi::export]
pub fn conform_project(
    project: String,
    catalog: String,
    purpose: String,
) -> Result<String, Alpha2Error> {
    let project = alpha2_model::Project::from_json(&project)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    alpha2_assets::conform_json(&project, &catalog, &purpose).map_err(Alpha2Error::invalid)
}

/// A color pipeline's identity (JSON `ColorPipeline`) as a proxy that bakes it in records it.
///
/// # Errors
/// `InvalidInput` for JSON that is not a color pipeline.
#[uniffi::export]
pub fn color_pipeline_fingerprint(pipeline: String) -> Result<String, Alpha2Error> {
    alpha2_assets::color_pipeline_fingerprint_json(&pipeline).map_err(Alpha2Error::invalid)
}

/// Resolves a quality level into the rate control every sink encodes with, as JSON
/// `{ "bitrate", "mode", "quantizer" }`.
///
/// # Errors
/// `InvalidInput` for an unknown codec or level, a zero dimension, or an invalid frame rate.
#[uniffi::export]
pub fn resolve_rate_control(
    codec: String,
    width: u32,
    height: u32,
    frame_rate_num: u32,
    frame_rate_den: u32,
    level: String,
) -> Result<String, Alpha2Error> {
    alpha2_media::resolve_rate_control_json(
        &codec,
        width,
        height,
        frame_rate_num,
        frame_rate_den,
        &level,
    )
    .map_err(Alpha2Error::invalid)
}

/// The engine's quality level names, lowest first, as a JSON array.
#[uniffi::export]
#[must_use]
pub fn quality_levels() -> String {
    alpha2_media::quality_levels_json()
}

/// A quality level as a stereo audio bitrate in bits per second; `codec` is `aac` or `opus`.
///
/// # Errors
/// `InvalidInput` for an unknown codec or level.
#[uniffi::export]
pub fn resolve_audio_bitrate(codec: String, level: String) -> Result<u32, Alpha2Error> {
    alpha2_media::resolve_audio_bitrate_for(&codec, &level).map_err(Alpha2Error::invalid)
}

/// The clips the frame at `ticks` places, as JSON `{ time, canvas, layers }`: in composition
/// order, each layer's clip, track and source ids, whether it draws, its opacity and transform,
/// and the corners of its canvas-shaped layer and of its source's contained picture on the
/// canvas in pixels, as the browser module's `evaluateLayers` answers.
///
/// # Errors
/// `InvalidInput` for a document that does not load as a valid project;
/// `INCOMPLETE_COMPOSITION` for a composition with an unconnected output or input.
#[uniffi::export]
pub fn evaluate_layers(project_json: String, ticks: i64) -> Result<String, Alpha2Error> {
    let project = alpha2_model::ValidProject::from_json(&project_json)
        .map_err(|error| engine_error(&error))?;
    let snapshot = EngineProject::of_valid(project).map_err(|error| engine_error(&error))?;
    layers_json(&snapshot, ticks)
}

pub(crate) fn layers_json(snapshot: &EngineProject, ticks: i64) -> Result<String, Alpha2Error> {
    snapshot
        .layers_json(MediaTime::from_ticks(ticks))
        .map_err(|error| engine_error(&error))
}

fn engine_error(error: &(dyn std::error::Error + 'static)) -> Alpha2Error {
    match ErrorCode::of(error) {
        Some(code) if code != ErrorCode::InvalidInput => Alpha2Error::Failed {
            details: None,
            code: code.as_str().to_owned(),
            reason: error.to_string(),
        },
        _ => Alpha2Error::invalid(error.to_string()),
    }
}

/// The unit text ranges are counted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TextUnit {
    /// UTF-16 code units, as JavaScript, Kotlin and `NSString` count.
    Utf16,
    /// Unicode scalar values, as Swift's `unicodeScalars` and Python count.
    CodePoints,
    /// UTF-8 bytes.
    Utf8,
}

impl From<TextUnit> for StringUnit {
    fn from(unit: TextUnit) -> Self {
        match unit {
            TextUnit::Utf16 => Self::Utf16,
            TextUnit::CodePoints => Self::CodePoints,
            TextUnit::Utf8 => Self::Utf8,
        }
    }
}

#[derive(Default)]
pub(crate) struct Measurer(Mutex<Option<(Vec<LoadedFont>, Arc<TextRasterizer>)>>);

impl Measurer {
    fn for_fonts(&self, fonts: Vec<LoadedFont>) -> Result<Arc<TextRasterizer>, Alpha2Error> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((kept_fonts, rasterizer)) = kept.as_ref()
            && same_fonts(kept_fonts, &fonts)
        {
            return Ok(Arc::clone(rasterizer));
        }
        let mut rasterizer = TextRasterizer::empty();
        for font in &fonts {
            for family in &font.families {
                rasterizer
                    .add_checked_font(font.face.with_family(family.clone()))
                    .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
            }
        }
        let rasterizer = Arc::new(rasterizer);
        *kept = Some((fonts, Arc::clone(&rasterizer)));
        Ok(rasterizer)
    }
}

fn same_fonts(kept: &[LoadedFont], fonts: &[LoadedFont]) -> bool {
    kept.len() == fonts.len()
        && kept.iter().zip(fonts).all(|(kept, font)| {
            kept.face.is_same_face(&font.face) && kept.families == font.families
        })
}

fn measure_error(error: MeasureError) -> Alpha2Error {
    let code = match &error {
        MeasureError::Text(text) => alpha2_engine::ErrorCode::of(text),
        _ => None,
    };
    match code {
        Some(code) if code != alpha2_engine::ErrorCode::InvalidInput => Alpha2Error::Failed {
            details: None,
            code: code.as_str().to_owned(),
            reason: error.to_string(),
        },
        _ => Alpha2Error::invalid(error.to_string()),
    }
}

#[uniffi::export]
impl Alpha2 {
    /// Where the text generator `generator_json` lies on a `width` by `height` canvas, measured
    /// with the session's fonts, as the JSON the browser's `measure` returns: `{ layout,
    /// content, ink, lineCount, baselines, fontSize, truncated, overflow }`.
    ///
    /// # Errors
    /// `InvalidInput` for an invalid text generator or an empty canvas; `MISSING_INPUT` when the
    /// session has no fonts.
    pub fn measure_text(
        &self,
        generator_json: String,
        width: u32,
        height: u32,
    ) -> Result<String, Alpha2Error> {
        let rasterizer = self.measurer().for_fonts(self.fonts())?;
        alpha2_layout::json::measure_text_json(&rasterizer, &generator_json, width, height)
            .map_err(measure_error)
    }

    /// Where each line, word and cluster of the text generator `generator_json` lies on a
    /// `width` by `height` canvas, as the JSON the browser's `layoutText` returns, with ranges
    /// counted in `unit`.
    ///
    /// # Errors
    /// As [`Alpha2::measure_text`].
    pub fn text_layout(
        &self,
        generator_json: String,
        width: u32,
        height: u32,
        unit: TextUnit,
    ) -> Result<String, Alpha2Error> {
        let rasterizer = self.measurer().for_fonts(self.fonts())?;
        alpha2_layout::json::text_layout_json(
            &rasterizer,
            &generator_json,
            width,
            height,
            unit.into(),
        )
        .map_err(measure_error)
    }

    /// Where each node of the layout generator `generator_json` lies on a `width` by `height`
    /// picture at `time` ticks, as the JSON the browser's `measureLayout` returns. `"<n>px"`
    /// lengths are pixels of the project canvas `canvas_width` by `canvas_height`, the picture
    /// size when both are absent.
    ///
    /// # Errors
    /// `InvalidInput` for an invalid layout generator, an empty picture or canvas, one canvas
    /// side without the other, and a time that is not whole ticks; `MISSING_INPUT` for text
    /// in a session without fonts.
    pub fn measure_layout(
        &self,
        generator_json: String,
        width: u32,
        height: u32,
        time: f64,
        canvas_width: Option<u32>,
        canvas_height: Option<u32>,
    ) -> Result<String, Alpha2Error> {
        let canvas = match (canvas_width, canvas_height) {
            (Some(canvas_width), Some(canvas_height)) => Some((canvas_width, canvas_height)),
            (None, None) => None,
            _ => {
                return Err(Alpha2Error::invalid(
                    "give both canvas_width and canvas_height, or neither",
                ));
            }
        };
        let time = alpha2_eval::services::time(time).map_err(Alpha2Error::invalid)?;
        let rasterizer = self.measurer().for_fonts(self.fonts())?;
        alpha2_layout::json::measure_layout_json(
            &rasterizer,
            &generator_json,
            width,
            height,
            time,
            canvas,
        )
        .map_err(measure_error)
    }
}

#[cfg(test)]
#[path = "services_tests.rs"]
mod tests;
