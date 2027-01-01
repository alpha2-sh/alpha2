use std::io::Cursor;

use alpha2_media::{ColorMetadata, Orientation, Rotation};
use bytes::Bytes;

use super::{corpus_dir, expected, packets};
use crate::{
    AudioCodec, ContainerReader, ContainerWriter, DemuxError, FourCc, Mp4Flavor, Mp4Reader,
    Mp4Writer, Packet, TrackId, TrackInfo, TrackKind, VideoCodec, VideoTrack,
};

fn open(name: &str) -> Mp4Reader {
    Mp4Reader::open(&corpus_dir().join(name)).expect(name)
}

fn track_of(reader: &Mp4Reader, kind: TrackKind) -> TrackInfo {
    reader
        .tracks()
        .iter()
        .find(|track| track.kind == kind)
        .cloned()
        .expect("track")
}

#[test]
fn seeking_lands_on_the_latest_keyframe_at_or_before_the_time() {
    let mut reader = open("h264-bt709-copy.mp4");
    let video = TrackId(1);
    // IDR frames at 0 and frame 30, 512 ticks a frame.
    for (pts, named) in [
        (-1, None),
        (15_359, Some(0)),
        (15_360, Some(15_360)),
        (i64::MAX, Some(15_360)),
    ] {
        assert_eq!(reader.keyframe_before(video, pts), named, "{pts}");
    }
    assert_eq!(reader.seek(video, 23_040).expect("seek"), Some(15_360));
    let packet = reader.next_packet(video).expect("packet").expect("some");
    assert_eq!((packet.pts, packet.keyframe), (15_360, true));
    assert_eq!(reader.seek(video, 15_359).expect("seek"), Some(0));
    assert_eq!(reader.seek(video, -5_000).expect("seek"), Some(0));
    assert_eq!(reader.seek(video, i64::MAX).expect("seek"), Some(15_360));
    assert!(matches!(
        reader.seek(TrackId(9), 0),
        Err(DemuxError::NoSuchTrack(9))
    ));
}

#[test]
fn seeking_audio_to_its_start_restores_the_priming_skip() {
    let mut reader = open("audio-only-aac-priming.m4a");
    let audio = TrackId(1);
    let all = packets(&mut reader, audio);
    assert_eq!((all[0].pts, all[0].discard), (-1024, (1024, 0)));
    assert_eq!(reader.seek(audio, -1024).expect("seek"), Some(-1024));
    let first = reader.next_packet(audio).expect("packet").expect("some");
    assert_eq!(first.discard, (1024, 0));
    assert_eq!(reader.seek(audio, 2048).expect("seek"), Some(2048));
    let later = reader.next_packet(audio).expect("packet").expect("some");
    assert_eq!((later.pts, later.discard), (2048, (0, 0)));
}

#[test]
fn audio_priming_comes_from_the_edit_list() {
    let reader = open("audio-only-aac-priming.m4a");
    let audio = track_of(&reader, TrackKind::Audio).audio.expect("audio");
    assert_eq!((audio.codec, audio.priming), (AudioCodec::Aac, 1024));
    // AudioSpecificConfig: AAC LC, 44.1 kHz, mono.
    assert_eq!(&audio.codec_private[..2], &[0x12, 0x08]);
    let opus = open("audio-opus.mp4");
    let audio = track_of(&opus, TrackKind::Audio).audio.expect("audio");
    assert_eq!((audio.codec, audio.priming), (AudioCodec::Opus, 120));
    assert_eq!(&audio.codec_private[..8], b"OpusHead");
    assert_eq!(
        u16::from_le_bytes([audio.codec_private[10], audio.codec_private[11]]),
        120
    );
}

