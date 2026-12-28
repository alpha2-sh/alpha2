use alpha2_test_support::corpus;
use serde_json::Value;

use super::*;
use crate::session::{EngineConfig, RendererMode, VideoDecodeMode, VideoFrameMode};

#[test]
fn probe_answers_each_path_or_its_error() {
    let engine = Alpha2::new(EngineConfig {
        renderer: RendererMode::Cpu,
        video_decode: VideoDecodeMode::Auto,
        video_frames: VideoFrameMode::Auto,
    });
    let paths = [
        corpus("h264-bt709-copy.mp4").display().to_string(),
        "/nonexistent/alpha2/clip.mp4".to_owned(),
        corpus("odd-dimensions.avi").display().to_string(),
    ];
    let handle = engine
        .probe(ProbeRequest {
            paths: paths.to_vec(),
            hash: true,
        })
        .expect("started");
    let result: Value =
        serde_json::from_str(&pollster::block_on(handle.outcome()).expect("outcome"))
            .expect("JSON");
    let files = result["files"].as_array().expect("files");
    assert_eq!(files.len(), 3);
    for (file, path) in files.iter().zip(&paths) {
        assert_eq!(file["path"], path.as_str());
    }
    assert_eq!(files[0]["kind"], "video");
    assert_eq!(
        files[0]["fingerprint"]["content_sha256"]
            .as_str()
            .map(str::len),
        Some(64)
    );
    assert_eq!(files[0]["tracks"][0]["codec"], "h264");
    assert_eq!(files[1]["error"]["kind"], "missing");
    assert_eq!(files[2]["error"]["kind"], "unsupported");
    assert!(files[2]["error"]["reason"].as_str().is_some());

    assert!(matches!(
        engine.probe(ProbeRequest::default()),
        Err(Alpha2Error::InvalidInput { .. })
    ));
}

#[test]
fn a_cancelled_probe_settles_as_aborted() {
    let cancel = CancelToken::default();
    cancel.cancel();
    let request = ProbeRequest {
        paths: vec![corpus("vfr.mp4").display().to_string()],
        hash: false,
    };
    assert!(matches!(
        probe_files(&request, &cancel),
        Err(Alpha2Error::Aborted)
    ));
}

#[cfg(feature = "compose")]
fn compiled_whole(path: &std::path::Path) -> Result<String, Alpha2Error> {
    let path = path.display().to_string();
    let request = ProbeRequest {
        paths: vec![path.clone()],
        hash: false,
    };
    let probed = probe_files(&request, &CancelToken::default()).expect("probed");
    let probed: Value = serde_json::from_str(&probed).expect("JSON");
    let spec = serde_json::json!({
        "canvas": { "width": 64, "height": 36, "frame_rate": 30 },
        "body": { "type": "media", "path": path, "kind": "video" },
    });
    let facts = serde_json::json!({ "media": { path: {
        "duration_ticks": probed["files"][0]["fingerprint"]["duration_ticks"],
        "width": 64, "height": 36, "has_audio": false,
    } } });
    crate::compose::compose_compile(spec.to_string(), facts.to_string(), Vec::new())
}

#[cfg(feature = "compose")]
#[test]
fn a_recording_without_a_length_composes() {
    let stated = corpus("vp9.webm");
    let mut recording = std::fs::read(&stated).expect("fixture");
    let duration = recording
        .windows(3)
        .position(|bytes| bytes == [0x44, 0x89, 0x88])
        .expect("Duration element");
    recording[duration..duration + 11].copy_from_slice(&[0xec, 0x89, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let path = std::env::temp_dir().join(format!("alpha2-no-duration-{}.webm", std::process::id()));
    std::fs::write(&path, recording).expect("write");
    let compiled = compiled_whole(&path);
    std::fs::remove_file(&path).expect("cleanup");
    let place = |text: String, path: &std::path::Path| {
        text.replace(&Value::from(path.to_string_lossy()).to_string(), "rec")
    };
    assert_eq!(
        place(compiled.expect("compiles"), &path),
        place(compiled_whole(&stated).expect("compiles"), &stated)
    );
}

#[test]
fn a_probe_of_several_files_answers_the_good_ones_beside_a_crafted_one() {
    let good = corpus("h264-bt709-copy.mp4").display().to_string();
    let paths = [good.clone(), "crafted.mov".to_owned(), good];
    let cancel = CancelToken::default();
    let result = probe_each(&paths, &cancel, |path| {
        assert_ne!(path, Path::new("crafted.mov"), "an index out of range");
        probe_file(path, false, &cancel)
    })
    .expect("an outcome for the good files");
    let result: Value = serde_json::from_str(&result).expect("JSON");
    let files = result["files"].as_array().expect("files");
    assert_eq!(files.len(), 3);
    assert_eq!(files[0]["kind"], "video");
    assert_eq!(files[2]["kind"], "video");
    assert_eq!(files[1]["path"], "crafted.mov");
    assert_eq!(files[1]["error"]["kind"], "internal");
    let reason = files[1]["error"]["reason"].as_str().expect("a reason");
    assert!(reason.contains("an index out of range"), "{reason}");
}
