use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::capture::FrameCapture;
use crate::config::{
    ResolvedAudioRate, codec_thread_policy, configured_cancel_at_frame,
    configured_decode_lookahead, configured_encode_channel_depth, configured_frame_capture,
    configured_frame_depth, configured_pipeline_enabled, decoder_thread_policy,
    resolve_video_rate_control,
};
use crate::decode::{DecodeScheduler, DecodeWorker};
use crate::encode::{
    EncodeCommand, EncodeProgressState, EncodeWorker, FramePool, NativeExportSink, PipelineFailure,
    PooledFrame, drain_encode_worker, encode_event_bytes, handle_encode_worker_event,
};
use crate::error::HostPipelineError;
use crate::export_decode::ExportDecodePlan;
use crate::frames::NativeFrames;
#[cfg(feature = "hwencode")]
use crate::gpu_export::GpuEncodeOutcome;
use crate::media::{PendingMedia, PendingVideoReadback, ready_pending_media, unpack_baked};
use crate::metrics::{
    ExportMetrics, VideoPipeline, export_metrics_json, export_pipeline_limits, frames_per_second,
};
use crate::protocol::{
    AudioQualityRequest, EffectRequest, HostError, LoudnessRequest, RateRequest, ResolvedFormat,
    VideoQualityRequest,
};
use crate::render_cache::BakedFrame;
use crate::renderer_backend::RendererBackend;
use crate::trace::{AudioBlockTrace, ExportTrace, VideoFrameTrace};
use crate::{MAX_PENDING_MEDIA_EVENTS, WORKER_RETRY_INTERVAL};
use alpha2_audio::TransportState;
use alpha2_engine::{
    AudioRenderer, EngineProject, ExportStep, ExportStepTimings, Exporter, FrameProvider,
    FramesWithText, QualityProfile,
};
use alpha2_media::{CancelToken, EncodeEvent, SpeakerLayout};
use alpha2_model::{MediaKind, Project};
use alpha2_native::{
    AvEncodeConfig, ExistingOutput, NativeAvEncodeSink, NativeVideoEncodeSink, OutputTarget,
    VideoEncodeConfig, codec_capabilities,
};
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
use alpha2_native_gpu::SharedVulkanContext;
use alpha2_render::{CpuRenderer, RenderSize, Renderer};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};
use serde_json::{Value, json};

use super::Host;
use super::cache::{
    CacheLookup, CacheReads, render_cache_lookup, result_cache_budget, result_cache_json,
};
use super::report::{effective_range_json, publish_json};
use super::requests::written_path;

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn fallback_summary(metrics: &ExportMetrics) -> String {
    let reasons = metrics
        .hardware_fallbacks
        .entries()
        .map(|(reason, count)| format!("{reason}={count}"))
        .collect::<Vec<_>>();
    if reasons.is_empty() {
        "no fallback reason was recorded".to_owned()
    } else {
        reasons.join(", ")
    }
}

impl Host {
    /// Refuses a render whose least working set exceeds what the machine can give now
    /// ([`crate::memory::admit`]), and keeps the largest video frames so the decode plan need not
    /// reopen the files.
    pub(crate) fn admit_render(
        &self,
        project: &Project,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        (size, pixels): (RenderSize, alpha2_media::PixelLayout),
        range: TimeRange,
    ) -> Result<(), HostPipelineError> {
        let largest =
            max_video_source_frames(project, assets, self.conformed_video_frames.as_ref());
        *self
            .largest_video_frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(largest);
        let videos = alpha2_host_pipeline::cursor::visual_decode_reads(project, range).decoder_peak;
        // The threads a software session runs once fitted to its budget.
        let mut threads =
            alpha2_native::codec_thread_allocation(alpha2_native::CodecThreadRequest {
                decode_concurrency: crate::config::configured_decode_concurrency(true, videos),
                hardware_decode: false,
                source_frame_pixels: largest.pixels,
                software_video_encoder: true,
                encoder_fixed_threads: None,
            });
        crate::export_decode::fit_session_threads(
            &mut threads,
            false,
            largest.bytes,
            self.memory.decoder_sessions.byte_budget(),
        );
        // The renderer's result cache and two pictures in system memory: f32 RGBA on the CPU
        // renderer, rgba16float on a GPU that shares memory with the CPU. A discrete GPU's are in
        // its own memory.
        let picture_bytes_per_pixel = match &self.renderer {
            RendererBackend::Cpu(_) => 32,
            RendererBackend::Gpu(renderer) if renderer.gpu_capabilities().shares_system_memory => {
                16
            }
            RendererBackend::Gpu(_) => 0,
        };
        let renderer = if picture_bytes_per_pixel == 0 {
            0
        } else {
            (u64::from(size.width) * u64::from(size.height) * picture_bytes_per_pixel)
                .saturating_add(result_cache_budget(
                    size,
                    self.renderer.intermediate_format(),
                ))
        };
        crate::memory::admit(
            crate::memory::LeastWorkingSet::estimate(
                (size, pixels),
                (videos, threads.decoder_threads),
                largest.bytes,
                renderer,
            ),
            &crate::memory::machine_capacity(),
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the request's audio settings, one by one"
    )]
    pub(super) fn render_stems(
        &self,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        (start_ticks, end_ticks, frame_rate): (i64, i64, RateRequest),
        stems: Vec<alpha2_host_protocol::requests::StemRequest>,
        audio_quality: AudioQualityRequest,
        existing: ExistingOutput,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    ) -> Result<crate::audio_export::Stems, HostPipelineError> {
        if stems.is_empty() {
            return Ok(crate::audio_export::Stems::none());
        }
        let project = Project::from_json(project).map_err(HostPipelineError::from_error)?;
        let snapshot =
            EngineProject::new(project.clone()).map_err(HostPipelineError::from_error)?;
        let rate = FrameRate::new(frame_rate.num, frame_rate.den)
            .map_err(HostPipelineError::from_error)?;
        let range = TimeRange::new(
            MediaTime::from_ticks(start_ticks),
            MediaTime::from_ticks(end_ticks),
        )
        .map_err(HostPipelineError::from_error)?;
        let effective_range = alpha2_engine::export_effective_range(range, rate)
            .map_err(HostPipelineError::from_error)?;
        let window =
            alpha2_engine::export_audio_window(effective_range, project.settings.sample_rate)
                .map_err(HostPipelineError::from_error)?;
        crate::audio_export::render_stems(
            &crate::audio_export::AudioPass {
                snapshot: &snapshot,
                project: &project,
                assets,
                start_sample: window.start_sample,
                frames: window.frames,
                audio_window_bytes: self.memory.audio_window.byte_budget(),
                decoding: std::sync::Arc::new(self.failure.decoding().unreported()),
                cancel,
            },
            stems,
            audio_quality,
            existing,
            &self.failure,
            progress,
        )
    }

