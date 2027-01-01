//! Serves the `extract` operation. The host runs the extraction session and its supplier, and the
//! client runs the extractor, one step at a time over protocol frames.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use alpha2_engine::extract::{
    AudioInput, Delivery, Direction, Emit, ExtractRequest, ExtractSession, FramePlace, Need,
    SessionError, Step, SuppliedAudio, SuppliedFrame, Supplier, VideoInput,
};
use alpha2_host_protocol::host_frames::Attachment;
use alpha2_media::CancelToken;
use alpha2_model::{DataSet, DataValues, MediaFingerprint, Project};
use alpha2_time::{FrameRate, MediaTime, TimeRange};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};

use crate::HostError;
use crate::PROTOCOL_VERSION;
use crate::error::HostPipelineError;
use crate::host::{Host, SourceRead};
use crate::request_project::RequestProject;
use crate::serve_io::Responder;
use crate::still_session::{StillInputs, StillSession, StillTimes};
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
struct RouteTable {
    routes: HashMap<String, SyncSender<AckMessage>>,
    closed: bool,
}

#[derive(Default)]
pub struct AckRoutes(Mutex<RouteTable>);

impl AckRoutes {
    fn table(&self) -> MutexGuard<'_, RouteTable> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn register(&self, request_id: &str) -> (AckRoute<'_>, Receiver<AckMessage>) {
        let (sender, receiver) = std::sync::mpsc::sync_channel(EXTRACT_ACK_CHANNEL_CAPACITY);
        let mut table = self.table();
        if !table.closed {
            table.routes.insert(request_id.to_owned(), sender);
        }
        let route = AckRoute {
            routes: self,
            request_id: request_id.to_owned(),
        };
        (route, receiver)
    }

    pub fn route(&self, request_id: &str, header: String) -> AckRouteOutcome {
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
        let table = self.table();
        let Some(route) = table.routes.get(request_id) else {
            return AckRouteOutcome::Unknown;
        };
        match route.try_send(Ok(header)) {
            Ok(()) => AckRouteOutcome::Delivered,
            Err(TrySendError::Full(_)) => AckRouteOutcome::Full,
            Err(TrySendError::Disconnected(_)) => AckRouteOutcome::Unknown,
        }
    }

    pub fn refuse(&self, request_id: &str, error: HostError) {
        if let Some(route) = self.table().routes.get(request_id) {
            let _ = route.try_send(Err(error));
        }
    }

    pub fn close(&self) {
        let mut table = self.table();
        table.closed = true;
        table.routes.clear();
    }
}

struct AckRoute<'a> {
    routes: &'a AckRoutes,
    request_id: String,
}

impl Drop for AckRoute<'_> {
    fn drop(&mut self) {
        self.routes.table().routes.remove(&self.request_id);
    }
}

/// One client acknowledgement.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ack {
    #[serde(rename = "protocolVersion")]
    _protocol_version: Option<IgnoredAny>,
    #[serde(rename = "operation")]
    _operation: Option<IgnoredAny>,
    #[serde(rename = "requestId")]
    _request_id: Option<IgnoredAny>,
    #[serde(rename = "seq")]
    _seq: IgnoredAny,
    emits: Option<Vec<Value>>,
    error: Option<AckError>,
}

#[derive(Deserialize)]
struct AckedStep {
    seq: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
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
                    let acked: AckedStep =
                        serde_json::from_str(&header).map_err(|error| invalid_ack(&error))?;
                    if acked.seq != self.seq {
                        continue;
                    }
                    let ack: Ack =
                        serde_json::from_str(&header).map_err(|error| invalid_ack(&error))?;
                    self.waited += started.elapsed();
                    let emits = match (ack.emits, ack.error) {
                        (Some(emits), None) => emits,
                        (None, Some(error)) => {
                            return Err(HostError::new(
                                "EXTRACTOR_FAILED",
                                format!("the extractor failed: {}", error.message),
                            ));
                        }
                        _ => return Err(invalid_ack(&"needs exactly one of `emits` and `error`")),
                    };
                    return emits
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

fn invalid_ack(reason: &dyn std::fmt::Display) -> HostError {
    HostError::new("INVALID_REQUEST", format!("invalid extract.ack: {reason}"))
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
    let (_route, acks) = out.acks().register(request_id);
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
        let error = self
            .last_error
            .take()
            .or_else(|| {
                self.reader
                    .take_failure()
                    .map(HostPipelineError::from_error)
            })
            .unwrap_or_else(|| HostPipelineError::coded("ALPHA2_ERROR", fallback));
        crate::termination::cancelled_by_request_or_termination(error).into()
    }

    pub(crate) fn finish(&mut self) -> Result<(), HostError> {
        self.timeline
            .as_mut()
            .and_then(|timeline| timeline.session.take())
            .map_or(Ok(()), StillSession::finish)
            .map_err(HostError::from)
    }
}

pub(crate) type TimelineAudio =
    alpha2_host_pipeline::timeline_audio::TimelineAudioSupplier<crate::audio::WindowedAudioSources>;

