use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use alpha2_media::{PcmSampleFormat, Speaker, SpeakerLayout};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::*;
use crate::tests::{CountedReads, check_failed_reads, end_of_packets};
use crate::{AudioCodec, AudioTrack, CodecLayout, PcmFormat, codec_layout};

const AUDIO_EXTENSIONS: [&str; 5] = ["wav", "aac", "flac", "ogg", "mp3"];

const HEADER_ONLY_FACTS: &[(&str, &str)] = &[(
    "audio-he-aac-v2.aac",
    "FFmpeg reports the rate and channels its decoder finds (implicit SBR and PS: 48 kHz stereo); \
     the ADTS reader reports the headers' 24 kHz mono core",
)];

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus")
}

fn expectations() -> serde_json::Map<String, Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases/container-audio-expected.json");
    let text = std::fs::read_to_string(path).expect("expectations");
    let mut json: Value = serde_json::from_str(&text).expect("expectations JSON");
    json["files"].as_object_mut().expect("files").clone()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn codec_name(codec: AudioCodec) -> String {
    match codec {
        AudioCodec::Pcm(format) => {
            let kind = if format.float {
                "f"
            } else if format.signed {
                "s"
            } else {
                "u"
            };
            let order = match (format.bits, format.big_endian) {
                (8, _) => "",
                (_, true) => "be",
                (_, false) => "le",
            };
            format!("pcm_{kind}{}{order}", format.bits)
        }
        AudioCodec::Aac => "aac".into(),
        AudioCodec::Mp3 => "mp3".into(),
        AudioCodec::Opus => "opus".into(),
        AudioCodec::Vorbis => "vorbis".into(),
        AudioCodec::Flac => "flac".into(),
        other => format!("{other:?}"),
    }
}

fn read_all(reader: &mut dyn ContainerReader) -> Vec<Packet> {
    let mut packets = Vec::new();
    while let Some(packet) = reader.next_packet(TRACK).expect("packet") {
        packets.push(packet);
    }
    packets
}

/// A packet as the expectations spell it.
fn row(packet: &Packet) -> Value {
    serde_json::json!([
        packet.pts,
        packet.dts,
        packet.duration,
        packet.keyframe,
        packet.data.len(),
        sha256(&packet.data),
        packet.discard.0,
        packet.discard.1,
    ])
}

fn rows_hash(rows: &[Value]) -> String {
    let mut hash = Sha256::new();
    for row in rows {
        let fields = row.as_array().expect("row");
        let key = u8::from(fields[3].as_bool().expect("keyframe"));
        let line = format!(
            "{} {} {} {key} {} {} {} {}\n",
            fields[0],
            fields[1],
            fields[2],
            fields[4],
            fields[5].as_str().expect("hash"),
            fields[6],
            fields[7],
        );
        hash.update(line.as_bytes());
    }
    hex(&hash.finalize())
}

fn names(layout: &SpeakerLayout) -> Vec<String> {
    layout
        .speakers()
        .iter()
        .map(|speaker| speaker.name().to_owned())
        .collect()
}

fn audio_corpus_files() -> Vec<String> {
    let mut files = std::fs::read_dir(corpus())
        .expect("corpus")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            let extension = name.rsplit_once('.')?.1;
            AUDIO_EXTENSIONS.contains(&extension).then_some(name)
        })
        .collect::<Vec<_>>();
    files.sort();
    files
}

#[test]
fn every_audio_corpus_file_has_expectations() {
    let expected = expectations();
    let files = audio_corpus_files();
    assert!(files.len() >= 20, "{files:?}");
    for name in &files {
        assert!(
            expected.contains_key(name),
            "{name} has no FFmpeg expectations"
        );
    }
}

#[test]
fn audio_files_demux_like_ffmpeg() {
    for (name, want) in expectations() {
        let mut reader =
            crate::open(&corpus().join(&name)).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(reader.tracks().len(), 1, "{name}");
        let track = reader.tracks()[0].clone();
        let audio = track.audio.clone().expect("audio facts");
        let codec = codec_name(audio.codec);
        assert_eq!(codec, want["codec"], "{name}: codec");
        if !HEADER_ONLY_FACTS.iter().any(|(file, _)| *file == name) {
            assert_eq!(
                audio.sample_rate, want["sample_rate"],
                "{name}: sample rate"
            );
            assert_eq!(audio.channels, want["channels"], "{name}: channels");
        }
        assert_eq!(track.timescale, want["timescale"], "{name}: timescale");
        assert_eq!(track.default, want["default"], "{name}: default");
        assert_eq!(
            track.title.as_deref(),
            want["title"].as_str(),
            "{name}: title"
        );
        let language = want["language"]
            .as_str()
            .filter(|language| *language != "und");
        assert_eq!(track.language.as_deref(), language, "{name}: language");
        if !want["bits_per_sample"].is_null() {
            assert_eq!(
                audio.bits_per_sample,
                want["bits_per_sample"]
                    .as_u64()
                    .and_then(|bits| u16::try_from(bits).ok()),
                "{name}: bits"
            );
        }

        let packets = read_all(reader.as_mut());
        let mut rows = packets.iter().map(row).collect::<Vec<_>>();
        if name == "audio-adts-rate-change.aac" {
            // FFmpeg times every ADTS packet at the first frame's rate.
            for (index, row) in rows.iter_mut().enumerate() {
                let time = Value::from(index * 655_360);
                row[0] = time.clone();
                row[1] = time;
                row[2] = Value::from(655_360);
            }
        }
        let spelled = want["packets"].as_array().expect("packets");
        for (index, (ours, theirs)) in rows.iter().zip(spelled).enumerate() {
            assert_eq!(ours, theirs, "{name}: packet {index}");
        }
        assert_eq!(rows.len(), want["packet_count"], "{name}: packet count");
        assert_eq!(
            rows_hash(&rows),
            want["packets_sha256"],
            "{name}: packet stream"
        );

        // FFmpeg estimates the duration of ADTS and of MP3 without a frame count from the bit rate.
        let stated = if codec == "aac" || name == "audio-mp3-mpeg2-id3v1.mp3" {
            None
        } else {
            want["duration"].as_i64()
        };
        assert_eq!(track.duration, stated, "{name}: duration");

        // FFmpeg signals MP3 gapless playback only through the first packet's skip samples.
        let priming = if codec == "mp3" {
            &spelled[0][6]
        } else {
            &want["initial_padding"]
        };
        assert_eq!(audio.priming, *priming, "{name}: priming");

        check_setup(&name, &codec, &audio, &want);
    }
}