#[test]
fn sample_entries_set_codec_configuration_and_alpha() {
    let video = |name: &str| {
        track_of(&open(name), TrackKind::Video)
            .video
            .expect("video")
    };
    let hev1 = video("hevc-topleft.mp4");
    assert_eq!(
        (hev1.codec, hev1.in_band_parameter_sets),
        (VideoCodec::Hevc, true)
    );
    assert_eq!(hev1.codec_private[0], 1);
    let hvc1 = video("hevc-hvc1.mp4");
    assert!(!hvc1.in_band_parameter_sets && !hvc1.alpha);
    assert!(video("hevc-alpha.mov").alpha);
    assert_eq!(
        video("prores-pq-alpha.mov").codec,
        VideoCodec::ProRes(FourCc(*b"ap4h"))
    );
    let avc = video("h264-bt709-copy.mp4");
    assert_eq!((avc.codec, avc.codec_private[0]), (VideoCodec::H264, 1));
    assert_eq!(
        avc.frame_rate
            .map(|rate| (rate.numerator(), rate.denominator())),
        Some((30, 1))
    );
    assert_eq!(video("av1.mp4").codec, VideoCodec::Av1);
    assert_eq!(video("recovery-vp9.mp4").codec, VideoCodec::Vp9);
    let mpeg4 = video("rotation.mp4");
    assert_eq!(mpeg4.codec, VideoCodec::Mpeg4Part2);
    assert_eq!(&mpeg4.codec_private[..4], &[0, 0, 1, 0xb0]);
    assert_eq!(mpeg4.orientation, Orientation::rotated(Rotation::Deg270));
}

#[test]
fn the_sample_entry_size_is_reported_where_ffmpeg_reports_the_cropped_size() {
    let expected = expected();
    for (name, field, coded) in [
        ("h264-bt709-crop-left.mp4", "width", 128),
        ("h264-bt709-crop-bottom.mp4", "height", 96),
    ] {
        let video = track_of(&open(name), TrackKind::Video)
            .video
            .expect("video");
        let ours = if field == "width" {
            video.width
        } else {
            video.height
        };
        let theirs = expected["files"][name]["tracks"][0][field].as_u64();
        assert_eq!(ours, coded, "{name}");
        assert_ne!(
            Some(u64::from(ours)),
            theirs,
            "{name}: the exception is no longer needed"
        );
    }
}

fn video_track(width: u32, height: u32) -> TrackInfo {
    TrackInfo {
        id: TrackId(1),
        kind: TrackKind::Video,
        timescale: 15_360,
        duration: None,
        language: None,
        title: None,
        default: true,
        enabled: true,
        video: Some(VideoTrack {
            codec: VideoCodec::H264,
            codec_private: Bytes::from_static(&[1, 0x64, 0, 0x1f, 0xff, 0xe0, 0]),
            in_band_parameter_sets: false,
            width,
            height,
            orientation: Orientation::UPRIGHT,
            sample_aspect_ratio: None,
            color: None,
            coded_color: None,
            bit_depth: None,
            crop: alpha2_media::ContainerCrop::default(),
            frame_rate: None,
            alpha: false,
            reorder_depth: None,
            largest_packet: None,
        }),
        audio: None,
    }
}

fn written(track: &TrackInfo, frames: i64) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!(
        "alpha2-container-demux-{}-{}x{}.mp4",
        std::process::id(),
        track.video.as_ref().map_or(0, |video| video.width),
        frames
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .expect("file");
    let mut writer = Box::new(Mp4Writer::create(file, Mp4Flavor::Mp4));
    let id = writer.add_track(track).expect("track");
    for frame in 0..frames {
        writer
            .write(Packet {
                track: id,
                pts: frame * 512,
                dts: frame * 512,
                duration: 512,
                keyframe: frame == 0,
                data: Bytes::from(vec![u8::try_from(frame % 256).unwrap_or(0); 10]),
                discard: (0, 0),
                hidden: false,
                description: 0,
            })
            .expect("write");
    }
    writer.finish().expect("finish");
    let bytes = std::fs::read(&path).expect("read");
    let _ = std::fs::remove_file(&path);
    bytes
}

#[test]
fn pictures_beyond_the_engine_limits_are_refused() {
    let bytes = written(&video_track(16_385, 64), 2);
    assert!(matches!(
        Mp4Reader::new(Cursor::new(bytes)),
        Err(DemuxError::Invalid(_))
    ));
    let bytes = written(&video_track(9_000, 8_000), 2);
    assert!(matches!(
        Mp4Reader::new(Cursor::new(bytes)),
        Err(DemuxError::Invalid(_))
    ));
    let bytes = written(&video_track(16_384, 4_096), 2);
    assert!(Mp4Reader::new(Cursor::new(bytes)).is_ok());
}

