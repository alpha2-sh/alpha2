//! Runs Swift and Kotlin [`Extractor`] implementations over decoded source or timeline media.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender};

use alpha2_engine::extract::{
    AudioInput, Descriptor, Direction, DriveError, Emitter, ExtractRequest as RunRequest,
    Extractor as Engine, ExtractorError, InputSpec, Need, PassInfo, RunContext, SuppliedAudio,
    SuppliedFrame, Supplier, VideoInput, client_context_json, delivered_size, emit_from_json,
};
use alpha2_host_media::audio_stream::{AudioBackends, AudioStream, PcmOnly, WithPcm};
use alpha2_host_media::video_stream::{DecodePreference, StreamOptions, VideoStream};
use alpha2_host_pipeline::audio_windows::WindowedAudioSources;
use alpha2_host_pipeline::extract::{AudioReader, ReaderSupplier, RunError, VideoReader, run};
use alpha2_host_pipeline::timeline_audio::TimelineAudioSupplier;
use alpha2_media::{CancelToken, SourceId};
use alpha2_model::{MediaFingerprint, Project};
use alpha2_render::CpuRenderer;
use alpha2_time::MediaTime;

use crate::error::Alpha2Error;
use crate::export::failed as failed_run;
use crate::export_audio::mix_error;
use crate::handover::Put;
use crate::inputs::{Reads, RequestInputs};
use crate::job::Job;
use crate::run_progress::{ProgressReporter, RunProgress};
use crate::session::{Alpha2, StillsRequest};

/// Why an app's extractor step failed; the run ends with `EXTRACTOR_FAILED`.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum ExtractorFailure {
    /// The step failed for `reason`.
    #[error("{reason}")]
    Failed {
        /// Why.
        reason: String,
    },
}

impl From<uniffi::UnexpectedUniFFICallbackError> for ExtractorFailure {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Failed {
            reason: error.reason,
        }
    }
}

/// A delivered frame: tightly packed `rgba8` (straight alpha, sRGB) or `luma8`, top row first.
#[derive(Clone, Debug, uniffi::Record)]
pub struct ExtractVideoFrame {
    /// Presentation time in ticks on the input's clock.
    pub time: i64,
    /// In pixels.
    pub width: u32,
    /// In pixels.
    pub height: u32,
    /// `rgba8` or `luma8`.
    pub format: String,
    /// The pixels, a copy the extractor owns.
    pub data: Vec<u8>,
}

/// A delivered audio block: planar little-endian 32-bit floats, channel after channel.
#[derive(Clone, Debug, uniffi::Record)]
pub struct ExtractAudioBlock {
    /// The tick at or before the first sample.
    pub start: i64,
    /// The first sample, at `rate` from the clock's zero.
    pub start_sample: i64,
    /// Frames in the block.
    pub frames: u32,
    /// Samples per second.
    pub rate: u32,
    /// Channels in the block.
    pub channels: u32,
    /// The bytes of `frames * channels` samples.
    pub samples: Vec<u8>,
}

/// An extractor the app writes. Emits are a JSON array in the host protocol's form:
/// `{ output, time, values }`, `{ output, start, end, text, speaker? }` or
/// `{ output, start, end, label?, score? }`. A run over the timeline holds the session's renderer
/// until it ends, so its methods must not wait on the session's `stills` or `frames`.
#[uniffi::export(with_foreign)]
pub trait Extractor: Send + Sync {
    /// The descriptor, as JSON.
    fn describe(&self) -> String;
    /// The run begins with its context JSON: params, range, passes, clock, delivered video or audio.
    ///
    /// # Errors
    /// The extractor cannot run.
    fn begin(&self, context_json: String) -> Result<(), ExtractorFailure>;
    /// Pass `pass` begins.
    ///
    /// # Errors
    /// The run cannot go on.
    fn pass(&self, pass: u32, backward: bool) -> Result<(), ExtractorFailure>;
    /// One frame; returns its emits.
    ///
    /// # Errors
    /// The run cannot go on.
    fn video(&self, frame: ExtractVideoFrame) -> Result<String, ExtractorFailure>;
    /// One audio block; returns its emits.
    ///
    /// # Errors
    /// The run cannot go on.
    fn audio(&self, block: ExtractAudioBlock) -> Result<String, ExtractorFailure>;
    /// The run ends; returns emits anywhere in the range.
    ///
    /// # Errors
    /// The run cannot finish.
    fn end(&self) -> Result<String, ExtractorFailure>;
}

/// What to extract.
#[derive(Clone, Debug, Default, uniffi::Record)]
pub struct ExtractRequest {
    /// The project document.
    pub project_json: String,
    /// The run (`extractor`, `version`, `params`, `input`, `outputs`), as JSON.
    pub request_json: String,
    /// Media files by source ID.
    pub assets: HashMap<String, String>,
    /// The original source's fingerprint JSON, recorded as `made_from` on source-anchored data.
    pub made_from_json: Option<String>,
    /// The runtime WGSL effects the project's clips name, as
    /// [`crate::StillsRequest::effects_json`]; timeline frames draw them.
    #[uniffi(default = None)]
    pub effects_json: Option<String>,
    /// Effect resource files in the app's sandbox, by resource ID; timeline frames draw them.
    #[uniffi(default)]
    pub effect_assets: HashMap<String, String>,
    /// Each image sequence's frame files, by source ID; an empty path where it has a gap.
    /// Timeline frames draw them.
    #[uniffi(default)]
    pub frames: HashMap<String, Vec<String>>,
    /// Files an SVG or Lottie source names outside itself, by source ID and locator. Timeline
    /// frames draw them.
    #[uniffi(default)]
    pub resources: HashMap<String, HashMap<String, String>>,
}

/// Calls the app's extractor as the engine's.
struct Foreign {
    extractor: Arc<dyn Extractor>,
    descriptor: Descriptor,
}

fn failed(failure: ExtractorFailure) -> ExtractorError {
    ExtractorError::new(failure.to_string())
}

fn emits(json: &str, out: &mut Emitter) -> Result<(), ExtractorError> {
    if json.trim().is_empty() {
        return Ok(());
    }
    let values: Vec<serde_json::Value> = serde_json::from_str(json).map_err(|error| {
        ExtractorError::with_code(
            "INVALID_EMIT",
            format!("the emits are not a JSON array: {error}"),
        )
    })?;
    for (index, value) in values.iter().enumerate() {
        let emit = emit_from_json(value).map_err(|reason| {
            ExtractorError::with_code("INVALID_EMIT", format!("emit {index} is invalid: {reason}"))
        })?;
        out.push(emit);
    }
    Ok(())
}

impl Engine for Foreign {
    fn describe(&self) -> &Descriptor {
        &self.descriptor
    }

    fn begin(&mut self, context: &RunContext) -> Result<(), ExtractorError> {
        self.extractor
            .begin(client_context_json(context).to_string())
            .map_err(failed)
    }

    fn pass(&mut self, pass: &PassInfo) -> Result<(), ExtractorError> {
        let index = u32::try_from(pass.pass).unwrap_or(u32::MAX);
        self.extractor
            .pass(index, pass.direction == Direction::Backward)
            .map_err(failed)
    }

    fn video(&mut self, frame: &VideoInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        let format = serde_json::to_value(frame.format)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        let json = self
            .extractor
            .video(ExtractVideoFrame {
                time: frame.time.ticks(),
                width: frame.width,
                height: frame.height,
                format,
                data: frame.bytes.clone(),
            })
            .map_err(failed)?;
        emits(&json, out)
    }

    fn audio(&mut self, block: &AudioInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        let json = self
            .extractor
            .audio(ExtractAudioBlock {
                start: block.start.ticks(),
                start_sample: block.start_sample,
                frames: block.frames,
                rate: block.rate,
                channels: block.channels,
                samples: crate::samples::bytes(block.samples.iter().copied()),
            })
            .map_err(failed)?;
        emits(&json, out)
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), ExtractorError> {
        let json = self.extractor.end().map_err(failed)?;
        emits(&json, out)
    }
}

