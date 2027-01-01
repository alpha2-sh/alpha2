//! Outputs with alpha or 10 bits, encoded from packed frames and decoded back through `FFmpeg`.

use std::ffi::CString;

use alpha2_media::{BitDepth, Chroma, Container, PixelLayout, PlaneLayout};

use super::*;

pub(super) fn layout(chroma: Chroma, bit_depth: BitDepth, alpha: bool) -> PixelLayout {
    PixelLayout {
        chroma,
        bit_depth,
        alpha,
        planes: PlaneLayout::Planar,
    }
}

pub(super) fn config(
    codec: NativeVideoCodec,
    container: Container,
    pixels: PixelLayout,
    width: u32,
    height: u32,
) -> VideoEncodeConfig {
    VideoEncodeConfig {
        width,
        height,
        frame_rate: FrameRate::new(30, 1).expect("rate"),
        color: ColorMetadata::EXPORT,
        rate_control: VideoRateControl {
            bitrate: 20_000_000,
            mode: BitrateMode::Variable,
            quantizer: None,
        },
        codec,
        display: crate::VideoDisplay::default(),
        container,
        pixels,
        key_frames: None,
    }
}

/// Writes code `value(plane, x, y)` into every sample of `frame` (a byte at 8 bits, a word
/// at 10, shifted for `P010`).
pub(super) fn fill(
    frame: &mut alpha2_ffmpeg_bridge::Yuv420pFrameBuffer,
    pixels: PixelLayout,
    width: u32,
    height: u32,
    value: impl Fn(usize, usize, usize) -> u16,
) {
    let shapes = pixels.planes(width, height);
    let mut planes = frame.begin_write_planes().expect("planes");
    for (plane, ((bytes, stride), (plane_width, rows, size))) in
        planes.iter_mut().zip(shapes).enumerate()
    {
        for y in 0..rows as usize {
            for x in 0..plane_width as usize {
                let code = value(plane, x, y);
                let at = y * *stride + x * size as usize;
                if size == 1 {
                    bytes[at] = u8::try_from(code).expect("an 8-bit code");
                } else {
                    let code = if pixels.planes == PlaneLayout::P010 {
                        code << 6
                    } else {
                        code
                    };
                    bytes[at..at + 2].copy_from_slice(&code.to_le_bytes());
                }
            }
        }
    }
}

/// Encodes `frames` frames of `value` into `path` and returns the encoder's selection.
fn encode(
    path: &Path,
    config: &VideoEncodeConfig,
    frames: u32,
    value: impl Fn(usize, usize, usize) -> u16 + Copy,
) -> crate::NativeVideoEncoderSelection {
    let _ = fs::remove_file(path);
    let mut sink = NativeVideoEncodeSink::create_with_encoder_threads(path, config, None, &|_| 2)
        .expect("a sink");
    let selection = sink.selection().clone();
    let mut frame =
        crate::packed_frame(config.width, config.height, selection.pixels).expect("frame");
    for index in 0..frames {
        fill(
            &mut frame,
            selection.pixels,
            config.width,
            config.height,
            value,
        );
        sink.write_prepared_video(&mut frame, MediaTime::from_ticks(i64::from(index) * 4_000))
            .expect("encoded frame");
    }
    sink.finish(&CancelToken::default()).expect("trailer");
    selection
}

/// The first frame of `path`'s video, decoded by `decoder` or the codec's default,
/// and the stream's profile.
fn first_frame(path: &Path, decoder: Option<&std::ffi::CStr>) -> (AVFrame, i32) {
    let name = CString::new(path.to_str().expect("UTF-8")).expect("no NUL");
    let mut input = rsmpeg::avformat::AVFormatContextInput::open(&name).expect("input");
    let (index, parameters) = input
        .streams()
        .iter()
        .find(|stream| stream.codecpar().codec_type == ffi::AVMEDIA_TYPE_VIDEO)
        .map(|stream| (stream.index, stream.codecpar().clone()))
        .expect("a video stream");
    let codec = decoder.map_or_else(
        || AVCodec::find_decoder(parameters.codec_id),
        AVCodec::find_decoder_by_name,
    );
    let codec = codec.expect("a decoder");
    let mut context = AVCodecContext::new(&codec);
    context.apply_codecpar(&parameters).expect("parameters");
    context.open(None).expect("decoder opens");
    while let Some(packet) = input.read_packet().expect("packet") {
        if packet.stream_index != index {
            continue;
        }
        context.send_packet(Some(&packet)).expect("send");
        if let Ok(frame) = context.receive_frame() {
            return (frame, parameters.profile);
        }
    }
    context.send_packet(None).expect("flush");
    (
        context.receive_frame().expect("a frame"),
        parameters.profile,
    )
}

