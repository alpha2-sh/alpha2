use alpha2_model::NodeOp;
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use super::{SECOND, compile, project};

fn flying(extra: &Value) -> Value {
    let mut text = json!({"type": "text", "text": "FAST", "duration": 2,
        "enter": {"type": "slide", "direction": "right", "distance": 900, "duration": 1}});
    for (key, value) in extra.as_object().expect("fields") {
        text[key] = value.clone();
    }
    text
}

fn blurred_transforms(spec: &Value) -> usize {
    project(&compile(spec))
        .compositions
        .iter()
        .flat_map(|composition| &composition.nodes)
        .filter(|node| {
            matches!(
                node.op,
                NodeOp::Transform {
                    motion_blur: true,
                    ..
                }
            )
        })
        .count()
}

#[test]
fn motion_blur_is_kept_in_every_node_drawn_as_one_picture() {
    let color = json!({"type": "color", "color": "#ffffff", "duration": 2});
    for blur in [true, false] {
        let extra = if blur {
            json!({"motion_blur": true})
        } else {
            json!({})
        };
        let text = flying(&extra);
        for body in [
            json!({"type": "group", "children": [text]}),
            json!({"type": "mask", "shapes": [{"shape": "ellipse"}],
                "content": {"type": "stack", "children": [color, text]}}),
            json!({"type": "matte", "content": color,
                "by": {"type": "stack", "children": [text, color]}}),
            json!({"type": "group", "children": [color], "effects": [
                {"effect": "displacement-map", "map": text}]}),
        ] {
            let found = blurred_transforms(&json!({"canvas": "720p", "body": body}));
            assert_eq!(found, usize::from(blur), "{body}");
        }
    }
}

fn shown_in_last_frame(num: u32, den: u32, at: f64) -> String {
    let compiled = project(&compile(&json!({
        "canvas": {"width": 640, "height": 360, "frame_rate": {"num": num, "den": den}},
        "body": {"type": "stack", "children": [
            {"type": "counter", "start": 0, "end": 1_000_000, "at": at, "duration": 2}]}})));
    let clip = compiled
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips);
    let clip = clip.last().expect("the counter");
    let start = clip.timeline_range.start();
    let rate = compiled.settings.frame_rate;
    let last = rate
        .frame_at_or_before(MediaTime::from_ticks(clip.timeline_range.end().ticks() - 1))
        .and_then(|frame| rate.frame_start(frame))
        .expect("a frame");
    let source = compiled
        .sources
        .iter()
        .find(|source| source.id == clip.source_id);
    let layout = serde_json::to_value(&source.expect("its source").generator).expect("JSON");
    let keys = layout["root"]["children"][0]["text"]["keyframes"]
        .as_array()
        .expect("keys");
    keys.iter()
        .take_while(|key| key["time"].as_i64() <= Some(last.ticks() - start.ticks()))
        .last()
        .and_then(|key| key["value"].as_str())
        .expect("a value")
        .to_owned()
}

#[test]
fn a_counter_shows_its_end_in_its_last_frame_at_every_rate() {
    for (num, den) in [
        (24_000, 1001),
        (24, 1),
        (25, 1),
        (30_000, 1001),
        (30, 1),
        (50, 1),
        (60_000, 1001),
        (60, 1),
        (90, 1),
        (144, 1),
    ] {
        for at in [0.0, 1.0 / 3.0] {
            assert_eq!(
                shown_in_last_frame(num, den, at),
                "1000000",
                "{num}/{den} at {at}"
            );
        }
    }
}

#[test]
fn a_counter_shorter_than_a_frame_still_compiles() {
    let compiled = project(&compile(&json!({"canvas": "720p",
        "body": {"type": "counter", "start": 0, "end": 9, "duration": 0.01}})));
    assert!(
        compiled.timeline.tracks[0].clips[0]
            .timeline_range
            .end()
            .ticks()
            < SECOND / 30
    );
}

#[test]
fn an_entrance_that_overshoots_is_cut_where_its_child_ends() {
    for length in [0.05, 0.1, 0.35] {
        let text = json!({"type": "shape", "shapes": [{"shape": "ellipse"}], "duration": length,
            "enter": {"type": "fade", "duration": 1,
                "easing": {"type": "spring", "stiffness": 120, "damping": 12}}});
        let other = json!({"type": "color", "color": "#ff0000", "duration": 1});
        compile(&json!({"body": {"type": "group", "children": [
            {"type": "stack", "duration": length, "children": [text]}, other]}}));
        compile(&json!({"body": {"type": "group", "children": [
            {"type": "stack", "duration": length, "enter": {"type": "slide", "duration": length,
                "easing": {"type": "spring", "stiffness": 120, "damping": 12}},
             "children": [{"type": "shape", "shapes": [{"shape": "ellipse"}]}]}, other]}}));
    }
}
