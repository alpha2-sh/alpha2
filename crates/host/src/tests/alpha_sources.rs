use super::*;

/// A 128x96 project with a magenta fill under the video `video`, both for 0.1 s.
fn over_magenta() -> Value {
    let span = json!({"start": 0, "end": 12_000});
    json!({
        "schema_version": 1, "id": "alpha-over-magenta", "name": "Alpha over magenta",
        "settings": {"width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1},
                     "sample_rate": 48000},
        "sources": [
            {"id": "fill", "kind": "generated", "generator": {"type": "fill", "paint": {
                "type": "solid", "color": {"red": 1, "green": 0, "blue": 1, "alpha": 1}}}},
            {"id": "video", "locator": "fixture://video", "kind": "video"}
        ],
        "timeline": {"tracks": [
            {"id": "under", "name": "Under", "kind": "video", "clips": [{
                "id": "fill-clip", "source_id": "fill", "timeline_range": span, "source_range": span
            }]},
            {"id": "over", "name": "Over", "kind": "video", "clips": [{
                "id": "clip", "source_id": "video", "timeline_range": span, "source_range": span
            }]}
        ]}
    })
}

/// Exports to MPEG-4 Part 2, which every runtime encodes, and returns the result, its
/// `decodeDiagnostics` and the first luma plane.
fn export_over_magenta(
    name: &str,
    policy: VideoDecodePolicy,
    directory: &Path,
) -> (Value, Value, Vec<u8>) {
    let (result, diagnostics, mut frames) = export_frames_over_magenta(name, policy, directory)
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    (result, diagnostics, frames.swap_remove(0).swap_remove(0))
}

/// The result, its `decodeDiagnostics` and every plane of every frame.
type MagentaExport = (Value, Value, Vec<Vec<Vec<u8>>>);

/// [`export_over_magenta`] with every plane of every frame, or the export's failure.
fn export_frames_over_magenta(
    name: &str,
    policy: VideoDecodePolicy,
    directory: &Path,
) -> Result<MagentaExport, crate::error::HostPipelineError> {
    let mut host = create_host(policy).expect("host");
    let output = directory.join(format!("{name}-{}.mp4", policy.as_str()));
    let result = host.export(
        crate::tests::request_project(&over_magenta()),
        &crate::tests::sources([("video".to_owned(), corpus(name))]),
        &HashMap::new(),
        Vec::new(),
        0,
        12_000,
        RateRequest { num: 30, den: 1 },
        false,
        crate::protocol::ResolvedFormat {
            container: alpha2_media::Container::Mp4,
            video: NativeVideoCodec::Mpeg4Part2,
            audio: NativeAudioCodec::Aac,
            pixels: alpha2_media::PixelLayout::YUV420P,
        },
        None,
        VideoQualityRequest::Level(QualityLevel::VeryHigh),
        AudioQualityRequest::Level(QualityLevel::High),
        None,
        &output,
        &mut |_| Ok(()),
    )?;
    let diagnostics = host.failure.decode_diagnostics();
    let reasons = &result["performance"]["hardwareFallbackReasons"];
    let refused = reasons.get("alphaChannel");
    if name.starts_with("hevc") && cfg!(target_os = "macos") && host.hardware_decode_ready() {
        assert_eq!(refused, Some(&json!(1)), "{name}: {result}");
    } else {
        assert_eq!(refused, None, "{name}: {result}");
    }
    Ok((result, diagnostics, decoded_planes(&output)))
}

fn luma_at(luma: &[u8], from: usize, to: usize) -> u8 {
    luma[48 * 128 + usize::midpoint(from, to)]
}

#[test]
fn a_vp9_alpha_export_keeps_transparency_over_magenta() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("vp9-alpha-over-magenta");
    let (_, diagnostics, luma) =
        export_over_magenta("vp9-alpha.webm", VideoDecodePolicy::Auto, &directory);
    assert_eq!(diagnostics, json!([]));
    // The 64-wide fixture is scaled to 128: its alpha 0, 128 and 255 bands cover columns 0-31,
    // 32-63 and 64-127. Magenta is luma 78 and the fixture's green 145; the half band blends them
    // in linear light.
    let (clear, half, opaque) = (
        luma_at(&luma, 0, 32),
        luma_at(&luma, 32, 64),
        luma_at(&luma, 64, 128),
    );
    assert!(clear.abs_diff(78) <= 6, "transparent band: {clear}");
    assert!(opaque.abs_diff(145) <= 6, "opaque band: {opaque}");
    assert!(
        half.abs_diff(clear) > 20 && half.abs_diff(opaque) > 6,
        "half-transparent band: {half} between {clear} and {opaque}"
    );
}

