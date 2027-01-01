//! The backend conformance suite on `MediaCodec`, run on a device or emulator with the corpus
//! copied to `ALPHA2_TESTS_DIR`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use alpha2_backend_conformance::{ContainerBackend, conformance_tests};
use alpha2_container::{Packet, TrackInfo};
use alpha2_host_media::audio_stream::WithPcm;
use alpha2_host_media::video_stream::{
    BackendError, BackendImage, BackendKind, DecodePreference, Poll, Submit, VideoBackends,
    VideoDecodeBackend,
};

use crate::codec::{Codec, api_level};
use crate::{AndroidAudio, MediaCodecVideo, VideoOutput};

fn refuses(name: &str) -> Option<&'static str> {
    if name.starts_with("audio-dts") {
        return Some("no mobile platform decodes DTS");
    }
    match name.rsplit('.').next().unwrap_or_default() {
        "ts" | "avi" => return Some("the container layer reads no MPEG-TS or AVI"),
        _ => {}
    }
    // H.264 High 4:4:4 Predictive: some decoders refuse it when configured, others take it and
    // refuse its first picture, so only decoding that picture tells.
    if matches!(name, "hdr-pq.mp4" | "hdr-pq-topleft.mp4") {
        return (!first_picture_decodes(name)).then_some("no decoder here decodes its profile");
    }
    if name == "vp9-pq-vpcc.mp4" {
        return (api_level() < 33).then_some("10-bit output needs Android 13");
    }
    // What a device decodes depends on it: the API 29 emulator has no AV1 or AC-3 decoder and
    // only the software MPEG-4 decoder, which reads Simple Profile.
    let (mime, hardware) = match name {
        "av1.mp4" | "av1-colocated.mp4" | "av1-bt601-full-untagged.mp4" | "av1-pq-untagged.mp4" => {
            ("video/av01", false)
        }
        "audio-ac3-5.1.mp4" | "audio-ac3-5.1-stereo-entry.mp4" => ("audio/ac3", false),
        "audio-eac3-5.0.mp4" | "audio-eac3-mono-stereo-entry.mp4" => ("audio/eac3", false),
        "cfr-bt709-limited.mp4" | "long-gop.mp4" => ("video/mp4v-es", true),
        _ => return None,
    };
    let decodes = if hardware {
        has_hardware_decoder(mime)
    } else {
        Codec::decoder_for(mime).is_ok()
    };
    (!decodes).then_some("this device has no decoder for it")
}

fn has_hardware_decoder(mime: &str) -> bool {
    Codec::decoder_for(mime).is_ok_and(|codec| !codec.is_software())
}

/// Whether the suite's sessions decode the first picture of fixture `name`.
fn first_picture_decodes(name: &str) -> bool {
    use alpha2_backend_conformance::Backend as _;
    use alpha2_media::{CancelToken, DecodeEvent};

    mediacodec()
        .open_video(&alpha2_backend_conformance::corpus(name))
        .is_ok_and(|mut decoder| {
            matches!(
                decoder.decode_next(&CancelToken::default()),
                Ok(DecodeEvent::Video(_))
            )
        })
}

/// The suite's video sessions. The emulator's Codec2 host-backed decoders (`c2.goldfish`) keep
/// the left columns of a picture whose stream crops columns off the left, and nothing in their
/// output format tells it apart from a correct crop, so those sessions decode in software here.
///
/// The API 29 emulator's `OMX.android.goldfish` decoder keeps those columns too, and so gives
/// pictures larger than the size it was configured with. When the stream also reorders pictures,
/// it stamps the first two with the time of the second.
#[derive(Clone, Copy, Debug, Default)]
struct SuiteVideo;

fn is_cropped_at_the_left_and_reordered(track: &TrackInfo) -> bool {
    use alpha2_container::VideoCodec;
    use alpha2_container::parameter_sets::{ParameterSetCodec, leading_crop};

    track.video.as_ref().is_some_and(|video| {
        video.codec == VideoCodec::H264
            && video.reorder_depth != Some(0)
            && leading_crop(ParameterSetCodec::H264, &video.codec_private)
                .is_some_and(|(left, _)| left > 0)
    })
}

