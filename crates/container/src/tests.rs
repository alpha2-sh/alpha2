use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::mp4::tests::cut::packets_to_the_cut;

pub(crate) struct CountedReads {
    inner: Cursor<Vec<u8>>,
    read: Arc<AtomicU64>,
}

impl CountedReads {
    pub(crate) fn of(data: Vec<u8>) -> (Self, Arc<AtomicU64>) {
        let read = Arc::new(AtomicU64::new(0));
        let source = Self {
            inner: Cursor::new(data),
            read: Arc::clone(&read),
        };
        (source, read)
    }
}

impl Read for CountedReads {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.read.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

impl Seek for CountedReads {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

fn track(kind: TrackKind, codec: AudioCodec, default: bool) -> TrackInfo {
    TrackInfo {
        id: TrackId(1),
        kind,
        timescale: 1_000,
        duration: None,
        language: None,
        title: None,
        default,
        enabled: false,
        video: None,
        audio: (kind == TrackKind::Audio).then(|| AudioTrack {
            codec,
            codec_private: Bytes::new(),
            sample_rate: 48_000,
            channels: 1,
            speakers: None,
            bits_per_sample: None,
            priming: 0,
            seek_preroll: None,
        }),
    }
}

#[test]
fn the_default_track_is_the_first_flagged_one_else_the_first_that_plays() {
    let other = AudioCodec::Other(FourCc(*b"ima4"));
    assert!(AudioCodec::Other(FourCc(*b"alaw")).is_source_sound());
    let tracks = [
        track(TrackKind::Video, other, false),
        track(TrackKind::Audio, other, true),
        track(TrackKind::Audio, AudioCodec::Dts, false),
        track(TrackKind::Audio, AudioCodec::Mp2, true),
        track(TrackKind::Audio, AudioCodec::Aac, true),
    ];
    assert_eq!(default_track(&tracks, TrackKind::Audio), Some(3));
    assert_eq!(default_track(&tracks[..3], TrackKind::Audio), Some(2));
    assert_eq!(default_track(&tracks[..2], TrackKind::Audio), None);
    assert_eq!(default_track(&tracks, TrackKind::Video), Some(0));
    assert_eq!(default_track(&tracks, TrackKind::Other), None);
}

#[test]
fn files_are_recognized_by_their_first_bytes() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
    for (name, expected) in [
        ("h264-bt709-copy.mp4", Some(ContainerFormat::Mp4)),
        ("audio-lcr.mov", Some(ContainerFormat::Mp4)),
        ("cover-art.m4a", Some(ContainerFormat::Mp4)),
        ("h264-bt709-copy.mkv", Some(ContainerFormat::Matroska)),
        ("vp9.webm", Some(ContainerFormat::Matroska)),
        ("audio-quad.wav", Some(ContainerFormat::Wav)),
        ("audio-adts.aac", Some(ContainerFormat::Adts)),
        ("audio-flac-4.0.flac", Some(ContainerFormat::Flac)),
        ("audio-vorbis-5.1.ogg", Some(ContainerFormat::Ogg)),
        ("h264-bt709-copy.ts", None),
        ("odd-dimensions.avi", None),
        ("parity-image.png", None),
    ] {
        let head = std::fs::read(corpus.join(name)).expect(name);
        let found = sniff(&head[..head.len().min(4096)]);
        match expected {
            Some(format) => assert_eq!(found.ok(), Some(format), "{name}"),
            None => assert!(
                matches!(found, Err(DemuxError::Unsupported(_))),
                "{name}: {found:?}"
            ),
        }
    }
}

fn readable_corpus() -> Vec<(String, std::path::PathBuf)> {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
    let mut files = std::fs::read_dir(corpus)
        .expect("corpus")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_file() && open(path).is_ok())
        .map(|path| {
            let name = path.file_name().expect("name").to_string_lossy();
            (name.into_owned(), path)
        })
        .collect::<Vec<_>>();
    files.sort();
    files
}

