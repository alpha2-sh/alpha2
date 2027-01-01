use crate::{BlendSpace, Color, RenderError, RenderSize, RenderedTexture};
use alpha2_gpu::GpuContext;
use alpha2_gpu::IntermediateFormat;
use alpha2_gpu::SubmitTimings;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Renders graphs of sources, effects, transitions and composites on one GPU
/// device, and owns the pipelines, pools and caches they use.
#[derive(Debug)]
pub struct Renderer {
    pub(crate) gpu: GpuContext,
    pub(crate) blend_space: BlendSpace,
    pub(crate) effects: std::sync::RwLock<crate::registry::EffectRegistry>,
    pub(crate) effect_resources: std::sync::RwLock<crate::effect_resource::EffectResourceRegistry>,
    pub(crate) textures: crate::Shared<crate::pool::TexturePool>,
    pub(crate) upload_textures: crate::Shared<crate::pool::UploadTexturePool>,
    /// Device memory budget in bytes, 0 when unknown.
    pub(crate) gpu_memory_budget: std::sync::atomic::AtomicU64,
    requested_texture_budget: std::sync::atomic::AtomicU64,
    pub(crate) readback_buffers: crate::Shared<crate::pool::ReadbackBufferPool>,
    pub(crate) uniform_buffers: crate::Shared<crate::uniform::UniformBufferPool>,
    pub(crate) retirement: crate::Shared<crate::retire::Retirement>,
    pub(crate) linear_sampler: crate::bind_group::LinearSampler,
    pub(crate) pipelines: crate::pipeline::PipelineCache,
    pub(crate) diagnostics: crate::diagnostics::SharedDiagnostics,
    pub(crate) quality: Mutex<QualityState>,
    pub(crate) result_cache: Mutex<crate::result_cache::ResultCache>,
    pub(crate) vector_state: Mutex<crate::vector::VectorState>,
    pub(crate) timestamp_probe: std::sync::OnceLock<Option<crate::runtime_effect::TimestampProbe>>,
    /// Timestamp queries for sampled export frames, created on first use.
    pub(crate) frame_gpu_timer: std::sync::OnceLock<Option<crate::frame_gpu_time::FrameGpuTimer>>,
    pub(crate) pass_timing: std::sync::atomic::AtomicBool,
    /// Test-only: composite every layer full-frame as the culling reference.
    #[cfg(test)]
    pub(crate) full_frame_layers: std::sync::atomic::AtomicBool,
    /// Test-only: max layers per composite pass when nonzero (1 = batching reference).
    #[cfg(test)]
    pub(crate) composite_batch_limit: std::sync::atomic::AtomicUsize,
    /// Test-only: tile rows per vector atlas page when nonzero.
    #[cfg(test)]
    pub(crate) vector_page_rows: std::sync::atomic::AtomicU32,
    /// Test-only: composite pipeline log.
    #[cfg(test)]
    pub(crate) composite_pipelines: Mutex<crate::composite::CompositePipelineLog>,
    /// Test-only: the next lazily created composite or effect pipeline fails to create.
    #[cfg(test)]
    pub(crate) fail_next_pipeline: std::sync::atomic::AtomicBool,
    pub(crate) retired_leases: Arc<crate::yuv::RetiredLeases>,
    pub(crate) gpu_wait_timeout: Duration,
    /// Read once because every field read crosses into JavaScript on the browser backend.
    pub(crate) limits: wgpu::Limits,
    pub(crate) features: wgpu::Features,
    /// Bound to a generator's unused image inputs.
    pub(crate) empty_input: wgpu::TextureView,
    pub(crate) canaries: crate::canary::Canaries,
    pub(crate) submission_canaries: crate::canary::SubmissionCanaries,
    /// GPU errors the embedding saw outside the renderer's own scopes.
    pub(crate) gpu_errors: crate::GpuErrorReports,
    pub(crate) frame_lock: crate::Shared<FrameLock>,
    pub(crate) submission_clock: Arc<crate::submission_clock::SubmissionClock>,
    pub(crate) last_frame_submissions: Mutex<Option<crate::FrameSubmissions>>,
    pub(crate) calibration: std::sync::OnceLock<crate::registry::RegisteredEffect>,
}

/// A command encoder open until submitted.
///
/// Pooled resources released meanwhile are destroyed only after submission (see
/// [`crate::retire`]). It also holds the frame's error scopes, so it must stay on the creating
/// thread, and the [`FrameLock`]. A heavy frame may be split into several command buffers
/// ([`crate::submission_planner`]); finished ones wait here for the submission.
#[derive(Debug)]
pub(crate) struct RenderEncoder {
    encoder: wgpu::CommandEncoder,
    finished: Vec<wgpu::CommandBuffer>,
    planner: crate::submission_planner::SubmissionPlanner,
    device: wgpu::Device,
    label: &'static str,
    errors: crate::gpu_errors::FrameErrorScope,
    scope: crate::retire::EncodeScope,
    frame: FrameGuard,
}

/// Lets one thread at a time record and submit renderer work.
///
/// A graph returns intermediates to the pool once their last reader is encoded, while the
/// passes that wrote them are still unsubmitted. Holding this lock from encoder creation to
/// submission stops another thread from reusing such a texture and submitting first.
/// Re-entrant for the holding thread.
#[derive(Debug, Default)]
pub(crate) struct FrameLock {
    owner: Mutex<Option<(std::thread::ThreadId, usize)>>,
    released: std::sync::Condvar,
}

#[derive(Debug)]
pub(crate) struct FrameGuard {
    lock: crate::Shared<FrameLock>,
}

impl FrameLock {
    pub(crate) fn hold(self: &crate::Shared<Self>) -> FrameGuard {
        let me = std::thread::current().id();
        let mut owner = self
            .owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            match owner.as_mut() {
                None => {
                    *owner = Some((me, 1));
                    break;
                }
                Some((thread, depth)) if *thread == me => {
                    *depth += 1;
                    break;
                }
                Some(_) => {
                    owner = self
                        .released
                        .wait(owner)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
        }
        drop(owner);
        FrameGuard {
            lock: crate::Shared::clone(self),
        }
    }
}

impl Drop for FrameGuard {
    fn drop(&mut self) {
        let mut owner = self
            .lock
            .owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, depth)) = owner.as_mut() {
            *depth -= 1;
            if *depth == 0 {
                *owner = None;
                drop(owner);
                self.lock.released.notify_all();
            }
        }
    }
}

impl std::ops::Deref for RenderEncoder {
    type Target = wgpu::CommandEncoder;