type FrameSink<'a> = &'a mut dyn FnMut(usize, crate::stills::Frame) -> Result<(), Alpha2Error>;

struct TimelineFrames {
    times: Option<SyncSender<(usize, i64)>>,
    frames: Receiver<Result<SuppliedFrame, Alpha2Error>>,
}

impl TimelineFrames {
    fn start(
        session: &Alpha2,
        project: &Project,
        inputs: &MediaInputs<'_>,
        (width, height): (u32, u32),
        cancel: CancelToken,
    ) -> Result<Self, Alpha2Error> {
        let request = StillsRequest {
            project_json: project
                .to_json()
                .map_err(|error| Alpha2Error::invalid(error.to_string()))?,
            assets: inputs.assets.clone(),
            frames: inputs.frames.clone(),
            resources: inputs.resources.clone(),
            stills: Vec::new(),
            alpha: false,
            overwrite: false,
            effects_json: inputs.effects_json.map(str::to_owned),
            size: Some(crate::StillSize { width, height }),
            effect_assets: inputs.effect_assets.clone(),
        };
        let kept = session.kept();
        let config = session.engine_config().clone();
        let fonts = session.fonts();
        let video = session.video_backends();
        let preference = session.decode_preference();
        let budget = session.frame_budget(alpha2_engine::frame_store::DEFAULT_VIDEO_FRAME_BYTES);
        let gate = session.pause_gate();
        Self::start_with(move |times, sink| {
            crate::stills::render_each(
                &request,
                (&gate, &cancel),
                (&kept, &config, &fonts),
                (video, preference),
                &budget,
                times,
                |index, frame, _| sink(index, frame).map(|()| Put::Taken),
            )
            .map(drop)
        })
    }

    /// Runs `render` on the timeline thread. It must consume the times it is given, which end
    /// when this drops, and hand each frame to the sink.
    fn start_with(
        render: impl FnOnce(
            std::sync::mpsc::IntoIter<(usize, i64)>,
            FrameSink<'_>,
        ) -> Result<(), Alpha2Error>
        + Send
        + 'static,
    ) -> Result<Self, Alpha2Error> {
        let (times, wanted) = std::sync::mpsc::sync_channel::<(usize, i64)>(0);
        // One slot: a failure is sent after `render` dropped the times, with nobody receiving yet.
        let (deliver, frames) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("alpha2-extract-timeline".into())
            .spawn(move || {
                let failed = deliver.clone();
                let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    render(wanted.into_iter(), &mut |_, frame| {
                        let (time, size, pixels) = frame?;
                        let frame = SuppliedFrame {
                            pts: time,
                            shown_from: time,
                            width: size.width,
                            height: size.height,
                            rgba: alpha2_host_media::tools::unpremultiplied(pixels),
                        };
                        deliver.send(Ok(frame)).map_err(|_| Alpha2Error::Aborted)
                    })
                }))
                .unwrap_or_else(|payload| {
                    Err(Alpha2Error::Failed {
                        details: None,
                        code: "INTERNAL".into(),
                        reason: format!(
                            "the timeline renderer panicked: {}",
                            alpha2_host_media::panic_text(&*payload)
                        ),
                    })
                });
                if let Err(error) = rendered {
                    let _ = failed.send(Err(error));
                }
            })
            .map_err(|error| Alpha2Error::Failed {
                details: None,
                code: "RESOURCE_LIMIT".into(),
                reason: format!("cannot start the timeline thread: {error}"),
            })?;
        Ok(Self {
            times: Some(times),
            frames,
        })
    }

    fn frame(&self, time: MediaTime) -> Result<SuppliedFrame, Alpha2Error> {
        let stopped = || failed_run("ALPHA2_ERROR", "the timeline renderer has stopped");
        let times = self.times.as_ref().ok_or_else(stopped)?;
        if times.send((0, time.ticks())).is_err() {
            // The renderer returned; its failure, if it had one, waits in the channel.
            return match self.frames.recv() {
                Ok(Err(error)) => Err(error),
                _ => Err(stopped()),
            };
        }
        match self.frames.recv() {
            Ok(Ok(mut frame)) => {
                frame.pts = time;
                frame.shown_from = time;
                Ok(frame)
            }
            Ok(Err(error)) => Err(error),
            Err(_) => Err(stopped()),
        }
    }
}

impl Drop for TimelineFrames {
    fn drop(&mut self) {
        // Closing the channel ends the renderer's loop.
        self.times.take();
    }
}

struct TimelineAudio {
    project: Project,
    assets: HashMap<String, std::path::PathBuf>,
    decoders: Arc<dyn AudioBackends>,
    cancel: CancelToken,
    supplier: Option<TimelineAudioSupplier<WindowedAudioSources<AudioStream>>>,
}

impl TimelineAudio {
    fn block(&mut self, need: &Need) -> Result<SuppliedAudio, Alpha2Error> {
        let Need::TimelineAudio { rate, tap, .. } = need else {
            return Err(failed_run("INTERNAL", "not a timeline audio need"));
        };
        let supplier = match &mut self.supplier {
            Some(supplier) => supplier,
            empty => {
                let windows = crate::export::audio_windows(
                    &self.project,
                    &self.assets,
                    Arc::clone(&self.decoders),
                    (
                        self.project.settings.sample_rate,
                        crate::export::AUDIO_WINDOW_BYTES,
                    ),
                    None,
                )?;
                let snapshot = alpha2_engine::EngineProject::new(self.project.clone())
                    .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
                empty.insert(
                    TimelineAudioSupplier::new(
                        snapshot,
                        tap.as_ref(),
                        *rate,
                        windows,
                        self.cancel.clone(),
                    )
                    .map_err(mix_error)?,
                )
            }
        };
        supplier.supply(need).map_err(mix_error)
    }
}

pub(crate) struct MobileSupplier<'a> {
    reader: ReaderSupplier<'a, VideoStream, AudioStream>,
    timeline: Option<TimelineFrames>,
    timeline_audio: Option<TimelineAudio>,
    gate: Arc<crate::session::PauseGate>,
    cancel: CancelToken,
    failure: Option<Alpha2Error>,
}

pub(crate) trait RunSupplier: Supplier {
    fn take_error(&mut self, message: String) -> Alpha2Error {
        failed_run("ALPHA2_ERROR", message)
    }
}

impl RunSupplier for MobileSupplier<'_> {
    fn take_error(&mut self, message: String) -> Alpha2Error {
        let failure = self
            .failure
            .take()
            .or_else(|| self.reader.take_failure().map(Alpha2Error::from));
        if self.cancel.is_cancelled() {
            return Alpha2Error::Aborted;
        }
        failure.unwrap_or_else(|| failed_run("ALPHA2_ERROR", message))
    }
}

impl MobileSupplier<'_> {
    fn keep<T>(&mut self, answer: Result<T, Alpha2Error>) -> Result<T, String> {
        answer.map_err(|error| {
            let message = error.to_string();
            self.failure = Some(error);
            message
        })
    }
}

impl Supplier for MobileSupplier<'_> {
    fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
        self.gate.wait(&self.cancel);
        match need {
            Need::TimelineFrame { .. } if self.cancel.is_cancelled() => {
                Err("the extraction was cancelled".into())
            }
            Need::TimelineFrame { time, .. } => {
                let answer = self
                    .timeline
                    .as_ref()
                    .ok_or("this run reads no timeline")?
                    .frame(*time);
                self.keep(answer).map(Some)
            }
            _ => self.reader.frame(need),
        }
    }

    fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
        self.gate.wait(&self.cancel);
        match need {
            Need::TimelineAudio { .. } => {
                let answer = self
                    .timeline_audio
                    .as_mut()
                    .ok_or("this run reads no timeline")?
                    .block(need);
                self.keep(answer)
            }
            _ => self.reader.audio(need),
        }
    }
}