/// Sample `(x, y)` of `plane` of a decoded `frame` with `bytes`-wide samples.
#[allow(unsafe_code)]
fn sample(frame: &AVFrame, plane: usize, x: usize, y: usize, bytes: usize) -> u16 {
    let stride = usize::try_from(frame.linesize[plane]).expect("positive stride");
    // SAFETY: `(x, y)` lies inside the plane of the decoded frame, which holds `height` rows of
    // `linesize` bytes.
    unsafe {
        let row = frame.data[plane].add(y * stride + x * bytes);
        if bytes == 1 {
            u16::from(*row)
        } else {
            u16::from_le_bytes([*row, *row.add(1)])
        }
    }
}

/// An opaque square in the middle of a transparent frame, mid-grey.
fn half_transparent(
    alpha_max: u16,
    depth_scale: u16,
) -> impl Fn(usize, usize, usize) -> u16 + Copy {
    move |plane, x, _| match plane {
        0 => 126 * depth_scale,
        1 | 2 => 128 * depth_scale,
        _ => {
            if x >= 32 {
                alpha_max
            } else {
                0
            }
        }
    }
}

#[test]
fn vp9_alpha_webm_round_trips_its_alpha() {
    crate::require_pinned_ffmpeg_for_tests();
    let pixels = layout(Chroma::Yuv420, BitDepth::Eight, true);
    let path = output_path("vp9-alpha").with_extension("webm");
    let selection = encode(
        &path,
        &config(NativeVideoCodec::Vp9, Container::Webm, pixels, 64, 32),
        3,
        half_transparent(255, 1),
    );
    assert_eq!(selection.encoder_name, "libvpx-vp9");
    assert_eq!(selection.pixels, pixels);
    let mut decoder = NativeDecoder::open_with_threads(&path, 1).expect("decoder");
    let DecodeEvent::Video(frame) = decoder
        .decode_next(&CancelToken::default())
        .expect("decodes")
    else {
        panic!("a frame");
    };
    assert_eq!(
        frame.pixel_format,
        PixelFormat::Yuv(alpha2_media::YuvFormat::I420.with_alpha())
    );
    let alpha = &frame.planes[3];
    for (x, expected) in [(4, 0), (60, 255)] {
        let sample = alpha.bytes[16 * alpha.stride as usize + x];
        assert!(sample.abs_diff(expected) <= 1, "alpha at {x}: {sample}");
    }
}

#[test]
fn prores_4444_keeps_alpha_and_422_hq_has_none() {
    crate::require_pinned_ffmpeg_for_tests();
    let alpha = layout(Chroma::Yuv444, BitDepth::Ten, true);
    let path = output_path("prores-4444").with_extension("mov");
    let selection = encode(
        &path,
        &config(NativeVideoCodec::ProRes, Container::Mov, alpha, 64, 32),
        2,
        half_transparent(1023, 4),
    );
    assert_eq!(selection.encoder_name, "prores_ks");
    let (frame, profile) = first_frame(&path, None);
    assert_eq!(u32::try_from(profile), Ok(ffi::AV_PROFILE_PRORES_4444));
    // The decoder writes 4444 at 12 bits: four times the 10-bit codes.
    assert_eq!(frame.format, ffi::AV_PIX_FMT_YUVA444P12LE);
    assert_eq!(sample(&frame, 3, 4, 16, 2), 0);
    assert!(sample(&frame, 3, 60, 16, 2).abs_diff(4095) <= 4);
    assert!(sample(&frame, 0, 60, 16, 2).abs_diff(126 * 16) <= 16);

    let hq = layout(Chroma::Yuv422, BitDepth::Ten, false);
    let path = output_path("prores-hq").with_extension("mov");
    encode(
        &path,
        &config(NativeVideoCodec::ProRes, Container::Mov, hq, 64, 32),
        2,
        half_transparent(0, 4),
    );
    let (frame, profile) = first_frame(&path, None);
    assert_eq!(u32::try_from(profile), Ok(ffi::AV_PROFILE_PRORES_HQ));
    assert_eq!(frame.format, ffi::AV_PIX_FMT_YUV422P10LE);
}

