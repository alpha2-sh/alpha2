use std::fmt::Write as _;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::mp4::tests::{corpus_dir, packets};
use crate::{ContainerReader, DemuxError, MatroskaReader, Packet, TrackId, TrackInfo};

fn next(reader: &mut MatroskaReader, track: TrackId) -> Result<Option<Packet>, DemuxError> {
    match reader.next_packet(track) {
        Err(DemuxError::Truncated { .. }) => Ok(None),
        other => other,
    }
}

/// Opens `data` and reads and seeks every track; damaged data may fail but must not panic.
fn exercise(data: Vec<u8>) -> Result<usize, DemuxError> {
    let mut reader = MatroskaReader::new(Cursor::new(data))?;
    let mut count = 0;
    for track in reader.tracks().to_vec() {
        while next(&mut reader, track.id)?.is_some() {
            count += 1;
        }
        for target in [i64::MIN, 0, 500, i64::MAX] {
            reader.seek(track.id, target)?;
            next(&mut reader, track.id)?;
        }
    }
    Ok(count)
}

#[test]
fn truncated_files_read_up_to_where_they_end() {
    for name in [
        "matroska-laced.mkv",
        "matroska-groups.mkv",
        "subtitle-first.mkv",
    ] {
        let data = std::fs::read(corpus_dir().join(name)).expect("read");
        let whole = exercise(data.clone()).expect("whole file");
        let mut previous = 0;
        for length in (0..data.len()).step_by(97) {
            if let Ok(count) = exercise(data[..length].to_vec()) {
                assert!(count <= whole, "{name} cut at {length}");
                previous = previous.max(count);
            }
        }
        assert!(previous > 0, "{name}: no truncation read a packet");
    }
}

#[test]
fn corrupted_bytes_never_panic() {
    let data = std::fs::read(corpus_dir().join("matroska-laced.mkv")).expect("read");
    let mut state = 0x2545_f491_u64;
    for _ in 0..300 {
        let mut damaged = data.clone();
        for _ in 0..8 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let at = usize::try_from(state % damaged.len() as u64).unwrap_or(0);
            damaged[at] = state.to_le_bytes()[4];
        }
        let _ = exercise(damaged);
    }
}

#[test]
fn hostile_sizes_are_refused_without_allocating() {
    let data = std::fs::read(corpus_dir().join("audio-pts-ahead.mkv")).expect("read");
    // The Info element's size field becomes 2^48 bytes.
    let info = data
        .windows(4)
        .position(|bytes| bytes == [0x15, 0x49, 0xa9, 0x66])
        .expect("Info");
    let mut huge = data[..info + 4].to_vec();
    huge.extend_from_slice(&[0x01, 0x00, 0x01, 0, 0, 0, 0, 0]);
    huge.extend_from_slice(&data[info + 5..]);
    assert!(matches!(
        MatroskaReader::new(Cursor::new(huge)),
        Err(DemuxError::Invalid(_))
    ));
    let mut not_matroska = data.clone();
    not_matroska[0] = 0;
    assert!(MatroskaReader::new(Cursor::new(not_matroska)).is_err());
    assert!(MatroskaReader::new(Cursor::new(Vec::new())).is_err());
}

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect()
}

/// The EBML header, an unknown-sized Segment and a Tracks element of `tracks` bytes (hex) that
/// holds one entry, followed by `rest`.
fn file(tracks: &str, rest: &str) -> Vec<u8> {
    from_hex(&format!(
        "1a45dfa38b4282886d6174726f736b611853806701ffffffffffffff1654ae6b{tracks}{rest}"
    ))
}

/// A track entry for 16-bit stereo PCM at `rate` (a big-endian `f64` in hex).
fn pcm_track(rate: &str) -> String {
    format!("aaaea8d78101838102868d415f50434d2f494e542f4c4954e191b588{rate}9f810262648110")
}

const RATE_48K: &str = "40e7700000000000";

fn only_packets(data: Vec<u8>) -> Vec<Packet> {
    let mut reader = MatroskaReader::new(Cursor::new(data)).expect("opens");
    let track = reader.tracks()[0].id;
    packets(&mut reader, track)
}

