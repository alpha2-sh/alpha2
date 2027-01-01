//! Pictures of a project's timeline or one source at listed times.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use alpha2_engine::extract::delivered_size;
use alpha2_host_media::partial::{ExistingOutput, OutputTarget, TakenNames, claimed_names};
use alpha2_host_media::probe::ProbeError;
use alpha2_media::{CancelToken, SourceId};
use alpha2_model::{MediaKind, Project};

use crate::diagnostics::ListenerFailure;
use crate::error::Alpha2Error;
use crate::handover::{Handover, Put};
use crate::job::Job;
use crate::session::{Alpha2, StillSize, StillsRequest, project_problems};
use crate::stills::Frame;

/// One picture [`Alpha2::frames`] makes.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct FrameEntry {
    /// The time it shows, in timeline ticks, or source ticks for a source's pictures.
    pub time_ticks: i64,
    /// Where its PNG file is published, in the app's sandbox; else its pixels go to the listener.
    #[uniffi(default = None)]
    pub path: Option<String>,
}

/// What [`Alpha2::frames`] pictures.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Enum)]
pub enum FramesFrom {
    /// The project's timeline, drawn as an export draws it.
    #[default]
    Timeline,
    /// One video or image source of the project, drawn alone at its source times as the
    /// timeline draws a clip of it: displayed (orientation and pixel aspect ratio applied) and
    /// scaled as extraction delivers its pictures. A source drawn by a provider is refused.
    Source {
        /// The source's ID.
        source_id: String,
    },
}

/// What [`Alpha2::frames`] makes.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct FramesRequest {
    /// The project, as project JSON.
    pub project_json: String,
    /// Media file paths in the app's sandbox by source ID.
    pub assets: HashMap<String, String>,
    /// The timeline or one source.
    pub from: FramesFrom,
    /// The longest side a picture may have, in pixels; a smaller picture keeps its size.
    pub size: u32,
    /// The pictures, in any order; they are made in time order.
    pub entries: Vec<FrameEntry>,
    /// Each image sequence's frame files, by source ID; an empty path where it has a gap.
    #[uniffi(default)]
    pub frames: HashMap<String, Vec<String>>,
    /// Files an SVG or Lottie source names outside itself, by source ID and locator.
    #[uniffi(default)]
    pub resources: HashMap<String, HashMap<String, String>>,
    /// The runtime WGSL effects the project's clips name, as [`StillsRequest::effects_json`].
    #[uniffi(default = None)]
    pub effects_json: Option<String>,
    /// Replace files already at the entries' paths instead of refusing.
    #[uniffi(default)]
    pub overwrite: bool,
    /// Effect resource files in the app's sandbox, by resource ID.
    #[uniffi(default)]
    pub effect_assets: HashMap<String, String>,
}

/// One picture [`Alpha2::frames`] made.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FrameResult {
    /// Its entry's position in [`FramesRequest::entries`].
    pub index: u32,
    /// The time its entry asked for.
    pub time_ticks: i64,
    /// The time drawn: the start of the frame of the project's grid that holds the asked time for
    /// the timeline; for a source the asked time, the source's last instant for a time past its
    /// end, and 0 for a still image.
    pub frame_time_ticks: i64,
    /// In pixels.
    pub width: u32,
    /// In pixels.
    pub height: u32,
    /// `width * height` RGBA8 pixels, straight alpha, sRGB, top row first; empty when the
    /// picture went to `path`.
    pub pixels: Vec<u8>,
    /// The PNG file it was written to, when its entry named one.
    pub path: Option<String>,
}

/// What a finished [`Alpha2::frames`] did.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct FramesSummary {
    /// Pictures handed to the listener.
    pub made: u32,
    /// Entries that failed, each reported to the listener.
    pub failed: u32,
    /// `gpu` or `cpu`.
    pub renderer: String,
    /// Why no GPU drew, when one was allowed and none could be used.
    pub gpu_unavailable: Option<String>,
    /// How long opening the session's renderer took, when this call opened it.
    pub renderer_open_ms: Option<f64>,
    /// From the start of the work to its last picture.
    pub elapsed_ms: f64,
    /// What the pictures lack, as JSON: `providerDiagnostics`, `providerDiagnosticsOmitted`,
    /// `decodeDiagnostics` and `unmatchedFontFamilies`, as an export's report has them.
    pub report_json: String,
}