/// Checks the codec setup data and speakers against what `FFmpeg` reports. The codec
/// configuration, not the container, declares AAC and MP3 layouts.
fn check_setup(name: &str, codec: &str, audio: &AudioTrack, want: &Value) {
    match codec {
        "vorbis" | "opus" => {
            assert_eq!(
                sha256(&audio.codec_private),
                want["extradata_sha256"],
                "{name}: private"
            );
        }
        "flac" => {
            // FFmpeg keeps STREAMINFO alone; the reader keeps `fLaC` and the metadata blocks.
            assert_eq!(&audio.codec_private[..4], b"fLaC", "{name}");
            assert_eq!(audio.codec_private[4] & 0x7f, 0, "{name}: STREAMINFO first");
            assert_eq!(
                sha256(&audio.codec_private[8..42]),
                want["extradata_sha256"],
                "{name}: private"
            );
        }
        _ => {}
    }

    let layout = want["layout"].as_array().map(|layout| {
        layout
            .iter()
            .map(|speaker| speaker.as_str().expect("speaker").to_owned())
            .collect::<Vec<_>>()
    });
    match (codec, layout) {
        // Decoders of these output FFmpeg's channel order; the container declares their own.
        ("vorbis" | "opus", Some(layout)) => {
            let ours = names(&audio.speakers.expect("speakers"));
            assert_eq!(
                ours.iter().collect::<BTreeSet<_>>(),
                layout.iter().collect(),
                "{name}: speakers"
            );
        }
        ("aac" | "mp3", _) | (_, None) => assert_eq!(audio.speakers, None, "{name}"),
        (_, Some(layout)) => {
            let channels = usize::try_from(audio.channels).expect("channels");
            let ours = audio
                .speakers
                .or_else(|| SpeakerLayout::default_for(channels));
            assert_eq!(names(&ours.expect("layout")), layout, "{name}: speakers");
        }
    }
}

#[test]
fn seeks_land_on_the_latest_packet_at_or_before_the_target() {
    for name in audio_corpus_files() {
        let path = corpus().join(&name);
        let mut reader = crate::open(&path).expect("open");
        let packets = read_all(reader.as_mut());
        let mut targets = vec![packets[0].pts - 1000, i64::MAX / 4];
        let step = (packets.len() / 6).max(1);
        for packet in packets.iter().step_by(step) {
            targets.extend([packet.pts, packet.pts + 1, packet.pts + packet.duration - 1]);
        }
        for target in targets {
            let index = packets
                .iter()
                .rposition(|packet| packet.pts <= target)
                .unwrap_or(0);
            let found = reader.seek(TRACK, target).expect("seek");
            assert_eq!(found, Some(packets[index].pts), "{name}: seek to {target}");
            for expected in &packets[index..packets.len().min(index + 2)] {
                let packet = reader
                    .next_packet(TRACK)
                    .expect("packet")
                    .expect("a packet");
                assert_eq!(
                    &packet, expected,
                    "{name}: packet after seeking to {target}"
                );
            }
        }
        assert!(matches!(
            reader.seek(TrackId(9), 0),
            Err(DemuxError::NoSuchTrack(9))
        ));
        assert!(matches!(
            reader.next_packet(TrackId(9)),
            Err(DemuxError::NoSuchTrack(9))
        ));
    }
}

#[test]
fn truncated_and_damaged_audio_files_fail_cleanly() {
    for name in audio_corpus_files() {
        let data = std::fs::read(corpus().join(&name)).expect("read");
        let mut cuts = (1..12)
            .map(|part| data.len() * part / 12)
            .collect::<Vec<_>>();
        cuts.extend([4, 12, 44, 100]);
        for cut in cuts {
            let mut damaged = data[..cut.min(data.len())].to_vec();
            exercise(damaged.clone());
            if damaged.len() > 64 {
                let middle = damaged.len() / 2;
                damaged[middle..middle + 16].fill(0xff);
                exercise(damaged);
            }
        }
    }
}

