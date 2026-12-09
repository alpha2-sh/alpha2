use alpha2_model::{DataBinding, Project};
use alpha2_time::MediaTime;

use crate::{ActiveIndex, DataIndex, SampleContext, bound_scalar, evaluate};

const FRAME: i64 = 4_000;

fn clip(id: &str, timeline: (i64, i64), source: (i64, i64), time_map: &str) -> String {
    format!(
        r#"{{ "id": "{id}", "source_id": "video",
              "timeline_range": {{ "start": {}, "end": {} }},
              "source_range": {{ "start": {}, "end": {} }},
              "time_map": {time_map}, "composition": {{ "id": "look" }} }}"#,
        timeline.0, timeline.1, source.0, source.1
    )
}

fn document(clips: &[String]) -> Project {
    let samples = (0..300).map(|index| index * FRAME).collect::<Vec<_>>();
    let values = (0..300).map(|index| index.to_string()).collect::<Vec<_>>();
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": 64, "height": 36, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [ {{ "id": "video", "kind": "video", "locator": "asset://video" }} ],
          "data": [ {{ "id": "level", "anchor": {{ "type": "source", "source_id": "video" }},
            "kind": "scalars", "interpolation": "linear", "channels": ["v"],
            "times": [{times}], "values": [{values}] }} ],
          "compositions": [ {{ "id": "look", "nodes": [
            {{ "id": "clip", "op": {{ "type": "clip" }} }},
            {{ "id": "earlier", "op": {{ "type": "time_offset", "input": "clip", "offset": -8000 }} }},
            {{ "id": "both", "op": {{ "type": "merge", "layers": [ {{ "input": "clip" }}, {{ "input": "earlier" }} ] }} }}
          ], "output": "both" }} ],
          "timeline": {{ "tracks": [ {{ "id": "t", "name": "t", "kind": "video", "clips": [{clips}] }} ] }}
        }}"#,
        times = samples
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(","),
        values = values.join(","),
        clips = clips.join(","),
    );
    Project::from_json(&json).expect("a valid project")
}

fn binding(via: &str) -> DataBinding {
    serde_json::from_str(&format!(
        r#"{{ "data": "level", "channel": "v", "via": {via} }}"#
    ))
    .expect("a binding")
}

/// The value read through the clip node by every step of the composition the clip at `time`
/// shows, each at its own composition time.
fn through_clip_node(project: &Project, time: MediaTime) -> Vec<(String, Option<f32>)> {
    let index = ActiveIndex::build(project).expect("indexes");
    let frame = evaluate(project, &index, time).expect("evaluates");
    let composition = frame.visual[0].composition.expect("a composition");
    let plan = composition.plan();
    let read = binding(r#"{ "node": "clip" }"#);
    (0..plan.steps.len())
        .map(|step| {
            let at = plan.step_time(step, composition.time());
            (
                plan.steps[step].node.as_str().to_owned(),
                bound_scalar(&read, at, &composition.step_data(step)),
            )
        })
        .collect()
}

fn through_clip(project: &Project, clip: &str, time: MediaTime) -> Option<f32> {
    let index = DataIndex::new(project);
    let timeline = SampleContext::timeline(project, &index);
    bound_scalar(
        &binding(&format!(r#"{{ "clip": "{clip}" }}"#)),
        time,
        &timeline,
    )
}

fn maps() -> [(&'static str, String); 7] {
    let key = |time: i64, source_time: i64| {
        format!(
            r#"{{ "time": {time}, "source_time": {source_time}, "interpolation": {{ "type": "linear" }} }}"#
        )
    };
    [
        ("forward", r#"{ "type": "forward" }"#.to_owned()),
        ("reverse", r#"{ "type": "reverse" }"#.to_owned()),
        (
            "freeze",
            r#"{ "type": "freeze", "source_time": 92000 }"#.to_owned(),
        ),
        (
            "repeat",
            r#"{ "type": "loop", "mode": "repeat" }"#.to_owned(),
        ),
        (
            "ping pong",
            r#"{ "type": "loop", "mode": "ping_pong" }"#.to_owned(),
        ),
        (
            "curve",
            format!(
                r#"{{ "type": "curve", "keyframes": [{}, {}, {}] }}"#,
                key(40_000, 40_000),
                key(100_000, 150_000),
                key(160_000, 100_000)
            ),
        ),
        ("speed", r#"{ "type": "forward" }"#.to_owned()),
    ]
}

#[test]
fn a_value_read_through_the_clip_node_is_what_the_clip_itself_reads_under_every_time_map() {
    for (name, map) in maps() {
        let source = match name {
            "repeat" | "ping pong" => (40_000, 80_000),
            "speed" => (40_000, 280_000),
            _ => (40_000, 160_000),
        };
        let project = document(&[clip("c", (40_000, 160_000), source, &map)]);
        for time in (40_000..160_000).step_by(1_000).map(MediaTime) {
            let read = through_clip_node(&project, time);
            let earlier = MediaTime(time.ticks() - 8_000);
            let earlier = (earlier.ticks() >= 40_000)
                .then(|| through_clip(&project, "c", earlier))
                .flatten();
            let now = through_clip(&project, "c", time);
            assert_eq!(read.len(), 3, "{name}");
            for (node, value) in read {
                let expected = if node.starts_with("earlier/") {
                    earlier
                } else {
                    now
                };
                assert_eq!(value, expected, "{name} at {time:?}, step {node}");
            }
        }
    }
}

#[test]
fn a_split_clip_reads_through_its_clip_node_what_the_whole_clip_read() {
    let whole = document(&[clip(
        "c",
        (0, 120_000),
        (40_000, 160_000),
        r#"{ "type": "forward" }"#,
    )]);
    let split = document(&[
        clip(
            "head",
            (0, 52_000),
            (40_000, 92_000),
            r#"{ "type": "forward" }"#,
        ),
        clip(
            "tail",
            (52_000, 120_000),
            (92_000, 160_000),
            r#"{ "type": "forward" }"#,
        ),
    ]);
    for time in (0..120_000).step_by(1_000).map(MediaTime) {
        let (whole, split) = (
            through_clip_node(&whole, time),
            through_clip_node(&split, time),
        );
        let crosses_the_cut = (52_000..60_000).contains(&time.ticks());
        for (whole, split) in whole.into_iter().zip(split) {
            if !whole.0.starts_with("earlier/") || !crosses_the_cut {
                assert_eq!(whole, split, "at {time:?}");
            }
        }
    }
}

#[test]
fn a_composition_no_clip_shows_reads_nothing_through_its_clip_node() {
    let project = document(&[clip(
        "c",
        (0, 120_000),
        (0, 120_000),
        r#"{ "type": "forward" }"#,
    )]);
    let index = DataIndex::new(&project);
    let alone = SampleContext::composition(&project, &index, &project.compositions[0]);
    assert_eq!(
        bound_scalar(&binding(r#"{ "node": "clip" }"#), MediaTime(8_000), &alone),
        None
    );
}
