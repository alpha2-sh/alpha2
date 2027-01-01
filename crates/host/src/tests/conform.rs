use super::requests::{SERVE_CHILD, ServeChild};
use super::*;

const SLOW_HASH: &[(&str, &str)] = &[("ALPHA2_TEST_HASH_CHUNK_DELAY_MS", "50")];
const SLOW_HASH_MIB: u32 = 64;

fn slowly_hashed_wav(directory: &Path) -> PathBuf {
    let path = directory.join("long.wav");
    let data = SLOW_HASH_MIB << 20;
    write_float_wav(&path, 48_000, &[]);
    let mut header = std::fs::read(&path).expect("header");
    header[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    header[40..44].copy_from_slice(&data.to_le_bytes());
    std::fs::write(&path, &header).expect("header");
    std::fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_len(44 + u64::from(data)))
        .expect("length");
    path
}

fn conform_request(id: &str, tone: &Path, content_sha256: &str) -> String {
    let mut project = image_and_tone_project(alpha2_time::TICKS_PER_SECOND, 48_000);
    project["sources"][1]["fingerprint"] = json!({"content_sha256": content_sha256});
    json!({
        "protocolVersion": 2, "requestId": id, "operation": "conform", "project": project,
        "assets": {"image": corpus("cross_topology_parity.png"), "tone": tone},
    })
    .to_string()
}

#[test]
fn a_host_hashes_an_unchanged_original_once() {
    use std::io::{Seek, SeekFrom, Write};

    let directory = scratch_directory("hashed-once");
    let path = slowly_hashed_wav(&directory);
    let recorded = sha256_hex(&path);
    std::thread::sleep(Duration::from_millis(3_100));
    let mut serving = ServeChild::start(SERVE_CHILD, SLOW_HASH);
    assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
    let mut conform = |id: &str| {
        let started = Instant::now();
        serving.write(&conform_request(id, &path, &recorded));
        let answer = serving.message(Duration::from_secs(60));
        (
            answer["result"]["report"]["ready"].clone(),
            started.elapsed(),
        )
    };
    let (first, second) = (conform("first"), conform("second"));
    std::fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|mut file| {
            file.seek(SeekFrom::Start(44))?;
            file.write_all(&[1; 64])
        })
        .expect("rewrite");
    let changed = conform("changed");
    assert_eq!(serving.finish(), Some(0));
    assert_eq!(
        (first.0, second.0, changed.0),
        (json!(true), json!(true), json!(false))
    );
    assert!(first.1 > Duration::from_secs(3), "{:?}", first.1);
    assert!(second.1 < Duration::from_secs(1), "{:?}", second.1);
}

fn sound_export_request(id: &str, tone: &Path, content_sha256: &str) -> String {
    let mut request: Value =
        serde_json::from_str(&conform_request(id, tone, content_sha256)).expect("request");
    request["operation"] = json!("export");
    request["includeVideo"] = json!(false);
    request["startTicks"] = json!(0);
    request["endTicks"] = json!(alpha2_time::TICKS_PER_SECOND);
    request["frameRate"] = json!({"num": 30, "den": 1});
    request["output"] = json!(tone.with_file_name("mix.wav"));
    request.to_string()
}

