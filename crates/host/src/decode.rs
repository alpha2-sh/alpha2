use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::WORKER_RETRY_INTERVAL;
use crate::encode::PipelineFailure;
use crate::error::HostPipelineError;
#[cfg(test)]
pub use crate::heartbeat::InjectedStall;
use crate::heartbeat::{CommandProgress, STALL_POLL, WorkerHeartbeat};
use crate::metrics::ExportMetrics;
use alpha2_engine::{EngineProject, ExportFrameNeeds, Exporter};
use alpha2_eval::{FrameNeed, OpaqueSource};
#[cfg(test)]
pub use alpha2_host_pipeline::cursor::BackwardRun;
pub use alpha2_host_pipeline::cursor::{
    CursorReads, DecodeCursorKey, Route, backward_run, cursor_time, decode_cursor_key, route,
};
use alpha2_media::{CancelToken, DecodeError, DecodeRequest, DecodeRequestKind, SourceId};
use alpha2_model::{ClipId, MediaKind, Project};
use alpha2_native::{
    DecodeStageTimings, HardwareDecodeFallback, NativeExportDecoder, NativeVideoFrame,
};
#[cfg(all(target_os = "windows", feature = "hwdecode"))]
use alpha2_native_gpu::SharedD3D12Context;
#[cfg(all(target_os = "macos", feature = "hwdecode"))]
use alpha2_native_gpu::SharedMetalContext;
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
use alpha2_native_gpu::SharedVulkanContext;
use alpha2_time::MediaTime;

pub struct DecodeJob {
    pub generation: u64,
    pub index: u64,
    pub time: MediaTime,
    pub needs: Vec<FrameNeed>,
    /// For each cursor whose source time runs backward from this frame, every time it will ask
    /// for until it turns forward or stops. A shard decodes a run a window at a time from the
    /// keyframe before the window's lowest time, so each source frame is decoded about once.
    pub reverse_runs: HashMap<DecodeCursorKey, Vec<MediaTime>>,
}

pub struct DecodedSourceFrame {
    pub source: SourceId,
    pub clip: ClipId,
    pub requested: MediaTime,
    pub kind: MediaKind,
    pub frame: Arc<NativeVideoFrame>,
    /// For a need that follows ([`FrameNeed::following`]).
    pub following: Option<DecodedFollowing>,
}

impl DecodedSourceFrame {
    fn shape(&self) -> OpaqueSource {
        let shown = self.frame.metadata();
        alpha2_host_pipeline::export::shown_shape(
            (shown.visible_rect.width, shown.visible_rect.height),
            shown.orientation,
            shown.sample_aspect_ratio,
        )
    }
}

pub enum DecodedFollowing {
    /// `frame` is its source's last.
    Last,
    Frame(Arc<NativeVideoFrame>),
}

impl DecodedFollowing {
    fn of(kept: Option<&Arc<NativeVideoFrame>>) -> Self {
        kept.map_or(Self::Last, |frame| Self::Frame(Arc::clone(frame)))
    }
}

type DecodedPair = (Arc<NativeVideoFrame>, Option<DecodedFollowing>);

pub struct DecodedFrameSet {
    pub generation: u64,
    pub index: u64,
    pub time: MediaTime,
    pub frames: Vec<DecodedSourceFrame>,
    /// Every still this frame shows, sorted, whether or not `frames` carries its picture. The host
    /// keeps exactly these, so a still that leaves the picture is decoded again if it comes back
    /// ([`still_needs_for_job`]).
    pub stills: Vec<SourceId>,
    pub cover: Option<(SourceId, MediaTime)>,
    /// Charged to the decode queue budget until the host releases them.
    pub bytes: u64,
    pub decode_time: Duration,
    pub stage_timings: DecodeStageTimings,
    pub reverse_cache_hits: u64,
    pub reverse_windows_built: u64,
    /// For a set the pool hands over, every shard's windows, including shards this frame asked
    /// nothing of.
    pub reverse_cache_bytes: u64,
    pub software_decoded_frames: u64,
    pub hardware_decoded_frames: u64,
    pub hardware_fallbacks: HardwareFallbackCounts,
    /// ([`ExportDecodeState::session_reopens`]).
    pub decoder_session_reopens: u64,
    pub decoder_handovers: u64,
}

/// A fixed slot per reason keeps per-shard totals cheap to add and subtract, unlike a map.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HardwareFallbackCounts {
    counts: [u64; Self::REASONS.len()],
    messages: [Option<String>; Self::REASONS.len()],
}

impl HardwareFallbackCounts {
    const REASONS: [HardwareDecodeFallback; 13] = [
        HardwareDecodeFallback::ContextUnavailable,
        HardwareDecodeFallback::NoHardwareConfig,
        HardwareDecodeFallback::UnsupportedColor,
        HardwareDecodeFallback::UnsupportedProfile,
        HardwareDecodeFallback::UnsupportedSurfaceFormat,
        HardwareDecodeFallback::SourceUnavailable,
        HardwareDecodeFallback::DecoderOpenFailed,
        HardwareDecodeFallback::ReverseWindow,
        HardwareDecodeFallback::UnsupportedCrop,
        HardwareDecodeFallback::ImportFailed,
        HardwareDecodeFallback::AlphaChannel,
        HardwareDecodeFallback::SurfaceBudget,
        HardwareDecodeFallback::UnsupportedSize,
    ];

    fn slot(reason: HardwareDecodeFallback) -> usize {
        Self::REASONS
            .iter()
            .position(|candidate| *candidate == reason)
            .unwrap_or(0)
    }

    pub fn record(&mut self, reason: HardwareDecodeFallback, message: &str) {
        self.record_many(reason, 1);
        self.messages[Self::slot(reason)].get_or_insert_with(|| message.to_owned());
    }

    pub fn record_many(&mut self, reason: HardwareDecodeFallback, count: u64) {
        let slot = Self::slot(reason);
        self.counts[slot] = self.counts[slot].saturating_add(count);
    }

    /// A reason keeps this side's message when it has one.
    pub fn merge(&mut self, other: &Self) {
        for (total, added) in self.counts.iter_mut().zip(other.counts) {
            *total = total.saturating_add(added);
        }
        for (message, added) in self.messages.iter_mut().zip(&other.messages) {
            if message.is_none() {
                message.clone_from(added);
            }
        }
    }

    /// A message stays only for a reason `before` had none for.
    #[must_use]
    pub fn since(self, before: &Self) -> Self {
        let mut delta = self;
        for (total, earlier) in delta.counts.iter_mut().zip(before.counts) {
            *total = total.saturating_sub(earlier);
        }
        for (message, earlier) in delta.messages.iter_mut().zip(&before.messages) {
            if earlier.is_some() {
                *message = None;
            }
        }
        delta
    }

