use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::*;
use crate::audio::{WindowedAudioSources, merge_sample_ranges};
use crate::decode::{
    BackwardRun, DecodeBudgetState, DecodeScheduler, ExportDecodeState, HardwareFallbackCounts,
    backward_run, unique_decoded_frame_bytes,
};
use crate::decode::{DecodeBudget, DecodeJob, DecodedSourceFrame};
use crate::encode::EncodeWorker;
use crate::encode::{EncodeChannelDepth, EncodeCommand, PipelineFailure};
use crate::memory::InFlightBudget;
use crate::metrics::{ExportMetrics, add_stage_split_metrics, export_pipeline_limits};
use crate::protocol::EffectRequest;
use crate::protocol::{
    AudioQualityRequest, HostError, LoudnessRequest, RateRequest, Request, VideoQualityRequest,
};
use crate::trace::{AudioBlockTrace, ExportTrace, VideoFrameTrace};
use alpha2_engine::{ExportFrameNeeds, ExportStepTimings};
use alpha2_eval::FrameNeed;
use alpha2_media::Decoder as _;
use alpha2_media::{
    AudioBlock, AudioBlockProvider, BitrateMode, CancelToken, ColorMetadata, DecodedVideoFrame,
    Orientation, PixelFormat, Plane, QualityLevel, Rect, SampleAspectRatio, SourceId,
    VideoRateControl,
};
use alpha2_model::{ClipId, MediaKind, Project};
use alpha2_native::{NativeAudioCodec, NativeVideoCodec};
use alpha2_render::{FrameSubmitTimings, InputSpec, RenderSize};
use alpha2_time::{MediaTime, TimeRange};
use serde_json::{Value, json};

#[cfg(feature = "extensions")]
fn engine_project(project: &Project) -> alpha2_engine::EngineProject {
    alpha2_engine::EngineProject::new(project.clone()).expect("a valid project")
}

/// A refusal as the host answers it.
fn parse_request(line: &str) -> Result<Request, HostError> {
    crate::protocol::parse_request(line).map_err(HostError::from)
}

mod alpha_sources;
mod audio;
mod audio_export;
mod conform;
mod conformance;
mod copy;
mod cpu_renderer;
#[cfg(all(target_os = "windows", feature = "hwencode"))]
mod d3d12va_encode;
mod decode_handover;
mod decode_plan;
mod decoder_sessions;
mod device_hung;
#[cfg(all(target_os = "linux", feature = "hwencode"))]
mod device_lost;
mod diagnose;
mod edit;
mod encoder_refusal;
mod evidence;
mod export_pipeline;
mod extract;
mod failures;
mod frame_mix;
mod gpu_encode;
mod gpu_renderer;
mod gpu_resident;
mod hardware_decode;
pub(crate) mod https_server;
mod media_time_map;
mod openh264;
mod outputs;
mod paths;
mod plugins;
mod providers;
mod proxy;
mod readback_failure;
mod reader_child;
#[cfg(feature = "extensions")]
mod readers;
mod remote_media;
mod render_cache;
mod rendering;
mod request_isolation;
mod request_watch;
mod requests;
#[cfg(all(target_os = "linux", feature = "hwencode"))]
mod smaller_export;
mod stalls;
mod stills;
mod time_offset;

pub(crate) fn sources<K: Eq + std::hash::Hash>(
    files: impl IntoIterator<Item = (K, PathBuf)>,
) -> HashMap<K, alpha2_host_media::remote::SourceLocation> {
    files
        .into_iter()
        .map(|(id, path)| (id, path.into()))
        .collect()
}

pub(crate) fn request_project(document: &impl ToString) -> crate::request_project::RequestProject {
    crate::request_project::RequestProject::read(&document.to_string()).expect("project")
}

pub(crate) fn locations<K: Eq + std::hash::Hash + Clone>(
    files: &HashMap<K, PathBuf>,
) -> HashMap<K, alpha2_host_media::remote::SourceLocation> {
    sources(files.clone())
}