    fn deref(&self) -> &Self::Target {
        &self.encoder
    }
}

impl std::ops::DerefMut for RenderEncoder {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.encoder
    }
}

impl RenderEncoder {
    pub(crate) fn finish(self) -> RenderCommands {
        let mut buffers = self.finished;
        buffers.push(self.encoder.finish());
        RenderCommands {
            buffers,
            planner: self.planner,
            errors: self.errors,
            scope: self.scope,
            frame: self.frame,
            held: crate::yuv::SourceHolds::default(),
        }
    }

    pub(crate) const fn planner(&mut self) -> &mut crate::submission_planner::SubmissionPlanner {
        &mut self.planner
    }

    /// Charges a pass doing `work` to the plan and places it, finishing the command buffer first
    /// when the plan says so; `effect` names the pass in each command buffer it is encoded into.
    pub(crate) fn place_pass(
        &mut self,
        work: crate::FrameCost,
        region: crate::composite::PixelRect,
        bandable: bool,
        pass: Option<alpha2_gpu::PassKey>,
        effect: Option<&crate::EffectId>,
    ) -> crate::submission_planner::PassPlacement {
        let placement = self.planner.pass(work, region, bandable, pass);
        self.apply(placement, effect);
        placement
    }

    pub(crate) fn apply(
        &mut self,
        placement: crate::submission_planner::PassPlacement,
        effect: Option<&crate::EffectId>,
    ) {
        if placement.cut_before {
            self.cut();
        }
        self.planner.name_placed(effect);
    }

    pub(crate) fn encode_pieces(
        &mut self,
        placement: crate::submission_planner::PassPlacement,
        region: crate::composite::PixelRect,
        mut encode: impl FnMut(&mut wgpu::CommandEncoder, crate::submission_planner::Piece),
    ) {
        use crate::submission_planner::Piece;
        if let Some(rows) = placement.pilot {
            let rows = crate::composite::PixelRect {
                height: rows.min(region.height),
                ..region
            };
            encode(&mut self.encoder, Piece::first(Some(rows)));
            return;
        }
        let pieces = placement.pieces;
        if pieces.count() <= 1 {
            encode(&mut self.encoder, Piece::first(None));
            return;
        }
        for index in 0..pieces.count() {
            if index > 0 {
                self.next_band();
            }
            let scissor = pieces.rect(index, region);
            if index == 0 || scissor.area() > 0 {
                encode(
                    &mut self.encoder,
                    Piece {
                        scissor: Some(scissor),
                        first: index == 0,
                    },
                );
            }
        }
    }

    pub(crate) fn next_band(&mut self) {
        self.planner.next_band();
        self.cut();
    }

    fn cut(&mut self) {
        #[allow(clippy::disallowed_methods)]
        let next = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some(self.label),
            });
        let done = std::mem::replace(&mut self.encoder, next);
        self.finished.push(done.finish());
    }
}

pub(crate) trait PassEncoder {
    fn commands(&mut self) -> &mut wgpu::CommandEncoder;

    fn placed_pass(
        &mut self,
        work: crate::FrameCost,
        region: crate::composite::PixelRect,
        pass: alpha2_gpu::PassKey,
        encode: impl FnMut(&mut wgpu::CommandEncoder, crate::submission_planner::Piece),
    );

    fn place_whole(&mut self, work: crate::FrameCost);
}

impl PassEncoder for RenderEncoder {
    fn commands(&mut self) -> &mut wgpu::CommandEncoder {
        &mut self.encoder
    }

    fn placed_pass(
        &mut self,
        work: crate::FrameCost,
        region: crate::composite::PixelRect,
        pass: alpha2_gpu::PassKey,
        encode: impl FnMut(&mut wgpu::CommandEncoder, crate::submission_planner::Piece),
    ) {
        let placement = self.place_pass(work, region, true, Some(pass), None);
        self.encode_pieces(placement, region, encode);
    }

    fn place_whole(&mut self, work: crate::FrameCost) {
        self.place_pass(work, crate::composite::PixelRect::EMPTY, false, None, None);
    }
}

impl PassEncoder for wgpu::CommandEncoder {
    fn commands(&mut self) -> &mut wgpu::CommandEncoder {
        self
    }

    fn placed_pass(
        &mut self,
        _work: crate::FrameCost,
        _region: crate::composite::PixelRect,
        _pass: alpha2_gpu::PassKey,
        mut encode: impl FnMut(&mut wgpu::CommandEncoder, crate::submission_planner::Piece),
    ) {
        encode(self, crate::submission_planner::Piece::first(None));
    }

    fn place_whole(&mut self, _work: crate::FrameCost) {}
}

#[derive(Debug)]
pub(crate) struct RenderCommands {
    buffers: Vec<wgpu::CommandBuffer>,
    planner: crate::submission_planner::SubmissionPlanner,
    errors: crate::gpu_errors::FrameErrorScope,
    scope: crate::retire::EncodeScope,
    frame: FrameGuard,
    held: crate::yuv::SourceHolds,
}

impl RenderCommands {
    pub(crate) fn holding(self, held: crate::yuv::SourceHolds) -> Self {
        Self { held, ..self }
    }
}

/// Classifies a loss by the submission times of its renderer.
#[derive(Clone, Debug)]
pub struct LossClassifier(Arc<crate::submission_clock::SubmissionClock>);

impl LossClassifier {
    /// Classifies `error` as [`Renderer::classify_loss`] does.
    #[must_use]
    pub fn classify(&self, error: RenderError) -> RenderError {
        match error {
            RenderError::GpuWorkDropped
            | RenderError::GpuDeviceLost
            | RenderError::GpuTimeout
            | RenderError::ExternalTextureSync(Some(alpha2_media::GpuFault::DeviceLost)) => {
                self.0.hung().map_or(error, |report| report.hung_error())
            }
            error => error,
        }
    }

    /// The recent submission that kept the GPU busy longest.
    #[must_use]
    pub fn longest_submission(&self) -> Option<crate::SubmissionReport> {
        self.0.longest()
    }

    /// The recent submission that makes [`Self::classify`] report a loss as hung, if any.
    #[must_use]
    pub fn hung_submission(&self) -> Option<crate::SubmissionReport> {
        self.0.hung()
    }
}

/// Follows a renderer's running submissions on an event loop, where a poll sees no completions.
#[derive(Clone, Debug)]
pub struct SubmissionWatch {
    clock: Arc<crate::submission_clock::SubmissionClock>,
    gpu: GpuContext,
}

