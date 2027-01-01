use std::io::Cursor;
use std::sync::atomic::Ordering;

use bytes::BytesMut;

use crate::matroska::ebml::{id, put_master};
use crate::tests::CountedReads;
use crate::{blocks_lost_between, whole_blocks_lost_after};

const PICTURES: u8 = 1;
const SOUND: u8 = 2;
const VOID: u32 = 0xec;
const ATTACHMENTS: u32 = 0x1941_a469;
const TAGS: u32 = 0x1254_c367;

fn element(name: u32, body: &[u8]) -> Vec<u8> {
    let mut out = BytesMut::new();
    put_master(&mut out, name, body);
    out.to_vec()
}

fn block(track: u8, payload: &[u8]) -> Vec<u8> {
    element(
        id::SIMPLE_BLOCK,
        &[&[0x80 | track, 0, 0, 0x80], payload].concat(),
    )
}

struct File {
    data: Vec<u8>,
    first: u64,
    last: u64,
}

const FIRST: &[u8] = b"the first picture";
const LAST: &[u8] = b"the last picture";

fn file(in_cluster: &[u8], between: &[u8], after: &[u8]) -> File {
    let first = element(
        id::CLUSTER,
        &[block(PICTURES, FIRST), in_cluster.to_vec()].concat(),
    );
    let last = element(id::CLUSTER, &block(PICTURES, LAST));
    let data = [
        element(id::EBML, &[]),
        element(
            id::SEGMENT,
            &[&first[..], between, &last[..], after].concat(),
        ),
    ]
    .concat();
    let payload = |frame: &[u8]| {
        let at = data
            .windows(frame.len())
            .position(|window| window == frame)
            .expect("the picture");
        at as u64 - 4
    };
    let (first, last) = (payload(FIRST), payload(LAST));
    File { data, first, last }
}

fn lost(file: &File) -> bool {
    blocks_lost_between(
        Cursor::new(file.data.clone()),
        Some(file.first),
        Some(file.last),
    )
    .expect("read")
}

#[test]
fn blocks_of_the_same_track_or_bytes_of_no_element_are_lost() {
    let picture = block(PICTURES, b"a picture");
    let group = element(
        id::BLOCK_GROUP,
        &element(id::BLOCK, &[0x80 | PICTURES, 0, 0, 0, 1, 2, 3]),
    );
    let cluster = element(id::CLUSTER, &picture);
    for (in_cluster, between) in [
        (&picture[..], &[][..]),
        (&group, &[]),
        (&[], &cluster),
        (&[0x5c, 0xff, 0xff, 1, 2, 3], &[]),
    ] {
        assert!(lost(&file(in_cluster, between, &[])), "{in_cluster:x?}");
    }
}

#[test]
fn a_pause_other_tracks_and_other_elements_lose_nothing() {
    let sound = block(SOUND, b"sound");
    let others = [
        element(ATTACHMENTS, &[0xff; 300]),
        element(TAGS, &[7; 20]),
        element(id::CUES, &[0; 9]),
        element(VOID, &[0; 50]),
        element(id::CLUSTER, &sound),
    ]
    .concat();
    for (in_cluster, between) in [
        (&[][..], &[][..]),
        (&sound, &others),
        (&[0; 5_000], &[0; 9_000]),
    ] {
        assert!(!lost(&file(in_cluster, between, &[])));
    }
}

#[test]
fn what_follows_the_last_block_is_looked_through_to_the_end_of_the_segment() {
    let lost_after = |after: &[u8], past_the_segment: &[u8]| {
        let file = file(&[], &[], after);
        let data = [&file.data[..], past_the_segment].concat();
        blocks_lost_between(Cursor::new(data), Some(file.last), None).expect("read")
    };
    let cues = element(id::CUES, &[0; 9]);
    assert!(!lost_after(&[], &[]));
    assert!(!lost_after(&cues, &[]));
    assert!(!lost_after(&cues, &[0x5c; 40]));
    assert!(lost_after(
        &element(id::CLUSTER, &block(PICTURES, b"more")),
        &[]
    ));
    let too_long = [&[0xa3, 0x90, 0x80 | SOUND, 0, 0, 0x80][..], &[0; 3]].concat();
    assert!(lost_after(&element(id::CLUSTER, &too_long), &[]));
    assert!(!lost_after(&[0x1c, 0x53, 0xbb, 0x6b, 0x90, 0, 0], &[]));
}

#[test]
fn a_block_that_the_end_of_the_file_cuts_is_not_lost_to_damage() {
    let more = element(
        id::CLUSTER,
        &block(PICTURES, b"a picture after the last one"),
    );
    let whole = file(&[], &[], &more);
    let cut_to = |length: usize| {
        let data = Cursor::new(whole.data[..length].to_vec());
        whole_blocks_lost_after(data, whole.last).expect("read")
    };
    let length = whole.data.len();
    assert!(cut_to(length));
    for length in length - more.len()..length {
        assert!(!cut_to(length), "{length}");
    }
    let damaged = file(&[], &[], &[&[0x5c; 40][..], &more].concat());
    let cut = Cursor::new(damaged.data[..damaged.data.len() - 1].to_vec());
    assert!(whole_blocks_lost_after(cut, damaged.last).expect("read"));
}

#[test]
fn a_pause_is_looked_through_by_its_headers() {
    let sound = (0..40)
        .flat_map(|_| block(SOUND, &vec![3; 100_000]))
        .collect::<Vec<_>>();
    let file = file(&sound, &[], &[]);
    let (source, read) = CountedReads::of(file.data.clone());
    let lost = blocks_lost_between(source, Some(file.first), Some(file.last)).expect("read");
    assert!(!lost);
    let read = read.load(Ordering::Relaxed);
    assert!(read < 400_000, "{read} of {} bytes", file.data.len());
}
