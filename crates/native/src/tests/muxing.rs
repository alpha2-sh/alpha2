//! Muxing: sample descriptions, in-band parameter sets, and deferred headers.

use super::*;

/// An encoded MP4 holds HEVC as `hvc1` (what browsers and Apple devices expect), not `FFmpeg`'s
/// default `hev1`; a copy keeps its source's entry.
#[test]
fn hevc_is_written_as_hvc1_and_a_copy_keeps_its_entry() {
    let tag = |name: &[u8; 4]| u32::from_le_bytes(*name);
    let hevc = ffi::AV_CODEC_ID_HEVC;
    assert_eq!(
        crate::convert::container_codec_tag(alpha2_media::Container::Mp4, hevc, 0, false),
        tag(b"hvc1")
    );
    assert_eq!(
        crate::convert::container_codec_tag(alpha2_media::Container::Mp4, hevc, 0, true),
        tag(b"hvc1")
    );
    assert_eq!(
        crate::convert::container_codec_tag(
            alpha2_media::Container::Mp4,
            ffi::AV_CODEC_ID_H264,
            tag(b"avc1"),
            true
        ),
        0
    );
    assert_eq!(
        crate::convert::container_codec_tag(
            alpha2_media::Container::Mp4,
            ffi::AV_CODEC_ID_MPEG4,
            7,
            false
        ),
        7
    );
    for (source, entry) in [("hevc-topleft.mp4", b"hev1"), ("hevc-hvc1.mp4", b"hvc1")] {
        let mut input = crate::decode::open_input(
            &alpha2_host_media::remote::SourceLocation::from(&corpus(source)),
        )
        .expect("input");
        let (parameters, time_base) = {
            let stream = &input.streams()[0];
            (stream.codecpar().clone(), stream.time_base)
        };
        let path = output_path(&format!("copy-{source}"));
        let _ = fs::remove_file(&path);
        let mut muxer = crate::mux::Muxer::open_streams(
            &path,
            alpha2_media::Container::Mp4,
            crate::mux::VideoStream {
                parameters,
                time_base,
                copied: true,
                frame_rate: None,
            },
            None,
        )
        .expect("muxer");
        while let Some(mut packet) = input.read_packet().expect("packet") {
            muxer
                .write_video(
                    &mut packet,
                    time_base,
                    &mut crate::EncodeStageTimings::default(),
                )
                .expect("write");
        }
        muxer
            .close(&alpha2_media::CancelToken::default())
            .expect("close");
        let written =
            crate::decode::open_input(&alpha2_host_media::remote::SourceLocation::from(&path))
                .expect("output");
        assert_eq!(
            written.streams()[0].codecpar().codec_tag,
            tag(entry),
            "{source}"
        );
        drop(written);
        fs::remove_file(path).expect("cleanup");
    }
}

/// BT.601 primaries and matrix, sRGB curve, full range: every field differs from
/// `h264-bt709-copy.mp4`'s SPS, so a stream decoding as this was rewritten.
const BT601_FULL_SRGB: ColorMetadata = ColorMetadata {
    primaries: alpha2_media::ColorPrimaries::Bt601,
    transfer: alpha2_media::TransferFunction::Srgb,
    matrix: ColorMatrix::Bt601,
    range: ColorRange::Full,
    dynamic_range: alpha2_media::DynamicRange::Sdr,
};