impl VideoBackends for SuiteVideo {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        let session = MediaCodecVideo::open(track, kind, VideoOutput::ByteBuffers)?;
        if session.component().starts_with("c2.goldfish.") {
            return Err(BackendError::Unsupported(format!(
                "{} crops leading columns off the wrong edge",
                session.component()
            )));
        }
        if session.component().starts_with("OMX.android.goldfish.")
            && is_cropped_at_the_left_and_reordered(track)
        {
            return Err(BackendError::Unsupported(format!(
                "{} gives the first picture the time of the second",
                session.component()
            )));
        }
        Ok(Box::new(session))
    }
}

struct OnlyKind(BackendKind);

impl VideoBackends for OnlyKind {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        if kind != self.0 {
            return Err(BackendError::Unsupported(format!("not {:?}", self.0)));
        }
        Ok(Box::new(MediaCodecVideo::open(
            track,
            kind,
            VideoOutput::ByteBuffers,
        )?))
    }
}

#[test]
fn ten_bit_h264_is_refused_or_decoded_to_ten_bits() {
    use alpha2_host_media::video_stream::{StreamOptions, VideoStream};
    use alpha2_media::{CancelToken, DecodeEvent, Decoder as _, PixelFormat};

    let high10_and_high444_predictive = ["h264-high10.mp4", "hdr-pq.mp4"];
    for name in high10_and_high444_predictive {
        for kind in [BackendKind::Hardware, BackendKind::Software] {
            let path = alpha2_backend_conformance::corpus(name);
            let Ok(mut stream) =
                VideoStream::open_file(&path, Arc::new(OnlyKind(kind)), StreamOptions::default())
            else {
                continue;
            };
            if let Ok(DecodeEvent::Video(frame)) = stream.decode_next(&CancelToken::default()) {
                let depth = match frame.pixel_format {
                    PixelFormat::Yuv(format) => format.bit_depth,
                    other => panic!("{name} {kind:?}: {other:?}"),
                };
                assert_eq!(depth, 10, "{name} {kind:?}");
            }
        }
    }
}

fn mediacodec() -> ContainerBackend {
    // The platform software audio decoders compute in 16-bit fixed point: resumed after a seek,
    // their last bits differ from a straight decode by a few steps (each 1/32768).
    ContainerBackend::new(
        "mediacodec",
        Arc::new(SuiteVideo),
        Arc::new(WithPcm(AndroidAudio)),
        refuses,
    )
    .with_resumed_audio_tolerance(4.0 / 32_768.0)
}

conformance_tests!(mediacodec());
alpha2_reader_conformance::reader_conformance_tests!(mediacodec());

#[test]
fn a_crop_that_begins_midway_starts_with_its_picture_on_each_kind_of_decoder() {
    let video: Arc<dyn VideoBackends> = Arc::new(SuiteVideo);
    // `MediaCodec` may hand over a copy that starts at the first coded sample of a picture cropped
    // at its left or top and is only as large as the visible part, so its end is missing. The
    // session refuses it, and software takes over.
    if let Err(failures) =
        alpha2_backend_conformance::a_crop_that_begins_midway_on_each_kind_of_decoder(
            &video,
            &[DecodePreference::Auto, DecodePreference::Software],
        )
    {
        panic!("{failures}");
    }
}

#[derive(Debug)]
struct InputBuffers {
    component: String,
    largest_packet: usize,
    capacity: usize,
    raw_picture: usize,
}

fn input_buffers(name: &str, kind: BackendKind) -> InputBuffers {
    let mut reader = alpha2_container::open(&alpha2_backend_conformance::corpus(name)).expect(name);
    let track = reader
        .tracks()
        .iter()
        .find(|track| track.video.is_some())
        .cloned()
        .expect(name);
    let mut largest_packet = 0;
    while let Some(packet) = reader.next_packet(track.id).expect(name) {
        largest_packet = largest_packet.max(packet.data.len());
    }
    let mut session = MediaCodecVideo::open(&track, kind, VideoOutput::ByteBuffers).expect(name);
    let capacity = session.input_capacity().expect(name).expect(name);
    let video = track.video.expect(name);
    InputBuffers {
        component: session.component().to_owned(),
        largest_packet,
        capacity,
        raw_picture: video.width as usize * video.height as usize * 3 / 2,
    }
}