/// Receives the pictures of [`Alpha2::frames`] on a library thread of its own, one at a time and
/// in order, while the next picture is drawn. A callback may use the session and wait for its
/// answer, another [`Alpha2::frames`] included, but not for the outcome of its own run, which
/// ends after the callback.
#[uniffi::export(with_foreign)]
pub trait FramesListener: Send + Sync {
    /// One picture.
    ///
    /// # Errors
    /// A failure, or anything the listener throws, is a diagnostic line and stops nothing.
    fn on_frame(&self, frame: FrameResult) -> Result<(), ListenerFailure>;

    /// The entry at `index` failed with the error's `code` and `reason`; the other entries go on.
    ///
    /// # Errors
    /// As [`Self::on_frame`].
    fn on_failed(&self, index: u32, code: String, reason: String) -> Result<(), ListenerFailure>;
}

/// A running [`Alpha2::frames`].
#[derive(uniffi::Object)]
pub struct FramesHandle {
    job: Arc<Job<FramesSummary>>,
    gate: Arc<crate::session::PauseGate>,
}

#[uniffi::export]
impl FramesHandle {
    /// Stops after the callback that is running, if one is; [`Self::outcome`] then returns [`Alpha2Error::Aborted`].
    pub fn cancel(&self) {
        self.job.cancel_token().cancel();
        self.gate.wake();
    }

    /// Whether the work has finished, succeeded or not.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.job.is_finished()
    }

    /// The summary once every entry was made or failed.
    ///
    /// # Errors
    /// What stopped the whole run, such as a renderer that does not open or a runtime effect the
    /// project draws that does not compile; [`Alpha2Error::Aborted`] after [`Self::cancel`];
    /// `INTERNAL` when its thread panicked; [`Alpha2Error::InvalidInput`] on a second call.
    pub async fn outcome(&self) -> Result<FramesSummary, Alpha2Error> {
        self.job.outcome().await
    }
}

#[uniffi::export]
impl Alpha2 {
    /// Starts making pictures of the project's timeline or of one source at the request's times
    /// on a library thread, on the renderer the session keeps; each goes to `listener` when made.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for an invalid project, no entries, a negative time, a size
    /// of 0 or above 16384, two entries to one path, runtime effects defined twice differently,
    /// or a source the project lacks or that has no picture (audio, generated, composition and
    /// adjustment sources). Later failures are what [`FramesHandle::outcome`] returns.
    pub fn frames(
        &self,
        request: FramesRequest,
        listener: Arc<dyn FramesListener>,
    ) -> Result<Arc<FramesHandle>, Alpha2Error> {
        let pictured = check(&request)?;
        let session = Session::of(self);
        let handle = Arc::new(FramesHandle {
            job: Job::new("frames"),
            gate: Arc::clone(&session.gate),
        });
        let cancel = handle.job.cancel_token().clone();
        handle.job.spawn("alpha2-frames", move || match pictured {
            Pictured::Timeline(canvas) => {
                timeline(&session, &request, canvas, listener.as_ref(), &cancel)
            }
            Pictured::Source(id, kind) => {
                source(&session, &request, (id, kind), listener.as_ref(), &cancel)
            }
        })?;
        Ok(handle)
    }
}

struct Session {
    kept: Arc<crate::kept::KeptSlot>,
    gate: Arc<crate::session::PauseGate>,
    config: crate::EngineConfig,
    fonts: Vec<crate::session::LoadedFont>,
    video: Option<Arc<dyn alpha2_host_media::video_stream::VideoBackends>>,
    preference: alpha2_host_media::video_stream::DecodePreference,
    budget: alpha2_host_pipeline::export::FrameBudget,
}