impl SubmissionWatch {
    /// Counts the submissions with no completion yet as running at `since`, a time after which the
    /// event loop has delivered completions, and returns whether any is left to follow.
    #[must_use]
    pub fn check(&self, since: web_time::Instant) -> bool {
        if self.clock.poll(&self.gpu, wgpu::PollType::Poll).is_err() {
            return false;
        }
        self.clock.still_open(since);
        self.clock.has_open()
    }
}

struct SubmittedBuffers {
    index: wgpu::SubmissionIndex,
    earlier: Vec<(wgpu::SubmissionIndex, u64)>,
    timings: SubmitTimings,
    sequences: std::ops::Range<u64>,
    first: (web_time::Instant, crate::submission_clock::Recorded),
    accepted: bool,
}

pub(crate) struct MeasuredSubmit {
    pub(crate) submission: crate::submission_clock::ClockedSubmission,
    pub(crate) sequences: std::ops::Range<u64>,
    pub(crate) queue_idle: bool,
    pub(crate) timings: SubmitTimings,
    pub(crate) lease_retire: Duration,
    #[cfg(target_arch = "wasm32")]
    pub(crate) errors: crate::gpu_errors::PendingErrors,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type ReadbackSubmission = crate::submission_clock::ClockedSubmission;
#[cfg(target_arch = "wasm32")]
pub(crate) type ReadbackSubmission = crate::gpu_errors::PendingErrors;

impl MeasuredSubmit {
    pub(crate) fn into_readback(self) -> ReadbackSubmission {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.submission
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.errors
        }
    }
}

/// Quality controls consumed by pass execution.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct RenderQualityControls {
    /// Maximum samples for filter effects and layer minification. Analytic edge coverage stays
    /// on even with a one-sample budget.
    pub max_filter_samples: u32,
}

impl RenderQualityControls {
    /// Upper bound on filter samples; every pass caps there, so a larger budget changes nothing.
    pub const MAX_FILTER_SAMPLES: u32 = 64;
}

impl Default for RenderQualityControls {
    fn default() -> Self {
        Self {
            max_filter_samples: Self::MAX_FILTER_SAMPLES,
        }
    }
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct QualityState {
    applied: RenderQualityControls,
    requested_filter_samples: u32,
}

impl QualityState {
    fn new(limit: u32) -> Self {
        let requested = RenderQualityControls::default();
        Self {
            applied: RenderQualityControls {
                max_filter_samples: requested.max_filter_samples.min(limit),
            },
            requested_filter_samples: requested.max_filter_samples,
        }
    }
}

impl Renderer {
    pub(crate) fn uniform_alignment(&self) -> u64 {
        u64::from(self.limits.min_uniform_buffer_offset_alignment.max(1))
    }

    pub(crate) fn validate_size(&self, size: RenderSize) -> Result<(), RenderError> {
        RenderSize::new(size.width, size.height)?;
        let maximum = self.limits.max_texture_dimension_2d;
        if size.width > maximum || size.height > maximum {
            return Err(RenderError::DimensionTooLarge);
        }
        Ok(())
    }

    /// Creates a renderer that owns the supplied GPU context.
    #[must_use]
    pub fn new(gpu: GpuContext) -> Self {
        #[allow(clippy::disallowed_methods)]
        let limits = gpu.device().limits();
        let uniform_alignment = u64::from(limits.min_uniform_buffer_offset_alignment.max(1));
        let features = gpu.device().features();
        let filter_sample_limit = crate::filter_sample_limit(gpu.capabilities().tier);
        let retirement = crate::Shared::new(crate::retire::Retirement::default());
        let gpu_errors = crate::GpuErrorReports::default();
        let submission_clock = Arc::new(crate::submission_clock::SubmissionClock::new(
            gpu.loss_flag(),
            gpu_errors.clone(),
        ));
        let canaries = crate::canary::Canaries::new(
            gpu_errors.clone(),
            &retirement,
            Arc::clone(&submission_clock),
        );
        let empty_input =
            crate::pool::default_view(&gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("alpha2 generator empty input"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            }));
        retirement.bind_groups.adopt_texture(empty_input.texture());
        let linear_sampler =
            crate::bind_group::LinearSampler::new(gpu.device(), &retirement.bind_groups);
        let textures = crate::Shared::new(crate::pool::TexturePool::new(crate::Shared::clone(
            &retirement,
        )));
        let requested_texture_budget =
            std::sync::atomic::AtomicU64::new(textures.stats().budget_bytes);
        Self {
            gpu,
            blend_space: BlendSpace::default(),
            effects: std::sync::RwLock::default(),
            effect_resources: std::sync::RwLock::default(),
            textures,
            upload_textures: crate::Shared::new(crate::pool::UploadTexturePool::new(
                crate::Shared::clone(&retirement),
            )),
            gpu_memory_budget: std::sync::atomic::AtomicU64::new(0),
            requested_texture_budget,
            readback_buffers: crate::Shared::new(crate::pool::ReadbackBufferPool::new(
                crate::Shared::clone(&retirement),
                limits.max_buffer_size,
            )),
            uniform_buffers: crate::Shared::new(crate::uniform::UniformBufferPool::new(
                uniform_alignment,
                crate::Shared::clone(&retirement),
            )),
            retirement,
            linear_sampler,
            pipelines: crate::pipeline::PipelineCache::default(),
            diagnostics: Arc::new(Mutex::new(crate::diagnostics::DiagnosticsState::default())),
            quality: Mutex::new(QualityState::new(filter_sample_limit)),
            result_cache: Mutex::new(crate::result_cache::ResultCache::default()),
            vector_state: Mutex::default(),
            timestamp_probe: std::sync::OnceLock::new(),
            frame_gpu_timer: std::sync::OnceLock::new(),
            pass_timing: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            full_frame_layers: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            composite_batch_limit: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            vector_page_rows: std::sync::atomic::AtomicU32::new(0),
            #[cfg(test)]
            composite_pipelines: Mutex::new(crate::composite::CompositePipelineLog::default()),
            #[cfg(test)]
            fail_next_pipeline: std::sync::atomic::AtomicBool::new(false),
            retired_leases: Arc::new(crate::yuv::RetiredLeases::default()),
            gpu_wait_timeout: crate::error::DEFAULT_GPU_WAIT_TIMEOUT,
            limits,
            features,
            empty_input,
            canaries,
            submission_canaries: crate::canary::SubmissionCanaries::default(),
            gpu_errors,
            frame_lock: crate::Shared::default(),
            submission_clock,
            last_frame_submissions: Mutex::new(None),
            calibration: std::sync::OnceLock::new(),
        }
    }

