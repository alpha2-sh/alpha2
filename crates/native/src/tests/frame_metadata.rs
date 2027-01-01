//! What a decoded frame carries: orientation, pixel aspect, color, siting, crop, and planes.

use super::*;

/// Writes a one-colour PNG of `width` x `height` RGBA pixels, about 2 KB per megapixel.
fn write_blank_png(path: &Path, width: u32, height: u32) {
    let file = fs::File::create(path).expect("create");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().expect("header");
    let row = vec![0; usize::try_from(width).expect("width") * 4];
    let mut stream = writer.stream_writer().expect("stream");
    for _ in 0..height {
        std::io::Write::write_all(&mut stream, &row).expect("row");
    }
    stream.finish().expect("finish");
}

#[test]
fn a_picture_larger_than_alpha2_renders_is_refused_before_it_is_decoded() {
    let path = output_path("large-png").with_extension("png");
    write_blank_png(&path, 8_193, 8_193);
    let probed = probe(&path);
    let opened = NativeDecoder::open(&path).map(|_| ());
    fs::remove_file(&path).expect("remove");
    assert!(
        matches!(probed, Err(DecodeError::Unsupported(_))),
        "{probed:?}"
    );
    assert!(
        matches!(opened, Err(DecodeError::Unsupported(_))),
        "{opened:?}"
    );
}