#[test]
fn a_still_of_a_block_addition_source_is_transparent_over_magenta() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("block-addition-still");
    let mut host = create_host(VideoDecodePolicy::Auto).expect("host");
    for name in ["vp8-alpha.webm", "vp9-alpha.webm"] {
        let output = directory.join(format!("{name}.png"));
        let request = json!({
            "protocolVersion": 2, "requestId": "still", "operation": "still",
            "project": over_magenta(),
            "assets": {"video": corpus(name)},
            "stills": [{"time": 4_000, "output": output}]
        });
        host.handle(
            crate::protocol::parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let (_, pixels) = super::stills::read_png(&output);
        let at = |x: usize| &pixels[4 * (48 * 128 + x)..][..3];
        assert_eq!(at(8), [255, 0, 255], "{name}");
        assert!(at(100)[1] > 200 && at(100)[0] < 60, "{name}: {:?}", at(100));
    }
}

#[test]
fn every_other_alpha_codec_keeps_transparency_over_magenta() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("alpha-over-magenta");
    for (name, codec, half_band) in [
        ("qtrle-alpha.mov", "qtrle", true),
        ("png-alpha.mov", "png", true),
        ("rawvideo-alpha.mov", "rawvideo", true),
        ("ffv1-alpha.mkv", "ffv1", true),
        ("vp8-alpha.webm", "vp8", true),
        ("gif-alpha.gif", "gif", false),
    ] {
        assert!(
            alpha2_native::alpha_decode_codecs().contains(&codec),
            "{name}: {codec} is not listed"
        );
        let (_, diagnostics, mut frames) =
            export_frames_over_magenta(name, VideoDecodePolicy::Auto, &directory)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(diagnostics, json!([]), "{name}");
        let planes = frames.swap_remove(0);
        let (luma, blue) = (&planes[0], &planes[1]);
        let blue_at = |from: usize, to: usize| blue[24 * 64 + usize::midpoint(from, to) / 2];
        let clear = luma_at(luma, 0, 32);
        let opaque = luma_at(luma, 64, 128);
        assert!(clear.abs_diff(78) <= 6, "{name}: transparent band {clear}");
        assert!(opaque.abs_diff(78) > 40, "{name}: opaque band {opaque}");
        assert!(blue_at(0, 32).abs_diff(128) > 40, "{name}: magenta chroma");
        assert!(blue_at(64, 128).abs_diff(128) > 40, "{name}: green chroma");
        let half = luma_at(luma, 32, 64);
        if half_band {
            assert!(
                half.abs_diff(clear) > 20 && blue_at(32, 64).abs_diff(128) <= 12,
                "{name}: half-transparent band {half}, chroma {}",
                blue_at(32, 64)
            );
        } else {
            assert!(half.abs_diff(78) <= 6, "{name}: transparent band {half}");
        }
    }
}

#[test]
fn an_hevc_alpha_source_reports_alpha_dropped() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("hevc-alpha-over-magenta");
    let (_, diagnostics, luma) =
        export_over_magenta("hevc-alpha.mov", VideoDecodePolicy::Auto, &directory);
    assert_eq!(
        diagnostics,
        json!([{
            "type": "layerDropped",
            "code": "alpha-dropped",
            "source": "video",
            "reason": "alpha in an HEVC auxiliary layer is not decoded",
        }])
    );
    // The base layer's green (luma 173) covers the magenta in every column.
    for (from, to) in [(0, 32), (32, 64), (64, 128)] {
        let sample = luma_at(&luma, from, to);
        assert!(sample.abs_diff(173) <= 6, "columns {from}-{to}: {sample}");
    }
    let (_, _, software) =
        export_over_magenta("hevc-alpha.mov", VideoDecodePolicy::Software, &directory);
    let worst = luma
        .iter()
        .zip(&software)
        .map(|(auto, software)| auto.abs_diff(*software))
        .max();
    assert!(
        worst <= Some(2),
        "auto and software differ by up to {worst:?}"
    );
}

