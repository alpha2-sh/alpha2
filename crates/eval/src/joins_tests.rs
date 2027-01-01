use crate::edit::{EditRequest, apply};
use crate::{ActiveIndex, frame_needs};
use alpha2_model::Project;
use alpha2_time::MediaTime;
use serde_json::{Value, json};

const FRAME: i64 = 4_000;

fn project(clips: &Value) -> Project {
    project_mixing(clips, &json!([]))
}

fn project_mixing(clips: &Value, transitions: &Value) -> Project {
    let project = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [
            { "id": "v", "kind": "video", "locator": "v.mp4" },
            { "id": "w", "kind": "video", "locator": "w.mp4" }
        ],
        "compositions": [
            { "id": "echo", "output": "both", "nodes": [
                { "id": "clip", "op": { "type": "clip" } },
                { "id": "earlier", "op": { "type": "time_offset", "input": "clip", "offset": -10 * FRAME } },
                { "id": "both", "op": { "type": "merge", "layers": [{ "input": "earlier" }, { "input": "clip" }] } } ] },
            { "id": "ahead", "output": "later", "nodes": [
                { "id": "clip", "op": { "type": "clip" } },
                { "id": "later", "op": { "type": "time_offset", "input": "clip", "offset": 10 * FRAME } } ] }
        ],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": clips, "transitions": transitions }] }
    });
    Project::from_json(&project.to_string()).expect("valid project")
}

fn clip(id: &str, timeline: (i64, i64), source: (i64, i64), map: &Value, look: &str) -> Value {
    json!({
        "id": id, "source_id": "v", "time_map": map, "composition": { "id": look },
        "timeline_range": { "start": timeline.0, "end": timeline.1 },
        "source_range": { "start": source.0, "end": source.1 }
    })
}

fn cut(project: &Project, times: &[i64]) -> Project {
    let request: EditRequest = serde_json::from_value(json!({
        "op": "split_at", "target": { "track": "t" },
        "times": { "list": times, "anchor": { "type": "timeline" } }
    }))
    .expect("request");
    let (edited, report) = apply(project, &request).expect("split");
    assert_eq!(report.skipped.len(), 0);
    edited.into_project()
}

fn read(project: &Project, time: i64) -> Vec<(String, i64)> {
    let index = ActiveIndex::build(project).expect("index");
    frame_needs(project, &index, MediaTime(time))
        .expect("evaluates")
        .into_iter()
        .map(|need| (need.source_id.to_string(), need.media_time.ticks()))
        .collect()
}

fn worst_change(one: &Project, other: &Project, end: i64) -> i64 {
    (0..end)
        .step_by(1_000)
        .map(|time| {
            let (before, after) = (read(one, time), read(other, time));
            assert_eq!(before.len(), after.len(), "at {time}: {before:?} {after:?}");
            before
                .iter()
                .zip(&after)
                .map(|(before, after)| {
                    assert_eq!(before.0, after.0);
                    (before.1 - after.1).abs()
                })
                .max()
                .unwrap_or_default()
        })
        .max()
        .unwrap_or_default()
}

fn curve() -> Value {
    let key = |time: i64, source: i64, interpolation: Value| json!({ "time": time * FRAME, "source_time": source * FRAME, "interpolation": interpolation });
    json!({ "type": "curve", "keyframes": [
        key(5, 10, json!({ "type": "cubic_bezier", "x1": 0.4, "y1": 0.0, "x2": 0.6, "y2": 1.0 })),
        key(22, 70, json!({ "type": "linear" })),
        key(38, 20, json!({ "type": "hold" })),
        key(50, 90, json!({ "type": "linear" })) ] })
}

#[test]
fn a_read_at_another_time_goes_on_over_a_cut_that_removes_nothing() {
    let end = 60 * FRAME;
    for (name, source, map, allowed) in [
        ("forward", (0, end), json!({ "type": "forward" }), 0),
        ("at 1.37x", (0, 328_801), json!({ "type": "forward" }), 2),
        ("reversed", (0, end), json!({ "type": "reverse" }), 0),
        (
            "reversed at 3x",
            (0, 3 * end),
            json!({ "type": "reverse" }),
            0,
        ),
        (
            "held",
            (0, end),
            json!({ "type": "freeze", "source_time": 30_000 }),
            0,
        ),
        ("on a curve", (0, 100 * FRAME), curve(), 0),
    ] {
        for look in ["echo", "ahead"] {
            let whole = project(&json!([clip("c", (0, end), source, &map, look)]));
            for cuts in [
                vec![30 * FRAME],
                vec![13 * FRAME, 15 * FRAME, 18 * FRAME, 41 * FRAME],
            ] {
                let change = worst_change(&whole, &cut(&whole, &cuts), end);
                assert!(
                    change <= allowed,
                    "{name}, {look}, cut at {cuts:?}: {change}"
                );
            }
        }
    }
}

