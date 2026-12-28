#[cfg(feature = "hwencode")]
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::audio::audio_block_bytes;
use crate::error::HostPipelineError;
#[cfg(test)]
use crate::heartbeat::InjectedStall;
use crate::heartbeat::{CommandProgress, STALL_POLL, WorkerExit, WorkerHeartbeat};
use crate::metrics::{ExportMetrics, frames_per_second};
use crate::protocol::HostError;
use alpha2_media::{CancelToken, EncodeEvent, EncodeSink};
use alpha2_native::{
    EncodeStageTimings, NativeAvEncodeSink, NativeVideoEncodeSink, NativeVideoEncoderSelection,
    Yuv420pFrameBuffer,
};
use alpha2_time::MediaTime;

/// A typed GPU fault (a timed-out wait, a lost device) keeps its protocol code across the worker
/// boundary; anything else is `ENCODE_ERROR`.
pub(crate) fn encode_failure(
    step: &str,
    error: impl std::error::Error + 'static,
) -> HostPipelineError {
    HostPipelineError::from_native_error(error)
        .prefix(format!("native encode failed while {step}"))
        .with_code("ENCODE_ERROR")
}

/// `ENCODE_ERROR` unless wrapped around a higher-priority code.
pub(crate) fn encode_error(message: impl Into<String>) -> HostPipelineError {
    HostPipelineError::coded("ENCODE_ERROR", message)
}

/// One encoder frame on loan from [`FramePool`].
pub struct PooledFrame {
    frame: Option<Yuv420pFrameBuffer>,
    pool: Arc<FramePool>,
}

impl PooledFrame {
    /// # Panics
    /// Never: returning the loan consumes it.
    pub fn buffer_mut(&mut self) -> &mut Yuv420pFrameBuffer {
        self.frame
            .as_mut()
            .expect("a pooled frame is present for the whole loan")
    }
}

impl Drop for PooledFrame {
    fn drop(&mut self) {
        // Returning here makes the loan end cheaply on any path, unwind included.
        if let Some(frame) = self.frame.take() {
            self.pool.put(frame);
        }
    }
}

/// Encoder frames reused across the export, so frames cost no allocation or page faults.
///
/// A frame goes back to the pool when the encoder's call returns, but a frame-threaded `FFmpeg`
/// encoder keeps its own reference until it has coded the picture. [`FramePool::take`] hands out
/// only frames nothing else references, so the pool grows to one per pipeline slot
/// ([`crate::metrics::readback_encode_frame_bound`]) plus the encoder's delay. A miss allocates
/// rather than blocking, because a frame is cheaper than a stalled coordinator.
#[derive(Debug)]
pub struct FramePool {
    pixels: alpha2_media::PixelLayout,
    idle: Mutex<Vec<Yuv420pFrameBuffer>>,
    width: i32,
    height: i32,
    allocated: AtomicU64,
}

impl FramePool {
    pub fn new(
        width: u32,
        height: u32,
        pixels: alpha2_media::PixelLayout,
    ) -> Result<Arc<Self>, HostPipelineError> {
        Ok(Arc::new(Self {
            pixels,
            idle: Mutex::new(Vec::new()),
            width: i32::try_from(width)
                .map_err(|_| HostPipelineError::new("output width does not fit"))?,
            height: i32::try_from(height)
                .map_err(|_| HostPipelineError::new("output height does not fit"))?,
            allocated: AtomicU64::new(0),
        }))
    }

    /// A frame nothing else references, written where it is.
    ///
    /// # Errors
    /// Returns an error when `FFmpeg` cannot allocate the frame.
    pub fn take(self: &Arc<Self>) -> Result<PooledFrame, HostPipelineError> {
        let idle = {
            let mut idle = self
                .idle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut unshared = None;
            for (index, frame) in idle.iter().enumerate() {
                let shared = frame
                    .is_shared()
                    .map_err(|error| encode_failure("reusing an encoder frame", error))?;
                if !shared {
                    unshared = Some(index);
                    break;
                }
            }
            unshared.map(|index| idle.remove(index))
        };
        let frame = if let Some(frame) = idle {
            frame
        } else {
            self.allocated.fetch_add(1, Ordering::Relaxed);
            alpha2_native::packed_frame(
                self.width.unsigned_abs(),
                self.height.unsigned_abs(),
                self.pixels,
            )
            .map_err(|error| encode_error(format!("cannot allocate an encoder frame: {error}")))?
        };
        debug_assert!(
            frame.planes().iter().copied().eq(self
                .pixels
                .planes(self.width.unsigned_abs(), self.height.unsigned_abs())
                .into_iter()
                .map(|(width, rows, bytes)| ((width * bytes) as usize, rows as usize))),
            "the encoder frame's planes are not the ones the packer writes"
        );
        Ok(PooledFrame {
            frame: Some(frame),
            pool: Arc::clone(self),
        })
    }

    /// Every frame this pool allocated: one per pipeline slot plus the encoder's delay.
    pub fn allocated(&self) -> u64 {
        self.allocated.load(Ordering::Relaxed)
    }

    fn put(&self, frame: Yuv420pFrameBuffer) {
        self.idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(frame);
    }
}

/// The ceiling on encoder-input frames the GPU path may hold at once.
///
/// A hardware session's pool allocates on demand (`initial_pool_size = 0`) and nothing else caps
/// it, so the images it allocates equal the peak number of frames outstanding.
#[cfg(feature = "hwencode")]
#[derive(Debug)]
pub struct GpuFrameBound {
    live: Mutex<usize>,
    released: Condvar,
    limit: usize,
    peak: AtomicU64,
}