#[test]
fn a_conform_warns_of_alpha_it_will_not_decode() {
    use alpha2_assets::{ConformIssue, MediaPurpose};
    for (name, dropped) in [
        ("hevc-alpha.mov", true),
        ("vp8-alpha.webm", false),
        ("vp9-alpha.webm", false),
    ] {
        let resolved = resolve(
            &conform_project(&json!({})),
            &[("video", corpus(name))],
            &[],
            MediaPurpose::ExportOriginal,
        );
        assert!(resolved.report.ready, "{name}: {:?}", resolved.report);
        let warned = resolved
            .report
            .sources
            .iter()
            .flat_map(|source| &source.issues)
            .find_map(|entry| match &entry.issue {
                ConformIssue::AlphaDropped { reason } => Some((reason.clone(), entry.blocking)),
                _ => None,
            });
        if dropped {
            assert_eq!(
                warned,
                Some((
                    "alpha in an HEVC auxiliary layer is not decoded".to_owned(),
                    false
                )),
                "{name}"
            );
        } else {
            assert_eq!(warned, None, "{name}");
        }
    }
}

#[test]
fn capabilities_list_the_codecs_whose_alpha_decodes() {
    let decode = crate::protocol::decode_capabilities_json("software", false, false, None);
    assert_eq!(decode["alpha"], json!(alpha2_native::alpha_decode_codecs()));
}

/// Whether the hardware decoder of `host` decodes VP9, or `None` where only an export can say.
#[cfg(all(target_os = "linux", feature = "hwdecode"))]
fn decodes_vp9_in_hardware(host: &Host) -> Option<bool> {
    host.decode_vulkan()
        .map(|context| context.decode_codecs().contains(&"vp9"))
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
fn decodes_vp9_in_hardware(host: &Host) -> Option<bool> {
    host.decode_metal()
        .map(|context| context.decode_codecs().contains(&"vp9"))
}

#[cfg(all(target_os = "windows", feature = "hwdecode"))]
const fn decodes_vp9_in_hardware(_host: &Host) -> Option<bool> {
    None
}

#[cfg(not(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
)))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "hardware decode builds answer per device"
)]
const fn decodes_vp9_in_hardware(_host: &Host) -> Option<bool> {
    Some(false)
}

#[test]
fn a_vp9_alpha_export_decodes_its_colour_in_hardware_as_software_does() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("vp9-alpha-gop-over-magenta");
    let name = "vp9-alpha-gop.webm";
    let (auto, diagnostics, imported) =
        export_frames_over_magenta(name, VideoDecodePolicy::Auto, &directory).expect("auto");
    assert_eq!(diagnostics, json!([]));
    let (software, _, decoded) =
        export_frames_over_magenta(name, VideoDecodePolicy::Software, &directory)
            .expect("software");
    assert_eq!(
        software["performance"]["hardwareDecodedFrames"],
        json!(0),
        "{software}"
    );
    let host = create_host(VideoDecodePolicy::Auto).expect("host");
    if decodes_vp9_in_hardware(&host) == Some(true) {
        assert!(
            auto["performance"]["hardwareDecodedFrames"]
                .as_u64()
                .is_some_and(|frames| frames > 0),
            "{auto}"
        );
    }
    assert_eq!(imported.len(), decoded.len());
    for (index, (imported, decoded)) in imported.iter().zip(&decoded).enumerate() {
        for (plane, (imported, decoded)) in imported.iter().zip(decoded).enumerate() {
            let worst = imported
                .iter()
                .zip(decoded)
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(
                worst <= Some(1),
                "frame {index} plane {plane}: auto and software differ by up to {worst:?}"
            );
        }
    }
}

#[test]
fn hardware_required_refuses_a_vp9_alpha_source_whose_alpha_decodes_on_the_cpu() {
    let _gpu = gpu_test_lock();
    let Ok(host) = create_host(VideoDecodePolicy::HardwareRequired) else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareDecodeImport,
            "this host has no hardware decode"
        );
        return;
    };
    let vp9 = decodes_vp9_in_hardware(&host);
    drop(host);
    let directory = scratch_directory("vp9-alpha-hardware-required");
    let error = export_frames_over_magenta(
        "vp9-alpha-gop.webm",
        VideoDecodePolicy::HardwareRequired,
        &directory,
    )
    .expect_err("hardware-required exports a VP9 alpha source");
    assert!(
        error.message.contains("hardware decode is required"),
        "{error}"
    );
    if vp9 != Some(false) && !error.message.contains("no hardware decoder for vp9") {
        assert!(
            error
                .message
                .contains("whose alpha plane decodes on the CPU"),
            "{error}"
        );
    }
}