#[test]
fn a_block_whose_header_crosses_its_cluster_end_ends_the_cluster() {
    // The cluster's last payload byte is the ID of a SimpleBlock or BlockGroup whose size byte
    // lies after the cluster.
    for element in ["a3", "a0"] {
        let data = file(
            &pcm_track(RATE_48K),
            &format!("1f43b67584e78100{element}8100"),
        );
        assert_eq!(exercise(data).expect("reads"), 0);
    }
}

#[test]
fn a_dts_frame_shorter_than_its_header_has_no_duration() {
    let dts = |frame: &str| {
        let tracks = "a2aea0d781018381028685415f445453e191b58840e77000000000009f810262648110";
        let bytes = frame.len() / 2;
        let rest = format!(
            "1f43b675{:02x}e78100a3{:02x}81000080{frame}",
            0x89 + bytes,
            0x84 + bytes
        );
        file(tracks, &rest)
    };
    for short in ["7ffe8001", "7ffe8001ff"] {
        let packets = only_packets(dts(short));
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].duration, 0);
    }
    let packets = only_packets(dts("7ffe8001ffff"));
    assert_eq!(packets.len(), 1);
    assert!(packets[0].duration > 0);
}

#[test]
fn an_avc_sequence_with_the_largest_dimensions_opens() {
    // Both dimensions code 2^32 - 1 macroblocks, in field pictures.
    let tracks = "cbaec9d78101838101868f565f4d504547342f49534f2f41564363a2a70142001effe1001867420\
                  01edc0000030003fffffffc0000030007fffffff82001000468ce3c80e086b08140ba8130";
    let reader = MatroskaReader::new(Cursor::new(file(tracks, ""))).expect("opens");
    assert_eq!(reader.tracks().len(), 1);
}

#[test]
fn the_most_negative_discard_padding_reads_at_any_rate() {
    for (rate, discard) in [("41cdcd6500000000", u32::MAX), (RATE_48K, u32::MAX)] {
        let rest = "1f43b6759ae78100a095a188810000000102030475a2888000000000000000";
        let packets = only_packets(file(&pcm_track(rate), rest));
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].discard, (discard, 0));
    }
}

#[test]
fn hostile_matroska_inputs_read_and_seek_without_a_panic() {
    for (_, input) in crate::mp4::tests::hostile_inputs("container_matroska") {
        // The seek target, then the file.
        let target = i64::from_le_bytes(input[..8].try_into().expect("8 bytes"));
        let Ok(mut reader) = MatroskaReader::new(Cursor::new(input[8..].to_vec())) else {
            continue;
        };
        for track in reader.tracks().to_vec() {
            while let Ok(Some(_)) = reader.next_packet(track.id) {}
            if reader.seek(track.id, target).is_ok() {
                let _ = reader.next_packet(track.id);
            }
        }
    }
}

#[test]
fn aac_configs_with_a_sync_extension_report_the_sbr_rate() {
    use crate::mp4::describe::audio_specific_config;
    assert_eq!(
        (
            audio_specific_config(&[0x13, 0x10, 0x56, 0xe5, 0x98]),
            audio_specific_config(&[0x13, 0x90, 0x56, 0xe5, 0xa0])
        ),
        (Some((48_000, 2)), Some((44_100, 2)))
    );
}

#[test]
fn laced_sbr_aac_frames_step_by_one_output_frame() {
    let tracks = "b6aeb4d781018381028692415f4141432f4d504547342f4c432f534252e198b58840d7700000000000\
                  78b58840e77000000000009f8102";
    let rest = "1f43b67596e78100a3918100008402001122330011223300112233";
    let mut reader = MatroskaReader::new(Cursor::new(file(tracks, rest))).expect("opens");
    let track = reader.tracks()[0].clone();
    let rate = track.audio.as_ref().map(|audio| audio.sample_rate);
    let times = packets(&mut reader, track.id)
        .iter()
        .map(|packet| packet.pts * 1000 / i64::from(track.timescale))
        .collect::<Vec<_>>();
    assert_eq!((rate, times), (Some(48_000), vec![0, 43, 85]));
}

