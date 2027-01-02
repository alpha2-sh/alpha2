use super::*;

#[test]
fn every_hardware_fallback_reason_reports_under_its_own_key() {
    use alpha2_native::HardwareDecodeFallback;

    let reasons = [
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
    let mut counts = HardwareFallbackCounts::default();
    for reason in reasons {
        counts.record(reason, reason.as_str());
    }
    let entries = counts.entries().collect::<Vec<_>>();
    assert_eq!(entries.len(), reasons.len());
    for reason in reasons {
        assert_eq!(
            entries
                .iter()
                .find(|(key, _)| *key == reason.as_str())
                .map(|(_, count)| *count),
            Some(1),
            "{} has no slot of its own",
            reason.as_str()
        );
    }
}

#[test]
fn the_first_fallback_message_per_reason_is_kept() {
    use alpha2_native::HardwareDecodeFallback::{DecoderOpenFailed, NoHardwareConfig};

    let mut counts = HardwareFallbackCounts::default();
    counts.record(
        NoHardwareConfig,
        "VideoToolbox has no hardware decoder for av1 here",
    );
    counts.record(NoHardwareConfig, "a later refusal");
    let before = counts.clone();
    let mut shard = HardwareFallbackCounts::default();
    shard.record(NoHardwareConfig, "a shard's refusal");
    shard.record(DecoderOpenFailed, "OSStatus -12906");
    counts.merge(&shard);
    assert_eq!(
        counts.messages().collect::<Vec<_>>(),
        [
            (
                "noHardwareConfig",
                "VideoToolbox has no hardware decoder for av1 here"
            ),
            ("decoderOpenFailed", "OSStatus -12906"),
        ]
    );
    assert_eq!(
        counts.entries().collect::<Vec<_>>(),
        [("noHardwareConfig", 3), ("decoderOpenFailed", 1)]
    );
    let since = counts.since(&before);
    assert_eq!(
        since.messages().collect::<Vec<_>>(),
        [("decoderOpenFailed", "OSStatus -12906")]
    );
    assert_eq!(
        since.entries().collect::<Vec<_>>(),
        [("noHardwareConfig", 1), ("decoderOpenFailed", 1)]
    );
}

/// On Linux the shared device is the renderer's Vulkan device, so a non-Vulkan `WGPU_BACKEND`
/// skips it.
#[test]
fn an_explicit_backend_without_the_shared_one_skips_the_shared_device() {
    use wgpu::Backends;
    assert_eq!(backend_excluded(None, Backends::VULKAN, "Vulkan"), None);
    assert_eq!(
        backend_excluded(
            Some(Backends::VULKAN | Backends::GL),
            Backends::VULKAN,
            "Vulkan"
        ),
        None
    );
    let reason = backend_excluded(
        Some(Backends::from_comma_list("gl")),
        Backends::VULKAN,
        "Vulkan",
    )
    .expect("GL leaves Vulkan out");
    assert!(reason.contains("WGPU_BACKEND"), "{reason}");

    let refuse = || -> Result<u8, std::io::Error> { panic!("an excluded device is not made") };
    let (context, unavailable) =
        shared_device_context(VideoDecodePolicy::Auto, true, Some(reason.clone()), refuse)
            .expect("auto");
    assert_eq!(context, None);
    assert_eq!(
        unavailable.as_deref(),
        cfg!(feature = "hwdecode").then_some(reason.as_str())
    );
    let (context, unavailable) = shared_device_context(
        VideoDecodePolicy::Software,
        true,
        Some(reason.clone()),
        refuse,
    )
    .expect("software");
    assert_eq!((context, unavailable), (None, None));
    if cfg!(feature = "hwdecode") {
        let error = shared_device_context(
            VideoDecodePolicy::HardwareRequired,
            true,
            Some(reason.clone()),
            refuse,
        )
        .expect_err("hardware is required");
        assert_eq!(error.code, "HARDWARE_DECODE_UNAVAILABLE");
        assert_eq!(error.message, reason);
    }
    let (context, unavailable) = shared_device_context(VideoDecodePolicy::Auto, true, None, || {
        Ok::<u8, std::io::Error>(7)
    })
    .expect("made");
    assert_eq!((context, unavailable), (Some(7), None));
}

/// A validation layer older than 1.4 crashes or hangs `FFmpeg`'s video sessions.
#[test]
fn a_video_session_hazard_keeps_hardware_decode_off_the_device() {
    let hazard = "the loaded Vulkan validation layer is 1.3.204".to_owned();
    assert_eq!(
        video_session_decode(VideoDecodePolicy::Auto, None).expect("auto"),
        None
    );
    assert_eq!(
        video_session_decode(VideoDecodePolicy::Software, Some(hazard.clone())).expect("software"),
        None
    );
    let auto = video_session_decode(VideoDecodePolicy::Auto, Some(hazard.clone())).expect("auto");
    assert_eq!(
        auto.as_deref(),
        cfg!(feature = "hwdecode").then_some(hazard.as_str())
    );
    if cfg!(feature = "hwdecode") {
        let error = video_session_decode(VideoDecodePolicy::HardwareRequired, Some(hazard.clone()))
            .expect_err("hardware is required");
        assert_eq!(error.code, "HARDWARE_DECODE_UNAVAILABLE");
        assert_eq!(error.message, hazard);
    }
}

/// The layer is requested through `VK_INSTANCE_LAYERS` in a child process so that a release build
/// and a 1.4 `VK_LAYER_PATH` reach it too.
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
#[test]
fn a_host_under_a_validation_layer_older_than_1_4_decodes_in_software() {
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::hardware_decode::old_validation_layer_host_child",
            "--ignored",
            "--nocapture",
        ])
        .env("VK_INSTANCE_LAYERS", "VK_LAYER_KHRONOS_validation")
        .env_remove("VK_LAYER_PATH")
        .output()
        .expect("child");
    alpha2_test_support::assert_child_ran(&output, "old_validation_layer_host_child");
    let stderr = String::from_utf8_lossy(&output.stderr);
    if let Some(note) = stderr.lines().find(|line| line.starts_with("skipped:")) {
        eprintln!("{note}");
    }
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
#[test]
#[ignore = "run by a_host_under_a_validation_layer_older_than_1_4_decodes_in_software"]
fn old_validation_layer_host_child() {
    let Some(context) = alpha2_test_support::available!(
        alpha2_test_support::Capability::VulkanVideo,
        alpha2_native_gpu::SharedVulkanContext::create()
            .map_err(|error| format!("no Vulkan video decode device ({error:?})"))
    ) else {
        return;
    };
    let Some(hazard) = context.video_session_hazard() else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::OldVulkanValidationLayer,
            "the system validation layer is {:?}, not one older than 1.4",
            context.validation_layer()
        );
        return;
    };
    drop(context);
    let host = create_gpu_test_host(VideoDecodePolicy::Auto).expect("an auto host starts");
    assert!(!host.hardware_decode_ready(), "{hazard}");
    assert_eq!(
        host.hardware_decode_unavailable.as_deref(),
        Some(hazard.as_str())
    );
    assert_eq!(
        host.hardware_video_decode(),
        crate::assets::HardwareVideoDecode::None
    );
    drop(host);
    let error = create_gpu_test_host(VideoDecodePolicy::HardwareRequired)
        .err()
        .expect("hardware-required refuses to start");
    assert_eq!(error.code, "HARDWARE_DECODE_UNAVAILABLE");
    assert_eq!(error.message, hazard);
}

/// Name, codec, 10-bit, size. 320x180 has a height no codec's block size divides, so surfaces are
/// taller than the picture (192 rows for H.264, 184 for HEVC and AV1); 10-bit imports as P010.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
const IMPORT_PARITY_STREAMS: [(&str, &str, bool, u32, u32); 8] = [
    ("h264-padded.mp4", "h264", false, 320, 180),
    ("hevc-padded.mp4", "hevc", false, 320, 180),
    ("hevc-main10-padded.mp4", "hevc", true, 320, 180),
    ("av1-padded.mp4", "av1", false, 320, 180),
    ("av1-10bit-padded.mp4", "av1", true, 320, 180),
    ("vp9-128.webm", "vp9", false, 192, 128),
    ("h264-high10.mp4", "h264", true, 128, 96),
    ("h264-clap.mp4", "h264", false, 98, 72),
];

