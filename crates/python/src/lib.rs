//! `alpha2._native`, the compiled part of the `alpha2` Python package.
//!
//! Exposes the engine's own validation, edit operations, export format resolution, compose
//! compiler and text layout so Python does not reimplement them. Links neither a GPU nor
//! `FFmpeg`. Documents cross the boundary as JSON text.

use std::any::Any;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, OnceLock};

use alpha2_diagnose::Severity;
use alpha2_layout::FontFileError;
use alpha2_layout::json::{MeasureError, measure_layout_json, measure_text_json};
use alpha2_media::{Container, ExportAudioCodec, ExportFormatRequest, VideoCodec};
use alpha2_model::diagnose::{DiagnoseOptions, Report};
use alpha2_model::{CURRENT_SCHEMA_VERSION, MAX_PROJECT_JSON_BYTES, Project, diagnose_project};
use alpha2_text::TextRasterizer;
use alpha2_time::MediaTime;
use pyo3::exceptions::{PyFileNotFoundError, PyKeyError, PyOSError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;

mod embedded_schema {
    include!(concat!(env!("OUT_DIR"), "/schema_files.rs"));
}

pyo3::create_exception!(
    alpha2._native,
    InternalError,
    PyRuntimeError,
    "An engine defect (a Rust panic) inside a native call, with the panic message. Code `INTERNAL`."
);

fn panic_message(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic without a message");
    format!("alpha2 internal error: {text}")
}

/// Runs `body` without the GIL; a panic becomes `Err` with its message.
fn caught<T: Send>(
    py: Python<'_>,
    body: impl FnOnce() -> PyResult<T> + Send,
) -> Result<PyResult<T>, String> {
    py.detach(|| catch_unwind(AssertUnwindSafe(body)))
        .map_err(|payload| panic_message(payload.as_ref()))
}

/// Runs `body` without the GIL and turns a panic into `InternalError`, so a caller that catches
/// `Exception` sees an engine defect as an ordinary exception.
fn guarded<T: Send>(py: Python<'_>, body: impl FnOnce() -> PyResult<T> + Send) -> PyResult<T> {
    caught(py, body).unwrap_or_else(|message| Err(InternalError::new_err(message)))
}

/// Panics with `message` inside a native call, for the tests. Debug builds only.
#[cfg(debug_assertions)]
#[pyfunction]
fn _panic(py: Python<'_>, message: &str) -> PyResult<()> {
    guarded(py, || panic!("{message}"))
}

/// Why a project document is invalid, one `path: message` line per error diagnostic, and where a
/// whole-project export ends in ticks, caption cues included: `None` for an empty timeline or an
/// invalid project.
#[pyfunction]
fn check_project_json(py: Python<'_>, json: &str) -> PyResult<(Vec<String>, Option<i64>)> {
    guarded(py, || {
        if let Ok(project) = Project::from_json(json) {
            let end = project.extent().map(|extent| extent.end().ticks());
            return Ok((Vec::new(), end));
        }
        let report = diagnose_project(json, &DiagnoseOptions::default());
        let problems = report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
            .map(|diagnostic| format!("{}: {}", diagnostic.path, diagnostic.message))
            .collect();
        Ok((problems, None))
    })
}

fn report_json(report: &Report) -> PyResult<String> {
    serde_json::to_string(report).map_err(|error| PyValueError::new_err(error.to_string()))
}

fn parse_diagnose_options(options: &str) -> PyResult<DiagnoseOptions> {
    if options.trim().is_empty() {
        return Ok(DiagnoseOptions::default());
    }
    serde_json::from_str(options)
        .map_err(|error| PyValueError::new_err(format!("options: {error}")))
}

/// Every problem in a project document given as text, as the diagnostics report's JSON.
/// `options` is the JSON of `{fix?, text?, excerpt?, limit?}`. Raises `ValueError` for options
/// that do not parse.
#[pyfunction]
fn diagnose_project_json(py: Python<'_>, json: &str, options: &str) -> PyResult<String> {
    guarded(py, || {
        let options = parse_diagnose_options(options)?;
        report_json(&diagnose_project(json, &options))
    })
}

/// Every problem in a plugin manifest given as text, as the diagnostics report's JSON.
/// `options` is the JSON of `{fix?, text?, excerpt?, limit?}`. Raises `ValueError` for options
/// that do not parse.
#[pyfunction]
#[pyo3(signature = (json, options = "{}"))]
fn diagnose_plugin_manifest_json(py: Python<'_>, json: &str, options: &str) -> PyResult<String> {
    guarded(py, || {
        let options = parse_diagnose_options(options)?;
        report_json(&alpha2_engine::extract::diagnose_manifest(json, &options))
    })
}

/// Non-fatal diagnostics (`Project::lint`) as a JSON array. Raises `ValueError` for an invalid
/// project.
#[pyfunction]
fn lint_project_json(py: Python<'_>, json: &str) -> PyResult<String> {
    guarded(py, || {
        let project =
            Project::from_json(json).map_err(|error| PyValueError::new_err(error.to_string()))?;
        serde_json::to_string(&project.lint())
            .map_err(|error| PyValueError::new_err(error.to_string()))
    })
}

/// Resolves an export's `(container, video codec, audio codec)` as the host does. `extension` has
/// no dot (empty for none, `None` for no output path); unnamed codecs take the container's
/// default, and the video codec is `None` for an export without video. Raises `ValueError` for a
/// refused request.
#[pyfunction]
#[pyo3(signature = (
    container=None,
    extension=None,
    video_codec=None,
    audio_codec=None,
    include_video=true,
    include_audio=true
))]
fn resolve_export_format(
    py: Python<'_>,
    container: Option<&str>,
    extension: Option<&str>,
    video_codec: Option<&str>,
    audio_codec: Option<&str>,
    include_video: bool,
    include_audio: bool,
) -> PyResult<(&'static str, Option<&'static str>, &'static str)> {
    guarded(py, || {
        let invalid = |error: &dyn std::fmt::Display| PyValueError::new_err(error.to_string());
        let container = container
            .map(Container::from_str)
            .transpose()
            .map_err(|error| invalid(&error))?;
        let video = video_codec
            .map(VideoCodec::from_str)
            .transpose()
            .map_err(|error| invalid(&error))?;
        let audio = audio_codec
            .map(ExportAudioCodec::from_str)
            .transpose()
            .map_err(|error| invalid(&error))?;
        let format = alpha2_media::resolve_export_format(&ExportFormatRequest {
            container,
            output_extension: extension,
            video,
            audio,
            include_video,
            include_audio,
        })
        .map_err(|error| invalid(&error))?;
        Ok((
            format.container.as_str(),
            format.video.map(VideoCodec::as_str),
            format.audio.as_str(),
        ))
    })
}

