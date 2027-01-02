//! Hardware decode sessions: failures, downloads, aspect, crop, and the decode report.

use super::*;

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
pub(super) type HardwareDecodeContext = alpha2_native_gpu::SharedVulkanContext;

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
pub(super) type HardwareDecodeContext = alpha2_native_gpu::SharedMetalContext;

#[cfg(all(target_os = "windows", feature = "hwdecode"))]
pub(super) type HardwareDecodeContext = alpha2_native_gpu::SharedD3D12Context;

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_hardware_session_that_fails_before_its_first_frame_is_reported_as_unsupported() {
    // Lazy hardware setup in `get_format` can report an unsupported stream as a generic codec
    // error; callers must still be able to fall back.
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    // `FFmpeg` offers `VideoToolbox` for MPEG-4 Part 2, which no Mac lists, so the session
    // refuses to open. VP9 depends on the Mac; High 10 cannot be asked per profile, so
    // either outcome is accepted.
    let mut failed_lazily = Vec::new();
    let mut refused_at_open = Vec::new();
    for name in ["h264-high10.mp4", "vp9.webm", "recovery-mpeg4.mp4"] {
        let mut decoder = match open_hardware_decoder(corpus(name), &context) {
            Ok(decoder) => decoder,
            Err(error) => {
                eprintln!("{name}: the hardware session refused to open ({error:?})");
                refused_at_open.push(name);
                continue;
            }
        };
        match decoder.decode_video_next(&cancel) {
            // Either outcome is the device's to choose; this one leaves the failure path unchecked.
            Ok(Some(frame)) => assert!(frame.is_hardware(), "{name}"),
            Err(DecodeError::Unsupported(message)) => {
                match decoder.hardware_failure() {
                    Some(HardwareDecodeFallback::DecoderOpenFailed) => assert!(
                        message.contains("before its first frame"),
                        "{name}: {message}"
                    ),
                    Some(HardwareDecodeFallback::UnsupportedSize) => {
                        assert!(message.contains("the picture is"), "{name}: {message}");
                    }
                    other => panic!("{name}: {other:?} ({message})"),
                }
                failed_lazily.push(name);
            }
            other => panic!("{name}: expected a typed hardware failure, got {other:?}"),
        }
    }
    #[cfg(target_os = "macos")]
    {
        use alpha2_native_gpu::{VideoToolboxCodec, videotoolbox_hardware_decodes};
        assert!(
            refused_at_open.contains(&"recovery-mpeg4.mp4"),
            "MPEG-4 Part 2 has no VideoToolbox decoder: {refused_at_open:?}"
        );
        assert_eq!(
            refused_at_open.contains(&"vp9.webm"),
            !videotoolbox_hardware_decodes(VideoToolboxCodec::Vp9),
            "VP9 is refused exactly when VideoToolbox does not decode it: {refused_at_open:?}"
        );
        eprintln!(
            "h264-high10.mp4 {} in hardware on this Mac",
            if failed_lazily.contains(&"h264-high10.mp4") {
                "does not decode"
            } else {
                "decodes"
            }
        );
    }
    let mut decoder = open_hardware_decoder(corpus("h264-long-gop.mp4"), &context)
        .expect("8-bit H.264 opens in hardware");
    assert!(
        decoder
            .decode_video_next(&cancel)
            .expect("decodes")
            .is_some_and(|frame| frame.is_hardware())
    );
    assert_eq!(decoder.hardware_failure(), None);
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
#[test]
fn a_codec_the_device_does_not_list_opens_in_software_without_a_session() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let spec = crate::video_frame::HardwareDecoderSpec {
        device_type: rsmpeg::ffi::AV_HWDEVICE_TYPE_VULKAN,
        pixel_format: rsmpeg::ffi::AV_PIX_FMT_VULKAN,
        backend: "Vulkan",
        require_device_context: true,
        ten_bit: context.supports_ten_bit(),
        keeps_leading_crop: true,
        hevc_alpha_base_layer: crate::video_frame::HevcAlphaBaseLayer::AsCoded,
        hardware_codecs: Some(&["h264"]),
        get_format: alpha2_ffmpeg_bridge::vulkan_get_format_callback(),
    };
    let Err(refused) = crate::decode::NativeDecoder::open_hardware(
        corpus("vp9.webm"),
        1,
        context.ffmpeg_device(),
        &spec,
    ) else {
        panic!("vp9 is not listed, and opened in hardware");
    };
    assert_eq!(refused.reason, HardwareDecodeFallback::NoHardwareConfig);
    assert!(
        format!("{:?}", refused.source).contains("has no hardware decoder for vp9 here"),
        "{refused}"
    );
    // The device's own list decides: VP9 opens in hardware exactly where listed.
    let listed = context.decode_codecs().contains(&"vp9");
    match open_hardware_decoder(corpus("vp9.webm"), &context) {
        Ok(_) => assert!(listed, "vp9 opened in hardware without being listed"),
        Err(error) => {
            assert!(!listed, "vp9 is listed but refused: {error}");
            assert_eq!(error.reason, HardwareDecodeFallback::NoHardwareConfig);
        }
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_hardware_frame_downloads_to_the_pixels_software_decodes() {
    // The import fallback: H.264 is bit-exact, so the downloaded NV12 visible picture must equal
    // the software frame. Cropped streams sit 8 columns in and 6 rows short of a 96-row surface.
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    for name in [
        "h264-long-gop.mp4",
        "h264-bt709-crop-left.mp4",
        "h264-bt709-crop-bottom.mp4",
    ] {
        let Some(mut hardware) = open_hardware_unless_leading_crop(name, &context) else {
            continue;
        };
        let mut software =
            NativeExportDecoder::open_with_threads(corpus(name), 1).expect("software decoder");
        for _ in 0..3 {
            let surface = hardware
                .decode_video_next(&cancel)
                .expect("hardware decodes")
                .expect("hardware frame");
            let cpu = software
                .decode_video_next(&cancel)
                .expect("software decodes")
                .expect("software frame");
            assert!(surface.is_hardware());
            let downloaded = surface.to_cpu().expect("surface downloads");
            let expected = cpu.as_cpu().expect("software frame is on the CPU");
            assert_eq!(downloaded.pts, expected.pts, "{name}");
            let (shown, wanted) = (surface.metadata().visible_rect, expected.visible_rect);
            assert_eq!(shown, downloaded.visible_rect, "{name}");
            assert_eq!(
                (shown.width, shown.height),
                (wanted.width, wanted.height),
                "{name}"
            );
            // The download keeps interleaved chroma, exactly the software U and V samples.
            assert_eq!(downloaded.pixel_format, PixelFormat::Yuv(YuvFormat::NV12));
            assert_eq!(expected.pixel_format, PixelFormat::Yuv(YuvFormat::I420));
            assert_eq!(
                region_samples(&downloaded.planes[0], shown, 0, 1),
                region_samples(&expected.planes[0], wanted, 0, 1),
                "{name}: luma"
            );
            let (u, v): (Vec<u8>, Vec<u8>) = region_samples(&downloaded.planes[1], shown, 1, 2)
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| (pair[0], pair[1]))
                .unzip();
            assert_eq!(
                u,
                region_samples(&expected.planes[1], wanted, 1, 1),
                "{name}: U"
            );
            assert_eq!(
                v,
                region_samples(&expected.planes[2], wanted, 1, 1),
                "{name}: V"
            );
        }
    }
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
#[test]
fn a_videotoolbox_frame_describes_the_surface_it_holds() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    let mut streams = vec![("h264-long-gop.mp4", ffi::AV_PIX_FMT_NV12)];
    // H.264 High 10 joins only where this Mac decodes it in hardware; a refusal must be typed.
    if context.supports_ten_bit() {
        match open_hardware_decoder(corpus("h264-high10.mp4"), &context)
            .map_err(|error| format!("{error:?}"))
            .and_then(|mut decoder| {
                decoder
                    .decode_video_next(&cancel)
                    .map_err(|error| format!("{error:?}"))
            }) {
            Ok(Some(frame)) if frame.is_hardware() => {
                streams.push(("h264-high10.mp4", ffi::AV_PIX_FMT_P010LE));
            }
            Err(error) if error.contains("Unsupported") || error.contains("Refused") => {
                eprintln!("this Mac decodes H.264 High10 in software ({error})");
            }
            other => panic!(
                "h264-high10.mp4: expected a hardware frame or a typed refusal, got {other:?}"
            ),
        }
    }
    for (name, software_format) in streams {
        let mut hardware = open_hardware_decoder(corpus(name), &context)
            .unwrap_or_else(|error| panic!("{name} opens in hardware: {error:?}"));
        let mut software =
            NativeExportDecoder::open_with_threads(corpus(name), 1).expect("software decoder");
        for _ in 0..3 {
            let frame = hardware
                .decode_video_next(&cancel)
                .expect("hardware decodes")
                .expect("hardware frame");
            let cpu = software
                .decode_video_next(&cancel)
                .expect("software decodes")
                .expect("software frame");
            let NativeVideoFrame::Hardware {
                metadata, surface, ..
            } = &frame
            else {
                panic!("{name}: a software frame from the hardware session");
            };
            let info = surface
                .as_any()
                .downcast_ref::<alpha2_ffmpeg_bridge::VideoToolboxFrameLease>()
                .expect("a VideoToolbox lease")
                .info()
                .expect("a VideoToolbox frame");
            let picture = cpu.as_cpu().expect("software frame").visible_rect;
            assert_ne!(info.pixel_buffer, 0, "{name}");
            assert_eq!(
                (info.width, info.height),
                (
                    i32::try_from(picture.width).expect("width"),
                    i32::try_from(picture.height).expect("height")
                ),
                "{name}"
            );
            assert_eq!(info.software_format, software_format, "{name}");
            assert_eq!(
                Some(metadata.plane_layout),
                crate::video_frame::surface_plane_layout(software_format),
                "{name}"
            );
            assert_eq!(metadata.visible_rect, picture, "{name}");
        }
    }
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
#[test]
fn videotoolbox_import_takes_range_from_the_buffer() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let mut decoder = open_hardware_decoder(corpus("h264-long-gop.mp4"), &context)
        .expect("8-bit H.264 opens in hardware");
    let frame = decoder
        .decode_video_next(&CancelToken::default())
        .expect("decodes")
        .expect("a frame");
    let NativeVideoFrame::Hardware {
        metadata, surface, ..
    } = frame
    else {
        panic!("a software frame from the hardware session");
    };
    let lease = std::sync::Arc::clone(&surface)
        .into_any()
        .downcast::<alpha2_ffmpeg_bridge::VideoToolboxFrameLease>()
        .expect("a VideoToolbox lease");
    let imported = context.import_surface(lease).expect("imports");
    assert_eq!(imported.pixel_format, "420v");
    assert!(!imported.full_range);
    // Undeclared colour reads as limited range, matching the buffer.
    assert_eq!(
        metadata
            .color
            .map_or(alpha2_media::ColorRange::Limited, |color| color.range),
        alpha2_media::ColorRange::Limited
    );
}

/// Opens an 8-bit H.264 corpus stream in hardware, or `None` for the left-cropped one on
/// `VideoToolbox`, which must refuse it with [`HardwareDecodeFallback::UnsupportedCrop`].
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn open_hardware_unless_leading_crop(
    name: &str,
    context: &HardwareDecodeContext,
) -> Option<NativeExportDecoder> {
    let leading = name == "h264-bt709-crop-left.mp4" && cfg!(target_os = "macos");
    match open_hardware_decoder(corpus(name), context) {
        Err(error) if leading => {
            assert_eq!(
                error.reason,
                HardwareDecodeFallback::UnsupportedCrop,
                "{name}: {error:?}"
            );
            None
        }
        Ok(_) if leading => {
            panic!("{name}: the hardware session opened a stream it shows cropped wrongly")
        }
        Ok(decoder) => Some(decoder),
        Err(error) => panic!("{name}: 8-bit H.264 opens in hardware: {error:?}"),
    }
}

/// The samples of `plane` under `rect`, chroma subsampled by `shift`, `per_position` bytes each.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn region_samples(
    plane: &Plane,
    rect: alpha2_media::Rect,
    shift: u32,
    per_position: usize,
) -> Vec<u8> {
    let (x, y) = ((rect.x >> shift) as usize, (rect.y >> shift) as usize);
    let width = rect.width.div_ceil(1 << shift) as usize;
    let height = rect.height.div_ceil(1 << shift) as usize;
    plane
        .bytes
        .chunks(plane.stride as usize)
        .skip(y)
        .take(height)
        .flat_map(|row| &row[x * per_position..(x + width) * per_position])
        .copied()
        .collect()
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_hardware_frame_keeps_the_pixel_aspect_ratio_software_reads() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    // The mid-stream SPS change has its own test below.
    let wrong: Vec<String> = pixel_aspect_fixtures()
        .into_iter()
        .filter(|(name, ..)| *name != SAR_CHANGE)
        .flat_map(|(name, _, early, late)| hardware_aspect_mismatches(name, early, late, &context))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
const SAR_CHANGE: &str = "h264-bt709-sar-change.ts";

/// A hardware session decodes through a mid-stream SPS change, each picture keeping its ratio.
///
/// Stock `FFmpeg` 8.0.3 and 8.1.3 release an H.264 picture's frame before its hardware data, so
/// Vulkan waits on a destroyed semaphore and crashes. The pinned SDK carries the upstream fix
/// (`FFmpeg` commit 0661ef6bb3e5); this test fails without it.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_hardware_session_decodes_through_an_sps_change() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let (name, _, early, late) = pixel_aspect_fixtures()
        .into_iter()
        .find(|(name, ..)| *name == SAR_CHANGE)
        .expect("the SPS change fixture");
    let wrong = hardware_aspect_mismatches(name, early, late, &context);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The first hardware-decoded picture of each run reading a ratio other than `early`
/// (first 30 frames) or `late`.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn hardware_aspect_mismatches(
    name: &str,
    early: SampleAspectRatio,
    late: SampleAspectRatio,
    context: &HardwareDecodeContext,
) -> Vec<String> {
    let cancel = CancelToken::default();
    let mut wrong = Vec::new();
    let mut decoder = open_hardware_decoder(corpus(name), context)
        .unwrap_or_else(|error| panic!("{name}: 8-bit H.264 opens in hardware: {error:?}"));
    let mut index = 0;
    let mut wrong_run = None;
    while let Some(frame) = decoder.decode_video_next(&cancel).expect(name) {
        assert!(frame.is_hardware(), "{name}");
        let expected = if index < 30 { early } else { late };
        let found = frame.metadata().sample_aspect_ratio;
        if found != expected && (index == 0 || index == 30 || wrong_run != Some(index - 1)) {
            wrong.push(format!(
                "{name} from frame {index}: {found:?}, expected {expected:?}"
            ));
        }
        wrong_run = (found != expected).then_some(index);
        index += 1;
    }
    assert_eq!(index, 60, "{name}");
    wrong
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_hardware_frame_shows_the_crop_and_siting_a_software_decode_does() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    for (name, siting) in [
        ("h264-bt709-crop-left.mp4", ChromaLocation::Left),
        ("h264-bt709-crop-bottom.mp4", ChromaLocation::Left),
        ("h264-bt709-no-vui.mp4", ChromaLocation::Left),
    ] {
        let Some(mut hardware) = open_hardware_unless_leading_crop(name, &context) else {
            continue;
        };
        let mut software = NativeDecoder::open(corpus(name)).expect(name);
        let frame = hardware
            .decode_video_next(&cancel)
            .expect(name)
            .expect("frame");
        assert!(frame.is_hardware(), "{name}");
        let shown = first_frame(&mut software, name);
        let rect = frame.metadata().visible_rect;
        assert_eq!(
            (rect.width, rect.height),
            (shown.visible_rect.width, shown.visible_rect.height),
            "{name}: {rect:?}"
        );
        assert_eq!(frame.metadata().chroma_location, siting, "{name}");
        assert_eq!(shown.chroma_location, siting, "{name}");
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn luma(frame: &NativeVideoFrame) -> Vec<u8> {
    let picture = frame.to_cpu().expect("a picture in memory");
    region_samples(&picture.planes[0], picture.visible_rect, 0, 1)
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn joined_parts_decode_in_hardware_as_in_software() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    for name in [
        "h264-two-parts.mp4",
        "h264-two-parts-in-band.mp4",
        "hevc-two-parts.mp4",
        "h264-bt709-two-stsd.mp4",
    ] {
        let open = || match open_hardware_decoder(corpus(name), &context) {
            Ok(decoder) => Some(decoder),
            Err(error) if error.reason == HardwareDecodeFallback::NoHardwareConfig => {
                eprintln!("{name}: {error}");
                None
            }
            Err(error) => panic!("{name}: {error}"),
        };
        let Some(mut hardware) = open() else {
            continue;
        };
        let mut software =
            NativeExportDecoder::open_with_threads(corpus(name), 1).expect("software decoder");
        let mut expected = Vec::new();
        while let Some(frame) = software.decode_video_next(&cancel).expect(name) {
            expected.push((frame.pts(), luma(&frame)));
        }
        assert_eq!(expected.len(), 60, "{name}");
        let mut wrong = Vec::new();
        for (index, (pts, picture)) in expected.iter().enumerate() {
            let frame = hardware
                .decode_video_next(&cancel)
                .unwrap_or_else(|error| panic!("{name}, frame {index}: {error}"))
                .expect("a frame");
            assert!(frame.is_hardware(), "{name}");
            if frame.pts() != *pts || luma(&frame) != *picture {
                wrong.push(index);
            }
        }
        assert!(wrong.is_empty(), "{name}: wrong pictures {wrong:?}");
        assert!(
            hardware.decode_video_next(&cancel).expect(name).is_none(),
            "{name}"
        );
        let mut hardware = open().expect("opened before");
        for index in [45, 15, 44] {
            let (pts, picture) = &expected[index];
            let frame = hardware
                .seek_video(
                    DecodeRequest {
                        source: alpha2_media::SourceId::new("joined").expect("source ID"),
                        time: *pts,
                        kind: alpha2_media::DecodeRequestKind::Seek,
                        generation: 0,
                    },
                    &cancel,
                )
                .unwrap_or_else(|error| panic!("{name}, seek to frame {index}: {error}"));
            assert_eq!(frame.pts(), *pts, "{name}");
            assert!(luma(&frame) == *picture, "{name}: seek to frame {index}");
        }
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
#[ignore = "needs a GPU that decodes H.264"]
fn sixty_hardware_decoders_opened_in_a_row_keep_the_device() {
    const NAME: &str = "h264-two-parts.mp4";
    let Some(context) = hardware_decode_context() else {
        panic!("no device decodes H.264 in hardware");
    };
    let cancel = CancelToken::default();
    let open = || open_hardware_decoder(corpus(NAME), &context).expect("a hardware decoder");
    for turn in 1..=60 {
        let frame = open()
            .decode_video_next(&cancel)
            .unwrap_or_else(|error| panic!("decoder {turn}: {error}"))
            .expect("a frame");
        assert!(frame.is_hardware(), "decoder {turn}");
        assert!(!context.gpu().is_lost(), "decoder {turn}");
    }
    let mut hardware = open();
    let mut software =
        NativeExportDecoder::open_with_threads(corpus(NAME), 1).expect("software decoder");
    let mut pictures = 0;
    while let Some(expected) = software.decode_video_next(&cancel).expect(NAME) {
        let frame = hardware
            .decode_video_next(&cancel)
            .expect("decodes")
            .expect("a frame");
        assert!(frame.is_hardware(), "frame {pictures}");
        assert_eq!(frame.pts(), expected.pts());
        assert!(luma(&frame) == luma(&expected), "frame {pictures}");
        pictures += 1;
    }
    assert_eq!(pictures, 60);
    assert!(hardware.decode_video_next(&cancel).expect("ends").is_none());
    assert!(!context.gpu().is_lost());
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_later_part_the_device_does_not_decode_is_reported_as_unsupported() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    for policy in [crate::DecodePolicy::Strict, crate::DecodePolicy::Tolerant] {
        let mut decoder = open_hardware_decoder(corpus("h264-two-parts-ten-bit.mp4"), &context)
            .expect("8-bit H.264 opens in hardware");
        decoder.set_decode_policy(policy);
        for _ in 0..30 {
            decoder
                .decode_video_next(&cancel)
                .expect("the first part decodes")
                .expect("a frame");
        }
        match decoder.decode_video_next(&cancel) {
            Ok(Some(_)) => eprintln!("this device decodes 10-bit H.264"),
            Err(DecodeError::Unsupported(_)) => assert_eq!(
                decoder.hardware_failure(),
                Some(HardwareDecodeFallback::DecoderOpenFailed)
            ),
            other => panic!("{policy:?}: {other:?}"),
        }
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_size_the_device_does_not_decode_midway_is_reported_as_unsupported() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    let name = "vp9-res-change.webm";
    let mut decoder = match open_hardware_decoder(corpus(name), &context) {
        Ok(decoder) => decoder,
        Err(refused) => {
            assert_eq!(refused.reason, HardwareDecodeFallback::NoHardwareConfig);
            return;
        }
    };
    for index in 0..45 {
        match decoder.decode_video_next(&cancel) {
            Ok(Some(frame)) => assert!(frame.is_hardware(), "frame {index}"),
            Err(DecodeError::Unsupported(message)) => {
                assert!(matches!(
                    decoder.hardware_failure(),
                    Some(
                        HardwareDecodeFallback::DecoderOpenFailed
                            | HardwareDecodeFallback::UnsupportedSize
                    )
                ));
                eprintln!("frame {index}: {message}");
                return;
            }
            other => panic!("frame {index}: {other:?}"),
        }
    }
    eprintln!("this device decodes both sizes");
}

#[test]
fn a_native_gpu_fault_stays_typed_through_the_adapter_errors() {
    // A helper's VK_ERROR_DEVICE_LOST stays typed rather than becoming an opaque error string.
    use alpha2_ffmpeg_bridge::{BridgeError, GpuFault, NativeGpuBackend, NativeGpuFailure};
    let lost = NativeGpuFailure {
        backend: NativeGpuBackend::Vulkan,
        operation: "encode copy",
        step: "queue submit",
        status: -4,
        fault: Some(GpuFault::DeviceLost),
    };
    let encode = crate::convert::encode_adapter_error(BridgeError::NativeGpu(lost));
    assert_eq!(
        encode,
        alpha2_media::EncodeError::Gpu {
            fault: GpuFault::DeviceLost,
            message: "Vulkan encode copy failed at queue submit (VkResult -4)".into(),
        }
    );
    assert_eq!(
        encode.to_string(),
        "encoder adapter failed: Vulkan encode copy failed at queue submit (VkResult -4)"
    );
    let at = crate::convert::encode_adapter_error_at("closing", BridgeError::NativeGpu(lost));
    assert!(matches!(
        at,
        alpha2_media::EncodeError::Gpu {
            fault: GpuFault::DeviceLost,
            ..
        }
    ));
    let probe = crate::convert::adapter_error(BridgeError::NativeGpu(NativeGpuFailure {
        backend: NativeGpuBackend::Vulkan,
        operation: "decode probe",
        step: "fence wait",
        status: 2,
        fault: Some(GpuFault::Timeout),
    }));
    assert!(matches!(
        probe,
        alpha2_media::DecodeError::Gpu {
            fault: GpuFault::Timeout,
            ..
        }
    ));
    assert!(probe.is_fatal());
    let unknown = crate::convert::encode_adapter_error(BridgeError::NativeGpu(NativeGpuFailure {
        backend: NativeGpuBackend::Vulkan,
        operation: "encode copy",
        step: "queue submit",
        status: -3,
        fault: None,
    }));
    assert!(matches!(unknown, alpha2_media::EncodeError::Adapter(_)));
    assert!(matches!(
        crate::convert::encode_adapter_error(BridgeError::FfmpegCode(-28)),
        alpha2_media::EncodeError::Adapter(_)
    ));
}

#[test]
fn the_decode_report_names_this_builds_backend_and_the_runtimes_hardware_decoders() {
    let report = hardware_decode_capabilities();
    let backend = if !cfg!(feature = "hwdecode") {
        "none"
    } else if cfg!(target_os = "linux") {
        "vulkan"
    } else if cfg!(target_os = "macos") {
        "videotoolbox"
    } else if cfg!(target_os = "windows") {
        "d3d12va"
    } else {
        "none"
    };
    assert_eq!(report.backend, backend);
    assert_eq!(report.backend, hardware_decode_backend());
    let rows = report
        .codecs
        .iter()
        .map(|row| {
            (
                row.codec,
                row.decoder_name.as_deref(),
                row.software_decoder.as_deref(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            (NativeVideoCodec::H264, Some("h264"), Some("h264")),
            (NativeVideoCodec::Hevc, Some("hevc"), Some("hevc")),
            (NativeVideoCodec::Av1, Some("libdav1d"), Some("libdav1d")),
            (NativeVideoCodec::Vp9, Some("vp9"), Some("vp9")),
        ]
    );
    let hardware = report
        .codecs
        .iter()
        .filter(|row| row.hardware_config)
        .map(|row| row.codec)
        .collect::<Vec<_>>();
    if backend == "none" {
        assert_eq!(hardware, []);
    } else {
        // Registration only; what a device decodes is its own list.
        assert!(
            hardware.starts_with(&[NativeVideoCodec::H264, NativeVideoCodec::Hevc]),
            "{hardware:?}"
        );
    }
}

/// `VideoToolbox` codecs come from `VTIsHardwareDecodeSupported`, not `FFmpeg` registration: each
/// listed codec decodes a hardware frame, and each unlisted one is refused before a session opens.
#[cfg(all(target_os = "macos", feature = "hwdecode"))]
#[test]
fn the_videotoolbox_decode_list_comes_from_the_device() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    let listed = context.decode_codecs();
    eprintln!("VideoToolbox decodes {listed:?} in hardware on this Mac");
    assert!(listed.contains(&"h264"), "{listed:?}");
    for (codec, name) in [
        ("h264", "h264-long-gop.mp4"),
        ("hevc", "hevc-hvc1.mp4"),
        ("vp9", "vp9.webm"),
        // 320x180: Apple's AV1 decoder refuses a 64x48 session though it decodes the codec.
        ("av1", "av1-padded.mp4"),
    ] {
        match open_hardware_decoder(corpus(name), &context) {
            Ok(mut decoder) => {
                assert!(listed.contains(&codec), "{name} opened, unlisted");
                let frame = decoder
                    .decode_video_next(&cancel)
                    .unwrap_or_else(|error| panic!("{name}: {error:?}"))
                    .unwrap_or_else(|| panic!("{name}: no frame"));
                assert!(frame.is_hardware(), "{name}");
            }
            Err(error) => {
                assert!(!listed.contains(&codec), "{name} is listed: {error:?}");
                assert_eq!(error.reason, HardwareDecodeFallback::NoHardwareConfig);
                assert!(
                    error
                        .source
                        .to_string()
                        .contains(&format!("VideoToolbox has no hardware decoder for {codec}")),
                    "{name}: {error:?}"
                );
            }
        }
    }
}

/// Importing `VideoToolbox` frames through the `CoreVideo` texture cache does not keep surfaces out
/// of the pool: eight passes cycle the same few `IOSurface` IDs with and without imports.
#[cfg(all(target_os = "macos", feature = "hwdecode"))]
#[test]
fn metal_imports_do_not_grow_the_decoder_surface_set() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    let mut counts = Vec::new();
    for import in [false, true] {
        let mut decoder = open_hardware_decoder(corpus("h264-long-gop.mp4"), &context)
            .expect("8-bit H.264 opens in hardware");
        let mut surfaces = std::collections::BTreeSet::new();
        let mut frames = 0_u32;
        for pass in 0..8_u64 {
            let mut first = (pass > 0).then(|| {
                decoder
                    .seek_video(
                        DecodeRequest {
                            source: alpha2_media::SourceId::new("video").expect("source ID"),
                            time: MediaTime::ZERO,
                            kind: alpha2_media::DecodeRequestKind::Seek,
                            generation: pass,
                        },
                        &cancel,
                    )
                    .expect("seek")
            });
            loop {
                let frame = match first.take() {
                    Some(frame) => frame,
                    None => match decoder.decode_video_next(&cancel).expect("decodes") {
                        Some(frame) => frame,
                        None => break,
                    },
                };
                let NativeVideoFrame::Hardware { surface, .. } = frame else {
                    panic!("a software frame from the hardware session");
                };
                let lease = std::sync::Arc::clone(&surface)
                    .into_any()
                    .downcast::<alpha2_ffmpeg_bridge::VideoToolboxFrameLease>()
                    .expect("a VideoToolbox lease");
                surfaces.insert(
                    alpha2_native_gpu::videotoolbox_surface_id(&lease).expect("an IOSurface"),
                );
                if import {
                    drop(context.import_surface(lease).expect("imports"));
                }
                frames += 1;
            }
        }
        eprintln!("imports {import}: {frames} frames, IOSurfaces {surfaces:?}");
        assert_eq!(frames, 240, "eight passes of the 30-frame stream");
        counts.push(surfaces.len());
    }
    assert_eq!(counts[0], counts[1], "{counts:?}");
    assert!(counts[1] <= 8, "{counts:?}");
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
#[allow(unsafe_code)]
fn living_surfaces(ids: &std::collections::BTreeSet<u32>) -> usize {
    #[link(name = "IOSurface", kind = "framework")]
    unsafe extern "C" {
        fn IOSurfaceLookup(id: u32) -> *const std::ffi::c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const std::ffi::c_void);
    }
    ids.iter()
        .filter(|id| {
            // SAFETY: a lookup by number, whose +1 result is released before returning.
            unsafe {
                let surface = IOSurfaceLookup(**id);
                if surface.is_null() {
                    return false;
                }
                CFRelease(surface);
            }
            true
        })
        .count()
}

#[cfg(all(target_os = "macos", feature = "hwdecode"))]
#[test]
fn a_closed_decoders_surfaces_are_freed_while_its_device_lives() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    for import in [false, true] {
        let mut decoder = open_hardware_decoder(corpus("h264-long-gop.mp4"), &context)
            .expect("8-bit H.264 opens in hardware");
        let mut surfaces = std::collections::BTreeSet::new();
        while let Some(frame) = decoder.decode_video_next(&cancel).expect("decodes") {
            let NativeVideoFrame::Hardware { surface, .. } = frame else {
                panic!("a software frame from the hardware session");
            };
            let lease = std::sync::Arc::clone(&surface)
                .into_any()
                .downcast::<alpha2_ffmpeg_bridge::VideoToolboxFrameLease>()
                .expect("a VideoToolbox lease");
            surfaces
                .insert(alpha2_native_gpu::videotoolbox_surface_id(&lease).expect("an IOSurface"));
            if import {
                drop(context.import_surface(lease).expect("imports"));
            }
        }
        assert!(!surfaces.is_empty());
        drop(decoder);
        context.flush_imports();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while living_surfaces(&surfaces) > 0 && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(living_surfaces(&surfaces), 0, "imports {import}");
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn with_a_damaged_slice(name: &str) -> PathBuf {
    let source = corpus(name);
    let url = std::ffi::CString::new(source.to_str().expect("utf-8")).expect("no NUL");
    let mut input = rsmpeg::avformat::AVFormatContextInput::open(&url).expect("opens");
    let mut packets = Vec::new();
    while let Some(packet) = input.read_packet().expect("packet") {
        packets.push((
            usize::try_from(packet.pos).expect("a position"),
            usize::try_from(packet.size).expect("a size"),
        ));
    }
    let middle = packets.len() / 2;
    let &(at, size) = packets[middle..]
        .iter()
        .take(4)
        .max_by_key(|(_, size)| *size)
        .expect("a picture");
    let mut bytes = std::fs::read(&source).expect("reads");
    bytes[at + size / 2..at + size].fill(0x5a);
    let path = std::env::temp_dir().join(format!("alpha2-slice-{}-{name}", std::process::id()));
    std::fs::write(&path, bytes).expect("writes");
    path
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn decoded_until_refused(mut decoder: NativeExportDecoder) -> (usize, Option<DecodeError>) {
    let cancel = CancelToken::default();
    let mut pictures = 0;
    loop {
        match decoder.decode_video_next(&cancel) {
            Ok(Some(_)) => pictures += 1,
            Ok(None) => return (pictures, None),
            Err(error) => return (pictures, Some(error)),
        }
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_damaged_slice_is_refused_in_hardware_as_it_is_in_software() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let mut silent = Vec::new();
    let mut compared = 0;
    for name in [
        "h264-1080p.mp4",
        "h264-bt709-copy.mp4",
        "h264-two-parts-first.mp4",
        "hevc-open-gop.mp4",
        "hevc-two-parts-first.mp4",
        "vp9-128.webm",
        "av1-padded.mp4",
    ] {
        let hardware = |path| open_hardware_decoder(path, &context).map(decoded_until_refused);
        let software = |path| {
            decoded_until_refused(NativeExportDecoder::open_with_threads(path, 1).expect("opens"))
        };
        let (whole, failure) = software(corpus(name));
        assert!(failure.is_none(), "{name}: {failure:?}");
        let damaged = with_a_damaged_slice(name);
        let (shown, refused) = software(damaged.clone());
        let on_device = hardware(damaged.clone());
        std::fs::remove_file(&damaged).expect("removes");
        let (given, failure) = match on_device {
            Ok(result) => result,
            Err(error) => {
                eprintln!("{name}: no hardware session ({error})");
                continue;
            }
        };
        eprintln!(
            "{name}: software {shown} of {whole}, {refused:?}; hardware {given}, {failure:?}"
        );
        let clean = hardware(corpus(name)).expect("a hardware session");
        assert!(clean == (whole, None), "{name}, undamaged: {clean:?}");
        if refused.is_none() {
            continue;
        }
        compared += 1;
        if failure.is_none() || given > shown {
            silent.push((name, given, shown));
        }
    }
    assert!(compared > 0, "software refuses at least one of the files");
    #[cfg(target_os = "linux")]
    let reports = context.reports_decode_status();
    #[cfg(not(target_os = "linux"))]
    let reports = cfg!(target_os = "macos");
    if !reports {
        eprintln!("the device does not report the status of a decode: {silent:?} unnoticed");
        return;
    }
    assert!(
        silent.is_empty(),
        "damaged pictures handed out, (file, by hardware, by software): {silent:?}"
    );
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
#[test]
fn a_threaded_hardware_session_decodes_through_a_resolution_change() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let name = "h264-bt709-res-change.ts";
    let software = decoded_until_refused(
        NativeExportDecoder::open_with_threads(corpus(name), 1).expect("opens"),
    );
    for _ in 0..4 {
        let decoder =
            NativeExportDecoder::open_vulkan(corpus(name), 2, &context, 1).expect("opens");
        assert_eq!(decoded_until_refused(decoder), software);
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[derive(Debug, Eq, PartialEq)]
struct ShownPicture {
    pts: MediaTime,
    size: (u32, u32),
    planes: [Vec<u8>; 3],
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn shown_picture(frame: &NativeVideoFrame) -> ShownPicture {
    let picture = frame.to_cpu().expect("a picture in memory");
    let visible = picture.visible_rect;
    let luma = region_samples(&picture.planes[0], visible, 0, 1);
    let chroma = if picture.planes.len() == 2 {
        let pairs = region_samples(&picture.planes[1], visible, 1, 2);
        [0, 1].map(|at| pairs.iter().copied().skip(at).step_by(2).collect())
    } else {
        [1, 2].map(|plane| region_samples(&picture.planes[plane], visible, 1, 1))
    };
    let [u, v] = chroma;
    ShownPicture {
        pts: picture.pts,
        size: (visible.width, visible.height),
        planes: [luma, u, v],
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_crop_that_starts_inside_a_stream_shows_the_pictures_of_a_software_decode() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    let mut wrong = Vec::new();
    for (name, before, whole, seeks_to_keyframes) in [
        ("h264-bt709-res-change.ts", 15, 75, false),
        ("hevc-two-parts-crop-in-band.mp4", 30, 60, true),
    ] {
        let mut software =
            NativeExportDecoder::open_with_threads(corpus(name), 1).expect("software decoder");
        let mut expected = Vec::new();
        while let Some(frame) = software.decode_video_next(&cancel).expect(name) {
            expected.push(shown_picture(&frame));
        }
        assert_eq!(expected.len(), whole, "{name}");
        assert_ne!(expected[before - 1].size, expected[before].size, "{name}");
        for threads in [1, 2] {
            let mut hardware = match open_hardware_with_threads(corpus(name), threads, &context) {
                Ok(decoder) => decoder,
                Err(error) if error.reason == HardwareDecodeFallback::NoHardwareConfig => {
                    eprintln!("{name}: {error}");
                    continue;
                }
                Err(error) => panic!("{name}: {error}"),
            };
            let mut shown = Vec::new();
            let refusal = loop {
                match hardware.decode_video_next(&cancel) {
                    Ok(Some(frame)) => {
                        assert!(frame.is_hardware(), "{name} frame {}", shown.len());
                        shown.push(shown_picture(&frame));
                    }
                    Ok(None) => break None,
                    Err(DecodeError::Unsupported(message)) => break Some(message),
                    Err(error) => panic!("{name} frame {}: {error:?}", shown.len()),
                }
            };
            eprintln!(
                "{name}, {threads} threads: {} in hardware, {refusal:?}",
                shown.len()
            );
            let differing = (0..shown.len())
                .filter(|index| shown.get(*index) != expected.get(*index))
                .collect::<Vec<_>>();
            if !differing.is_empty() {
                wrong.push((name, threads, differing));
                continue;
            }
            if cfg!(target_os = "macos") {
                assert_eq!(shown.len(), before, "{name}: {refusal:?}");
                assert_eq!(
                    hardware.hardware_failure(),
                    Some(HardwareDecodeFallback::UnsupportedCrop),
                    "{name}: {refusal:?}"
                );
                for _ in 0..2 {
                    assert!(
                        matches!(
                            hardware.decode_video_next(&cancel),
                            Err(DecodeError::Unsupported(_))
                        ),
                        "{name}: the refusal stays"
                    );
                }
                match hardware.seek_video(seek_request(expected[0].pts.ticks()), &cancel) {
                    Ok(first) => assert_eq!(shown_picture(&first), expected[0], "{name}"),
                    Err(DecodeError::Unsupported(_)) if !seeks_to_keyframes => {}
                    Err(error) => panic!("{name}, a seek before the change: {error:?}"),
                }
            } else {
                assert_eq!(shown.len(), whole, "{name}: {refusal:?}");
                assert_eq!(hardware.hardware_failure(), None, "{name}");
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "(file, threads, pictures unlike software): {wrong:?}"
    );
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_hardware_seek_shows_the_picture_of_a_software_decode_or_leaves_it_to_software() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    let mut wrong = Vec::new();
    for (name, targets) in [
        ("h264-bt709-copy.ts", [5, 20, 40]),
        ("h264-bt709-res-change.ts", [5, 15, 20]),
        ("hevc-two-parts-crop-in-band.mp4", [5, 30, 35]),
    ] {
        let mut software =
            NativeExportDecoder::open_with_threads(corpus(name), 1).expect("software decoder");
        let mut expected = Vec::new();
        while let Some(frame) = software.decode_video_next(&cancel).expect(name) {
            expected.push(shown_picture(&frame));
        }
        for target in targets {
            for decoded_before in [0, 1] {
                let mut hardware = match open_hardware_decoder(corpus(name), &context) {
                    Ok(decoder) => decoder,
                    Err(error) if error.reason == HardwareDecodeFallback::NoHardwareConfig => {
                        eprintln!("{name}: {error}");
                        continue;
                    }
                    Err(error) => panic!("{name}: {error}"),
                };
                for _ in 0..decoded_before {
                    assert!(hardware.decode_video_next(&cancel).expect(name).is_some());
                }
                let request = seek_request(expected[target].pts.ticks());
                let answer = match hardware.seek_video(request, &cancel) {
                    Ok(frame) if shown_picture(&frame) == expected[target] => "the same".into(),
                    Err(DecodeError::Unsupported(message)) => {
                        format!("{:?}: {message}", hardware.hardware_failure())
                    }
                    answer => {
                        let answer = answer.map(|frame| shown_picture(&frame).size);
                        wrong.push((name, target, decoded_before, format!("{answer:?}")));
                        continue;
                    }
                };
                eprintln!("{name}, {decoded_before} decoded, seek to {target}: {answer}");
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "(file, picture, decoded before, answer): {wrong:#?}"
    );
}

#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
#[test]
fn a_picture_below_the_devices_minimum_never_reaches_the_driver() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    let backend = if cfg!(target_os = "linux") {
        "Vulkan"
    } else {
        "D3D12VA"
    };
    let above = context.clone().with_decode_minimum(512, 512);
    for (name, codec, size) in [
        ("h264-long-gop.mp4", "h264", "128x96"),
        ("hevc-open-gop.mp4", "hevc", "320x184"),
        ("vp9-alpha.webm", "vp9", "64x48"),
        ("av1-padded.mp4", "av1", "320x180"),
    ] {
        let mut decoder = match open_hardware_decoder(corpus(name), &above) {
            Ok(decoder) => decoder,
            Err(error) if error.reason == HardwareDecodeFallback::NoHardwareConfig => continue,
            Err(error) => panic!("{name}: {error}"),
        };
        let error = decoder.decode_video_next(&cancel).expect_err(name);
        assert_eq!(
            decoder.hardware_failure(),
            Some(HardwareDecodeFallback::UnsupportedSize),
            "{name}: {error:?}"
        );
        assert!(
            matches!(&error, DecodeError::Unsupported(message) if *message == format!(
                "{backend} decodes {codec} from 512x512 on this GPU; the picture is {size}"
            )),
            "{name}: {error:?}"
        );
    }
    let at = context.clone().with_decode_minimum(128, 96);
    let mut decoder = open_hardware_decoder(corpus("h264-long-gop.mp4"), &at).expect("opens");
    let frame = decoder.decode_video_next(&cancel).expect("decodes");
    assert!(frame.is_some_and(|frame| frame.is_hardware()));
    assert_eq!(decoder.hardware_failure(), None);
    #[cfg(target_os = "windows")]
    assert_eq!(context.device_removed_reason(), None);
}

#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
#[test]
fn a_stream_that_shrinks_below_the_minimum_is_refused_after_its_larger_pictures() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    let context = context.clone().with_decode_minimum(128, 128);
    for (name, larger) in [
        ("vp9-res-change.webm", 30),
        ("h264-bt709-res-change.ts", 15),
    ] {
        for threads in [1, 2] {
            let mut decoder = match open_hardware_with_threads(corpus(name), threads, &context) {
                Ok(decoder) => decoder,
                Err(error) if error.reason == HardwareDecodeFallback::NoHardwareConfig => continue,
                Err(error) => panic!("{name}: {error}"),
            };
            let mut shown = 0;
            let error = loop {
                match decoder.decode_video_next(&cancel) {
                    Ok(Some(frame)) => {
                        assert!(frame.is_hardware(), "{name} frame {shown}");
                        shown += 1;
                    }
                    Ok(None) => panic!("{name}: decoded to its end"),
                    Err(error) => break error,
                }
            };
            assert!(
                (1..=larger).contains(&shown),
                "{name}, {threads} threads: {shown} of {larger}"
            );
            assert!(
                matches!(&error, DecodeError::Unsupported(message)
                    if message.ends_with("from 128x128 on this GPU; the picture is 128x96")),
                "{name}: {error:?}"
            );
            assert_eq!(
                decoder.hardware_failure(),
                Some(HardwareDecodeFallback::UnsupportedSize),
                "{name}"
            );
        }
    }
    #[cfg(target_os = "windows")]
    assert_eq!(context.device_removed_reason(), None);
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
extern "C" fn no_hardware_format(
    _: *mut ffi::AVCodecContext,
    _: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    ffi::AV_PIX_FMT_NONE
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_hardware_format_refused_before_the_first_picture_is_no_damage() {
    let device_type = if cfg!(target_os = "linux") {
        ffi::AV_HWDEVICE_TYPE_VULKAN
    } else if cfg!(target_os = "macos") {
        ffi::AV_HWDEVICE_TYPE_VIDEOTOOLBOX
    } else {
        ffi::AV_HWDEVICE_TYPE_D3D12VA
    };
    for policy in [DecodePolicy::Strict, DecodePolicy::Tolerant] {
        let mut decoder = NativeDecoder::open(corpus("h264-long-gop.mp4")).expect("opens");
        decoder.recipe.hardware = Some(crate::open_recipe::HardwareRecipe {
            device: rsmpeg::avutil::AVHWDeviceContext::alloc(device_type),
            backend: "no",
            keeps_leading_crop: true,
            get_format: no_hardware_format,
        });
        decoder.decoder = decoder.recipe.open().expect("opens");
        decoder.recovery.set_hardware(true);
        decoder.set_decode_policy(policy);
        let error = decoder
            .decode_next(&CancelToken::default())
            .expect_err("no format");
        assert!(matches!(error, DecodeError::Unsupported(_)), "{error:?}");
        assert_eq!(
            decoder.entry_refusal,
            Some(HardwareDecodeFallback::DecoderOpenFailed)
        );
        let records = &decoder.decode_diagnostics().corrupt_packets;
        assert!(records.is_empty(), "{policy:?}: {records:?}");
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_hardware_session_that_fails_midway_leaves_the_rest_to_software() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    for code in [rsmpeg::ffi::AVERROR_UNKNOWN, rsmpeg::ffi::AVERROR_EXTERNAL] {
        let mut decoder =
            open_hardware_decoder(corpus("h264-long-gop.mp4"), &context).expect("opens");
        for _ in 0..5 {
            decoder.decode_video_next(&cancel).expect("decodes");
        }
        let error = rsmpeg::error::RsmpegError::AVError(code);
        let error = decoder
            .native_decoder()
            .decoder_error(error, "video send", Some(5))
            .expect_err("no software session yet");
        assert!(matches!(error, DecodeError::Unsupported(_)), "{error:?}");
        assert_eq!(
            decoder.native_decoder().entry_refusal,
            Some(HardwareDecodeFallback::DecoderOpenFailed)
        );
        assert_eq!(decoder.decode_diagnostics().corrupt_packets, []);
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_damaged_first_packet_is_recorded_by_the_software_session_alone() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let directory = alpha2_test_support::scratch_dir("damaged-first-packet");
    let mut data = fs::read(corpus("h264-long-gop.mp4")).expect("file");
    let input = alpha2_ffmpeg_bridge::open_input(
        alpha2_ffmpeg_bridge::InputLocation::File(&corpus("h264-long-gop.mp4")),
        c"mov",
        None,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let first = input.index_entry(0, 0).expect("the first picture");
    let start = usize::try_from(first.position).expect("a position");
    data[start..start + 4].fill(0xff);
    let path = directory.join("damaged.mp4");
    fs::write(&path, data).expect("write");
    let cancel = CancelToken::default();
    let mut hardware = open_hardware_decoder(path.clone(), &context).expect("opens");
    let error = hardware.decode_video_next(&cancel).expect_err("damage");
    assert!(matches!(error, DecodeError::Unsupported(_)), "{error:?}");
    assert_eq!(
        hardware.hardware_failure(),
        Some(HardwareDecodeFallback::DecoderOpenFailed)
    );
    assert_eq!(hardware.decode_diagnostics().corrupt_packets, []);
    let mut software = NativeExportDecoder::open_with_threads(path, 1).expect("opens");
    let error = software.decode_video_next(&cancel).expect_err("damage");
    assert!(matches!(error, DecodeError::Damaged(_)), "{error:?}");
    assert_eq!(software.decode_diagnostics().corrupt_packets.len(), 1);
}

#[cfg(all(target_os = "linux", feature = "hwdecode"))]
#[test]
fn a_small_video_the_driver_refuses_is_no_damage() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let context = context.clone().with_decode_minimum(0, 0);
    let cancel = CancelToken::default();
    for name in ["h264-16x16.mp4", "h264-32x32.mp4"] {
        let mut decoder = open_hardware_decoder(corpus(name), &context).expect(name);
        match decoder.decode_video_next(&cancel) {
            Ok(frame) => assert!(frame.is_some_and(|frame| frame.is_hardware()), "{name}"),
            Err(error) => {
                assert!(
                    matches!(error, DecodeError::Unsupported(_)),
                    "{name}: {error:?}"
                );
                assert_eq!(
                    decoder.hardware_failure(),
                    Some(HardwareDecodeFallback::DecoderOpenFailed),
                    "{name}"
                );
            }
        }
        let records = &decoder.decode_diagnostics().corrupt_packets;
        assert!(records.is_empty(), "{name}: {records:?}");
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_small_video_is_right_in_hardware_or_left_to_software() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let cancel = CancelToken::default();
    let mut wrong = Vec::new();
    for (name, pictures) in [
        ("h264-16x16.mp4", 12),
        ("h264-32x32.mp4", 12),
        ("h264-48x48.mp4", 12),
        ("h264-48x64.mp4", 12),
        ("h264-64x64.mp4", 12),
        ("h264-shrinks-to-40x32.ts", 30),
        ("hevc-16x16.mp4", 12),
        ("hevc-32x32.mp4", 12),
    ] {
        let mut hardware = match open_hardware_decoder(corpus(name), &context) {
            Ok(decoder) => decoder,
            Err(refused) => {
                assert_eq!(
                    refused.reason,
                    HardwareDecodeFallback::NoHardwareConfig,
                    "{name}"
                );
                continue;
            }
        };
        let mut software =
            NativeExportDecoder::open_with_threads(corpus(name), 1).expect("software decoder");
        let mut given = 0;
        while let Some(expected) = software.decode_video_next(&cancel).expect(name) {
            match hardware.decode_video_next(&cancel) {
                Ok(frame) => {
                    let frame = frame.expect("as many pictures");
                    assert!(frame.is_hardware(), "{name}");
                    let (shown, expected) = (shown_picture(&frame), shown_picture(&expected));
                    if shown != expected {
                        wrong.push((name, given));
                    }
                    given += 1;
                }
                Err(error) => {
                    assert!(
                        matches!(error, DecodeError::Unsupported(_)),
                        "{name}: {error:?}"
                    );
                    eprintln!("{name}: {error} after {given} pictures");
                    break;
                }
            }
        }
        assert!(
            given == pictures
                || matches!(
                    hardware.hardware_failure(),
                    Some(
                        HardwareDecodeFallback::UnsupportedSize
                            | HardwareDecodeFallback::DecoderOpenFailed
                    )
                ),
            "{name}: {given} pictures"
        );
        assert!(
            given > 0
                || cfg!(not(target_os = "linux"))
                || !matches!(name, "h264-64x64.mp4" | "h264-shrinks-to-40x32.ts"),
            "{name} does not decode in hardware"
        );
    }
    assert!(wrong.is_empty(), "wrong pictures: {wrong:?}");
}
