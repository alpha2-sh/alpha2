use crate::renderer_backend::RendererBackend;
use alpha2_render::CpuRenderer;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::assets::{
    HardwareVideoDecode, ProxyRequest, RequestMedia, ResolvedMedia, blocking_summary,
};
use crate::capture::FrameCapture;
use crate::config::configured_frame_capture;
use crate::config::{
    ResolvedAudioRate, VideoDecodePolicy, codec_thread_policy, configured_cancel_at_frame,
    configured_decode_lookahead, configured_encode_channel_depth, configured_frame_depth,
    configured_pipeline_enabled, decoder_thread_policy, resolve_video_rate_control,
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
use crate::protocol::EffectRequest;
use crate::protocol::LoudnessRequest;
use crate::protocol::{
    AudioQualityRequest, HostError, RateRequest, Request, ResolvedFormat, VideoQualityRequest,
    codec_capabilities_json, decode_capabilities_json,
};
use crate::render_cache::BakedFrame;
use crate::request_inputs::RequestInputs;
use crate::trace::{AudioBlockTrace, ExportTrace, VideoFrameTrace};
use crate::{MAX_PENDING_MEDIA_EVENTS, WORKER_RETRY_INTERVAL};
use alpha2_assets::MediaPurpose;
use alpha2_audio::TransportState;
use alpha2_engine::{
    AudioRenderer, EngineProject, ExportStep, ExportStepTimings, Exporter, FrameProvider,
    FramesWithText, QualityProfile, TextTextures,
};
use alpha2_gpu::CapabilityTier;
use alpha2_host_media::remote::SourceLocation;
use alpha2_media::{CancelToken, EncodeEvent};
use alpha2_model::{MediaFingerprint, MediaKind, Project};
use alpha2_native::{
    AvEncodeConfig, ExistingOutput, NativeAvEncodeSink, NativeVideoCodec, NativeVideoEncodeSink,
    OutputTarget, VideoEncodeConfig, codec_capabilities, ffmpeg_runtime_identity,
};
#[cfg(all(target_os = "windows", feature = "hwdevice"))]
use alpha2_native_gpu::SharedD3D12Context;
#[cfg(all(target_os = "macos", feature = "hwdevice"))]
use alpha2_native_gpu::SharedMetalContext;
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
use alpha2_native_gpu::SharedVulkanContext;
use alpha2_render::{EffectId, Lut3dData, RenderSize, Renderer, builtin_catalog};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};
use serde_json::{Value, json};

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

/// Why registering a runtime effect the request defined failed, when it did.
pub struct RuntimeEffect {
    rejected: Option<String>,
}

const CPU_RUNTIME_EFFECT: &str = "the CPU renderer runs no runtime WGSL effects";

/// One renderer on one device, shared by every request the host runs.
pub struct HostDevice {
    pub renderer: crate::renderer_backend::RendererBackend,
    /// Set when `auto` found no hardware GPU or the GPU host could not start.
    pub renderer_reason: Option<String>,
    pub builtin_effects: HashSet<(String, u32)>,
    pub decode_policy: VideoDecodePolicy,
    /// Why `auto` decode runs in software, reported with every export.
    pub hardware_decode_unavailable: Option<String>,
    /// Cloned into each request, since `FFmpeg`'s device reference is not shared between threads.
    #[cfg(all(target_os = "linux", feature = "hwdevice"))]
    shared_vulkan: std::sync::Mutex<Option<SharedVulkanContext>>,
    #[cfg(all(target_os = "macos", feature = "hwdevice"))]
    shared_metal: std::sync::Mutex<Option<SharedMetalContext>>,
    #[cfg(all(target_os = "windows", feature = "hwdevice"))]
    shared_d3d12: std::sync::Mutex<Option<SharedD3D12Context>>,
    pub encode_adapters: crate::adapter_choice::EncodeAdapterNotes,
    /// `None` on a host that renders on the CPU.
    pub adapter_choice: Option<crate::adapter_choice::AdapterChoiceReport>,
    pub gpu_log: std::sync::Arc<alpha2_gpu::GpuDiagnosticLog>,
    /// Request contexts alive on this device.
    requests: std::sync::atomic::AtomicUsize,
    /// The result-cache budget each rendering request asked for, by its cache scope; the
    /// renderer's budget is their sum.
    cache_budgets: std::sync::Mutex<HashMap<u64, u64>>,
    reported_texture_budget: std::sync::Mutex<Option<(u64, u64)>>,
    /// Runtime effects and effect resources, held by the requests that use them.
    pub(crate) registrations: crate::registrations::Registrations,
    /// Blocks this device's drop forever when a test asks, as on a device that never goes idle.
    #[cfg(test)]
    _drop_stall: crate::teardown::injected::DropStall,
}

/// One request's state over a shared [`HostDevice`], which it dereferences to. Per-export state
/// is set when an export begins and cleared when it ends.
pub struct Host {
    device: std::sync::Arc<HostDevice>,
    #[cfg(all(target_os = "linux", feature = "hwdevice"))]
    pub shared_vulkan: Option<SharedVulkanContext>,
    #[cfg(all(target_os = "macos", feature = "hwdevice"))]
    pub shared_metal: Option<SharedMetalContext>,
    #[cfg(all(target_os = "windows", feature = "hwdevice"))]
    pub shared_d3d12: Option<SharedD3D12Context>,
    /// The runtime effects this request defined, as [`Host::register_request_effects`] took them.
    pub runtime_effects: HashMap<(String, u32), RuntimeEffect>,
    /// What this request holds of [`HostDevice::registrations`].
    held: Vec<crate::registrations::Key>,
    /// Behind a lock because export stages borrow the host from several threads; only the render
    /// loop takes it.
    pub texts: std::sync::Mutex<TextTextures>,
    pub provider_files: alpha2_host_pipeline::providers::ProviderFiles,
    /// The current request's remote sources, read until it ends.
    pub remote: Option<crate::remote_media::RemoteInputs>,
    /// As the current export's conform probed them; `None` when not conformed here, so the decode
    /// plan probes the files itself.
    pub conformed_video_frames: Option<HashMap<String, crate::assets::VideoFrameSize>>,
    /// Set by [`Self::admit_render`].
    pub largest_video_frames: std::sync::Mutex<Option<crate::assets::VideoFrameSize>>,
    pub render_cache: Option<(crate::render_cache::RenderCacheRequest, [u8; 32])>,
    pub input_policy: crate::config::VideoInputPolicy,
    pub strategy: crate::config::ExportStrategy,
    pub failure: crate::failure::FailureContext,
    pub memory: crate::memory::MemoryPolicy,
    /// What the response to the current request carries besides its header.
    pub reply_attachments: Vec<alpha2_host_protocol::host_frames::Attachment>,
    /// The current request's result-cache scope, new at each [`Self::begin_request`].
    pub(crate) cache_scope: u64,
}

impl std::ops::Deref for Host {
    type Target = HostDevice;

    fn deref(&self) -> &HostDevice {
        &self.device
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.device.registrations.release(&self.held);
        self.release_result_cache();
        let before = self
            .device
            .requests
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        // The last request out leaves an idle host holding no frames: nothing carries over to the
        // next request, which would release it at its start anyway.
        if before == 1 {
            self.device.renderer.clear_result_cache();
            self.device.renderer.release_idle_memory();
        }
    }
}

struct ExportRequestFacts<'a> {
    project: &'a str,
    assets: &'a HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
    start_ticks: i64,
    end_ticks: i64,
    frame_rate: RateRequest,
    include_audio: bool,
    media: crate::protocol::ExportMedia,
    video_codec: NativeVideoCodec,
    video_encoder: Option<&'a str>,
    input_policy: crate::config::VideoInputPolicy,
}

/// Only the canvas size is parsed; the rest of the document is skipped.
#[derive(serde::Deserialize)]
struct ProjectCanvas {
    settings: CanvasSize,
}

#[derive(serde::Deserialize)]
struct CanvasSize {
    width: u64,
    height: u64,
}

