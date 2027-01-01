//! Blocks a damaged Matroska file holds and its demuxer does not give.

use alpha2_container::{ContainerWriter as _, MatroskaFlavor, MatroskaWriter};
use alpha2_host_media::remote::SourceLocation;

use super::cut_off::{cut_to, drained, pictures, sound};
use super::*;

fn block_starts(path: &Path, data: &[u8], media: ffi::AVMediaType) -> Vec<usize> {
    let mut input = crate::decode::open_input(&SourceLocation::from(path)).expect("open");
    let stream = input.default_stream(media, |_| true).expect("a stream");
    let mut starts = Vec::new();
    while let Some(packet) = input.read_packet().expect("read") {
        if usize::try_from(packet.stream_index) != Ok(stream) {
            continue;
        }
        let payload = usize::try_from(packet.pos).expect("a position");
        let start = (2..=9)
            .filter_map(|header| payload.checked_sub(header))
            .find(|&at| {
                let size_bytes = data[at + 1].leading_zeros() as usize + 1;
                matches!(data[at], 0xa1 | 0xa3) && at + 1 + size_bytes == payload
            })
            .expect("a block element");
        if starts.last() != Some(&start) {
            starts.push(start);
        }
    }
    starts
}

fn assert_damaged_headers_are_reported(name: &str, media: ffi::AVMediaType, unreported: usize) {
    let read = |path: &Path, policy| {
        if media == ffi::AVMEDIA_TYPE_VIDEO {
            pictures(path, policy)
        } else {
            sound(path, policy)
        }
    };
    let directory = alpha2_test_support::scratch_dir("dropped-blocks");
    let whole = std::fs::read(corpus(name)).expect("file");
    let healthy = read(&corpus(name), DecodePolicy::Strict);
    assert!(!healthy.failed && healthy.records == 0, "{name}");
    let starts = block_starts(&corpus(name), &whole, media);
    let mut lost = 0;
    for (block, start) in starts.iter().enumerate().skip(1).step_by(3) {
        let mut damaged = whole.clone();
        for byte in damaged.iter_mut().skip(start + 2).take(10) {
            *byte ^= 0xff;
        }
        let path = cut_to(&directory, name, &damaged);
        let tolerant = read(&path, DecodePolicy::Tolerant);
        assert!(!tolerant.failed, "{name}, block {block}");
        if tolerant.given + unreported < healthy.given {
            lost += 1;
            assert!(
                tolerant.records > 0,
                "{name}, block {block}: {} given",
                tolerant.given
            );
            assert!(
                read(&path, DecodePolicy::Strict).failed,
                "{name}, block {block}"
            );
        }
    }
    assert!(lost > 0, "{name}: no damage lost anything");
}

#[test]
fn pictures_lost_to_a_damaged_block_header_are_reported() {
    for name in [
        "frame-rounding-60.webm",
        "h264-pcm-index-first.mkv",
        "matroska-groups.mkv",
    ] {
        assert_damaged_headers_are_reported(name, ffi::AVMEDIA_TYPE_VIDEO, 4);
    }
}

#[test]
fn a_damaged_block_header_is_one_record_where_the_pictures_go_on() {
    let name = "h264-pcm-index-first.mkv";
    let directory = alpha2_test_support::scratch_dir("one-record");
    let mut data = std::fs::read(corpus(name)).expect("file");
    let starts = block_starts(&corpus(name), &data, ffi::AVMEDIA_TYPE_VIDEO);
    let start = starts[starts.len() / 2];
    for byte in &mut data[start + 2..start + 12] {
        *byte ^= 0xff;
    }
    let path = cut_to(&directory, name, &data);
    let tolerant = pictures(path.as_path(), DecodePolicy::Tolerant);
    assert!(!tolerant.failed && tolerant.given + 4 < starts.len());
    assert_eq!(tolerant.records, 1);
    let strict = pictures(path.as_path(), DecodePolicy::Strict);
    assert!(strict.failed && strict.given <= starts.len() / 2);
}

#[test]
fn sound_lost_to_a_damaged_block_header_is_reported() {
    for name in ["h264-pcm-index-first.mkv", "matroska-laced.mkv"] {
        assert_damaged_headers_are_reported(name, ffi::AVMEDIA_TYPE_AUDIO, 0);
    }
}

fn with_a_pause(name: &str, path: &Path, after: usize, seconds: i64) {
    let mut reader = alpha2_container::open(&corpus(name)).expect("opens");
    let track = reader.tracks()[0].clone();
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .expect("file");
    let mut writer = Box::new(MatroskaWriter::create(file, MatroskaFlavor::WebM));
    let written = writer.add_track(&track).expect("track");
    let pause = seconds * i64::from(track.timescale);
    let mut count = 0;
    while let Some(mut packet) = reader.next_packet(track.id).expect("packet") {
        packet.track = written;
        if count >= after {
            packet.pts += pause;
            packet.dts += pause;
        }
        count += 1;
        writer.write(packet).expect("write");
    }
    writer.finish().expect("finish");
}

#[test]
fn a_pause_is_not_damage() {
    let directory = alpha2_test_support::scratch_dir("pause");
    let paused = directory.join("paused.webm");
    with_a_pause("frame-rounding-60.webm", &paused, 30, 5);
    let whole = pictures(corpus("frame-rounding-60.webm"), DecodePolicy::Strict);
    let ending = pictures(paused.as_path(), DecodePolicy::Strict);
    assert!(!ending.failed && ending.records == 0);
    assert_eq!(ending.given, whole.given);
}

#[test]
fn no_whole_matroska_file_is_reported() {
    const DAMAGED: [&str; 3] = [
        "audio-pts-ahead.mkv",
        "audio-pts-behind.mkv",
        "h264-cut-inside-a-picture.mkv",
    ];
    let directory = corpus("vp9.webm");
    let directory = directory.parent().expect("the corpus");
    let mut read = 0;
    for entry in std::fs::read_dir(directory).expect("the corpus") {
        let path = entry.expect("a file").path();
        if !matches!(
            path.extension().and_then(|extension| extension.to_str()),
            Some("mkv" | "webm")
        ) || DAMAGED.iter().any(|name| path.ends_with(name))
        {
            continue;
        }
        let mut decoders: Vec<Box<dyn Decoder>> = Vec::new();
        if let Ok(decoder) = NativeDecoder::open(path.as_path()) {
            decoders.push(Box::new(decoder));
        }
        if let Ok(decoder) = NativeAudioDecoder::open(path.as_path(), 48_000) {
            decoders.push(Box::new(decoder));
        }
        for mut decoder in decoders {
            let (given, failed) = drained(decoder.as_mut());
            assert!(given > 0 && !failed, "{}", path.display());
            read += 1;
        }
    }
    assert!(read > 30, "{read}");
}
