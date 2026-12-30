//! Updates that send only the parts of a project the player lacks.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use alpha2_time::MediaTime;
use serde_json::json;

use super::tests::{SECOND, project_json, queueing_player};
use super::{Command, Player, PlayerRequest, coalesce};
use crate::Alpha2Error;
use crate::project_update::ProjectPart;

const DRAWING: u64 = 7;

fn request(project_json: String) -> PlayerRequest {
    PlayerRequest {
        project_json,
        ..PlayerRequest::default()
    }
}

fn drawing(id: &str) -> ProjectPart {
    let constant = |value| json!({"mode": "constant", "value": value});
    let source = json!({"id": id, "kind": "generated", "generator": {"type": "shapes", "items": [
        {"type": "rectangle", "center": constant(json!({"x": 0.5, "y": 0.5})),
            "size": constant(json!({"x": 0.25, "y": 0.5}))},
        {"type": "fill", "paint": constant(json!({"type": "solid", "color":
            {"red": 1, "green": 1, "blue": 1, "alpha": 1}}))}
    ]}});
    ProjectPart {
        key: DRAWING,
        json: source.to_string(),
        left_out: None,
    }
}

fn skeleton(start: i64) -> PlayerRequest {
    let project = json!({
        "schema_version": 1, "id": "p", "name": "p",
        "settings": {"width": 16, "height": 16, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48_000},
        "sources": [],
        "timeline": {"tracks": [{"id": "t", "name": "t", "kind": "video", "clips": [
            {"id": "c", "source_id": "drawing",
                "timeline_range": {"start": start, "end": start + SECOND},
                "source_range": {"start": 0, "end": SECOND}}
        ]}]}
    });
    request(project.to_string())
}

fn left_out(key: u64) -> String {
    json!([{"place": "/sources", "index": 0, "key": key}]).to_string()
}

fn drag(player: &Player, start: i64, parts: Vec<ProjectPart>) -> Result<(), Alpha2Error> {
    player.update_parts(skeleton(start), left_out(DRAWING), parts)
}

fn clip_start(player: &Player) -> i64 {
    let given = player.given();
    let clip = &given.project().timeline.tracks[0].clips[0];
    clip.timeline_range.start().ticks()
}

#[test]
fn parts_first_sent_in_a_skipped_update_are_known() {
    let (player, queued) = queueing_player();
    drag(&player, 0, vec![drawing("drawing")]).expect("sent");
    for start in [1, 2] {
        drag(&player, start * SECOND, Vec::new()).expect("held");
    }
    let shown = coalesce(queued.try_iter().collect());
    let [Command::Update(newest, _)] = &shown[..] else {
        panic!("{} commands", shown.len());
    };
    assert_eq!(newest.revision, 3);
    let clip = &newest.project().timeline.tracks[0].clips[0];
    assert_eq!(clip.timeline_range.start().ticks(), 2 * SECOND);
    assert_eq!(newest.project().sources.len(), 1);
}

#[test]
fn a_refused_update_by_parts_changes_nothing() {
    let (player, queued) = queueing_player();
    drag(&player, 0, vec![drawing("drawing")]).expect("sent");
    let generation = player.given().snapshot.generation();
    let refusals = [
        ("another key", skeleton(SECOND), left_out(8), Vec::new()),
        (
            "no place",
            skeleton(SECOND),
            json!([{"place": "/nowhere", "index": 0, "key": DRAWING}]).to_string(),
            Vec::new(),
        ),
        (
            "past the end",
            skeleton(SECOND),
            json!([{"place": "/sources", "index": 1, "key": DRAWING}]).to_string(),
            Vec::new(),
        ),
        ("no list", skeleton(SECOND), "{".to_owned(), Vec::new()),
        (
            "a clip of no source",
            skeleton(SECOND),
            left_out(DRAWING),
            vec![drawing("other")],
        ),
        (
            "a scale out of range",
            PlayerRequest {
                preview_scale: Some(9.0),
                ..skeleton(SECOND)
            },
            left_out(9),
            vec![ProjectPart {
                key: 9,
                ..drawing("drawing")
            }],
        ),
    ];
    for (name, request, left_out, parts) in refusals {
        let refused = player.update_parts(request, left_out, parts);
        assert!(
            matches!(refused, Err(Alpha2Error::InvalidInput { .. })),
            "{name}: {refused:?}"
        );
        assert!(player.holds(DRAWING) && !player.holds(9), "{name}");
    }
    assert_eq!(player.given().snapshot.generation(), generation);
    assert_eq!(player.revisions.load(Ordering::Acquire), 1);
    assert_eq!(queued.try_iter().count(), 1);
    drag(&player, SECOND, Vec::new()).expect("still held");
    assert_eq!(clip_start(&player), SECOND);
}

#[test]
fn an_update_with_the_complete_text_forgets_every_part() {
    let (player, _queued) = queueing_player();
    drag(&player, 0, vec![drawing("drawing")]).expect("sent");
    let refused = player.update(request("{\"schema_version\": 1}".into()));
    assert!(refused.is_err() && player.holds(DRAWING));
    let text = project_json(&[("a", "a.mp4")]);
    player.update(request(text)).expect("loads");
    assert!(!player.holds(DRAWING));
    assert!(drag(&player, SECOND, Vec::new()).is_err());
    drag(&player, SECOND, vec![drawing("drawing")]).expect("sent again");
}

#[test]
fn an_update_goes_on_with_the_plan_of_a_drawing_it_did_not_change() {
    let (player, _queued) = queueing_player();
    let shown = [(0, vec![drawing("drawing")]), (SECOND, Vec::new())].map(|(start, parts)| {
        drag(&player, start, parts).expect("update");
        (start, Arc::clone(&player.given().snapshot))
    });
    let [before, after] = shown.each_ref().map(|(start, snapshot)| {
        let frame = snapshot.evaluate(MediaTime::from_ticks(*start));
        std::ptr::from_ref(frame.expect("evaluates").visual[0].plan.expect("a plan"))
    });
    assert!(std::ptr::eq(before, after));
}

#[test]
fn a_shown_project_does_not_keep_its_text() {
    let (player, _queued) = queueing_player();
    let text = project_json(&[("a", "a.mp4")]);
    player.update(request(text)).expect("loads");
    assert_eq!(player.given().request.project_json, "");
}

#[test]
fn a_part_may_leave_out_parts_of_its_own() {
    let (player, _queued) = queueing_player();
    let complete = drawing("drawing");
    let mut source: serde_json::Value = serde_json::from_str(&complete.json).expect("JSON");
    let item = source["generator"]["items"]
        .as_array_mut()
        .expect("items")
        .remove(0);
    let parts = vec![
        ProjectPart {
            json: source.to_string(),
            left_out: Some(
                json!([{"place": "/generator/items", "index": 0, "key": 8}]).to_string(),
            ),
            ..complete.clone()
        },
        ProjectPart {
            key: 8,
            json: item.to_string(),
            left_out: None,
        },
    ];
    drag(&player, 0, parts).expect("nested");
    let nested = player.given().project().clone();
    drag(&player, 0, vec![complete]).expect("complete");
    assert_eq!(&nested, player.given().project());
}
