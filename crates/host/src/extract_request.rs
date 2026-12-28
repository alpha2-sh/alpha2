//! Serves the `extract` operation. The host runs the extraction session and its supplier, and the
//! client runs the extractor, one step at a time over protocol frames.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use alpha2_engine::extract::{
    AudioInput, Delivery, Direction, Emit, ExtractRequest, ExtractSession, FramePlace, Need,
    SessionError, Step, SuppliedAudio, SuppliedFrame, Supplier, VideoInput,
};
use alpha2_host_protocol::host_frames::Attachment;
use alpha2_media::CancelToken;
use alpha2_model::{MediaFingerprint, Project};
use alpha2_time::MediaTime;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::HostError;
use crate::PROTOCOL_VERSION;
use crate::error::HostPipelineError;
use crate::host::Host;
use crate::serve_io::Responder;
pub use alpha2_host_protocol::requests::{ExtractHostRequest, PluginRequest};

/// How long a client may take to acknowledge a `pass`, `video` or `audio` step by default.
pub const DEFAULT_STEP_TIMEOUT: Duration = Duration::from_secs(60);

/// `serve`'s extraction flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtractOptions {
    /// How long a client may take to acknowledge a step; `None` waits forever.
    pub step_timeout: Option<Duration>,
    /// The most linear memory a wasm plugin may have.
    pub plugin_memory_bytes: u64,
    /// The longest one wasm plugin call may run.
    pub plugin_call_deadline: Duration,
    /// What the operator allows plugins, read once at start.
    pub plugins: &'static crate::plugin_policy::PluginPolicy,
}

impl ExtractOptions {
    /// The flags' defaults.
    pub const DEFAULT: Self = Self {
        step_timeout: Some(DEFAULT_STEP_TIMEOUT),
        plugin_memory_bytes: alpha2_host_plugins::DEFAULT_MEMORY_BYTES,
        plugin_call_deadline: alpha2_host_plugins::DEFAULT_CALL_DEADLINE,
        plugins: &crate::plugin_policy::DEFAULT_POLICY,
    };
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self::DEFAULT
    }
}

pub const MAX_EXTRACT_ACK_BYTES: usize = alpha2_model::MAX_PROJECT_JSON_BYTES;
const EXTRACT_ACK_CHANNEL_CAPACITY: usize = 4;

type AckMessage = Result<String, HostError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AckRouteOutcome {
    Delivered,
    TooLarge,
    Full,
    Unknown,
}

#[derive(Default)]
struct AckRoutes {
    routes: HashMap<String, SyncSender<AckMessage>>,
    closed: bool,
}

impl AckRoutes {
    fn register(&mut self, request_id: &str) -> Receiver<AckMessage> {
        let (sender, receiver) = std::sync::mpsc::sync_channel(EXTRACT_ACK_CHANNEL_CAPACITY);
        if !self.closed {
            self.routes.insert(request_id.to_owned(), sender);
        }
        receiver
    }

    fn route_ack(&self, request_id: &str, header: String) -> AckRouteOutcome {
        if header.len() > MAX_EXTRACT_ACK_BYTES {
            let bytes = header.len();
            drop(header);
            self.refuse(
                request_id,
                HostError::new(
                    "RESOURCE_LIMIT",
                    format!(
                        "extract.ack header is {bytes} bytes, more than the {MAX_EXTRACT_ACK_BYTES} allowed"
                    ),
                ),
            );
            return AckRouteOutcome::TooLarge;
        }
        let Some(route) = self.routes.get(request_id) else {
            return AckRouteOutcome::Unknown;
        };
        match route.try_send(Ok(header)) {
            Ok(()) => AckRouteOutcome::Delivered,
            Err(TrySendError::Full(_)) => AckRouteOutcome::Full,
            Err(TrySendError::Disconnected(_)) => AckRouteOutcome::Unknown,
        }
    }

    fn refuse(&self, request_id: &str, error: HostError) {
        if let Some(route) = self.routes.get(request_id) {
            let _ = route.try_send(Err(error));
        }
    }

    fn remove(&mut self, request_id: &str) {
        self.routes.remove(request_id);
    }

    fn close(&mut self) {
        self.closed = true;
        self.routes.clear();
    }
}

fn acks() -> &'static Mutex<AckRoutes> {
    static ACKS: OnceLock<Mutex<AckRoutes>> = OnceLock::new();
    ACKS.get_or_init(Mutex::default)
}