fn conform_as_a_request(request: crate::protocol::ConformRequest) -> Result<Value, HostError> {
    let _request = crate::termination::current_request()
        .is_none()
        .then(|| crate::termination::terminations().begin_request("conform-of-a-test"));
    crate::host::conform_media(request, VideoDecodePolicy::Software)
}

/// Devices created and named from many threads at once crash inside the Vulkan loader
/// (`vkSetDebugUtilsObjectNameEXT`).
pub(crate) fn gpu_test_lock()
-> alpha2_gpu::validation_log::TestTurn<std::sync::MutexGuard<'static, ()>> {
    static GPU_TEST_LOCK: Mutex<()> = Mutex::new(());
    alpha2_native::require_pinned_ffmpeg_for_tests();
    alpha2_gpu::validation_log::TestTurn::new(
        GPU_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

fn create_gpu_test_host(policy: VideoDecodePolicy) -> Result<Host, HostError> {
    create_host_with(policy, crate::config::RendererPolicy::Gpu)
}

fn create_host(policy: VideoDecodePolicy) -> Result<Host, HostError> {
    let renderer = crate::config::RendererPolicy::from_env().map_err(HostError::invalid_input)?;
    create_host_with(policy, renderer)
}

fn create_host_with(
    policy: VideoDecodePolicy,
    renderer: crate::config::RendererPolicy,
) -> Result<Host, HostError> {
    #[cfg(all(target_os = "windows", feature = "hwencode"))]
    if crate::d3d12va_probe::injected() {
        return crate::create_host_with(policy, renderer);
    }
    if renderer == crate::config::RendererPolicy::Cpu {
        return crate::create_host_with(policy, renderer);
    }
    let mut seeds = SHARED_HOST_DEVICES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (lost, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *seeds)
        .into_iter()
        .partition(|seed| seed.lost.load(std::sync::atomic::Ordering::Acquire));
    *seeds = kept;
    // `wgpu`'s queue drop waits in `vkQueueWaitIdle` without a timeout.
    std::mem::forget(lost);
    if let Some(seed) = seeds
        .iter()
        .find(|seed| seed.policy == policy && seed.renderer == renderer)
    {
        return host_on_shared_device(seed);
    }
    let rgba8 = crate::INJECT_RGBA8_INTERMEDIATE.with(std::cell::Cell::take);
    let host = crate::create_host_with(policy, renderer)?;
    crate::INJECT_RGBA8_INTERMEDIATE.with(|inject| inject.set(rgba8));
    if shared_gpu(&host).is_none() {
        return if rgba8 {
            crate::create_host_with(policy, renderer)
        } else {
            Ok(host)
        };
    }
    let seed = SharedHostDevice {
        policy,
        renderer,
        host,
        lost: Arc::default(),
    };
    let fresh = host_on_shared_device(&seed);
    seeds.push(seed);
    fresh
}

struct SharedHostDevice {
    policy: VideoDecodePolicy,
    renderer: crate::config::RendererPolicy,
    host: Host,
    lost: Arc<std::sync::atomic::AtomicBool>,
}

static SHARED_HOST_DEVICES: Mutex<Vec<SharedHostDevice>> = Mutex::new(Vec::new());

fn shared_gpu(host: &Host) -> Option<alpha2_gpu::GpuContext> {
    #[cfg(all(target_os = "linux", feature = "hwdevice"))]
    return host
        .shared_vulkan
        .as_ref()
        .map(alpha2_native_gpu::SharedVulkanContext::gpu);
    #[cfg(all(target_os = "macos", feature = "hwdevice"))]
    return host
        .shared_metal
        .as_ref()
        .map(alpha2_native_gpu::SharedMetalContext::gpu);
    #[cfg(all(target_os = "windows", feature = "hwdevice"))]
    return host
        .shared_d3d12
        .as_ref()
        .map(alpha2_native_gpu::SharedD3D12Context::gpu);
    #[cfg(not(any(
        all(target_os = "linux", feature = "hwdevice"),
        all(target_os = "macos", feature = "hwdevice"),
        all(target_os = "windows", feature = "hwdevice")
    )))]
    {
        let _ = host;
        None
    }
}

