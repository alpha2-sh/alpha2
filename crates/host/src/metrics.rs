use std::time::Duration;

use crate::decode::HardwareFallbackCounts;
use crate::frames::estimated_staging_bytes;
use crate::{MAX_ENCODE_CHANNEL_DEPTH, MAX_IN_FLIGHT_VIDEO_FRAMES, MIN_ENCODE_CHANNEL_DEPTH};
use alpha2_render::RenderSize;
use serde_json::{Value, json};

/// `videoPipeline` in every result and metrics file.
///
/// Several counters (encode queue, channel depth, readback stages and so on) read zero on a path
/// where the structure they measure does not exist; naming the path lets a reader tell "zero
/// because idle" from "zero because absent".
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum VideoPipeline {
    /// Rendered into a staging buffer, mapped, packed, and encoded from CPU memory.
    #[default]
    Readback,
    /// Rendered straight into encoder-input images. Nothing crosses the CPU.
    #[cfg(feature = "hwencode")]
    GpuResident,
    /// The source's compressed packets copied; nothing rendered or encoded.
    PacketCopy,
}

impl VideoPipeline {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Readback => "readback",
            #[cfg(feature = "hwencode")]
            Self::GpuResident => "gpu-resident",
            Self::PacketCopy => "packet-copy",
        }
    }
}

#[derive(Default)]
pub struct ExportMetrics {
    pub video_pipeline: VideoPipeline,
    pub pipeline_enabled: bool,
    pub decode_lookahead: usize,
    pub decode: Duration,
    pub decode_wait: Duration,
    /// The export thread's render-cache lookups, hit or miss.
    pub render_cache_lookup: Duration,
    pub evaluate: Duration,
    pub audio_decode: Duration,
    pub audio_mix: Duration,
    /// How long the export waited for the thread that mixes its sound.
    pub audio_wait: Duration,
    pub audio_encode: Duration,
    pub source_prepare: Duration,
    pub source_upload_timings: crate::frames::SourceUploadTimings,
    pub decode_stages: alpha2_native::DecodeStageTimings,
    pub decode_budget_wait: Duration,
    pub decode_handoff_wait: Duration,
    pub encode_worker_idle: Duration,
    pub trace: Option<crate::trace::ExportTrace>,
    /// `pipelineCompileMs`: the first frame that draws a built-in compiles its shaders.
    pub pipeline_compile: Duration,
    pub frame_submit: Duration,
    pub frame_submit_stages: alpha2_engine::ExportStepTimings,
    pub readback_map_latency: Duration,
    pub readback_wait: Duration,
    pub readback_pack: Duration,
    /// `encodeQueueWaitMs`: waiting on a full channel, or on a rendezvous channel until the worker
    /// took the command.
    pub encode_queue: Duration,
    pub video_encode: Duration,
    /// Split out of `video_encode`.
    pub encode_stages: alpha2_native::EncodeStageTimings,
    pub publish: Option<alpha2_native::PublishReport>,
    /// Indexed by the depth left behind when the worker took a command.
    pub encode_channel_depth_samples: Vec<u64>,
    pub mux_finish: Duration,
    pub peak_readback_bytes: u64,
    pub peak_audio_window_bytes: u64,
    /// Peak between frames, against `memoryPolicy.providerSourceBytes`.
    pub peak_provider_source_bytes: u64,
    /// Provider sources the budget closed that a later frame opened again.
    pub provider_source_reopens: u64,
    pub peak_encode_queue_bytes: u64,
    pub max_pending_media: usize,
    pub max_in_flight_readbacks: usize,
    pub max_encode_queue: usize,
    /// `encodeBackpressureCount`: on a queued channel the channel was full; on a rendezvous
    /// channel the worker was not waiting when the frame was ready.
    pub encode_backpressure: u64,
    pub pending_depth_total: u64,
    pub pending_depth_samples: u64,
    pub peak_decode_queue_bytes: u64,
    /// Decoded frame sets larger than the decode queue budget, each held alone.
    pub decode_queue_oversized_sets: u64,
    pub max_decode_queue: usize,
    pub decode_backpressure: u64,
    pub ready_readback_dispatches: u64,
    pub decode_concurrency: usize,
    pub decode_read_peak: Option<usize>,
    pub decoder_sessions: Option<crate::config::DecoderSessionCount>,
    /// Sessions opened again for a cursor that had one before.
    pub decoder_session_reopens: u64,
    pub decoder_handovers: u64,
    pub decoder_threads: i64,
    pub hardware_decoder_threads: i64,
    pub codec_thread_budget: usize,
    pub codec_threads_allocated: usize,
    pub encoder_threads: i64,
    /// Luma samples in the largest video source, which sizes software decoders.
    pub source_frame_pixels: u64,
    pub source_probe: Duration,
    pub reverse_cache_hits: u64,
    pub reverse_windows_built: u64,
    pub peak_reverse_cache_bytes: u64,
    pub direct_yuv_frames: u64,
    pub rgba_fallback_frames: u64,
    pub physical_source_reuses: u64,
    pub hardware_import_frames: u64,
    pub hardware_copy_frames: u64,
    pub software_decoded_frames: u64,
    pub hardware_decoded_frames: u64,
    pub hardware_fallbacks: HardwareFallbackCounts,
    pub source_upload_bytes: u64,
    pub source_gpu_copy_bytes: u64,
    /// Raw video the readback path maps for the CPU; zero on the GPU-resident path.
    pub output_readback_bytes: u64,
    /// From a readback or from the baked frame cache.
    pub output_cpu_pack_bytes: u64,
    /// One copy per plane.
    pub encoder_input_copy_operations: u64,
    pub encoder_input_copy_bytes: u64,
    pub peak_native_surface_bytes: u64,
    pub peak_native_surfaces: u32,
    pub peak_resident_stills: usize,
    pub surface_budget_stalls: u64,
    /// Nonzero is normal: the last submission's leases are released here, not by a submission.
    pub retired_leases_at_exit: usize,
    /// On the readback path, CPU frames; on the GPU-resident path, the distinct surfaces the
    /// hardware pool allocated, including what the handoff and codec held beyond the host's
    /// leases.
    pub encoder_frames_allocated: u64,
    pub encoder_surface_acquires: u64,
    /// Capped by the lease bound; not what the pool allocated (`encoder_frames_allocated`).
    pub encoder_surface_lease_peak: u64,
    /// GPU-resident path: waits for an encoder surface after a frame's sources were installed
    /// (`encoderSurfaceWaitMs`), and for the plane pair the handoff last read
    /// (`encoderPlaneWaitMs`).
    pub encoder_surface_wait: Duration,
    pub encoder_plane_wait: Duration,
    /// Surfaces the renderer could not import (`sourceDownloadBytes`, `sourceDownloadMs`).
    pub source_download_bytes: u64,
    pub source_download: Duration,
    pub phases: PhaseTimings,
}

