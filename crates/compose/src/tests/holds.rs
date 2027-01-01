use alpha2_model::{Clip, Project, TimeMap, TrackKind};
use serde_json::{Value, json};

use super::{SECOND, compile, project};

fn cell(length: &str, seconds: i64, cell: &Value) -> Project {
    project(&compile(
        &json!({"body": {"type": "grid", "length": length, "children": [
        {"type": "color", "color": "#0000ff", "duration": seconds}, cell]}}),
    ))
}

fn span(clip: &Clip) -> (i64, i64) {
    (
        clip.timeline_range.start().ticks(),
        clip.timeline_range.end().ticks(),
    )
}

fn source(clip: &Clip) -> (i64, i64) {
    (
        clip.source_range.start().ticks(),
        clip.source_range.end().ticks(),
    )
}

fn seconds(ranges: &[(i64, i64)]) -> Vec<(i64, i64)> {
    ranges
        .iter()
        .map(|(start, end)| (start * SECOND, end * SECOND))
        .collect()
}

fn text(seconds: i64) -> Value {
    json!({"type": "text", "text": "A", "duration": seconds})
}

#[test]
fn a_held_cell_plays_its_own_length_and_holds_its_last_frame() {
    let project = cell(
        "longest_freeze",
        3,
        &json!({"type": "media", "path": "wide.mp4", "duration": 1}),
    );
    let clips = &project.timeline.tracks[1].clips;
    assert_eq!(
        clips.iter().map(span).collect::<Vec<_>>(),
        seconds(&[(0, 1), (1, 3)])
    );
    assert_eq!(source(&clips[0]), (0, SECOND));
    let held = SECOND - SECOND / 30;
    assert_eq!(
        clips[1].time_map,
        TimeMap::Freeze {
            source_time: alpha2_time::MediaTime::from_ticks(held)
        }
    );
}

#[test]
fn a_looped_cell_repeats_its_own_length() {
    let project = cell(
        "longest_loop",
        3,
        &json!({"type": "media", "path": "wide.mp4", "duration": 1}),
    );
    let clips = &project.timeline.tracks[1].clips;
    assert_eq!(clips.len(), 1);
    assert_eq!(
        (span(&clips[0]), source(&clips[0])),
        ((0, 3 * SECOND), (0, SECOND))
    );
    assert!(matches!(clips[0].time_map, TimeMap::Loop { .. }));
}

#[test]
fn a_cell_trimmed_to_its_length_is_the_cell_given_that_length() {
    for length in ["longest_freeze", "longest_loop"] {
        let trimmed = json!({"type": "media", "path": "wide.mp4", "trim_end": 1});
        let given = json!({"type": "media", "path": "wide.mp4", "duration": 1});
        assert_eq!(
            cell(length, 3, &trimmed),
            cell(length, 3, &given),
            "{length}"
        );
    }
}

#[test]
fn the_shortest_cell_ends_the_grid() {
    let project = cell(
        "shortest",
        3,
        &json!({"type": "media", "path": "wide.mp4", "duration": 1}),
    );
    assert!(
        project
            .timeline
            .tracks
            .iter()
            .all(|track| { track.clips.iter().map(span).collect::<Vec<_>>() == [(0, SECOND)] })
    );
}

#[test]
fn a_held_sequence_gives_the_rest_to_its_last_child() {
    let clip = json!({"type": "media", "path": "wide.mp4", "duration": 1});
    let project = cell(
        "longest_freeze",
        5,
        &json!({"type": "sequence", "children": [text(1), clip]}),
    );
    let clips = &project.timeline.tracks[1].clips;
    assert_eq!(
        clips.iter().map(span).collect::<Vec<_>>(),
        seconds(&[(0, 1), (1, 2), (2, 5)])
    );
    assert!(matches!(clips[2].time_map, TimeMap::Freeze { .. }));
}

#[test]
fn a_looped_sequence_plays_again_and_is_cut_at_the_end() {
    let clip = json!({"type": "media", "path": "wide.mp4", "duration": 1});
    let project = cell(
        "longest_loop",
        5,
        &json!({"type": "sequence", "children": [text(1), clip]}),
    );
    let clips = &project.timeline.tracks[1].clips;
    assert_eq!(
        clips.iter().map(span).collect::<Vec<_>>(),
        seconds(&[(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)])
    );
    assert_eq!(source(&clips[3]), (0, SECOND));
}

#[test]
fn a_pass_cut_short_shows_what_it_shows_whole() {
    let project = cell(
        "longest_loop",
        5,
        &json!({"type": "sequence", "children": [
            {"type": "media", "path": "wide.mp4", "duration": 3, "when_long": "stretch"}]}),
    );
    let clips = &project.timeline.tracks[1].clips;
    assert_eq!(
        clips.iter().map(span).collect::<Vec<_>>(),
        seconds(&[(0, 3), (3, 5)])
    );
    assert_eq!(source(&clips[0]), (0, 10 * SECOND));
    assert_eq!(source(&clips[1]), (0, 20 * SECOND / 3));
}