/// Mirrors the end of `create_gpu_host_with_adapter`.
fn host_on_shared_device(seed: &SharedHostDevice) -> Result<Host, HostError> {
    let shared = &seed.host;
    let gpu = shared_gpu(shared).expect("a seed host has a shared device");
    let gpu = if crate::INJECT_RGBA8_INTERMEDIATE.with(std::cell::Cell::take) {
        gpu.with_rgba8_intermediate()
    } else {
        gpu
    };
    let gpu_log = Arc::new(alpha2_gpu::GpuDiagnosticLog::default());
    let logged = Arc::clone(&gpu_log);
    let lost = Arc::clone(&seed.lost);
    gpu.set_diagnostic_handler(move |diagnostic: GpuDiagnostic| {
        alpha2_os::diagnostic!("alpha2-host {diagnostic}");
        logged.push(diagnostic);
        if logged.device_lost() {
            lost.store(true, std::sync::atomic::Ordering::Release);
        }
    });
    alpha2_os::diagnostic!("gpu tests on {}", gpu.capabilities().summary());
    let mut renderer = Renderer::new(gpu);
    renderer.set_gpu_memory_budget(
        shared
            .renderer
            .gpu()
            .and_then(alpha2_render::Renderer::gpu_memory_budget),
    );
    renderer.set_gpu_wait_timeout(crate::config::configured_gpu_wait_timeout());
    let builtins = renderer
        .register_builtins()
        .map_err(|diagnostics| {
            HostError::new(
                "EFFECT_ERROR",
                format!("built-in effect registration failed: {diagnostics}"),
            )
        })?
        .into_iter()
        .map(|id| (id.as_str().to_owned(), id.version()))
        .collect::<HashSet<_>>();
    #[cfg(all(target_os = "linux", feature = "hwdevice"))]
    let mut host = Host::new_with_vulkan(
        renderer,
        builtins,
        shared.shared_vulkan.clone(),
        seed.policy,
    );
    #[cfg(all(target_os = "macos", feature = "hwdevice"))]
    let mut host =
        Host::new_with_metal(renderer, builtins, shared.shared_metal.clone(), seed.policy);
    #[cfg(all(target_os = "windows", feature = "hwdevice"))]
    let mut host =
        Host::new_with_d3d12(renderer, builtins, shared.shared_d3d12.clone(), seed.policy);
    #[cfg(not(any(
        all(target_os = "linux", feature = "hwdevice"),
        all(target_os = "macos", feature = "hwdevice"),
        all(target_os = "windows", feature = "hwdevice")
    )))]
    let mut host = Host::new(renderer, builtins, seed.policy);
    let device = host.device_mut();
    device
        .hardware_decode_unavailable
        .clone_from(&shared.hardware_decode_unavailable);
    device.encode_adapters = shared.encode_adapters.clone();
    device.adapter_choice.clone_from(&shared.adapter_choice);
    device.gpu_log = gpu_log;
    Ok(host)
}

/// Asserts that `budget` is the default, possibly fitted to a small machine or the device memory.
fn assert_unrequested(budget: &Value) {
    assert!(
        ["default", "machine", "gpu"].contains(&budget["source"].as_str().unwrap_or_default()),
        "{budget}"
    );
}

/// Stops the run on anything but the pinned `FFmpeg` SDK.
fn corpus(name: &str) -> PathBuf {
    alpha2_native::require_pinned_ffmpeg_for_tests();
    alpha2_test_support::corpus(name)
}

