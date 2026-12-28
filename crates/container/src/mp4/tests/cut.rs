use std::io::Cursor;

use super::{cases_dir, corpus_dir};
use crate::{ContainerReader, DemuxError, Mp4Reader, Packet, TrackId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum End {
    Whole,
    Cut { at: Option<i64> },
}

pub(crate) fn packets_to_the_cut(
    reader: &mut dyn ContainerReader,
    track: TrackId,
) -> (Vec<Packet>, End) {
    let mut packets = Vec::new();
    loop {
        match reader.next_packet(track) {
            Ok(Some(packet)) => packets.push(packet),
            Ok(None) => return (packets, End::Whole),
            Err(DemuxError::Truncated { track: named, at }) => {
                assert_eq!(named, track.0);
                return (packets, End::Cut { at });
            }
            Err(error) => panic!("{error}"),
        }
    }
}

pub(crate) fn check_cut(
    cut: &mut dyn ContainerReader,
    whole: &mut dyn ContainerReader,
) -> Vec<usize> {
    let mut counts = Vec::new();
    for track in cut.tracks().to_vec() {
        let (all, whole_end) = packets_to_the_cut(whole, track.id);
        assert_eq!(whole_end, End::Whole);
        let (packets, end) = packets_to_the_cut(cut, track.id);
        assert_eq!(packets, all[..packets.len()]);
        let at = Some(all[packets.len()].pts);
        assert_eq!(end, End::Cut { at });
        assert_eq!(packets_to_the_cut(cut, track.id), (Vec::new(), end));
        cut.seek(track.id, i64::MIN).expect("seek");
        assert_eq!(packets_to_the_cut(cut, track.id).0, packets);
        cut.seek(track.id, i64::MAX).expect("seek");
        assert!(matches!(
            cut.next_packet(track.id),
            Ok(Some(_)) | Err(DemuxError::Truncated { .. })
        ));
        counts.push(packets.len());
    }
    counts
}

fn mp4(data: &[u8]) -> Mp4Reader {
    Mp4Reader::new(Cursor::new(data.to_vec())).expect("opens")
}

#[test]
fn a_cut_file_gives_its_whole_packets_and_then_says_so() {
    let corpus = |name: &str| std::fs::read(corpus_dir().join(name)).expect("corpus file");
    let whole = corpus("h264-pcm-index-first.mov");
    for (name, counts) in [
        ("h264-cut-inside-a-picture.mov", [180, 47]),
        ("h264-cut-between-pictures.mov", [181, 47]),
    ] {
        assert_eq!(
            check_cut(&mut mp4(&corpus(name)), &mut mp4(&whole)),
            counts,
            "{name}"
        );
    }
}

#[test]
fn a_track_ends_cleanly_only_with_all_its_packets() {
    let data = std::fs::read(corpus_dir().join("h264-pcm-index-first.mov")).expect("file");
    let mut whole = mp4(&data);
    let tracks = whole.tracks().to_vec();
    let counts = tracks
        .iter()
        .map(|track| packets_to_the_cut(&mut whole, track.id).0.len())
        .collect::<Vec<_>>();
    for length in (0..data.len()).step_by(2_503) {
        let Ok(mut cut) = Mp4Reader::new(Cursor::new(data[..length].to_vec())) else {
            continue;
        };
        if cut.tracks().len() < tracks.len() {
            continue;
        }
        for (track, count) in tracks.iter().zip(&counts) {
            let (packets, end) = packets_to_the_cut(&mut cut, track.id);
            assert_eq!(end == End::Whole, packets.len() == *count, "{length}");
            let last = packets.iter().map(|packet| packet.pts + packet.duration);
            let presented = cut.presented_end(track.id).expect("end");
            assert_eq!(presented, last.max(), "{length}");
        }
    }
}

#[test]
fn a_fragmented_file_is_cut_inside_a_fragment_and_whole_between_two() {
    let data = std::fs::read(cases_dir().join("container-mp4-fragmented.mp4")).expect("file");
    let mut boxes = Vec::new();
    let mut at = 0;
    while at + 8 <= data.len() {
        boxes.push((at, data[at + 4..at + 8].to_vec()));
        at += u32::from_be_bytes(data[at..at + 4].try_into().expect("size")) as usize;
    }
    let last = boxes
        .iter()
        .rfind(|(_, kind)| kind == b"moof")
        .expect("fragment")
        .0;
    let end_at = |length: usize| {
        let mut reader = mp4(&data[..length]);
        let track = reader.tracks()[0].id;
        let (packets, end) = packets_to_the_cut(&mut reader, track);
        (packets.len(), end != End::Whole)
    };
    let (before, cut) = end_at(last);
    assert!(before > 0 && !cut);
    assert_eq!(end_at(last + 40), (before, true));
    let header = u32::from_be_bytes(data[last..last + 4].try_into().expect("size")) as usize;
    let (inside, cut) = end_at(last + header + 2000);
    assert!(inside >= before && cut);
    let (all, cut) = end_at(data.len());
    assert!(all > inside && !cut);
}
