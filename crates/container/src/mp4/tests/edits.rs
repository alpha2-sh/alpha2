//! When the samples of a track with an edit list play.

use bytes::Bytes;

use super::{corpus_dir, packets};
use crate::{ContainerReader, Mp4Reader, Packet, TrackId, picture_edits};

const FRAME: i64 = 512;
const FIRST_PICTURE: i64 = 1_024;
const PICTURES: i64 = 60;

type Edits = &'static [(i64, i64, i64)];

/// ISO/IEC 14496-12, 8.6.6: where the pictures of `h264-bt709-copy.mp4` play under `edits`, each a
/// media time and the track time it starts and ends at.
fn played(edits: Edits) -> Vec<(i64, i64)> {
    edits
        .iter()
        .flat_map(|&(media_time, start, end)| {
            (0..PICTURES).filter_map(move |picture| {
                let at = FIRST_PICTURE + picture * FRAME - media_time + start;
                let (from, until) = (at.max(start), (at + FRAME).min(end));
                (from < until).then_some((from, picture))
            })
        })
        .collect()
}

fn pictures(name: &str) -> Vec<(i64, i64)> {
    let whole = pictures_of("h264-bt709-copy.mp4");
    pictures_of(name)
        .into_iter()
        .map(|(time, data)| {
            let picture = whole.iter().position(|(_, other)| *other == data);
            (
                time,
                i64::try_from(picture.expect("a picture")).expect("small"),
            )
        })
        .collect()
}

fn pictures_of(name: &str) -> Vec<(i64, Bytes)> {
    let mut reader = Mp4Reader::open(&corpus_dir().join(name)).expect(name);
    let mut shown = packets(&mut reader, TrackId(1))
        .into_iter()
        .filter(|packet| !packet.hidden)
        .map(|packet| {
            assert!(packet.dts <= packet.pts, "{name}: {}", packet.pts);
            (packet.pts, packet.data)
        })
        .collect::<Vec<_>>();
    shown.sort_by_key(|(time, _)| *time);
    shown
}

const EDITED: [(&str, Edits); 5] = [
    ("h264-edit-mid-picture.mp4", &[(9_165, 0, 15_360)]),
    ("h264-edit-first-offset.mp4", &[(0, 0, 31_749)]),
    (
        "h264-edits-off-grid.mp4",
        &[(9_165, 0, 6_298), (20_000, 6_298, 15_590)],
    ),
    (
        "h264-two-edits.mp4",
        &[(2_048, 0, 7_680), (17_920, 7_680, 15_360)],
    ),
    (
        "h264-edit-gap.mp4",
        &[(1_024, 0, 10_752), (16_384, 15_360, 29_184)],
    ),
];

#[test]
fn pictures_play_where_the_edit_list_puts_them() {
    for (name, edits) in EDITED {
        assert_eq!(pictures(name), played(edits), "{name}");
    }
    let cut = pictures("h264-edit-mid-picture.mp4");
    assert_eq!(&cut[..3], &[(0, 15), (51, 16), (563, 17)]);
    let whole = pictures("h264-bt709-copy.mp4");
    assert_eq!(pictures("h264-fragmented-negative-offsets.mp4"), whole);
}

#[test]
fn a_track_ends_with_its_last_edit_or_picture() {
    for (name, edits) in EDITED {
        let mut reader = Mp4Reader::open(&corpus_dir().join(name)).expect(name);
        let last_picture = played(edits).last().expect("a picture").0 + FRAME;
        let end = edits.last().expect("an edit").2.min(last_picture);
        let found = reader.presented_end(TrackId(1)).expect(name);
        assert_eq!(found, Some(end), "{name}");
    }
}

#[test]
fn a_seek_starts_at_a_keyframe_its_pictures_need() {
    for (name, edits) in EDITED {
        let mut reader = Mp4Reader::open(&corpus_dir().join(name)).expect(name);
        for (time, picture) in played(edits) {
            reader.seek(TrackId(1), time).expect("seek");
            let packets = packets(&mut reader, TrackId(1));
            assert!(packets[0].keyframe, "{name} at {time}");
            let wanted = packets
                .iter()
                .position(|packet| packet.pts == time && !packet.hidden)
                .unwrap_or_else(|| panic!("{name}: picture {picture} at {time} is passed"));
            let keys = packets[..=wanted].iter().filter(|packet| packet.keyframe);
            assert!(keys.count() <= 2, "{name}: {time} is sought too early");
        }
    }
}

const AAC_FRAME: i64 = 1_024;

const EDITED_SOUND: [(&str, Edits); 2] = [
    (
        "h264-edits-off-grid.mp4",
        &[(26_464, 0, 19_680), (60_325, 19_680, 48_720)],
    ),
    (
        "h264-edit-gap.mp4",
        &[(1_024, 0, 33_600), (49_024, 48_000, 91_200)],
    ),
];

fn frame_of(packet: &Packet, frames: &[Bytes]) -> i64 {
    let frame = frames.iter().position(|data| *data == packet.data);
    i64::try_from(frame.expect("a frame")).expect("small")
}