/// The `FFmpeg` pixel format (such as `yuva420p`) `video_codec` writes in `container`.
/// `bit_depth` is 8 or 10, or `None` for the codec's default. Raises `ValueError` for pixels the
/// codec cannot write.
#[pyfunction]
#[pyo3(signature = (video_codec, container, bit_depth=None, alpha=false))]
fn resolve_pixels(
    py: Python<'_>,
    video_codec: &str,
    container: &str,
    bit_depth: Option<u8>,
    alpha: bool,
) -> PyResult<&'static str> {
    guarded(py, || {
        let invalid = |error: &dyn std::fmt::Display| PyValueError::new_err(error.to_string());
        let codec = VideoCodec::from_str(video_codec).map_err(|error| invalid(&error))?;
        let container = Container::from_str(container).map_err(|error| invalid(&error))?;
        let bit_depth = bit_depth
            .map(|bits| {
                alpha2_media::BitDepth::from_bits(bits).ok_or_else(|| {
                    PyValueError::new_err(format!("bit_depth: {bits} is not 8 or 10"))
                })
            })
            .transpose()?;
        alpha2_media::resolve_pixels(
            codec,
            container,
            alpha2_media::OutputPixels { bit_depth, alpha },
        )
        .map(alpha2_media::PixelLayout::ffmpeg_name)
        .map_err(|error| invalid(&error))
    })
}

