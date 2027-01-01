use alpha2_container::DemuxError;
use alpha2_host_media::remote::SourceLocation;

use super::*;

pub(super) struct Ending {
    pub(super) given: usize,
    pub(super) failed: bool,
    pub(super) records: usize,
}

pub(super) fn drained(decoder: &mut dyn Decoder) -> (usize, bool) {
    let mut given = 0;
    loop {
        match decoder.decode_next(&CancelToken::default()) {
            Ok(DecodeEvent::EndOfStream) => return (given, false),
            Ok(_) => given += 1,
            Err(_) => return (given, true),
        }
    }
}

pub(super) fn pictures(source: impl Into<SourceLocation>, policy: DecodePolicy) -> Ending {
    let mut decoder = NativeDecoder::open(source).expect("pictures");
    decoder.set_decode_policy(policy);
    let (given, failed) = drained(&mut decoder);
    let records = decoder.decode_diagnostics().corrupt_packets.len();
    Ending {
        given,
        failed,
        records,
    }
}

pub(super) fn sound(source: impl Into<SourceLocation>, policy: DecodePolicy) -> Ending {
    let mut decoder = NativeAudioDecoder::open(source, 48_000).expect("sound");
    decoder.set_decode_policy(policy);
    let (given, failed) = drained(&mut decoder);
    let records = decoder.decode_diagnostics().corrupt_packets.len();
    Ending {
        given,
        failed,
        records,
    }
}

pub(super) fn cut_to(directory: &Path, name: &str, data: &[u8]) -> PathBuf {
    let path = directory.join(name);
    std::fs::write(&path, data).expect("write");
    path
}

fn reader_says_cut(path: &Path) -> bool {
    let mut reader = alpha2_container::open(path).expect("opens");
    let mut cut = false;
    for track in reader.tracks().to_vec() {
        cut |= loop {
            match reader.next_packet(track.id) {
                Ok(Some(_)) => {}
                Ok(None) => break false,
                Err(DemuxError::Truncated { .. }) => break true,
                Err(error) => panic!("{error}"),
            }
        };
    }
    cut
}

#[test]
fn a_file_cut_between_pictures_ends_a_tolerant_decode_with_one_record() {
    let cut = corpus("h264-cut-between-pictures.mov");
    let tolerant = pictures(cut.as_path(), DecodePolicy::Tolerant);
    assert!(!tolerant.failed);
    assert_eq!((tolerant.given, tolerant.records), (181, 1));
    assert!(pictures(cut.as_path(), DecodePolicy::Strict).failed);
    let tolerant = sound(cut.as_path(), DecodePolicy::Tolerant);
    assert!(!tolerant.failed && tolerant.given > 0 && tolerant.records > 0);
    assert!(sound(cut.as_path(), DecodePolicy::Strict).failed);

    let mut decoder = NativeDecoder::open(cut.as_path()).expect("pictures");
    decoder.set_decode_policy(DecodePolicy::Tolerant);
    drained(&mut decoder);
    decoder.flush().expect("back to the last picture");
    drained(&mut decoder);
    assert_eq!(decoder.decode_diagnostics().corrupt_packets.len(), 1);
}

#[test]
fn a_matroska_file_is_cut_off_only_when_media_is_missing() {
    let directory = alpha2_test_support::scratch_dir("cut-matroska");
    let whole = std::fs::read(corpus("h264-pcm-index-first.mkv")).expect("file");
    let mut live = whole.clone();
    let segment = whole
        .windows(4)
        .position(|bytes| bytes == [0x18, 0x53, 0x80, 0x67])
        .expect("a segment");
    live[segment + 4..segment + 12].copy_from_slice(&[1, 255, 255, 255, 255, 255, 255, 255]);
    let whole_cluster = whole.len() - 16_790;
    for (name, data, cut) in [
        ("whole.mkv", &whole[..], false),
        ("inside-the-cues.mkv", &whole[..whole.len() - 1], false),
        ("between.mkv", &whole[..110_405], true),
        ("inside.mkv", &whole[..109_916], true),
        ("live.mkv", &live[..], false),
        ("live-to-a-cluster.mkv", &live[..whole_cluster], false),
        ("live-inside.mkv", &live[..109_916], true),
    ] {
        let path = cut_to(&directory, name, data);
        assert_eq!(reader_says_cut(&path), cut, "{name}");
        for ending in [
            pictures(path.as_path(), DecodePolicy::Strict),
            sound(path.as_path(), DecodePolicy::Strict),
        ] {
            assert_eq!(ending.failed, cut, "{name}");
        }
        for ending in [
            pictures(path.as_path(), DecodePolicy::Tolerant),
            sound(path.as_path(), DecodePolicy::Tolerant),
        ] {
            assert!(!ending.failed && ending.given > 0, "{name}");
            assert_eq!(ending.records > 0, cut, "{name}");
        }
    }
}