/// `input` is JSON lines, each sent as one frame. Cancels are answered first, as they would be when
/// the input is written at once.
fn serve_input(
    serving: &mut Serving,
    input: &[u8],
    unusable: &crate::Unusable<'_>,
) -> (Result<crate::Served, HostError>, Vec<u8>) {
    let captured = crate::serve_io::Captured::default();
    let out = captured.responder();
    let frames = crate::serve_io::frames_of_lines(input);
    let requests = crate::serve_io::requests_of(&frames, &out, &serving.lifecycle);
    let served = serve_requests(serving, &requests, &out, unusable);
    (served, captured.bytes())
}

/// The answers' headers, without `state` messages.
fn answers_of(output: &[u8]) -> Vec<Value> {
    crate::serve_io::messages_of(output)
        .into_iter()
        .map(|(header, _)| header)
        .filter(|message| message["type"] != "state")
        .collect()
}

/// The headers of what a child wrote to stdout after the frames' magic; libtest writes before it.
fn child_messages(stdout: &[u8]) -> Vec<Value> {
    let mut stdout = stdout;
    alpha2_host_protocol::host_frames::skip_to_magic(&mut stdout, usize::MAX)
        .expect("a slice reads")
        .unwrap_or_else(|| panic!("no magic in {}", String::from_utf8_lossy(stdout)));
    crate::serve_io::messages_of(stdout)
        .into_iter()
        .map(|(header, _)| header)
        .collect()
}

/// `serve`'s flags from `ALPHA2_TEST_SERVE_ARGS`, for a child that runs `serve`.
fn test_serve_limits() -> crate::lifecycle::ServeOptions {
    let args = std::env::var("ALPHA2_TEST_SERVE_ARGS").unwrap_or_default();
    let mut args = std::iter::once("serve")
        .chain(args.split_whitespace())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    crate::reader_policy::take_flags(&mut args).expect("ALPHA2_TEST_SERVE_ARGS");
    crate::lifecycle::ServeOptions::from_args(args.into_iter().skip(1))
        .expect("ALPHA2_TEST_SERVE_ARGS")
}

fn no_gpu(_: VideoDecodePolicy) -> Result<Host, HostError> {
    Err(HostError::new(
        "GPU_INIT_FAILED",
        "could not acquire a GPU device: none in this test",
    ))
}

fn cursor_of(clip: &str) -> crate::decode::DecodeCursorKey {
    (
        SourceId::new("video-source").expect("source ID"),
        ClipId::new(clip).expect("clip ID"),
        None,
    )
}

fn run_job(clip: &str, times: &[i64]) -> DecodeJob {
    let (source, clip_id, _) = cursor_of(clip);
    DecodeJob {
        generation: 0,
        index: 0,
        time: MediaTime::ZERO,
        needs: vec![FrameNeed {
            reader: None,
            clip_id,
            source_id: source,
            media_time: MediaTime::from_ticks(times[0]),
            following: false,
            reduction: 1,
        }],
        reverse_runs: HashMap::from([(
            cursor_of(clip),
            times.iter().copied().map(MediaTime::from_ticks).collect(),
        )]),
    }
}

fn ticks(times: &[MediaTime]) -> Vec<i64> {
    times.iter().map(|time| time.ticks()).collect()
}

fn presented(state: &mut ExportDecodeState, clip: &str, ticks: i64) -> i64 {
    let (source, clip, _) = cursor_of(clip);
    state
        .decode_need(
            &FrameNeed {
                reader: None,
                clip_id: clip,
                source_id: source,
                media_time: MediaTime::from_ticks(ticks),
                following: false,
                reduction: 1,
            },
            &CancelToken::default(),
        )
        .expect("decodes")
        .expect("a video frame")
        .frame
        .pts()
        .ticks()
}

fn write_float_wav(path: &Path, sample_rate: u32, samples: &[f32]) {
    let data_bytes = u32::try_from(samples.len() * 4).expect("WAV fits");
    let mut bytes = Vec::with_capacity(44 + samples.len() * 4);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&3_u16.to_le_bytes()); // IEEE float
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    bytes.extend_from_slice(&4_u16.to_le_bytes());
    bytes.extend_from_slice(&32_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write WAV");
}

