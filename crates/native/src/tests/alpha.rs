//! Sources with alpha: in block additions, in HEVC's auxiliary layer, in a format's planes.

use super::*;

/// The alpha of `frame` at column `x` of its tenth row: an 8-bit RGBA frame's fourth byte, or a
/// YCbCr frame's alpha plane.
fn alpha_at(frame: &DecodedVideoFrame, x: usize) -> u8 {
    match frame.pixel_format {
        PixelFormat::Rgba8 => {
            let plane = &frame.planes[0];
            plane.bytes[10 * plane.stride as usize + 4 * x + 3]
        }
        PixelFormat::Yuv(format) => {
            assert!(format.alpha, "{format:?} has no alpha plane");
            let alpha = frame.planes.last().expect("an alpha plane");
            alpha.bytes[10 * alpha.stride as usize + x]
        }
        other => panic!("{other:?} has no alpha"),
    }
}

fn first_software_frame(name: &str) -> (DecodedVideoFrame, Option<crate::DroppedLayer>) {
    let mut decoder =
        NativeExportDecoder::open_with_threads(corpus(name), 1).expect("software decoder");
    let dropped = decoder.dropped_layer().cloned();
    let frame = decoder
        .decode_video_next(&CancelToken::default())
        .expect("decodes")
        .expect("a frame");
    let frame = frame.as_cpu().expect("a software frame").clone();
    (frame, dropped)
}

#[test]
fn block_addition_alpha_decodes_its_alpha_plane() {
    crate::require_pinned_ffmpeg_for_tests();
    for name in ["vp8-alpha.webm", "vp9-alpha.webm"] {
        let probed = crate::probe(corpus(name)).expect("probe");
        assert_eq!(
            probed
                .selected_video_stream()
                .and_then(|stream| stream.alpha.carried()),
            Some(alpha2_media::SourceAlpha::BlockAddition),
            "{name}"
        );
        let (frame, dropped) = first_software_frame(name);
        assert_eq!(dropped, None, "{name}");
        assert_eq!(
            frame.pixel_format,
            PixelFormat::Yuv(alpha2_media::YuvFormat::I420.with_alpha()),
            "{name}"
        );
        assert_eq!(frame.planes.len(), 4, "{name}");
        let alpha = &frame.planes[3];
        assert_eq!((alpha.width, alpha.height), (64, 48), "{name}");
        for (x, expected) in [(4, 0), (20, 128), (40, 255)] {
            assert_eq!(alpha_at(&frame, x), expected, "{name}: alpha at {x}");
        }
    }
}

const GOP_FRAMES: usize = 30;
const GOP_SOURCES: [&str; 2] = ["vp8-alpha-gop.webm", "vp9-alpha-gop.webm"];

fn gop_samples(index: usize) -> (u8, u8) {
    let index = u8::try_from(index).expect("a frame index");
    (40 + 6 * index, 250 - 8 * index)
}

/// The frame `frame` is of a 30 fps source, and its luma and alpha at the centre.
fn gop_frame(frame: &DecodedVideoFrame) -> (usize, u8, u8) {
    let PixelFormat::Yuv(format) = frame.pixel_format else {
        panic!("{:?}", frame.pixel_format);
    };
    assert!(format.alpha, "{format:?}");
    let sample = |plane: &alpha2_media::Plane| plane.bytes[64 * plane.stride as usize + 96];
    let index = (frame.pts.ticks() * 30 + alpha2_time::TICKS_PER_SECOND / 2)
        / alpha2_time::TICKS_PER_SECOND;
    (
        usize::try_from(index).expect("a frame index"),
        sample(&frame.planes[0]),
        sample(frame.planes.last().expect("an alpha plane")),
    )
}

fn assert_gop_frame(frame: &DecodedVideoFrame, index: usize) {
    let (luma, alpha) = gop_samples(index);
    assert_eq!(gop_frame(frame), (index, luma, alpha));
}

fn next_video(decoder: &mut NativeDecoder) -> Result<Option<DecodedVideoFrame>, DecodeError> {
    match decoder.decode_next(&CancelToken::default())? {
        DecodeEvent::Video(frame) => Ok(Some(frame)),
        DecodeEvent::EndOfStream => Ok(None),
        other => panic!("{other:?}"),
    }
}