#[cfg(feature = "hwencode")]
impl GpuFrameBound {
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            live: Mutex::new(0),
            released: Condvar::new(),
            limit: limit.max(1),
            peak: AtomicU64::new(0),
        })
    }

    /// Only the encode worker releases frames, and a failed or stuck worker never will, so the
    /// wait is bounded and re-checks the cancel token and `stalled`.
    ///
    /// # Errors
    /// The export was cancelled, `stalled` finds the worker stuck ([`EncodeWorker::check_stall`]),
    /// or the pool cannot allocate.
    pub fn acquire(
        self: &Arc<Self>,
        cancel: &CancelToken,
        stalled: &dyn Fn() -> Result<(), HostPipelineError>,
        acquire: impl FnOnce() -> Result<alpha2_native::EncoderSurface, alpha2_media::EncodeError>,
    ) -> Result<GpuFrameLease, HostPipelineError> {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *live >= self.limit {
            if cancel.is_cancelled() {
                return Err(encode_error("native encode was cancelled"));
            }
            stalled()?;
            let (guard, _) = self
                .released
                .wait_timeout(live, crate::WORKER_RETRY_INTERVAL)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            live = guard;
        }
        *live = live.saturating_add(1);
        self.peak
            .fetch_max(u64::try_from(*live).unwrap_or(u64::MAX), Ordering::Relaxed);
        drop(live);
        let surface = acquire().map_err(|error| {
            self.release();
            encode_error(format!("cannot allocate an encoder surface: {error}"))
        })?;
        Ok(GpuFrameLease {
            surface: Some(surface),
            bound: Arc::clone(self),
        })
    }

    /// The pool may have allocated more: the handoff and the codec keep references of their own.
    pub fn peak(&self) -> u64 {
        self.peak.load(Ordering::Relaxed)
    }

    fn release(&self) {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *live = live.saturating_sub(1);
        drop(live);
        self.released.notify_one();
    }
}

#[cfg(feature = "hwencode")]
pub struct GpuFrameLease {
    surface: Option<alpha2_native::EncoderSurface>,
    bound: Arc<GpuFrameBound>,
}

#[cfg(feature = "hwencode")]
impl GpuFrameLease {
    /// # Panics
    /// Never: ending the loan consumes it.
    pub fn surface(&self) -> &alpha2_native::EncoderSurface {
        self.surface
            .as_ref()
            .expect("a leased surface is present for the whole loan")
    }

    /// # Panics
    /// As [`Self::surface`].
    pub fn surface_mut(&mut self) -> &mut alpha2_native::EncoderSurface {
        self.surface
            .as_mut()
            .expect("a leased surface is present for the whole loan")
    }
}

#[cfg(feature = "hwencode")]
impl Drop for GpuFrameLease {
    fn drop(&mut self) {
        // Dropping the surface gives the host's reference back to the pool, so the bound is
        // released after.
        self.surface = None;
        self.bound.release();
    }
}

// An export makes one sink and keeps it in place, so variant sizes cost nothing; the lint fires
// on Windows only.
#[allow(
    clippy::large_enum_variant,
    reason = "one sink per export, moved once into its worker"
)]
pub enum NativeExportSink {
    AudioVideo(NativeAvEncodeSink),
    Video(NativeVideoEncodeSink),
    /// Takes encoder surfaces the coordinator already filled, and audio blocks.
    #[cfg(feature = "hwencode")]
    GpuVideo(alpha2_native::HardwareEncodeSession),
}

impl NativeExportSink {
    /// What `avcodec_open2` accepted on this machine, which is what a report can call the encoder
    /// the run used.
    pub fn video_selection(&self) -> &NativeVideoEncoderSelection {
        match self {
            Self::AudioVideo(sink) => sink.video_selection(),
            Self::Video(sink) => sink.selection(),
            #[cfg(feature = "hwencode")]
            Self::GpuVideo(session) => session.selection(),
        }
    }

    pub fn is_hardware(&self) -> bool {
        #[cfg(feature = "hwencode")]
        if matches!(self, Self::GpuVideo(_)) {
            return true;
        }
        self.video_selection().hardware_accelerated
    }

    pub fn stage_timings(&self) -> EncodeStageTimings {
        match self {
            Self::AudioVideo(sink) => sink.stage_timings(),
            Self::Video(sink) => sink.stage_timings(),
            #[cfg(feature = "hwencode")]
            Self::GpuVideo(session) => session.stage_timings(),
        }
    }

    /// # Errors
    /// The export was cancelled, the event does not fit the sink, or the encoder or muxer failed.
    pub fn write(
        &mut self,
        event: EncodeEvent,
        cancel: &CancelToken,
    ) -> Result<(), HostPipelineError> {
        #[cfg(feature = "hwencode")]
        if let Self::GpuVideo(session) = self {
            if cancel.is_cancelled() {
                return Err(encode_error("native encode was cancelled"));
            }
            let EncodeEvent::Audio(block) = &event else {
                return Err(encode_error(
                    "the GPU encode path does not take software video frames",
                ));
            };
            return session
                .write_audio(block)
                .map_err(|error| encode_failure("writing media", error));
        }
        match self {
            Self::AudioVideo(sink) => sink.write(event, cancel),
            Self::Video(sink) => sink.write(event, cancel),
            #[cfg(feature = "hwencode")]
            Self::GpuVideo(_) => unreachable!("handled above"),
        }
        .map_err(|error| encode_failure("writing media", error))
    }