pub fn route_ack(request_id: &str, header: String) -> AckRouteOutcome {
    acks()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .route_ack(request_id, header)
}

pub fn refuse_ack(request_id: &str, error: HostError) {
    acks()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .refuse(request_id, error);
}

struct AckRoute(String);

impl Drop for AckRoute {
    fn drop(&mut self) {
        acks()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

pub fn close_ack_routes() {
    acks()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .close();
}

fn register(request_id: &str) -> (AckRoute, Receiver<AckMessage>) {
    let receiver = acks()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .register(request_id);
    (AckRoute(request_id.to_owned()), receiver)
}

/// One client acknowledgement.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ack {
    seq: u64,
    #[serde(default)]
    emits: Vec<Value>,
    #[serde(default)]
    error: Option<AckError>,
}

#[derive(Deserialize)]
struct AckError {
    message: String,
}

/// Sends steps and waits for their acknowledgements.
struct Client<'a> {
    out: &'a Responder,
    request_id: &'a str,
    acks: Receiver<AckMessage>,
    seq: u64,
    timeout: Option<Duration>,
    cancel: &'a CancelToken,
    waited: Duration,
}

impl Client<'_> {
    /// Sends `step` and returns the client's emits, refusing an error ack, a timeout or a cancel.
    fn step(
        &mut self,
        mut step: Value,
        attachments: Vec<Attachment>,
        timed: bool,
    ) -> Result<Vec<Emit>, HostError> {
        self.seq += 1;
        step["protocolVersion"] = json!(PROTOCOL_VERSION);
        step["type"] = json!("extract.step");
        step["requestId"] = json!(self.request_id);
        step["seq"] = json!(self.seq);
        let attachments = attachments.into_iter().map(Into::into).collect();
        self.out.send_with(&step, attachments)?;
        let started = Instant::now();
        let deadline = timed
            .then_some(self.timeout)
            .flatten()
            .map(|timeout| started + timeout);
        // The client's step, with no deadline of its own for `begin` and `end`.
        let _idle = crate::heartbeat::request_idle();
        loop {
            if self.cancel.is_cancelled() {
                return Err(HostError::new("CANCELLED", "the extraction was cancelled"));
            }
            let wait = deadline.map_or(Duration::from_millis(100), |deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(100))
            });
            match self.acks.recv_timeout(wait) {
                Ok(Ok(header)) => {
                    let ack: Ack = serde_json::from_str(&header).map_err(|error| {
                        HostError::new("INVALID_REQUEST", format!("invalid extract.ack: {error}"))
                    })?;
                    if ack.seq != self.seq {
                        continue;
                    }
                    self.waited += started.elapsed();
                    if let Some(error) = ack.error {
                        return Err(HostError::new(
                            "EXTRACTOR_FAILED",
                            format!("the extractor failed: {}", error.message),
                        ));
                    }
                    return ack
                        .emits
                        .iter()
                        .enumerate()
                        .map(|(index, emit)| {
                            alpha2_engine::extract::emit_from_json(emit)
                                .map_err(|reason| invalid_emit(index, &reason))
                        })
                        .collect();
                }
                Ok(Err(error)) => return Err(error),
                Err(RecvTimeoutError::Timeout) => {
                    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                        return Err(HostError::new(
                            "EXTRACTOR_TIMEOUT",
                            format!(
                                "the client did not acknowledge step {} within {} ms",
                                self.seq,
                                self.timeout.map_or(0, |timeout| timeout.as_millis())
                            ),
                        ));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(HostError::new(
                        "CANCELLED",
                        format!("the input ended before step {} was acknowledged", self.seq),
                    ));
                }
            }
        }
    }
}

pub(crate) fn invalid_emit(index: usize, reason: &str) -> HostError {
    HostError::new("INVALID_EMIT", format!("emit {index} is invalid: {reason}"))
        .with_details(json!({ "index": index, "reason": reason }))
}

fn emit_into(session: &mut ExtractSession, emits: &[Emit]) -> Result<(), HostError> {
    session.emit(emits).map_err(|error| match error {
        SessionError::InvalidEmit { index, reason } => invalid_emit(index, &reason),
        other => HostError::new("INVALID_EMIT", other.to_string()),
    })
}