impl ExportMetrics {
    pub fn record_decoded(&mut self, decoded: &crate::decode::DecodedFrameSet) {
        self.decode = self.decode.saturating_add(decoded.decode_time);
        self.decode_stages = self.decode_stages.merged(decoded.stage_timings);
        self.decoder_session_reopens = self
            .decoder_session_reopens
            .saturating_add(decoded.decoder_session_reopens);
        self.decoder_handovers = self
            .decoder_handovers
            .saturating_add(decoded.decoder_handovers);
        self.software_decoded_frames = self
            .software_decoded_frames
            .saturating_add(decoded.software_decoded_frames);
        self.hardware_decoded_frames = self
            .hardware_decoded_frames
            .saturating_add(decoded.hardware_decoded_frames);
        self.hardware_fallbacks.merge(&decoded.hardware_fallbacks);
        self.reverse_cache_hits = self
            .reverse_cache_hits
            .saturating_add(decoded.reverse_cache_hits);
        self.reverse_windows_built = self
            .reverse_windows_built
            .saturating_add(decoded.reverse_windows_built);
        self.peak_reverse_cache_bytes = self
            .peak_reverse_cache_bytes
            .max(decoded.reverse_cache_bytes);
    }

    /// Both paths install through this, so neither reports a counter the other leaves at zero.
    /// Durations are timed by each path.
    pub fn record_install(&mut self, upload: &crate::frames::FrameInstallMetrics) {
        self.peak_resident_stills = self.peak_resident_stills.max(upload.resident_stills);
        self.direct_yuv_frames = self
            .direct_yuv_frames
            .saturating_add(upload.direct_yuv_frames);
        self.rgba_fallback_frames = self
            .rgba_fallback_frames
            .saturating_add(upload.rgba_fallback_frames);
        self.physical_source_reuses = self
            .physical_source_reuses
            .saturating_add(upload.physical_reuses);
        self.hardware_import_frames = self
            .hardware_import_frames
            .saturating_add(upload.hardware_import_frames);
        self.hardware_fallbacks.record_many(
            alpha2_native::HardwareDecodeFallback::ImportFailed,
            upload.import_fallbacks,
        );
        self.source_download_bytes = self
            .source_download_bytes
            .saturating_add(upload.source_download_bytes);
        self.source_download = self.source_download.saturating_add(upload.source_download);
        self.hardware_copy_frames = self
            .hardware_copy_frames
            .saturating_add(upload.hardware_copy_frames);
        self.source_upload_bytes = self
            .source_upload_bytes
            .saturating_add(upload.source_upload_bytes);
        self.source_gpu_copy_bytes = self
            .source_gpu_copy_bytes
            .saturating_add(upload.source_gpu_copy_bytes);
        self.surface_budget_stalls = self
            .surface_budget_stalls
            .saturating_add(upload.surface_budget_stalls);
        self.source_upload_timings = self.source_upload_timings.merged(upload.timings);
        self.record_native_surfaces(upload.native_surface_bytes, upload.native_surfaces);
    }

    pub fn record_native_surfaces(&mut self, bytes: u64, surfaces: u32) {
        self.peak_native_surface_bytes = self.peak_native_surface_bytes.max(bytes);
        self.peak_native_surfaces = self.peak_native_surfaces.max(surfaces);
    }

    pub fn record_pipelines(&mut self, frame: u64, creations: &[alpha2_render::PipelineCreation]) {
        for creation in creations {
            self.pipeline_compile = self
                .pipeline_compile
                .saturating_add(creation.finished.duration_since(creation.started));
        }
        if let Some(trace) = self.trace.as_mut() {
            trace.push_pipelines(frame, creations);
        }
    }

    pub fn record_decode_pool(&mut self, worker: &crate::decode::DecodeWorker) {
        self.peak_decode_queue_bytes = self.peak_decode_queue_bytes.max(worker.peak_bytes());
        self.decode_queue_oversized_sets = worker.oversized_sets();
        self.decode_budget_wait = worker.waits.budget();
        self.decode_handoff_wait = worker.waits.handoff();
    }
}

/// Where an export's time went outside its steady frame loop. Times are from the export's start.
#[derive(Clone, Copy, Debug, Default)]
pub struct PhaseTimings {
    /// To the first turn of the frame loop.
    pub setup: Duration,
    /// `None` where no video encoder is chosen or opened (a copy).
    pub encoder_probe: Option<Duration>,
    pub encoder_open: Option<Duration>,
    pub loudness: Duration,
    /// Frame 0 handed to the encoder, or a copy's first packet written.
    pub first_frame: Option<Duration>,
    /// The last frame handed to the encoder, or a copy's last packet written.
    pub last_handoff: Option<Duration>,
    pub steady: SteadyRate,
}