fn sound(packets: &[Packet], frames: &[Bytes]) -> Vec<(i64, i64, i64)> {
    let mut pieces = Vec::<(i64, i64, i64)>::new();
    let mut carried = 0;
    for packet in packets {
        let (front, back) = packet.discard;
        let front = i64::from(front) + carried;
        if packet.hidden {
            carried = (front - packet.duration).max(0);
            continue;
        }
        carried = 0;
        let media = frame_of(packet, frames) * AAC_FRAME + front;
        let start = packet.pts + front;
        let end = packet.pts + packet.duration - i64::from(back);
        match pieces.last_mut() {
            Some((from, until, first)) if *until == start && media - *first == start - *from => {
                *until = end;
            }
            _ => pieces.push((start, end, media)),
        }
    }
    pieces
}

#[test]
fn sound_plays_from_the_first_to_the_last_sample_of_every_edit() {
    let track = TrackId(2);
    let open = |name: &str| Mp4Reader::open(&corpus_dir().join(name)).expect("open");
    let frames = packets(&mut open("h264-bt709-copy.mp4"), track)
        .into_iter()
        .map(|packet| packet.data)
        .collect::<Vec<_>>();
    for (name, edits) in EDITED_SOUND {
        let mut reader = open(name);
        let played = edits
            .iter()
            .map(|&(media_time, start, end)| (start, end, media_time))
            .collect::<Vec<_>>();
        assert_eq!(
            sound(&packets(&mut reader, track), &frames),
            played,
            "{name}"
        );
        for (piece, (start, end, media)) in played.iter().enumerate() {
            for time in [*start, *start + 1, i64::midpoint(*start, *end), *end - 1] {
                reader.seek(track, time - 2 * AAC_FRAME).expect("seek");
                let after = packets(&mut reader, track);
                let covers = |packet: &Packet| {
                    !packet.hidden && packet.pts <= time && time < packet.pts + packet.duration
                };
                let wanted = after.iter().position(covers).expect("the packet");
                let run_in = after[..=wanted]
                    .iter()
                    .rev()
                    .map(|packet| frame_of(packet, &frames))
                    .collect::<Vec<_>>();
                let from_the_first = run_in == [1, 0];
                assert!(run_in.len() > 2 || from_the_first, "{name} at {time}");
                assert!(
                    run_in[..3.min(run_in.len())]
                        .windows(2)
                        .all(|pair| pair[1] == pair[0] - 1),
                    "{name} at {time}: {run_in:?}"
                );
                let found = sound(&after, &frames);
                let later = found.len() - (played.len() - piece);
                let (from, until, first) = found[later];
                assert!(from <= time && until == *end, "{name} at {time}: {found:?}");
                assert_eq!(first - from, media - start, "{name} at {time}");
                assert_eq!(found[later + 1..], played[piece + 1..], "{name} at {time}");
            }
        }
    }
}

#[test]
fn only_files_ffmpeg_misplaces_have_picture_edits() {
    let mut files = std::fs::read_dir(corpus_dir())
        .expect("corpus")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.extension().is_some_and(|extension| {
                ["mp4", "mov", "m4a"]
                    .iter()
                    .any(|known| extension == *known)
            })
        })
        .filter(|path| {
            let file = std::fs::File::open(path).expect("open");
            picture_edits(file).is_ok_and(|edits| edits.is_some())
        })
        .map(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    files.sort();
    assert_eq!(
        files,
        [
            "h264-edit-first-offset.mp4",
            "h264-edit-gap.mp4",
            "h264-edit-mid-picture.mp4",
            "h264-edits-off-grid.mp4",
            "h264-fragmented-negative-offsets.mp4",
            "h264-two-edits.mp4",
        ]
    );
}

#[test]
fn the_pictures_of_a_later_fragment_are_read_when_asked_for() {
    let name = "h264-fragmented-negative-offsets.mp4";
    let mut reader = Mp4Reader::open(&corpus_dir().join(name)).expect("open");
    let mut expected = packets(&mut reader, TrackId(1));
    let file = std::fs::File::open(corpus_dir().join(name)).expect("open");
    let mut edits = picture_edits(file).expect("read").expect("edits");
    let track = edits.tracks()[0];
    let first = edits.pictures(track).len();
    assert!(first < expected.len(), "{first}");
    let bytes = Bytes::from(std::fs::read(corpus_dir().join(name)).expect("read"));
    expected.reverse();
    for packet in &expected {
        let position = bytes
            .windows(packet.data.len())
            .position(|window| window == packet.data)
            .expect("in the file");
        let picture = edits.picture_at(track, position as u64).expect("read");
        let picture = picture.expect("a picture");
        assert_eq!((picture.pts, picture.dts), (packet.pts, packet.dts));
        assert_eq!(picture.demuxed_pts - picture.pts, edits.delay(track));
    }
    assert_eq!(edits.picture_at(track, 1).expect("read"), None);
}