#[test]
fn ten_bit_outputs_keep_more_luma_codes_than_eight_bits_have() {
    crate::require_pinned_ffmpeg_for_tests();
    let pixels = layout(Chroma::Yuv420, BitDepth::Ten, false);
    // A luma ramp over every 10-bit limited-range code (8 bits have at most 220). 128 rows is the
    // fewest `av1_nvenc` takes.
    let ramp = |plane: usize, x: usize, _: usize| {
        if plane == 0 {
            u16::try_from(64 + x * 876 / 1023).expect("a code")
        } else {
            512
        }
    };
    // Each codec this runtime lists a 10-bit encoder for (HEVC only with NVENC, AV1 unless
    // `libsvtav1` is hidden); a listed encoder must open.
    let capabilities = crate::codec_capabilities();
    let mut ran = Vec::new();
    for (codec, container, label) in [
        (NativeVideoCodec::Vp9, Container::Webm, "vp9-ten"),
        (NativeVideoCodec::Av1, Container::Mkv, "av1-ten"),
        (NativeVideoCodec::Hevc, Container::Mp4, "hevc-ten"),
    ] {
        if !crate::encodes_pixels(&capabilities, codec, pixels) {
            // Only NVENC encodes 10-bit HEVC here; VP9 and AV1 have software encoders.
            let capability = if codec == NativeVideoCodec::Hevc {
                alpha2_test_support::Capability::Nvenc
            } else {
                alpha2_test_support::Capability::WebmEncode
            };
            alpha2_test_support::skip!(
                capability,
                "{label}: this runtime lists no encoder of 10-bit pictures"
            );
            continue;
        }
        let path = output_path(label).with_extension(container.extensions()[0]);
        let _ = fs::remove_file(&path);
        let mut sink = NativeVideoEncodeSink::create_with_encoder_threads(
            &path,
            &config(codec, container, pixels, 1024, 128),
            None,
            &|_| 2,
        )
        .unwrap_or_else(|error| panic!("{label}: {error}"));
        let selection = sink.selection().clone();
        let mut frame = crate::packed_frame(1024, 128, selection.pixels).expect("frame");
        for index in 0..3 {
            fill(&mut frame, selection.pixels, 1024, 128, ramp);
            sink.write_prepared_video(&mut frame, MediaTime::from_ticks(index * 4_000))
                .expect("encoded frame");
        }
        sink.finish(&CancelToken::default()).expect("trailer");
        let (frame, _) = first_frame(&path, None);
        assert_eq!(frame.format, ffi::AV_PIX_FMT_YUV420P10LE, "{label}");
        let codes: std::collections::BTreeSet<u16> =
            (0..1024).map(|x| sample(&frame, 0, x, 32, 2)).collect();
        assert!(
            codes.len() > 600,
            "{label} keeps {} luma codes",
            codes.len()
        );
        ran.push((
            label,
            selection.encoder_name,
            selection.pixels.ffmpeg_name(),
        ));
    }
    // `libvpx-vp9` is in every pinned runtime.
    assert!(ran.iter().any(|(label, ..)| *label == "vp9-ten"), "{ran:?}");
}

const STEP: usize = 16;