#[test]
fn whole_files_are_not_cut_off() {
    for name in [
        "h264-pcm-index-first.mov",
        "h264-pcm-index-first.mkv",
        "matroska-groups.mkv",
        "frame-rounding-vfr-ms.mkv",
        "vp9-alpha-gop.webm",
    ] {
        assert!(
            !pictures(corpus(name), DecodePolicy::Strict).failed,
            "{name}"
        );
    }
    for name in [
        "audio-gap.mkv",
        "audio-opus-5.1.webm",
        "video-short-audio-long.mkv",
    ] {
        assert!(!sound(corpus(name), DecodePolicy::Strict).failed, "{name}");
    }
}

fn with_an_empty_last_picture(path: &Path) {
    use alpha2_container::{ContainerWriter as _, Mp4Flavor, Mp4Writer};

    let mut reader = alpha2_container::open(&corpus("h264-frame-count-30.mp4")).expect("opens");
    let track = reader
        .tracks()
        .iter()
        .find(|track| track.video.is_some())
        .expect("pictures")
        .clone();
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .expect("file");
    let mut writer = Box::new(Mp4Writer::create(file, Mp4Flavor::Mp4));
    let written = writer.add_track(&track).expect("track");
    let mut last = None;
    while let Some(mut packet) = reader.next_packet(track.id).expect("packet") {
        packet.track = written;
        last = Some(packet.clone());
        writer.write(packet).expect("write");
    }
    let mut empty = last.expect("a packet");
    empty.pts += empty.duration;
    empty.dts += empty.duration;
    empty.keyframe = false;
    empty.data = bytes::Bytes::new();
    writer.write(empty).expect("write");
    writer.finish().expect("finish");
}