/// Imitates `FFmpeg`'s D3D12 Video encoders from a checked-in MP4: Annex B packets with in-band
/// parameter sets before every keyframe, and a context without extradata tagged `color` as an
/// export opens it. Returns the context, the packets and their time base.
fn in_band_encoder_output(
    name: &str,
    color: ColorMetadata,
) -> (
    AVCodecContext,
    Vec<rsmpeg::avcodec::AVPacket>,
    rsmpeg::avutil::AVRational,
) {
    let mut input = crate::decode::open_input(&alpha2_host_media::remote::SourceLocation::from(
        &corpus(name),
    ))
    .expect(name);
    let index = input
        .streams()
        .iter()
        .position(|stream| stream.codecpar().codec_type == ffi::AVMEDIA_TYPE_VIDEO)
        .expect("a video stream");
    let (parameters, time_base) = {
        let stream = &input.streams()[index];
        (stream.codecpar().clone(), stream.time_base)
    };
    let hevc = parameters.codec_id == ffi::AV_CODEC_ID_HEVC;
    let spec = if hevc {
        c"hevc_mp4toannexb,dump_extra"
    } else {
        c"h264_mp4toannexb,dump_extra"
    };
    let mut annex_b = alpha2_ffmpeg_bridge::bitstream_filter_list(spec, &parameters, time_base)
        .expect("Annex B filters");
    let mut packets = Vec::new();
    let drain = |filter: &mut rsmpeg::avcodec::AVBSFContext,
                 packets: &mut Vec<rsmpeg::avcodec::AVPacket>| {
        loop {
            let mut packet = rsmpeg::avcodec::AVPacket::new();
            if filter.receive_packet(&mut packet).is_err() {
                break;
            }
            packets.push(packet);
        }
    };
    while let Some(mut packet) = input.read_packet().expect("packet") {
        if usize::try_from(packet.stream_index).ok() == Some(index) {
            annex_b.send_packet(Some(&mut packet)).expect("send");
            drain(&mut annex_b, &mut packets);
        }
    }
    annex_b.send_packet(None).expect("flush");
    drain(&mut annex_b, &mut packets);
    let parameter_set = |nal: u8| {
        if hevc {
            (32..=34).contains(&nal)
        } else {
            matches!(nal, 7 | 8)
        }
    };
    assert!(
        parameter_set_count(&packets, hevc, parameter_set) > 0,
        "{name}: the simulated encoder writes its parameter sets in-band"
    );
    let codec = AVCodec::find_decoder(parameters.codec_id).expect("codec");
    let mut encoder = AVCodecContext::new(&codec);
    encoder.set_width(parameters.width);
    encoder.set_height(parameters.height);
    encoder.set_pix_fmt(parameters.format);
    encoder.set_time_base(time_base);
    alpha2_ffmpeg_bridge::open_codec_context(&mut encoder, crate::convert::color_options(color))
        .expect("context");
    assert!(
        alpha2_ffmpeg_bridge::codec_parameters_extradata(&encoder.extract_codecpar()).is_empty(),
        "{name}: the simulated encoder has no extradata"
    );
    (encoder, packets, time_base)
}

/// How many NAL units of the Annex B `packets` `parameter_set` counts as parameter sets.
fn parameter_set_count(
    packets: &[rsmpeg::avcodec::AVPacket],
    hevc: bool,
    parameter_set: impl Fn(u8) -> bool,
) -> usize {
    packets
        .iter()
        .map(|packet| {
            let data = alpha2_ffmpeg_bridge::packet_bytes(packet);
            data.windows(4)
                .filter(|window| window[..3] == [0, 0, 1])
                .filter(|window| parameter_set(nal_type(hevc, window[3])))
                .count()
        })
        .sum()
}

fn nal_type(hevc: bool, header: u8) -> u8 {
    if hevc {
        (header >> 1) & 0x3f
    } else {
        header & 0x1f
    }
}

fn sample_description_nal_types(hevc: bool, record: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    let length = |at: usize| usize::from(u16::from_be_bytes([record[at], record[at + 1]]));
    if hevc {
        let mut at = 23;
        for _ in 0..record[22] {
            let count = length(at + 1);
            at += 3;
            for _ in 0..count {
                types.push(nal_type(true, record[at + 2]));
                at += 2 + length(at);
            }
        }
    } else {
        let mut at = 6;
        for _ in 0..record[5] & 0x1f {
            types.push(nal_type(false, record[at + 2]));
            at += 2 + length(at);
        }
        for _ in 0..record[at] {
            at += 1;
            types.push(nal_type(false, record[at + 2]));
            at += 1 + length(at);
        }
    }
    types
}

