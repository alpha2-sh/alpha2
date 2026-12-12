use alpha2_model::{DataBinding, Project};
use alpha2_time::MediaTime;

use crate::{ActiveIndex, DataIndex, SampleContext, bound_scalar, frame_needs};

const FRAME: i64 = 4_000;
const FRAMES: i64 = 60;

fn key(time: i64, source_time: i64) -> String {
    format!(
        r#"{{ "time": {time}, "source_time": {source_time}, "interpolation": {{ "type": "linear" }} }}"#
    )
}

fn eased(time: i64, source_time: i64) -> String {
    format!(
        r#"{{ "time": {time}, "source_time": {source_time},
              "interpolation": {{ "type": "cubic_bezier", "x1": 0.42, "y1": 0, "x2": 0.58, "y2": 1 }} }}"#
    )
}

fn document(clip_map: &str, node_source: &str, node_map: &str) -> Project {
    let samples = (0..300).map(|index| index * FRAME).collect::<Vec<_>>();
    let values = (0..300).map(|index| index.to_string()).collect::<Vec<_>>();
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": 64, "height": 36, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [
            {{ "id": "video", "kind": "video", "locator": "asset://video" }},
            {{ "id": "twin", "kind": "video", "locator": "asset://twin" }},
            {{ "id": "other", "kind": "video", "locator": "asset://other" }}
          ],
          "data": [ {{ "id": "level", "anchor": {{ "type": "source", "source_id": "video" }},
            "kind": "scalars", "interpolation": "linear", "channels": ["v"],
            "times": {samples:?}, "values": [{values}] }} ],
          "compositions": [ {{ "id": "look", "nodes": [
            {{ "id": "b-roll", "op": {{ "type": "media", "source_id": "{node_source}", "time_map": {node_map} }} }}
          ], "output": "b-roll" }} ],
          "timeline": {{ "tracks": [
            {{ "id": "curve", "name": "curve", "kind": "video", "clips": [
              {{ "id": "curve-clip", "source_id": "video",
                "timeline_range": {{ "start": 0, "end": 240000 }},
                "source_range": {{ "start": 0, "end": 1200000 }}, "time_map": {clip_map} }} ] }},
            {{ "id": "node", "name": "node", "kind": "video", "clips": [
              {{ "id": "node-clip", "source_id": "other",
                "timeline_range": {{ "start": 0, "end": 240000 }},
                "source_range": {{ "start": 0, "end": 240000 }},
                "composition": {{ "id": "look" }} }} ] }}
          ] }}
        }}"#,
        values = values.join(",")
    );
    Project::from_json(&json).expect("a valid project")
}