pub(crate) struct MediaInputs<'a> {
    pub project: &'a Project,
    pub input: &'a alpha2_engine::extract::RequestInput,
    pub descriptor_input: &'a InputSpec,
    pub assets: &'a HashMap<String, String>,
    pub frames: &'a HashMap<String, Vec<String>>,
    pub resources: &'a HashMap<String, HashMap<String, String>>,
    pub effect_assets: &'a HashMap<String, String>,
    pub effects_json: Option<&'a str>,
    pub pcm_audio_fallback: bool,
}

impl MediaInputs<'_> {
    fn source_path(&self, id: &SourceId) -> Result<std::path::PathBuf, Alpha2Error> {
        self.assets
            .get(id.as_str())
            .map(std::path::PathBuf::from)
            .ok_or_else(|| crate::inputs::no_path("source", id.as_str()))
    }

    fn require(&self) -> Result<(), Alpha2Error> {
        if self.input.source_id.is_some() {
            return Ok(());
        }
        let files = RequestInputs {
            assets: self.assets,
            frames: self.frames,
            resources: self.resources,
            effect_assets: self.effect_assets,
        };
        files.require(
            self.project,
            Reads {
                pictures: matches!(self.descriptor_input, InputSpec::Video { .. }),
                sound: matches!(self.descriptor_input, InputSpec::Audio { .. }),
            },
        )
    }
}

fn reading(declared_color: Option<alpha2_media::ColorMetadata>) -> StreamOptions {
    StreamOptions {
        preference: DecodePreference::SoftwareFirst,
        in_memory: true,
        declared_color,
        ..StreamOptions::default()
    }
}

pub(crate) fn open_supplier<'a>(
    session: &Alpha2,
    renderer: &'a CpuRenderer,
    inputs: &MediaInputs<'_>,
    cancel: &CancelToken,
) -> Result<MobileSupplier<'a>, Alpha2Error> {
    inputs.require()?;
    let source = inputs.input.source_id.clone();
    let video = match (&source, inputs.descriptor_input, session.video_backends()) {
        (Some(id), InputSpec::Video { .. }, Some(backends)) => {
            let color = inputs.project.declared_video_color(id);
            let stream =
                VideoStream::open_file(&inputs.source_path(id)?, backends, reading(color))?;
            let slack = stream.presentation_slack();
            let reads = inputs.input.into();
            Some(VideoReader::new(
                stream,
                id.clone(),
                slack,
                reads,
                cancel.clone(),
            ))
        }
        (Some(_), InputSpec::Video { .. }, None) => {
            return Err(Alpha2Error::Unsupported {
                reason: "this build has no video decoders".into(),
            });
        }
        _ => None,
    };
    let audio_backends = session.audio_backends().or_else(|| {
        inputs
            .pcm_audio_fallback
            .then(|| Arc::new(WithPcm(PcmOnly)) as Arc<dyn AudioBackends>)
    });
    let audio = match (&source, inputs.descriptor_input, audio_backends) {
        (Some(id), InputSpec::Audio { sample_rate, .. }, Some(backends)) => {
            let rate = inputs
                .input
                .sample_rate
                .or(*sample_rate)
                .unwrap_or(inputs.project.settings.sample_rate);
            let stream = AudioStream::open_file(
                &inputs.source_path(id)?,
                backends,
                rate,
                inputs.input.stream,
                alpha2_host_media::recovery::DecodePolicy::default(),
            )?;
            Some(AudioReader::new(stream, id.clone(), rate, cancel.clone()))
        }
        (Some(_), InputSpec::Audio { .. }, None) => {
            return Err(Alpha2Error::Unsupported {
                reason: "this build has no audio decoders".into(),
            });
        }
        _ => None,
    };
    let timeline = match (&source, inputs.descriptor_input) {
        (None, InputSpec::Video { max_size, .. }) => {
            let size = inputs.input.size.unwrap_or(*max_size);
            let delivered = delivered_size(
                (
                    inputs.project.settings.width,
                    inputs.project.settings.height,
                ),
                size,
            );
            Some(TimelineFrames::start(
                session,
                inputs.project,
                inputs,
                delivered,
                cancel.clone(),
            )?)
        }
        _ => None,
    };
    let timeline_audio = match (&source, inputs.descriptor_input) {
        (None, InputSpec::Audio { .. }) => Some(TimelineAudio {
            project: inputs.project.clone(),
            assets: inputs
                .assets
                .iter()
                .map(|(id, path)| (id.clone(), std::path::PathBuf::from(path)))
                .collect(),
            decoders: session
                .audio_backends()
                .unwrap_or_else(|| Arc::new(WithPcm(PcmOnly))),
            cancel: cancel.clone(),
            supplier: None,
        }),
        _ => None,
    };
    Ok(MobileSupplier {
        reader: ReaderSupplier::new(renderer, video, audio),
        timeline,
        timeline_audio,
        gate: session.pause_gate(),
        cancel: cancel.clone(),
        failure: None,
    })
}

/// Runs `extractor` over the request on the calling thread.
fn extract(
    session: &Alpha2,
    request: &ExtractRequest,
    extractor: &mut dyn Engine,
    (progress, cancel): (&ProgressReporter, &CancelToken),
) -> Result<Vec<alpha2_model::DataSet>, Alpha2Error> {
    let invalid = |error: &dyn std::fmt::Display| Alpha2Error::invalid(error.to_string());
    let project = Project::from_json(&request.project_json).map_err(|error| invalid(&error))?;
    let run_request: RunRequest =
        serde_json::from_str(&request.request_json).map_err(|error| invalid(&error))?;
    let descriptor = extractor.describe().clone();
    let made_from: Option<MediaFingerprint> = request
        .made_from_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|error| invalid(&error))?;
    let renderer = CpuRenderer::new(crate::export::plugin_draw_threads());
    let mut supplier = open_supplier(
        session,
        &renderer,
        &MediaInputs {
            project: &project,
            input: &run_request.input,
            descriptor_input: &descriptor.input,
            assets: &request.assets,
            frames: &request.frames,
            resources: &request.resources,
            effect_assets: &request.effect_assets,
            effects_json: request.effects_json.as_deref(),
            pcm_audio_fallback: false,
        },
        cancel,
    )?;
    run(
        &project,
        run_request,
        extractor,
        &mut supplier,
        made_from.as_ref(),
        &mut |session| {
            progress.report(session.stage(), session.progress(), cancel);
            if cancel.is_cancelled() {
                return Err(DriveError::Stopped("cancelled".into()));
            }
            Ok(())
        },
    )
    .map_err(|error| match error {
        RunError::Request(error) => Alpha2Error::invalid(error.to_string()),
        RunError::Drive(DriveError::Extractor(error)) if error.code == Some("CANCELLED") => {
            Alpha2Error::Aborted
        }
        RunError::Drive(DriveError::Extractor(error)) => Alpha2Error::Failed {
            details: error
                .details
                .map(|details| serde_json::Value::Object(details).to_string()),
            code: error.code.unwrap_or("EXTRACTOR_FAILED").into(),
            reason: error.message,
        },
        RunError::Drive(DriveError::Session(error)) => Alpha2Error::Failed {
            details: None,
            code: "INVALID_EMIT".into(),
            reason: error.to_string(),
        },
        RunError::Drive(error) if cancel.is_cancelled() => {
            let _ = error;
            Alpha2Error::Aborted
        }
        RunError::Drive(DriveError::Supplier(message)) => supplier.take_error(message),
        RunError::Drive(error) => Alpha2Error::Failed {
            details: None,
            code: "ALPHA2_ERROR".into(),
            reason: error.to_string(),
        },
    })
}