fn ten_bit_steps() -> DecodedVideoFrame {
    let words = |width: usize, height: usize, code: &dyn Fn(usize) -> u16| {
        let row = (0..width).flat_map(|x| code(x).to_le_bytes());
        let row = row.collect::<Vec<_>>();
        Plane {
            width: u32::try_from(width).expect("width"),
            ..plane(row.repeat(height), row.len(), height)
        }
    };
    DecodedVideoFrame {
        pixel_format: PixelFormat::Yuv(YuvFormat::planar(1, 1, 10)),
        chroma_location: ChromaLocation::Left,
        color: Some(ColorMetadata::EXPORT),
        planes: vec![
            words(BAR_WIDTH, BAR_HEIGHT, &|x| {
                501 + u16::try_from(x / STEP).expect("a code")
            }),
            words(BAR_WIDTH / 2, BAR_HEIGHT / 2, &|_| 512),
            words(BAR_WIDTH / 2, BAR_HEIGHT / 2, &|_| 512),
        ],
        ..rgba_frame_sized(MediaTime::ZERO, [0; 4], 320, 180)
    }
}

fn assert_ten_bit_steps(path: &Path, pixel_format: ffi::AVPixelFormat) {
    let (frame, _) = first_frame(path, None);
    assert_eq!(frame.format, pixel_format, "{}", path.display());
    for step in 0..BAR_WIDTH / STEP {
        let middle = step * STEP + STEP / 4..(step + 1) * STEP - STEP / 4;
        let codes = (0..BAR_HEIGHT)
            .flat_map(|y| middle.clone().map(move |x| (x, y)))
            .map(|(x, y)| f64::from(sample(&frame, 0, x, y, 2)))
            .collect::<Vec<_>>();
        let count = f64::from(u32::try_from(codes.len()).expect("small"));
        let mean = codes.iter().sum::<f64>() / count;
        let expected = 501.0 + f64::from(u32::try_from(step).expect("small"));
        assert!(
            (mean - expected).abs() < 0.5,
            "{}: {mean} for {expected}",
            path.display()
        );
    }
    fs::remove_file(path).expect("cleanup");
}

#[test]
fn a_decoded_ten_bit_picture_keeps_its_levels_in_a_ten_bit_output() {
    let cancel = CancelToken::default();
    let prores = layout(Chroma::Yuv422, BitDepth::Ten, false);
    let frame = ten_bit_steps();

    let path = output_path("decoded-prores").with_extension("mov");
    let target = config(NativeVideoCodec::ProRes, Container::Mov, prores, 320, 180);
    let mut sink = NativeVideoEncodeSink::create(&path, &target).expect("sink");
    sink.write(EncodeEvent::Video(frame.clone()), &cancel)
        .expect("a decoded picture");
    sink.finish(&cancel).expect("trailer");
    assert_ten_bit_steps(&path, ffi::AV_PIX_FMT_YUV422P10LE);

    let path = output_path("decoded-prores-sound").with_extension("mov");
    let mut with_sound = av_config(48_000);
    with_sound.video = target;
    let mut sink = NativeAvEncodeSink::create(&path, &with_sound).expect("sink");
    sink.write(EncodeEvent::Video(frame.clone()), &cancel)
        .expect("a decoded picture");
    sink.write(EncodeEvent::Audio(tone_block(0, 1_600, 48_000)), &cancel)
        .expect("sound");
    sink.finish(&cancel).expect("trailer");
    assert_ten_bit_steps(&path, ffi::AV_PIX_FMT_YUV422P10LE);

    let path = output_path("decoded-vp9").with_extension("webm");
    let ten = layout(Chroma::Yuv420, BitDepth::Ten, false);
    let target = config(NativeVideoCodec::Vp9, Container::Webm, ten, 320, 180);
    let mut sink = NativeVideoEncodeSink::create(&path, &target).expect("sink");
    sink.write(EncodeEvent::Video(frame.clone()), &cancel)
        .expect("a decoded picture");
    sink.finish(&cancel).expect("trailer");
    assert_ten_bit_steps(&path, ffi::AV_PIX_FMT_YUV420P10LE);

    let path = output_path("decoded-alpha").with_extension("mov");
    let alpha = layout(Chroma::Yuv444, BitDepth::Ten, true);
    let target = config(NativeVideoCodec::ProRes, Container::Mov, alpha, 320, 180);
    let mut sink = NativeVideoEncodeSink::create(&path, &target).expect("sink");
    let refused = sink
        .write(EncodeEvent::Video(frame), &cancel)
        .expect_err("a decoded picture has no alpha");
    assert!(refused.to_string().contains("no alpha"), "{refused}");
}

