//! Pictures of a project's timeline at listed times, as the extract contract delivers them.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use alpha2_engine::extract::delivered_size;
use alpha2_host_core::partial::{ExistingOutput, OutputTarget};
use alpha2_media::CancelToken;
use alpha2_model::Project;

use crate::diagnostics::ListenerFailure;
use crate::error::Alpha2Error;
use crate::job::Job;
use crate::session::{Alpha2, StillSize, StillsRequest, project_problems};

/// One picture [`Alpha2::frames`] makes.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct FrameEntry {
    /// The time it shows, in ticks on the timeline.
    pub time_ticks: i64,
    /// Where its PNG file is published, inside the app's sandbox; without one the pixels go to
    /// the listener.
    #[uniffi(default = None)]
    pub path: Option<String>,
}

/// What [`Alpha2::frames`] makes.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct FramesRequest {
    /// The project, as project JSON.
    pub project_json: String,
    /// Media file paths in the app's sandbox, by source ID, and effect resource files by
    /// resource ID.
    pub assets: HashMap<String, String>,
    /// Each image sequence's frame files, by source ID; an empty path where it has a gap.
    #[uniffi(default)]
    pub frames: HashMap<String, Vec<String>>,
    /// Files an SVG or Lottie source names outside itself, by source ID and locator.
    #[uniffi(default)]
    pub resources: HashMap<String, HashMap<String, String>>,
    /// The runtime WGSL effects the project's clips name, as [`StillsRequest::effects_json`].
    #[uniffi(default = None)]
    pub effects_json: Option<String>,
    /// The longest side a picture may have, in pixels; a smaller canvas keeps its size.
    pub size: u32,
    /// The pictures, in any order; they are made in time order.
    pub entries: Vec<FrameEntry>,
    /// Replace files already at the entries' paths instead of refusing.
    #[uniffi(default)]
    pub overwrite: bool,
}

/// One picture [`Alpha2::frames`] made.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FrameResult {
    /// Its entry's position in [`FramesRequest::entries`].
    pub index: u32,
    /// The time its entry asked for.
    pub time_ticks: i64,
    /// The start of the frame that holds that time, on the project's frame grid.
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
}

/// Receives the pictures of [`Alpha2::frames`] on its library thread, as each is made.
#[uniffi::export(with_foreign)]
pub trait FramesListener: Send + Sync {
    /// One picture.
    ///
    /// # Errors
    /// A failure, or anything the listener throws, is a diagnostic line and stops nothing.
    fn on_frame(&self, frame: FrameResult) -> Result<(), ListenerFailure>;

    /// The entry at `index` could not be made, with the error's `code` and `reason`; the rest go
    /// on.
    ///
    /// # Errors
    /// As [`Self::on_frame`].
    fn on_failed(&self, index: u32, code: String, reason: String) -> Result<(), ListenerFailure>;
}

/// A running [`Alpha2::frames`].
#[derive(uniffi::Object)]
pub struct FramesHandle {
    job: Arc<Job<FramesSummary>>,
}