/// Every picture `path` decodes to, hashed, with the colour its sequence header declares. Container
/// colour tags are cleared first, so only the bitstream speaks.
fn decoded_pictures(
    path: &Path,
) -> Vec<(
    u64,
    (
        ffi::AVColorPrimaries,
        ffi::AVColorTransferCharacteristic,
        ffi::AVColorSpace,
        ffi::AVColorRange,
    ),
)> {
    use std::hash::{Hash, Hasher};
    let mut input =
        crate::decode::open_input(&alpha2_host_media::remote::SourceLocation::from(path))
            .expect("input");
    let index = input
        .streams()
        .iter()
        .position(|stream| stream.codecpar().codec_type == ffi::AVMEDIA_TYPE_VIDEO)
        .expect("a video stream");
    let (parameters, time_base) = {
        let stream = &input.streams()[index];
        (stream.codecpar().clone(), stream.time_base)
    };
    let codec = AVCodec::find_decoder(parameters.codec_id).expect("decoder");
    let mut decoder = AVCodecContext::new(&codec);
    decoder.apply_codecpar(&parameters).expect("parameters");
    decoder.set_pkt_timebase(time_base);
    let untagged =
        AVDictionary::new_int(c"color_primaries", i64::from(ffi::AVCOL_PRI_UNSPECIFIED), 0)
            .set_int(c"color_trc", i64::from(ffi::AVCOL_TRC_UNSPECIFIED), 0)
            .set_int(c"colorspace", i64::from(ffi::AVCOL_SPC_UNSPECIFIED), 0)
            .set_int(c"color_range", i64::from(ffi::AVCOL_RANGE_UNSPECIFIED), 0)
            .set_int(c"threads", 1, 0);
    alpha2_ffmpeg_bridge::open_codec_context(&mut decoder, untagged).expect("open decoder");
    let mut pictures = Vec::new();
    let mut receive = |decoder: &mut AVCodecContext| {
        while let Ok(frame) = decoder.receive_frame() {
            let planes = alpha2_ffmpeg_bridge::yuv_planes(&frame)
                .expect("planes")
                .expect("a YCbCr picture");
            let mut hasher = std::hash::DefaultHasher::new();
            let sample = planes.layout.bytes_per_sample();
            for plane in &planes.planes {
                let row = usize::try_from(plane.width * sample).expect("row");
                for chunk in plane
                    .bytes
                    .chunks(usize::try_from(plane.stride).expect("stride"))
                {
                    chunk[..row].hash(&mut hasher);
                }
            }
            pictures.push((
                hasher.finish(),
                (
                    frame.color_primaries,
                    frame.color_trc,
                    frame.colorspace,
                    frame.color_range,
                ),
            ));
        }
    };
    while let Some(packet) = input.read_packet().expect("packet") {
        if usize::try_from(packet.stream_index).ok() == Some(index) {
            decoder.send_packet(Some(&packet)).expect("decode");
            receive(&mut decoder);
        }
    }
    decoder.send_packet(None).expect("flush");
    receive(&mut decoder);
    pictures
}