    /// Adds `vulkanImportTickets` when frames can be imported.
    #[allow(clippy::too_many_arguments)]
    pub fn export(
        &mut self,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        effect_assets: &HashMap<String, PathBuf>,
        effects: Vec<EffectRequest>,
        start_ticks: i64,
        end_ticks: i64,
        frame_rate: RateRequest,
        include_audio: bool,
        format: ResolvedFormat,
        requested_video_encoder: Option<&str>,
        video_quality: VideoQualityRequest,
        audio_quality: AudioQualityRequest,
        loudness: Option<LoudnessRequest>,
        output: impl Into<OutputTarget>,
        progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostPipelineError> {
        let output = output.into();
        #[cfg(all(target_os = "linux", feature = "hwdecode"))]
        let tickets_before = self
            .shared_vulkan
            .as_ref()
            .map(SharedVulkanContext::import_ticket_stats);
        let cache_before = self.renderer.result_cache_stats();
        // One record of the first failure, shared by every path and worker, so a cancellation that
        // failure caused elsewhere is never what is reported.
        let pipeline_failure = PipelineFailure::default();
        // Stops the export, with a class, before the kernel's out-of-memory killer would.
        let watchdog = crate::memory::MemoryWatchdog::start(pipeline_failure.clone());
        let mut result = self
            .export_once(
                project,
                assets,
                effect_assets,
                effects,
                start_ticks,
                end_ticks,
                frame_rate,
                include_audio,
                format,
                requested_video_encoder,
                video_quality,
                audio_quality,
                loudness,
                &output,
                &pipeline_failure,
                progress,
            )
            .map_err(|error| pipeline_failure.report(error))?;
        drop(watchdog);
        #[cfg(all(target_os = "linux", feature = "hwdecode"))]
        if let Some((before, after)) = tickets_before.zip(
            self.shared_vulkan
                .as_ref()
                .map(SharedVulkanContext::import_ticket_stats),
        ) {
            result["vulkanImportTickets"] = json!({
                "created": after.created - before.created,
                "reused": after.reused - before.reused,
                "abandoned": after.abandoned - before.abandoned,
            });
        }
        result["resultCache"] =
            result_cache_json(&cache_before, &self.renderer.result_cache_stats());
        result["unmatchedFontFamilies"] = json!(self.unmatched_font_families());
        result["container"] = json!(format.container.as_str());
        result["output"] = json!(written_path(&output.path));
        Ok(result)
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn export_once(
        &mut self,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        effect_assets: &HashMap<String, PathBuf>,
        effects: Vec<EffectRequest>,
        start_ticks: i64,
        end_ticks: i64,
        frame_rate: RateRequest,
        include_audio: bool,
        format: ResolvedFormat,
        requested_video_encoder: Option<&str>,
        video_quality: VideoQualityRequest,
        audio_quality: AudioQualityRequest,
        loudness: Option<LoudnessRequest>,
        output: &OutputTarget,
        pipeline_failure: &PipelineFailure,
        progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostPipelineError> {
        let started = Instant::now();
        let ResolvedFormat {
            container,
            video: video_codec,
            audio: audio_codec,
            pixels,
        } = format;
        let (project, snapshot) = self.prepare(project, effect_assets, effects)?;
        let parked_leases = ParkedLeaseGuard {
            renderer: self.renderer.gpu(),
        };
        let rate = FrameRate::new(frame_rate.num, frame_rate.den)
            .map_err(HostPipelineError::from_error)?;
        let range = TimeRange::new(
            MediaTime::from_ticks(start_ticks),
            MediaTime::from_ticks(end_ticks),
        )
        .map_err(HostPipelineError::from_error)?;
        let exporter = Exporter::new(
            &snapshot,
            range,
            rate,
            QualityProfile::export(),
            video_codec.model(),
        )
        .map_err(HostPipelineError::from_engine_error)?
        .with_pixels(pixels);
        let size = RenderSize::new(project.settings.width, project.settings.height)
            .map_err(HostPipelineError::from_error)?;
        // A 10-bit output packs from the stored picture, which an 8-bit intermediate cannot hold.
        if pixels.bit_depth == alpha2_media::BitDepth::Ten
            && self.renderer.intermediate_format() == wgpu::TextureFormat::Rgba8Unorm
        {
            return Err(HostPipelineError::coded(
                "INVALID_INPUT",
                "10-bit output needs the rgba16float intermediate; this renderer stores 8 bits",
            ));
        }
        // The request scope in every source key, not a clear, keeps requests apart.
        self.reserve_result_cache(result_cache_budget(
            size,
            self.renderer.intermediate_format(),
        ));
        let video_rate = resolve_video_rate_control(
            video_quality,
            video_codec.model(),
            size.width,
            size.height,
            rate,
        )
        .map_err(HostPipelineError::new)?;
        let audio_rate = ResolvedAudioRate::resolve(audio_quality, audio_codec.model());
        let cancel = crate::termination::export_cancel();
        let pipeline_enabled = configured_pipeline_enabled();
        let decode_lookahead = configured_decode_lookahead(pipeline_enabled);
        let has_audio = include_audio
            && project
                .sources
                .iter()
                .any(alpha2_model::MediaSource::is_audible);
        // A project that hears nothing has no mix to measure on any path, so decide before a copy
        // is planned or an output opens.
        if loudness.is_some() && !has_audio {
            return Err(loudness_without_audio());
        }
        // Every path encodes the mix with the same encoder, so refuse a runtime without one first.
        let audio_encoder_name = has_audio
            .then(|| {
                alpha2_native::audio_encoder_capabilities()
                    .iter()
                    .find(|capability| capability.codec == audio_codec)
                    .map(|capability| capability.encoder_name.clone())
                    .ok_or_else(|| {
                        HostPipelineError::coded(
                            "INVALID_INPUT",
                            format!(
                                "this FFmpeg runtime has no {} encoder",
                                audio_codec.as_str()
                            ),
                        )
                    })
            })
            .transpose()?;
        // A copy is taken only when asked for, and only when both the project and the file prove
        // the copied packets decode into exactly the frames a render would show.
        let strategy = self.strategy;
        if !pixels.is_yuv420p() && strategy == crate::config::ExportStrategy::RequireCopy {
            return Err(HostPipelineError::copy_ineligible(
                "the export cannot be a copy: alpha and 10-bit pictures are rendered",
            ));
        }
        let copy_ineligible = if strategy == crate::config::ExportStrategy::Render {
            None
        } else if !pixels.is_yuv420p() {
            Some("alpha and 10-bit pictures are rendered".to_owned())
        } else {
            // A stalled plan fails the export: rendering would read the same sources.
            let plan =
                crate::packet_copy::watched_packet_copy_plan(crate::packet_copy::CopyRequest {
                    project: project.clone(),
                    assets: assets.clone(),
                    effective_range: exporter.effective_range(),
                    rate,
                    frames: exporter.progress().total,
                    include_audio: has_audio,
                    video_codec,
                    container,
                    pinned_encoder: requested_video_encoder.map(str::to_owned),
                    loudness: loudness.is_some(),
                    cancel: cancel.clone(),
                })?;
            match plan {
                Ok(plan) => {
                    let mut result = self.export_packet_copy(
                        &crate::packet_copy::CopyExport {
                            plan: &plan,
                            snapshot: &snapshot,
                            project: &project,
                            assets,
                            effective_range: exporter.effective_range(),
                            container,
                            audio_codec,
                            audio_encoder: audio_encoder_name.clone(),
                            audio_rate,
                            loudness,
                            output,
                            started,
                        },
                        progress,
                    )?;
                    result["inputPolicy"] = json!(self.input_policy.as_str());
                    result["requestedStrategy"] = json!(strategy.as_str());
                    result["renderCache"] = self.render_cache.as_ref().map_or(Value::Null, |_| {
                        crate::render_cache::unavailable("a copy renders nothing to bake")
                    });
                    return Ok(result);
                }
                Err(reason) if strategy == crate::config::ExportStrategy::RequireCopy => {
                    return Err(HostPipelineError::copy_ineligible(format!(
                        "the export cannot be a copy: {reason}"
                    )));
                }
                Err(reason) => {
                    alpha2_os::diagnostic!(
                        "alpha2 native export: rendering instead of copying ({reason})"
                    );
                    Some(reason)
                }
            }
        };
        // Refused before any output opens rather than killed by the kernel part way through.
        self.admit_render(&project, assets, (size, pixels), exporter.effective_range())?;
        // On Linux the hardware encoder is not in `codec_capabilities` (the software sinks cannot
        // feed it), so the GPU path is decided here.
        let input_policy = self.input_policy;
        let probe_started = Instant::now();
        #[cfg(feature = "hwencode")]
        let candidate = self.gpu_output_candidate(video_codec, requested_video_encoder);
        #[cfg(not(feature = "hwencode"))]
        let candidate: Result<
            std::convert::Infallible,
            crate::gpu_output::GpuOutputRefusal,
        > = Err(crate::gpu_output::GpuOutputRefusal::unavailable(
            "this host was built without hardware encode",
        ));
        // The CPU renderer draws into memory: only the readback-style sinks take its frames.
        let candidate = if self.renderer.cpu().is_some() {
            Err(crate::gpu_output::GpuOutputRefusal::unavailable(
                "the CPU renderer draws frames in memory; the GPU-resident path needs a GPU",
            ))
        } else if !pixels.is_yuv420p() {
            Err(crate::gpu_output::GpuOutputRefusal::unavailable(
                "alpha and 10-bit pictures are read back from integer planes; the GPU-resident \
                 path writes 8-bit 4:2:0",
            ))
        } else {
            candidate
        };
        let gpu_probe = probe_started.elapsed();
        #[cfg_attr(not(feature = "hwencode"), allow(unused_mut))]
        let mut gpu_output_path_fallback = Value::Null;
        // A readback path that opens nothing reports this too.
        #[cfg_attr(not(feature = "hwencode"), allow(unused_mut))]
        let mut gpu_busy: Option<alpha2_native::EncoderRefusal> = None;
        #[cfg(feature = "hwencode")]
        let gpu_minimum = candidate
            .as_ref()
            .ok()
            .map(|(_, capability)| (capability.encoder, capability.minimum));
        #[cfg(not(feature = "hwencode"))]
        let gpu_minimum = None;
        let gpu_output_unavailable = match candidate {
            #[cfg(feature = "hwencode")]
            Ok((device, capability)) => {
                let attempt = self
                    .gpu_encode_gate()
                    .and_then(|()| readback_only_switches(pipeline_enabled))
                    .map_err(GpuEncodeOutcome::Unavailable)
                    .and_then(|()| {
                        let transcode = crate::yuv_transcode::yuv_transcode_plan(
                            &project,
                            assets,
                            exporter.effective_range(),
                            exporter.encoding(),
                        );
                        self.export_gpu_encode(
                            &project,
                            &snapshot,
                            assets,
                            range,
                            rate,
                            has_audio,
                            video_rate,
                            container,
                            (audio_codec, audio_encoder_name.as_deref()),
                            audio_rate,
                            loudness,
                            output,
                            (started, gpu_probe),
                            (&device, &capability),
                            requested_video_encoder,
                            &transcode,
                            pipeline_failure,
                            progress,
                        )
                    });
                match attempt {
                    Ok(mut result) => {
                        result["renderCache"] =
                            self.render_cache.as_ref().map_or(Value::Null, |_| {
                                crate::render_cache::unavailable(
                                    "the GPU-resident path does not read frames back",
                                )
                            });
                        result["inputPolicy"] = json!(input_policy.as_str());
                        result["strategy"] = json!("render");
                        result["requestedStrategy"] = json!(strategy.as_str());
                        result["copyIneligible"] = json!(copy_ineligible);
                        return Ok(result);
                    }
                    Err(GpuEncodeOutcome::Unavailable(reason)) => {
                        // A pinned GPU-frames-only encoder cannot be stood in for; one the readback
                        // path also feeds (`h264_videotoolbox`) falls back with it.
                        let pinned_gpu_only =
                            requested_video_encoder.is_some() && capability.gpu_input_only;
                        if input_policy == crate::config::VideoInputPolicy::GpuRequired
                            || pinned_gpu_only
                        {
                            return Err(HostPipelineError::gpu_output_unavailable(format!(
                                "GPU-resident output is required but unavailable: {reason}"
                            )));
                        }
                        alpha2_os::diagnostic!(
                            "alpha2 native export: GPU encode unavailable ({reason}); falling back"
                        );
                        reason
                    }
                    Err(GpuEncodeOutcome::Busy(reason)) => {
                        let busy = alpha2_native::EncoderRefusal {
                            encoder: capability.encoder.to_owned(),
                            hardware_accelerated: true,
                            kind: alpha2_native::OpenFailureKind::Busy,
                            reason: reason.clone(),
                        };
                        let pinned_gpu_only =
                            requested_video_encoder.is_some() && capability.gpu_input_only;
                        if input_policy == crate::config::VideoInputPolicy::GpuRequired
                            || pinned_gpu_only
                        {
                            return Err(crate::encoder_refusal::encoders_refused_error(
                                video_codec,
                                (size.width, size.height),
                                &[],
                                Some(&busy),
                                None,
                            )
                            .unwrap_or_else(|| HostPipelineError::new(reason)));
                        }
                        alpha2_os::diagnostic!(
                            "alpha2 native export: GPU encoder busy ({reason}); falling back"
                        );
                        gpu_busy = Some(busy);
                        reason
                    }
                    Err(GpuEncodeOutcome::Failed(error)) => return Err(error),
                    Err(GpuEncodeOutcome::EncoderRejected { reason, frame }) => {
                        self.encode_session_refused(video_codec);
                        let pinned_gpu_only =
                            requested_video_encoder.is_some() && capability.gpu_input_only;
                        if input_policy == crate::config::VideoInputPolicy::GpuRequired
                            || pinned_gpu_only
                        {
                            // This refusal, which says why nothing started over, replaces the
                            // worker's recorded rejection.
                            pipeline_failure.clear();
                            return Err(HostPipelineError::coded(
                                "ENCODE_ERROR",
                                format!(
                                    "{reason} (GPU-resident output is required, so the export \
                                     was not restarted on the readback path)"
                                ),
                            ));
                        }
                        // One restart only. The GPU path's sink is aborted and its partial removed.
                        alpha2_os::diagnostic!(
                            "alpha2 native export: {reason}; restarting on the readback path"
                        );
                        pipeline_failure.clear();
                        self.failure
                            .enter(crate::failure::ExportPhase::Prepare, None);
                        progress(crate::protocol::Progress::restarted(
                            exporter.progress().total,
                        ))
                        .map_err(|error| HostPipelineError::coded(error.code, error.message))?;
                        gpu_output_path_fallback = json!({
                            "encoder": capability.encoder,
                            "frame": frame,
                            "reason": reason,
                        });
                        format!(
                            "{reason} (the GPU-resident export failed at frame {frame} and was \
                             restarted on the readback path)"
                        )
                    }
                }
            }
            Err(refusal) => {
                if refusal.required || input_policy == crate::config::VideoInputPolicy::GpuRequired
                {
                    return Err(HostPipelineError::gpu_output_unavailable(format!(
                        "GPU-resident output is required but unavailable: {}",
                        refusal.reason
                    )));
                }
                refusal.reason
            }
        };
        // The synchronous comparison path decodes on the CPU, so it refuses `hardware-required`
        // before any output opens.
        if !pipeline_enabled && self.decode_policy.requires_hardware() {
            return Err(HostPipelineError::coded(
                "HARDWARE_DECODE_UNAVAILABLE",
                "hardware decode is required, but ALPHA2_EXPORT_PIPELINE is off, which runs the synchronous comparison path: it decodes in software",
            ));
        }
        if !pipeline_enabled && self.renderer.cpu().is_some() {
            return Err(HostPipelineError::coded(
                "INVALID_INPUT",
                "ALPHA2_EXPORT_PIPELINE is off, which runs the synchronous comparison path; that path renders on a GPU only",
            ));
        }
        // The capture and the render cache hold 8-bit 4:2:0 frames.
        let mut frame_capture = configured_frame_capture()
            .filter(|_| pixels.is_yuv420p())
            .map(|path| FrameCapture::create(&path, size, rate, exporter.encoding().chroma))
            .transpose()?;
        // A cache problem never fails an export; the result says why it was unused.
        let mut render_cache_unavailable = (!pixels.is_yuv420p() && self.render_cache.is_some())
            .then(|| "the render cache holds 8-bit 4:2:0 frames".to_owned());
        let mut render_cache = self
            .render_cache
            .as_ref()
            .filter(|_| pixels.is_yuv420p())
            .and_then(|(request, identity)| {
                crate::render_cache::RenderCache::open(
                    request,
                    *identity,
                    crate::render_cache::FrameFormat {
                        width: size.width,
                        height: size.height,
                        encoding: exporter.encoding(),
                    },
                    &cancel,
                )
                .map_err(|reason| {
                    alpha2_os::diagnostic!("alpha2 native export: render cache unused ({reason})");
                    render_cache_unavailable = Some(reason);
                })
                .ok()
            });
        let mut cache_reads = CacheReads::default();
        let encoder_probe_started = Instant::now();
        crate::heartbeat::request_step(crate::heartbeat::RequestSide::Output, "encoder probe");
        let first = alpha2_native::first_video_encoder(
            video_codec,
            requested_video_encoder,
            alpha2_native::EncoderProof::ExportSession,
        );
        let encoder_probe = gpu_probe.saturating_add(encoder_probe_started.elapsed());
        let no_encoder = |refused: &[alpha2_native::EncoderRefusal]| {
            let busy = refused
                .iter()
                .filter(|refusal| refusal.kind == alpha2_native::OpenFailureKind::Busy)
                .cloned()
                .collect::<Vec<_>>();
            if let Some(busy) = crate::encoder_refusal::encoders_refused_error(
                video_codec,
                (size.width, size.height),
                &busy,
                gpu_busy.as_ref(),
                None,
            ) {
                return busy;
            }
            HostPipelineError::coded(
                "INVALID_INPUT",
                match requested_video_encoder {
                    Some(name) if name == alpha2_native::OPENH264_ENCODER_NAME => {
                        let status = alpha2_native::openh264_status();
                        format!(
                            "video encoder {name} is unavailable for {}: OpenH264 is {} ({}){}",
                            video_codec.as_str(),
                            status.as_str(),
                            status.reason().unwrap_or_default(),
                            status
                                .remedy()
                                .map(|remedy| format!("; {remedy}"))
                                .unwrap_or_default()
                        )
                    }
                    Some(name) => format!(
                        "video encoder {name} is unavailable for {}",
                        video_codec.as_str()
                    ),
                    None => alpha2_native::no_video_encoder_message(
                        video_codec,
                        &codec_capabilities().video,
                        Some(&gpu_output_unavailable),
                    ),
                },
            )
        };
        let video_encoder = first.map_err(|refused| no_encoder(&refused))?;
        let video_encoder_name = video_encoder.encoder_name.clone();
        let providers = self.export_providers(&project, size);
        let mut synchronous_frames = (!pipeline_enabled)
            .then(|| {
                NativeFrames::new(
                    size,
                    self.cache_scope,
                    &project,
                    assets,
                    self.failure.decoding(),
                )
            })
            .transpose()?;
        if let Some(frames) = synchronous_frames.as_mut() {
            frames.providers = std::sync::Arc::clone(&providers);
        }
        let mut gpu_frames = self.export_gpu_frames(size, &project);
        let mut cpu_frames = crate::cpu_frames::NativeCpuFrames::new(size, self.cache_scope);
        cpu_frames.color = gpu_frames.color;
        let packed_bytes_per_frame = pixels.frame_bytes(size.width, size.height);
        let mut decode_scheduler = DecodeScheduler::new(decode_lookahead, &project);
        let mut audio_sources = has_audio
            .then(|| {
                crate::audio::windowed_audio_sources(
                    &project,
                    assets,
                    project.settings.sample_rate,
                    self.memory.audio_window.byte_budget(),
                    self.failure.decoding(),
                )
            })
            .transpose()?;
        let pipeline_limits = export_pipeline_limits(
            size,
            pixels,
            self.memory.in_flight_budget(),
            configured_frame_depth(),
            configured_encode_channel_depth(),
        )?;

        let video_config = VideoEncodeConfig {
            width: size.width,
            height: size.height,
            frame_rate: rate,
            color: exporter.encoding().color,
            rate_control: video_rate.control,
            codec: video_codec,
            display: alpha2_native::VideoDisplay::default(),
            container,
            pixels,
        };
        // A hardware encoder can fail `avcodec_open2` and fall through to a software one, which
        // needs a software encoder's share of the CPU.
        let software_split = std::cell::OnceCell::new();
        let decide_software_split = |fixed: Option<usize>| {
            software_split.get_or_init(|| {
                self.export_codec_split(&project, assets, range, pipeline_enabled, (true, fixed))
            })
        };
        let software_encoder_threads =
            |fixed| decide_software_split(fixed).codec_threads.encoder_threads;
        let sink_refused = |error: alpha2_media::EncodeError| {
            if let alpha2_media::EncodeError::EncodersRefused { refusals, .. } = &error
                && let Some(refused) = crate::encoder_refusal::encoders_refused_error(
                    video_codec,
                    (size.width, size.height),
                    refusals,
                    gpu_busy.as_ref(),
                    gpu_minimum,
                )
            {
                return refused;
            }
            if let alpha2_media::EncodeError::EncodersRefused { refusals, .. } = &error
                && refusals
                    .iter()
                    .all(|refusal| refusal.kind == alpha2_native::OpenFailureKind::Absent)
            {
                return no_encoder(refusals);
            }
            HostPipelineError::from_error(error)
        };
        let open_started = Instant::now();
        crate::heartbeat::request_step(crate::heartbeat::RequestSide::Output, "encoder open");
        let sink = if has_audio {
            NativeExportSink::AudioVideo(
                NativeAvEncodeSink::create_with_video_encoder_threads(
                    output,
                    AvEncodeConfig {
                        video: video_config,
                        audio_sample_rate: project.settings.sample_rate,
                        audio_speakers: SpeakerLayout::STEREO,
                        audio_codec,
                        audio_bit_rate: audio_rate.bitrate,
                    },
                    requested_video_encoder,
                    &software_encoder_threads,
                )
                .map_err(sink_refused)?,
            )
        } else {
            NativeExportSink::Video(
                NativeVideoEncodeSink::create_with_encoder_threads(
                    output,
                    video_config,
                    requested_video_encoder,
                    &software_encoder_threads,
                )
                .map_err(sink_refused)?,
            )
        };
        let encoder_open = open_started.elapsed();
        let video_encoder_hardware = sink.video_selection().hardware_accelerated;
        let split = if video_encoder_hardware {
            self.export_codec_split(&project, assets, range, pipeline_enabled, (false, None))
        } else {
            decide_software_split(None).clone()
        };
        let plan = ExportDecodePlan::new(split, providers);
        let hardware_decode = plan.hardware_decode;
        let codec_threads = plan.codec_threads;
        let mut decode_worker = pipeline_enabled
            .then(|| {
                DecodeWorker::spawn(
                    &project,
                    assets,
                    &self.decode_worker_config(&plan),
                    cancel.clone(),
                    pipeline_failure.clone(),
                )
            })
            .transpose()?;
        // A candidate can register and still fail to open.
        let selection = sink.video_selection().clone();
        // For 10-bit 4:2:0 the encoder may take `P010`.
        let frame_pool = FramePool::new(size.width, size.height, selection.pixels)?;
        let mut exporter = exporter.with_pixels(selection.pixels);
        self.failure
            .note("videoPipeline", json!(VideoPipeline::Readback.as_str()));
        self.failure
            .note("videoEncoder", json!(selection.encoder_name));
        self.failure.note("audioEncoder", json!(audio_encoder_name));
        self.failure
            .note("hardwareDecodeReady", json!(hardware_decode));
        self.failure.note(
            "pipeline",
            json!({
                "enabled": pipeline_enabled,
                "decodeLookahead": decode_lookahead,
                "readbackDepth": pipeline_limits.readback_depth,
                "encodeChannelDepth": pipeline_limits.encode_channel_depth,
            }),
        );
        alpha2_os::diagnostic!(
            "alpha2 native export encoder: {} ({}, {})",
            selection.encoder_name,
            selection.class.as_str(),
            if selection.hardware_accelerated {
                "on GPU"
            } else {
                "on CPU"
            }
        );
        for fallback in &selection.rejected {
            alpha2_os::diagnostic!(
                "alpha2 native export encoder: passed over {} ({}): {}",
                fallback.encoder_name,
                fallback.reason.as_str(),
                fallback.detail
            );
        }
        let mut encode_worker = EncodeWorker::spawn(
            sink,
            cancel.clone(),
            pipeline_failure.clone(),
            pipeline_limits.encode_channel_depth,
            started,
            crate::config::configured_stall_timeout(),
        )?;
        #[cfg(test)]
        let slow_render = INJECT_SLOW_RENDER.with(std::cell::Cell::take);

        // The output's zero is the first frame's start, not the requested start; audio too.
        let effective_range = exporter.effective_range();
        let video_origin = effective_range.start();
        let sample_rate = project.settings.sample_rate;
        let (audio_start_sample, audio_frames) = if has_audio {
            let window = exporter
                .audio_window(sample_rate)
                .map_err(HostPipelineError::from_error)?;
            (window.start_sample, window.frames)
        } else {
            (0, 0)
        };
        let mut audio_renderer = has_audio
            .then(|| AudioRenderer::new(&snapshot, 2, 4_096).map_err(HostPipelineError::from_error))
            .transpose()?;
        let loudness_started = Instant::now();
        let loudness_report = match (loudness, audio_renderer.as_mut()) {
            (Some(request), Some(renderer)) => Some(normalize_export_audio(
                renderer,
                &snapshot,
                &project,
                assets,
                audio_start_sample,
                audio_frames,
                request,
                &cancel,
                self.memory.audio_window.byte_budget(),
                &self.failure.decoding(),
            )?),
            (Some(_), None) => return Err(loudness_without_audio()),
            (None, _) => None,
        };
        let loudness_time = loudness_started.elapsed();
        let mut audio_produced = 0_usize;
        let mut encode_state = EncodeProgressState::default();
        let cancel_at_frame = configured_cancel_at_frame();
        let fail_readback_at = crate::config::configured_fail_readback_at_frame();
        let lose_device_at = crate::config::configured_lose_device_at_frame();
        let total_frames = exporter.progress().total;
        let graph_before = self.renderer.gpu().map(Renderer::diagnostics);
        // Discard samples taken before this export.
        let _ = self.renderer.gpu().map(Renderer::take_frame_gpu_times);
        let _ = self.renderer.gpu().map(Renderer::take_gpu_submission_stats);
        let cpu_before = self.renderer.cpu().map(CpuRenderer::stats);
        let mut pending_media = VecDeque::<PendingMedia>::new();
        let mut pending_videos = 0_usize;
        let mut pending_readback_bytes = 0_u64;
        let mut metrics = ExportMetrics {
            video_pipeline: VideoPipeline::Readback,
            pipeline_enabled,
            decode_lookahead,
            decode_concurrency: plan.decode_shards,
            decode_read_peak: Some(plan.frame_peak),
            decoder_sessions: Some(plan.decoder_sessions),
            decoder_threads: codec_threads.decoder_threads,
            hardware_decoder_threads: codec_threads.hardware_decoder_threads,
            codec_thread_budget: codec_threads.total_threads,
            codec_threads_allocated: codec_threads.allocated_threads,
            encoder_threads: codec_threads.encoder_threads,
            source_frame_pixels: plan.source_frame_pixels,
            source_probe: plan.source_probe,
            trace: ExportTrace::from_env(started),
            phases: crate::metrics::PhaseTimings {
                encoder_probe: Some(encoder_probe),
                encoder_open: Some(encoder_open),
                loudness: loudness_time,
                ..crate::metrics::PhaseTimings::default()
            },
            ..ExportMetrics::default()
        };
        self.prepare_project_pipelines(&snapshot, &mut metrics);
        if let Some(worker) = decode_worker.as_ref() {
            decode_scheduler.refill(&exporter, &snapshot, worker, &mut metrics)?;
        }
        metrics.phases.setup = started.elapsed();

        while exporter.pending_time().is_some()
            || audio_produced < audio_frames
            || !pending_media.is_empty()
        {
            'fill: while pending_videos < pipeline_limits.readback_depth
                && pending_media.len() < MAX_PENDING_MEDIA_EVENTS
                && (exporter.pending_time().is_some() || audio_produced < audio_frames)
            {
                let video_ticks = exporter
                    .pending_time()
                    .map(|time| time.ticks().saturating_sub(video_origin.ticks()));
                let audio_ticks = (audio_produced < audio_frames).then(|| {
                    i64::try_from(audio_produced)
                        .unwrap_or(i64::MAX)
                        .saturating_mul(TICKS_PER_SECOND)
                        .div_euclid(i64::from(sample_rate))
                });
                let take_video = match (video_ticks, audio_ticks) {
                    (Some(video), Some(audio)) => video <= audio,
                    (Some(_), None) => true,
                    (None, Some(_)) => false,
                    (None, None) => break,
                };
                if take_video {
                    let pending = exporter
                        .pending_time()
                        .ok_or_else(|| HostPipelineError::new("missing export cursor"))?;
                    let frame_index = exporter.progress().completed;
                    self.failure
                        .enter(crate::failure::ExportPhase::Decode, Some(frame_index));
                    let mut frame_trace = VideoFrameTrace::default();
                    let lookup;
                    if let Some(worker) = decode_worker.as_ref() {
                        let decode_wait_started = Instant::now();
                        if let Some(trace) = metrics.trace.as_ref() {
                            frame_trace.decode_wait_started = trace.now();
                        }
                        let decoded = loop {
                            if matches!(pending_media.front(), Some(PendingMedia::Audio(_))) {
                                break 'fill;
                            }
                            if let Some(decoded) = worker.try_result()? {
                                break decoded;
                            }
                            if let Some(is_video) = ready_pending_media(&mut pending_media)? {
                                metrics.ready_readback_dispatches = metrics
                                    .ready_readback_dispatches
                                    .saturating_add(u64::from(is_video));
                                break 'fill;
                            }
                            drain_encode_worker(
                                &encode_worker,
                                &mut encode_state,
                                total_frames,
                                started,
                                progress,
                                &mut metrics,
                            )?;
                            // This loop multiplexes readback, encode completions and the decode
                            // pool, so it must not block on any one of them.
                            if let Some(decoded) = worker.result_timeout(WORKER_RETRY_INTERVAL)? {
                                break decoded;
                            }
                        };
                        metrics.decode_wait = metrics
                            .decode_wait
                            .saturating_add(decode_wait_started.elapsed());
                        if let Some(trace) = metrics.trace.as_ref() {
                            frame_trace.decoded = trace.now();
                        }
                        let decoded_bytes = decoded.bytes;
                        let decoded_time = decoded.decode_time;
                        metrics.reverse_cache_hits = metrics
                            .reverse_cache_hits
                            .saturating_add(decoded.reverse_cache_hits);
                        metrics.decoder_session_reopens = metrics
                            .decoder_session_reopens
                            .saturating_add(decoded.decoder_session_reopens);
                        metrics.decoder_handovers = metrics
                            .decoder_handovers
                            .saturating_add(decoded.decoder_handovers);
                        metrics.software_decoded_frames = metrics
                            .software_decoded_frames
                            .saturating_add(decoded.software_decoded_frames);
                        metrics.hardware_decoded_frames = metrics
                            .hardware_decoded_frames
                            .saturating_add(decoded.hardware_decoded_frames);
                        metrics
                            .hardware_fallbacks
                            .merge(&decoded.hardware_fallbacks);
                        metrics.reverse_windows_built = metrics
                            .reverse_windows_built
                            .saturating_add(decoded.reverse_windows_built);
                        metrics.peak_reverse_cache_bytes = metrics
                            .peak_reverse_cache_bytes
                            .max(decoded.reverse_cache_bytes);
                        if decoded.time != pending {
                            worker.release(decoded_bytes);
                            return Err(HostPipelineError::new(format!(
                                "decode worker returned timeline time {} while expecting {}",
                                decoded.time.ticks(),
                                pending.ticks()
                            )));
                        }
                        if let Err(error) =
                            decode_scheduler.accept(&decoded, exporter.progress().completed)
                        {
                            worker.release(decoded_bytes);
                            return Err(error);
                        }
                        metrics.decode = metrics.decode.saturating_add(decoded_time);
                        metrics.decode_stages = metrics.decode_stages.merged(decoded.stage_timings);
                        metrics.peak_decode_queue_bytes =
                            metrics.peak_decode_queue_bytes.max(worker.peak_bytes());
                        metrics.decode_queue_oversized_sets = worker.oversized_sets();
                        // A cached frame uploads no sources: an upload's staging is freed only by
                        // a render's submission.
                        let lookup_started = Instant::now();
                        lookup = render_cache_lookup(
                            render_cache.as_mut(),
                            &mut cache_reads,
                            &exporter,
                            &snapshot,
                            pending,
                        )?;
                        metrics.render_cache_lookup = metrics
                            .render_cache_lookup
                            .saturating_add(lookup_started.elapsed());
                        if matches!(lookup, CacheLookup::Hit(_)) {
                            if self.renderer.cpu().is_some() {
                                cpu_frames.pass(decoded);
                            } else {
                                gpu_frames.pass(decoded);
                            }
                            worker.release(decoded_bytes);
                        } else {
                            self.failure
                                .enter(crate::failure::ExportPhase::Upload, Some(frame_index));
                            let upload = match &self.renderer {
                                RendererBackend::Gpu(renderer) => {
                                    gpu_frames.install(renderer, decoded)
                                }
                                RendererBackend::Cpu(renderer) => {
                                    cpu_frames.install(renderer, decoded)
                                }
                            };
                            worker.release(decoded_bytes);
                            let upload = upload?;
                            metrics.source_prepare =
                                metrics.source_prepare.saturating_add(upload.duration);
                            metrics.record_install(&upload);
                            if let Some(trace) = metrics.trace.as_ref() {
                                frame_trace.installed = trace.now();
                            }
                        }
                    } else {
                        let lookup_started = Instant::now();
                        lookup = render_cache_lookup(
                            render_cache.as_mut(),
                            &mut cache_reads,
                            &exporter,
                            &snapshot,
                            pending,
                        )?;
                        metrics.render_cache_lookup = metrics
                            .render_cache_lookup
                            .saturating_add(lookup_started.elapsed());
                    }
                    if decode_worker.is_none() && !matches!(lookup, CacheLookup::Hit(_)) {
                        let evaluate_started = Instant::now();
                        let needs = snapshot
                            .frame_needs(pending)
                            .map_err(HostPipelineError::from_error)?;
                        metrics.evaluate =
                            metrics.evaluate.saturating_add(evaluate_started.elapsed());
                        let source_metrics = synchronous_frames
                            .as_mut()
                            .ok_or_else(|| {
                                HostPipelineError::new("synchronous frame cache disappeared")
                            })?
                            .supply(self.gpu_renderer(), &needs)?;
                        metrics.decode = metrics.decode.saturating_add(source_metrics.decode);
                        metrics.source_prepare = metrics
                            .source_prepare
                            .saturating_add(source_metrics.convert_upload);
                        metrics.direct_yuv_frames = metrics
                            .direct_yuv_frames
                            .saturating_add(source_metrics.direct_yuv_frames);
                        metrics.rgba_fallback_frames = metrics
                            .rgba_fallback_frames
                            .saturating_add(source_metrics.rgba_fallback_frames);
                        metrics.physical_source_reuses = metrics
                            .physical_source_reuses
                            .saturating_add(source_metrics.physical_reuses);
                        metrics.software_decoded_frames = metrics
                            .software_decoded_frames
                            .saturating_add(source_metrics.software_decoded_frames);
                    }
                    let bake = match lookup {
                        CacheLookup::Hit(frame) => {
                            let (index, time) = exporter
                                .take_next()
                                .map_err(HostPipelineError::from_error)?
                                .ok_or_else(|| HostPipelineError::new("missing export cursor"))?;
                            frame_trace.index = index;
                            pending_media.push_back(PendingMedia::Baked {
                                index,
                                time,
                                frame,
                                trace: Box::new(frame_trace),
                            });
                            pending_videos = pending_videos.saturating_add(1);
                            if let Some(worker) = decode_worker.as_ref() {
                                decode_scheduler.refill(
                                    &exporter,
                                    &snapshot,
                                    worker,
                                    &mut metrics,
                                )?;
                            }
                            continue 'fill;
                        }
                        CacheLookup::Miss(bake) => bake,
                    };
                    self.failure
                        .enter(crate::failure::ExportPhase::Render, Some(frame_index));
                    let frame_provider: &dyn FrameProvider = if self.renderer.cpu().is_some() {
                        &cpu_frames
                    } else if pipeline_enabled {
                        &gpu_frames
                    } else {
                        synchronous_frames.as_ref().ok_or_else(|| {
                            HostPipelineError::new("synchronous frame cache disappeared")
                        })?
                    };
                    let mut texts = self
                        .texts
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(time) = exporter.pending_time() {
                        texts
                            .prepare_at(self.renderer.text_upload(), &snapshot, time, size)
                            .map_err(HostPipelineError::from_error)?;
                    }
                    let frame_provider = FramesWithText::new(frame_provider, &texts);
                    let render_started = Instant::now();
                    let mut step_timings = ExportStepTimings::default();
                    if let RendererBackend::Cpu(renderer) = &self.renderer {
                        // Drawn straight into the encoder frame: nothing to read back.
                        let mut frame = frame_pool.take()?;
                        let step = {
                            let buffer = frame.buffer_mut();
                            let mut planes = buffer
                                .begin_write_planes()
                                .map_err(HostPipelineError::from_error)?;
                            let mut targets: Vec<alpha2_render::PlaneTarget<'_>> = planes
                                .iter_mut()
                                .map(|(bytes, stride)| {
                                    alpha2_render::PlaneTarget::new(bytes, *stride)
                                })
                                .collect();
                            exporter
                                .render_next_into_planes(
                                    &snapshot,
                                    &**renderer,
                                    &frame_provider,
                                    &mut targets,
                                    Some(&mut step_timings),
                                )
                                .map_err(HostPipelineError::from_error)?
                        };
                        metrics.frame_submit_stages =
                            metrics.frame_submit_stages.merged(step_timings);
                        metrics.frame_submit = metrics
                            .frame_submit
                            .saturating_add(render_started.elapsed());
                        match step {
                            alpha2_engine::ExportPlaneStep::Rendered { index, time } => {
                                let bake = bake.filter(|_| {
                                    render_cache
                                        .as_mut()
                                        .is_some_and(crate::render_cache::RenderCache::accepts)
                                });
                                let mut baked = bake.as_ref().map(|_| BakedFrame {
                                    y: Vec::new(),
                                    u: Vec::new(),
                                    v: Vec::new(),
                                });
                                crate::media::finish_drawn(
                                    frame.buffer_mut(),
                                    frame_capture.as_mut(),
                                    baked.as_mut(),
                                )?;
                                if let (Some(cache), Some((key, pinned)), Some(baked)) =
                                    (render_cache.as_mut(), bake, baked)
                                {
                                    cache.write(key, baked, pinned);
                                }
                                if let Some(trace) = metrics.trace.as_ref() {
                                    frame_trace.submitted = trace.now();
                                }
                                frame_trace.index = index;
                                pending_media.push_back(PendingMedia::Rendered {
                                    index,
                                    time,
                                    frame,
                                    trace: Box::new(frame_trace),
                                });
                                pending_videos = pending_videos.saturating_add(1);
                                if let Some(worker) = decode_worker.as_ref() {
                                    decode_scheduler.refill(
                                        &exporter,
                                        &snapshot,
                                        worker,
                                        &mut metrics,
                                    )?;
                                }
                            }
                            alpha2_engine::ExportPlaneStep::Waiting {
                                missing_sources, ..
                            } => {
                                return Err(HostPipelineError::missing_input(format!(
                                    "native export is missing sources: {missing_sources:?}"
                                )));
                            }
                            alpha2_engine::ExportPlaneStep::Complete => {}
                        }
                        continue 'fill;
                    }
                    // Named in the report of a loss this frame's submission causes.
                    self.gpu_renderer()
                        .mark_frame(Some(alpha2_render::FrameMark {
                            time_ticks: exporter.pending_time().map_or(0, MediaTime::ticks),
                            frame_index: Some(frame_index),
                        }));
                    let step = exporter
                        .render_next_timed(
                            &snapshot,
                            self.gpu_renderer(),
                            &frame_provider,
                            &mut step_timings,
                        )
                        .map_err(HostPipelineError::from_error)?;
                    metrics.frame_submit_stages = metrics.frame_submit_stages.merged(step_timings);
                    match step {
                        ExportStep::Rendered {
                            index,
                            time,
                            readback,
                        } => {
                            metrics.frame_submit = metrics
                                .frame_submit
                                .saturating_add(render_started.elapsed());
                            pending_readback_bytes =
                                pending_readback_bytes.saturating_add(readback.staging_bytes());
                            metrics.peak_readback_bytes =
                                metrics.peak_readback_bytes.max(pending_readback_bytes);
                            if let Some(trace) = metrics.trace.as_ref() {
                                frame_trace.submitted = trace.now();
                                frame_trace.submissions =
                                    self.gpu_renderer().take_frame_submissions();
                            }
                            frame_trace.index = index;
                            metrics.record_pipelines(
                                index,
                                &self.gpu_renderer().take_pipeline_creations(),
                            );
                            pending_media.push_back(PendingMedia::Video {
                                index,
                                time,
                                readback: PendingVideoReadback::new(readback),
                                trace: Box::new(frame_trace),
                                bake,
                            });
                            pending_videos = pending_videos.saturating_add(1);
                            metrics.max_in_flight_readbacks =
                                metrics.max_in_flight_readbacks.max(pending_videos);
                            if let Some(worker) = decode_worker.as_ref() {
                                decode_scheduler.refill(
                                    &exporter,
                                    &snapshot,
                                    worker,
                                    &mut metrics,
                                )?;
                            }
                        }
                        ExportStep::Waiting {
                            missing_sources, ..
                        } => {
                            return Err(HostPipelineError::missing_input(format!(
                                "native export is missing sources: {missing_sources:?}"
                            )));
                        }
                        ExportStep::Complete => {}
                    }
                } else {
                    if let Some(is_video) = ready_pending_media(&mut pending_media)? {
                        metrics.ready_readback_dispatches = metrics
                            .ready_readback_dispatches
                            .saturating_add(u64::from(is_video));
                        break 'fill;
                    }
                    self.failure
                        .enter(crate::failure::ExportPhase::Decode, None);
                    let count = (audio_frames - audio_produced).min(4_096);
                    let renderer = audio_renderer.as_mut().ok_or_else(|| {
                        HostPipelineError::new("audio renderer was not initialized")
                    })?;
                    let sources = audio_sources.as_mut().ok_or_else(|| {
                        HostPipelineError::new("audio sources were not initialized")
                    })?;
                    let absolute = audio_start_sample
                        .saturating_add(i64::try_from(audio_produced).unwrap_or(i64::MAX));
                    if audio_produced == 0 {
                        let settled = crate::audio::settle_mix(
                            renderer, &snapshot, sources, absolute, &cancel,
                        )?;
                        metrics.audio_decode += settled.decode;
                        metrics.audio_mix += settled.mix;
                    }
                    let needs = renderer
                        .audio_needs(&snapshot, absolute, count)
                        .map_err(HostPipelineError::from_error)?;
                    let decode_started = Instant::now();
                    crate::heartbeat::request_step(
                        crate::heartbeat::RequestSide::Input,
                        "audio windows",
                    );
                    sources
                        .prepare(&needs, &cancel)
                        .map_err(crate::audio::window_error)?;
                    metrics.audio_decode = metrics
                        .audio_decode
                        .saturating_add(decode_started.elapsed());
                    metrics.peak_audio_window_bytes =
                        metrics.peak_audio_window_bytes.max(sources.peak_bytes());
                    let mix_started = Instant::now();
                    let status = renderer
                        .render(&snapshot, absolute, count, sources, TransportState::Playing)
                        .map_err(HostPipelineError::from_error)?;
                    metrics.audio_mix = metrics.audio_mix.saturating_add(mix_started.elapsed());
                    if !status.missing_sources.is_empty() {
                        return Err(HostPipelineError::missing_input(format!(
                            "native audio mix is missing sources: {:?}",
                            status.missing_sources
                        )));
                    }
                    let mut block = renderer.block(&status);
                    block.start_sample = i64::try_from(audio_produced).unwrap_or(i64::MAX);
                    #[cfg(test)]
                    CAPTURE_ENCODED_AUDIO.with(|captured| {
                        if let Some(blocks) = captured.borrow_mut().as_mut() {
                            blocks.push(block.clone());
                        }
                    });
                    pending_media.push_back(PendingMedia::Audio(block));
                    audio_produced += count;
                    if exporter.pending_time().is_none() && pending_videos == 0 {
                        break;
                    }
                }
                metrics.max_pending_media = metrics.max_pending_media.max(pending_media.len());
                metrics.pending_depth_total = metrics
                    .pending_depth_total
                    .saturating_add(u64::try_from(pending_media.len()).unwrap_or(u64::MAX));
                metrics.pending_depth_samples = metrics.pending_depth_samples.saturating_add(1);
            }

            let pending = pending_media
                .pop_front()
                .ok_or_else(|| HostPipelineError::new("export scheduler made no progress"))?;
            let mut prepared: Option<(PooledFrame, u64, MediaTime)> = None;
            let (event, video_index, mut frame_trace) = match pending {
                PendingMedia::Rendered {
                    index,
                    time,
                    frame,
                    trace,
                } => {
                    pending_videos = pending_videos.saturating_sub(1);
                    prepared = Some((
                        frame,
                        index,
                        MediaTime::from_ticks(time.ticks().saturating_sub(video_origin.ticks())),
                    ));
                    (None, Some(index), Some(*trace))
                }
                PendingMedia::Baked {
                    index,
                    time,
                    frame: baked,
                    trace,
                } => {
                    self.failure
                        .enter(crate::failure::ExportPhase::Readback, Some(index));
                    let mut frame = frame_pool.take()?;
                    unpack_baked(&baked, frame.buffer_mut(), frame_capture.as_mut())?;
                    metrics.output_cpu_pack_bytes = metrics
                        .output_cpu_pack_bytes
                        .saturating_add(packed_bytes_per_frame);
                    pending_videos = pending_videos.saturating_sub(1);
                    prepared = Some((
                        frame,
                        index,
                        MediaTime::from_ticks(time.ticks().saturating_sub(video_origin.ticks())),
                    ));
                    (None, Some(index), Some(*trace))
                }
                PendingMedia::Video {
                    index,
                    time,
                    mut readback,
                    trace,
                    bake,
                } => {
                    let mut trace = *trace;
                    self.failure
                        .enter(crate::failure::ExportPhase::Readback, Some(index));
                    if fail_readback_at == Some(index) {
                        return Err(HostPipelineError::from_error(
                            alpha2_render::RenderError::TextureReadback(
                                alpha2_render::ReadbackFailure::MapFailed,
                            ),
                        ));
                    }
                    let staging_bytes = readback.staging_bytes();
                    let readback_started = Instant::now();
                    if let Some(sink) = metrics.trace.as_ref() {
                        trace.readback_wait_started = sink.now();
                    }
                    readback.wait_ready()?;
                    if lose_device_at == Some(index) {
                        let renderer = self.gpu_renderer();
                        return Err(HostPipelineError::from_error(
                            renderer.classify_loss(alpha2_render::RenderError::GpuWorkDropped),
                        ));
                    }
                    metrics.readback_wait = metrics
                        .readback_wait
                        .saturating_add(readback_started.elapsed());
                    metrics.readback_map_latency = metrics
                        .readback_map_latency
                        .saturating_add(readback.mapping_latency());
                    let pack_started = Instant::now();
                    if let Some(sink) = metrics.trace.as_ref() {
                        trace.readback_ready = sink.now();
                    }
                    let mut frame = frame_pool.take()?;
                    let bake = bake.filter(|_| {
                        render_cache
                            .as_mut()
                            .is_some_and(crate::render_cache::RenderCache::accepts)
                    });
                    let mut baked = bake.as_ref().map(|_| BakedFrame {
                        y: Vec::new(),
                        u: Vec::new(),
                        v: Vec::new(),
                    });
                    readback.finish_into(
                        frame.buffer_mut(),
                        frame_capture.as_mut(),
                        baked.as_mut(),
                    )?;
                    if let (Some(cache), Some((key, pinned)), Some(baked)) =
                        (render_cache.as_mut(), bake, baked)
                    {
                        cache.write(key, baked, pinned);
                    }
                    metrics.readback_pack =
                        metrics.readback_pack.saturating_add(pack_started.elapsed());
                    metrics.output_readback_bytes =
                        metrics.output_readback_bytes.saturating_add(staging_bytes);
                    metrics.output_cpu_pack_bytes = metrics
                        .output_cpu_pack_bytes
                        .saturating_add(packed_bytes_per_frame);
                    if let Some(sink) = metrics.trace.as_ref() {
                        trace.packed = sink.now();
                    }
                    pending_readback_bytes = pending_readback_bytes.saturating_sub(staging_bytes);
                    pending_videos = pending_videos.saturating_sub(1);
                    prepared = Some((
                        frame,
                        index,
                        MediaTime::from_ticks(time.ticks().saturating_sub(video_origin.ticks())),
                    ));
                    (None, Some(index), Some(trace))
                }
                PendingMedia::Audio(block) => (Some(EncodeEvent::Audio(block)), None, None),
            };
            let event_bytes = event
                .as_ref()
                .map_or(packed_bytes_per_frame, encode_event_bytes);
            #[cfg(test)]
            if let (Some(slow), Some(_)) = (slow_render, video_index) {
                std::thread::sleep(slow);
            }
            self.failure
                .enter(crate::failure::ExportPhase::Encode, video_index);
            let encode_started = Instant::now();
            let backpressured = match (event, prepared) {
                (Some(event), _) => {
                    encode_worker.send(EncodeCommand::Event { event, video_index })?
                }
                (None, Some((frame, video_index, pts))) => {
                    encode_worker.send(EncodeCommand::PreparedVideo {
                        frame,
                        video_index,
                        pts,
                    })?
                }
                (None, None) => {
                    return Err(HostPipelineError::new("export scheduler produced no media"));
                }
            };
            metrics.encode_queue = metrics
                .encode_queue
                .saturating_add(encode_started.elapsed());
            if let Some(index) = video_index {
                metrics.phases.record_handoff(index, started.elapsed());
            }
            metrics.encode_backpressure = metrics
                .encode_backpressure
                .saturating_add(u64::from(backpressured));
            if let Some(sink) = metrics.trace.as_mut() {
                let queued = sink.now();
                match frame_trace.take() {
                    Some(mut row) => {
                        row.encode_queued = queued;
                        sink.push_video(&row);
                    }
                    None => sink.push_audio(AudioBlockTrace {
                        queued,
                        ..AudioBlockTrace::default()
                    }),
                }
            }
            encode_state.pending_bytes = encode_state.pending_bytes.saturating_add(event_bytes);
            encode_state.pending_events = encode_state.pending_events.saturating_add(1);
            metrics.peak_encode_queue_bytes = metrics
                .peak_encode_queue_bytes
                .max(encode_state.pending_bytes);
            metrics.max_encode_queue = metrics.max_encode_queue.max(encode_state.pending_events);
            drain_encode_worker(
                &encode_worker,
                &mut encode_state,
                total_frames,
                started,
                progress,
                &mut metrics,
            )?;
            if cancel_at_frame.is_some_and(|frame| encode_state.completed_video >= frame)
                || crate::termination::requested().is_some()
            {
                cancel.cancel();
                return Err(cancelled_export(
                    self.renderer.gpu(),
                    encode_state.completed_video,
                ));
            }
        }

        if let Some(worker) = decode_worker.as_mut() {
            if decode_scheduler.outstanding != 0 {
                return Err(HostPipelineError::new(format!(
                    "decode worker still has {} outstanding frame sets",
                    decode_scheduler.outstanding
                )));
            }
            metrics.record_decode_pool(worker);
            worker.finish()?;
        }
        self.refuse_software_frames(&metrics)?;
        if let Some(capture) = frame_capture.take() {
            capture.finish()?;
        }
        self.failure.enter(crate::failure::ExportPhase::Mux, None);
        progress(crate::protocol::Progress::finalizing(
            encode_state.completed_video,
            total_frames,
        ))
        .map_err(|error| HostPipelineError::coded(error.code, error.message))?;
        let finish_started = Instant::now();
        let _ = encode_worker.send(EncodeCommand::Finish)?;
        loop {
            let event = encode_worker.result()?;
            if handle_encode_worker_event(
                event,
                &mut encode_state,
                total_frames,
                started,
                &mut crate::protocol::after_finish(&mut crate::protocol::finalizing(progress)),
                &mut metrics,
            )? {
                break;
            }
        }
        let teardown_failure = encoder_teardown(&mut encode_worker, &output.path);
        metrics.encode_worker_idle = encode_worker.idle.total();
        metrics.encode_channel_depth_samples = encode_worker.depth.samples();
        metrics.mux_finish = finish_started.elapsed();
        // A profiling file must not fail an export whose output is already written.
        if let Some(trace) = metrics.trace.as_ref() {
            match trace.write() {
                Ok(path) => {
                    alpha2_os::diagnostic!("alpha2 native export trace: {}", path.display());
                }
                Err(error) => alpha2_os::diagnostic!("alpha2 native export trace failed: {error}"),
            }
        }
        metrics.retired_leases_at_exit =
            self.clean_up_after_output(&output.path, || parked_leases.release());
        metrics.encoder_frames_allocated = frame_pool.allocated();
        let elapsed = started.elapsed();
        let mut result = self.response_metadata(elapsed.as_secs_f64() * 1_000.0);
        result["frames"] = json!(encode_state.completed_video);
        result["audio"] = json!(has_audio);
        result["audioFrames"] = json!(audio_frames);
        result["videoCodec"] = json!(video_codec.as_str());
        result["videoEncoder"] = json!(selection.encoder_name);
        result["videoEncoderClass"] = json!(selection.class.as_str());
        result["videoEncoderHardware"] = json!(selection.hardware_accelerated);
        result["videoEncoderLibrary"] =
            crate::protocol::encoder_library_json(&selection.encoder_name);
        result["videoEncoderPreferred"] = json!(video_encoder_name);
        result["videoEncoderFallbacks"] =
            crate::encoder_refusal::fallbacks_json(&selection.rejected);
        result["videoPipeline"] = json!(VideoPipeline::Readback.as_str());
        result["gpuOutputPathUnavailable"] = json!(gpu_output_unavailable);
        result["gpuOutputPathFallback"] = gpu_output_path_fallback;
        result["publish"] = publish_json(metrics.publish);
        result["encoderTeardownFailure"] = json!(teardown_failure);
        result["videoTranscode"] = Value::Null;
        result["yuvTranscodeIneligible"] = json!("only the GPU-resident path transcodes");
        result["inputPolicy"] = json!(input_policy.as_str());
        result["strategy"] = json!("render");
        result["requestedStrategy"] = json!(strategy.as_str());
        result["copyIneligible"] = json!(copy_ineligible);
        result["effectiveRange"] = effective_range_json(effective_range);
        result["color"] = self.color_pipeline_json(project.settings.color);
        result["renderCache"] = match (render_cache, render_cache_unavailable) {
            (Some(cache), _) => cache.finish(),
            (None, Some(reason)) => crate::render_cache::unavailable(&reason),
            (None, None) => Value::Null,
        };
        result["loudness"] = finish_loudness(loudness_report, audio_renderer.as_ref());
        result["videoRateControl"] = video_rate.to_json(&selection);
        result["videoDecodeMode"] = json!(self.decode_policy.as_str());
        result["videoDecodeBackend"] = json!(alpha2_native::hardware_decode_backend());
        result["hardwareDecodeReady"] = json!(hardware_decode);
        result["hardwareDecodeUnavailable"] = json!(self.hardware_decode_unavailable);
        result["videoThreadPolicy"] = json!(codec_thread_policy(video_encoder_hardware));
        result["decoderThreadPolicy"] = json!(decoder_thread_policy(
            hardware_decode,
            !video_encoder_hardware
        ));
        result["videoThreadCount"] = json!(selection.software_threads);
        result["audioCodec"] = json!(has_audio.then(|| audio_codec.as_str()));
        result["audioRateControl"] = if has_audio {
            audio_rate.to_json()
        } else {
            Value::Null
        };
        result["audioEncoder"] = json!(audio_encoder_name);
        result["fps"] = json!(frames_per_second(
            encode_state.completed_video,
            elapsed.as_secs_f64()
        ));
        let graph_after = self.renderer.gpu().map(Renderer::diagnostics);
        metrics.peak_provider_source_bytes = plan.providers.peak_bytes();
        metrics.provider_source_reopens = plan.providers.reopens();
        self.failure
            .decoding()
            .note_decoder_sessions(plan.decoder_sessions, metrics.decoder_session_reopens);
        result["performance"] = export_metrics_json(
            &metrics,
            graph_before.as_ref().zip(graph_after.as_ref()),
            &pipeline_limits,
        );
        metrics.phases.add_json(
            &mut result["performance"],
            elapsed,
            encode_state.completed_video,
        );
        crate::metrics::add_gpu_time_metrics(&mut result["performance"], self.renderer.gpu());
        if let Some(remote) = &self.remote {
            for (name, value) in remote.performance() {
                result["performance"][name] = value;
            }
        }
        // A hardware encoder fed CPU frames copies each to its device inside the driver, where
        // nothing counts it, so the frame bytes are an estimate.
        let estimated = selection.hardware_accelerated;
        if estimated {
            let frames = encode_state.completed_video;
            result["performance"]["encoderInputCopyOperations"] = json!(frames);
            result["performance"]["encoderInputCopyBytes"] =
                json!(frames.saturating_mul(pipeline_limits.packed_bytes_per_frame));
        }
        result["performance"]["encoderInputCopyEstimated"] = json!(estimated);
        if let (Some(before), Some(after)) =
            (cpu_before, self.renderer.cpu().map(CpuRenderer::stats))
        {
            result["performance"]["cpuRenderMs"] = json!(
                std::time::Duration::from_micros(after.render_micros - before.render_micros)
                    .as_secs_f64()
                    * 1_000.0
            );
            result["performance"]["cpuRenderNodes"] = json!(after.nodes - before.nodes);
            result["performance"]["cpuPresentedSources"] =
                json!(after.presented_sources - before.presented_sources);
            result["performance"]["cpuImageHighWaterBytes"] = json!(after.image_high_water_bytes);
        }

        Ok(result)
    }

    /// Refuses a strict-mode run that decoded any frame in software; an open hardware session is
    /// no evidence any frame came from it. Checked before the output is finished.
    #[cfg_attr(
        not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )),
        allow(clippy::unused_self, clippy::unnecessary_wraps)
    )]
    pub(crate) fn refuse_software_frames(
        &self,
        metrics: &ExportMetrics,
    ) -> Result<(), HostPipelineError> {
        #[cfg(test)]
        let software = metrics
            .software_decoded_frames
            .saturating_add(INJECT_SOFTWARE_FRAMES.with(std::cell::Cell::take));
        #[cfg(not(test))]
        let software = metrics.software_decoded_frames;
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        if self.decode_policy.requires_hardware() && software > 0 {
            return Err(HostPipelineError::new(format!(
                "hardware decode is required but {software} of {} video frames decoded in software ({})",
                software.saturating_add(metrics.hardware_decoded_frames),
                fallback_summary(metrics)
            )));
        }
        let _ = software;
        Ok(())
    }

    /// Waits on the GPU work that read the inputs and releases what it held. Returns the decoder
    /// surfaces still parked, or 0 when it failed.
    ///
    /// The file is already in place, so a failure is reported but does not fail the export: a
    /// retry would be refused by the existing output. A device that stopped is retired after the
    /// answer ([`Renderer::gpu_lost`]); a slow one fails the next export's bounded wait.
    pub(crate) fn clean_up_after_output(
        &self,
        output: &Path,
        cleanup: impl FnOnce() -> Result<usize, HostPipelineError>,
    ) -> usize {
        self.failure
            .enter(crate::failure::ExportPhase::Cleanup, None);
        let cleaned = cleanup();
        #[cfg(test)]
        let cleaned = if INJECT_CLEANUP_FAILURE.with(std::cell::Cell::take) {
            cleaned.and(Err(HostPipelineError::gpu_timeout(
                "injected cleanup timeout",
            )))
        } else {
            cleaned
        };
        cleaned.unwrap_or_else(|error| {
            alpha2_os::diagnostic!(
                "alpha2 native export: {} is written; cleaning up after it failed: {}",
                output.display(),
                error.message
            );
            0
        })
    }
}