    pub fn entries(&self) -> impl Iterator<Item = (&'static str, u64)> + '_ {
        Self::REASONS
            .into_iter()
            .zip(self.counts)
            .filter(|(_, count)| *count > 0)
            .map(|(reason, count)| (reason.as_str(), count))
    }

    pub fn messages(&self) -> impl Iterator<Item = (&'static str, &str)> + '_ {
        Self::REASONS
            .into_iter()
            .zip(&self.messages)
            .filter_map(|(reason, message)| Some((reason.as_str(), message.as_deref()?)))
    }
}

enum DecodeVideoFailure {
    /// The hardware session cannot go on for a reason software does not share: it could not start
    /// on this stream, or produced a surface this build cannot import.
    Hardware {
        reason: HardwareDecodeFallback,
        message: String,
    },
    Fatal(HostPipelineError),
}

impl DecodeVideoFailure {
    fn classify(error: &DecodeError, decoder: &NativeExportDecoder) -> Self {
        if decoder.is_hardware() && matches!(error, DecodeError::Unsupported(_)) {
            Self::Hardware {
                reason: decoder
                    .hardware_failure()
                    .unwrap_or(HardwareDecodeFallback::UnsupportedSurfaceFormat),
                message: error.to_string(),
            }
        } else {
            Self::Fatal(HostPipelineError::from_error(error.clone()))
        }
    }

    fn into_error(self) -> HostPipelineError {
        match self {
            Self::Hardware { message, .. } => HostPipelineError::new(message),
            Self::Fatal(error) => error,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct DecodeTally {
    software: u64,
    hardware: u64,
}

impl DecodeTally {
    fn count(&mut self, frame: &NativeVideoFrame) {
        if frame.is_hardware() {
            self.hardware = self.hardware.saturating_add(1);
        } else {
            self.software = self.software.saturating_add(1);
        }
    }
}

fn cover_of(needs: &[FrameNeed]) -> Option<(SourceId, MediaTime)> {
    needs
        .iter()
        .find(|need| need.covers)
        .map(|need| (need.source_id.clone(), need.media_time))
}

pub enum DecodeCommand {
    Frame(DecodeJob),
    DecodeInSoftware(Arc<HashSet<SourceId>>),
    Finish,
}

pub enum DecodeWorkerStatus {
    Finished,
    Failed(HostPipelineError),
}

#[derive(Default)]
pub struct DecodeBudgetState {
    pub bytes: u64,
    pub peak_bytes: u64,
    /// Sets larger than the budget, each held alone.
    pub oversized_sets: u64,
}

/// The byte budget on decoded frame sets queued for the host but not yet released.
pub struct DecodeBudget {
    /// A frame set larger than this waits for an empty queue and is then held alone: it is
    /// already decoded, so refusing it would free nothing.
    pub limit: crate::memory::ByteBudget,
    pub state: Mutex<DecodeBudgetState>,
    pub available: Condvar,
}

impl DecodeBudget {
    /// Waits until `bytes` fits or the queue is empty. Sets are taken in order and each release
    /// notifies, so the wait ends.
    ///
    /// # Errors
    /// A cancelled export.
    pub fn reserve(&self, bytes: u64, cancel: &CancelToken) -> Result<(), HostPipelineError> {
        let limit = self.limit.holding(bytes);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A plain wait suffices: `cancel` takes this mutex before notifying, so a cancellation
        // between the check and the wait cannot be missed.
        while state.bytes > 0 && state.bytes.saturating_add(bytes) > limit {
            if cancel.is_cancelled() {
                return Err(HostPipelineError::new("decode worker was cancelled"));
            }
            state = self
                .available
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if bytes > limit {
            state.oversized_sets = state.oversized_sets.saturating_add(1);
        }
        state.bytes = state.bytes.saturating_add(bytes);
        state.peak_bytes = state.peak_bytes.max(state.bytes);
        Ok(())
    }

    pub fn oversized_sets(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .oversized_sets
    }

    pub fn release(&self, bytes: u64) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.bytes = state.bytes.saturating_sub(bytes);
        self.available.notify_all();
    }

    pub fn cancel(&self) {
        // Taking the mutex first is what makes `reserve`'s plain wait safe.
        drop(
            self.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        self.available.notify_all();
    }

    pub fn peak_bytes(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .peak_bytes
    }
}

/// Both are zero while the host keeps up; a nonzero value says the queue, not the decoder, paced
/// the run.
#[derive(Default)]
pub struct DecodePoolWaits {
    budget_nanos: AtomicU64,
    handoff_nanos: AtomicU64,
}

impl DecodePoolWaits {
    fn add(counter: &AtomicU64, waited: Duration) {
        counter.fetch_add(
            u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    pub fn record_budget(&self, waited: Duration) {
        Self::add(&self.budget_nanos, waited);
    }

    pub fn record_handoff(&self, waited: Duration) {
        Self::add(&self.handoff_nanos, waited);
    }

    pub fn budget(&self) -> Duration {
        Duration::from_nanos(self.budget_nanos.load(Ordering::Relaxed))
    }

    pub fn handoff(&self) -> Duration {
        Duration::from_nanos(self.handoff_nanos.load(Ordering::Relaxed))
    }
}

#[cfg(test)]
thread_local! {
    /// Makes every job of the next decode pool on this thread take this long (or until cancelled)
    /// before decoding, so the pool is busy when a failure elsewhere cancels it.
    pub static SLOW_DECODE_JOBS: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

/// Dropping it cancels the pool and joins it, or abandons it once a shard is found stuck.
pub struct DecodeWorker {
    pub commands: Option<SyncSender<DecodeCommand>>,
    /// The pool blocks handing a frame set over, so dropping this receiver releases it.
    pub frames: Option<Receiver<DecodedFrameSet>>,
    pub status: Receiver<DecodeWorkerStatus>,
    pub join: Option<JoinHandle<()>>,
    pub cancel: CancelToken,
    pub budget: Arc<DecodeBudget>,
    pub waits: Arc<DecodePoolWaits>,
    pub failure: PipelineFailure,
    pub heartbeats: Vec<Arc<WorkerHeartbeat>>,
    pub progress: Arc<CommandProgress>,
    pub stall_timeout: Duration,
    /// A stuck shard's thread never returns, so it is left behind rather than joined.
    pub stalled: AtomicBool,
}

#[derive(Clone)]
pub struct DecodeWorkerConfig {
    pub providers: Arc<alpha2_host_pipeline::providers::ProviderMedia>,
    pub decoding: Arc<crate::recovery::ExportDecoding>,
    pub depth: usize,
    pub byte_budget: crate::memory::ByteBudget,
    pub concurrency: usize,
    pub decoder_shards: usize,
    pub decoder_threads: i64,
    /// Workers a hardware session opens with; `decoder_threads` is a software one's.
    pub hardware_decoder_threads: i64,
    pub max_sessions: usize,
    pub reads: Arc<CursorReads>,
    pub software_only: Arc<HashSet<SourceId>>,
    pub reverse_cache_bytes: u64,
    pub reverse_hardware_surfaces: usize,
    pub stall_timeout: Duration,
    #[cfg(all(target_os = "linux", feature = "hwdecode"))]
    pub shared_vulkan: Option<SharedVulkanContext>,
    #[cfg(all(target_os = "macos", feature = "hwdecode"))]
    pub shared_metal: Option<SharedMetalContext>,
    #[cfg(all(target_os = "windows", feature = "hwdecode"))]
    pub shared_d3d12: Option<SharedD3D12Context>,
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    pub hardware_required: bool,
    #[cfg(test)]
    pub stall: Option<InjectedStall>,
}

impl DecodeWorker {
    /// Starts the pool thread, which starts one shard per `config.concurrency` and splits the
    /// session and reverse cache limits between the first `config.decoder_shards`.
    ///
    /// # Errors
    /// A source without an uploaded asset, or an OS refusal of the pool thread.
    pub fn spawn(
        project: &Project,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        config: &DecodeWorkerConfig,
        cancel: CancelToken,
        failure: PipelineFailure,
    ) -> Result<Self, HostPipelineError> {
        let concurrency = config.concurrency.max(1);
        debug_assert!(config.decoder_shards <= concurrency);
        let decoder_shards = config.decoder_shards.clamp(1, concurrency);
        #[cfg(test)]
        let slow_jobs = SLOW_DECODE_JOBS.with(std::cell::Cell::take);
        let mut states = Vec::with_capacity(concurrency);
        let max_sessions = config.max_sessions.max(decoder_shards);
        for shard in 0..concurrency {
            let (shard_sessions, shard_reverse_cache_bytes) = if shard < decoder_shards {
                (
                    max_sessions / decoder_shards
                        + usize::from(shard < max_sessions % decoder_shards),
                    config.reverse_cache_bytes / u64::try_from(decoder_shards).unwrap_or(1),
                )
            } else {
                (0, 0)
            };
            states.push(ExportDecodeState::new_with_limits_and_vulkan(
                project,
                assets,
                config.decoder_threads,
                shard_sessions,
                shard_reverse_cache_bytes,
                #[cfg(all(target_os = "linux", feature = "hwdecode"))]
                config.shared_vulkan.clone(),
                #[cfg(all(target_os = "macos", feature = "hwdecode"))]
                config.shared_metal.clone(),
                #[cfg(all(target_os = "windows", feature = "hwdecode"))]
                config.shared_d3d12.clone(),
                #[cfg(all(
                    any(target_os = "linux", target_os = "macos", target_os = "windows"),
                    feature = "hwdecode"
                ))]
                config.hardware_required,
            )?);
            if let Some(state) = states.last_mut() {
                state.reverse_hardware_surfaces = config.reverse_hardware_surfaces;
                state.hardware_decoder_threads = config.hardware_decoder_threads;
                state.providers = Arc::clone(&config.providers);
                state.decoding = Arc::clone(&config.decoding);
                state.reads = Arc::clone(&config.reads);
                state.software_only.clone_from(&config.software_only);
                #[cfg(test)]
                {
                    state.heartbeat = Arc::new(WorkerHeartbeat::stalling(config.stall));
                    state.slow_jobs = slow_jobs;
                }
            }
        }
        let heartbeats = states
            .iter()
            .map(|state| Arc::clone(&state.heartbeat))
            .collect();
        let progress = Arc::new(CommandProgress::default());
        let worker_progress = Arc::clone(&progress);
        let (command_sender, command_receiver) = mpsc::sync_channel(config.depth);
        let (frame_sender, frame_receiver) = mpsc::sync_channel(config.depth);
        let (status_sender, status_receiver) = mpsc::channel();
        let budget = Arc::new(DecodeBudget {
            limit: config.byte_budget,
            state: Mutex::new(DecodeBudgetState::default()),
            available: Condvar::new(),
        });
        let waits = Arc::new(DecodePoolWaits::default());
        let (worker_budget, worker_waits) = (Arc::clone(&budget), Arc::clone(&waits));
        let (worker_cancel, worker_failure) = (cancel.clone(), failure.clone());
        let join = thread::Builder::new()
            .name("alpha2-decode".to_owned())
            .spawn(move || {
                decode_pool_loop(
                    states,
                    &command_receiver,
                    &frame_sender,
                    &DecodePoolContext {
                        status: &status_sender,
                        cancel: &worker_cancel,
                        budget: &worker_budget,
                        waits: &worker_waits,
                        failure: &worker_failure,
                        progress: &worker_progress,
                    },
                );
            })
            .map_err(|error| {
                HostPipelineError::new(format!("failed to start native decode worker: {error}"))
            })?;
        Ok(Self {
            commands: Some(command_sender),
            frames: Some(frame_receiver),
            status: status_receiver,
            join: Some(join),
            cancel,
            budget,
            waits,
            failure,
            heartbeats,
            progress,
            stall_timeout: config.stall_timeout,
            stalled: AtomicBool::new(false),
        })
    }

    /// Returns whether it had to wait. Like the encode worker's send, the wait ends on the take
    /// rather than a polling interval, and checks for a stuck pool as it goes. Cancellation and
    /// failure arrive as a channel disconnect, since the pool drops its receiver on every exit.
    pub fn send(&self, job: DecodeJob) -> Result<bool, HostPipelineError> {
        let sender = self
            .commands
            .as_ref()
            .ok_or_else(|| HostPipelineError::new("decode worker is closed"))?;
        self.hand_over(sender, DecodeCommand::Frame(job), "a frame")
    }

    pub fn decode_in_software(&self, sources: HashSet<SourceId>) -> Result<(), HostPipelineError> {
        let sender = self
            .commands
            .as_ref()
            .ok_or_else(|| HostPipelineError::new("decode worker is closed"))?;
        self.hand_over(
            sender,
            DecodeCommand::DecodeInSoftware(Arc::new(sources)),
            "a move to software",
        )
        .map(|_| ())
    }

    /// `what` names the command in the error for a pool that stopped first.
    fn hand_over(
        &self,
        sender: &SyncSender<DecodeCommand>,
        command: DecodeCommand,
        what: &str,
    ) -> Result<bool, HostPipelineError> {
        self.check_status()?;
        if self.cancel.is_cancelled() {
            return Err(self
                .failure
                .cause_or(HostPipelineError::new("decode worker was cancelled")));
        }
        let mut pending = command;
        let mut waited = false;
        loop {
            // Read before trying, so a command the pool takes in between still ends the wait.
            let seen = self.progress.current();
            match sender.try_send(pending) {
                Ok(()) => return Ok(waited),
                Err(TrySendError::Full(command)) => pending = command,
                Err(TrySendError::Disconnected(_)) => {
                    self.check_status()?;
                    return Err(HostPipelineError::new(format!(
                        "decode worker stopped before accepting {what}"
                    )));
                }
            }
            waited = true;
            self.progress.wait_past(seen, STALL_POLL);
            self.check_status()?;
            self.check_stall()?;
            if self.cancel.is_cancelled() {
                return Err(self
                    .failure
                    .cause_or(HostPipelineError::new("decode worker was cancelled")));
            }
        }
    }

    pub fn try_result(&self) -> Result<Option<DecodedFrameSet>, HostPipelineError> {
        self.check_status()?;
        let frames = self
            .frames
            .as_ref()
            .ok_or_else(|| HostPipelineError::new("decode worker is closed"))?;
        match frames.try_recv() {
            Ok(frame) => Ok(Some(frame)),
            Err(TryRecvError::Empty) => self.check_stall().map(|()| None),
            Err(TryRecvError::Disconnected) => {
                self.check_status()?;
                Err(HostPipelineError::new(
                    "decode worker stopped without a frame",
                ))
            }
        }
    }

    pub fn result_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Option<DecodedFrameSet>, HostPipelineError> {
        crate::heartbeat::beat_request();
        self.check_status()?;
        let frames = self
            .frames
            .as_ref()
            .ok_or_else(|| HostPipelineError::new("decode worker is closed"))?;
        match frames.recv_timeout(timeout) {
            Ok(frame) => Ok(Some(frame)),
            Err(RecvTimeoutError::Timeout) => self.check_stall().map(|()| None),
            Err(RecvTimeoutError::Disconnected) => {
                self.check_status()?;
                Err(HostPipelineError::new(
                    "decode worker stopped without a frame",
                ))
            }
        }
    }

    pub fn release(&self, bytes: u64) {
        self.budget.release(bytes);
    }

    pub fn finish(&mut self) -> Result<(), HostPipelineError> {
        let sender = self
            .commands
            .take()
            .ok_or_else(|| HostPipelineError::new("decode worker is already closed"))?;
        // Releasing the receiver first makes a pool blocked on an unrequested frame report an error
        // instead of hanging here.
        drop(self.frames.take());
        self.hand_over(&sender, DecodeCommand::Finish, "shutdown")?;
        // The timeout is deliberate: it is the escape for a wedged pool or a shard stuck closing
        // its decoders.
        loop {
            match self.status.recv_timeout(WORKER_RETRY_INTERVAL) {
                Ok(DecodeWorkerStatus::Finished) => break,
                Ok(DecodeWorkerStatus::Failed(error)) => return Err(self.failure.cause_or(error)),
                Err(RecvTimeoutError::Timeout) if self.cancel.is_cancelled() => {
                    return Err(self
                        .failure
                        .cause_or(HostPipelineError::new("decode worker was cancelled")));
                }
                Err(RecvTimeoutError::Timeout) => self.check_stall()?,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(HostPipelineError::new(
                        "decode worker stopped without a terminal result",
                    ));
                }
            }
        }
        if self.join.take().is_some_and(|join| join.join().is_err()) {
            return Err(HostPipelineError::new("decode worker panicked"));
        }
        Ok(())
    }

    /// A failure the pool sent is reported as the export's first failure, which may be another
    /// part's.
    pub fn check_status(&self) -> Result<(), HostPipelineError> {
        match self.status.try_recv() {
            Ok(DecodeWorkerStatus::Failed(error)) => Err(self.failure.cause_or(error)),
            Ok(DecodeWorkerStatus::Finished) => Err(HostPipelineError::new(
                "decode worker finished before scheduling closed",
            )),
            Err(TryRecvError::Empty) => Ok(()),
            Err(TryRecvError::Disconnected) => Err(self.failure.cause_or(HostPipelineError::new(
                "decode worker status channel disconnected",
            ))),
        }
    }

    /// Fails, and stops the pipeline, once a shard is inside one decoder operation past
    /// [`Self::stall_timeout`].
    ///
    /// The message says whether the shard had a hardware session
    /// ([`crate::protocol::HARDWARE_DECODE_STALL_MARKER`] and `HARDWARE_STALL` evidence), which
    /// tells a caller whether a software retry can help.
    pub fn check_stall(&self) -> Result<(), HostPipelineError> {
        crate::heartbeat::beat_request();
        let Some((shard, stalled_for, hardware, activity)) = self
            .heartbeats
            .iter()
            .enumerate()
            .find_map(|(shard, beat)| {
                beat.stalled_for()
                    .filter(|stalled_for| *stalled_for > self.stall_timeout)
                    .map(|stalled_for| (shard, stalled_for, beat.holds_hardware(), beat.activity()))
            })
        else {
            return Ok(());
        };
        self.stalled.store(true, Ordering::Release);
        let reading = activity
            .as_ref()
            .map(|activity| format!(" reading {}", activity.what))
            .unwrap_or_default();
        let provider = activity.as_ref().is_some_and(|activity| activity.provider);
        let cause = if provider {
            // A provider is this host's own code with no FFmpeg under it.
            "inside an extension provider, which is still drawing or opening a file that costs this \
             long within its budgets, or is blocked reading a file that stopped answering"
                .to_owned()
        } else if hardware {
            format!(
                "{}: a hardware decoder waiting for a surface that never returns does this. \
                 ALPHA2_VIDEO_DECODE=software decodes on the CPU instead",
                crate::protocol::HARDWARE_DECODE_STALL_MARKER
            )
        } else {
            "with only software sessions open: FFmpeg is blocked, most likely reading a source \
             that stopped answering"
                .to_owned()
        };
        let error = HostPipelineError::decode_stalled(format!(
            "decode shard {shard}{reading} has been inside one decoder operation for {} ms, past the {} ms limit, {cause}",
            stalled_for.as_millis(),
            self.stall_timeout.as_millis(),
        ))
        .with_hardware_stall(hardware && !provider)
        .with_phase(crate::failure::ExportPhase::Decode, None);
        self.failure.record(error.clone());
        self.cancel.cancel();
        self.budget.cancel();
        Err(self.failure.cause_or(error))
    }

    pub fn peak_bytes(&self) -> u64 {
        self.budget.peak_bytes()
    }

    pub fn oversized_sets(&self) -> u64 {
        self.budget.oversized_sets()
    }
}

impl Drop for DecodeWorker {
    fn drop(&mut self) {
        if self.join.is_none() {
            return;
        }
        self.cancel.cancel();
        self.budget.cancel();
        drop(self.commands.take());
        // The pool may be blocked handing over a frame set; dropping the receiver lets it see the
        // disconnect.
        drop(self.frames.take());
        let Some(join) = self.join.take() else {
            return;
        };
        // A cancelled pool finishes within one decoder operation; one that does not is waiting on
        // a stuck shard, on any way out of an export.
        let limit = if self.stalled.load(Ordering::Acquire) {
            Duration::ZERO
        } else {
            self.stall_timeout
        };
        crate::heartbeat::join_or_abandon(join, &self.heartbeats, limit, "decode worker");
    }
}

/// The exporter's prefetch limit; a longer run is planned again where the last plan ended.
pub(crate) const REVERSE_RUN_FRAMES: u32 = 120;

/// Feeds the decode pool up to `depth` frames ahead of the coordinator, and plans backward runs.
pub struct DecodeScheduler {
    pub generation: u64,
    pub next_index: u64,
    pub depth: usize,
    pub outstanding: usize,
    pub visual_sources: HashSet<SourceId>,
    pub last_cursor_times: HashMap<DecodeCursorKey, MediaTime>,
    /// The last frame index of each backward run already handed to the pool.
    pub planned_runs: HashMap<DecodeCursorKey, u64>,
    pub moved_to_software: HashSet<SourceId>,
    canvas: (u32, u32),
    still_shapes: HashMap<SourceId, OpaqueSource>,
}

#[must_use]
#[derive(Debug, Eq, PartialEq)]
pub enum Acceptance {
    Accepted,
    Refuted(SourceId),
}

impl DecodeScheduler {
    pub fn new(depth: usize, project: &Project) -> Self {
        Self {
            generation: 0,
            next_index: 0,
            depth,
            outstanding: 0,
            visual_sources: project
                .sources
                .iter()
                .filter(|source| matches!(source.kind, MediaKind::Video | MediaKind::Image))
                .map(|source| source.id.clone())
                .collect(),
            last_cursor_times: HashMap::new(),
            planned_runs: HashMap::new(),
            moved_to_software: HashSet::new(),
            canvas: (project.settings.width, project.settings.height),
            still_shapes: HashMap::new(),
        }
    }

    pub(crate) fn restart(
        &mut self,
        refused: DecodedFrameSet,
        worker: &DecodeWorker,
        metrics: &mut ExportMetrics,
        mut waiting: impl FnMut(),
    ) -> Result<(), HostPipelineError> {
        self.next_index = refused.index;
        let discard = |set: DecodedFrameSet| {
            let bytes = set.bytes;
            drop(set);
            worker.release(bytes);
        };
        discard(refused);
        while self.outstanding > 0 {
            if let Some(stale) = worker.result_timeout(WORKER_RETRY_INTERVAL)? {
                self.outstanding -= 1;
                metrics.record_decoded(&stale);
                discard(stale);
            } else {
                waiting();
            }
        }
        self.generation = self.generation.saturating_add(1);
        self.last_cursor_times.clear();
        self.planned_runs.clear();
        Ok(())
    }

    /// Lookahead stays at its configured depth for backward cursors too: a shard serves a backward
    /// run from windows planned over the whole run, so decoding later frames early costs nothing.
    pub fn refill(
        &mut self,
        exporter: &Exporter,
        project: &EngineProject,
        worker: &DecodeWorker,
        metrics: &mut ExportMetrics,
    ) -> Result<(), HostPipelineError> {
        let free = self.depth.saturating_sub(self.outstanding);
        if free == 0 {
            return Ok(());
        }
        let evaluate_started = Instant::now();
        let looked_at = self.depth.saturating_add(1);
        let frames = exporter
            .prefetch_needs(project, u32::try_from(looked_at).unwrap_or(u32::MAX))
            .map_err(HostPipelineError::from_error)?;
        let past_depth = usize::from(frames.len() == looked_at);
        let mut candidates = frames
            .into_iter()
            .filter(|frame| frame.index >= self.next_index)
            .collect::<Vec<_>>();
        for frame in &mut candidates {
            self.keep_visual(&mut frame.needs);
        }
        let sending = free.min(candidates.len().saturating_sub(past_depth));
        let mut horizon = None;
        let mut runs = Vec::with_capacity(sending);
        for position in 0..sending {
            let planned = self.plan_backward_runs(&candidates, position, &mut horizon, || {
                exporter
                    .prefetch_needs(project, REVERSE_RUN_FRAMES)
                    .map_err(HostPipelineError::from_error)
            })?;
            self.note_cursors(&candidates[position]);
            runs.push(planned);
        }
        metrics.evaluate = metrics.evaluate.saturating_add(evaluate_started.elapsed());
        for (frame, reverse_runs) in candidates.into_iter().zip(runs) {
            self.send_frame(frame, reverse_runs, worker, metrics)?;
        }
        Ok(())
    }

    pub(crate) fn send_frame(
        &mut self,
        frame: ExportFrameNeeds,
        reverse_runs: HashMap<DecodeCursorKey, Vec<MediaTime>>,
        worker: &DecodeWorker,
        metrics: &mut ExportMetrics,
    ) -> Result<(), HostPipelineError> {
        let ExportFrameNeeds { index, time, needs } = frame;
        let backpressured = worker.send(DecodeJob {
            generation: self.generation,
            index,
            time,
            needs,
            reverse_runs,
        })?;
        self.next_index = index.saturating_add(1);
        self.outstanding = self.outstanding.saturating_add(1);
        metrics.decode_backpressure = metrics
            .decode_backpressure
            .saturating_add(u64::from(backpressured));
        metrics.max_decode_queue = metrics.max_decode_queue.max(self.outstanding);
        Ok(())
    }

    pub(crate) fn keep_visual(&self, needs: &mut Vec<FrameNeed>) {
        needs.retain(|need| self.visual_sources.contains(&need.source_id));
    }

    pub(crate) fn note_cursors(&mut self, frame: &ExportFrameNeeds) {
        for need in &frame.needs {
            self.last_cursor_times
                .insert(decode_cursor_key(need), need.media_time);
        }
    }

    /// A cursor runs backward when its time is below the one it last asked for or above the one it
    /// asks for next. The run is planned once over `horizon` (evaluated on first use) up to where
    /// the cursor turns, stops, or the horizon ends. A single step back, such as a loop's wrap, is
    /// an ordinary seek; a window over it would decode the whole pass for two frames.
    pub(crate) fn plan_backward_runs(
        &mut self,
        candidates: &[ExportFrameNeeds],
        position: usize,
        horizon: &mut Option<Vec<ExportFrameNeeds>>,
        mut evaluate_horizon: impl FnMut() -> Result<Vec<ExportFrameNeeds>, HostPipelineError>,
    ) -> Result<HashMap<DecodeCursorKey, Vec<MediaTime>>, HostPipelineError> {
        let frame = &candidates[position];
        let mut runs = HashMap::new();
        for need in &frame.needs {
            let cursor = decode_cursor_key(need);
            if self
                .planned_runs
                .get(&cursor)
                .is_some_and(|until| *until >= frame.index)
            {
                continue;
            }
            let after = candidates
                .get(position + 1)
                .and_then(|next| cursor_time(next, &cursor));
            let backward = self
                .last_cursor_times
                .get(&cursor)
                .is_some_and(|previous| need.media_time < *previous)
                || after.is_some_and(|after| after < need.media_time);
            if !backward {
                continue;
            }
            if horizon.is_none() {
                *horizon = Some(evaluate_horizon()?);
            }
            let run = backward_run(horizon.as_deref().unwrap_or_default(), frame.index, &cursor);
            if run.times.len() > 2 {
                self.planned_runs.insert(cursor.clone(), run.until);
                runs.insert(cursor, run.times);
            }
        }
        Ok(runs)
    }

    /// Fails when the set is not the one expected next.
    pub fn accept(
        &mut self,
        frame: &DecodedFrameSet,
        expected_index: u64,
    ) -> Result<Acceptance, HostPipelineError> {
        self.outstanding = self.outstanding.saturating_sub(1);
        if frame.generation != self.generation || frame.index != expected_index {
            return Err(HostPipelineError::new(format!(
                "decode worker returned generation {} frame {} while expecting generation {} frame {}",
                frame.generation, frame.index, self.generation, expected_index
            )));
        }
        let stills = frame
            .frames
            .iter()
            .filter(|source| source.kind == MediaKind::Image);
        for still in stills {
            self.still_shapes
                .insert(still.source.clone(), still.shape());
        }
        let Some((source, time)) = &frame.cover else {
            return Ok(Acceptance::Accepted);
        };
        let shape = frame
            .frames
            .iter()
            .find(|decoded| decoded.source == *source && decoded.requested == *time)
            .map(DecodedSourceFrame::shape)
            .or_else(|| self.still_shapes.get(source).copied());
        Ok(match shape {
            Some(shape) if !shape.fills(self.canvas) => Acceptance::Refuted(source.clone()),
            _ => Acceptance::Accepted,
        })
    }
}

/// The code and evidence stay the error's own; the IDs joined to it decide nothing.
fn attributed(what: &str, error: HostPipelineError) -> HostPipelineError {
    error.prefix(format!("decoding {what}"))
}

pub fn describe_need(need: &FrameNeed) -> String {
    let reader = need
        .reader
        .as_ref()
        .map(|reader| format!(", read by {}", reader.as_str()))
        .unwrap_or_default();
    #[allow(clippy::cast_precision_loss)] // A time in words: three decimals of a second.
    let seconds = need.media_time.ticks() as f64 / alpha2_time::TICKS_PER_SECOND as f64;
    format!(
        "source {} (clip {}{reader}) at {seconds:.3} s",
        need.source_id.as_str(),
        need.clip_id.as_str(),
    )
}

/// Ordered as a shard evicts by: the later, the greater.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum NextRead {
    /// Later in the current frame, at this place in its order.
    ThisFrame(usize),
    /// In the next frame, at this place in its order.
    NextFrame(usize),
    /// First at this timeline time, after the next frame.
    Later(MediaTime),
    Never,
}

pub struct ExportDecodeState {
    pub providers: Arc<alpha2_host_pipeline::providers::ProviderMedia>,
    pub decoding: Arc<crate::recovery::ExportDecoding>,
    pub paths: HashMap<SourceId, alpha2_host_media::remote::SourceLocation>,
    pub kinds: HashMap<SourceId, MediaKind>,
    /// The color each video source's project declares, which its frames carry.
    pub declared_colors: HashMap<SourceId, alpha2_media::ColorMetadata>,
    pub decoders: HashMap<DecodeCursorKey, NativeExportDecoder>,
    pub decoded: HashMap<DecodeCursorKey, ExportDecodedPosition>,
    /// Sources the surface plan moved to software, and those whose hardware session already failed
    /// once this run.
    pub software_only: HashSet<SourceId>,
    /// Includes a fallback from hardware.
    pub decoder_threads: i64,
    /// `decoder_threads` until a pool sets it.
    pub hardware_decoder_threads: i64,
    /// 0 on a provider-only shard: placement gives it no decoder cursor or file still.
    pub max_sessions: usize,
    pub session_clock: u64,
    pub session_use: HashMap<DecodeCursorKey, u64>,
    /// Decides what closes and what is evicted.
    pub reads: Arc<CursorReads>,
    pub opened: HashSet<DecodeCursorKey>,
    /// Sessions opened again for a cursor that had one before: the cost of too few sessions.
    pub session_reopens: u64,
    pub handovers: u64,
    pub job_time: MediaTime,
    pub job_order: HashMap<DecodeCursorKey, usize>,
    pub job_position: usize,
    /// Ascending: the rest of the run the cursor's latest job planned.
    pub reverse_plans: HashMap<DecodeCursorKey, Vec<MediaTime>>,
    /// Measured by the cursor's last window, which sizes the next one.
    pub reverse_frame_bytes: HashMap<DecodeCursorKey, u64>,
    /// The cursors whose plans share the reverse cache now.
    pub job_cursors: HashSet<DecodeCursorKey>,
    pub reverse_windows: HashMap<DecodeCursorKey, ReverseWindow>,
    /// For a window built for a need that follows, the frame after each of its times; `None`
    /// after the source's last frame.
    pub reverse_following:
        HashMap<DecodeCursorKey, HashMap<MediaTime, Option<Arc<NativeVideoFrame>>>>,
    pub reverse_cache_bytes: u64,
    pub max_reverse_cache_bytes: u64,
    /// Zero keeps every reverse cursor in software.
    pub reverse_hardware_surfaces: usize,
    pub reverse_cache_hits: u64,
    pub reverse_windows_built: u64,
    pub software_decoded_frames: u64,
    pub hardware_decoded_frames: u64,
    pub hardware_fallbacks: HardwareFallbackCounts,
    #[cfg(all(target_os = "linux", feature = "hwdecode"))]
    pub shared_vulkan: Option<SharedVulkanContext>,
    #[cfg(all(target_os = "macos", feature = "hwdecode"))]
    pub shared_metal: Option<SharedMetalContext>,
    #[cfg(all(target_os = "windows", feature = "hwdecode"))]
    pub shared_d3d12: Option<SharedD3D12Context>,
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    pub hardware_required: bool,
    pub generation: u64,
    pub frame_index: u64,
    pub heartbeat: Arc<WorkerHeartbeat>,
    /// The fixtures decode cleanly everywhere, so the recoverable failure must be injected.
    #[cfg(test)]
    pub reverse_window_unsupported_after: Option<usize>,
    /// See [`SLOW_DECODE_JOBS`].
    #[cfg(test)]
    pub slow_jobs: Option<Duration>,
}

/// 1080p at 8-bit 4:2:0, until a window has measured it.
const DEFAULT_REVERSE_FRAME_BYTES: u64 = 1920 * 1080 * 3 / 2;

pub type ReverseWindow = alpha2_host_media::reverse_window::ReverseWindow<NativeVideoFrame>;

fn frame_bytes(frame: &NativeVideoFrame) -> u64 {
    frame.retained_bytes()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DecodePlace {
    Hardware,
    Software,
}

struct NextReverseWindow {
    share: u64,
    times: Vec<MediaTime>,
    place: DecodePlace,
}

pub struct ExportDecodedPosition {
    pub requested: MediaTime,
    pub frame: Arc<NativeVideoFrame>,
    /// The frame after `frame`, taken from the decoder for a need that follows. The decoder
    /// stands after it, so the next request tests it before decoding on.
    pub following: Option<Arc<NativeVideoFrame>>,
}

fn goes_on(decoder: &NativeExportDecoder, position: MediaTime, requested: MediaTime) -> bool {
    route(position, requested, decoder.refill(), || {
        decoder.keyframe_before(requested)
    }) == Route::DecodeOn
}

impl ExportDecodeState {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(
        project: &Project,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
    ) -> Result<Self, HostPipelineError> {
        Self::new_with_limits(
            project,
            assets,
            alpha2_native::codec_thread_budget(),
            usize::MAX,
            128 * 1024 * 1024,
        )
    }

    pub fn new_with_limits(
        project: &Project,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        decoder_threads: i64,
        max_sessions: usize,
        max_reverse_cache_bytes: u64,
    ) -> Result<Self, HostPipelineError> {
        Self::new_with_limits_and_vulkan(
            project,
            assets,
            decoder_threads,
            max_sessions,
            max_reverse_cache_bytes,
            #[cfg(all(target_os = "linux", feature = "hwdecode"))]
            None,
            #[cfg(all(target_os = "macos", feature = "hwdecode"))]
            None,
            #[cfg(all(target_os = "windows", feature = "hwdecode"))]
            None,
            #[cfg(all(
                any(target_os = "linux", target_os = "macos", target_os = "windows"),
                feature = "hwdecode"
            ))]
            false,
        )
    }

    pub fn new_with_limits_and_vulkan(
        project: &Project,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        decoder_threads: i64,
        max_sessions: usize,
        max_reverse_cache_bytes: u64,
        #[cfg(all(target_os = "linux", feature = "hwdecode"))] shared_vulkan: Option<
            SharedVulkanContext,
        >,
        #[cfg(all(target_os = "macos", feature = "hwdecode"))] shared_metal: Option<
            SharedMetalContext,
        >,
        #[cfg(all(target_os = "windows", feature = "hwdecode"))] shared_d3d12: Option<
            SharedD3D12Context,
        >,
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        hardware_required: bool,
    ) -> Result<Self, HostPipelineError> {
        let mut paths = HashMap::new();
        let mut kinds = HashMap::new();
        for source in project
            .used_sources()
            .into_iter()
            .filter(|source| source.is_host_supplied())
        {
            kinds.insert(source.id.clone(), source.kind);
            if source.provider.is_some() {
                continue;
            }
            let path = assets.get(source.id.as_str()).ok_or_else(|| {
                HostPipelineError::missing_input(format!(
                    "missing uploaded asset {}",
                    source.id.as_str()
                ))
            })?;
            paths.insert(source.id.clone(), path.clone());
        }
        Ok(Self {
            providers: alpha2_host_pipeline::providers::ProviderMedia::none(),
            decoding: Arc::default(),
            paths,
            kinds,
            declared_colors: crate::frames::declared_video_colors(project),
            decoders: HashMap::new(),
            decoded: HashMap::new(),
            software_only: HashSet::new(),
            decoder_threads,
            hardware_decoder_threads: decoder_threads,
            max_sessions,
            session_clock: 0,
            session_use: HashMap::new(),
            reads: Arc::default(),
            opened: HashSet::new(),
            session_reopens: 0,
            handovers: 0,
            job_time: MediaTime::ZERO,
            job_order: HashMap::new(),
            job_position: 0,
            reverse_plans: HashMap::new(),
            reverse_frame_bytes: HashMap::new(),
            job_cursors: HashSet::new(),
            reverse_windows: HashMap::new(),
            reverse_following: HashMap::new(),
            reverse_cache_bytes: 0,
            max_reverse_cache_bytes,
            reverse_hardware_surfaces: 0,
            reverse_cache_hits: 0,
            reverse_windows_built: 0,
            software_decoded_frames: 0,
            hardware_decoded_frames: 0,
            hardware_fallbacks: HardwareFallbackCounts::default(),
            #[cfg(all(target_os = "linux", feature = "hwdecode"))]
            shared_vulkan,
            #[cfg(all(target_os = "macos", feature = "hwdecode"))]
            shared_metal,
            #[cfg(all(target_os = "windows", feature = "hwdecode"))]
            shared_d3d12,
            #[cfg(all(
                any(target_os = "linux", target_os = "macos", target_os = "windows"),
                feature = "hwdecode"
            ))]
            hardware_required,
            generation: 0,
            frame_index: 0,
            heartbeat: Arc::default(),
            #[cfg(test)]
            reverse_window_unsupported_after: None,
            #[cfg(test)]
            slow_jobs: None,
        })
    }

    pub fn decode_job(
        &mut self,
        job: DecodeJob,
        cancel: &CancelToken,
    ) -> Result<DecodedFrameSet, HostPipelineError> {
        let _work = self.heartbeat.begin_work();
        #[cfg(test)]
        if let Some(slow) = self.slow_jobs {
            let started = Instant::now();
            while started.elapsed() < slow && !cancel.is_cancelled() {
                thread::sleep(Duration::from_millis(1));
            }
        }
        let decoded = self.decode_job_frames(job, cancel);
        self.heartbeat.set_activity(None);
        decoded
    }

    /// Watched as a decoder operation ([`WorkerHeartbeat::begin_close`]); a shard stuck here would
    /// otherwise hang the pool's join after every frame was decoded.
    pub fn close(self) {
        let _work = self.heartbeat.begin_close();
        drop(self);
    }

    fn decode_job_frames(
        &mut self,
        mut job: DecodeJob,
        cancel: &CancelToken,
    ) -> Result<DecodedFrameSet, HostPipelineError> {
        self.generation = job.generation;
        self.frame_index = job.index;
        let started = Instant::now();
        let hits_before = self.reverse_cache_hits;
        let windows_before = self.reverse_windows_built;
        let software_before = self.software_decoded_frames;
        let hardware_before = self.hardware_decoded_frames;
        let fallbacks_before = self.hardware_fallbacks.clone();
        let reopens_before = self.session_reopens;
        let handovers_before = self.handovers;
        self.job_time = job.time;
        self.close_finished_sessions(job.time);
        self.job_cursors = job.needs.iter().map(decode_cursor_key).collect();
        for (cursor, mut times) in std::mem::take(&mut job.reverse_runs) {
            times.sort_unstable();
            times.dedup();
            self.reverse_plans.insert(cursor, times);
        }
        job.needs.sort_by(|left, right| {
            left.source_id
                .as_str()
                .cmp(right.source_id.as_str())
                .then(left.clip_id.as_str().cmp(right.clip_id.as_str()))
                .then(left.media_time.cmp(&right.media_time))
        });
        let stills = shown_stills(&job.needs, &self.kinds);
        let cover = cover_of(&job.needs);
        self.job_order.clear();
        for (position, need) in job.needs.iter().enumerate() {
            self.job_order
                .entry(decode_cursor_key(need))
                .or_insert(position);
        }
        let mut frames = Vec::<DecodedSourceFrame>::with_capacity(job.needs.len());
        for (position, need) in job.needs.into_iter().enumerate() {
            self.job_position = position;
            if cancel.is_cancelled() {
                return Err(HostPipelineError::new("decode worker was cancelled"));
            }
            if self.kinds.get(&need.source_id) == Some(&MediaKind::Image)
                && frames.iter().any(|frame| frame.source == need.source_id)
            {
                continue;
            }
            let what = describe_need(&need);
            self.heartbeat
                .set_activity(Some(crate::heartbeat::Activity {
                    what: what.clone(),
                    provider: self.providers.supplies(&need.source_id),
                }));
            // A decoder's own message names a stage, not the source, clip or time.
            let decoded = self
                .decode_need(&need, cancel)
                .map_err(|error| attributed(&what, error))?;
            if let Some(frame) = decoded {
                frames.push(frame);
            }
        }
        self.job_order.clear();
        self.close_finished_sessions(job.time);
        let bytes = unique_decoded_frame_bytes(&frames);
        // Untouched sessions report zero, so draining all of them gives the same total.
        let stage_timings = self
            .decoders
            .values_mut()
            .fold(DecodeStageTimings::default(), |total, decoder| {
                total.merged(decoder.take_stage_timings())
            });
        Ok(DecodedFrameSet {
            generation: job.generation,
            index: job.index,
            time: job.time,
            frames,
            stills,
            cover,
            bytes,
            decode_time: started.elapsed(),
            stage_timings,
            reverse_cache_hits: self.reverse_cache_hits.saturating_sub(hits_before),
            reverse_windows_built: self.reverse_windows_built.saturating_sub(windows_before),
            reverse_cache_bytes: self.reverse_cache_bytes,
            software_decoded_frames: self.software_decoded_frames.saturating_sub(software_before),
            hardware_decoded_frames: self.hardware_decoded_frames.saturating_sub(hardware_before),
            hardware_fallbacks: self.hardware_fallbacks.clone().since(&fallbacks_before),
            decoder_session_reopens: self.session_reopens.saturating_sub(reopens_before),
            decoder_handovers: self.handovers.saturating_sub(handovers_before),
        })
    }

    fn open_session(
        &mut self,
        cursor: &DecodeCursorKey,
        kind: MediaKind,
        requested: MediaTime,
        following: bool,
    ) -> Result<(), HostPipelineError> {
        if kind != MediaKind::Video {
            self.evict_decoder_session();
            let decoder = self.open_decoder(&cursor.0, kind)?;
            self.insert_session(cursor, kind, decoder);
            return Ok(());
        }
        let place = self.decode_place(cursor, requested, following);
        if let Some(parked) = self.cheapest_parked(&cursor.0, place, requested) {
            self.adopt(&parked, cursor);
            return Ok(());
        }
        self.evict_decoder_session();
        let decoder = self.open_video(&cursor.0, place)?;
        self.insert_session(cursor, kind, decoder);
        Ok(())
    }

    fn decode_place(
        &self,
        cursor: &DecodeCursorKey,
        requested: MediaTime,
        following: bool,
    ) -> DecodePlace {
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        let has_context = self.has_hardware_context();
        #[cfg(not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )))]
        let has_context = false;
        if !has_context || self.software_only.contains(&cursor.0) {
            return DecodePlace::Software;
        }
        if self.requires_hardware() {
            return DecodePlace::Hardware;
        }
        let sized = self.reverse_hardware_surfaces == 0 || self.known_frame_bytes(cursor).is_some();
        match self.next_reverse_window(cursor, requested, following) {
            Some(window) if sized => window.place,
            _ => DecodePlace::Hardware,
        }
    }

    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    const fn has_hardware_context(&self) -> bool {
        #[cfg(all(target_os = "linux", feature = "hwdecode"))]
        return self.shared_vulkan.is_some();
        #[cfg(all(target_os = "macos", feature = "hwdecode"))]
        return self.shared_metal.is_some();
        #[cfg(all(target_os = "windows", feature = "hwdecode"))]
        return self.shared_d3d12.is_some();
    }

    fn open_video(
        &mut self,
        source: &SourceId,
        place: DecodePlace,
    ) -> Result<NativeExportDecoder, HostPipelineError> {
        if place == DecodePlace::Hardware || self.software_only.contains(source) {
            return self.open_decoder(source, MediaKind::Video);
        }
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        if self.has_hardware_context() {
            self.record_fallback(
                HardwareDecodeFallback::ReverseWindow,
                "a reverse window decodes in software",
            );
        }
        self.open_software(source)
    }

    fn insert_session(
        &mut self,
        cursor: &DecodeCursorKey,
        kind: MediaKind,
        decoder: NativeExportDecoder,
    ) {
        // A still's session closes once its picture is decoded, every time: only videos reopen.
        if kind == MediaKind::Video && !self.opened.insert(cursor.clone()) {
            self.session_reopens = self.session_reopens.saturating_add(1);
        }
        self.decoders.insert(cursor.clone(), decoder);
    }

    /// A backward run keeps its plan, so a window evicted mid-run is built again from what is left.
    fn close_session(&mut self, cursor: &DecodeCursorKey) {
        self.decoders.remove(cursor);
        self.decoded.remove(cursor);
        self.session_use.remove(cursor);
        self.drop_reverse_window(cursor);
    }

    fn decode_in_software(&mut self, sources: &HashSet<SourceId>) {
        let _work = self.heartbeat.begin_work();
        let hardware = self
            .decoders
            .iter()
            .filter(|(cursor, decoder)| sources.contains(&cursor.0) && decoder.is_hardware())
            .map(|(cursor, _)| cursor.clone())
            .collect::<Vec<_>>();
        for cursor in hardware {
            self.close_session(&cursor);
        }
        self.software_only.extend(sources.iter().cloned());
    }

    fn close_finished_sessions(&mut self, time: MediaTime) {
        let finished = self
            .decoders
            .keys()
            .filter(|cursor| self.reads.finished(cursor, time))
            .cloned()
            .collect::<Vec<_>>();
        for cursor in finished {
            let parks = self.kinds.get(&cursor.0) == Some(&MediaKind::Video)
                && self.reads.source_next_read(&cursor.0, time).is_some();
            if parks {
                self.drop_reverse_window(&cursor);
            } else {
                self.close_session(&cursor);
            }
            self.reverse_plans.remove(&cursor);
            self.reverse_frame_bytes.remove(&cursor);
        }
    }

    fn cheapest_parked(
        &self,
        source: &SourceId,
        place: DecodePlace,
        requested: MediaTime,
    ) -> Option<DecodeCursorKey> {
        self.decoders
            .iter()
            .filter(|(cursor, decoder)| {
                &cursor.0 == source
                    && self.reads.finished(cursor, self.job_time)
                    && decoder.is_hardware() == (place == DecodePlace::Hardware)
            })
            .map(|(cursor, decoder)| {
                let stopped = self.decoded.get(cursor).map(|position| position.requested);
                let route = match stopped {
                    Some(stopped) if goes_on(decoder, stopped, requested) => 2,
                    Some(stopped) if stopped <= requested => 1,
                    _ => 0,
                };
                ((route, stopped, std::cmp::Reverse(cursor)), cursor)
            })
            .max_by(|left, right| left.0.cmp(&right.0))
            .map(|(_, cursor)| cursor.clone())
    }

    fn adopt(&mut self, parked: &DecodeCursorKey, cursor: &DecodeCursorKey) {
        if let Some(decoder) = self.decoders.remove(parked) {
            self.decoders.insert(cursor.clone(), decoder);
        }
        if let Some(position) = self.decoded.remove(parked) {
            self.decoded.insert(cursor.clone(), position);
        }
        self.session_use.remove(parked);
        self.opened.insert(cursor.clone());
        self.handovers = self.handovers.saturating_add(1);
    }

    /// Every software fallback is recorded with a typed reason. Under `hardware-required` a
    /// hardware failure is an error instead.
    fn open_decoder(
        &mut self,
        source: &SourceId,
        kind: MediaKind,
    ) -> Result<NativeExportDecoder, HostPipelineError> {
        self.heartbeat.beat();
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        let path = self.source_path(source)?.clone();
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        let declared = self.declared_colors.get(source).copied();
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        if kind == MediaKind::Video && !self.software_only.contains(source) {
            #[cfg(all(target_os = "linux", feature = "hwdecode"))]
            let attempt = self.shared_vulkan.as_ref().map(|context| {
                let opening = self.heartbeat.begin_hardware_open();
                let opened = NativeExportDecoder::open_vulkan(
                    &path,
                    self.hardware_decoder_threads,
                    context,
                    self.generation,
                )
                .and_then(|decoder| decoder.with_declared_color(declared));
                if opened.is_ok() {
                    opening.opened();
                }
                opened
            });
            #[cfg(all(target_os = "macos", feature = "hwdecode"))]
            let attempt = self.shared_metal.as_ref().map(|context| {
                let opening = self.heartbeat.begin_hardware_open();
                let opened = NativeExportDecoder::open_videotoolbox(
                    &path,
                    self.hardware_decoder_threads,
                    context,
                    self.generation,
                )
                .and_then(|decoder| decoder.with_declared_color(declared));
                if opened.is_ok() {
                    opening.opened();
                }
                opened
            });
            #[cfg(all(target_os = "windows", feature = "hwdecode"))]
            let attempt = self.shared_d3d12.as_ref().map(|context| {
                let opening = self.heartbeat.begin_hardware_open();
                let opened = NativeExportDecoder::open_d3d12(
                    &path,
                    self.hardware_decoder_threads,
                    context,
                    self.generation,
                )
                .and_then(|decoder| decoder.with_declared_color(declared));
                if opened.is_ok() {
                    opening.opened();
                }
                opened
            });
            match attempt {
                Some(Ok(decoder)) => return self.hardware_session(source, &path, decoder),
                Some(Err(error)) => {
                    if self.hardware_required {
                        return Err(HostPipelineError::new(format!(
                            "hardware decode is required: {error}"
                        )));
                    }
                    self.record_fallback(error.reason, &error.source.to_string());
                    // Later cursors and reopens would fail the same way, each paying a full
                    // hardware `avcodec_open2`.
                    self.software_only.insert(source.clone());
                }
                None => {}
            }
        }
        #[cfg(not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )))]
        let _ = kind;
        self.open_software(source)
    }

    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    fn hardware_session(
        &self,
        source: &SourceId,
        path: &alpha2_host_media::remote::SourceLocation,
        decoder: NativeExportDecoder,
    ) -> Result<NativeExportDecoder, HostPipelineError> {
        if self.hardware_required && decoder.decodes_alpha_stream() {
            return Err(HostPipelineError::new(format!(
                "hardware decode is required: source {} carries VP9 alpha, whose alpha plane \
                 decodes on the CPU",
                source.as_str()
            )));
        }
        if let Some(dropped) = decoder.dropped_layer() {
            self.decoding.note_dropped_layer(source, dropped);
        }
        Ok(crate::recovery::export(
            decoder,
            source,
            path,
            &self.decoding,
        ))
    }

    fn open_software(&self, source: &SourceId) -> Result<NativeExportDecoder, HostPipelineError> {
        let path = self.source_path(source)?;
        self.heartbeat.beat();
        let decoder = NativeExportDecoder::open_with_threads(path, self.decoder_threads)
            .map_err(HostPipelineError::from_error)?
            .with_declared_color(self.declared_colors.get(source).copied())
            .map_err(|error| HostPipelineError::from_error(error.source))?;
        if let Some(dropped) = decoder.dropped_layer() {
            self.decoding.note_dropped_layer(source, dropped);
        }
        Ok(crate::recovery::export(
            decoder,
            source,
            path,
            &self.decoding,
        ))
    }

    fn source_path(
        &self,
        source: &SourceId,
    ) -> Result<&alpha2_host_media::remote::SourceLocation, HostPipelineError> {
        self.paths.get(source).ok_or_else(|| {
            HostPipelineError::missing_input(format!("missing source path for {}", source.as_str()))
        })
    }

    fn record_fallback(&mut self, reason: HardwareDecodeFallback, message: &str) {
        self.hardware_fallbacks.record(reason, message);
    }

    #[cfg_attr(
        not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )),
        allow(clippy::unused_self)
    )]
    const fn requires_hardware(&self) -> bool {
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        {
            self.hardware_required
        }
        #[cfg(not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )))]
        {
            false
        }
    }

    /// The session is discarded rather than fed the same packet again, and the source is pinned to
    /// software so later cursors and seeks do not retry hardware every frame.
    fn fall_back_to_software(
        &mut self,
        cursor: &DecodeCursorKey,
        reason: HardwareDecodeFallback,
        message: &str,
    ) -> Result<(), HostPipelineError> {
        self.record_fallback(reason, message);
        self.software_only.insert(cursor.0.clone());
        self.decoders.remove(cursor);
        self.decoded.remove(cursor);
        self.drop_reverse_window(cursor);
        let decoder = self.open_software(&cursor.0)?;
        self.decoders.insert(cursor.clone(), decoder);
        Ok(())
    }

    fn apply_tally(&mut self, tally: DecodeTally) {
        self.software_decoded_frames = self.software_decoded_frames.saturating_add(tally.software);
        self.hardware_decoded_frames = self.hardware_decoded_frames.saturating_add(tally.hardware);
    }

    #[allow(clippy::too_many_lines)]
    pub fn decode_need(
        &mut self,
        need: &FrameNeed,
        cancel: &CancelToken,
    ) -> Result<Option<DecodedSourceFrame>, HostPipelineError> {
        let kind = self.kinds.get(&need.source_id).copied().ok_or_else(|| {
            HostPipelineError::new(format!("unknown source {}", need.source_id.as_str()))
        })?;
        if kind == MediaKind::Audio {
            return Ok(None);
        }
        if self.providers.supplies(&need.source_id) {
            let frame = self
                .providers
                .frame_watched(
                    &decode_cursor_key(need),
                    need.media_time,
                    self.frame_index,
                    cancel,
                    Some(&crate::heartbeat::ProviderHeartbeat(&self.heartbeat)),
                )
                .map_err(crate::providers::provider_error)?;
            let following = if need.following && kind == MediaKind::Video {
                let after = self
                    .providers
                    .following_watched(
                        &decode_cursor_key(need),
                        &frame,
                        self.frame_index,
                        cancel,
                        Some(&crate::heartbeat::ProviderHeartbeat(&self.heartbeat)),
                    )
                    .map_err(crate::providers::provider_error)?
                    .map(|after| Arc::new(NativeVideoFrame::Cpu(after)));
                Some(DecodedFollowing::of(after.as_ref()))
            } else {
                None
            };
            return Ok(Some(DecodedSourceFrame {
                source: need.source_id.clone(),
                clip: need.clip_id.clone(),
                requested: need.media_time,
                kind,
                frame: Arc::new(NativeVideoFrame::Cpu(frame)),
                following,
            }));
        }
        let cursor = decode_cursor_key(need);
        if !self.decoders.contains_key(&cursor) {
            self.open_session(&cursor, kind, need.media_time, need.following)?;
        }
        self.session_clock = self.session_clock.saturating_add(1);
        self.session_use.insert(cursor.clone(), self.session_clock);
        let (frame, following) = if kind == MediaKind::Image {
            let decoder = self
                .decoders
                .get_mut(&cursor)
                .ok_or_else(|| HostPipelineError::new("decoder disappeared"))?;
            self.heartbeat.beat();
            let Some(frame) = decoder
                .decode_video_next(cancel)
                .map_err(HostPipelineError::from_error)?
            else {
                return Err(HostPipelineError::new(format!(
                    "image source {} did not decode a frame",
                    need.source_id.as_str()
                )));
            };
            self.decoders.remove(&cursor);
            self.session_use.remove(&cursor);
            // Stills decode on the CPU by design, so they stay out of the hardware/software counts
            // and must not look like a fallback in a hardware-required run.
            (Arc::new(frame), None)
        } else {
            self.decode_video(
                &decode_cursor_key(need),
                need.media_time,
                need.following,
                cancel,
            )?
        };
        Ok(Some(DecodedSourceFrame {
            source: need.source_id.clone(),
            clip: need.clip_id.clone(),
            requested: need.media_time,
            kind,
            frame,
            following,
        }))
    }

    /// After a surface the hardware path cannot import, the session is reopened and the request
    /// decoded again from a keyframe, which keeps timestamps and frame selection identical to a
    /// run that never used hardware.
    /// With `following`, also the frame after the presented one.
    pub fn decode_video(
        &mut self,
        cursor: &DecodeCursorKey,
        requested: MediaTime,
        following: bool,
        cancel: &CancelToken,
    ) -> Result<DecodedPair, HostPipelineError> {
        let source = &cursor.0;
        match self.decode_video_once(cursor, requested, following, cancel) {
            Ok(frame) => Ok(frame),
            Err(DecodeVideoFailure::Fatal(error)) => Err(error),
            Err(DecodeVideoFailure::Hardware { reason, message }) => {
                if self.requires_hardware() {
                    return Err(HostPipelineError::new(format!(
                        "hardware decode is required but source {} cannot use it ({}): {message}",
                        source.as_str(),
                        reason.as_str()
                    )));
                }
                self.fall_back_to_software(cursor, reason, &message)?;
                self.decode_video_once(cursor, requested, following, cancel)
                    .map_err(DecodeVideoFailure::into_error)
            }
        }
    }

    fn decode_video_once(
        &mut self,
        cursor: &DecodeCursorKey,
        requested: MediaTime,
        following: bool,
        cancel: &CancelToken,
    ) -> Result<DecodedPair, DecodeVideoFailure> {
        let source = &cursor.0;
        if let Some(frame) = self.reverse_window_frame(cursor, requested, following) {
            return Ok(frame);
        }
        if self.plans_next(cursor, requested) {
            self.build_reverse_window(cursor, requested, following, cancel)?;
            if let Some(frame) = self.reverse_window_frame(cursor, requested, following) {
                return Ok(frame);
            }
        }
        let decoder = self.decoders.get_mut(cursor).ok_or_else(|| {
            DecodeVideoFailure::Fatal(HostPipelineError::new("decoder disappeared"))
        })?;
        let mut tally = DecodeTally::default();
        let previous = self.decoded.remove(cursor);
        let mut position = if let Some(position) =
            previous.filter(|item| goes_on(decoder, item.requested, requested))
        {
            position
        } else {
            self.heartbeat.beat();
            let frame = decoder
                .seek_video(
                    DecodeRequest {
                        source: source.clone(),
                        time: requested,
                        kind: DecodeRequestKind::Seek,
                        generation: 0,
                    },
                    cancel,
                )
                .map_err(|error| DecodeVideoFailure::classify(&error, decoder))?;
            tally.count(&frame);
            ExportDecodedPosition {
                requested,
                frame: Arc::new(frame),
                following: None,
            }
        };
        // The frame presented at `requested` is the last one at or before its deadline; the next
        // stays in the decoder.
        let deadline = decoder.presentation_deadline(requested);
        if let Some(kept) = position.following.take_if(|kept| kept.pts() <= deadline) {
            position.frame = kept;
        }
        while position.following.is_none() && {
            self.heartbeat.beat();
            decoder
                .peek_video_pts(cancel)
                .map_err(|error| DecodeVideoFailure::classify(&error, decoder))?
                .is_some_and(|pts| pts <= deadline)
        } {
            self.heartbeat.beat();
            let frame = decoder
                .decode_video_next(cancel)
                .map_err(|error| DecodeVideoFailure::classify(&error, decoder))?
                .ok_or_else(|| {
                    DecodeVideoFailure::Fatal(HostPipelineError::new("a peeked frame disappeared"))
                })?;
            tally.count(&frame);
            position.frame = Arc::new(frame);
        }
        position.requested = requested;
        let mut followed = None;
        if following {
            if position.following.is_none() {
                self.heartbeat.beat();
                let after = decoder
                    .peek_video_pts(cancel)
                    .and_then(|peeked| match peeked {
                        Some(_) => decoder.decode_video_next(cancel),
                        None => Ok(None),
                    })
                    .map_err(|error| DecodeVideoFailure::classify(&error, decoder))?;
                if let Some(after) = after {
                    tally.count(&after);
                    position.following = Some(Arc::new(after));
                }
            }
            followed = Some(DecodedFollowing::of(position.following.as_ref()));
        }
        let frame = Arc::clone(&position.frame);
        self.decoded.insert(cursor.clone(), position);
        self.apply_tally(tally);
        Ok((frame, followed))
    }

    /// Closes the session read next the latest, as the timeline says (Belady's rule). With every
    /// cursor read in one order per frame, LRU would close the very next one and reopen every
    /// session every frame.
    fn evict_decoder_session(&mut self) {
        if self.decoders.len() < self.max_sessions {
            return;
        }
        let Some(cursor) = self
            .decoders
            .keys()
            .max_by_key(|cursor| {
                (
                    self.next_read_rank(cursor),
                    self.parked_rank(cursor),
                    std::cmp::Reverse(self.session_use.get(*cursor).copied().unwrap_or(0)),
                    std::cmp::Reverse(*cursor),
                )
            })
            .cloned()
        else {
            return;
        };
        self.close_session(&cursor);
    }

    fn parked_rank(&self, cursor: &DecodeCursorKey) -> NextRead {
        if !self.reads.finished(cursor, self.job_time) {
            return NextRead::ThisFrame(0);
        }
        self.reads
            .source_next_read(&cursor.0, self.job_time)
            .map_or(NextRead::Never, NextRead::Later)
    }

    /// Within this frame cursors are read in the job's order; one not read this frame is read when
    /// the timeline says, and one read no more ranks latest.
    fn next_read_rank(&self, cursor: &DecodeCursorKey) -> NextRead {
        if let Some(&position) = self.job_order.get(cursor) {
            return if position >= self.job_position {
                NextRead::ThisFrame(position)
            } else {
                NextRead::NextFrame(position)
            };
        }
        if !self.reads.knows(cursor) {
            // Not known: as soon as can be after this frame.
            return NextRead::NextFrame(usize::MAX);
        }
        match self.reads.next_read(cursor, self.job_time) {
            None => NextRead::Never,
            Some(time) if time > self.job_time => NextRead::Later(time),
            // Read now by the spans though not by this frame: another reader of the same source
            // asked for it.
            Some(_) => NextRead::NextFrame(usize::MAX),
        }
    }

    /// Counted as a hit. A request above everything the window holds means the cursor turned
    /// forward, so the window and plan are dropped.
    fn reverse_window_frame(
        &mut self,
        cursor: &DecodeCursorKey,
        requested: MediaTime,
        following: bool,
    ) -> Option<DecodedPair> {
        let window = self.reverse_windows.get(cursor)?;
        if let Some(frame) = window.get(requested) {
            let followed = if following {
                let kept = self.reverse_following.get(cursor)?.get(&requested)?;
                Some(DecodedFollowing::of(kept.as_ref()))
            } else {
                None
            };
            let frame = Arc::clone(frame);
            self.reverse_cache_hits = self.reverse_cache_hits.saturating_add(1);
            return Some((frame, followed));
        }
        if window.last_time().is_some_and(|top| requested > top) {
            self.drop_reverse_window(cursor);
            self.reverse_plans.remove(cursor);
        }
        None
    }

    /// Drops the times the run has passed first.
    fn plans_next(&mut self, cursor: &DecodeCursorKey, requested: MediaTime) -> bool {
        let Some(plan) = self.reverse_plans.get_mut(cursor) else {
            return false;
        };
        plan.truncate(plan.partition_point(|time| *time <= requested));
        if plan.is_empty() {
            self.reverse_plans.remove(cursor);
            return false;
        }
        plan.last() == Some(&requested)
    }

    fn drop_reverse_window(&mut self, cursor: &DecodeCursorKey) {
        if let Some(window) = self.reverse_windows.remove(cursor) {
            self.reverse_cache_bytes = self.reverse_cache_bytes.saturating_sub(window.bytes());
        }
        if !self.reverse_following.is_empty() {
            self.reverse_following.remove(cursor);
        }
    }

    /// What the last window measured, else the current frame, else the probe's picture size, else
    /// 8-bit 4:2:0.
    fn expected_frame_bytes(&self, cursor: &DecodeCursorKey) -> u64 {
        self.known_frame_bytes(cursor)
            .unwrap_or(DEFAULT_REVERSE_FRAME_BYTES)
    }

    fn known_frame_bytes(&self, cursor: &DecodeCursorKey) -> Option<u64> {
        self.reverse_frame_bytes
            .get(cursor)
            .copied()
            .or_else(|| {
                self.decoded
                    .get(cursor)
                    .map(|position| position.frame.retained_bytes())
            })
            .or_else(|| {
                let session = self.decoders.get(cursor).or_else(|| {
                    self.decoders
                        .iter()
                        .find(|(open, _)| open.0 == cursor.0)
                        .map(|(_, decoder)| decoder)
                });
                session.and_then(|decoder| {
                    decoder
                        .streams()
                        .iter()
                        .find(|stream| stream.dimensions.is_some())
                        .and_then(crate::assets::VideoFrameSize::of)
                        .map(|frames| frames.bytes)
                })
            })
            .filter(|bytes| *bytes > 0)
    }

    fn next_reverse_window(
        &self,
        cursor: &DecodeCursorKey,
        requested: MediaTime,
        following: bool,
    ) -> Option<NextReverseWindow> {
        let plan = self.reverse_plans.get(cursor)?;
        let plan = &plan[..plan.partition_point(|time| *time <= requested)];
        if plan.last() != Some(&requested) {
            return None;
        }
        // Every cursor running backward this frame gets an equal share; a plan whose cursor this
        // frame does not ask for takes none.
        let backward_cursors = self
            .reverse_plans
            .keys()
            .filter(|planned| self.job_cursors.contains(*planned))
            .count()
            .max(1);
        let backward_cursors = u64::try_from(backward_cursors).unwrap_or(u64::MAX);
        let share = (self.max_reverse_cache_bytes / backward_cursors).max(1);
        let mut capacity = usize::try_from(share / self.expected_frame_bytes(cursor).max(1))
            .unwrap_or(usize::MAX)
            .max(1);
        let surfaces = self
            .reverse_hardware_surfaces
            .saturating_sub(usize::from(following));
        if self.requires_hardware() {
            capacity = capacity.min(surfaces.max(1));
        }
        let times = plan[plan.len().saturating_sub(capacity)..].to_vec();
        let place = if times.len() <= surfaces {
            DecodePlace::Hardware
        } else {
            DecodePlace::Software
        };
        Some(NextReverseWindow {
            share,
            times,
            place,
        })
    }

    #[allow(clippy::too_many_lines)]
    fn build_reverse_window(
        &mut self,
        cursor: &DecodeCursorKey,
        requested: MediaTime,
        following: bool,
        cancel: &CancelToken,
    ) -> Result<(), DecodeVideoFailure> {
        let source = &cursor.0;
        if self.kinds.get(source) != Some(&MediaKind::Video) {
            return Ok(());
        }
        let Some(NextReverseWindow {
            share,
            times: ordered,
            place,
        }) = self.next_reverse_window(cursor, requested, following)
        else {
            return Ok(());
        };
        if place == DecodePlace::Software && self.requires_hardware() {
            return Err(DecodeVideoFailure::Fatal(HostPipelineError::new(format!(
                "hardware decode is required but source {} runs backward and ALPHA2_REVERSE_DECODE_SURFACES allows no reverse window",
                source.as_str()
            ))));
        }
        if place == DecodePlace::Software
            && self
                .decoders
                .get(cursor)
                .is_some_and(NativeExportDecoder::is_hardware)
        {
            self.decoders.remove(cursor);
            self.decoded.remove(cursor);
        }
        if !self.decoders.contains_key(cursor) {
            self.evict_decoder_session();
            let decoder = self
                .open_video(source, place)
                .map_err(DecodeVideoFailure::Fatal)?;
            self.insert_session(cursor, MediaKind::Video, decoder);
        }
        self.drop_reverse_window(cursor);
        let decoder = self.decoders.get_mut(cursor).ok_or_else(|| {
            DecodeVideoFailure::Fatal(HostPipelineError::new("decoder disappeared"))
        })?;
        self.heartbeat.beat();
        let first = decoder
            .seek_video(
                DecodeRequest {
                    source: source.clone(),
                    time: ordered[0],
                    kind: DecodeRequestKind::Seek,
                    generation: 0,
                },
                cancel,
            )
            .map_err(|error| DecodeVideoFailure::classify(&error, decoder))?;
        let mut tally = DecodeTally::default();
        tally.count(&first);
        let mut current = Arc::new(first);
        let mut window = ReverseWindow::new(share);
        let mut unfollowed = Vec::new();
        let mut followed = Vec::new();
        for target in ordered {
            // As on the forward path, each target keeps the last frame at or before its deadline.
            let deadline = decoder.presentation_deadline(target);
            while {
                self.heartbeat.beat();
                decoder
                    .peek_video_pts(cancel)
                    .map_err(|error| DecodeVideoFailure::classify(&error, decoder))?
                    .is_some_and(|pts| pts <= deadline)
            } {
                #[cfg(test)]
                if let Some(remaining) = self.reverse_window_unsupported_after.as_mut() {
                    if *remaining == 0 {
                        // Consumed here so the software retry succeeds: a fallback, not a loop.
                        self.reverse_window_unsupported_after = None;
                        return Err(DecodeVideoFailure::Hardware {
                            reason: HardwareDecodeFallback::UnsupportedSurfaceFormat,
                            message: "injected surface format".to_owned(),
                        });
                    }
                    *remaining -= 1;
                }
                self.heartbeat.beat();
                let frame = decoder
                    .decode_video_next(cancel)
                    .map_err(|error| DecodeVideoFailure::classify(&error, decoder))?
                    .ok_or_else(|| {
                        DecodeVideoFailure::Fatal(HostPipelineError::new(
                            "a peeked frame disappeared",
                        ))
                    })?;
                tally.count(&frame);
                current = Arc::new(frame);
                for time in unfollowed.drain(..) {
                    followed.push((time, Some(Arc::clone(&current))));
                }
            }
            window.push(target, Arc::clone(&current), frame_bytes);
            if following {
                unfollowed.push(target);
            }
        }
        let mut after_top = None;
        if following {
            self.heartbeat.beat();
            let after = decoder
                .peek_video_pts(cancel)
                .and_then(|peeked| match peeked {
                    Some(_) => decoder.decode_video_next(cancel),
                    None => Ok(None),
                })
                .map_err(|error| DecodeVideoFailure::classify(&error, decoder))?;
            if let Some(after) = after {
                tally.count(&after);
                after_top = Some(Arc::new(after));
            }
            followed.extend(unfollowed.into_iter().map(|time| (time, after_top.clone())));
            followed.retain(|(time, _)| window.get(*time).is_some());
            self.reverse_following
                .insert(cursor.clone(), followed.into_iter().collect());
        }
        self.apply_tally(tally);
        let bytes = window.bytes();
        self.reverse_frame_bytes.insert(
            cursor.clone(),
            bytes / u64::try_from(window.distinct()).unwrap_or(1).max(1),
        );
        self.reverse_windows.insert(cursor.clone(), window);
        self.reverse_cache_bytes = self.reverse_cache_bytes.saturating_add(bytes);
        self.reverse_windows_built = self.reverse_windows_built.saturating_add(1);
        while self.reverse_cache_bytes > self.max_reverse_cache_bytes
            && self.reverse_windows.len() > 1
        {
            let Some(victim) = self
                .reverse_windows
                .keys()
                .find(|key| *key != cursor)
                .cloned()
            else {
                break;
            };
            self.drop_reverse_window(&victim);
        }
        self.decoded.insert(
            cursor.clone(),
            ExportDecodedPosition {
                requested,
                frame: current,
                following: after_top,
            },
        );
        Ok(())
    }
}