fn progress_message(request_id: &str, session: &ExtractSession) -> Value {
    let mut message = alpha2_engine::extract::progress_json(session);
    message["protocolVersion"] = json!(PROTOCOL_VERSION);
    message["type"] = json!("progress");
    message["requestId"] = json!(request_id);
    message["phase"] = json!("extract");
    message
}

fn video_step(frame: VideoInput) -> (Value, Vec<Attachment>) {
    (
        json!({ "step": "video", "time": frame.time.ticks(), "width": frame.width, "height": frame.height, "format": frame.format }),
        vec![Attachment {
            kind: "application/octet-stream".to_owned(),
            bytes: frame.bytes,
        }],
    )
}

fn audio_step(block: &AudioInput) -> (Value, Vec<Attachment>) {
    let bytes = block
        .samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    (
        json!({ "step": "audio", "start": block.start.ticks(), "startSample": block.start_sample, "frames": block.frames, "rate": block.rate, "channels": block.channels }),
        vec![Attachment {
            kind: "application/octet-stream".to_owned(),
            bytes,
        }],
    )
}

/// Runs a client-side extractor's session over `supplier`, one step outstanding at a time.
#[allow(clippy::too_many_arguments)]
fn run_client(
    mut session: ExtractSession,
    supplier: &mut HostSupplier<'_>,
    out: &Responder,
    request_id: &str,
    timeout: Option<Duration>,
    cancel: &CancelToken,
) -> Result<(Vec<alpha2_model::DataSet>, Duration), HostError> {
    let (_route, acks) = register(request_id);
    let mut client = Client {
        out,
        request_id,
        acks,
        seq: 0,
        timeout,
        cancel,
        waited: Duration::ZERO,
    };
    out.send(&progress_message(request_id, &session))?;
    let begin = client.step(
        json!({ "step": "begin", "context": alpha2_engine::extract::client_context_json(&session.context()) }),
        Vec::new(),
        false,
    )?;
    emit_into(&mut session, &begin)?;
    loop {
        if cancel.is_cancelled() {
            return Err(HostError::new("CANCELLED", "the extraction was cancelled"));
        }
        match session.next() {
            Step::Need(need) => match &need {
                Need::SourceFrame { .. } | Need::TimelineFrame { .. } => {
                    extract_media_step();
                    match supplier
                        .frame(&need)
                        .map_err(|message| supplier.take_host_error(message))?
                    {
                        Some(frame) => session
                            .supply_video(frame)
                            .map_err(|error| HostError::new("INTERNAL", error.to_string()))?,
                        None => session
                            .supply_end()
                            .map_err(|error| HostError::new("INTERNAL", error.to_string()))?,
                    }
                }
                Need::SourceAudio { .. } | Need::TimelineAudio { .. } => {
                    extract_media_step();
                    let block = supplier
                        .audio(&need)
                        .map_err(|message| supplier.take_host_error(message))?;
                    session
                        .supply_audio(block)
                        .map_err(|error| HostError::new("INTERNAL", error.to_string()))?;
                }
            },
            Step::PassBoundary { pass, direction } => {
                out.send(&progress_message(request_id, &session))?;
                let direction = match direction {
                    Direction::Forward => "forward",
                    Direction::Backward => "backward",
                };
                let emits = client.step(
                    json!({ "step": "pass", "pass": pass, "direction": direction }),
                    Vec::new(),
                    true,
                )?;
                emit_into(&mut session, &emits)?;
            }
            Step::Deliver(delivery) => {
                let (step, attachments) = match delivery {
                    Delivery::Video(frame) => video_step(frame),
                    Delivery::Audio(block) => audio_step(&block),
                };
                let emits = client.step(step, attachments, true)?;
                emit_into(&mut session, &emits)?;
                out.send(&progress_message(request_id, &session))?;
            }
            Step::Done => break,
        }
    }
    out.send(&progress_message(request_id, &session))?;
    let end = client.step(json!({ "step": "end" }), Vec::new(), false)?;
    emit_into(&mut session, &end)?;
    let sets = session
        .finish()
        .map_err(|error| HostError::new("INVALID_EMIT", error.to_string()))?;
    Ok((sets, client.waited))
}

pub(crate) struct HostSupplier<'a> {
    pub(crate) reader: alpha2_host_pipeline::extract::ReaderSupplier<
        'a,
        alpha2_native::NativeDecoder,
        alpha2_native::NativeAudioDecoder,
    >,
    pub(crate) timeline: Option<TimelineFrames<'a>>,
    pub(crate) timeline_audio: Option<TimelineAudio>,
    pub(crate) last_error: Option<HostPipelineError>,
}