fn times_and_hashes_around_damaged_packets(
    name: &str,
    kind: BackendKind,
    damaged: usize,
) -> Option<Vec<(i64, u64)>> {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};

    let mut reader = alpha2_container::open(&alpha2_backend_conformance::corpus(name)).expect(name);
    let track = reader.tracks()[0].clone();
    let mut session = match MediaCodecVideo::open(&track, kind, VideoOutput::ByteBuffers) {
        Ok(session) => session,
        Err(BackendError::Unsupported(_)) if kind == BackendKind::Hardware => return None,
        Err(error) => panic!("{name}: {error}"),
    };
    let mut pictures = Vec::new();
    let take = |session: &mut MediaCodecVideo, pictures: &mut Vec<(i64, u64)>| loop {
        match session.receive(true).expect(name) {
            Poll::Frame(frame) => {
                let BackendImage::Cpu { planes, .. } = frame.image else {
                    panic!("byte buffers");
                };
                let mut hasher = DefaultHasher::new();
                if kind == BackendKind::Software {
                    for plane in &planes {
                        plane.bytes.hash(&mut hasher);
                    }
                }
                pictures.push((frame.pts, hasher.finish()));
            }
            Poll::Pending => return false,
            Poll::Drained => return true,
        }
    };
    let mut left = damaged;
    let until = Instant::now() + Duration::from_secs(20);
    while let Some(packet) = reader.next_packet(track.id).expect(name) {
        while left > 0 && !pictures.is_empty() {
            let mut data = packet.data.to_vec();
            data[..4].copy_from_slice(&0x00ff_ffff_u32.to_be_bytes());
            let broken = Packet {
                data: data.into(),
                ..packet.clone()
            };
            let answer = session.submit(&broken);
            assert!(
                matches!(answer, Err(BackendError::Corrupt(_))),
                "{name} {kind:?}, damaged packet {} of {damaged}: {answer:?}",
                damaged - left + 1
            );
            left -= 1;
        }
        while session.submit(&packet).expect(name) == Submit::Busy {
            take(&mut session, &mut pictures);
            assert!(Instant::now() < until, "{name} {kind:?} takes no input");
        }
        take(&mut session, &mut pictures);
    }
    session.finish_input().expect(name);
    while !take(&mut session, &mut pictures) {
        assert!(Instant::now() < until, "{name} {kind:?} does not end");
    }
    Some(pictures)
}

#[test]
fn damaged_packets_hold_no_input_buffer() {
    let name = "h264-bt709-copy.mp4";
    for kind in [BackendKind::Hardware, BackendKind::Software] {
        let Some(clean) = times_and_hashes_around_damaged_packets(name, kind, 0) else {
            continue;
        };
        assert_eq!(clean.len(), 60, "{kind:?}");
        assert_eq!(
            times_and_hashes_around_damaged_packets(name, kind, 64),
            Some(clean),
            "{kind:?}"
        );
    }
}

#[test]
fn input_buffers_follow_the_largest_packet() {
    for name in ["h264-long-gop.mp4", "h264-4k-long-gop.mp4"] {
        let made = input_buffers(name, BackendKind::Software);
        assert!(made.capacity >= made.largest_packet, "{name}: {made:?}");
    }
    let name = "h264-4k-long-gop.mp4";
    let made = input_buffers(name, BackendKind::Hardware);
    eprintln!("{name}: {made:?}");
    // Android raises an OMX component's own buffer size to `max-input-size` and never lowers it.
    let most = if made.component.starts_with("OMX.") {
        made.raw_picture
    } else {
        made.raw_picture - 1
    };
    assert!(
        (made.largest_packet..=most).contains(&made.capacity),
        "{name}: {made:?}"
    );
}

mod encode {
    //! Exports a synthetic clip through the encoders into MP4 or `WebM` and reads it back.

    use std::sync::Arc;

    use alpha2_container::{Mp4Flavor, Mp4Writer, TrackKind};
    use alpha2_host_media::audio_stream::{AudioStream, WithPcm};
    use alpha2_host_media::encode::{
        AudioEncodeConfig, AudioEncoders, EncodeSink, PlaneBuffer, SoundLane, VideoEncodeConfig,
        VideoEncoders,
    };
    use alpha2_host_media::video_stream::{StreamOptions, VideoStream};
    use alpha2_media::{
        AudioBlock, AudioBlockSink, AudioCodec, BitrateMode, CancelToken, ColorMetadata,
        DecodeEvent, Decoder, PixelLayout, SpeakerLayout, VideoCodec, VideoRateControl,
    };
    use alpha2_test_support::{Capability, skip};
    use alpha2_time::FrameRate;