#[test]
fn an_encoder_without_the_pixel_format_is_passed_over() {
    crate::require_pinned_ffmpeg_for_tests();
    // `mpeg4` takes only 8-bit 4:2:0, so a 10-bit request is refused for its
    // pixel format before opening.
    let pixels = layout(Chroma::Yuv420, BitDepth::Ten, false);
    let path = output_path("mpeg4-ten").with_extension("mp4");
    let error = NativeVideoEncodeSink::create_with_encoder_threads(
        &path,
        &config(
            NativeVideoCodec::Mpeg4Part2,
            Container::Mp4,
            pixels,
            256,
            128,
        ),
        None,
        &|_| 2,
    )
    .err()
    .expect("refused");
    assert!(error.to_string().contains("pixel-format"), "{error}");
}

#[test]
fn vp9_alpha_off_the_16_pixel_grid_decodes_every_column_opaque() {
    for (width, height) in [(64, 32), (38, 16), (250, 100), (854, 32), (1080, 64)] {
        let pixels = layout(Chroma::Yuv420, BitDepth::Eight, true);
        let path = output_path(&format!("vp9-alpha-{width}x{height}")).with_extension("webm");
        let selection = encode(
            &path,
            &config(
                NativeVideoCodec::Vp9,
                Container::Webm,
                pixels,
                width,
                height,
            ),
            1,
            |plane, _, _| match plane {
                0 => 126,
                1 | 2 => 128,
                _ => 255,
            },
        );
        assert_eq!(selection.encoder_name, "libvpx-vp9");
        let mut decoder = NativeExportDecoder::open_with_threads(&path, 1).expect("decoder");
        let frame = decoder
            .decode_video_next(&CancelToken::default())
            .expect("decodes")
            .expect("a frame");
        let frame = frame.as_cpu().expect("a software frame").clone();
        drop(decoder);
        fs::remove_file(&path).expect("remove");
        assert_eq!(
            frame.pixel_format,
            PixelFormat::Yuv(alpha2_media::YuvFormat::I420.with_alpha())
        );
        let (w, h) = (width as usize, height as usize);
        for (index, plane) in frame.planes.iter().enumerate() {
            let (columns, rows) = if index == 1 || index == 2 {
                (w.div_ceil(2), h.div_ceil(2))
            } else {
                (w, h)
            };
            assert_eq!(
                (plane.width as usize, plane.height as usize),
                (columns, rows)
            );
            for y in 0..rows {
                let row = &plane.bytes[y * plane.stride as usize..][..columns];
                if index == 3 {
                    assert!(
                        row.iter().all(|alpha| *alpha >= 250),
                        "{width}x{height} row {y}: {row:?}"
                    );
                } else {
                    let (first, last) = (row[0], row[columns - 1]);
                    assert!(
                        first.abs_diff(last) <= 3,
                        "{width}x{height} plane {index} row {y}: {first} and {last}"
                    );
                }
            }
        }
    }
}

#[test]
fn tiny_rgba_frames_encode_through_the_event_path() {
    for (width, height) in [(4, 4), (6, 4)] {
        let path = output_path(&format!("tiny-{width}x{height}")).with_extension("mp4");
        let _ = fs::remove_file(&path);
        let mut sink = NativeVideoEncodeSink::create(
            &path,
            &config(
                NativeVideoCodec::Mpeg4Part2,
                Container::Mp4,
                alpha2_media::PixelLayout::YUV420P,
                width,
                height,
            ),
        )
        .expect("sink");
        let cancel = CancelToken::default();
        sink.write(
            EncodeEvent::Video(rgba_frame_sized(
                MediaTime::ZERO,
                [200, 20, 20, 255],
                width,
                height,
            )),
            &cancel,
        )
        .expect("frame");
        sink.finish(&cancel).expect("finish");
        let probed = probe(&path).expect("probe");
        let stream = probed.selected_video_stream().expect("video");
        assert_eq!(stream.dimensions, Some((width, height)));
        fs::remove_file(&path).expect("remove");
    }
}

