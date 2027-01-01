use crate::protocol::{HostError, codec_capabilities_json, decode_capabilities_json};
use crate::renderer_backend::RendererBackend;
use alpha2_gpu::CapabilityTier;
use alpha2_native::ffmpeg_runtime_identity;
#[cfg(all(target_os = "windows", feature = "hwdecode"))]
use alpha2_native_gpu::SharedD3D12Context;
#[cfg(all(target_os = "macos", feature = "hwdecode"))]
use alpha2_native_gpu::SharedMetalContext;
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
use alpha2_native_gpu::SharedVulkanContext;
use alpha2_render::CpuRenderer;
use alpha2_time::TimeRange;
use serde_json::{Value, json};

use super::Host;
use super::prepare::CPU_RUNTIME_EFFECT;

impl Host {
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

    pub fn capability_report(&self) -> alpha2_engine::CapabilityReport {
        let mut encode = codec_capabilities_json();
        let gpu_output_path = self.gpu_output_path();
        encode["h264"] = crate::protocol::h264_status_json(&encode["video"], &gpu_output_path);
        encode["gpuOutputPath"] = gpu_output_path;
        let proxy_generation = if encode["h264"]["status"] == "unavailable" {
            alpha2_engine::Feature::unavailable(
                encode["h264"]["reason"]
                    .as_str()
                    .unwrap_or("this host has no H.264 encoder"),
            )
        } else {
            alpha2_engine::Feature::making(alpha2_host_protocol::requests::PROXY_RECIPE)
        };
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
            .with_feature("proxyGeneration", proxy_generation)
    }

    /// The report covers class, position (the error's mark, else the main loop's), device
    /// diagnostics, and current memory.
    pub(super) fn attach_failure(
        &self,
        error: HostError,
        position: Option<(crate::failure::ExportPhase, Option<u64>)>,
    ) -> HostError {
        let position = position.unwrap_or_else(|| self.failure.position());
        let mut facts = self.failure.facts();
        let mut error = error;
        if let RendererBackend::Gpu(renderer) = &self.renderer {
            let hung = matches!(
                error.code,
                "GPU_DEVICE_LOST" | "GPU_TIMEOUT" | "GPU_DEVICE_HUNG"
            )
            .then(|| renderer.hung_submission())
            .flatten();
            // A loss the renderer's own long submission explains is hung, whichever step met it.
            if let Some(report) = &hung
                && error.code != "GPU_DEVICE_HUNG"
            {
                error.code = "GPU_DEVICE_HUNG";
                error.message = format!("{} ({})", report.hung_error(), error.message);
            }
            let named = if error.code == "GPU_DEVICE_HUNG" {
                hung
            } else {
                renderer.longest_submission()
            };
            if let Some(submission) = named {
                facts.insert(
                    "gpuSubmission".to_owned(),
                    json!({
                        "gpuMs": (submission.gpu_ms * 10.0).round() / 10.0,
                        "submissions": submission.submissions,
                        "measured": submission.measured,
                        "watchdogMs": alpha2_gpu::watchdog_ms(),
                        "frameIndex": submission.frame.and_then(|frame| frame.frame_index),
                        "effects": submission.effects,
                        "predictedMs": submission.predicted_ms.map(|ms| (ms * 10.0).round() / 10.0),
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
            error.evidence.map(crate::error::Evidence::as_str),
            position,
            &gpu,
            diagnostics,
        );
        crate::failure::apply_error_details(&mut failure, error.details.as_ref());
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

/// The output's zero is `startTicks`, up to one frame before the requested start.
pub(crate) fn effective_range_json(range: TimeRange) -> Value {
    json!({
        "startTicks": range.start().ticks(),
        "endTicks": range.end().ticks(),
    })
}
