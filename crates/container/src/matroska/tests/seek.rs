use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use bytes::BytesMut;

use super::expected;
use super::hostile::file;
use crate::matroska::ebml::{id, put_float, put_id, put_master, put_uint};
use crate::mp4::tests::cut::packets_to_the_cut;
use crate::mp4::tests::{cases_dir, corpus_dir, packets};
use crate::tests::CountedReads;
use crate::{ContainerReader, MatroskaReader, Packet};

fn every_file() -> Vec<PathBuf> {
    let expected = expected();
    let mut paths = expected["files"]
        .as_object()
        .expect("files")
        .keys()
        .map(|name| corpus_dir().join(name))
        .collect::<Vec<_>>();
    paths.extend(
        expected["fixtures"]
            .as_object()
            .expect("fixtures")
            .keys()
            .map(|name| cases_dir().join(name)),
    );
    paths
}

/// The packet a seek to `target` should land on: the last keyframe at or before it in decode
/// order, else the first packet.
fn landing(read: &[Packet], target: i64) -> usize {
    read.iter()
        .rposition(|packet| packet.keyframe && packet.pts <= target)
        .unwrap_or(0)
}

#[test]
fn seeks_land_on_the_last_keyframe_at_or_before_the_target() {
    let mut failures = Vec::new();
    for path in every_file() {
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let mut reader = MatroskaReader::open(&path).expect("open");
        let tracks = reader.tracks().to_vec();
        let linear = tracks
            .iter()
            .map(|track| packets(&mut reader, track.id))
            .collect::<Vec<_>>();
        for (track, read) in tracks.iter().zip(&linear) {
            if read.is_empty() {
                continue;
            }
            let mut targets = vec![i64::MIN, read[0].pts - 1, i64::MAX];
            for packet in read.iter().step_by(3) {
                targets.extend([packet.pts - 1, packet.pts, packet.pts + 1]);
            }
            for target in targets {
                let expected = landing(read, target);
                let found = reader.seek(track.id, target).expect("seek");
                let next = reader.next_packet(track.id).expect("packet");
                let ours = (
                    found,
                    next.as_ref()
                        .map(|packet| (packet.pts, packet.data.clone())),
                );
                let theirs = (
                    Some(read[expected].pts),
                    Some((read[expected].pts, read[expected].data.clone())),
                );
                if ours.0 != theirs.0 || ours.1 != theirs.1 {
                    failures.push(format!(
                        "{name} track {} seek {target}: lands at {:?}, expected {:?}",
                        track.id.0,
                        ours.1.map(|(pts, _)| pts),
                        read[expected].pts
                    ));
                    continue;
                }
                // The packets after the landing follow in file order with the same times.
                let after = (0..4)
                    .map_while(|_| reader.next_packet(track.id).expect("packet"))
                    .collect::<Vec<_>>();
                let same = after.iter().zip(&read[expected + 1..]).all(|(a, b)| {
                    (a.pts, a.keyframe, &a.data, a.discard)
                        == (b.pts, b.keyframe, &b.data, b.discard)
                });
                if !same || after.len() != (read.len() - expected - 1).min(4) {
                    failures.push(format!(
                        "{name} track {} seek {target}: the packets after the landing differ",
                        track.id.0
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn tracks_read_at_different_positions_from_one_reader() {
    let path = corpus_dir().join("matroska-laced.mkv");
    let mut reader = MatroskaReader::open(&path).expect("open");
    let tracks = reader.tracks().to_vec();
    let linear = tracks
        .iter()
        .map(|track| packets(&mut reader, track.id))
        .collect::<Vec<_>>();
    for track in &tracks {
        reader.seek(track.id, i64::MIN).expect("seek");
    }
    let mut interleaved = vec![Vec::new(); tracks.len()];
    let mut open = vec![true; tracks.len()];
    while open.iter().any(|open| *open) {
        for (index, track) in tracks.iter().enumerate() {
            // Track 2 runs ahead of the others three packets at a time.
            for _ in 0..if index == 1 { 3 } else { 1 } {
                match reader.next_packet(track.id).expect("packet") {
                    Some(packet) => interleaved[index].push(packet),
                    None => open[index] = false,
                }
            }
        }
    }
    assert_eq!(interleaved, linear);
}

#[test]
fn a_file_held_in_memory_reads_as_the_file_does() {
    let path = corpus_dir().join("matroska-groups.mkv");
    let mut from_file = MatroskaReader::open(&path).expect("open");
    let mut from_memory =
        MatroskaReader::new(Cursor::new(std::fs::read(&path).expect("read"))).expect("open");
    assert_eq!(from_file.tracks(), from_memory.tracks());
    for track in from_file.tracks().to_vec() {
        assert_eq!(
            packets(&mut from_file, track.id),
            packets(&mut from_memory, track.id)
        );
    }
}

#[test]
fn only_the_first_packet_carries_the_codec_delay_however_it_is_reached() {
    let path = corpus_dir().join("audio-seek-libopus.webm");
    let mut reader = MatroskaReader::open(&path).expect("open");
    let track = reader.tracks()[0].id;
    let audio = reader.tracks()[0].audio.clone().expect("audio");
    // `SeekPreRoll` of 80 ms in 48 kHz samples, as the priming is counted.
    assert_eq!(audio.seek_preroll, Some(3_840));
    // A seek first: the reader has not read the track's start yet.
    reader.seek(track, 1_000).expect("seek");
    let later = reader.next_packet(track).expect("packet").expect("some");
    assert_eq!(later.discard.0, 0);
    for target in [i64::MIN, 0] {
        reader.seek(track, target).expect("seek");
        let first = reader.next_packet(track).expect("packet").expect("some");
        assert_eq!(first.discard.0, 312, "seek to {target}");
        let second = reader.next_packet(track).expect("packet").expect("some");
        assert_eq!(second.discard.0, 0);
    }
}

#[test]
fn the_segment_states_the_files_duration_as_ffmpeg_reports_it() {
    let duration = |name: &str| {
        MatroskaReader::open(&corpus_dir().join(name))
            .expect("open")
            .file_duration()
            .map(alpha2_time::MediaTime::ticks)
    };
    assert_eq!(duration("h264-bt709-copy.mkv"), Some(240_000));
    assert_eq!(duration("frame-rounding-late.mkv"), Some(300_240));
    assert_eq!(duration("audio-pts-ahead.mkv"), None);
    let mp4 = crate::open(&corpus_dir().join("h264-bt709-copy.mp4")).expect("open");
    assert_eq!(mp4.file_duration(), None);
}

const PICTURES: u64 = 1;
const SOUND: u64 = 2;
const UNKNOWN_SIZE: [u8; 8] = [0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];

fn master(element: u32, children: impl FnOnce(&mut BytesMut)) -> Vec<u8> {
    let mut body = BytesMut::new();
    children(&mut body);
    let mut out = BytesMut::new();
    put_master(&mut out, element, &body);
    out.to_vec()
}

fn track_entry(number: u64) -> Vec<u8> {
    master(id::TRACK_ENTRY, |entry| {
        put_uint(entry, id::TRACK_NUMBER, number);
        put_uint(entry, id::TRACK_UID, number);
        put_uint(entry, id::TRACK_TYPE, number);
        let codec: &[u8] = if number == PICTURES {
            b"V_VP9"
        } else {
            b"A_PCM/INT/LIT"
        };
        put_master(entry, id::CODEC_ID, codec);
        let detail = if number == PICTURES {
            master(id::VIDEO, |video| {
                put_uint(video, id::PIXEL_WIDTH, 64);
                put_uint(video, id::PIXEL_HEIGHT, 64);
            })
        } else {
            master(id::AUDIO, |audio| {
                put_float(audio, id::SAMPLING_FREQUENCY, 48_000.0);
                put_uint(audio, id::CHANNELS, 2);
                put_uint(audio, id::BIT_DEPTH, 16);
            })
        };
        entry.extend_from_slice(&detail);
    })
}

fn block_group(track: u64, duration_ms: u64, frame: &[u8]) -> Vec<u8> {
    let number = u8::try_from(track).expect("a small track number");
    let block = [&[0x80 | number, 0, 0, 0], frame].concat();
    master(id::BLOCK_GROUP, |group| {
        put_master(group, id::BLOCK, &block);
        put_uint(group, id::BLOCK_DURATION, duration_ms);
    })
}

fn cluster(time: u64, sized: bool, blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut body = BytesMut::new();
    put_uint(&mut body, id::CLUSTER_TIMESTAMP, time);
    body.extend_from_slice(&blocks.concat());
    let mut out = BytesMut::new();
    if sized {
        put_master(&mut out, id::CLUSTER, &body);
    } else {
        put_id(&mut out, id::CLUSTER);
        out.extend_from_slice(&UNKNOWN_SIZE);
        out.extend_from_slice(&body);
    }
    out.to_vec()
}

fn segment(
    tracks: &[u64],
    stated_ms: Option<f64>,
    clusters: &[Vec<u8>],
    cued_track: Option<u64>,
) -> Vec<u8> {
    let head = file("80", "").len() - 5;
    let mut data = file("80", "")[..head].to_vec();
    let start = data.len();
    data.extend(master(id::INFO, |info| {
        put_uint(info, id::TIMESTAMP_SCALE, 1_000_000);
        if let Some(duration) = stated_ms {
            put_float(info, id::DURATION, duration);
        }
    }));
    data.extend(master(id::TRACKS, |list| {
        for track in tracks {
            list.extend_from_slice(&track_entry(*track));
        }
    }));
    let index = cued_track.map(|track| {
        let with_eight_byte_positions = |first: usize| {
            let mut at = first;
            master(id::CUES, |list| {
                for (time, cluster) in clusters.iter().enumerate() {
                    let positions = master(id::CUE_TRACK_POSITIONS, |positions| {
                        put_uint(positions, id::CUE_TRACK, track);
                        put_master(
                            positions,
                            id::CUE_CLUSTER_POSITION,
                            &(at as u64).to_be_bytes(),
                        );
                    });
                    list.extend_from_slice(&master(id::CUE_POINT, |point| {
                        put_uint(point, id::CUE_TIME, time as u64 * 1_000);
                        point.extend_from_slice(&positions);
                    }));
                    at += cluster.len();
                }
            })
        };
        let length = with_eight_byte_positions(0).len();
        with_eight_byte_positions(data.len() - start + length)
    });
    data.extend(index.unwrap_or_default());
    for cluster in clusters {
        data.extend_from_slice(cluster);
    }
    data
}

fn ends(data: Vec<u8>) -> Vec<Option<i64>> {
    let mut reader = MatroskaReader::new(Cursor::new(data)).expect("open");
    let tracks = reader.tracks().to_vec();
    tracks
        .iter()
        .map(|track| reader.presented_end(track.id).expect("end"))
        .collect()
}

fn walked_ends(data: Vec<u8>) -> Vec<Option<i64>> {
    let mut reader = MatroskaReader::new(Cursor::new(data)).expect("open");
    let tracks = reader.tracks().to_vec();
    tracks
        .iter()
        .map(|track| {
            let (read, _) = packets_to_the_cut(&mut reader, track.id);
            read.iter().map(|packet| packet.pts + packet.duration).max()
        })
        .collect()
}

#[test]
fn the_end_is_the_last_packets_and_not_the_stated_duration() {
    let clusters = [1_000, 2_000, 3_000]
        .map(|time| cluster(time, true, &[block_group(PICTURES, 500, b"frame")]));
    for stated in [Some(3_500.0), Some(2_500.0), None] {
        let data = segment(&[PICTURES], stated, &clusters, None);
        assert_eq!(ends(data), [Some(3_500)], "stated {stated:?}");
    }
}

#[test]
fn a_live_file_without_sizes_or_duration_has_an_end() {
    let groups = std::fs::read(corpus_dir().join("matroska-groups.mkv")).expect("read");
    let frame = vec![0; 100_000];
    let clusters = (0..40)
        .map(|second| {
            let blocks = [
                block_group(PICTURES, 1_000, &frame),
                block_group(SOUND, 1_000, &frame),
            ];
            cluster(second * 1_000, false, &blocks)
        })
        .collect::<Vec<_>>();
    let live = segment(&[PICTURES, SOUND], None, &clusters, None);
    assert_eq!(ends(live.clone()), [Some(40_000), Some(40_000)]);
    for data in [groups, live] {
        for cut in [0, 1, 60, 5_000, 120_000, 220_000] {
            let Some(length) = data.len().checked_sub(cut).filter(|length| *length > 4_000) else {
                continue;
            };
            let data = data[..length].to_vec();
            assert_eq!(ends(data.clone()), walked_ends(data), "cut by {cut}");
        }
    }
}

#[test]
fn a_picture_that_holds_a_cluster_id_is_not_a_cluster() {
    let mut frame = vec![0; 300_000];
    for (at, fake) in [
        (1_000, cluster(900_000, true, &[])),
        (90_000, cluster(900_000, false, &[])),
        (
            200_000,
            cluster(900_000, true, &[block_group(PICTURES, 500, b"fake")]),
        ),
    ] {
        frame[at..at + fake.len()].copy_from_slice(&fake);
    }
    let clusters = (0..20)
        .map(|second| {
            cluster(
                second * 1_000,
                true,
                &[block_group(PICTURES, 1_000, &frame)],
            )
        })
        .collect::<Vec<_>>();
    let data = segment(&[PICTURES], None, &clusters, None);
    assert_eq!(ends(data), [Some(20_000)]);
}

#[test]
fn a_file_full_of_false_clusters_is_read_once() {
    let fake = [&id::CLUSTER.to_be_bytes()[..], &UNKNOWN_SIZE, b"junk"].concat();
    let frame = fake.repeat((4 << 20) / fake.len());
    let clusters = [cluster(0, true, &[block_group(PICTURES, 1_000, &frame)])];
    let data = segment(&[PICTURES], None, &clusters, None);
    let length = data.len() as u64;
    let (source, read) = CountedReads::of(data);
    let mut reader = MatroskaReader::new(source).expect("open");
    let track = reader.tracks()[0].id;
    assert_eq!(reader.presented_end(track).expect("end"), Some(1_000));
    let read = read.load(Ordering::Relaxed);
    assert!(read < 2 * length, "{read} of {length} bytes read");
}

#[test]
fn a_held_picture_outlasts_the_tail() {
    let sound = vec![0; 192_000];
    let mut clusters = vec![cluster(
        0,
        true,
        &[
            block_group(PICTURES, 60_000, b"frame"),
            block_group(SOUND, 1_000, &sound),
        ],
    )];
    clusters.extend(
        (1..40).map(|second| cluster(second * 1_000, true, &[block_group(SOUND, 1_000, &sound)])),
    );
    for cues in [None, Some(SOUND)] {
        let data = segment(&[PICTURES, SOUND], None, &clusters, cues);
        assert_eq!(ends(data), [Some(60_000), Some(40_000)], "cues {cues:?}");
    }
}

#[test]
fn the_end_of_a_long_file_is_read_from_its_tail() {
    let frame = vec![0; 1 << 20];
    let clusters = (0..64)
        .map(|second| {
            cluster(
                second * 1_000,
                true,
                &[block_group(PICTURES, 1_000, &frame)],
            )
        })
        .collect::<Vec<_>>();
    for (cues, most) in [(None, 8 << 20), (Some(PICTURES), 4 << 20)] {
        let data = segment(&[PICTURES], None, &clusters, cues);
        let (source, read) = CountedReads::of(data);
        let mut reader = MatroskaReader::new(source).expect("open");
        let track = reader.tracks()[0].id;
        assert_eq!(reader.presented_end(track).expect("end"), Some(64_000));
        let read = read.load(Ordering::Relaxed);
        assert!(read < most, "{read} bytes read with cues {cues:?}");
    }
}

fn with_last_cue_at(mut data: Vec<u8>, clusters: u64, ms: u64) -> Vec<u8> {
    let cue_time = |time: u64| {
        let mut element = BytesMut::new();
        put_uint(&mut element, id::CUE_TIME, time);
        element.to_vec()
    };
    let (last, moved) = (cue_time((clusters - 1) * 1_000), cue_time(ms));
    assert_eq!(last.len(), moved.len());
    let at = data
        .windows(last.len())
        .position(|bytes| bytes == last)
        .expect("the last cue");
    data[at..at + moved.len()].copy_from_slice(&moved);
    data
}

#[test]
fn a_cue_that_points_past_the_keyframe_changes_no_landing() {
    let clusters = (0..20)
        .map(|second| {
            cluster(
                second * 1_000,
                true,
                &[block_group(PICTURES, 1_000, b"frame")],
            )
        })
        .collect::<Vec<_>>();
    let honest = segment(&[PICTURES], None, &clusters, Some(PICTURES));
    let data = with_last_cue_at(honest, 20, 4_500);
    for second in [0, 4, 5, 12, 18, 19] {
        let mut reader = MatroskaReader::new(Cursor::new(data.clone())).expect("open");
        let track = reader.tracks()[0].id;
        assert_eq!(
            reader.seek(track, second * 1_000 + 600).expect("seek"),
            Some(second * 1_000)
        );
    }
}

#[test]
fn a_failed_read_of_a_matroska_file_is_an_error_of_its_end() {
    let frame = vec![0; 1 << 18];
    let clusters = (0..32)
        .map(|second| {
            cluster(
                second * 1_000,
                true,
                &[block_group(PICTURES, 1_000, &frame)],
            )
        })
        .collect::<Vec<_>>();
    for cues in [None, Some(PICTURES)] {
        let data = segment(&[PICTURES], None, &clusters, cues);
        assert!(crate::tests::check_failed_reads(&data) > 0);
    }
}