    use super::SuiteVideo;
    use crate::{AndroidAudio, AndroidAudioEncoders, AndroidVideoEncoders};

    const WIDTH: u32 = 320;
    const HEIGHT: u32 = 240;
    const FRAMES: u64 = 30;

    /// Frame `index`: flat luma `16 + 6 * index`, neutral chroma.
    fn planes(index: u64) -> Vec<PlaneBuffer> {
        let luma = u8::try_from(16 + 6 * index).expect("small");
        [
            (WIDTH, HEIGHT, luma),
            (WIDTH / 2, HEIGHT / 2, 128),
            (WIDTH / 2, HEIGHT / 2, 128),
        ]
        .into_iter()
        .map(|(width, height, value)| PlaneBuffer {
            bytes: vec![value; (width * height) as usize],
            stride: width as usize,
            width,
            height,
        })
        .collect()
    }

    /// One second of a 440 Hz tone at 0.25 in both channels, in blocks of 1000.
    fn tone(sound: &mut SoundLane) {
        let cancel = CancelToken::default();
        for block in 0..48 {
            let start = block * 1000;
            let samples = (start..start + 1000)
                .map(|n| {
                    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                    let value = (std::f64::consts::TAU * 440.0 * n as f64 / 48_000.0).sin() as f32;
                    0.25 * value
                })
                .collect::<Vec<_>>();
            sound
                .write_audio(
                    &AudioBlock {
                        start_sample: start,
                        sample_rate: 48_000,
                        speakers: SpeakerLayout::STEREO,
                        channels: vec![samples.clone(), samples],
                    },
                    &cancel,
                )
                .expect("audio");
        }
        sound.finish_audio(&cancel).expect("the end of the sound");
    }

    /// Whether this device encodes `video`, recording the skip of `capability` where it does not.
    fn encodes(video: VideoCodec, capability: Capability) -> bool {
        let available = AndroidVideoEncoders.available_codecs();
        if available.contains(&video) {
            return true;
        }
        skip!(
            capability,
            "no {video:?} encoder here (this device encodes {available:?})"
        );
        false
    }

    /// Exports the clip into `name`, `WebM` when `webm`, else MP4, and names the encoders used.
    fn export(
        name: &str,
        video: VideoCodec,
        audio: AudioCodec,
        webm: bool,
    ) -> (std::path::PathBuf, String) {
        let rate = FrameRate::new(30, 1).expect("rate");
        let config = VideoEncodeConfig {
            codec: video,
            width: WIDTH,
            height: HEIGHT,
            frame_rate: rate,
            layout: PixelLayout::YUV420P,
            rate: VideoRateControl {
                bitrate: 2_000_000,
                mode: BitrateMode::Variable,
                quantizer: None,
            },
            color: ColorMetadata::EXPORT,
            keyframe_interval: 10,
            software: false,
        };
        let encoder = AndroidVideoEncoders.open(&config).unwrap_or_else(|error| {
            panic!("{name}: the {video:?} encoder listed refuses: {error}")
        });
        let audio_config = AudioEncodeConfig {
            codec: audio,
            project_rate: 48_000,
            speakers: SpeakerLayout::STEREO,
            bitrate: 128_000,
        };
        let audio_encoder = AndroidAudioEncoders
            .open(&audio_config)
            .unwrap_or_else(|error| panic!("{name}: no {audio:?} encoder: {error}"));
        let encoders = format!(
            "{} (hardware {}), {}",
            encoder.name(),
            encoder.hardware(),
            audio_encoder.name()
        );
        eprintln!("{name}: {encoders}");
        let path = std::env::temp_dir().join(name);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .expect("output");
        let writer: Box<dyn alpha2_container::ContainerWriter> = if webm {
            Box::new(alpha2_container::MatroskaWriter::create(
                file,
                alpha2_container::MatroskaFlavor::WebM,
            ))
        } else {
            Box::new(Mp4Writer::create(file, Mp4Flavor::Mp4))
        };
        let (mut sink, sound) = EncodeSink::new(
            writer,
            encoder,
            config,
            Some((audio_encoder, audio_config)),
            alpha2_media::CancelToken::default(),
        );
        for index in 0..FRAMES {
            sink.write_frame(index, &planes(index)).expect("frame");
        }
        tone(&mut sound.expect("a sound lane"));
        sink.finish().expect("finish");
        (path, encoders)
    }