#[test]
fn a_file_written_to_disk_reads_back_with_its_index_first() {
    let bytes = written(&video_track(64, 48), 40);
    assert_eq!(&bytes[4..8], b"ftyp");
    let moov = bytes
        .windows(4)
        .position(|window| window == b"moov")
        .expect("moov");
    let mdat = bytes
        .windows(4)
        .position(|window| window == b"mdat")
        .expect("mdat");
    assert!(moov < mdat);
    let mut reader = Mp4Reader::new(Cursor::new(bytes)).expect("open");
    let read = packets(&mut reader, TrackId(1));
    assert_eq!(read.len(), 40);
    for (frame, packet) in (0_u8..).zip(&read) {
        assert_eq!(packet.dts, i64::from(frame) * 512);
        assert_eq!((packet.keyframe, packet.data[0]), (frame == 0, frame));
    }
}

#[test]
fn broken_and_truncated_files_fail_cleanly() {
    assert!(matches!(
        Mp4Reader::new(Cursor::new(b"\0\0\0\x10ftypisom\0\0\0\0".to_vec())),
        Err(DemuxError::Invalid(_))
    ));
    assert!(Mp4Reader::new(Cursor::new(Vec::new())).is_err());
    let whole = std::fs::read(corpus_dir().join("h264-bt709-copy.mp4")).expect("file");
    for cut in [whole.len() / 2, whole.len() - 1, 40, 9] {
        if let Ok(mut reader) = Mp4Reader::new(Cursor::new(whole[..cut].to_vec())) {
            for track in reader.tracks().to_vec() {
                while let Ok(Some(_)) = reader.next_packet(track.id) {}
            }
        }
    }
}

#[test]
fn files_open_by_their_sniffed_format() {
    let reader = crate::open(&corpus_dir().join("audio-two-streams.mov")).expect("open");
    assert_eq!(reader.tracks().len(), 2);
    assert_eq!(reader.default_audio(), Some(0));
    assert_eq!(reader.tracks()[1].language.as_deref(), Some("eng"));
}

#[test]
fn video_tracks_carry_the_reorder_depth_their_bitstream_declares() {
    let depth = |name: &str| {
        let reader = crate::open(&corpus_dir().join(name)).expect("open");
        let index = reader.default_video().expect("video");
        reader.tracks()[index]
            .video
            .as_ref()
            .and_then(|video| video.reorder_depth)
    };
    // Declared in the VUI, as `FFmpeg`'s `has_b_frames` reports them.
    assert_eq!(depth("h264-1080p.mp4"), Some(2));
    assert_eq!(depth("h264-bt709-copy.mkv"), Some(2));
    assert_eq!(depth("hevc-hvc1.mp4"), Some(2));
    // Without bitstream restrictions: MaxDpbFrames of level 1.0 (396) over 8x6 macroblocks.
    assert_eq!(depth("h264-bt709-no-vui.mp4"), Some(8));
    assert_eq!(depth("recovery-mpeg4.mp4"), Some(0));
    assert_eq!(depth("av1.mp4"), Some(0));
    assert_eq!(depth("vp9.webm"), Some(0));
}

#[test]
fn hostile_mp4_inputs_read_and_seek_without_a_panic() {
    for (_, input) in super::hostile_inputs("container_mp4") {
        let Ok(mut reader) = Mp4Reader::new(Cursor::new(input)) else {
            continue;
        };
        for track in reader.tracks().to_vec() {
            while let Ok(Some(_)) = reader.next_packet(track.id) {}
            if reader.seek(track.id, 0).is_ok() {
                let _ = reader.next_packet(track.id);
            }
        }
    }
}
fn aac_written(config: &'static [u8], channels: u32) -> Vec<u8> {
    let track = TrackInfo {
        id: TrackId(1),
        kind: TrackKind::Audio,
        timescale: 48_000,
        duration: None,
        language: None,
        title: None,
        default: true,
        enabled: true,
        video: None,
        audio: Some(crate::AudioTrack {
            codec: AudioCodec::Aac,
            codec_private: Bytes::from_static(config),
            sample_rate: 48_000,
            channels,
            speakers: None,
            bits_per_sample: None,
            priming: 0,
            seek_preroll: None,
        }),
    };
    let shared = super::Shared::default();
    let mut writer = Box::new(Mp4Writer::new(shared.clone(), Mp4Flavor::Mp4));
    let id = writer.add_track(&track).expect("track");
    for frame in 0..4 {
        writer
            .write(Packet {
                track: id,
                pts: frame * 1024,
                dts: frame * 1024,
                duration: 1024,
                keyframe: true,
                data: Bytes::from_static(&[0x21, 0x10, 0x04, 0x60]),
                discard: (0, 0),
                hidden: false,
                description: 0,
            })
            .expect("write");
    }
    writer.finish().expect("finish");
    shared.contents()
}