    /// # Errors
    /// The export was cancelled, the sink is not the GPU one, or the encoder rejected the frame.
    #[cfg(feature = "hwencode")]
    pub fn write_gpu_video(
        &mut self,
        surface: &alpha2_native::EncoderSurface,
        cancel: &CancelToken,
    ) -> Result<(), HostPipelineError> {
        let Self::GpuVideo(session) = self else {
            return Err(HostPipelineError::new(
                "this sink does not take GPU-resident frames",
            ));
        };
        if cancel.is_cancelled() {
            session.abort();
            return Err(encode_error("native encode was cancelled"));
        }
        #[cfg(test)]
        if let Some(error) = rejected_for_tests(false) {
            return Err(encode_failure("writing media", error));
        }
        session
            .encode(surface)
            .map_err(|error| encode_failure("writing media", error))
    }

    pub fn write_prepared_video(
        &mut self,
        frame: &mut Yuv420pFrameBuffer,
        pts: MediaTime,
        cancel: &CancelToken,
    ) -> Result<(), HostPipelineError> {
        if cancel.is_cancelled() {
            self.abort();
            return Err(encode_error("native encode was cancelled"));
        }
        match self {
            Self::AudioVideo(sink) => sink.write_prepared_video(frame, pts),
            Self::Video(sink) => sink.write_prepared_video(frame, pts),
            #[cfg(feature = "hwencode")]
            Self::GpuVideo(_) => {
                return Err(encode_error(
                    "the GPU encode path does not take packed CPU frames",
                ));
            }
        }
        .map_err(|error| encode_failure("writing media", error))
    }

    /// `None` until [`Self::finish`] has published it.
    pub fn publish_report(&self) -> Option<alpha2_native::PublishReport> {
        match self {
            Self::AudioVideo(sink) => sink.publish_report(),
            Self::Video(sink) => sink.publish_report(),
            #[cfg(feature = "hwencode")]
            Self::GpuVideo(session) => session.publish_report(),
        }
    }

    /// Closing moves the partial file into place.
    ///
    /// # Errors
    /// The export was cancelled or flushing, closing or publishing failed.
    pub fn finish(&mut self, cancel: &CancelToken) -> Result<(), HostPipelineError> {
        #[cfg(feature = "hwencode")]
        if let Self::GpuVideo(session) = self {
            if cancel.is_cancelled() {
                session.abort();
                return Err(encode_error("native encode was cancelled"));
            }
            #[cfg(test)]
            if let Some(error) = rejected_for_tests(true) {
                return Err(encode_failure("finalizing output", error));
            }
            // Flush and close are one step: only a closed output renames the partial file.
            return session
                .finish(cancel)
                .map_err(|error| encode_failure("finalizing output", error));
        }
        match self {
            Self::AudioVideo(sink) => sink.finish(cancel),
            Self::Video(sink) => sink.finish(cancel),
            #[cfg(feature = "hwencode")]
            Self::GpuVideo(_) => unreachable!("handled above"),
        }
        .map_err(|error| encode_failure("finalizing output", error))
    }

    /// A cleanup failure is logged, not returned.
    pub fn abort(&mut self) {
        let result = match self {
            Self::AudioVideo(sink) => sink.abort(),
            Self::Video(sink) => sink.abort(),
            #[cfg(feature = "hwencode")]
            Self::GpuVideo(session) => {
                session.abort();
                Ok(())
            }
        };
        if let Err(error) = result {
            alpha2_os::diagnostic!("alpha2 native export cleanup failed: {error}");
        }
    }
}

pub enum EncodeCommand {
    Event {
        event: EncodeEvent,
        video_index: Option<u64>,
    },
    /// The buffer travels back to the pool with its completion.
    PreparedVideo {
        frame: PooledFrame,
        video_index: u64,
        pts: MediaTime,
    },
    /// Already resident in encoder memory with its pts set.
    #[cfg(feature = "hwencode")]
    GpuVideo {
        frame: GpuFrameLease,
        video_index: u64,
        bytes: u64,
    },
    /// The worker exits after it.
    Finish,
}

pub enum EncodeWorkerEvent {
    /// Sent before the completion so the coordinator can reuse the frame as soon as possible.
    FrameReturned(PooledFrame),
    MediaComplete {
        /// `None` for audio.
        video_index: Option<u64>,
        bytes: u64,
        /// From the export's start.
        started_at: Duration,
        duration: Duration,
        /// The `avcodec_send_frame` part of the span.
        sent: Duration,
        stages: EncodeStageTimings,
    },
    Finished(EncodeStageTimings, Option<alpha2_native::PublishReport>),
    /// Already recorded and carries its export phase.
    Failed(HostPipelineError),
}

fn packed_frame_bytes(frame: &Yuv420pFrameBuffer) -> u64 {
    u64::try_from(frame.visible_bytes()).unwrap_or(u64::MAX)
}

pub fn encode_event_bytes(event: &EncodeEvent) -> u64 {
    match event {
        EncodeEvent::Video(frame) => frame.planes.iter().fold(0_u64, |bytes, plane| {
            bytes.saturating_add(u64::try_from(plane.bytes.len()).unwrap_or(u64::MAX))
        }),
        EncodeEvent::Audio(block) => audio_block_bytes(block),
    }
}

/// The export's one record of its first failure.
///
/// Each part records the failure it found before cancelling the export's token, so a "cancelled"
/// another part meets afterwards finds the cause already there, and such a notice is not recorded
/// ([`Self::record_unless_cancelled`]). Every `Err` a worker hands the coordinator, and every `Err`
/// an export returns, goes through [`Self::cause_or`] or [`Self::report`].
#[derive(Clone, Default)]
pub struct PipelineFailure {
    pub cause: Arc<Mutex<Option<HostPipelineError>>>,
}