/// `None` where the platform has no per-codec query (Windows), so the export itself says.
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
#[allow(clippy::unnecessary_wraps)]
fn decodes_in_hardware(
    context: &alpha2_native_gpu::SharedVulkanContext,
    codec: &str,
    ten_bit: bool,
) -> Option<bool> {
    Some(context.decode_codecs().contains(&codec) && (!ten_bit || context.supports_ten_bit()))
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
#[allow(clippy::unnecessary_wraps)]
fn decodes_in_hardware(
    context: &alpha2_native_gpu::SharedMetalContext,
    codec: &str,
    ten_bit: bool,
) -> Option<bool> {
    use alpha2_native_gpu::{VideoToolboxCodec, videotoolbox_hardware_decodes};
    let codec = match codec {
        "h264" => VideoToolboxCodec::H264,
        "hevc" => VideoToolboxCodec::Hevc,
        "vp9" => VideoToolboxCodec::Vp9,
        "av1" => VideoToolboxCodec::Av1,
        other => panic!("no VideoToolbox codec {other}"),
    };
    Some(videotoolbox_hardware_decodes(codec) && (!ten_bit || context.supports_ten_bit()))
}

#[cfg(all(target_os = "windows", feature = "hwdecode"))]
#[allow(clippy::unnecessary_wraps, clippy::trivially_copy_pass_by_ref)]
const fn decodes_in_hardware(_context: &(), _codec: &str, _ten_bit: bool) -> Option<bool> {
    None
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
fn parity_device() -> Option<alpha2_native_gpu::SharedVulkanContext> {
    vulkan_video_context()
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
fn parity_device() -> Option<alpha2_native_gpu::SharedMetalContext> {
    if let Some(reason) = alpha2_test_support::virtual_machine() {
        alpha2_test_support::skip!(alpha2_test_support::Capability::Videotoolbox, "{reason}");
        return None;
    }
    if !create_gpu_test_host(VideoDecodePolicy::Auto)
        .expect("host")
        .hardware_decode_ready()
    {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::Videotoolbox,
            "this host has no VideoToolbox decode"
        );
        return None;
    }
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    Some(alpha2_native_gpu::SharedMetalContext::from_gpu(gpu).expect("the shared Metal device"))
}

#[cfg(all(target_os = "windows", feature = "hwdecode"))]
fn parity_device() -> Option<()> {
    if create_gpu_test_host(VideoDecodePolicy::Auto)
        .expect("host")
        .hardware_decode_ready()
    {
        Some(())
    } else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::D3d12Video,
            "this host has no D3D12VA decode"
        );
        None
    }
}

/// Each export runs in a child because the frame capture is read from its environment. Decoding is
/// exact, so renders differ by at most one code where the 10-bit paths round to 8 bits apart; the
/// share of off-by-one samples is printed, not asserted, because 10-bit tie rounding differs by
/// GPU.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
#[allow(clippy::too_many_lines)]
fn an_imported_decoder_surface_renders_what_a_software_decode_does() {
    let _gpu = gpu_test_lock();
    let Some(device) = parity_device() else {
        return;
    };
    let directory = scratch_directory("import-parity");
    let mut checked = 0;
    for (name, codec, ten_bit, width, height) in IMPORT_PARITY_STREAMS {
        // Decoders answer per codec, not per profile, so only the export can say whether H.264
        // High 10 decodes in hardware.
        let claimed = if codec == "h264" && ten_bit {
            None
        } else {
            decodes_in_hardware(&device, codec, ten_bit)
        };
        if claimed == Some(false) {
            eprintln!("note: this device does not decode {name} in hardware");
            continue;
        }
        let capture = |policy: &str| {
            let path = directory.join(format!("{name}.{policy}.y4m"));
            let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "tests::hardware_decode::import_parity_child",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(
                    "ALPHA2_IMPORT_PARITY",
                    format!("{name}|{policy}|{width}|{height}"),
                )
                .env("ALPHA2_EXPORT_FRAMES_Y4M", &path)
                .env(
                    "ALPHA2_IMPORT_PARITY_OUTPUT",
                    directory.join(format!("{name}.{policy}.mp4")),
                )
                .output()
                .expect("child");
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{name} {policy}: {}\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            stdout
                .lines()
                .find_map(|line| {
                    line.split_once("ALPHA2-PARITY-UNSUPPORTED: ")
                        .map(|(_, reason)| reason)
                })
                .map_or_else(
                    || Ok(y4m_frames(&std::fs::read(&path).expect("captured frames"))),
                    |reason| Err(reason.to_owned()),
                )
        };
        let imported = match capture("hardware") {
            Ok(frames) => frames,
            Err(reason) => {
                assert!(
                    claimed.is_none(),
                    "{name}: the device claims it and the hardware export refused it: {reason}"
                );
                eprintln!("note: this device does not decode {name} in hardware ({reason})");
                continue;
            }
        };
        let software = capture("software").expect("a software decode");
        assert_eq!(imported.len(), software.len(), "{name}");
        assert!(!imported.is_empty(), "{name}");
        let mut widest = [0_u8; 3];
        let mut off_by_one = [0_u64; 3];
        let mut samples = [0_u64; 3];
        for (index, (imported, software)) in imported.iter().zip(&software).enumerate() {
            for (plane, (imported, software)) in imported.iter().zip(software).enumerate() {
                assert_eq!(
                    imported.len(),
                    software.len(),
                    "{name} frame {index} plane {plane}"
                );
                let worst = imported
                    .iter()
                    .zip(software)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap_or(0);
                // A surface sampled against the wrong extent is off by a hundred.
                assert!(
                    worst <= 1,
                    "{name} frame {index} plane {plane}: off by up to {worst} codes"
                );
                widest[plane] = widest[plane].max(worst);
                off_by_one[plane] += u64::try_from(
                    imported
                        .iter()
                        .zip(software)
                        .filter(|(a, b)| a != b)
                        .count(),
                )
                .expect("count");
                samples[plane] += u64::try_from(imported.len()).expect("samples");
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let shares =
            [0, 1, 2].map(|plane| 100.0 * off_by_one[plane] as f64 / samples[plane] as f64);
        eprintln!(
            "{name}: imported and software renders differ by at most {widest:?} codes (Y, U, V), \
             {shares:.3?} % of samples one code off"
        );
        checked += 1;
    }
    if checked == 0 {
        alpha2_test_support::skip!(
            if cfg!(target_os = "linux") {
                alpha2_test_support::Capability::VulkanVideo
            } else if cfg!(target_os = "macos") {
                alpha2_test_support::Capability::Videotoolbox
            } else {
                alpha2_test_support::Capability::D3d12Video
            },
            "no import parity stream decodes in hardware here"
        );
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn y4m_frames(bytes: &[u8]) -> Vec<[Vec<u8>; 3]> {
    let header_end = bytes
        .iter()
        .position(|&byte| byte == b'\n')
        .expect("header");
    let header = std::str::from_utf8(&bytes[..header_end]).expect("header text");
    let dimension = |prefix: char| {
        header
            .split(' ')
            .find_map(|field| field.strip_prefix(prefix))
            .and_then(|value| value.parse::<usize>().ok())
            .expect("dimension")
    };
    let (width, height) = (dimension('W'), dimension('H'));
    let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
    let sizes = [
        width * height,
        chroma_width * chroma_height,
        chroma_width * chroma_height,
    ];
    let mut frames = Vec::new();
    let mut rest = &bytes[header_end + 1..];
    while let Some(frame) = rest.strip_prefix(b"FRAME\n") {
        let (y, frame) = frame.split_at(sizes[0]);
        let (u, frame) = frame.split_at(sizes[1]);
        let (v, frame) = frame.split_at(sizes[2]);
        frames.push([y.to_vec(), u.to_vec(), v.to_vec()]);
        rest = frame;
    }
    assert!(rest.is_empty(), "a partial frame at the end");
    frames
}

/// A hardware export refused with a typed hardware decode failure prints
/// `ALPHA2-PARITY-UNSUPPORTED: <reason>` and passes; the parent decides whether the device claimed
/// the stream.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
#[ignore = "run by an_imported_decoder_surface_renders_what_a_software_decode_does"]
fn import_parity_child() {
    let request = std::env::var("ALPHA2_IMPORT_PARITY").expect("a stream and a policy");
    let mut fields = request.split('|');
    let (name, policy, width, height) = (
        fields.next().expect("name"),
        fields.next().expect("policy"),
        fields
            .next()
            .and_then(|w| w.parse::<u32>().ok())
            .expect("width"),
        fields
            .next()
            .and_then(|h| h.parse::<u32>().ok())
            .expect("height"),
    );
    let hardware = policy == "hardware";
    let mut host = create_gpu_test_host(if hardware {
        VideoDecodePolicy::HardwareRequired
    } else {
        VideoDecodePolicy::Software
    })
    .expect("host");
    let half = alpha2_time::TICKS_PER_SECOND / 2;
    let project = json!({
        "schema_version": 1, "id": "import-parity", "name": "Import parity",
        "settings": {"width": width, "height": height, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
        "sources": [{"id": "video", "locator": "fixture://video", "kind": "video"}],
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
            "id": "clip", "source_id": "video",
            "timeline_range": {"start": 0, "end": half},
            "source_range": {"start": 0, "end": half}
        }]}]}
    });
    let output = PathBuf::from(std::env::var_os("ALPHA2_IMPORT_PARITY_OUTPUT").expect("output"));
    let exported = host.export(
        crate::tests::request_project(&project),
        &crate::tests::sources([("video".to_owned(), corpus(name))]),
        &HashMap::new(),
        Vec::new(),
        0,
        half,
        RateRequest { num: 30, den: 1 },
        false,
        crate::protocol::ResolvedFormat {
            container: alpha2_media::Container::Mp4,
            video: NativeVideoCodec::Mpeg4Part2,
            audio: NativeAudioCodec::Aac,
            pixels: alpha2_media::PixelLayout::YUV420P,
        },
        None,
        VideoQualityRequest::Level(QualityLevel::High),
        AudioQualityRequest::Level(QualityLevel::High),
        None,
        &output,
        &mut |_| Ok(()),
    );
    let result = match exported.map_err(HostError::from) {
        Ok(result) => result,
        Err(error) if hardware && error.message.contains("hardware decode is required") => {
            println!("ALPHA2-PARITY-UNSUPPORTED: {}", error.message);
            return;
        }
        Err(error) => panic!("{name} {policy}: {}: {}", error.code, error.message),
    };
    let performance = &result["performance"];
    if hardware {
        assert_eq!(
            performance["hardwareImportFrames"],
            json!(15),
            "{name}: {result}"
        );
        assert_eq!(
            performance["softwareDecodedFrames"],
            json!(0),
            "{name}: {result}"
        );
    } else {
        assert_eq!(
            performance["softwareDecodedFrames"],
            json!(15),
            "{name}: {result}"
        );
    }
    let log = host.gpu_log.snapshot();
    assert!(
        log.entries.is_empty() && log.dropped == 0,
        "{name} {policy}: {log:?}"
    );
}