#[test]
fn aac_channel_configurations_11_to_14_set_the_channel_count() {
    use crate::mp4::describe::audio_specific_config;
    let counts = [[0x11, 0xd8], [0x11, 0xe0], [0x11, 0xe8], [0x11, 0xf0]]
        .map(|config| audio_specific_config(&config).map(|(_, channels)| channels));
    assert_eq!(counts, [Some(7), Some(8), Some(24), Some(8)]);
    let reader = Mp4Reader::new(Cursor::new(aac_written(&[0x11, 0xe0], 2))).expect("open");
    let audio = track_of(&reader, TrackKind::Audio).audio.expect("audio");
    assert_eq!(audio.channels, 8);
}

#[test]
fn compressed_sound_entries_report_the_code_size_of_their_codec() {
    let source = std::fs::read(corpus_dir().join("audio-disallowed-first.mov")).expect("read");
    let at = source
        .windows(4)
        .position(|window| window == b"ima4")
        .expect("ima4 entry");
    let bits = |kind: [u8; 4]| {
        let mut input = source.clone();
        input[at..at + 4].copy_from_slice(&kind);
        let reader = Mp4Reader::new(Cursor::new(input)).expect("open");
        let audio = reader.tracks()[0].audio.clone().expect("audio");
        assert_eq!(audio.codec, AudioCodec::Other(FourCc(kind)));
        audio.bits_per_sample
    };
    assert_eq!(
        [*b"ima4", *b"alaw", *b"ulaw", *b"MAC3", *b"Qclp"].map(bits),
        [Some(4), Some(8), Some(8), None, None]
    );
    assert_eq!(
        [
            *b"ms\0\x02",
            *b"ms\0\x11",
            *b"TS\0\x06",
            *b"ms\0\x41",
            *b"ms\x02\x8f",
            *b"ms\0\x31"
        ]
        .map(bits),
        [Some(4), Some(4), Some(8), Some(2), Some(4), None]
    );
}