impl HostSupplier<'_> {
    fn stash(&mut self, error: HostPipelineError) -> String {
        let message = error.message.clone();
        self.last_error = Some(error);
        message
    }

    pub(crate) fn take_host_error(&mut self, fallback: String) -> HostError {
        self.last_error
            .take()
            .or_else(|| {
                self.reader
                    .take_failure()
                    .map(HostPipelineError::from_error)
            })
            .map_or_else(|| HostError::new("ALPHA2_ERROR", fallback), HostError::from)
    }
}

pub(crate) type TimelineAudio =
    alpha2_host_pipeline::timeline_audio::TimelineAudioSupplier<crate::audio::WindowedAudioSources>;

pub(crate) fn timeline_audio_failure(
    error: alpha2_host_pipeline::ProjectAudioError,
) -> HostPipelineError {
    use alpha2_host_pipeline::ProjectAudioError;
    use alpha2_host_pipeline::audio_windows::AudioWindowError;
    match error {
        ProjectAudioError::Sources(error) => match error.downcast::<AudioWindowError>() {
            Ok(error) => crate::audio::window_error(*error),
            Err(error) => HostPipelineError::new(error.to_string()),
        },
        ProjectAudioError::MissingSources(sources) => HostPipelineError::missing_input(format!(
            "the timeline's audio mix is missing sources: {sources:?}"
        )),
        ProjectAudioError::Engine(error) => HostPipelineError::from_error(error),
        other => HostPipelineError::new(other.to_string()),
    }
}

/// Timeline frames drawn through the host's still path.
pub(crate) struct TimelineFrames<'a> {
    pub(crate) host: &'a mut Host,
    pub(crate) project: String,
    pub(crate) assets: HashMap<String, alpha2_host_media::remote::SourceLocation>,
    pub(crate) effect_assets: HashMap<String, PathBuf>,
    pub(crate) effects: Vec<crate::protocol::EffectRequest>,
    pub(crate) canvas: (u32, u32),
}

impl TimelineFrames<'_> {
    fn frame(
        &mut self,
        time: MediaTime,
        size: u32,
        place: Option<&mut FramePlace<'_>>,
    ) -> Result<SuppliedFrame, HostPipelineError> {
        let (width, height) = alpha2_engine::extract::delivered_size(self.canvas, size);
        let project = crate::host::still_project(
            &self.project,
            Some(crate::protocol::StillSize { width, height }),
        )
        .map_err(|error| HostPipelineError::coded(error.code, error.message))?;
        let entry = crate::protocol::StillEntry {
            time: time.ticks(),
            output: None,
        };
        self.host.render_stills(
            &project,
            &self.assets,
            &self.effect_assets,
            self.effects.clone(),
            &[entry],
            false,
            alpha2_native::ExistingOutput::Refuse,
            &mut Vec::new(),
        )?;
        let png = std::mem::take(&mut self.host.reply_attachments)
            .pop()
            .ok_or_else(|| HostPipelineError::new("a still drew nothing"))?;
        let decoder = png::Decoder::new(std::io::Cursor::new(png.bytes));
        let mut reader = decoder
            .read_info()
            .map_err(|error| HostPipelineError::new(error.to_string()))?;
        let len = reader
            .output_buffer_size()
            .ok_or_else(|| HostPipelineError::new("an oversized still"))?;
        let packed = u64::from(width) * u64::from(height) * 4;
        let fits = reader.output_color_type() == (png::ColorType::Rgba, png::BitDepth::Eight)
            && (reader.info().width, reader.info().height) == (width, height)
            && u64::try_from(len).ok() == Some(packed);
        if let Some(buffer) = place.filter(|_| fits).and_then(|place| place.buffer(len)) {
            reader
                .next_frame(buffer)
                .map_err(|error| HostPipelineError::new(error.to_string()))?;
            return Ok(SuppliedFrame {
                pts: time,
                shown_from: time,
                width,
                height,
                rgba: Vec::new(),
            });
        }
        let mut rgba = vec![0; len];
        let info = reader
            .next_frame(&mut rgba)
            .map_err(|error| HostPipelineError::new(error.to_string()))?;
        rgba.truncate(info.buffer_size());
        Ok(SuppliedFrame {
            pts: time,
            shown_from: time,
            width,
            height,
            rgba,
        })
    }
}