/// Releases decoder surfaces parked by the last submission, however an export ends.
///
/// Only a later submission drains parked leases, and after the final frame there is none, so the
/// surfaces, budget reservations and pinned `FFmpeg` frames context would otherwise stay until the
/// next export, or forever on a lost device.
struct ParkedLeaseGuard<'a> {
    renderer: Option<&'a Renderer>,
}

impl ParkedLeaseGuard<'_> {
    /// # Errors
    /// Returns an error if the device cannot be polled.
    fn release(&self) -> Result<usize, HostPipelineError> {
        self.renderer.map_or(Ok(0), |renderer| {
            renderer
                .reclaim_external_leases()
                .map_err(HostPipelineError::from_error)
        })
    }
}

impl Drop for ParkedLeaseGuard<'_> {
    fn drop(&mut self) {
        // The success path has already drained; on the error and unwind path a failure here
        // cannot be acted on.
        if self.release().is_err() {
            alpha2_os::diagnostic!(
                "alpha2 native export could not release decoder surfaces at exit"
            );
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Source files a decode plan reopened to read their frame size, on this thread.
    pub(crate) static SOURCE_REPROBES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The most luma samples and, separately, the most decoded bytes (a smaller 10-bit stream may hold
/// more than a larger 8-bit one).
///
/// `conformed` saves reopening every file before the first frame; without it each container is
/// probed here. A source with no size is skipped: its decoder reports the real error later, and the
/// missing size only costs that session the minimum worker count.
pub(crate) fn max_video_source_frames(
    project: &Project,
    assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
    conformed: Option<&HashMap<String, crate::assets::VideoFrameSize>>,
) -> crate::assets::VideoFrameSize {
    project
        .sources
        .iter()
        .filter(|source| source.kind == MediaKind::Video)
        .filter_map(|source| {
            if let Some(conformed) = conformed {
                return conformed.get(source.id.as_str()).copied();
            }
            let path = assets.get(source.id.as_str())?;
            #[cfg(test)]
            SOURCE_REPROBES.with(|count| count.set(count.get() + 1));
            let probed = alpha2_native::probe(path).ok()?;
            crate::assets::VideoFrameSize::of(probed.selected_video_stream()?)
        })
        .fold(
            crate::assets::VideoFrameSize::default(),
            |largest, frames| crate::assets::VideoFrameSize {
                pixels: largest.pixels.max(frames.pixels),
                bytes: largest.bytes.max(frames.bytes),
            },
        )
}

/// The project uses no audible source; the caller's input, like `loudness` without `includeAudio`.
pub(crate) fn loudness_without_audio() -> HostPipelineError {
    HostPipelineError::coded(
        "INVALID_INPUT",
        "loudness normalization needs the export's audio, and no source the project uses is audible",
    )
}

#[cfg(feature = "hwencode")]
fn readback_only_switches(pipeline_enabled: bool) -> Result<(), String> {
    // The capture reads what the readback path packs.
    if configured_frame_capture().is_some() {
        return Err("ALPHA2_EXPORT_FRAMES_Y4M captures the readback path's frames".to_owned());
    }
    // This path always decodes ahead on its worker, so it declines rather than ignore the
    // synchronous comparison switch.
    if !pipeline_enabled {
        return Err(
            "ALPHA2_EXPORT_PIPELINE is off, which runs the readback path's synchronous comparison"
                .to_owned(),
        );
    }
    Ok(())
}

/// The sinks' teardown keeps the transactional contract; this is the part a test can observe.
pub(crate) fn cancelled_export(renderer: Option<&Renderer>, completed: u64) -> HostPipelineError {
    let retired = renderer.map_or(Some(0), |renderer| renderer.reclaim_external_leases().ok());
    alpha2_os::diagnostic!(
        "alpha2 native export stopped after {completed} frames: {} parked decoder surfaces released",
        retired.map_or_else(|| "unknown".to_owned(), |count| count.to_string()),
    );
    HostPipelineError::cancelled(format!("native export was cancelled at frame {completed}"))
}

/// The first pass of a normalized export: mixes the range with `renderer` metering what reaches
/// its limiter, plans the gain, and leaves `renderer` reset with that gain applied and metering
/// its output. Sources are decoded by a pass of their own.
///
/// Returns the export result's `loudness`, which [`finish_loudness`] completes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn normalize_export_audio(
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    project: &alpha2_model::Project,
    assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
    start_sample: i64,
    frames: usize,
    request: LoudnessRequest,
    cancel: &CancelToken,
    audio_window_bytes: crate::memory::ByteBudget,
    decoding: &crate::recovery::ExportDecoding,
) -> Result<Value, HostPipelineError> {
    let mut sources = crate::audio::windowed_audio_sources(
        project,
        assets,
        project.settings.sample_rate,
        audio_window_bytes,
        std::sync::Arc::new(decoding.unreported()),
    )?;
    renderer
        .set_loudness_metering(true)
        .map_err(HostPipelineError::from_error)?;
    crate::audio::settle_mix(renderer, snapshot, &mut sources, start_sample, cancel)?;
    let mut measured = 0_usize;
    while measured < frames {
        crate::heartbeat::request_step(crate::heartbeat::RequestSide::Input, "loudness pass");
        let count = (frames - measured).min(4_096);
        let absolute = start_sample.saturating_add(i64::try_from(measured).unwrap_or(i64::MAX));
        let needs = renderer
            .audio_needs(snapshot, absolute, count)
            .map_err(HostPipelineError::from_error)?;
        sources
            .prepare(&needs, cancel)
            .map_err(crate::audio::window_error)?;
        let status = renderer
            .render(snapshot, absolute, count, &sources, TransportState::Playing)
            .map_err(HostPipelineError::from_error)?;
        if !status.missing_sources.is_empty() {
            return Err(HostPipelineError::missing_input(format!(
                "loudness measurement is missing sources: {:?}",
                status.missing_sources
            )));
        }
        measured += count;
    }
    let report = renderer
        .loudness_report()
        .ok_or_else(|| HostPipelineError::new("the loudness meter was not running"))?;
    renderer
        .set_loudness_metering(false)
        .map_err(HostPipelineError::from_error)?;
    renderer.reset();
    let limiter_threshold = renderer.limiter_threshold();
    let plan = alpha2_audio::LoudnessNormalization::plan(
        &report,
        request.target_lufs,
        request.true_peak_ceiling_dbtp,
        limiter_threshold,
    );
    if let Some(plan) = plan {
        renderer
            .set_normalization_gain_db(plan.gain_db)
            .map_err(HostPipelineError::from_error)?;
    }
    renderer
        .set_output_loudness_metering(true)
        .map_err(HostPipelineError::from_error)?;
    Ok(json!({
        "targetLufs": request.target_lufs,
        "truePeakCeilingDbtp": request.true_peak_ceiling_dbtp,
        "limiterThreshold": limiter_threshold,
        "measured": {
            "integratedLufs": report.integrated_lufs,
            "loudnessRangeLu": report.loudness_range_lu,
            "truePeakDbtp": report.true_peak_dbtp,
            "samplePeakDbfs": report.sample_peak_dbfs,
        },
        // Null when the mix is silent below the absolute gate: nothing to normalize.
        "applied": plan.map(|plan| json!({
            "gainDb": plan.gain_db,
            "integratedLufs": plan.integrated_lufs,
            "truePeakDbtp": plan.true_peak_dbtp,
            "peakLimited": plan.peak_limited,
            "limiterLimited": plan.limiter_limited,
        })),
        "output": Value::Null,
    }))
}

/// Adds `output`, measured after the master limiter from what the encoder was given (for a copy,
/// the feed's renderer). `null` without a request.
pub(crate) fn finish_loudness(report: Option<Value>, renderer: Option<&AudioRenderer>) -> Value {
    let Some(mut report) = report else {
        return Value::Null;
    };
    report["output"] = renderer
        .and_then(AudioRenderer::output_loudness_report)
        .map_or(Value::Null, |output| {
            json!({
                "integratedLufs": output.integrated_lufs,
                "loudnessRangeLu": output.loudness_range_lu,
                "truePeakDbtp": output.true_peak_dbtp,
                "samplePeakDbfs": output.sample_peak_dbfs,
            })
        });
    report
}

#[cfg(test)]
thread_local! {
    /// Makes the next cleanup after a published output on this thread fail like a GPU wait timeout.
    pub static INJECT_CLEANUP_FAILURE: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    pub static CAPTURE_ENCODED_AUDIO: std::cell::RefCell<Option<Vec<alpha2_media::AudioBlock>>> =
        const { std::cell::RefCell::new(None) };
    /// Counts this many more software-decoded frames in the next export's strict-mode check.
    pub static INJECT_SOFTWARE_FRAMES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Makes the next readback export on this thread spend this long on each video frame before
    /// handing it to the encoder, as a slow render would.
    pub static INJECT_SLOW_RENDER: std::cell::Cell<Option<std::time::Duration>> =
        const { std::cell::Cell::new(None) };
}

/// Joins the encode worker after it reported `Finished`, when the output is in place. A failure
/// now (a teardown that stalls or panics) is reported and does not fail the export; a worker left
/// running still retires the host.
pub(crate) fn encoder_teardown(worker: &mut EncodeWorker, output: &Path) -> Option<String> {
    let error = worker.join_success().err()?;
    let message = error.message;
    alpha2_os::diagnostic!(
        "alpha2 native export: {} is written; the encoder's teardown failed: {message}",
        output.display()
    );
    Some(message)
}