impl PhaseTimings {
    pub fn record_handoff(&mut self, index: u64, at: Duration) {
        if index == 0 {
            self.first_frame = Some(at);
        }
        self.last_handoff = Some(at);
    }

    /// `elapsed` is the export's `renderMs`; `finishMs` is the part after the last hand-off.
    pub fn add_json(&self, value: &mut Value, elapsed: Duration, frames: u64) {
        let optional = |duration: Option<Duration>| duration.map_or(Value::Null, milliseconds);
        value["setupMs"] = milliseconds(self.setup);
        value["encoderProbeMs"] = optional(self.encoder_probe);
        value["encoderOpenMs"] = optional(self.encoder_open);
        value["loudnessMs"] = milliseconds(self.loudness);
        value["firstFrameMs"] = optional(self.first_frame);
        value["finishMs"] = optional(
            self.last_handoff
                .map(|handoff| elapsed.saturating_sub(handoff)),
        );
        value["steadyFps"] = json!(self.steady.fps(frames));
    }
}

/// The encode rate between the completions of the 10th and the 95th percentile frames, which
/// leaves out start-up and the drain at the end. Two timestamps, whatever the length.
#[derive(Clone, Copy, Debug, Default)]
pub struct SteadyRate {
    low: Option<Duration>,
    high: Option<Duration>,
}

impl SteadyRate {
    /// The two frame indices of an export of `frames` frames; `None` below three frames.
    #[must_use]
    pub const fn window(frames: u64) -> Option<(u64, u64)> {
        if frames < 3 {
            return None;
        }
        let low = frames / 10;
        let high = (frames.saturating_mul(95) / 100).saturating_sub(1);
        if high > low { Some((low, high)) } else { None }
    }

    pub fn record(&mut self, index: u64, frames: u64, finished: Duration) {
        if let Some((low, high)) = Self::window(frames) {
            if index == low {
                self.low = Some(finished);
            }
            if index == high {
                self.high = Some(finished);
            }
        }
    }

    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn fps(&self, frames: u64) -> Option<f64> {
        let (low, high) = Self::window(frames)?;
        let span = self.high?.checked_sub(self.low?)?.as_secs_f64();
        (span > 0.0).then(|| (high - low) as f64 / span)
    }
}

#[derive(Debug)]
pub struct ExportPipelineLimits {
    pub byte_budget: u64,
    pub readback_depth: usize,
    pub encode_channel_depth: usize,
    pub staging_bytes_per_frame: u64,
    pub packed_bytes_per_frame: u64,
    /// `None` on the readback path.
    #[cfg(feature = "hwencode")]
    pub gpu: Option<GpuEncodeBudget>,
}

/// Divides the in-flight byte budget between readbacks and the encode channel.
///
/// `requested_encode_depth` pins the depth; `None` derives it. Readbacks are capped at
/// `requested_depth` and [`MAX_IN_FLIGHT_VIDEO_FRAMES`], and the encode channel takes what is left
/// within [`MIN_ENCODE_CHANNEL_DEPTH`]..=[`MAX_ENCODE_CHANNEL_DEPTH`]. Where both do not fit, a
/// derived channel gives up slots, down to a rendezvous, before a readback is given up; a pinned
/// one keeps its slots first. So a small budget degrades instead of failing.
///
/// # Errors
/// When the budget cannot hold one readback and two packed frames (a rendezvous channel's), which
/// is a configuration error rather than backpressure.
pub fn export_pipeline_limits(
    size: RenderSize,
    layout: alpha2_media::PixelLayout,
    budget: crate::memory::InFlightBudget,
    requested_depth: usize,
    requested_encode_depth: Option<usize>,
) -> Result<ExportPipelineLimits, crate::error::HostPipelineError> {
    let staging_bytes_per_frame = estimated_staging_bytes(size, layout);
    let packed_bytes_per_frame = layout.frame_bytes(size.width, size.height);
    let least = staging_bytes_per_frame.saturating_add(
        packed_bytes_per_frame
            .saturating_mul(u64::try_from(readback_encode_frame_bound(0)).unwrap_or(u64::MAX)),
    );
    // A retry's scale never takes the budget below what a rendezvous channel needs, and a default
    // budget never refuses what this export needs at least.
    let byte_budget = budget.at_least_unless_asked(least).holding(least);
    let start = requested_encode_depth.map_or_else(
        || {
            derived_encode_channel_depth(
                byte_budget,
                staging_bytes_per_frame,
                packed_bytes_per_frame,
                requested_depth,
            )
        },
        |depth| depth.min(MAX_ENCODE_CHANNEL_DEPTH),
    );
    let fits = |readback_depth: usize, encode_channel_depth: usize| {
        let encode_slots =
            u64::try_from(readback_encode_frame_bound(encode_channel_depth)).unwrap_or(u64::MAX);
        let readbacks = u64::try_from(readback_depth).unwrap_or(u64::MAX);
        packed_bytes_per_frame
            .saturating_mul(encode_slots)
            .saturating_add(staging_bytes_per_frame.saturating_mul(readbacks))
            <= byte_budget
    };
    let wanted = requested_depth.min(MAX_IN_FLIGHT_VIDEO_FRAMES);
    let channel_first = || {
        (0..=start).rev().find_map(|encode_channel_depth| {
            (1..=wanted)
                .rev()
                .find(|&readback_depth| fits(readback_depth, encode_channel_depth))
                .map(|readback_depth| (readback_depth, encode_channel_depth))
        })
    };
    let readbacks_first = || {
        (1..=wanted).rev().find_map(|readback_depth| {
            (0..=start)
                .rev()
                .find(|&encode_channel_depth| fits(readback_depth, encode_channel_depth))
                .map(|encode_channel_depth| (readback_depth, encode_channel_depth))
        })
    };
    let plan = if requested_encode_depth.is_some() {
        channel_first()
    } else {
        readbacks_first()
    };
    if let Some((readback_depth, encode_channel_depth)) = plan {
        return Ok(ExportPipelineLimits {
            byte_budget,
            readback_depth,
            encode_channel_depth,
            staging_bytes_per_frame,
            packed_bytes_per_frame,
            #[cfg(feature = "hwencode")]
            gpu: None,
        });
    }
    Err(crate::memory::resource_limit(format!(
        "{} cannot hold one readback and two packed {}x{} {} frames",
        budget.describe(),
        size.width,
        size.height,
        layout.ffmpeg_name()
    )))
}