impl Supplier for HostSupplier<'_> {
    fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
        match need {
            Need::TimelineFrame { time, size, .. } => {
                let result = self
                    .timeline
                    .as_mut()
                    .ok_or_else(|| HostPipelineError::new("no timeline renderer"))
                    .and_then(|timeline| timeline.frame(*time, *size, None));
                result.map(Some).map_err(|error| self.stash(error))
            }
            _ => self.reader.frame(need),
        }
    }

    fn frame_into(
        &mut self,
        need: &Need,
        place: &mut FramePlace<'_>,
    ) -> Result<Option<SuppliedFrame>, String> {
        match need {
            Need::TimelineFrame { time, size, .. } => {
                let result = self
                    .timeline
                    .as_mut()
                    .ok_or_else(|| HostPipelineError::new("no timeline renderer"))
                    .and_then(|timeline| timeline.frame(*time, *size, Some(place)));
                result.map(Some).map_err(|error| self.stash(error))
            }
            _ => self.reader.frame_into(need, place),
        }
    }

    fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
        match need {
            Need::TimelineAudio { .. } => {
                let result = self
                    .timeline_audio
                    .as_mut()
                    .ok_or_else(|| HostPipelineError::new("no timeline mixer"))
                    .and_then(|audio| audio.supply(need).map_err(timeline_audio_failure));
                result.map_err(|error| self.stash(error))
            }
            _ => self.reader.audio(need),
        }
    }
}

pub(crate) fn source_video_reader(
    project: &Project,
    id: &alpha2_media::SourceId,
    location: impl Into<alpha2_host_media::remote::SourceLocation>,
    cancel: &CancelToken,
) -> Result<alpha2_host_pipeline::extract::VideoReader<alpha2_native::NativeDecoder>, HostError> {
    let mut decoder = alpha2_native::NativeDecoder::open(location)
        .map_err(|error| HostError::from(HostPipelineError::from_error(error)))?;
    decoder.declare_color(project.declared_video_color(id));
    let slack = decoder.presentation_slack();
    Ok(alpha2_host_pipeline::extract::VideoReader::new(
        decoder,
        id.clone(),
        slack,
        cancel.clone(),
    ))
}

/// Answers an `extract` request with a client-side extractor.
///
/// # Errors
/// The session's refusal of the request, a supplier or protocol failure, or the extractor's.
pub fn handle(
    host: &mut Host,
    request: ExtractHostRequest,
    out: &Responder,
    options: ExtractOptions,
) -> Result<Value, HostError> {
    let assets = request.assets.clone();
    extract(host, request, out, options)
        .map_err(|error| crate::remote_media::name_source(error, &assets))
}