#[test]
#[allow(clippy::used_underscore_binding)]
fn every_yuv_layout_uploads_as_planes_and_keeps_its_aspect_ratio() {
    let _gpu = gpu_test_lock();
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    let device = gpu.device().clone();
    let renderer = alpha2_render::Renderer::new(gpu);
    let (width, height) = (4_u32, 2_u32);
    for format in [
        alpha2_media::YuvFormat::planar(0, 0, 8),
        alpha2_media::YuvFormat::planar(1, 0, 10),
        alpha2_media::YuvFormat::P010,
    ] {
        let (chroma_width, chroma_height) = format.chroma_size(width, height);
        // Every byte 0x80 is a valid mid-grey code at any depth or alignment.
        let plane = |positions: u32, samples: u32, rows: u32| {
            let stride = positions * samples * format.bytes_per_sample();
            alpha2_media::Plane {
                bytes: vec![0x80; (stride * rows) as usize].into(),
                stride,
                width: positions,
                height: rows,
            }
        };
        let planes = if format.interleaved_chroma {
            vec![
                plane(width, 1, height),
                plane(chroma_width, 2, chroma_height),
            ]
        } else {
            vec![
                plane(width, 1, height),
                plane(chroma_width, 1, chroma_height),
                plane(chroma_width, 1, chroma_height),
            ]
        };
        let frame = DecodedVideoFrame {
            pts: MediaTime::ZERO,
            dts: None,
            duration: None,
            visible_rect: alpha2_media::Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            sample_aspect_ratio: alpha2_media::SampleAspectRatio { num: 2, den: 1 },
            orientation: alpha2_media::Orientation::UPRIGHT,
            pixel_format: alpha2_media::PixelFormat::Yuv(format),
            chroma_location: alpha2_media::ChromaLocation::Left,
            color: None,
            planes,
        };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let upload = crate::frames::upload_frame(
            &renderer,
            RenderSize::new(8, 8).expect("size").into(),
            alpha2_render::ColorPolicy::RejectHdr,
            &frame,
        )
        .expect("uploads");
        assert!(upload.direct_yuv, "{format:?} uploads as planes");
        let pending = upload
            .texture
            .pending
            .as_ref()
            .expect("presentation pending");
        assert!(renderer.submit_pending_source(pending));
        let pixels = renderer
            .read_rgba8(&upload.texture._texture)
            .expect("reads the presented texture");
        if let Some(error) = pollster::block_on(scope.pop()) {
            panic!("{format:?}: {error}");
        }
        // Shown 8 by 2, centred in the 8x8 output: rows 3 and 4 are covered edge to edge. Square
        // pixels would have covered rows 2 to 5.
        let alpha = |x: usize, y: usize| pixels[(y * 8 + x) * 4 + 3];
        for y in 0..8 {
            let covered = (3..5).contains(&y);
            for x in [0, 4, 7] {
                assert_eq!(
                    alpha(x, y),
                    if covered { 255 } else { 0 },
                    "{format:?} ({x}, {y})"
                );
            }
        }
    }
}