/// Counts the renderer's plane ring, the surfaces the host holds, and those the handoff still
/// holds after the host lets go. The codec's own reference pictures are the driver's and are not
/// counted.
#[cfg(feature = "hwencode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GpuEncodeBudget {
    /// One encoder surface at the coded size.
    pub surface_bytes: u64,
    pub ring_bytes: u64,
    /// The channel, plus one surface being handed a frame and one being encoded.
    pub lease_bound: usize,
    /// Surfaces the handoff and the encoder may still hold on top of those.
    pub retained_surfaces: usize,
}

#[cfg(feature = "hwencode")]
impl GpuEncodeBudget {
    #[must_use]
    pub const fn surface_ceiling(&self) -> usize {
        self.lease_bound + self.retained_surfaces
    }

    #[must_use]
    pub fn reserved_bytes(&self) -> u64 {
        self.ring_bytes.saturating_add(
            self.surface_bytes
                .saturating_mul(u64::try_from(self.surface_ceiling()).unwrap_or(u64::MAX)),
        )
    }
}

#[cfg(feature = "hwencode")]
#[must_use]
pub fn gpu_encode_least_bytes(
    capability: &alpha2_native::HardwareEncodeCapability,
    size: RenderSize,
) -> u64 {
    gpu_ring_bytes(capability, size).saturating_add(
        gpu_surface_bytes(capability, size)
            .saturating_mul(u64::try_from(least_gpu_surfaces(capability)).unwrap_or(u64::MAX)),
    )
}

#[cfg(feature = "hwencode")]
fn gpu_ring_bytes(capability: &alpha2_native::HardwareEncodeCapability, size: RenderSize) -> u64 {
    capability
        .input_layout
        .frame_bytes(size.width, size.height)
        .saturating_mul(u64::try_from(capability.plane_ring_slots).unwrap_or(u64::MAX))
}

#[cfg(feature = "hwencode")]
fn gpu_surface_bytes(
    capability: &alpha2_native::HardwareEncodeCapability,
    size: RenderSize,
) -> u64 {
    let (width, height) = capability.coded(size.width, size.height);
    capability.input_layout.frame_bytes(width, height)
}

#[cfg(feature = "hwencode")]
fn least_gpu_surfaces(capability: &alpha2_native::HardwareEncodeCapability) -> usize {
    capability
        .retained_surfaces()
        .saturating_add(gpu_encode_frame_bound(0))
}

/// Encoder surfaces the GPU-resident path may hold, from the readback path's byte budget.
///
/// The budget pays for the plane ring, then for surfaces. Two surfaces are never in the channel
/// (being handed a frame, being encoded), so the depth is capped by what is left after those and
/// the handoff's retention. Unpinned, the channel is a rendezvous; the cap clamps a pinned depth.
///
/// # Errors
/// A budget that cannot hold the ring and the minimum refuses before anything opens, so the export
/// falls back (or fails when the GPU path is required) instead of exceeding its budget.
#[cfg(feature = "hwencode")]
pub fn gpu_encode_pipeline_limits(
    capability: &alpha2_native::HardwareEncodeCapability,
    size: RenderSize,
    budget: crate::memory::InFlightBudget,
    requested_encode_depth: Option<usize>,
) -> Result<ExportPipelineLimits, String> {
    let surface_bytes = gpu_surface_bytes(capability, size);
    let ring_bytes = gpu_ring_bytes(capability, size);
    let retained_surfaces = capability.retained_surfaces();
    let minimum = least_gpu_surfaces(capability);
    // A retry's scale never takes the budget below the plane ring and the least surfaces.
    let byte_budget = budget.holding(gpu_encode_least_bytes(capability, size));
    let affordable = usize::try_from(byte_budget.saturating_sub(ring_bytes) / surface_bytes.max(1))
        .unwrap_or(usize::MAX);
    if affordable < minimum {
        return Err(format!(
            "{} cannot hold the GPU path's plane ring ({} slots, {ring_bytes} B) and its \
             minimum of {minimum} encoder surfaces ({surface_bytes} B each); raise \
             memory.inFlightBytes or ALPHA2_EXPORT_IN_FLIGHT_BYTES",
            budget.describe(),
            capability.plane_ring_slots
        ));
    }
    let ceiling = (affordable - minimum).min(MAX_ENCODE_CHANNEL_DEPTH);
    let encode_channel_depth = requested_encode_depth
        .map_or(crate::DEFAULT_GPU_ENCODE_CHANNEL_DEPTH, |depth| {
            depth.min(ceiling)
        });
    Ok(ExportPipelineLimits {
        byte_budget,
        readback_depth: 0,
        encode_channel_depth,
        staging_bytes_per_frame: 0,
        packed_bytes_per_frame: capability.input_layout.frame_bytes(size.width, size.height),
        gpu: Some(GpuEncodeBudget {
            surface_bytes,
            ring_bytes,
            lease_bound: gpu_encode_frame_bound(encode_channel_depth),
            retained_surfaces,
        }),
    })
}

