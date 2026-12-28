//! The engine session apps hold, and its requests and results.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use alpha2_engine::frame_store::DEFAULT_VIDEO_FRAME_BYTES;
use alpha2_host_pipeline::export::FrameBudget;
use alpha2_media::CancelToken;
use alpha2_text::{CheckedFont, TextFont};
use serde_json::{Value, json};

use crate::error::Alpha2Error;
use crate::job::Job;
use crate::platform::{self, ExportJob, Platform};

/// Which renderer draws frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, uniffi::Enum)]
pub enum RendererMode {
    /// The GPU, else the CPU renderer when no GPU device opens.
    #[default]
    Auto,
    /// The GPU only; [`Alpha2Error::GpuInitFailed`] when none opens.
    Gpu,
    /// The CPU renderer.
    Cpu,
}

/// Which video decoders are used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, uniffi::Enum)]
pub enum VideoDecodeMode {
    /// Hardware, falling back to the platform's software decoder once per source.
    #[default]
    Auto,
    /// Hardware decoders only.
    Hardware,
    /// Software decoders only.
    Software,
}

/// How video frames move between the platform's codecs and the renderer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, uniffi::Enum)]
pub enum VideoFrameMode {
    /// Hardware-decoded frames stay on the GPU when the GPU renderer's device imports them, and
    /// on iOS exported frames are rendered into the encoder's pixel buffers; otherwise frames
    /// are copied through memory.
    #[default]
    Auto,
    /// Frames are always copied through memory both ways, as on devices without the import.
    Cpu,
}

/// How a session is set up.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct EngineConfig {
    /// Which renderer draws exports and stills. A [`crate::Player`] always draws on a GPU
    /// device that presents to its window.
    pub renderer: RendererMode,
    /// Which video decoders are used.
    pub video_decode: VideoDecodeMode,
    /// How decoded video frames reach the renderer.
    pub video_frames: VideoFrameMode,
}

/// A font the project's text may use, in fallback order.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FontFile {
    /// The font's bytes (TrueType, OpenType or a collection).
    pub bytes: Vec<u8>,
    /// The face within a collection; 0 for a single font.
    pub face_index: u32,
}

/// One frame [`Alpha2::stills`] renders.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct StillEntry {
    /// The timeline tick it shows; the frame there is rendered.
    pub time_ticks: i64,
    /// Where its PNG file is published, inside the app's sandbox.
    pub output_path: String,
}

/// What [`Alpha2::stills`] renders.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct StillsRequest {
    /// The project, as project JSON.
    pub project_json: String,
    /// Media file paths in the app's sandbox, by source ID.
    pub assets: HashMap<String, String>,
    /// Each image sequence's frame files, by source ID; an empty path where it has a gap.
    pub frames: HashMap<String, Vec<String>>,
    /// Files an SVG or Lottie source names outside itself, by source ID and locator.
    pub resources: HashMap<String, HashMap<String, String>>,
    /// The frames, in any order.
    pub stills: Vec<StillEntry>,
    /// Keep the project's transparency instead of drawing its background.
    pub alpha: bool,
    /// Replace files already at the outputs instead of refusing.
    pub overwrite: bool,
    /// The runtime WGSL effects the project's clips name, as a JSON array of the desktop host's
    /// `effects` definitions. One ID and version defined twice differently is refused; a
    /// definition that does not compile fails the request when the project draws it.
    #[uniffi(default = None)]
    pub effects_json: Option<String>,
    /// The canvas size the project is drawn at, as the desktop host's still `size`; the
    /// project's when unset. 1 to 16384 pixels each way, odd sizes too.
    #[uniffi(default = None)]
    pub size: Option<StillSize>,
    /// Effect resource files in the app's sandbox, by resource ID.
    #[uniffi(default)]
    pub effect_assets: HashMap<String, String>,
}

/// A still's size in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct StillSize {
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
}

/// A font set with [`Alpha2::set_fonts`], with the family names text finds it by.
#[derive(Clone, Debug)]
pub(crate) struct LoadedFont {
    pub face: CheckedFont,
    pub families: Vec<String>,
}

/// What [`Alpha2::export`] renders.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ExportRequest {
    /// The project, as project JSON.
    pub project_json: String,
    /// Media file paths in the app's sandbox, by source ID.
    pub assets: HashMap<String, String>,
    /// Each image sequence's frame files, by source ID, in the sequence's order; an empty path
    /// where the sequence has a gap.
    pub frames: HashMap<String, Vec<String>>,
    /// Files an SVG or Lottie source names outside itself, by source ID and then by the locator
    /// it names them with.
    pub resources: HashMap<String, HashMap<String, String>>,
    /// Where the export is published, inside the app's sandbox.
    pub output_path: String,
    /// Replace a file already at `output_path` instead of refusing.
    pub overwrite: bool,
    /// `mp4`, `mov`, `mkv` or `webm`; from the output's extension when unset.
    pub container: Option<String>,
    /// `h264`, `hevc`, `vp9`, `av1`, `prores` or `mpeg4-part2`; the container's default when
    /// unset.
    pub video_codec: Option<String>,
    /// `aac` or `opus`; the container's default when unset.
    pub audio_codec: Option<String>,
    /// Mix and encode the project's audio; true when unset.
    #[uniffi(default = true)]
    pub include_audio: bool,
    /// The first rendered timeline tick; 0 when unset.
    pub start_ticks: Option<i64>,
    /// The tick the export stops before; the end of what the timeline shows when unset.
    pub end_ticks: Option<i64>,
    /// The output's frame rate; the project's when unset.
    #[uniffi(default = None)]
    pub frame_rate: Option<crate::export_options::FrameRateValue>,
    /// The video rate; the `high` level when unset.
    #[uniffi(default = None)]
    pub video_quality: Option<crate::export_options::VideoQuality>,
    /// The audio rate; the `high` level when unset.
    #[uniffi(default = None)]
    pub audio_quality: Option<crate::export_options::AudioQuality>,
    /// 8 or 10 bits per sample; 8 when unset. 10 is written as HEVC Main 10.
    #[uniffi(default = None)]
    pub bit_depth: Option<u8>,
    /// A loudness the mix is normalized to; without one it keeps its own loudness.
    #[uniffi(default = None)]
    pub loudness: Option<crate::export_options::LoudnessTarget>,
    /// Whether the output has video; true when unset. Without video the output holds the mix
    /// alone, in an audio container such as `m4a` or `wav`, and needs `include_audio`.
    #[uniffi(default = None)]
    pub include_video: Option<bool>,
    /// Tracks and buses written as their own audio files beside the output, at most 32.
    #[uniffi(default)]
    pub stems: Vec<crate::export_audio::StemRequest>,
    /// The runtime WGSL effects the project's clips name, as [`StillsRequest::effects_json`].
    #[uniffi(default = None)]
    pub effects_json: Option<String>,
    /// Effect resource files in the app's sandbox, by resource ID.
    #[uniffi(default)]
    pub effect_assets: HashMap<String, String>,
}

impl Default for ExportRequest {
    fn default() -> Self {
        Self {
            project_json: String::new(),
            assets: HashMap::new(),
            frames: HashMap::new(),
            resources: HashMap::new(),
            output_path: String::new(),
            overwrite: false,
            container: None,
            video_codec: None,
            audio_codec: None,
            include_audio: true,
            start_ticks: None,
            end_ticks: None,
            frame_rate: None,
            video_quality: None,
            audio_quality: None,
            bit_depth: None,
            loudness: None,
            include_video: None,
            stems: Vec::new(),
            effects_json: None,
            effect_assets: HashMap::new(),
        }
    }
}