#[cfg(feature = "hwdevice")]
fn clone_shared<T: Clone>(shared: &std::sync::Mutex<Option<T>>) -> Option<T> {
    shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn hex_digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    use std::fmt::Write as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Includes the DX12 shader compiler, since DXC and FXC compile one pipeline to different bytes.
pub(crate) fn add_adapter_identity(
    identity: &mut crate::render_cache::SnapshotIdentity,
    adapter: &crate::renderer_backend::AdapterIdentity,
) {
    for (label, value) in [
        ("adapter", &adapter.name),
        ("backend", &adapter.backend),
        ("driver", &adapter.driver),
        ("driver-info", &adapter.driver_info),
        ("shader-compiler", &adapter.shader_compiler),
    ] {
        identity.add(label, value.as_bytes());
    }
}

impl Host {
    /// A new request's context on `device`.
    pub fn for_request(device: std::sync::Arc<HostDevice>) -> Self {
        device
            .requests
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        #[cfg(all(target_os = "linux", feature = "hwdevice"))]
        let shared_vulkan = clone_shared(&device.shared_vulkan);
        #[cfg(all(target_os = "macos", feature = "hwdevice"))]
        let shared_metal = clone_shared(&device.shared_metal);
        #[cfg(all(target_os = "windows", feature = "hwdevice"))]
        let shared_d3d12 = clone_shared(&device.shared_d3d12);
        Self {
            device,
            #[cfg(all(target_os = "linux", feature = "hwdevice"))]
            shared_vulkan,
            #[cfg(all(target_os = "macos", feature = "hwdevice"))]
            shared_metal,
            #[cfg(all(target_os = "windows", feature = "hwdevice"))]
            shared_d3d12,
            runtime_effects: HashMap::new(),
            held: Vec::new(),
            texts: std::sync::Mutex::new(TextTextures::new()),
            provider_files: alpha2_host_pipeline::providers::ProviderFiles::default(),
            remote: None,
            conformed_video_frames: None,
            largest_video_frames: std::sync::Mutex::new(None),
            render_cache: None,
            input_policy: crate::config::VideoInputPolicy::Auto,
            strategy: crate::config::ExportStrategy::Render,
            failure: crate::failure::FailureContext::default(),
            memory: crate::memory::MemoryPolicy::default(),
            reply_attachments: Vec::new(),
            cache_scope: crate::frames::next_cache_scope(),
        }
    }

    pub fn device(&self) -> &std::sync::Arc<HostDevice> {
        &self.device
    }

    /// For setting up the device before a second request shares it.
    ///
    /// # Panics
    /// When another request context holds the device.
    pub fn device_mut(&mut self) -> &mut HostDevice {
        std::sync::Arc::get_mut(&mut self.device)
            .expect("the device is set up before another request shares it")
    }

    #[cfg(not(any(
        all(target_os = "linux", feature = "hwdevice"),
        all(target_os = "macos", feature = "hwdevice"),
        all(target_os = "windows", feature = "hwdevice")
    )))]
    pub fn new(
        renderer: Renderer,
        registered: HashSet<(String, u32)>,
        decode_policy: VideoDecodePolicy,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: crate::renderer_backend::RendererBackend::Gpu(Box::new(renderer)),
            renderer_reason: None,
            builtin_effects: registered,
            decode_policy,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            #[cfg(all(target_os = "linux", feature = "hwdevice"))]
            shared_vulkan: std::sync::Mutex::new(None),
            #[cfg(all(target_os = "macos", feature = "hwdevice"))]
            shared_metal: std::sync::Mutex::new(None),
            #[cfg(all(target_os = "windows", feature = "hwdevice"))]
            shared_d3d12: std::sync::Mutex::new(None),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
        }))
    }

    #[cfg(all(target_os = "macos", feature = "hwdevice"))]
    pub fn new_with_metal(
        renderer: Renderer,
        registered: HashSet<(String, u32)>,
        shared_metal: Option<SharedMetalContext>,
        decode_policy: VideoDecodePolicy,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: crate::renderer_backend::RendererBackend::Gpu(Box::new(renderer)),
            renderer_reason: None,
            builtin_effects: registered,
            decode_policy,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            shared_metal: std::sync::Mutex::new(shared_metal),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
        }))
    }

    #[cfg(all(target_os = "windows", feature = "hwdevice"))]
    pub fn new_with_d3d12(
        renderer: Renderer,
        registered: HashSet<(String, u32)>,
        shared_d3d12: Option<SharedD3D12Context>,
        decode_policy: VideoDecodePolicy,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: crate::renderer_backend::RendererBackend::Gpu(Box::new(renderer)),
            renderer_reason: None,
            builtin_effects: registered,
            decode_policy,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            shared_d3d12: std::sync::Mutex::new(shared_d3d12),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
        }))
    }

    #[cfg(all(target_os = "linux", feature = "hwdevice"))]
    pub fn new_with_vulkan(
        renderer: Renderer,
        registered: HashSet<(String, u32)>,
        shared_vulkan: Option<SharedVulkanContext>,
        decode_policy: VideoDecodePolicy,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: crate::renderer_backend::RendererBackend::Gpu(Box::new(renderer)),
            renderer_reason: None,
            builtin_effects: registered,
            decode_policy,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            shared_vulkan: std::sync::Mutex::new(shared_vulkan),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
        }))
    }

    fn decode_capabilities(&self) -> Value {
        #[cfg(all(target_os = "linux", feature = "hwdecode"))]
        let decode = self.decode_vulkan();
        #[cfg(all(target_os = "linux", feature = "hwdecode"))]
        let (ready, ten_bit, device_codecs) = (
            decode.is_some(),
            decode
                .as_ref()
                .is_some_and(SharedVulkanContext::supports_ten_bit),
            decode.as_ref().map(SharedVulkanContext::decode_codecs),
        );
        #[cfg(all(target_os = "macos", feature = "hwdecode"))]
        let decode = self.decode_metal();
        #[cfg(all(target_os = "macos", feature = "hwdecode"))]
        let (ready, ten_bit, device_codecs) = (
            decode.is_some(),
            decode
                .as_ref()
                .is_some_and(SharedMetalContext::supports_ten_bit),
            decode.as_ref().map(SharedMetalContext::decode_codecs),
        );
        #[cfg(all(target_os = "windows", feature = "hwdecode"))]
        let decode = self.decode_d3d12();
        #[cfg(all(target_os = "windows", feature = "hwdecode"))]
        let (ready, ten_bit, device_codecs) = (
            decode.is_some(),
            decode
                .as_ref()
                .is_some_and(SharedD3D12Context::supports_ten_bit),
            // D3D12VA checks each stream's profile when its decoder opens.
            None,
        );
        #[cfg(not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )))]
        let (ready, ten_bit, device_codecs) = (false, false, None);
        let mut capabilities =
            decode_capabilities_json(self.decode_policy.as_str(), ready, ten_bit, device_codecs);
        capabilities["hardwareUnavailable"] = json!(self.hardware_decode_unavailable);
        capabilities
    }

    /// `capabilities.encode.video` lists only encoders the software sinks can feed, so encoders
    /// such as `h264_vulkan` that take GPU frames only are described here instead, including the
    /// device-imposed minimum coded extent below which an export falls back to readback.
    #[cfg_attr(not(feature = "hwencode"), allow(clippy::unused_self))]
    fn gpu_output_path(&self) -> Value {
        #[cfg(feature = "hwencode")]
        let capability = self.gpu_output_capability();
        #[cfg(not(feature = "hwencode"))]
        let capability: Result<std::convert::Infallible, String> =
            Err("this host was built without hardware encode".to_owned());
        match capability {
            #[cfg(feature = "hwencode")]
            Ok(capability) => json!({
                "available": true,
                "reason": Value::Null,
                "backend": capability.backend.as_str(),
                "encoder": capability.encoder,
                "videoCodec": capability.codec.as_str(),
                // `gpu-copy` renders into the backend's planes and copies them into the encoder's
                // surface; `direct-target` renders into the encoder's surface itself.
                "inputLayout": capability.input_layout.as_str(),
                "inputHandoff": capability.handoff.as_str(),
                // Whether pinning this encoder asks for the GPU path. `h264_vulkan` takes Vulkan
                // frames only; `h264_videotoolbox` is also a readback-path encoder.
                "gpuInputOnly": capability.gpu_input_only,
                "sharesRendererDevice": capability.shares_renderer_device,
                "minimumWidth": capability.minimum.0,
                "minimumHeight": capability.minimum.1,
                "maximumWidth": capability.maximum.0,
                "maximumHeight": capability.maximum.1,
                // The limits apply to the coded extent: the output size aligned up to this.
                "widthAlignment": capability.granularity.0,
                "heightAlignment": capability.granularity.1,
                // B pictures need a non-zero L0-for-B or L1 reference count; `disabled` rate
                // control is constant QP. Null where the encoder, such as VideoToolbox, does not
                // report its reference structure.
                "maxPPictureL0References": capability.max_p_picture_l0_references,
                "maxBPictureL0References": capability.max_b_picture_l0_references,
                "maxL1References": capability.max_l1_references,
                "rateControlModes": capability.rate_control_modes,
                // Plane-texture pairs and surfaces still held after release, besides leased ones;
                // `ALPHA2_EXPORT_IN_FLIGHT_BYTES` has to hold both.
                "planeRingSlots": capability.plane_ring_slots,
                "retainedSurfaces": capability.retained_surfaces(),
                // 4:2:0 has no odd chroma plane, and the path refuses rather than rounding.
                "requiresEvenDimensions": true,
                // Every codec the path takes on this device; the fields above describe the first.
                "codecs": self
                    .gpu_output_codecs()
                    .iter()
                    .map(|capability| json!({
                        "videoCodec": capability.codec.as_str(),
                        "encoder": capability.encoder,
                        "minimumWidth": capability.minimum.0,
                        "minimumHeight": capability.minimum.1,
                        "maximumWidth": capability.maximum.0,
                        "maximumHeight": capability.maximum.1,
                        "widthAlignment": capability.granularity.0,
                        "heightAlignment": capability.granularity.1,
                        "maxPPictureL0References": capability.max_p_picture_l0_references,
                        "maxBPictureL0References": capability.max_b_picture_l0_references,
                        "maxL1References": capability.max_l1_references,
                        "rateControlModes": capability.rate_control_modes,
                    }))
                    .collect::<Vec<_>>(),
            }),
            Err(reason) => json!({
                "available": false,
                "reason": reason,
                "backend": Value::Null,
                "encoder": Value::Null,
                "videoCodec": Value::Null,
                "inputLayout": Value::Null,
                "inputHandoff": Value::Null,
                "gpuInputOnly": Value::Null,
                "sharesRendererDevice": Value::Null,
                "minimumWidth": Value::Null,
                "minimumHeight": Value::Null,
                "maximumWidth": Value::Null,
                "maximumHeight": Value::Null,
                "widthAlignment": Value::Null,
                "heightAlignment": Value::Null,
                "planeRingSlots": Value::Null,
                "retainedSurfaces": Value::Null,
                "requiresEvenDimensions": true,
                "codecs": [],
            }),
        }
    }

    /// `reason` says why the CPU was chosen, as results and capabilities report.
    pub fn new_cpu(
        renderer: alpha2_render::CpuRenderer,
        registered: HashSet<(String, u32)>,
        reason: String,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: RendererBackend::Cpu(Box::new(renderer)),
            renderer_reason: Some(reason),
            builtin_effects: registered,
            decode_policy: VideoDecodePolicy::Software,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            #[cfg(all(target_os = "linux", feature = "hwdevice"))]
            shared_vulkan: std::sync::Mutex::new(None),
            #[cfg(all(target_os = "macos", feature = "hwdevice"))]
            shared_metal: std::sync::Mutex::new(None),
            #[cfg(all(target_os = "windows", feature = "hwdevice"))]
            shared_d3d12: std::sync::Mutex::new(None),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
        }))
    }

    pub(crate) fn gpu_renderer(&self) -> &Renderer {
        self.renderer
            .gpu()
            .expect("a GPU-only path runs only on a host that draws with a GPU")
    }

    pub fn capability_report(&self) -> alpha2_engine::CapabilityReport {
        let mut encode = codec_capabilities_json();
        let gpu_output_path = self.gpu_output_path();
        encode["h264"] = crate::protocol::h264_status_json(&encode["video"], &gpu_output_path);
        encode["gpuOutputPath"] = gpu_output_path;
        let mut report = match &self.renderer {
            RendererBackend::Gpu(renderer) => {
                alpha2_engine::CapabilityReport::new(alpha2_engine::Runtime::Native, renderer)
            }
            RendererBackend::Cpu(renderer) => {
                alpha2_engine::CapabilityReport::cpu(alpha2_engine::Runtime::Native, renderer)
            }
        };
        report.gpu.shader_compiler =
            crate::renderer_backend::describe_shader_compiler(&report.gpu.shader_compiler);
        report.decode = self.decode_capabilities();
        report.encode = encode;
        report.adapters = self
            .adapter_choice
            .as_ref()
            .map_or(Value::Null, crate::adapter_choice::adapter_choice_json);
        let process = crate::failure::process_memory_json();
        report.memory = json!({
            "capacity": process["capacity"],
            "process": {
                "residentBytes": process["residentBytes"],
                "peakResidentBytes": process["peakResidentBytes"],
                "footprintBytes": process["footprintBytes"],
                "peakFootprintBytes": process["peakFootprintBytes"],
            },
        });
        let cpu = self.renderer.cpu().is_some();
        let ten_bit = self.renderer.intermediate_format() == wgpu::TextureFormat::Rgba16Float;
        report.features.insert(
            "output.tenBit".to_owned(),
            if ten_bit {
                alpha2_engine::Feature::available()
            } else {
                alpha2_engine::Feature::unavailable(
                    "10-bit output needs the rgba16float intermediate; this renderer stores 8 bits",
                )
            },
        );
        report.features.insert(
            "renderer.gpu".to_owned(),
            if cpu {
                alpha2_engine::Feature::unavailable(
                    self.renderer_reason
                        .clone()
                        .unwrap_or_else(|| "this host renders on the CPU".to_owned()),
                )
            } else {
                alpha2_engine::Feature::available()
            },
        );
        report.features.insert(
            "renderer.cpu".to_owned(),
            if cpu {
                alpha2_engine::Feature::available()
            } else {
                alpha2_engine::Feature::unavailable(
                    "this host renders on a GPU; start it with --renderer cpu (ALPHA2_RENDERER=cpu) to render on the CPU",
                )
            },
        );
        // Runtime effects are WGSL, which the CPU renderer cannot run; every built-in it can.
        report.features.insert(
            "effects.runtime".to_owned(),
            if cpu {
                alpha2_engine::Feature::unavailable(CPU_RUNTIME_EFFECT)
            } else {
                alpha2_engine::Feature::available()
            },
        );
        report.features.extend(extension_features());
        report
            .with_feature("conform", alpha2_engine::Feature::available())
            .with_feature("frames.following", alpha2_engine::Feature::available())
            .with_feature(
                "proxyGeneration",
                alpha2_engine::Feature::unavailable(
                    "native hosts read proxies they are given; they do not make them",
                ),
            )
    }

    /// A panic while handling a request fails that request with `INTERNAL`; the unwind has dropped
    /// what it held (decoders, encoders, partial output). `serve` then retires the host
    /// ([`crate::failure::caught_panic_message`]).
    pub fn handle(
        &mut self,
        request: Request,
        progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostError> {
        let export = matches!(request, Request::Export(_) | Request::Still(_));
        let result = match catch_unwind(AssertUnwindSafe(|| self.handle_request(request, progress)))
        {
            Ok(result) => result,
            Err(payload) => {
                let error = HostError::new(
                    "INTERNAL",
                    format!(
                        "the host panicked handling the request: {}",
                        crate::failure::caught_panic_message(&*payload)
                    ),
                );
                if !export {
                    return Err(error);
                }
                let error = self.attach_failure(error, None);
                self.end_export();
                Err(error)
            }
        };
        if export && self.alone() {
            // Frame buffers help only within one request, so an idle host holds none.
            self.renderer.release_frame_buffers();
        }
        result
    }

    fn handle_request(
        &mut self,
        request: Request,
        progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostError> {
        match request {
            Request::Capabilities { .. } => {
                let mut result = self.response_metadata(0.0);
                result["status"] = json!("ready");
                result["capabilities"] = json!(self.capability_report());
                result["effectCatalog"] = builtin_catalog();
                Ok(result)
            }
            Request::Conform(request) => conform_answer(request, self.decode_policy),
            Request::Export(export) => self.handle_export(*export, progress),
            Request::Still(still) => self.handle_still(*still),
            Request::Compose(compose) => crate::compose_request::answer(&compose),
            Request::Edit(edit) => crate::compose_request::answer_edit(&edit),
            Request::Diagnose(diagnose) => crate::diagnose_request::answer(&diagnose),
            Request::Extract(_) => Err(HostError::new(
                "INTERNAL",
                "an extract request runs on its own worker",
            )),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_export(
        &mut self,
        request: crate::protocol::ExportRequest,
        progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostError> {
        // Resolved again: the request was checked when it was parsed.
        let format = request.format()?;
        let crate::protocol::ExportRequest {
            project,
            assets,
            proxies,
            frames,
            resources,
            media,
            effect_assets,
            font_files,
            effects,
            start_ticks,
            end_ticks,
            frame_rate,
            include_audio,
            video_encoder,
            video_quality,
            audio_quality,
            loudness,
            render_cache,
            input_policy,
            strategy,
            memory,
            output,
            overwrite,
            remote_content_hash,
            stems,
            ..
        } = request;
        let output = OutputTarget {
            path: output,
            existing: existing_output(overwrite),
        };
        let stem_outputs = stems
            .iter()
            .map(|stem| stem.output.as_path())
            .collect::<Vec<_>>();
        let outputs = std::iter::once(output.path.as_path())
            .chain(stem_outputs)
            .collect::<Vec<_>>();
        let project = project.text();
        self.begin_export(
            &ExportRequestFacts {
                project,
                assets: &assets,
                start_ticks,
                end_ticks,
                frame_rate,
                include_audio,
                media,
                video_codec: format.video,
                video_encoder: video_encoder.as_deref(),
                input_policy,
            },
            memory,
        )?;
        let PreparedRequest {
            resolved,
            selections,
            released,
            provider_files,
        } = self.prepare_request(
            project,
            &RequestInputs {
                assets: &assets,
                proxies: &proxies,
                frames: &frames,
                resources: &resources,
                effect_assets: &effect_assets,
                font_files: &font_files,
                remote_content_hash,
            },
            media,
            &outputs,
        )?;
        self.input_policy = input_policy;
        self.strategy = strategy;
        let render_cache_unavailable = render_cache.and_then(|request| {
            self.open_render_cache(
                request,
                project,
                &resolved.paths,
                &provider_files,
                &effect_assets,
                &font_files,
                &effects,
            )
        });
        self.provider_files = provider_files;
        let stems_cancel = crate::termination::export_cancel();
        let exported = self
            .render_stems(
                project,
                &resolved.paths,
                (start_ticks, end_ticks, frame_rate),
                stems,
                audio_quality,
                output.existing,
                &stems_cancel,
            )
            .and_then(|stems| Ok((stems, self.set_fonts(&font_files)?)))
            .and_then(|(mut stems, fonts)| {
                // An SVG's text draws with these bytes, so no provider open reads a font file.
                self.provider_files.fonts = fonts;
                self.export(
                    project,
                    &resolved.paths,
                    &effect_assets,
                    effects,
                    start_ticks,
                    end_ticks,
                    frame_rate,
                    include_audio,
                    format,
                    video_encoder.as_deref(),
                    video_quality,
                    audio_quality,
                    loudness,
                    &output,
                    progress,
                )
                .and_then(|mut result| {
                    stems.publish(&stems_cancel, std::slice::from_ref(&output.path))?;
                    result["stems"] = stems.to_json();
                    Ok(result)
                })
            })
            .map(|mut result| {
                result["media"] = Value::Object(selections);
                result["memoryPolicy"] = self.memory.to_json();
                result["idleBytesReleasedAtStart"] = json!(released);
                let (diagnostics, omitted) = self.failure.provider_diagnostics();
                result["providerDiagnostics"] = diagnostics;
                result["providerDiagnosticsOmitted"] = json!(omitted);
                result["decodeDiagnostics"] = self.failure.decode_diagnostics();
                if let Some(reason) = &render_cache_unavailable {
                    result["renderCache"] = crate::render_cache::unavailable(reason);
                }
                result
            });
        self.end_export();
        exported.map_err(|error| {
            let position = error.phase();
            let error = crate::termination::cancelled_by_request_or_termination(error);
            let error = crate::remote_media::name_source(HostError::from(error), &assets);
            self.attach_failure(error, position)
        })
    }

    /// Setup shared by `export` and `still`: refuses an output that is an input, conforms the
    /// media, checks provider files, and releases what the renderer keeps only for reuse.
    fn prepare_request(
        &mut self,
        project: &str,
        inputs: &RequestInputs<'_>,
        media: crate::protocol::ExportMedia,
        outputs: &[&Path],
    ) -> Result<PreparedRequest, HostError> {
        self.remote = crate::remote_media::RemoteInputs::for_request(
            inputs.assets,
            inputs.resources,
            self.memory.remote_cache_bytes(),
            inputs.remote_content_hash,
        )
        .map_err(|error| self.attach_failure(error, None))?;
        for output in outputs {
            inputs
                .refuse_output(output)
                .map_err(|error| self.attach_failure(error, None))?;
        }
        let resolved =
            self.conform_export(project, inputs.assets, inputs.proxies, inputs.frames, media)?;
        Project::from_json(project)
            .map_err(HostPipelineError::from_error)
            .and_then(|parsed| crate::providers::check_resources(&parsed, inputs.resources))
            .map_err(|error| self.attach_failure(HostError::from(error), None))?;
        let selections = media_selections(&resolved.report);
        // A resident host's last request must not crowd this one; a running one keeps its pools.
        let released = if self.alone() {
            self.renderer
                .release_idle_memory()
                .saturating_add(self.release_idle_decode_copies())
        } else {
            0
        };
        let provider_files = alpha2_host_pipeline::providers::ProviderFiles {
            originals: resolved.paths.clone(),
            frames: inputs.frames.clone(),
            fonts: Vec::new(),
            resources: self
                .resource_locations(inputs.resources)
                .map_err(|error| self.attach_failure(error, None))?,
        };
        self.conformed_video_frames = Some(resolved.video_frames.clone());
        Ok(PreparedRequest {
            resolved,
            selections,
            released,
            provider_files,
        })
    }

    fn handle_still(&mut self, request: crate::protocol::StillRequest) -> Result<Value, HostError> {
        let crate::protocol::StillRequest {
            project,
            assets,
            proxies,
            frames,
            resources,
            media,
            effect_assets,
            font_files,
            effects,
            size,
            stills,
            overwrite,
            alpha,
            remote_content_hash,
            ..
        } = request;
        let project = still_project(project.text(), size)?;
        self.begin_request(crate::memory::MemoryRequest::default(), None)?;
        let outputs = stills
            .iter()
            .filter_map(|still| still.output.as_deref())
            .collect::<Vec<_>>();
        let PreparedRequest {
            resolved,
            selections,
            released,
            provider_files,
        } = self.prepare_request(
            &project,
            &RequestInputs {
                assets: &assets,
                proxies: &proxies,
                frames: &frames,
                resources: &resources,
                effect_assets: &effect_assets,
                font_files: &font_files,
                remote_content_hash,
            },
            media,
            &outputs,
        )?;
        self.provider_files = provider_files;
        let rendered = self
            .set_fonts(&font_files)
            .and_then(|fonts| {
                self.provider_files.fonts = fonts;
                self.render_stills(
                    &project,
                    &resolved.paths,
                    &effect_assets,
                    effects,
                    &stills,
                    alpha,
                    existing_output(overwrite),
                )
            })
            .map(|mut result| {
                result["media"] = Value::Object(selections);
                result["idleBytesReleasedAtStart"] = json!(released);
                result["decodeDiagnostics"] = self.failure.decode_diagnostics();
                result
            });
        self.end_export();
        rendered.map_err(|error| {
            HostError::from(crate::termination::cancelled_by_request_or_termination(
                error,
            ))
        })
    }

    /// Conforms an extract request's media and loads its fonts: the path each source reads, and
    /// the conformed original fingerprint of `source` for `made_from`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn extract_media(
        &mut self,
        project: &str,
        assets: &HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
        proxies: &HashMap<String, Vec<ProxyRequest>>,
        frames: &HashMap<String, Vec<Option<PathBuf>>>,
        resources: &HashMap<String, HashMap<String, alpha2_host_protocol::requests::MediaLocation>>,
        effect_assets: &HashMap<String, PathBuf>,
        font_files: &[PathBuf],
        media: crate::protocol::ExportMedia,
        source: Option<&alpha2_media::SourceId>,
        remote_content_hash: alpha2_host_protocol::requests::RemoteContentHash,
    ) -> Result<
        (
            HashMap<String, alpha2_host_media::remote::SourceLocation>,
            Option<MediaFingerprint>,
        ),
        HostError,
    > {
        self.begin_request(crate::memory::MemoryRequest::default(), None)?;
        // A source extraction reads its one source, placed on the timeline or not.
        if let Some(source) = source {
            self.remote = crate::remote_media::RemoteInputs::for_request(
                assets,
                resources,
                self.memory.remote_cache_bytes(),
                remote_content_hash,
            )?;
            let resolved = request_media(
                project,
                assets,
                proxies,
                frames,
                media.purpose(),
                &self.hardware_video_decode(),
                Some(source),
                self.remote.as_ref(),
            )?;
            if !resolved.report.ready {
                return Err(
                    HostError::new("CONFORM_FAILED", blocking_summary(&resolved.report))
                        .with_details(json!(resolved.report)),
                );
            }
            let original = crate::extract_request::original_fingerprint(&resolved.catalog, source);
            return Ok((resolved.paths, original));
        }
        let PreparedRequest {
            resolved,
            provider_files,
            ..
        } = self.prepare_request(
            project,
            &RequestInputs {
                assets,
                proxies,
                frames,
                resources,
                effect_assets,
                font_files,
                remote_content_hash,
            },
            media,
            &[],
        )?;
        self.provider_files = provider_files;
        let fonts = self.set_fonts(font_files).map_err(HostError::from)?;
        self.provider_files.fonts = fonts;
        Ok((resolved.paths, None))
    }

    /// Ends what [`Self::extract_media`] began.
    pub(crate) fn end_extract(&mut self) {
        self.end_export();
    }

    /// A cache this host cannot key is not used; the returned reason is what the result reports.
    #[allow(clippy::too_many_arguments)]
    fn open_render_cache(
        &mut self,
        request: crate::render_cache::RenderCacheRequest,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        providers: &alpha2_host_pipeline::providers::ProviderFiles,
        effect_assets: &HashMap<String, PathBuf>,
        font_files: &[PathBuf],
        effects: &[EffectRequest],
    ) -> Option<String> {
        match self.render_cache_identity(
            project,
            assets,
            providers,
            effect_assets,
            font_files,
            effects,
        ) {
            Ok(identity) => {
                self.render_cache = Some((request, identity));
                None
            }
            Err(reason) => {
                alpha2_os::diagnostic!("alpha2 native export: render cache unused ({reason})");
                Some(reason)
            }
        }
    }

    /// Each resource's location: a file, or a remote object probed now.
    fn resource_locations(
        &self,
        resources: &HashMap<String, HashMap<String, alpha2_host_protocol::requests::MediaLocation>>,
    ) -> Result<HashMap<String, HashMap<String, SourceLocation>>, HostError> {
        let mut located = HashMap::new();
        for (id, locators) in resources {
            let mut files = HashMap::new();
            for (locator, location) in locators {
                let source = match location {
                    alpha2_host_protocol::requests::MediaLocation::Path(path) => {
                        SourceLocation::File(path.clone())
                    }
                    alpha2_host_protocol::requests::MediaLocation::Url(url) => {
                        let remote = self.remote.as_ref().ok_or_else(|| {
                            HostError::new(
                                "INTERNAL",
                                "a remote resource was read without its request's session",
                            )
                        })?;
                        SourceLocation::Remote(remote.open(id, url)?)
                    }
                };
                files.insert(locator.clone(), source);
            }
            located.insert(id.clone(), files);
        }
        Ok(located)
    }

    fn conform_export(
        &self,
        project: &str,
        assets: &HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
        proxies: &HashMap<String, Vec<ProxyRequest>>,
        frames: &HashMap<String, Vec<Option<PathBuf>>>,
        media: crate::protocol::ExportMedia,
    ) -> Result<ResolvedMedia, HostError> {
        let resolved = request_media(
            project,
            assets,
            proxies,
            frames,
            media.purpose(),
            &self.hardware_video_decode(),
            None,
            self.remote.as_ref(),
        )
        .map_err(|error| self.attach_failure(error, None))?;
        if !resolved.report.ready {
            let error = HostError::new("CONFORM_FAILED", blocking_summary(&resolved.report))
                .with_details(json!(resolved.report));
            return Err(self.attach_failure(error, None));
        }
        Ok(resolved)
    }

    /// Also frees D3D12VA's idle copy targets, which a resident host would otherwise keep at the
    /// last export's frame sizes, and returns their bytes.
    #[cfg_attr(
        not(all(target_os = "windows", feature = "hwdecode")),
        allow(clippy::unused_self)
    )]
    fn release_idle_decode_copies(&self) -> u64 {
        #[cfg(all(target_os = "windows", feature = "hwdecode"))]
        if let Some(d3d12) = &self.shared_d3d12 {
            return d3d12.release_idle_copies();
        }
        0
    }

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

    /// Sorted; each is named on stderr once per process.
    pub(crate) fn unmatched_font_families(&self) -> Vec<String> {
        static REPORTED: std::sync::Mutex<std::collections::BTreeSet<String>> =
            std::sync::Mutex::new(std::collections::BTreeSet::new());
        let families = self
            .texts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unmatched_font_families();
        let mut reported = REPORTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for family in &families {
            if reported.insert(family.clone()) {
                alpha2_os::diagnostic!(
                    "alpha2-host: no supplied font has the family \"{family}\"; text uses the \
                     fallback order"
                );
            }
        }
        families
    }

    /// Whether no other request context is alive on the device, so state the device shares is
    /// this request's alone.
    fn alone(&self) -> bool {
        self.requests.load(std::sync::atomic::Ordering::Acquire) <= 1
    }

    /// Adds this request's result-cache budget to the renderer's, which holds every running
    /// request's, and clears the cache when no other request could be using it.
    pub(crate) fn reserve_result_cache(&self, bytes: u64) {
        if self.alone() {
            self.renderer.clear_result_cache();
        }
        let mut budgets = self
            .cache_budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budgets.insert(self.cache_scope, bytes);
        self.renderer
            .set_result_cache_budget(budgets.values().copied().fold(0, u64::saturating_add));
    }

    fn release_result_cache(&self) {
        let mut budgets = self
            .cache_budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if budgets.remove(&self.cache_scope).is_some() && !budgets.is_empty() {
            self.renderer
                .set_result_cache_budget(budgets.values().copied().fold(0, u64::saturating_add));
        }
    }

    fn end_export(&mut self) {
        self.release_result_cache();
        self.remote = None;
        self.conformed_video_frames = None;
        *self
            .largest_video_frames
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.render_cache = None;
        self.input_policy = crate::config::VideoInputPolicy::Auto;
        self.strategy = crate::config::ExportStrategy::Render;
        self.memory = crate::memory::MemoryPolicy::default();
    }

    /// Records identifiers and settings only, never media bytes or project contents. Device events
    /// before this export are forgotten, a loss excepted.
    fn begin_export(
        &mut self,
        facts: &ExportRequestFacts<'_>,
        memory: crate::memory::MemoryRequest,
    ) -> Result<(), HostError> {
        self.begin_request(memory, Some(facts))
    }

    /// Device events before it are forgotten, a loss excepted, unless another request runs on the
    /// device and they may be its.
    fn begin_request(
        &mut self,
        memory: crate::memory::MemoryRequest,
        facts: Option<&ExportRequestFacts<'_>>,
    ) -> Result<(), HostError> {
        self.cache_scope = crate::frames::next_cache_scope();
        self.failure.begin();
        if self.requests.load(std::sync::atomic::Ordering::Relaxed) <= 1 {
            self.gpu_log.clear();
        }
        if let Some(facts) = facts {
            self.note_request(facts);
        }
        let decoding = crate::recovery::ExportDecoding::from_env()
            .map_err(|error| self.attach_failure(HostError::invalid_input(error), None))?;
        self.failure.begin_decoding(decoding);
        let gpu_budget = self.renderer.gpu().and_then(Renderer::gpu_memory_budget);
        self.memory = crate::memory::MemoryPolicy::resolve_on(
            memory,
            &crate::memory::machine_capacity(),
            gpu_budget,
        )
        .map_err(|error| self.attach_failure(HostError::invalid_input(error), None))?;
        self.failure.note("memoryPolicy", self.memory.to_json());
        Ok(())
    }

    fn note_request(&self, facts: &ExportRequestFacts<'_>) {
        let mut asset_ids = facts.assets.keys().cloned().collect::<Vec<_>>();
        asset_ids.sort();
        self.failure.note(
            "request",
            json!({
                "startTicks": facts.start_ticks.to_string(),
                "endTicks": facts.end_ticks.to_string(),
                "frameRate": { "num": facts.frame_rate.num, "den": facts.frame_rate.den },
                "includeAudio": facts.include_audio,
                "media": match facts.media {
                    crate::protocol::ExportMedia::Original => "original",
                    crate::protocol::ExportMedia::Proxies => "proxies",
                },
                "videoCodec": facts.video_codec.as_str(),
                "videoEncoder": facts.video_encoder,
                "inputPolicy": facts.input_policy.as_str(),
                "assets": asset_ids,
            }),
        );
        if let Ok(ProjectCanvas {
            settings: CanvasSize { width, height },
        }) = serde_json::from_str(facts.project)
        {
            self.failure
                .note("output", json!({ "width": width, "height": height }));
        }
    }

    /// The report covers class, position (the error's mark, else the main loop's), device
    /// diagnostics, and current memory.
    fn attach_failure(
        &self,
        error: HostError,
        position: Option<(crate::failure::ExportPhase, Option<u64>)>,
    ) -> HostError {
        let position = position.unwrap_or_else(|| self.failure.position());
        let mut facts = self.failure.facts();
        let mut error = error;
        if let RendererBackend::Gpu(renderer) = &self.renderer {
            let hung = renderer.hung_submission();
            // A loss the renderer's own long submission explains is hung, whichever step met it.
            if matches!(error.code, "GPU_DEVICE_LOST" | "GPU_TIMEOUT")
                && let Some(report) = &hung
            {
                error.code = "GPU_DEVICE_HUNG";
                error.message = format!("{} ({})", report.hung_error(), error.message);
            }
            let hung = hung.filter(|_| error.code == "GPU_DEVICE_HUNG");
            if let Some(longest) = hung.or_else(|| renderer.longest_submission()) {
                facts.insert(
                    "gpuSubmission".to_owned(),
                    json!({
                        "gpuMs": (longest.gpu_ms * 10.0).round() / 10.0,
                        "submissions": longest.submissions,
                        "measured": longest.measured,
                        "watchdogMs": alpha2_gpu::watchdog_ms(),
                        "frameIndex": longest.frame.and_then(|frame| frame.frame_index),
                        "effects": longest.effects,
                        "predictedMs": longest.predicted_ms.map(|ms| (ms * 10.0).round() / 10.0),
                    }),
                );
            }
        }
        self.attach_failure_with(error, position, facts)
    }

    /// For a request that could not be read: it failed before anything was prepared, so the report
    /// carries only device and process state, not the last export's facts.
    pub fn refuse_export(&self, error: HostError) -> HostError {
        self.attach_failure_with(
            error,
            (crate::failure::ExportPhase::Prepare, None),
            serde_json::Map::new(),
        )
    }

    fn attach_failure_with(
        &self,
        error: HostError,
        position: (crate::failure::ExportPhase, Option<u64>),
        mut diagnostics: serde_json::Map<String, Value>,
    ) -> HostError {
        let gpu = self.gpu_log.snapshot();
        diagnostics.insert("gpu".to_owned(), crate::failure::gpu_json(&gpu));
        diagnostics.insert("memory".to_owned(), self.memory_json());
        diagnostics.insert("environment".to_owned(), self.environment_json());
        let mut failure = crate::failure::failure_json(
            error.code,
            &error.message,
            error.evidence,
            position,
            &gpu,
            diagnostics,
        );
        if let Some(stage) = error
            .details
            .as_ref()
            .and_then(|details| details.get("stage"))
        {
            failure["stage"] = stage.clone();
        }
        if let Some(delay) = error
            .details
            .as_ref()
            .and_then(|details| details.get("retryAfterMs"))
            .filter(|_| failure["code"] == "RESOURCE_BUSY")
        {
            failure["retryAfterMs"] = delay.clone();
        }
        error.with_failure(failure)
    }

    /// Neither the renderer's pooled allocations nor the resident set count driver or codec memory.
    fn memory_json(&self) -> Value {
        let RendererBackend::Gpu(renderer) = &self.renderer else {
            let cpu = self.renderer.cpu().map(alpha2_render::CpuRenderer::stats);
            return json!({
                "cpu": {
                    "scope": "the CPU renderer's pictures; decoder and encoder memory not included",
                    "resultCacheBytes": self.renderer.result_cache_stats().bytes,
                    "imageHighWaterBytes": cpu.map_or(0, |stats| stats.image_high_water_bytes),
                },
                "process": crate::failure::process_memory_json(),
            });
        };
        let diagnostics = renderer.diagnostics();
        let pool = |active: u64, idle: u64, peak: u64| json!({ "activeBytes": active, "idleBytes": idle, "highWaterBytes": peak });
        json!({
            "gpu": {
                "scope": "renderer-pooled allocations; driver, decoder, and encoder memory not included",
                "textures": pool(
                    diagnostics.textures.active_bytes,
                    diagnostics.textures.available_bytes,
                    diagnostics.textures.high_water_bytes,
                ),
                "uploadTextures": pool(
                    diagnostics.upload_textures.active_bytes,
                    diagnostics.upload_textures.available_bytes,
                    diagnostics.upload_textures.high_water_bytes,
                ),
                "readbackBuffers": pool(
                    diagnostics.readback_buffers.active_bytes,
                    diagnostics.readback_buffers.available_bytes,
                    diagnostics.readback_buffers.high_water_bytes,
                ),
                "uniformBuffers": pool(
                    diagnostics.uniform_buffers.active_bytes,
                    diagnostics.uniform_buffers.available_bytes,
                    diagnostics.uniform_buffers.high_water_bytes,
                ),
                "resultCacheBytes": diagnostics.result_cache.bytes,
            },
            "process": crate::failure::process_memory_json(),
        })
    }

    pub(crate) fn environment_json(&self) -> Value {
        let adapter = self.renderer.adapter();
        let ffmpeg = ffmpeg_runtime_identity();
        json!({
            "hostVersion": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "osVersion": alpha2_os::os_version(),
            "arch": std::env::consts::ARCH,
            "features": {
                "hwdecode": cfg!(feature = "hwdecode"),
                "hwencode": cfg!(feature = "hwencode"),
                "extensions": cfg!(feature = "extensions"),
            },
            "adapter": {
                "name": adapter.name,
                "backend": adapter.backend,
                "driver": adapter.driver,
                "driverInfo": adapter.driver_info,
                "shaderCompiler": adapter.shader_compiler,
            },
            "ffmpeg": ffmpeg.version,
            "renderer": self.renderer.name(),
            "videoDecodeMode": self.decode_policy.as_str(),
            "hardwareDecodeUnavailable": self.hardware_decode_unavailable,
            "adapterChoice": self
                .adapter_choice
                .as_ref()
                .map_or(Value::Null, crate::adapter_choice::adapter_choice_json),
        })
    }

    /// See [`crate::render_cache`].
    fn render_cache_identity(
        &self,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        providers: &alpha2_host_pipeline::providers::ProviderFiles,
        effect_assets: &HashMap<String, PathBuf>,
        font_files: &[PathBuf],
        effects: &[EffectRequest],
    ) -> Result<[u8; 32], String> {
        let mut identity = crate::render_cache::SnapshotIdentity::default();
        identity.add("binary", &host_binary_digest()?);
        let ffmpeg = ffmpeg_runtime_identity();
        identity.add("ffmpeg", ffmpeg.version.as_bytes());
        identity.add("ffmpeg-configuration", ffmpeg.configuration.as_bytes());
        // CPU pictures are the same on every machine and thread count, so only the renderer's
        // version is keyed and a cache can be shared.
        let adapter = match &self.renderer {
            RendererBackend::Cpu(_) => crate::renderer_backend::AdapterIdentity {
                name: "alpha2 CPU renderer".to_owned(),
                ..self.renderer.adapter()
            },
            RendererBackend::Gpu(_) => self.renderer.adapter(),
        };
        add_adapter_identity(&mut identity, &adapter);
        identity.add(
            "intermediate",
            format!("{:?}", self.renderer.intermediate_format()).as_bytes(),
        );
        identity.add("decode", self.decode_policy.as_str().as_bytes());
        identity.add("project", project.as_bytes());
        let mut sources = assets.iter().collect::<Vec<_>>();
        sources.sort_by(|a, b| a.0.cmp(b.0));
        for (id, source) in sources {
            identity.add("asset", id.as_bytes());
            identity.add_source("file", source);
        }
        let mut files = effect_assets.iter().collect::<Vec<_>>();
        files.sort();
        for (id, path) in files {
            identity.add("effect-asset", id.as_bytes());
            identity.add_file("file", path);
        }
        let mut sequences = providers.frames.iter().collect::<Vec<_>>();
        sequences.sort_by(|a, b| a.0.cmp(b.0));
        for (id, files) in sequences {
            identity.add("sequence", id.as_bytes());
            for file in files {
                match file {
                    Some(path) => identity.add_file("frame", path),
                    None => identity.add("gap", &[]),
                }
            }
        }
        let mut resources = providers.resources.iter().collect::<Vec<_>>();
        resources.sort_by(|a, b| a.0.cmp(b.0));
        for (id, files) in resources {
            identity.add("resources", id.as_bytes());
            let mut files = files.iter().collect::<Vec<_>>();
            files.sort_by(|a, b| a.0.cmp(b.0));
            for (locator, source) in files {
                identity.add("locator", locator.as_bytes());
                identity.add_source("resource", source);
            }
        }
        for font in font_files {
            identity.add_file("font", font);
        }
        // Only the request's own runtime effects; nothing an earlier request registered survives.
        identity.add("effects", format!("{effects:?}").as_bytes());
        Ok(identity.finish())
    }

    /// In fallback order, read once. Each request names its own; none is kept from another.
    ///
    /// # Errors
    /// Returns a message naming a font file that cannot be read or parsed.
    pub fn set_fonts(
        &mut self,
        paths: &[PathBuf],
    ) -> Result<Vec<std::sync::Arc<[u8]>>, HostPipelineError> {
        let alpha2_layout::FontFiles {
            faces,
            bytes: fonts,
        } = alpha2_layout::fonts_from_files(paths).map_err(|error| match error {
            alpha2_layout::FontFileError::Read { path, error } => {
                HostPipelineError::missing_input(format!("font {}: {error}", path.display()))
            }
            alpha2_layout::FontFileError::Invalid { path, error, .. } => HostPipelineError::coded(
                "INVALID_INPUT",
                format!(
                    "font {}: {}",
                    path.display(),
                    alpha2_engine::TextError::Raster(error)
                ),
            ),
            error => HostPipelineError::coded("INVALID_INPUT", error.to_string()),
        })?;
        let mut texts = TextTextures::new();
        for face in faces {
            crate::heartbeat::request_step(crate::heartbeat::RequestSide::Compute, "fonts");
            texts
                .add_font(face.family, face.bytes, face.face_index)
                .map_err(|error| HostPipelineError::coded("INVALID_INPUT", error.to_string()))?;
        }
        *self
            .texts
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = texts;
        Ok(fonts)
    }

    /// # Errors
    /// An unreadable project, a missing or malformed effect resource, or an effect the project
    /// draws that is not registered.
    pub fn prepare(
        &mut self,
        project: &str,
        effect_assets: &HashMap<String, PathBuf>,
        effects: Vec<EffectRequest>,
    ) -> Result<(Project, EngineProject), HostPipelineError> {
        self.register_request_effects(effects)?;
        let project = Project::from_json(project).map_err(HostPipelineError::from_error)?;
        let mut luts = HashMap::new();
        for resource in &project.effect_resources {
            let path = effect_assets.get(resource.id.as_str()).ok_or_else(|| {
                HostPipelineError::missing_input(format!(
                    "effect resource {} has no supplied asset path",
                    resource.id
                ))
            })?;
            crate::heartbeat::request_step(
                crate::heartbeat::RequestSide::Input,
                "effect resources",
            );
            match resource.kind {
                alpha2_model::EffectResourceKind::Lut3d => {
                    let bytes = fs::read(path).map_err(|error| {
                        HostPipelineError::missing_input(format!(
                            "failed to read effect resource {} ({}): {error}",
                            resource.id,
                            path.display()
                        ))
                    })?;
                    let cube = crate::text_file::decode_user_text(&bytes).map_err(|offset| {
                        HostPipelineError::coded(
                            "INVALID_INPUT",
                            crate::text_file::not_text(
                                &format!("effect resource {}", resource.id),
                                path,
                                offset,
                            ),
                        )
                    })?;
                    let data = Lut3dData::from_cube(&cube).map_err(|error| {
                        HostPipelineError::coded(
                            "INVALID_INPUT",
                            format!("effect resource {}: {error}", resource.id),
                        )
                    })?;
                    luts.insert(resource.id.to_string(), (hex_digest(&bytes), data));
                }
            }
        }
        self.register_request_resources(luts)?;
        let snapshot =
            EngineProject::new(project.clone()).map_err(HostPipelineError::from_error)?;
        self.validate_project_effects(&snapshot)?;
        Ok((project, snapshot))
    }

    /// Registers only the runtime effects this request defines.
    ///
    /// A definition an earlier request registered and this one does not repeat exactly is
    /// unregistered first, so an edited body renders as edited and an effect only an earlier
    /// request defined is gone. One repeated unchanged keeps its compiled pipelines. A failed
    /// registration is reported when the project draws it ([`Self::require_effect`]).
    ///
    /// # Errors
    /// `INVALID_INPUT` when the request defines one id@version twice, differently.
    pub fn register_request_effects(
        &mut self,
        effects: Vec<EffectRequest>,
    ) -> Result<(), HostPipelineError> {
        let mut requested = HashMap::<(String, u32), (String, EffectRequest)>::new();
        for effect in effects {
            let key = (effect.id.clone(), effect.version);
            let definition = format!("{effect:?}");
            match requested.get(&key) {
                Some((first, _)) if *first == definition => {}
                Some(_) => {
                    return Err(HostPipelineError::coded(
                        "INVALID_INPUT",
                        format!("effects defines {}@{} twice, differently", key.0, key.1),
                    ));
                }
                None => {
                    requested.insert(key, (definition, effect));
                }
            }
        }
        self.release_held(crate::registrations::Kind::Effect);
        self.runtime_effects.clear();
        let mut definitions = HashMap::new();
        let wanted = requested
            .into_iter()
            .map(|((id, version), (definition, effect))| {
                let key = crate::registrations::Key::Effect(id, version);
                definitions.insert(key.clone(), effect);
                (key, definition)
            })
            .collect::<Vec<_>>();
        let device = std::sync::Arc::clone(&self.device);
        let refusals = device.registrations.hold(
            crate::registrations::Kind::Effect,
            &wanted,
            &mut self.held,
            &mut |key| {
                let crate::registrations::Key::Effect(id, version) = key else {
                    return None;
                };
                let effect = definitions.remove(key)?;
                crate::heartbeat::request_step(
                    crate::heartbeat::RequestSide::Gpu,
                    "effect registration",
                );
                let refused = match (effect.into_definition(), device.renderer.gpu()) {
                    (Ok(effect), Some(renderer)) => {
                        pollster::block_on(renderer.register_effect(effect))
                            .err()
                            .map(|diagnostics| HostPipelineError::new(format!("{diagnostics:?}")))
                    }
                    (Ok(_), None) => Some(HostPipelineError::new(CPU_RUNTIME_EFFECT)),
                    (Err(error), _) => Some(HostPipelineError::new(error)),
                };
                if let Some(reason) = &refused {
                    alpha2_os::diagnostic!(
                        "alpha2 native web host skipped runtime effect {id}@{version}: {reason}"
                    );
                }
                refused
            },
            &mut |key| {
                if let (crate::registrations::Key::Effect(id, version), Some(renderer)) =
                    (key, device.renderer.gpu())
                {
                    renderer.unregister_effect(&EffectId::new(id.clone(), *version));
                }
            },
        );
        for ((key, _), rejected) in wanted.into_iter().zip(refusals) {
            if let crate::registrations::Key::Effect(id, version) = key {
                self.runtime_effects.insert(
                    (id, version),
                    RuntimeEffect {
                        rejected: rejected.map(|error| error.message),
                    },
                );
            }
        }
        Ok(())
    }

    /// Registers the request's effect resources by id, each identified by its file's digest.
    ///
    /// # Errors
    /// A resource the renderer refuses.
    fn register_request_resources(
        &mut self,
        luts: HashMap<String, (String, Lut3dData)>,
    ) -> Result<(), HostPipelineError> {
        self.release_held(crate::registrations::Kind::Resource);
        let mut data = HashMap::new();
        let wanted = luts
            .into_iter()
            .map(|(id, (digest, lut))| {
                let key = crate::registrations::Key::Resource(id);
                data.insert(key.clone(), lut);
                (key, digest)
            })
            .collect::<Vec<_>>();
        let device = std::sync::Arc::clone(&self.device);
        let refusals = device.registrations.hold(
            crate::registrations::Kind::Resource,
            &wanted,
            &mut self.held,
            &mut |key| {
                let crate::registrations::Key::Resource(id) = key else {
                    return None;
                };
                let lut = data.remove(key)?;
                device
                    .renderer
                    .register_lut3d(id, &lut)
                    .err()
                    .map(HostPipelineError::from_error)
            },
            &mut |key| {
                if let crate::registrations::Key::Resource(id) = key {
                    device.renderer.unregister_effect_resource(id);
                }
            },
        );
        refusals.into_iter().flatten().next().map_or(Ok(()), Err)
    }

    fn release_held(&mut self, kind: crate::registrations::Kind) {
        let (released, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|key| key.kind() == kind);
        self.device.registrations.release(&released);
        self.held = kept;
    }

    /// Created at first draw they would stall the export there, up to a second on DX12 (film burn
    /// at 4K). Their time is `pipelineCompileMs`, traced against frame 0.
    pub(crate) fn prepare_project_pipelines(
        &self,
        snapshot: &EngineProject,
        metrics: &mut ExportMetrics,
    ) {
        let RendererBackend::Gpu(renderer) = &self.renderer else {
            return;
        };
        // What an earlier request created is not this export's.
        renderer.take_pipeline_creations();
        let builtins = snapshot
            .effects()
            .into_iter()
            .filter(|(id, version)| self.builtin_effects.contains(&((*id).to_owned(), *version)))
            .map(|(id, version)| alpha2_render::EffectId::new(id.to_owned(), version))
            .collect::<Vec<_>>();
        // The project was validated, so each is registered; a refusal would only defer its
        // pipeline to first draw.
        let _ = renderer.warmup(&builtins);
        metrics.record_pipelines(0, &renderer.take_pipeline_creations());
    }

    /// Covers each composition a clip shows or draws as its source, and each transition, as
    /// [`EngineProject::effects`] does.
    pub fn validate_project_effects(
        &self,
        snapshot: &EngineProject,
    ) -> Result<(), HostPipelineError> {
        for (id, version) in snapshot.effects() {
            self.require_effect(id, version)?;
        }
        Ok(())
    }

    pub fn require_effect(&self, id: &str, version: u32) -> Result<(), HostPipelineError> {
        let key = (id.to_owned(), version);
        if self.builtin_effects.contains(&key) {
            return Ok(());
        }
        if let Some(registered) = self.runtime_effects.get(&key) {
            return match &registered.rejected {
                None => Ok(()),
                Some(reason) if reason == CPU_RUNTIME_EFFECT => Err(HostPipelineError::coded(
                    "EFFECT_ERROR",
                    format!(
                        "effect {id}@{version} is a runtime WGSL effect, which has no CPU \
                         implementation, and this host renders on the CPU (no hardware GPU, or \
                         --renderer cpu); remove the effect, or render on a GPU adapter with \
                         --renderer gpu (a software adapter such as lavapipe works, much slower, \
                         once ALPHA2_GPU_ADAPTER pins it)"
                    ),
                )),
                Some(_) => Err(HostPipelineError::coded(
                    "EFFECT_ERROR",
                    format!(
                        "project requires effect {id}@{version}, but its shader registration failed"
                    ),
                )),
            };
        }
        Err(HostPipelineError::coded(
            "EFFECT_ERROR",
            format!("project requires unregistered effect {id}@{version}"),
        ))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the request's audio settings, one by one"
    )]
    fn render_stems(
        &self,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        (start_ticks, end_ticks, frame_rate): (i64, i64, RateRequest),
        stems: Vec<alpha2_host_protocol::requests::StemRequest>,
        audio_quality: AudioQualityRequest,
        existing: ExistingOutput,
        cancel: &CancelToken,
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
                    .gpu_output_capability()
                    .and_then(|_| readback_only_switches(pipeline_enabled))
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
        // Only now, and only this codec's: an encoder that must be opened to prove it runs (NVENC)
        // is opened only for an export that can use it.
        let inventory_started = Instant::now();
        crate::heartbeat::request_step(crate::heartbeat::RequestSide::Output, "encoder probe");
        let inventory = alpha2_native::video_encoder_inventory(video_codec);
        let encoder_probe = gpu_probe.saturating_add(inventory_started.elapsed());
        let video_encoder = inventory
            .usable
            .into_iter()
            .find(|capability| {
                requested_video_encoder.is_none_or(|name| capability.encoder_name == name)
            })
            .ok_or_else(|| {
                // A busy encoder is a refusal that ends; the rest are this machine's setup.
                let busy = inventory
                    .refused
                    .iter()
                    .filter(|refusal| {
                        refusal.kind == alpha2_native::OpenFailureKind::Busy
                            && requested_video_encoder.is_none_or(|name| refusal.encoder == name)
                    })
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
            })?;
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
                        audio_channels: 2,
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

    pub(crate) fn color_pipeline_json(&self, color: alpha2_model::ColorPipeline) -> Value {
        let half = self.renderer.intermediate_format() == wgpu::TextureFormat::Rgba16Float;
        json!({
            "workingSpace": "linear_bt709_sdr",
            "intermediateFormat": if half { "rgba16float" } else { "rgba8unorm" },
            "hdrSources": color.hdr,
            "hdrPeakNits": color.hdr_peak_nits,
            "output": "bt709_sdr",
        })
    }

    fn report_changed_texture_budget(&self, degradations: &[alpha2_render::CapabilityDiagnostic]) {
        let reduced = degradations
            .iter()
            .find_map(|degradation| match degradation {
                alpha2_render::CapabilityDiagnostic::TextureBudgetReduced {
                    requested,
                    applied,
                } => Some((*requested, *applied)),
                _ => None,
            });
        let mut reported = self
            .reported_texture_budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *reported == reduced {
            return;
        }
        *reported = reduced;
        if let Some((requested, applied)) = reduced {
            alpha2_os::diagnostic!(
                "alpha2-host texture budget: {requested} bytes requested, held to {applied}, a \
                 quarter of the GPU memory budget"
            );
        }
    }

    pub fn response_metadata(&self, render_ms: f64) -> Value {
        let RendererBackend::Gpu(renderer) = &self.renderer else {
            let adapter = self.renderer.adapter();
            let ffmpeg = ffmpeg_runtime_identity();
            return json!({
                "renderMs": render_ms,
                "renderer": "cpu",
                "rendererReason": self.renderer_reason,
                "rendererThreads": self.renderer.cpu().map(CpuRenderer::threads),
                "adapter": adapter.name,
                "softwareAdapter": false,
                "backend": adapter.backend,
                "driver": adapter.driver,
                "driverInfo": adapter.driver_info,
                "shaderCompiler": adapter.shader_compiler,
                "osVersion": alpha2_os::os_version(),
                "ffmpegVersion": ffmpeg.version,
                "ffmpegConfiguration": ffmpeg.configuration,
                "ffmpegPinnedSdkRelease": ffmpeg.pinned_sdk_release,
                "ffmpegPinnedSdkMismatch": ffmpeg.pinned_sdk_mismatch(),
                "timestampQueries": false,
                "tier": "A",
                "memory": self.memory_json(),
            });
        };
        let diagnostics = renderer.diagnostics();
        self.report_changed_texture_budget(&diagnostics.degradations);
        let ffmpeg = ffmpeg_runtime_identity();
        json!({
            "renderMs": render_ms,
            "renderer": "gpu",
            "rendererReason": self.renderer_reason,
            "adapter": diagnostics.adapter.name,
            "softwareAdapter": renderer.gpu_capabilities().software_rasterizer,
            "backend": diagnostics.adapter.backend,
            "driver": diagnostics.adapter.driver,
            "driverInfo": diagnostics.adapter.driver_info,
            "shaderCompiler": crate::renderer_backend::describe_shader_compiler(
                &diagnostics.adapter.shader_compiler
            ),
            "osVersion": alpha2_os::os_version(),
            "ffmpegVersion": ffmpeg.version,
            "ffmpegConfiguration": ffmpeg.configuration,
            "ffmpegPinnedSdkRelease": ffmpeg.pinned_sdk_release,
            "ffmpegPinnedSdkMismatch": ffmpeg.pinned_sdk_mismatch(),
            "timestampQueries": diagnostics.adapter.timestamp_queries,
            "tier": match diagnostics.adapter.tier {
                CapabilityTier::TierA => "A",
                CapabilityTier::TierB => "B",
                _ => "unknown",
            },
            "textures": {
                "created": diagnostics.textures.created,
                "reused": diagnostics.textures.reused,
                "active": diagnostics.textures.active,
                "activeBytes": diagnostics.textures.active_bytes,
                "highWaterBytes": diagnostics.textures.high_water_bytes,
                "available": diagnostics.textures.available,
                "availableBytes": diagnostics.textures.available_bytes,
                "budgetBytes": diagnostics.textures.budget_bytes,
                "evicted": diagnostics.textures.evicted,
            },
            "uploadTextures": {
                "created": diagnostics.upload_textures.created,
                "reused": diagnostics.upload_textures.reused,
                "discarded": diagnostics.upload_textures.discarded,
                "active": diagnostics.upload_textures.active,
                "activeBytes": diagnostics.upload_textures.active_bytes,
                "highWaterBytes": diagnostics.upload_textures.high_water_bytes,
                "available": diagnostics.upload_textures.available,
                "availableBytes": diagnostics.upload_textures.available_bytes,
                "budgetBytes": diagnostics.upload_textures.budget_bytes,
            },
            "readbackBuffers": {
                "created": diagnostics.readback_buffers.created,
                "reused": diagnostics.readback_buffers.reused,
                "discarded": diagnostics.readback_buffers.discarded,
                "active": diagnostics.readback_buffers.active,
                "activeBytes": diagnostics.readback_buffers.active_bytes,
                "highWaterBytes": diagnostics.readback_buffers.high_water_bytes,
                "available": diagnostics.readback_buffers.available,
                "availableBytes": diagnostics.readback_buffers.available_bytes,
            },
            "uniformBuffers": {
                "created": diagnostics.uniform_buffers.created,
                "reused": diagnostics.uniform_buffers.reused,
                "discarded": diagnostics.uniform_buffers.discarded,
                "active": diagnostics.uniform_buffers.active,
                "activeBytes": diagnostics.uniform_buffers.active_bytes,
                "highWaterBytes": diagnostics.uniform_buffers.high_water_bytes,
                "available": diagnostics.uniform_buffers.available,
                "availableBytes": diagnostics.uniform_buffers.available_bytes,
            },
            "bindGroups": {
                "created": diagnostics.bind_groups.created,
                "reused": diagnostics.bind_groups.reused,
                "kept": diagnostics.bind_groups.kept,
            },
            "framesPresented": diagnostics.presented_frames,
            "framesDropped": diagnostics.dropped_frames,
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

/// A repeated frame (a still, a held title) is found whole, and the clips under a changing frame
/// are found when only what is over them changed.
const EXPORT_RESULT_CACHE_FRAMES: u64 = 4;

pub(crate) fn result_cache_budget(size: RenderSize, format: wgpu::TextureFormat) -> u64 {
    let texel = u64::from(format.block_copy_size(None).unwrap_or(8));
    EXPORT_RESULT_CACHE_FRAMES * u64::from(size.width) * u64::from(size.height) * texel
}

fn result_cache_json(
    before: &alpha2_render::ResultCacheStats,
    after: &alpha2_render::ResultCacheStats,
) -> Value {
    json!({
        "budgetBytes": after.budget_bytes,
        "hits": after.hits - before.hits,
        "misses": after.misses - before.misses,
        "ineligible": after.ineligible - before.ineligible,
        "inserts": after.inserts - before.inserts,
        "evictions": after.evictions - before.evictions,
        "skippedNodes": after.skipped_nodes - before.skipped_nodes,
    })
}

/// The output's zero is `startTicks`, up to one frame before the requested start.
pub(crate) fn effective_range_json(range: TimeRange) -> Value {
    json!({
        "startTicks": range.start().ticks(),
        "endTicks": range.end().ticks(),
    })
}

#[cfg(test)]
thread_local! {
    /// Makes the next conform on this thread panic, as a provider or demuxer defect does.
    pub static PANIC_IN_CONFORM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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

impl Host {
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

struct PreparedRequest {
    resolved: ResolvedMedia,
    selections: serde_json::Map<String, Value>,
    released: u64,
    provider_files: alpha2_host_pipeline::providers::ProviderFiles,
}

const fn existing_output(overwrite: bool) -> ExistingOutput {
    if overwrite {
        ExistingOutput::Replace
    } else {
        ExistingOutput::Refuse
    }
}

/// Given a `size`, the same document at that canvas size.
///
/// # Errors
/// `INVALID_INPUT` when the document is not a JSON object with settings.
pub(crate) fn still_project(
    project: &str,
    size: Option<crate::protocol::StillSize>,
) -> Result<String, HostError> {
    let Some(size) = size else {
        return Ok(project.to_owned());
    };
    let mut document: Value = serde_json::from_str(project)
        .map_err(|error| HostError::invalid_input(format!("invalid project: {error}")))?;
    let settings = document
        .get_mut("settings")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| HostError::invalid_input("invalid project: settings is not an object"))?;
    settings.insert("width".to_owned(), json!(size.width));
    settings.insert("height".to_owned(), json!(size.height));
    Ok(document.to_string())
}

/// `{"method", "stagedLocally", "retries"}`, or `null` when the output was not published.
pub(crate) fn publish_json(report: Option<alpha2_native::PublishReport>) -> Value {
    report.map_or(Value::Null, |report| {
        json!({
            "method": report.method.as_str(),
            "stagedLocally": report.staged_locally,
            "retries": report.retries,
        })
    })
}

pub(crate) fn written_path(path: &Path) -> String {
    let text = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned())
        .display()
        .to_string();
    if cfg!(windows) {
        if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{share}");
        }
        if let Some(local) = text.strip_prefix(r"\\?\") {
            return local.to_owned();
        }
    }
    text
}

/// Reads media alone, so `serve` answers it without a GPU host. No device is opened, so a mode
/// that may decode in hardware is assumed to reach every stream a session might
/// ([`conform_hardware`]); an export conforms again against its own device.
pub fn conform_media(
    request: crate::protocol::ConformRequest,
    policy: VideoDecodePolicy,
) -> Result<Value, HostError> {
    catch_unwind(AssertUnwindSafe(|| conform_answer(request, policy))).unwrap_or_else(|payload| {
        Err(HostError::new(
            "INTERNAL",
            format!(
                "the host panicked handling the request: {}",
                crate::failure::caught_panic_message(&*payload)
            ),
        ))
    })
}

fn conform_answer(
    crate::protocol::ConformRequest {
        project,
        assets,
        proxies,
        frames,
        purpose,
        remote_content_hash,
        ..
    }: crate::protocol::ConformRequest,
    policy: VideoDecodePolicy,
) -> Result<Value, HostError> {
    let remote = crate::remote_media::RemoteInputs::for_request(
        &assets,
        &HashMap::new(),
        alpha2_host_media::remote::DEFAULT_CACHE_BYTES,
        remote_content_hash,
    )?;
    let resolved = request_media(
        project.text(),
        &assets,
        &proxies,
        &frames,
        purpose,
        &conform_hardware(policy),
        None,
        remote.as_ref(),
    )?;
    Ok(json!({
        "catalog": resolved.catalog,
        "report": resolved.report,
    }))
}

pub fn conform_hardware(policy: VideoDecodePolicy) -> HardwareVideoDecode {
    if cfg!(feature = "hwdecode") && policy.allows_hardware() {
        HardwareVideoDecode::PerStream
    } else {
        HardwareVideoDecode::None
    }
}

/// # Errors
/// A project that does not parse, a proxy whose `madeFrom` is malformed, or a remote source that
/// fails the request.
#[expect(
    clippy::too_many_arguments,
    reason = "a request's media inputs, one by one"
)]
pub(crate) fn request_media(
    project: &str,
    assets: &HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
    proxies: &HashMap<String, Vec<ProxyRequest>>,
    frames: &HashMap<String, Vec<Option<PathBuf>>>,
    purpose: MediaPurpose,
    hardware: &HardwareVideoDecode,
    reads: Option<&alpha2_media::SourceId>,
    remote: Option<&crate::remote_media::RemoteInputs>,
) -> Result<ResolvedMedia, HostError> {
    #[cfg(test)]
    assert!(
        !PANIC_IN_CONFORM.with(std::cell::Cell::take),
        "injected conform panic"
    );
    let project = Project::from_json(project)
        .map_err(|error| HostError::from(HostPipelineError::from_error(error)))?;
    // Malformed caller evidence is an input error, never other media. Sources are sorted so the
    // error is the same each time.
    let mut by_source = proxies.iter().collect::<Vec<_>>();
    by_source.sort_by(|a, b| a.0.cmp(b.0));
    for (source, requests) in by_source {
        for (index, request) in requests.iter().enumerate() {
            if let Some(part) = request
                .made_from
                .as_ref()
                .and_then(MediaFingerprint::malformed_part)
            {
                return Err(HostError::invalid_input(format!(
                    "proxy {index} of source {source}: madeFrom has a malformed {part}"
                )));
            }
        }
    }
    let links = RequestMedia {
        originals: assets,
        proxies,
        frames,
        remote,
    };
    let sources = match reads {
        Some(id) => project
            .sources
            .iter()
            .filter(|source| &source.id == id)
            .collect(),
        None => project.used_sources(),
    };
    crate::assets::resolve_sources(&project, sources, &links, &links, purpose, hardware)
}

/// Which extension formats this build reads, including those that open without a provider.
fn extension_features() -> Vec<(String, alpha2_engine::Feature)> {
    let names = alpha2_extensions::Registry::with_defaults().names();
    ["svg", "animated-image", "lottie", "exr", "pdf"]
        .into_iter()
        .map(|format| (format, names.contains(&format)))
        .chain([
            (
                "image-sequence",
                alpha2_extensions::Registry::reads_image_sequences(),
            ),
            ("latex", alpha2_extensions::Registry::reads_latex()),
        ])
        .map(|(format, built)| {
            (
                format!("extensions.{format}"),
                if built {
                    alpha2_engine::Feature::available()
                } else {
                    alpha2_engine::Feature::unavailable("this host was built without it")
                },
            )
        })
        .collect()
}

pub(crate) fn media_selections(
    report: &alpha2_assets::ConformReport,
) -> serde_json::Map<String, Value> {
    report
        .sources
        .iter()
        .map(|source| {
            (
                source.source_id.as_str().to_owned(),
                json!(source.selection),
            )
        })
        .collect()
}

enum CacheLookup {
    Hit(Box<BakedFrame>),
    /// Rendered, and baked under this key (pinned or not) when the cache takes it.
    Miss(Option<(String, bool)>),
}

/// Planned ahead so the cache reader reads them while the export handles earlier frames; the key
/// is `None` for a frame a bypassed clip keeps live.
#[derive(Default)]
struct CacheReads {
    planned: std::collections::VecDeque<(MediaTime, Option<(String, bool)>)>,
}

impl CacheReads {
    /// Plans up to [`crate::render_cache::READ_AHEAD_FRAMES`] frames after `time`. A frame whose
    /// intent cannot be worked out ends the plan; it fails when the export reaches it.
    fn plan(
        &mut self,
        cache: &mut crate::render_cache::RenderCache,
        exporter: &Exporter,
        snapshot: &EngineProject,
        time: MediaTime,
    ) {
        let ahead = u32::try_from(crate::render_cache::READ_AHEAD_FRAMES).unwrap_or(u32::MAX);
        let Ok(upcoming) = exporter.upcoming_times(ahead.saturating_add(1)) else {
            return;
        };
        for upcoming in upcoming.into_iter().filter(|upcoming| *upcoming > time) {
            if self
                .planned
                .back()
                .is_some_and(|(planned, _)| *planned >= upcoming)
            {
                continue;
            }
            let Ok(intent) = frame_cache_intent(snapshot, upcoming) else {
                break;
            };
            self.planned
                .push_back((upcoming, cache_key(cache, intent, upcoming, exporter)));
        }
        for (_, key) in &self.planned {
            if let Some((key, _)) = key {
                cache.request(key);
            }
        }
    }
}

/// `None` for a frame kept live.
fn cache_key(
    cache: &crate::render_cache::RenderCache,
    intent: alpha2_model::CacheIntent,
    time: MediaTime,
    exporter: &Exporter,
) -> Option<(String, bool)> {
    (intent != alpha2_model::CacheIntent::Bypass).then(|| {
        (
            cache.key(time, exporter.frame_rate()),
            intent == alpha2_model::CacheIntent::Pin,
        )
    })
}

fn render_cache_lookup(
    cache: Option<&mut crate::render_cache::RenderCache>,
    reads: &mut CacheReads,
    exporter: &Exporter,
    snapshot: &EngineProject,
    time: MediaTime,
) -> Result<CacheLookup, HostPipelineError> {
    let Some(cache) = cache else {
        return Ok(CacheLookup::Miss(None));
    };
    if reads
        .planned
        .front()
        .is_some_and(|(planned, _)| *planned != time)
    {
        reads.planned.clear();
    }
    let key = match reads.planned.pop_front() {
        Some((_, key)) => key,
        None => cache_key(cache, frame_cache_intent(snapshot, time)?, time, exporter),
    };
    if let Some((key, _)) = &key {
        cache.request(key);
    }
    reads.plan(cache, exporter, snapshot, time);
    let Some((key, pinned)) = key else {
        cache.bypass();
        return Ok(CacheLookup::Miss(None));
    };
    Ok(match cache.read(&key) {
        Some(frame) => CacheLookup::Hit(Box::new(frame)),
        None => CacheLookup::Miss(Some((key, pinned))),
    })
}

/// A bypassed clip keeps the frame live; a pinned one pins it.
fn frame_cache_intent(
    snapshot: &EngineProject,
    time: MediaTime,
) -> Result<alpha2_model::CacheIntent, HostPipelineError> {
    let frame = snapshot
        .evaluate(time)
        .map_err(HostPipelineError::from_error)?;
    let intents = frame.visual.iter().map(|clip| clip.cache);
    Ok(
        if intents
            .clone()
            .any(|intent| intent == alpha2_model::CacheIntent::Bypass)
        {
            alpha2_model::CacheIntent::Bypass
        } else if intents
            .clone()
            .any(|intent| intent == alpha2_model::CacheIntent::Pin)
        {
            alpha2_model::CacheIntent::Pin
        } else {
            alpha2_model::CacheIntent::Auto
        },
    )
}

/// A rebuilt host may render differently, so its frames never meet another build's.
///
/// Read at startup, before an upgrade can replace the file; on Linux through `/proc/self/exe`,
/// which survives the path being replaced. An unreadable binary leaves the render cache unused,
/// since a digest of nothing would be every unreadable build's.
///
/// # Errors
/// Why the running executable cannot be read.
pub(crate) fn host_binary_digest() -> Result<[u8; 32], String> {
    static DIGEST: std::sync::OnceLock<Result<[u8; 32], String>> = std::sync::OnceLock::new();
    #[cfg(test)]
    if INJECT_UNREADABLE_BINARY.with(std::cell::Cell::get) {
        return Err("injected: the running executable cannot be read".to_owned());
    }
    DIGEST
        .get_or_init(|| {
            #[cfg(target_os = "linux")]
            let file = std::fs::File::open("/proc/self/exe");
            #[cfg(not(target_os = "linux"))]
            let file = std::env::current_exe().and_then(std::fs::File::open);
            file.and_then(sha256_of)
                .map_err(|error| format!("the running executable cannot be read: {error}"))
        })
        .clone()
}

/// Streamed, since freeing one buffer the size of the binary raises glibc's mmap threshold for
/// the rest of the process.
fn sha256_of(mut file: std::fs::File) -> std::io::Result<[u8; 32]> {
    use sha2::Digest;
    use std::io::Read;
    let mut hasher = sha2::Sha256::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => return Ok(hasher.finalize().into()),
            Ok(read) => hasher.update(&chunk[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static INJECT_UNREADABLE_BINARY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