#[test]
fn a_prepared_frame_of_another_pixel_format_is_refused_by_both_sinks() {
    crate::require_pinned_ffmpeg_for_tests();
    let (width, height) = (64, 64);
    let opened = layout(Chroma::Yuv422, BitDepth::Ten, false);
    let video = config(
        NativeVideoCodec::ProRes,
        Container::Mov,
        opened,
        width,
        height,
    );
    let refusal = "encoder input pixel format does not match its configuration";

    let path = output_path("prepared-format-video").with_extension("mov");
    let _ = fs::remove_file(&path);
    let mut sink = NativeVideoEncodeSink::create_with_encoder_threads(&path, &video, None, &|_| 1)
        .expect("a sink");
    assert_eq!(sink.selection().pixels, opened);
    let mut frame = crate::packed_frame(width, height, PixelLayout::YUV420P).expect("frame");
    let error = sink
        .write_prepared_video(&mut frame, MediaTime::ZERO)
        .expect_err("a 4:2:0 8-bit frame for a 4:2:2 10-bit encoder");
    assert!(error.to_string().contains(refusal), "{error}");
    let mut frame = crate::packed_frame(width, height, opened).expect("frame");
    sink.write_prepared_video(&mut frame, MediaTime::ZERO)
        .expect("the configured format");
    sink.finish(&CancelToken::default()).expect("trailer");
    let _ = fs::remove_file(&path);

    let path = output_path("prepared-format-av").with_extension("mov");
    let _ = fs::remove_file(&path);
    let mut config = super::av_config(48_000);
    config.video = video;
    let mut sink = NativeAvEncodeSink::create(&path, &config).expect("a sink");
    let mut frame = crate::packed_frame(width, height, PixelLayout::YUV420P).expect("frame");
    let error = sink
        .write_prepared_video(&mut frame, MediaTime::ZERO)
        .expect_err("a 4:2:0 8-bit frame for a 4:2:2 10-bit encoder");
    assert!(error.to_string().contains(refusal), "{error}");
    drop(sink);
    let _ = fs::remove_file(&path);
}

#[test]
fn a_pixel_layout_name_without_an_ffmpeg_format_is_an_error() {
    assert!(crate::convert::pixel_format_named("yuv420p12le").is_err());
    for name in [
        "yuv420p",
        "yuva420p",
        "yuv420p10le",
        "yuva420p10le",
        "yuv422p",
        "yuva422p",
        "yuv422p10le",
        "yuva422p10le",
        "yuv444p",
        "yuva444p",
        "yuv444p10le",
        "yuva444p10le",
        "p010le",
    ] {
        let layout = PixelLayout::from_ffmpeg_name(name).expect("a layout");
        let format = crate::convert::pixel_format(layout).expect("a format");
        assert_eq!(
            alpha2_ffmpeg_bridge::pixel_format_name(format).as_deref(),
            Some(name)
        );
    }
}

fn first_software_codes(path: &Path) -> (PixelFormat, usize) {
    let mut decoder = NativeDecoder::open(path).expect("decoder");
    let DecodeEvent::Video(frame) = decoder
        .decode_next(&CancelToken::default())
        .expect("decodes")
    else {
        panic!("a picture");
    };
    let codes = if frame.pixel_format == PixelFormat::Rgba8 {
        frame.planes[0].bytes[..frame.planes[0].width as usize * 4]
            .iter()
            .copied()
            .map(u16::from)
            .collect::<std::collections::BTreeSet<_>>()
    } else {
        row16(&frame.planes[0], 0).into_iter().collect()
    };
    (frame.pixel_format, codes.len())
}