/// One being handed a frame, one being encoded, and the rest queued between them.
#[cfg(feature = "hwencode")]
#[must_use]
pub const fn gpu_encode_frame_bound(encode_channel_depth: usize) -> usize {
    encode_channel_depth.saturating_add(2)
}

/// As [`gpu_encode_frame_bound`]: the coordinator takes a frame from the pool before its send
/// blocks and the worker returns one only after encoding, so both count.
#[must_use]
pub const fn readback_encode_frame_bound(encode_channel_depth: usize) -> usize {
    encode_channel_depth.saturating_add(2)
}

/// Packed frames the budget still holds after the readbacks, minus the two
/// [`readback_encode_frame_bound`] counts.
///
/// Counted in bytes, not slots: a 4K and a 720p frame differ 18x in size. At 4K with the 256 MiB
/// default the count cap binds first.
fn derived_encode_channel_depth(
    byte_budget: u64,
    staging_bytes_per_frame: u64,
    packed_bytes_per_frame: u64,
    requested_depth: usize,
) -> usize {
    let readback_depth = requested_depth.min(MAX_IN_FLIGHT_VIDEO_FRAMES);
    let readback_reserve =
        staging_bytes_per_frame.saturating_mul(u64::try_from(readback_depth).unwrap_or(u64::MAX));
    let slots = byte_budget.saturating_sub(readback_reserve) / packed_bytes_per_frame.max(1);
    usize::try_from(slots.saturating_sub(2))
        .unwrap_or(MAX_ENCODE_CHANNEL_DEPTH)
        .clamp(MIN_ENCODE_CHANNEL_DEPTH, MAX_ENCODE_CHANNEL_DEPTH)
}

fn add_decode_path_metrics(value: &mut Value, metrics: &ExportMetrics) {
    value["softwareDecodedFrames"] = json!(metrics.software_decoded_frames);
    value["hardwareDecodedFrames"] = json!(metrics.hardware_decoded_frames);
    value["hardwareFallbackReasons"] = Value::Object(
        metrics
            .hardware_fallbacks
            .entries()
            .map(|(reason, count)| (reason.to_owned(), json!(count)))
            .collect(),
    );
    value["hardwareFallbackMessages"] = Value::Object(
        metrics
            .hardware_fallbacks
            .messages()
            .map(|(reason, message)| (reason.to_owned(), json!(message)))
            .collect(),
    );
    value["hardwareImportFrames"] = json!(metrics.hardware_import_frames);
    value["hardwareCopyFrames"] = json!(metrics.hardware_copy_frames);
    value["hardwareDirectFrames"] = json!(
        metrics
            .hardware_import_frames
            .saturating_sub(metrics.hardware_copy_frames)
    );
    value["sourceUploads"] = json!(
        metrics
            .direct_yuv_frames
            .saturating_add(metrics.rgba_fallback_frames)
            .saturating_sub(metrics.hardware_import_frames)
    );
    value["sourceUploadBytes"] = json!(metrics.source_upload_bytes);
    // Software planes are written once and uploaded: one set of bytes at two stages. A hardware
    // surface the renderer could not import is downloaded first, and counted.
    value["sourceCpuPlaneCopyBytes"] = json!(metrics.source_upload_bytes);
    value["sourceDownloadBytes"] = json!(metrics.source_download_bytes);
    value["sourceDownloadMs"] = milliseconds(metrics.source_download);
    value["sourceGpuCopyBytes"] = json!(metrics.source_gpu_copy_bytes);
    value["outputReadbackBytes"] = json!(metrics.output_readback_bytes);
    value["outputCpuPackBytes"] = json!(metrics.output_cpu_pack_bytes);
    value["encoderInputCopyOperations"] = json!(metrics.encoder_input_copy_operations);
    value["encoderInputCopyBytes"] = json!(metrics.encoder_input_copy_bytes);
    value["peakNativeSurfaceBytes"] = json!(metrics.peak_native_surface_bytes);
    value["peakNativeSurfaces"] = json!(metrics.peak_native_surfaces);
    value["peakResidentStills"] = json!(metrics.peak_resident_stills);
    // A nonzero count means the surface budget, not the decoder, paced the run.
    value["surfaceBudgetStalls"] = json!(metrics.surface_budget_stalls);
    value["retiredLeasesAtExit"] = json!(metrics.retired_leases_at_exit);
    value["encoderFramesAllocated"] = json!(metrics.encoder_frames_allocated);
    value["encoderSurfaceAcquires"] = json!(metrics.encoder_surface_acquires);
    value["encoderSurfaceLeasePeak"] = json!(metrics.encoder_surface_lease_peak);
    value["encoderSurfaceWaitMs"] = milliseconds(metrics.encoder_surface_wait);
    value["encoderPlaneWaitMs"] = milliseconds(metrics.encoder_plane_wait);
}