pub(crate) struct TimelineFrames<'a> {
    pub(crate) host: &'a mut Host,
    pub(crate) project: RequestProject,
    pub(crate) assets: &'a HashMap<String, alpha2_host_media::remote::SourceLocation>,
    pub(crate) effect_assets: &'a HashMap<String, PathBuf>,
    pub(crate) effects: Vec<crate::protocol::EffectRequest>,
    pub(crate) range: TimeRange,
    pub(crate) rate: FrameRate,
    pub(crate) session: Option<StillSession>,
}

impl TimelineFrames<'_> {
    fn open(&mut self, size: u32) -> Result<StillSession, HostPipelineError> {
        let settings = &self.project.document().settings;
        let project = self.project.at(alpha2_engine::extract::delivered_size(
            (settings.width, settings.height),
            size,
        ))?;
        StillSession::open(
            self.host,
            StillInputs {
                project,
                assets: self.assets,
                effect_assets: self.effect_assets,
                effects: self.effects.clone(),
                alpha: false,
            },
            &StillTimes::Passes {
                range: self.range,
                rate: self.rate,
            },
        )
    }

    pub(crate) fn frame(
        &mut self,
        time: MediaTime,
        size: u32,
        place: Option<&mut FramePlace<'_>>,
    ) -> Result<SuppliedFrame, HostPipelineError> {
        let mut session = match self.session.take() {
            Some(session) => session,
            None => self.open(size)?,
        };
        let still = session.frame(self.host, time)?;
        self.session = Some(session);
        let mut frame = SuppliedFrame {
            pts: time,
            shown_from: time,
            width: still.width,
            height: still.height,
            rgba: still.rgba,
        };
        if let Some(buffer) = place.and_then(|place| place.buffer(frame.rgba.len())) {
            buffer.copy_from_slice(&frame.rgba);
            frame.rgba = Vec::new();
        }
        Ok(frame)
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
                    .and_then(|audio| audio.supply(need).map_err(HostPipelineError::from));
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
    input: &alpha2_engine::extract::RequestInput,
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
        input.into(),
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
    let project = RequestProject::read(project.text())?;
    let parsed = project.document();
    let session = ExtractSession::new(parsed, &descriptor, request.clone())
        .map_err(|error| request_refused(&error, "extract"))?;
    let (paths, original) = host.extract_media(
        &project,
        &assets,
        &proxies,
        &frames,
        &resources,
        &effect_assets,
        &font_files,
        media,
        request.input.source_id.as_ref().map(|source| SourceRead {
            source,
            stream: request.input.stream,
        }),
        remote_content_hash,
    )?;
    let renderer = alpha2_render::CpuRenderer::new(crate::config::configured_render_threads());
    let source = request.input.source_id.clone();
    let path = |id: &alpha2_media::SourceId| paths.get(id.as_str()).cloned();
    let video = match (&source, &descriptor.input) {
        (Some(id), alpha2_engine::extract::InputSpec::Video { .. }) => {
            let path = path(id).ok_or_else(|| {
                HostError::new("MISSING_INPUT", format!("no media for source {id}"))
            })?;
            Some(source_video_reader(
                parsed,
                id,
                &path,
                &request.input,
                &cancel,
            )?)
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
                parsed,
                &paths,
                parsed.settings.sample_rate,
                host.memory.audio_window.byte_budget(),
                host.failure.decoding(),
            )
            .map_err(HostError::from)?;
            Some(
                TimelineAudio::new(
                    project.snapshot()?.clone(),
                    request.input.audio_tap().as_ref(),
                    rate,
                    sources,
                    (*cancel).clone(),
                )
                .map_err(|error| HostError::from(HostPipelineError::from(error)))?,
            )
        }
        _ => None,
    };
    let rate = session
        .context()
        .frame_rate
        .unwrap_or(parsed.settings.frame_rate);
    let timeline = source.is_none().then(|| TimelineFrames {
        host: &mut *host,
        rate,
        project,
        assets: &paths,
        effect_assets: &effect_assets,
        effects,
        range: request.input.range,
        session: None,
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
    supplier.finish()?;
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
        "dataSets": data_sets_json(&sets),
        "timings": {
            "totalMs": total.as_secs_f64() * 1_000.0,
            "clientMs": waited.as_secs_f64() * 1_000.0,
        },
    }))
}

fn shortest(value: f32) -> f64 {
    value
        .to_string()
        .parse()
        .expect("the text of a number is a number")
}

fn data_sets_json(sets: &[DataSet]) -> Value {
    let mut written = json!(sets);
    for (set, json) in sets
        .iter()
        .zip(written.as_array_mut().into_iter().flatten())
    {
        if let Some(samples) = set.values.samples() {
            json["values"] = samples
                .values
                .iter()
                .map(|value| value.map(shortest))
                .collect();
        }
        if let DataValues::Intervals(intervals) = &set.values {
            for (at, interval) in intervals.iter().enumerate() {
                if let Some(score) = interval.score {
                    json["intervals"][at]["score"] = shortest(score).into();
                }
            }
        }
    }
    written
}