/// A decode state reading `vp9-alpha-gop.webm` as `video-source` with the hardware decoder of a
/// host and reverse windows of decoder surfaces, or `None` where it has none or the device does
/// not decode VP9.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn hardware_alpha_gop_state() -> Option<ExportDecodeState> {
    let host = create_gpu_test_host(VideoDecodePolicy::Auto).expect("host");
    if decodes_vp9_in_hardware(&host) == Some(false) || !host.hardware_decode_ready() {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareDecodeImport,
            "this host decodes no VP9 in hardware"
        );
        return None;
    }
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let assets = HashMap::from([("video-source".to_owned(), corpus("vp9-alpha-gop.webm"))]);
    let mut state = ExportDecodeState::new_with_limits_and_vulkan(
        &project,
        &crate::tests::locations(&assets),
        1,
        usize::MAX,
        128 << 20,
        #[cfg(target_os = "linux")]
        host.decode_vulkan(),
        #[cfg(target_os = "macos")]
        host.decode_metal(),
        #[cfg(target_os = "windows")]
        host.decode_d3d12(),
        false,
    )
    .expect("decode state");
    state.reverse_hardware_surfaces = 32;
    Some(state)
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
/// Which frame of `vp9-alpha-gop.webm` `frame` is, whether it is a decoder surface, and its alpha
/// at the centre.
fn gop_alpha(frame: &alpha2_native::NativeVideoFrame) -> (i64, bool, u8) {
    let index = (frame.pts().ticks() + 2_000) / 4_000;
    let (hardware, plane) = match frame {
        alpha2_native::NativeVideoFrame::Hardware {
            alpha: Some(alpha), ..
        } => (true, alpha),
        alpha2_native::NativeVideoFrame::Cpu(frame) => {
            (false, frame.planes.last().expect("an alpha plane"))
        }
        alpha2_native::NativeVideoFrame::Hardware { alpha: None, .. } => {
            panic!("a surface without its alpha")
        }
    };
    (
        index,
        hardware,
        plane.bytes[64 * plane.stride as usize + 96],
    )
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn gop_frame_alpha(index: i64) -> u8 {
    u8::try_from(250 - 8 * index).expect("an alpha")
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn decoded_gop_alpha(state: &mut ExportDecodeState, ticks: i64) -> (i64, bool, u8) {
    let (source, clip, _) = cursor_of("reverse");
    let decoded = state
        .decode_need(
            &FrameNeed {
                reader: None,
                clip_id: clip,
                source_id: source,
                media_time: MediaTime::from_ticks(ticks),
                following: false,
                reduction: 1,
                covers: false,
            },
            &CancelToken::default(),
        )
        .expect("decodes")
        .expect("a video frame");
    gop_alpha(&decoded.frame)
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_vp9_alpha_clip_played_backward_in_a_hardware_window_keeps_each_frame_s_alpha() {
    let _gpu = gpu_test_lock();
    let Some(mut state) = hardware_alpha_gop_state() else {
        return;
    };
    let times = (0..30).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    let first = state
        .decode_job(run_job("reverse", &times), &CancelToken::default())
        .expect("the run's first frame decodes");
    assert_eq!(
        gop_alpha(&first.frames[0].frame),
        (29, true, gop_frame_alpha(29))
    );
    for &time in &times[1..] {
        let index = time / 4_000;
        assert_eq!(
            decoded_gop_alpha(&mut state, time),
            (index, true, gop_frame_alpha(index))
        );
    }
    assert!(state.reverse_windows_built > 0);
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_vp9_alpha_source_whose_hardware_fails_after_a_frame_keeps_its_alpha_in_software() {
    let _gpu = gpu_test_lock();
    let Some(mut state) = hardware_alpha_gop_state() else {
        return;
    };
    state.reverse_window_unsupported_after = Some(1);
    let times = (0..12).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    let first = state
        .decode_job(run_job("reverse", &times), &CancelToken::default())
        .expect("the run continues in software");
    assert_eq!(
        gop_alpha(&first.frames[0].frame),
        (11, false, gop_frame_alpha(11))
    );
    assert_eq!(
        first
            .hardware_fallbacks
            .entries()
            .find(|(reason, _)| *reason == "unsupportedSurfaceFormat")
            .map(|(_, count)| count),
        Some(1)
    );
    for &time in &times[1..] {
        let index = time / 4_000;
        assert_eq!(
            decoded_gop_alpha(&mut state, time),
            (index, false, gop_frame_alpha(index))
        );
    }
}