/// Where the packets [`ContainerReader::next_packet`] hands out end. Ogg packets are timed
/// without the samples they discard.
pub(crate) fn end_of_packets(
    name: &str,
    reader: &mut dyn ContainerReader,
    track: &TrackInfo,
) -> Option<i64> {
    reader.seek(track.id, i64::MIN).expect("seek");
    let rate = track.audio.as_ref().map_or(1, |audio| audio.sample_rate);
    let mut latest = None;
    for packet in packets_to_the_cut(reader, track.id).0 {
        if packet.hidden {
            continue;
        }
        let discard = if std::path::Path::new(name)
            .extension()
            .is_some_and(|ext| ext == "ogg" || ext == "oga")
        {
            0
        } else {
            packet.discard.1
        };
        let discard = audio::rescale(discard.into(), track.timescale.into(), rate.into());
        latest = latest.max(Some(packet.pts + packet.duration - discard));
    }
    latest
}

#[test]
fn a_presented_end_is_where_the_last_packet_ends() {
    let files = readable_corpus();
    assert!(files.len() > 100, "{}", files.len());
    let mut cut_by_edits = Vec::new();
    let mut failures = Vec::new();
    for (name, path) in &files {
        let mut walked = open(path).expect(name);
        let mut reader = open(path).expect(name);
        for track in reader.tracks().to_vec() {
            let mut expected = end_of_packets(name, walked.as_mut(), &track);
            let found = reader.presented_end(track.id).expect(name);
            if let Ok(mp4) = Mp4Reader::open(path)
                && let Some(limit) = mp4.edit_end(track.id)
                && expected.is_some_and(|end| end > limit)
            {
                expected = Some(limit);
                cut_by_edits.push(name.as_str());
            }
            if found != expected {
                failures.push(format!(
                    "{name} track {}: {found:?}, its packets end at {expected:?}",
                    track.id.0
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(
        cut_by_edits,
        [
            "audio-ac3-5.1-stereo-entry.mp4",
            "audio-ac3-5.1.mp4",
            "audio-eac3-5.0.mp4",
            "audio-eac3-mono-stereo-entry.mp4",
            "audio-eac3-three-blocks.mp4",
            "h264-edit-gap.mp4",
            "h264-edit-mid-picture.mp4",
            "h264-edit-mid-picture.mp4",
            "h264-edits-off-grid.mp4",
            "h264-edits-off-grid.mp4",
            "h264-frame-count-2398.mp4"
        ]
    );
}

#[test]
fn presented_ends_of_known_files() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
    for (name, ticks) in [
        ("audio-he-aac-v2.m4a", 256_000),
        ("audio-opus-5.1-continued.ogg", 37_620),
        ("audio-quad.wav", 12_000),
        ("audio-mp3-lame.mp3", 63_007),
        ("h264-bt709-copy.mp4", 240_000),
        ("cfr-bt709-limited.mp4", 48_048),
        ("h264-two-edits.mp4", 120_000),
        ("audio-ac3-5.1.mp4", 59_280),
    ] {
        let mut reader = open(&corpus.join(name)).expect(name);
        let end = reader
            .tracks()
            .to_vec()
            .iter()
            .filter_map(|track| {
                let end = reader.presented_end(track.id).expect(name)?;
                Some(audio::rescale(end, 120_000, track.timescale.into()))
            })
            .max();
        assert_eq!(end, Some(ticks), "{name}");
    }
}

pub(crate) fn check_failed_reads(data: &[u8]) -> usize {
    let mut whole = open_source(Box::new(Cursor::new(data.to_vec()))).expect("a container");
    let tracks = whole.tracks().to_vec();
    let ends = tracks
        .iter()
        .map(|track| whole.presented_end(track.id).expect("an end"))
        .collect::<Vec<_>>();
    let mut failures = 0;
    for part in 0..=16 {
        let at = (data.len() as u64 - 1) * part / 16;
        let (source, failed) = alpha2_test_support::FailsOnce::at(at, data.to_vec());
        let failed = || failed.load(Ordering::Relaxed);
        let opened = open_source(Box::new(source));
        if failed() {
            assert!(matches!(opened, Err(DemuxError::Io(_))), "open: byte {at}");
            continue;
        }
        let mut reader = opened.expect("a container");
        for (track, end) in tracks.iter().zip(&ends) {
            let before = failed();
            let found = reader.presented_end(track.id);
            if failed() == before {
                assert_eq!(found.expect("an end"), *end, "byte {at}");
                continue;
            }
            assert!(
                matches!(found, Err(DemuxError::Io(_))),
                "byte {at}: {found:?}"
            );
            let again = reader.presented_end(track.id).expect("an end");
            assert_eq!(again, *end, "byte {at}, asked again");
            failures += 1;
        }
    }
    failures
}

fn sound_of(reader: &dyn ContainerReader) -> (u32, u32, Option<String>) {
    let audio = reader.tracks()[0].audio.as_ref().expect("sound");
    let speakers = audio.speakers.map(|speakers| speakers.describe());
    (audio.channels, audio.sample_rate, speakers)
}

const SIDE_SURROUND: &str = "FL+FR+FC+LFE+SL+SR";

#[test]
fn sound_in_an_mp4_is_what_its_packets_say() {
    for (name, expected) in [
        (
            "audio-ac3-5.1-stereo-entry.mp4",
            (6, 48_000, Some(SIDE_SURROUND.to_owned())),
        ),
        (
            "audio-eac3-mono-stereo-entry.mp4",
            (1, 48_000, Some("FC".to_owned())),
        ),
        ("audio-mp3-mono-stereo-entry.mp4", (1, 44_100, None)),
        ("audio-aac-3.0.mp4", (3, 48_000, None)),
    ] {
        let path = crate::mp4::tests::corpus_dir().join(name);
        let reader = open(&path).expect(name);
        assert_eq!(sound_of(reader.as_ref()), expected, "{name}");
    }
}

#[test]
fn the_boxes_name_the_channels_of_dolby_sound_without_a_readable_packet() {
    for (name, expected) in [
        ("audio-ac3-5.1-stereo-entry.mp4", 6),
        ("audio-eac3-mono-stereo-entry.mp4", 1),
        ("audio-mp3-mono-stereo-entry.mp4", 2),
    ] {
        let path = crate::mp4::tests::corpus_dir().join(name);
        let mut bytes = std::fs::read(&path).expect("read");
        let first = {
            let mut reader = open(&path).expect(name);
            let track = reader.tracks()[0].id;
            reader
                .next_packet(track)
                .expect("read")
                .expect("packet")
                .data
        };
        let at = bytes
            .windows(first.len())
            .position(|window| window == first)
            .expect("the packet");
        bytes[at..at + 4].fill(0);
        let reader = open_source(Box::new(Cursor::new(bytes))).expect(name);
        assert_eq!(sound_of(reader.as_ref()).0, expected, "{name}");
    }
}

#[test]
fn sound_in_matroska_without_a_channel_count_is_what_its_packets_say() {
    const CHANNELS: u8 = 0x9f;
    const VOID: u8 = 0xec;
    for (name, channels, expected) in [
        (
            "container-matroska-ac3.mkv",
            6,
            (6, 48_000, Some(SIDE_SURROUND.to_owned())),
        ),
        ("container-matroska-mp3.mkv", 1, (1, 44_100, None)),
    ] {
        let path = crate::mp4::tests::cases_dir().join(name);
        let mut bytes = std::fs::read(path).expect("read");
        let element = [CHANNELS, 0x81, channels];
        let at = bytes
            .windows(element.len())
            .position(|window| window == element)
            .expect("the element");
        bytes[at] = VOID;
        let reader = open_source(Box::new(Cursor::new(bytes))).expect(name);
        assert_eq!(sound_of(reader.as_ref()), expected, "{name}");
    }
}