pub(crate) fn request_refused(
    error: &alpha2_engine::extract::RequestError,
    method: &str,
) -> HostError {
    match error {
        alpha2_engine::extract::RequestError::InvalidParams(_) => {
            HostError::new("INVALID_INPUT", error.to_string())
        }
        _ => HostError::new(
            "INVALID_REQUEST",
            format!("invalid {method} request: {error}"),
        ),
    }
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
    let (text, base) = crate::plugin_fetch::manifest(
        &plugin.manifest,
        &plugin.sha256,
        &*download,
        operator,
        cancel,
    )
    .map_err(plugin_error)?;
    let manifest = plugins::parse_manifest(&text).map_err(plugin_error)?;
    let cache = crate::plugin_fetch::cache_directory();
    let compile_limits = plugins::CompileLimits::default();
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
        module_cache: cache.as_deref().map(crate::plugin_fetch::compiled_modules),
        compile: plugins::CompileLimits {
            deadline: compile_limits.deadline.max(options.plugin_call_deadline),
            ..compile_limits
        },
    };
    let mut fetcher = crate::plugin_fetch::Fetcher::new(base, cache, download, operator)
        .with_cancel(cancel.clone());
    let _loading = matches!(policy.isolation, plugins::Isolation::Child(_))
        .then(crate::heartbeat::request_idle)
        .flatten();
    let outcome = loader(
        plugins::LoadRequest {
            manifest: &manifest,
            manifest_sha256: &plugin.sha256,
            params,
            supplied: &plugin.supplied,
        },
        &policy,
        &mut fetcher,
        cancel,
    );
    fetcher.evict();
    outcome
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
    fn data_values_are_written_in_their_shortest_form() {
        let sets: Vec<DataSet> = serde_json::from_value(json!([
            { "id": "levels", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
              "interpolation": "linear", "channels": ["level"], "times": [0, 10, 20, 30, 40, 50],
              "values": [0.1, 0.3333, null, -0.0, 1, 1e-30],
              "made_by": { "extractor": "studio.levels", "version": 1,
                           "params": { "gain": 0.100_000_001_490_116_12, "floor": 0.1 } } },
            { "id": "quiet", "anchor": { "type": "timeline" }, "kind": "intervals",
              "intervals": [{ "start": 0, "end": 10, "score": 0.7 }, { "start": 20, "end": 30 }] }
        ]))
        .expect("data sets");
        assert_eq!(
            data_sets_json(&sets).to_string(),
            concat!(
                r#"[{"anchor":{"source_id":"v","type":"source"},"channels":["level"],"id":"levels","#,
                r#""interpolation":"linear","kind":"scalars","#,
                r#""made_by":{"extractor":"studio.levels","params":{"floor":0.1,"gain":0.10000000149011612},"version":1},"#,
                r#""times":[0,10,20,30,40,50],"values":[0.1,0.3333,null,-0.0,1.0,1e-30]},"#,
                r#"{"anchor":{"type":"timeline"},"id":"quiet","#,
                r#""intervals":[{"end":10,"score":0.7,"start":0},{"end":30,"start":20}],"kind":"intervals"}]"#,
            )
        );
    }

    #[test]
    fn a_written_data_value_reads_back_as_the_same_number() {
        for bits in (0..=u32::MAX).step_by(65_521) {
            let value = f32::from_bits(bits);
            if value.is_finite() {
                let read = value.to_string().parse::<f64>().expect("a number");
                assert_eq!(shortest(value).to_bits(), read.to_bits(), "{value}");
                #[allow(clippy::cast_possible_truncation)]
                let back = shortest(value) as f32;
                assert_eq!(back.to_bits(), bits, "{value}");
            }
        }
    }

    #[test]
    fn ack_routes_bound_channel_depth_and_payload_size() {
        let routes = AckRoutes::default();
        let (_route, receiver) = routes.register("active");

        for index in 0..100 {
            let outcome = routes.route("active", format!(r#"{{"seq":{index}}}"#));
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
        assert_eq!(routes.route("active", oversized), AckRouteOutcome::TooLarge);
        let error = receiver
            .try_recv()
            .expect("oversized notification")
            .expect_err("RESOURCE_LIMIT error");
        assert_eq!(error.code, "RESOURCE_LIMIT");

        assert_eq!(
            routes.route("missing", r#"{"seq":1}"#.to_owned()),
            AckRouteOutcome::Unknown
        );
    }

    #[test]
    fn the_end_of_an_input_closes_the_routes_of_its_own_responder() {
        let [ended, running] = [(); 2].map(|()| Responder::new(Box::new(std::io::sink())));
        let (_ended_route, ended_acks) = ended.acks().register("extract");
        let (_running_route, running_acks) = running.acks().register("extract");
        let lifecycle = crate::lifecycle::Lifecycle::new(crate::lifecycle::SoftLimits::OFF);
        drop(crate::serve_io::requests_of(&[], &ended, &lifecycle));

        assert!(matches!(
            ended_acks.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
        let (_late_route, late_acks) = ended.acks().register("late");
        assert!(matches!(
            late_acks.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
        assert_eq!(
            running.acks().route("extract", r#"{"seq":1}"#.to_owned()),
            AckRouteOutcome::Delivered
        );
        assert!(running_acks.try_recv().is_ok());
    }
}
