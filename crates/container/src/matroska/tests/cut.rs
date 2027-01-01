use std::io::Cursor;

use super::super::ebml::{self, id};
use crate::mp4::tests::corpus_dir;
use crate::mp4::tests::cut::{End, check_cut, packets_to_the_cut};
use crate::{ContainerReader, MatroskaReader};

fn corpus(name: &str) -> Vec<u8> {
    std::fs::read(corpus_dir().join(name)).expect("corpus file")
}

fn matroska(data: &[u8]) -> MatroskaReader<'static> {
    MatroskaReader::new(Cursor::new(data.to_vec())).expect("opens")
}

fn elements(data: &[u8]) -> Vec<(u32, usize, usize, usize)> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(header) = data.get(at..).and_then(ebml::header) {
        let payload = at + header.len;
        let end = if header.id == id::SEGMENT {
            payload
        } else {
            payload + usize::try_from(header.size.expect("a size")).expect("fits")
        };
        found.push((header.id, at, payload, end));
        at = end;
    }
    found
}

fn without_sizes(mut data: Vec<u8>, element: u32) -> Vec<u8> {
    for (_, at, payload, _) in elements(&data)
        .into_iter()
        .filter(|(found, ..)| *found == element)
    {
        let size = at + 4..payload;
        data[size.start] = u8::try_from((1_u16 << (9 - size.len())) - 1).expect("fits");
        data[size.start + 1..size.end].fill(0xff);
    }
    data
}

fn ends(data: &[u8]) -> Vec<(usize, bool)> {
    let mut reader = matroska(data);
    let ends = reader
        .tracks()
        .to_vec()
        .iter()
        .map(|track| {
            let (packets, end) = packets_to_the_cut(&mut reader, track.id);
            (packets.len(), end != End::Whole)
        })
        .collect::<Vec<_>>();
    let cut = ends.iter().any(|(_, cut)| *cut);
    assert_eq!(matroska(data).is_cut_off(None).expect("read"), cut);
    let clusters = data
        .windows(4)
        .enumerate()
        .filter(|(_, bytes)| *bytes == id::CLUSTER.to_be_bytes())
        .map(|(at, _)| u64::try_from(at).expect("fits"));
    for from in clusters.chain([u64::try_from(data.len()).expect("fits") + 9]) {
        let mut reader = matroska(data);
        assert_eq!(reader.is_cut_off(Some(from)).expect("read"), cut, "{from}");
    }
    ends
}

#[test]
fn a_cut_file_gives_its_whole_packets_and_then_says_so() {
    let whole = corpus("h264-pcm-index-first.mkv");
    let mut cut = matroska(&corpus("h264-cut-inside-a-picture.mkv"));
    assert_eq!(check_cut(&mut cut, &mut matroska(&whole)), [180, 47]);
    let mut between = matroska(&whole[..110_405]);
    assert_eq!(check_cut(&mut between, &mut matroska(&whole)), [181, 47]);
}

#[test]
fn a_track_ends_cleanly_only_with_all_its_packets() {
    let data = corpus("h264-pcm-index-first.mkv");
    let whole = ends(&data);
    let clusters = elements(&data)
        .into_iter()
        .filter(|(found, ..)| *found == id::CLUSTER)
        .map(|(.., end)| end)
        .collect::<Vec<_>>();
    let media = *clusters.last().expect("a cluster");
    let lengths = (0..data.len())
        .step_by(2_503)
        .chain(clusters)
        .chain([media + 10, data.len() - 1]);
    for length in lengths {
        let Ok(mut reader) = MatroskaReader::new(Cursor::new(data[..length].to_vec())) else {
            continue;
        };
        if reader.tracks().is_empty() {
            continue;
        }
        for (track, (count, _)) in reader.tracks().to_vec().iter().zip(&whole) {
            let (packets, end) = packets_to_the_cut(&mut reader, track.id);
            assert_eq!(end == End::Whole, length >= media, "{length}");
            assert!(length < media || packets.len() == *count, "{length}");
        }
        assert_eq!(reader.is_cut_off(None).expect("read"), length < media);
    }
}

#[test]
fn a_live_file_promises_only_its_elements() {
    let sized = corpus("h264-pcm-index-first.mkv");
    let clusters = elements(&sized)
        .into_iter()
        .filter(|(found, ..)| *found == id::CLUSTER)
        .collect::<Vec<_>>();
    let (_, start, _, _) = clusters[6];
    let segment = without_sizes(sized, id::SEGMENT);
    assert!(ends(&segment[..start]).iter().all(|(_, cut)| !cut));
    assert!(ends(&segment[..110_405]).iter().all(|(_, cut)| *cut));
    let live = without_sizes(segment.clone(), id::CLUSTER);
    let between = ends(&live[..110_405]);
    assert_eq!(between, [(181, false), (47, false)]);
    assert_eq!(ends(&live[..109_916]), [(180, true), (47, true)]);
}