/// Muxes an in-band encoder's output through [`crate::bitstream::EncodedVideoFilter`]
/// and a deferred header, with `audio` samples of a 48 kHz tone, `audio_first` of them
/// before the first video packet.
fn mux_in_band(name: &str, color: ColorMetadata, audio: usize, audio_first: usize) -> PathBuf {
    let (encoder, packets, time_base) = in_band_encoder_output(name, color);
    let path = output_path(&format!("deferred-{name}"));
    let _ = fs::remove_file(&path);
    let mut filter = crate::bitstream::EncodedVideoFilter::in_band(
        &encoder.extract_codecpar(),
        color,
        time_base,
    )
    .expect("filter");
    let mut muxer = crate::mux::Muxer::open_deferred(
        &path,
        alpha2_media::Container::Mp4,
        &encoder,
        time_base,
        (audio > 0).then_some(crate::AudioStreamConfig {
            codec: crate::NativeAudioCodec::Aac,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::STEREO,
            bit_rate: 128_000,
        }),
    )
    .expect("muxer");
    assert!(
        partial_beside(&path).exists(),
        "the partial file exists from the open"
    );
    let mut stages = crate::EncodeStageTimings::default();
    let mut written = 0_usize;
    let mut write_audio = |muxer: &mut crate::mux::Muxer, until: usize| {
        while written < until.min(audio) {
            let count = (until.min(audio) - written).min(1_600);
            let block = tone_block(i64::try_from(written).expect("small"), count, 48_000);
            muxer.write_audio(0, &block, &mut stages).expect("audio");
            written += count;
        }
    };
    write_audio(&mut muxer, audio_first);
    let write = |muxer: &mut crate::mux::Muxer, packets: Vec<rsmpeg::avcodec::AVPacket>| {
        for mut packet in packets {
            muxer
                .write_video(
                    &mut packet,
                    time_base,
                    &mut crate::EncodeStageTimings::default(),
                )
                .expect("video");
        }
    };
    for (frame, packet) in packets.into_iter().enumerate() {
        write(&mut muxer, filter.filter(packet).expect("filter"));
        write_audio(&mut muxer, audio_first + (frame + 1) * 1_600);
    }
    write(&mut muxer, filter.flush().expect("flush"));
    write_audio(&mut muxer, audio);
    muxer.finish_audio().expect("finish audio");
    muxer
        .write_ready_audio(true, &mut stages)
        .expect("write audio");
    muxer
        .close(&alpha2_media::CancelToken::default())
        .expect("close");
    path
}

/// Checks a deferred-header export of `name` tagged `color`: parameter sets only in the sample
/// description, `color` in the sequence header, and every picture decoding as the source's does.
fn assert_in_band_stream_is_repaired(name: &str, color: ColorMetadata) {
    let path = mux_in_band(name, color, 0, 0);
    let mut input =
        crate::decode::open_input(&alpha2_host_media::remote::SourceLocation::from(&path))
            .expect("output");
    let parameters = input.streams()[0].codecpar().clone();
    let hevc = parameters.codec_id == ffi::AV_CODEC_ID_HEVC;
    let codec = if hevc {
        NativeVideoCodec::Hevc
    } else {
        NativeVideoCodec::H264
    };
    let record = alpha2_ffmpeg_bridge::codec_parameters_extradata(&parameters);
    assert_eq!(
        record.first(),
        Some(&1),
        "{name}: an MP4 sample description"
    );
    let mut described = sample_description_nal_types(hevc, &record);
    described.sort_unstable();
    described.dedup();
    let expected: &[u8] = if hevc { &[32, 33, 34] } else { &[7, 8] };
    assert_eq!(described, expected, "{name}: the sample description");
    let length_size = crate::passthrough::nal_length_size(codec, &record).expect("length size");
    let mut packets = 0;
    while let Some(packet) = input.read_packet().expect("packet") {
        let data = alpha2_ffmpeg_bridge::packet_bytes(&packet);
        let mut at = 0;
        while at + length_size < data.len() {
            let length = data[at..at + length_size]
                .iter()
                .fold(0_usize, |value, byte| (value << 8) | usize::from(*byte));
            let nal = nal_type(hevc, data[at + length_size]);
            assert!(
                !expected.contains(&nal),
                "{name}: packet {packets} carries NAL type {nal}"
            );
            at += length_size + length;
        }
        assert!(
            !alpha2_ffmpeg_bridge::packet_has_side_data(&packet, ffi::AV_PKT_DATA_NEW_EXTRADATA),
            "{name}: packet {packets} changes the sample description"
        );
        packets += 1;
    }
    drop(input);
    let source = decoded_pictures(&corpus(name));
    let written = decoded_pictures(&path);
    let tags = crate::convert::color_tags(color);
    assert!(
        source.iter().all(|(_, declared)| *declared != tags),
        "{name}: the source already declares the colour asked for"
    );
    assert!(
        written.iter().all(|(_, declared)| *declared == tags),
        "{name}: {:?}",
        written.first()
    );
    assert_eq!(written.len(), source.len(), "{name}: pictures");
    for (index, ((written, _), (source, _))) in written.iter().zip(&source).enumerate() {
        assert_eq!(written, source, "{name}: picture {index}");
    }
    fs::remove_file(path).expect("cleanup");
}