#[test]
fn a_bt709_4444_source_keeps_its_ten_bits() {
    let pixels = layout(Chroma::Yuv444, BitDepth::Ten, true);
    let ramp = |plane: usize, x: usize, _: usize| match plane {
        0 => u16::try_from(64 + (x * 876) / 1919).expect("a code"),
        1 | 2 => 512,
        _ if x >= 960 => 1023,
        _ => 512,
    };
    for (label, primaries, matrix) in [
        (
            "bt2020",
            alpha2_media::ColorPrimaries::Bt2020,
            ColorMatrix::Bt2020Ncl,
        ),
        (
            "bt709",
            alpha2_media::ColorPrimaries::Bt709,
            ColorMatrix::Bt709,
        ),
    ] {
        let path = output_path(&format!("ramp-4444-{label}")).with_extension("mov");
        let mut made = config(NativeVideoCodec::ProRes, Container::Mov, pixels, 1920, 1080);
        made.color = ColorMetadata {
            primaries,
            matrix,
            ..ColorMetadata::EXPORT
        };
        encode(&path, &made, 1, ramp);
        let (format, codes) = first_software_codes(&path);
        assert!(
            matches!(format, PixelFormat::Yuv(format) if format.alpha && format.bit_depth >= 10),
            "{label}: {format:?}"
        );
        assert!(codes > 800, "{label}: {codes} codes of a ramp of 877");
        fs::remove_file(&path).expect("remove output");
    }
}

#[test]
fn a_sixteen_bit_rgb_picture_keeps_its_depth() {
    let path = output_path("ramp-rgb48").with_extension("png");
    let row = (0..1024_u16)
        .flat_map(|x| [x * 64, 0, 0])
        .flat_map(u16::to_be_bytes)
        .collect::<Vec<_>>();
    let mut encoder = png::Encoder::new(fs::File::create(&path).expect("file"), 1024, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Sixteen);
    let mut writer = encoder.write_header().expect("header");
    writer.write_image_data(&row).expect("picture");
    writer.finish().expect("end");
    let (format, codes) = first_software_codes(&path);
    assert_eq!(format, PixelFormat::Yuv(YuvFormat::planar(0, 0, 16)));
    assert_eq!(codes, 1024);
    fs::remove_file(&path).expect("remove output");
}

const BAR_WIDTH: usize = 320;
const BAR_HEIGHT: usize = 180;

fn plane(bytes: Vec<u8>, stride: usize, height: usize) -> Plane {
    let stride = u32::try_from(stride).expect("stride");
    Plane {
        bytes: bytes.into(),
        stride,
        width: stride,
        height: u32::try_from(height).expect("height"),
    }
}

fn cb_bar_centered_at_100_5(
    format: PixelFormat,
    chroma_location: ChromaLocation,
) -> DecodedVideoFrame {
    let cb = |x: usize| if (100..102).contains(&x) { 200_u8 } else { 128 };
    let half = |taps: &[(usize, u32)], x: usize| {
        let sum = taps
            .iter()
            .map(|(offset, weight)| u32::from(cb((2 * x + offset).saturating_sub(1))) * weight)
            .sum::<u32>();
        u8::try_from(sum / taps.iter().map(|(_, weight)| weight).sum::<u32>()).expect("a code")
    };
    let rows = |height: usize, row: Vec<u8>| plane(row.repeat(height), row.len(), height);
    let planes = match format {
        PixelFormat::Rgba8 => {
            let row = (0..BAR_WIDTH).flat_map(|x| {
                if cb(x) == 128 {
                    [130, 130, 130, 255]
                } else {
                    [130, 115, 255, 255]
                }
            });
            let mut pixels = rows(BAR_HEIGHT, row.collect());
            pixels.width = u32::try_from(BAR_WIDTH).expect("width");
            vec![pixels]
        }
        PixelFormat::Yuv(YuvFormat::I420) => {
            let taps: &[(usize, u32)] = if chroma_location == ChromaLocation::Left {
                &[(0, 1), (1, 2), (2, 1)]
            } else {
                &[(1, 1), (2, 1)]
            };
            vec![
                rows(BAR_HEIGHT, vec![128; BAR_WIDTH]),
                rows(
                    BAR_HEIGHT / 2,
                    (0..BAR_WIDTH / 2).map(|x| half(taps, x)).collect(),
                ),
                rows(BAR_HEIGHT / 2, vec![128; BAR_WIDTH / 2]),
            ]
        }
        _ => vec![
            rows(BAR_HEIGHT, vec![128; BAR_WIDTH]),
            rows(BAR_HEIGHT, (0..BAR_WIDTH).map(cb).collect()),
            rows(BAR_HEIGHT, vec![128; BAR_WIDTH]),
        ],
    };
    DecodedVideoFrame {
        pixel_format: format,
        chroma_location,
        color: Some(ColorMetadata::EXPORT),
        planes,
        ..rgba_frame_sized(MediaTime::ZERO, [0; 4], 320, 180)
    }
}

