//! What a proxy takes from its original, with corpus files standing in for encoded pictures.

use alpha2_host_media::remote::SourceLocation;

use super::*;
use crate::{ProxyAudioStream, ProxyMux, ProxyOriginal, ProxySound};

fn original(name: &str) -> (SourceLocation, ProxyOriginal) {
    read_original(&corpus(name))
}

fn read_original(path: &Path) -> (SourceLocation, ProxyOriginal) {
    let source = SourceLocation::from(path);
    let cancel = CancelToken::default();
    let facts = crate::file_facts(source.clone(), false, &cancel).expect("facts");
    let original = ProxyOriginal::read(&source, &facts, &cancel).expect("original");
    (source, original)
}

fn mux(
    pictures: &str,
    of: &str,
    sound: ProxySound,
    output: &Path,
) -> Result<crate::ProxyMuxReport, crate::CopyError> {
    mux_file(pictures, &corpus(of), sound, output)
}

fn mux_file(
    pictures: &str,
    of: &Path,
    sound: ProxySound,
    output: &Path,
) -> Result<crate::ProxyMuxReport, crate::CopyError> {
    let (source, original) = read_original(of);
    let claimed = crate::PartialOutput::claim(
        &crate::OutputTarget::replacing(output),
        crate::SeekNeed::Required,
    )
    .expect("claim");
    crate::mux_proxy(
        &ProxyMux {
            pictures: &corpus(pictures),
            frame_rate: FrameRate::new(30, 1).expect("rate"),
            source: &source,
            original: &original,
            sound,
            decode_policy: crate::DecodePolicy::default(),
        },
        claimed,
        &CancelToken::default(),
    )
}

pub(super) fn shown_at(path: &Path) -> Vec<i64> {
    let mut decoder = NativeDecoder::open(path).expect("open");
    let mut times = Vec::new();
    loop {
        match decoder
            .decode_next(&CancelToken::default())
            .expect("decode")
        {
            DecodeEvent::Video(frame) => times.push(frame.pts.ticks()),
            DecodeEvent::EndOfStream => return times,
            _ => {}
        }
    }
}

#[test]
fn picture_times_are_the_ones_the_decoder_gives() {
    for name in [
        "frame-rounding-vfr-90000.mp4",
        "frame-rounding-vfr-ms.mkv",
        "frame-rounding-60.webm",
        "frame-rounding-late.mkv",
        "late-video.mp4",
        "h264-two-edits.mp4",
        "h264-open-gop.mp4",
        "h264-bt709-copy.ts",
        "odd-dimensions.avi",
    ] {
        let (_, original) = original(name);
        let times = original
            .picture_times()
            .iter()
            .map(|time| time.ticks())
            .collect::<Vec<_>>();
        assert_eq!(times, shown_at(&corpus(name)), "{name}");
    }
}

#[test]
fn a_proxy_takes_rounded_picture_times_as_its_original_shows_them() {
    let directory = alpha2_test_support::scratch_dir("proxy-rounded-times");
    let output = directory.join("proxy.mp4");
    let of = "frame-rounding-60.webm";
    mux("h264-bt709-copy.mp4", of, ProxySound::CopyOrEncode, &output).expect("a proxy");
    let every_60th = (0..60).map(|frame| frame * 2_000).collect::<Vec<_>>();
    assert_eq!(shown_at(&corpus(of)), every_60th);
    assert_eq!(shown_at(&output), every_60th);
}

#[test]
fn the_mean_rate_is_the_one_the_original_is_probed_at() {
    for (name, rate) in [
        ("h264-bt709-copy.mp4", (30, 1)),
        ("frame-rounding-2997-remux.mp4", (30_000, 1_001)),
        ("frame-rounding-23976.mkv", (24_000, 1_001)),
    ] {
        let (_, original) = original(name);
        assert_eq!(
            Some(original.mean_rate()),
            FrameRate::new(rate.0, rate.1).ok(),
            "{name}"
        );
    }
}

#[test]
fn evenly_timed_pictures_take_the_times_of_the_original() {
    let directory = alpha2_test_support::scratch_dir("proxy-times");
    let output = directory.join("proxy.mp4");
    let of = "frame-rounding-vfr-90000.mp4";
    let report = mux("h264-bt709-copy.mp4", of, ProxySound::CopyOrEncode, &output)
        .expect("a proxy of 60 pictures");
    assert_eq!(report.audio, []);
    assert_eq!(shown_at(&output), shown_at(&corpus(of)));
    let end = |path: &Path| {
        crate::file_facts(path.to_path_buf(), false, &CancelToken::default())
            .expect("facts")
            .end
            .expect("an end")
            .ticks()
    };
    let millisecond = alpha2_time::TICKS_PER_SECOND / 1_000;
    let (written, read) = (end(&output), end(&corpus(of)));
    assert!(
        written.abs_diff(read) < millisecond.unsigned_abs(),
        "{written} is not {read}"
    );
}