fn seek_video_frame(decoder: &mut NativeDecoder, index: usize) -> DecodedVideoFrame {
    let time = alpha2_time::FrameRate::new(30, 1)
        .expect("rate")
        .frame_start(i64::try_from(index).expect("index"))
        .expect("time");
    let result = decoder
        .seek(
            DecodeRequest {
                source: alpha2_media::SourceId::new("alpha").expect("source ID"),
                time,
                kind: alpha2_media::DecodeRequestKind::Seek,
                generation: 1,
            },
            &CancelToken::default(),
        )
        .unwrap_or_else(|error| panic!("seek to {index}: {error:?}"));
    let DecodeEvent::Video(frame) = result.event else {
        panic!("video");
    };
    frame
}

#[test]
fn every_frame_of_a_block_addition_source_has_its_own_alpha() {
    let matroska = rewritten(
        "vp8-alpha-gop.webm",
        "alpha-gop-matroska.mkv",
        GOP_FRAMES,
        |index, payloads| Some(payloads[index].clone()),
    );
    for path in GOP_SOURCES.map(corpus).into_iter().chain([matroska]) {
        for threads in [1, 4] {
            let mut decoder = NativeDecoder::open_with_threads(&path, threads).expect("open");
            assert_eq!(decoder.dropped_layer(), None);
            for index in 0..GOP_FRAMES {
                let frame = next_video(&mut decoder)
                    .expect("decodes")
                    .unwrap_or_else(|| {
                        panic!("{}, {threads} threads: no frame {index}", path.display())
                    });
                assert_gop_frame(&frame, index);
            }
            assert!(next_video(&mut decoder).expect("decodes").is_none());
        }
    }
}

#[test]
fn a_seek_into_a_block_addition_source_pairs_each_frame_with_its_alpha() {
    for name in GOP_SOURCES {
        seeks_pair_each_frame_with_its_alpha(name);
    }
}

fn seeks_pair_each_frame_with_its_alpha(name: &str) {
    let mut decoder = NativeDecoder::open_with_threads(corpus(name), 4).expect("open");
    for index in (0..GOP_FRAMES).rev().chain([12, 3, 27, 10, 9]) {
        assert_gop_frame(&seek_video_frame(&mut decoder, index), index);
    }
    assert_gop_frame(&seek_video_frame(&mut decoder, 4), 4);
    for index in 5..15 {
        assert_gop_frame(
            &next_video(&mut decoder).expect("decodes").expect("a frame"),
            index,
        );
    }
    decoder.flush().expect("flush");
    assert_gop_frame(&seek_video_frame(&mut decoder, 21), 21);
    for index in 22..GOP_FRAMES {
        assert_gop_frame(
            &next_video(&mut decoder).expect("decodes").expect("a frame"),
            index,
        );
    }
    assert!(next_video(&mut decoder).expect("decodes").is_none());
}

#[test]
fn a_flushed_decoder_continues_after_the_last_frame_returned() {
    let mut decoder =
        NativeDecoder::open_with_threads(corpus("vp9-alpha-gop.webm"), 4).expect("open");
    assert_gop_frame(&seek_video_frame(&mut decoder, 4), 4);
    for index in 5..10 {
        assert_gop_frame(
            &next_video(&mut decoder).expect("decodes").expect("a frame"),
            index,
        );
    }
    decoder.flush().expect("flush");
    decoder.flush().expect("second flush");
    for index in 10..13 {
        assert_gop_frame(
            &next_video(&mut decoder).expect("decodes").expect("a frame"),
            index,
        );
    }
}

#[test]
fn a_flush_after_a_peek_still_returns_the_first_frame() {
    let mut decoder =
        NativeDecoder::open_with_threads(corpus("vp9-alpha-gop.webm"), 4).expect("open");
    let cancel = CancelToken::default();
    assert_eq!(
        decoder.peek_video_pts(&cancel).expect("peek"),
        Some(MediaTime::ZERO)
    );
    decoder.flush().expect("flush");
    assert_gop_frame(
        &next_video(&mut decoder).expect("decodes").expect("a frame"),
        0,
    );
    assert_gop_frame(
        &next_video(&mut decoder).expect("decodes").expect("a frame"),
        1,
    );
}