/// Adds `gpuRenderMsPerFrame` (the graph) and `gpuPackMsPerFrame` (graph end through the pack),
/// means over `gpuTimeSampledFrames`, or `gpuTimeUnavailable` saying why there are none.
/// `gpuSubmissions` counts how frames were cut into submissions to stay under the GPU watchdog.
pub fn add_gpu_time_metrics(value: &mut Value, renderer: Option<&alpha2_render::Renderer>) {
    let times = renderer.map_or(Err("the CPU renderer runs no GPU work"), |renderer| {
        renderer.take_frame_gpu_times()
    });
    let (render, pack, sampled, unavailable) = match times {
        Ok(times) if times.sampled_frames > 0 => (
            times.render_ms_per_frame(),
            times.pack_ms_per_frame(),
            times.sampled_frames,
            None,
        ),
        Ok(times) => (None, None, 0, Some(gpu_time_unavailable(&times))),
        Err(reason) => (None, None, 0, Some(reason)),
    };
    value["gpuRenderMsPerFrame"] = json!(render);
    value["gpuPackMsPerFrame"] = json!(pack);
    value["gpuTimeSampledFrames"] = json!(sampled);
    value["gpuTimeUnavailable"] = json!(unavailable);
    value["gpuSubmissions"] = renderer.map_or(Value::Null, |renderer| {
        let stats = renderer.take_gpu_submission_stats();
        if let Some(warning) = over_budget_warning(&stats) {
            alpha2_os::diagnostic!("{warning}");
        }
        json!({
            "frames": stats.frames,
            "splitFrames": stats.split_frames,
            "maxPerFrame": stats.max_per_frame,
            "maxPredictedMs": stats.max_predicted_ms.map(|ms| (ms * 10.0).round() / 10.0),
            "overBudget": stats.over_budget,
        })
    });
}

pub fn over_budget_warning(stats: &alpha2_render::GpuSubmissionStats) -> Option<String> {
    (stats.over_budget > 0).then(|| {
        format!(
            "alpha2-host warning: {} GPU submissions were predicted over the {:.1} ms submission \
             budget, the longest at {:.1} ms; a pass could not be cut finer or a frame needed more \
             submissions than one frame may take",
            stats.over_budget,
            stats.budget_ms.unwrap_or_default(),
            stats.max_predicted_ms.unwrap_or_default()
        )
    })
}

pub fn gpu_time_unavailable(times: &alpha2_render::FrameGpuTimes) -> &'static str {
    if times.flat_frames > 0 {
        "the device's timestamps did not advance across the frame's passes"
    } else if times.unread_frames > 0 {
        "no sampled frame's timestamps were read back before the export ended"
    } else if times.timed_frames > 0 {
        "the export drew too few frames on the GPU for one to be sampled"
    } else {
        "the export drew no frame on the GPU"
    }
}

fn milliseconds(duration: Duration) -> Value {
    json!(duration.as_secs_f64() * 1_000.0)
}

/// Splits the stage totals a single number cannot attribute, reporting each total beside its
/// parts.
///
/// The frame-submit and source-upload parts sum to their totals (one thread's consecutive spans).
/// The decode parts do not: they accumulate in concurrent shard threads while `decodeMs` measures
/// the pool thread's service time.
pub fn add_stage_split_metrics(value: &mut Value, metrics: &ExportMetrics) {
    let decode = &metrics.decode_stages;
    value["decodeDemuxMs"] = milliseconds(decode.demux);
    value["decodeSendPacketMs"] = milliseconds(decode.send_packet);
    value["decodeReceiveFrameMs"] = milliseconds(decode.receive_frame);
    value["decodeConvertMs"] = milliseconds(decode.convert);
    value["decodeSeekMs"] = milliseconds(decode.seek);
    value["decodeSeeks"] = json!(decode.seeks);
    value["decodeConversions"] = json!(decode.conversions);
    // Both are zero while the host keeps up with the decoder.
    value["decodeBudgetWaitMs"] = milliseconds(metrics.decode_budget_wait);
    value["decodeHandoffWaitMs"] = milliseconds(metrics.decode_handoff_wait);

    let upload = &metrics.source_upload_timings;
    value["sourceCpuPlaneUploadMs"] = milliseconds(upload.cpu_plane_upload);
    value["sourceGpuImportMs"] = milliseconds(upload.gpu_import);
    value["surfaceBudgetWaitMs"] = milliseconds(upload.surface_budget_wait);

    let submit = &metrics.frame_submit_stages.submit;
    value["frameEvaluateMs"] = milliseconds(metrics.frame_submit_stages.evaluate);
    value["framePrepareMs"] = milliseconds(metrics.frame_submit_stages.prepare);
    value["frameGraphBuildMs"] = milliseconds(submit.graph_build);
    value["frameCommandEncodeMs"] = milliseconds(submit.command_encode);
    value["frameSourceAcquireMs"] = milliseconds(submit.source_acquire);
    value["frameQueueLockWaitMs"] = milliseconds(submit.queue_lock_wait);
    value["frameQueueSubmitMs"] = milliseconds(submit.queue_submit);
    value["frameLeaseRetireMs"] = milliseconds(submit.lease_retire);
    value["frameCompleteMs"] = milliseconds(submit.complete);

    // Encoder occupancy is `videoEncodeMs / (videoEncodeMs + this)`; without it a saturated and a
    // starved encoder report the same work.
    value["encodeWorkerIdleMs"] = milliseconds(metrics.encode_worker_idle);

    // The parts sum to the total.
    let encode = &metrics.encode_stages;
    // Waiting for the render that packed a surface; not in `encoderSendFrameMs`.
    value["encoderInputReadyWaitMs"] = milliseconds(encode.video_input_ready_wait);
    value["encoderSendFrameMs"] = milliseconds(encode.video_send_frame);
    value["encoderReceivePacketMs"] = milliseconds(encode.video_receive_packet);
    value["muxWriteMs"] = milliseconds(encode.video_mux_write);
    value["audioEncoderSendFrameMs"] = milliseconds(encode.audio_send_frame);
    value["audioEncoderReceivePacketMs"] = milliseconds(encode.audio_receive_packet);
    value["audioMuxWriteMs"] = milliseconds(encode.audio_mux_write);
    // Mass at zero is a starved encoder; mass at the configured depth is a saturated one.
    value["encodeChannelDepthSamples"] = json!(metrics.encode_channel_depth_samples);
}