/// Reads and seeks through `data` without caring whether it parses.
fn exercise(data: Vec<u8>) {
    let Ok(mut reader) = open_bytes(data) else {
        return;
    };
    for _ in 0..10_000 {
        match reader.next_packet(TRACK) {
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
    let _ = reader.seek(TRACK, 1_000);
    let _ = reader.next_packet(TRACK);
}

#[test]
fn adts_streams_carry_raw_frames_and_an_audio_specific_config() {
    let mut reader = crate::open(&corpus().join("audio-adts.aac")).expect("open");
    let audio = reader.tracks()[0].audio.clone().expect("audio");
    // AAC LC, 48 kHz (index 3), mono.
    assert_eq!(&audio.codec_private[..], [0x11, 0x88]);
    let packet = reader
        .next_packet(TRACK)
        .expect("packet")
        .expect("a packet");
    assert_ne!(&packet.data[..2], [0xff, 0xf1]);
}

#[test]
fn adts_after_an_id3v2_tag_is_read_as_adts() {
    let mut data = b"ID3\x04\x00\x00\x00\x00\x00\x05hello".to_vec();
    data.extend(std::fs::read(corpus().join("audio-adts.aac")).expect("read"));
    let mut reader = open_bytes(data).expect("open");
    assert_eq!(
        reader.tracks()[0].audio.as_ref().expect("audio").codec,
        AudioCodec::Aac
    );
    assert_eq!(read_all(reader.as_mut()).len(), 20);
}

#[test]
fn mp3_streams_skip_junk_before_the_first_frame() {
    let original = std::fs::read(corpus().join("audio-mp3-mpeg2-id3v1.mp3")).expect("read");
    let mut data = b"ID3\x03\x00\x00\x00\x00\x00\x00".to_vec();
    data.extend([0x00, 0x12, 0x34, 0xff, 0x00]);
    data.extend(&original);
    let mut reader = open_bytes(data).expect("open");
    let packets = read_all(reader.as_mut());
    let mut plain = open_bytes(original).expect("open");
    let expected = read_all(plain.as_mut());
    assert_eq!(packets, expected);
}

fn end_ticks(data: Vec<u8>) -> Option<i64> {
    let mut reader = open_bytes(data).expect("open");
    let end = reader.presented_end(TRACK).expect("end")?;
    Some(rescale(
        end,
        120_000,
        i64::from(reader.tracks()[0].timescale),
    ))
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(corpus().join(name)).expect(name)
}

#[test]
fn a_raw_aac_file_is_as_long_as_its_frames() {
    let expected = rescale(23 * 1024, 120_000, 44_100) + 25 * 1024 * 120_000 / 48_000;
    let found = end_ticks(read("audio-adts-rate-change.aac")).expect("end");
    assert_eq!((found, expected), (128_087, 128_087));
    assert_eq!(end_ticks(read("audio-adts.aac")), Some(51_200));
}

#[test]
fn opening_a_raw_aac_file_reads_its_first_frames() {
    let data = read("audio-adts.aac").repeat(1_000);
    let (source, read) = CountedReads::of(data);
    let reader = crate::open_source(Box::new(source)).expect("open");
    assert_eq!(reader.tracks()[0].duration, None);
    let read = read.load(Ordering::Relaxed);
    assert!(read < 1 << 20, "{read} bytes read");
}

/// Frames of silence: MPEG-1 Layer III, 44.1 kHz stereo, at the bit rates of `indices`.
fn mp3_frames(indices: impl IntoIterator<Item = u8>) -> Vec<u8> {
    let mut data = Vec::new();
    for index in indices {
        let header = [0xff, 0xfb, index << 4, 0x44];
        let size = mpeg::frame_size(u32::from_be_bytes(header)).expect("header");
        let at = data.len();
        data.extend(header);
        data.resize(at + size, 0);
    }
    data
}

#[test]
fn an_mp3_without_a_frame_count_is_counted() {
    let data = mp3_frames((0..200).map(|frame| if frame < 20 { 1 } else { 14 }));
    assert_eq!(
        open_bytes(data.clone()).expect("open").tracks()[0].duration,
        None
    );
    assert_eq!(end_ticks(data), Some(rescale(200 * 1152, 120_000, 44_100)));
}

#[test]
fn an_mp3_whose_frame_count_disagrees_is_counted() {
    let once = read("audio-mp3-lame.mp3");
    assert_eq!(end_ticks(once.clone()), Some(63_007));
    let stated = open_bytes(once.clone()).expect("open").tracks()[0].duration;
    assert!(stated.is_some());
    let twice = [once.clone(), once.clone()].concat();
    let doubled = open_bytes(twice.clone()).expect("open").tracks()[0].duration;
    assert_eq!(doubled, None);
    assert_eq!(end_ticks(twice), Some(rescale(43 * 1152, 120_000, 44_100)));
    let half = once[..once.len() / 2].to_vec();
    assert!(end_ticks(half).expect("end") < 40_000);
}

#[test]
fn tags_after_the_audio_do_not_count_against_the_frame_count() {
    let mut data = read("audio-mp3-lame.mp3");
    let mut ape = b"APETAGEX".to_vec();
    ape.extend(2000_u32.to_le_bytes());
    ape.extend(32_u32.to_le_bytes());
    ape.extend(1_u32.to_le_bytes());
    ape.extend((1_u32 << 31).to_le_bytes());
    ape.extend([0; 8]);
    data.extend(&ape);
    data.extend(&ape);
    data.extend(b"TAG");
    data.resize(data.len() + 125, 0);
    assert!(
        open_bytes(data).expect("open").tracks()[0]
            .duration
            .is_some()
    );
}

fn seconds(ticks: i64, timescale: u32) -> f64 {
    f64::from(i32::try_from(ticks).expect("ticks")) / f64::from(timescale)
}

fn end_from_edges(data: &[u8]) -> (Option<f64>, Option<f64>) {
    let from = id3v2_len(data).map_or(0, |len| usize::try_from(len).expect("tag"));
    let edges = mpeg::Mp3Edges {
        head: &data[from..data.len().min(from + mpeg::MP3_HEAD_BYTES)],
        tail: &data[data.len() - mpeg::MP3_TAIL_BYTES..],
        byte_length: (data.len() - from) as u64,
    };
    let mut reader = open_bytes(data.to_vec()).expect("open");
    let timescale = reader.tracks()[0].timescale;
    let last = read_all(reader.as_mut()).pop().expect("a packet");
    let last_frame = (
        seconds(last.pts, timescale),
        seconds(last.pts + last.duration, timescale),
    );
    (
        edges.presented_end(None),
        edges.presented_end(Some(last_frame)),
    )
}

#[test]
fn the_edges_of_an_mp3_say_where_the_whole_file_ends() {
    let ticks = |end: Option<f64>| end.map(|end| (end * 120_000.0).round());
    let tagged = read("audio-mp3-lame.mp3");
    let (counted, walked) = end_from_edges(&tagged);
    assert_eq!((ticks(counted), counted), (Some(63_007.0), walked));

    let mut appended = tagged;
    let junk = appended.len() / 4;
    appended.resize(appended.len() + junk, 0);
    let (counted, walked) = end_from_edges(&appended);
    assert_eq!(counted, None);
    let whole = end_ticks(appended).expect("end");
    assert_eq!(
        ticks(walked),
        Some(f64::from(i32::try_from(whole).expect("ticks")))
    );

    let (counted, walked) = end_from_edges(&mp3_frames([9; 600]));
    assert_eq!(counted, None);
    assert_eq!(
        ticks(walked),
        Some((600.0 * 1152.0 * 120_000.0 / 44_100.0_f64).round())
    );
}

/// A WAVE file with an extensible `fmt ` chunk, a padded odd chunk and `data`.
fn wave(bits: u16, valid: u16, mask: u32, channels: u16, data: &[u8]) -> Vec<u8> {
    let align = channels * bits / 8;
    let mut fmt = Vec::new();
    fmt.extend(0xfffe_u16.to_le_bytes());
    fmt.extend(channels.to_le_bytes());
    fmt.extend(48_000_u32.to_le_bytes());
    fmt.extend((48_000 * u32::from(align)).to_le_bytes());
    fmt.extend(align.to_le_bytes());
    fmt.extend(bits.to_le_bytes());
    fmt.extend(22_u16.to_le_bytes());
    fmt.extend(valid.to_le_bytes());
    fmt.extend(mask.to_le_bytes());
    fmt.extend(1_u32.to_le_bytes());
    fmt.extend([
        0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
    ]);
    let mut body = b"WAVE".to_vec();
    for (tag, chunk) in [
        (b"fmt ", fmt),
        (b"junk", vec![1, 2, 3]),
        (b"data", data.to_vec()),
    ] {
        body.extend(tag);
        body.extend(u32::try_from(chunk.len()).expect("size").to_le_bytes());
        body.extend(&chunk);
        if chunk.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut file = b"RIFF".to_vec();
    file.extend(u32::try_from(body.len()).expect("size").to_le_bytes());
    file.extend(body);
    file
}

/// `riff` as an RF64 or BW64 file whose `data` size is in `ds64`, with `behind` after its chunks.
fn long_wave(tag: [u8; 4], riff: &[u8], data: u64, behind: &[u8]) -> Vec<u8> {
    let mut file = tag.to_vec();
    file.extend(u32::MAX.to_le_bytes());
    file.extend(b"WAVEds64");
    file.extend(40_u32.to_le_bytes());
    file.extend((riff.len() as u64 + 48).to_le_bytes());
    file.extend(data.to_le_bytes());
    file.extend(0_u64.to_le_bytes());
    file.extend(1_u32.to_le_bytes());
    file.extend(b"junk");
    file.extend(3_u64.to_le_bytes());
    let mut chunks = riff[12..].to_vec();
    for tag in [b"junk", b"data"] {
        let at = chunks
            .windows(4)
            .position(|window| window == tag)
            .expect("a chunk");
        chunks[at + 4..at + 8].fill(0xff);
    }
    file.extend(chunks);
    file.extend(behind);
    file
}

#[test]
fn a_wave_file_with_64_bit_sizes_reads_as_the_plain_one() {
    let samples = (0..=255_u8).cycle().take(4 * 48_000).collect::<Vec<_>>();
    let plain = wave(16, 16, 3, 2, &samples);
    let mut reader = open_bytes(plain.clone()).expect("open");
    let (track, packets) = (reader.tracks()[0].clone(), read_all(reader.as_mut()));
    let list = b"LIST\x04\0\0\0INFO";
    for (tag, behind) in [(*b"RF64", &[][..]), (*b"RF64", list), (*b"BW64", list)] {
        let long = long_wave(tag, &plain, samples.len() as u64, behind);
        let mut reader = open_bytes(long).expect("open");
        assert_eq!(reader.tracks(), std::slice::from_ref(&track));
        assert_eq!(read_all(reader.as_mut()), packets);
    }
    let long = long_wave(*b"RF64", &plain, u64::MAX, &[]);
    let mut reader = open_bytes(long).expect("open");
    assert_eq!(read_all(reader.as_mut()), packets);
}

#[test]
fn a_riff_file_of_unknown_size_reads_to_its_end() {
    let samples = vec![7; 4 * 1_000];
    for size in [0, u32::MAX] {
        let mut file = wave(16, 16, 3, 2, &samples);
        let at = file.len() - samples.len() - 4;
        file[at..at + 4].copy_from_slice(&size.to_le_bytes());
        let mut reader = open_bytes(file).expect("open");
        let read = read_all(reader.as_mut());
        assert_eq!(
            read.iter().map(|packet| packet.data.len()).sum::<usize>(),
            samples.len()
        );
    }
}

#[test]
fn a_long_file_ends_where_its_last_packet_does_without_being_read() {
    let mut data = wave(16, 16, 3, 2, &vec![0; 32 << 20]);
    let frames = (32 << 20) / 4;
    let (source, read) = CountedReads::of(data.clone());
    let mut reader = crate::open_source(Box::new(source)).expect("open");
    assert_eq!(reader.presented_end(TRACK).expect("end"), Some(frames));
    let read = read.load(Ordering::Relaxed);
    assert!(read < 2 << 20, "{read} bytes read");
    data.truncate(data.len() - 4 * 1_000);
    let mut cut = open_bytes(data).expect("open");
    assert_eq!(cut.presented_end(TRACK).expect("end"), Some(frames - 1_000));
}

#[test]
fn the_end_of_a_cut_file_is_the_end_of_the_packets_it_still_has() {
    for name in audio_corpus_files() {
        let whole = std::fs::read(corpus().join(&name)).expect("read");
        for part in 2..8 {
            let data = whole[..whole.len() * part / 8].to_vec();
            let (Ok(mut walked), Ok(mut reader)) = (open_bytes(data.clone()), open_bytes(data))
            else {
                continue;
            };
            let track = reader.tracks()[0].clone();
            assert_eq!(
                reader.presented_end(TRACK).expect(&name),
                end_of_packets(&name, walked.as_mut(), &track),
                "{name} cut to {part}/8"
            );
        }
    }
}

#[test]
fn wave_extensible_formats_declare_their_samples_and_speakers() {
    let data = (0..=255_u8).cycle().take(6 * 1000).collect::<Vec<_>>();
    let mut reader = open_bytes(wave(24, 20, 0x60f, 2, &data)).expect("open");
    let audio = reader.tracks()[0].audio.clone().expect("audio");
    assert_eq!(
        audio.codec,
        AudioCodec::Pcm(PcmFormat {
            bits: 24,
            float: false,
            big_endian: false,
            signed: true,
        })
    );
    // A mask naming more speakers than channels is ignored.
    assert_eq!(audio.speakers, None);
    assert_eq!(reader.tracks()[0].duration, Some(1000));
    let packets = read_all(reader.as_mut());
    assert_eq!(
        packets
            .iter()
            .map(|packet| packet.data.len())
            .sum::<usize>(),
        data.len()
    );

    let reader = open_bytes(wave(32, 0, 0x3, 2, &data[..8 * 10])).expect("open");
    let audio = reader.tracks()[0].audio.clone().expect("audio");
    assert_eq!(
        audio.speakers.map(|layout| names(&layout)),
        Some(vec!["FL".to_owned(), "FR".to_owned()])
    );

    assert!(matches!(
        open_bytes(wave(12, 0, 0x4, 1, &data[..30])),
        Err(DemuxError::Unsupported(_))
    ));
}

#[test]
fn a_wave_data_chunk_longer_than_the_file_reads_to_its_end() {
    let mut file = wave(16, 0, 0x4, 1, &[1, 2, 3, 4, 5, 6]);
    let size_at = file.len() - 6 - 4;
    file[size_at..size_at + 4].copy_from_slice(&1000_u32.to_le_bytes());
    let mut reader = open_bytes(file).expect("open");
    let packets = read_all(reader.as_mut());
    assert_eq!(packets.len(), 1);
    assert_eq!(&packets[0].data[..], [1, 2, 3, 4, 5, 6]);
    assert_eq!(packets[0].duration, 3);
}

#[test]
fn ogg_pages_with_a_bad_crc_are_skipped() {
    let mut data = std::fs::read(corpus().join("audio-opus-pages.ogg")).expect("read");
    let mut good = open_bytes(data.clone()).expect("open");
    let all = read_all(good.as_mut());
    // Damage the body of the fourth page (the second audio page).
    let fourth = data
        .windows(4)
        .enumerate()
        .filter(|(_, bytes)| *bytes == b"OggS")
        .nth(3)
        .expect("page")
        .0;
    data[fourth + 40] ^= 0x55;
    let mut reader = open_bytes(data).expect("open");
    let packets = read_all(reader.as_mut());
    assert_eq!(packets.len(), all.len() - 3);
    assert_eq!(packets.last(), all.last());
}

#[test]
fn speaker_helpers_follow_the_wave_mask_and_vorbis_order() {
    let layout = speakers_from_mask(0x2_d60f, 10).expect("5.1.4");
    assert_eq!(layout.speakers()[6], Speaker::TopFrontLeft);
    assert_eq!(speakers_from_mask(0x7, 2), None);
    let six = vorbis_order(6).expect("5.1");
    assert_eq!(names(&six), ["FL", "FC", "FR", "BL", "BR", "LFE"]);
    assert_eq!(vorbis_order(9), None);
}

#[test]
fn rescaling_rounds_like_ffmpeg() {
    assert_eq!(rescale(3, 1, 2), 2);
    assert_eq!(rescale(-3, 1, 2), -2);
    assert_eq!(rescale_down(-3, 1, 2), -2);
    assert_eq!(rescale_down(5, 1, 2), 2);
}

#[test]
fn flac_frame_numbers_of_three_utf8_bytes_decode() {
    // 4096-sample mono 16-bit frame at 44.1 kHz, frame 2650 (0xa5a), then a constant subframe.
    let mut header = vec![0xff, 0xf8, 0xc9, 0x08, 0xe0, 0xa9, 0x9a];
    header.push(crc::crc8(&header));
    header.push(0x00);
    let decoded = flac::frame_header(&header).expect("a valid header");
    assert_eq!(decoded.number, 2650);
    assert_eq!(decoded.blocksize, 4096);
    assert_eq!(decoded.sample_rate, 44_100);
    header[7] ^= 1;
    assert!(flac::frame_header(&header).is_none());
}

/// The start and length of each Ogg page of `data`.
fn ogg_pages(data: &[u8]) -> Vec<(usize, usize)> {
    let mut pages = Vec::new();
    let mut at = 0;
    while data.get(at..at + 4) == Some(b"OggS") {
        let count = usize::from(data[at + 26]);
        let body = data[at + 27..at + 27 + count]
            .iter()
            .map(|size| usize::from(*size))
            .sum::<usize>();
        pages.push((at, 27 + count + body));
        at += 27 + count + body;
    }
    pages
}

/// Sets the granule position of `page` and redoes its CRC.
fn set_granule(data: &mut [u8], page: (usize, usize), granule: i64) {
    let (at, len) = page;
    data[at + 6..at + 14].copy_from_slice(&granule.to_le_bytes());
    data[at + 22..at + 26].fill(0);
    let crc = crc::crc32(0, &data[at..at + len]);
    data[at + 22..at + 26].copy_from_slice(&crc.to_le_bytes());
}

#[test]
fn ogg_granule_positions_at_the_ends_of_the_range_read_and_seek() {
    let vorbis = std::fs::read(corpus().join("audio-vorbis-5.1-pages.ogg")).expect("read");
    let pages = ogg_pages(&vorbis);
    let last = pages.len() - 1;
    let edits: [&[(usize, i64)]; 4] = [
        &[(2, i64::MAX)],
        &[(last, i64::MIN)],
        &[(last - 1, -5), (last, i64::MAX)],
        &[(2, 1_000_000), (last, i64::MIN)],
    ];
    for edit in edits {
        let mut data = vorbis.clone();
        for &(page, granule) in edit {
            set_granule(&mut data, pages[page], granule);
        }
        let mut reader = open_bytes(data).expect("open");
        assert_ne!(read_all(reader.as_mut()), []);
        reader.seek(TRACK, 48_000).expect("seek");
    }
    let mut opus = std::fs::read(corpus().join("audio-opus-pages.ogg")).expect("read");
    let pages = ogg_pages(&opus);
    for page in &pages[3..pages.len() - 1] {
        set_granule(&mut opus, *page, i64::MIN);
    }
    let mut reader = open_bytes(opus).expect("open");
    let _ = reader.seek(TRACK, 48_000);
}

#[test]
fn hostile_audio_inputs_read_and_seek_without_a_panic() {
    for (name, input) in crate::mp4::tests::hostile_inputs("container_audio") {
        // A selector byte (0: the file as it is), the seek target, then the file.
        assert_eq!(input[0], 0, "{name}");
        let target = i64::from_le_bytes(input[1..9].try_into().expect("8 bytes"));
        let Ok(mut reader) = open_bytes(input[9..].to_vec()) else {
            continue;
        };
        exercise_to(reader.as_mut(), target);
    }
}

fn exercise_to(reader: &mut dyn ContainerReader, target: i64) {
    while let Ok(Some(_)) = reader.next_packet(TRACK) {}
    if reader.seek(TRACK, target).is_ok() {
        let _ = reader.next_packet(TRACK);
    }
}

#[test]
fn the_read_window_returns_to_its_size_after_a_large_read() {
    let large = 16 << 20;
    let mut input =
        Input::new(Box::new(std::io::Cursor::new(vec![0_u8; 2 * large]))).expect("input");
    assert_eq!(input.peek(0, large).expect("read").len(), large);
    assert!(input.window.capacity() >= large);
    input.peek(3 << 23, 16).expect("read");
    assert!(
        input.window.capacity() <= WINDOW,
        "{}",
        input.window.capacity()
    );
}

fn pcm_track(pcm: PcmFormat, speakers: SpeakerLayout) -> TrackInfo {
    TrackInfo {
        id: TrackId(0),
        kind: TrackKind::Audio,
        timescale: 48_000,
        duration: None,
        language: None,
        title: None,
        default: true,
        enabled: true,
        video: None,
        audio: Some(AudioTrack {
            codec: AudioCodec::Pcm(pcm),
            codec_private: Bytes::new(),
            sample_rate: 48_000,
            channels: u32::try_from(speakers.channels()).expect("channels"),
            speakers: Some(speakers),
            bits_per_sample: Some(pcm.bits),
            priming: 0,
            seek_preroll: None,
        }),
    }
}

fn written_wav(name: &str, track: &TrackInfo, chunks: &[Vec<u8>]) -> PathBuf {
    let path = std::env::temp_dir().join(format!("alpha2-{name}-{}.wav", std::process::id()));
    let mut writer: Box<dyn crate::ContainerWriter> = Box::new(crate::WavWriter::create(
        std::fs::File::create(&path).expect("file"),
    ));
    let id = writer.add_track(track).expect("track");
    let block_align = usize::try_from(track.audio.as_ref().expect("audio").channels)
        .expect("channels")
        * usize::from(
            track
                .audio
                .as_ref()
                .expect("audio")
                .bits_per_sample
                .expect("bits")
                / 8,
        );
    let mut pts = 0;
    for chunk in chunks {
        let frames = i64::try_from(chunk.len() / block_align).expect("frames");
        writer
            .write(Packet {
                track: id,
                pts,
                dts: pts,
                duration: frames,
                keyframe: true,
                data: Bytes::copy_from_slice(chunk),
                discard: (0, 0),
                hidden: false,
                description: 0,
            })
            .expect("packet");
        pts += frames;
    }
    writer.finish().expect("finish");
    path
}

#[test]
fn a_wav_written_reads_back_sample_for_sample() {
    use Speaker::{FrontCenter, FrontLeft, FrontRight, LowFrequency};
    let integer = |bits| PcmFormat {
        bits,
        float: false,
        big_endian: false,
        signed: true,
    };
    let float = PcmFormat {
        bits: 32,
        float: true,
        big_endian: false,
        signed: true,
    };
    let odd = SpeakerLayout::new(&[FrontLeft, FrontRight, LowFrequency]).expect("layout");
    let surround = SpeakerLayout::default_for(6).expect("5.1");
    for (name, pcm, speakers) in [
        ("s16-stereo", integer(16), SpeakerLayout::STEREO),
        ("s24-surround", integer(24), surround),
        (
            "f32-mono",
            float,
            SpeakerLayout::new(&[FrontCenter]).expect("mono"),
        ),
        ("f32-masked", float, odd),
    ] {
        let block_align = speakers.channels() * usize::from(pcm.bits / 8);
        let chunks = [1, 1024, 7, 333]
            .iter()
            .scan(0_u8, |seed, frames| {
                let chunk = (0..frames * block_align)
                    .map(|_| {
                        *seed = seed.wrapping_mul(31).wrapping_add(17);
                        *seed
                    })
                    .collect::<Vec<_>>();
                Some(chunk)
            })
            .collect::<Vec<_>>();
        let path = written_wav(name, &pcm_track(pcm, speakers), &chunks);
        let mut reader = crate::open(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
        let audio = reader.tracks()[0].audio.clone().expect("audio");
        assert_eq!(audio.codec, AudioCodec::Pcm(pcm), "{name}");
        assert_eq!(audio.sample_rate, 48_000, "{name}");
        assert_eq!(
            audio
                .speakers
                .or_else(|| SpeakerLayout::default_for(speakers.channels())),
            Some(speakers),
            "{name}"
        );
        let read = read_all(reader.as_mut())
            .iter()
            .flat_map(|packet| packet.data.to_vec())
            .collect::<Vec<_>>();
        assert_eq!(read, chunks.concat(), "{name}");
        std::fs::remove_file(path).expect("cleanup");
    }
}

#[test]
fn derived_sound_with_speakers_a_mask_cannot_say_names_no_positions() {
    let twice = SpeakerLayout::new(&[Speaker::FrontRight, Speaker::FrontRight, Speaker::FrontLeft])
        .expect("layout");
    assert!(crate::wave_channel_layout(&twice).is_err());
    assert_eq!(crate::derived_wave_layout(&twice), (0, vec![0, 1, 2]));
    let swapped = SpeakerLayout::new(&[Speaker::FrontRight, Speaker::FrontLeft]).expect("layout");
    assert_eq!(
        crate::derived_wave_layout(&swapped),
        crate::wave_channel_layout(&swapped).expect("a mask")
    );
    assert_eq!(
        crate::derived_wave_layout(&SpeakerLayout::STEREO),
        (3, vec![0, 1])
    );
}

#[test]
fn a_wav_writer_refuses_what_a_wave_file_cannot_hold() {
    use crate::ContainerWriter;

    let pcm = PcmFormat {
        bits: 16,
        float: false,
        big_endian: false,
        signed: true,
    };
    let mut writer = crate::WavWriter::new(std::io::Cursor::new(Vec::new()));
    let mut aac = pcm_track(pcm, SpeakerLayout::STEREO);
    aac.audio.as_mut().expect("audio").codec = AudioCodec::Aac;
    assert!(matches!(
        writer.add_track(&aac),
        Err(crate::MuxError::Unsupported(_))
    ));
    let big_endian = PcmFormat {
        big_endian: true,
        ..pcm
    };
    assert!(
        writer
            .add_track(&pcm_track(big_endian, SpeakerLayout::STEREO))
            .is_err()
    );
    let unnamed = SpeakerLayout::new(&[Speaker::Unnamed, Speaker::Unnamed]).expect("layout");
    assert!(writer.add_track(&pcm_track(pcm, unnamed)).is_err());
    let id = writer
        .add_track(&pcm_track(pcm, SpeakerLayout::STEREO))
        .expect("stereo");
    assert!(
        writer
            .add_track(&pcm_track(pcm, SpeakerLayout::STEREO))
            .is_err()
    );
    let packet = |pts, bytes: usize| Packet {
        track: id,
        pts,
        dts: pts,
        duration: 1,
        keyframe: true,
        data: Bytes::from(vec![0; bytes]),
        discard: (0, 0),
        hidden: false,
        description: 0,
    };
    assert!(writer.write(packet(0, 3)).is_err(), "part of a frame");
    assert!(writer.write(packet(5, 4)).is_err(), "a gap");
    writer.write(packet(0, 4)).expect("a frame");
    assert!(writer.write(packet(0, 4)).is_err(), "a repeat");
}

#[test]
fn a_six_channel_flac_without_a_mask_names_the_speakers_its_codec_layout_names() {
    let mut info = vec![0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0];
    let packed = (48_000_u64 << 44) | (5 << 41) | (15 << 36);
    info.extend(packed.to_be_bytes());
    info.extend([0; 16]);
    let mut file = b"fLaC".to_vec();
    file.extend([0x80, 0, 0, 34]);
    file.extend(&info);
    let reader = open_bytes(file).expect("open");
    let audio = reader.tracks()[0].audio.clone().expect("audio");
    let declared = audio.speakers.map(|layout| names(&layout));
    let codec = match codec_layout(Some("flac"), None, 6, None) {
        CodecLayout::Declared(speakers) => Some(
            speakers
                .iter()
                .map(|speaker| speaker.name().to_owned())
                .collect::<Vec<_>>(),
        ),
        _ => None,
    };
    assert_eq!(declared, codec);
}

fn unmasked_flac_speakers(channels: u64) -> Option<Vec<String>> {
    let mut info = vec![0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0];
    let packed = (48_000_u64 << 44) | ((channels - 1) << 41) | (15 << 36);
    info.extend(packed.to_be_bytes());
    info.extend([0; 16]);
    let mut file = b"fLaC".to_vec();
    file.extend([0x80, 0, 0, 34]);
    file.extend(&info);
    let reader = open_bytes(file).expect("open");
    let audio = reader.tracks()[0].audio.clone().expect("audio");
    audio.speakers.map(|layout| names(&layout))
}

#[test]
fn five_channel_flac_names_side_speakers_and_four_channel_flac_back_speakers() {
    assert_eq!(
        [5, 4].map(unmasked_flac_speakers),
        [
            Some(["FL", "FR", "FC", "SL", "SR"].map(String::from).to_vec()),
            Some(["FL", "FR", "BL", "BR"].map(String::from).to_vec()),
        ]
    );
}

fn flac_with_one_seek_point(sample: u64, offset: u64) -> Vec<u8> {
    let data = std::fs::read(corpus().join("audio-flac-4.0.flac")).expect("read");
    let padding = 4 + 4 + 34 + 4 + 57;
    assert_eq!(&data[padding..padding + 4], &[0x81, 0x00, 0x20, 0x00]);
    let mut file = data[..padding].to_vec();
    file.extend([0x03, 0x00, 0x00, 18]);
    file.extend(sample.to_be_bytes());
    file.extend(offset.to_be_bytes());
    file.extend(4608_u16.to_be_bytes());
    let rest = 8192_u32 - 18 - 4;
    file.push(0x81);
    file.extend(&rest.to_be_bytes()[1..]);
    file.extend(vec![0; usize::try_from(rest).expect("small")]);
    file.extend(&data[padding + 4 + 8192..]);
    assert_eq!(file.len(), data.len());
    file
}

#[test]
fn a_seek_point_with_a_wrong_offset_still_lands_on_its_frame() {
    let first = 8299_u64;
    let length = std::fs::metadata(corpus().join("audio-flac-4.0.flac"))
        .expect("metadata")
        .len();
    let real = 54_039 - first;
    let landing = |offset| {
        let mut reader = open_bytes(flac_with_one_seek_point(9216, offset)).expect("open");
        let found = reader.seek(TRACK, 9216).expect("seek");
        let packet = reader.next_packet(TRACK).expect("packet");
        (
            found,
            packet.map(|packet| (packet.pts, packet.duration, packet.data.len())),
        )
    };
    assert_eq!(landing(real), (Some(9216), Some((9216, 4608, 20_927))));
    for offset in [length - first, real + 7] {
        assert_eq!(landing(offset), landing(real), "seek point offset {offset}");
    }
}

#[test]
fn a_wave_with_fewer_valid_bits_than_its_container_declares_the_samples_it_holds() {
    for (bits, valid) in [(32, 24), (32, 16), (16, 8)] {
        let data = vec![0; usize::from(bits) / 8 * 2 * 1000];
        let mut reader = open_bytes(wave(bits, valid, 0x3, 2, &data)).expect("open");
        let declared = reader.tracks()[0].duration;
        let delivered = read_all(reader.as_mut())
            .iter()
            .map(|packet| packet.duration)
            .sum::<i64>();
        assert_eq!(
            (declared, delivered),
            (Some(1000), 1000),
            "{valid} bits in {bits}"
        );
    }
}

#[test]
fn a_failed_read_of_a_sound_file_is_an_error_of_its_end() {
    for (data, every_frame) in [
        (read("audio-adts.aac").repeat(400), true),
        (read("audio-mp3-mpeg2-id3v1.mp3").repeat(600), true),
        (wave(16, 16, 3, 2, &vec![0; 2 << 20]), false),
    ] {
        let failures = check_failed_reads(&data);
        assert!(failures > if every_frame { 8 } else { 0 }, "{failures}");
    }
}

#[test]
fn a_failed_read_leaves_no_bytes_to_read_again() {
    let data = (0..1_u32 << 18)
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let far = data.len() - 8;
    let (source, _) = alpha2_test_support::FailsOnce::at(far as u64, data.clone());
    let mut input = Input::new(Box::new(source)).expect("input");
    assert_eq!(input.peek(0, 8).expect("bytes"), &data[..8]);
    assert!(input.peek(far as u64, 8).is_err());
    assert_eq!(input.peek(0, 8).expect("bytes"), &data[..8]);
    assert_eq!(input.peek(far as u64, 8).expect("bytes"), &data[far..]);
}

fn wav_headers() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases/wav-headers.json");
    serde_json::from_slice(&std::fs::read(path).expect("cases")).expect("json")
}

#[test]
fn the_default_layout_of_every_channel_count_has_its_mask() {
    let file = wav_headers();
    let masks = file["defaultChannelMasks"].as_object().expect("masks");
    assert_eq!(masks.len(), alpha2_media::MAX_AUDIO_CHANNELS);
    for (channels, mask) in masks {
        let channels = channels.parse().expect("a count");
        let speakers = SpeakerLayout::default_for(channels).expect("layout");
        let (written, order) = crate::wave_channel_layout(&speakers).expect("a default layout");
        assert_eq!(
            u64::from(written),
            mask.as_u64().expect("mask"),
            "{channels}"
        );
        assert!(order.into_iter().eq(0..channels), "{channels}");
    }
}

fn wav_cases() -> Vec<(crate::WavShape, u64, Vec<u8>, u32)> {
    let file = wav_headers();
    let number = |case: &Value, key: &str| {
        u32::try_from(case[key].as_u64().expect("a number")).expect("32 bits")
    };
    file["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .map(|case| {
            let header = case["header"].as_str().expect("hex");
            let shape = crate::WavShape {
                sample_rate: number(case, "sampleRate"),
                channels: u16::try_from(number(case, "channels")).expect("16 bits"),
                samples: match case["codec"].as_str().expect("codec") {
                    "pcm-s16" => PcmSampleFormat::S16,
                    "pcm-s24" => PcmSampleFormat::S24,
                    "pcm-f32" => PcmSampleFormat::F32,
                    other => panic!("{other}"),
                },
                channel_mask: number(case, "channelMask"),
            };
            let header = (0..header.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&header[at..at + 2], 16).expect("hex"))
                .collect();
            (
                shape,
                u64::from(number(case, "frames")),
                header,
                number(case, "padBytes"),
            )
        })
        .collect()
}

#[test]
fn a_wav_header_is_the_one_every_writer_shares() {
    for (shape, frames, header, pad) in wav_cases() {
        let data_bytes = shape.data_bytes(frames).expect("short");
        assert_eq!(shape.header(data_bytes), header, "{shape:?}");
        assert_eq!(shape.header_bytes() as usize, header.len(), "{shape:?}");
        assert_eq!(crate::WavShape::pad_bytes(data_bytes), pad, "{shape:?}");
    }
}

#[test]
fn a_wav_written_in_packets_has_the_shared_header_and_its_pad_byte() {
    for (shape, frames, header, pad) in wav_cases() {
        let speakers = SpeakerLayout::default_for(usize::from(shape.channels)).expect("layout");
        if crate::derived_wave_layout(&speakers).0 != shape.channel_mask {
            continue;
        }
        let pcm = PcmFormat {
            bits: shape.samples.bits(),
            float: shape.samples == PcmSampleFormat::F32,
            big_endian: false,
            signed: true,
        };
        let mut track = pcm_track(pcm, speakers);
        track.audio.as_mut().expect("audio").sample_rate = shape.sample_rate;
        let samples = vec![0x11; shape.data_bytes(frames).expect("short") as usize];
        let path = written_wav("shared-header", &track, std::slice::from_ref(&samples));
        let bytes = std::fs::read(&path).expect("wav");
        std::fs::remove_file(path).expect("cleanup");
        let expected = [header, samples, vec![0; pad as usize]].concat();
        assert_eq!(bytes, expected, "{shape:?}");
    }
}

#[test]
fn a_wav_holds_every_frame_its_riff_size_can_count() {
    use PcmSampleFormat::{F32, S16, S24};
    let shape = |channels, samples, channel_mask| crate::WavShape {
        sample_rate: 48_000,
        channels,
        samples,
        channel_mask,
    };
    for (shape, overhead) in [
        (shape(2, F32, 3), 72),
        (shape(2, S16, 3), 36),
        (shape(1, S24, 4), 60),
        (shape(6, F32, 0x3f), 72),
        (shape(6, S16, 0x3f), 60),
    ] {
        let frame = u64::from(shape.channels) * u64::from(shape.samples.bits() / 8);
        let most = (u64::from(u32::MAX) - 1 - overhead) / frame;
        assert_eq!(
            shape.data_bytes(most).map(u64::from),
            Ok(most * frame),
            "{shape:?}"
        );
        assert!(shape.data_bytes(most + 1).is_err(), "{shape:?}");
        assert!(shape.data_bytes(u64::MAX).is_err(), "{shape:?}");
    }
    let refused = shape(2, F32, 3)
        .data_bytes(4 * 3_600 * 48_000)
        .expect_err("four hours");
    assert_eq!(
        refused.to_string(),
        "4.00 hours of sound in 2 channels are more than the 4 GiB a WAV file holds, which are \
         3.11 hours at 48000 Hz and 32 bits"
    );
}

fn link(name: &str, serial: u32) -> Vec<u8> {
    let mut data = std::fs::read(corpus().join(name)).expect("read");
    for (at, len) in ogg_pages(&data) {
        data[at + 14..at + 18].copy_from_slice(&serial.to_le_bytes());
        data[at + 22..at + 26].fill(0);
        let crc = crc::crc32(0, &data[at..at + len]);
        data[at + 22..at + 26].copy_from_slice(&crc.to_le_bytes());
    }
    data
}

#[test]
fn the_links_of_a_chained_ogg_file_play_one_after_another() {
    let files = [
        "audio-opus-pages.ogg",
        "audio-vorbis-bursts.ogg",
        "audio-flac-pages.ogg",
        "audio-opus.ogg",
        "audio-vorbis-5.1-pages.ogg",
        "audio-flac-sweep-quiet.ogg",
    ];
    let timescale = 7_056_000;
    let mut chain = Vec::new();
    let mut expected = Vec::new();
    let mut joins = vec![0];
    for (index, file) in files.iter().enumerate() {
        let serial = u32::try_from(index).expect("small");
        chain.extend(link(file, 70 - serial));
        let mut alone = open_bytes(link(file, 9)).expect("open");
        let scale = i64::from(timescale / alone.tracks()[0].timescale);
        let shift = joins[index];
        expected.extend(read_all(alone.as_mut()).into_iter().map(|packet| Packet {
            pts: packet.pts * scale + shift,
            dts: packet.dts * scale + shift,
            duration: packet.duration * scale,
            description: serial,
            ..packet
        }));
        let end = alone.presented_end(TRACK).expect("end").expect("sound");
        joins.push(shift + end * scale);
    }
    let end = *joins.last().expect("links");

    let mut reader = open_bytes(chain).expect("open");
    let track = reader.tracks()[0].clone();
    assert_eq!((track.timescale, track.duration), (timescale, Some(end)));
    assert_eq!(reader.descriptions(TRACK), [0, 1, 2, 3, 4, 5]);
    for (index, file) in files.iter().enumerate() {
        let alone = open_bytes(link(file, 9)).expect("open");
        let index = u32::try_from(index).expect("small");
        let part = reader.description(TRACK, index).expect("part");
        assert_eq!(part.audio, alone.tracks()[0].audio, "{file}");
    }
    assert_eq!(read_all(reader.as_mut()), expected);
    assert_eq!(reader.presented_end(TRACK).expect("end"), Some(end));

    let plays_from = |packet: &Packet| {
        packet
            .pts
            .max(joins[usize::try_from(packet.description).expect("small")])
    };
    for (index, packet) in expected.iter().enumerate().rev().step_by(3) {
        let mut fresh = open_bytes(
            files
                .iter()
                .zip(0..)
                .flat_map(|(file, serial)| link(file, 70 - serial))
                .collect(),
        )
        .expect("open");
        for reader in [&mut reader, &mut fresh] {
            let from = plays_from(packet);
            let until = expected.get(index + 1).map_or(end, plays_from);
            for at in [from, until - 1] {
                let found = reader.seek(TRACK, at).expect("seek");
                let next = reader.next_packet(TRACK).expect("read").expect("packet");
                assert_eq!(found, Some(next.pts));
                assert_eq!(
                    (next.pts, next.description),
                    (packet.pts, packet.description),
                    "the packet that plays {at}"
                );
            }
        }
    }
}

#[test]
fn a_hundred_links_are_found_without_reading_the_file_many_times() {
    for (name, samples) in [
        ("audio-flac.ogg", 4_800),
        ("audio-flac-sweep-loud.ogg", 48_000),
    ] {
        let chain = (0..100)
            .flat_map(|serial| link(name, serial))
            .collect::<Vec<_>>();
        let bytes = chain.len() as u64;
        let (source, read) = CountedReads::of(chain);
        let mut reader = crate::open_source(Box::new(source)).expect("open");
        assert_eq!(reader.tracks()[0].duration, Some(100 * samples));
        let opened = read.load(Ordering::Relaxed);
        assert!(opened < 3 * bytes, "{name}: {opened} bytes of {bytes}");
        let last = read_all(reader.as_mut()).pop().expect("sound");
        assert_eq!(last.pts + last.duration, 100 * samples);
    }
}

#[test]
fn a_chained_ogg_file_that_cannot_play_to_its_end_says_so() {
    let sound = link("audio-opus.ogg", 1);
    let mut speex = link("audio-flac.ogg", 2);
    let (at, len) = ogg_pages(&speex)[0];
    speex[at + 28..at + 33].copy_from_slice(b"Speex");
    speex[at + 22..at + 26].fill(0);
    let crc = crc::crc32(0, &speex[at..at + len]);
    speex[at + 22..at + 26].copy_from_slice(&crc.to_le_bytes());
    let headless = link("audio-flac.ogg", 2)[len..].to_vec();
    for (second, reason) in [
        (speex, "is not Opus, Vorbis or FLAC"),
        (headless, "has no first page"),
    ] {
        let Err(error) = open_bytes([sound.clone(), second].concat()) else {
            panic!("opened");
        };
        assert!(matches!(&error, DemuxError::Invalid(_)), "{error}");
        assert!(error.to_string().contains(reason), "{error}");
    }

    let twice = [sound.clone(), sound].concat();
    let mut reader = open_bytes(twice).expect("open");
    let error = loop {
        match reader.next_packet(TRACK) {
            Ok(Some(_)) => {}
            Ok(None) => panic!("the second stream is dropped"),
            Err(error) => break error,
        }
    };
    assert!(
        error
            .to_string()
            .contains("two Ogg streams have the serial number 1"),
        "{error}"
    );
}