fn image_and_tone_project(end_ticks: i64, sample_rate: u32) -> Value {
    let clip = |id: &str, source: &str| {
        json!({
            "id": id, "source_id": source,
            "timeline_range": {"start": 0, "end": end_ticks},
            "source_range": {"start": 0, "end": end_ticks}
        })
    };
    json!({
        "schema_version": 1,
        "id": "loudness",
        "name": "Loudness",
        "settings": {
            "width": 64, "height": 48,
            "frame_rate": {"num": 30, "den": 1},
            "sample_rate": sample_rate
        },
        "sources": [
            {"id": "image", "locator": "fixture://image", "kind": "image"},
            {"id": "tone", "locator": "fixture://tone", "kind": "audio"}
        ],
        "timeline": {"tracks": [
            {"id": "video", "name": "Video", "kind": "video",
             "clips": [clip("image-clip", "image")]},
            {"id": "audio", "name": "Audio", "kind": "audio",
             "clips": [clip("tone-clip", "tone")]}
        ]}
    })
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
fn vulkan_video_context() -> Option<alpha2_native_gpu::SharedVulkanContext> {
    let context = alpha2_test_support::available!(
        alpha2_test_support::Capability::VulkanVideo,
        alpha2_native_gpu::SharedVulkanContext::create()
            .map_err(|error| format!("no Vulkan video decode device ({error:?})"))
    )?;
    // A debug build loads the system validation layer, and one older than 1.4 crashes inside
    // FFmpeg's video session setup.
    if let Some(hazard) = context.video_session_hazard() {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::VulkanVideo,
            "{hazard}; run a release build, or point VK_LAYER_PATH at the 1.4 layer \
             scripts/fetch-vulkan-validation-layer.sh fetches"
        );
        return None;
    }
    Some(context)
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode"
))]
fn h264_gpu_output(host: &Host) -> Result<alpha2_native::HardwareEncodeCapability, String> {
    // A Windows device may encode HEVC or AV1 but not H.264.
    #[cfg(target_os = "windows")]
    return host
        .gpu_output_candidate(NativeVideoCodec::H264, None)
        .map(|(_, capability)| capability)
        .map_err(|refusal| refusal.reason);
    #[cfg(not(target_os = "windows"))]
    host.gpu_output_capability()
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode"
))]
fn gpu_output_host(
    policy: VideoDecodePolicy,
) -> Option<(Host, alpha2_native::HardwareEncodeCapability)> {
    let host = create_host(policy).expect("host");
    match h264_gpu_output(&host) {
        Ok(capability) => Some((host, capability)),
        Err(reason) => {
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::GpuResident,
                "no GPU-resident H.264 output here ({reason})"
            );
            None
        }
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode"
))]
#[allow(clippy::unnecessary_wraps)]
fn imports_decoded(host: &Host, codec: &str) -> Option<bool> {
    #[cfg(target_os = "linux")]
    return Some(
        host.hardware_decode_ready()
            && host
                .shared_vulkan
                .as_ref()
                .is_some_and(|context| context.decode_codecs().contains(&codec)),
    );
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    return (codec == "h264").then(|| host.hardware_decode_ready());
}

fn decoded_luma(path: &Path) -> Vec<Vec<u8>> {
    decoded_planes(path)
        .into_iter()
        .map(|mut planes| planes.swap_remove(0))
        .collect()
}

fn decoded_planes(path: &Path) -> Vec<Vec<Vec<u8>>> {
    let mut video = alpha2_native::NativeDecoder::open(path).expect("open video");
    let cancel = CancelToken::default();
    let mut frames = Vec::new();
    loop {
        match video.decode_next(&cancel).expect("decode video") {
            alpha2_media::DecodeEvent::Video(frame) => {
                frames.push(
                    frame
                        .planes
                        .iter()
                        .map(|plane| {
                            plane
                                .bytes
                                .chunks(plane.stride as usize)
                                .take(plane.height as usize)
                                .flat_map(|row| row[..plane.width as usize].iter().copied())
                                .collect()
                        })
                        .collect(),
                );
            }
            alpha2_media::DecodeEvent::EndOfStream => return frames,
            _ => {}
        }
    }
}

