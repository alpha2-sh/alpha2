use alpha2_media::CancelToken;
use alpha2_test_support::corpus;
use serde_json::Value;

use super::*;

fn probe(name: &str) -> MediaProbe {
    probe_file(&corpus(name), false, &CancelToken::default())
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn shown(probe: &MediaProbe) -> Option<(u32, u32)> {
    let video = probe.fingerprint.streams.as_ref()?.video.as_ref()?;
    Some((video.width, video.height))
}

fn measured_rate(probe: &MediaProbe) -> Option<FrameRate> {
    probe
        .fingerprint
        .streams
        .as_ref()?
        .video
        .as_ref()?
        .frame_rate
}

#[test]
fn the_probe_records_what_the_evidence_corpus_pins() {
    let cases: Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/cases/media-evidence-corpus.json"),
        )
        .expect("corpus"),
    )
    .expect("JSON");
    for case in cases["files"].as_array().expect("files") {
        let name = case["file"].as_str().expect("file");
        let probed = probe_file(&corpus(name), false, &CancelToken::default());
        if Path::new(name)
            .extension()
            .is_some_and(|extension| extension == "ts")
        {
            assert!(
                matches!(probed, Err(ProbeError::Unsupported(_))),
                "{name}: {probed:?}"
            );
            continue;
        }
        let probed = probed.unwrap_or_else(|error| panic!("{name}: {error}"));
        let pinned = case["streams"]["video"]["frame_rate"]
            .as_object()
            .map(|rate| {
                FrameRate::new(
                    u32::try_from(rate["num"].as_u64().expect("num")).expect("u32"),
                    u32::try_from(rate["den"].as_u64().expect("den")).expect("u32"),
                )
                .expect("rate")
            });
        assert_eq!(measured_rate(&probed), pinned, "{name}: frame rate");
        let fingerprint = &probed.fingerprint;
        assert_eq!(
            [fingerprint.start_ticks, fingerprint.duration_ticks]
                .map(|at| at.map(alpha2_time::MediaTime::ticks)),
            [&case["start_ticks"], &case["duration_ticks"]].map(Value::as_i64),
            "{name}: start and duration"
        );
        let size = case["streams"]["video"].as_object().map(|size| {
            (
                u32::try_from(size["width"].as_u64().expect("width")).expect("u32"),
                u32::try_from(size["height"].as_u64().expect("height")).expect("u32"),
            )
        });
        assert_eq!(shown(&probed), size, "{name}: size");
        let color: Option<ColorMetadata> =
            serde_json::from_value(case["color"].clone()).expect("color");
        let is_png = |track: &TrackFacts| track.codec == "png ";
        if !probed.tracks.iter().any(is_png) {
            assert_eq!(probed.fingerprint.color, color, "{name}: color");
        }
        let sound = |audio: Option<AudioStreamShape>| MediaFingerprint {
            streams: Some(StreamTopology { video: None, audio }),
            ..MediaFingerprint::default()
        };
        let pinned = case["streams"]["audio"].as_object().map(|audio| {
            let number = |key: &str| u32::try_from(audio[key].as_u64().expect(key)).expect("u32");
            AudioStreamShape::new(number("channels"), number("sample_rate"))
        });
        let streams = probed.fingerprint.streams.as_ref();
        let found = streams.and_then(|streams| streams.audio.clone());
        let is_aac = |track: &TrackFacts| track.codec == "aac";
        if found != pinned && probed.tracks.iter().any(is_aac) {
            assert_eq!(
                alpha2_assets::compare(&sound(pinned), &sound(found)),
                alpha2_assets::FingerprintMatch::Consistent,
                "{name}: sound"
            );
        } else {
            assert_eq!(found, pinned, "{name}: sound");
        }
    }
}

#[test]
fn a_rotated_anamorphic_stream_has_its_displayed_size() {
    for (name, size) in [
        ("sar-16-15.mp4", (64, 48)),
        ("sar-16-15-rotation.mp4", (48, 64)),
        ("rotation.mp4", (48, 64)),
        ("h264-bt709-vui-sar.mp4", (171, 96)),
    ] {
        assert_eq!(shown(&probe(name)), Some(size), "{name}");
    }
    let turned = probe("sar-16-15-rotation.mp4");
    let video = turned.tracks[0].video.as_ref().expect("video");
    assert_eq!((video.coded_width, video.coded_height), (60, 48));
    assert_eq!(video.rotation, 270);
    assert_eq!(video.sample_aspect_ratio, Some(Ratio { num: 16, den: 15 }));
}