/// Maps a compose error to `ValueError(message, path, problem)`.
fn compose_error(error: &alpha2_compose::ComposeError) -> PyErr {
    PyValueError::new_err((error.to_string(), error.path.clone(), error.message.clone()))
}

/// Applies an edit operation (`remove_ranges`, `split_at`, `bake`) to a project, both JSON text,
/// and answers `(project, report)` as the engine's canonical JSON text. Raises
/// `ValueError(message, code, refusal)` for an invalid project or request and for every refusal.
#[pyfunction]
fn apply_edit(py: Python<'_>, project: &str, request: &str) -> PyResult<(String, String)> {
    guarded(py, || {
        alpha2_eval::edit::apply_json(project, request)
            .map(|edited| (edited.project, edited.report))
            .map_err(|failure| {
                PyValueError::new_err((failure.message, failure.code, failure.refusal))
            })
    })
}

/// Files a compose spec names, as JSON `{"media": [{path, kind}], "texts": [path]}`. Raises
/// `ValueError(message, path, problem)` for a spec that does not parse.
#[pyfunction]
fn compose_requirements(py: Python<'_>, spec: &str) -> PyResult<String> {
    guarded(py, || {
        alpha2_compose::requirements_json(spec).map_err(|error| compose_error(&error))
    })
}

/// A file's compose facts from a host's fingerprint of it, both JSON. Raises
/// `ValueError(message, path, problem)` for a fingerprint that does not parse.
#[pyfunction]
fn compose_media_facts(fingerprint: &str) -> PyResult<String> {
    alpha2_compose::media_facts_json(fingerprint).map_err(|error| compose_error(&error))
}

/// Compiles a compose spec with its file facts and export fonts to JSON
/// `{"project", "assets", "loudness", "warnings"}`. Raises `ValueError(message, path, problem)`.
#[pyfunction]
fn compose(py: Python<'_>, spec: &str, facts: &str, fonts: Vec<Vec<u8>>) -> PyResult<String> {
    guarded(py, || {
        let fonts = alpha2_compose::font_faces(fonts.into_iter().map(Arc::from))
            .map_err(|error| compose_error(&error))?;
        alpha2_compose::compile_json(spec, facts, &fonts).map_err(|error| compose_error(&error))
    })
}

/// Binds a template (or expands a spec's template nodes) to its data, giving a plain spec or
/// node as JSON. `options` is `{"theme"?, "templates"?}`. Raises `ValueError(message, path,
/// problem)`.
#[pyfunction]
fn compose_bind(py: Python<'_>, document: &str, data: &str, options: &str) -> PyResult<String> {
    guarded(py, || {
        alpha2_compose::bind_json(document, data, options).map_err(|error| compose_error(&error))
    })
}

/// A template's data as a JSON Schema. Raises `ValueError(message, path, problem)`.
#[pyfunction]
fn compose_data_schema(py: Python<'_>, template: &str) -> PyResult<String> {
    guarded(py, || {
        alpha2_compose::data_schema_json(template).map_err(|error| compose_error(&error))
    })
}

/// A template's problems, with `data` when not empty, as a JSON list of diagnostics (codes
/// `template.*`). Raises `ValueError` for text that is not JSON.
#[pyfunction]
fn compose_lint(py: Python<'_>, template: &str, data: &str, options: &str) -> PyResult<String> {
    guarded(py, || {
        alpha2_compose::lint_json(template, data, options).map_err(|error| compose_error(&error))
    })
}

/// Every problem in a compose spec or template given as text, as the diagnostics report's JSON.
/// `document` is `spec` or `template`; `options` is the JSON of its options, and `fonts` measure
/// a spec's text that must fit. Raises `ValueError(message, path, problem)` for an unknown kind
/// or options that do not parse.
#[pyfunction]
fn compose_diagnose(
    py: Python<'_>,
    document: &str,
    text: &str,
    options: &str,
    fonts: Vec<Vec<u8>>,
) -> PyResult<String> {
    guarded(py, || {
        let fonts = alpha2_compose::font_faces(fonts.into_iter().map(Arc::from))
            .map_err(|error| compose_error(&error))?;
        alpha2_compose::diagnose_json_with_fonts(document, text, options, &fonts)
            .map_err(|error| compose_error(&error))
    })
}

