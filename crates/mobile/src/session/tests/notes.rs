use std::path::Path;

use alpha2_test_support::scratch_dir;
use serde_json::json;

use super::*;
use crate::handover::Put;

const SECOND: i64 = alpha2_time::TICKS_PER_SECOND;
const NOTES: [&str; 4] = [
    "providerDiagnostics",
    "providerDiagnosticsOmitted",
    "decodeDiagnostics",
    "unmatchedFontFamilies",
];
const LOGO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="36"><rect width="64" height="36" fill="#0f0"/><image href="art/badge.png" width="32" height="36"/></svg>"##;

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn clip(source: &str, start: i64, seconds: i64) -> Value {
    json!({"id": format!("clip-{source}"), "source_id": source,
        "timeline_range": {"start": start, "end": start + seconds * SECOND},
        "source_range": {"start": 0, "end": seconds * SECOND}})
}

fn project(sources: &Value, kind: &str, clips: &Value) -> String {
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": {"width": 64, "height": 36, "frame_rate": {"num": 10, "den": 1},
            "sample_rate": 48_000},
        "sources": sources,
        "timeline": {"tracks": [{"id": "t", "name": "T", "kind": kind, "clips": clips}]}
    })
    .to_string()
}

fn logo_then_color() -> String {
    project(
        &json!([
            {"id": "logo", "kind": "image", "locator": "logo.svg", "provider": {"format": "svg"}},
            {"id": "color", "kind": "generated", "generator": {"type": "fill", "paint":
                {"type": "solid", "color": {"red": 1, "green": 0, "blue": 0, "alpha": 1}}}}]),
        "video",
        &json!([clip("logo", 0, 1), clip("color", SECOND, 1)]),
    )
}

fn logo(directory: &Path) -> HashMap<String, String> {
    let logo = directory.join("logo.svg");
    std::fs::write(&logo, LOGO).expect("svg");
    HashMap::from([("logo".to_owned(), text(&logo))])
}

fn notes(answer: &str) -> [Value; 4] {
    let answer: Value = serde_json::from_str(answer).expect("JSON");
    NOTES.map(|key| {
        answer
            .get(key)
            .unwrap_or_else(|| panic!("no {key}"))
            .clone()
    })
}

fn missing_badge() -> [Value; 4] {
    [
        json!([{"source": "logo", "kind": "missing_image", "href": "art/badge.png"}]),
        json!(0),
        json!([]),
        json!([]),
    ]
}

fn exported(request: ExportRequest) -> String {
    let handle = fake_media()
        .export(request, Arc::new(Quiet))
        .expect("starts");
    pollster::block_on(handle.outcome())
        .expect("exported")
        .report_json
}

struct Unheard;

impl crate::FramesListener for Unheard {
    fn on_frame(&self, _frame: crate::FrameResult) -> Result<(), crate::ListenerFailure> {
        Ok(())
    }

    fn on_failed(
        &self,
        _index: u32,
        _code: String,
        _reason: String,
    ) -> Result<(), crate::ListenerFailure> {
        Ok(())
    }
}

#[test]
fn stills_frames_and_exports_say_what_an_svg_could_not_draw() {
    let directory = scratch_dir("mobile-notes-svg");
    let assets = logo(&directory);
    let stills = cpu()
        .stills(StillsRequest {
            project_json: logo_then_color(),
            assets: assets.clone(),
            stills: vec![StillEntry {
                time_ticks: 0,
                output_path: text(&directory.join("a.png")),
            }],
            ..StillsRequest::default()
        })
        .expect("stills");
    let frames = cpu()
        .frames(
            crate::FramesRequest {
                project_json: logo_then_color(),
                assets: assets.clone(),
                from: crate::FramesFrom::Timeline,
                size: 64,
                entries: vec![crate::FrameEntry::default()],
                ..crate::FramesRequest::default()
            },
            Arc::new(Unheard),
        )
        .expect("starts");
    let frames = pollster::block_on(frames.outcome()).expect("frames");
    assert_eq!((frames.made, frames.failed), (1, 0));
    let export = exported(ExportRequest {
        project_json: logo_then_color(),
        assets,
        output_path: text(&directory.join("a.mkv")),
        include_audio: false,
        video_codec: Some("vp9".into()),
        ..ExportRequest::default()
    });
    for (operation, answer) in [
        ("stills", stills),
        ("frames", frames.report_json),
        ("export", export),
    ] {
        assert_eq!(notes(&answer), missing_badge(), "{operation}");
    }
}