impl PipelineFailure {
    /// For an export that starts over on another path.
    #[cfg(feature = "hwencode")]
    pub fn clear(&self) {
        self.cause
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    pub fn record(&self, error: HostPipelineError) {
        let mut cause = self
            .cause
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cause.is_none() {
            *cause = Some(error);
        }
    }

    /// When `cancel` was already set, the failure is what that cancel did and its cause is
    /// recorded elsewhere.
    pub fn record_unless_cancelled(&self, cancel: &CancelToken, error: &HostPipelineError) {
        if !cancel.is_cancelled() {
            self.record(error.clone());
        }
    }

    pub fn cause_or(&self, fallback: HostPipelineError) -> HostPipelineError {
        self.cause
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or(fallback)
    }

    /// Records `error` if it is the first failure, and returns the first failure.
    pub fn report(&self, error: HostPipelineError) -> HostPipelineError {
        self.record(error.clone());
        self.cause_or(error)
    }
}

/// Encode channel occupancy each time the worker took a command: mass at zero is a starved
/// encoder, mass at the depth a saturated one.
pub struct EncodeChannelDepth {
    pending: AtomicU64,
    /// One counter per reachable remaining depth, `0..=depth`.
    histogram: Vec<AtomicU64>,
}

impl EncodeChannelDepth {
    pub fn new(depth: usize) -> Arc<Self> {
        Arc::new(Self {
            pending: AtomicU64::new(0),
            histogram: (0..=depth.saturating_add(1))
                .map(|_| AtomicU64::new(0))
                .collect(),
        })
    }

    /// Counted before it goes in, because the worker may take it at once and [`Self::taken`] must
    /// find it counted. A refused send takes its count back; a take in that instant reads one
    /// more than the channel holds, which never wraps.
    pub(crate) fn try_send<T>(
        &self,
        sender: &SyncSender<T>,
        command: T,
    ) -> Result<(), TrySendError<T>> {
        self.pending.fetch_add(1, Ordering::Relaxed);
        sender.try_send(command).inspect_err(|_| {
            self.pending.fetch_sub(1, Ordering::Relaxed);
        })
    }

