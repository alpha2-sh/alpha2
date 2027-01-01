//! What a proxy takes from its original, with corpus files standing in for encoded pictures.

use alpha2_host_media::remote::SourceLocation;

use super::*;
use crate::{ProxyMux, ProxyOriginal, ProxySound};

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
    let (source, original) = original(of);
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
    assert_eq!(report.audio_codec, None);
    assert!(!report.audio_copied);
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
            (report.audio_codec, report.audio_copied),
            (codec, copied),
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
    let (location, original) = read_original(&source);
    let claimed = crate::PartialOutput::claim(
        &crate::OutputTarget::replacing(&output),
        crate::SeekNeed::Required,
    )
    .expect("claim");
    let report = crate::mux_proxy(
        &ProxyMux {
            pictures: &corpus("h264-bt709-copy.mp4"),
            frame_rate: FrameRate::new(30, 1).expect("rate"),
            source: &location,
            original: &original,
            sound: ProxySound::CopyOrEncode,
            decode_policy: crate::DecodePolicy::default(),
        },
        claimed,
        &CancelToken::default(),
    )
    .expect("proxy");
    assert!(!report.audio_copied, "{report:?}");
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
