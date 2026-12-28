use super::raster_scales;
use alpha2_model::Project;
use serde_json::{Value, json};

fn project(clips: &[Value], compositions: &Value) -> Project {
    let clips = clips
        .iter()
        .enumerate()
        .map(|(index, visual)| {
            let mut clip = json!({
                "id": format!("c{index}"), "source_id": "sticker",
                "timeline_range": {"start": 48_000 * index, "end": 48_000 * (index + 1)},
                "source_range": {"start": 0, "end": 48_000}
            });
            for (key, value) in visual.as_object().expect("fields") {
                clip[key] = value.clone();
            }
            clip
        })
        .collect::<Vec<_>>();
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": {"width": 1080, "height": 1920, "frame_rate": {"num": 30, "den": 1},
                         "sample_rate": 48_000},
            "sources": [
                {"id": "sticker", "locator": "asset://sticker", "kind": "video",
                 "provider": {"format": "lottie"}},
                {"id": "logo", "locator": "asset://logo", "kind": "image",
                 "provider": {"format": "svg"}}
            ],
            "data": [{"id": "d", "anchor": {"type": "timeline"}, "kind": "scalars",
                      "interpolation": "linear", "channels": ["n"],
                      "times": [0, 48_000], "values": [0.1, 0.2]}],
            "compositions": compositions,
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": clips}]}
        })
        .to_string(),
    )
    .expect("a valid project")
}

fn scaled(scale: &Value) -> Value {
    json!({"visual": {"scale": scale}})
}

fn constant(scale: f64) -> Value {
    scaled(&json!({"mode": "constant", "value": {"x": scale, "y": scale}}))
}

fn keyed(from: f64, to: f64, interpolation: &Value, after: &str) -> Value {
    let key = |time: i64, scale: f64| json!({"time": time, "value": {"x": scale, "y": scale}, "interpolation": interpolation});
    scaled(
        &json!({"mode": "keyframes", "keyframes": [key(0, from), key(24_000, to)],
                   "after": after}),
    )
}

#[test]
fn a_moving_vector_source_is_drawn_for_the_largest_scale_it_is_shown_at() {
    let linear = json!({"type": "linear"});
    let bezier = |y1: f64, y2: f64| json!({"type": "cubic_bezier", "x1": 0.3, "y1": y1, "x2": 0.7, "y2": y2});
    let composition = json!([{"id": "k", "output": "clip",
                              "nodes": [{"id": "clip", "op": {"type": "clip"}}]}]);
    let split = |y: Value| {
        scaled(&json!({"mode": "split",
                       "channels": [{"mode": "constant", "value": 0.1}, y]}))
    };
    let seven_tenths = 0.5_f32.sqrt();
    for (what, clips, compositions, expected) in [
        ("as it is", vec![json!({})], json!([]), 1.0),
        (
            "160 of 1080",
            vec![constant(160.0 / 1080.0)],
            json!([]),
            0.125_f32.sqrt(),
        ),
        ("mirrored", vec![constant(-0.3)], json!([]), seven_tenths),
        (
            "just past a step",
            vec![constant(0.34)],
            json!([]),
            seven_tenths,
        ),
        ("half", vec![constant(0.5)], json!([]), 1.0),
        ("enlarged", vec![constant(3.0)], json!([]), 1.0),
        (
            "nothing",
            vec![constant(0.0)],
            json!([]),
            seven_tenths / 16.0,
        ),
        (
            "two clips",
            vec![constant(0.1), constant(0.3)],
            json!([]),
            seven_tenths,
        ),
        (
            "keys",
            vec![keyed(0.1, 0.3, &linear, "hold")],
            json!([]),
            seven_tenths,
        ),
        (
            "an easing between its keys",
            vec![keyed(0.1, 0.3, &bezier(0.0, 1.0), "ping_pong")],
            json!([]),
            seven_tenths,
        ),
        (
            "an easing past its keys",
            vec![keyed(0.1, 0.3, &bezier(0.0, 1.6), "hold")],
            json!([]),
            1.0,
        ),
        (
            "keys that run on",
            vec![keyed(0.1, 0.3, &linear, "linear")],
            json!([]),
            1.0,
        ),
        (
            "axes",
            vec![split(json!({"mode": "constant", "value": 0.3}))],
            json!([]),
            seven_tenths,
        ),
        (
            "an axis that follows data",
            vec![split(json!({"mode": "data", "data": "d", "channel": "n"}))],
            json!([]),
            1.0,
        ),
        (
            "a composition",
            vec![json!({"visual": constant(0.1)["visual"], "composition": {"id": "k"}})],
            composition,
            1.0,
        ),
    ] {
        let project = project(&clips, &compositions);
        let scales = raster_scales(&project);
        assert_eq!(scales.len(), 1, "{what}: only the moving vector source");
        let scale = scales.values().next().expect("the sticker");
        assert!((scale - expected).abs() < 1.0e-6, "{what}: {scale}");
    }
}