    fn stream_difference(first: &std::path::Path, second: &std::path::Path) -> Option<String> {
        let open = |path: &std::path::Path| {
            alpha2_container::open(path).map_err(|error| format!("{}: {error}", path.display()))
        };
        let (mut first, mut second) = match (open(first), open(second)) {
            (Ok(first), Ok(second)) => (first, second),
            (Err(error), _) | (_, Err(error)) => return Some(error),
        };
        let tracks = first.tracks().to_vec();
        if tracks != second.tracks() {
            return Some(format!("tracks {tracks:?} vs {:?}", second.tracks()));
        }
        for track in tracks {
            for index in 0.. {
                let packets = match (first.next_packet(track.id), second.next_packet(track.id)) {
                    (Ok(a), Ok(b)) => (a, b),
                    (Err(error), _) | (_, Err(error)) => {
                        return Some(format!("{:?} packet {index}: {error}", track.kind));
                    }
                };
                let (a, b) = match packets {
                    (None, None) => break,
                    (Some(a), Some(b)) if a == b => continue,
                    (a, b) => (a, b),
                };
                let byte = a
                    .as_ref()
                    .zip(b.as_ref())
                    .and_then(|(a, b)| a.data.iter().zip(&b.data).position(|(x, y)| x != y));
                let describe = |packet: Option<alpha2_container::Packet>| {
                    packet.map(|p| (p.pts, p.dts, p.duration, p.keyframe, p.data.len()))
                };
                return Some(format!(
                    "{:?} packet {index}: (pts, dts, duration, keyframe, bytes) {:?} vs {:?}, \
                     first different byte {byte:?}",
                    track.kind,
                    describe(a),
                    describe(b)
                ));
            }
        }
        None
    }

    fn check(path: &std::path::Path) {
        let reader = alpha2_container::open(path).expect("reads back");
        let kinds = reader
            .tracks()
            .iter()
            .map(|track| track.kind)
            .collect::<Vec<_>>();
        assert_eq!(kinds, [TrackKind::Video, TrackKind::Audio]);
        drop(reader);
        let cancel = CancelToken::default();
        let mut video =
            VideoStream::open_file(path, Arc::new(SuiteVideo), StreamOptions::default())
                .expect("video");
        let mut lumas = Vec::new();
        while let Ok(DecodeEvent::Video(frame)) = video.decode_next(&cancel) {
            let plane = &frame.planes[0];
            let middle = (plane.height / 2 * plane.stride + plane.width / 2) as usize;
            lumas.push((frame.pts.ticks(), plane.bytes[middle]));
        }
        assert_eq!(lumas.len() as u64, FRAMES, "{lumas:?}");
        for (index, (_, luma)) in lumas.iter().enumerate() {
            let expected = 16 + 6 * index;
            // A flat frame at 2 Mbit/s comes back within the encoder's rounding of its value.
            assert!(
                usize::from(*luma).abs_diff(expected) <= 3,
                "frame {index}: {luma}"
            );
        }
        let mut sound = AudioStream::open_file(
            path,
            std::sync::Arc::new(WithPcm(AndroidAudio)),
            48_000,
            None,
            alpha2_host_media::DecodePolicy::default(),
        )
        .expect("audio");
        let mut samples = Vec::new();
        let mut first = None;
        while let Ok(DecodeEvent::Audio(block)) = sound.decode_next(&cancel) {
            first.get_or_insert(block.start_sample);
            samples.extend_from_slice(&block.channels[0]);
        }
        assert_eq!(first, Some(0), "audio starts at zero");
        // Every written sample, and at most the rest of the last frame where a reader keeps the
        // frame whole.
        assert!(
            (48_000..48_000 + 1024).contains(&samples.len()),
            "{} samples",
            samples.len()
        );
        // The tone is where it was written: the coding error at 128 kbit/s stays under 0.05,
        // while a shift of 4 samples alone reaches 0.058 (0.0144 per sample at 440 Hz).
        let offset = (1000..1100)
            .map(|at| {
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let expected =
                    0.25 * (std::f64::consts::TAU * 440.0 * at as f64 / 48_000.0).sin() as f32;
                (samples[at] - expected).abs()
            })
            .fold(0.0_f32, f32::max);
        assert!(offset < 0.05, "the tone is shifted: {offset}");
    }