impl Session {
    fn of(session: &Alpha2) -> Self {
        Self {
            kept: session.kept(),
            gate: session.pause_gate(),
            config: session.engine_config().clone(),
            fonts: session.fonts(),
            video: session.video_backends(),
            preference: session.decode_preference(),
            budget: session.frame_budget(alpha2_engine::frame_store::DEFAULT_VIDEO_FRAME_BYTES),
        }
    }
}

enum Pictured {
    Timeline((u32, u32)),
    Source(SourceId, MediaKind),
}

fn check(request: &FramesRequest) -> Result<Pictured, Alpha2Error> {
    let problems = project_problems(&request.project_json);
    if !problems.is_empty() {
        return Err(Alpha2Error::InvalidInput { problems });
    }
    if request.entries.is_empty() {
        return Err(Alpha2Error::invalid("frames names no entry"));
    }
    if !(1..=alpha2_model::MAX_CANVAS_DIMENSION).contains(&request.size) {
        return Err(Alpha2Error::invalid(format!(
            "a picture's size is 1 to {} pixels, not {}",
            alpha2_model::MAX_CANVAS_DIMENSION,
            request.size
        )));
    }
    let mut paths = HashSet::new();
    let mut taken = TakenNames::default();
    for entry in &request.entries {
        if entry.time_ticks < 0 {
            return Err(Alpha2Error::invalid(format!(
                "a picture's time is from 0, not {}",
                entry.time_ticks
            )));
        }
        match entry.path.as_deref() {
            Some("") => return Err(Alpha2Error::invalid("a picture's path must not be empty")),
            Some(path) if !paths.insert(path) => {
                return Err(Alpha2Error::invalid(format!(
                    "two pictures write one file: {path}"
                )));
            }
            Some(path) => taken
                .take(&claimed_names(Path::new(path)))
                .map_err(|shared| {
                    Alpha2Error::invalid(format!("two pictures write one file: {shared}"))
                })?,
            None => {}
        }
    }
    request.inputs().refuse_outputs(paths)?;
    crate::effects::EffectSet::parse(request.effects_json.as_deref())?;
    let project = Project::from_json(&request.project_json)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let FramesFrom::Source { source_id } = &request.from else {
        return Ok(Pictured::Timeline((
            project.settings.width,
            project.settings.height,
        )));
    };
    let source = project
        .sources
        .iter()
        .find(|source| source.id.as_str() == source_id)
        .ok_or_else(|| Alpha2Error::invalid(format!("the project has no source {source_id}")))?;
    if source.provider.is_some() {
        return Err(Alpha2Error::invalid(format!(
            "source {source_id} is drawn by a provider; frame it with FramesFrom.Timeline"
        )));
    }
    match source.kind {
        MediaKind::Video | MediaKind::Image => Ok(Pictured::Source(source.id.clone(), source.kind)),
        kind => Err(Alpha2Error::invalid(format!(
            "source {source_id} is {} and has no picture to read",
            serde_json::to_value(kind)
                .ok()
                .and_then(|kind| kind.as_str().map(str::to_owned))
                .unwrap_or_default()
        ))),
    }
}

struct Delivery<'a> {
    request: &'a FramesRequest,
    listener: &'a dyn FramesListener,
    made: u32,
    failed: u32,
}

impl Delivery<'_> {
    fn deliver(&mut self, index: usize, picture: Frame) {
        let entry = &self.request.entries[index];
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        let existing = if self.request.overwrite {
            ExistingOutput::Replace
        } else {
            ExistingOutput::Refuse
        };
        let made = picture.and_then(|(frame_time, size, pixels)| {
            let (width, height) = (size.width, size.height);
            let pixels = alpha2_host_media::tools::unpremultiplied(pixels);
            let pixels = match &entry.path {
                Some(path) => {
                    alpha2_host_media::write_png(
                        OutputTarget {
                            path: PathBuf::from(path),
                            existing,
                        },
                        width,
                        height,
                        &pixels,
                    )
                    .map_err(Alpha2Error::from)?;
                    Vec::new()
                }
                None => pixels,
            };
            Ok(FrameResult {
                index,
                time_ticks: entry.time_ticks,
                frame_time_ticks: frame_time.ticks(),
                width,
                height,
                pixels,
                path: entry.path.clone(),
            })
        });
        let told = match made {
            Ok(result) => {
                self.made += 1;
                self.listener.on_frame(result)
            }
            Err(error) => {
                self.failed += 1;
                self.listener
                    .on_failed(index, error.code().to_owned(), error.to_string())
            }
        };
        if let Err(failure) = told {
            alpha2_os::diagnostic!("alpha2 frames: the listener failed: {failure}");
        }
    }
}