#[test]
fn the_sound_is_copied_encoded_or_left_out() {
    let directory = alpha2_test_support::scratch_dir("proxy-sound");
    let output = directory.join("proxy.mp4");
    for (sound, codec, copied) in [
        (ProxySound::CopyOrEncode, Some("aac"), true),
        (ProxySound::Encode, Some("aac"), false),
        (ProxySound::Discard, None, false),
    ] {
        let name = "h264-bt709-copy.mp4";
        let report = mux(name, name, sound, &output).expect("a proxy");
        assert_eq!(
            report.audio,
            codec
                .map(|codec| ProxyAudioStream { codec, copied })
                .into_iter()
                .collect::<Vec<_>>(),
            "{sound:?}"
        );
        let facts =
            crate::file_facts(output.clone(), false, &CancelToken::default()).expect("facts");
        let written = facts.probe.selected_audio_stream();
        assert_eq!(
            written.map(|audio| (audio.sample_rate, audio.codec.as_str())),
            codec.map(|codec| (Some(48_000), codec)),
            "{sound:?}"
        );
    }
}

#[test]
fn sound_joined_from_two_parts_is_encoded() {
    let source = super::copies::source_with_sound_of_two_parts("proxy-two-parts");
    let output = output_path("proxy-of-two-parts");
    let report = mux_file(
        "h264-bt709-copy.mp4",
        &source,
        ProxySound::CopyOrEncode,
        &output,
    )
    .expect("proxy");
    assert_eq!(
        report.audio,
        [ProxyAudioStream {
            codec: "aac",
            copied: false
        }]
    );
}

type SoundTrackFacts = (Option<String>, Option<String>, bool, Vec<Vec<u8>>);

fn sound_tracks(path: &Path) -> Vec<SoundTrackFacts> {
    let mut input = crate::decode::open_input(&SourceLocation::from(path)).expect("input");
    let mut tracks = input
        .streams()
        .iter()
        .filter(|stream| stream.codecpar().codec_type == ffi::AVMEDIA_TYPE_AUDIO)
        .map(|stream| {
            let text = |key| crate::decode::metadata_text(stream.metadata(), key);
            (
                stream.index,
                (
                    text(c"name"),
                    text(c"language"),
                    crate::proxy::plays_by_default(stream),
                    Vec::new(),
                ),
            )
        })
        .collect::<Vec<_>>();
    while let Some(packet) = input.read_packet().expect("packet") {
        if let Some((_, track)) = tracks
            .iter_mut()
            .find(|(index, _)| *index == packet.stream_index)
        {
            track
                .3
                .push(alpha2_ffmpeg_bridge::packet_bytes(&packet).to_vec());
        }
    }
    tracks.into_iter().map(|(_, track)| track).collect()
}

fn decoded(path: &Path, track: usize) -> Vec<f32> {
    let track = u32::try_from(track).ok();
    let mut decoder = NativeAudioDecoder::open_stream(path, 48_000, track).expect("audio decoder");
    let mut samples = Vec::new();
    loop {
        match decoder
            .decode_next(&CancelToken::default())
            .expect("decode")
        {
            DecodeEvent::Audio(block) => samples.extend_from_slice(&block.channels[0]),
            DecodeEvent::EndOfStream => return samples,
            _ => {}
        }
    }
}

#[test]
fn every_sound_track_of_the_original_is_kept() {
    let directory = alpha2_test_support::scratch_dir("proxy-sounds");
    let output = directory.join("proxy.mp4");
    let name = "h264-two-sounds.mp4";
    let read = sound_tracks(&corpus(name));
    assert_eq!(
        read.iter()
            .map(|(title, language, default, _)| (title.as_deref(), language.as_deref(), *default))
            .collect::<Vec<_>>(),
        [
            (Some("Tone"), Some("eng"), false),
            (Some("Noise"), Some("kor"), true)
        ]
    );
    for (sound, copied) in [
        (ProxySound::CopyOrEncode, true),
        (ProxySound::Encode, false),
    ] {
        let report = mux(name, name, sound, &output).expect("a proxy");
        let track = ProxyAudioStream {
            codec: "aac",
            copied,
        };
        assert_eq!(report.audio, [track, track]);
        let written = sound_tracks(&output);
        assert_eq!(written.len(), read.len());
        for (at, (written, read)) in written.iter().zip(&read).enumerate() {
            assert_eq!(
                (&written.0, &written.1, written.2),
                (&read.0, &read.1, read.2)
            );
            assert_eq!(written.3 == read.3, copied, "{sound:?} {at}");
            let got = decoded(&output, at);
            let [own, other] = [at, 1 - at].map(|track| {
                let original = decoded(&corpus(name), track);
                let difference = got.iter().zip(&original).map(|(got, read)| got - read);
                difference.map(|value| value * value).sum::<f32>()
            });
            assert!(own < 0.5 * other, "{sound:?} {at}: {own} {other}");
        }
    }
    let report = mux(name, name, ProxySound::Discard, &output).expect("a proxy");
    assert_eq!((report.audio, sound_tracks(&output).len()), (vec![], 0));
}