/// The compose schema without engine nodes (`raw`, `layout`), as JSON.
#[pyfunction]
fn compose_core_schema(py: Python<'_>) -> PyResult<String> {
    guarded(py, || {
        Ok(alpha2_compose::compose_core_json_schema().to_string())
    })
}

/// Text and layout measurer over the export's fonts, registered in the same order as the host.
/// After a call panicked, every later call raises the same `InternalError`.
#[pyclass(module = "alpha2._native", frozen)]
struct TextMeasurer {
    inner: TextRasterizer,
    failed: OnceLock<String>,
}

impl TextMeasurer {
    fn measure<T: Send>(
        &self,
        py: Python<'_>,
        body: impl FnOnce(&TextRasterizer) -> PyResult<T> + Send,
    ) -> PyResult<T> {
        if let Some(message) = self.failed.get() {
            return Err(InternalError::new_err(message.clone()));
        }
        caught(py, || body(&self.inner)).unwrap_or_else(|message| {
            Err(InternalError::new_err(
                self.failed.get_or_init(|| message).clone(),
            ))
        })
    }
}

fn font_error(error: &FontFileError) -> PyErr {
    match error {
        FontFileError::Read { error: io, .. } if io.kind() == std::io::ErrorKind::NotFound => {
            PyFileNotFoundError::new_err(error.to_string())
        }
        FontFileError::Read { .. } => PyOSError::new_err(error.to_string()),
        _ => PyValueError::new_err(error.to_string()),
    }
}

fn measure_error(error: &MeasureError) -> PyErr {
    PyValueError::new_err(error.to_string())
}

#[pymethods]
impl TextMeasurer {
    /// Loads `fonts` in fallback order. Raises `FileNotFoundError` for a missing file, `OSError` for
    /// one that cannot be read or is not a regular file, and `ValueError` for a file with no usable
    /// face, one of more than 256 MiB, or fonts of more than 1 GiB together.
    #[new]
    #[allow(
        clippy::needless_pass_by_value,
        reason = "Python arguments arrive owned"
    )]
    fn new(py: Python<'_>, fonts: Vec<PathBuf>) -> PyResult<Self> {
        guarded(py, || {
            let mut interrupt = None;
            let files = alpha2_layout::fonts_from_files(&fonts, || {
                Python::attach(|py| match py.check_signals() {
                    Ok(()) => ControlFlow::Continue(()),
                    Err(error) => {
                        interrupt = Some(error);
                        ControlFlow::Break(())
                    }
                })
            });
            let files = match (files, interrupt) {
                (_, Some(interrupt)) => return Err(interrupt),
                (files, None) => files.map_err(|error| font_error(&error))?,
            };
            let mut inner = TextRasterizer::empty();
            for face in files.faces {
                inner
                    .add_checked_font(face)
                    .map_err(|error| PyValueError::new_err(error.to_string()))?;
            }
            Ok(Self {
                inner,
                failed: OnceLock::new(),
            })
        })
    }

    /// Measures a text generator (JSON) on a `width` by `height` canvas, returning JSON
    /// `{layout, content, ink, lineCount, baselines}`. Raises `ValueError` for a refused generator.
    fn text(&self, py: Python<'_>, generator: &str, width: u32, height: u32) -> PyResult<String> {
        self.measure(py, |inner| {
            measure_text_json(inner, generator, width, height)
                .map_err(|error| measure_error(&error))
        })
    }

    /// Reports where each line, word and cluster of a text generator (JSON) lies on a `width` by
    /// `height` canvas, ranges in code points, as JSON `{fontSize, layout, lines, words,
    /// clusters}`. Raises `ValueError` for a refused generator.
    fn text_layout(
        &self,
        py: Python<'_>,
        generator: &str,
        width: u32,
        height: u32,
    ) -> PyResult<String> {
        self.measure(py, |inner| {
            alpha2_layout::json::text_layout_json(
                inner,
                generator,
                width,
                height,
                alpha2_layout::json::StringUnit::CodePoints,
            )
            .map_err(|error| measure_error(&error))
        })
    }

    /// Places each node of a layout generator (JSON) at `time` ticks, returning JSON `{nodes}`.
    /// `"<n>px"` lengths are pixels of `canvas`, which defaults to `width` by `height`. Raises
    /// `ValueError` for a refused generator.
    #[pyo3(signature = (generator, width, height, time, canvas=None))]
    fn layout(
        &self,
        py: Python<'_>,
        generator: &str,
        width: u32,
        height: u32,
        time: i64,
        canvas: Option<(u32, u32)>,
    ) -> PyResult<String> {
        self.measure(py, |inner| {
            measure_layout_json(
                inner,
                generator,
                width,
                height,
                MediaTime::from_ticks(time),
                canvas,
            )
            .map_err(|error| measure_error(&error))
        })
    }

    /// Panics with `message` inside a measuring call, for the tests. Debug builds only.
    #[cfg(debug_assertions)]
    fn _panic(&self, py: Python<'_>, message: &str) -> PyResult<()> {
        self.measure(py, |_| panic!("{message}"))
    }
}