#[test]
fn the_colour_filter_rewrites_a_global_header_streams_sample_description() {
    use alpha2_container::parameter_sets::{ParameterSetCodec, VideoSignal, sequence_facts};
    let mut input = crate::decode::open_input(&alpha2_host_media::remote::SourceLocation::from(
        &corpus("h264-bt709-copy.mp4"),
    ))
    .expect("input");
    let (parameters, time_base) = {
        let stream = &input.streams()[0];
        (stream.codecpar().clone(), stream.time_base)
    };
    let mut filter =
        crate::bitstream::EncodedVideoFilter::tagging(&parameters, BT601_FULL_SRGB, time_base)
            .expect("filter")
            .expect("H.264 has a colour filter");
    let signal = |parameters: &rsmpeg::avcodec::AVCodecParameters| {
        sequence_facts(
            ParameterSetCodec::H264,
            &alpha2_ffmpeg_bridge::codec_parameters_extradata(parameters),
        )
        .expect("an SPS")
        .vui
        .signal
    };
    let (primaries, transfer, matrix, _) = crate::convert::color_tags(BT601_FULL_SRGB);
    assert_eq!(
        signal(&filter.parameters()),
        Some(VideoSignal {
            full_range: true,
            description: Some(
                [primaries, transfer, matrix]
                    .map(|tag| { u8::try_from(tag).expect("an H.273 code") })
            ),
        })
    );
    assert_ne!(signal(&parameters), signal(&filter.parameters()));
    let (mut read, mut written) = (0, 0);
    while let Some(packet) = input.read_packet().expect("packet") {
        if packet.stream_index == 0 {
            read += 1;
            written += filter.filter(packet).expect("filter").len();
        }
    }
    written += filter.flush().expect("flush").len();
    assert_eq!(written, read, "one packet out for each in");
    let vp9 = crate::decode::open_input(&alpha2_host_media::remote::SourceLocation::from(&corpus(
        "vp9.webm",
    )))
    .expect("vp9");
    let vp9 = vp9.streams()[0].codecpar().clone();
    assert!(
        crate::bitstream::EncodedVideoFilter::tagging(&vp9, BT601_FULL_SRGB, time_base)
            .expect("no filter to open")
            .is_none()
    );
}

/// In-band parameter sets with no extradata or colour (as D3D12 Video writes them)
/// still give an H.264 MP4 that starts from its sample description, is tagged in its
/// SPS, and has unchanged pictures.
#[test]
fn an_h264_stream_with_in_band_parameter_sets_muxes_with_them_in_its_sample_description() {
    assert_in_band_stream_is_repaired("h264-bt709-copy.mp4", BT601_FULL_SRGB);
}

/// The same for HEVC, whose `hvc1` entry forbids in-band parameter sets.
#[test]
fn an_hevc_stream_with_in_band_parameter_sets_muxes_with_them_in_its_sample_description() {
    assert_in_band_stream_is_repaired("hevc-topleft.mp4", PQ_BT2020);
}