#[test]
fn a_drawing_that_gives_way_keeps_what_was_noted_before() {
    let directory = scratch_dir("mobile-notes-gives-way");
    let engine = cpu();
    let mut delivered = Vec::new();
    let drawn = crate::stills::render_each(
        &StillsRequest {
            project_json: logo_then_color(),
            assets: logo(&directory),
            ..StillsRequest::default()
        },
        (&engine.pause_gate(), &CancelToken::default()),
        (&engine.kept(), engine.engine_config(), &engine.fonts()),
        (engine.video_backends(), engine.decode_preference()),
        &engine.frame_budget(64 << 20),
        [(0, 0), (1, SECOND)],
        |index, frame, _| {
            delivered.push(index);
            Ok(if delivered == [0] {
                Put::Back(frame)
            } else {
                frame?;
                Put::Taken
            })
        },
    )
    .expect("drawn");
    assert_eq!(delivered, [0, 0, 1]);
    let mut answer = json!({});
    drawn.notes.write_into(&mut answer);
    assert_eq!(notes(&answer.to_string()), missing_badge());
}

#[test]
fn an_export_without_video_says_where_a_gap_became_silence() {
    let directory = scratch_dir("mobile-notes-gap");
    for loudness in [
        None,
        Some(crate::export_options::LoudnessTarget {
            target_lufs: -16.0,
            true_peak_ceiling_dbtp: None,
        }),
    ] {
        let report = exported(ExportRequest {
            project_json: project(
                &json!([{"id": "film", "kind": "audio", "locator": "gap"}]),
                "audio",
                &json!([clip("film", 0, 3)]),
            ),
            assets: HashMap::from([("film".to_owned(), text(&tests_file("corpus/audio-gap.mkv")))]),
            output_path: text(&directory.join("a.wav")),
            include_video: Some(false),
            audio_codec: Some("pcm-s16".into()),
            loudness,
            overwrite: true,
            ..ExportRequest::default()
        });
        let report: Value = serde_json::from_str(&report).expect("JSON");
        assert_eq!(
            report["decodeDiagnostics"],
            json!([{"source": "film", "corruptPackets": 0, "videoGaps": 0,
                "concealedAudioSamples": 0, "timestampGapSamples": 48_000,
                "droppedAudioSamples": 0}]),
            "{loudness:?}"
        );
    }
}

#[test]
fn an_export_names_the_fonts_it_did_not_have() {
    let directory = scratch_dir("mobile-notes-fonts");
    let title = json!([{"id": "title", "kind": "generated", "generator": {"type": "text",
        "text": "Title", "style": {"font_size": 0.25, "font_family": "Nowhere Sans",
            "position": {"x": 0.5, "y": 0.5}, "anchor": {"x": 0.5, "y": 0.5}}}}]);
    let report = exported(ExportRequest {
        project_json: project(&title, "video", &json!([clip("title", 0, 1)])),
        output_path: text(&directory.join("a.mkv")),
        include_audio: false,
        video_codec: Some("vp9".into()),
        ..ExportRequest::default()
    });
    assert_eq!(
        notes(&report),
        [json!([]), json!(0), json!([]), json!(["Nowhere Sans"])]
    );
}

#[test]
fn a_project_that_lacks_nothing_answers_empty_notes() {
    let directory = scratch_dir("mobile-notes-none");
    let color = json!([{"id": "color", "kind": "generated", "generator": {"type": "fill", "paint":
        {"type": "solid", "color": {"red": 1, "green": 0, "blue": 0, "alpha": 1}}}}]);
    let report = exported(ExportRequest {
        project_json: project(&color, "video", &json!([clip("color", 0, 1)])),
        output_path: text(&directory.join("a.mkv")),
        video_codec: Some("vp9".into()),
        ..ExportRequest::default()
    });
    assert_eq!(notes(&report), [json!([]), json!(0), json!([]), json!([])]);
}