enum DecodeShardCommand {
    Frame(DecodeJob),
    DecodeInSoftware(Arc<HashSet<SourceId>>),
    Finish,
}

struct DecodeShardResult {
    shard: usize,
    result: Result<DecodedFrameSet, HostPipelineError>,
}

pub struct DecodePoolContext<'a> {
    pub status: &'a mpsc::Sender<DecodeWorkerStatus>,
    pub cancel: &'a CancelToken,
    pub budget: &'a DecodeBudget,
    pub waits: &'a DecodePoolWaits,
    pub failure: &'a PipelineFailure,
    pub progress: &'a CommandProgress,
}

/// Shards are joined before exit because their decoders retain the shared GPU context, whose
/// destruction must not race the driver's exit-time teardown.
struct DecodeShards {
    senders: Vec<SyncSender<DecodeShardCommand>>,
    joins: Vec<thread::JoinHandle<Result<(), HostPipelineError>>>,
}

impl DecodeShards {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            senders: Vec::with_capacity(capacity),
            joins: Vec::with_capacity(capacity),
        }
    }

    /// # Errors
    /// The first shard's failure to close its decoders.
    fn join(&mut self) -> Result<(), HostPipelineError> {
        self.senders.clear();
        let mut result = Ok(());
        for join in self.joins.drain(..) {
            let closed = join
                .join()
                .unwrap_or_else(|_| Err(HostPipelineError::new("decode shard panicked")));
            result = result.and(closed);
        }
        result
    }
}