fn rewritten_gop(
    label: &str,
    frames: usize,
    payload: impl Fn(usize, &[Vec<u8>]) -> Option<Vec<u8>>,
) -> PathBuf {
    rewritten(
        "vp9-alpha-gop.webm",
        &format!("{label}.webm"),
        frames,
        payload,
    )
}

/// The first `frames` colour packets of `source`, each with the alpha payload `payload` picks from
/// the fixture's (`None` leaves the block without one), in a file still tagged `alpha_mode` 1.
fn rewritten(
    source: &str,
    file_name: &str,
    frames: usize,
    payload: impl Fn(usize, &[Vec<u8>]) -> Option<Vec<u8>>,
) -> PathBuf {
    let (label, extension) = file_name.rsplit_once('.').expect("an extension");
    let path = output_path(label).with_extension(extension);
    let name = |path: &Path| std::ffi::CString::new(path.to_str().expect("UTF-8")).expect("no NUL");
    let mut input =
        rsmpeg::avformat::AVFormatContextInput::open(&name(&corpus(source))).expect("source");
    let mut output = rsmpeg::avformat::AVFormatContextOutput::create(&name(&path)).expect("output");
    let from = input.streams()[0].time_base;
    {
        let mut stream = output.new_stream();
        stream.set_codecpar(input.streams()[0].codecpar().clone());
        stream.set_time_base(from);
        stream.set_metadata(Some(AVDictionary::new(c"alpha_mode", c"1", 0)));
        alpha2_ffmpeg_bridge::set_stream_codec_tag(&mut stream, 0);
    }
    output.write_header(&mut None).expect("header");
    let to = output.streams()[0].time_base;
    let mut packets = Vec::new();
    let mut payloads = Vec::new();
    while let Some(mut packet) = input.read_packet().expect("packet") {
        payloads.push(
            alpha2_ffmpeg_bridge::packet_block_addition(&packet, 1)
                .expect("an alpha payload")
                .to_vec(),
        );
        let _ = alpha2_ffmpeg_bridge::take_packet_side_data(
            &mut packet,
            ffi::AV_PKT_DATA_MATROSKA_BLOCKADDITIONAL,
        );
        packets.push(packet);
    }
    for (index, mut packet) in packets.into_iter().take(frames).enumerate() {
        if let Some(alpha) = payload(index, &payloads) {
            let addition = [&1_u64.to_be_bytes()[..], &alpha].concat();
            alpha2_ffmpeg_bridge::set_packet_side_data(
                &mut packet,
                ffi::AV_PKT_DATA_MATROSKA_BLOCKADDITIONAL,
                &addition,
            )
            .expect("side data");
        }
        packet.rescale_ts(from, to);
        packet.set_pos(-1);
        output.interleaved_write_frame(&mut packet).expect("write");
    }
    output.write_trailer().expect("trailer");
    path
}

#[test]
fn a_rewritten_vp9_alpha_source_keeps_its_alpha() {
    let path = rewritten_gop("alpha-gop-copy", GOP_FRAMES, |index, payloads| {
        Some(payloads[index].clone())
    });
    let mut decoder = NativeDecoder::open_with_threads(&path, 1).expect("open");
    for index in 0..GOP_FRAMES {
        assert_gop_frame(
            &next_video(&mut decoder).expect("decodes").expect("a frame"),
            index,
        );
    }
    let _ = fs::remove_file(path);
}