/// One progress report of an export.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ExportProgressEvent {
    /// Frames encoded so far.
    pub frames_done: u64,
    /// Frames the export encodes in all; 0 without video.
    pub frames_total: u64,
    /// Samples per channel of the sound measured and mixed so far.
    pub sound_done: u64,
    /// Samples per channel of the sound to measure and mix in all, 0 without sound. With a
    /// loudness target the sound is measured before it is mixed, and its range counts twice.
    pub sound_total: u64,
}

/// Why an app's progress callback failed.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum ProgressFailure {
    /// The callback failed for `reason`.
    #[error("{reason}")]
    Failed {
        /// Why.
        reason: String,
    },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for ProgressFailure {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Failed {
            reason: error.reason,
        }
    }
}

/// Receives an export's progress on a library thread.
#[uniffi::export(with_foreign)]
pub trait ExportProgress: Send + Sync {
    /// Called as frames are encoded and sound is mixed; keep it short.
    ///
    /// # Errors
    /// A failure, or anything the callback throws, stops the export with nothing published, and
    /// [`ExportHandle::outcome`] fails with `PROGRESS_CALLBACK_FAILED`.
    fn on_progress(&self, event: ExportProgressEvent) -> Result<(), ProgressFailure>;
}

/// An export's progress callback and its first failure.
pub(crate) struct Progress {
    callback: Arc<dyn ExportProgress>,
    failure: Mutex<Option<String>>,
}

impl Progress {
    pub(crate) fn new(callback: Arc<dyn ExportProgress>) -> Self {
        Self {
            callback,
            failure: Mutex::new(None),
        }
    }

    /// Hands `event` to the callback; a failure is kept and cancels `cancel`.
    pub(crate) fn report(&self, event: ExportProgressEvent, cancel: &CancelToken) {
        if let Err(failure) = self.callback.on_progress(event) {
            self.failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert_with(|| failure.to_string());
            cancel.cancel();
        }
    }

    /// The error the export fails with when the callback failed.
    pub(crate) fn failure(&self) -> Option<Alpha2Error> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|reason| Alpha2Error::Failed {
                details: None,
                code: "PROGRESS_CALLBACK_FAILED".into(),
                reason: format!("the progress callback failed: {reason}"),
            })
    }
}

/// What a finished export produced.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ExportOutcome {
    /// Where the output was published.
    pub output_path: String,
    /// The export report, as JSON.
    pub report_json: String,
}

impl Alpha2 {
    /// A session on `platform` instead of this device's backend.
    #[cfg(test)]
    pub(crate) fn with_platform(config: EngineConfig, platform: Arc<dyn Platform>) -> Arc<Self> {
        Arc::new(Self {
            config,
            platform,
            fonts: Mutex::new(Vec::new()),
            paused: Arc::new(PauseGate::default()),
            budgets: Mutex::new(Vec::new()),
            measurer: crate::services::Measurer::default(),
            kept: Arc::default(),
        })
    }

    /// The configuration the session was made with.
    pub(crate) const fn engine_config(&self) -> &EngineConfig {
        &self.config
    }

    pub(crate) const fn measurer(&self) -> &crate::services::Measurer {
        &self.measurer
    }

    /// The fonts set last.
    pub(crate) fn fonts(&self) -> Vec<LoadedFont> {
        self.fonts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn platform(&self) -> Arc<dyn Platform> {
        Arc::clone(&self.platform)
    }

    pub(crate) fn kept(&self) -> Arc<crate::kept::KeptSlot> {
        Arc::clone(&self.kept)
    }

    /// The platform's video decoders, when it has any.
    pub(crate) fn video_backends(
        &self,
    ) -> Option<Arc<dyn alpha2_host_media::video_stream::VideoBackends>> {
        self.platform.video_decoders()
    }

    /// The platform's audio decoders, when it has any.
    pub(crate) fn audio_backends(
        &self,
    ) -> Option<Arc<dyn alpha2_host_media::audio_stream::AudioBackends>> {
        self.platform.audio_decoders()
    }

    #[cfg(feature = "plugins")]
    pub(crate) fn video_encoders(
        &self,
    ) -> Option<Arc<dyn alpha2_host_media::encode::VideoEncoders>> {
        self.platform.video_encoders()
    }

    /// Which decoders the session's configuration allows.
    pub(crate) const fn decode_preference(
        &self,
    ) -> alpha2_host_media::video_stream::DecodePreference {
        decode_preference(self.config.video_decode)
    }

    /// Whether decoded frames may stay on the GPU.
    pub(crate) fn gpu_frames_allowed(&self) -> bool {
        self.config.video_frames == VideoFrameMode::Auto
    }

    /// The gate [`Alpha2::pause`] closes.
    pub(crate) fn pause_gate(&self) -> Arc<PauseGate> {
        Arc::clone(&self.paused)
    }

    /// A frame budget for new work, a quarter of the memory free now and at most `ceiling`, which
    /// [`Alpha2::memory_warning`] lowers while the work holds it.
    pub(crate) fn frame_budget(&self, ceiling: u64) -> FrameBudget {
        let budget = FrameBudget::of_memory(&alpha2_os::memory_capacity(), ceiling);
        let mut budgets = self
            .budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budgets.retain(FrameBudget::is_shared);
        budgets.push(budget.clone());
        budget
    }
}

/// An app's alpha2 session: its settings, fonts and media backend.
#[derive(uniffi::Object)]
pub struct Alpha2 {
    config: EngineConfig,
    platform: Arc<dyn Platform>,
    fonts: Mutex<Vec<LoadedFont>>,
    paused: Arc<PauseGate>,
    /// The frame budgets of running exports, still runs and previews.
    budgets: Mutex<Vec<FrameBudget>>,
    measurer: crate::services::Measurer,
    kept: Arc<crate::kept::KeptSlot>,
}

#[uniffi::export]
impl Alpha2 {
    /// A session configured by `config`.
    #[uniffi::constructor]
    #[must_use]
    pub fn new(config: EngineConfig) -> Arc<Self> {
        crate::diagnostics::report_panics();
        Arc::new(Self {
            config,
            platform: platform::current(),
            fonts: Mutex::new(Vec::new()),
            paused: Arc::new(PauseGate::default()),
            budgets: Mutex::new(Vec::new()),
            measurer: crate::services::Measurer::default(),
            kept: Arc::default(),
        })
    }

    /// What this device can decode, render and encode, as JSON.
    #[must_use]
    pub fn capabilities(&self) -> String {
        capabilities_json(&self.config, &*self.platform).to_string()
    }

    /// Sets the fonts text may use, in fallback order, and returns each one's family names.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] naming a font that does not parse or passes a limit.
    pub fn set_fonts(&self, fonts: Vec<FontFile>) -> Result<Vec<Vec<String>>, Alpha2Error> {
        let mut families = Vec::with_capacity(fonts.len());
        let mut kept = Vec::with_capacity(fonts.len());
        for (index, font) in fonts.into_iter().enumerate() {
            let names = alpha2_text::font_family_names(&font.bytes, font.face_index);
            if names.is_empty() {
                return Err(Alpha2Error::invalid(format!(
                    "font {index} (face {}) has no readable family name",
                    font.face_index
                )));
            }
            let face = CheckedFont::new(TextFont {
                family: names[0].clone(),
                bytes: Arc::from(font.bytes),
                face_index: font.face_index,
            })
            .map_err(|error| Alpha2Error::invalid(format!("font {index}: {error}")))?;
            kept.push(LoadedFont {
                face,
                families: names.clone(),
            });
            families.push(names);
        }
        *self
            .fonts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kept;
        Ok(families)
    }