impl Drop for DecodeShards {
    fn drop(&mut self) {
        let _ = self.join();
    }
}

/// Spreads each frame's needs over the shards, gathers one [`DecodedFrameSet`], charges it to the
/// budget, and hands it to the host. Any failure is recorded and cancels the export.
#[allow(clippy::too_many_lines)]
pub fn decode_pool_loop(
    decode_states: Vec<ExportDecodeState>,
    commands: &Receiver<DecodeCommand>,
    frames: &SyncSender<DecodedFrameSet>,
    context: &DecodePoolContext<'_>,
) {
    let &DecodePoolContext {
        status: status_sender,
        cancel,
        budget,
        waits,
        failure,
        progress,
    } = context;
    let kinds = decode_states
        .first()
        .map_or_else(HashMap::new, |state| state.kinds.clone());
    let mut placement = ShardPlacement::new(
        decode_states
            .iter()
            .map(|state| state.max_sessions)
            .collect(),
    );
    let providers = decode_states
        .first()
        .map(|state| Arc::clone(&state.providers));
    let reads = decode_states
        .first()
        .map(|state| Arc::clone(&state.reads))
        .unwrap_or_default();
    let provider_source = |cursor: &DecodeCursorKey| {
        providers
            .as_ref()
            .and_then(|providers| providers.open_source_of(cursor))
    };
    let (result_sender, result_receiver) = mpsc::channel::<DecodeShardResult>();
    let mut shards = DecodeShards::with_capacity(decode_states.len());
    for (shard, mut state) in decode_states.into_iter().enumerate() {
        let (sender, receiver) = mpsc::sync_channel::<DecodeShardCommand>(1);
        let results = result_sender.clone();
        let shard_cancel = cancel.clone();
        let join = match thread::Builder::new()
            .name(format!("alpha2-decode-{shard}"))
            .spawn(move || {
                let heartbeat = Arc::clone(&state.heartbeat);
                let _watch = alpha2_native::watch_decode_progress(move || heartbeat.progressed());
                let heartbeat = Arc::clone(&state.heartbeat);
                let _provider_watch =
                    alpha2_extensions::watch_progress(move || heartbeat.progressed());
                let heartbeat = Arc::clone(&state.heartbeat);
                let _reader_waits =
                    alpha2_extensions::watch_bounded_waits(move || heartbeat.idle());
                // A panic is this shard's result like any error, so the pool fails the export at
                // once.
                while let Ok(command) = receiver.recv() {
                    match command {
                        DecodeShardCommand::Frame(job) => {
                            let (result, panicked) = match catch_unwind(AssertUnwindSafe(|| {
                                state.decode_job(job, &shard_cancel)
                            })) {
                                Ok(result) => (result, false),
                                Err(payload) => (
                                    Err(shard_panicked(shard, "decoding a frame", &*payload)),
                                    true,
                                ),
                            };
                            if results.send(DecodeShardResult { shard, result }).is_err()
                                || panicked
                            {
                                break;
                            }
                        }
                        DecodeShardCommand::DecodeInSoftware(sources) => {
                            state.decode_in_software(&sources);
                        }
                        DecodeShardCommand::Finish => break,
                    }
                }
                catch_unwind(AssertUnwindSafe(|| state.close()))
                    .map_err(|payload| shard_panicked(shard, "closing its decoders", &*payload))
            }) {
            Ok(join) => join,
            Err(error) => {
                let error =
                    HostPipelineError::new(format!("failed to start native decode shard: {error}"))
                        .with_phase(crate::failure::ExportPhase::Decode, None);
                failure.record_unless_cancelled(cancel, &error);
                let _ = status_sender.send(DecodeWorkerStatus::Failed(error));
                cancel.cancel();
                budget.cancel();
                return;
            }
        };
        shards.senders.push(sender);
        shards.joins.push(join);
    }
    drop(result_sender);
    let shard_senders = &shards.senders;
    // The stills the previous frame showed, which the host still holds.
    let mut previous_stills = None::<(u64, Vec<SourceId>)>;
    // Per shard, since a shard a frame asks nothing of still holds its windows.
    let mut reverse_held = vec![0_u64; shard_senders.len()];
    while let Ok(command) = commands.recv() {
        progress.took_one();
        match command {
            DecodeCommand::Frame(job) => {
                let started = Instant::now();
                let shard_count = shard_senders.len();
                let mut needs = (0..shard_count).map(|_| Vec::new()).collect::<Vec<_>>();
                let held = previous_stills
                    .as_ref()
                    .filter(|(generation, _)| *generation == job.generation)
                    .map(|(_, stills)| stills.as_slice());
                let cover = cover_of(&job.needs);
                let (stills, job_needs) = still_needs_for_job(job.needs, &kinds, held);
                previous_stills = Some((job.generation, stills.clone()));
                let runs = job.reverse_runs.into_iter().collect::<Vec<_>>();
                let run_cursors = runs.iter().map(|(cursor, _)| cursor).collect::<Vec<_>>();
                let (need_shards, run_shards) = placement.place(
                    &job_needs,
                    &run_cursors,
                    &kinds,
                    provider_source,
                    |cursor| reads.finished(cursor, job.time),
                );
                for (need, shard) in job_needs.into_iter().zip(need_shards) {
                    needs[shard].push(need);
                }
                let mut reverse = (0..shard_count).map(|_| HashMap::new()).collect::<Vec<_>>();
                for ((cursor, run), shard) in runs.into_iter().zip(run_shards) {
                    if let Some(shard) = shard {
                        reverse[shard].insert(cursor, run);
                    }
                }
                let mut active = Vec::new();
                for shard in 0..shard_count {
                    if needs[shard].is_empty() && reverse[shard].is_empty() {
                        continue;
                    }
                    let shard_job = DecodeJob {
                        generation: job.generation,
                        index: job.index,
                        time: job.time,
                        needs: std::mem::take(&mut needs[shard]),
                        reverse_runs: std::mem::take(&mut reverse[shard]),
                    };
                    if shard_senders[shard]
                        .send(DecodeShardCommand::Frame(shard_job))
                        .is_err()
                    {
                        fail_decode_pool(
                            HostPipelineError::new("decode shard stopped before accepting a frame"),
                            Some(job.index),
                            status_sender,
                            cancel,
                            budget,
                            failure,
                        );
                        return;
                    }
                    active.push(shard);
                }
                let mut decoded_frames = Vec::new();
                let mut reverse_cache_hits = 0_u64;
                let mut reverse_windows_built = 0_u64;
                let mut software_decoded_frames = 0_u64;
                let mut hardware_decoded_frames = 0_u64;
                let mut hardware_fallbacks = HardwareFallbackCounts::default();
                let mut decoder_session_reopens = 0_u64;
                let mut decoder_handovers = 0_u64;
                let mut stage_timings = DecodeStageTimings::default();
                for _ in 0..active.len() {
                    let Ok(shard_result) = result_receiver.recv() else {
                        fail_decode_pool(
                            HostPipelineError::new("decode shard stopped without a result"),
                            Some(job.index),
                            status_sender,
                            cancel,
                            budget,
                            failure,
                        );
                        return;
                    };
                    if !active.contains(&shard_result.shard) {
                        fail_decode_pool(
                            HostPipelineError::new("decode shard returned an unexpected result"),
                            Some(job.index),
                            status_sender,
                            cancel,
                            budget,
                            failure,
                        );
                        return;
                    }
                    match shard_result.result {
                        Ok(mut decoded) => {
                            reverse_cache_hits =
                                reverse_cache_hits.saturating_add(decoded.reverse_cache_hits);
                            reverse_windows_built =
                                reverse_windows_built.saturating_add(decoded.reverse_windows_built);
                            reverse_held[shard_result.shard] = decoded.reverse_cache_bytes;
                            software_decoded_frames = software_decoded_frames
                                .saturating_add(decoded.software_decoded_frames);
                            hardware_decoded_frames = hardware_decoded_frames
                                .saturating_add(decoded.hardware_decoded_frames);
                            hardware_fallbacks.merge(&decoded.hardware_fallbacks);
                            decoder_session_reopens = decoder_session_reopens
                                .saturating_add(decoded.decoder_session_reopens);
                            decoder_handovers =
                                decoder_handovers.saturating_add(decoded.decoder_handovers);
                            stage_timings = stage_timings.merged(decoded.stage_timings);
                            decoded_frames.append(&mut decoded.frames);
                        }
                        Err(error) => {
                            fail_decode_pool(
                                error,
                                Some(job.index),
                                status_sender,
                                cancel,
                                budget,
                                failure,
                            );
                            return;
                        }
                    }
                }
                let reverse_cache_bytes = reverse_held
                    .iter()
                    .fold(0_u64, |total, held| total.saturating_add(*held));
                decoded_frames.sort_by(|left, right| {
                    left.source
                        .as_str()
                        .cmp(right.source.as_str())
                        .then(left.clip.as_str().cmp(right.clip.as_str()))
                        .then(left.requested.cmp(&right.requested))
                });
                let decoded = DecodedFrameSet {
                    generation: job.generation,
                    index: job.index,
                    time: job.time,
                    bytes: unique_decoded_frame_bytes(&decoded_frames),
                    frames: decoded_frames,
                    stills,
                    cover,
                    decode_time: started.elapsed(),
                    stage_timings,
                    reverse_cache_hits,
                    reverse_windows_built,
                    reverse_cache_bytes,
                    software_decoded_frames,
                    hardware_decoded_frames,
                    hardware_fallbacks,
                    decoder_session_reopens,
                    decoder_handovers,
                };
                let budget_started = Instant::now();
                let reserved = budget.reserve(decoded.bytes, cancel);
                waits.record_budget(budget_started.elapsed());
                if let Err(error) = reserved {
                    fail_decode_pool(
                        error,
                        Some(job.index),
                        status_sender,
                        cancel,
                        budget,
                        failure,
                    );
                    return;
                }
                let handoff_started = Instant::now();
                let handed_over = send_decoded_frame(frames, decoded, budget);
                waits.record_handoff(handoff_started.elapsed());
                if !handed_over {
                    return;
                }
            }
            DecodeCommand::DecodeInSoftware(sources) => {
                for sender in shard_senders {
                    let _ = sender.send(DecodeShardCommand::DecodeInSoftware(Arc::clone(&sources)));
                }
            }
            DecodeCommand::Finish => {
                for sender in shard_senders {
                    let _ = sender.send(DecodeShardCommand::Finish);
                }
                if let Err(error) = shards.join() {
                    fail_decode_pool(error, None, status_sender, cancel, budget, failure);
                    return;
                }
                let _ = status_sender.send(DecodeWorkerStatus::Finished);
                return;
            }
        }
    }
}