#[test]
fn audio_before_a_deferred_header_waits_and_is_interleaved() {
    let samples = 96_000;
    let path = mux_in_band(
        "h264-bt709-copy.mp4",
        ColorMetadata::EXPORT,
        samples,
        24_000,
    );
    let reference = export_muxed_audio("deferred-audio-reference", 48_000, samples);
    let audio_packets = |path: &Path| {
        let mut input =
            crate::decode::open_input(&alpha2_host_media::remote::SourceLocation::from(path))
                .expect("input");
        let index = input
            .streams()
            .iter()
            .position(|stream| stream.codecpar().codec_type == ffi::AVMEDIA_TYPE_AUDIO)
            .expect("an audio stream");
        let mut order = Vec::new();
        let mut packets = Vec::new();
        while let Some(packet) = input.read_packet().expect("packet") {
            let audio = usize::try_from(packet.stream_index).ok() == Some(index);
            order.push(audio);
            if audio {
                packets.push((
                    packet.pts,
                    packet.duration,
                    alpha2_ffmpeg_bridge::packet_bytes(&packet).to_vec(),
                ));
            }
        }
        (packets, order)
    };
    let (written, order) = audio_packets(&path);
    let (expected, _) = audio_packets(&reference);
    assert_eq!(exported_audio(&path), exported_audio(&reference));
    assert_eq!(written.len(), expected.len(), "audio packets");
    assert!(
        written == expected,
        "the audio packets differ from a header written at open"
    );
    let switches = order.windows(2).filter(|pair| pair[0] != pair[1]).count();
    assert!(
        switches >= 2,
        "audio and video are interleaved, not one after the other ({switches} switches)"
    );
    fs::remove_file(path).expect("cleanup");
    fs::remove_file(reference).expect("cleanup");
}

#[test]
fn a_deferred_header_that_never_comes_leaves_no_file() {
    let (encoder, _, time_base) =
        in_band_encoder_output("h264-bt709-copy.mp4", ColorMetadata::EXPORT);
    let audio = Some(crate::AudioStreamConfig {
        codec: crate::NativeAudioCodec::Aac,
        sample_rate: 48_000,
        speakers: alpha2_media::SpeakerLayout::STEREO,
        bit_rate: 128_000,
    });
    let mut stages = crate::EncodeStageTimings::default();
    for close in [false, true] {
        let path = output_path(&format!("deferred-no-video-{close}"));
        let _ = fs::remove_file(&path);
        let mut muxer = crate::mux::Muxer::open_deferred(
            &path,
            alpha2_media::Container::Mp4,
            &encoder,
            time_base,
            audio,
        )
        .expect("muxer");
        assert!(
            partial_beside(&path).exists(),
            "the partial file exists from the open"
        );
        muxer
            .write_audio(0, &tone_block(0, 4_800, 48_000), &mut stages)
            .expect("audio");
        if close {
            muxer.finish_audio().expect("finish audio");
            muxer
                .write_ready_audio(true, &mut stages)
                .expect("audio waits");
            let error = muxer
                .close(&alpha2_media::CancelToken::default())
                .expect_err("no video packet");
            assert!(
                matches!(&error, EncodeError::Adapter(message) if message.contains("the encoder produced no parameter sets")),
                "{error:?}"
            );
            drop(muxer);
        } else {
            muxer.abort();
            assert!(
                !partial_beside(&path).exists(),
                "the abort removed the partial file"
            );
            drop(muxer);
        }
        assert!(!partial_beside(&path).exists());
        assert!(!path.exists());
    }
}