#[uniffi::export]
impl FramesHandle {
    /// Stops after the picture in hand; [`Self::outcome`] then fails with
    /// [`Alpha2Error::Aborted`].
    pub fn cancel(&self) {
        self.job.cancel_token().cancel();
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
    /// `INTERNAL` when its thread panicked; [`Alpha2Error::InvalidInput`] when the outcome was
    /// already taken.
    pub async fn outcome(&self) -> Result<FramesSummary, Alpha2Error> {
        self.job.outcome().await
    }
}

#[uniffi::export]
impl Alpha2 {
    /// Starts making pictures of the project's timeline at the request's times on a library
    /// thread, on the renderer the session keeps, and hands each to `listener` as it is made.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for an invalid project, no entries, a negative time, a size
    /// of 0 or above 16384, two entries to one path or runtime effects defined twice
    /// differently. Later failures are what [`FramesHandle::outcome`] returns.
    pub fn frames(
        &self,
        request: FramesRequest,
        listener: Arc<dyn FramesListener>,
    ) -> Result<Arc<FramesHandle>, Alpha2Error> {
        let canvas = check(&request)?;
        let handle = Arc::new(FramesHandle {
            job: Job::new("frames"),
        });
        let cancel = handle.job.cancel_token().clone();
        let session = Session::of(self);
        handle.job.spawn("alpha2-frames", move || {
            timeline(&session, &request, canvas, listener.as_ref(), &cancel)
        })?;
        Ok(handle)
    }
}

/// What the work takes from the session when it starts.
struct Session {
    kept: Arc<crate::kept::KeptSlot>,
    gate: Arc<crate::session::PauseGate>,
    config: crate::EngineConfig,
    fonts: Vec<crate::session::LoadedFont>,
    video: Option<Arc<dyn alpha2_host_core::video_stream::VideoBackends>>,
    preference: alpha2_host_core::video_stream::DecodePreference,
    budget: alpha2_host_core::export::FrameBudget,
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

/// Refuses what the desktop host's still request refuses, and answers the project's canvas.
fn check(request: &FramesRequest) -> Result<(u32, u32), Alpha2Error> {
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
    for entry in &request.entries {
        if entry.time_ticks < 0 {
            return Err(Alpha2Error::invalid(format!(
                "a picture's time is a timeline time from 0, not {}",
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
            _ => {}
        }
    }
    crate::effects::EffectSet::parse(request.effects_json.as_deref())?;
    let project = Project::from_json(&request.project_json)
        .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
    Ok((project.settings.width, project.settings.height))
}

fn timeline(
    session: &Session,
    request: &FramesRequest,
    canvas: (u32, u32),
    listener: &dyn FramesListener,
    cancel: &CancelToken,
) -> Result<FramesSummary, Alpha2Error> {
    let started = Instant::now();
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
    };
    let existing = if request.overwrite {
        ExistingOutput::Replace
    } else {
        ExistingOutput::Refuse
    };
    let mut order = (0..request.entries.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index| (request.entries[index].time_ticks, index));
    let times = order
        .into_iter()
        .map(|index| (index, request.entries[index].time_ticks));
    let (mut made, mut failed) = (0, 0);
    let drawn = crate::stills::render_each(
        &stills,
        (&session.gate, cancel),
        (&session.kept, &session.config, &session.fonts),
        (session.video.clone(), session.preference),
        &session.budget,
        times,
        |index, frame| {
            let entry = &request.entries[index];
            let index = u32::try_from(index).unwrap_or(u32::MAX);
            let delivered = frame.and_then(|(frame_time, size, pixels)| {
                let pixels = alpha2_host_core::tools::unpremultiplied(pixels);
                let pixels = match &entry.path {
                    Some(path) => {
                        alpha2_host_core::write_png(
                            OutputTarget {
                                path: PathBuf::from(path),
                                existing,
                            },
                            size.width,
                            size.height,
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
                    width: size.width,
                    height: size.height,
                    pixels,
                    path: entry.path.clone(),
                })
            });
            let told = match delivered {
                Ok(result) => {
                    made += 1;
                    listener.on_frame(result)
                }
                Err(error) => {
                    failed += 1;
                    listener.on_failed(index, error.code().to_owned(), error.to_string())
                }
            };
            if let Err(failure) = told {
                alpha2_os::diagnostic!("alpha2 frames: the listener failed: {failure}");
            }
            Ok(())
        },
    )?;
    Ok(FramesSummary {
        made,
        failed,
        renderer: drawn.renderer.to_owned(),
        gpu_unavailable: drawn.gpu_unavailable,
        renderer_open_ms: drawn.opened_in.map(|opened| opened.as_secs_f64() * 1000.0),
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

#[cfg(test)]
#[path = "frames_tests.rs"]
mod tests;