#[test]
fn a_whole_file_whose_last_sample_is_empty_is_not_cut_off() {
    let directory = alpha2_test_support::scratch_dir("empty-last-sample");
    let path = directory.join("whole.mp4");
    with_an_empty_last_picture(&path);
    let length = std::fs::metadata(&path).expect("file").len();
    let input = alpha2_ffmpeg_bridge::open_input(
        alpha2_ffmpeg_bridge::InputLocation::File(&path),
        c"mov",
        None,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let last = input
        .index_entry(0, input.index_len(0) - 1)
        .expect("the empty sample's entry");
    assert_eq!((u64::try_from(last.position), last.size), (Ok(length), 0));

    assert!(!reader_says_cut(&path));
    for policy in [DecodePolicy::Strict, DecodePolicy::Tolerant] {
        let ending = pictures(path.as_path(), policy);
        assert!(!ending.failed && ending.given > 0, "{policy:?}");
        assert_eq!(ending.records, 0, "{policy:?}");
    }
}

#[test]
fn a_file_cut_inside_its_last_sample_reports_the_sample_and_the_cut() {
    let directory = alpha2_test_support::scratch_dir("cut-last-sample");
    let whole = std::fs::read(corpus("h264-pcm-index-first.mov")).expect("file");
    let path = cut_to(&directory, "cut.mov", &whole[..whole.len() - 1]);
    assert!(reader_says_cut(&path));
    assert!(sound(path.as_path(), DecodePolicy::Strict).failed);
    let tolerant = sound(path.as_path(), DecodePolicy::Tolerant);
    assert!(!tolerant.failed && tolerant.given > 0);
    assert_eq!(tolerant.records, 2);
}

#[test]
fn a_fragmented_file_is_cut_off_inside_its_media_data() {
    let directory = alpha2_test_support::scratch_dir("cut-fragments");
    let source = copies::fragmented_copy_source("cut", None);
    let data = std::fs::read(&source).expect("file");
    for step in 2..=20 {
        let length = data.len() * step / 20;
        let path = cut_to(&directory, "part.mp4", &data[..length]);
        let cut = length < data.len();
        assert_eq!(reader_says_cut(&path), cut, "{length}");
        let failed = pictures(path.as_path(), DecodePolicy::Strict).failed
            || sound(path.as_path(), DecodePolicy::Strict).failed;
        assert_eq!(failed, cut, "{length}");
    }
}

#[cfg(unix)]
#[test]
fn a_file_replaced_or_deleted_while_it_is_read_is_read_to_its_end() {
    let directory = alpha2_test_support::scratch_dir("replaced-while-read");
    for name in ["h264-pcm-index-first.mov", "h264-pcm-index-first.mkv"] {
        let whole = std::fs::read(corpus(name)).expect("file");
        let path = cut_to(&directory, name, &whole);
        let expected = (
            pictures(path.as_path(), DecodePolicy::Strict).given,
            sound(path.as_path(), DecodePolicy::Strict).given,
        );
        for replaced in [true, false] {
            let path = cut_to(&directory, name, &whole);
            let mut pictures = NativeDecoder::open(path.as_path()).expect("pictures");
            let mut sound = NativeAudioDecoder::open(path.as_path(), 48_000).expect("sound");
            for decoder in [&mut pictures as &mut dyn Decoder, &mut sound] {
                for _ in 0..10 {
                    decoder.decode_next(&CancelToken::default()).expect(name);
                }
            }
            if replaced {
                let other = cut_to(&directory, "other", &whole[..whole.len() / 2]);
                std::fs::rename(other, &path).expect("rename");
            } else {
                std::fs::remove_file(&path).expect("remove");
            }
            let case = format!("{name}, replaced: {replaced}");
            assert_eq!(drained(&mut pictures), (expected.0 - 10, false), "{case}");
            assert_eq!(drained(&mut sound), (expected.1 - 10, false), "{case}");
            for diagnostics in [pictures.decode_diagnostics(), sound.decode_diagnostics()] {
                assert_eq!(diagnostics.corrupt_packets, [], "{case}");
            }
        }
    }
}

const CUT_MESSAGE: &str = "corrupt input at end of file (strict decode policy)";

fn cut_recordings(directory: &Path) -> Vec<(PathBuf, PathBuf)> {
    let fast_start = corpus("h264-pcm-index-first.mov");
    let data = std::fs::read(&fast_start).expect("file");
    let movie = cut_to(directory, "cut.mov", &data[..data.len() * 2 / 3]);
    let sized = corpus("h264-pcm-index-first.mkv");
    let mut live = std::fs::read(&sized).expect("file");
    let segment = live
        .windows(4)
        .position(|bytes| bytes == [0x18, 0x53, 0x80, 0x67])
        .expect("a segment");
    live[segment + 4..segment + 12].copy_from_slice(&[1, 255, 255, 255, 255, 255, 255, 255]);
    let matroska = cut_to(directory, "cut.mkv", &live[..109_916]);
    vec![(movie, fast_start), (matroska, sized)]
}

fn measured_ends(path: &Path) -> alpha2_host_media::ends::MediaEnds {
    alpha2_host_media::ends::media_ends(&path.into(), &CancelToken::default())
        .expect("ends")
        .expect("a file this layer reads")
}

fn picture_times(path: &Path) -> Vec<MediaTime> {
    let mut decoder = NativeDecoder::open(path).expect("pictures");
    std::iter::from_fn(|| match decoder.decode_next(&CancelToken::default()) {
        Ok(DecodeEvent::Video(frame)) => Some(frame.pts),
        Ok(DecodeEvent::EndOfStream) => None,
        other => panic!("{other:?}"),
    })
    .collect()
}

fn seek_at(time: MediaTime) -> DecodeRequest {
    DecodeRequest {
        time,
        ..seek_request(0)
    }
}

#[test]
fn a_file_cut_short_gives_every_whole_picture_and_refuses_what_follows() {
    let directory = alpha2_test_support::scratch_dir("cut-pictures");
    for (cut, whole) in cut_recordings(&directory) {
        let name = cut.display().to_string();
        let ends = measured_ends(&cut);
        assert!(ends.cut_short && !measured_ends(&whole).cut_short, "{name}");
        let end = ends.file.expect("an end");
        let pictures_end = ends.tracks[0].expect("the pictures' end");
        let whole_times = picture_times(&whole);
        let held = whole_times
            .iter()
            .copied()
            .filter(|time| *time < pictures_end)
            .collect::<Vec<_>>();
        assert!(held.len() > 10 && held.len() < whole_times.len(), "{name}");

        let mut decoder = NativeDecoder::open(cut.as_path()).expect("pictures");
        for time in &held {
            let given = decoder
                .decode_next(&CancelToken::default())
                .unwrap_or_else(|error| panic!("{name} at {time:?}: {error}"));
            assert!(
                matches!(given, DecodeEvent::Video(frame) if frame.pts == *time),
                "{name}"
            );
        }
        for _ in 0..2 {
            let refused = decoder
                .decode_next(&CancelToken::default())
                .expect_err("the cut");
            assert!(refused.to_string().contains(CUT_MESSAGE), "{refused}");
        }

        let mut decoder = NativeDecoder::open(cut.as_path()).expect("pictures");
        for time in held.iter().rev() {
            let given = decoder
                .seek(seek_at(*time), &CancelToken::default())
                .unwrap_or_else(|error| panic!("{name} at {time:?}: {error}"));
            assert!(
                matches!(given.event, DecodeEvent::Video(frame) if frame.pts == *time),
                "{name}"
            );
        }
        let last = decoder
            .seek(
                seek_at(MediaTime::from_ticks(end.ticks() - 1)),
                &CancelToken::default(),
            )
            .expect("the last picture is shown to the end of the file's media");
        assert!(
            matches!(last.event, DecodeEvent::Video(frame) if Some(&frame.pts) == held.last()),
            "{name}"
        );
        let refused = decoder
            .seek(seek_at(end), &CancelToken::default())
            .expect_err("past the cut");
        assert!(refused.to_string().contains(CUT_MESSAGE), "{refused}");
        decoder
            .seek(seek_at(held[0]), &CancelToken::default())
            .expect("the decoder goes on after a refusal");
    }
}

#[test]
fn a_file_cut_short_gives_its_whole_sound_and_refuses_what_follows() {
    let directory = alpha2_test_support::scratch_dir("cut-sound");
    for (cut, _) in cut_recordings(&directory) {
        let name = cut.display().to_string();
        let mut tolerant = NativeAudioDecoder::open(cut.as_path(), 48_000).expect("sound");
        tolerant.set_decode_policy(DecodePolicy::Tolerant);
        let (held, _) = drained(&mut tolerant);
        let mut strict = NativeAudioDecoder::open(cut.as_path(), 48_000).expect("sound");
        for block in 0..held {
            strict
                .decode_next(&CancelToken::default())
                .unwrap_or_else(|error| panic!("{name}, block {block} of {held}: {error}"));
        }
        let refused = strict
            .decode_next(&CancelToken::default())
            .expect_err("the cut");
        assert!(refused.to_string().contains(CUT_MESSAGE), "{refused}");
    }
}

#[test]
fn damage_before_the_end_of_a_cut_file_is_refused_where_it_is() {
    let directory = alpha2_test_support::scratch_dir("cut-and-damaged");
    let (cut, _) = cut_recordings(&directory).remove(0);
    let held = pictures(cut.as_path(), DecodePolicy::Strict).given;
    let mut input = alpha2_ffmpeg_bridge::open_input(
        alpha2_ffmpeg_bridge::InputLocation::File(&cut),
        c"mov",
        None,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let middle = loop {
        let packet = input.read_packet().expect("packet").expect("a packet");
        if packet.stream_index == 0 && packet.pts > 0 {
            break usize::try_from(packet.pos).expect("position");
        }
    };
    let mut data = std::fs::read(&cut).expect("file");
    data[middle..middle + 4].copy_from_slice(&[0xff; 4]);
    let damaged = cut_to(&directory, "damaged.mov", &data);
    let ending = pictures(damaged.as_path(), DecodePolicy::Strict);
    assert!(ending.failed && ending.given < held, "{}", ending.given);
}

#[test]
fn pictures_lost_to_damage_before_a_cut_fail_a_strict_decode_at_the_end() {
    let directory = alpha2_test_support::scratch_dir("cut-after-damage");
    let (_, whole) = cut_recordings(&directory).remove(1);
    let mut input = alpha2_ffmpeg_bridge::open_input(
        alpha2_ffmpeg_bridge::InputLocation::File(&whole),
        c"matroska",
        None,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let mut blocks = Vec::new();
    while let Some(packet) = input.read_packet().expect("packet") {
        if packet.stream_index == 0 {
            blocks.push(usize::try_from(packet.pos).expect("position"));
        }
    }
    let mut data = std::fs::read(&whole).expect("file");
    data.truncate(blocks[150] + 4);
    let held = pictures(
        cut_to(&directory, "cut-only.mkv", &data).as_path(),
        DecodePolicy::Strict,
    );
    assert!(held.failed && held.given >= 149, "{}", held.given);
    for byte in &mut data[blocks[130] - 2..blocks[130] + 8] {
        *byte ^= 0xff;
    }
    let path = cut_to(&directory, "damaged.mkv", &data);
    let strict = pictures(path.as_path(), DecodePolicy::Strict);
    assert!(strict.failed && strict.given <= 130, "{}", strict.given);
}
