use alpha2_test_support::corpus;
use serde_json::{Value, json};

use super::*;
use crate::session::{EngineConfig, RendererMode, VideoDecodeMode, VideoFrameMode};

fn project(recorded: Option<Value>) -> String {
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(corpus("../cases/host-first-frame-small-layer-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    if let Some(recorded) = recorded {
        project["sources"][0]["fingerprint"] = recorded;
    }
    project.to_string()
}

fn engine() -> Arc<Alpha2> {
    Alpha2::new(EngineConfig {
        renderer: RendererMode::Cpu,
        video_decode: VideoDecodeMode::Auto,
        video_frames: VideoFrameMode::Auto,
    })
}

fn conformed(request: ConformRequest) -> Value {
    let handle = engine().conform(request).expect("started");
    serde_json::from_str(&pollster::block_on(handle.outcome()).expect("outcome")).expect("JSON")
}

fn still(path: &str, recorded: Option<Value>, purpose: Option<&str>) -> ConformRequest {
    ConformRequest {
        project_json: project(recorded),
        assets: HashMap::from([("still".into(), path.into())]),
        purpose: purpose.map(str::to_owned),
        ..ConformRequest::default()
    }
}

#[test]
fn conform_answers_a_catalog_and_a_report() {
    let path = corpus("parity-image.png").display().to_string();
    let result = conformed(still(&path, None, None));
    let entry = &result["catalog"]["assets"][0];
    assert_eq!(entry["source_id"], "still");
    assert_eq!(entry["original"]["state"], "online");
    assert_eq!(
        entry["original"]["fingerprint"]["streams"]["video"],
        json!({"width": 96, "height": 64})
    );
    assert_eq!(
        entry["original"]["fingerprint"]["content_sha256"],
        Value::Null
    );
    let report = &result["report"];
    assert_eq!(report["purpose"], "export_original");
    assert_eq!(report["ready"], true);
    assert_eq!(report["sources"][0]["source_id"], "still");
    assert_eq!(report["sources"][0]["selection"]["media"], "original");
}

#[test]
fn a_missing_file_is_offline_and_blocks_an_original_export() {
    let result = conformed(still("/nonexistent/alpha2/still.png", None, None));
    assert_eq!(
        result["catalog"]["assets"][0]["original"]["state"],
        "offline"
    );
    let source = &result["report"]["sources"][0];
    assert_eq!(result["report"]["ready"], false);
    assert_eq!(source["issues"][0]["kind"], "offline");
    assert_eq!(source["issues"][0]["blocking"], true);
}

fn mismatched_fields(result: &Value) -> Value {
    let issues = result["report"]["sources"][0]["issues"]
        .as_array()
        .expect("issues");
    issues
        .iter()
        .find(|issue| issue["kind"] == "fingerprint_mismatch")
        .unwrap_or_else(|| panic!("{issues:?}"))["fields"]
        .clone()
}

#[test]
fn a_fingerprint_that_differs_is_a_mismatch_with_its_fields() {
    let path = corpus("parity-image.png");
    let shown = path.display().to_string();
    let resized = conformed(still(
        &shown,
        Some(json!({"streams": {"video": {"width": 10, "height": 10}}})),
        Some("preview"),
    ));
    assert_eq!(mismatched_fields(&resized), json!(["video"]));
    assert_eq!(
        resized["catalog"]["assets"][0]["original"]["fingerprint"]["content_sha256"],
        Value::Null
    );

    let rehashed = conformed(still(
        &shown,
        Some(json!({"content_sha256": "0".repeat(64)})),
        Some("preview"),
    ));
    assert_eq!(mismatched_fields(&rehashed), json!(["content"]));
    let hash = alpha2_host_media::probe::sha256(&path, &CancelToken::default()).expect("hash");
    assert_eq!(
        rehashed["catalog"]["assets"][0]["original"]["fingerprint"]["content_sha256"],
        hash.as_str(),
        "a recorded hash makes the conform hash the file"
    );
}

#[test]
fn an_unknown_purpose_is_refused() {
    let request = still("unused.png", None, Some("print"));
    assert!(matches!(
        engine().conform(request),
        Err(Alpha2Error::InvalidInput { .. })
    ));
    for purpose in [
        "preview",
        "preview_proxy",
        "thumbnail",
        "remote_edit",
        "export_original",
        "export_proxy",
    ] {
        let result = conformed(still("/nonexistent/alpha2/still.png", None, Some(purpose)));
        assert_eq!(result["report"]["purpose"], purpose);
    }
}

fn sequence_state(name: &str, head: &[u8], length: u64) -> Option<OriginalState> {
    let dir = std::env::temp_dir().join(format!("alpha2-sequence-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join(name);
    std::fs::write(&path, head).expect("write");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .set_len(length)
        .expect("sparse length");
    let state = sequence_original(
        &Registry::with_defaults(),
        &[Some("frame-0".into())],
        alpha2_time::FrameRate::new(24, 1).expect("rate"),
        &[path.display().to_string()],
        &CancelToken::default(),
    );
    let _ = std::fs::remove_dir_all(&dir);
    state
}

#[test]
fn a_sequence_frame_past_the_provider_read_limit_is_refused_before_it_is_read() {
    let png = std::fs::read(corpus("parity-image.png")).expect("png");
    let within = sequence_state("within.png", &png, png.len() as u64);
    assert!(
        matches!(
            &within,
            Some(OriginalState::Online { fingerprint })
                if fingerprint.streams.as_ref().and_then(|streams| streams.video.as_ref())
                    .map(|video| (video.width, video.height)) == Some((96, 64))
        ),
        "{within:?}"
    );
    for (name, head) in [
        ("over.png", png.as_slice()),
        ("over.exr", &[0x76, 0x2f, 0x31, 0x01, 2, 0, 0, 0][..]),
    ] {
        let state = sequence_state(name, head, MAX_RESOURCE_BYTES + 1);
        assert!(
            matches!(&state, Some(OriginalState::Unsupported { reason }) if reason.contains("more than")),
            "{name}: {state:?}"
        );
    }
}

struct OpensEverything;

impl crate::platform::Platform for OpensEverything {
    fn media_capabilities(&self) -> Value {
        json!({})
    }

    fn open_check(&self, _path: &Path, _kind: MediaKind) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn export(
        &self,
        _job: crate::platform::ExportJob,
    ) -> Result<crate::session::ExportOutcome, Alpha2Error> {
        Err(Alpha2Error::Aborted)
    }
}

#[test]
fn a_source_whose_file_lacks_its_stream_is_not_ready() {
    for (kind, name, expected) in [
        (
            "video",
            "audio-only-aac-priming.m4a",
            Some(json!({"kind": "missing_stream", "stream": "video", "blocking": true})),
        ),
        (
            "audio",
            "video-only.mp4",
            Some(json!({"kind": "missing_stream", "stream": "audio", "blocking": true})),
        ),
        (
            "audio",
            "audio-undecodable.mp4",
            Some(json!({
                "kind": "missing_stream", "stream": "audio", "codec": "ac-4", "blocking": true
            })),
        ),
        ("video", "parity-image.png", None),
        ("image", "video-only.mp4", None),
        ("audio", "audio-two-streams.mov", None),
    ] {
        let mut document: Value = serde_json::from_str(&project(None)).expect("JSON");
        document["sources"][0]["kind"] = json!(kind);
        if kind == "audio" {
            document["timeline"]["tracks"][0]["kind"] = json!("audio");
        }
        let project = Project::from_json(&document.to_string()).expect("project");
        let request = ConformRequest {
            assets: HashMap::from([("still".into(), corpus(name).display().to_string())]),
            ..ConformRequest::default()
        };
        let catalog = catalog(
            &project,
            &request,
            &OpensEverything,
            &CancelToken::default(),
        )
        .expect("catalog");
        let report = json!(alpha2_assets::conform(
            &project,
            &catalog,
            MediaPurpose::ExportOriginal
        ));
        assert_eq!(
            report["ready"],
            expected.is_none(),
            "{kind} {name}: {report}"
        );
        if let Some(expected) = expected {
            assert_eq!(
                report["sources"][0]["issues"]
                    .as_array()
                    .and_then(|issues| issues.last()),
                Some(&expected),
                "{kind} {name}"
            );
        }
    }
}