#[test]
fn a_vp9_alpha_block_without_its_alpha_is_damage_to_that_packet() {
    let path = rewritten_gop("alpha-gop-missing", GOP_FRAMES, |index, payloads| {
        (index != 13).then(|| payloads[index].clone())
    });
    let mut strict = NativeDecoder::open_with_threads(&path, 1).expect("open");
    for index in 0..13 {
        assert_gop_frame(
            &next_video(&mut strict).expect("decodes").expect("a frame"),
            index,
        );
    }
    let error = next_video(&mut strict).expect_err("strict decoding stops at the damage");
    assert!(error.to_string().contains("video alpha"), "{error}");
    for threads in [1, 4] {
        let mut tolerant = NativeDecoder::open_with_threads(&path, threads).expect("open");
        tolerant.set_decode_policy(DecodePolicy::Tolerant);
        let mut decoded = Vec::new();
        while let Some(frame) = next_video(&mut tolerant).expect("decodes") {
            let (index, ..) = gop_frame(&frame);
            assert_gop_frame(&frame, index);
            decoded.push(index);
        }
        let expected = (0..GOP_FRAMES)
            .filter(|index| *index != 13)
            .collect::<Vec<_>>();
        assert_eq!(decoded, expected, "{threads} threads");
        let damage = &tolerant.decode_diagnostics().corrupt_packets;
        assert_eq!(damage.len(), 1, "{damage:?}");
        assert_eq!(damage[0].stage, "video alpha");
        assert_eq!(damage[0].pts, Some(433));
        assert_eq!(
            damage[0].detail.as_deref(),
            Some("the block carries no alpha data")
        );
    }
    let _ = fs::remove_file(path);
}