/// The extractor a run uses, made on the run's thread.
/// Makes the run's extractor; the token is the handle's cancel.
type MakeExtractor = Box<dyn FnOnce(&CancelToken) -> Result<RunExtractor, Alpha2Error> + Send>;

pub(crate) trait Run: Engine {
    /// What its data records as `made_by.plugin`, read once the run has ended.
    fn made_by(&self) -> Option<alpha2_model::MadeByPlugin> {
        None
    }
}

impl Run for Foreign {}

pub(crate) struct RunExtractor {
    pub(crate) extractor: Box<dyn Run>,
}

impl Alpha2 {
    /// Checks the request and runs it on a library thread with the extractor `make` builds there.
    pub(crate) fn start_extraction(
        self: Arc<Self>,
        request: ExtractRequest,
        make: MakeExtractor,
        progress: Option<Arc<dyn RunProgress>>,
    ) -> Result<Arc<ExtractionHandle>, Alpha2Error> {
        let problems = crate::session::project_problems(&request.project_json);
        if !problems.is_empty() {
            return Err(Alpha2Error::InvalidInput { problems });
        }
        let handle = Arc::new(ExtractionHandle {
            job: Job::new("extraction"),
            gate: self.pause_gate(),
        });
        let cancel = handle.job.cancel_token().clone();
        let reporter = ProgressReporter::new(progress);
        handle.job.spawn("alpha2-extract", move || {
            let mut built = make(&cancel)?;
            let ran = extract(&self, &request, &mut *built.extractor, (&reporter, &cancel));
            let mut sets = match reporter.failure().map_or(ran, Err) {
                Ok(sets) => sets,
                Err(error) => {
                    built.extractor.discard();
                    return Err(error);
                }
            };
            let plugin = built.extractor.made_by();
            for set in &mut sets {
                if let (Some(plugin), Some(made_by)) = (&plugin, &mut set.made_by) {
                    made_by.plugin = Some(plugin.clone());
                }
            }
            match serde_json::to_string(&sets) {
                Ok(json) => Ok(json),
                Err(error) => {
                    built.extractor.discard();
                    Err(Alpha2Error::Failed {
                        details: None,
                        code: "INTERNAL".into(),
                        reason: error.to_string(),
                    })
                }
            }
        })?;
        Ok(handle)
    }
}

/// A running extraction.
#[derive(uniffi::Object)]
pub struct ExtractionHandle {
    job: Arc<Job<String>>,
    gate: Arc<crate::session::PauseGate>,
}

#[uniffi::export]
impl ExtractionHandle {
    /// Stops the extraction between steps, after which [`Self::outcome`] fails with
    /// [`Alpha2Error::Aborted`] for the caller.
    pub fn cancel(&self) {
        self.job.cancel_token().cancel();
        self.gate.wake();
    }

    /// Whether the extraction has finished, succeeded or not.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.job.is_finished()
    }

    /// The data sets, as JSON, once the extraction finishes.
    ///
    /// # Errors
    /// The extraction's failure (`EXTRACTOR_FAILED`, `INVALID_EMIT`, ...);
    /// [`Alpha2Error::Aborted`] after [`Self::cancel`]; `INTERNAL` when the extraction thread
    /// panicked; [`Alpha2Error::InvalidInput`] when the outcome was already taken.
    pub async fn outcome(&self) -> Result<String, Alpha2Error> {
        self.job.outcome().await
    }
}