#[test]
fn a_still_has_its_size_and_nothing_else() {
    let mut names = (1..=8)
        .map(|value| format!("exif-orientation-{value}.jpg"))
        .collect::<Vec<_>>();
    names.extend([
        "parity-image.png".into(),
        "webp-lossy-alpha-37x20.webp".into(),
    ]);
    for name in names {
        let still = probe(&name);
        let size = match name.as_str() {
            "parity-image.png" => (96, 64),
            "webp-lossy-alpha-37x20.webp" => (37, 20),
            _ => (64, 48),
        };
        assert_eq!(still.kind, ProbedKind::Image, "{name}");
        assert_eq!(
            still.tracks[0].video.as_ref().map(|video| video.alpha),
            Some(name.contains("alpha")),
            "{name}"
        );
        assert_eq!(
            still.fingerprint.streams,
            Some(StreamTopology {
                video: Some(VideoStreamShape::new(size.0, size.1, None)),
                audio: None,
            }),
            "{name}"
        );
        assert_eq!(still.fingerprint.duration_ticks, None, "{name}");
        assert_eq!(still.fingerprint.color, None, "{name}");
        assert_eq!(still.fingerprint.content_sha256, None, "{name}");
        assert!(still.fingerprint.byte_length.is_some(), "{name}");
        assert!(!still.has_audio && still.audio_streams.is_empty(), "{name}");
    }
}

#[test]
fn the_hash_is_the_files_sha256_and_a_cancel_stops_it() {
    let path = corpus("parity-image.png");
    let hashed = probe_file(&path, true, &CancelToken::default()).expect("probe");
    assert_eq!(
        hashed.fingerprint.content_sha256.as_deref(),
        Some("d1275efe63eb27c67ad5fdfcd7b0c56d096579371c1e02708061d1764cea17fe")
    );
    let cancelled = CancelToken::default();
    cancelled.cancel();
    assert_eq!(sha256(&path, &cancelled), Err(ProbeError::Cancelled));
    assert_eq!(
        probe_file(&corpus("vfr.mp4"), false, &cancelled),
        Err(ProbeError::Cancelled)
    );
}

#[test]
fn the_facts_list_bit_depth_color_and_the_nominal_rate() {
    let hdr = probe("hevc-main10-hlg.mp4");
    let video = hdr.tracks[0].video.as_ref().expect("video");
    assert_eq!(hdr.tracks[0].codec, "hevc");
    assert_eq!(video.bit_depth, Some(10));
    assert_eq!(video.color, hdr.fingerprint.color);
    assert!(video.color.is_some());
    assert_eq!(video.nominal_frame_rate, FrameRate::new(30, 1).ok());
    assert_eq!(
        probe("h264-bt709-copy.mp4").tracks[0]
            .video
            .as_ref()
            .expect("video")
            .bit_depth,
        Some(8)
    );
    assert_eq!(
        probe("h264-high10.mp4").tracks[0]
            .video
            .as_ref()
            .expect("video")
            .bit_depth,
        Some(10)
    );

    let variable = probe("vfr.mp4");
    assert_eq!(
        variable.tracks[0]
            .video
            .as_ref()
            .expect("video")
            .nominal_frame_rate,
        None
    );
    assert_eq!(measured_rate(&variable), FrameRate::new(12, 1).ok());
}

#[test]
fn facts_left_to_the_packets_are_those_of_a_file_that_lists_them() {
    for codec in ["h264", "hevc"] {
        let complete = probe(&format!("{codec}-full-range.mp4"));
        let stripped = probe(&format!("{codec}-full-range-sets-in-band.mp4"));
        assert_eq!(stripped.tracks, complete.tracks, "{codec}");
        let evidence = |probe: &MediaProbe| MediaFingerprint {
            byte_length: None,
            modified_ms: None,
            ..probe.fingerprint.clone()
        };
        assert_eq!(evidence(&stripped), evidence(&complete), "{codec}");
        let video = complete.tracks[0].video.clone().expect("pictures");
        assert_eq!(video.bit_depth, Some(if codec == "h264" { 8 } else { 10 }));
        assert_eq!(video.sample_aspect_ratio, Some(Ratio { num: 4, den: 3 }));
        let color = video.color.expect("a color");
        assert_eq!(color.range, alpha2_media::ColorRange::Full, "{codec}");
        let path = corpus(&format!("{codec}-full-range-sets-in-band.mp4"));
        let shape = opaque_picture(&path, &CancelToken::default()).expect("opaque");
        assert_eq!((shape.size, shape.pixel_aspect), ((320, 180), (4, 3)));
    }
}