    pub(crate) fn taken(&self) {
        // The channel orders the count before the take, so it is never zero here.
        let previous = self.pending.fetch_sub(1, Ordering::Relaxed);
        debug_assert!(
            previous > 0,
            "the encode worker took a command the channel depth did not count"
        );
        let remaining = previous.saturating_sub(1);
        let slot = usize::try_from(remaining).unwrap_or(usize::MAX);
        if let Some(counter) = self.histogram.get(slot) {
            counter.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Indexed by the depth left behind.
    pub fn samples(&self) -> Vec<u64> {
        self.histogram
            .iter()
            .map(|counter| counter.load(Ordering::Relaxed))
            .collect()
    }
}

/// Separates a saturated encoder from a starved one, which `videoEncodeMs` alone cannot.
#[derive(Default)]
pub struct EncodeWorkerIdle(AtomicU64);

impl EncodeWorkerIdle {
    fn record(&self, waited: Duration) {
        self.0.fetch_add(
            u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    pub fn total(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::Relaxed))
    }
}

/// Dropping it cancels the worker and joins it, or abandons it once it is found stuck.
pub struct EncodeWorker {
    pub commands: Option<SyncSender<EncodeCommand>>,
    pub results: Receiver<EncodeWorkerEvent>,
    pub join: Option<JoinHandle<()>>,
    pub cancel: CancelToken,
    pub idle: Arc<EncodeWorkerIdle>,
    pub depth: Arc<EncodeChannelDepth>,
    pub failure: PipelineFailure,
    pub heartbeat: Arc<WorkerHeartbeat>,
    pub progress: Arc<CommandProgress>,
    /// For a depth-0 channel [`Self::send`] returns only once the worker has taken the command.
    pub rendezvous: bool,
    /// [`STALL_POLL`] outside tests.
    pub poll: Duration,
    pub stall_timeout: Duration,
    /// A stuck worker's thread never returns, so it is left behind rather than joined.
    pub stalled: AtomicBool,
    /// Set once `Finish` was handed over: a stall from then on is the mux's.
    pub finishing: AtomicBool,
}

struct EncodeWorkerState {
    sink: NativeExportSink,
    commands: Receiver<EncodeCommand>,
    results: mpsc::Sender<EncodeWorkerEvent>,
    cancel: CancelToken,
    failure: PipelineFailure,
    idle: Arc<EncodeWorkerIdle>,
    depth: Arc<EncodeChannelDepth>,
    heartbeat: Arc<WorkerHeartbeat>,
    progress: Arc<CommandProgress>,
    epoch: Instant,
    #[cfg(test)]
    fail_video_at: Option<u64>,
    #[cfg(test)]
    slow_video: Option<Duration>,
}

/// Every command reports the same four things and fails the same way; only the call between
/// differs.
struct EncodeSpan {
    before: EncodeStageTimings,
    started: Instant,
    started_at: Duration,
    bytes: u64,
    video_index: Option<u64>,
}

impl EncodeSpan {
    fn begin(state: &EncodeWorkerState, bytes: u64, video_index: Option<u64>) -> Self {
        let started = Instant::now();
        Self {
            before: state.sink.stage_timings(),
            started_at: started.saturating_duration_since(state.epoch),
            started,
            bytes,
            video_index,
        }
    }

    /// Returns false when the worker must stop.
    fn end(self, state: &mut EncodeWorkerState, written: Result<(), HostPipelineError>) -> bool {
        #[cfg(test)]
        if let (Some(_), Some(slow)) = (self.video_index, state.slow_video) {
            thread::sleep(slow.saturating_sub(self.started.elapsed()));
        }
        #[cfg(test)]
        let written = match (written, state.fail_video_at) {
            (Ok(()), Some(frame)) if self.video_index == Some(frame) => {
                Err(HostPipelineError::new(INJECTED_WRITE_FAILURE))
            }
            (written, _) => written,
        };
        if let Err(error) = written {
            let error = error
                .with_code("ENCODE_ERROR")
                .with_phase(crate::failure::ExportPhase::Encode, self.video_index);
            state.failure.record_unless_cancelled(&state.cancel, &error);
            alpha2_os::diagnostic!("alpha2 native encode worker failed: {error}");
            let _ = state.results.send(EncodeWorkerEvent::Failed(error));
            state.cancel.cancel();
            state.sink.abort();
            return false;
        }
        let stages = state.sink.stage_timings();
        let call = stages.since(self.before);
        let _ = state.results.send(EncodeWorkerEvent::MediaComplete {
            video_index: self.video_index,
            bytes: self.bytes,
            started_at: self.started_at,
            duration: self.started.elapsed(),
            sent: span_send_time(call),
            stages,
        });
        true
    }
}

/// Only the video encoder's sends: the AAC encoder runs on its own thread and publishes its time
/// whenever it finishes a frame, so that time is the sink's total, never one command's.
pub(crate) fn span_send_time(call: EncodeStageTimings) -> Duration {
    call.video_send_frame
}

/// A depth-0 (rendezvous) channel still holds one command; [`EncodeWorker::send`] then waits for
/// the take, which a zero-capacity channel could offer only through a blocking send or polling.
pub(crate) fn command_channel(
    depth: usize,
) -> (SyncSender<EncodeCommand>, Receiver<EncodeCommand>) {
    mpsc::sync_channel(depth.max(1))
}

pub(crate) fn take_command(
    commands: &Receiver<EncodeCommand>,
    depth: &EncodeChannelDepth,
    progress: &CommandProgress,
) -> Option<EncodeCommand> {
    progress.set_waiting(true);
    let received = commands.recv();
    progress.set_waiting(false);
    let command = received.ok()?;
    depth.taken();
    progress.took_one();
    Some(command)
}

/// A failure cancels the export and aborts the partial output. Each command is watched work, and
/// the sink beats again before every encoder and muxer call
/// ([`alpha2_native::watch_encode_calls`]); waiting for the next command is not work.
fn run_encode_worker(state: &mut EncodeWorkerState) {
    loop {
        let idle_started = Instant::now();
        let received = take_command(&state.commands, &state.depth, &state.progress);
        state.idle.record(idle_started.elapsed());
        let Some(command) = received else { break };
        match command {
            EncodeCommand::Event { event, video_index } => {
                let _work = state.heartbeat.begin_work();
                let bytes = encode_event_bytes(&event);
                let span = EncodeSpan::begin(state, bytes, video_index);
                let written = state.sink.write(event, &state.cancel);
                if !span.end(state, written) {
                    return;
                }
            }
            EncodeCommand::PreparedVideo {
                mut frame,
                video_index,
                pts,
            } => {
                let _work = state.heartbeat.begin_work();
                let bytes = packed_frame_bytes(frame.buffer_mut());
                let span = EncodeSpan::begin(state, bytes, Some(video_index));
                let written =
                    state
                        .sink
                        .write_prepared_video(frame.buffer_mut(), pts, &state.cancel);
                let _ = state.results.send(EncodeWorkerEvent::FrameReturned(frame));
                if !span.end(state, written) {
                    return;
                }
            }
            #[cfg(feature = "hwencode")]
            EncodeCommand::GpuVideo {
                frame,
                video_index,
                bytes,
            } => {
                let _work = state.heartbeat.begin_work();
                let span = EncodeSpan::begin(state, bytes, Some(video_index));
                let written = state.sink.write_gpu_video(frame.surface(), &state.cancel);
                // The encoder holds its own reference now, so the bound slot ends here.
                drop(frame);
                if !span.end(state, written) {
                    return;
                }
            }
            EncodeCommand::Finish => {
                let _work = state.heartbeat.begin_close();
                match state.sink.finish(&state.cancel) {
                    Ok(()) => {
                        let _ = state.results.send(EncodeWorkerEvent::Finished(
                            state.sink.stage_timings(),
                            state.sink.publish_report(),
                        ));
                    }
                    Err(error) => {
                        let error = error
                            .with_code("ENCODE_ERROR")
                            .with_phase(crate::failure::ExportPhase::Mux, None);
                        state.failure.record_unless_cancelled(&state.cancel, &error);
                        alpha2_os::diagnostic!("alpha2 native encode worker failed: {error}");
                        let _ = state.results.send(EncodeWorkerEvent::Failed(error));
                        state.cancel.cancel();
                        state.sink.abort();
                    }
                }
                return;
            }
        }
    }
    let _work = state.heartbeat.begin_work();
    state.sink.abort();
}

#[cfg(test)]
thread_local! {
    /// Makes the next encode worker on this thread fail to start, as a thread limit does.
    pub static REFUSE_ENCODE_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Blocks the next encode worker where the stall says, watched with this limit instead of the
    /// configured one.
    pub static INJECT_ENCODE_STALL: std::cell::Cell<Option<(InjectedStall, Duration)>> =
        const { std::cell::Cell::new(None) };
    /// Fails writing this video frame with [`INJECTED_WRITE_FAILURE`], as a full disk does.
    pub static INJECT_ENCODE_FAILURE: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
    pub static INJECT_SLOW_ENCODE: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

/// [`INJECT_SLOW_ENCODE`] and [`INJECT_ENCODE_STALL`] for the exports `serve` runs, one entry per
/// export in the order they start.
#[cfg(test)]
pub static SERVE_EXPORT_HOOKS: std::sync::Mutex<Vec<ServeExportHooks>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ServeExportHooks {
    pub slow: Option<Duration>,
    pub stall: Option<(InjectedStall, Duration)>,
    /// Panics in the export's conform ([`crate::host::PANIC_IN_CONFORM`]).
    pub panic: bool,
}

#[cfg(test)]
pub const INJECTED_WRITE_FAILURE: &str =
    "native encode failed while writing media: packet write failed: No space left on device";

impl EncodeWorker {
    /// Starts the worker on its own thread, which owns `sink` from then on.
    ///
    /// # Errors
    /// When the OS refuses the thread (a thread limit, or no memory for its stack). `sink` is
    /// dropped, which removes its partial output.
    pub fn spawn(
        sink: NativeExportSink,
        cancel: CancelToken,
        failure: PipelineFailure,
        channel_depth: usize,
        epoch: Instant,
        stall_timeout: Duration,
    ) -> Result<Self, HostPipelineError> {
        #[cfg(test)]
        let (heartbeat, stall_timeout) = match INJECT_ENCODE_STALL.with(std::cell::Cell::take) {
            Some((stall, limit)) => (WorkerHeartbeat::stalling(Some(stall)), limit),
            None => (WorkerHeartbeat::default(), stall_timeout),
        };
        #[cfg(not(test))]
        let heartbeat = WorkerHeartbeat::default();
        #[cfg(test)]
        let fail_video_at = INJECT_ENCODE_FAILURE.with(std::cell::Cell::take);
        #[cfg(test)]
        let slow_video = INJECT_SLOW_ENCODE.with(std::cell::Cell::take);
        let heartbeat = Arc::new(heartbeat);
        // A hardware encoder's stall is the GPU's; a software one's is most likely its output's.
        if sink.is_hardware() {
            heartbeat.opened_hardware();
        }
        let (command_sender, command_receiver) = command_channel(channel_depth);
        let (result_sender, result_receiver) = mpsc::channel();
        let worker_cancel = cancel.clone();
        let worker_failure = failure.clone();
        let idle = Arc::new(EncodeWorkerIdle::default());
        let worker_idle = Arc::clone(&idle);
        let depth = EncodeChannelDepth::new(channel_depth);
        let worker_depth = Arc::clone(&depth);
        let progress = Arc::new(CommandProgress::default());
        let worker_progress = Arc::clone(&progress);
        let worker_heartbeat = Arc::clone(&heartbeat);
        let run = move || {
            let _exit = WorkerExit(Arc::clone(&worker_progress));
            let beat = Arc::clone(&worker_heartbeat);
            let _watch = alpha2_native::watch_encode_calls(move || beat.beat());
            let mut state = EncodeWorkerState {
                sink,
                commands: command_receiver,
                results: result_sender,
                cancel: worker_cancel,
                failure: worker_failure,
                idle: worker_idle,
                depth: worker_depth,
                heartbeat: Arc::clone(&worker_heartbeat),
                progress: worker_progress,
                epoch,
                #[cfg(test)]
                fail_video_at,
                #[cfg(test)]
                slow_video,
            };
            if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_encode_worker(&mut state);
            })) {
                // Not an encoder refusal: a retry policy must not switch encoders for a defect.
                let error = HostPipelineError::internal(format!(
                    "the encode worker panicked: {}",
                    crate::failure::panic_message(&*payload)
                ));
                state.failure.record(error.clone());
                state.cancel.cancel();
                let _ = state.results.send(EncodeWorkerEvent::Failed(error));
                let _work = state.heartbeat.begin_work();
                state.sink.abort();
            }
            let _work = worker_heartbeat.begin_teardown();
            drop(state);
        };
        let builder = thread::Builder::new().name("alpha2-encode".to_owned());
        #[cfg(test)]
        let spawned = if REFUSE_ENCODE_THREAD.with(std::cell::Cell::take) {
            drop(run);
            Err(std::io::Error::from(std::io::ErrorKind::WouldBlock))
        } else {
            builder.spawn(run)
        };
        #[cfg(not(test))]
        let spawned = builder.spawn(run);
        let join = spawned.map_err(|error| {
            encode_error(format!("failed to start native encode worker: {error}"))
        })?;
        Ok(Self {
            commands: Some(command_sender),
            results: result_receiver,
            join: Some(join),
            cancel,
            idle,
            depth,
            failure,
            heartbeat,
            progress,
            rendezvous: channel_depth == 0,
            poll: STALL_POLL,
            stall_timeout,
            stalled: AtomicBool::new(false),
            finishing: AtomicBool::new(false),
        })
    }