#[allow(clippy::too_many_lines)]
fn extract(
    host: &mut Host,
    request: ExtractHostRequest,
    out: &Responder,
    options: ExtractOptions,
) -> Result<Value, HostError> {
    let started = Instant::now();
    request.check()?;
    let ExtractHostRequest {
        request_id,
        project,
        assets,
        proxies,
        frames,
        resources,
        media,
        effect_assets,
        font_files,
        effects,
        request,
        descriptor,
        plugin,
        remote_content_hash,
        ..
    } = request;
    // Taken first, so a cancel also stops the plugin's fetch and calls.
    let cancel = crate::termination::export_cancel();
    // A plugin is fetched, checked and loaded before any media is read.
    let (descriptor, mut plugin) = match (descriptor, plugin) {
        (Some(descriptor), _) => (descriptor, None),
        (None, Some(plugin)) => {
            let loaded = load_plugin(host, &plugin, &request, options, &cancel)?;
            (
                alpha2_engine::extract::Extractor::describe(&loaded).clone(),
                Some(loaded),
            )
        }
        (None, None) => unreachable!("checked: one of descriptor and plugin"),
    };
    let parsed = Project::from_json(project.text())
        .map_err(|error| HostError::from(HostPipelineError::from_error(error)))?;
    let session = ExtractSession::new(&parsed, &descriptor, request.clone()).map_err(|error| {
        HostError::new(
            "INVALID_REQUEST",
            format!("invalid extract request: {error}"),
        )
    })?;
    let (paths, original) = host.extract_media(
        project.text(),
        &assets,
        &proxies,
        &frames,
        &resources,
        &effect_assets,
        &font_files,
        media,
        request.input.source_id.as_ref(),
        remote_content_hash,
    )?;
    let renderer = alpha2_render::CpuRenderer::new(1);
    let source = request.input.source_id.clone();
    let path = |id: &alpha2_media::SourceId| paths.get(id.as_str()).cloned();
    let video = match (&source, &descriptor.input) {
        (Some(id), alpha2_engine::extract::InputSpec::Video { .. }) => {
            let path = path(id).ok_or_else(|| {
                HostError::new("MISSING_INPUT", format!("no media for source {id}"))
            })?;
            Some(source_video_reader(&parsed, id, &path, &cancel)?)
        }
        _ => None,
    };
    let audio = match (&source, session.context().audio) {
        (Some(id), Some((rate, _, _))) => {
            let path = path(id).ok_or_else(|| {
                HostError::new("MISSING_INPUT", format!("no media for source {id}"))
            })?;
            let decoder =
                alpha2_native::NativeAudioDecoder::open_stream(&path, rate, request.input.stream)
                    .map_err(|error| HostError::from(HostPipelineError::from_error(error)))?;
            Some(alpha2_host_pipeline::extract::AudioReader::new(
                decoder,
                id.clone(),
                rate,
                (*cancel).clone(),
            ))
        }
        _ => None,
    };
    let timeline_audio = match (&source, session.context().audio) {
        (None, Some((rate, _, _))) => {
            let sources = crate::audio::windowed_audio_sources(
                &parsed,
                &paths,
                parsed.settings.sample_rate,
                host.memory.audio_window.byte_budget(),
                host.failure.decoding(),
            )
            .map_err(HostError::from)?;
            let snapshot = alpha2_engine::EngineProject::new(parsed.clone())
                .map_err(|error| HostError::from(HostPipelineError::from_error(error)))?;
            Some(
                TimelineAudio::new(
                    snapshot,
                    request.input.audio_tap().as_ref(),
                    rate,
                    sources,
                    (*cancel).clone(),
                )
                .map_err(|error| HostError::from(timeline_audio_failure(error)))?,
            )
        }
        _ => None,
    };
    let canvas = (parsed.settings.width, parsed.settings.height);
    let timeline = source.is_none().then(|| TimelineFrames {
        host: &mut *host,
        project: project.text().to_owned(),
        assets: paths.clone(),
        effect_assets: effect_assets.clone(),
        effects,
        canvas,
    });
    let mut supplier = HostSupplier {
        reader: alpha2_host_pipeline::extract::ReaderSupplier::new(&renderer, video, audio),
        timeline,
        timeline_audio,
        last_error: None,
    };
    let (mut sets, waited) = match plugin.as_mut() {
        Some(plugin) => (
            run_plugin(
                session,
                &mut supplier,
                (!plugin.calls_are_bounded(), plugin),
                out,
                &request_id,
                &cancel,
            )?,
            Duration::ZERO,
        ),
        None => run_client(
            session,
            &mut supplier,
            out,
            &request_id,
            options.step_timeout,
            &cancel,
        )?,
    };
    for set in &mut sets {
        if set.anchor.source().is_some() {
            set.made_from.clone_from(&original);
        }
        if let (Some(plugin), Some(made_by)) = (&plugin, set.made_by.as_mut()) {
            made_by.plugin = Some(plugin.made_by());
        }
    }
    let total = started.elapsed();
    Ok(json!({
        "dataSets": sets,
        "timings": {
            "totalMs": total.as_secs_f64() * 1_000.0,
            "clientMs": waited.as_secs_f64() * 1_000.0,
        },
    }))
}

fn plugin_error(error: alpha2_host_plugins::PluginError) -> HostError {
    if error.code == alpha2_host_plugins::CANCELLED {
        return HostError::new(error.code, error.message);
    }
    let mut host = HostError::new(error.code, error.message);
    host.details = error.details.map(Value::Object);
    host
}

/// Whether `error` is a refusal by the resource root the operator set.
fn resource_root_refusal(error: &alpha2_host_plugins::PluginError) -> bool {
    error
        .details
        .as_ref()
        .and_then(|details| details.get("policy"))
        .and_then(Value::as_str)
        == Some("resource_root")
}

/// Fetches and checks the manifest, then loads the artifact the request picks within the
/// operator's policy.
fn load_plugin(
    host: &Host,
    plugin: &PluginRequest,
    request: &ExtractRequest,
    options: ExtractOptions,
    cancel: &CancelToken,
) -> Result<alpha2_host_plugins::PluginExtractor, HostError> {
    load_plugin_with(
        host,
        plugin,
        &request.params,
        options,
        cancel,
        alpha2_host_plugins::load,
    )
}