#[test]
fn facts_are_those_of_the_sequence_the_pictures_use() {
    for name in ["h264-two-sps.mp4", "hevc-two-sps.mp4"] {
        let video = probe(name).tracks[0].video.clone().expect("pictures");
        assert_eq!((video.coded_width, video.coded_height), (128, 90), "{name}");
        assert_eq!(video.sample_aspect_ratio, Some(Ratio { num: 4, den: 3 }));
        let color = video.color.expect("a color");
        assert_eq!(color.range, alpha2_media::ColorRange::Full, "{name}");
        let shape = opaque_picture(&corpus(name), &CancelToken::default()).expect("opaque");
        assert_eq!((shape.size, shape.pixel_aspect), ((128, 90), (4, 3)));
    }
}

#[test]
fn audio_streams_are_listed_with_the_default_and_the_kind_follows_the_tracks() {
    let two = probe("audio-two-streams.mov");
    assert_eq!(two.kind, ProbedKind::Audio);
    assert!(two.has_audio);
    assert_eq!(two.audio_streams.len(), 2);
    assert_eq!(
        two.audio_streams
            .iter()
            .filter(|stream| stream.default)
            .count(),
        1
    );
    let value = serde_json::to_value(&two).expect("JSON");
    assert_eq!(value["kind"], "audio");
    assert_eq!(value["hasAudio"], true);
    assert!(value["audioStreams"][0]["channels"].as_u64().is_some());
    assert!(
        value["fingerprint"]["streams"]["audio"]["sample_rate"]
            .as_u64()
            .is_some()
    );
    assert_eq!(probe("video-only.mp4").kind, ProbedKind::Video);
    assert!(!probe("video-only.mp4").has_audio);
}

#[test]
fn audio_no_host_decodes_is_listed_but_not_in_the_fingerprint() {
    let undecodable = probe("audio-undecodable.mp4");
    assert!(!undecodable.has_audio);
    assert_eq!(
        undecodable
            .fingerprint
            .streams
            .as_ref()
            .and_then(|streams| streams.audio.as_ref()),
        None
    );
    assert_eq!(undecodable.audio_streams.len(), 1);
    assert!(!undecodable.audio_streams[0].default);
}

#[test]
fn a_missing_or_unread_file_says_why() {
    let cancel = CancelToken::default();
    assert_eq!(
        probe_file(Path::new("/nonexistent/alpha2/clip.mp4"), false, &cancel),
        Err(ProbeError::Missing)
    );
    assert!(matches!(
        probe_file(&corpus("odd-dimensions.avi"), false, &cancel),
        Err(ProbeError::Unsupported(_))
    ));
    assert!(matches!(
        probe_file(&corpus("MANIFEST.md"), false, &cancel),
        Err(ProbeError::Unsupported(_))
    ));
}