#[uniffi::export]
impl Alpha2 {
    /// Starts `extractor` over `request` on a library thread; the extractor and `progress` are
    /// called there.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for an invalid project. Later failures are what
    /// [`ExtractionHandle::outcome`] returns.
    #[uniffi::method(default(progress = None))]
    pub fn extract(
        self: Arc<Self>,
        request: ExtractRequest,
        extractor: Arc<dyn Extractor>,
        progress: Option<Arc<dyn RunProgress>>,
    ) -> Result<Arc<ExtractionHandle>, Alpha2Error> {
        let descriptor: Descriptor = serde_json::from_str(&extractor.describe())
            .map_err(|error| Alpha2Error::invalid(format!("invalid descriptor: {error}")))?;
        self.start_extraction(
            request,
            Box::new(move |_| {
                Ok(RunExtractor {
                    extractor: Box::new(Foreign {
                        extractor,
                        descriptor,
                    }),
                })
            }),
            progress,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;
    use std::time::Duration;

    use alpha2_container::Packet;
    use alpha2_host_media::video_stream::{
        BackendError, BackendKind, Poll, Submit, VideoBackends, VideoDecodeBackend,
    };
    use alpha2_render::RenderSize;

    use super::*;
    use crate::session::{EngineConfig, RendererMode};

    /// Runs `body` on a thread and fails when it has not returned within `seconds`.
    fn within<R: Send + 'static>(seconds: u64, body: impl FnOnce() -> R + Send + 'static) -> R {
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(body());
        });
        wait.recv_timeout(Duration::from_secs(seconds))
            .expect("returned in time")
    }

    fn at(frame: i64) -> MediaTime {
        MediaTime::from_ticks(frame * 4000)
    }

    /// Answers each time with a frame as wide as its position in the run, until `fail_at`.
    fn frames_until(
        fail_at: usize,
    ) -> impl FnOnce(
        std::sync::mpsc::IntoIter<(usize, i64)>,
        FrameSink<'_>,
    ) -> Result<(), Alpha2Error>
    + Send
    + 'static {
        move |times, sink| {
            for (index, (key, time)) in times.enumerate() {
                if index == fail_at {
                    return Err(Alpha2Error::invalid("the renderer broke"));
                }
                let width = u32::try_from(index).expect("small") + 1;
                sink(
                    key,
                    Ok((
                        MediaTime::from_ticks(time),
                        RenderSize { width, height: 1 },
                        vec![255; width as usize * 4],
                    )),
                )?;
            }
            Ok(())
        }
    }

    #[test]
    fn a_renderer_that_fails_before_it_pulls_answers_with_its_error() {
        let answer = within(10, || {
            let frames = TimelineFrames::start_with(|_times, _sink| {
                Err(Alpha2Error::invalid(
                    "effect resource look has no asset path",
                ))
            })
            .expect("started");
            frames.frame(at(0)).map(|_| ())
        });
        let error = answer.expect_err("fails");
        assert!(
            error
                .to_string()
                .contains("effect resource look has no asset path"),
            "{error}"
        );
    }

    #[test]
    fn a_renderer_that_fails_after_a_frame_answers_the_frame_then_its_error() {
        let answers = within(10, || {
            let frames = TimelineFrames::start_with(frames_until(1)).expect("started");
            [
                frames.frame(at(0)),
                frames.frame(at(1)),
                frames.frame(at(2)),
            ]
            .map(|answer| {
                answer
                    .map(|frame| frame.width)
                    .map_err(|error| error.to_string())
            })
        });
        assert_eq!(answers[0], Ok(1));
        let failure = answers[1].clone().expect_err("fails");
        assert!(failure.contains("the renderer broke"), "{failure}");
        assert_eq!(
            answers[2],
            Err("the timeline renderer has stopped".to_owned())
        );
    }

    #[test]
    fn frames_come_back_in_order_at_the_times_asked_for() {
        let answers = within(10, || {
            let frames = TimelineFrames::start_with(frames_until(usize::MAX)).expect("started");
            (0..3)
                .map(|index| {
                    let frame = frames.frame(at(index)).expect("frame");
                    (frame.pts, frame.width)
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(answers, [(at(0), 1), (at(1), 2), (at(2), 3)]);
    }

    #[test]
    fn a_panicking_renderer_answers_with_internal() {
        let answer = within(10, || {
            let frames = TimelineFrames::start_with(|_times, _sink| panic!("render broke"))
                .expect("started");
            frames.frame(at(0)).map(|_| ())
        });
        let error = answer.expect_err("fails");
        assert_eq!(error.code(), "INTERNAL");
        assert!(error.to_string().contains("render broke"), "{error}");
    }

    #[test]
    fn dropping_the_frames_unasked_ends_the_renderer() {
        let (ended, end) = std::sync::mpsc::channel();
        let frames = TimelineFrames::start_with(move |times, _sink| {
            let pulled = times.count();
            let _ = ended.send(pulled);
            Ok(())
        })
        .expect("started");
        drop(frames);
        assert_eq!(end.recv_timeout(Duration::from_secs(10)), Ok(0));
    }

    const RED_PROJECT: &str = r#"{"schema_version":1,"id":"p","name":"P",
        "settings":{"width":320,"height":180,"frame_rate":{"num":30,"den":1},"sample_rate":48000},
        "sources":[{"id":"red","kind":"generated","generator":{"type":"fill",
          "paint":{"type":"solid","color":{"red":1,"green":0,"blue":0,"alpha":1}}}}],
        RESOURCES
        "timeline":{"tracks":[{"id":"t","name":"T","kind":"video","clips":[{"id":"c",
          "source_id":"red","timeline_range":{"start":0,"end":40000},
          "source_range":{"start":0,"end":40000}}]}]}}"#;

    const MEAN_REQUEST: &str = r#"{"extractor":"com.example.mean","version":1,
        "input":{"from":"timeline","range":{"start":0,"end":40000},"size":64,
          "frame_rate":{"num":30,"den":1}},
        "outputs":{"red":"redness"}}"#;

    /// Emits each frame's mean red; cancels `handle` from its first frame when it is set.
    #[derive(Default)]
    struct Mean {
        cancel: OnceLock<Arc<ExtractionHandle>>,
        frames: std::sync::atomic::AtomicUsize,
    }

    impl Extractor for Mean {
        fn describe(&self) -> String {
            r#"{"id":"com.example.mean","version":1,
                "input":{"media":"video","from":["timeline"],"format":"rgba8"},
                "outputs":[{"name":"red","kind":"scalars","channels":["r"]}]}"#
                .into()
        }

        fn begin(&self, _context_json: String) -> Result<(), ExtractorFailure> {
            Ok(())
        }

        fn pass(&self, _pass: u32, _backward: bool) -> Result<(), ExtractorFailure> {
            Ok(())
        }

        fn video(&self, frame: ExtractVideoFrame) -> Result<String, ExtractorFailure> {
            self.frames
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(handle) = self.cancel.get() {
                handle.cancel();
            }
            let red = frame.data.iter().step_by(4).map(|&value| f64::from(value));
            let pixels = f64::from(u32::try_from(frame.data.len() / 4).expect("small"));
            let mean = red.sum::<f64>() / pixels / 255.0;
            Ok(format!(
                r#"[{{"output":"red","time":{},"values":[{mean}]}}]"#,
                frame.time
            ))
        }

        fn audio(&self, _block: ExtractAudioBlock) -> Result<String, ExtractorFailure> {
            Ok("[]".into())
        }

        fn end(&self) -> Result<String, ExtractorFailure> {
            Ok("[]".into())
        }
    }

    fn engine() -> Arc<Alpha2> {
        Alpha2::new(EngineConfig {
            renderer: RendererMode::Cpu,
            ..EngineConfig::default()
        })
    }

    fn request(resources: &str) -> ExtractRequest {
        ExtractRequest {
            project_json: RED_PROJECT.replace("RESOURCES", resources),
            request_json: MEAN_REQUEST.into(),
            assets: HashMap::new(),
            made_from_json: None,
            effects_json: None,
            effect_assets: HashMap::new(),
            frames: HashMap::new(),
            resources: HashMap::new(),
        }
    }

    fn outcome(handle: Arc<ExtractionHandle>) -> Result<String, Alpha2Error> {
        within(60, move || pollster::block_on(handle.outcome()))
    }

    #[test]
    fn a_timeline_extraction_reads_every_frame() {
        let handle = engine()
            .extract(request(""), Arc::new(Mean::default()), None)
            .expect("started");
        let sets = outcome(handle).expect("data");
        assert!(
            sets.contains(r#""values":[1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0]"#),
            "{sets}"
        );
    }

    #[test]
    fn a_timeline_whose_effect_resource_has_no_asset_fails_with_the_reason() {
        let resources =
            r#""effect_resources":[{"id":"look","kind":"lut3d","locator":"look.cube"}],"#;
        let handle = engine()
            .extract(request(resources), Arc::new(Mean::default()), None)
            .expect("started");
        let error = outcome(handle).expect_err("fails");
        assert_eq!(error.code(), "MISSING_INPUT");
        assert!(
            error
                .to_string()
                .contains("effect resource look has no asset path"),
            "{error}"
        );
    }

    #[test]
    fn a_cancel_during_a_timeline_extraction_aborts_it() {
        let extractor = Arc::new(Mean::default());
        let handle = engine()
            .extract(
                request(""),
                Arc::clone(&extractor) as Arc<dyn Extractor>,
                None,
            )
            .expect("started");
        // The run may already be past its first frame; a cancel from there on still aborts it.
        let _ = extractor.cancel.set(Arc::clone(&handle));
        let outcome = outcome(handle);
        assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
        assert!(
            extractor.frames.load(std::sync::atomic::Ordering::SeqCst) < 10,
            "the run stopped early"
        );
    }

    #[test]
    fn the_surface_table_timeline_digest_hashes_as_pinned() {
        let (found, pinned) =
            crate::extract_cases::client_case_hash(&engine(), "digest-timeline-cpu").expect("data");
        assert_eq!(found, pinned);
    }

    #[test]
    fn a_timeline_extraction_draws_an_image_sequence_source() {
        let table = crate::extract_cases::table();
        let case = crate::extract_cases::case(&table, "digest-timeline-cpu");
        let project = serde_json::json!({
            "schema_version": 1, "id": "sequence", "name": "Sequence",
            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
            "sources": [{"id": "seq", "locator": "sequence://frames", "kind": "video", "provider": {
                "format": "image_sequence", "frames": ["f1", "f2"], "frame_rate": {"num": 10, "den": 1}
            }}],
            "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
                {"id": "a", "source_id": "seq",
                 "timeline_range": {"start": 0, "end": 24_000},
                 "source_range": {"start": 0, "end": 24_000}}
            ]}]}
        });
        let frame = |name: &str| {
            crate::extract_cases::tests_dir()
                .join("corpus/extensions")
                .join(name)
                .to_string_lossy()
                .into_owned()
        };
        let request = ExtractRequest {
            project_json: project.to_string(),
            request_json: case["request"].to_string(),
            frames: HashMap::from([(
                "seq".to_owned(),
                vec![frame("sequence_0007.png"), frame("sequence_0008.png")],
            )]),
            ..ExtractRequest::default()
        };
        let extractor = Arc::new(crate::extract_cases::Digest::new(&case));
        let handle = engine()
            .extract(request, Arc::clone(&extractor) as Arc<dyn Extractor>, None)
            .expect("started");
        let outcome = crate::extract_cases::settled(handle, 120);
        assert!(outcome.is_ok(), "{outcome:?}");
        assert!(extractor.frames.load(std::sync::atomic::Ordering::SeqCst) > 0);
    }

    #[test]
    fn an_audio_extractor_over_the_timeline_runs() {
        for name in ["digest-timeline-audio", "digest-timeline-audio-tap"] {
            let (found, pinned) =
                crate::extract_cases::client_case_hash(&engine(), name).expect("data");
            assert_eq!(found, pinned, "{name}");
        }
    }

    #[test]
    fn params_the_schema_forbids_are_refused() {
        use crate::extract_cases::{Digest, case, request, settled, table};
        let table = table();
        let mut case = case(&table, "digest-timeline-audio");
        case["extractor"]["client"]["params_schema"] = serde_json::json!({
            "type": "object", "properties": {}, "additionalProperties": false
        });
        let mut refused = request(&table, &case);
        let mut parsed: serde_json::Value =
            serde_json::from_str(&refused.request_json).expect("request");
        parsed["params"] = serde_json::json!({ "gian": 1 });
        refused.request_json = parsed.to_string();
        let handle = engine()
            .extract(refused, Arc::new(Digest::new(&case)), None)
            .expect("started");
        let error = settled(handle, 60).expect_err("refused");
        assert_eq!(error.code(), "INVALID_INPUT");
        assert!(
            error
                .to_string()
                .contains("invalid params: params.gian is not allowed"),
            "{error}"
        );
    }

    #[test]
    fn an_unknown_node_is_refused_before_anything_is_decoded() {
        use crate::extract_cases::{Digest, case, request, settled, table};
        let table = table();
        let case = case(&table, "timeline-audio-unknown-node");
        let mut request = request(&table, &case);
        for path in request.assets.values_mut() {
            *path = "/nowhere/speech.wav".into();
        }
        let handle = engine()
            .extract(request, Arc::new(Digest::new(&case)), None)
            .expect("started");
        match settled(handle, 60) {
            Err(Alpha2Error::InvalidInput { problems }) => {
                assert!(problems[0].contains("unknown bus drums"), "{problems:?}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// The plugin entry point over the repository's digest plugin, packed here for this machine.
    #[cfg(all(
        feature = "plugins",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    #[test]
    fn the_surface_table_plugin_timeline_digest_hashes_as_pinned() {
        use crate::extract_cases::{case, request, settled, table, tests_dir};
        let table = table();
        let case = case(&table, "plugin-digest-timeline-cpu");
        let dir = alpha2_test_support::scratch_dir("mobile-plugin");
        let (manifest, sha256) = alpha2_test_support::extract::pack_plugin(
            &tests_dir().join(".."),
            &dir,
            case["extractor"]["plugin"].as_str().expect("plugin"),
        );
        let plugin = crate::Plugin::load(
            manifest.to_string_lossy().into_owned(),
            sha256,
            HashMap::new(),
        )
        .expect("the plugin loads");
        let handle = engine()
            .extract_plugin(request(&table, &case), plugin, None)
            .expect("started");
        let sets: serde_json::Value =
            serde_json::from_str(&settled(handle, 120).expect("data")).expect("json");
        assert_eq!(
            alpha2_test_support::extract::data_hash(&sets),
            case["sha256"].as_str().expect("sha256")
        );
    }

    /// The supplied fixture, packed here, over the files an app names for its slots.
    #[cfg(all(
        feature = "plugins",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    fn supplied_run(
        supplied: &[(&str, std::path::PathBuf)],
        read: &[&str],
    ) -> Result<serde_json::Value, Alpha2Error> {
        use crate::extract_cases::{case, request, settled, table, tests_dir};
        let table = table();
        let mut case = case(&table, "plugin-digest-timeline-cpu");
        case["request"]["extractor"] = serde_json::json!("alpha2.test.supplied");
        case["request"]["outputs"] = serde_json::json!({ "files": "files" });
        case["request"]["params"] = serde_json::json!({ "read": read });
        let dir = alpha2_test_support::scratch_dir("mobile-supplied");
        let (manifest, sha256) = alpha2_test_support::extract::pack_plugin(
            &tests_dir().join(".."),
            &dir,
            "plugins/fixtures/supplied",
        );
        let plugin = crate::Plugin::load(
            manifest.to_string_lossy().into_owned(),
            sha256,
            supplied
                .iter()
                .map(|(slot, path)| ((*slot).to_owned(), path.to_string_lossy().into_owned()))
                .collect(),
        )?;
        let handle = engine().extract_plugin(request(&table, &case), plugin, None)?;
        let sets = settled(handle, 120)?;
        Ok(serde_json::from_str(&sets).expect("json"))
    }

    #[cfg(all(
        feature = "plugins",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    #[test]
    fn an_app_fills_resource_slots_and_its_data_records_what_was_read() {
        let dir = alpha2_test_support::scratch_dir("mobile-slots");
        std::fs::create_dir_all(dir.join("extra")).expect("dir");
        std::fs::write(dir.join("model.bin"), b"\x01\x02w").expect("model");
        std::fs::write(dir.join("extra/a.txt"), b"alpha").expect("file");
        let sets = supplied_run(
            &[
                ("model", dir.join("model.bin")),
                ("extra", dir.join("extra")),
            ],
            &["model", "extra/a.txt"],
        )
        .expect("data");
        let words = sets[0]["words"]
            .as_array()
            .expect("words")
            .iter()
            .map(|word| word["text"].as_str().expect("text").to_owned())
            .collect::<Vec<_>>();
        assert_eq!(words, ["model 3 010277", "extra/a.txt 5 616c706861"]);
        let plugin = &sets[0]["made_by"]["plugin"];
        assert_eq!(
            plugin["supplied"].as_array().map(|files| files
                .iter()
                .map(|file| file["name"].clone())
                .collect::<Vec<_>>()),
            Some(vec![
                serde_json::json!("extra/a.txt"),
                serde_json::json!("model")
            ])
        );
        assert_eq!(plugin["manifest_sha256"].as_str().map(str::len), Some(64));
        match supplied_run(&[], &[]) {
            Err(Alpha2Error::Failed { code, details, .. }) => {
                assert_eq!(code, "PLUGIN_RESOURCE_INVALID");
                let details: serde_json::Value =
                    serde_json::from_str(details.as_deref().expect("details")).expect("json");
                assert_eq!(
                    details,
                    serde_json::json!({ "slot": "model", "reason": "missing" })
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_extractor_whose_making_panics_settles_as_internal() {
        let handle = engine()
            .start_extraction(request(""), Box::new(|_| panic!("no extractor")), None)
            .expect("started");
        match outcome(handle) {
            Err(Alpha2Error::Failed { code, reason, .. }) => {
                assert_eq!(code, "INTERNAL");
                assert!(reason.contains("no extractor"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn extractor_error_details_survive_as_json_in_alpha2_error() {
        struct Detailed(Descriptor);
        impl Engine for Detailed {
            fn describe(&self) -> &Descriptor {
                &self.0
            }

            fn begin(&mut self, _context: &RunContext) -> Result<(), ExtractorError> {
                let mut details = serde_json::Map::new();
                details.insert("slot".into(), serde_json::json!("weights"));
                details.insert("reason".into(), serde_json::json!("corrupt"));
                Err(
                    ExtractorError::with_code("PLUGIN_RESOURCE_INVALID", "bad resource")
                        .with_details(details),
                )
            }

            fn pass(&mut self, _pass: &PassInfo) -> Result<(), ExtractorError> {
                Ok(())
            }

            fn video(
                &mut self,
                _frame: &VideoInput,
                _out: &mut Emitter,
            ) -> Result<(), ExtractorError> {
                Ok(())
            }

            fn audio(
                &mut self,
                _block: &AudioInput,
                _out: &mut Emitter,
            ) -> Result<(), ExtractorError> {
                Ok(())
            }

            fn end(&mut self, _out: &mut Emitter) -> Result<(), ExtractorError> {
                Ok(())
            }
        }
        impl Run for Detailed {}

        let descriptor: Descriptor = serde_json::from_str(&Mean::default().describe()).expect("d");
        let handle = engine()
            .start_extraction(
                request(""),
                Box::new(move |_| {
                    Ok(RunExtractor {
                        extractor: Box::new(Detailed(descriptor)),
                    })
                }),
                None,
            )
            .expect("started");
        match outcome(handle) {
            Err(Alpha2Error::Failed {
                code,
                reason,
                details,
            }) => {
                assert_eq!(code, "PLUGIN_RESOURCE_INVALID");
                assert_eq!(reason, "bad resource");
                let parsed: serde_json::Value =
                    serde_json::from_str(details.as_deref().expect("details")).expect("json");
                assert_eq!(
                    parsed,
                    serde_json::json!({ "slot": "weights", "reason": "corrupt" })
                );
            }
            other => panic!("{other:?}"),
        }
    }

    mod flat_gray {
        use alpha2_container::{Packet, TrackInfo};
        use alpha2_host_media::audio_stream::{AudioBackends, AudioDecodeBackend};
        use alpha2_host_media::encode::{
            AudioEncodeBackend, AudioEncodeConfig, AudioEncoders, VideoEncodeBackend,
            VideoEncodeConfig, VideoEncoders,
        };
        use alpha2_host_media::video_stream::{
            BackendError, BackendFrame, BackendImage, BackendKind, Poll, Submit, VideoBackends,
            VideoDecodeBackend,
        };
        use alpha2_media::{EncodeError, Plane, YuvFormat};

        pub const LUMA: u8 = 64;

        pub struct Media;

        impl VideoBackends for Media {
            fn open(
                &self,
                track: &TrackInfo,
                kind: BackendKind,
            ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
                let video = track.video.as_ref().expect("a video track");
                Ok(Box::new(Session {
                    kind,
                    size: (video.width, video.height),
                    out: std::collections::VecDeque::new(),
                    ended: false,
                }))
            }
        }

        impl AudioBackends for Media {
            fn open(
                &self,
                _track: &TrackInfo,
            ) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
                Err(BackendError::Unsupported("no audio decoders".into()))
            }
        }

        impl VideoEncoders for Media {
            fn open(
                &self,
                _config: &VideoEncodeConfig,
            ) -> Result<Box<dyn VideoEncodeBackend>, EncodeError> {
                Err(EncodeError::Adapter("no video encoder".into()))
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

        struct Session {
            kind: BackendKind,
            size: (u32, u32),
            out: std::collections::VecDeque<i64>,
            ended: bool,
        }

        fn plane(value: u8, width: u32, height: u32) -> Plane {
            let len = usize::try_from(width * height).expect("small");
            Plane {
                bytes: bytes::Bytes::from(vec![value; len]),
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
                self.out.push_back(packet.pts);
                Ok(Submit::Accepted)
            }

            fn receive(&mut self, _wait: bool) -> Result<Poll, BackendError> {
                let Some(pts) = self.out.pop_front() else {
                    return Ok(if self.ended {
                        Poll::Drained
                    } else {
                        Poll::Pending
                    });
                };
                let (width, height) = self.size;
                let (half_width, half_height) = (width.div_ceil(2), height.div_ceil(2));
                Ok(Poll::Frame(BackendFrame {
                    pts,
                    image: BackendImage::Cpu {
                        format: YuvFormat::I420,
                        planes: vec![
                            plane(LUMA, width, height),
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

            fn presentation_order(&self) -> bool {
                true
            }

            fn finish_input(&mut self) -> Result<(), BackendError> {
                self.ended = true;
                Ok(())
            }

            fn flush(&mut self) -> Result<(), BackendError> {
                self.ended = false;
                self.out.clear();
                Ok(())
            }
        }
    }

    #[derive(Default)]
    struct FirstRed(std::sync::Mutex<Vec<u8>>);

    impl Extractor for FirstRed {
        fn describe(&self) -> String {
            r#"{"id":"com.example.first","version":1,
                "input":{"media":"video","from":["source"],"format":"rgba8"},
                "outputs":[{"name":"red","kind":"scalars","channels":["r"]}]}"#
                .into()
        }

        fn begin(&self, _context_json: String) -> Result<(), ExtractorFailure> {
            Ok(())
        }

        fn pass(&self, _pass: u32, _backward: bool) -> Result<(), ExtractorFailure> {
            Ok(())
        }

        fn video(&self, frame: ExtractVideoFrame) -> Result<String, ExtractorFailure> {
            self.0.lock().expect("lock").push(frame.data[0]);
            Ok("[]".into())
        }

        fn audio(&self, _block: ExtractAudioBlock) -> Result<String, ExtractorFailure> {
            Ok("[]".into())
        }

        fn end(&self) -> Result<String, ExtractorFailure> {
            Ok("[]".into())
        }
    }

    fn gray_engine() -> Arc<Alpha2> {
        engine_with(Arc::new(flat_gray::Media))
    }

    fn engine_with(video_decoders: Arc<dyn VideoBackends>) -> Arc<Alpha2> {
        let media = Arc::new(flat_gray::Media);
        let platform = crate::platform::MediaPlatform {
            name: "test",
            media: crate::export::MediaBackends {
                video_decoders,
                audio_decoders: media.clone(),
                video_encoders: media.clone(),
                audio_encoders: media,
            },
            video_codecs: Vec::new,
            audio_codecs: Vec::new,
        };
        Alpha2::with_platform(
            EngineConfig {
                renderer: RendererMode::Cpu,
                ..EngineConfig::default()
            },
            Arc::new(platform),
        )
    }

    fn extract_source(
        engine: &Arc<Alpha2>,
        color: Option<alpha2_media::ColorMetadata>,
        extractor: &Arc<FirstRed>,
        progress: Option<Arc<dyn RunProgress>>,
    ) -> Arc<ExtractionHandle> {
        let mut project = serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 320, "height": 180, "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48000 },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
            "timeline": { "tracks": [] }
        });
        if let Some(color) = color {
            project["sources"][0]["color_metadata"] = serde_json::to_value(color).expect("color");
        }
        let file = crate::extract_cases::tests_dir().join("corpus/h264-bt709-copy.mp4");
        let request = ExtractRequest {
            project_json: project.to_string(),
            request_json: r#"{"extractor":"com.example.first","version":1,
                "input":{"from":"source","source_id":"v","range":{"start":0,"end":40000},
                  "size":64},
                "outputs":{"red":"red"}}"#
                .into(),
            assets: HashMap::from([("v".to_owned(), file.to_string_lossy().into_owned())]),
            frames: HashMap::new(),
            resources: HashMap::new(),
            made_from_json: None,
            effects_json: None,
            effect_assets: HashMap::new(),
        };
        Arc::clone(engine)
            .extract(
                request,
                Arc::clone(extractor) as Arc<dyn Extractor>,
                progress,
            )
            .expect("started")
    }

    fn source_reds(color: Option<alpha2_media::ColorMetadata>) -> Vec<u8> {
        let extractor = Arc::new(FirstRed::default());
        outcome(extract_source(&gray_engine(), color, &extractor, None)).expect("data");
        let reds = extractor.0.lock().expect("lock").clone();
        assert!(!reds.is_empty(), "the source frames reach the extractor");
        reds
    }

    #[derive(Default)]
    struct HardwareOnly(std::sync::Mutex<Vec<BackendKind>>);

    impl VideoBackends for HardwareOnly {
        fn open(
            &self,
            track: &alpha2_container::TrackInfo,
            kind: BackendKind,
        ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
            self.0.lock().expect("lock").push(kind);
            match kind {
                BackendKind::Hardware => VideoBackends::open(&flat_gray::Media, track, kind),
                BackendKind::Software => Err(BackendError::Unsupported(
                    "the software decoder refuses this stream's parameter sets".into(),
                )),
            }
        }
    }

    struct BreaksMidRun;

    struct BreaksAfter {
        packets_left: usize,
        session: Box<dyn VideoDecodeBackend>,
    }

    impl VideoBackends for BreaksMidRun {
        fn open(
            &self,
            track: &alpha2_container::TrackInfo,
            kind: BackendKind,
        ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
            Ok(Box::new(BreaksAfter {
                packets_left: 4,
                session: VideoBackends::open(&flat_gray::Media, track, kind)?,
            }))
        }
    }

    impl VideoDecodeBackend for BreaksAfter {
        fn kind(&self) -> BackendKind {
            self.session.kind()
        }

        fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
            self.packets_left = self
                .packets_left
                .checked_sub(1)
                .ok_or_else(|| BackendError::Corrupt("a damaged picture".into()))?;
            self.session.submit(packet)
        }

        fn receive(&mut self, wait: bool) -> Result<Poll, BackendError> {
            self.session.receive(wait)
        }

        fn presentation_order(&self) -> bool {
            self.session.presentation_order()
        }

        fn finish_input(&mut self) -> Result<(), BackendError> {
            self.session.finish_input()
        }

        fn flush(&mut self) -> Result<(), BackendError> {
            self.session.flush()
        }
    }

    #[test]
    fn a_source_that_fails_mid_run_keeps_its_code() {
        let extractor = Arc::new(FirstRed::default());
        let engine = engine_with(Arc::new(BreaksMidRun));
        let error =
            outcome(extract_source(&engine, None, &extractor, None)).expect_err("a broken source");
        assert!(!extractor.0.lock().expect("lock").is_empty(), "mid-run");
        assert_eq!(error.code(), "MEDIA_DAMAGED", "{error}");
    }

    struct Pictures(std::sync::atomic::AtomicUsize);

    impl crate::FramesListener for Pictures {
        fn on_frame(&self, _frame: crate::FrameResult) -> Result<(), crate::ListenerFailure> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        fn on_failed(
            &self,
            index: u32,
            code: String,
            message: String,
        ) -> Result<(), crate::ListenerFailure> {
            panic!("{index}: {code}: {message}");
        }
    }

    #[test]
    fn a_source_only_the_hardware_reads_is_extracted_as_it_is_drawn() {
        let decoders = Arc::new(HardwareOnly::default());
        let engine = engine_with(decoders.clone());
        let project = serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 320, "height": 180, "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48000 },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
            "timeline": { "tracks": [] }
        })
        .to_string();
        let file = crate::extract_cases::tests_dir().join("corpus/hevc-main10-hlg.mp4");
        let assets = HashMap::from([("v".to_owned(), file.to_string_lossy().into_owned())]);

        let listener = Arc::new(Pictures(std::sync::atomic::AtomicUsize::new(0)));
        let drawn = engine
            .frames(
                crate::FramesRequest {
                    project_json: project.clone(),
                    assets: assets.clone(),
                    from: crate::FramesFrom::Source {
                        source_id: "v".into(),
                    },
                    size: 64,
                    entries: vec![crate::FrameEntry {
                        time_ticks: 4_000,
                        path: None,
                    }],
                    ..crate::FramesRequest::default()
                },
                listener.clone(),
            )
            .expect("started");
        pollster::block_on(drawn.outcome()).expect("control: it is drawn");
        assert_eq!(listener.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            std::mem::take(&mut *decoders.0.lock().expect("lock")),
            [BackendKind::Hardware]
        );

        let extractor = Arc::new(FirstRed::default());
        let handle = engine
            .extract(
                ExtractRequest {
                    project_json: project,
                    request_json: r#"{"extractor":"com.example.first","version":1,
                        "input":{"from":"source","source_id":"v","range":{"start":0,"end":48000},
                          "size":64},
                        "outputs":{"red":"red"}}"#
                        .into(),
                    assets,
                    ..ExtractRequest::default()
                },
                Arc::clone(&extractor) as Arc<dyn Extractor>,
                None,
            )
            .expect("started");
        outcome(handle).expect("it is extracted");
        assert_eq!(
            *decoders.0.lock().expect("lock"),
            [BackendKind::Software, BackendKind::Hardware]
        );
    }

    #[test]
    fn a_source_extraction_reads_frames_with_the_declared_color() {
        let declared = source_reds(Some(alpha2_media::ColorMetadata {
            range: alpha2_media::ColorRange::Full,
            ..alpha2_media::ColorMetadata::UNDECLARED
        }));
        assert!(
            declared
                .iter()
                .all(|&red| red.abs_diff(flat_gray::LUMA) <= 2),
            "full range keeps the gray: {declared:?}"
        );
    }

    #[test]
    fn an_undeclared_source_extraction_reads_frames_with_the_frame_tags() {
        let reds = source_reds(None);
        assert!(
            reds.iter().all(|&red| red < flat_gray::LUMA - 4),
            "limited range stretches the gray down: {reds:?}"
        );
    }

    #[test]
    fn a_paused_engine_holds_a_source_extraction() {
        let engine = gray_engine();
        engine.pause();
        let extractor = Arc::new(FirstRed::default());
        let handle = extract_source(&engine, None, &extractor, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!handle.is_finished());
        assert_eq!(extractor.0.lock().expect("lock").len(), 0);
        engine.resume();
        outcome(handle).expect("data");
        assert!(!extractor.0.lock().expect("lock").is_empty());
    }

    #[test]
    fn a_cancel_ends_a_held_source_extraction() {
        let engine = gray_engine();
        engine.pause();
        let extractor = Arc::new(FirstRed::default());
        let handle = extract_source(&engine, None, &extractor, None);
        std::thread::sleep(std::time::Duration::from_millis(100));
        handle.cancel();
        let ended = outcome(handle);
        assert!(matches!(ended, Err(Alpha2Error::Aborted)), "{ended:?}");
        assert_eq!(extractor.0.lock().expect("lock").len(), 0);
    }

    #[derive(Default)]
    struct Events {
        events: std::sync::Mutex<Vec<crate::RunProgressEvent>>,
        most: Option<usize>,
    }

    impl RunProgress for Events {
        fn on_progress(
            &self,
            event: crate::RunProgressEvent,
        ) -> Result<(), crate::ProgressFailure> {
            let mut events = self.events.lock().expect("lock");
            events.push(event);
            if self.most.is_some_and(|most| events.len() >= most) {
                return Err(crate::ProgressFailure::Failed {
                    reason: "the app closed the page".into(),
                });
            }
            Ok(())
        }
    }

    #[test]
    fn an_extraction_reports_each_delivery() {
        let (progress, extractor) = (Arc::new(Events::default()), Arc::new(FirstRed::default()));
        let handle = extract_source(
            &gray_engine(),
            None,
            &extractor,
            Some(Arc::clone(&progress) as Arc<dyn RunProgress>),
        );
        let data = outcome(handle).expect("data");
        let report = |stage: &str, completed: u64, covered: u64| crate::RunProgressEvent {
            stage: stage.into(),
            pass: 0,
            completed,
            total: None,
            covered,
            span: 40_000,
        };
        let mut expected = vec![report("begin", 0, 0), report("pass", 0, 0)];
        expected.extend((0..4).map(|frame| report("pass", frame + 1, frame * 12_000)));
        expected.push(report("end", 4, 40_000));
        assert_eq!(*progress.events.lock().expect("lock"), expected);
        let unheard = extract_source(&gray_engine(), None, &extractor, None);
        assert_eq!(outcome(unheard).expect("data"), data);
    }

    #[test]
    fn a_failing_progress_callback_ends_the_extraction() {
        let progress = Arc::new(Events {
            most: Some(4),
            ..Events::default()
        });
        let extractor = Arc::new(FirstRed::default());
        let handle = extract_source(
            &gray_engine(),
            None,
            &extractor,
            Some(Arc::clone(&progress) as Arc<dyn RunProgress>),
        );
        let ended = outcome(handle);
        assert!(
            matches!(&ended, Err(Alpha2Error::Failed { code, reason, .. })
                if code == "PROGRESS_CALLBACK_FAILED" && reason.contains("closed the page")),
            "{ended:?}"
        );
        assert_eq!(progress.events.lock().expect("lock").len(), 4);
        assert_eq!(extractor.0.lock().expect("lock").len(), 2);
    }
}