#[test]
fn a_cancel_stops_the_hash_of_a_local_original() {
    let directory = scratch_directory("cancel-hash");
    let path = slowly_hashed_wav(&directory);
    let mut serving = ServeChild::start(SERVE_CHILD, SLOW_HASH);
    assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
    let wrong_hash = "0".repeat(64);
    for request in [conform_request, sound_export_request] {
        serving.write(&request("read", &path, &wrong_hash));
        std::thread::sleep(Duration::from_millis(300));
        let cancelled = Instant::now();
        serving.write(
            &json!({
                "protocolVersion": 2, "requestId": "stop", "operation": "cancel", "target": "read"
            })
            .to_string(),
        );
        let stop = serving.message(Duration::from_secs(30));
        assert_eq!(stop["result"]["state"], "running", "{stop}");
        let answer = serving.message(Duration::from_secs(60));
        let took = cancelled.elapsed();
        assert_eq!(answer["error"]["code"], "CANCELLED", "{answer}");
        assert!(took < Duration::from_secs(1), "answered after {took:?}");
    }
    serving.write(&sound_export_request("whole", &path, &wrong_hash));
    let answer = serving.message(Duration::from_secs(60));
    assert_eq!(answer["error"]["code"], "CONFORM_FAILED", "{answer}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
#[allow(clippy::too_many_lines)]
fn media_is_resolved_hashed_and_selected_before_anything_renders() {
    use alpha2_assets::{MediaPurpose, OriginalState, Selection};
    let clip = corpus("parity-rgb.mov");
    let hash = sha256_hex(&clip);

    let resolved = resolve(
        &conform_project(&json!({"content_sha256": hash})),
        &[("video", clip.clone())],
        &[],
        MediaPurpose::ExportOriginal,
    );
    assert!(resolved.report.ready, "{:?}", resolved.report);
    assert_eq!(
        resolved.catalog.assets.len(),
        1,
        "unused sources are not probed"
    );
    let OriginalState::Online { fingerprint } = &resolved.catalog.assets[0].original else {
        panic!("online: {:?}", resolved.catalog.assets[0].original);
    };
    assert_eq!(fingerprint.content_sha256.as_deref(), Some(hash.as_str()));
    let video = fingerprint
        .streams
        .as_ref()
        .and_then(|streams| streams.video.as_ref())
        .expect("video stream");
    assert_eq!((video.width, video.height), (96, 64));
    assert_eq!(fingerprint.duration_ticks, Some(MediaTime(120_000)));
    assert_eq!(resolved.paths.get("video"), Some(&clip.clone().into()));

    let unhashed = resolve(
        &conform_project(&json!({})),
        &[("video", clip.clone())],
        &[],
        MediaPurpose::ExportOriginal,
    );
    let OriginalState::Online { fingerprint } = &unhashed.catalog.assets[0].original else {
        panic!("online");
    };
    assert_eq!(fingerprint.content_sha256, None);

    let other = conform_project(&json!({"content_sha256": "0".repeat(64)}));
    assert!(
        resolve(
            &other,
            &[("video", clip.clone())],
            &[],
            MediaPurpose::Preview
        )
        .report
        .ready
    );
    let refused = resolve(
        &other,
        &[("video", clip.clone())],
        &[],
        MediaPurpose::ExportOriginal,
    );
    assert!(!refused.report.ready);
    assert!(
        crate::assets::blocking_summary(&refused.report)
            .contains("video: fingerprint mismatch (content)"),
        "{}",
        crate::assets::blocking_summary(&refused.report)
    );

    let gone = PathBuf::from("/nonexistent/alpha2/video.mov");
    let recorded = conform_project(&json!({}));
    let preview = resolve(
        &recorded,
        &[("video", gone.clone())],
        &[("video", clip.clone())],
        MediaPurpose::Preview,
    );
    assert!(preview.report.ready);
    assert_eq!(
        preview.report.sources[0].selection,
        Selection::Proxy {
            id: "video#proxy0".into()
        }
    );
    assert_eq!(preview.paths.get("video"), Some(&clip.clone().into()));
    let original = resolve(
        &recorded,
        &[("video", gone.clone())],
        &[("video", clip.clone())],
        MediaPurpose::ExportOriginal,
    );
    assert!(!original.report.ready);
    assert_eq!(
        original.report.sources[0].usable_proxy.as_deref(),
        Some("video#proxy0")
    );
    assert!(
        original.paths.is_empty(),
        "nothing is read in place of an original"
    );

    let unsupported = resolve(
        &recorded,
        &[("video", corpus("MANIFEST.md"))],
        &[],
        MediaPurpose::Preview,
    );
    assert!(matches!(
        unsupported.catalog.assets[0].original,
        OriginalState::Unsupported { .. }
    ));
    assert!(!unsupported.report.ready);
    let missing = resolve(&recorded, &[], &[], MediaPurpose::Preview);
    assert!(
        crate::assets::blocking_summary(&missing.report).ends_with("video: missing"),
        "{}",
        crate::assets::blocking_summary(&missing.report)
    );
}

/// A JPEG's Exif `Orientation` and a mirroring, turning display matrix both swap the stored
/// size's sides, as a browser reports them.
#[test]
fn a_fingerprint_records_the_size_a_picture_is_shown_at() {
    use crate::assets::{HardwareVideoDecode, fingerprint};
    for (name, still, shown) in [
        ("exif-orientation-1.jpg", true, (64, 48)),
        ("exif-orientation-6.jpg", true, (64, 48)),
        ("exif-orientation-7.jpg", true, (64, 48)),
        ("h264-bt709-hflip.mp4", false, (128, 96)),
        ("h264-bt709-transverse.mp4", false, (96, 128)),
        // 128x96 of 4:3 pixels, declared by `pasp` or only in the SPS VUI, is widened as a browser
        // demuxer widens it.
        ("h264-bt709-pasp.mp4", false, (171, 96)),
        ("h264-bt709-vui-sar.ts", false, (171, 96)),
        ("h264-bt709-vui-sar.mp4", false, (171, 96)),
    ] {
        let found = fingerprint(&corpus(name), false, still, &HardwareVideoDecode::None)
            .unwrap_or_else(|reason| panic!("{name}: {reason}"));
        let video = found.streams.and_then(|streams| streams.video);
        assert_eq!(
            video.map(|video| (video.width, video.height)),
            Some(shown),
            "{name}"
        );
    }
}

/// Streams are found by stream index, not by their place among audio and video streams, so a
/// leading subtitle does not hide the audio at `streams[2]`.
#[test]
fn a_fingerprint_records_the_streams_a_reader_plays() {
    use crate::assets::{HardwareVideoDecode, fingerprint};
    for (name, video, audio) in [
        ("subtitle-first.mkv", true, true),
        ("audio-undecodable.mp4", true, false),
        ("cover-art.m4a", false, true),
    ] {
        let found = fingerprint(&corpus(name), false, false, &HardwareVideoDecode::None)
            .unwrap_or_else(|reason| panic!("{name}: {reason}"));
        let streams = found.streams.expect("streams");
        assert_eq!(
            (streams.video.is_some(), streams.audio.is_some()),
            (video, audio),
            "{name}"
        );
    }
}

#[test]
fn a_video_of_a_codec_off_the_decoder_list_conforms_as_unsupported_naming_its_decoder() {
    use crate::assets::{HardwareVideoDecode, fingerprint};
    // The FFV1 stream relabelled as Cinepak, which the runtime has and the list leaves out.
    let mut avi = std::fs::read(corpus("odd-dimensions.avi")).expect("corpus AVI");
    for at in 0..avi.len() - 4 {
        if &avi[at..at + 4] == b"FFV1" {
            avi[at..at + 4].copy_from_slice(b"cvid");
        }
    }
    let directory = scratch_directory("cinepak");
    let path = directory.join("cinepak.avi");
    std::fs::write(&path, &avi).expect("fixture");
    let reason = fingerprint(&path, false, false, &HardwareVideoDecode::None)
        .expect_err("an unlisted decoder is refused");
    assert!(reason.contains("cinepak"), "{reason}");
}

/// A 4:3 picture of 4:3 pixels shows 16:9, so it is no proxy of a 4:3 picture of square pixels.
#[test]
fn a_proxy_shows_the_shape_its_original_shows() {
    use alpha2_assets::{MediaPurpose, Selection};
    let proxied = |original: &str, proxy: &str| {
        let resolved = resolve(
            &conform_project(&json!({})),
            &[("video", corpus(original))],
            &[("video", corpus(proxy))],
            MediaPurpose::ExportProxy,
        );
        let source = &resolved.report.sources[0];
        (
            source.selection.clone(),
            serde_json::to_value(&source.issues).expect("issues"),
        )
    };
    // A transport stream starts at 1.47 s, which no MP4 proxy starting at zero stands in for.
    let (selection, issues) = proxied("h264-bt709-level.mp4", "h264-bt709-pasp.mp4");
    assert_eq!(selection, Selection::Original, "{issues}");
    let problem = issues
        .as_array()
        .and_then(|issues| issues.iter().find(|issue| issue["kind"] == "proxy"))
        .map(|issue| issue["problem"].clone());
    assert_eq!(
        problem,
        Some(json!({"kind": "invalid", "reasons": ["aspect"]})),
        "{issues}"
    );
    let (selection, issues) = proxied("h264-bt709-pasp.mp4", "h264-bt709-vui-sar.mp4");
    assert_eq!(
        selection,
        Selection::Proxy {
            id: "video#proxy0".into()
        },
        "{issues}"
    );
}

#[test]
fn conform_reads_av1_without_a_hardware_session() {
    // The pinned SDK decodes AV1 in software with libdav1d.
    use crate::assets::{HardwareVideoDecode, fingerprint};
    use alpha2_assets::{MediaPurpose, OriginalState};
    let av1 = corpus("av1.mp4");
    for hardware in [
        HardwareVideoDecode::None,
        HardwareVideoDecode::Codecs(vec!["h264", "hevc"]),
        HardwareVideoDecode::Codecs(vec!["h264", "av1"]),
        HardwareVideoDecode::PerStream,
    ] {
        let found = fingerprint(&av1, false, false, &hardware).expect("AV1 decodes in software");
        let video = found.streams.and_then(|streams| streams.video);
        assert_eq!(
            video.map(|video| (video.width, video.height)),
            Some((64, 48))
        );
    }
    let software = resolve(
        &conform_project(&Value::Null),
        &[("video", av1)],
        &[],
        MediaPurpose::ExportOriginal,
    );
    assert!(
        !matches!(
            &software.catalog.assets[0].original,
            OriginalState::Unsupported { .. }
        ),
        "{:?}",
        software.catalog.assets[0].original
    );
}

#[test]
fn a_panic_handling_a_request_fails_that_request_and_the_host_answers_the_next() {
    // Unwinding out of the serve loop would end a resident host without an answer.
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("panic");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let clip = corpus("parity-rgb.mov");
    let conform = || {
        parse_request(
            &json!({
                "protocolVersion": 2, "requestId": "conform", "operation": "conform",
                "project": conform_project(&json!({})),
                "assets": {"video": clip}
            })
            .to_string(),
        )
        .expect("conform request")
    };
    let export = |output: &Path| {
        parse_request(
            &json!({
                "protocolVersion": 2, "requestId": "export", "operation": "export",
                "project": conform_project(&json!({})),
                "assets": {"video": clip},
                "startTicks": 0, "endTicks": 30_000,
                "frameRate": {"num": 12, "den": 1},
                "videoCodec": "mpeg4-part2",
                "output": output
            })
            .to_string(),
        )
        .expect("export request")
    };
    crate::host::PANIC_IN_CONFORM.set(true);
    let error = host
        .handle(conform(), &mut |_| Ok(()))
        .expect_err("the conform panics");
    assert_eq!(error.code, "INTERNAL");
    assert!(
        error.message.contains("injected conform panic"),
        "{}",
        error.message
    );
    assert!(error.failure.is_none(), "a conform is not an export");
    host.handle(conform(), &mut |_| Ok(()))
        .expect("the next conform is answered");

    let refused = directory.join("refused.mp4");
    crate::host::PANIC_IN_CONFORM.set(true);
    let error = host
        .handle(export(&refused), &mut |_| Ok(()))
        .expect_err("the export's conform panics");
    assert_eq!(error.code, "INTERNAL");
    let failure = error.failure.expect("an export failure report");
    assert_eq!(failure["code"], "DEFECT");
    assert_eq!(failure["hostCode"], "INTERNAL");
    assert_eq!(failure["phase"], "prepare");
    assert!(!refused.exists());
    let output = directory.join("after.mp4");
    host.handle(export(&output), &mut |_| Ok(()))
        .expect("the next export runs");
    assert!(output.exists());
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn an_encode_worker_that_cannot_start_fails_the_export_and_leaves_no_partial() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("encode-thread");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let clip = corpus("parity-rgb.mov");
    let export = |output: &Path| {
        parse_request(
            &json!({
                "protocolVersion": 2, "requestId": "export", "operation": "export",
                "project": conform_project(&json!({})),
                "assets": {"video": clip},
                "startTicks": 0, "endTicks": 30_000,
                "frameRate": {"num": 12, "den": 1},
                "videoCodec": "mpeg4-part2",
                "output": output
            })
            .to_string(),
        )
        .expect("export request")
    };
    let output = directory.join("out.mp4");
    crate::encode::REFUSE_ENCODE_THREAD.set(true);
    let error = host
        .handle(export(&output), &mut |_| Ok(()))
        .expect_err("the export fails");
    assert_eq!(error.code, "ENCODE_ERROR", "{}", error.message);
    assert!(
        error
            .message
            .contains("failed to start native encode worker"),
        "{}",
        error.message
    );
    assert!(error.failure.is_some());
    // The sink was dropped with the thread's closure, removing its partial, so the same output is
    // not refused as stale.
    let left = std::fs::read_dir(&directory)
        .expect("directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect::<Vec<_>>();
    assert!(left.is_empty(), "{left:?}");
    host.handle(export(&output), &mut |_| Ok(()))
        .expect("the retry exports");
    assert!(output.exists());
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn an_export_refuses_unready_media_before_any_output_and_says_what_it_read() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("conform");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let clip = corpus("parity-rgb.mov");
    let request = |media: &str, assets: Value, proxies: Value, output: &Path| {
        parse_request(
            &json!({
                "protocolVersion": 2, "requestId": "conform", "operation": "export",
                "project": conform_project(&json!({})),
                "assets": assets, "proxies": proxies, "media": media,
                "startTicks": 0, "endTicks": 120_000,
                "frameRate": {"num": 12, "den": 1},
                "videoCodec": "mpeg4-part2",
                "output": output
            })
            .to_string(),
        )
        .expect("request")
    };
    let gone = directory.join("gone.mov");
    let refused_output = directory.join("refused.mp4");
    let error = host
        .handle(
            request(
                "original",
                json!({"video": gone}),
                json!({"video": [{"path": clip}]}),
                &refused_output,
            ),
            &mut |_| Ok(()),
        )
        .expect_err("an offline original refuses an original export");
    assert_eq!(error.code, "CONFORM_FAILED");
    let details = error.details.expect("the report");
    assert_eq!(details["ready"], json!(false));
    assert_eq!(details["sources"][0]["usable_proxy"], json!("video#proxy0"));
    assert!(!refused_output.exists(), "no output is started");

    let proxied_output = directory.join("proxied.mp4");
    let result = host
        .handle(
            request(
                "proxies",
                json!({"video": gone}),
                json!({"video": [{"path": clip}]}),
                &proxied_output,
            ),
            &mut |_| Ok(()),
        )
        .expect("a proxy export reads the proxy");
    assert_eq!(
        result["media"]["video"],
        json!({"media": "proxy", "id": "video#proxy0"})
    );
    assert!(proxied_output.exists());
    let original = host
        .handle(
            request(
                "original",
                json!({"video": clip}),
                json!({}),
                &directory.join("original.mp4"),
            ),
            &mut |_| Ok(()),
        )
        .expect("an original export");
    assert_eq!(result["frames"], original["frames"]);
    assert_eq!(original["media"]["video"], json!({"media": "original"}));
    std::fs::remove_dir_all(&directory).ok();
}

fn nested_media_project(through: &str) -> Value {
    let span = json!({"start": 0, "end": 120_000});
    let vignette = json!({"id": "alpha2.effect.vignette", "version": 1});
    let (sources, compositions, clip) = match through {
        "composition-source" => (
            json!([
                {"id": "video", "locator": "asset://video", "kind": "video"},
                {"id": "card", "kind": "composition", "composition": "card-look"}
            ]),
            json!([{"id": "card-look", "nodes": [
                {"id": "video", "op": {"type": "media", "source_id": "video"}},
                {"id": "fx", "op": {"type": "effect", "input": "video", "effect": vignette}}
            ], "output": "fx"}]),
            json!({"id": "clip", "source_id": "card", "timeline_range": span, "source_range": span}),
        ),
        "group" => (
            json!([
                {"id": "still", "locator": "asset://still", "kind": "image"},
                {"id": "video", "locator": "asset://video", "kind": "video"}
            ]),
            json!([
                {"id": "look", "nodes": [
                    {"id": "clip", "op": {"type": "clip"}},
                    {"id": "inset", "op": {"type": "group", "composition": "inset", "inputs": ["clip"]}}
                ], "output": "inset"},
                {"id": "inset", "inputs": ["image"], "nodes": [
                    {"id": "in", "op": {"type": "group_input", "index": 0}},
                    {"id": "video", "op": {"type": "media", "source_id": "video"}},
                    {"id": "mix", "op": {"type": "merge", "layers": [
                        {"input": "in"},
                        {"input": "video", "opacity": {"mode": "constant", "value": 0.5}}
                    ]}}
                ], "output": "mix"}
            ]),
            json!({"id": "clip", "source_id": "still", "composition": {"id": "look"},
                "timeline_range": span, "source_range": span}),
        ),
        other => unreachable!("{other}"),
    };
    json!({
        "schema_version": 1, "id": "nested", "name": "Nested",
        "settings": {"width": 96, "height": 64, "frame_rate": {"num": 12, "den": 1}, "sample_rate": 48_000},
        "sources": sources,
        "compositions": compositions,
        "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [clip]}]}
    })
}

#[test]
fn media_only_a_group_or_composition_source_reads_is_checked_and_decoded() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("nested-media");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let video = corpus("parity-rgb.mov");
    let still = corpus("parity-image.png");
    for (through, assets) in [
        ("composition-source", json!({"video": video})),
        ("group", json!({"still": still, "video": video})),
    ] {
        let request = |assets: &Value, output: &Path| {
            parse_request(
                &json!({
                    "protocolVersion": 2, "requestId": through, "operation": "export",
                    "project": nested_media_project(through),
                    "assets": assets,
                    "startTicks": 0, "endTicks": 120_000,
                    "frameRate": {"num": 12, "den": 1},
                    "videoCodec": "mpeg4-part2",
                    "output": output
                })
                .to_string(),
            )
            .expect("request")
        };
        let mut missing = assets.clone();
        missing.as_object_mut().expect("assets").remove("video");
        let refused_output = directory.join(format!("{through}-refused.mp4"));
        let error = host
            .handle(request(&missing, &refused_output), &mut |_| Ok(()))
            .expect_err("a missing video refuses the export");
        assert_eq!(error.code, "CONFORM_FAILED", "{through}: {}", error.message);
        let details = error.details.expect("the report");
        assert!(
            details["sources"]
                .as_array()
                .expect("sources")
                .iter()
                .any(|source| source["source_id"] == "video"
                    && source["issues"][0]["kind"] == "missing"),
            "{through}: {details}"
        );
        assert!(!refused_output.exists(), "{through}: no output is started");
        let output = directory.join(format!("{through}.mp4"));
        let result = host
            .handle(request(&assets, &output), &mut |_| Ok(()))
            .unwrap_or_else(|error| panic!("{through}: {}", error.message));
        assert_eq!(result["frames"], json!(12), "{through}");
        assert_eq!(
            result["media"]["video"],
            json!({"media": "original"}),
            "{through}"
        );
    }
    std::fs::remove_dir_all(&directory).ok();
}

/// The native host records the evidence a browser records of the same bytes, as listed in
/// `tests/cases/media-evidence-corpus.json`.
#[test]
fn a_fingerprint_records_the_evidence_every_host_records() {
    use crate::assets::{HardwareVideoDecode, fingerprint};
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases/media-evidence-corpus.json");
    let corpus_cases: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("corpus")).expect("JSON");
    let files = corpus_cases["files"].as_array().expect("files");
    assert!(files.len() > 150, "{} files", files.len());
    let mut wrong = Vec::new();
    for case in files {
        let mut expected = case.as_object().expect("a file's evidence").clone();
        let name = expected.remove("file").expect("file");
        let name = name.as_str().expect("file");
        let found = match fingerprint(&corpus(name), false, false, &HardwareVideoDecode::None) {
            Ok(found) => serde_json::to_value(alpha2_model::MediaFingerprint {
                byte_length: None,
                modified_ms: None,
                ..found
            })
            .expect("evidence"),
            Err(reason) => json!(reason),
        };
        if found != Value::Object(expected) {
            wrong.push(format!("{name}: {found}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_host_names_the_same_default_track() {
    use alpha2_container::TrackKind;
    let cases: Value = serde_json::from_str(include_str!(
        "../../../../tests/cases/media-evidence-corpus.json"
    ))
    .expect("JSON");
    for case in cases["default_tracks"].as_array().expect("default tracks") {
        let name = case["file"].as_str().expect("file");
        let expected = ["video", "audio"].map(|kind| case[kind].as_u64());

        let desktop = alpha2_native::probe(corpus(name)).expect(name);
        let pictures = desktop
            .streams
            .iter()
            .filter(|stream| stream.kind == alpha2_media::StreamKind::Video)
            .position(|stream| Some(stream.index) == desktop.selected_video);
        let sound = desktop.selected_audio_ordinal();
        assert_eq!(
            [pictures.map(|at| at as u64), sound.map(u64::from)],
            expected,
            "{name}: desktop"
        );

        let reader = alpha2_container::open(&corpus(name)).expect(name);
        let ordinal = |kind: TrackKind, index: usize| {
            reader.tracks()[..index]
                .iter()
                .filter(|track| track.kind == kind)
                .count() as u64
        };
        assert_eq!(
            [
                reader
                    .default_video()
                    .map(|index| ordinal(TrackKind::Video, index)),
                reader
                    .default_audio()
                    .map(|index| ordinal(TrackKind::Audio, index)),
            ],
            expected,
            "{name}: phone"
        );
    }
}

#[test]
fn the_mobile_probe_agrees_with_the_hosts() {
    use crate::assets::{HardwareVideoDecode, fingerprint};
    use alpha2_assets::{FingerprintMatch, compare};
    use alpha2_host_media::probe::{ProbedKind, probe_file};
    let directory = alpha2_test_support::corpus("");
    let mut names = std::fs::read_dir(&directory)
        .expect("corpus")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    names.sort();
    let mut compared = 0;
    let mut disagreements = Vec::new();
    for path in names {
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let Ok(mobile) = probe_file(&path, false, &alpha2_media::CancelToken::default()) else {
            continue;
        };
        let still = mobile.kind == ProbedKind::Image;
        let Ok(desktop) = fingerprint(&corpus(&name), false, still, &HardwareVideoDecode::None)
        else {
            continue;
        };
        compared += 1;
        let probed = mobile.fingerprint;
        let verdict = compare(&desktop, &probed);
        if verdict != FingerprintMatch::Consistent {
            disagreements.push(format!(
                "{name}: {verdict:?}\n  desktop {}\n  mobile  {}",
                serde_json::to_string(&desktop).expect("JSON"),
                serde_json::to_string(&probed).expect("JSON"),
            ));
        }
    }
    assert!(compared > 100, "{compared} files compared");
    assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
}

#[test]
fn the_phone_footage_probes_as_the_desktop_reads_it() {
    use crate::assets::{HardwareVideoDecode, fingerprint};
    use alpha2_assets::{FingerprintMatch, compare};
    let Some(path) = std::env::var_os("ALPHA2_PHONE_FOOTAGE") else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::SampleMedia,
            "ALPHA2_PHONE_FOOTAGE is not set"
        );
        return;
    };
    let path = std::path::PathBuf::from(path);
    let mobile =
        alpha2_host_media::probe::probe_file(&path, false, &alpha2_media::CancelToken::default())
            .expect("probe");
    let desktop = fingerprint(&path, false, false, &HardwareVideoDecode::None).expect("desktop");
    assert_eq!(
        compare(&desktop, &mobile.fingerprint),
        FingerprintMatch::Consistent,
        "desktop {desktop:?}\nmobile {:?}",
        mobile.fingerprint
    );
}

/// A browser proxy keeps its original's timestamps; one starting at zero is no proxy of a stream
/// that starts late.
#[test]
fn a_native_host_reads_the_proxy_a_browser_made_from_the_evidence_it_recorded() {
    use crate::assets::{HardwareVideoDecode, fingerprint};
    use alpha2_assets::{MediaPurpose, Selection};
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases/media-evidence-corpus.json");
    let corpus_cases: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("corpus")).expect("JSON");
    let recorded = |name: &str| {
        let case = corpus_cases["files"]
            .as_array()
            .expect("files")
            .iter()
            .find(|case| case["file"] == name)
            .expect("listed");
        let shown = fingerprint(&corpus(name), false, false, &HardwareVideoDecode::None)
            .expect("probe")
            .streams
            .and_then(|streams| streams.video)
            .expect("video");
        json!({
            "streams": {"video": {
                "width": shown.width, "height": shown.height, "frame_rate": case["streams"]["video"]["frame_rate"]
            }},
            "duration_ticks": case["duration_ticks"]
        })
    };
    let proxied = |original: &str, proxy: &str| {
        let resolved = resolve(
            &conform_project(&recorded(original)),
            &[],
            &[("video", corpus(proxy))],
            MediaPurpose::ExportProxy,
        );
        let source = &resolved.report.sources[0];
        (
            source.selection.clone(),
            serde_json::to_value(&source.issues).expect("issues"),
        )
    };
    let proxy = Selection::Proxy {
        id: "video#proxy0".into(),
    };
    for name in ["vfr.mp4", "h264-bt709-copy.ts"] {
        let (selection, issues) = proxied(name, name);
        assert_eq!(selection, proxy, "{name}: {issues}");
    }
    let (selection, issues) = proxied("h264-bt709-copy.ts", "h264-bt709-copy.mp4");
    assert_eq!(selection, Selection::Unavailable, "{issues}");
    let problem = issues
        .as_array()
        .and_then(|issues| issues.iter().find(|issue| issue["kind"] == "proxy"))
        .map(|issue| issue["problem"].clone());
    assert_eq!(
        problem,
        Some(json!({"kind": "invalid", "reasons": ["duration"]})),
        "{issues}"
    );
}

#[test]
fn a_malformed_made_from_is_refused_as_input() {
    let clip = corpus("parity-rgb.mov");
    let conform = json!({
        "protocolVersion": 2, "requestId": "conform", "operation": "conform",
        "project": conform_project(&json!({})),
        "assets": {"video": clip},
        "proxies": {"video": [{"path": clip, "madeFrom": {"content_sha256": "A".repeat(64)}}]}
    });
    let input = format!("{conform}\n");
    let mut serving = Serving::new(VideoDecodePolicy::Software);
    serving.create = no_gpu;
    let (served, output) = serve_input(&mut serving, input.as_bytes(), &|_| None);
    let _ = served;
    let answers = answers_of(&output);
    assert_eq!(answers[0]["ok"], false, "{}", answers[0]);
    assert_eq!(
        answers[0]["error"]["code"], "INVALID_INPUT",
        "{}",
        answers[0]
    );
    assert_eq!(
        answers[0]["error"]["message"],
        "proxy 0 of source video: madeFrom has a malformed content_sha256",
        "{}",
        answers[0]
    );
}

#[test]
fn conform_lists_each_audio_stream_and_names_a_missing_one() {
    use alpha2_assets::MediaPurpose;
    let with = |audio: Value| {
        json!({
            "schema_version": 1, "id": "lanes", "name": "Lanes",
            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 12, "den": 1}, "sample_rate": 48_000},
            "sources": [{"id": "mics", "locator": "asset://mics", "kind": "audio"}],
            "timeline": {"tracks": [{"id": "a1", "name": "A1", "kind": "audio", "clips": [{
                "id": "lane", "source_id": "mics", "audio": audio,
                "timeline_range": {"start": 0, "end": 12_000},
                "source_range": {"start": 0, "end": 12_000}
            }]}]}
        })
    };
    let media = [("mics", corpus("audio-two-streams.mov"))];
    let ready = resolve(
        &with(
            json!({"stream": 1, "channel_map": {"left": [{"channel": 3}], "right": [{"channel": 3}]}}),
        ),
        &media,
        &[],
        MediaPurpose::ExportOriginal,
    );
    assert!(ready.report.ready, "{:?}", ready.report);
    let streams = ready.catalog.assets[0]
        .audio_streams
        .as_deref()
        .expect("listed");
    assert_eq!(
        streams
            .iter()
            .map(|stream| (stream.channels, stream.language.as_deref()))
            .collect::<Vec<_>>(),
        [(2, None), (4, Some("eng"))]
    );
    assert_eq!(streams.iter().filter(|stream| stream.default).count(), 1);
    let refused = resolve(
        &with(json!({"stream": 5})),
        &media,
        &[],
        MediaPurpose::ExportOriginal,
    );
    assert_eq!(
        crate::assets::blocking_summary(&refused.report),
        "the project's media is not ready: mics: clip lane plays missing audio (audio stream 5 \
         does not exist; the media has 2 audio streams)"
    );
}