/// A 9000x9000 PNG would decode to 324 MB; refusing it holds the process under 64 MiB more.
#[cfg(target_os = "linux")]
#[test]
fn refusing_a_large_picture_allocates_nothing_of_its_size() {
    let spawning = child_process_lock();
    let child = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::frame_metadata::large_picture_peak_memory",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .expect("child");
    drop(spawning);
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{}\n{stdout}\n{}",
        child.status,
        String::from_utf8_lossy(&child.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run alone in a child process by refusing_a_large_picture_allocates_nothing_of_its_size"]
fn large_picture_peak_memory() {
    fn peak_kib() -> u64 {
        fs::read_to_string("/proc/self/status")
            .expect("status")
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|value| value.trim().trim_end_matches("kB").trim().parse().ok())
            .expect("VmHWM")
    }
    let path = output_path("huge-png").with_extension("png");
    write_blank_png(&path, 9_000, 9_000);
    let before = peak_kib();
    let probed = probe(&path);
    let opened = NativeDecoder::open(&path).map(|_| ());
    let grown = peak_kib() - before;
    fs::remove_file(&path).expect("remove");
    assert!(
        matches!(probed, Err(DecodeError::Unsupported(_))),
        "{probed:?}"
    );
    assert!(
        matches!(opened, Err(DecodeError::Unsupported(_))),
        "{opened:?}"
    );
    assert!(grown < 64 << 10, "the peak grew by {grown} KiB");
}

#[test]
fn a_planar_frame_wider_than_alpha2_renders_is_refused() {
    let (width, height) = (16_386_u32, 16_u32);
    let luma = vec![16_u8; usize::try_from(width * height).expect("size")];
    let chroma = vec![128_u8; luma.len() / 4];
    let frame = alpha2_ffmpeg_bridge::planar_frame(
        ffi::AV_PIX_FMT_YUV420P,
        &[(&luma, width), (&chroma, width / 2), (&chroma, width / 2)],
        width,
        height,
    )
    .expect("frame");
    let configure = |context: &mut AVCodecContext| {
        context.set_width(i32::try_from(width).expect("width"));
        context.set_height(i32::try_from(height).expect("height"));
        context.set_pix_fmt(ffi::AV_PIX_FMT_YUV420P);
        context.set_time_base(ra(1, 30));
    };
    let mut encoder =
        AVCodecContext::new(&AVCodec::find_encoder(ffi::AV_CODEC_ID_RAWVIDEO).expect("encoder"));
    configure(&mut encoder);
    encoder.open(None).expect("open encoder");
    encoder.send_frame(Some(&frame)).expect("send frame");
    let packet = encoder.receive_packet().expect("packet");
    let mut decoder =
        AVCodecContext::new(&AVCodec::find_decoder(ffi::AV_CODEC_ID_RAWVIDEO).expect("decoder"));
    configure(&mut decoder);
    decoder.open(None).expect("open decoder");
    decoder.send_packet(Some(&packet)).expect("send packet");
    let picture = alpha2_ffmpeg_bridge::DecodedFrame::receive(&mut decoder).expect("frame");
    let converted = crate::convert::convert_video_frame(
        &picture,
        None,
        ffi::AV_CODEC_ID_RAWVIDEO,
        (MediaTime::ZERO, None),
        alpha2_media::ColorMetadata::EXPORT,
        &mut crate::convert::FrameScaler::default(),
    );
    assert!(
        matches!(converted, Err(DecodeError::Unsupported(_))),
        "{converted:?}"
    );
}

#[test]
fn display_matrix_angles_become_clockwise_rotations() {
    for (counter_clockwise, expected) in [
        (0.0, Some(Rotation::Deg0)),
        (90.0, Some(Rotation::Deg270)),
        (-90.0, Some(Rotation::Deg90)),
        (180.0, Some(Rotation::Deg180)),
        (-180.0, Some(Rotation::Deg180)),
        (89.9, Some(Rotation::Deg270)),
        (45.0, None),
    ] {
        assert_eq!(
            rotation_from_display(counter_clockwise),
            expected,
            "{counter_clockwise} deg"
        );
    }
}

#[test]
fn a_still_is_shown_as_its_exif_orientation_says() {
    for value in 1..=8_u16 {
        let name = format!("exif-orientation-{value}.jpg");
        let expected = Orientation::from_exif(value).expect("Exif orientation");
        let probed = probe(corpus(&name)).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let stream = probed.selected_video_stream().expect("video");
        assert_eq!(stream.orientation, expected, "{name}");
        let stored = if expected.rotation.swaps_axes() {
            (48, 64)
        } else {
            (64, 48)
        };
        assert_eq!(stream.dimensions, Some(stored), "{name}");
        let mut decoder = NativeDecoder::open(corpus(&name)).expect("open still");
        let frame = loop {
            match decoder
                .decode_next(&CancelToken::default())
                .expect("decode still")
            {
                DecodeEvent::Video(frame) => break frame,
                DecodeEvent::EndOfStream => panic!("{name}: no frame"),
                DecodeEvent::Retry | DecodeEvent::Audio(_) => {}
            }
        };
        assert_eq!(frame.orientation, expected, "{name}");
    }
}

#[test]
fn a_pixel_aspect_ratio_is_the_one_ffmpeg_guesses() {
    let cancel = CancelToken::default();
    let mut wrong = Vec::new();
    for (name, probed, early, late) in pixel_aspect_fixtures() {
        let probe = probe(corpus(name)).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let stream = probe.selected_video_stream().expect("video");
        if stream.sample_aspect_ratio != probed {
            wrong.push(format!(
                "{name}: probed {:?}, expected {probed:?}",
                stream.sample_aspect_ratio
            ));
        }
        let mut decoder = NativeExportDecoder::open_with_threads(corpus(name), 1).expect(name);
        let mut index = 0;
        let mut wrong_run = None;
        while let Some(frame) = decoder.decode_video_next(&cancel).expect(name) {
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
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_frame_the_renderer_cannot_sample_keeps_its_components_color_and_alpha() {
    let mut decoder = NativeDecoder::open(corpus("prores-pq-alpha.mov")).expect("alpha");
    let frame = first_frame(&mut decoder, "prores-pq-alpha.mov");
    assert_eq!(
        frame.pixel_format,
        PixelFormat::Yuv(YuvFormat::planar(0, 0, 12).with_alpha()),
        "luma, chroma, and alpha as 12-bit 4:4:4 planes, the decoder's own depth"
    );
    assert_eq!(frame.planes.len(), 4);
    assert_eq!(frame.color, Some(PQ_BT2020));
    // Without alpha the renderer samples it directly, with the same codes.
    let mut opaque = NativeDecoder::open(corpus("prores-pq-opaque.mov")).expect("opaque");
    let reference = first_frame(&mut opaque, "prores-pq-opaque.mov");
    assert_eq!(
        reference.pixel_format,
        PixelFormat::Yuv(YuvFormat::planar(0, 0, 12))
    );
    for (index, (plane, twin)) in frame.planes.iter().zip(&reference.planes).enumerate() {
        for row in [0, 20, 40] {
            for (x, (code, twin)) in row16(plane, row)
                .into_iter()
                .zip(row16(twin, row))
                .enumerate()
            {
                assert!(
                    code.abs_diff(twin) <= 1,
                    "plane {index} ({x}, {row}): {code} against {twin}"
                );
            }
        }
    }
    let alpha = &frame.planes[3];
    assert!(
        row16(alpha, 0).iter().all(|&code| code == 4_095),
        "opaque above the blocks"
    );
    let half = row16(alpha, 40);
    assert!(
        half[..32].iter().all(|&code| code.abs_diff(2_048) < 8)
            && half[32..].iter().all(|&code| code == 4_095),
        "half alpha over the first two blocks: {half:?}"
    );
}

#[test]
fn an_rgb_frame_the_renderer_converts_keeps_red_green_and_blue() {
    let name = "parity-rgb.mov";
    let mut plain = NativeDecoder::open(corpus(name)).expect(name);
    let rgba = first_frame(&mut plain, name);
    assert_eq!(
        rgba.pixel_format,
        PixelFormat::Rgba8,
        "BT.709 SDR stays RGBA"
    );
    let mut declared = NativeDecoder::open(corpus(name)).expect(name);
    let wide = ColorMetadata {
        primaries: alpha2_media::ColorPrimaries::Bt2020,
        ..ColorMetadata::EXPORT
    };
    declared.declare_color(Some(wide));
    let frame = first_frame(&mut declared, name);
    assert_eq!(
        frame.pixel_format,
        PixelFormat::Yuv(YuvFormat::planar(0, 0, 8))
    );
    assert_eq!(
        frame.color,
        Some(ColorMetadata {
            matrix: ColorMatrix::Rgb,
            range: ColorRange::Full,
            ..wide
        })
    );
    let pixels = &rgba.planes[0];
    for (channel, plane) in frame.planes.iter().enumerate() {
        let samples = pixels
            .bytes
            .chunks(4)
            .map(|pixel| pixel[channel])
            .collect::<Vec<_>>();
        assert_eq!(plane.bytes, samples, "channel {channel}");
    }
}

/// Non-BT.709 RGB reaches an encode sink as identity-matrix planes. Read as luma/chroma,
/// red would come out green; the sink converts them like RGBA into the output's matrix
/// and range, gamut unchanged.
#[test]
#[allow(clippy::cast_precision_loss)]
fn an_encode_sink_converts_red_green_and_blue_planes_into_its_matrix() {
    let name = "parity-rgb.mov";
    let encoded = |declared: Option<ColorMetadata>, label: &str| {
        let mut decoder = NativeDecoder::open(corpus(name)).expect(name);
        decoder.declare_color(declared);
        let frame = first_frame(&mut decoder, name);
        let path = output_path(label);
        let _ = fs::remove_file(&path);
        let mut sink = NativeVideoEncodeSink::create(
            &path,
            VideoEncodeConfig {
                width: 96,
                height: 64,
                frame_rate: FrameRate::new(12, 1).expect("rate"),
                keyframe_interval: None,
                color: ColorMetadata {
                    primaries: frame.color.unwrap_or_default().primaries,
                    ..ColorMetadata::EXPORT
                },
                rate_control: VideoRateControl::bitrate(4_000_000, BitrateMode::Variable).unwrap(),
                codec: NativeVideoCodec::Mpeg4Part2,
                display: crate::VideoDisplay::default(),
                container: alpha2_media::Container::Mp4,
                pixels: alpha2_media::PixelLayout::YUV420P,
            },
        )
        .expect("encoder");
        let cancel = CancelToken::default();
        let format = frame.pixel_format;
        sink.write(EncodeEvent::Video(frame), &cancel)
            .expect("frame");
        sink.finish(&cancel).expect("trailer");
        let mut output = NativeDecoder::open(&path).expect("output");
        let written = first_frame(&mut output, label);
        drop(output);
        fs::remove_file(path).expect("remove output");
        (format, written)
    };
    let (rgba, reference) = encoded(None, "rgb-bt709");
    assert_eq!(rgba, PixelFormat::Rgba8, "BT.709 SDR arrives as RGBA");
    let (planar, wide) = encoded(
        Some(ColorMetadata {
            primaries: alpha2_media::ColorPrimaries::Bt2020,
            ..ColorMetadata::EXPORT
        }),
        "rgb-bt2020",
    );
    assert_eq!(planar, PixelFormat::Yuv(YuvFormat::planar(0, 0, 8)));
    assert_eq!(
        wide.color
            .map(|color| (color.primaries, color.matrix, color.range)),
        Some((
            alpha2_media::ColorPrimaries::Bt2020,
            ColorMatrix::Bt709,
            ColorRange::Limited
        ))
    );
    for (index, (plane, twin)) in wide.planes.iter().zip(&reference.planes).enumerate() {
        let (sum, count) = plane
            .bytes
            .iter()
            .zip(twin.bytes.iter())
            .fold((0_u64, 0_u64), |(sum, count), (code, twin)| {
                (sum + u64::from(code.abs_diff(*twin)), count + 1)
            });
        // Two swscale paths and two encodes; Y'CbCr misread as RGB differs by tens.
        assert!(
            sum <= count * 2,
            "plane {index}: mean code difference {:.1}",
            sum as f64 / count as f64
        );
    }
}

#[test]
fn a_frame_without_a_declared_color_carries_none() {
    let name = "missing-color-metadata.mp4";
    let mut untagged = NativeDecoder::open(corpus(name)).expect(name);
    assert_eq!(first_frame(&mut untagged, name).color, None, "{name}");
    let mut declared = NativeDecoder::open(corpus(name)).expect(name);
    declared.declare_color(Some(ColorMetadata::EXPORT));
    assert_eq!(
        first_frame(&mut declared, name).color,
        Some(ColorMetadata::EXPORT),
        "declared"
    );
    let name = "cfr-bt709-limited.mp4";
    let mut tagged = NativeDecoder::open(corpus(name)).expect(name);
    assert_eq!(
        first_frame(&mut tagged, name).color,
        Some(ColorMetadata::EXPORT),
        "{name}"
    );
}

#[test]
fn a_declared_color_wins_over_every_tag() {
    let name = "hdr-pq-untagged.mp4";
    let mut untagged = NativeDecoder::open(corpus(name)).expect(name);
    let tagged = first_frame(&mut untagged, name).color.expect("a range tag");
    assert_eq!(
        tagged.transfer,
        alpha2_media::TransferFunction::Bt709,
        "the stream says SDR"
    );
    let mut declared = NativeDecoder::open(corpus(name)).expect(name);
    declared.declare_color(Some(PQ_BT2020));
    let frame = first_frame(&mut declared, name);
    assert_eq!(frame.color, Some(PQ_BT2020));
    assert!(
        matches!(frame.pixel_format, PixelFormat::Yuv(_)),
        "planes as the renderer samples them"
    );

    let cancel = CancelToken::default();
    let mut export = NativeExportDecoder::open(corpus(name))
        .expect(name)
        .with_declared_color(Some(PQ_BT2020))
        .expect("a software session takes any declaration");
    let frame = export
        .decode_video_next(&cancel)
        .expect(name)
        .expect("frame");
    assert_eq!(frame.metadata().color, Some(PQ_BT2020));
    // A declaration of none leaves the tags in charge.
    let mut undeclared = NativeExportDecoder::open(corpus("hdr-pq.mp4"))
        .expect("hdr-pq.mp4")
        .with_declared_color(None)
        .expect("software");
    let frame = undeclared
        .decode_video_next(&cancel)
        .expect("hdr-pq.mp4")
        .expect("frame");
    assert_eq!(frame.metadata().color, Some(PQ_BT2020));
}

#[test]
fn each_frame_carries_the_chroma_siting_its_stream_signals() {
    let cancel = CancelToken::default();
    for (name, siting) in [
        ("hdr-pq.mp4", ChromaLocation::Left),
        // H.264 without VUI infers location type 0 (E.2.1), which `FFmpeg` leaves unspecified.
        ("h264-bt709-no-vui.mp4", ChromaLocation::Left),
        ("hdr-pq-topleft.mp4", ChromaLocation::TopLeft),
        ("hevc-topleft.mp4", ChromaLocation::TopLeft),
        ("av1-colocated.mp4", ChromaLocation::TopLeft),
        ("av1.mp4", ChromaLocation::Unspecified),
    ] {
        let mut decoder = NativeExportDecoder::open(corpus(name)).expect(name);
        let frame = decoder
            .decode_video_next(&cancel)
            .expect(name)
            .expect("frame");
        assert_eq!(frame.metadata().chroma_location, siting, "{name}");
    }
}

#[test]
fn only_an_h264_location_ffmpeg_leaves_unspecified_is_inferred_left() {
    use crate::convert::decoded_chroma_location;
    let h264 = ffi::AV_CODEC_ID_H264;
    assert_eq!(
        decoded_chroma_location(h264, ffi::AVCHROMA_LOC_UNSPECIFIED),
        ChromaLocation::Left
    );
    assert_eq!(
        decoded_chroma_location(h264, ffi::AVCHROMA_LOC_CENTER),
        ChromaLocation::Center
    );
    for signalled in [
        ffi::AVCHROMA_LOC_TOP,
        ffi::AVCHROMA_LOC_BOTTOMLEFT,
        ffi::AVCHROMA_LOC_BOTTOM,
    ] {
        assert_eq!(
            decoded_chroma_location(h264, signalled),
            ChromaLocation::Unspecified
        );
    }
    for other in [
        ffi::AV_CODEC_ID_HEVC,
        ffi::AV_CODEC_ID_VP9,
        ffi::AV_CODEC_ID_AV1,
    ] {
        assert_eq!(
            decoded_chroma_location(other, ffi::AVCHROMA_LOC_UNSPECIFIED),
            ChromaLocation::Unspecified
        );
    }
}

#[test]
fn a_stream_converts_every_frame_with_the_scaler_its_first_made() {
    let name = "parity-rgb.mov";
    let wide = ColorMetadata {
        primaries: alpha2_media::ColorPrimaries::Bt2020,
        ..ColorMetadata::EXPORT
    };
    for declared in [None, Some(wide)] {
        let mut decoder = NativeDecoder::open(corpus(name)).expect(name);
        decoder.declare_color(declared);
        for _ in 0..3 {
            first_frame(&mut decoder, name);
        }
        assert_eq!(decoder.video_scaler.made(), 1, "{declared:?}");
    }
}

/// A mirroring matrix is rotation then horizontal flip, i.e. the mirror before the opposite turn:
/// Exif `Orientation` 5 reads back as -90 degrees counter-clockwise.
#[test]
fn a_mirroring_display_matrix_mirrors_before_the_opposite_turn() {
    for (counter_clockwise, flipped, expected) in [
        (0.0, false, Orientation::rotated(Rotation::Deg0)),
        (90.0, false, Orientation::rotated(Rotation::Deg270)),
        (0.0, true, Orientation::from_exif(2).expect("2")),
        (180.0, true, Orientation::from_exif(4).expect("4")),
        (-90.0, true, Orientation::from_exif(5).expect("5")),
        (90.0, true, Orientation::from_exif(7).expect("7")),
    ] {
        assert_eq!(
            orientation_from_display(DisplayRotation {
                counter_clockwise_degrees: counter_clockwise,
                flipped,
            }),
            Some(expected),
            "{counter_clockwise} deg flipped {flipped}"
        );
    }
    assert_eq!(
        orientation_from_display(DisplayRotation {
            counter_clockwise_degrees: 45.0,
            flipped: true,
        }),
        None
    );
}

#[test]
fn a_cpu_frames_metadata_says_its_own_layout_and_depth() {
    let rgba = rgba_frame(MediaTime::ZERO, [10, 20, 30, 128]);
    let metadata = crate::NativeVideoFrame::Cpu(rgba.clone()).metadata();
    assert_eq!(
        (metadata.plane_layout, metadata.bit_depth),
        (crate::NativePlaneLayout::CpuRgba8, 8)
    );
    let linear = DecodedVideoFrame {
        pixel_format: PixelFormat::LinearRgbaF16,
        ..rgba
    };
    let metadata = crate::NativeVideoFrame::Cpu(linear).metadata();
    assert_eq!(
        (metadata.plane_layout, metadata.bit_depth),
        (crate::NativePlaneLayout::CpuLinearRgbaF16, 16)
    );
}

/// Bytes of plane `index` past each row's samples, up to the stride.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn row_padding(frame: &DecodedVideoFrame, index: usize) -> Vec<u8> {
    let PixelFormat::Yuv(format) = frame.pixel_format else {
        panic!("a YCbCr frame, not {:?}", frame.pixel_format);
    };
    let plane = &frame.planes[index];
    let sample = if format.bit_depth > 8 { 2 } else { 1 };
    let pair = if format.interleaved_chroma && index == 1 {
        2
    } else {
        1
    };
    let row = usize::try_from(plane.width * sample * pair).expect("row");
    let stride = usize::try_from(plane.stride).expect("stride");
    assert_eq!(plane.bytes.len(), stride * plane.height as usize);
    plane
        .bytes
        .chunks(stride)
        .flat_map(|bytes| bytes[row..].iter().copied())
        .collect()
}

/// The child half of `decoded_planes_hold_no_byte_the_decoder_never_wrote`, run with the allocator
/// filling new memory with a pattern (`MALLOC_PERTURB_`, `MallocPreScribble`).
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
#[ignore = "run by decoded_planes_hold_no_byte_the_decoder_never_wrote in a child process with a scribbling allocator"]
fn decode_planes_under_malloc_perturb() {
    let name = std::env::var("ALPHA2_PADDING_INPUT").expect("run by its parent");
    let mut decoder = NativeDecoder::open(corpus(&name)).expect("a software session opens");
    let (mut frames, mut padding) = (0, 0);
    loop {
        match decoder.decode_next(&CancelToken::default()) {
            Ok(DecodeEvent::Video(frame)) => {
                frames += 1;
                for index in 0..frame.planes.len() {
                    if frames == 1 {
                        let plane = &frame.planes[index];
                        println!(
                            "{name} plane {index}: {} wide, stride {}",
                            plane.width, plane.stride
                        );
                    }
                    let bytes = row_padding(&frame, index);
                    padding += bytes.len();
                    let unwritten = bytes.iter().filter(|byte| **byte != 0).count();
                    assert_eq!(
                        unwritten,
                        0,
                        "{name} frame {frames} plane {index}: {unwritten} of {} padding bytes are not zero",
                        bytes.len()
                    );
                }
            }
            Ok(DecodeEvent::EndOfStream) => break,
            Ok(_) => {}
            Err(error) => panic!("{name}: {error}"),
        }
    }
    assert!(frames > 0, "{name} decoded no frame");
    println!("{name}: {frames} frames, {padding} padding bytes, all zero");
}

/// Bytes a decoder never wrote are zero for every decoder; libdav1d's pool is not zeroed and
/// it writes only the picture.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn decoded_planes_hold_no_byte_the_decoder_never_wrote() {
    // libdav1d's pictures are copied; `FFmpeg`'s H.264 decoder's are shared, with 336 px rows
    // padded on x86_64 and aarch64 alike.
    for name in ["av1.mp4", "av1-10bit-padded.mp4", "h264-row-padded.mp4"] {
        let spawning = child_process_lock();
        let mut command = std::process::Command::new(std::env::current_exe().expect("test binary"));
        command
            .args([
                "--exact",
                "tests::frame_metadata::decode_planes_under_malloc_perturb",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("ALPHA2_PADDING_INPUT", name);
        // glibc fills allocations with the complement of this byte (0xa5); macOS
        // uses 0xaa new, 0x55 freed.
        if cfg!(target_os = "linux") {
            command.env("MALLOC_PERTURB_", "90");
        } else {
            command
                .env("MallocPreScribble", "1")
                .env("MallocScribble", "1");
        }
        let child = command.output().expect("child");
        drop(spawning);
        let stdout = String::from_utf8_lossy(&child.stdout);
        let stderr = String::from_utf8_lossy(&child.stderr);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "{name}: {}\n{stdout}\n{stderr}",
            child.status
        );
        // `FFmpeg`'s H.264 decoder shares padded buffers, so the padding
        // reaches the check as zeros.
        if name == "h264-row-padded.mp4" {
            assert!(
                !stdout.contains(" 0 padding bytes"),
                "{name} reached the check without padding:\n{stdout}"
            );
        }
    }
}

/// A hardware frame's visible rectangle must lie inside its surface. After an in-band SPS adds an
/// 8-column left crop and a new size, a visible-sized surface is 8 columns short, so the session
/// must fall back with `unsupportedCrop`. Pure arithmetic: runs everywhere.
#[test]
fn a_hardware_picture_that_reaches_past_its_surface_has_no_visible_rect() {
    use crate::video_frame::visible_rect_within_surface as within;
    let rect = |x, y, width, height| alpha2_media::Rect {
        x,
        y,
        width,
        height,
    };
    // `FFmpeg` has already taken the right and bottom crop off a hardware frame's size.
    assert_eq!(
        within(128, 96, [8, 0, 0, 0], 120, 96),
        None,
        "the crop-left picture in the 120x96 surface FFmpeg reinitializes to"
    );
    assert_eq!(within(120, 104, [0, 8, 0, 0], 120, 96), None, "a top crop");
    assert_eq!(
        within(128, 96, [8, 0, 0, 0], 128, 96),
        Some(rect(8, 0, 120, 96)),
        "a surface the coded size, as Vulkan's"
    );
    assert_eq!(
        within(1920, 1080, [0; 4], 1920, 1080),
        Some(rect(0, 0, 1920, 1080)),
        "1080p, its 1088 coded rows already cut to 1080"
    );
    assert_eq!(
        within(256, 144, [0, 0, 6, 4], 256, 144),
        Some(rect(0, 0, 250, 140)),
        "a crop still on the frame on the right and bottom"
    );
    assert_eq!(
        within(8, 8, [16, 0, 0, 0], 64, 64),
        None,
        "a crop past the frame"
    );
    assert_eq!(
        within(8, 8, [usize::MAX, 0, 0, 0], 64, 64),
        None,
        "a crop past any size"
    );
}

/// The same on a real D3D12VA session: `h264-bt709-res-change.ts` switches in-band to a 128x96 SPS
/// with an 8-column left crop. With coded-size surfaces (`alpha2_d3d12_get_format`) every picture
/// fits and the whole stream decodes in hardware. Visible-sized surfaces can also hang some drivers
/// on the next D3D12 video call.
#[cfg(all(target_os = "windows", feature = "hwdecode"))]
#[test]
fn a_d3d12va_stream_whose_sps_brings_a_left_crop_in_band_decodes_it_in_hardware() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let name = "h264-bt709-res-change.ts";
    let cancel = CancelToken::default();
    let mut decoder = open_hardware_decoder(corpus(name), &context)
        .unwrap_or_else(|error| panic!("{name}: its first SPS opens in hardware: {error:?}"));
    let mut shown = Vec::new();
    while let Some(frame) = decoder
        .decode_video_next(&cancel)
        .unwrap_or_else(|error| panic!("{name} frame {}: {error:?}", shown.len()))
    {
        assert!(frame.is_hardware(), "{name} frame {}", shown.len());
        shown.push(frame.metadata().visible_rect);
    }
    let rect = |x, width, height| alpha2_media::Rect {
        x,
        y: 0,
        width,
        height,
    };
    assert!(shown.len() > 15, "{name}: {} frames", shown.len());
    assert!(
        shown[..15].iter().all(|shown| *shown == rect(0, 256, 144)),
        "{shown:?}"
    );
    assert!(
        shown[15..].iter().all(|shown| *shown == rect(8, 120, 96)),
        "{shown:?}"
    );
    assert_eq!(decoder.hardware_failure(), None, "{name}");
}

/// The renderer gets the 10-bit codes as stored, under the identity matrix; it applies the scale.
#[test]
fn ten_bit_rgb_reaches_the_renderer_as_ten_bit_identity_planes() {
    let name = "rgb10-bt2020.mkv";
    let mut decoder = NativeDecoder::open(corpus(name)).expect(name);
    let frame = first_frame(&mut decoder, name);
    assert_eq!(
        frame.pixel_format,
        PixelFormat::Yuv(YuvFormat::planar(0, 0, 10)),
        "{name}"
    );
    assert_eq!(
        frame.color.map(|color| color.matrix),
        Some(ColorMatrix::Rgb)
    );
    let maxima = frame
        .planes
        .iter()
        .map(|plane| (0..plane.height).flat_map(|row| row16(plane, row)).max())
        .collect::<Vec<_>>();
    // The fixture's red is 1018 of 1023.
    assert!(
        maxima[0] > Some(1000) && maxima[1..] == [Some(0), Some(0)],
        "{name}: red, green, blue maxima {maxima:?}"
    );
}
