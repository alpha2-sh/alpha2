use std::collections::BTreeSet;

use alpha2_eval::{ActiveIndex, frame_needs};
use alpha2_model::{Project, TrackKind};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use super::{SECOND, compile, compile_error, project, tracks};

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
        let frame =
            120_000 * rate["den"].as_i64().unwrap_or(1) / rate["num"].as_i64().unwrap_or(30);
        let is_cut_through = [second, second + SECOND]
            .iter()
            .any(|edge| (1..=frame).contains(&(edge - time)));
        let is_backward = nodes.iter().any(|node| node["reverse"] == true);
        let slack = match (is_backward, is_cut_through) {
            (false, _) => 0,
            (true, false) => 3,
            (true, true) => 2 * frame,
        };
        let is_found = |(file, at): &(String, i64)| {
            let mut found = found.iter();
            found.any(|(other, found)| file == other && (found - at).abs() <= slack)
        };
        assert!(
            wanted.iter().all(is_found),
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
        for part in &parts {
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

fn scene(words: &str) -> Value {
    json!({"type": "stack", "duration": 3, "children": [
        {"type": "media", "path": "slides/01.jpg"}, {"type": "text", "text": words}]})
}

#[test]
fn layered_scenes_join_as_one_picture_each_over_as_many_tracks_as_one_has_layers() {
    let eased = json!({"type": "cubic_bezier", "x1": 0.5, "y1": 0.0, "x2": 0.5, "y2": 1.0});
    for count in [2, 129, 300] {
        let scenes = (0..count).map(|index| scene(&index.to_string()));
        let compiled = compile(&json!({"body": {"type": "sequence", "children":
            scenes.collect::<Vec<_>>(), "transition": {"type": "circle-open", "duration": 1,
                "easing": eased}}}));
        let tracks = tracks(&compiled);
        assert_eq!(tracks.len(), 2);
        let joins = tracks[0]["transitions"].as_array().expect("transitions");
        assert_eq!(joins.len(), count - 1);
        assert_eq!(joins[0]["effect"]["id"], "alpha2.transition.circle-open");
        assert_eq!(joins[0]["easing"], eased);
        let over = |track: &Value| {
            let clips = track["clips"].as_array().expect("clips");
            let range = |clip: &Value, end: &str| clip["timeline_range"][end].as_i64();
            clips
                .iter()
                .map(|clip| (range(clip, "start"), range(clip, "end")))
                .collect::<Vec<_>>()
        };
        let at = |start: i64, end: i64| (Some(start * SECOND), Some(end * SECOND));
        assert_eq!(over(&tracks[0])[..3], [at(0, 2), at(2, 3), at(2, 3)]);
        assert_eq!(over(&tracks[1])[0], at(0, 2));
    }
}

#[test]
fn a_scene_that_changes_what_is_under_it_fades_by_its_layers_and_takes_no_other_kind() {
    let inverted = json!({"type": "stack", "duration": 3, "children": [
        {"type": "media", "path": "slides/01.jpg"},
        {"type": "adjustment", "effects": [{"effect": "invert"}]}]});
    let multiplied = json!({"type": "group", "duration": 3, "blend": "multiply", "children": [
        {"type": "media", "path": "slides/01.jpg"}]});
    for acting in [inverted, multiplied] {
        for children in [json!([acting, scene("x")]), json!([scene("x"), acting])] {
            let faded = project(&compile(&sequence("crossfade", &json!(30), &children)));
            let tracks = &faded.timeline.tracks;
            assert!(tracks.iter().all(|track| track.transitions.is_empty()));
            let at = |clip: &alpha2_model::Clip, time: i64| {
                alpha2_eval::sample_scalar(
                    &clip.visual.opacity,
                    MediaTime::from_ticks(time),
                    &alpha2_eval::SampleContext::NONE,
                )
            };
            for clip in tracks.iter().flat_map(|track| &track.clips) {
                let leaves = clip.timeline_range.start() == MediaTime::ZERO;
                let wanted = if leaves {
                    [1.0, 0.5, 0.0]
                } else {
                    [0.0, 0.5, 1.0]
                };
                let found = [4, 5, 6].map(|half| at(clip, half * SECOND / 2));
                assert_eq!(found, wanted);
            }
            let refused = compile_error(&sequence("wipe-left", &json!(30), &children));
            assert!(
                refused.starts_with("spec.body.children[1]: a wipe-left transition joins two"),
                "{refused}"
            );
        }
    }
}

#[test]
fn a_join_takes_in_an_inner_transition_that_crosses_its_edge() {
    let photo =
        |seconds: f64| json!({"type": "media", "path": "slides/01.jpg", "duration": seconds});
    let inner = json!({"type": "sequence", "children": [photo(3.0), photo(2.5)],
        "transition": {"type": "wipe-left", "duration": 2}});
    let joined = project(&compile(&sequence(
        "crossfade",
        &json!(30),
        &json!([inner, photo(3.0)]),
    )));
    let [track] = joined.timeline.tracks.as_slice() else {
        panic!("one track");
    };
    let [inner] = track.transitions.as_slice() else {
        panic!(
            "only the join is left on the track: {:?}",
            track.transitions
        );
    };
    let side = track.clips.iter().find(|clip| clip.id == inner.from_clip);
    let side = side.expect("the side");
    assert_eq!(side.timeline_range.start().ticks(), SECOND);
    assert_eq!(side.timeline_range.end().ticks(), 7 * SECOND / 2);
}

#[test]
fn sounds_alone_cross_over_without_a_picture() {
    let sound = json!({"type": "audio", "path": "music.m4a", "duration": 5});
    let joined = project(&compile(&sequence(
        "crossfade",
        &json!(30),
        &json!([sound, sound]),
    )));
    let videos = joined
        .timeline
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video)
        .flat_map(|track| &track.clips);
    assert_eq!(joined.compositions, []);
    assert!(videos.count() <= 1);
}

#[test]
fn a_repeating_matte_goes_into_a_join_whole() {
    let matted = json!({"type": "matte", "duration": 6, "content":
            {"type": "media", "path": "slides/01.jpg"},
        "by": {"type": "media", "path": "wide.mp4", "trim_end": 1.3, "loop": true}});
    let photo = json!({"type": "media", "path": "slides/01.jpg", "duration": 3});
    let joined = project(&compile(&sequence(
        "wipe-left",
        &json!(30),
        &json!([photo, matted]),
    )));
    assert_eq!(joined.timeline.tracks.len(), 1);
    assert_eq!(joined.timeline.tracks[0].clips.len(), 2);
}

#[test]
fn a_matte_with_nothing_to_show_yet_joins_as_a_blank() {
    let photo = json!({"type": "media", "path": "slides/01.jpg", "duration": 3});
    let late = json!({"type": "matte", "duration": 3, "by": {"type": "color"},
        "content": {"type": "media", "path": "slides/01.jpg", "at": 1}});
    let joined = compile(&sequence("wipe-left", &json!(30), &json!([photo, late])));
    let transition = &tracks(&joined)[0]["transitions"][0];
    assert_eq!(transition["to_clip"], tracks(&joined)[0]["clips"][1]["id"]);
}