#[test]
fn a_clip_that_names_an_audio_stream_is_given_a_proxy_that_has_it_or_the_original() {
    use alpha2_assets::{MediaPurpose, Selection};
    let directory = scratch_directory("named-audio-stream");
    let one = directory.join("one.wav");
    write_float_wav(&one, 12_000, &vec![0.0; 12_000]);
    let two = corpus("audio-default-second.mov");
    let read = |audio: Value, online: bool, proxy: &Path| {
        let project = json!({
            "schema_version": 1, "id": "lanes", "name": "Lanes",
            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 12, "den": 1}, "sample_rate": 48_000},
            "sources": [{"id": "mics", "locator": "asset://mics", "kind": "audio"}],
            "timeline": {"tracks": [{"id": "a1", "name": "A1", "kind": "audio", "clips": [{
                "id": "lane", "source_id": "mics", "audio": audio,
                "timeline_range": {"start": 0, "end": 12_000},
                "source_range": {"start": 0, "end": 12_000}
            }]}]}
        });
        let originals = online.then(|| ("mics", two.clone()));
        let report = resolve(
            &project,
            originals.as_slice(),
            &[("mics", proxy.to_owned())],
            MediaPurpose::ExportProxy,
        )
        .report;
        (
            report.ready,
            report.sources[0].selection.clone(),
            serde_json::to_value(&report.sources[0].issues).expect("issues"),
        )
    };
    let proxy = Selection::Proxy {
        id: "mics#proxy0".into(),
    };
    for stream in [0, 1] {
        let (ready, selection, issues) = read(json!({"stream": stream}), true, &one);
        assert!(ready, "{issues}");
        assert_eq!(selection, Selection::Original, "{issues}");
        assert!(
            issues.as_array().expect("issues").iter().any(|issue| {
                issue["problem"] == json!({"kind": "invalid", "reasons": ["audio_streams"]})
            }),
            "{issues}"
        );
        for online in [true, false] {
            let (ready, selection, issues) = read(json!({"stream": stream}), online, &two);
            assert!(ready && selection == proxy, "{issues}");
        }
    }
    let (ready, _, issues) = read(json!({"stream": 1}), false, &one);
    assert!(!ready, "{issues}");
    assert!(
        issues
            .as_array()
            .expect("issues")
            .iter()
            .any(|issue| issue["kind"] == "audio_selection" && issue["blocking"] == true),
        "{issues}"
    );
    let (ready, selection, issues) = read(json!({}), true, &one);
    assert!(ready && selection == proxy, "{issues}");
}