fn encoder_chroma(frame: &DecodedVideoFrame, codec: NativeVideoCodec) -> [Vec<u8>; 2] {
    let (width, height) = (320, 180);
    let chroma = codec.model().chroma_location();
    let output = if frame.pixel_format == PixelFormat::Rgba8 {
        let rgba = alpha2_ffmpeg_bridge::rgba_frame(&frame.planes[0].bytes, width, height)
            .expect("an RGBA frame");
        crate::convert::rgba_to_yuv(
            ffi::AV_PIX_FMT_YUV420P,
            width,
            height,
            ColorMetadata::EXPORT,
            chroma,
        )
        .expect("a scaler")
        .convert_to_frame(&rgba)
        .expect("converts")
    } else {
        crate::convert::YuvConverter::new(ffi::AV_PIX_FMT_YUV420P, ColorMetadata::EXPORT, chroma)
            .convert(frame, width, height)
            .expect("converts")
            .expect("a YUV frame")
    };
    let packed = alpha2_ffmpeg_bridge::PackedScaler::new(
        width,
        height,
        (ffi::AV_PIX_FMT_YUV420P, chroma),
        (ffi::AV_PIX_FMT_YUV420P, chroma),
    )
    .expect("a copy")
    .convert(&output)
    .expect("copies");
    let (luma, quarter) = (BAR_WIDTH * BAR_HEIGHT, BAR_WIDTH * BAR_HEIGHT / 4);
    [
        packed[luma..luma + quarter].to_vec(),
        packed[luma + quarter..].to_vec(),
    ]
}

#[test]
fn a_transcode_keeps_color_where_it_was() {
    let i420 = PixelFormat::Yuv(YuvFormat::I420);
    let full = PixelFormat::Yuv(YuvFormat::planar(0, 0, 8));
    for codec in [NativeVideoCodec::H264, NativeVideoCodec::Vp9] {
        let site = if codec.model().chroma_location() == ChromaLocation::Left {
            0.0
        } else {
            0.5
        };
        for (format, location) in [
            (full, ChromaLocation::Unspecified),
            (PixelFormat::Rgba8, ChromaLocation::Unspecified),
            (i420, ChromaLocation::Left),
            (i420, ChromaLocation::Center),
        ] {
            let [cb, _] = encoder_chroma(&cb_bar_centered_at_100_5(format, location), codec);
            let row = &cb[BAR_WIDTH / 2 * (BAR_HEIGHT / 4)..][..BAR_WIDTH / 2];
            let (mut weight, mut sum) = (0.0, 0.0);
            for (x, code) in (0_u32..).zip(row) {
                let excess = f64::from(*code) - 128.0;
                if excess.abs() > 1.0 {
                    weight += excess;
                    sum += excess * (2.0 * f64::from(x) + site);
                }
            }
            let middle = sum / weight;
            assert!(
                (middle - 100.5).abs() < 0.1,
                "{codec:?} from {format:?} {location:?}: {middle}"
            );
        }
    }
}

#[test]
fn chroma_already_in_place_is_not_filtered() {
    for (location, codec) in [
        (ChromaLocation::Left, NativeVideoCodec::H264),
        (ChromaLocation::Center, NativeVideoCodec::Vp9),
        (ChromaLocation::Unspecified, NativeVideoCodec::Vp9),
    ] {
        let frame = cb_bar_centered_at_100_5(PixelFormat::Yuv(YuvFormat::I420), location);
        let [cb, cr] = encoder_chroma(&frame, codec);
        assert_eq!(cb, frame.planes[1].bytes, "{codec:?}");
        assert_eq!(cr, frame.planes[2].bytes, "{codec:?}");
    }
}
