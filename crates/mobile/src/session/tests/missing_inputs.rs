use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::*;

#[derive(Default)]
struct Events(AtomicU64);

impl ExportProgress for Events {
    fn on_progress(&self, _event: ExportProgressEvent) -> Result<(), ProgressFailure> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[derive(Default)]
struct Pictures(Mutex<u32>);

impl crate::FramesListener for Pictures {
    fn on_frame(&self, _frame: crate::FrameResult) -> Result<(), crate::ListenerFailure> {
        *self.0.lock().expect("lock") += 1;
        Ok(())
    }

    fn on_failed(
        &self,
        _index: u32,
        _code: String,
        _reason: String,
    ) -> Result<(), crate::ListenerFailure> {
        *self.0.lock().expect("lock") += 1;
        Ok(())
    }
}

fn color_then(kind: &str) -> Value {
    let second = alpha2_time::TICKS_PER_SECOND;
    let span = |start: i64| json!({"start": start, "end": start + second});
    let gone = json!([{"id": "second", "source_id": "gone",
        "timeline_range": span(second), "source_range": span(0)}]);
    let mut project = json!({
        "schema_version": 1, "id": "missing", "name": "missing",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48_000},
        "sources": [
            {"id": "color", "kind": "generated", "generator": {"type": "fill", "paint":
                {"type": "solid", "color": {"red": 1, "green": 0, "blue": 0, "alpha": 1}}}},
            {"id": "unused", "locator": "asset://unused", "kind": "image"}],
        "timeline": {"tracks": [
            {"id": "v", "name": "V", "kind": "video", "clips": [{"id": "first",
                "source_id": "color", "timeline_range": span(0), "source_range": span(0)}]},
            {"id": "gone", "name": "G", "kind": if kind == "audio" { "audio" } else { "video" },
                "clips": gone}]}
    });
    let mut source = json!({"id": "gone", "locator": "asset://gone", "kind": kind});
    if kind == "sequence" {
        source["kind"] = json!("video");
        source["provider"] = json!({"format": "image_sequence", "frames": ["one", "two"],
            "frame_rate": {"num": 30, "den": 1}});
    }
    project["sources"]
        .as_array_mut()
        .expect("sources")
        .push(source);
    project
}

fn with_lut() -> Value {
    let mut project = color_then("image");
    project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .pop();
    project["effect_resources"] =
        json!([{"id": "grade", "kind": "lut3d", "locator": "asset://grade"}]);
    project
}

fn answer<T>(outcome: Result<T, Alpha2Error>) -> (String, String) {
    outcome.map_or_else(
        |error| (error.code().to_owned(), error.to_string()),
        |_| ("none".to_owned(), String::new()),
    )
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "alpha2-mobile-missing-{}-{name}",
        std::process::id()
    ))
}

fn exported(project: &Value, request: ExportRequest) -> (String, String) {
    let events = Arc::new(Events::default());
    let output = temp("export.mkv");
    let request = ExportRequest {
        project_json: project.to_string(),
        output_path: output.to_string_lossy().into_owned(),
        ..request
    };
    let handle = fake_media()
        .export(request, Arc::clone(&events) as Arc<dyn ExportProgress>)
        .expect("starts");
    let told = answer(pollster::block_on(handle.outcome()));
    assert_eq!(events.0.load(Ordering::Relaxed), 0);
    assert!(!output.exists());
    told
}

fn still(project: &Value) -> (String, String) {
    let output = temp("still.png");
    let told = answer(fake_media().stills(StillsRequest {
        project_json: project.to_string(),
        stills: vec![StillEntry {
            time_ticks: 0,
            output_path: output.to_string_lossy().into_owned(),
        }],
        ..StillsRequest::default()
    }));
    assert!(!output.exists());
    told
}

fn frames(project: &Value, from: crate::FramesFrom) -> (String, String) {
    let pictures = Arc::new(Pictures::default());
    let handle = fake_media()
        .frames(
            crate::FramesRequest {
                project_json: project.to_string(),
                from,
                size: 64,
                entries: vec![crate::FrameEntry::default()],
                ..crate::FramesRequest::default()
            },
            Arc::clone(&pictures) as Arc<dyn crate::FramesListener>,
        )
        .expect("starts");
    let told = answer(pollster::block_on(handle.outcome()));
    assert_eq!(*pictures.0.lock().expect("lock"), 0);
    told
}

fn video() -> ExportRequest {
    ExportRequest {
        video_codec: Some("vp9".into()),
        ..ExportRequest::default()
    }
}

#[test]
fn a_source_without_a_path_is_missing_input_before_any_work() {
    for kind in ["image", "video", "sequence", "audio"] {
        let project = color_then(kind);
        let mut answers = vec![exported(&project, video())];
        if kind != "audio" {
            answers.push(still(&project));
            answers.push(frames(&project, crate::FramesFrom::Timeline));
        }
        if matches!(kind, "image" | "video") {
            answers.push(frames(
                &project,
                crate::FramesFrom::Source {
                    source_id: "gone".into(),
                },
            ));
        }
        for (code, reason) in answers {
            assert_eq!(code, "MISSING_INPUT", "{kind}: {reason}");
            assert!(
                reason.contains("source gone has no asset path"),
                "{kind}: {reason}"
            );
        }
    }
}

#[test]
fn a_missing_effect_resource_is_missing_input_before_any_work() {
    let project = with_lut();
    for (code, reason) in [
        exported(&project, video()),
        still(&project),
        frames(&project, crate::FramesFrom::Timeline),
    ] {
        assert_eq!(code, "MISSING_INPUT", "{reason}");
        assert!(
            reason.contains("effect resource grade has no asset path"),
            "{reason}"
        );
    }
}

#[test]
fn only_what_a_request_reads_has_to_be_supplied() {
    let silent = ExportRequest {
        include_audio: false,
        ..video()
    };
    for (project, request) in [
        (color_then("audio"), silent),
        (color_then("image"), sound()),
    ] {
        let output = temp("reads.mkv");
        let handle = fake_media()
            .export(
                ExportRequest {
                    project_json: project.to_string(),
                    output_path: output.to_string_lossy().into_owned(),
                    ..request
                },
                Arc::new(Quiet),
            )
            .expect("starts");
        let (code, reason) = answer(pollster::block_on(handle.outcome()));
        let _ = std::fs::remove_file(&output);
        assert_ne!(code, "MISSING_INPUT", "{reason}");
    }
}

fn sound() -> ExportRequest {
    ExportRequest {
        include_video: Some(false),
        ..ExportRequest::default()
    }
}
