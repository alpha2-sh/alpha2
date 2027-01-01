use bytes::Bytes;

use super::corpus_dir;
use crate::mp4::boxes::children;
use crate::{
    ContainerReader, FourCc, Mp4Reader, SoundTrack, TrackId, sound_settings_change, sound_tracks,
};

const JOINED: [(&str, [&[u8; 4]; 2], bool); 8] = [
    ("aac-joined.m4a", [b"mp4a", b"mp4a"], true),
    ("joined-aac-alac.m4a", [b"mp4a", b"alac"], true),
    ("joined-aac-equal.m4a", [b"mp4a", b"mp4a"], false),
    ("joined-aac-mono-stereo.m4a", [b"mp4a", b"mp4a"], true),
    ("joined-alac-depths.m4a", [b"alac", b"alac"], true),
    ("joined-alac-rates.m4a", [b"alac", b"alac"], true),
    ("joined-alac-stereo-mono.m4a", [b"alac", b"alac"], true),
    ("joined-flac-depths.mp4", [b"fLaC", b"fLaC"], true),
];

fn inside(bytes: &Bytes, path: &[&[u8; 4]]) -> Bytes {
    let mut found = bytes.clone();
    for (depth, kind) in path.iter().enumerate() {
        let next = children(&found)
            .into_iter()
            .find(|child| &child.kind.0 == *kind)
            .expect("a box of the path");
        found = if depth + 1 == path.len() {
            next.bytes
        } else {
            next.bytes.slice(next.header..)
        };
    }
    found
}

#[test]
fn the_parts_of_joined_sound_are_told_from_the_headers() {
    for (name, formats, changes) in JOINED {
        let path = corpus_dir().join(name);
        let file = std::fs::File::open(&path).expect(name);
        assert_eq!(
            sound_tracks(file).expect(name),
            [SoundTrack {
                id: TrackId(1),
                formats: formats.iter().map(|format| FourCc(**format)).collect(),
                edits: 1,
            }],
            "{name}"
        );
        let reader = Mp4Reader::open(&path).expect(name);
        assert_eq!(reader.descriptions(TrackId(1)), [0, 1], "{name}");

        let file = Bytes::from(std::fs::read(&path).expect(name));
        let ftyp = inside(&file, &[b"ftyp"]);
        let stsd = inside(
            &file,
            &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"],
        );
        assert_eq!(sound_settings_change(&ftyp[8..], &stsd), changes, "{name}");
    }
}

#[test]
fn a_file_of_one_part_has_one_description() {
    let path = corpus_dir().join("aac-joined-first.m4a");
    let file = std::fs::File::open(&path).expect("file");
    let tracks = sound_tracks(file).expect("tracks");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].formats, [FourCc(*b"mp4a")]);
    let reader = Mp4Reader::open(&path).expect("reader");
    assert_eq!(reader.descriptions(TrackId(1)), [0]);
}