fn conform_project(recorded: &Value) -> Value {
    json!({
        "schema_version": 1, "id": "conform", "name": "Conform",
        "settings": {"width": 96, "height": 64, "frame_rate": {"num": 12, "den": 1}, "sample_rate": 48_000},
        "sources": [
            {"id": "video", "locator": "asset://video", "kind": "video", "fingerprint": recorded},
            {"id": "unused", "locator": "asset://unused", "kind": "video"}
        ],
        "timeline": {"tracks": [
            {"id": "v1", "name": "V1", "kind": "video", "clips": [{
                "id": "clip", "source_id": "video",
                "timeline_range": {"start": 0, "end": 120_000},
                "source_range": {"start": 0, "end": 120_000}
            }]}
        ]}
    })
}

fn sha256_hex(path: &Path) -> String {
    use sha2::Digest as _;
    crate::assets::hex(&sha2::Sha256::digest(std::fs::read(path).expect("read")))
}

fn resolve(
    project: &Value,
    originals: &[(&str, PathBuf)],
    proxies: &[(&str, PathBuf)],
    purpose: alpha2_assets::MediaPurpose,
) -> crate::assets::ResolvedMedia {
    let project = Project::from_json(&project.to_string()).expect("project");
    let originals = originals
        .iter()
        .map(|(id, path)| ((*id).to_owned(), path.clone().into()))
        .collect::<HashMap<_, _>>();
    let mut proxy_map = HashMap::<String, Vec<crate::assets::ProxyRequest>>::new();
    for (id, path) in proxies {
        proxy_map
            .entry((*id).to_owned())
            .or_default()
            .push(crate::assets::ProxyRequest::at(path.clone()));
    }
    let no_frames = HashMap::new();
    let media = crate::assets::RequestMedia {
        originals: &originals,
        proxies: &proxy_map,
        frames: &no_frames,
        remote: None,
    };
    crate::assets::resolve_media(
        &project,
        &media,
        &media,
        purpose,
        &crate::assets::HardwareVideoDecode::None,
    )
    .expect("local media")
}

fn still_project(background: [f32; 3], cache: &str) -> Value {
    let mut project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    project["sources"] = json!([{"id": "image", "locator": "fixture://image", "kind": "image"}]);
    let tracks = project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks");
    tracks.truncate(1);
    tracks[0]["clips"][0]["cache"] = json!(cache);
    project["settings"]["background"] =
        json!({"red": background[0], "green": background[1], "blue": background[2]});
    project
}