/// A defect, not the media's or device's fault.
fn shard_panicked(
    shard: usize,
    doing: &str,
    payload: &(dyn std::any::Any + Send),
) -> HostPipelineError {
    HostPipelineError::internal(format!(
        "decode shard {shard} panicked {doing}: {}",
        crate::failure::panic_message(payload)
    ))
}

fn fail_decode_pool(
    error: HostPipelineError,
    frame: Option<u64>,
    status: &mpsc::Sender<DecodeWorkerStatus>,
    cancel: &CancelToken,
    budget: &DecodeBudget,
    failure: &PipelineFailure,
) {
    let error = error.with_phase(crate::failure::ExportPhase::Decode, frame);
    // Recorded before the cancel, so a shard's own "cancelled" is not reported as the cause.
    failure.record_unless_cancelled(cancel, &error);
    let _ = status.send(DecodeWorkerStatus::Failed(error));
    cancel.cancel();
    budget.cancel();
}

fn shown_stills(needs: &[FrameNeed], kinds: &HashMap<SourceId, MediaKind>) -> Vec<SourceId> {
    let mut stills = needs
        .iter()
        .filter(|need| kinds.get(&need.source_id) == Some(&MediaKind::Image))
        .map(|need| need.source_id.clone())
        .collect::<Vec<_>>();
    stills.sort_unstable_by(|left, right| left.as_str().cmp(right.as_str()));
    stills.dedup();
    stills
}