pub(crate) fn load_plugin_with<T>(
    host: &Host,
    plugin: &PluginRequest,
    params: &serde_json::Map<String, Value>,
    options: ExtractOptions,
    cancel: &CancelToken,
    loader: impl FnOnce(
        alpha2_host_plugins::LoadRequest<'_>,
        &alpha2_host_plugins::Policy,
        &mut dyn alpha2_host_plugins::Fetch,
        &CancelToken,
    ) -> Result<T, alpha2_host_plugins::PluginError>,
) -> Result<T, HostError> {
    use alpha2_host_plugins as plugins;
    let operator = options.plugins;
    operator.allows_plugins().map_err(plugin_error)?;
    if let Some((slot, path)) = plugin.supplied.iter().find(|(_, path)| !path.is_absolute()) {
        return Err(HostError::new(
            "INVALID_REQUEST",
            format!(
                "plugin.supplied.{slot} is not an absolute path: {}",
                path.display()
            ),
        ));
    }
    let download = crate::plugin_fetch::https(operator.private_addresses);
    let (text, base) =
        crate::plugin_fetch::manifest(&plugin.manifest, &plugin.sha256, &*download, operator)
            .map_err(plugin_error)?;
    let manifest = plugins::parse_manifest(&text).map_err(plugin_error)?;
    let policy = plugins::Policy {
        allow_native: plugin.allow_native && operator.allows_native(),
        force_wasm: plugin.force_wasm,
        memory_bytes: options.plugin_memory_bytes,
        call_deadline: options.plugin_call_deadline,
        resource_root: operator.resource_root.clone(),
        isolation: operator.isolation().map_err(plugin_error)?,
        gpu_policy: operator.gpu,
        gpu: host.plugin_gpu_probe(),
        warm_workers: operator.warm_workers,
        worker_pool: operator.warm_workers.then(|| host.plugin_worker_pool()),
    };
    let mut fetcher = crate::plugin_fetch::Fetcher::new(
        base,
        crate::plugin_fetch::cache_directory(),
        download,
        operator,
    )
    .with_cancel(cancel.clone());
    let _loading = matches!(policy.isolation, plugins::Isolation::Child(_))
        .then(crate::heartbeat::request_idle)
        .flatten();
    loader(
        plugins::LoadRequest {
            manifest: &manifest,
            manifest_sha256: &plugin.sha256,
            params,
            supplied: &plugin.supplied,
        },
        &policy,
        &mut fetcher,
        cancel,
    )
    .map_err(|error| {
        if resource_root_refusal(&error) {
            let message = match &operator.resource_root {
                plugins::ResourceRoot::Dir(root) => format!(
                    "{}; this host was started with --plugin-resource-root {}",
                    error.message,
                    root.display()
                ),
                _ => "this host was started without --plugin-resource-root, so a request may \
                      not fill a resource slot"
                    .to_owned(),
            };
            plugins::PluginError { message, ..error }
        } else if error.code == plugins::codes::NATIVE_REFUSED && plugin.allow_native {
            plugins::PluginError::new(
                error.code,
                format!(
                    "{} runs here only as native code, and this host was not started with \
                         --plugins native",
                    manifest.id
                ),
            )
        } else {
            error
        }
    })
    .map_err(plugin_error)
}

pub(crate) fn extract_media_step() {
    crate::heartbeat::request_step(crate::heartbeat::RequestSide::Input, "extract media");
}

