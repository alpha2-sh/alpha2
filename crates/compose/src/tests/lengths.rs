use serde_json::{Value, json};

use super::{SECOND, compile, project};

const NONE: [&str; 0] = [];

fn text(text: &str, seconds: i64) -> Value {
    json!({"type": "text", "text": text, "duration": seconds})
}

fn end(compiled: &Value) -> i64 {
    project(compiled)
        .timeline
        .tracks
        .iter()
        .flat_map(|track| {
            let clips = track.clips.iter().map(|clip| clip.timeline_range);
            let cues = track.captions.iter().flat_map(|captions| &captions.cues);
            clips.chain(cues.map(|cue| cue.timeline_range))
        })
        .map(|range| range.end().ticks())
        .max()
        .expect("something is placed")
}

fn warnings(compiled: &Value) -> Vec<&str> {
    compiled["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .map(|warning| warning.as_str().expect("text"))
        .collect()
}

#[test]
fn a_video_lasts_its_bodys_own_length() {
    let bodies = [
        (
            5,
            json!({"type": "sequence", "duration": 5, "children": [text("A", 2)]}),
        ),
        (
            5,
            json!({"type": "stack", "duration": 5, "children": [text("A", 2)]}),
        ),
        (
            12,
            json!({"type": "media", "path": "wide.mp4", "duration": 12, "when_short": "blank"}),
        ),
        (
            5,
            json!({"type": "sequence", "children": [text("A", 2),
                {"type": "stack", "duration": 3, "children": [text("B", 1)]}]}),
        ),
        (
            12,
            json!({"type": "box", "duration": 12, "children": [
                {"type": "media", "path": "wide.mp4", "duration": 10}]}),
        ),
    ];
    for (seconds, body) in bodies {
        let silent = compile(&json!({"body": body}));
        assert_eq!(end(&silent), seconds * SECOND, "{body}");
        assert_eq!(warnings(&silent), NONE, "{body}");
        let music = compile(&json!({
            "body": body,
            "audio": [{"type": "music_bed", "path": "music.m4a"}],
        }));
        assert_eq!(end(&music), seconds * SECOND, "{body} with music");
    }
}

#[test]
fn a_body_that_fills_its_length_gets_no_filler() {
    let compiled = compile(&json!({"body": text("A", 2)}));
    assert_eq!(project(&compiled).timeline.tracks.len(), 1);
}

#[test]
fn a_staggered_child_whose_turn_comes_after_the_end_never_shows() {
    let children =
        ["ONE", "TWO", "THREE", "FOUR", "FIVE"].map(|word| json!({"type": "text", "text": word}));
    let compiled = compile(&json!({"body": {
        "type": "stack", "duration": 3, "stagger": 1, "enter": {"type": "fade", "duration": 0.5},
        "children": children,
    }}));
    let project = project(&compiled);
    let opacity = |track: usize, second: f64| {
        #[expect(clippy::cast_possible_truncation, reason = "a few seconds")]
        #[expect(clippy::cast_precision_loss, reason = "a few seconds")]
        let time = alpha2_time::MediaTime::from_ticks((second * SECOND as f64) as i64);
        alpha2_eval::sample_scalar(
            &project.timeline.tracks[track].clips[0].visual.opacity,
            time,
            &alpha2_eval::SampleContext::NONE,
        )
    };
    for time in [0.0, 1.0, 2.9] {
        assert!(opacity(3, time).abs() < 1e-6, "FOUR at {time}");
        assert!(opacity(4, time).abs() < 1e-6, "FIVE at {time}");
    }
    assert!(opacity(2, 1.9).abs() < 1e-6);
    assert!((opacity(2, 2.75) - 1.0).abs() < 1e-6);
    assert_eq!(
        warnings(&compiled),
        [
            "spec.body.children[3]: its entrance would start at 3 s, when it has ended, so it \
             never comes in",
            "spec.body.children[4]: its entrance would start at 4 s, when it has ended, so it \
             never comes in",
        ]
    );
}

#[test]
fn children_past_a_sequences_length_are_warned_about() {
    let sequence = |count: usize| {
        compile(&json!({"duration": 3, "body": {"type": "sequence",
            "children": (0..count).map(|_| text("A", 2)).collect::<Vec<_>>()}}))
    };
    let late = |index: usize| {
        format!("spec.body.children[{index}]: it starts after its parent ends, so it is not shown")
    };
    assert_eq!(warnings(&sequence(2)), NONE);
    assert_eq!(warnings(&sequence(3)), [late(2)]);
    assert_eq!(warnings(&sequence(5)), [late(2), late(3), late(4)]);
}

#[test]
fn a_raw_fragment_past_the_end_is_warned_about() {
    let fill = json!({"id": "raw-fill", "kind": "generated", "generator": {"type": "fill",
        "paint": {"type": "solid", "color": {"red": 0, "green": 1, "blue": 0, "alpha": 1}}}});
    let clips = json!({"type": "raw", "sources": [fill], "tracks": [{
        "id": "raw-track", "name": "raw", "kind": "video", "clips": [{
            "id": "raw-clip", "source_id": "raw-fill",
            "timeline_range": {"start": 0, "end": 5 * SECOND},
            "source_range": {"start": 0, "end": 5 * SECOND}}]}]});
    let cues = json!({"type": "raw", "tracks": [{
        "id": "raw-track", "name": "raw", "kind": "caption", "clips": [],
        "captions": {"style": {}, "cues": [
            {"timeline_range": {"start": 0, "end": 5 * SECOND}, "text": "late"}]}}]});
    let message = "spec.overlays[0]: it lasts to 5 s, past the video's end at 1 s, so the video \
                   is longer than its length";
    for raw in [clips, cues] {
        let compile = |seconds: i64| {
            compile(
                &json!({"duration": seconds, "body": {"type": "color", "duration": 1},
                "overlays": [raw]}),
            )
        };
        assert_eq!(warnings(&compile(1)), [message]);
        let fits = compile(5);
        assert_eq!(warnings(&fits), NONE);
        assert_eq!(project(&fits).timeline.tracks.len(), 2, "no filler");
    }
}