#[test]
fn a_read_at_another_time_goes_on_over_a_cut_of_a_loop_that_goes_on() {
    let end = 70 * FRAME;
    for (mode, cuts) in [("repeat", [7, 20, 25, 40]), ("ping_pong", [22, 28, 39, 40])] {
        let map = json!({ "type": "loop", "mode": mode });
        let whole = project(&json!([clip("c", (0, end), (0, 20 * FRAME), &map, "echo")]));
        for at in cuts {
            let change = worst_change(&whole, &cut(&whole, &[at * FRAME]), end);
            assert_eq!(change, 0, "{mode} cut at {at}");
        }
    }
}

#[test]
fn a_cut_clip_reads_on_however_often_it_is_cut() {
    let end = 240 * FRAME;
    let map = json!({ "type": "forward" });
    let whole = project(&json!([clip("c", (0, end), (0, 1_234_567), &map, "echo")]));
    let mut parts = whole.clone();
    for at in (7..240).step_by(7) {
        parts = cut(&parts, &[at * FRAME]);
    }
    assert_eq!(parts.timeline.tracks[0].clips.len(), 35);
    assert!(worst_change(&whole, &parts, end) <= 20);
}

#[test]
fn a_real_edit_ends_the_read_of_a_time_offset() {
    let forward = json!({ "type": "forward" });
    let half = 30 * FRAME;
    let first = clip("a", (0, half), (0, half), &forward, "echo");
    let second = |timeline: i64, source: i64, length: i64| {
        clip(
            "b",
            (timeline, timeline + half),
            (source, source + length),
            &forward,
            "echo",
        )
    };
    let reads_at_the_start_of_the_second =
        |second: Value, at: i64| read(&project(&json!([first.clone(), second])), at).len();
    assert_eq!(
        reads_at_the_start_of_the_second(second(half, half, half), half),
        2
    );
    let mut other = second(half, half, half);
    other["source_id"] = json!("w");
    for (name, later, at) in [
        ("slipped by a frame", second(half, half + FRAME, half), half),
        ("one tick later", second(half + 1, half, half), half + 1),
        ("at another speed", second(half, half, half + 100), half),
        ("another source", other, half),
        (
            "reversed",
            clip(
                "b",
                (half, 2 * half),
                (0, half),
                &json!({ "type": "reverse" }),
                "echo",
            ),
            half,
        ),
    ] {
        assert_eq!(reads_at_the_start_of_the_second(later, at), 1, "{name}");
    }
    let mut curved = clip("b", (half, 2 * half), (0, 100 * FRAME), &curve(), "echo");
    let mut before = clip("a", (0, half), (0, 100 * FRAME), &curve(), "echo");
    let joined =
        |before: &Value, after: &Value| read(&project(&json!([before, after])), half).len();
    assert_eq!(joined(&before, &curved), 2);
    curved["time_map"]["keyframes"][2]["source_time"] = json!(21 * FRAME);
    assert_eq!(joined(&before, &curved), 1);
    before["time_map"]["keyframes"][2]["source_time"] = json!(21 * FRAME);
    assert_eq!(joined(&before, &curved), 2);
}

#[test]
fn clips_in_a_transition_are_not_joined() {
    let forward = json!({ "type": "forward" });
    let clips = json!([
        clip("a", (0, 30 * FRAME), (0, 30 * FRAME), &forward, "echo"),
        clip(
            "b",
            (25 * FRAME, 60 * FRAME),
            (25 * FRAME, 60 * FRAME),
            &forward,
            "echo"
        ),
    ]);
    let mixed = project_mixing(
        &clips,
        &json!([{
            "from_clip": "a", "to_clip": "b", "easing": { "type": "linear" },
            "timeline_range": { "start": 25 * FRAME, "end": 30 * FRAME },
            "effect": { "id": "alpha2.transition.fade", "version": 1, "params": {} }
        }]),
    );
    assert_eq!(read(&mixed, 32 * FRAME).len(), 1);
    assert_eq!(read(&mixed, 35 * FRAME).len(), 2);
}

#[test]
fn a_reversed_clip_reads_below_its_source_start_only_where_the_next_clip_goes_on() {
    let end = 60 * FRAME;
    let reverse = json!({ "type": "reverse" });
    let whole = project(&json!([clip(
        "c",
        (0, end),
        (0, 3 * end),
        &reverse,
        "echo"
    )]));
    let parts = cut(&whole, &[30 * FRAME]);
    let shown = |project: &Project, time: i64| read(project, time).first().cloned();
    for time in (0..end).step_by(500) {
        assert_eq!(shown(&whole, time), shown(&parts, time), "at {time}");
    }
    let last = end - FRAME / 2;
    assert_eq!(shown(&parts, last), Some(("v".to_owned(), 0)));
    let mut first_alone = parts;
    first_alone.timeline.tracks[0].clips.truncate(1);
    let start = first_alone.timeline.tracks[0].clips[0].source_range.start();
    assert_eq!(
        shown(&first_alone, 30 * FRAME - FRAME / 2),
        Some(("v".to_owned(), start.ticks()))
    );
}