/// A copy reads NAL units by their length prefix: Annex B is refused, HEVC's prefix width comes
/// from `hvcC`, and only IDR (not CRA) starts a run.
#[test]
fn a_copy_frames_nal_units_only_as_mp4_describes_them() {
    use crate::passthrough::{is_idr, nal_length_size};
    let mut hvcc = vec![1_u8; 23];
    hvcc[21] = 0b1111_1101; // lengthSizeMinusOne = 1
    assert_eq!(nal_length_size(NativeVideoCodec::Hevc, &hvcc), Ok(2));
    let avcc = [1_u8, 100, 0, 10, 0xff, 0xe1, 0];
    assert_eq!(nal_length_size(NativeVideoCodec::H264, &avcc), Ok(4));
    let annex_b = [0_u8, 0, 0, 1, 0x67, 100, 0, 10];
    for codec in [NativeVideoCodec::H264, NativeVideoCodec::Hevc] {
        let reason = nal_length_size(codec, &annex_b).expect_err("Annex B");
        assert!(reason.contains("not in MP4 form"), "{reason}");
    }
    assert!(nal_length_size(NativeVideoCodec::Mpeg4Part2, &avcc).is_err());
    // HEVC NAL types sit in bits 1-6 of the first header byte: 19 and 20 are IDR, 21 is CRA.
    let unit = |kind: u8| [0_u8, 3, kind << 1, 1, 0xaa];
    assert!(is_idr(NativeVideoCodec::Hevc, 2, &unit(19)));
    assert!(is_idr(NativeVideoCodec::Hevc, 2, &unit(20)));
    assert!(!is_idr(NativeVideoCodec::Hevc, 2, &unit(21)));
    // An IDR slice after an access unit delimiter in the same packet still counts.
    let h264 = [0_u8, 0, 0, 2, 0x09, 0xf0, 0, 0, 0, 2, 0x65, 0x88];
    assert!(is_idr(NativeVideoCodec::H264, 4, &h264));
    assert!(!is_idr(NativeVideoCodec::H264, 4, &h264[..6]));
}

/// The `DefaultDuration` of the one video track of `path`, in nanoseconds (RFC 9559, 5.1.4.1.13).
pub(super) fn stated_picture_length(path: &Path) -> Option<u64> {
    let bytes = fs::read(path).expect("output");
    let at = bytes.windows(3).position(|id| id == [0x23, 0xe3, 0x83])? + 3;
    let size = usize::from(bytes[at] & 0x7f);
    let value = &bytes[at + 1..=at + size];
    Some(
        value
            .iter()
            .fold(0, |sum, byte| sum * 256 + u64::from(*byte)),
    )
}

fn sixteen_pixel_export(container: alpha2_media::Container, rate: FrameRate) -> AvEncodeConfig {
    let mut config = av_config(48_000);
    config.video.container = container;
    config.video.frame_rate = rate;
    if container == alpha2_media::Container::Webm {
        config.video.codec = NativeVideoCodec::Vp9;
        config.video.color = ColorMetadata::EXPORT;
        config.audio_codec = NativeAudioCodec::Opus;
    }
    config
}