/// Runs a plugin the host loaded through the session, with progress and cancel as for a client.
fn run_plugin(
    mut session: ExtractSession,
    supplier: &mut HostSupplier<'_>,
    (unbounded, extractor): (bool, &mut dyn alpha2_engine::extract::Extractor),
    out: &Responder,
    request_id: &str,
    cancel: &CancelToken,
) -> Result<Vec<alpha2_model::DataSet>, HostError> {
    use alpha2_engine::extract::{DriveError, Emitter, ExtractorError, PassInfo};
    let call = || {
        if unbounded {
            crate::heartbeat::request_step(crate::heartbeat::RequestSide::Plugin, "plugin call");
            None
        } else {
            crate::heartbeat::request_idle()
        }
    };
    let failed = |error: ExtractorError| {
        let mut failure = match error.code {
            Some(code) => HostError::new(code, error.message),
            None => HostError::new(
                "EXTRACTOR_FAILED",
                format!("the extractor failed: {}", error.message),
            ),
        };
        failure.details = error.details.map(Value::Object);
        failure
    };
    let internal = |error: SessionError| HostError::new("INTERNAL", error.to_string());
    out.send(&progress_message(request_id, &session))?;
    let called = call();
    extractor.begin(&session.context()).map_err(failed)?;
    drop(called);
    loop {
        if cancel.is_cancelled() {
            return Err(HostError::new("CANCELLED", "the extraction was cancelled"));
        }
        match session.next() {
            Step::Need(need) => match &need {
                Need::SourceFrame { .. } | Need::TimelineFrame { .. } => {
                    extract_media_step();
                    alpha2_engine::extract::supply_frame(&mut session, &need, extractor, supplier)
                        .map_err(|error| match error {
                            DriveError::Supplier(message) => supplier.take_host_error(message),
                            DriveError::Session(error) => internal(error),
                            other => HostError::new("INTERNAL", other.to_string()),
                        })?;
                }
                Need::SourceAudio { .. } | Need::TimelineAudio { .. } => {
                    extract_media_step();
                    let block = supplier
                        .audio(&need)
                        .map_err(|message| supplier.take_host_error(message))?;
                    session.supply_audio(block).map_err(internal)?;
                }
            },
            Step::PassBoundary { pass, direction } => {
                out.send(&progress_message(request_id, &session))?;
                let called = call();
                extractor
                    .pass(&PassInfo { pass, direction })
                    .map_err(failed)?;
                drop(called);
            }
            Step::Deliver(delivery) => {
                let mut emitter = Emitter::default();
                let called = call();
                match &delivery {
                    Delivery::Video(frame) => extractor.video(frame, &mut emitter),
                    Delivery::Audio(block) => extractor.audio(block, &mut emitter),
                }
                .map_err(failed)?;
                drop(called);
                if let Err(error) = emit_into(&mut session, emitter.emits()) {
                    extractor.discard();
                    return Err(error);
                }
                out.send(&progress_message(request_id, &session))?;
            }
            Step::Done => break,
        }
    }
    out.send(&progress_message(request_id, &session))?;
    let mut emitter = Emitter::default();
    let called = call();
    extractor.end(&mut emitter).map_err(failed)?;
    drop(called);
    if let Err(error) = emit_into(&mut session, emitter.emits()) {
        extractor.discard();
        return Err(error);
    }
    session.finish().map_err(|error| {
        extractor.discard();
        HostError::new("INVALID_EMIT", error.to_string())
    })
}

/// The conformed original's fingerprint, which `made_from` records.
pub fn original_fingerprint(
    catalog: &alpha2_assets::AssetCatalog,
    source: &alpha2_media::SourceId,
) -> Option<MediaFingerprint> {
    match &catalog.entry(source)?.original {
        alpha2_assets::OriginalState::Online { fingerprint } => Some(fingerprint.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ack_routes_bound_channel_depth_and_payload_size() {
        let mut routes = AckRoutes::default();
        let receiver = routes.register("active");

        for index in 0..100 {
            let outcome = routes.route_ack("active", format!(r#"{{"seq":{index}}}"#));
            if index < EXTRACT_ACK_CHANNEL_CAPACITY {
                assert_eq!(outcome, AckRouteOutcome::Delivered, "index {index}");
            } else {
                assert_eq!(outcome, AckRouteOutcome::Full, "index {index}");
            }
        }

        let mut delivered = Vec::new();
        while let Ok(message) = receiver.try_recv() {
            delivered.push(message.expect("delivered header"));
        }
        assert_eq!(delivered.len(), EXTRACT_ACK_CHANNEL_CAPACITY);

        let oversized = "x".repeat(MAX_EXTRACT_ACK_BYTES + 1);
        assert_eq!(
            routes.route_ack("active", oversized),
            AckRouteOutcome::TooLarge
        );
        let error = receiver
            .try_recv()
            .expect("oversized notification")
            .expect_err("RESOURCE_LIMIT error");
        assert_eq!(error.code, "RESOURCE_LIMIT");

        assert_eq!(
            routes.route_ack("missing", r#"{"seq":1}"#.to_owned()),
            AckRouteOutcome::Unknown
        );
    }
}