    #[test]
    fn h264_and_aac_export_reads_back_frame_for_frame() {
        let (path, encoders) = export("a2-h264-aac.mp4", VideoCodec::H264, AudioCodec::Aac, false);
        check(&path);
        let (again, encoders_again) = export(
            "a2-h264-aac-2.mp4",
            VideoCodec::H264,
            AudioCodec::Aac,
            false,
        );
        let same = std::fs::read(&path).ok() == std::fs::read(&again).ok();
        let difference = (!same).then(|| {
            stream_difference(&path, &again)
                .unwrap_or_else(|| "the elementary streams match, the container differs".into())
        });
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(again);
        assert!(
            difference.is_none(),
            "a repeated export on the same device differs ({encoders}, then {encoders_again}): {}",
            difference.unwrap_or_default()
        );
    }

    #[test]
    fn vp9_and_av1_with_opus_export_to_webm_where_the_device_has_them() {
        for (video, capability, name) in [
            (
                VideoCodec::Vp9,
                Capability::MediacodecEncodeVp9,
                "a2-vp9-opus.webm",
            ),
            (
                VideoCodec::Av1,
                Capability::MediacodecEncodeAv1,
                "a2-av1-opus.webm",
            ),
        ] {
            if encodes(video, capability) {
                let (path, _) = export(name, video, AudioCodec::Opus, true);
                check(&path);
                let _ = std::fs::remove_file(path);
            }
        }
    }