#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
#[test]
#[allow(clippy::used_underscore_binding, clippy::too_many_lines)]
fn a_surface_that_cannot_be_imported_reaches_the_frame_through_a_download() {
    use crate::frames::{FrameInstallMetrics, NativeGpuFrames};

    let _gpu = gpu_test_lock();
    #[cfg(target_os = "linux")]
    let Some(context) = vulkan_video_context() else {
        return;
    };
    #[cfg(target_os = "windows")]
    let Some(context) = create_gpu_test_host(VideoDecodePolicy::Auto)
        .expect("host")
        .decode_d3d12()
    else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::D3d12Video,
            "this host has no D3D12VA decode"
        );
        return;
    };
    #[cfg(target_os = "linux")]
    let opened = alpha2_native::NativeExportDecoder::open_vulkan(
        corpus("h264-long-gop.mp4"),
        1,
        &context,
        1,
    );
    #[cfg(target_os = "windows")]
    let opened =
        alpha2_native::NativeExportDecoder::open_d3d12(corpus("h264-long-gop.mp4"), 1, &context, 1);
    let mut decoder = opened.expect("8-bit H.264 opens in hardware");
    let frame = decoder
        .decode_video_next(&CancelToken::default())
        .expect("decodes")
        .expect("a frame");
    assert!(frame.is_hardware());
    let device = context.gpu().device().clone();
    let renderer = alpha2_render::Renderer::new(context.gpu());
    let size = RenderSize::new(128, 96).expect("size");
    let presented = |upload: &crate::frames::NativeUpload| {
        assert!(
            renderer.submit_pending_source(
                upload
                    .texture
                    .pending
                    .as_ref()
                    .expect("presentation pending")
            )
        );
        renderer
            .read_rgba8(&upload.texture._texture)
            .expect("reads the presented texture")
    };

    // Without the shared context the import fails like a failed per-frame allocation; the frame
    // must still arrive from the CPU.
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let frames = NativeGpuFrames::new(size, crate::frames::next_cache_scope());
    let mut metrics = FrameInstallMetrics::default();
    let (upload, imported) = frames
        .upload_or_download(&renderer, size.into(), &frame, &mut metrics)
        .expect("the download fallback uploads the frame");
    assert!(!imported);
    assert!(
        upload.direct_yuv,
        "the downloaded surface uploads as planes"
    );
    assert_eq!(metrics.import_fallbacks, 1);
    assert_eq!(metrics.source_download_bytes, 128 * 96 * 3 / 2);
    let downloaded = presented(&upload);
    // H.264 decodes bit-exactly, and both paths reach the GPU as planes.
    let mut software =
        alpha2_native::NativeExportDecoder::open_with_threads(corpus("h264-long-gop.mp4"), 1)
            .expect("software decoder");
    let cpu = software
        .decode_video_next(&CancelToken::default())
        .expect("decodes")
        .expect("a frame");
    assert!(!cpu.is_hardware());
    let (upload, _) = frames
        .upload_or_download(&renderer, size.into(), &cpu, &mut metrics)
        .expect("the software frame uploads");
    let expected = presented(&upload);
    if let Some(error) = pollster::block_on(scope.pop()) {
        panic!("{error}");
    }
    assert_eq!(downloaded.len(), expected.len());
    let worst = downloaded
        .iter()
        .zip(&expected)
        .map(|(a, b)| a.abs_diff(*b))
        .max();
    assert!(
        worst <= Some(1),
        "the downloaded frame differs by up to {worst:?}"
    );
    assert!(
        expected.chunks(4).any(|pixel| pixel[..3] != expected[..3]),
        "the frame has content to compare"
    );

    let mut strict = NativeGpuFrames::new(size, crate::frames::next_cache_scope());
    strict.import_fallback = false;
    let Err(error) = strict.upload_or_download(
        &renderer,
        size.into(),
        &frame,
        &mut FrameInstallMetrics::default(),
    ) else {
        panic!("no fallback when hardware is required");
    };
    #[cfg(target_os = "linux")]
    let unshared = "no shared Vulkan context";
    #[cfg(target_os = "windows")]
    let unshared = "no shared D3D12 context";
    assert!(error.message.contains(unshared), "{error}");
}

/// A download would wait on the same faulted device, so only the frame's own failures fall back.
#[test]
fn only_a_frame_s_own_failure_falls_back_to_a_download() {
    use crate::error::HostPipelineError;
    use crate::frames::SurfaceError;
    let timeout = HostPipelineError::gpu_timeout("the GPU did not finish in time");
    let lost = HostPipelineError::coded("GPU_DEVICE_LOST", "the device was lost");
    let hung = HostPipelineError::coded("GPU_DEVICE_HUNG", "the device hung");
    for error in [timeout, lost, hung] {
        assert!(
            matches!(SurfaceError::from(error.clone()), SurfaceError::Device(_)),
            "{error}"
        );
    }
    let import = HostPipelineError::coded("ALPHA2_ERROR", "vkAllocateMemory failed");
    assert!(matches!(
        SurfaceError::from(import),
        SurfaceError::Import(_)
    ));
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
fn surface_importing_gpu_output_host() -> Option<Host> {
    let (host, _) = gpu_output_host(VideoDecodePolicy::Auto)?;
    if imports_decoded(&host, "h264") == Some(true) {
        Some(host)
    } else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareDecodeImport,
            "this host does not import decoded H.264 surfaces"
        );
        None
    }
}

/// At the source's size the picture is transcoded, at any other it is rendered.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
fn export_with_a_surface_fault(
    host: &mut Host,
    fault: Option<crate::frames::InjectedSurfaceFault>,
    (width, height): (u32, u32),
    output: &Path,
) -> Result<Value, HostError> {
    let end = alpha2_time::TICKS_PER_SECOND / 2;
    let project = json!({
        "schema_version": 1, "id": "surface-fault", "name": "Surface fault",
        "settings": {"width": width, "height": height, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
        "sources": [{"id": "video", "locator": "fixture://video", "kind": "video"}],
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
            "id": "clip", "source_id": "video",
            "timeline_range": {"start": 0, "end": end},
            "source_range": {"start": 0, "end": end}
        }]}]}
    });
    let request = json!({
        "protocolVersion": 2, "requestId": "surface-fault", "operation": "export",
        "project": project,
        "assets": {"video": corpus("h264-bt709-transcode.mp4")},
        "startTicks": 0, "endTicks": end,
        "frameRate": {"num": 30, "den": 1},
        "videoCodec": "h264",
        "inputPolicy": "gpu-required",
        "output": output
    });
    crate::frames::INJECT_SURFACE_FAULT.set(fault);
    let result = host.handle(
        parse_request(&request.to_string()).expect("export request"),
        &mut |_| Ok(()),
    );
    crate::frames::INJECT_SURFACE_FAULT.set(None);
    result
}

