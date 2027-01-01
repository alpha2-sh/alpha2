use std::collections::BTreeSet;

use alpha2_eval::{ActiveIndex, frame_needs};
use alpha2_model::{Project, TrackKind};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use super::{SECOND, compile, project, tracks};

fn sequence(transition: &str, rate: &Value, children: &Value) -> Value {
    json!({"canvas": {"width": 640, "height": 360, "frame_rate": rate}, "body": {
        "type": "sequence", "transition": {"type": transition, "duration": 1},
        "children": children}})
}

fn frames_shown(project: &Project, index: &ActiveIndex, time: i64) -> BTreeSet<(String, i64)> {
    let needs = frame_needs(project, index, MediaTime::from_ticks(time)).expect("evaluates");
    needs
        .into_iter()
        .map(|need| {
            let source = project
                .sources
                .iter()
                .find(|source| source.id == need.source_id);
            let file = source.expect("a source").locator.clone();
            (file, need.media_time.ticks())
        })
        .collect()
}

fn indexed(spec: &Value) -> (Project, ActiveIndex) {
    let project = project(&compile(spec));
    let index = ActiveIndex::build(&project).expect("a valid project");
    (project, index)
}

fn assert_shows_what_its_nodes_show(transition: &str, rate: &Value, nodes: [&Value; 2]) {
    let (joined, index) = indexed(&sequence(transition, rate, &json!(nodes)));
    let alone = nodes.map(|node| indexed(&sequence(transition, rate, &json!([node]))));
    let length = |project: &Project| {
        let clips = project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips);
        let ends = clips.map(|clip| clip.timeline_range.end().ticks());
        ends.max().expect("a clip")
    };
    let second = nodes[0]["duration"].as_f64().expect("a duration");
    #[expect(clippy::cast_possible_truncation, reason = "a test's length")]
    let second = (second * 120_000.0).round() as i64 - SECOND;
    let end = second + length(&alone[1].0).max(SECOND);
    let frames = (0..).map(|frame| {
        joined
            .settings
            .frame_rate
            .frame_start(frame)
            .expect("a frame")
    });
    for time in frames.map(MediaTime::ticks).take_while(|time| *time < end) {
        let mut wanted = frames_shown(&alone[0].0, &alone[0].1, time);
        if time >= second {
            wanted.extend(frames_shown(&alone[1].0, &alone[1].1, time - second));
        }
        let found = frames_shown(&joined, &index, time);
        assert!(
            found.is_superset(&wanted),
            "{transition} at {time} of {rate}: {nodes:?}: {found:?}, not {wanted:?}"
        );
    }
}

#[test]
fn a_join_of_a_video_in_parts_shows_the_frames_its_parts_show() {
    let photo = json!({"type": "media", "path": "slides/01.jpg", "duration": 4});
    let video = |extra: Value| {
        let mut node = json!({"type": "media", "path": "wide.mp4", "duration": 3,
            "trim_start": 2, "trim_end": 4.5});
        for (key, value) in extra.as_object().expect("fields") {
            node[key] = value.clone();
        }
        node
    };
    let parts = [
        video(json!({})),
        video(json!({"reverse": true})),
        video(json!({"trim_end": 6.25, "speed": 1.7})),
        video(json!({"reverse": true, "trim_end": 6.25, "speed": 1.7})),
        video(json!({"when_short": "blank"})),
        video(json!({"trim_end": 2.7})),
        video(json!({"trim_end": 2.7, "when_short": "blank"})),
        video(json!({"speed_points": [{"at": 0, "speed": 1}, {"at": 2, "speed": 1.5}]})),
    ];
    for rate in [
        json!({"num": 30, "den": 1}),
        json!({"num": 24_000, "den": 1001}),
        json!({"num": 90, "den": 1}),
    ] {
        let on_the_grid = |part: &&Value| part["reverse"].is_null() || rate["num"] == 30;
        for part in parts.iter().filter(on_the_grid) {
            assert_shows_what_its_nodes_show("wipe-left", &rate, [part, &photo]);
            assert_shows_what_its_nodes_show("wipe-left", &rate, [&photo, part]);
        }
        assert_shows_what_its_nodes_show("wipe-left", &rate, [&parts[2], &parts[5]]);
    }
}

#[test]
fn a_video_that_goes_blank_joins_by_the_themes_crossfade() {
    let compiled = compile(
        &json!({"body": {"type": "slideshow", "seconds": 12, "items": [
        {"type": "media", "path": "wide.mp4", "when_short": "blank"}, "slides/01.jpg"]}}),
    );
    assert_eq!(
        tracks(&compiled)[0]["transitions"].as_array().map(Vec::len),
        Some(1)
    );
}

#[test]
fn a_side_made_for_a_join_keeps_the_sound_of_its_video_whole() {
    let spec = |transition: &str| {
        sequence(
            transition,
            &json!(30),
            &json!([
            {"type": "media", "path": "wide.mp4", "duration": 10.5},
            {"type": "media", "path": "slides/01.jpg", "duration": 3}]),
        )
    };
    let heard = |transition: &str| {
        let project = project(&compile(&spec(transition)));
        let audible = project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips);
        let audible = audible.filter(|clip| {
            let source = project
                .sources
                .iter()
                .find(|source| source.id == clip.source_id);
            source.is_some_and(alpha2_model::MediaSource::is_audible)
                && !clip.audio.muted
                && !matches!(clip.time_map, alpha2_model::TimeMap::Freeze { .. })
        });
        let heard = audible.map(|clip| {
            (
                clip.timeline_range,
                clip.source_range,
                clip.time_map.clone(),
                clip.audio.clone(),
            )
        });
        heard.collect::<Vec<_>>()
    };
    let joined = heard("wipe-left");
    assert_eq!(joined.len(), 1);
    assert_eq!(joined, heard("crossfade"));
}

#[test]
fn a_join_of_two_photos_needs_no_composition() {
    let photo = json!({"type": "media", "path": "slides/01.jpg", "duration": 3});
    let compiled = compile(&sequence("wipe-left", &json!(30), &json!([photo, photo])));
    assert_eq!(compiled["project"]["compositions"], json!([]));
    let clips = project(&compiled).timeline.tracks[0].clips.len();
    assert_eq!(clips, 2);
}

#[test]
fn a_join_uses_one_track_and_ids_of_their_own() {
    let part = json!({"type": "media", "path": "wide.mp4", "duration": 3, "trim_end": 1.5});
    let compiled = compile(&sequence(
        "wipe-left",
        &json!(30),
        &json!([part, part, part]),
    ));
    let project = project(&compiled);
    let videos = project
        .timeline
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video);
    assert_eq!(videos.count(), 1);
    let clips = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips);
    let ids = clips
        .clone()
        .map(|clip| clip.id.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(ids.len(), clips.count());
}