fn append_render_work_metrics(
    value: &mut Value,
    before: &alpha2_render::RenderDiagnostics,
    after: &alpha2_render::RenderDiagnostics,
) {
    value["graphNodes"] = json!(after.graph_nodes.saturating_sub(before.graph_nodes));
    value["graphPasses"] = json!(after.graph_passes.saturating_sub(before.graph_passes));
    value["sourceConversions"] = json!(
        after
            .source_conversions
            .saturating_sub(before.source_conversions)
    );
    value["yuvRepacks"] = json!(after.yuv_repacks.saturating_sub(before.yuv_repacks));
    value["renderPasses"] = json!(after.render_passes.saturating_sub(before.render_passes));
    value["sourceSubmissions"] = json!(
        after
            .source_submissions
            .saturating_sub(before.source_submissions)
    );
    value["graphSubmissions"] = json!(
        after
            .graph_submissions
            .saturating_sub(before.graph_submissions)
    );
    value["readbackSubmissions"] = json!(
        after
            .readback_submissions
            .saturating_sub(before.readback_submissions)
    );
    value["frameSubmissions"] = json!(
        after
            .frame_submissions
            .saturating_sub(before.frame_submissions)
    );
    // Only the readback's texture-to-buffer copy; source uploads and imports are reported apart.
    value["readbackCopyOperations"] =
        json!(after.copy_operations.saturating_sub(before.copy_operations));
    value["readbackCopyBytes"] = json!(after.copy_bytes.saturating_sub(before.copy_bytes));
}

/// Renderer counters are the difference between `before` and `after`, so they cover this export.
#[allow(clippy::cast_precision_loss)]
pub fn export_metrics_json(
    metrics: &ExportMetrics,
    gpu: Option<(
        &alpha2_render::RenderDiagnostics,
        &alpha2_render::RenderDiagnostics,
    )>,
    limits: &ExportPipelineLimits,
) -> Value {
    let mut value = json!({
        "videoPipeline": metrics.video_pipeline.as_str(),
        "pipelineEnabled": metrics.pipeline_enabled,
        "decodeLookahead": metrics.decode_lookahead,
        "decodeMs": metrics.decode.as_secs_f64() * 1_000.0,
        "decodeWaitMs": metrics.decode_wait.as_secs_f64() * 1_000.0,
        "renderCacheLookupMs": metrics.render_cache_lookup.as_secs_f64() * 1_000.0,
        "evaluateMs": metrics.evaluate.as_secs_f64() * 1_000.0,
        "audioDecodeMs": metrics.audio_decode.as_secs_f64() * 1_000.0,
        "audioMixMs": metrics.audio_mix.as_secs_f64() * 1_000.0,
        "audioEncodeMs": metrics.audio_encode.as_secs_f64() * 1_000.0,
        "sourceConvertUploadMs": metrics.source_prepare.as_secs_f64() * 1_000.0,
        "pipelineCompileMs": metrics.pipeline_compile.as_secs_f64() * 1_000.0,
        "frameSubmitMs": metrics.frame_submit.as_secs_f64() * 1_000.0,
        "readbackMapLatencyMs": metrics.readback_map_latency.as_secs_f64() * 1_000.0,
        "readbackWaitMs": metrics.readback_wait.as_secs_f64() * 1_000.0,
        "readbackPackMs": metrics.readback_pack.as_secs_f64() * 1_000.0,
        "encodeQueueWaitMs": metrics.encode_queue.as_secs_f64() * 1_000.0,
        "videoEncodeMs": metrics.video_encode.as_secs_f64() * 1_000.0,
        "muxFinishMs": metrics.mux_finish.as_secs_f64() * 1_000.0,
        "inFlightDepth": limits.readback_depth,
        "encodeChannelDepth": limits.encode_channel_depth,
        "inFlightByteBudget": limits.byte_budget,
        "stagingBytesPerFrame": limits.staging_bytes_per_frame,
        "packedBytesPerFrame": limits.packed_bytes_per_frame,
        "peakReadbackBytes": metrics.peak_readback_bytes,
        "peakAudioWindowBytes": metrics.peak_audio_window_bytes,
        "peakProviderSourceBytes": metrics.peak_provider_source_bytes,
        "providerSourceReopens": metrics.provider_source_reopens,
        "peakEncodeQueueBytes": metrics.peak_encode_queue_bytes,
        "maxPendingMediaEvents": metrics.max_pending_media,
        "averagePendingMediaEvents": if metrics.pending_depth_samples == 0 {
            0.0
        } else {
            metrics.pending_depth_total as f64 / metrics.pending_depth_samples as f64
        },
        "maxInFlightReadbacks": metrics.max_in_flight_readbacks,
        "maxEncodeQueueEvents": metrics.max_encode_queue,
        "encodeBackpressureCount": metrics.encode_backpressure,
        "decodeBackpressureCount": metrics.decode_backpressure,
        "maxDecodeQueueFrames": metrics.max_decode_queue,
        "peakDecodeQueueBytes": metrics.peak_decode_queue_bytes,
        "readyReadbackDispatches": metrics.ready_readback_dispatches,
        "directYuvFrames": metrics.direct_yuv_frames,
        "rgbaFallbackFrames": metrics.rgba_fallback_frames,
        "physicalSourceReuses": metrics.physical_source_reuses,
    });
    value["audioWaitMs"] = json!(metrics.audio_wait.as_secs_f64() * 1_000.0);
    value["decodeQueueOversizedSets"] = json!(metrics.decode_queue_oversized_sets);
    add_decode_path_metrics(&mut value, metrics);
    add_stage_split_metrics(&mut value, metrics);
    value["decodeConcurrency"] = json!(metrics.decode_concurrency);
    value["decodeReadPeak"] = json!(metrics.decode_read_peak);
    value["decoderSessions"] = json!(metrics.decoder_sessions.map(|count| count.sessions));
    value["decoderSessionLimit"] =
        json!(metrics.decoder_sessions.map(|count| count.limit.as_str()));
    value["decoderSessionPeak"] = json!(metrics.decoder_sessions.map(|count| count.peak));
    value["decoderSessionReopens"] = json!(metrics.decoder_session_reopens);
    value["decoderHandovers"] = json!(metrics.decoder_handovers);
    value["decoderThreads"] = json!(metrics.decoder_threads);
    value["hardwareDecoderThreads"] = json!(metrics.hardware_decoder_threads);
    value["codecThreadBudget"] = json!(metrics.codec_thread_budget);
    value["codecThreadsAllocated"] = json!(metrics.codec_threads_allocated);
    value["encoderThreads"] = json!(metrics.encoder_threads);
    value["maxSourceFramePixels"] = json!(metrics.source_frame_pixels);
    value["sourceProbeMs"] = milliseconds(metrics.source_probe);
    value["reverseDecodeCacheHits"] = json!(metrics.reverse_cache_hits);
    value["reverseDecodeWindowsBuilt"] = json!(metrics.reverse_windows_built);
    value["peakReverseCacheBytes"] = json!(metrics.peak_reverse_cache_bytes);
    // The GPU renderer's pools and passes; the CPU renderer reports its own.
    if let Some((before, after)) = gpu {
        append_render_work_metrics(&mut value, before, after);
        append_buffer_pool_metrics(&mut value, before, after);
    }
    #[cfg(feature = "hwencode")]
    let gpu = limits.gpu;
    #[cfg(not(feature = "hwencode"))]
    let gpu: Option<std::convert::Infallible> = None;
    value["gpuEncodeBudget"] = gpu.map_or(Value::Null, |budget| {
        #[cfg(feature = "hwencode")]
        return json!({
            "surfaceBytes": budget.surface_bytes,
            "planeRingBytes": budget.ring_bytes,
            "leaseBound": budget.lease_bound,
            "retainedSurfaces": budget.retained_surfaces,
            "surfaceCeiling": budget.surface_ceiling(),
            "reservedBytes": budget.reserved_bytes(),
        });
        #[cfg(not(feature = "hwencode"))]
        match budget {}
    });
    value
}