    /// Without the thread: tests take commands from the receiver and put their own thread's
    /// handle in [`Self::join`].
    #[cfg(test)]
    pub(crate) fn detached(channel_depth: usize) -> (Self, Receiver<EncodeCommand>) {
        let (command_sender, command_receiver) = command_channel(channel_depth);
        let (_result_sender, result_receiver) = mpsc::channel();
        let worker = Self {
            commands: Some(command_sender),
            results: result_receiver,
            join: None,
            cancel: CancelToken::default(),
            idle: Arc::default(),
            depth: EncodeChannelDepth::new(channel_depth),
            failure: PipelineFailure::default(),
            heartbeat: Arc::default(),
            progress: Arc::default(),
            rendezvous: channel_depth == 0,
            poll: STALL_POLL,
            stall_timeout: Duration::from_secs(60),
            stalled: AtomicBool::new(false),
            finishing: AtomicBool::new(false),
        };
        (worker, command_receiver)
    }

    /// Returns whether the hand-off waited for a busy encoder (a full queued channel, or a
    /// rendezvous worker that was not waiting).
    ///
    /// On a rendezvous channel the call returns once the worker has taken the command. The wait
    /// ends on the take, not on a polling interval that would round every queue wait up into
    /// `encodeQueueWaitMs`, and it checks for a stuck worker as it goes. Cancellation and failure
    /// arrive as a channel disconnect, because the worker drops its receiver on every exit path.
    pub fn send(&self, command: EncodeCommand) -> Result<bool, HostPipelineError> {
        let sender = self
            .commands
            .as_ref()
            .ok_or_else(|| encode_error("encode worker is closed"))?;
        if matches!(command, EncodeCommand::Finish) {
            self.finishing.store(true, Ordering::Release);
        }
        let mut pending = command;
        let mut waited = false;
        loop {
            // Read before trying, so a command the worker takes in between still ends the wait.
            let seen = self.progress.current();
            let worker_waiting = self.progress.waiting();
            match self.depth.try_send(sender, pending) {
                Ok(()) if self.rendezvous => {
                    self.await_take(seen)?;
                    return Ok(waited || !worker_waiting);
                }
                Ok(()) => return Ok(waited),
                Err(TrySendError::Full(command)) => pending = command,
                Err(TrySendError::Disconnected(_)) => {
                    return Err(self
                        .failure
                        .cause_or(encode_error("encode worker stopped before accepting media")));
                }
            }
            waited = true;
            self.progress.wait_past(seen, self.poll);
            self.check_stall()?;
        }
    }