fn three_reordered_gops_shown_one_frame_late() -> Vec<u8> {
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let mut track = video_track(64, 64);
    track.timescale = 10_000;
    let path = std::env::temp_dir().join(format!(
        "alpha2-container-demux-{}-{}-edits.mp4",
        std::process::id(),
        CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .expect("file");
    let mut writer = Box::new(Mp4Writer::create(file, Mp4Flavor::Mp4));
    let id = writer.add_track(&track).expect("track");
    let decode_order = [0_i64, 3, 1, 2, 5, 4];
    for gop in 0..3_i64 {
        for (step, shown) in decode_order.iter().enumerate() {
            let at = gop * 6 + i64::try_from(step).unwrap_or(0);
            let picture = gop * 6 + shown;
            writer
                .write(Packet {
                    track: id,
                    pts: (picture + 1) * 1000,
                    dts: at * 1000,
                    duration: 1000,
                    keyframe: *shown == 0,
                    data: Bytes::from(vec![u8::try_from(picture).unwrap_or(0); 10]),
                    discard: (0, 0),
                    hidden: false,
                    description: 0,
                })
                .expect("write");
        }
    }
    writer.finish().expect("finish");
    let bytes = std::fs::read(&path).expect("read");
    let _ = std::fs::remove_file(&path);
    bytes
}

fn two_edits() -> Vec<u8> {
    let mut bytes = three_reordered_gops_shown_one_frame_late();
    let elst = bytes
        .windows(4)
        .position(|window| window == b"elst")
        .expect("elst");
    let entries = elst + 8;
    assert_eq!(&bytes[entries..entries + 4], &2_u32.to_be_bytes());
    for (slot, media_time) in [2000_i32, 14_000].into_iter().enumerate() {
        let at = entries + 4 + slot * 12;
        bytes[at..at + 4].copy_from_slice(&500_u32.to_be_bytes());
        bytes[at + 4..at + 8].copy_from_slice(&media_time.to_be_bytes());
    }
    bytes
}

#[test]
fn samples_outside_the_edits_do_not_share_the_times_of_shown_pictures() {
    let mut reader = Mp4Reader::new(Cursor::new(two_edits())).expect("open");
    let all = packets(&mut reader, TrackId(1));
    assert!(all.iter().any(|packet| packet.hidden));
    let mut shown = all
        .iter()
        .filter(|packet| !packet.hidden && (0..10_000).contains(&packet.pts))
        .map(|packet| (packet.pts, packet.data[0]))
        .collect::<Vec<_>>();
    shown.sort_unstable();
    let mut times = shown.iter().map(|(pts, _)| *pts).collect::<Vec<_>>();
    times.dedup();
    assert_eq!(
        times.len(),
        shown.len(),
        "pictures sharing a shown time (pts, picture): {shown:?}"
    );
}

#[test]
fn seeking_into_the_last_frames_of_an_edit_starts_at_that_edits_keyframe() {
    let mut reader = Mp4Reader::new(Cursor::new(two_edits())).expect("open");
    for target in [3000, 4000, 4500] {
        assert_eq!(reader.seek(TrackId(1), target).expect("seek"), Some(-1000));
        let first = reader
            .next_packet(TrackId(1))
            .expect("read")
            .expect("packet");
        assert_eq!((first.data[0], first.keyframe), (0, true), "{target}");
    }
}

#[test]
fn seeking_into_a_later_edit_starts_at_its_pre_roll_keyframe() {
    let mut reader = Mp4Reader::new(Cursor::new(two_edits())).expect("open");
    for target in [5000, 7000, 9000] {
        assert_eq!(reader.seek(TrackId(1), target).expect("seek"), Some(4000));
        let first = reader
            .next_packet(TrackId(1))
            .expect("read")
            .expect("packet");
        assert_eq!(
            (first.data[0], first.keyframe, first.hidden),
            (12, true, true),
            "{target}"
        );
        let shown = std::iter::from_fn(|| reader.next_packet(TrackId(1)).expect("read"))
            .filter(|packet| !packet.hidden)
            .map(|packet| packet.data[0])
            .collect::<Vec<_>>();
        assert_eq!(shown, [15, 13, 14, 17, 16], "{target}");
    }
}

#[test]
fn an_mp2_sample_entry_is_source_sound() {
    let mut input = std::fs::read(corpus_dir().join("audio-disallowed-first.mov")).expect("read");
    let at = input
        .windows(4)
        .position(|window| window == b"ima4")
        .expect("ima4 entry");
    input[at..at + 4].copy_from_slice(b".mp2");
    let reader = Mp4Reader::new(Cursor::new(input)).expect("open");
    let audio = reader.tracks()[0].audio.clone().expect("audio");
    assert_eq!(audio.codec, AudioCodec::Mp2);
    assert_eq!(reader.default_audio(), Some(0));
}

const TWO_ENTRIES: &str = "h264-bt709-two-stsd.mp4";

#[test]
fn packets_name_the_entry_they_were_coded_with() {
    let mut reader = open(TWO_ENTRIES);
    let track = TrackId(1);
    let named = packets(&mut reader, track)
        .iter()
        .map(|packet| packet.description)
        .collect::<Vec<_>>();
    assert_eq!(named, [[0; 30], [1; 30]].concat());
    reader.seek(track, 20_000).expect("seek");
    let landing = reader.next_packet(track).expect("packet").expect("some");
    assert_eq!((landing.pts, landing.description), (15_360, 1));

    let first = reader.description(track, 0).expect("the first");
    assert_eq!(first, reader.tracks()[0]);
    let second = reader.description(track, 1).expect("the second");
    let record = |info: &TrackInfo| info.video.as_ref().expect("video").codec_private.clone();
    assert_ne!(record(&first), record(&second));
    assert_eq!(
        second.video.as_ref().expect("video").frame_rate,
        first.video.as_ref().expect("video").frame_rate
    );
    assert!(matches!(
        reader.description(track, 2),
        Err(DemuxError::Invalid(_))
    ));
    assert!(matches!(
        reader.description(TrackId(9), 0),
        Err(DemuxError::NoSuchTrack(9))
    ));
}

#[test]
fn a_broken_second_entry_fails_only_when_asked_for() {
    let mut bytes = std::fs::read(corpus_dir().join(TWO_ENTRIES)).expect("a corpus file");
    let second = bytes
        .windows(4)
        .rposition(|window| window == b"avc1")
        .expect("the second entry");
    let width = second + 4 + 24;
    assert_eq!(bytes[width..width + 4], [0, 128, 0, 96], "128 by 96");
    bytes[width..width + 4].fill(0xff);
    let mut reader = Mp4Reader::new(Cursor::new(bytes)).expect("the file opens");
    assert_eq!(packets(&mut reader, TrackId(1)).len(), 60);
    assert!(matches!(
        reader.description(TrackId(1), 1),
        Err(DemuxError::Invalid(_))
    ));
}

#[test]
fn the_largest_packet_covers_every_entry() {
    let mut reader = open(TWO_ENTRIES);
    let largest = track_of(&reader, TrackKind::Video)
        .video
        .and_then(|video| video.largest_packet);
    let read = packets(&mut reader, TrackId(1))
        .iter()
        .map(|packet| u32::try_from(packet.data.len()).expect("small"))
        .max();
    assert!(largest.is_some());
    assert_eq!(largest, read);
}

fn boxed(kind: [u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let mut out = u32::try_from(body.len() + 8)
        .expect("size")
        .to_be_bytes()
        .to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

const SOUND_MOV_MEDIA: u32 = 28;

fn sound_mov(media: &[u8], stbl: &[u8]) -> Vec<u8> {
    let matrix = words(&[0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000]);
    let movie_header = boxed(
        *b"mvhd",
        &[
            &words(&[0, 0, 0, 48_000, 2, 0x10000]),
            &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &matrix,
            &[0; 24],
            &words(&[2]),
        ],
    );
    let tkhd = boxed(
        *b"tkhd",
        &[
            &words(&[7, 0, 0, 1, 0, 2, 0, 0]),
            &[0, 0, 0, 0, 1, 0, 0, 0],
            &matrix,
            &words(&[0, 0]),
        ],
    );
    let media_header = boxed(
        *b"mdhd",
        &[&words(&[0, 0, 0, 48_000, 2]), &[0x55, 0xc4, 0, 0]],
    );
    let hdlr = boxed(*b"hdlr", &[&words(&[0]), b"mhlrsoun", &[0; 13]]);
    let minf = boxed(*b"minf", &[&boxed(*b"smhd", &[&words(&[0, 0])]), stbl]);
    let trak = boxed(
        *b"trak",
        &[&tkhd, &boxed(*b"mdia", &[&media_header, &hdlr, &minf])],
    );
    [
        boxed(*b"ftyp", &[b"qt  ", &words(&[0x200]), b"qt  "]),
        boxed(*b"mdat", &[media]),
        boxed(*b"moov", &[&movie_header, &trak]),
    ]
    .concat()
}

fn sound_entry(kind: [u8; 4]) -> Vec<u8> {
    boxed(
        kind,
        &[
            &[0, 0, 0, 0, 0, 0, 0, 1],
            &[0; 8],
            &[0, 2, 0, 16, 0, 0, 0, 0],
            &words(&[48_000 << 16]),
        ],
    )
}

fn sowt_mov(constant_size: u32, per_chunk: u32) -> Vec<u8> {
    let stbl = boxed(
        *b"stbl",
        &[
            &boxed(*b"stsd", &[&words(&[0, 1]), &sound_entry(*b"sowt")]),
            &boxed(*b"stts", &[&words(&[0, 1, 1, 2])]),
            &boxed(*b"stsc", &[&words(&[0, 1, 1, per_chunk, 1])]),
            &boxed(*b"stsz", &[&words(&[0, constant_size, 1])]),
            &boxed(*b"stco", &[&words(&[0, 1, 40])]),
        ],
    );
    sound_mov(&[0; 64], &stbl)
}

#[test]
fn each_entry_has_the_channels_of_its_own_packets() {
    let mut surround_file = open("audio-ac3-5.1.mp4");
    let track = surround_file.tracks()[0].id;
    let packet = surround_file.next_packet(track).expect("read");
    let surround = packet.expect("a packet").data.to_vec();
    let mut mono = surround.clone();
    let (audio_coding_mode, without_lfe) = (1 << 5, 0);
    mono[6] = audio_coding_mode | without_lfe;
    let sizes = [&surround, &mono].map(|data| u32::try_from(data.len()).expect("small"));
    let stbl = boxed(
        *b"stbl",
        &[
            &boxed(
                *b"stsd",
                &[
                    &words(&[0, 2]),
                    &sound_entry(*b"ac-3"),
                    &sound_entry(*b"ac-3"),
                ],
            ),
            &boxed(*b"stts", &[&words(&[0, 1, 2, 1_536])]),
            &boxed(*b"stsc", &[&words(&[0, 2, 1, 1, 1, 2, 1, 2])]),
            &boxed(*b"stsz", &[&words(&[0, 0, 2, sizes[0], sizes[1]])]),
            &boxed(
                *b"stco",
                &[&words(&[0, 2, SOUND_MOV_MEDIA, SOUND_MOV_MEDIA + sizes[0]])],
            ),
        ],
    );
    let file = sound_mov(&[surround, mono].concat(), &stbl);
    let mut reader = Mp4Reader::new(Cursor::new(file)).expect("open");
    let track = reader.tracks()[0].id;
    let channels = [0, 1].map(|entry| {
        let audio = reader.description(track, entry).expect("an entry").audio;
        audio.map(|audio| (audio.codec, audio.channels))
    });
    assert_eq!(
        channels,
        [Some((AudioCodec::Ac3, 6)), Some((AudioCodec::Ac3, 1))]
    );
}

#[test]
fn a_pcm_track_with_extreme_sample_table_values_opens_or_is_refused() {
    for (constant_size, per_chunk) in [
        (4, 1),
        (u32::MAX, 1),
        (4, u32::MAX),
        (0x7fff_ffff, u32::MAX),
        (u32::MAX, 0x8000_0000),
        (u32::MAX, u32::MAX),
    ] {
        let opened = std::panic::catch_unwind(|| {
            Mp4Reader::new(Box::new(std::io::Cursor::new(sowt_mov(
                constant_size,
                per_chunk,
            ))))
            .map(|reader| reader.tracks().len())
            .map_err(|error| error.to_string())
        });
        assert!(
            opened.is_ok(),
            "constant size {constant_size:#x}, {per_chunk:#x} samples per chunk: a panic"
        );
    }
}

#[test]
fn a_color_box_wins_over_the_color_in_the_stream() {
    let hidden = std::fs::read(corpus_dir().join("av1-bt601-full-untagged.mp4")).expect("read");
    let video = |bytes: Vec<u8>| {
        let reader = Mp4Reader::new(Cursor::new(bytes)).expect("open");
        reader.tracks()[0].video.clone().expect("video")
    };
    let stream = ColorMetadata::from_h273(6, 6, 6, Some(true));
    let untagged = video(hidden.clone());
    assert_eq!((untagged.color, untagged.declared_color()), (None, stream));
    let at = hidden
        .windows(8)
        .position(|window| window == b"freenclx")
        .expect("the hidden box");
    let mut shown = hidden;
    shown[at..at + 4].copy_from_slice(b"colr");
    shown[at + 8..at + 15].copy_from_slice(&[0, 9, 0, 16, 0, 9, 0]);
    let tagged = video(shown);
    assert_eq!(
        tagged.declared_color(),
        ColorMetadata::from_h273(9, 16, 9, Some(false))
    );
    assert_eq!((tagged.coded_color, tagged.bit_depth), (stream, Some(8)));
}