/// A still in `held` (shown by the previous frame of the same generation) is left out, because the
/// host keeps exactly the last frame's stills ([`crate::frames::NativeGpuFrames::install`],
/// [`crate::frames::NativeGpuFrames::pass`]). Keeping every still ever shown would hold one
/// output-sized texture per still until the export ends.
pub(crate) fn still_needs_for_job(
    needs: Vec<FrameNeed>,
    kinds: &HashMap<SourceId, MediaKind>,
    held: Option<&[SourceId]>,
) -> (Vec<SourceId>, Vec<FrameNeed>) {
    let stills = shown_stills(&needs, kinds);
    let mut asked = HashSet::new();
    let needs = needs
        .into_iter()
        .filter(|need| {
            kinds.get(&need.source_id) != Some(&MediaKind::Image)
                || (!held.is_some_and(|held| held.contains(&need.source_id))
                    && asked.insert(need.source_id.clone()))
        })
        .collect();
    (stills, needs)
}

/// A cursor's decoder lives in one shard, so it stays where first placed: the shard with the fewest
/// cursors that frame reads, preferring one with a session to spare. Cursors that read together
/// then decode in parallel within each shard's session share. A hash would put two clips on one
/// shard half the time and could exceed a shard's sessions. A still holds no session after it is
/// decoded, so it goes to the shard with sessions that has the least to do in its frame.
pub(crate) struct ShardPlacement {
    shares: Vec<usize>,
    placed: HashMap<DecodeCursorKey, usize>,
    /// Cursors ever placed on each shard, to spread ties.
    placed_on: Vec<usize>,
    untaken: HashMap<SourceId, Vec<(DecodeCursorKey, usize)>>,
}