/// A file of the engine's `schema/` directory by its path there, such as
/// `reference/index.json`, as the package was built with it.
///
/// # Errors
/// `KeyError` when the directory has no such file.
#[pyfunction]
fn schema_file(path: &str) -> PyResult<&'static str> {
    embedded_schema::SCHEMA_FILES
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, text)| *text)
        .ok_or_else(|| PyKeyError::new_err(path.to_owned()))
}

/// The paths of every file of the engine's `schema/` directory, in order.
#[pyfunction]
fn schema_files() -> Vec<&'static str> {
    embedded_schema::SCHEMA_FILES
        .iter()
        .map(|(name, _)| *name)
        .collect()
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add("SCHEMA_VERSION", CURRENT_SCHEMA_VERSION)?;
    module.add("MAX_PROJECT_JSON_BYTES", MAX_PROJECT_JSON_BYTES)?;
    module.add("TICKS_PER_SECOND", alpha2_time::TICKS_PER_SECOND)?;
    let internal = module.py().get_type::<InternalError>();
    internal.setattr("code", "INTERNAL")?;
    module.add("InternalError", internal)?;
    #[cfg(debug_assertions)]
    module.add_function(wrap_pyfunction!(_panic, module)?)?;
    module.add_function(wrap_pyfunction!(check_project_json, module)?)?;
    module.add_function(wrap_pyfunction!(diagnose_project_json, module)?)?;
    module.add_function(wrap_pyfunction!(diagnose_plugin_manifest_json, module)?)?;
    module.add_function(wrap_pyfunction!(lint_project_json, module)?)?;
    module.add_function(wrap_pyfunction!(resolve_export_format, module)?)?;
    module.add_function(wrap_pyfunction!(resolve_pixels, module)?)?;
    module.add("COMPOSE_VERSION", alpha2_compose::COMPOSE_VERSION)?;
    module.add("COMPOSE_THEMES", alpha2_compose::THEMES.to_vec())?;
    module.add_function(wrap_pyfunction!(apply_edit, module)?)?;
    module.add_function(wrap_pyfunction!(compose_requirements, module)?)?;
    module.add_function(wrap_pyfunction!(compose_media_facts, module)?)?;
    module.add_function(wrap_pyfunction!(compose, module)?)?;
    module.add_function(wrap_pyfunction!(compose_bind, module)?)?;
    module.add_function(wrap_pyfunction!(compose_data_schema, module)?)?;
    module.add_function(wrap_pyfunction!(compose_lint, module)?)?;
    module.add_function(wrap_pyfunction!(compose_diagnose, module)?)?;
    module.add_function(wrap_pyfunction!(compose_core_schema, module)?)?;
    module.add_function(wrap_pyfunction!(schema_file, module)?)?;
    module.add_function(wrap_pyfunction!(schema_files, module)?)?;
    module.add("COMPOSE_TEMPLATES", alpha2_compose::templates_json())?;
    module.add_class::<TextMeasurer>()?;
    Ok(())
}
