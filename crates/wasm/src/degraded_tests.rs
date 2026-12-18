use alpha2_engine::EngineProject;
use alpha2_engine::frame_store::{FramePair, FrameStore};
use alpha2_time::MediaTime;

use super::{degraded_at, refuse_degraded};
use crate::error::Code;

fn project() -> EngineProject {
    let clip = |id: &str, source: &str, mix: bool| {
        let mut clip = serde_json::json!({
            "id": id,
            "source_id": source,
            "timeline_range": { "start": 0, "end": 120_000 },
            "source_range": { "start": 0, "end": 120_000 },
        });
        if mix {
            clip["frame_interpolation"] = "mix".into();
        }
        serde_json::json!({ "id": format!("t{id}"), "name": id, "kind": "video", "clips": [clip] })
    };
    let project = serde_json::json!({
        "schema_version": alpha2_model::CURRENT_SCHEMA_VERSION,
        "id": "degraded",
        "name": "degraded",
        "settings": {
            "width": 16,
            "height": 16,
            "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48_000,
        },
        "sources": [
            { "id": "v", "kind": "video", "locator": "v.mp4" },
            { "id": "m", "kind": "video", "locator": "m.mp4" },
            { "id": "i", "kind": "image", "locator": "i.png" },
        ],
        "timeline": {
            "tracks": [clip("cv", "v", false), clip("cm", "m", true), clip("ci", "i", false)],
        },
    });
    EngineProject::new(alpha2_model::Project::from_json(&project.to_string()).expect("a project"))
        .expect("an engine project")
}

fn degraded(store: &FrameStore<bool>, project: &EngineProject, time: i64) -> Vec<String> {
    degraded_at(store, project, MediaTime(time), |flag| *flag).expect("needs")
}

const PAIR: FramePair = FramePair {
    presented_at: 0,
    at: 4_000,
};

#[test]
fn a_clean_upload_at_another_time_leaves_a_degraded_frame_degraded() {
    let project = project();
    let mut store = FrameStore::default();
    store.insert(("v".into(), 0), true).expect("stored");
    store.insert(("v".into(), 4_000), false).expect("stored");
    assert_eq!(degraded(&store, &project, 0), ["v"]);
    assert_eq!(degraded(&store, &project, 4_000), Vec::<String>::new());
    let refused = refuse_degraded(&store, &project, MediaTime(0), |flag| *flag)
        .expect_err("an export frame drawing it is refused");
    assert_eq!(refused.code, Code::PlanarDecodeUnavailable);
    assert!(refused.message.contains("this browser gives v only"));
    assert_eq!(
        refuse_degraded(&store, &project, MediaTime(4_000), |flag| *flag),
        Ok(())
    );
}

#[test]
fn a_clean_upload_of_the_same_frame_replaces_the_degraded_one() {
    let project = project();
    let mut store = FrameStore::default();
    store.insert(("v".into(), 0), true).expect("stored");
    store.insert(("v".into(), 0), false).expect("stored");
    assert_eq!(degraded(&store, &project, 0), Vec::<String>::new());
}

#[test]
fn a_mixing_frame_whose_following_frame_is_degraded_is_degraded() {
    let project = project();
    let mut store = FrameStore::default();
    store.insert(("m".into(), 0), false).expect("stored");
    store
        .insert_following(("m".into(), 0), true, PAIR)
        .expect("fits")
        .expect("its key holds a frame");
    assert_eq!(degraded(&store, &project, 0), ["m"]);
    store.insert(("v".into(), 0), true).expect("stored");
    assert_eq!(degraded(&store, &project, 0), ["m", "v"]);
}

#[test]
fn an_alias_of_a_degraded_frame_is_degraded() {
    let project = project();
    let mut store = FrameStore::default();
    store.insert(("v".into(), 10), true).expect("stored");
    assert_eq!(degraded(&store, &project, 0), Vec::<String>::new());
    assert!(
        store
            .alias(&("v".into(), 10), ("v".into(), 0))
            .expect("fits")
    );
    assert_eq!(degraded(&store, &project, 0), ["v"]);
}

#[test]
fn a_still_uploaded_clean_is_not_degraded() {
    let project = project();
    let mut store = FrameStore::default();
    store.insert_image("i".into(), false).expect("stored");
    store.insert(("v".into(), 4_000), true).expect("stored");
    assert_eq!(degraded(&store, &project, 0), Vec::<String>::new());
    store.insert_image("i".into(), true).expect("stored");
    assert_eq!(degraded(&store, &project, 0), ["i"]);
}