impl ShardPlacement {
    pub(crate) fn new(shares: Vec<usize>) -> Self {
        let count = shares.len().max(1);
        Self {
            shares,
            placed: HashMap::new(),
            placed_on: vec![0; count],
            untaken: HashMap::new(),
        }
    }

    /// Returns each need's shard and each run's, in order; `None` for a provider cursor's run.
    pub(crate) fn place<K: Eq + std::hash::Hash>(
        &mut self,
        needs: &[FrameNeed],
        runs: &[&DecodeCursorKey],
        kinds: &HashMap<SourceId, MediaKind>,
        provider_source: impl Fn(&DecodeCursorKey) -> Option<K>,
        finished: impl Fn(&DecodeCursorKey) -> bool,
    ) -> (Vec<usize>, Vec<Option<usize>>) {
        let providers = needs
            .iter()
            .map(|need| provider_source(&decode_cursor_key(need)))
            .collect::<Vec<_>>();
        let is_still = |need: &FrameNeed| kinds.get(&need.source_id) == Some(&MediaKind::Image);
        let mut cursors = needs
            .iter()
            .zip(&providers)
            .filter(|(need, provider)| provider.is_none() && !is_still(need))
            .map(|(need, _)| decode_cursor_key(need))
            .chain(
                runs.iter()
                    .filter(|cursor| provider_source(cursor).is_none())
                    .map(|&cursor| cursor.clone()),
            )
            .collect::<Vec<_>>();
        cursors.sort_unstable();
        cursors.dedup();
        let mut load = vec![0_usize; self.placed_on.len()];
        for cursor in &cursors {
            if let Some(&shard) = self.placed.get(cursor) {
                load[shard] += 1;
            }
        }
        for cursor in &cursors {
            if self.placed.contains_key(cursor) {
                continue;
            }
            let shard = self
                .take_over(cursor, &finished, &load)
                .unwrap_or_else(|| self.least_loaded(&load));
            load[shard] += 1;
            self.placed_on[shard] += 1;
            self.placed.insert(cursor.clone(), shard);
            self.untaken
                .entry(cursor.0.clone())
                .or_default()
                .push((cursor.clone(), shard));
        }
        let mut stills = HashMap::<&SourceId, usize>::new();
        let mut need_shards = needs
            .iter()
            .zip(&providers)
            .map(|(need, provider)| {
                if provider.is_some() {
                    None
                } else if is_still(need) {
                    Some(*stills.entry(&need.source_id).or_insert_with(|| {
                        let shard = self.least_loaded(&load);
                        load[shard] += 1;
                        shard
                    }))
                } else {
                    Some(
                        self.placed
                            .get(&decode_cursor_key(need))
                            .copied()
                            .unwrap_or(0),
                    )
                }
            })
            .collect::<Vec<_>>();
        let mut groups = Vec::<(&K, Vec<usize>)>::new();
        for (position, provider) in providers.iter().enumerate() {
            let Some(provider) = provider else {
                continue;
            };
            match groups.iter_mut().find(|(key, _)| *key == provider) {
                Some((_, members)) => members.push(position),
                None => groups.push((provider, vec![position])),
            }
        }
        groups.sort_by_key(|(_, members)| std::cmp::Reverse(members.len()));
        for (_, members) in groups {
            let shard = (0..load.len())
                .min_by_key(|&shard| (load[shard], shard))
                .unwrap_or(0);
            load[shard] += members.len();
            for position in members {
                need_shards[position] = Some(shard);
            }
        }
        let run_shards = runs
            .iter()
            .map(|cursor| self.placed.get(*cursor).copied())
            .collect();
        (
            need_shards
                .into_iter()
                .map(|shard| shard.unwrap_or(0))
                .collect(),
            run_shards,
        )
    }