fn element(id: &str, body: &str) -> String {
    assert!(body.len() / 2 < 0x7f, "one-byte EBML size");
    format!("{id}{:02x}{body}", 0x80 | (body.len() / 2))
}

fn aac_tracks(codec_id: &str, private: &str, output: Option<&str>, extra: &str) -> String {
    let id = codec_id.bytes().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    let output = output.map_or(String::new(), |rate| format!("78b588{rate}"));
    let audio = format!("b58840d7700000000000{output}9f8101");
    let private = if private.is_empty() {
        String::new()
    } else {
        element("63a2", private)
    };
    let entry = format!(
        "d78101838102{}{private}{extra}{}",
        element("86", &id),
        element("e1", &audio)
    );
    element("", &element("ae", &entry))
}

fn aac_times(tracks: &str, rest: &str) -> (TrackInfo, Vec<Packet>) {
    let mut reader = MatroskaReader::new(Cursor::new(file(tracks, rest))).expect("opens");
    let track = reader.tracks()[0].clone();
    let packets = packets(&mut reader, track.id);
    (track, packets)
}

#[test]
fn implicit_sbr_keeps_the_output_sampling_frequency_and_steps_by_core_frames() {
    let tracks = aac_tracks("A_AAC", "1310", Some(RATE_48K), "");
    let rest = "1f43b67596e78100a3918100008402001122330011223300112233";
    let (track, packets) = aac_times(&tracks, rest);
    let audio = track.audio.expect("audio");
    let times: Vec<i64> = packets
        .iter()
        .map(|packet| packet.pts * 1_000 / i64::from(track.timescale))
        .collect();
    assert_eq!(
        (audio.sample_rate, audio.channels, times),
        (48_000, 2, vec![0, 43, 85])
    );
}

#[test]
fn a_codec_delay_on_an_implicit_sbr_track_counts_at_the_output_rate() {
    let tracks = aac_tracks("A_AAC", "1310", Some(RATE_48K), "56aa8401458556");
    let rest = "1f43b67596e78100a3918100008402001122330011223300112233";
    let (track, packets) = aac_times(&tracks, rest);
    assert_eq!(
        (track.audio.expect("audio").priming, packets[0].discard.0),
        (1_024, 1_024)
    );
}

#[test]
fn an_unlaced_sbr_aac_block_after_the_first_lasts_one_output_frame() {
    let tracks = aac_tracks("A_AAC", "131056e598", None, "");
    let rest = "1f43b67597e78100a3888100008011223344a38881002a8011223344";
    let (track, packets) = aac_times(&tracks, rest);
    let millis: Vec<i64> = packets
        .iter()
        .map(|packet| packet.duration * 1_000 / i64::from(track.timescale))
        .collect();
    assert_eq!(millis, [0, 42]);
}

#[test]
fn explicit_sbr_and_synthesized_mono_sbr_stay_one_channel() {
    let tracks = aac_tracks("A_AAC", "2b098800", None, "");
    let (track, _) = aac_times(&tracks, "");
    let audio = track.audio.expect("audio");
    assert_eq!((audio.sample_rate, audio.channels), (48_000, 1));
    let tracks = aac_tracks("A_AAC/MPEG4/LC/SBR", "", Some(RATE_48K), "");
    let (track, packets) = aac_times(
        &tracks,
        "1f43b67596e78100a3918100008402001122330011223300112233",
    );
    let audio = track.audio.expect("audio");
    assert_eq!(
        (
            audio.sample_rate,
            audio.channels,
            crate::aac_parametric_stereo(Some(&audio.codec_private)),
            packets[1].pts * 1_000 / i64::from(track.timescale)
        ),
        (48_000, 1, crate::ParametricStereo::Possible, 43)
    );
}