#[cfg(target_os = "linux")]
fn peak_resident_growth(work: impl FnOnce()) -> u64 {
    let peak = || {
        std::fs::read_to_string("/proc/self/status")
            .expect("status")
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|value| {
                value
                    .trim()
                    .trim_end_matches("kB")
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .expect("VmHWM")
            * 1024
    };
    std::fs::write("/proc/self/clear_refs", "5").expect("reset the peak");
    let before = peak();
    work();
    peak().saturating_sub(before)
}

#[cfg(target_os = "linux")]
#[test]
fn a_still_with_a_gigabyte_of_trailing_bytes_is_probed_and_opened_from_a_bounded_read() {
    let dir = std::env::temp_dir().join(format!("alpha2-still-bound-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("padded.png");
    std::fs::copy(corpus("parity-image.png"), &path).expect("copy");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .set_len(1 << 30)
        .expect("sparse length");
    let probed = peak_resident_growth(|| {
        let _ = probe_file(&path, false, &CancelToken::default());
    });
    let opened = peak_resident_growth(|| {
        let _ = crate::stills::StillStream::open(&path);
    });
    let _ = std::fs::remove_dir_all(&dir);
    let bound = 64 << 20;
    assert!(
        probed < bound && opened < bound,
        "peak resident growth: probe {} MiB, open {} MiB",
        probed >> 20,
        opened >> 20
    );
}

fn sparse_png(name: &str, length: u64) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("alpha2-still-cap-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("padded.png");
    std::fs::copy(corpus("parity-image.png"), &path).expect("copy");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .set_len(length)
        .expect("sparse length");
    path
}

#[test]
fn a_still_at_the_cap_passes_the_length_check() {
    use crate::stills::probe_still_file;
    use alpha2_media::stills::{MAX_STILL_FILE_BYTES, StillFormat};
    let path = sparse_png("at", MAX_STILL_FILE_BYTES);
    let probed = probe_file(&path, false, &CancelToken::default());
    let direct = probe_still_file(&mut File::open(&path).expect("open"));
    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    let expected = probe("parity-image.png");
    assert_eq!(shown(&probed.expect("probe")), shown(&expected));
    assert_eq!(direct.expect("probe").format, StillFormat::Png);
}

#[test]
fn a_still_one_byte_over_the_cap_is_refused_as_unsupported() {
    use crate::stills::{StillStream, probe_still_file};
    use alpha2_media::stills::MAX_STILL_FILE_BYTES;
    let path = sparse_png("over", MAX_STILL_FILE_BYTES + 1);
    let probed = probe_file(&path, false, &CancelToken::default());
    let direct = probe_still_file(&mut File::open(&path).expect("open"));
    let opened = StillStream::open(&path).map(|_| ());
    let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    assert!(
        matches!(probed, Err(ProbeError::Unsupported(_))),
        "{probed:?}"
    );
    assert!(
        matches!(direct, Err(DecodeError::Unsupported(_))),
        "{direct:?}"
    );
    assert!(
        matches!(opened, Err(DecodeError::Unsupported(_))),
        "{opened:?}"
    );
}

#[test]
fn a_failed_read_is_an_unreadable_file() {
    for (name, still) in [
        ("audio-adts.aac", false),
        ("audio-mp3-mpeg2-id3v1.mp3", false),
        ("h264-bt709-copy.mp4", false),
        ("exif-orientation-6.jpg", true),
    ] {
        let bytes = std::fs::read(corpus(name)).expect("corpus file");
        let mut failures = 0;
        for part in 0..32 {
            let at = bytes.len() as u64 * part / 32;
            let (source, failed) = alpha2_test_support::FailsOnce::at(at, bytes.clone());
            let probed = probe_source(source, still, &CancelToken::default());
            if failed.load(std::sync::atomic::Ordering::Relaxed) {
                assert!(
                    matches!(&probed, Err(ProbeError::Unreadable(_))),
                    "{name}: {probed:?}"
                );
                failures += 1;
            } else {
                assert_eq!(probed.expect(name).tracks, probe(name).tracks, "{name}");
            }
        }
        assert!(failures > 0, "{name}");
    }
}

#[test]
fn a_still_is_an_opaque_picture_only_when_its_headers_say_so() {
    let cancel = CancelToken::default();
    let shape = |name: &str| opaque_picture(&corpus(name), &cancel).map(|picture| picture.size);
    assert_eq!(shape("exif-orientation-6.jpg"), Some((64, 48)));
    assert_eq!(shape("parity-image.png"), Some((96, 64)));
    assert_eq!(shape("webp-lossy-alpha-37x20.webp"), None);
}

#[test]
fn a_file_without_pictures_or_sound_is_evidence_and_no_media() {
    let mut bytes = std::fs::read(corpus("video-only.mp4")).expect("corpus");
    for at in 0..bytes.len() - 4 {
        if &bytes[at..at + 4] == b"vide" {
            bytes[at..at + 4].copy_from_slice(b"meta");
        }
    }
    let path = std::env::temp_dir().join(format!("alpha2-no-media-{}.mp4", std::process::id()));
    std::fs::write(&path, bytes).expect("fixture");
    let cancel = CancelToken::default();
    let found = file_evidence(&path, false, &cancel);
    let refused = probe_file(&path, false, &cancel);
    std::fs::remove_file(&path).expect("removed");
    assert_eq!(
        found.expect("evidence").fingerprint.streams,
        Some(StreamTopology::default())
    );
    assert_eq!(
        refused,
        Err(ProbeError::Unsupported(
            "the file has no video or audio track".into()
        ))
    );
}