#[test]
fn a_looped_node_enters_once_and_its_children_in_each_pass() {
    let fade = json!({"type": "fade", "duration": 0.5});
    let fades = |cell: &Value| {
        let project = self::cell("longest_loop", 4, cell);
        project.timeline.tracks[1]
            .clips
            .iter()
            .map(|clip| {
                matches!(
                    clip.visual.opacity,
                    alpha2_model::Animated::Keyframes { .. }
                )
            })
            .collect::<Vec<_>>()
    };
    let inner = json!({"type": "text", "text": "A", "duration": 2, "enter": fade});
    assert_eq!(
        fades(&json!({"type": "sequence", "children": [inner]})),
        [true, true]
    );
    assert_eq!(
        fades(&json!({"type": "sequence", "enter": fade, "children": [text(2)]})),
        [true, false]
    );
}

#[test]
fn a_looped_stack_keeps_its_children_in_step() {
    let project = cell(
        "longest_loop",
        20,
        &json!({"type": "stack", "children": [
            {"type": "media", "path": "wide.mp4"},
            {"type": "captions", "cues": [{"start": 1, "end": 2, "text": "one"}]}]}),
    );
    let cues = project
        .timeline
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Caption)
        .flat_map(|track| &track.captions.as_ref().expect("captions").cues)
        .map(|cue| cue.timeline_range.start().ticks())
        .collect::<Vec<_>>();
    assert_eq!(cues, [SECOND, 11 * SECOND]);
}

#[test]
fn a_looped_video_with_its_label_stays_one_clip() {
    let project = cell(
        "longest_loop",
        20,
        &json!({"type": "stack", "children": [
            {"type": "media", "path": "wide.mp4"}, {"type": "text", "text": "label"}]}),
    );
    assert!(
        project
            .timeline
            .tracks
            .iter()
            .all(|track| track.clips.len() == 1)
    );
}

#[test]
fn a_held_group_holds_its_last_frame_in_one_clip() {
    let group = json!({"type": "group", "children": [
        {"type": "media", "path": "wide.mp4", "duration": 1}]});
    let project = cell("longest_freeze", 3, &group);
    let [clip] = project.timeline.tracks[1].clips.as_slice() else {
        panic!("one clip");
    };
    assert_eq!((span(clip), source(clip)), ((0, 3 * SECOND), (0, SECOND)));
    let shown = |tick: i64| {
        alpha2_eval::picture_source_time(
            clip.timeline_range,
            clip.source_range,
            &clip.time_map,
            project.settings.frame_rate,
            alpha2_time::MediaTime::from_ticks(tick),
        )
        .expect("inside the clip")
        .ticks()
    };
    let last = SECOND - SECOND / 30;
    assert_eq!([0, SECOND / 2, last], [0, SECOND / 2, last].map(shown));
    assert_eq!([SECOND, 2 * SECOND, 3 * SECOND - 1].map(shown), [last; 3]);
}

#[test]
fn a_counter_counts_over_its_own_length_and_holds() {
    let project = cell(
        "longest_freeze",
        3,
        &json!({"type": "counter", "start": 0, "end": 1000, "duration": 1}),
    );
    let layout = serde_json::to_value(&project.sources[1].generator).expect("serializes");
    let keys = &layout["root"]["children"][0]["text"]["keyframes"];
    let last = keys.as_array().and_then(|keys| keys.last()).expect("keys");
    assert_eq!(
        (&last["time"], &last["value"]),
        (&json!(SECOND - SECOND / 30), &json!("1000"))
    );
}

#[test]
fn a_loop_of_passes_too_short_to_hold_is_refused() {
    let error = super::compile_error(&json!({"body": {"type": "grid", "length": "longest_loop",
        "children": [{"type": "color", "duration": 600}, {"type": "sequence", "children": [
            {"type": "color", "duration": 0.001}]}]}}));
    assert!(
        error.starts_with("spec.body.children[1]: with pass 4096 one of its tracks holds 4097"),
        "{error}"
    );
}

#[test]
fn a_cell_that_lasts_no_time_is_left_out_of_a_repeating_grid() {
    let red = json!({"type": "color", "color": "#ff0000", "duration": 1});
    let none = json!({"type": "sequence", "transition": {"type": "crossfade", "duration": 0.2},
        "children": [{"type": "color", "duration": 0.1}, {"type": "color", "duration": 0.03}]});
    for length in ["longest_loop", "longest_freeze"] {
        let compiled = compile(&json!({"body": {"type": "grid", "length": length,
            "children": [none, red]}}));
        assert_eq!(super::visual_clips(&compiled).len(), 1, "{length}");
    }
}

#[test]
fn a_repeat_cut_before_its_matte_starts_keeps_what_the_matte_leaves() {
    let cut = |invert: bool| {
        compile(
            &json!({"body": {"type": "grid", "length": "longest_loop", "children": [
                {"type": "matte", "duration": 2, "invert": invert,
                    "content": {"type": "media", "path": "talk.mp4"},
                    "by": {"type": "color", "color": "#ffffff", "at": 1}},
                {"type": "color", "color": "#ff0000", "duration": 2.5},
            ]}}),
        )
    };
    for invert in [false, true] {
        let project = project(&cut(invert));
        let clips = |kind| {
            let tracks = project.timeline.tracks.iter();
            tracks
                .filter(move |track| track.kind == kind)
                .flat_map(|track| &track.clips)
                .filter(|clip| clip.timeline_range.start().ticks() == 2 * SECOND)
                .collect::<Vec<_>>()
        };
        let shown = clips(TrackKind::Video);
        assert_eq!(shown.len(), usize::from(invert));
        assert!(shown.iter().all(|clip| clip.matte.is_none()));
        assert_eq!(clips(TrackKind::Audio).len(), usize::from(!invert));
    }
}