#[test]
fn an_undecodable_alpha_payload_is_damage_to_its_own_packet_once() {
    let path = rewritten_gop("alpha-gop-garbage", GOP_FRAMES, |index, payloads| {
        Some(if index == 13 {
            vec![0x00; 40]
        } else {
            payloads[index].clone()
        })
    });
    for threads in [1, 4] {
        let mut decoder = NativeDecoder::open_with_threads(&path, threads).expect("open");
        decoder.set_decode_policy(DecodePolicy::Tolerant);
        let mut indices = Vec::new();
        while let Some(frame) = next_video(&mut decoder).expect("decodes") {
            let (index, ..) = gop_frame(&frame);
            if !(14..20).contains(&index) {
                assert_gop_frame(&frame, index);
            }
            indices.push(index);
        }
        let expected = (0..GOP_FRAMES)
            .filter(|index| *index != 13)
            .collect::<Vec<_>>();
        assert_eq!(indices, expected, "{threads} threads");
        let damage = decoder
            .decode_diagnostics()
            .corrupt_packets
            .iter()
            .map(|packet| (packet.stage, packet.pts, packet.detail.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            damage,
            [(
                "video alpha",
                Some(433),
                Some("the alpha frame is missing".to_owned())
            )],
            "{threads} threads"
        );
    }
    let _ = fs::remove_file(path);
}

#[test]
fn pictures_dropped_for_their_alpha_are_one_gap_between_healthy_frames() {
    let path = rewritten_gop("alpha-gop-gap", GOP_FRAMES, |index, payloads| {
        [0, GOP_FRAMES - 1]
            .contains(&index)
            .then(|| payloads[index].clone())
    });
    let mut decoder = NativeDecoder::open_with_threads(&path, 1).expect("open");
    decoder.set_decode_policy(DecodePolicy::Tolerant);
    let mut indices = Vec::new();
    while let Some(frame) = next_video(&mut decoder).expect("decodes") {
        indices.push(gop_frame(&frame).0);
    }
    assert_eq!(indices, [0, GOP_FRAMES - 1]);
    let diagnostics = decoder.decode_diagnostics();
    assert_eq!(diagnostics.corrupt_packets.len(), GOP_FRAMES - 2);
    let gaps = diagnostics
        .video_gaps
        .iter()
        .map(|gap| (gap.previous_pts, gap.recovered_pts))
        .collect::<Vec<_>>();
    assert_eq!(gaps, [(Some(0), Some(967))]);
    let _ = fs::remove_file(path);
}

#[test]
fn a_source_tagged_with_alpha_whose_blocks_carry_none_decodes_opaque() {
    for name in GOP_SOURCES {
        decodes_opaque_without_alpha_data(name);
    }
}

fn decodes_opaque_without_alpha_data(name: &str) {
    let path = rewritten(name, "alpha-gop-none.webm", 5, |_, _| None);
    let probed = crate::probe(&path).expect("probe");
    assert_eq!(
        probed
            .selected_video_stream()
            .and_then(|stream| stream.alpha.carried()),
        Some(alpha2_media::SourceAlpha::BlockAddition)
    );
    let mut decoder = NativeDecoder::open_with_threads(&path, 1).expect("open");
    assert_eq!(
        decoder.dropped_layer(),
        Some(&crate::DroppedLayer {
            code: "alpha-dropped",
            reason: "its blocks carry no alpha data".to_owned(),
        })
    );
    let frame = next_video(&mut decoder).expect("decodes").expect("a frame");
    assert_eq!(
        frame.pixel_format,
        PixelFormat::Yuv(alpha2_media::YuvFormat::I420)
    );
    let _ = fs::remove_file(path);
}

fn misplaced_alpha(index: usize) -> u8 {
    gop_samples(if index < 5 { index } else { index + 5 }).1
}

/// The colour of `vp9-alpha-gop.webm`'s first 20 frames (key frames 0 and 10) with the alpha
/// payloads of its frames 0-4 and 10-24 (key frames at 0, 5 and 15).
fn misplaced_alpha_keys() -> PathBuf {
    rewritten_gop("alpha-gop-keys", 20, |index, payloads| {
        Some(payloads[if index < 5 { index } else { index + 5 }].clone())
    })
}

#[test]
fn a_seek_whose_alpha_lands_between_key_frames_starts_from_an_earlier_one() {
    let path = misplaced_alpha_keys();
    let check = |frame: &DecodedVideoFrame, index: usize| {
        assert_eq!(
            gop_frame(frame),
            (index, gop_samples(index).0, misplaced_alpha(index))
        );
    };
    let mut decoder = NativeDecoder::open_with_threads(&path, 1).expect("open");
    for index in 0..20 {
        check(
            &next_video(&mut decoder).expect("decodes").expect("a frame"),
            index,
        );
    }
    for index in [12, 17, 10, 3, 19] {
        check(&seek_video_frame(&mut decoder, index), index);
    }
    check(&seek_video_frame(&mut decoder, 4), 4);
    for index in 5..20 {
        check(
            &next_video(&mut decoder).expect("decodes").expect("a frame"),
            index,
        );
    }
    let damage = &decoder.decode_diagnostics().corrupt_packets;
    assert_eq!(damage.len(), 0, "{damage:?}");
    let _ = fs::remove_file(path);
}

/// A rawvideo round trip of `planes`, so the frame comes from a decoder as alpha frames do.
fn decoded_frame(
    format: ffi::AVPixelFormat,
    planes: &[(&[u8], u32)],
    width: u32,
    height: u32,
) -> alpha2_ffmpeg_bridge::DecodedFrame {
    let frame = alpha2_ffmpeg_bridge::planar_frame(format, planes, width, height).expect("frame");
    let configure = |context: &mut AVCodecContext| {
        context.set_width(i32::try_from(width).expect("width"));
        context.set_height(i32::try_from(height).expect("height"));
        context.set_pix_fmt(format);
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
    alpha2_ffmpeg_bridge::DecodedFrame::receive(&mut decoder).expect("frame")
}

#[test]
fn ten_bit_colour_takes_its_alpha_widened_to_ten_bits() {
    let (width, height) = (8_u32, 2_u32);
    let luma = [512_u16.to_le_bytes(); 16].concat();
    let chroma = [512_u16.to_le_bytes(); 4].concat();
    let mut picture = decoded_frame(
        ffi::AV_PIX_FMT_YUV420P10LE,
        &[(&luma, 16), (&chroma, 8), (&chroma, 8)],
        width,
        height,
    );
    picture.set_pts(0);
    let values = [0_u8, 1, 64, 127, 128, 200, 254, 255];
    let alpha_luma = [values, values].concat();
    let alpha_chroma = [128_u8; 4];
    let alpha = decoded_frame(
        ffi::AV_PIX_FMT_YUV420P,
        &[(&alpha_luma, 8), (&alpha_chroma, 4), (&alpha_chroma, 4)],
        width,
        height,
    );
    let converted = crate::convert::convert_video_frame(
        &picture,
        Some(crate::alpha::FrameAlpha::Decoded(&alpha)),
        ffi::AV_CODEC_ID_VP9,
        (MediaTime::ZERO, None),
        alpha2_media::ColorMetadata::EXPORT,
        &mut crate::convert::FrameScaler::default(),
    )
    .expect("converts");
    assert_eq!(
        converted.pixel_format,
        PixelFormat::Yuv(alpha2_media::YuvFormat::planar(1, 1, 10).with_alpha())
    );
    let plane = &converted.planes[3];
    assert_eq!((plane.width, plane.height, plane.stride), (8, 2, 16));
    let samples = plane.bytes[..16]
        .chunks(2)
        .map(|sample| u16::from_le_bytes([sample[0], sample[1]]))
        .collect::<Vec<_>>();
    assert_eq!(samples, [0, 4, 257, 509, 514, 802, 1019, 1023]);
}

#[test]
fn an_hevc_alpha_source_decodes_its_base_layer_and_reports_alpha_dropped() {
    crate::require_pinned_ffmpeg_for_tests();
    let probed = crate::probe(corpus("hevc-alpha.mov")).expect("probe");
    assert_eq!(
        probed
            .selected_video_stream()
            .and_then(|stream| stream.alpha.carried()),
        Some(alpha2_media::SourceAlpha::HevcAuxiliaryLayer)
    );
    let (frame, dropped) = first_software_frame("hevc-alpha.mov");
    assert_eq!(dropped.map(|dropped| dropped.code), Some("alpha-dropped"));
    // The base layer is BT.709 limited-range green (Y 173) in every column, transparent ones too.
    assert!(
        matches!(frame.pixel_format, PixelFormat::Yuv(format) if !format.alpha),
        "{:?}",
        frame.pixel_format
    );
    let luma = &frame.planes[0];
    for x in [8, 48, 100] {
        let sample = luma.bytes[10 * luma.stride as usize + x];
        assert!(sample.abs_diff(173) <= 3, "luma {sample} at {x}");
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn an_hevc_alpha_source_opens_a_hardware_session_and_reports_alpha_dropped() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let mut decoder = match open_hardware_decoder(corpus("hevc-alpha.mov"), &context) {
        Ok(_) if cfg!(target_os = "macos") => panic!("VideoToolbox decoded HEVC alpha"),
        Ok(decoder) => decoder,
        Err(refused) if cfg!(target_os = "macos") => {
            assert_eq!(
                refused.reason,
                HardwareDecodeFallback::AlphaChannel,
                "{refused}"
            );
            return;
        }
        Err(refused) => {
            assert_eq!(
                refused.reason,
                HardwareDecodeFallback::NoHardwareConfig,
                "{refused}"
            );
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::HardwareVideoDecode,
                "no HEVC hardware decode here ({refused})"
            );
            return;
        }
    };
    assert_eq!(
        decoder.dropped_layer(),
        Some(&crate::DroppedLayer {
            code: "alpha-dropped",
            reason: "alpha in an HEVC auxiliary layer is not decoded".to_owned(),
        })
    );
    match decoder.decode_video_next(&CancelToken::default()) {
        Ok(frame) => assert!(frame.expect("a frame").is_hardware()),
        Err(DecodeError::Unsupported(reason)) => {
            assert!(
                matches!(
                    decoder.hardware_failure(),
                    Some(
                        HardwareDecodeFallback::DecoderOpenFailed
                            | HardwareDecodeFallback::UnsupportedSize
                    )
                ),
                "{reason}"
            );
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::HardwareVideoDecode,
                "the hardware decoder refuses this 128x96 picture ({reason})"
            );
        }
        Err(error) => panic!("{error:?}"),
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn an_alpha_source_with_no_hardware_decoder_is_refused_for_the_decoder_not_its_alpha() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let refused = open_hardware_decoder(corpus("webp-lossy-alpha-250x100.webp"), &context)
        .err()
        .expect("a hardware session opened");
    assert_eq!(
        refused.reason,
        HardwareDecodeFallback::NoHardwareConfig,
        "{refused}"
    );
}

/// The frame index, luma and alpha at the centre of a hardware frame of `vp9-alpha-gop.webm`,
/// read from its CPU download, whose alpha must be the plane it carries.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn hardware_gop_frame(frame: &NativeVideoFrame) -> (usize, u8, u8) {
    let NativeVideoFrame::Hardware {
        metadata,
        alpha: Some(alpha),
        ..
    } = frame
    else {
        panic!("{frame:?} is not a hardware frame with alpha");
    };
    assert!(metadata.alpha_plane);
    assert_eq!((alpha.width, alpha.height), (192, 128));
    let downloaded = frame.to_cpu().expect("a download");
    let (index, luma, downloaded_alpha) = gop_frame(&downloaded);
    assert_eq!(metadata.bit_depth, 8, "{:?}", metadata.plane_layout);
    assert_eq!(
        alpha.bytes[64 * alpha.stride as usize + 96],
        downloaded_alpha
    );
    (index, luma, downloaded_alpha)
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn a_vp9_alpha_source_decodes_its_colour_in_hardware_and_keeps_its_alpha() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let mut decoder = match open_hardware_decoder(corpus("vp9-alpha-gop.webm"), &context) {
        Ok(decoder) => decoder,
        Err(refused) => {
            assert_eq!(
                refused.reason,
                HardwareDecodeFallback::NoHardwareConfig,
                "{refused}"
            );
            alpha2_test_support::skip!(
                alpha2_test_support::Capability::HardwareVideoDecode,
                "no VP9 hardware decode here ({refused})"
            );
            return;
        }
    };
    assert_eq!(decoder.dropped_layer(), None);
    assert!(decoder.decodes_alpha_stream());
    let cancel = CancelToken::default();
    for index in 0..GOP_FRAMES {
        let frame = match decoder.decode_video_next(&cancel) {
            Ok(frame) => frame.expect("a frame"),
            Err(DecodeError::Unsupported(reason)) if index == 0 => {
                alpha2_test_support::skip!(
                    alpha2_test_support::Capability::HardwareVideoDecode,
                    "the hardware decoder refuses this stream ({reason})"
                );
                return;
            }
            Err(error) => panic!("frame {index}: {error:?}"),
        };
        let (luma, alpha) = gop_samples(index);
        assert_eq!(hardware_gop_frame(&frame), (index, luma, alpha));
    }
    assert!(
        decoder
            .decode_video_next(&cancel)
            .expect("decodes")
            .is_none()
    );
    for index in [17, 3, 25] {
        let time = alpha2_time::FrameRate::new(30, 1)
            .expect("rate")
            .frame_start(i64::try_from(index).expect("index"))
            .expect("time");
        let frame = decoder
            .seek_video(
                DecodeRequest {
                    source: alpha2_media::SourceId::new("alpha").expect("source ID"),
                    time,
                    kind: alpha2_media::DecodeRequestKind::Seek,
                    generation: 1,
                },
                &cancel,
            )
            .expect("seeks");
        let (luma, alpha) = gop_samples(index);
        assert_eq!(hardware_gop_frame(&frame), (index, luma, alpha));
    }
}

/// Lossy WebP with an alpha chunk decodes to `yuva420p`; the fixtures' alpha is 200 everywhere.
#[test]
fn lossy_webp_with_alpha_keeps_alpha_in_every_column() {
    for name in [
        "webp-lossy-alpha-250x100.webp",
        "webp-lossy-alpha-37x20.webp",
    ] {
        let (frame, _) = first_software_frame(name);
        assert_eq!(
            frame.pixel_format,
            PixelFormat::Yuv(YuvFormat::I420.with_alpha()),
            "{name}"
        );
        let (picture, alpha) = (&frame.planes[0], &frame.planes[3]);
        assert_eq!(
            (alpha.width, alpha.height),
            (picture.width, picture.height),
            "{name}"
        );
        for (y, row) in alpha.bytes.chunks(alpha.stride as usize).enumerate() {
            let visible = &row[..alpha.width as usize];
            assert!(
                visible.iter().all(|alpha| *alpha == 200),
                "{name} row {y}: {visible:?}"
            );
        }
    }
}
