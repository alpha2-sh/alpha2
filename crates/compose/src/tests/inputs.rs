use serde_json::{Value, json};

use super::{compile, compile_error, tracks, visual_clips};

fn warnings(compiled: &Value) -> Vec<String> {
    let warnings = compiled["warnings"].as_array().expect("warnings");
    warnings
        .iter()
        .map(|warning| warning.as_str().expect("text").to_owned())
        .collect()
}

#[test]
fn what_draws_no_picture_cannot_be_a_matte_or_an_input() {
    let red = json!({"type": "color", "color": "#ff0000", "duration": 2});
    let invert = json!({"type": "adjustment", "effects": [{"effect": "invert"}]});
    let sound = json!({"type": "audio", "path": "beep.m4a"});
    let matte = |by: &Value| json!({"body": {"type": "matte", "content": red, "by": by}});
    let mapped = |map: &Value| {
        json!({"body": {"type": "group", "duration": 2, "children": [red],
            "effects": [{"effect": "displacement-map", "map": map}]}})
    };
    let half = json!({"mode": "constant", "value": 0.5});
    let laid_out = |photo: &Value| {
        json!({"body": {"type": "layout", "duration": 2, "inputs": {"photo": photo},
            "root": {"children": [{"width": half, "height": half, "image": {"input": "photo"}}]}}})
    };
    let adjusted = "an adjustment draws no picture of its own, so it cannot be a matte";
    let at = "spec.body.by";
    assert_eq!(compile_error(&matte(&invert)), format!("{at}: {adjusted}"));
    let wrapped = json!({"type": "stack", "children": [invert, sound]});
    assert_eq!(compile_error(&matte(&wrapped)), format!("{at}: {adjusted}"));
    let masked = json!({"type": "mask", "content": invert, "shapes": [{"shape": "ellipse"}]});
    assert_eq!(compile_error(&matte(&masked)), format!("{at}: {adjusted}"));
    for bed in [&sound, &json!({"type": "music_bed", "path": "music.m4a"})] {
        let refused = compile_error(&matte(bed));
        assert!(
            refused.starts_with("spec.body.by: a sound draws no picture"),
            "{refused}"
        );
    }
    let refused = compile_error(&mapped(&sound));
    assert!(
        refused.starts_with("spec.body.effects[0].map: a sound draws"),
        "{refused}"
    );
    let refused = compile_error(&laid_out(&invert));
    assert!(
        refused.starts_with("spec.body.inputs.photo: an adjustment"),
        "{refused}"
    );
    compile(&matte(&json!({"type": "stack", "children": [red, invert]})));
    let cut = json!({"type": "sequence", "duration": 1, "children": [
        {"type": "adjustment", "effects": [{"effect": "invert"}], "duration": 1}, red]});
    let refused = compile_error(&matte(&cut));
    assert!(
        refused.starts_with("spec.body.by: only an adjustment"),
        "{refused}"
    );
}

#[test]
fn a_node_in_an_empty_area_is_left_out_with_a_warning() {
    for fill in [
        json!({"radial": {"stops": ["#ff0000", "#0000ff"]}}),
        json!("#ff0000"),
    ] {
        let compiled = compile(&json!({"body": {"type": "box", "children": [
            {"type": "group", "children": [
                {"type": "shape", "shapes": [{"shape": "ellipse"}], "duration": 2, "fill": fill}]}]}}));
        let warned = warnings(&compiled);
        assert_eq!(warned.len(), 1, "{warned:?}");
        assert!(
            warned[0].starts_with("spec.body.children[0]: its area is"),
            "{warned:?}"
        );
        assert_eq!(compiled["project"]["compositions"], json!([]));
    }
}

#[test]
fn a_video_in_an_empty_area_is_still_heard() {
    let compiled = compile(&json!({"body": {"type": "box", "children": [
        {"type": "group", "duration": 2, "children": [{"type": "media", "path": "wide.mp4"}]}]}}));
    assert_eq!(warnings(&compiled).len(), 1);
    let heard = tracks(&compiled)
        .iter()
        .filter(|track| track["kind"] == "audio");
    assert_eq!(heard.count(), 1);
    assert!(
        visual_clips(&compiled)
            .iter()
            .all(|clip| clip["composition"].is_null())
    );
}

#[test]
fn a_sound_node_of_a_silent_file_is_refused() {
    let silent = json!({"width": 320, "height": 180, "duration_ticks": 240_000,
        "frame_rate": {"num": 30, "den": 1}, "has_audio": false});
    let mut unknown = silent.clone();
    unknown["has_audio"] = Value::Null;
    let facts = json!({"media": {"silent.mp4": silent, "unknown.mp4": unknown}}).to_string();
    for kind in ["audio", "music_bed"] {
        let compiled = |path: &str| {
            let spec = json!({"body": {"type": "media", "path": "silent.mp4"},
                "audio": [{"type": kind, "path": path}]});
            crate::compile_json(&spec.to_string(), &facts, &[])
        };
        let refused = compiled("silent.mp4").expect_err("refused");
        assert_eq!(
            refused.to_string(),
            "spec.audio[0].path: \"silent.mp4\" has no sound"
        );
        compiled("unknown.mp4").expect("compiles");
    }
}