    /// A worker that has stopped never takes, so its exit ends the wait with the export's failure.
    fn await_take(&self, seen: u64) -> Result<(), HostPipelineError> {
        while self.progress.current() == seen {
            if self.progress.is_stopped() || self.join.as_ref().is_none_or(JoinHandle::is_finished)
            {
                // The take may have landed between the count and the exit.
                if self.progress.current() != seen {
                    break;
                }
                return Err(self
                    .failure
                    .cause_or(encode_error("encode worker stopped before accepting media")));
            }
            self.progress.wait_past(seen, self.poll);
            self.check_stall()?;
        }
        Ok(())
    }

    /// A failure it sent is reported as the export's first failure, which may be another part's.
    pub fn try_result(&self) -> Result<Option<EncodeWorkerEvent>, HostPipelineError> {
        match self.results.try_recv() {
            Ok(EncodeWorkerEvent::Failed(error)) => Err(self.failure.cause_or(error)),
            Ok(event) => Ok(Some(event)),
            Err(TryRecvError::Empty) => self.check_stall().map(|()| None),
            Err(TryRecvError::Disconnected) => Err(self.failure.cause_or(encode_error(
                "encode worker stopped without a terminal result",
            ))),
        }
    }

    pub fn result(&self) -> Result<EncodeWorkerEvent, HostPipelineError> {
        loop {
            crate::heartbeat::beat_request();
            match self.results.recv_timeout(STALL_POLL) {
                Ok(EncodeWorkerEvent::Failed(error)) => return Err(self.failure.cause_or(error)),
                Ok(event) => return Ok(event),
                Err(RecvTimeoutError::Timeout) => self.check_stall()?,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.failure.cause_or(encode_error(
                        "encode worker stopped without a terminal result",
                    )));
                }
            }
        }
    }

    /// A hardware session's drop waits on the GPU, so the join checks for a stall as it goes.
    pub fn join_success(&mut self) -> Result<(), HostPipelineError> {
        drop(self.commands.take());
        let Some(join) = self.join.as_ref() else {
            return Ok(());
        };
        while !join.is_finished() {
            self.check_stall()?;
            thread::sleep(ENCODE_JOIN_POLL);
        }
        if self.join.take().is_some_and(|join| join.join().is_err()) {
            return Err(HostPipelineError::internal(
                "the encode worker panicked in its teardown",
            ));
        }
        Ok(())
    }

    /// Fails, and stops the export, once the worker is inside one call past
    /// [`Self::stall_timeout`]. A hardware encoder's message carries
    /// [`crate::protocol::HARDWARE_ENCODE_STALL_MARKER`] and `HARDWARE_STALL` evidence; a software
    /// one is most likely blocked writing its output.
    pub fn check_stall(&self) -> Result<(), HostPipelineError> {
        crate::heartbeat::beat_request();
        let Some(stalled_for) = self.heartbeat.stuck_past(self.stall_timeout) else {
            return Ok(());
        };
        self.stalled.store(true, Ordering::Release);
        let hardware = self.heartbeat.holds_hardware();
        let cause = if hardware {
            format!(
                "{}: a GPU encoder waiting on work that never completes does this",
                crate::protocol::HARDWARE_ENCODE_STALL_MARKER
            )
        } else {
            "in a software encoder: FFmpeg is blocked, most likely writing an output that \
             stopped answering"
                .to_owned()
        };
        let phase = if self.finishing.load(Ordering::Acquire) {
            crate::failure::ExportPhase::Mux
        } else {
            crate::failure::ExportPhase::Encode
        };
        let error = HostPipelineError::encode_stalled(format!(
            "the encode worker has been inside one encoder call for {} ms, past the {} ms limit, {cause}",
            stalled_for.as_millis(),
            self.stall_timeout.as_millis(),
        ))
        .with_hardware_stall(hardware)
        .with_phase(phase, None);
        self.failure.record(error.clone());
        self.cancel.cancel();
        Err(self.failure.cause_or(error))
    }
}