    /// Renders frames to 8-bit sRGB RGBA PNG files, as an export draws them before encoding,
    /// and returns the stills result JSON. Draws on the renderer the session keeps between calls,
    /// after any other call or extraction that holds it. Runs on the calling thread, and blocks
    /// there while the session is paused: call it off the main one.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for an invalid project or request, else what rendering or
    /// writing a still met.
    pub fn stills(&self, request: StillsRequest) -> Result<String, Alpha2Error> {
        let problems = project_problems(&request.project_json);
        if !problems.is_empty() {
            return Err(Alpha2Error::InvalidInput { problems });
        }
        alpha2_host_protocol::still_entries::check_still_entries(request.stills.iter().map(
            |still| {
                (
                    still.time_ticks,
                    Some(std::path::Path::new(&still.output_path)),
                )
            },
        ))
        .map_err(Alpha2Error::invalid)?;
        check_still_size(request.size)?;
        request
            .inputs()
            .refuse_outputs(request.stills.iter().map(|still| &still.output_path))?;
        crate::stills::render(
            &request,
            &self.paused,
            (&self.kept, &self.config, &self.fonts()),
            self.video_backends(),
            self.decode_preference(),
            &self.frame_budget(DEFAULT_VIDEO_FRAME_BYTES),
        )
        .map(|result| result.to_string())
    }

    /// Starts rendering and encoding the request on a library thread.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for an invalid project or request; everything later is the
    /// handle's [`ExportHandle::outcome`] result.
    pub fn export(
        &self,
        request: ExportRequest,
        progress: Arc<dyn ExportProgress>,
    ) -> Result<Arc<ExportHandle>, Alpha2Error> {
        let problems = project_problems(&request.project_json);
        if !problems.is_empty() {
            return Err(Alpha2Error::InvalidInput { problems });
        }
        if request.output_path.is_empty() {
            return Err(Alpha2Error::invalid("the output path is empty"));
        }
        crate::effects::EffectSet::parse(request.effects_json.as_deref())?;
        let handle = Arc::new(ExportHandle {
            job: Job::new("export"),
            held: Arc::new(AtomicBool::new(false)),
            gate: Arc::clone(&self.paused),
        });
        let progress = Arc::new(Progress::new(progress));
        let job = ExportJob {
            request,
            config: self.config.clone(),
            fonts: self.fonts(),
            cancel: handle.job.cancel_token().clone(),
            paused: Arc::clone(&self.paused),
            held: Arc::clone(&handle.held),
            budget: self.frame_budget(DEFAULT_VIDEO_FRAME_BYTES),
            progress: Arc::clone(&progress),
        };
        let platform = Arc::clone(&self.platform);
        handle.job.spawn("alpha2-export", move || {
            let outcome = platform.export(job);
            progress.failure().map_or(outcome, Err)
        })?;
        Ok(handle)
    }

    /// Holds exports, stills, extractions and previews before their next GPU work until
    /// [`Self::resume`], and lets go of the renderer stills and frames keep between calls. Call it
    /// when the app leaves the foreground, where iOS runs no GPU work.
    pub fn pause(&self) {
        self.paused.set(true);
        self.kept.discard();
    }

    /// Lets paused work continue; call when the app returns to the foreground.
    pub fn resume(&self) {
        self.paused.set(false);
    }

    /// Halves the decoded frames and finished pictures running work keeps, evicting at its next
    /// frame, and lets go of the renderer stills and frames keep between calls; call on a system
    /// memory warning (`didReceiveMemoryWarning` on iOS, `onTrimMemory` on Android). Work started
    /// later sizes itself from the memory free then.
    pub fn memory_warning(&self) {
        self.kept.discard();
        let mut budgets = self
            .budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budgets.retain(FrameBudget::is_shared);
        for budget in budgets.iter() {
            budget.halve();
        }
    }
}

/// A running export.
#[derive(uniffi::Object)]
pub struct ExportHandle {
    job: Arc<Job<ExportOutcome>>,
    held: Arc<AtomicBool>,
    gate: Arc<PauseGate>,
}

#[uniffi::export]
impl ExportHandle {
    /// Stops the export; [`Self::outcome`] then fails with [`Alpha2Error::Aborted`] and no output is
    /// left behind.
    pub fn cancel(&self) {
        self.job.cancel_token().cancel();
        self.gate.wake();
    }

    /// Whether the export is held at a frame boundary by [`Alpha2::pause`].
    #[must_use]
    pub fn is_held(&self) -> bool {
        self.held.load(Ordering::Acquire)
    }

    /// Whether the export has finished, succeeded or not.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.job.is_finished()
    }

    /// The export's outcome once it finishes.
    ///
    /// # Errors
    /// The export's failure; [`Alpha2Error::Aborted`] after [`Self::cancel`];
    /// `PROGRESS_CALLBACK_FAILED` when the progress callback failed; `INTERNAL` when the export
    /// thread panicked; [`Alpha2Error::InvalidInput`] when the outcome was already taken.
    pub async fn outcome(&self) -> Result<ExportOutcome, Alpha2Error> {
        self.job.outcome().await
    }
}

/// Whether the app is in the background; work waits at frame boundaries while set.
#[derive(Default)]
pub(crate) struct PauseGate {
    paused: Mutex<bool>,
    changed: Condvar,
}

impl PauseGate {
    fn set(&self, paused: bool) {
        *self
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = paused;
        self.changed.notify_all();
    }