/// No `.` or `..`, and on Windows no `\\?\` prefix from `std::fs::canonicalize`.
fn names_written_file(named: &Path, written: &Path) -> bool {
    named.is_absolute()
        && named.components().all(|part| {
            !matches!(
                part,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
        && !named.to_string_lossy().starts_with(r"\\?\")
        && std::fs::canonicalize(named).ok() == std::fs::canonicalize(written).ok()
        && named.is_file()
}

#[cfg(feature = "extensions")]
fn source_opener() -> Arc<dyn alpha2_extensions::SourceOpener> {
    Arc::new(alpha2_extensions::Registry::with_defaults())
}

fn scratch_directory(name: &str) -> alpha2_test_support::ScratchDir {
    alpha2_native::require_pinned_ffmpeg_for_tests();
    alpha2_test_support::scratch_dir(name)
}

fn stream_spans(path: &Path) -> ((i64, i64), (i64, i64)) {
    let cancel = CancelToken::default();
    let mut video = (i64::MAX, i64::MIN);
    let mut decoder = alpha2_native::NativeDecoder::open(path).expect("open video");
    loop {
        match decoder.decode_next(&cancel).expect("decode video") {
            alpha2_media::DecodeEvent::Video(frame) => {
                let start = frame.pts.ticks();
                let end = start + frame.duration.map_or(0, alpha2_time::MediaTime::ticks);
                video = (video.0.min(start), video.1.max(end));
            }
            alpha2_media::DecodeEvent::EndOfStream => break,
            _ => {}
        }
    }
    let mut audio = (i64::MAX, i64::MIN);
    let mut decoder = alpha2_native::NativeAudioDecoder::open(path, 48_000).expect("open audio");
    loop {
        match decoder.decode_next(&cancel).expect("decode audio") {
            alpha2_media::DecodeEvent::Audio(block) => {
                let tick = |sample: i64| sample * alpha2_time::TICKS_PER_SECOND / 48_000;
                let frames = i64::try_from(block.frames()).expect("frames");
                audio = (
                    audio.0.min(tick(block.start_sample)),
                    audio.1.max(tick(block.start_sample + frames)),
                );
            }
            alpha2_media::DecodeEvent::EndOfStream => break,
            _ => {}
        }
    }
    (video, audio)
}

fn decode_worker_config(
    providers: Arc<alpha2_host_pipeline::providers::ProviderMedia>,
    concurrency: usize,
) -> crate::decode::DecodeWorkerConfig {
    crate::decode::DecodeWorkerConfig {
        providers,
        decoding: std::sync::Arc::default(),
        depth: 2,
        byte_budget: crate::memory::ByteBudget::exact(256 << 20),
        concurrency,
        decoder_shards: concurrency,
        decoder_threads: 1,
        hardware_decoder_threads: 1,
        max_sessions: concurrency,
        reads: Arc::default(),
        software_only: Arc::default(),
        reverse_cache_bytes: 0,
        reverse_hardware_surfaces: 0,
        stall_timeout: Duration::from_secs(20),
        #[cfg(all(target_os = "linux", feature = "hwdecode"))]
        shared_vulkan: None,
        #[cfg(all(target_os = "macos", feature = "hwdecode"))]
        shared_metal: None,
        #[cfg(all(target_os = "windows", feature = "hwdecode"))]
        shared_d3d12: None,
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        hardware_required: false,
        stall: None,
    }
}

fn decode_worker_over(
    asset: PathBuf,
    concurrency: usize,
    configure: impl FnOnce(&mut crate::decode::DecodeWorkerConfig),
) -> crate::decode::DecodeWorker {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let assets = HashMap::from([("video-source".to_owned(), asset)]);
    let mut config = decode_worker_config(
        alpha2_host_pipeline::providers::ProviderMedia::none(),
        concurrency,
    );
    configure(&mut config);
    crate::decode::DecodeWorker::spawn(
        &project,
        &crate::tests::locations(&assets),
        &config,
        CancelToken::default(),
        PipelineFailure::default(),
    )
    .expect("decode worker")
}

fn stall_report(
    error: crate::error::HostPipelineError,
) -> (&'static str, crate::failure::FailureClass) {
    let error = HostError::from(error);
    let class = crate::failure::classify_failure(
        error.code,
        &error.message,
        error.evidence,
        crate::failure::ExportPhase::Decode,
        &alpha2_gpu::GpuDiagnosticSnapshot::default(),
    );
    (error.code, class)
}

/// Aborts the process if `body` has not returned within `limit`, so a hung wait fails instead of
/// hanging the run.
fn within<T>(limit: Duration, what: &str, body: impl FnOnce() -> T) -> T {
    let (done, finished) = mpsc::channel::<()>();
    let what = what.to_owned();
    let watchdog = std::thread::spawn(move || {
        if finished.recv_timeout(limit) == Err(mpsc::RecvTimeoutError::Timeout) {
            eprintln!("{what} did not return within {limit:?}");
            std::process::abort();
        }
    });
    let value = body();
    drop(done);
    watchdog.join().expect("watchdog");
    value
}