/// Data made from one file is stale once its source is relinked to another.
#[test]
fn conform_reports_data_made_from_other_media_as_stale() {
    use alpha2_assets::{MediaPurpose, OriginalState};
    let clip = corpus("parity-rgb.mov");
    let first = resolve(
        &conform_project(&json!({})),
        &[("video", clip.clone())],
        &[],
        MediaPurpose::Preview,
    );
    let OriginalState::Online { fingerprint } = &first.catalog.assets[0].original else {
        panic!("online");
    };
    let mut project = conform_project(&json!({}));
    project["data"] = json!([{ "id": "track", "anchor": { "type": "source", "source_id": "video" },
                               "kind": "intervals", "intervals": [], "made_from": fingerprint }]);
    let same = resolve(&project, &[("video", clip)], &[], MediaPurpose::Preview);
    assert_eq!(same.report.stale_data, Vec::new());
    let relinked = resolve(
        &project,
        &[("video", corpus("h264-bt709-copy.mp4"))],
        &[],
        MediaPurpose::Preview,
    );
    let stale = &relinked.report.stale_data;
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert_eq!(stale[0].data.as_str(), "track");
    assert!(relinked.report.ready, "stale data never blocks");
}

fn write_adpcm_wav(path: &Path) {
    const WAVE_FORMAT_IMA_ADPCM: u16 = 0x11;
    const BLOCK: u16 = 256;
    const SAMPLES_PER_BLOCK: u16 = (BLOCK - 4) * 2 + 1;
    let data = vec![0_u8; usize::from(BLOCK) * 2];
    let mut fmt = Vec::new();
    for word in [WAVE_FORMAT_IMA_ADPCM, 1] {
        fmt.extend(word.to_le_bytes());
    }
    for long in [8_000_u32, 4_055] {
        fmt.extend(long.to_le_bytes());
    }
    for word in [BLOCK, 4, 2, SAMPLES_PER_BLOCK] {
        fmt.extend(word.to_le_bytes());
    }
    let mut body = b"WAVE".to_vec();
    for (name, chunk) in [(b"fmt ", &fmt), (b"data", &data)] {
        body.extend(name);
        body.extend(u32::try_from(chunk.len()).expect("size").to_le_bytes());
        body.extend(chunk);
    }
    let mut file = b"RIFF".to_vec();
    file.extend(u32::try_from(body.len()).expect("size").to_le_bytes());
    file.extend(body);
    std::fs::write(path, file).expect("fixture");
}