    /// Whether work is held now.
    pub(crate) fn is_paused(&self) -> bool {
        *self
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Wakes the waits so they see a token cancelled before this call.
    pub(crate) fn wake(&self) {
        // Taking the lock orders the cancel before a waiter's check or its wait.
        drop(
            self.paused
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        self.changed.notify_all();
    }

    /// Blocks while paused, returning early on cancellation; `held` is set while it blocks.
    /// Whoever cancels `cancel` calls [`Self::wake`].
    pub(crate) fn wait_while_paused(&self, cancel: &CancelToken, held: &AtomicBool) {
        let mut paused = self
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.store(*paused && !cancel.is_cancelled(), Ordering::Release);
        while *paused && !cancel.is_cancelled() {
            paused = self
                .changed
                .wait(paused)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        held.store(false, Ordering::Release);
    }

    /// [`Self::wait_while_paused`] for work nobody watches the hold of.
    pub(crate) fn wait(&self, cancel: &CancelToken) {
        self.wait_while_paused(cancel, &AtomicBool::new(false));
    }
}

/// The decode preference `mode` asks for.
pub(crate) const fn decode_preference(
    mode: VideoDecodeMode,
) -> alpha2_host_media::video_stream::DecodePreference {
    use alpha2_host_media::video_stream::DecodePreference;
    match mode {
        VideoDecodeMode::Auto => DecodePreference::Auto,
        VideoDecodeMode::Hardware => DecodePreference::Hardware,
        VideoDecodeMode::Software => DecodePreference::Software,
    }
}

pub(crate) fn check_still_size(size: Option<StillSize>) -> Result<(), Alpha2Error> {
    let fits = |pixels: u32| (1..=alpha2_model::MAX_CANVAS_DIMENSION).contains(&pixels);
    if size.is_some_and(|size| !fits(size.width) || !fits(size.height)) {
        return Err(Alpha2Error::invalid(format!(
            "a still's size is 1 to {} pixels each way",
            alpha2_model::MAX_CANVAS_DIMENSION
        )));
    }
    Ok(())
}

/// Why `project_json` does not load as a project; empty when it does.
pub(crate) fn project_problems(project_json: &str) -> Vec<String> {
    if alpha2_model::Project::from_json(project_json).is_ok() {
        return Vec::new();
    }
    alpha2_model::diagnose_project(project_json, &alpha2_model::DiagnoseOptions::default())
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == alpha2_diagnose::Severity::Error)
        .map(|diagnostic| format!("{}: {}", diagnostic.path, diagnostic.message))
        .collect()
}

fn capabilities_json(config: &EngineConfig, platform: &dyn Platform) -> Value {
    let gpu = match config.renderer {
        RendererMode::Cpu => Value::Null,
        RendererMode::Auto | RendererMode::Gpu => {
            match pollster::block_on(alpha2_gpu::GpuContext::request_product()) {
                Ok(gpu) => {
                    let capabilities = gpu.capabilities();
                    json!({
                        "adapter": capabilities.adapter_name,
                        "backend": capabilities.backend,
                        "driver": capabilities.driver,
                        "softwareRasterizer": capabilities.software_rasterizer,
                    })
                }
                Err(error) => json!({ "unavailable": error.to_string() }),
            }
        }
    };
    let renderer = match (config.renderer, gpu.get("adapter").is_some()) {
        (RendererMode::Cpu, _) | (RendererMode::Auto, false) => "cpu",
        _ => "gpu",
    };
    let extensions = alpha2_extensions::Registry::with_defaults().names();
    let mut features = serde_json::Map::new();
    for format in ["svg", "animated-image", "lottie", "exr", "pdf"] {
        features.insert(
            format!("extensions.{format}"),
            json!({ "available": extensions.contains(&format) }),
        );
    }
    features.insert(
        "extensions.image-sequence".into(),
        json!({ "available": alpha2_extensions::Registry::reads_image_sequences() }),
    );
    features.insert(
        "extensions.latex".into(),
        json!({ "available": alpha2_extensions::Registry::reads_latex() }),
    );
    json!({
        "hostVersion": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "osVersion": alpha2_os::os_version(),
        "arch": std::env::consts::ARCH,
        "renderer": renderer,
        "gpu": gpu,
        "features": features,
        "media": platform.media_capabilities(),
    })
}

#[cfg(test)]
mod tests {
    mod missing_inputs;
    mod notes;
    mod own_inputs;

    use std::path::PathBuf;

    use alpha2_host_media::audio_stream::{PcmOnly, WithPcm};

    use super::*;

    struct Quiet;

    impl ExportProgress for Quiet {
        fn on_progress(&self, _event: ExportProgressEvent) -> Result<(), ProgressFailure> {
            Ok(())
        }
    }

    /// A file of the repository's `tests/`, or of `ALPHA2_TESTS_DIR` where a device runs the
    /// tests from a copy.
    fn tests_file(name: &str) -> std::path::PathBuf {
        std::env::var_os("ALPHA2_TESTS_DIR")
            .map_or_else(
                || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests"),
                std::path::PathBuf::from,
            )
            .join(name)
    }

    fn project() -> String {
        std::fs::read_to_string(tests_file("cases/host-parity-layout-project.json"))
            .expect("project")
    }

    fn cpu() -> Arc<Alpha2> {
        Alpha2::new(EngineConfig {
            renderer: RendererMode::Cpu,
            video_decode: VideoDecodeMode::Auto,
            video_frames: VideoFrameMode::Auto,
        })
    }

    #[test]
    fn a_cancel_ends_a_held_export_while_the_engine_stays_paused() {
        use std::time::{Duration, Instant};

        let engine = cpu();
        engine.pause();
        let output =
            std::env::temp_dir().join(format!("alpha2-held-cancel-{}.mp4", std::process::id()));
        let request = ExportRequest {
            project_json: project(),
            output_path: output.to_string_lossy().into_owned(),
            ..ExportRequest::default()
        };
        let handle = engine.export(request, Arc::new(Quiet)).expect("started");
        let deadline = Duration::from_secs(10);
        let until = Instant::now() + deadline;
        while !handle.is_held() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(handle.is_held());
        handle.cancel();
        let (done, outcome) = std::sync::mpsc::channel();
        let waiting = Arc::clone(&handle);
        std::thread::spawn(move || {
            let _ = done.send(pollster::block_on(waiting.outcome()));
        });
        let outcome = outcome
            .recv_timeout(deadline)
            .expect("the held export ended while the engine is still paused");
        assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
        assert!(!output.exists());
    }

    #[test]
    fn a_project_that_does_not_load_is_refused_with_its_problems() {
        assert_eq!(project_problems(&project()), Vec::<String>::new());
        let request = ExportRequest {
            project_json: "{}".into(),
            output_path: "out.mp4".into(),
            ..ExportRequest::default()
        };
        let refused = cpu().export(request, Arc::new(Quiet)).err();
        assert!(
            matches!(&refused, Some(Alpha2Error::InvalidInput { problems }) if !problems.is_empty()),
            "{refused:?}"
        );
    }

    #[test]
    fn fonts_answer_with_their_families_and_unreadable_ones_are_refused() {
        let bytes = std::fs::read(tests_file("fonts/Alpha2Fixture.ttf")).expect("font");
        let engine = cpu();
        let families = engine
            .set_fonts(vec![FontFile {
                bytes,
                face_index: 0,
            }])
            .expect("fonts");
        assert_ne!(families[0], Vec::<String>::new());
        let refused = engine.set_fonts(vec![FontFile {
            bytes: vec![1, 2, 3],
            face_index: 0,
        }]);
        assert_eq!(
            refused.map_err(|error| error.code().to_owned()),
            Err("INVALID_INPUT".into())
        );
    }

    #[test]
    fn a_cancelled_export_is_aborted_and_its_outcome_is_taken_once() {
        let engine = cpu();
        engine.pause();
        let request = ExportRequest {
            project_json: project(),
            output_path: std::env::temp_dir()
                .join("alpha2-mobile-cancelled.mp4")
                .to_string_lossy()
                .into_owned(),
            ..ExportRequest::default()
        };
        let handle = engine.export(request, Arc::new(Quiet)).expect("started");
        handle.cancel();
        let outcome = pollster::block_on(handle.outcome());
        assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
        assert!(handle.is_finished());
        let again = pollster::block_on(handle.outcome());
        assert_eq!(
            again.map_err(|error| error.code().to_owned()),
            Err("INVALID_INPUT".into())
        );
        engine.resume();
    }

    #[test]
    fn stills_are_png_files_of_the_frames_asked_for() {
        let directory =
            std::env::temp_dir().join(format!("alpha2-mobile-stills-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("directory");
        let output = |name: &str| directory.join(name).to_string_lossy().into_owned();
        let request = StillsRequest {
            project_json: project(),
            assets: HashMap::from([(
                "still".to_owned(),
                tests_file("corpus/parity-image.png")
                    .to_string_lossy()
                    .into_owned(),
            )]),
            stills: vec![
                StillEntry {
                    time_ticks: 60_000,
                    output_path: output("late.png"),
                },
                StillEntry {
                    time_ticks: 0,
                    output_path: output("first.png"),
                },
            ],
            overwrite: true,
            ..StillsRequest::default()
        };
        let engine = cpu();
        engine
            .set_fonts(vec![FontFile {
                bytes: std::fs::read(tests_file("fonts/Alpha2Fixture.ttf")).expect("font"),
                face_index: 0,
            }])
            .expect("fonts");
        let result: Value =
            serde_json::from_str(&engine.stills(request).expect("stills")).expect("JSON");
        let stills = result["stills"].as_array().expect("stills");
        assert_eq!(stills[0]["frameTime"], 60_000);
        assert_eq!(stills[1]["frameTime"], 0);
        for name in ["late.png", "first.png"] {
            let decoded = alpha2_host_media::stills::decode_still(
                &std::fs::read(directory.join(name)).expect("png"),
            )
            .expect("decodes");
            assert_eq!(
                (decoded.info.width, decoded.info.height),
                (192, 108),
                "{name}"
            );
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_memory_warning_halves_the_budgets_of_running_work_only() {
        let engine = cpu();
        let running = engine.frame_budget(1 << 30);
        let before = running.bytes();
        drop(engine.frame_budget(1 << 30));
        engine.memory_warning();
        assert_eq!(
            running.bytes(),
            (before / 2).max(alpha2_host_pipeline::export::MIN_FRAME_BYTES)
        );
        let held = engine
            .budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert_eq!(held, 1, "ended work's budget is let go");
    }

    /// A backend whose export panics.
    struct Panics;

    impl Platform for Panics {
        fn media_capabilities(&self) -> Value {
            Value::Null
        }

        fn open_check(&self, _path: &std::path::Path) -> Result<Option<String>, String> {
            Ok(None)
        }

        fn export(&self, _job: ExportJob) -> Result<ExportOutcome, Alpha2Error> {
            panic!("the backend broke");
        }
    }

    #[test]
    fn a_panicking_export_settles_its_outcome_as_internal() {
        let engine = Alpha2::with_platform(EngineConfig::default(), Arc::new(Panics));
        let request = ExportRequest {
            project_json: project(),
            output_path: "unused.mp4".into(),
            ..ExportRequest::default()
        };
        let handle = engine.export(request, Arc::new(Quiet)).expect("started");
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(pollster::block_on(handle.outcome()));
        });
        let outcome = wait
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the outcome settles");
        match outcome {
            Err(Alpha2Error::Failed { code, reason, .. }) => {
                assert_eq!(code, "INTERNAL");
                assert!(reason.contains("the backend broke"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// Encodes each frame into a one-byte packet at once and decodes nothing.
    mod fake_media {
        use alpha2_container::TrackInfo;
        use alpha2_host_media::encode::{
            AudioEncodeBackend, AudioEncodeConfig, AudioEncoders, EncodePoll, EncodedPacket,
            PlaneBuffer, VideoEncodeBackend, VideoEncodeConfig, VideoEncoders,
        };
        use alpha2_host_media::rate_control::AppliedRateControl;
        use alpha2_host_media::video_stream::{
            BackendError, BackendKind, Submit, VideoBackends, VideoDecodeBackend,
        };
        use alpha2_media::EncodeError;
        use bytes::Bytes;

        pub struct Media;

        impl VideoBackends for Media {
            fn open(
                &self,
                _track: &TrackInfo,
                _kind: BackendKind,
            ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
                Err(BackendError::Unsupported("no decoders".into()))
            }
        }

        impl alpha2_host_media::audio_stream::AudioBackends for Media {
            fn open(
                &self,
                _track: &TrackInfo,
            ) -> Result<Box<dyn alpha2_host_media::audio_stream::AudioDecodeBackend>, BackendError>
            {
                Err(BackendError::Unsupported("no decoders".into()))
            }
        }

        impl AudioEncoders for Media {
            fn open(
                &self,
                _config: &AudioEncodeConfig,
            ) -> Result<Box<dyn AudioEncodeBackend>, EncodeError> {
                Err(EncodeError::Adapter("no audio encoder".into()))
            }
        }

        impl VideoEncoders for Media {
            fn open(
                &self,
                _config: &VideoEncodeConfig,
            ) -> Result<Box<dyn VideoEncodeBackend>, EncodeError> {
                Ok(Box::new(Video::default()))
            }
        }

        #[derive(Default)]
        struct Video {
            queued: std::collections::VecDeque<i64>,
            ended: bool,
            given: bool,
        }

        impl VideoEncodeBackend for Video {
            fn name(&self) -> &'static str {
                "fake"
            }

            fn hardware(&self) -> bool {
                false
            }

            fn timescale(&self) -> u32 {
                90_000
            }

            fn submit(
                &mut self,
                pts: i64,
                _planes: &[PlaneBuffer],
                _keyframe: bool,
            ) -> Result<Submit, EncodeError> {
                self.queued.push_back(pts);
                Ok(Submit::Accepted)
            }

            fn receive(&mut self, _wait: bool) -> Result<EncodePoll, EncodeError> {
                Ok(match self.queued.pop_front() {
                    Some(pts) => {
                        self.given = true;
                        EncodePoll::Packet(EncodedPacket {
                            pts,
                            dts: pts,
                            keyframe: true,
                            data: Bytes::from_static(&[1]),
                        })
                    }
                    None if self.ended => EncodePoll::Drained,
                    None => EncodePoll::Pending,
                })
            }

            fn finish_input(&mut self) -> Result<(), EncodeError> {
                self.ended = true;
                Ok(())
            }

            fn codec_private(&self) -> Option<Bytes> {
                self.given.then(|| Bytes::from_static(&[1, 0, 0, 0]))
            }

            fn applied_rate_control(&self) -> AppliedRateControl {
                AppliedRateControl::Bitrate
            }
        }
    }

    #[test]
    fn capabilities_list_wav_always_and_webm_only_with_its_codecs() {
        use crate::platform::Platform;
        use alpha2_media::{AudioCodec, VideoCodec};

        type Codecs = (fn() -> Vec<VideoCodec>, fn() -> Vec<AudioCodec>);

        let media = Arc::new(fake_media::Media);
        let platform = |video_codecs: fn() -> Vec<VideoCodec>,
                        audio_codecs: fn() -> Vec<AudioCodec>| {
            crate::platform::MediaPlatform {
                name: "test",
                media: crate::export::MediaBackends {
                    video_decoders: media.clone(),
                    audio_decoders: media.clone(),
                    video_encoders: media.clone(),
                    audio_encoders: media.clone(),
                },
                video_codecs,
                audio_codecs,
            }
            .media_capabilities()["containers"]
                .clone()
        };
        let cases: [(Codecs, bool); 5] = [
            ((Vec::new, Vec::new), false),
            ((|| vec![VideoCodec::H264], || vec![AudioCodec::Aac]), false),
            ((|| vec![VideoCodec::Vp9], || vec![AudioCodec::Aac]), false),
            (
                (|| vec![VideoCodec::H264], || vec![AudioCodec::Opus]),
                false,
            ),
            ((|| vec![VideoCodec::Av1], || vec![AudioCodec::Opus]), true),
        ];
        for ((video, audio), webm) in cases {
            let mut expected = vec!["mp4", "mov", "mkv", "wav"];
            if webm {
                expected.push("webm");
            }
            assert_eq!(platform(video, audio), serde_json::json!(expected));
        }
    }

    fn fake_media() -> Arc<Alpha2> {
        let media = Arc::new(fake_media::Media);
        let platform = crate::platform::MediaPlatform {
            name: "test",
            media: crate::export::MediaBackends {
                video_decoders: media.clone(),
                audio_decoders: Arc::new(WithPcm(PcmOnly)),
                video_encoders: media.clone(),
                audio_encoders: media,
            },
            video_codecs: Vec::new,
            audio_codecs: Vec::new,
        };
        let engine = Alpha2::with_platform(
            EngineConfig {
                renderer: RendererMode::Cpu,
                ..EngineConfig::default()
            },
            Arc::new(platform),
        );
        engine
            .set_fonts(vec![FontFile {
                bytes: std::fs::read(tests_file("fonts/Alpha2Fixture.ttf")).expect("font"),
                face_index: 0,
            }])
            .expect("fonts");
        engine
    }

    #[test]
    fn a_clip_and_a_waveform_play_the_default_track() {
        for (name, rate, hertz) in [
            ("audio-default-second.mov", 12_000, 880),
            ("audio-two-defaults.mov", 8_000, 440),
        ] {
            let path = tests_file(&format!("corpus/{name}"))
                .to_string_lossy()
                .into_owned();
            let engine = fake_media();
            let waveform = crate::WaveformRequest {
                path: path.clone(),
                stream: None,
                base_bucket: 480,
                levels: 1,
            };
            let handle = engine.waveform(waveform).expect("started");
            let summary = pollster::block_on(handle.outcome()).expect(name);
            assert_eq!(summary.sample_rate, rate, "{name}");

            let output = std::env::temp_dir().join(format!(
                "alpha2-mobile-{}-default-track.wav",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&output);
            let second = serde_json::json!({ "start": 0, "end": 120_000 });
            let request = ExportRequest {
                project_json: serde_json::json!({
                    "schema_version": 1,
                    "id": "p",
                    "name": "p",
                    "settings": {
                        "width": 64,
                        "height": 36,
                        "frame_rate": { "num": 30, "den": 1 },
                        "sample_rate": 48000,
                    },
                    "sources": [{ "id": "film", "kind": "audio", "locator": name }],
                    "timeline": { "tracks": [{
                        "id": "t",
                        "name": "T",
                        "kind": "audio",
                        "clips": [{
                            "id": "c",
                            "source_id": "film",
                            "timeline_range": second,
                            "source_range": second,
                        }],
                    }] },
                })
                .to_string(),
                assets: HashMap::from([("film".to_owned(), path)]),
                output_path: output.to_string_lossy().into_owned(),
                include_video: Some(false),
                audio_codec: Some("pcm-s16".into()),
                ..ExportRequest::default()
            };
            let handle = engine.export(request, Arc::new(Quiet)).expect("started");
            pollster::block_on(handle.outcome()).expect(name);
            let wav = std::fs::read(&output).expect("wav");
            let _ = std::fs::remove_file(&output);
            let (frames, _) = wav[44..].as_chunks::<4>();
            let left = frames
                .iter()
                .map(|frame| i16::from_le_bytes([frame[0], frame[1]]))
                .filter(|sample| *sample != 0)
                .collect::<Vec<_>>();
            let changes = left
                .windows(2)
                .filter(|pair| (pair[0] > 0) != (pair[1] > 0))
                .count();
            assert!(changes.abs_diff(2 * hertz) < 10, "{name}: {changes}");
        }
    }

    /// Fails the report of frame `at`, counting from 1.
    struct FailsAt(u64);

    impl ExportProgress for FailsAt {
        fn on_progress(&self, event: ExportProgressEvent) -> Result<(), ProgressFailure> {
            if event.frames_done == self.0.min(event.frames_total) {
                return Err(ProgressFailure::Failed {
                    reason: "the app broke".into(),
                });
            }
            Ok(())
        }
    }

    fn export_with(
        progress: Arc<dyn ExportProgress>,
        name: &str,
    ) -> (PathBuf, Result<ExportOutcome, Alpha2Error>) {
        let output =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-{name}.mkv", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let request = ExportRequest {
            project_json: project(),
            assets: HashMap::from([(
                "still".to_owned(),
                tests_file("corpus/parity-image.png")
                    .to_string_lossy()
                    .into_owned(),
            )]),
            output_path: output.to_string_lossy().into_owned(),
            video_codec: Some("vp9".into()),
            ..ExportRequest::default()
        };
        let handle = fake_media().export(request, progress).expect("started");
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(pollster::block_on(handle.outcome()));
        });
        let outcome = wait
            .recv_timeout(std::time::Duration::from_secs(120))
            .expect("the outcome settles");
        (output, outcome)
    }

    #[test]
    fn an_export_with_a_quiet_callback_publishes_its_file() {
        let (output, outcome) = export_with(Arc::new(Quiet), "quiet");
        outcome.expect("exported");
        assert!(output.exists());
        let _ = std::fs::remove_file(output);
    }

    #[test]
    fn a_failing_progress_callback_fails_the_export_and_publishes_nothing() {
        for (at, name) in [(1, "first"), (u64::MAX, "last")] {
            let (output, outcome) = export_with(Arc::new(FailsAt(at)), name);
            match outcome {
                Err(Alpha2Error::Failed { code, reason, .. }) => {
                    assert_eq!(code, "PROGRESS_CALLBACK_FAILED", "{name}");
                    assert!(reason.contains("progress callback"), "{reason}");
                    assert!(reason.contains("the app broke"), "{reason}");
                }
                other => panic!("{name}: {other:?}"),
            }
            assert!(!output.exists(), "{name}: no file is published");
        }
    }

    #[test]
    fn capabilities_name_the_renderer_and_extensions() {
        let report: Value = serde_json::from_str(&cpu().capabilities()).expect("JSON");
        assert_eq!(report["renderer"], "cpu");
        assert_eq!(report["features"]["extensions.latex"]["available"], true);
        assert!(report["media"].is_object());
    }

    #[test]
    fn export_request_defaults_include_audio_to_true() {
        assert!(ExportRequest::default().include_audio);
    }

    #[test]
    fn stills_resolves_media_and_effect_assets_separately_even_with_matching_ids() {
        let output = std::env::temp_dir().join(format!(
            "alpha2-mobile-collision-{}.png",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);
        let project = json!({
            "schema_version": 1,
            "id": "same-id",
            "name": "Same ID",
            "settings": {
                "width": 16,
                "height": 16,
                "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48000,
            },
            "sources": [{
                "id": "shared",
                "kind": "image",
                "locator": "asset://shared",
            }],
            "effect_resources": [{
                "id": "shared",
                "kind": "lut3d",
                "locator": "asset://shared",
            }],
            "compositions": [{
                "id": "look",
                "nodes": [
                    { "id": "clip", "op": { "type": "clip" } },
                    {
                        "id": "grade",
                        "op": {
                            "type": "effect",
                            "input": "clip",
                            "effect": {
                                "id": "alpha2.effect.lut-3d",
                                "version": 1,
                                "resources": { "lut": "shared" },
                            },
                        },
                    },
                ],
                "output": "grade",
            }],
            "timeline": {
                "tracks": [{
                    "id": "video",
                    "name": "Video",
                    "kind": "video",
                    "clips": [{
                        "id": "clip",
                        "source_id": "shared",
                        "composition": { "id": "look" },
                        "timeline_range": { "start": 0, "end": 4000 },
                        "source_range": { "start": 0, "end": 4000 },
                    }],
                }],
            },
        })
        .to_string();
        let request = StillsRequest {
            project_json: project,
            assets: HashMap::from([(
                "shared".to_owned(),
                tests_file("corpus/parity-image.png")
                    .to_string_lossy()
                    .into_owned(),
            )]),
            effect_assets: HashMap::from([(
                "shared".to_owned(),
                tests_file("corpus/parity-grade.cube")
                    .to_string_lossy()
                    .into_owned(),
            )]),
            stills: vec![StillEntry {
                time_ticks: 0,
                output_path: output.to_string_lossy().into_owned(),
            }],
            overwrite: true,
            ..StillsRequest::default()
        };
        cpu()
            .stills(request)
            .expect("renders without key collision");
        assert!(output.exists());
        let _ = std::fs::remove_file(&output);
    }

    mod tapped {
        use std::collections::VecDeque;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::{Arc, OnceLock};
        use std::time::Duration;

        use alpha2_container::{Packet, TrackInfo};
        use alpha2_host_media::audio_stream::{AudioBackends, AudioDecodeBackend, AudioPoll};
        use alpha2_host_media::video_stream::{
            BackendError, BackendFrame, BackendImage, BackendKind, Poll, Submit, VideoBackends,
            VideoDecodeBackend,
        };
        use alpha2_media::{Plane, YuvFormat};

        #[derive(Default)]
        pub struct Tap {
            pub cancel: OnceLock<Box<dyn Fn() + Send + Sync>>,
            pub while_decoding: Option<u64>,
            pub fails_after_the_cancel: bool,
            pub first_packet: OnceLock<()>,
            pub submit_takes: Duration,
            pub receive_takes: Duration,
            pub decoded: AtomicU64,
        }

        impl Tap {
            fn arrives(&self) -> bool {
                let decoded = self.decoded.fetch_add(1, Ordering::SeqCst) + 1;
                std::thread::sleep(self.receive_takes);
                let now = self.while_decoding == Some(decoded);
                if now {
                    (self.cancel.wait())();
                }
                now
            }
        }

        pub struct Decoders(pub Arc<Tap>);

        impl VideoBackends for Decoders {
            fn open(
                &self,
                track: &TrackInfo,
                kind: BackendKind,
            ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
                let video = track.video.as_ref().expect("a video track");
                Ok(Box::new(Session {
                    tap: Arc::clone(&self.0),
                    kind,
                    size: (video.width, video.height),
                    queued: VecDeque::new(),
                    ended: false,
                }))
            }
        }

        impl AudioBackends for Decoders {
            fn open(
                &self,
                _track: &TrackInfo,
            ) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
                Ok(Box::new(Samples(Arc::clone(&self.0))))
            }
        }

        struct Samples(Arc<Tap>);

        impl AudioDecodeBackend for Samples {
            fn submit(&mut self, _packet: &Packet) -> Result<Submit, BackendError> {
                Ok(Submit::Accepted)
            }

            fn receive(&mut self, _wait: bool) -> Result<AudioPoll, BackendError> {
                self.0.arrives();
                Ok(AudioPoll::Pending)
            }

            fn finish_input(&mut self) -> Result<(), BackendError> {
                Ok(())
            }

            fn flush(&mut self) -> Result<(), BackendError> {
                Ok(())
            }
        }

        struct Session {
            tap: Arc<Tap>,
            kind: BackendKind,
            size: (u32, u32),
            queued: VecDeque<i64>,
            ended: bool,
        }

        fn plane(value: u8, width: u32, height: u32) -> Plane {
            Plane {
                bytes: bytes::Bytes::from(vec![value; (width * height) as usize]),
                stride: width,
                width,
                height,
            }
        }

        impl VideoDecodeBackend for Session {
            fn kind(&self) -> BackendKind {
                self.kind
            }

            fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
                self.tap.first_packet.get_or_init(|| ());
                std::thread::sleep(self.tap.submit_takes);
                self.queued.push_back(packet.pts);
                Ok(Submit::Accepted)
            }

            fn receive(&mut self, _wait: bool) -> Result<Poll, BackendError> {
                let Some(pts) = self.queued.front().copied() else {
                    return Ok(if self.ended {
                        Poll::Drained
                    } else {
                        Poll::Pending
                    });
                };
                if self.tap.arrives() {
                    if self.tap.fails_after_the_cancel {
                        return Err(BackendError::Failed("a broken picture".into()));
                    }
                    return Ok(Poll::Pending);
                }
                self.queued.pop_front();
                let (width, height) = self.size;
                let (half_width, half_height) = (width.div_ceil(2), height.div_ceil(2));
                Ok(Poll::Frame(BackendFrame {
                    pts,
                    image: BackendImage::Cpu {
                        format: YuvFormat::I420,
                        planes: vec![
                            plane(64, width, height),
                            plane(128, half_width, half_height),
                            plane(128, half_width, half_height),
                        ],
                    },
                    coded: self.size,
                    visible: None,
                    sample_aspect_ratio: None,
                    color: None,
                    chroma_location: None,
                }))
            }

            fn finish_input(&mut self) -> Result<(), BackendError> {
                self.ended = true;
                Ok(())
            }

            fn flush(&mut self) -> Result<(), BackendError> {
                self.queued.clear();
                self.ended = false;
                Ok(())
            }
        }
    }

    fn tapped_engine(tap: &Arc<tapped::Tap>) -> Arc<Alpha2> {
        tapped_engine_with(tap, VideoDecodeMode::Auto)
    }

    fn tapped_engine_with(tap: &Arc<tapped::Tap>, video_decode: VideoDecodeMode) -> Arc<Alpha2> {
        let platform = crate::platform::MediaPlatform {
            name: "test",
            media: crate::export::MediaBackends {
                video_decoders: Arc::new(tapped::Decoders(Arc::clone(tap))),
                audio_decoders: Arc::new(tapped::Decoders(Arc::clone(tap))),
                video_encoders: Arc::new(fake_media::Media),
                audio_encoders: Arc::new(fake_media::Media),
            },
            video_codecs: Vec::new,
            audio_codecs: Vec::new,
        };
        Alpha2::with_platform(
            EngineConfig {
                renderer: RendererMode::Cpu,
                video_decode,
                ..EngineConfig::default()
            },
            Arc::new(platform),
        )
    }

    fn corpus_path(name: &str) -> String {
        tests_file("corpus")
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    fn tapped_request(name: &str) -> (PathBuf, ExportRequest) {
        let output =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-{name}.mkv", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let request = ExportRequest {
            project_json: std::fs::read_to_string(tests_file(
                "cases/host-video-export-project.json",
            ))
            .expect("project"),
            assets: HashMap::from([("video-source".to_owned(), corpus_path("h264-long-gop.mp4"))]),
            output_path: output.to_string_lossy().into_owned(),
            video_codec: Some("vp9".into()),
            include_audio: false,
            ..ExportRequest::default()
        };
        (output, request)
    }

    fn settled<T: Send + 'static>(
        outcome: impl Future<Output = Result<T, Alpha2Error>> + Send + 'static,
    ) -> Result<T, Alpha2Error> {
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(pollster::block_on(outcome));
        });
        wait.recv_timeout(std::time::Duration::from_secs(60))
            .expect("the outcome settles")
    }

    fn export_tapped(tap: &Arc<tapped::Tap>, name: &str) -> Result<ExportOutcome, Alpha2Error> {
        let (output, request) = tapped_request(name);
        let handle = tapped_engine(tap)
            .export(request, Arc::new(Quiet))
            .expect("started");
        let cancelled = Arc::clone(&handle);
        let _ = tap.cancel.set(Box::new(move || cancelled.cancel()));
        let outcome = settled(async move { handle.outcome().await });
        assert_eq!(output.exists(), outcome.is_ok(), "{outcome:?}");
        let _ = std::fs::remove_file(output);
        outcome
    }

    #[test]
    fn a_cancel_while_a_frame_decodes_aborts_the_export() {
        let whole = Arc::new(tapped::Tap::default());
        export_tapped(&whole, "tap-none").expect("an export nobody cancels finishes");
        let decoded = whole.decoded.load(Ordering::SeqCst);
        assert_eq!(decoded, 30, "every picture of the source decodes");
        let outcomes = [1, 2, 15, 30]
            .map(|picture| {
                let tap = Arc::new(tapped::Tap {
                    while_decoding: Some(picture),
                    ..tapped::Tap::default()
                });
                (picture, export_tapped(&tap, "tap-decoding"))
            })
            .into_iter()
            .filter(|(_, outcome)| !matches!(outcome, Err(Alpha2Error::Aborted)))
            .collect::<Vec<_>>();
        assert!(outcomes.is_empty(), "{outcomes:#?}");
    }

    #[test]
    fn a_source_failure_just_before_a_cancel_keeps_its_own_code() {
        let tap = Arc::new(tapped::Tap {
            while_decoding: Some(2),
            fails_after_the_cancel: true,
            ..tapped::Tap::default()
        });
        let (output, request) = tapped_request("tap-failed");
        let handle = tapped_engine_with(&tap, VideoDecodeMode::Hardware)
            .export(request, Arc::new(Quiet))
            .expect("started");
        let cancelled = Arc::clone(&handle);
        let _ = tap.cancel.set(Box::new(move || cancelled.cancel()));
        let outcome = settled(async move { handle.outcome().await });
        assert!(
            matches!(&outcome, Err(Alpha2Error::Failed { code, reason, .. })
                if code == "ALPHA2_ERROR"
                    && reason.starts_with("source video-source: ")
                    && reason.contains("a broken picture")),
            "{outcome:?}"
        );
        assert!(!output.exists());
    }

    #[test]
    fn a_cancel_between_two_frames_aborts_the_export() {
        struct TapsAt(u64, std::sync::OnceLock<Arc<ExportHandle>>);

        impl ExportProgress for TapsAt {
            fn on_progress(&self, event: ExportProgressEvent) -> Result<(), ProgressFailure> {
                if event.frames_done == self.0 {
                    self.1.wait().cancel();
                }
                Ok(())
            }
        }

        let (output, request) = tapped_request("tap-between");
        let progress = Arc::new(TapsAt(10, std::sync::OnceLock::new()));
        let handle = tapped_engine(&Arc::default())
            .export(request, Arc::clone(&progress) as Arc<dyn ExportProgress>)
            .expect("started");
        let _ = progress.1.set(Arc::clone(&handle));
        let outcome = settled(async move { handle.outcome().await });
        assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
        assert!(!output.exists());
    }

    #[test]
    fn a_cancel_while_a_frame_decodes_aborts_the_frames_run() {
        struct Unheard;

        impl crate::FramesListener for Unheard {
            fn on_frame(&self, _frame: crate::FrameResult) -> Result<(), crate::ListenerFailure> {
                Ok(())
            }

            fn on_failed(
                &self,
                index: u32,
                code: String,
                reason: String,
            ) -> Result<(), crate::ListenerFailure> {
                panic!("picture {index}: {code}: {reason}");
            }
        }

        for picture in [1, 15] {
            let tap = Arc::new(tapped::Tap {
                while_decoding: Some(picture),
                ..tapped::Tap::default()
            });
            let (_, export) = tapped_request("tap-frames");
            let request = crate::FramesRequest {
                project_json: export.project_json,
                assets: export.assets,
                size: 64,
                entries: (0..30)
                    .map(|frame| crate::FrameEntry {
                        time_ticks: frame * 4_000,
                        path: None,
                    })
                    .collect(),
                ..crate::FramesRequest::default()
            };
            let handle = tapped_engine(&tap)
                .frames(request, Arc::new(Unheard))
                .expect("started");
            let cancelled = Arc::clone(&handle);
            let _ = tap.cancel.set(Box::new(move || cancelled.cancel()));
            let outcome = settled(async move { handle.outcome().await });
            assert!(
                matches!(outcome, Err(Alpha2Error::Aborted)),
                "{picture}: {outcome:?}"
            );
        }
    }

    #[test]
    fn a_cancel_while_the_mix_decodes_aborts_the_export() {
        let tap = Arc::new(tapped::Tap {
            while_decoding: Some(1),
            ..tapped::Tap::default()
        });
        let output =
            std::env::temp_dir().join(format!("alpha2-mobile-{}-tap-mix.wav", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let request = ExportRequest {
            project_json: std::fs::read_to_string(tests_file(
                "cases/host-audio-export-project.json",
            ))
            .expect("project"),
            assets: HashMap::from([
                (
                    "image-source".to_owned(),
                    corpus_path("cross_topology_parity.png"),
                ),
                (
                    "audio-source".to_owned(),
                    corpus_path("audio-only-aac-priming.m4a"),
                ),
            ]),
            output_path: output.to_string_lossy().into_owned(),
            include_video: Some(false),
            ..ExportRequest::default()
        };
        let handle = tapped_engine(&tap)
            .export(request, Arc::new(Quiet))
            .expect("started");
        let cancelled = Arc::clone(&handle);
        let _ = tap.cancel.set(Box::new(move || cancelled.cancel()));
        let outcome = settled(async move { handle.outcome().await });
        assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
        assert!(!output.exists());
    }

    fn answers_to_taps<Hold: Send + 'static>(
        rounds: u32,
        start: impl Fn(u32) -> (Arc<Alpha2>, ExportRequest, Hold),
        tap_after: fn(u32, Hold),
    ) -> Vec<(String, u32)> {
        let mut answers = std::collections::BTreeMap::<String, u32>::new();
        for round in 0..rounds {
            let (engine, request, hold) = start(round);
            let output = PathBuf::from(&request.output_path);
            let handle = engine.export(request, Arc::new(Quiet)).expect("started");
            let cancelled = Arc::clone(&handle);
            let user = std::thread::spawn(move || {
                tap_after(round, hold);
                cancelled.cancel();
            });
            let answer = match settled(async move { handle.outcome().await }) {
                Ok(_) => "finished".to_owned(),
                Err(Alpha2Error::Failed { code, reason, .. }) => format!("{code}: {reason}"),
                Err(error) => error.code().to_owned(),
            };
            user.join().expect("the user");
            assert_eq!(output.exists(), answer == "finished");
            let _ = std::fs::remove_file(output);
            *answers.entry(answer).or_default() += 1;
        }
        answers.into_iter().collect()
    }

    fn answers_to_taps_while_decoding(submit_takes: u64, receive_takes: u64) -> Vec<(String, u32)> {
        answers_to_taps(
            60,
            |_| {
                let tap = Arc::new(tapped::Tap {
                    submit_takes: std::time::Duration::from_millis(submit_takes),
                    receive_takes: std::time::Duration::from_millis(receive_takes),
                    ..tapped::Tap::default()
                });
                (tapped_engine(&tap), tapped_request("tap-race").1, tap)
            },
            |round, tap| {
                tap.first_packet.wait();
                std::thread::sleep(std::time::Duration::from_micros(u64::from(round) * 1_700));
            },
        )
    }

    #[test]
    fn a_cancel_from_another_thread_aborts_the_export_whenever_it_comes() {
        let decoding_in_submit = answers_to_taps_while_decoding(4, 0);
        let decoding_in_receive = answers_to_taps_while_decoding(0, 4);
        let aborted = [("CANCELLED".to_owned(), 60)];
        assert!(
            decoding_in_submit == aborted && decoding_in_receive == aborted,
            "decoding in submit: {decoding_in_submit:#?}, in receive: {decoding_in_receive:#?}"
        );
    }

    fn long_seek_request(name: &str, (width, height): (u32, u32)) -> ExportRequest {
        let second = alpha2_time::TICKS_PER_SECOND;
        ExportRequest {
            project_json: json!({
                "schema_version": 1, "id": "taps", "name": "Taps",
                "settings": {"width": width, "height": height,
                    "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
                "sources": [{"id": "video-source", "locator": "fixture://4k", "kind": "video"}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                    {"id": "clip", "source_id": "video-source",
                        "timeline_range": {"start": 0, "end": 5 * second},
                        "source_range": {"start": 4 * second, "end": 9 * second}}
                ]}]}
            })
            .to_string(),
            assets: HashMap::from([(
                "video-source".to_owned(),
                corpus_path("h264-4k-long-gop.mp4"),
            )]),
            output_path: std::env::temp_dir()
                .join(format!("alpha2-mobile-{}-{name}.mp4", std::process::id()))
                .to_string_lossy()
                .into_owned(),
            video_codec: Some("h264".into()),
            include_audio: false,
            overwrite: true,
            ..ExportRequest::default()
        }
    }

    #[test]
    fn a_long_seek_that_nobody_cancels_exports() {
        let tap = Arc::new(tapped::Tap::default());
        let handle = tapped_engine(&tap)
            .export(long_seek_request("tap-seek", (32, 18)), Arc::new(Quiet))
            .expect("started");
        let outcome = settled(async move { handle.outcome().await }).expect("exported");
        let _ = std::fs::remove_file(outcome.output_path);
        assert!(tap.decoded.load(Ordering::SeqCst) >= 270);
    }

    #[cfg(any(target_os = "android", target_vendor = "apple"))]
    #[test]
    fn a_cancel_aborts_an_export_on_this_devices_decoder_whenever_it_comes() {
        let request = || long_seek_request("tap-device", (1920, 1080));
        let started = std::time::Instant::now();
        let uncancelled = Alpha2::new(EngineConfig::default())
            .export(request(), Arc::new(Quiet))
            .expect("started");
        let outcome = settled(async move { uncancelled.outcome().await }).expect("exported");
        let _ = std::fs::remove_file(outcome.output_path);
        let step = (started.elapsed() / 30).min(std::time::Duration::from_millis(60));
        let answers = answers_to_taps(
            20,
            |_| (Alpha2::new(EngineConfig::default()), request(), step),
            |round, step| std::thread::sleep(step * round),
        );
        assert!(
            answers.iter().all(|(answer, _)| answer == "CANCELLED"),
            "{answers:#?}"
        );
    }
}