const ENCODE_JOIN_POLL: Duration = Duration::from_millis(1);

impl Drop for EncodeWorker {
    fn drop(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        self.cancel.cancel();
        drop(self.commands.take());
        // A worker stuck inside FFmpeg ignores cancellation, and joining it would hang this thread.
        let limit = if self.stalled.load(Ordering::Acquire) {
            Duration::ZERO
        } else {
            self.stall_timeout
        };
        crate::heartbeat::join_or_abandon(
            join,
            std::slice::from_ref(&self.heartbeat),
            limit,
            "encode worker",
        );
    }
}

#[derive(Default)]
pub struct EncodeProgressState {
    pub completed_video: u64,
    pub pending_bytes: u64,
    pub pending_events: usize,
}

/// Shared by the protocol callback and the host's stderr summary.
const PROGRESS_FRAME_CADENCE: u64 = 30;

/// Returns `true` once the worker finished. Fails on a worker failure, a completion out of output
/// order, or a progress callback error.
pub fn handle_encode_worker_event(
    event: EncodeWorkerEvent,
    state: &mut EncodeProgressState,
    total: u64,
    started: Instant,
    progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    metrics: &mut ExportMetrics,
) -> Result<bool, HostPipelineError> {
    match event {
        EncodeWorkerEvent::FrameReturned(frame) => {
            drop(frame);
            Ok(false)
        }
        EncodeWorkerEvent::MediaComplete {
            video_index,
            bytes,
            started_at,
            duration,
            sent,
            stages,
        } => {
            metrics.encode_stages = stages;
            if let Some(trace) = metrics.trace.as_mut() {
                trace.record_encode(
                    video_index,
                    started_at,
                    started_at.saturating_add(sent),
                    started_at.saturating_add(duration),
                );
            }
            state.pending_bytes = state.pending_bytes.saturating_sub(bytes);
            state.pending_events = state.pending_events.saturating_sub(1);
            if let Some(index) = video_index {
                metrics.video_encode = metrics.video_encode.saturating_add(duration);
                metrics
                    .phases
                    .steady
                    .record(index, total, started_at.saturating_add(duration));
                let expected = state.completed_video.saturating_add(1);
                if index.saturating_add(1) != expected {
                    return Err(encode_error(format!(
                        "encode worker completed video {} while expecting {}",
                        index.saturating_add(1),
                        expected
                    )));
                }
                state.completed_video = expected;
                // Per-frame progress at 4K would be a message per 6 ms.
                if state.completed_video.is_multiple_of(PROGRESS_FRAME_CADENCE)
                    || state.completed_video == total
                {
                    progress(crate::protocol::Progress::frames(
                        state.completed_video,
                        total,
                    ))
                    .map_err(|error| HostPipelineError::coded(error.code, error.message))?;
                    let elapsed = started.elapsed().as_secs_f64();
                    let fps = frames_per_second(state.completed_video, elapsed);
                    alpha2_os::diagnostic!(
                        "alpha2 native export: {}/{total} frames ({fps:.1} fps)",
                        state.completed_video
                    );
                }
            } else {
                metrics.audio_encode = metrics.audio_encode.saturating_add(duration);
            }
            Ok(false)
        }
        EncodeWorkerEvent::Finished(stages, publish) => {
            metrics.encode_stages = stages;
            metrics.publish = publish;
            Ok(true)
        }
        EncodeWorkerEvent::Failed(error) => Err(error),
    }
}

/// # Errors
/// As [`handle_encode_worker_event`], and when the worker reports finishing before it was asked.
pub fn drain_encode_worker(
    worker: &EncodeWorker,
    state: &mut EncodeProgressState,
    total: u64,
    started: Instant,
    progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    metrics: &mut ExportMetrics,
) -> Result<(), HostPipelineError> {
    while let Some(event) = worker.try_result()? {
        if handle_encode_worker_event(event, state, total, started, progress, metrics)? {
            return Err(encode_error(
                "encode worker finished before the export was closed",
            ));
        }
    }
    Ok(())
}

/// Process-wide because the encode worker runs on its own thread.
#[cfg(all(test, feature = "hwencode"))]
static REJECT_GPU_CALL: std::sync::Mutex<Option<(GpuCall, u64)>> = std::sync::Mutex::new(None);

#[cfg(all(test, feature = "hwencode"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GpuCall {
    Frame(u64),
    Flush,
}

/// Makes the GPU-resident encoder reject `call` of the next export, as some D3D12VA
/// drivers intermittently do, until the guard drops.
#[cfg(all(test, feature = "hwencode"))]
pub(crate) fn reject_gpu_call(call: GpuCall) -> impl Drop {
    struct Stop;
    impl Drop for Stop {
        fn drop(&mut self) {
            *REJECT_GPU_CALL.lock().expect("injection") = None;
        }
    }
    *REJECT_GPU_CALL.lock().expect("injection") = Some((call, 0));
    Stop
}

#[cfg(all(test, feature = "hwencode"))]
fn rejected_for_tests(flush: bool) -> Option<alpha2_media::EncodeError> {
    let mut injected = REJECT_GPU_CALL.lock().expect("injection");
    let (rejected, sent) = injected.as_mut()?;
    let call = if flush {
        GpuCall::Flush
    } else {
        *sent += 1;
        GpuCall::Frame(*sent - 1)
    };
    if call != *rejected {
        return None;
    }
    let frame = sent.saturating_sub(1);
    // As the session's own rejection does, this leaves the session to the export's teardown.
    Some(alpha2_media::EncodeError::EncoderRejected {
        encoder: "injected".to_owned(),
        frame,
        message: format!("injected rejected frame {frame}"),
    })
}