struct CountedReads {
    inner: Cursor<Vec<u8>>,
    read: Arc<AtomicU64>,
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

fn bytes_read_seeking_past_the_last_block(clusters: usize) -> (u64, u64) {
    let padding = 1 << 18;
    let mut empty = from_hex(&format!(
        "1f43b67501{:014x}e78100ec01{padding:014x}",
        3 + 9 + padding
    ));
    empty.resize(empty.len() + padding, 0);
    let mut data = file(&pcm_track(RATE_48K), "1f43b6758de78100a3888100008000000000");
    for _ in 0..clusters {
        data.extend_from_slice(&empty);
    }
    let length = data.len() as u64;
    let read = Arc::new(AtomicU64::new(0));
    let source = CountedReads {
        inner: Cursor::new(data),
        read: Arc::clone(&read),
    };
    let mut reader = MatroskaReader::new(source).expect("opens");
    let track = reader.tracks()[0].id;
    read.store(0, Ordering::Relaxed);
    assert_eq!(reader.seek(track, i64::MAX).expect("seek"), Some(0));
    (length, read.load(Ordering::Relaxed))
}

#[test]
fn a_seek_past_the_last_block_of_its_track_reads_linearly_in_the_clusters_after_it() {
    let (short, short_read) = bytes_read_seeking_past_the_last_block(16);
    let (long, long_read) = bytes_read_seeking_past_the_last_block(32);
    assert!(
        long_read * 2 <= short_read * 5,
        "doubling the clusters took a seek from {short_read} bytes read ({short}-byte file) to \
         {long_read} ({long}-byte file)"
    );
}

#[test]
fn the_cluster_positions_kept_are_bounded() {
    let clusters = (1 << 20) + (1 << 18);
    let mut data = file(&pcm_track(RATE_48K), "");
    data.reserve(clusters * 8 + 18);
    for _ in 0..clusters {
        data.extend_from_slice(&from_hex("1f43b67583e78100"));
    }
    data.extend_from_slice(&from_hex("1f43b6758de78100a3888100008000000000"));
    let mut reader = MatroskaReader::new(Cursor::new(data)).expect("opens");
    let track = reader.tracks()[0].id;
    assert_eq!(reader.seek(track, i64::MAX).expect("seek"), Some(0));
    assert!(
        reader.clusters_seen() <= 1 << 20,
        "{} cluster positions kept for {} clusters",
        reader.clusters_seen(),
        clusters + 1
    );
}

#[test]
fn a_thinned_cluster_map_seeks_to_the_same_keyframe() {
    let clusters = (1_usize << 20) + (1 << 18);
    let mut data = file(&pcm_track(RATE_48K), "");
    data.reserve(clusters * 10);
    for index in 0..clusters {
        let hex = if index % 4096 == 2047 {
            format!("1f43b6758fe783{index:06x}a3888100008000000000")
        } else {
            format!("1f43b67585e783{index:06x}")
        };
        data.extend_from_slice(&from_hex(&hex));
    }
    let blocks = only_packets(data.clone())
        .iter()
        .map(|packet| packet.pts)
        .collect::<Vec<_>>();
    assert_eq!(blocks.len(), clusters / 4096);
    let mut reader = MatroskaReader::new(Cursor::new(data)).expect("opens");
    let track = reader.tracks()[0].id;
    let last = *blocks.last().expect("blocks");
    assert_eq!(reader.seek(track, i64::MAX).expect("seek"), Some(last));
    assert!(reader.clusters_seen() <= 1 << 20);
    for pair in blocks.windows(2).step_by(37) {
        let (at, next) = (pair[0], pair[1]);
        for target in [at, at.midpoint(next), next - 1] {
            assert_eq!(
                reader.seek(track, target).expect("seek"),
                Some(at),
                "target {target}"
            );
            let packet = reader.next_packet(track).expect("packet").expect("a block");
            assert_eq!(packet.pts, at, "target {target}");
        }
    }
}

#[test]
fn stereo_modes_scale_the_display_size_as_ffmpeg_does() {
    use crate::matroska::describe::{VideoFields, aspect};
    let sar = |num, den| alpha2_media::SampleAspectRatio::new(num, den);
    for mode in 0..=14 {
        let fields = VideoFields {
            pixel_width: 1920,
            pixel_height: 1080,
            display_width: Some(1920),
            display_height: Some(1080),
            stereo_mode: Some(mode),
            ..VideoFields::default()
        };
        let expected = match mode {
            1 | 8 | 9 | 11 => sar(2, 1),
            2 | 3 | 6 | 7 => sar(1, 2),
            _ => sar(1, 1),
        };
        assert_eq!(aspect(&fields), expected, "stereo mode {mode}");
    }
}