fn curve(keys: &[String], ends: &str) -> (String, String) {
    let keys = keys.join(",");
    (
        format!(r#"{{ "type": "curve", "keyframes": [{keys}] {ends} }}"#),
        format!(r#"{{ "keyframes": [{keys}] {ends} }}"#),
    )
}

fn maps() -> Vec<(&'static str, String, String)> {
    let named = |name, (clip, node): (String, String)| (name, clip, node);
    vec![
        named(
            "speed 2",
            curve(
                &[key(0, 120_000), key(120_000, 360_000)],
                r#", "after": "linear""#,
            ),
        ),
        named("speed 0.5", curve(&[key(0, 0), key(240_000, 120_000)], "")),
        (
            "freeze",
            r#"{ "type": "freeze", "source_time": 60000 }"#.to_owned(),
            format!(r#"{{ "keyframes": [{}] }}"#, key(0, 60_000)),
        ),
        named(
            "repeat",
            curve(&[key(0, 0), key(50_000, 50_000)], r#", "after": "repeat""#),
        ),
        named(
            "reverse",
            curve(&[key(0, 600_000), key(240_000, 360_000)], ""),
        ),
        named("eased", curve(&[eased(0, 0), eased(240_000, 480_000)], "")),
    ]
}

fn shown(project: &Project, time: i64) -> (i64, i64) {
    let index = ActiveIndex::build(project).expect("indexes");
    let needs = frame_needs(project, &index, MediaTime(time)).expect("needs");
    let of = |clip: &str| {
        let found = needs
            .iter()
            .filter(|need| need.clip_id.as_str() == clip)
            .map(|need| need.media_time.ticks())
            .collect::<Vec<_>>();
        assert_eq!(found.len(), 1, "{clip} at {time}");
        found[0]
    };
    (of("curve-clip"), of("node-clip"))
}

#[test]
fn a_mapped_media_node_asks_for_the_frames_an_equally_mapped_clip_shows() {
    for (name, clip_map, node_map) in maps() {
        let project = document(&clip_map, "twin", &node_map);
        let (clip, node): (Vec<_>, Vec<_>) = (0..FRAMES)
            .map(|frame| shown(&project, frame * FRAME))
            .unzip();
        assert_eq!(clip, node, "{name}");
    }
}

#[test]
fn a_mapped_media_node_reads_from_its_source_time_on_and_holds_at_zero() {
    let node = |keys: &[String], ends: &str| {
        let (_, node) = curve(keys, ends);
        let project = document(r#"{ "type": "forward" }"#, "twin", &node);
        [0, 4_000, 200_000]
            .map(|time| shown(&project, time).1)
            .to_vec()
    };
    assert_eq!(
        node(&[key(0, 8_000), key(4_000, 0)], r#", "after": "linear""#),
        [8_000, 0, 0]
    );
    assert_eq!(
        node(&[key(4_000, 1_000)], r#", "before": "linear""#),
        [1_000, 1_000, 1_000]
    );
}

fn binding(via: &str) -> DataBinding {
    serde_json::from_str(&format!(
        r#"{{ "data": "level", "channel": "v", "via": {via} }}"#
    ))
    .expect("a binding")
}

#[test]
fn a_binding_through_a_mapped_node_reads_what_one_through_an_equally_mapped_clip_reads() {
    for (name, clip_map, node_map) in maps() {
        let project = document(&clip_map, "video", &node_map);
        let index = DataIndex::new(&project);
        let timeline = SampleContext::timeline(&project, &index);
        let composition = SampleContext::composition(&project, &index, &project.compositions[0]);
        let through_clip = binding(r#"{ "clip": "curve-clip" }"#);
        let through_node = binding(r#"{ "node": "b-roll" }"#);
        for time in (0..FRAMES * 4).map(|quarter| MediaTime(quarter * FRAME / 4)) {
            assert_eq!(
                bound_scalar(&through_clip, time, &timeline),
                bound_scalar(&through_node, time, &composition),
                "{name} at {time:?}"
            );
        }
    }
}

fn sourced(nested: &str, clip_map: &str, node_map: &str) -> Project {
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": 64, "height": 36, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [
            {{ "id": "inner", "kind": "video", "locator": "asset://inner" }},
            {{ "id": "other", "kind": "video", "locator": "asset://other" }},
            {{ "id": "card-src", "kind": "composition", "composition": "card" }},
            {{ "id": "deck-src", "kind": "composition", "composition": "deck" }}
          ],
          "compositions": [
            {{ "id": "look", "nodes": [
              {{ "id": "b-roll", "op": {{ "type": "media", "source_id": "{nested}", "time_map": {node_map} }} }}
            ], "output": "b-roll" }},
            {{ "id": "card", "nodes": [
              {{ "id": "still", "op": {{ "type": "media", "source_id": "inner", "start": 7000 }} }},
              {{ "id": "late", "op": {{ "type": "time_offset", "input": "still", "offset": 4000 }} }},
              {{ "id": "both", "op": {{ "type": "merge", "layers": [ {{ "input": "still" }}, {{ "input": "late" }} ] }} }}
            ], "output": "both" }},
            {{ "id": "deck", "nodes": [
              {{ "id": "deep", "op": {{ "type": "media", "source_id": "card-src",
                "time_map": {{ "keyframes": [{deep_a}, {deep_b}] }} }} }},
              {{ "id": "later", "op": {{ "type": "time_offset", "input": "deep", "offset": 8000 }} }}
            ], "output": "later" }}
          ],
          "timeline": {{ "tracks": [
            {{ "id": "curve", "name": "curve", "kind": "video", "clips": [
              {{ "id": "curve-clip", "source_id": "{nested}",
                "timeline_range": {{ "start": 0, "end": 240000 }},
                "source_range": {{ "start": 0, "end": 1200000 }}, "time_map": {clip_map} }} ] }},
            {{ "id": "node", "name": "node", "kind": "video", "clips": [
              {{ "id": "node-clip", "source_id": "other",
                "timeline_range": {{ "start": 0, "end": 240000 }},
                "source_range": {{ "start": 0, "end": 240000 }},
                "composition": {{ "id": "look" }} }} ] }}
          ] }}
        }}"#,
        deep_a = key(0, 12_000),
        deep_b = key(240_000, 132_000),
    );
    Project::from_json(&json).expect("a valid project")
}

fn inner_needs(project: &Project, time: i64, clip: &str) -> Vec<i64> {
    let mut alone = project.clone();
    for track in &mut alone.timeline.tracks {
        track.clips.retain(|held| held.id.as_str() == clip);
    }
    let index = ActiveIndex::build(&alone).expect("indexes");
    let mut times = frame_needs(&alone, &index, MediaTime(time))
        .expect("needs")
        .into_iter()
        .filter(|need| need.clip_id.as_str() == clip && need.source_id.as_str() == "inner")
        .map(|need| need.media_time.ticks())
        .collect::<Vec<_>>();
    times.sort_unstable();
    times
}

#[test]
fn a_mapped_composition_source_draws_what_an_equally_mapped_clip_of_it_draws() {
    for (name, clip_map, node_map) in maps() {
        let project = sourced("card-src", &clip_map, &node_map);
        for frame in 0..FRAMES {
            let through_clip = inner_needs(&project, frame * FRAME, "curve-clip");
            assert_eq!(through_clip.len(), 2, "{name}");
            assert_eq!(
                through_clip,
                inner_needs(&project, frame * FRAME, "node-clip"),
                "{name} at frame {frame}"
            );
        }
    }
}

#[test]
fn time_maps_and_offsets_nest_in_the_order_they_are_drawn_through() {
    let (clip_map, node_map) = curve(
        &[key(0, 0), key(120_000, 240_000)],
        r#", "after": "linear""#,
    );
    let project = sourced("deck-src", &clip_map, &node_map);
    for frame in 0..FRAMES {
        let time = frame * FRAME;
        let card = 12_000 + (2 * time + 8_000).min(240_000) / 2;
        let drawn = [7_000 + card, 7_000 + card + 4_000];
        assert_eq!(inner_needs(&project, time, "node-clip"), drawn, "{time}");
        assert_eq!(inner_needs(&project, time, "curve-clip"), drawn, "{time}");
    }
}