/// A surface budget too small for one frame is a configuration error and a timed-out reclaim is the
/// device's; neither may be downloaded around and counted as `importFailed`.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
#[test]
fn a_surface_budget_that_holds_no_frame_fails_the_export_instead_of_downloading() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = surface_importing_gpu_output_host() else {
        return;
    };
    let directory = scratch_directory("surface-budget");
    for (path, size, phase) in [
        ("transcode", (256, 144), "render"),
        ("render", (512, 288), "upload"),
    ] {
        let error = export_with_a_surface_fault(
            &mut host,
            Some(crate::frames::InjectedSurfaceFault::EmptyBudget),
            size,
            &directory.join(format!("{path}.mp4")),
        )
        .map(|result| result["performance"]["hardwareFallbackReasons"].clone())
        .expect_err("a budget that holds no surface fails the frame");
        assert!(
            error
                .message
                .contains("the decoder surface budget cannot hold this frame"),
            "{path}: {}",
            error.message
        );
        let failure = error.failure.expect("an export failure report");
        assert_eq!(failure["phase"], phase, "{path}: {failure}");
        assert_eq!(failure["frameIndex"], 0, "{path}: {failure}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
#[test]
fn a_surface_that_cannot_be_imported_is_downloaded_on_both_gpu_paths() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = surface_importing_gpu_output_host() else {
        return;
    };
    let directory = scratch_directory("surface-import-fallback");
    for (path, size, transcode) in [
        ("transcode", (256, 144), json!("yuv-repack")),
        ("render", (512, 288), Value::Null),
    ] {
        let imported = directory.join(format!("{path}-imported.mp4"));
        let downloaded = directory.join(format!("{path}-downloaded.mp4"));
        let reference = export_with_a_surface_fault(&mut host, None, size, &imported)
            .expect("an imported export");
        assert_eq!(
            reference["performance"]["hardwareImportFrames"],
            json!(15),
            "{path}: {reference}"
        );
        let result = export_with_a_surface_fault(
            &mut host,
            Some(crate::frames::InjectedSurfaceFault::Import),
            size,
            &downloaded,
        )
        .expect("the download fallback exports every frame");
        assert_eq!(result["videoTranscode"], transcode, "{path}: {result}");
        let performance = &result["performance"];
        assert_eq!(
            performance["hardwareFallbackReasons"]["importFailed"],
            json!(15),
            "{path}: {performance}"
        );
        assert_eq!(
            performance["hardwareImportFrames"],
            json!(0),
            "{path}: {performance}"
        );
        assert!(
            performance["sourceUploadBytes"].as_u64() > Some(0),
            "{path}: {performance}"
        );
        assert_eq!(
            performance["sourceDownloadBytes"],
            json!(15 * 256 * 144 * 3 / 2),
            "{path}: {performance}"
        );
        assert_eq!(result["frames"], json!(15), "{path}: {result}");
        for (index, (downloaded, imported)) in decoded_luma(&downloaded)
            .iter()
            .zip(&decoded_luma(&imported))
            .enumerate()
        {
            let difference = downloaded
                .iter()
                .zip(imported)
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum::<u64>();
            let samples = u64::try_from(downloaded.len()).expect("sample count");
            assert!(
                difference < samples,
                "{path} frame {index} differs by {difference} over {samples} samples"
            );
        }
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
#[test]
fn a_hardware_decode_session_opens_with_the_fixed_worker_count() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = surface_importing_gpu_output_host() else {
        return;
    };
    let directory = scratch_directory("hardware-decoder-threads");
    let result =
        export_with_a_surface_fault(&mut host, None, (512, 288), &directory.join("render.mp4"))
            .expect("a hardware decoded export");
    let performance = &result["performance"];
    assert_eq!(performance["hardwareDecodedFrames"], json!(15), "{result}");
    assert_eq!(result["decoderThreadPolicy"], json!("hardware-fixed"));
    let budget = performance["codecThreadBudget"]
        .as_u64()
        .expect("a codec budget");
    let budget = usize::try_from(budget).expect("budget fits");
    assert_eq!(
        performance["hardwareDecoderThreads"],
        json!(alpha2_native::HARDWARE_DECODER_THREADS.min(budget).max(1)),
        "{performance}"
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
#[ignore = "run by the_synchronous_comparison_path_reports_and_refuses_as_a_software_decode with ALPHA2_EXPORT_PIPELINE=off"]
fn a_synchronous_export_decodes_in_software() {
    let _gpu = gpu_test_lock();
    assert!(!crate::config::configured_pipeline_enabled());
    let directory = scratch_directory("pipeline-off-decode");
    let request = |name: &str| {
        let mut request = json!({
            "protocolVersion": 2, "requestId": name, "operation": "export",
            "project": conform_project(&json!({})),
            "assets": {"video": corpus("h264-bt709-copy.mp4")},
            "startTicks": 0, "endTicks": 120_000,
            "frameRate": {"num": 12, "den": 1},
            "videoCodec": "mpeg4-part2",
            "output": directory.join(name)
        });
        request["project"]["settings"]["width"] = json!(128);
        request["project"]["settings"]["height"] = json!(96);
        parse_request(&request.to_string()).expect("request")
    };
    for policy in [VideoDecodePolicy::Software, VideoDecodePolicy::Auto] {
        let mut host = create_gpu_test_host(policy).expect("host");
        let result = host
            .handle(
                request(&format!("{}.mp4", policy.as_str())),
                &mut |_| Ok(()),
            )
            .expect("synchronous export");
        assert_eq!(result["hardwareDecodeReady"], json!(false), "{result}");
        assert_eq!(
            result["decoderThreadPolicy"],
            json!("source-area"),
            "{result}"
        );
        let performance = &result["performance"];
        assert!(
            performance["softwareDecodedFrames"]
                .as_u64()
                .is_some_and(|frames| frames >= 12),
            "{performance}"
        );
        assert_eq!(performance["hardwareDecodedFrames"], json!(0));
    }
    match create_gpu_test_host(VideoDecodePolicy::HardwareRequired) {
        Ok(mut host) => {
            let error = host
                .handle(request("strict.mp4"), &mut |_| Ok(()))
                .expect_err("hardware-required on the synchronous path");
            assert_eq!(
                error.code, "HARDWARE_DECODE_UNAVAILABLE",
                "{}",
                error.message
            );
            assert!(
                error.message.contains("ALPHA2_EXPORT_PIPELINE"),
                "{}",
                error.message
            );
            assert!(!directory.join("strict.mp4").exists());
            println!("checked: hardware-required refused");
        }
        Err(error) => alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareDecodeImport,
            "the hardware-required export was refused: {}",
            error.message
        ),
    }
    std::fs::remove_dir_all(&directory).ok();
}

/// `ALPHA2_EXPORT_PIPELINE=off` decodes in software, so `hardware-required` must be refused there.
/// The switch is read from the environment, so the exports run in a child process.
#[test]
fn the_synchronous_comparison_path_reports_and_refuses_as_a_software_decode() {
    let _gpu = gpu_test_lock();
    let child = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .env("ALPHA2_EXPORT_PIPELINE", "off")
        .args([
            "--exact",
            "tests::hardware_decode::a_synchronous_export_decodes_in_software",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&child.stdout);
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{}\n{stdout}\n{stderr}",
        child.status
    );
}

#[test]
fn a_build_without_hardware_decode_refuses_hardware_required_at_startup() {
    let _gpu = gpu_test_lock();
    let built = cfg!(all(
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "windows"
        ),
        feature = "hwdecode"
    ));
    match create_gpu_test_host(VideoDecodePolicy::HardwareRequired) {
        Err(error) if !built => {
            assert_eq!(
                error.code, "HARDWARE_DECODE_UNAVAILABLE",
                "{}",
                error.message
            );
            assert!(
                error.message.contains("without hardware decode"),
                "{}",
                error.message
            );
        }
        Ok(host) if !built => panic!(
            "a build without hardware decode started in {} mode",
            host.decode_policy.as_str()
        ),
        _ => {}
    }
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
fn open_hardware(
    name: &str,
    context: &alpha2_native_gpu::SharedVulkanContext,
) -> alpha2_native::NativeExportDecoder {
    alpha2_native::NativeExportDecoder::open_vulkan(corpus(name), 1, context, 1)
        .expect("a hardware decoder")
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
fn open_hardware(
    name: &str,
    context: &alpha2_native_gpu::SharedMetalContext,
) -> alpha2_native::NativeExportDecoder {
    alpha2_native::NativeExportDecoder::open_videotoolbox(corpus(name), 1, context, 1)
        .expect("a hardware decoder")
}

#[cfg(all(any(target_os = "linux", target_os = "macos"), feature = "hwdecode"))]
#[test]
fn extraction_reads_the_same_bytes_from_hardware_and_software_decode() {
    // H.264 and HEVC decode bit-exactly, so a downloaded surface presents as the software frame,
    // at 8 and 10 bits and with surfaces taller than the picture.
    let _gpu = gpu_test_lock();
    let Some(context) = parity_device() else {
        return;
    };
    let renderer = alpha2_render::CpuRenderer::new(1);
    let cancel = CancelToken::default();
    let present = |frame: alpha2_media::DecodedVideoFrame| {
        alpha2_engine::extract::present_for_extraction(
            &renderer,
            Arc::new(frame),
            MediaTime::ZERO,
            96,
        )
        .expect("the frame presents")
    };
    for (name, codec, ten_bit) in [
        ("h264-long-gop.mp4", "h264", false),
        ("h264-padded.mp4", "h264", false),
        ("hevc-padded.mp4", "hevc", false),
        ("hevc-main10-padded.mp4", "hevc", true),
    ] {
        if decodes_in_hardware(&context, codec, ten_bit) != Some(true) {
            eprintln!("{name}: this device does not decode it in hardware");
            continue;
        }
        let mut hardware = open_hardware(name, &context);
        let mut software = alpha2_native::NativeExportDecoder::open_with_threads(corpus(name), 1)
            .expect("a software decoder");
        for index in 0..10 {
            let surface = hardware
                .decode_video_next(&cancel)
                .expect("hardware decodes")
                .expect("a hardware frame");
            let frame = software
                .decode_video_next(&cancel)
                .expect("software decodes")
                .expect("a software frame");
            assert!(surface.is_hardware(), "{name}");
            let downloaded = present(surface.to_cpu().expect("the surface downloads"));
            let decoded = present(frame.as_cpu().expect("a CPU frame").clone());
            assert_eq!(downloaded.pts, decoded.pts, "{name} frame {index}");
            assert!(
                downloaded.rgba == decoded.rgba,
                "{name} frame {index} differs"
            );
        }
    }
}

#[test]
fn a_strict_export_with_a_software_frame_fails_before_its_output_exists() {
    let _gpu = gpu_test_lock();
    let mut host = match create_gpu_test_host(VideoDecodePolicy::HardwareRequired) {
        Ok(host) => host,
        Err(error) => {
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::HardwareDecodeImport,
                "the hardware-required host was refused: {}",
                error.message
            );
            return;
        }
    };
    let directory = scratch_directory("strict-software-frame");
    let end = alpha2_time::TICKS_PER_SECOND / 2;
    let request = |input_policy: &str, codec: &str| {
        json!({
            "protocolVersion": 2, "operation": "export", "requestId": "strict",
            "project": {
                "schema_version": 1, "id": "strict", "name": "Strict",
                "settings": {"width": 640, "height": 360, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
                "sources": [{"id": "video", "locator": "fixture://video", "kind": "video"}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
                    "id": "clip", "source_id": "video",
                    "timeline_range": {"start": 0, "end": end},
                    "source_range": {"start": 0, "end": end}
                }]}]}
            },
            "assets": {"video": corpus("h264-long-gop.mp4")},
            "startTicks": 0, "endTicks": end,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": codec,
            "inputPolicy": input_policy,
            "output": directory.join("strict.mp4")
        })
        .to_string()
    };
    #[allow(unused_mut)]
    let mut paths = vec![("cpu-readback", "mpeg4-part2")];
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwencode"
    ))]
    if h264_gpu_output(&host).is_ok() {
        paths.push(("gpu-required", "h264"));
    }
    for (input_policy, codec) in paths {
        crate::host::INJECT_SOFTWARE_FRAMES.with(|frames| frames.set(1));
        let error = host
            .handle(
                parse_request(&request(input_policy, codec)).expect("request"),
                &mut |_| Ok(()),
            )
            .expect_err("a software frame under hardware-required");
        assert!(
            error
                .message
                .contains("hardware decode is required but 1 of"),
            "{input_policy}: {}",
            error.message
        );
        let left: Vec<_> = std::fs::read_dir(&directory)
            .expect("directory")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert!(left.is_empty(), "{input_policy}: {left:?}");
    }
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_strict_still_with_a_software_frame_fails_as_an_export_does() {
    let _gpu = gpu_test_lock();
    let mut host = match create_gpu_test_host(VideoDecodePolicy::HardwareRequired) {
        Ok(host) => host,
        Err(error) => {
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::HardwareDecodeImport,
                "the hardware-required host was refused: {}",
                error.message
            );
            return;
        }
    };
    let directory = scratch_directory("strict-software-still");
    let output = directory.join("strict.png");
    let end = alpha2_time::TICKS_PER_SECOND / 2;
    let request = json!({
        "protocolVersion": 2, "operation": "still", "requestId": "strict",
        "project": {
            "schema_version": 1, "id": "strict", "name": "Strict",
            "settings": {"width": 640, "height": 360, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
            "sources": [{"id": "video", "locator": "fixture://video", "kind": "video"}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
                "id": "clip", "source_id": "video",
                "timeline_range": {"start": 0, "end": end},
                "source_range": {"start": 0, "end": end}
            }]}]}
        },
        "assets": {"video": corpus("h264-long-gop.mp4")},
        "stills": [{"time": 4_000, "output": output}]
    });
    crate::host::INJECT_SOFTWARE_FRAMES.with(|frames| frames.set(1));
    let result = host.handle(
        parse_request(&request.to_string()).expect("request"),
        &mut |_| Ok(()),
    );
    crate::host::INJECT_SOFTWARE_FRAMES.with(|frames| frames.set(0));
    let error = result.expect_err("a software frame under hardware-required");
    assert!(
        error
            .message
            .contains("hardware decode is required but 1 of"),
        "{}",
        error.message
    );
    assert!(!output.exists(), "no still is written");
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
#[test]
fn a_declared_range_wins_over_the_videotoolbox_buffer_range() {
    let _gpu = gpu_test_lock();
    let Some(_device) = parity_device() else {
        return;
    };
    let directory = scratch_directory("videotoolbox-declared-range");
    let declared = alpha2_media::ColorMetadata {
        primaries: alpha2_media::ColorPrimaries::Bt709,
        transfer: alpha2_media::TransferFunction::Bt709,
        matrix: alpha2_media::ColorMatrix::Bt709,
        range: alpha2_media::ColorRange::Full,
        dynamic_range: alpha2_media::DynamicRange::Sdr,
    };
    let end = alpha2_time::TICKS_PER_SECOND / 2;
    let still = |policy: VideoDecodePolicy, name: &str| {
        let mut host = create_gpu_test_host(policy).expect("host");
        let output = directory.join(name);
        let request = json!({
            "protocolVersion": 2, "operation": "still", "requestId": name,
            "project": {
                "schema_version": 1, "id": "declared", "name": "Declared",
                "settings": {"width": 640, "height": 360, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
                "sources": [{"id": "video", "locator": "fixture://video", "kind": "video",
                             "color_metadata": declared}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
                    "id": "clip", "source_id": "video",
                    "timeline_range": {"start": 0, "end": end},
                    "source_range": {"start": 0, "end": end}
                }]}]}
            },
            "assets": {"video": corpus("h264-bt709-copy.mp4")},
            "stills": [{"time": 4_000, "output": output}]
        });
        host.handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .expect("still");
        let decoder = png::Decoder::new(std::io::BufReader::new(
            std::fs::File::open(&output).expect("PNG"),
        ));
        let mut reader = decoder.read_info().expect("PNG header");
        let mut pixels = vec![0; reader.output_buffer_size().expect("PNG size")];
        let info = reader.next_frame(&mut pixels).expect("PNG pixels");
        pixels.truncate(info.buffer_size());
        pixels
    };
    let hardware = still(VideoDecodePolicy::HardwareRequired, "hardware.png");
    let software = still(VideoDecodePolicy::Software, "software.png");
    let largest = hardware
        .iter()
        .zip(&software)
        .map(|(a, b)| a.abs_diff(*b))
        .max();
    std::fs::remove_dir_all(&directory).ok();
    assert!(
        largest.is_some_and(|largest| largest <= 2),
        "hardware and software decode of a declared full-range source differ by {largest:?}"
    );
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
#[test]
fn a_hardware_frame_reports_whether_its_color_is_the_declaration() {
    let _gpu = gpu_test_lock();
    let Some(context) = parity_device() else {
        return;
    };
    if decodes_in_hardware(&context, "h264", false) != Some(true) {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareDecodeImport,
            "this device does not decode H.264 in hardware"
        );
        return;
    }
    let declared = alpha2_media::ColorMetadata {
        range: alpha2_media::ColorRange::Full,
        ..alpha2_media::ColorMetadata::EXPORT
    };
    let cancel = CancelToken::default();
    let first = |color: Option<alpha2_media::ColorMetadata>| {
        open_hardware("h264-bt709-copy.mp4", &context)
            .with_declared_color(color)
            .expect("an SDR declaration")
            .decode_video_next(&cancel)
            .expect("hardware decodes")
            .expect("a hardware frame")
    };
    let tagged = first(None);
    assert!(tagged.is_hardware());
    assert!(!tagged.metadata().color_declared);
    let frame = first(Some(declared));
    assert!(frame.is_hardware());
    assert!(frame.metadata().color_declared);
    assert_eq!(frame.metadata().color, Some(declared));
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
fn layered_request(layers: usize, mixed: bool, frames: i64) -> Value {
    let end = alpha2_time::TICKS_PER_SECOND / 30 * frames;
    let name = |index: usize| format!("v{index:02}");
    let span = |start: i64, length: i64| json!({"start": start, "end": start + length});
    let clip = |index: usize| {
        let start = i64::try_from(index % 6).unwrap_or(0) * alpha2_time::TICKS_PER_SECOND / 30;
        let mut clip = json!({
            "id": format!("clip-{}", name(index)), "source_id": name(index),
            "timeline_range": span(0, end), "source_range": span(start, end),
            "visual": {"opacity": {"mode": "constant", "value": 0.5}}
        });
        if mixed && index > 0 {
            clip["source_range"] = span(start, end / 2);
            clip["frame_interpolation"] = json!("mix");
        }
        clip
    };
    json!({
        "protocolVersion": 2, "requestId": "layers",
        "project": {
            "schema_version": 1, "id": "layers", "name": "Layers",
            "settings": {"width": 512, "height": 288, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
            "sources": (0..layers)
                .map(|index| json!({"id": name(index), "locator": "fixture://video", "kind": "video"}))
                .collect::<Vec<_>>(),
            "timeline": {"tracks": (0..layers)
                .map(|index| json!({"id": name(index), "name": "V", "kind": "video", "clips": [clip(index)]}))
                .collect::<Vec<_>>()}
        },
        "assets": (0..layers)
            .map(|index| (name(index), json!(corpus("h264-bt709-transcode.mp4"))))
            .collect::<serde_json::Map<_, _>>(),
    })
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
fn export_layers(
    host: &mut Host,
    layers: usize,
    mixed: bool,
    output: &Path,
) -> Result<Value, HostError> {
    let mut request = layered_request(layers, mixed, 3);
    request["operation"] = json!("export");
    request["startTicks"] = json!(0);
    request["endTicks"] = json!(alpha2_time::TICKS_PER_SECOND / 10);
    request["frameRate"] = json!({"num": 30, "den": 1});
    request["videoCodec"] = json!("mpeg4-part2");
    request["output"] = json!(output);
    host.handle(
        parse_request(&request.to_string()).expect("export request"),
        &mut |_| Ok(()),
    )
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
#[test]
fn more_video_layers_than_decoder_surfaces_still_export() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = surface_importing_gpu_output_host() else {
        return;
    };
    let directory = scratch_directory("surface-budget-layers");
    let mut export = |layers: usize, mixed: bool| {
        let output = directory.join(format!("{layers}-{mixed}.mp4"));
        let result = export_layers(&mut host, layers, mixed, &output)
            .unwrap_or_else(|error| panic!("{layers} layers: {}", error.message));
        let performance = &result["performance"];
        (
            performance["hardwareFallbackReasons"].clone(),
            performance["hardwareDecodedFrames"].clone(),
            performance["softwareDecodedFrames"].clone(),
        )
    };
    let one_layer = json!({"surfaceBudget": 1});
    assert_eq!(export(32, false), (json!({}), json!(96), json!(0)));
    assert_eq!(export(33, false), (one_layer.clone(), json!(96), json!(3)));
    assert_eq!(export(16, true).0, json!({}));
    assert_eq!(export(17, true).0, one_layer);
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
#[test]
fn a_still_of_more_layers_than_decoder_surfaces_renders() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = surface_importing_gpu_output_host() else {
        return;
    };
    let directory = scratch_directory("surface-budget-still");
    let output = directory.join("still.png");
    let mut request = layered_request(33, false, 3);
    request["operation"] = json!("still");
    request["stills"] = json!([{"time": 4_000, "output": output}]);
    host.handle(
        parse_request(&request.to_string()).expect("still request"),
        &mut |_| Ok(()),
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    assert!(output.exists());
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode",
    feature = "hwdecode"
))]
#[test]
fn required_hardware_decode_refuses_layers_past_the_surface_budget_before_the_output() {
    let _gpu = gpu_test_lock();
    if surface_importing_gpu_output_host().is_none() {
        return;
    }
    let mut host = create_gpu_test_host(VideoDecodePolicy::HardwareRequired).expect("host");
    let directory = scratch_directory("surface-budget-required");
    let output = directory.join("layers.mp4");
    let error =
        export_layers(&mut host, 33, false, &output).expect_err("33 pictures and 32 surfaces");
    assert_eq!(error.code, "RESOURCE_LIMIT", "{}", error.message);
    assert!(
        error.message.contains("reads 33 hardware pictures"),
        "{}",
        error.message
    );
    let files = std::fs::read_dir(&directory).expect("directory").count();
    assert_eq!(files, 0, "nothing is written");
    export_layers(&mut host, 32, false, &output).expect("32 pictures and 32 surfaces");
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
fn host_decoding_from(policy: VideoDecodePolicy, minimum: (u32, u32)) -> Option<Host> {
    let mut host = create_gpu_test_host(VideoDecodePolicy::Auto).expect("host");
    if !host.hardware_decode_ready() {
        #[cfg(target_os = "windows")]
        let capability = alpha2_test_support::Capability::D3d12Video;
        #[cfg(target_os = "linux")]
        let capability = alpha2_test_support::Capability::VulkanVideo;
        alpha2_test_support::skip!(capability, "this host has no hardware decode");
        return None;
    }
    if policy != VideoDecodePolicy::Auto {
        host = create_gpu_test_host(policy).expect("host");
    }
    #[cfg(target_os = "linux")]
    {
        host.shared_vulkan = host
            .shared_vulkan
            .take()
            .map(|context| context.with_decode_minimum(minimum.0, minimum.1));
    }
    #[cfg(target_os = "windows")]
    {
        host.shared_d3d12 = host
            .shared_d3d12
            .take()
            .map(|context| context.with_decode_minimum(minimum.0, minimum.1));
    }
    Some(host)
}

#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
fn export_clip(host: &mut Host, name: &str, output: &Path) -> Result<Value, HostError> {
    export_part(
        host,
        name,
        std::slice::from_ref(&(0..alpha2_time::TICKS_PER_SECOND / 10)),
        (192, 128),
        output,
    )
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn export_part(
    host: &mut Host,
    name: &str,
    cuts: &[std::ops::Range<i64>],
    (width, height): (u32, u32),
    output: &Path,
) -> Result<Value, HostError> {
    let mut end = 0;
    let clips = cuts
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let start = end;
            end += source.end - source.start;
            json!({
                "id": format!("clip-{index}"), "source_id": "video",
                "timeline_range": {"start": start, "end": end},
                "source_range": {"start": source.start, "end": source.end}
            })
        })
        .collect::<Vec<_>>();
    let request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "clip",
        "project": {
            "schema_version": 1, "id": "clip", "name": "Clip",
            "settings": {"width": width, "height": height, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
            "sources": [{"id": "video", "locator": "fixture://video", "kind": "video"}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": clips}]}
        },
        "assets": {"video": corpus(name)},
        "startTicks": 0, "endTicks": end,
        "frameRate": {"num": 30, "den": 1},
        "includeAudio": false,
        "videoCodec": "mpeg4-part2",
        "output": output
    });
    host.handle(
        parse_request(&request.to_string()).expect("request"),
        &mut |_| Ok(()),
    )
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn luma_pictures(path: &Path) -> Vec<Vec<u8>> {
    let cancel = CancelToken::default();
    let mut decoder =
        alpha2_native::NativeExportDecoder::open_with_threads(path, 1).expect("the export opens");
    let mut pictures = Vec::new();
    while let Some(frame) = decoder.decode_video_next(&cancel).expect("decodes") {
        let picture = frame.as_cpu().expect("a CPU frame");
        let (plane, visible) = (&picture.planes[0], picture.visible_rect);
        pictures.push(
            plane
                .bytes
                .chunks(plane.stride as usize)
                .take(visible.height as usize)
                .flat_map(|row| &row[..visible.width as usize])
                .copied()
                .collect(),
        );
    }
    pictures
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn pictures_unlike(shown: &[Vec<u8>], expected: &[Vec<u8>]) -> Vec<(usize, u64)> {
    const LARGEST_MEAN_DIFFERENCE: u64 = 1;
    assert_eq!(shown.len(), expected.len());
    let distance = |a: &[u8], b: &[u8]| -> u64 {
        a.iter()
            .zip(b)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum()
    };
    let unlike = |index: usize| {
        let (shown, own) = (&shown[index], &expected[index]);
        let samples = u64::try_from(own.len()).expect("samples");
        let difference = distance(shown, own);
        let is_a_neighbour = [index.checked_sub(1), index.checked_add(1)]
            .into_iter()
            .filter_map(|neighbour| expected.get(neighbour?))
            .filter(|neighbour| distance(own, neighbour) > samples / 10)
            .any(|neighbour| distance(shown, neighbour) <= difference);
        let mean = difference / samples;
        (mean > LARGEST_MEAN_DIFFERENCE || is_a_neighbour).then_some((index, mean))
    };
    (0..shown.len()).filter_map(unlike).collect()
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn an_export_through_a_crop_that_starts_inside_a_stream_shows_what_a_software_one_does() {
    let _gpu = gpu_test_lock();
    let [mut auto, mut software] = [VideoDecodePolicy::Auto, VideoDecodePolicy::Software]
        .map(|policy| create_gpu_test_host(policy).expect("host"));
    let directory = scratch_directory("crop-inside-a-stream");
    let mut wrong = Vec::new();
    for (name, start, before, pictures) in [
        ("h264-bt709-res-change.ts", 172_000, 15, 41),
        ("hevc-two-parts-crop-in-band.mp4", 0, 30, 60),
    ] {
        let source = start..start + pictures * 4_000;
        let export = |host: &mut Host, policy: &str| {
            let output = directory.join(format!("{name}.{policy}.mp4"));
            let cuts = std::slice::from_ref(&source);
            let result = export_part(host, name, cuts, (320, 192), &output)
                .unwrap_or_else(|error| panic!("{name} {policy}: {}", error.message));
            (luma_pictures(&output), result["performance"].clone())
        };
        let (expected, _) = export(&mut software, "software");
        let (shown, performance) = export(&mut auto, "auto");
        assert_eq!(expected.len(), usize::try_from(pictures).expect("pictures"));
        let (reasons, in_hardware) = (
            &performance["hardwareFallbackReasons"],
            &performance["hardwareDecodedFrames"],
        );
        eprintln!("{name}: {in_hardware} in hardware, {reasons}");
        let differing = pictures_unlike(&shown, &expected);
        if !differing.is_empty() {
            wrong.push((name, differing));
        } else if cfg!(target_os = "macos") && reasons != &json!({"noHardwareConfig": 1}) {
            assert_eq!(reasons, &json!({"unsupportedCrop": 1}), "{name}");
            let in_hardware = in_hardware.as_i64().expect("a count");
            assert!((1..=before).contains(&in_hardware), "{name}: {in_hardware}");
        }
    }
    assert!(
        wrong.is_empty(),
        "(file, pictures unlike software and their mean difference): {wrong:?}"
    );
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_cut_back_to_between_two_keyframes_of_a_transport_stream_exports() {
    let _gpu = gpu_test_lock();
    let [mut auto, mut software] = [VideoDecodePolicy::Auto, VideoDecodePolicy::Software]
        .map(|policy| create_gpu_test_host(policy).expect("host"));
    let directory = scratch_directory("cut-back-in-a-transport-stream");
    let export = |host: &mut Host, policy: &str| {
        let output = directory.join(format!("{policy}.mp4"));
        let cuts = [172_000..212_000, 196_000..236_000];
        let result = export_part(host, "h264-bt709-copy.ts", &cuts, (128, 96), &output)
            .unwrap_or_else(|error| panic!("{policy}: {}", error.message));
        (luma_pictures(&output), result["performance"].clone())
    };
    let (expected, _) = export(&mut software, "software");
    let (shown, performance) = export(&mut auto, "auto");
    let (reasons, in_hardware) = (
        &performance["hardwareFallbackReasons"],
        &performance["hardwareDecodedFrames"],
    );
    eprintln!("{in_hardware} in hardware, {reasons}");
    assert_eq!(expected.len(), 20);
    assert_eq!(pictures_unlike(&shown, &expected), []);
    if cfg!(target_os = "macos") && reasons != &json!({"noHardwareConfig": 1}) {
        assert_eq!(reasons, &json!({"decoderOpenFailed": 1}));
        let in_hardware = in_hardware.as_i64().expect("a count");
        assert!((1..=10).contains(&in_hardware), "{in_hardware}");
    }
}

#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
#[test]
fn a_video_smaller_than_the_device_decodes_exports_in_software_and_the_device_lives_on() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = host_decoding_from(VideoDecodePolicy::Auto, (128, 128)) else {
        return;
    };
    let directory = scratch_directory("below-decode-minimum");
    let mut export = |name: &str| {
        let result = export_clip(&mut host, name, &directory.join(format!("{name}.mp4")))
            .unwrap_or_else(|error| panic!("{name}: {}", error.message));
        let performance = &result["performance"];
        (
            performance["hardwareFallbackReasons"].clone(),
            performance["softwareDecodedFrames"].clone(),
            performance["hardwareDecodedFrames"].clone(),
        )
    };
    let refused = (json!({"unsupportedSize": 1}), json!(3), json!(0));
    let vp9 = export("vp9-alpha.webm");
    let no_vp9 = (json!({"noHardwareConfig": 1}), json!(3), json!(0));
    assert!(vp9 == refused || vp9 == no_vp9, "{vp9:?}");
    assert_eq!(export("h264-long-gop.mp4"), refused);
    assert_eq!(
        export("h264-bt709-transcode.mp4"),
        (json!({}), json!(0), json!(3))
    );
}

#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
#[test]
fn required_hardware_decode_names_the_size_it_refuses_and_writes_nothing() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = host_decoding_from(VideoDecodePolicy::HardwareRequired, (128, 128)) else {
        return;
    };
    let directory = scratch_directory("below-required-minimum");
    let error = export_clip(&mut host, "h264-long-gop.mp4", &directory.join("small.mp4"))
        .expect_err("128x96 under a 128x128 minimum");
    assert!(
        error.message.contains("unsupportedSize")
            && error
                .message
                .contains(" decodes h264 from 128x128 on this GPU; the picture is 128x96"),
        "{}",
        error.message
    );
    let files = std::fs::read_dir(&directory).expect("directory").count();
    assert_eq!(files, 0, "nothing is written");
    export_clip(
        &mut host,
        "h264-bt709-transcode.mp4",
        &directory.join("large.mp4"),
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_video_too_small_for_the_device_is_not_called_damaged() {
    let _gpu = gpu_test_lock();
    let mut host = create_gpu_test_host(VideoDecodePolicy::Auto).expect("host");
    let directory = scratch_directory("too-small");
    for name in ["h264-16x16.mp4", "h264-32x32.mp4", "hevc-16x16.mp4"] {
        let whole = std::slice::from_ref(&(0..48_000));
        let output = directory.join(name);
        let result = export_part(&mut host, name, whole, (32, 32), &output)
            .unwrap_or_else(|error| panic!("{name}: {}", error.message));
        let performance = &result["performance"];
        let count = |field: &str| performance[field].as_i64().expect("a count");
        let in_hardware = count("hardwareDecodedFrames");
        assert_eq!(in_hardware + count("softwareDecodedFrames"), 12, "{name}");
        let reasons = performance["hardwareFallbackReasons"].as_object();
        let reasons = reasons.expect("reasons").keys().collect::<Vec<_>>();
        eprintln!("{name}: {in_hardware} in hardware, {reasons:?}");
        assert_eq!(host.failure.decode_diagnostics(), json!([]), "{name}");
    }
}