    fn take_over(
        &mut self,
        cursor: &DecodeCursorKey,
        finished: impl Fn(&DecodeCursorKey) -> bool,
        load: &[usize],
    ) -> Option<usize> {
        let share = |shard: usize| self.shares.get(shard).copied().unwrap_or(1);
        let lightest = (0..load.len())
            .filter(|&shard| share(shard) > 0)
            .map(|shard| load[shard])
            .min()?;
        let untaken = self.untaken.get_mut(&cursor.0)?;
        let position = untaken.iter().rposition(|(placed, shard)| {
            finished(placed) && load[*shard] < share(*shard) && load[*shard] <= lightest + 1
        })?;
        Some(untaken.remove(position).1)
    }

    /// Among shards with sessions: one with a session to spare, then the fewest read, then the
    /// fewest ever placed, then the first.
    fn least_loaded(&self, load: &[usize]) -> usize {
        (0..load.len())
            .filter(|&shard| self.share(shard) > 0)
            .min_by_key(|&shard| {
                let full = load[shard] >= self.share(shard);
                (full, load[shard], self.placed_on[shard], shard)
            })
            .unwrap_or(0)
    }

    fn share(&self, shard: usize) -> usize {
        self.shares.get(shard).copied().unwrap_or(1)
    }

    #[cfg(test)]
    pub(crate) fn shard_of(&self, cursor: &DecodeCursorKey) -> Option<usize> {
        self.placed.get(cursor).copied()
    }
}

/// Cancellation arrives as a disconnect, since both cancel and finish drop the receiver before
/// joining the pool. Returns whether the host took ownership of the set's bytes.
pub fn send_decoded_frame(
    sender: &SyncSender<DecodedFrameSet>,
    frame: DecodedFrameSet,
    budget: &DecodeBudget,
) -> bool {
    match sender.send(frame) {
        Ok(()) => true,
        Err(mpsc::SendError(pending)) => {
            budget.release(pending.bytes);
            false
        }
    }
}

/// A picture shared by several entries counts once.
pub fn unique_decoded_frame_bytes(frames: &[DecodedSourceFrame]) -> u64 {
    let mut unique = Vec::<&Arc<NativeVideoFrame>>::with_capacity(frames.len());
    let mut count = |bytes: u64, frame| {
        if unique.iter().any(|backing| Arc::ptr_eq(backing, frame)) {
            bytes
        } else {
            unique.push(frame);
            bytes.saturating_add(frame.retained_bytes())
        }
    };
    frames.iter().fold(0_u64, |bytes, frame| {
        let bytes = count(bytes, &frame.frame);
        match &frame.following {
            Some(DecodedFollowing::Frame(following)) => count(bytes, following),
            _ => bytes,
        }
    })
}