pub fn append_buffer_pool_metrics(
    value: &mut Value,
    before: &alpha2_render::RenderDiagnostics,
    after: &alpha2_render::RenderDiagnostics,
) {
    value["texturesCreated"] = json!(
        after
            .textures
            .created
            .saturating_sub(before.textures.created)
    );
    value["texturesReused"] = json!(after.textures.reused.saturating_sub(before.textures.reused));
    value["texturesEvicted"] = json!(
        after
            .textures
            .evicted
            .saturating_sub(before.textures.evicted)
    );
    value["textureHighWaterBytes"] = json!(after.textures.high_water_bytes);
    value["bindGroupsCreated"] = json!(
        after
            .bind_groups
            .created
            .saturating_sub(before.bind_groups.created)
    );
    value["bindGroupsReused"] = json!(
        after
            .bind_groups
            .reused
            .saturating_sub(before.bind_groups.reused)
    );
    value["uploadTexturesCreated"] = json!(
        after
            .upload_textures
            .created
            .saturating_sub(before.upload_textures.created)
    );
    value["uploadTexturesReused"] = json!(
        after
            .upload_textures
            .reused
            .saturating_sub(before.upload_textures.reused)
    );
    value["uploadTexturesDiscarded"] = json!(
        after
            .upload_textures
            .discarded
            .saturating_sub(before.upload_textures.discarded)
    );
    value["uploadTextureHighWaterBytes"] = json!(after.upload_textures.high_water_bytes);
    value["readbackBuffersCreated"] = json!(
        after
            .readback_buffers
            .created
            .saturating_sub(before.readback_buffers.created)
    );
    value["readbackBuffersReused"] = json!(
        after
            .readback_buffers
            .reused
            .saturating_sub(before.readback_buffers.reused)
    );
    value["readbackBuffersDiscarded"] = json!(
        after
            .readback_buffers
            .discarded
            .saturating_sub(before.readback_buffers.discarded)
    );
    value["readbackBufferHighWaterBytes"] = json!(after.readback_buffers.high_water_bytes);
    value["uniformBuffersCreated"] = json!(
        after
            .uniform_buffers
            .created
            .saturating_sub(before.uniform_buffers.created)
    );
    value["uniformBuffersReused"] = json!(
        after
            .uniform_buffers
            .reused
            .saturating_sub(before.uniform_buffers.reused)
    );
    value["uniformBuffersDiscarded"] = json!(
        after
            .uniform_buffers
            .discarded
            .saturating_sub(before.uniform_buffers.discarded)
    );
    value["uniformBufferHighWaterBytes"] = json!(after.uniform_buffers.high_water_bytes);
}

/// A zero elapsed time is treated as `f64::EPSILON`.
#[allow(clippy::cast_precision_loss)]
pub fn frames_per_second(frames: u64, elapsed_seconds: f64) -> f64 {
    frames as f64 / elapsed_seconds.max(f64::EPSILON)
}
