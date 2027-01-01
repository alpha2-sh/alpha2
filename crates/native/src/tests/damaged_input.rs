//! Damaged input: what each decode policy keeps and conceals.

use super::*;

#[test]
fn damaged_video_policies_preserve_prefix_suffix_pts() {
    for codec in ["h264", "vp9", "mpeg4"] {
        let decode = |name: &str, policy| {
            let mut decoder = NativeDecoder::open(corpus(name)).unwrap();
            decoder.set_decode_policy(policy);
            let mut pts = Vec::new();
            let mut error = None;
            for _ in 0..100 {
                match decoder.decode_next(&CancelToken::default()) {
                    Ok(DecodeEvent::Video(frame)) => pts.push(frame.pts),
                    Ok(DecodeEvent::EndOfStream) => break,
                    Err(failure) => {
                        error = Some(failure);
                        break;
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            (pts, error, decoder.decode_diagnostics().clone())
        };
        let (healthy, error, _) = decode(&format!("recovery-{codec}.mp4"), DecodePolicy::Strict);
        assert!(error.is_none(), "{codec}: {error:?}");
        assert_eq!(healthy.len(), 20);
        let (prefix, error, _) = decode(
            &format!("recovery-{codec}-damaged.mp4"),
            DecodePolicy::Strict,
        );
        assert!(error.is_some(), "strict {codec} accepted damage");
        assert_eq!(prefix, healthy[..10]);
        let (recovered, error, diagnostics) = decode(
            &format!("recovery-{codec}-damaged.mp4"),
            DecodePolicy::Tolerant,
        );
        assert!(error.is_none(), "tolerant {codec}: {error:?}");
        assert!(!diagnostics.corrupt_packets.is_empty(), "{codec}");
        let expected: Vec<_> = healthy
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 10)
            .map(|(_, pts)| *pts)
            .collect();
        assert_eq!(recovered, expected, "{codec}");
        assert_eq!(diagnostics.video_gaps.len(), 1, "{codec}");
        let gap = &diagnostics.video_gaps[0];
        let base = rsmpeg::avutil::ra(gap.time_base.0, gap.time_base.1);
        assert_eq!(
            crate::convert::timestamp(gap.previous_pts.unwrap(), base),
            Some(healthy[9]),
            "{codec}: {gap:?}"
        );
        assert_eq!(
            crate::convert::timestamp(gap.recovered_pts.unwrap(), base),
            Some(healthy[11]),
            "{codec}: {gap:?}"
        );
    }
}

#[test]
fn damaged_aac_conceals_without_shifting_suffix_samples() {
    let decode = |name: &str, policy| {
        let mut decoder = NativeAudioDecoder::open(corpus(name), 48_000).unwrap();
        decoder.set_decode_policy(policy);
        let mut samples = Vec::new();
        let mut error = None;
        for _ in 0..200 {
            match decoder.decode_next(&CancelToken::default()) {
                Ok(DecodeEvent::Audio(block)) => {
                    assert_eq!(block.start_sample, i64::try_from(samples.len()).unwrap());
                    samples.extend_from_slice(&block.channels[0]);
                }
                Ok(DecodeEvent::EndOfStream) => break,
                Err(failure) => {
                    error = Some(failure);
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        (samples, error, decoder.decode_diagnostics().clone())
    };
    let (healthy, error, _) = decode("recovery-aac.m4a", DecodePolicy::Strict);
    assert!(error.is_none());
    let (_, error, _) = decode("recovery-aac-damaged.m4a", DecodePolicy::Strict);
    assert!(error.is_some());
    let (recovered, error, diagnostics) =
        decode("recovery-aac-damaged.m4a", DecodePolicy::Tolerant);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(recovered.len(), healthy.len());
    assert_eq!(diagnostics.audio_gaps.len(), 1);
    let gap = &diagnostics.audio_gaps[0];
    assert_eq!((gap.start_sample, gap.end_sample), (39 * 1024, 40 * 1024));
    assert_eq!(
        recovered[..usize::try_from(gap.start_sample).unwrap()],
        healthy[..usize::try_from(gap.start_sample).unwrap()]
    );
    assert!(
        recovered
            [usize::try_from(gap.start_sample).unwrap()..usize::try_from(gap.end_sample).unwrap()]
            .iter()
            .all(|x| *x == 0.0)
    );
    // AAC overlap needs one healthy packet to recover its transform history.
    assert_eq!(recovered[41 * 1024..], healthy[41 * 1024..]);
    assert_ne!(
        diagnostics.corrupt_packets,
        [] as [recovery::CorruptPacket; 0]
    );
}

/// Decodes `path` at `rate`, returning the first channel and the concealed gaps.
fn decode_audio_with_gaps(path: &Path, rate: u32) -> (Vec<f32>, Vec<ConcealedAudioGap>) {
    let mut decoder = NativeAudioDecoder::open(path, rate).expect("audio decoder");
    let cancel = CancelToken::default();
    let mut samples = Vec::new();
    loop {
        match decoder.decode_next(&cancel).expect("audio block") {
            DecodeEvent::Audio(block) => samples.extend_from_slice(&block.channels[0]),
            DecodeEvent::EndOfStream => break,
            event => panic!("unexpected {event:?}"),
        }
    }
    (samples, decoder.decode_diagnostics().audio_gaps.clone())
}

/// ADTS timestamps are made up from the starting rate, so after a 44.1 kHz file runs into a 48 kHz
/// one they drift from the audio. Each frame's header names its own rate, so the stream must play
/// as the two files back to back, without periodic silent gaps.
#[test]
fn a_raw_adts_stream_that_changes_rate_plays_without_gaps() {
    let path = corpus("audio-adts-rate-change.aac");
    let bytes = std::fs::read(&path).expect("fixture");
    let rate_index = |at: usize| (bytes[at + 2] >> 2) & 0xF;
    let mut at = 0;
    while rate_index(at) == rate_index(0) {
        assert_eq!((bytes[at], bytes[at + 1] & 0xF0), (0xFF, 0xF0), "ADTS sync");
        at += (usize::from(bytes[at + 3] & 3) << 11)
            | (usize::from(bytes[at + 4]) << 3)
            | usize::from(bytes[at + 5] >> 5);
    }
    let halves = [&bytes[..at], &bytes[at..]].map(|half| {
        let half_path = output_path(&format!("adts-half-{}", half.len())).with_extension("aac");
        std::fs::write(&half_path, half).expect("half");
        let (samples, gaps) = decode_audio_with_gaps(&half_path, 48_000);
        std::fs::remove_file(&half_path).expect("remove half");
        assert!(gaps.is_empty(), "{gaps:?}");
        samples.len()
    });
    let (whole, gaps) = decode_audio_with_gaps(&path, 48_000);
    assert!(
        gaps.is_empty(),
        "no gap in a stream that has none: {gaps:?}"
    );
    let expected = halves[0] + halves[1];
    assert!(
        whole.len().abs_diff(expected) <= 64,
        "{} samples, the two files apart {expected}",
        whole.len()
    );
    // A seek lands where linear decoding puts the audio, on either side of the change, whether or
    // not the decoder has seen it yet.
    let cancel = CancelToken::default();
    let seek = |decoder: &mut NativeAudioDecoder, milliseconds: i64| {
        let ticks = milliseconds * alpha2_time::TICKS_PER_SECOND / 1_000;
        let request = DecodeRequest {
            source: alpha2_media::SourceId::new("adts").expect("source ID"),
            time: MediaTime::from_ticks(ticks),
            kind: alpha2_media::DecodeRequestKind::Seek,
            generation: 1,
        };
        let DecodeEvent::Audio(block) = decoder.seek(request, &cancel).expect("seek").event else {
            panic!("audio seek returned a non-audio event");
        };
        let from = usize::try_from(block.start_sample).expect("inside the stream");
        assert_eq!(
            i64::try_from(from).unwrap(),
            ticks * 48_000 / alpha2_time::TICKS_PER_SECOND
        );
        for (index, (seek, linear)) in block.channels[0].iter().zip(&whole[from..]).enumerate() {
            // AAC restarted mid-stream differs within its noise; a seek
            // decoded from the start does not.
            assert!(
                (seek - linear).abs() <= 1e-4,
                "{milliseconds} ms, sample {}: seek {seek}, linear {linear}",
                from + index
            );
        }
        assert_eq!(
            decoder.decode_diagnostics().audio_gaps,
            [] as [recovery::ConcealedAudioGap; 0]
        );
    };
    for milliseconds in [300, 800] {
        seek(
            &mut NativeAudioDecoder::open(&path, 48_000).expect("decoder"),
            milliseconds,
        );
    }
    let mut warm = NativeAudioDecoder::open(&path, 48_000).expect("decoder");
    for milliseconds in [900, 800, 300, 700] {
        seek(&mut warm, milliseconds);
    }
}

#[test]
fn a_truncated_adts_tail_is_damage_tolerant_decodes_up_to() {
    let decode = |name: &str, policy| {
        let mut decoder = NativeAudioDecoder::open(corpus(name), 48_000).unwrap();
        decoder.set_decode_policy(policy);
        let mut samples = Vec::new();
        let ended = loop {
            match decoder.decode_next(&CancelToken::default()) {
                Ok(DecodeEvent::Audio(block)) => {
                    assert_eq!(block.start_sample, i64::try_from(samples.len()).unwrap());
                    samples.extend_from_slice(&block.channels[0]);
                }
                Ok(DecodeEvent::EndOfStream) => break Ok(samples),
                Ok(other) => panic!("unexpected {other:?}"),
                Err(error) => break Err(error),
            }
        };
        (ended, decoder.decode_diagnostics().clone())
    };
    let uncut = decode("audio-adts.aac", DecodePolicy::Strict)
        .0
        .expect("the uncut stream");
    let (ended, diagnostics) = decode("recovery-truncated.aac", DecodePolicy::Strict);
    let error = ended.expect_err("Strict fails on the damaged tail");
    assert!(
        error.to_string().contains("strict decode policy"),
        "{error}"
    );
    assert_eq!(diagnostics.corrupt_packets.len(), 1);
    let (ended, diagnostics) = decode("recovery-truncated.aac", DecodePolicy::Tolerant);
    let cut = ended.expect("Tolerant ends the stream at its last whole frame");
    assert_eq!(cut.len(), 19 * 1024);
    assert_eq!(cut[..], uncut[..cut.len()]);
    assert_eq!(diagnostics.corrupt_packets.len(), 1, "{diagnostics:?}");
    // Nothing follows the damage, so no silence stands in for it.
    assert_eq!(diagnostics.audio_gaps, []);
}

#[test]
fn entirely_damaged_video_cannot_succeed_with_empty_output() {
    let healthy = corpus("recovery-mpeg4.mp4");
    let mut input =
        crate::decode::open_input(&alpha2_host_media::remote::SourceLocation::from(&healthy))
            .unwrap();
    let mut bytes = fs::read(&healthy).unwrap();
    while let Some(packet) = input.read_packet().unwrap() {
        let start = usize::try_from(packet.pos).unwrap();
        let size = usize::try_from(packet.size).unwrap();
        bytes[start..start + size].fill(0xff);
    }
    let path = output_path("fully-damaged");
    fs::write(&path, bytes).unwrap();
    let mut decoder = NativeDecoder::open(&path).unwrap();
    decoder.set_decode_policy(DecodePolicy::Tolerant);
    assert!(decoder.decode_next(&CancelToken::default()).is_err());
    drop(decoder);
    fs::remove_file(path).unwrap();
}

#[test]
fn damaged_aac_resampling_preserves_the_suffix_sample_grid() {
    for rate in [44_100, 96_000] {
        let collect = |name: &str| {
            let mut decoder = NativeAudioDecoder::open(corpus(name), rate).unwrap();
            decoder.set_block_frames(4096).unwrap();
            decoder.set_decode_policy(DecodePolicy::Tolerant);
            let mut output = Vec::new();
            loop {
                match decoder.decode_next(&CancelToken::default()).unwrap() {
                    DecodeEvent::Audio(block) => {
                        assert_eq!(block.start_sample, i64::try_from(output.len()).unwrap());
                        output.extend_from_slice(&block.channels[0]);
                    }
                    DecodeEvent::EndOfStream => break,
                    other => panic!("{other:?}"),
                }
            }
            output
        };
        let healthy = collect("recovery-aac.m4a");
        let recovered = collect("recovery-aac-damaged.m4a");
        assert_eq!(recovered.len(), healthy.len(), "rate {rate}");
        let suffix = usize::try_from(rate).unwrap();
        assert_eq!(recovered[suffix..], healthy[suffix..], "rate {rate}");
    }
}

#[test]
fn recovery_checks_cancellation_inside_video_and_audio_loops() {
    let cancel = CancelToken::default();
    let report_cancel = cancel.clone();
    let mut video = NativeDecoder::open(corpus("recovery-mpeg4-damaged.mp4")).unwrap();
    video.set_decode_policy(DecodePolicy::Tolerant);
    video.set_decode_reporter(move |_| report_cancel.cancel());
    for _ in 0..10 {
        assert!(matches!(
            video.decode_next(&cancel),
            Ok(DecodeEvent::Video(_))
        ));
    }
    assert_eq!(video.decode_next(&cancel), Err(DecodeError::Cancelled));

    let cancel = CancelToken::default();
    let report_cancel = cancel.clone();
    let mut audio = NativeAudioDecoder::open(corpus("recovery-aac-damaged.m4a"), 48_000).unwrap();
    audio.set_decode_policy(DecodePolicy::Tolerant);
    audio.set_decode_reporter(move |_| report_cancel.cancel());
    // One public call crosses the damaged packet; cancellation must interrupt `fill_pending`.
    audio.set_block_frames(96_000).unwrap();
    assert_eq!(audio.decode_next(&cancel), Err(DecodeError::Cancelled));
}

/// libdav1d answers `ENOMEM` for these pictures.
#[test]
fn a_damaged_av1_picture_is_skipped_when_tolerant() {
    let bytes = std::fs::read(corpus("av1-padded.mp4")).expect("corpus");
    for (at, size) in [(3_148, 4_673), (8_983, 529)] {
        let mut damaged = bytes.clone();
        damaged[at..at + size].fill(0xff);
        let path = std::env::temp_dir().join(format!(
            "alpha2-damaged-av1-{}-{at}.mp4",
            std::process::id()
        ));
        std::fs::write(&path, damaged).expect("damaged file");
        let decode = |policy| {
            let mut decoder = NativeDecoder::open(&path).expect("open");
            decoder.set_decode_policy(policy);
            let mut frames = 0;
            loop {
                match decoder.decode_next(&CancelToken::default()) {
                    Ok(DecodeEvent::Video(_)) => frames += 1,
                    Ok(DecodeEvent::EndOfStream) => {
                        return Ok((frames, decoder.decode_diagnostics().clone()));
                    }
                    Err(error) => return Err(error),
                    other => panic!("unexpected {other:?}"),
                }
            }
        };
        decode(DecodePolicy::Strict).expect_err("strict refuses damage");
        let (frames, diagnostics) = decode(DecodePolicy::Tolerant).expect("decodes to the end");
        assert!((1..15).contains(&frames), "{frames} frames");
        assert_ne!(diagnostics.corrupt_packets.len(), 0);
        std::fs::remove_file(&path).ok();
    }
}

struct Pictures {
    shown: Vec<i64>,
    failed: Option<DecodeError>,
    diagnostics: DecodeDiagnostics,
}

fn pictures_of(path: &Path, policy: DecodePolicy) -> Pictures {
    let mut decoder = NativeDecoder::open(path).expect("decoder");
    decoder.set_decode_policy(policy);
    let mut shown = Vec::new();
    let failed = loop {
        match decoder.decode_next(&CancelToken::default()) {
            Ok(DecodeEvent::Video(frame)) => shown.push(frame.pts.ticks()),
            Ok(DecodeEvent::EndOfStream) => break None,
            Ok(event) => panic!("unexpected {event:?}"),
            Err(error) => break Some(error),
        }
    };
    Pictures {
        shown,
        failed,
        diagnostics: decoder.decode_diagnostics().clone(),
    }
}

fn packet_positions(path: &Path) -> Vec<(usize, usize, i64)> {
    let mut input = alpha2_ffmpeg_bridge::open_input(
        alpha2_ffmpeg_bridge::InputLocation::File(path),
        c"mov,mpegts",
        None,
    )
    .expect("opens");
    let mut positions = Vec::new();
    while let Some(packet) = input.read_packet().expect("a packet") {
        positions.push((
            usize::try_from(packet.pos).expect("a position"),
            usize::try_from(packet.size).expect("a size"),
            packet.pts,
        ));
    }
    positions
}

fn assert_lost_hevc_pictures_are_damage(damaged: &Path, whole: &[i64], case: &str) -> usize {
    let tolerant = pictures_of(damaged, DecodePolicy::Tolerant);
    assert_eq!(tolerant.failed, None, "{case}");
    let lost = whole.len() - tolerant.shown.len();
    let records = &tolerant.diagnostics.corrupt_packets;
    if lost > 0 {
        assert!(
            pictures_of(damaged, DecodePolicy::Strict).failed.is_some(),
            "{case}"
        );
        assert!(!records.is_empty() && records.len() <= lost, "{case}");
        assert!(!tolerant.diagnostics.video_gaps.is_empty(), "{case}");
        let first = whole
            .iter()
            .find(|time| !tolerant.shown.contains(time))
            .expect("a lost picture");
        // FFmpeg's HEVC parser joins an access unit without a picture to the next one.
        let allowed = if case.contains(".ts") { 16_000 } else { 0 };
        let time_of = |record: &recovery::CorruptPacket| {
            let base = rsmpeg::avutil::ra(record.time_base.0, record.time_base.1);
            crate::convert::timestamp(record.pts?, base).map(MediaTime::ticks)
        };
        let named = records
            .iter()
            .map(time_of)
            .collect::<Option<Vec<_>>>()
            .and_then(|times| times.into_iter().min());
        assert!(
            named.is_none_or(|named| named.abs_diff(*first) <= allowed),
            "{case}: {first}, {records:?}"
        );
    }
    lost
}

#[test]
fn hevc_pictures_that_never_come_are_damage() {
    let directory = alpha2_test_support::scratch_dir("missing-hevc-pictures");
    for (name, in_transport_stream) in [("hevc-open-gop.mp4", false), ("hevc-open-gop.ts", true)] {
        let source = corpus(name);
        let data = std::fs::read(&source).expect("fixture");
        let whole = pictures_of(&source, DecodePolicy::Strict);
        assert_eq!((&whole.failed, whole.shown.len()), (&None, 60), "{name}");
        let path = directory.join(name);
        let (mut incomplete, mut lost) = (0, 0);
        for (index, (position, size, _)) in packet_positions(&source).into_iter().enumerate() {
            let start = if in_transport_stream {
                let code = data[position..]
                    .windows(4)
                    .position(|bytes| bytes == [0, 0, 1, 0x46])
                    .expect("an access unit delimiter");
                position + code + 3 + 7
            } else {
                position + 4
            };
            let mut broken = data.clone();
            for byte in &mut broken[start..start + 12.min(size - 4)] {
                *byte ^= 0xA5;
            }
            std::fs::write(&path, broken).expect("write");
            let case = format!("{name}, packet {index}");
            let missing = assert_lost_hevc_pictures_are_damage(&path, &whole.shown, &case);
            incomplete += usize::from(missing > 0);
            lost = lost.max(missing);
        }
        if !in_transport_stream {
            for index in [20, 59] {
                let (position, ..) = packet_positions(&source)[index];
                let mut broken = data.clone();
                broken[position + 1] = 0xff;
                std::fs::write(&path, broken).expect("write");
                let case = format!("{name}, the unit length of packet {index}");
                let missing = assert_lost_hevc_pictures_are_damage(&path, &whole.shown, &case);
                assert!(missing > 0, "{case}");
            }
        }
        assert!(incomplete > 50, "{name}: {incomplete}");
        assert!(lost > 5, "{name}: {lost}");
    }
}

fn without_its_start(path: &Path, packets: usize) -> PathBuf {
    use alpha2_container::{ContainerWriter as _, Mp4Flavor, Mp4Writer};

    let mut reader = alpha2_container::open(path).expect("opens");
    let track = reader.tracks()[0].clone();
    let output = output_path("without-its-start");
    let file = std::fs::File::create_new(&output).expect("file");
    let mut writer = Box::new(Mp4Writer::create(file, Mp4Flavor::Mp4));
    let written = writer.add_track(&track).expect("track");
    for _ in 0..packets {
        reader.next_packet(track.id).expect("packet");
    }
    while let Some(mut packet) = reader.next_packet(track.id).expect("packet") {
        packet.track = written;
        writer.write(packet).expect("write");
    }
    writer.finish().expect("finish");
    output
}

fn assert_nothing_is_missing(path: &Path, open: impl Fn(&Path) -> NativeExportDecoder) {
    let case = path.display();
    let cancel = CancelToken::default();
    let mut decoder = open(path);
    decoder.set_decode_policy(DecodePolicy::Tolerant);
    let mut shown = Vec::new();
    while let Some(time) = decoder.peek_video_pts(&cancel).expect("a time") {
        shown.push(time);
        decoder.decode_video_next(&cancel).expect("a picture");
    }
    let records = &decoder.decode_diagnostics().corrupt_packets;
    assert!(records.is_empty(), "{case}: {records:?}");
    let mut decoder = open(path);
    decoder.set_decode_policy(DecodePolicy::Tolerant);
    for (index, time) in shown.iter().enumerate().rev().step_by(3) {
        let request = DecodeRequest {
            source: alpha2_media::SourceId::new("whole").expect("source ID"),
            time: *time,
            kind: alpha2_media::DecodeRequestKind::Seek,
            generation: 1,
        };
        let sought = decoder.seek_video(request, &cancel).expect("seek");
        assert_eq!(sought.pts(), *time, "{case}");
        for next in shown.iter().skip(index + 1).take(20) {
            let frame = decoder.decode_video_next(&cancel).expect("a picture");
            assert_eq!(frame.map(|frame| frame.pts()), Some(*next), "{case}");
        }
    }
    let records = &decoder.decode_diagnostics().corrupt_packets;
    assert!(records.is_empty(), "{case}: {records:?}");
}

fn whole_hevc_files() -> Vec<PathBuf> {
    [
        "hevc-open-gop.mp4",
        "hevc-open-gop.ts",
        "hevc-open-gop-trimmed.mp4",
        "hevc-two-parts.mp4",
        "hevc-two-parts-crop-in-band.mp4",
        "hevc-alpha.mov",
        "hevc-main10-hlg.mp4",
        "hevc-main10-padded.mp4",
        "hevc-padded.mp4",
        "hevc-topleft.mp4",
    ]
    .map(corpus)
    .to_vec()
}

#[test]
fn an_hevc_file_that_starts_within_a_group_of_pictures_is_whole() {
    let path = without_its_start(&corpus("hevc-open-gop.mp4"), 5);
    let pictures = pictures_of(&path, DecodePolicy::Strict);
    assert_eq!(pictures.failed, None);
    assert_eq!(pictures.shown.len(), 45);
}

#[test]
fn whole_hevc_files_miss_no_picture() {
    for path in whole_hevc_files() {
        for threads in [1, 4] {
            assert_nothing_is_missing(&path, |path| {
                NativeExportDecoder::open_with_threads(path, threads).expect("decoder")
            });
        }
    }
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
#[test]
fn whole_hevc_files_miss_no_picture_in_hardware() {
    let Some(context) = hardware_decode_context() else {
        return;
    };
    let in_hardware = |path: &Path| open_hardware_decoder(path.to_path_buf(), &context);
    let is_decoded = |path: &PathBuf| {
        let Ok(mut decoder) = in_hardware(path) else {
            return false;
        };
        loop {
            match decoder.decode_video_next(&CancelToken::default()) {
                Ok(Some(_)) => {}
                Ok(None) => break true,
                Err(DecodeError::Unsupported(_)) => break false,
                Err(error) => panic!("{}: {error}", path.display()),
            }
        }
    };
    let decoded = whole_hevc_files()
        .into_iter()
        .filter(is_decoded)
        .inspect(|path| {
            assert_nothing_is_missing(path, |path| in_hardware(path).expect("opens again"));
        })
        .collect::<Vec<_>>();
    eprintln!("followed in hardware: {decoded:?}");
}
