//! Where the pictures of edited and fragmented MP4 files are shown.

use alpha2_container::ContainerReader as _;

use super::*;

const TIMESCALE: i64 = 15_360;

fn ticks(time: i64) -> i64 {
    (time * alpha2_time::TICKS_PER_SECOND + TIMESCALE / 2).div_euclid(TIMESCALE)
}

fn times_and_pictures_stated_by(name: &str) -> Vec<(i64, usize)> {
    let track = alpha2_container::TrackId(1);
    let packets = |name: &str| {
        let mut reader = alpha2_container::Mp4Reader::open(&corpus(name)).expect(name);
        let mut shown = Vec::new();
        while let Some(packet) = reader.next_packet(track).expect(name) {
            if !packet.hidden {
                shown.push((packet.pts, packet.data));
            }
        }
        shown.sort_by_key(|(time, _)| *time);
        shown
    };
    let whole = packets("h264-bt709-copy.mp4");
    packets(name)
        .iter()
        .map(|(time, data)| {
            let picture = whole.iter().position(|(_, other)| other == data);
            (ticks(*time), picture.expect("a picture"))
        })
        .collect()
}

struct Pictures(Vec<Vec<u8>>);

impl Pictures {
    fn of_the_whole_file() -> Self {
        let mut decoder = NativeDecoder::open(corpus("h264-bt709-copy.mp4")).expect("decoder");
        let mut pictures = Vec::new();
        while let Some(frame) = next(&mut decoder) {
            pictures.push(frame.planes[0].bytes.to_vec());
        }
        assert_eq!(pictures.len(), 60);
        Self(pictures)
    }

    fn identify(&self, frame: &DecodedVideoFrame) -> (i64, usize) {
        let luma = &frame.planes[0].bytes[..];
        let same = self.0.iter().position(|picture| picture == luma);
        (frame.pts.ticks(), same.expect("a picture of the file"))
    }
}

fn next(decoder: &mut NativeDecoder) -> Option<DecodedVideoFrame> {
    match decoder
        .decode_next(&CancelToken::default())
        .expect("decode")
    {
        DecodeEvent::Video(frame) => Some(frame),
        DecodeEvent::EndOfStream => None,
        event => panic!("unexpected {event:?}"),
    }
}

fn seek(decoder: &mut NativeDecoder, ticks: i64) -> DecodedVideoFrame {
    let request = DecodeRequest {
        source: alpha2_media::SourceId::new("edits").expect("source ID"),
        time: MediaTime::from_ticks(ticks),
        kind: alpha2_media::DecodeRequestKind::Seek,
        generation: 1,
    };
    match decoder
        .seek(request, &CancelToken::default())
        .expect("seek")
        .event
    {
        DecodeEvent::Video(frame) => frame,
        event => panic!("unexpected {event:?}"),
    }
}

#[test]
fn pictures_are_shown_where_the_edit_list_puts_them() {
    let pictures = Pictures::of_the_whole_file();
    for name in [
        "h264-edit-mid-picture.mp4",
        "h264-edit-first-offset.mp4",
        "h264-edits-off-grid.mp4",
        "h264-edit-gap.mp4",
        "h264-two-edits.mp4",
        "h264-fragmented-negative-offsets.mp4",
        "h264-bt709-copy.mp4",
    ] {
        let stated = times_and_pictures_stated_by(name);
        for threads in [1, 4] {
            let open = || NativeDecoder::open_with_threads(corpus(name), threads).expect(name);
            let mut decoder = open();
            let mut shown = Vec::new();
            while let Some(frame) = next(&mut decoder) {
                shown.push(pictures.identify(&frame));
            }
            assert_eq!(shown, stated, "{name}, {threads} threads");

            let mut decoder = open();
            for at in (0..stated.len()).rev().chain([0, 9, 29, 14, 15]) {
                let end = stated.get(at + 1).map_or(stated[at].0 + 1, |next| next.0);
                for ticks in [stated[at].0, end - 1 - decoder.presentation_slack().ticks()] {
                    let ticks = ticks.max(stated[at].0);
                    let frame = seek(&mut decoder, ticks);
                    assert_eq!(
                        pictures.identify(&frame),
                        stated[at],
                        "{name}, {threads} threads, at {ticks}"
                    );
                }
                let after = next(&mut decoder).map(|frame| pictures.identify(&frame));
                assert_eq!(after, stated.get(at + 1).copied(), "{name}, after {at}");
            }
        }
    }
}

#[test]
fn a_seek_in_an_edited_file_decodes_from_the_nearest_keyframe() {
    for name in ["h264-two-edits.mp4", "h264-fragmented-negative-offsets.mp4"] {
        let stated = times_and_pictures_stated_by(name);
        let mut decoder = NativeDecoder::open(corpus(name)).expect(name);
        let frames_decoded = || crate::decode::VIDEO_FRAMES_DECODED.with(std::cell::Cell::get);
        for (ticks, picture) in stated {
            let before = frames_decoded();
            seek(&mut decoder, ticks);
            let work = frames_decoded() - before;
            assert!(work <= 31, "{name}: {work} frames for picture {picture}");
        }
    }
}