    /// `None` on a device without timestamp queries, and in a browser.
    pub(crate) fn frame_gpu_timer(&self) -> Option<&crate::frame_gpu_time::FrameGpuTimer> {
        self.frame_gpu_timer
            .get_or_init(|| {
                (cfg!(not(target_arch = "wasm32"))
                    && self.features.contains(wgpu::Features::TIMESTAMP_QUERY))
                .then(|| {
                    crate::frame_gpu_time::FrameGpuTimer::new(self.gpu.device(), self.gpu.queue())
                })
            })
            .as_ref()
    }

    /// GPU time of the export frames sampled since the last call, then resets the totals.
    ///
    /// Every eighth frame of [`Self::render_graph_nv12_timed`], of
    /// [`Self::render_graph_yuv420p_timed`] or of a timed [`Self::render_graph_layout_readback`] is
    /// timed and read back later without waiting.
    ///
    /// # Errors
    /// The device has no timestamp queries.
    pub fn take_frame_gpu_times(&self) -> Result<crate::FrameGpuTimes, &'static str> {
        let timer = self
            .frame_gpu_timer()
            .ok_or("the device has no timestamp queries")?;
        let _ = self.poll(wgpu::PollType::Poll);
        Ok(timer.take())
    }

    /// Where an embedding reports errors from its uncaptured-error handler.
    ///
    /// Needed only in a browser, where error scopes resolve after the frame returns. After a
    /// report the renderer drops its cached results and pooled resources, and treats a missing
    /// readback canary as that error rather than as dropped work.
    #[must_use]
    pub fn gpu_error_reports(&self) -> crate::GpuErrorReports {
        self.gpu_errors.clone()
    }

    /// This renderer, using `reports` for GPU errors the embedding saw before it existed.
    #[must_use]
    pub fn with_gpu_error_reports(mut self, reports: crate::GpuErrorReports) -> Self {
        self.canaries.clear();
        self.submission_clock.follow_reports(reports.clone());
        self.canaries = crate::canary::Canaries::new(
            reports.clone(),
            &self.retirement,
            Arc::clone(&self.submission_clock),
        );
        self.gpu_errors = reports;
        self
    }

    pub(crate) fn forget_after_reported_errors(&self) {
        if self.gpu_errors.take_unhandled() {
            self.clear_result_cache_for(crate::CacheInvalidation::GpuError);
            self.forget_untrusted_resources();
        }
    }

    /// Drops pooled resources after the GPU reported an error that may involve them.
    fn forget_untrusted_resources(&self) {
        self.retirement.doubt();
        self.textures.clear();
        self.upload_textures.clear();
        self.readback_buffers.clear();
        self.uniform_buffers.clear();
        self.canaries.clear();
    }

    /// Tier, intermediate format, adapter and limits of the GPU.
    #[must_use]
    pub fn gpu_capabilities(&self) -> &alpha2_gpu::Capabilities {
        self.gpu.capabilities()
    }

    /// The device's limits.
    #[must_use]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub const fn limits(&self) -> &wgpu::Limits {
        &self.limits
    }

    /// Sets how long a native GPU wait may take before [`RenderError::GpuTimeout`].
    pub fn set_gpu_wait_timeout(&mut self, timeout: Duration) {
        self.gpu_wait_timeout = timeout;
    }

    /// Why the device can no longer run work, once known.
    ///
    /// Either a readback canary showed dropped work ([`RenderError::GpuWorkDropped`]) or resources
    /// could no longer be created ([`RenderError::GpuDeviceLost`]). Later readbacks and NV12 packs
    /// fail with this error; a host should report it and restart the process.
    #[must_use]
    pub fn gpu_lost(&self) -> Option<RenderError> {
        self.canaries
            .lost()
            .or_else(|| self.gpu.is_lost().then_some(RenderError::GpuDeviceLost))
    }

    /// [`Self::gpu_lost`] after polling the device, which finds a loss since the last GPU work.
    pub fn poll_gpu_lost(&self) -> Option<RenderError> {
        let _ = self.poll(wgpu::PollType::Poll);
        self.gpu_lost()
    }

    /// Polls the device, or waits as `poll` asks.
    ///
    /// A submission counts as hung ([`Self::hung_submission`]) only when polls saw it running that
    /// long, so work that waits for something else polls meanwhile.
    ///
    /// # Errors
    /// [`RenderError::GpuDeviceLost`] on a lost device and [`RenderError::GpuTimeout`] when a wait
    /// ends early.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn poll(&self, poll: wgpu::PollType) -> Result<(), RenderError> {
        self.submission_clock.poll(&self.gpu, poll)
    }

    /// Marks the frame later submissions render, for [`RenderError::GpuDeviceHung`] reports.
    pub fn mark_frame(&self, frame: Option<crate::FrameMark>) {
        self.submission_clock.mark_frame(frame);
    }

    /// The recent submission, possibly still running, that kept the GPU busy longest.
    #[must_use]
    pub fn longest_submission(&self) -> Option<crate::SubmissionReport> {
        self.submission_clock.longest()
    }

    /// The recent submission that makes [`Self::classify_loss`] report a loss as hung, if any.
    #[must_use]
    pub fn hung_submission(&self) -> Option<crate::SubmissionReport> {
        self.submission_clock.hung()
    }

    /// Classifies `error` using this renderer's submission times.
    ///
    /// A device loss or timeout becomes [`RenderError::GpuDeviceHung`] when a recent submission
    /// was seen running for at least half the GPU watchdog ([`alpha2_gpu::hung_threshold_ms`]), or
    /// submissions completed together were and ran more than [`alpha2_gpu::MARGIN`] times their
    /// predicted time. Other errors pass through.
    #[must_use]
    pub fn classify_loss(&self, error: RenderError) -> RenderError {
        self.loss_classifier().classify(error)
    }

    /// [`Renderer::classify_loss`] as an owned handle, for readbacks finished on an event loop.
    #[must_use]
    pub fn loss_classifier(&self) -> LossClassifier {
        LossClassifier(Arc::clone(&self.submission_clock))
    }

    /// The renderer's submissions, to follow while the host's event loop runs.
    #[must_use]
    pub fn submission_watch(&self) -> SubmissionWatch {
        SubmissionWatch {
            clock: Arc::clone(&self.submission_clock),
            gpu: self.gpu.clone(),
        }
    }

    pub(crate) fn ensure_gpu_runs_work(&self) -> Result<(), RenderError> {
        self.gpu_lost().map_or(Ok(()), Err)
    }

    /// Checks canaries of earlier NV12 packs and repacks that have mapped, without waiting.
    pub(crate) fn check_submitted_work(&self) -> Result<(), RenderError> {
        // Map callbacks run only on poll; a hardware-encoder frame loop may not poll otherwise.
        self.poll(wgpu::PollType::Poll)?;
        self.submission_canaries.check_mapped()?;
        self.ensure_gpu_runs_work()
    }

    /// Waits for every NV12 pack and repack submitted before this call and checks that the GPU ran
    /// it. What another export submits meanwhile is not waited for.
    ///
    /// These submissions read nothing back, so a canary is the only proof the planes were written.
    /// Exports call this after the last frame. Safe while another thread polls the device (the
    /// macOS `VideoToolbox` worker does).
    ///
    /// # Errors
    /// [`RenderError::GpuWorkDropped`] when a canary is missing, or [`RenderError::GpuTimeout`]
    /// when work or a mapping report does not arrive in time.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn confirm_gpu_work(&self) -> Result<(), RenderError> {
        let later = self.submission_canaries.next();
        let deadline = web_time::Instant::now() + self.gpu_wait_timeout;
        self.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(self.gpu_wait_timeout),
        })?;
        let settled = self.settle(&self.submission_canaries.reports, deadline, || {
            self.check_submitted_work()?;
            Ok(!self.submission_canaries.outstanding_before(later))
        })?;
        if settled {
            Ok(())
        } else {
            Err(RenderError::GpuTimeout)
        }
    }

    /// How long a native wait on GPU work may take.
    #[must_use]
    pub const fn gpu_wait_timeout(&self) -> Duration {
        self.gpu_wait_timeout
    }

    /// Waits for the native leases submitted before this call and releases every one whose GPU work
    /// has finished, returning how many.
    ///
    /// A decoder surface returns only after the submission sampling it completes, so a caller out
    /// of surface budget can call this and retry. Unsubmitted work is not waited on.
    ///
    /// # Errors
    /// [`RenderError::GpuTimeout`] when the work does not finish in time, and
    /// [`RenderError::GpuDeviceLost`] on a lost device, whose finished leases are released first.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn reclaim_external_leases(&self) -> Result<usize, RenderError> {
        let later = self.retired_leases.next();
        let deadline = web_time::Instant::now() + self.gpu_wait_timeout;
        let finished = self
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(self.gpu_wait_timeout),
            })
            .and_then(|()| {
                self.settle(&self.retired_leases.parks, deadline, || {
                    Ok(!self.retired_leases.awaited_before(later))
                })
            });
        if finished == Err(RenderError::GpuDeviceLost) {
            self.retired_leases.drain();
        }
        finished?;
        Ok(self.retired_leases.drain())
    }

    /// Submits command buffers, then releases completed native leases.
    ///
    /// Leases must not be released inside `wgpu`'s submit: a shared-queue backend holds the decoder
    /// queue lock there, and freeing a frame takes `FFmpeg`'s frame lock, which `FFmpeg` decode
    /// threads take in the opposite order.
    ///
    /// # Errors
    /// [`RenderError::Gpu`] when a scope caught an error; then nothing in the submission ran.
    pub(crate) fn submit<I>(
        &self,
        commands: I,
    ) -> Result<crate::submission_clock::ClockedSubmission, RenderError>
    where
        I: IntoIterator<Item = RenderCommands>,
    {
        self.submit_measured(commands, false)
            .map(|submitted| submitted.submission)
    }

    /// Opens a command encoder and the error scopes its submission closes.
    ///
    /// Open it before acquiring the frame's targets so a failed allocation is the frame's error.
    pub(crate) fn command_encoder(&self, label: &'static str) -> RenderEncoder {
        self.open_encoder(label, crate::gpu_errors::FrameErrorsTo::Submission)
    }

    pub(crate) fn readback_encoder(&self, label: &'static str) -> RenderEncoder {
        self.open_encoder(label, crate::gpu_errors::FrameErrorsTo::Readback)
    }

    fn open_encoder(
        &self,
        label: &'static str,
        errors_to: crate::gpu_errors::FrameErrorsTo,
    ) -> RenderEncoder {
        self.forget_after_reported_errors();
        // Wait for other frames before opening any scope of this one.
        let frame = self.frame_lock.hold();
        // Open first so nothing the encoder uses can be destroyed under it.
        let scope = self.retirement.open();
        let errors = crate::gpu_errors::FrameErrorScope::open(
            self.gpu.device(),
            crate::Shared::clone(&self.retirement),
            errors_to,
        );
        #[allow(clippy::disallowed_methods)] // The one place a renderer encoder is created.
        let encoder = self
            .gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
        RenderEncoder {
            encoder,
            finished: Vec::new(),
            planner: crate::submission_planner::SubmissionPlanner::default(),
            device: self.gpu.device().clone(),
            label,
            errors,
            scope,
            frame,
        }
    }

    pub(crate) fn bind_group(&self, descriptor: &wgpu::BindGroupDescriptor<'_>) -> wgpu::BindGroup {
        self.retirement.bind_groups.create(
            self.gpu.device(),
            descriptor,
            self.retirement.submitted_frames(),
        )
    }

    /// Defers destruction of released pool resources until the returned scope is dropped.
    pub(crate) fn open_encode(&self) -> crate::retire::EncodeScope {
        self.retirement.open()
    }

    /// Submits and reports the queue wait, submit and lease drain times.
    ///
    /// With `measure` false every span is zero; the submission clock still records it.
    ///
    /// # Errors
    /// [`RenderError::Gpu`] when a scope caught an error; pooled resources are no longer trusted.
    pub(crate) fn submit_measured<I>(
        &self,
        commands: I,
        measure: bool,
    ) -> Result<MeasuredSubmit, RenderError>
    where
        I: IntoIterator<Item = RenderCommands>,
    {
        let mut command_buffers = Vec::new();
        let mut errors = Vec::new();
        let mut scopes = Vec::new();
        let mut frames = Vec::new();
        let mut planners = Vec::new();
        let mut holds = Vec::new();
        let mut leases = Vec::new();
        for commands in commands {
            command_buffers.extend(
                commands
                    .buffers
                    .into_iter()
                    .map(|buffer| (buffer, None, Vec::new())),
            );
            if let Some(buffer_ms) = commands.planner.buffer_ms() {
                let first = command_buffers.len() - buffer_ms.len();
                for (slot, ms) in command_buffers[first..].iter_mut().zip(buffer_ms) {
                    slot.1 = Some(ms);
                }
            }
            let buffer_effects = commands.planner.buffer_effects();
            let first = command_buffers.len() - buffer_effects.len();
            for (slot, effects) in command_buffers[first..].iter_mut().zip(buffer_effects) {
                slot.2 = effects;
            }
            planners.push(commands.planner);
            errors.push(commands.errors);
            scopes.push(commands.scope);
            frames.push(commands.frame);
            holds.push(commands.held.holds);
            leases.extend(commands.held.leases);
        }
        let watch_previous = planners
            .iter()
            .any(|planner| planner.is_frame() && planner.is_planned());
        let submitted = self.submit_buffers(command_buffers, &leases, measure, watch_previous);
        drop(holds);
        drop(leases);
        self.note_frame_submissions(&planners, &submitted);
        let SubmittedBuffers {
            index,
            earlier,
            timings,
            sequences,
            first: (_, first),
            accepted,
        } = submitted;
        let queue_idle = first.queue_idle;
        // Scopes close after the submit, in reverse order.
        #[cfg(target_arch = "wasm32")]
        let (caught, pending) = (
            None,
            crate::gpu_errors::PendingErrors(
                errors
                    .into_iter()
                    .rev()
                    .filter_map(crate::gpu_errors::FrameErrorScope::close)
                    .collect(),
            ),
        );
        #[cfg(not(target_arch = "wasm32"))]
        let mut caught = None;
        #[cfg(not(target_arch = "wasm32"))]
        for scope in errors.into_iter().rev() {
            caught = match (caught, scope.close()) {
                (Some(alpha2_gpu::GpuErrorKind::OutOfMemory), _) | (_, None) => caught,
                (_, kind) => kind,
            };
        }
        drop(scopes);
        drop(frames);
        let drain_started = measure.then(web_time::Instant::now);
        self.retired_leases.drain();
        if caught.is_some() {
            self.forget_untrusted_resources();
        }
        match caught {
            Some(kind) if accepted || !self.gpu.is_lost() => return Err(RenderError::Gpu { kind }),
            None if accepted => {}
            _ => return Err(RenderError::GpuDeviceLost),
        }
        Ok(MeasuredSubmit {
            submission: crate::submission_clock::ClockedSubmission::new(
                index,
                Arc::clone(&self.submission_clock),
                sequences.end - 1,
            )
            .after(earlier),
            sequences,
            queue_idle,
            timings,
            lease_retire: drain_started.map_or(Duration::ZERO, |started| started.elapsed()),
            #[cfg(target_arch = "wasm32")]
            errors: pending,
        })
    }

    /// Submits `buffers` in one submission, or one per buffer when the frame was split so the GPU
    /// can be preempted between them. Every submission is timed for loss classification.
    fn submit_buffers(
        &self,
        buffers: Vec<(wgpu::CommandBuffer, Option<f64>, Vec<String>)>,
        leases: &[Arc<dyn crate::ExternalTextureLease>],
        measure: bool,
        watch_previous: bool,
    ) -> SubmittedBuffers {
        let mut accepted = true;
        let mut submit = |buffers: Vec<wgpu::CommandBuffer>,
                          predicted_ms: Option<f64>,
                          effects: Vec<String>,
                          watch_previous: bool,
                          last: bool| {
            let (index, timings) = if last && !leases.is_empty() {
                let submitted = self.gpu.submit_last(
                    buffers,
                    measure,
                    || {
                        for lease in leases {
                            lease.release_with_next_submission();
                        }
                    },
                    || {
                        for lease in leases {
                            lease.submission_refused();
                        }
                    },
                );
                accepted = submitted.accepted;
                (submitted.index, submitted.timings)
            } else if measure {
                self.gpu.submit_timed(buffers)
            } else {
                (self.gpu.submit(buffers), SubmitTimings::default())
            };
            let at = web_time::Instant::now();
            let recorded = self
                .submission_clock
                .record(at, predicted_ms, effects, watch_previous);
            let sequence = recorded.sequence;
            let clock = Arc::clone(&self.submission_clock);
            self.gpu.on_submitted_work_done(move || {
                let as_it_happens = clock.sees_as_it_happens(sequence);
                clock.complete(sequence, web_time::Instant::now(), as_it_happens);
            });
            (index, timings, sequence, (at, recorded))
        };
        if buffers.len() <= 1 || buffers.iter().all(|(_, ms, _)| ms.is_none()) {
            let predicted_ms = buffers
                .iter()
                .filter_map(|(_, ms, _)| *ms)
                .reduce(|a, b| a + b);
            let mut effects: Vec<String> = Vec::new();
            for effect in buffers.iter().flat_map(|(_, _, effects)| effects) {
                if !effects.contains(effect) {
                    effects.push(effect.clone());
                }
            }
            let (index, timings, sequence, first) = submit(
                buffers.into_iter().map(|(buffer, _, _)| buffer).collect(),
                predicted_ms,
                effects,
                watch_previous,
                true,
            );
            return SubmittedBuffers {
                index,
                earlier: Vec::new(),
                timings,
                sequences: sequence..sequence + 1,
                first,
                accepted,
            };
        }
        let mut total = SubmitTimings::default();
        let mut last: Option<(wgpu::SubmissionIndex, u64)> = None;
        let mut earlier = Vec::new();
        let mut first = None;
        let last_buffer = buffers.len() - 1;
        for (position, (buffer, predicted_ms, effects)) in buffers.into_iter().enumerate() {
            let (index, timings, sequence, started) = submit(
                vec![buffer],
                predicted_ms,
                effects,
                watch_previous && first.is_none(),
                position == last_buffer,
            );
            total.queue_lock_wait = total
                .queue_lock_wait
                .saturating_add(timings.queue_lock_wait);
            total.queue_submit = total.queue_submit.saturating_add(timings.queue_submit);
            first.get_or_insert((sequence, started));
            earlier.extend(last.replace((index, sequence)));
        }
        let (index, last_sequence) = last.expect("at least two buffers");
        let (first_sequence, first) = first.expect("at least two buffers");
        SubmittedBuffers {
            index,
            earlier,
            timings: total,
            sequences: first_sequence..last_sequence + 1,
            first,
            accepted,
        }
    }

    /// Records frame submissions and folds measured GPU time into the device rate on completion.
    fn note_frame_submissions(
        &self,
        planners: &[crate::submission_planner::SubmissionPlanner],
        submitted: &SubmittedBuffers,
    ) {
        let Some(planner) = planners.iter().find(|planner| planner.is_frame()) else {
            return;
        };
        let submissions =
            u32::try_from(submitted.sequences.end - submitted.sequences.start).unwrap_or(u32::MAX);
        let buffer_ms = planner.buffer_ms();
        let report = crate::FrameSubmissions {
            submissions,
            predicted_ms: buffer_ms.as_ref().map(|buffers| buffers.iter().sum()),
            cost: planner.cost(),
        };
        crate::diagnostics::record_frame_plan(
            &self.diagnostics,
            &report,
            buffer_ms.as_deref().unwrap_or_default(),
            planner.planned_at().map(|(_, budget_ms)| budget_ms),
        );
        *self
            .last_frame_submissions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(report);
        if let (Some(predicted_ms), Some((planned_ms_per_unit_pixel, budget_ms))) =
            (report.predicted_ms, planner.planned_at())
        {
            let device_rated_ms = planner.device_rated_ms();
            let clock = Arc::clone(&self.submission_clock);
            let rate = Arc::clone(self.gpu.rate());
            let last = submitted.sequences.end - 1;
            let (submitted_at, first) = submitted.first.clone();
            self.gpu.on_submitted_work_done(move || {
                let Some(started) = first.started(submitted_at) else {
                    return;
                };
                let trust = if clock.sees_as_it_happens(last) {
                    alpha2_gpu::SpanTrust::Exact
                } else {
                    alpha2_gpu::SpanTrust::UpperBound
                };
                rate.observe(alpha2_gpu::FrameMeasurement {
                    measured_ms: started.elapsed().as_secs_f64() * 1_000.0,
                    predicted_ms,
                    device_rated_ms,
                    planned_ms_per_unit_pixel,
                    budget_ms,
                    trust,
                });
            });
        }
    }

    /// How the last frame was submitted; each frame's is returned once.
    pub fn take_frame_submissions(&self) -> Option<crate::FrameSubmissions> {
        self.last_frame_submissions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Submission split counts since the last call, then resets them.
    pub fn take_gpu_submission_stats(&self) -> crate::GpuSubmissionStats {
        crate::diagnostics::take_gpu_submission_stats(&self.diagnostics)
    }

    /// Returns whether per-pass timing is being collected.
    #[must_use]
    pub fn pass_timing_enabled(&self) -> bool {
        self.pass_timing.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Enables or disables per-pass timing collection. Disabled by default.
    ///
    /// While off, no clock is read and no timestamp resources are created. Turning it off drops
    /// the retained timing history. Other diagnostics are always available.
    pub fn set_pass_timing_enabled(&self, enabled: bool) {
        self.pass_timing
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
        if !enabled {
            crate::diagnostics::end_timing_run(&self.diagnostics);
        }
    }

    /// The timing run a pass encoded now records into, or `None` while timing is off. Read before
    /// the flag: a run that ends after this read drops the pass's record.
    pub(crate) fn pass_timing_epoch(&self) -> Option<u64> {
        let epoch = crate::diagnostics::timing_epoch(&self.diagnostics);
        self.pass_timing_enabled().then_some(epoch)
    }

    /// Capability-negotiated storage precision. Graph images hold premultiplied sRGB; layer blends
    /// may use linear light.
    #[must_use]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn intermediate_format(&self) -> wgpu::TextureFormat {
        match self.gpu.capabilities().intermediate_format {
            IntermediateFormat::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
            _ => wgpu::TextureFormat::Rgba8Unorm,
        }
    }

    /// Returns allocation and reuse counters for intermediate render targets.
    #[must_use]
    pub fn texture_pool_stats(&self) -> crate::TexturePoolStats {
        self.textures.stats()
    }

    /// Acquires a pooled RGBA8 source-upload texture.
    ///
    /// Submissions using it must be issued before the handle is dropped so later uploads stay
    /// queue-ordered.
    ///
    /// # Errors
    /// The dimensions exceed device limits.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn acquire_rgba8_upload_texture(
        &self,
        size: RenderSize,
    ) -> Result<crate::UploadTexture, RenderError> {
        self.validate_size(size)?;
        Ok(self.upload_textures.acquire(
            self.gpu.device(),
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            "alpha2 RGBA upload texture",
        ))
    }

    /// Destroys all currently idle intermediate textures.
    pub fn clear_texture_pool(&self) {
        self.textures.clear();
    }

    /// Destroys GPU memory held only for reuse (idle pools and kept graph results) and returns the
    /// bytes freed.
    ///
    /// Resources are destroyed rather than dropped so browser `WebGPU` frees them immediately.
    /// Nothing still in use is released, and submitted work completes first, so this is safe
    /// between calls.
    pub fn release_idle_memory(&self) -> u64 {
        let before = self.retirement.retired_bytes();
        self.clear_result_cache();
        self.textures.clear();
        self.upload_textures.clear();
        self.readback_buffers.clear();
        self.uniform_buffers.clear();
        self.canaries.clear();
        self.retirement.bind_groups.clear();
        self.vector_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cache
            .clear();
        self.retirement.retired_bytes().saturating_sub(before)
    }

    /// Sets the byte budget for idle intermediate textures beyond what recent frames had in use,
    /// evicting down to it now.
    ///
    /// The budget is capped at a quarter of [`Self::gpu_memory_budget`]; a reduction is reported
    /// as [`crate::CapabilityDiagnostic::TextureBudgetReduced`].
    pub fn set_texture_budget_bytes(&self, budget_bytes: u64) {
        self.requested_texture_budget
            .store(budget_bytes, std::sync::atomic::Ordering::Relaxed);
        self.textures
            .set_budget(budget_bytes.min(self.pool_budget_cap()));
    }

    /// Records the adapter's memory budget (`None` if unreported) and caps idle pools at a quarter
    /// of it. A frame whose own textures need more than the budget fails before it draws, with
    /// [`RenderError::FrameExceedsGpuMemory`]. Returns whether a pool budget was lowered.
    pub fn set_gpu_memory_budget(&self, budget_bytes: Option<u64>) -> bool {
        self.gpu_memory_budget.store(
            budget_bytes.unwrap_or(0),
            std::sync::atomic::Ordering::Relaxed,
        );
        let cap = self.pool_budget_cap();
        let textures = self.textures.stats().budget_bytes;
        let uploads = self.upload_textures.stats().budget_bytes;
        if textures > cap {
            self.textures.set_budget(cap);
        }
        if uploads > cap {
            self.upload_textures.set_budget(cap);
        }
        textures > cap || uploads > cap
    }

    /// The adapter's device memory budget, when reported.
    #[must_use]
    pub fn gpu_memory_budget(&self) -> Option<u64> {
        match self
            .gpu_memory_budget
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            0 => None,
            bytes => Some(bytes),
        }
    }

    /// A quarter of the device memory budget, or unlimited when unknown.
    fn pool_budget_cap(&self) -> u64 {
        self.gpu_memory_budget().map_or(u64::MAX, |bytes| bytes / 4)
    }

    /// Applies the filter sample budget.
    ///
    /// The budget is capped at [`Self::filter_sample_limit`]; a reduction is reported as
    /// [`crate::CapabilityDiagnostic::FilterSamplesReduced`]. Kept results are dropped only when
    /// the applied budget changes.
    pub fn set_quality_controls(&self, max_filter_samples: u32) {
        let requested = max_filter_samples.max(1);
        let next = RenderQualityControls {
            max_filter_samples: requested.min(self.filter_sample_limit()),
        };
        let mut quality = self
            .quality
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        quality.requested_filter_samples = requested;
        if quality.applied != next {
            quality.applied = next;
            self.clear_result_cache_for(crate::CacheInvalidation::Quality);
        }
    }

    /// [`RenderQualityControls::MAX_FILTER_SAMPLES`], or 16 on a Tier-B device.
    #[must_use]
    pub fn filter_sample_limit(&self) -> u32 {
        crate::filter_sample_limit(self.gpu.capabilities().tier)
    }

    /// Lets kept graph results use up to `budget_bytes` (see
    /// [`crate::RenderGraph::set_cache_intent`]); zero, the default, disables the cache. The
    /// texture pool budget does not count these results.
    pub fn set_result_cache_budget(&self, budget_bytes: u64) {
        self.lock_result_cache().set_budget(budget_bytes);
    }

    /// Drops every kept graph result.
    pub fn clear_result_cache(&self) {
        self.clear_result_cache_for(crate::CacheInvalidation::Explicit);
    }

    /// The result cache's counters.
    #[must_use]
    pub fn result_cache_stats(&self) -> crate::ResultCacheStats {
        self.lock_result_cache().stats()
    }

    /// Changes whenever a graph with an unchanged [`Self::graph_cache_key`] may render differently
    /// (any result-cache clear or reported GPU error). Equal keys under an equal epoch mean equal
    /// pixels.
    #[must_use]
    pub fn content_epoch(&self) -> u64 {
        self.lock_result_cache()
            .clears()
            .wrapping_add(self.gpu_errors.count())
    }

    pub(crate) fn clear_result_cache_for(&self, reason: crate::CacheInvalidation) {
        self.lock_result_cache().clear(reason);
    }

    pub(crate) fn lock_result_cache(
        &self,
    ) -> std::sync::MutexGuard<'_, crate::result_cache::ResultCache> {
        self.result_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns the active render quality controls.
    #[must_use]
    pub fn quality_controls(&self) -> RenderQualityControls {
        self.quality_state().applied
    }

    fn quality_state(&self) -> QualityState {
        *self
            .quality
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn degradations(&self) -> Vec<crate::CapabilityDiagnostic> {
        let mut degradations = Vec::new();
        let requested = self
            .requested_texture_budget
            .load(std::sync::atomic::Ordering::Relaxed);
        let applied = self.textures.stats().budget_bytes;
        if requested > applied {
            degradations
                .push(crate::CapabilityDiagnostic::TextureBudgetReduced { requested, applied });
        }
        let quality = self.quality_state();
        let (requested, applied) = (
            quality.requested_filter_samples,
            quality.applied.max_filter_samples,
        );
        if requested > applied {
            degradations
                .push(crate::CapabilityDiagnostic::FilterSamplesReduced { requested, applied });
        }
        degradations
    }

    /// Returns a stable snapshot for telemetry or benchmark output.
    #[must_use]
    pub fn diagnostics(&self) -> crate::RenderDiagnostics {
        crate::diagnostics::snapshot(
            &self.diagnostics,
            self.gpu.capabilities(),
            &crate::diagnostics::ResourceDiagnostics {
                textures: self.texture_pool_stats(),
                upload_textures: self.upload_textures.stats(),
                readback_buffers: self.readback_buffers.stats(),
                uniform_buffers: self.uniform_buffers.stats(),
                pipelines: self.pipeline_cache_stats(),
                bind_groups: self.retirement.bind_groups.stats(),
                result_cache: self.result_cache_stats(),
            },
            self.quality_controls().max_filter_samples,
            self.degradations(),
        )
    }

    /// Pipeline creations since the last call, oldest first (at most 256), with start and end
    /// times.
    pub fn take_pipeline_creations(&self) -> Vec<crate::PipelineCreation> {
        crate::diagnostics::take_pipeline_creations(&self.diagnostics)
    }

    /// Records a host presentation outcome without imposing a product clock.
    pub fn record_frame_outcome(&self, presented: bool, repeated: bool) {
        crate::diagnostics::record_frame(&self.diagnostics, presented, repeated);
    }

    /// Adds time spent waiting for a host decoder or refill operation.
    pub fn record_decoder_wait(&self, duration: Duration) {
        crate::diagnostics::record_decoder_wait(&self.diagnostics, duration);
    }

    /// Returns the number of cached runtime and built-in pipelines.
    #[must_use]
    pub fn pipeline_cache_stats(&self) -> crate::PipelineCacheStats {
        crate::PipelineCacheStats {
            runtime_effects: self.effects().len(),
            builtins: self.pipelines.builtin_count(),
        }
    }

    /// Selects the single color space used by all layer blending.
    #[must_use]
    pub const fn with_blend_space(mut self, blend_space: BlendSpace) -> Self {
        self.blend_space = blend_space;
        self
    }

    /// Returns the configured layer-compositing color space.
    #[must_use]
    pub const fn blend_space(&self) -> BlendSpace {
        self.blend_space
    }

    /// Clears an offscreen RGBA texture and submits it to the GPU queue.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] for an invalid size or color.
    pub fn render_solid(
        &self,
        size: RenderSize,
        color: Color,
    ) -> Result<RenderedTexture, RenderError> {
        self.validate_size(size)?;
        if !color.is_valid() {
            return Err(RenderError::InvalidColor);
        }
        let format = self.intermediate_format();
        let mut encoder = self.command_encoder("alpha2 solid encoder");
        let texture = self.textures.acquire(
            self.gpu.device(),
            size,
            format,
            "alpha2 solid render target",
        );
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("alpha2 solid clear pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: texture.view(),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: color.red,
                            g: color.green,
                            b: color.blue,
                            a: color.alpha,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        self.submit([encoder.finish()])?;
        Ok(RenderedTexture::pooled(size, format, texture))
    }
}