fn with_sounds(name: &str, sounds: &[(&str, usize)]) -> PathBuf {
    let pictures = corpus("h264-bt709-copy.mp4");
    let path = output_path(name);
    let open = |path: &Path| crate::decode::open_input(&SourceLocation::from(path)).expect("input");
    let stream = |input: &alpha2_ffmpeg_bridge::DemuxInput, index: usize| {
        let stream = &input.streams()[index];
        (stream.codecpar().clone(), stream.time_base)
    };
    let mut video = open(&pictures);
    let (parameters, time_base) = stream(&video, 0);
    let mut inputs = sounds
        .iter()
        .map(|(file, index)| (open(&corpus(file)), *index))
        .collect::<Vec<_>>();
    let mut muxer = crate::mux::Muxer::open_claimed(
        crate::PartialOutput::claim(
            &crate::OutputTarget::replacing(&path),
            crate::SeekNeed::Required,
        )
        .expect("claim"),
        alpha2_media::Container::Mov,
        crate::mux::VideoStream {
            parameters,
            time_base,
            copied: true,
            frame_rate: None,
        },
        inputs
            .iter()
            .map(|(input, index)| {
                let (parameters, time_base) = stream(input, *index);
                crate::mux::AudioStream::Copy {
                    parameters,
                    time_base,
                    codec_delay: MediaTime::ZERO,
                }
                .into()
            })
            .collect(),
    )
    .expect("muxer");
    let mut stages = crate::EncodeStageTimings::default();
    while let Some(mut packet) = video.read_packet().expect("packet") {
        if packet.stream_index == 0 {
            muxer
                .write_video(&mut packet, time_base, &mut stages)
                .expect("write");
        }
    }
    for (track, (input, index)) in inputs.iter_mut().enumerate() {
        while let Some(mut packet) = input.read_packet().expect("packet") {
            if usize::try_from(packet.stream_index).ok() == Some(*index) {
                muxer.write_copied_audio(track, &mut packet).expect("write");
            }
        }
    }
    muxer.close(&CancelToken::default()).expect("close");
    path
}

#[test]
fn each_sound_track_is_copied_or_encoded_by_what_it_holds() {
    let output = output_path("proxy-of-mixed-sounds");
    let pictures = "h264-bt709-copy.mp4";
    let aac = ("h264-two-sounds.mp4", 1);
    let pcm = ("audio-default-second.mov", 1);
    let adpcm = ("audio-disallowed-first.mov", 0);
    let written = |copied| ProxyAudioStream {
        codec: "aac",
        copied,
    };
    for (name, sounds, expected) in [
        (
            "aac-pcm",
            vec![aac, pcm],
            vec![written(true), written(false)],
        ),
        (
            "six",
            vec![pcm, aac, pcm, aac, pcm, pcm],
            [false, true, false, true, false, false]
                .map(written)
                .to_vec(),
        ),
        (
            "one-not-decoded",
            vec![aac, adpcm, aac],
            vec![written(true)],
        ),
    ] {
        let source = with_sounds(name, &sounds);
        let report =
            mux_file(pictures, &source, ProxySound::CopyOrEncode, &output).expect("a proxy");
        assert_eq!(report.audio, expected, "{name}");
        assert_eq!(sound_tracks(&output).len(), expected.len(), "{name}");
        fs::remove_file(source).expect("cleanup");
    }
}

#[test]
fn pictures_that_are_not_the_original_s_are_refused_and_leave_no_file() {
    let directory = alpha2_test_support::scratch_dir("proxy-refused");
    let output = directory.join("proxy.mp4");
    for pictures in ["h264-frame-count-30.mp4", "h264-long-gop.mp4"] {
        let error = mux(
            pictures,
            "h264-bt709-copy.mp4",
            ProxySound::Discard,
            &output,
        )
        .expect_err(pictures);
        assert!(matches!(error, crate::CopyError::Write(_)), "{error:?}");
        assert_eq!(
            std::fs::read_dir(&directory).expect("directory").count(),
            0,
            "{pictures}"
        );
    }
}