#[test]
fn matroska_exports_state_their_frame_rate() {
    use alpha2_media::Container;
    let cancel = CancelToken::default();
    for (container, name) in [(Container::Mkv, "rate.mkv"), (Container::Webm, "rate.webm")] {
        for (num, den, length) in [(144, 1, 6_944_444), (30_000, 1_001, 33_366_666)] {
            let rate = FrameRate::new(num, den).expect("rate");
            for count in [1, 30] {
                let config = sixteen_pixel_export(container, rate);
                let start = |frame| rate.frame_start(frame).expect("a frame");
                let label = format!("{container} {num}/{den} x {count}");

                let path = output_path(&format!("pictures-{name}"));
                let _ = fs::remove_file(&path);
                let mut sink = NativeVideoEncodeSink::create(&path, &config.video).expect("video");
                for frame in 0..count {
                    let picture = rgba_frame(start(frame), [10, 200, 30, 255]);
                    sink.write(EncodeEvent::Video(picture), &cancel)
                        .expect("frame");
                }
                sink.finish(&cancel).expect("finish");
                assert_eq!(stated_picture_length(&path), Some(length), "{label}");
                let end = crate::file_facts(&path, false, &cancel).expect("facts").end;
                let off = end.expect("an end").ticks() - start(count).ticks();
                assert!(off.abs() <= 60, "{label}: {off} ticks");

                let path = output_path(&format!("with-sound-{name}"));
                let _ = fs::remove_file(&path);
                let mut sink = NativeAvEncodeSink::create(&path, &config).expect("both");
                sink.write(EncodeEvent::Audio(tone_block(0, 480, 48_000)), &cancel)
                    .expect("sound");
                for frame in 0..count {
                    let picture = rgba_frame(start(frame), [10, 200, 30, 255]);
                    sink.write(EncodeEvent::Video(picture), &cancel)
                        .expect("frame");
                }
                sink.finish(&cancel).expect("finish");
                assert_eq!(
                    stated_picture_length(&path),
                    Some(length),
                    "{label} with sound"
                );
            }
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "A sample is an f32 under 1."
)]
fn rising_tone(seconds: f64) -> f32 {
    (0.4 * (std::f64::consts::TAU * (200.0 + 800.0 * seconds) * seconds).sin()) as f32
}

#[test]
fn opus_of_a_project_at_any_rate_is_in_time() {
    use alpha2_media::Container;
    const FARTHEST: usize = 400;
    crate::require_pinned_ffmpeg_for_tests();
    if crate::capabilities::audio_encoder(crate::NativeAudioCodec::Opus).is_none() {
        return;
    }
    let cancel = CancelToken::default();
    let expected = (-400..48_400_i32)
        .map(|at| rising_tone(f64::from(at) / 48_000.0))
        .collect::<Vec<_>>();
    let mut off = Vec::new();
    for project_rate in [8_000, 11_025, 16_000, 22_050, 24_000, 44_100, 48_000] {
        for container in [Container::Mp4, Container::Webm, Container::Mkv] {
            let path = output_path(&format!("opus-{project_rate}"))
                .with_extension(container.extensions()[0]);
            let _ = fs::remove_file(&path);
            let mut sink = crate::NativeAudioFileSink::create(
                &path,
                crate::AudioFileConfig {
                    container,
                    codec: crate::AudioFileCodec::Encoded {
                        codec: crate::NativeAudioCodec::Opus,
                        bit_rate: 192_000,
                    },
                    sample_rate: project_rate,
                    speakers: alpha2_media::SpeakerLayout::STEREO,
                },
            )
            .expect("sink");
            let plane = (0..project_rate)
                .map(|sample| rising_tone(f64::from(sample) / f64::from(project_rate)))
                .collect::<Vec<_>>();
            sink.write_audio(
                &AudioBlock {
                    start_sample: 0,
                    sample_rate: project_rate,
                    speakers: alpha2_media::SpeakerLayout::STEREO,
                    channels: vec![plane.clone(), plane],
                },
                &cancel,
            )
            .expect("sound");
            sink.seal(&cancel).expect("seal");
            sink.publish(&cancel).expect("publish");

            let input = crate::decode::open_input(
                &alpha2_host_media::remote::SourceLocation::from(path.as_path()),
            )
            .expect("input");
            let coded_rate = input.streams()[0].codecpar().sample_rate;
            let time_base = input.streams()[0].time_base;
            drop(input);
            let mut decoder = NativeAudioDecoder::open(&path, 48_000).expect("open");
            let mut heard = vec![0.0_f32; 48_000];
            while let DecodeEvent::Audio(block) = decoder.decode_next(&cancel).expect("decode") {
                for (at, sample) in (block.start_sample..).zip(&block.channels[0]) {
                    if let Some(slot) = usize::try_from(at).ok().and_then(|at| heard.get_mut(at)) {
                        *slot = *sample;
                    }
                }
            }
            drop(decoder);
            fs::remove_file(&path).expect("cleanup");
            let error_at = |lag: usize| {
                (4_800..43_200)
                    .step_by(31)
                    .map(|at| (heard[at] - expected[at + 2 * FARTHEST - lag]).powi(2))
                    .sum::<f32>()
            };
            let best = (0..=2 * FARTHEST)
                .min_by(|a, b| error_at(*a).total_cmp(&error_at(*b)))
                .expect("lags");
            let late = i64::try_from(best).expect("small") - 400;
            let base_is_coded_rate = container != Container::Mp4 || time_base.den == 48_000;
            if !(0..=1).contains(&late) || coded_rate != 48_000 || !base_is_coded_rate {
                off.push((project_rate, container, late, coded_rate, time_base.den));
            }
        }
    }
    assert!(off.is_empty(), "{off:?}");
}
