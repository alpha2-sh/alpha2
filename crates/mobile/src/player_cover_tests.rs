use alpha2_eval::OpaqueSource;
use alpha2_test_support::{Capability, skip};

use super::cut_tests::Decoders;
use super::tests::{SECOND, test_session};
use super::*;

const CANVAS: (u32, u32) = (320, 180);

fn a_video_over_another() -> Showing {
    let corpus = crate::extract_cases::tests_dir().join("corpus");
    let clip = |id: &str| {
        let range = serde_json::json!({"start": 0, "end": SECOND});
        serde_json::json!([{"id": id, "source_id": id, "timeline_range": range,
            "source_range": range}])
    };
    let source = |id: &str| serde_json::json!({"id": id, "locator": id, "kind": "video"});
    let project = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "p",
        "settings": {"width": CANVAS.0, "height": CANVAS.1,
            "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
        "sources": [source("under"), source("over")],
        "timeline": {"tracks": [
            {"id": "low", "name": "low", "kind": "video", "clips": clip("under")},
            {"id": "high", "name": "high", "kind": "video", "clips": clip("over")}
        ]}
    });
    let assets = [
        ("under", "h264-long-gop.mp4"),
        ("over", "h264-joined-turned.mp4"),
    ];
    let request = PlayerRequest {
        project_json: project.to_string(),
        assets: assets
            .map(|(id, name)| {
                (
                    id.to_owned(),
                    corpus.join(name).to_string_lossy().into_owned(),
                )
            })
            .into(),
        ..PlayerRequest::default()
    };
    Showing::new(request, Vec::new(), 0).expect("loads")
}

#[test]
fn what_a_turned_picture_uncovers_is_read_from_then_on() {
    let window = match crate::x11::lasting_window(CANVAS.0, CANVAS.1) {
        Ok(window) => NativeWindow::from_handle(window).expect("window"),
        Err(error) => {
            skip!(Capability::WindowPresent, "{error}");
            return;
        }
    };
    let engine = Alpha2::new(crate::EngineConfig::default());
    let mut session = test_session(&engine);
    session.video = Some(Arc::new(Decoders::default()));
    let shared = Arc::new(Shared::default());
    let mut state = State::new(&session, a_video_over_another(), &shared);
    let (under, over) = (
        SourceId::new("under").expect("id"),
        SourceId::new("over").expect("id"),
    );
    let whole = OpaqueSource {
        size: CANVAS,
        pixel_aspect: (1, 1),
    };
    let stated = |state: &State| state.showing.snapshot.opaque_sources().get(&over).copied();
    assert_eq!(stated(&state), Some(whole));
    state.attach(window, CANVAS, &session, &shared);
    if state.output.is_none() {
        skip!(
            Capability::WindowPresent,
            "{:?}",
            shared.error.lock().expect("error")
        );
        return;
    }
    let reads_both = |state: &mut State, frame: i64| {
        state.position = MediaTime::from_ticks(frame * SECOND / 30);
        state
            .render(&session, &shared, &CancelToken::default())
            .expect("drawn");
        let frames = state.cache.as_ref().expect("cache").provider();
        assert!(frames.texture_for(&over, state.position).is_some());
        frames.texture_for(&under, state.position).is_some()
    };
    assert!(!reads_both(&mut state, 10), "the picture fills the canvas");
    assert!(reads_both(&mut state, 20), "the picture is turned");
    assert!(reads_both(&mut state, 12), "sought back");
    let next = Command::Update(Box::new(a_video_over_another()), 0);
    state.apply(next, &session, &shared);
    assert_eq!(stated(&state), None, "the file was not replaced");
}