#[test]
fn conform_blocks_a_source_whose_file_lacks_its_stream() {
    use alpha2_assets::MediaPurpose;
    let directory = scratch_directory("missing-stream");
    let adpcm = directory.join("adpcm.wav");
    write_adpcm_wav(&adpcm);
    let with = |kind: &str| {
        let track = if kind == "audio" { "audio" } else { "video" };
        json!({
            "schema_version": 1, "id": "kinds", "name": "Kinds",
            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 12, "den": 1}, "sample_rate": 48_000},
            "sources": [{"id": "s", "locator": "asset://s", "kind": kind}],
            "timeline": {"tracks": [{"id": "t", "name": "T", "kind": track, "clips": [{
                "id": "clip", "source_id": "s",
                "timeline_range": {"start": 0, "end": 12_000},
                "source_range": {"start": 0, "end": 12_000}
            }]}]}
        })
    };
    for (kind, path, expected) in [
        (
            "video",
            corpus("audio-only-aac-priming.m4a"),
            Some("the file has no picture alpha2 reads"),
        ),
        (
            "image",
            corpus("audio-only-aac-priming.m4a"),
            Some("the file has no picture alpha2 reads"),
        ),
        (
            "audio",
            corpus("video-only.mp4"),
            Some("the file has no sound alpha2 reads"),
        ),
        (
            "audio",
            adpcm,
            Some("the file has no sound alpha2 reads (its codec is adpcm_ima_wav)"),
        ),
        ("video", corpus("parity-image.png"), None),
        ("image", corpus("video-only.mp4"), None),
        ("audio", corpus("audio-two-streams.mov"), None),
        ("audio", corpus("audio-disallowed-first.mov"), None),
        ("video", corpus("audio-undecodable.mp4"), None),
    ] {
        let resolved = resolve(
            &with(kind),
            &[("s", path.clone())],
            &[],
            MediaPurpose::ExportOriginal,
        );
        let name = path.display();
        assert_eq!(
            resolved.report.ready,
            expected.is_none(),
            "{kind} {name}: {:?}",
            resolved.report
        );
        if let Some(expected) = expected {
            assert_eq!(
                crate::assets::blocking_summary(&resolved.report),
                format!("the project's media is not ready: s: {expected}"),
                "{kind} {name}"
            );
        }
    }
}