fn time_order(request: &FramesRequest) -> Vec<usize> {
    let mut order = (0..request.entries.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index| (request.entries[index].time_ticks, index));
    order
}

fn timeline(
    session: &Session,
    request: &FramesRequest,
    canvas: (u32, u32),
    listener: &dyn FramesListener,
    cancel: &CancelToken,
) -> Result<FramesSummary, Alpha2Error> {
    let (width, height) = delivered_size(canvas, request.size);
    let stills = StillsRequest {
        project_json: request.project_json.clone(),
        assets: request.assets.clone(),
        frames: request.frames.clone(),
        resources: request.resources.clone(),
        stills: Vec::new(),
        alpha: false,
        overwrite: request.overwrite,
        effects_json: request.effects_json.clone(),
        size: Some(StillSize { width, height }),
        effect_assets: request.effect_assets.clone(),
    };
    let times = time_order(request)
        .into_iter()
        .map(|index| (index, request.entries[index].time_ticks))
        .collect();
    draw(session, request, &stills, times, listener, cancel)
}

fn draw(
    session: &Session,
    request: &FramesRequest,
    stills: &StillsRequest,
    times: Vec<(usize, i64)>,
    listener: &dyn FramesListener,
    cancel: &CancelToken,
) -> Result<FramesSummary, Alpha2Error> {
    let started = Instant::now();
    let mut delivery = Delivery {
        request,
        listener,
        made: 0,
        failed: 0,
    };
    let handover = Handover::new();
    let drawn = std::thread::scope(|scope| {
        let delivering = std::thread::Builder::new()
            .name("alpha2-frames-out".into())
            .spawn_scoped(scope, || {
                handover.each(|(index, picture)| {
                    if !cancel.is_cancelled() {
                        delivery.deliver(index, picture);
                    }
                });
            })
            .map_err(|error| {
                crate::export::failed(
                    "RESOURCE_LIMIT",
                    format!("cannot start the delivery thread: {error}"),
                )
            })?;
        let sender = handover.sender();
        let drawn = crate::stills::render_each(
            stills,
            (&session.gate, cancel),
            (&session.kept, &session.config, &session.fonts),
            (session.video.clone(), session.preference),
            &session.budget,
            times,
            |index, picture, gives_way| {
                let put = handover.put((index, picture), gives_way, cancel)?;
                Ok(match put {
                    Put::Taken => Put::Taken,
                    Put::Back((_, picture)) => Put::Back(picture),
                })
            },
        );
        drop(sender);
        if let Err(panic) = delivering.join() {
            std::panic::resume_unwind(panic);
        }
        if cancel.is_cancelled() {
            return Err(Alpha2Error::Aborted);
        }
        drawn
    })?;
    let mut report = serde_json::json!({});
    drawn.notes.write_into(&mut report);
    Ok(FramesSummary {
        made: delivery.made,
        failed: delivery.failed,
        renderer: drawn.renderer.to_owned(),
        gpu_unavailable: drawn.gpu_unavailable,
        renderer_open_ms: drawn.opened_in.map(|opened| opened.as_secs_f64() * 1000.0),
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        report_json: report.to_string(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(crate) size: (u32, u32),
    pub(crate) end_ticks: Option<i64>,
}

fn shown(path: &std::path::Path, cancel: &CancelToken) -> Result<Shown, Alpha2Error> {
    let probe =
        alpha2_host_media::probe::probe_file(path, false, cancel).map_err(|error| match error {
            ProbeError::Cancelled => Alpha2Error::Aborted,
            ProbeError::Missing => {
                crate::export::failed("MISSING_INPUT", format!("{}: no file", path.display()))
            }
            other => crate::export::failed("INVALID_INPUT", format!("{}: {other}", path.display())),
        })?;
    let video = probe
        .fingerprint
        .streams
        .as_ref()
        .and_then(|streams| streams.video.as_ref())
        .ok_or_else(|| {
            crate::export::failed(
                "INVALID_INPUT",
                format!("{}: no picture to read", path.display()),
            )
        })?;
    let mut pictures = probe.tracks.iter().filter(|track| track.video.is_some());
    let end_ticks = pictures
        .clone()
        .find(|track| track.default)
        .or_else(|| pictures.next())
        .and_then(|track| track.end_ticks);
    Ok(Shown {
        size: (video.width, video.height),
        end_ticks,
    })
}

pub(crate) fn clip_project(
    project: &Project,
    (id, kind): (&SourceId, MediaKind),
    shown: Shown,
    size: u32,
) -> Result<Project, Alpha2Error> {
    let source = project
        .sources
        .iter()
        .find(|source| &source.id == id)
        .ok_or_else(|| Alpha2Error::invalid(format!("the project has no source {id}")))?;
    let (width, height) = delivered_size(shown.size, size);
    let end = match kind {
        MediaKind::Image => 1,
        _ => shown.end_ticks.unwrap_or(i64::MAX / 2).max(1),
    };
    let mut settings = serde_json::to_value(&project.settings).map_err(internal)?;
    settings["width"] = width.into();
    settings["height"] = height.into();
    settings["frame_rate"] = serde_json::json!({"num": alpha2_time::TICKS_PER_SECOND, "den": 1});
    let json = serde_json::json!({
        "schema_version": project.schema_version, "id": "frames-of-a-source",
        "name": "Frames of a source",
        "settings": settings,
        "sources": [source],
        "timeline": {"tracks": [{"id": "picture", "name": "Picture", "kind": "video",
            "clips": [{"id": "picture", "source_id": id,
                "timeline_range": {"start": 0, "end": end},
                "source_range": {"start": 0, "end": end}}]}]}
    });
    Project::from_json(&json.to_string()).map_err(|error| Alpha2Error::invalid(error.to_string()))
}

fn internal(error: impl std::fmt::Display) -> Alpha2Error {
    crate::export::failed("INTERNAL", error.to_string())
}

pub(crate) fn clip_time(kind: MediaKind, shown: Shown, time: i64) -> i64 {
    match (kind, shown.end_ticks) {
        (MediaKind::Image, _) => 0,
        (_, Some(end)) => time.min(end - 1).max(0),
        (_, None) => time,
    }
}

fn source(
    session: &Session,
    request: &FramesRequest,
    (id, kind): (SourceId, MediaKind),
    listener: &dyn FramesListener,
    cancel: &CancelToken,
) -> Result<FramesSummary, Alpha2Error> {
    let path = request
        .assets
        .get(id.as_str())
        .map(PathBuf::from)
        .ok_or_else(|| crate::inputs::no_path("source", id.as_str()))?;
    let shown = shown(&path, cancel)?;
    let project = Project::from_json(&request.project_json)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    let clip = clip_project(&project, (&id, kind), shown, request.size)?;
    let stills = StillsRequest {
        project_json: clip.to_json().map_err(internal)?,
        assets: HashMap::from([(id.as_str().to_owned(), path.to_string_lossy().into_owned())]),
        stills: Vec::new(),
        alpha: true,
        overwrite: request.overwrite,
        ..StillsRequest::default()
    };
    let times = time_order(request)
        .into_iter()
        .map(|index| {
            (
                index,
                clip_time(kind, shown, request.entries[index].time_ticks),
            )
        })
        .collect();
    draw(session, request, &stills, times, listener, cancel)
}

#[cfg(test)]
#[path = "frames_tests.rs"]
mod tests;