    #[test]
    fn hevc_and_opus_export_reads_back_where_the_device_has_them() {
        if encodes(VideoCodec::Hevc, Capability::MediacodecEncodeHevc) {
            let (path, _) = export(
                "a2-hevc-opus.mp4",
                VideoCodec::Hevc,
                AudioCodec::Opus,
                false,
            );
            check(&path);
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn every_listed_audio_encoder_opens() {
        let available = AndroidAudioEncoders.available_codecs();
        assert!(available.contains(&AudioCodec::Aac), "{available:?}");
        for codec in available {
            let config = AudioEncodeConfig {
                codec,
                project_rate: 48_000,
                speakers: SpeakerLayout::STEREO,
                bitrate: 128_000,
            };
            AndroidAudioEncoders
                .open(&config)
                .unwrap_or_else(|error| panic!("{codec:?}: {error}"));
        }
    }
}

#[test]
fn he_aac_v2_files_decode_to_their_stereo_pair() {
    use alpha2_host_media::audio_stream::AudioStream;
    use alpha2_media::{CancelToken, DecodeEvent, Decoder as _};
    let decode = |name: &str| {
        AudioStream::open_file(
            &alpha2_backend_conformance::corpus(name),
            std::sync::Arc::new(WithPcm(AndroidAudio)),
            48_000,
            None,
            alpha2_host_media::DecodePolicy::default(),
        )
        .map_err(|error| error.to_string())
        .and_then(|mut stream| {
            let channels = stream.speakers().speakers().len();
            let mut frames = 0;
            loop {
                match stream.decode_next(&CancelToken::default()) {
                    Ok(DecodeEvent::Audio(block)) => frames += block.frames(),
                    Ok(_) => break Ok((channels, frames)),
                    Err(error) => break Err(error.to_string()),
                }
            }
        })
    };
    let outcomes = [
        "audio-he-aac-v2.m4a",
        "audio-he-aac-v2.aac",
        "audio-adts.aac",
    ]
    .map(|name| (name, decode(name)));
    println!("(file, decoded channels and frames): {outcomes:?}");
    assert!(
        matches!(outcomes[0].1, Ok((2, frames)) if frames > 48_000)
            && matches!(outcomes[1].1, Ok((2, frames)) if frames > 48_000)
            && matches!(outcomes[2].1, Ok((1, frames)) if frames > 15_000),
        "(file, decoded channels and frames): {outcomes:#?}"
    );
}

#[allow(clippy::cast_precision_loss)]
fn tone_offset(samples: &[f32], begins: i64, frequency: f64, rate: u32) -> f64 {
    let step = std::f64::consts::TAU * frequency / f64::from(rate);
    let window = rate as usize / 10..rate as usize * 3 / 10;
    let (mut sine, mut cosine) = (0.0, 0.0);
    for (index, sample) in samples
        .iter()
        .enumerate()
        .take(window.end)
        .skip(window.start)
    {
        let angle = step * (begins as f64 + index as f64);
        sine += f64::from(*sample) * angle.sin();
        cosine += f64::from(*sample) * angle.cos();
    }
    -cosine.atan2(sine) / step
}

#[test]
fn mp3_tones_keep_their_timing() {
    use alpha2_host_media::audio_stream::AudioStream;
    use alpha2_media::{CancelToken, DecodeEvent, Decoder as _, Speaker};
    use alpha2_time::{MediaTime, TICKS_PER_SECOND};
    let cancel = CancelToken::default();
    let mut wrong = Vec::new();
    for (name, speaker, frequency, rate) in [
        ("audio-mp3-lame.mp3", Speaker::FrontCenter, 440.0, 44_100),
        ("audio-aac-5.1.mp4", Speaker::FrontLeft, 300.0, 48_000),
        ("audio-flac-4.0.flac", Speaker::FrontLeft, 300.0, 48_000),
        ("audio-opus-5.1.ogg", Speaker::FrontLeft, 300.0, 48_000),
    ] {
        let mut stream = AudioStream::open_file(
            &alpha2_backend_conformance::corpus(name),
            std::sync::Arc::new(WithPcm(AndroidAudio)),
            rate,
            None,
            alpha2_host_media::DecodePolicy::default(),
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        let channel = stream
            .speakers()
            .speakers()
            .iter()
            .position(|named| *named == speaker)
            .expect("speaker");
        let mut first = None;
        let mut samples = Vec::new();
        while let DecodeEvent::Audio(block) = stream
            .decode_next(&cancel)
            .unwrap_or_else(|error| panic!("{name}: {error}"))
        {
            first.get_or_insert(block.start_sample);
            samples.extend_from_slice(&block.channels[channel]);
        }
        let offset = tone_offset(&samples, 0, frequency, rate);
        let target = MediaTime::from_ticks(TICKS_PER_SECOND * 15 / 100);
        let mut next = stream.seek(target, &cancel).map(Some);
        let (mut begins, mut later) = (None, Vec::new());
        while let Some(block) = next.unwrap_or_else(|error| panic!("{name}: {error}")) {
            begins.get_or_insert(block.start_sample);
            later.extend_from_slice(&block.channels[channel]);
            next = stream.next_block(&cancel);
        }
        let from = begins.unwrap_or(0) - first.unwrap_or(0);
        let sought = tone_offset(&later, from, frequency, rate);
        if offset.abs() > 1.0 || sought.abs() > 1.0 {
            wrong.push(format!(
                "{name}: {offset:.2} samples late, {sought:.2} after a seek"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_crop_that_begins_midway_reaches_hardware_surfaces() {
    use alpha2_host_media::video_stream::{DecodePreference, StreamOptions, VideoStream};
    use alpha2_media::CancelToken;

    let mut wrong = Vec::new();
    for (name, mime) in [
        ("h264-two-parts-crop-in-band.mp4", "video/avc"),
        ("hevc-two-parts-crop-in-band.mp4", "video/hevc"),
    ] {
        if !has_hardware_decoder(mime) {
            println!("{name}: no hardware decoder");
            continue;
        }
        let mut stream = VideoStream::open_file(
            &alpha2_backend_conformance::corpus(name),
            Arc::new(crate::AndroidVideo {
                output: VideoOutput::Surfaces { ten_bit: true },
            }),
            StreamOptions {
                preference: DecodePreference::Hardware,
                ..StreamOptions::default()
            },
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        let cancel = CancelToken::default();
        let windows = std::iter::from_fn(|| {
            let frame = stream
                .next(&cancel)
                .unwrap_or_else(|error| panic!("{name}: {error}"))?;
            Some(frame.facts.visible_rect)
        })
        .collect::<Vec<_>>();
        println!("{name}: {:?}", stream.decoder_report());
        let (before, after) = windows.split_at(windows.len().min(30));
        println!("{name}: {:?} then {:?}", before.first(), after.first());
        let right = |windows: &[alpha2_media::Rect], size| {
            let sizes = windows.iter().map(|window| (window.width, window.height));
            sizes.filter(|shown| *shown == size).count()
        };
        if (right(before, (320, 192)), right(after, (312, 192))) != (30, 30) {
            wrong.push((name, before.first().copied(), after.first().copied()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
