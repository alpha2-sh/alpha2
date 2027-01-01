use serde_json::{Value, json};

use crate::{Facts, bind_json, compile_json, requirements_json};

mod circles;
mod forms;
mod groups;
mod holds;
mod inputs;
mod joins;
mod lengths;
mod scales;

const SECOND: i64 = 120_000;

fn facts() -> Value {
    let mut media = serde_json::Map::new();
    for index in 1..=12 {
        media.insert(
            format!("slides/{index:02}.jpg"),
            json!({"width": 2400, "height": 1600}),
        );
    }
    media.insert(
        "music.m4a".into(),
        json!({"duration_ticks": 70 * SECOND, "has_audio": true}),
    );
    media.insert(
        "talk.mp4".into(),
        json!({"width": 1080, "height": 1920, "frame_rate": {"num": 30, "den": 1}, "duration_ticks": 60 * SECOND, "has_audio": true}),
    );
    media.insert(
        "beep.m4a".into(),
        json!({"duration_ticks": 3 * SECOND, "has_audio": true}),
    );
    media.insert("logo.png".into(), json!({"width": 512, "height": 512}));
    for index in 1..=4 {
        media.insert(
            format!("grid{index}.mp4"),
            json!({"width": 1920, "height": 1080, "frame_rate": {"num": 30, "den": 1}, "duration_ticks": (30 + index) * SECOND, "has_audio": false}),
        );
    }
    media.insert(
        "wide.mp4".into(),
        json!({"width": 1920, "height": 1080, "frame_rate": {"num": 30, "den": 1}, "duration_ticks": 10 * SECOND, "has_audio": true}),
    );
    let srt = (0..30)
        .map(|index| {
            format!(
                "{}\n00:00:{:02},000 --> 00:00:{:02},500\nLine {index}\n",
                index + 1,
                index * 2,
                index * 2 + 1
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    json!({"media": media, "texts": {"talk.srt": srt}})
}

fn compile(spec: &Value) -> Value {
    let text = compile_json(&spec.to_string(), &facts().to_string(), &[])
        .unwrap_or_else(|error| panic!("{error}"));
    serde_json::from_str(&text).expect("JSON")
}

fn project(compiled: &Value) -> alpha2_model::Project {
    serde_json::from_value(compiled["project"].clone()).expect("a project")
}

fn compile_error(spec: &Value) -> String {
    compile_json(&spec.to_string(), &facts().to_string(), &[])
        .expect_err("an error")
        .to_string()
}

fn slideshow() -> Value {
    json!({
        "canvas": "1080p",
        "body": {
            "type": "slideshow",
            "items": (1..=12).map(|index| format!("slides/{index:02}.jpg")).collect::<Vec<_>>(),
            "seconds": 6,
            "transition": {"type": "crossfade", "duration": 1},
            "ken_burns": 1.15,
        },
        "overlays": [{"type": "title", "text": "Summer 2026", "at": 0.5, "duration": 4, "fade": 0.5}],
        "audio": [{"type": "music_bed", "path": "music.m4a", "fade_in": 2, "fade_out": 3}],
    })
}

fn tracks(project: &Value) -> &Vec<Value> {
    project["project"]["timeline"]["tracks"]
        .as_array()
        .expect("tracks")
}

#[test]
fn a_slideshow_overlaps_its_slides_by_the_transition() {
    let compiled = compile(&slideshow());
    let tracks = tracks(&compiled);
    let photos = &tracks[0];
    let clips = photos["clips"].as_array().expect("clips");
    assert_eq!(clips.len(), 12);
    assert_eq!(photos["transitions"].as_array().map(Vec::len), Some(11));
    assert_eq!(
        clips[1]["timeline_range"],
        json!({"start": 5 * SECOND, "end": 11 * SECOND})
    );
    assert_eq!(
        photos["transitions"][0]["effect"]["id"],
        "alpha2.transition.fade"
    );
    // 3:2 photos cover 16:9: the contain-fit size at scale 1 grows by 16/9 / (3/2).
    let scale = &clips[0]["visual"]["scale"]["keyframes"];
    let cover = 1920.0 / (1080.0 * 1.5);
    assert!((scale[0]["value"]["x"].as_f64().unwrap() - cover).abs() < 1e-5);
    assert!((scale[1]["value"]["x"].as_f64().unwrap() - cover * 1.15).abs() < 1e-5);
    // The music lasts as long as the slides: 12 * 5 + 1 seconds.
    let music = tracks.last().expect("music");
    assert_eq!(music["kind"], "audio");
    assert_eq!(music["clips"][0]["timeline_range"]["end"], 61 * SECOND);
    assert_eq!(music["clips"][0]["audio"]["fade_out"], 3 * SECOND);
    assert_eq!(compiled["assets"]["s1"], "slides/01.jpg");
}

#[test]
fn a_title_fades_in_and_out_over_its_time() {
    let compiled = compile(&slideshow());
    let title = &tracks(&compiled)[1];
    let clip = &title["clips"][0];
    assert_eq!(
        clip["timeline_range"],
        json!({"start": SECOND / 2, "end": 9 * SECOND / 2})
    );
    let source = clip["source_id"].as_str().expect("a source");
    let layout = compiled["project"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|entry| entry["id"] == source)
        .expect("the title's layout");
    let text = &layout["generator"]["root"]["children"][0]["children"][0];
    assert_eq!(text["text"]["value"], "Summer 2026");
    let opacity = text["opacity"]["keyframes"].as_array().expect("keyframes");
    let values = opacity
        .iter()
        .map(|keyframe| keyframe["value"].as_f64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(values, [0.0, 1.0, 1.0, 0.0]);
}

#[test]
fn compiling_twice_gives_the_same_bytes() {
    let spec = slideshow().to_string();
    let facts = facts().to_string();
    let first = compile_json(&spec, &facts, &[]).expect("compiles");
    assert_eq!(first, compile_json(&spec, &facts, &[]).expect("compiles"));
}

#[test]
fn captions_on_a_bar_with_a_logo_and_loudness() {
    let compiled = compile(&json!({
        "canvas": "vertical",
        "body": {"type": "media", "path": "talk.mp4"},
        "overlays": [
            {"type": "captions", "file": "talk.srt", "style": "bar-bottom"},
            {"type": "logo", "path": "logo.png", "corner": "top-right", "size": 0.166_666_67, "opacity": 0.85},
        ],
        "loudness": -14,
    }));
    let tracks = tracks(&compiled);
    let kinds = tracks
        .iter()
        .map(|track| track["kind"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(kinds, ["video", "video", "caption", "video"]);
    assert_eq!(tracks[0]["clips"][0]["timeline_range"]["end"], 60 * SECOND);
    assert_eq!(compiled["project"]["sources"][0]["has_audio"], true);
    let bar = &tracks[1]["clips"][0]["visual"];
    assert_eq!(bar["scale"]["value"]["x"], 1.0);
    assert_eq!(
        tracks[2]["captions"]["cues"].as_array().map(Vec::len),
        Some(30)
    );
    // A sixth of the 1080 px shorter side is 180 px, placed the theme's margin from the corner.
    let logo = &tracks[3]["clips"][0]["visual"];
    let scale = logo["scale"]["value"]["x"].as_f64().unwrap();
    assert!((scale * 1080.0 - 180.0).abs() < 1e-3, "{scale}");
    // Its top-right corner, in the frame it is placed in: the square fills the frame's width and
    // 1080/1920 of its height, centered.
    assert_eq!(logo["anchor"], json!({"x": 1.0, "y": 0.21875}));
    assert_eq!(
        logo["opacity"]["value"]
            .as_f64()
            .map(|value| (value * 100.0).round()),
        Some(85.0)
    );
    assert_eq!(
        compiled["loudness"],
        json!({"target_lufs": -14.0, "true_peak_ceiling_dbtp": -1.0})
    );
}

#[test]
fn a_comparison_grid_lasts_as_its_shortest_clip_and_labels_each_cell() {
    let labels = ["Ground truth", "Model A", "Model B", "Model C"];
    let compiled = compile(&json!({
        "body": {
            "type": "comparison_grid",
            "items": labels.iter().enumerate().map(|(index, label)| json!({"path": format!("grid{}.mp4", index + 1), "label": label})).collect::<Vec<_>>(),
        },
    }));
    let tracks = tracks(&compiled);
    assert_eq!(tracks.len(), 8);
    let video = &tracks[2]["clips"][0];
    assert_eq!(video["timeline_range"]["end"], 31 * SECOND);
    assert_eq!(
        video["visual"]["position"]["value"],
        json!({"x": 0.75, "y": 0.25})
    );
    assert_eq!(
        video["visual"]["scale"]["value"],
        json!({"x": 0.5, "y": 0.5})
    );
    let label = &compiled["project"]["sources"][3]["generator"]["root"]["children"][0];
    assert_eq!(label["align_items"], "start");
    assert_eq!(label["children"][0]["text"]["value"], "Model A");
}

#[test]
fn a_longest_grid_freezes_its_shorter_clips() {
    let compiled = compile(&json!({
        "body": {
            "type": "grid",
            "length": "longest_freeze",
            "children": [{"type": "media", "path": "grid1.mp4"}, {"type": "media", "path": "grid4.mp4"}],
        },
    }));
    let first = &tracks(&compiled)[0]["clips"];
    assert_eq!(first[1]["time_map"]["type"], "freeze");
    assert_eq!(
        first[1]["timeline_range"],
        json!({"start": 31 * SECOND, "end": 34 * SECOND})
    );
}

#[test]
fn cover_in_a_cell_is_masked_to_it() {
    let compiled = compile(&json!({
        "body": {"type": "grid", "columns": 2, "children": [
            {"type": "media", "path": "logo.png", "fit": "cover", "duration": 2},
            {"type": "media", "path": "logo.png", "duration": 2},
        ]},
    }));
    let tracks = tracks(&compiled);
    let masks = tracks[0]["clips"][0]["masks"].as_array().expect("masks");
    assert_eq!(masks.len(), 1);
    // A square in a 960x1080 cell: 960/1080 of its width shows, and the square is 1080/1920 of
    // the canvas-sized frame it is placed in.
    let size = &masks[0]["shape"]["size"]["value"];
    assert!((size["x"].as_f64().unwrap() - 0.5).abs() < 1e-5, "{size}");
    assert!((size["y"].as_f64().unwrap() - 1.0).abs() < 1e-5, "{size}");
    assert!(
        tracks[1]["clips"][0]["masks"].is_null()
            || tracks[1]["clips"][0]["masks"]
                .as_array()
                .is_some_and(Vec::is_empty)
    );
}

#[test]
fn reframe_blurs_a_muted_cover_copy_under_the_video() {
    let compiled = compile(&json!({
        "canvas": "vertical",
        "body": {"type": "reframe", "video": "wide.mp4"},
    }));
    let tracks = tracks(&compiled);
    let back = &tracks[0]["clips"][0];
    assert_eq!(back["audio"]["muted"], true);
    assert_eq!(back["composition"]["id"], "blur1");
    assert_eq!(tracks[1]["clips"][0]["audio"]["muted"], false);
    let effect = &compiled["project"]["compositions"][0]["nodes"][1]["op"]["effect"];
    assert_eq!(effect["id"], "alpha2.effect.gaussian-blur");
}

#[test]
fn a_portrait_blur_is_a_fraction_of_the_width() {
    let compiled = compile(&json!({
        "canvas": "vertical",
        "body": {"type": "reframe", "video": "wide.mp4", "blur": 0.05},
    }));
    let effect = &compiled["project"]["compositions"][0]["nodes"][1]["op"]["effect"];
    assert_eq!(effect["id"], "alpha2.effect.gaussian-blur");
    #[allow(clippy::cast_possible_truncation)]
    let radius = effect["params"]["radius"]["value"]["value"]
        .as_f64()
        .expect("a constant radius") as f32;
    let canvas = &compiled["project"]["settings"];
    let size = alpha2_render::RenderSize::new(
        u32::try_from(canvas["width"].as_u64().expect("width")).expect("width"),
        u32::try_from(canvas["height"].as_u64().expect("height")).expect("height"),
    )
    .expect("size");
    assert!(size.height > size.width, "a portrait canvas");
    #[allow(clippy::cast_precision_loss)]
    let expected = 0.025 * size.width as f32;
    assert_eq!(
        alpha2_render::blur_sigma_pixels(radius, size).to_bits(),
        expected.to_bits()
    );
}

#[test]
fn a_music_bed_ducks_under_the_body() {
    let compiled = compile(&json!({
        "body": {"type": "media", "path": "wide.mp4"},
        "audio": [{"type": "music_bed", "path": "music.m4a", "duck_under": "body", "volume": 0.5}],
    }));
    let tracks = tracks(&compiled);
    assert_eq!(
        tracks[1]["audio"]["effects"],
        json!([{
            "type": "ducker", "sidechain": {"track": tracks[0]["id"]}, "threshold": { "mode": "constant", "value": 0.05 },
            "depth_db": { "mode": "constant", "value": -12.0 }, "attack_ms": 20.0, "release_ms": 300.0
        }])
    );
    assert_eq!(tracks[1]["clips"][0]["timeline_range"]["end"], 10 * SECOND);
}

#[test]
fn a_crossfade_into_a_card_fades_the_card_in_over_the_clip() {
    let compiled = compile(&json!({
        "body": {"type": "sequence", "transition": "theme", "children": [
            {"type": "media", "path": "wide.mp4"},
            {"type": "title_card", "text": "The end", "duration": 3},
        ]},
    }));
    let tracks = tracks(&compiled);
    let card = &tracks[1]["clips"][0];
    assert_eq!(card["timeline_range"]["start"], 19 * SECOND / 2);
    assert_eq!(card["visual"]["opacity"]["keyframes"][0]["value"], 0.0);
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn words_group_into_cues() {
    let words = ["Hello", "there.", "This", "is", "a", "test"]
        .iter()
        .enumerate()
        .map(|(index, word)| json!({"text": word, "start": index as f64 * 0.4, "end": index as f64 * 0.4 + 0.3}))
        .collect::<Vec<_>>();
    let compiled = compile(&json!({"body": {"type": "captions", "words": words}}));
    let cues = &tracks(&compiled)[0]["captions"]["cues"];
    let joined = |cue: &Value| {
        cue["text"]
            .as_array()
            .expect("runs")
            .iter()
            .map(|run| run["text"].as_str().expect("text"))
            .collect::<String>()
    };
    assert_eq!(joined(&cues[0]), "Hello there.");
    assert_eq!(joined(&cues[1]), "This is a test");
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn words_keep_their_times_as_runs() {
    let words = ["One", "two", "three"]
        .iter()
        .enumerate()
        .map(|(index, word)| json!({"text": word, "start": 1.0 + index as f64 * 0.5, "end": 1.4 + index as f64 * 0.5}))
        .collect::<Vec<_>>();
    let compiled = compile(&json!({"body": {"type": "captions", "words": words}}));
    let cue = &tracks(&compiled)[0]["captions"]["cues"][0];
    let runs = cue["text"].as_array().expect("runs");
    assert_eq!(runs[0]["text"], "One ");
    assert_eq!(runs[2]["text"], "three");
    assert_eq!(runs[0]["time"], json!({"start": 0, "end": 4 * SECOND / 10}));
    assert_eq!(
        runs[1]["time"],
        json!({"start": SECOND / 2, "end": 9 * SECOND / 10})
    );
    assert_eq!(cue["timeline_range"]["start"], SECOND);
}

#[test]
fn karaoke_preset_highlights_the_active_word() {
    let words = json!([
        {"text": "Say", "start": 0.0, "end": 0.5},
        {"text": "it", "start": 0.5, "end": 1.0},
    ]);
    let compiled = compile(&json!({"body": {"type": "captions", "words": words,
        "style": "karaoke", "highlight": "#ffd040"}}));
    let style = &tracks(&compiled)[0]["captions"]["style"];
    assert_eq!(style["strokes"].as_array().expect("strokes").len(), 1);
    assert_eq!(style["shadows"].as_array().expect("shadows").len(), 1);
    let animators = style["animators"].as_array().expect("animators");
    assert_eq!(animators.len(), 2);
    assert_eq!(animators[0]["selector"]["state"], "spoken");
    assert_eq!(animators[1]["selector"]["state"], "active");
    assert_eq!(
        animators[1]["properties"]["fill"]["value"],
        json!({"red": 1.0, "green": 0.815_686_3, "blue": 0.250_980_4, "alpha": 1.0})
    );
    let spec = json!({"body": {"type": "captions", "style": "pop",
        "cues": [{"text": "No times", "start": 0, "end": 1}]}});
    let crate::Compiled {
        project, warnings, ..
    } = crate::compile(
        &serde_json::from_value(spec).expect("spec"),
        &serde_json::from_value(facts()).expect("facts"),
        &[],
    )
    .expect("compiles");
    let style = &project.timeline.tracks[0]
        .captions
        .as_ref()
        .expect("captions")
        .style;
    assert!(style.animators.is_empty() && !style.shadows.is_empty());
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains("draw as bold")),
        "{warnings:?}"
    );
}

#[test]
fn speakers_compile_to_styles() {
    let compiled = compile(&json!({"body": {"type": "captions",
        "cues": [{"text": "Hi", "start": 0, "end": 1, "speaker": "Ann"},
                 {"text": "Hey", "start": 1, "end": 2, "speaker": "Bob"}],
        "speakers": {"Ann": {"color": "#ff8080", "position": {"x": 0.25, "y": 0.8}}}}}));
    let captions = &tracks(&compiled)[0]["captions"];
    assert_eq!(
        captions["styles"]["Ann"]["position"],
        json!({"x": 0.25, "y": 0.8})
    );
    assert_eq!(captions["styles"]["Ann"]["fill"]["type"], "solid");
    assert_eq!(captions["cues"][0]["speaker"], "Ann");
    assert_eq!(captions["cues"][1]["speaker"], "Bob");
    assert!(captions["styles"].get("Bob").is_none());
}

#[test]
fn errors_name_where_in_the_spec() {
    let mut spec = slideshow();
    spec["body"]["items"][3] = json!("missing.jpg");
    assert!(
        compile_error(&spec)
            .starts_with("spec.body.items[3].path: no picture size for \"missing.jpg\"")
    );
    let error = compile_error(
        &json!({"body": {"type": "sequence", "transition": "wipe-left", "children": [
            {"type": "media", "path": "wide.mp4"}, {"type": "title_card", "text": "x"},
        ]}}),
    );
    assert!(
        error
            .starts_with("spec.body.children[1]: a wipe-left transition joins two single pictures"),
        "{error}"
    );
    let error =
        compile_error(&json!({"body": {"type": "media", "path": "wide.mp4", "opacity": 2}}));
    assert_eq!(error, "spec.body.opacity: 2 is outside 0..=1");
}

#[test]
fn requirements_list_each_file_once_with_its_kind() {
    let text = requirements_json(&json!({
        "body": {"type": "captioned_video", "video": "talk.mp4", "captions": {"file": "talk.srt"}},
        "overlays": [{"type": "logo", "path": "logo.png"}, {"type": "media", "path": "talk.mp4"}],
        "audio": [{"type": "music_bed", "path": "music.m4a"}],
    }).to_string())
    .expect("parses");
    let found: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(
        found,
        json!({
            "media": [
                {"path": "talk.mp4", "kind": "video"},
                {"path": "logo.png", "kind": "image"},
                {"path": "music.m4a", "kind": "audio"},
            ],
            "texts": ["talk.srt"],
        })
    );
    assert!(serde_json::from_str::<Facts>("{}").is_ok());
}

fn holds_string(value: &Value, wanted: &str) -> bool {
    match value {
        Value::String(text) => text == wanted,
        Value::Array(items) => items.iter().any(|item| holds_string(item, wanted)),
        Value::Object(object) => object.values().any(|item| holds_string(item, wanted)),
        _ => false,
    }
}

fn text_spec(text: &str) -> Value {
    json!({"duration": 1, "body": {"type": "text", "text": text}})
}

fn headline_template(text: &str) -> String {
    json!({
        "compose_version": 1,
        "template": {"id": "acme/line", "version": 1, "kind": "video"},
        "params": [{"name": "headline", "type": "text"}],
        "duration": 1,
        "body": {"type": "text", "text": text},
    })
    .to_string()
}

fn bound_text(template: &str, headline: &str) -> Value {
    let data = json!({ "headline": headline }).to_string();
    serde_json::from_str(&bind_json(template, &data, "{}").expect("binds")).expect("JSON")
}

#[test]
fn a_plain_spec_keeps_double_braces_in_its_text_and_paths() {
    let compiled = compile(&text_spec("Use {{name}} here"));
    assert!(holds_string(&compiled["project"], "Use {{name}} here"));
    assert_eq!(compiled["warnings"], json!([]));
    assert!(compile_json(&text_spec("a {{ b").to_string(), &facts().to_string(), &[]).is_ok());

    let spec = json!({"duration": 1, "body": {"type": "media", "path": "Use {{name}} here.jpg"}});
    let needs: Value =
        serde_json::from_str(&requirements_json(&spec.to_string()).expect("parses")).expect("JSON");
    assert_eq!(needs["media"][0]["path"], "Use {{name}} here.jpg");
}

#[test]
fn bound_data_is_not_interpolated_again_by_compile() {
    let template = headline_template("{{headline}}");
    let bound = bound_text(&template, "50% off {{today}}");
    assert_eq!(bound["body"]["text"], "50% off {{today}}");
    assert!(holds_string(
        &compile(&bound)["project"],
        "50% off {{today}}"
    ));
    let bound = bound_text(&template, "smile {{ :)");
    assert!(holds_string(&compile(&bound)["project"], "smile {{ :)"));
}

#[test]
fn an_escaped_brace_survives_bind_then_compile() {
    let bound = bound_text(&headline_template("{{{{x}} and {{headline}}"), "Hi");
    assert_eq!(bound["body"]["text"], "{{x}} and Hi");
    assert!(holds_string(&compile(&bound)["project"], "{{x}} and Hi"));
}

#[test]
fn a_plain_spec_refuses_template_directives_and_expands_template_nodes() {
    let error = compile_error(
        &json!({"duration": 1, "body": {"type": "stack", "children": [
            {"type": "color", "color": "#ff0000"},
            {"$if": "x", "then": {"type": "color", "color": "#00ff00"}},
        ]}}),
    );
    assert!(error.starts_with("spec.body.children[1]"), "{error}");

    let title = compile(&json!({"duration": 1, "body": {"type": "title", "text": "50% {{off}}"}}));
    assert!(holds_string(&title["project"], "50% {{off}}"));
}

#[test]
fn parse_errors_name_where_inside_nodes() {
    let cases = [
        (
            json!({"type": "stack", "children": [{"type": "text", "text": "x", "colour": "#fff"}]}),
            "spec.body.children[0].colour: unknown field `colour`",
        ),
        (
            json!({"type": "stak", "children": []}),
            "spec.body.type: unknown node type \"stak\"",
        ),
        (
            json!({"type": "slideshow", "items": ["a.jpg", {"type": "media", "path": 3}]}),
            "spec.body.items[1].path: invalid type: integer `3`",
        ),
        (json!({"type": "media"}), "spec.body: missing field `path`"),
        (
            json!({"type": "media", "path": "a.mp4", "inset": "x"}),
            "spec.body.inset: an inset is pixels",
        ),
    ];
    for (body, expected) in cases {
        let error = compile_error(&json!({"body": body}));
        assert!(error.starts_with(expected), "{error}");
    }
    let error =
        compile_error(&json!({"canvas": {"width": "x"}, "body": {"type": "media", "path": "a"}}));
    assert!(
        error.starts_with("spec.canvas.width: invalid type"),
        "{error}"
    );
}

#[test]
fn a_faster_video_keeps_its_pitch_unless_told_not_to() {
    let audio = |media: Value| {
        let project = compile(&json!({ "body": media }));
        tracks(&project)
            .iter()
            .flat_map(|track| track["clips"].as_array().into_iter().flatten())
            // A held last frame is a freeze, silent at any speed.
            .filter(|clip| clip["time_map"]["type"] != "freeze")
            .map(|clip| clip["audio"]["preserve_pitch"].as_bool().unwrap_or(false))
            .collect::<Vec<_>>()
    };
    let path = "talk.mp4";
    assert!(
        audio(json!({"type": "media", "path": path, "speed": 1.5}))
            .iter()
            .all(|kept| *kept)
    );
    // At speed 1 the clip reads as before, so the document says nothing.
    assert!(
        !audio(json!({"type": "media", "path": path}))
            .iter()
            .any(|kept| *kept)
    );
    assert!(
        !audio(json!({"type": "media", "path": path, "speed": 1.5, "preserve_pitch": false}))
            .iter()
            .any(|kept| *kept)
    );
}

#[test]
fn a_video_shifts_its_pitch_where_it_plays() {
    let cents = |media: Value| {
        let project = compile(&json!({ "body": media }));
        tracks(&project)
            .iter()
            .flat_map(|track| track["clips"].as_array().into_iter().flatten())
            .map(|clip| {
                (
                    clip["time_map"]["type"]
                        .as_str()
                        .unwrap_or("forward")
                        .to_owned(),
                    clip["audio"]["pitch_cents"].as_f64(),
                    clip["audio"]["preserve_pitch"].as_bool().unwrap_or(false),
                )
            })
            .collect::<Vec<_>>()
    };
    let path = "talk.mp4";
    assert_eq!(
        cents(json!({"type": "media", "path": path, "pitch_cents": -300})),
        [("forward".to_owned(), Some(-300.0), false)]
    );
    assert_eq!(
        cents(json!({"type": "media", "path": path, "speed": 2, "pitch_cents": 700})),
        [("forward".to_owned(), Some(700.0), true)]
    );
    assert_eq!(
        cents(json!({"type": "media", "path": path, "duration": 80, "pitch_cents": 700})),
        [
            ("forward".to_owned(), Some(700.0), false),
            ("freeze".to_owned(), None, false)
        ]
    );
    assert_eq!(
        cents(json!({"type": "media", "path": path, "pitch_cents": 0})),
        [("forward".to_owned(), None, false)]
    );
    for (media, expected) in [
        (
            json!({"type": "media", "path": path, "pitch_cents": 2400.5}),
            "spec.body.pitch_cents: 2400.5 is outside -2400..=2400 (cents)",
        ),
        (
            json!({"type": "media", "path": path, "pitch_cents": -2401}),
            "spec.body.pitch_cents: -2401 is outside -2400..=2400 (cents)",
        ),
        (
            json!({"type": "media", "path": path, "loop": true, "duration": 80, "pitch_cents": 100}),
            "spec.body.pitch_cents: a video that loops (loop, when_short loop or a longest_loop \
             grid) keeps its pitch",
        ),
    ] {
        let error = compile_error(&json!({ "body": media }));
        assert!(error.starts_with(expected), "{error}");
    }
}

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/old-specs.golden.json");

/// The pinned specs, `{facts, cases: [{spec, compiled}]}`.
fn golden() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).expect("golden")).expect("JSON")
}

/// Specs of every node kind compile to pinned bytes. Set `ALPHA2_UPDATE_GOLDENS=1` to re-pin
/// after an intended change.
#[test]
fn old_specs_compile_to_the_same_bytes() {
    let mut golden = golden();
    let update =
        std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1"));
    let facts = golden["facts"].to_string();
    for case in golden["cases"].as_array_mut().expect("cases") {
        let compiled = compile_json(&case["spec"].to_string(), &facts, &[])
            .unwrap_or_else(|error| panic!("{error}: {}", case["spec"]));
        if update {
            case["compiled"] = Value::String(compiled);
            continue;
        }
        assert_eq!(
            compiled,
            case["compiled"].as_str().expect("a string"),
            "{}",
            case["spec"]
        );
    }
    if update {
        let mut text = serde_json::to_string_pretty(&golden).expect("serializes");
        text.push('\n');
        std::fs::write(GOLDEN, text).expect("writes the golden");
    }
}

fn keyframe_values(animated: &Value) -> Vec<Value> {
    animated["keyframes"]
        .as_array()
        .expect("keyframes")
        .iter()
        .map(|keyframe| keyframe["value"].clone())
        .collect()
}

fn keyframe_times(animated: &Value) -> Vec<i64> {
    animated["keyframes"]
        .as_array()
        .expect("keyframes")
        .iter()
        .map(|keyframe| keyframe["time"].as_i64().expect("ticks"))
        .collect()
}

#[test]
fn a_rise_enters_and_a_fade_exits_back_from_the_end() {
    let compiled = compile(&json!({
        "body": {"type": "stack", "children": [
            {"type": "color", "duration": 4,
             "enter": {"type": "rise", "duration": 0.5, "distance": 54, "easing": "ease-out"},
             "exit": {"type": "fade", "duration": 1}},
        ]},
    }));
    let visual = &tracks(&compiled)[0]["clips"][0]["visual"];
    assert_eq!(
        keyframe_times(&visual["opacity"]),
        [0, SECOND / 2, 3 * SECOND, 4 * SECOND]
    );
    assert_eq!(
        keyframe_values(&visual["opacity"]),
        [json!(0.0), json!(1.0), json!(1.0), json!(0.0)]
    );
    assert_eq!(
        visual["opacity"]["keyframes"][0]["interpolation"],
        json!({"type": "cubic_bezier", "x1": 0.0, "y1": 0.0, "x2": 0.58, "y2": 1.0})
    );
    // 54 px below on a 1080 px canvas, rising into place.
    let position = keyframe_values(&visual["position"]);
    assert_eq!(position[0], json!({"x": 0.5, "y": 0.55}));
    assert_eq!(position[1], json!({"x": 0.5, "y": 0.5}));
}

#[test]
fn a_staggered_stack_enters_child_by_child() {
    let compiled = compile(&json!({
        "body": {"type": "stack", "duration": 3, "stagger": 0.25,
                 "enter": {"type": "fade", "duration": 0.5},
                 "children": [{"type": "color"}, {"type": "color"}, {"type": "color"}]},
    }));
    let tracks = tracks(&compiled);
    for (index, track) in tracks.iter().enumerate() {
        let start = i64::try_from(index).expect("index") * SECOND / 4;
        let times = keyframe_times(&track["clips"][0]["visual"]["opacity"]);
        assert_eq!(times, [start, start + SECOND / 2], "child {index}");
    }
}

#[test]
fn a_scale_grows_text_about_its_own_point() {
    let compiled = compile(&json!({
        "body": {"type": "text", "text": "Hi", "align": "top-left", "inset": 100, "duration": 2,
                 "enter": {"type": "scale", "size": 0.5, "fade": false}},
    }));
    let visual = &tracks(&compiled)[0]["clips"][0]["visual"];
    assert_eq!(visual["anchor"], visual["position"]["value"]);
    assert_eq!(visual["opacity"], json!({"mode": "constant", "value": 1.0}));
    let scale = keyframe_values(&visual["scale"]);
    assert_eq!(scale[0], json!({"x": 0.5, "y": 0.5}));
    assert_eq!(scale[1], json!({"x": 1.0, "y": 1.0}));
}

#[test]
fn a_word_reveal_sweeps_a_range_selector() {
    let compiled = compile(&json!({
        "body": {"type": "text", "text": "One two three", "duration": 3,
                 "reveal": {"by": "word", "type": "rise", "stagger": 0.1, "duration": 0.4, "distance": 27}},
    }));
    let style = &compiled["project"]["sources"][0]["generator"]["style"];
    let animator = &style["animators"][0];
    assert_eq!(animator["selector"]["based_on"], "words");
    assert_eq!(animator["selector"]["units"], "index");
    assert_eq!(animator["selector"]["shape"], "ramp_up");
    // A unit spans 4 staggers; word 0 is fully hidden at time 0.
    assert_eq!(animator["selector"]["end"]["value"], 4.0);
    assert_eq!(
        animator["selector"]["offset"]["keyframes"][0]["value"],
        -3.5
    );
    assert_eq!(animator["properties"]["opacity"]["value"], 0.0);
    let rise = animator["properties"]["offset"]["value"]["y"]
        .as_f64()
        .expect("a rise");
    let font = style["font_size"].as_f64().expect("size") * 1080.0;
    assert!((rise * font - 27.0).abs() < 1e-3, "{rise}");
}

fn reveal_selector(reveal: &Value) -> Value {
    let compiled = compile(&json!({
        "body": {"type": "text", "text": "One two three", "duration": 3, "reveal": reveal},
    }));
    compiled["project"]["sources"][0]["generator"]["style"]["animators"][0]["selector"].clone()
}

#[test]
fn a_character_reveal_counts_the_characters_that_are_not_space() {
    let selector = reveal_selector(&json!({"by": "character"}));
    assert_eq!(selector["based_on"], "characters_excluding_spaces");
    assert!(selector.get("easing").is_none(), "{selector}");
    assert!(selector.get("order").is_none(), "{selector}");
}

#[test]
fn a_reveal_takes_its_order_and_seed_to_the_range_selector() {
    let selector = reveal_selector(&json!({"by": "word", "order": "random", "seed": 7}));
    assert_eq!(selector["order"], "random");
    assert_eq!(selector["seed"], 7);
    let selector = reveal_selector(&json!({"by": "line", "order": "from_center"}));
    assert_eq!(selector["order"], "from_center");
    assert!(selector.get("seed").is_none(), "{selector}");
    let error = compile_error(&json!({
        "body": {"type": "text", "text": "Hi", "reveal": {"by": "word", "seed": 3}},
    }));
    assert!(
        error.contains("spec.body.reveal.seed: seed is for a random order only"),
        "{error}"
    );
}

#[test]
fn each_unit_of_a_reveal_changes_along_its_easing() {
    for (choice, curve) in [
        (
            json!("ease-out"),
            alpha2_model::easing_presets::named("ease-out"),
        ),
        (
            json!("ease-in-out-back"),
            alpha2_model::easing_presets::named("ease-in-out-back"),
        ),
        (json!("steps(4, jump-start)"), None),
        (json!("steps(3, jump-none)"), None),
        (
            json!({"type": "spring", "stiffness": 170, "damping": 12}),
            None,
        ),
    ] {
        let selector = reveal_selector(&json!({"by": "word", "easing": choice}));
        let turned: alpha2_model::Easing =
            serde_json::from_value(selector["easing"].clone()).expect("an easing");
        let own = curve.unwrap_or_else(|| {
            let lowered = crate::compile::Context::easing(
                "x",
                Some(&serde_json::from_value(choice.clone()).expect("a choice")),
            );
            lowered.expect("an easing")
        });
        for step in 1..20 {
            let u = f64::from(step) / 20.0 + 0.013;
            let shown = 1.0 - turned.apply(1.0 - u);
            assert!(
                (shown - own.apply(u)).abs() < 2e-3,
                "{choice} at {u}: {shown} against {}",
                own.apply(u)
            );
        }
        assert!(
            turned.apply(0.0).abs() < 1e-9,
            "{choice}: a shown unit is unselected"
        );
        assert!(
            (turned.apply(1.0) - 1.0).abs() < 1e-9,
            "{choice}: a hidden unit is selected"
        );
    }
}

#[test]
fn a_reveal_refuses_steps_that_leave_a_shown_unit_partly_hidden() {
    for easing in ["steps(4)", "step-end", "steps(2, jump-both)"] {
        let error = compile_error(&json!({
            "body": {"type": "text", "text": "Hi", "reveal": {"by": "word", "easing": easing}},
        }));
        assert!(
            error.contains("spec.body.reveal.easing: a reveal's steps"),
            "{error}"
        );
    }
}

#[test]
fn a_reveal_with_a_spring_lasts_until_the_spring_settles() {
    let spring = json!({"type": "spring", "stiffness": 170, "damping": 26});
    let settled = reveal_selector(&json!({"by": "word", "easing": spring, "stagger": 0.1}));
    let timed =
        reveal_selector(&json!({"by": "word", "easing": spring, "stagger": 0.1, "duration": 0.2}));
    assert_eq!(timed["end"]["value"], 2.0);
    assert!(settled["end"]["value"].as_f64() > Some(2.0), "{settled}");
}

#[test]
fn a_counter_holds_each_value_on_the_frame_grid() {
    let compiled = compile(&json!({
        "canvas": {"frame_rate": 10},
        "body": {"type": "counter", "start": 0, "end": 1500, "duration": 2, "count_duration": 1,
                 "format": {"thousands": ",", "prefix": "$"}},
    }));
    let root = &compiled["project"]["sources"][0]["generator"]["root"];
    let text = &root["children"][0]["text"];
    let values = keyframe_values(text);
    assert_eq!(values.first(), Some(&json!("$0")));
    assert_eq!(values.last(), Some(&json!("$1,500")));
    assert_eq!(values[5], json!("$750"));
    assert_eq!(keyframe_times(text)[1], SECOND / 10);
    assert!(
        text["keyframes"]
            .as_array()
            .expect("keys")
            .iter()
            .all(|key| key["interpolation"]["type"] == "hold")
    );
}

#[test]
fn a_counter_formats_decimals_and_negatives() {
    let compiled = compile(&json!({
        "body": {"type": "counter", "start": -2.5, "end": -2.5, "duration": 1,
                 "format": {"decimals": 2, "point": ",", "suffix": " %"}},
    }));
    let text = &compiled["project"]["sources"][0]["generator"]["root"]["children"][0]["text"];
    assert_eq!(text, &json!({"mode": "constant", "value": "-2,50 %"}));
}

#[test]
fn motion_fields_are_checked() {
    let error = compile_error(&json!({
        "body": {"type": "color", "enter": {"type": "fade", "direction": "up"}},
    }));
    assert!(error.contains("spec.body.enter.direction"), "{error}");
    let error = compile_error(&json!({
        "body": {"type": "color", "enter": {"type": "fade", "easing": "bouncy"}},
    }));
    assert!(error.contains("unknown easing"), "{error}");
}

fn text_style(spec: &Value) -> Value {
    let compiled = compile(spec);
    compiled["project"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find_map(|source| source["generator"].get("style").cloned())
        .expect("a text source")
}

#[test]
fn a_text_fits_and_clamps_in_its_area_as_the_engine_draws_it() {
    let text = |fields: Value| {
        let mut node =
            json!({"type": "text", "text": "A headline long enough to wrap", "font_size": 100});
        node.as_object_mut()
            .expect("object")
            .extend(fields.as_object().expect("object").clone());
        text_style(&json!({"canvas": "1080p", "duration": 2, "body": node}))
    };
    // 1080 px is the shorter side.
    let style = text(json!({"max_lines": 2}));
    assert_eq!(
        style["line_clamp"],
        json!({"max_lines": 2, "block_ellipsis": "ellipsis"})
    );
    let fit = &style["font_size_fit"];
    assert!(
        (fit["min"].as_f64().unwrap() - 30.0 / 1080.0).abs() < 1e-6,
        "{fit}"
    );
    assert!(
        (fit["max"].as_f64().unwrap() - 100.0 / 1080.0).abs() < 1e-6,
        "{fit}"
    );
    assert!(style["max_height"].as_f64().is_some());

    let style = text(json!({"fit": {"min": 40, "max": 120}, "ellipsis": "..."}));
    assert_eq!(
        style["line_clamp"],
        json!({"block_ellipsis": {"string": "..."}})
    );
    assert!((style["font_size_fit"]["max"].as_f64().unwrap() - 120.0 / 1080.0).abs() < 1e-6);

    let style = text(json!({"max_lines": 1, "ellipsis": false}));
    assert_eq!(style["line_clamp"]["block_ellipsis"], json!("no_ellipsis"));

    let style = text(json!({}));
    assert!(style.get("font_size_fit").is_none_or(Value::is_null));
    assert!(style.get("line_clamp").is_none_or(Value::is_null));
}

#[test]
fn a_text_fit_and_line_count_are_checked() {
    let error = |fields: Value| {
        let mut node = json!({"type": "text", "text": "Hi", "font_size": 100});
        node.as_object_mut()
            .expect("object")
            .extend(fields.as_object().expect("object").clone());
        compile_error(&json!({"duration": 1, "body": node}))
    };
    assert!(error(json!({"max_lines": 0})).contains("at least one line"));
    assert!(error(json!({"fit": {"min": 0}})).contains("fit"));
    assert!(error(json!({"fit": {"min": 120}})).contains("fit"));
}

fn media_scale(zoom: &Value) -> Value {
    let compiled = compile(&json!({
        "canvas": "1080p",
        "body": {"type": "media", "path": "logo.png", "duration": 4, "zoom": zoom},
    }));
    tracks(&compiled)[0]["clips"][0]["visual"]["scale"].clone()
}

#[test]
fn an_animated_value_is_a_constant_a_ramp_or_keys_over_the_node() {
    assert_eq!(media_scale(&json!(1.5))["mode"], "constant");

    let ramp = media_scale(&json!({"from": 1, "to": 2, "ease": "ease-in", "at": 1, "duration": 2}));
    let keys = ramp["keyframes"].as_array().expect("keyframes");
    let times = keys
        .iter()
        .map(|key| key["time"].as_i64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(times, [SECOND, 3 * SECOND]);
    assert_eq!(keys[0]["interpolation"]["type"], "cubic_bezier");
    let ratio = keys[1]["value"]["x"].as_f64().unwrap() / keys[0]["value"]["x"].as_f64().unwrap();
    assert!((ratio - 2.0).abs() < 1e-6, "{ratio}");

    // A ramp without a duration runs to the node's end.
    let to_end = media_scale(&json!({"from": 1, "to": 2}));
    assert_eq!(to_end["keyframes"][1]["time"].as_i64(), Some(4 * SECOND));

    let keyed = media_scale(
        &json!({"keys": [{"t": 0, "v": 1}, {"t": 1, "v": 1.2, "ease": "ease-out"}, {"t": 4, "v": 1}]}),
    );
    let keys = keyed["keyframes"].as_array().expect("keyframes");
    assert_eq!(keys.len(), 3);
    assert_eq!(keys[0]["interpolation"]["type"], "linear");
    assert_eq!(keys[1]["interpolation"]["type"], "cubic_bezier");
}

fn written(interpolation: &alpha2_model::Interpolation) -> Value {
    serde_json::from_str(&serde_json::to_string(interpolation).expect("json")).expect("json")
}

fn zoom_easing(ease: &Value) -> Value {
    media_scale(&json!({"from": 1, "to": 2, "ease": ease}))["keyframes"][0]["interpolation"].clone()
}

#[test]
fn easing_names_and_css_functions_compile_to_their_curves() {
    for name in alpha2_model::easing_presets::easing_names() {
        let named = alpha2_model::easing_presets::named(&name).expect("a preset");
        assert_eq!(
            zoom_easing(&json!(name)),
            written(&alpha2_model::Interpolation::from(named)),
            "{name}"
        );
    }
    assert_eq!(
        zoom_easing(&json!("ease-out-cubic")),
        json!({"type": "cubic_bezier", "x1": 0.333_333_34, "y1": 1.0, "x2": 0.666_666_7, "y2": 1.0})
    );
    assert_eq!(zoom_easing(&json!("ease-out-bounce"))["type"], "points");
    assert_eq!(
        zoom_easing(&json!("step-start")),
        json!({"type": "steps", "count": 1, "position": "start"})
    );
    assert_eq!(
        zoom_easing(&json!("cubic-bezier(0.2, -0.5, 0.8, 1.5)")),
        json!({"type": "cubic_bezier", "x1": 0.2, "y1": -0.5, "x2": 0.8, "y2": 1.5})
    );
    assert_eq!(
        zoom_easing(&json!("steps(4)")),
        json!({"type": "steps", "count": 4})
    );
    for (position, word) in [
        ("jump-start", Some("start")),
        ("start", Some("start")),
        ("jump-end", None),
        ("end", None),
        ("jump-none", Some("none")),
        ("jump-both", Some("both")),
    ] {
        let stepped = zoom_easing(&json!(format!("steps(3, {position})")));
        assert_eq!(stepped["count"], 3, "{position}");
        assert_eq!(
            stepped.get("position").and_then(Value::as_str),
            word,
            "{position}"
        );
    }
    assert_eq!(
        zoom_easing(&json!("linear(0, 0.25 25%, 0.9 50% 60%, 1)")),
        json!({"type": "points", "points": [
            {"x": 0.25, "y": 0.25}, {"x": 0.5, "y": 0.9}, {"x": 0.6, "y": 0.9}]})
    );
    assert_eq!(
        zoom_easing(&json!("linear(0, 0.8, 0.5, 1.2, 1)")),
        json!({"type": "points", "points": [
            {"x": 0.25, "y": 0.8}, {"x": 0.5, "y": 0.5}, {"x": 0.75, "y": 1.2}]})
    );
    assert_eq!(
        zoom_easing(&json!({"type": "steps", "count": 5, "position": "both"})),
        json!({"type": "steps", "count": 5, "position": "both"})
    );
    let refused = |ease: Value| {
        compile_error(
            &json!({"body": {"type": "media", "path": "logo.png", "duration": 1,
            "zoom": {"from": 1, "to": 2, "ease": ease}}}),
        )
    };
    assert!(refused(json!("bouncy")).contains("a CSS easing name or function"));
    assert!(refused(json!("cubic-bezier(0.2, 0, 0.8)")).contains("four numbers"));
    assert!(refused(json!("cubic-bezier(1.4, 0, 0, 1)")).contains("never run time backwards"));
    assert!(refused(json!("steps(0)")).contains("steps() takes"));
    assert!(refused(json!("steps(1, jump-none)")).contains("steps() takes"));
    assert!(refused(json!("steps(2, sideways)")).contains("steps() takes"));
    assert!(refused(json!("linear(0, 1 80%, 0.5 20%, 1)")).contains("use keys"));
    assert!(refused(json!("linear(0.5, 1)")).contains("use keys"));
    assert!(refused(json!("linear(0)")).contains("use keys"));
    assert!(refused(json!({"type": "steps", "count": 1, "position": "none"})).contains("steps"));
    assert!(
        refused(json!({"type": "points", "points": [{"x": 0.6, "y": 0}, {"x": 0.4, "y": 1}]}))
            .contains("rise in x")
    );
}

#[test]
fn a_spring_motion_lasts_its_settle_time() {
    let spring = json!({"type": "spring", "stiffness": 100, "damping": 10});
    let made = alpha2_model::easing_presets::spring(
        alpha2_model::easing_presets::Spring {
            mass: 1.0,
            stiffness: 100.0,
            damping: 10.0,
            velocity: 0.0,
        },
        alpha2_model::easing_presets::PRESET_TOLERANCE,
        alpha2_model::easing_presets::PRESET_POINTS,
    )
    .expect("a spring that settles");
    let enter = |motion: Value| {
        let compiled = compile(&json!({
            "body": {"type": "stack", "children": [{"type": "color", "duration": 4, "enter": motion}]},
        }));
        tracks(&compiled)[0]["clips"][0]["visual"]["opacity"].clone()
    };
    let opacity = enter(json!({"type": "fade", "easing": spring}));
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "a settle time of about a second"
    )]
    let settle = (made.settle_seconds * SECOND as f64).round() as i64;
    assert_eq!(keyframe_times(&opacity)[..2], [0, settle]);
    assert!(settle > SECOND / 2 && settle < 2 * SECOND, "{settle}");
    assert_eq!(
        opacity["keyframes"][0]["interpolation"],
        written(&alpha2_model::Interpolation::from(made.easing))
    );
    let timed = enter(json!({"type": "fade", "duration": 0.5, "easing": spring}));
    assert_eq!(keyframe_times(&timed)[..2], [0, SECOND / 2]);
    assert_eq!(timed["keyframes"][0]["interpolation"]["type"], "points");
    let heavy = enter(json!({"type": "fade",
        "easing": {"type": "spring", "mass": 4, "stiffness": 100, "damping": 10, "velocity": 2}}));
    assert!(keyframe_times(&heavy)[1] > settle);
    let refused = |easing: Value| {
        compile_error(
            &json!({"body": {"type": "color", "enter": {"type": "fade", "easing": easing}}}),
        )
    };
    assert!(
        refused(json!({"type": "spring", "stiffness": 0, "damping": 10})).contains("a spring has")
    );
    assert!(refused(json!({"type": "spring", "stiffness": 100})).contains("damping"));
    assert!(
        refused(json!({"type": "spring", "stiffness": 100, "damping": 10, "bounce": 1}))
            .contains("bounce")
    );
}

#[test]
fn keys_may_repeat() {
    let keys =
        json!([{"t": 0, "v": 1}, {"t": 1, "v": 1.2, "ease": "ease-in-out-sine"}, {"t": 2, "v": 1}]);
    let plain = media_scale(&json!({"keys": keys}));
    assert_eq!(plain.get("before"), None);
    assert_eq!(plain.get("after"), None);
    let repeating = media_scale(&json!({"keys": keys, "before": "ping_pong", "after": "repeat"}));
    assert_eq!(repeating["before"], "ping_pong");
    assert_eq!(repeating["after"], "repeat");
    assert_eq!(repeating["keyframes"], plain["keyframes"]);
    let error = compile_error(
        &json!({"body": {"type": "media", "path": "logo.png", "duration": 4,
        "zoom": {"keys": keys, "after": "forever"}}}),
    );
    assert!(error.contains("zoom"), "{error}");
}

#[test]
fn animated_values_are_checked() {
    let error = |zoom: Value| {
        compile_error(
            &json!({"body": {"type": "media", "path": "logo.png", "duration": 1, "zoom": zoom}}),
        )
    };
    assert!(error(json!(0)).contains("zoom"));
    assert!(error(json!({"from": 1, "to": -1})).contains("zoom"));
    assert!(error(json!({"keys": []})).contains("at least one key"));
    assert!(error(json!({"keys": [{"t": 1, "v": 1}, {"t": 1, "v": 2}]})).contains("increasing"));
    assert!(error(json!({"from": 1, "to": 2, "ease": "bounce"})).contains("ease"));
    assert!(error(json!([1, 2])).contains("zoom"));
}

fn composition<'a>(project: &'a Value, clip: &Value) -> &'a Value {
    let source = project["project"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["id"] == clip["source_id"])
        .expect("the clip's source");
    project["project"]["compositions"]
        .as_array()
        .expect("compositions")
        .iter()
        .find(|composition| composition["id"] == source["composition"])
        .expect("the source's composition")
}

fn ops(composition: &Value) -> Vec<String> {
    composition["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .map(|node| node["op"]["type"].as_str().expect("op").to_owned())
        .collect()
}

#[test]
fn a_group_composites_its_children_into_one_layer_with_effects_and_a_transform() {
    let compiled = compile(&json!({
        "canvas": "1080p",
        "duration": 4,
        "body": {
            "type": "group",
            "inset": 100,
            "opacity": {"from": 0.5, "to": 1},
            "blend": "screen",
            "effects": [{"effect": "gaussian-blur", "radius": 0.1}],
            "transform": {"scale": {"from": 1, "to": 1.2}, "rotation": 5},
            "children": [
                {"type": "media", "path": "logo.png", "fit": "cover"},
                {"type": "text", "text": "Hello", "at": 1, "duration": 2},
            ],
        },
    }));
    let clip = &tracks(&compiled)[0]["clips"][0];
    assert_eq!(clip["blend_mode"], "screen");
    let group = composition(&compiled, clip);
    let ops = ops(group);
    assert_eq!(ops.iter().filter(|op| *op == "media").count(), 2, "{ops:?}");
    assert!(ops.contains(&"merge".to_owned()) && ops.contains(&"effect".to_owned()));
    let output = group["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["id"] == group["output"])
        .expect("the output node");
    assert_eq!(output["op"]["type"], "transform");
    assert_eq!(output["op"]["transform"]["opacity"]["mode"], "keyframes");
    assert_eq!(output["op"]["transform"]["rotation_degrees"]["value"], 5.0);
    // The text shows only from 1 s to 3 s of the group.
    let text = group["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|node| node["op"]["type"] == "transform" && node["id"] != group["output"])
        .nth(1)
        .expect("the text's transform");
    let times = text["op"]["transform"]["opacity"]["keyframes"]
        .as_array()
        .expect("windowed opacity")
        .iter()
        .map(|key| key["time"].as_i64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(times, [0, SECOND, 3 * SECOND]);
}

fn group_child_opacity(child: &Value) -> Value {
    let compiled = compile(&json!({
        "canvas": "1080p",
        "duration": 5,
        "body": {"type": "group", "duration": 5, "children": [child]},
    }));
    let clip = &tracks(&compiled)[0]["clips"][0];
    let group = composition(&compiled, clip);
    group["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["op"]["type"] == "transform" && node["id"] != group["output"])
        .expect("the child's transform")["op"]["transform"]["opacity"]
        .clone()
}

fn opacity_at(opacity: &Value, time: i64) -> f64 {
    let opacity: alpha2_model::Animated<f32> =
        serde_json::from_value(opacity.clone()).expect("an opacity");
    f64::from(alpha2_eval::sample_scalar(
        &opacity,
        alpha2_time::MediaTime::from_ticks(time),
        &alpha2_eval::SampleContext::NONE,
    ))
}

#[test]
fn a_group_child_that_ends_before_the_group_keeps_its_fade_out() {
    let faded =
        group_child_opacity(&json!({"type": "text", "text": "Hi", "duration": 2, "fade": 0.5}));
    let mid_fade = opacity_at(&faded, 2 * SECOND - SECOND / 4);
    assert!((mid_fade - 0.5).abs() < 0.01, "{mid_fade} in {faded}");
}

#[test]
fn a_group_child_that_ends_before_the_group_keeps_its_exit_fade() {
    let exiting = group_child_opacity(&json!({
        "type": "text", "text": "Hi", "duration": 2,
        "exit": {"type": "fade", "duration": 1},
    }));
    let late = opacity_at(&exiting, 2 * SECOND - SECOND / 16);
    let earlier = opacity_at(&exiting, 2 * SECOND - SECOND / 8);
    assert!(late < earlier, "{late} after {earlier} in {exiting}");
}

#[test]
fn a_group_child_that_starts_late_and_ends_with_the_group_fades_out() {
    let faded = group_child_opacity(
        &json!({"type": "text", "text": "Hi", "at": 3, "duration": 2, "fade": 0.5}),
    );
    let mid_fade = opacity_at(&faded, 5 * SECOND - SECOND / 4);
    assert!((mid_fade - 0.5).abs() < 0.01, "{mid_fade} in {faded}");
}

#[test]
fn a_box_leaf_that_ends_before_the_box_keeps_its_fade_out() {
    let compiled = compile(&json!({
        "canvas": {"width": 1000, "height": 500},
        "duration": 2,
        "body": {"type": "box", "duration": 2, "children": [
            {"box": {}, "node": {"type": "text", "text": "Hi", "duration": 1, "fade": 0.5}},
        ]},
    }));
    let leaf = &layout_roots(&compiled)[0]["children"][0]["children"][0];
    let mid_fade = opacity_at(&leaf["opacity"], SECOND - SECOND / 4);
    assert!((mid_fade - 0.5).abs() < 0.01, "{mid_fade} in {leaf}");
    assert!(opacity_at(&leaf["opacity"], SECOND).abs() < 1e-6, "{leaf}");
}

#[test]
fn a_node_shorter_than_its_two_fades_shows_as_far_as_both_let_it() {
    let text = |fade: f64| json!({"type": "text", "text": "Hi", "duration": 1, "fade": fade});
    let alone = |fade: f64| {
        let compiled = compile(&json!({"body": text(fade)}));
        tracks(&compiled)[0]["clips"][0]["visual"]["opacity"].clone()
    };
    let in_a_box = |fade: f64| {
        let compiled = compile(&json!({"body": {"type": "box", "children": [text(fade)]}}));
        layout_roots(&compiled)[0]["children"][0]["children"][0]["opacity"].clone()
    };
    let entering = |fade: f64| {
        let mut text = text(fade);
        text["enter"] = json!({"type": "fade", "duration": 1, "easing": "linear"});
        let compiled = compile(&json!({"body": text}));
        tracks(&compiled)[0]["clips"][0]["visual"]["opacity"].clone()
    };
    for fade in [0.4, 0.8, 1.0, 3.0] {
        for (opacity, entrance) in [
            (alone(fade), false),
            (in_a_box(fade), false),
            (entering(fade), true),
        ] {
            for step in 0..=40 {
                let time = f64::from(step) / 40.0;
                let entered = if entrance { time } else { 1.0 };
                let expected = (time / fade).min(1.0) * ((1.0 - time) / fade).min(1.0) * entered;
                let shown = opacity_at(&opacity, i64::from(step) * SECOND / 40);
                assert!(
                    (shown - expected).abs() < 0.01,
                    "{shown}, not {expected}, at {time} s with a fade of {fade} s: {opacity}"
                );
            }
        }
    }
}

#[test]
fn fades_that_do_not_overlap_keep_a_key_at_each_corner() {
    let compiled =
        compile(&json!({"body": {"type": "text", "text": "Hi", "duration": 2, "fade": 0.5}}));
    let opacity = &tracks(&compiled)[0]["clips"][0]["visual"]["opacity"];
    assert_eq!(
        keyframe_times(opacity),
        [0, SECOND / 2, 3 * SECOND / 2, 2 * SECOND]
    );
}

#[test]
fn a_group_marked_for_motion_blur_lowers_to_a_marked_transform() {
    let spec = |marked: bool| {
        json!({
            "canvas": "1080p",
            "duration": 4,
            "shutter": {"angle_degrees": 360, "samples": 32},
            "body": {
                "type": "group",
                "transform": {"rotation": {"from": 0, "to": 90}, "motion_blur": marked},
                "children": [{"type": "media", "path": "logo.png", "fit": "cover"}],
            },
            "overlays": [
                {"type": "media", "path": "logo.png", "duration": 2, "motion_blur": marked,
                 "enter": {"type": "slide", "duration": 0.5}},
                {"type": "text", "text": "Hello", "duration": 2, "motion_blur": marked,
                 "enter": {"type": "rise", "duration": 0.5}},
            ],
        })
    };
    let compiled = compile(&spec(true));
    assert_eq!(
        compiled["project"]["settings"]["shutter"],
        json!({"angle_degrees": 360.0, "phase_degrees": -90.0, "samples": 32})
    );
    let group = composition(&compiled, &tracks(&compiled)[0]["clips"][0]);
    let output = group["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["id"] == group["output"])
        .expect("the output node");
    assert_eq!(output["op"]["type"], "transform");
    assert_eq!(output["op"]["motion_blur"], true);
    let marked_clips = |compiled: &Value| {
        tracks(compiled)
            .iter()
            .flat_map(|track| track["clips"].as_array().expect("clips").clone())
            .filter(|clip| clip["motion_blur"] == true)
            .map(|clip| clip["visual"]["position"]["mode"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(marked_clips(&compiled), ["keyframes", "keyframes"]);

    let plain = compile(&spec(false));
    assert!(!plain.to_string().contains("motion_blur"));
    assert!(
        compile_error(&json!({
            "shutter": {"samples": 3},
            "body": {"type": "media", "path": "logo.png"},
        }))
        .contains("spec.shutter")
    );
}

#[test]
fn a_generator_in_a_group_marked_for_motion_blur_is_read_under_the_marked_transform() {
    let compiled = compile(&json!({
        "canvas": "1080p",
        "duration": 4,
        "body": {
            "type": "group",
            "transform": {"rotation": {"from": 0, "to": 90}, "motion_blur": true},
            "children": [{"type": "generator", "generator": {
                "effect": "checkerboard", "offset": {"from": [0, 0], "to": [1, 0]},
            }}],
        },
    }));
    let project = &compiled["project"];
    alpha2_model::Project::from_json(&project.to_string()).expect("a valid project");
    let group = composition(&compiled, &tracks(&compiled)[0]["clips"][0]);
    let nodes = group["nodes"].as_array().expect("nodes");
    let output = nodes
        .iter()
        .find(|node| node["id"] == group["output"])
        .expect("the output node");
    assert_eq!(
        (&output["op"]["type"], &output["op"]["motion_blur"]),
        (&json!("transform"), &json!(true))
    );
    let read = nodes
        .iter()
        .find(|node| node["op"]["type"] == "media")
        .expect("the generator's picture is read by a media node");
    let board = project["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["id"] == read["op"]["source_id"])
        .expect("the source read");
    assert_eq!(
        board["generator"]["effect"]["id"],
        "alpha2.generator.checkerboard"
    );
    assert_eq!(
        board["generator"]["effect"]["params"]["offset"]["mode"],
        "keyframes"
    );
}

#[test]
fn a_video_in_a_group_keeps_its_sound_outside_the_picture() {
    let compiled = compile(&json!({
        "duration": 3,
        "body": {"type": "group", "children": [{"type": "media", "path": "talk.mp4"}]},
    }));
    let audio = tracks(&compiled)
        .iter()
        .find(|track| track["kind"] == "audio")
        .expect("an audio track");
    let source = &audio["clips"][0]["source_id"];
    let sources = compiled["project"]["sources"].as_array().unwrap();
    let audio_source = sources.iter().find(|s| &s["id"] == source).unwrap();
    assert_eq!(audio_source["kind"], "audio");
    assert_eq!(audio_source["locator"], "talk.mp4");
}

#[test]
fn a_mixing_video_says_so_on_its_clip_or_on_its_media_node() {
    let mixing = json!({"type": "media", "path": "talk.mp4", "frame_interpolation": "mix"});
    let alone = compile(&json!({ "duration": 30, "body": mixing }));
    let clips = tracks(&alone)
        .iter()
        .flat_map(|track| track["clips"].as_array().into_iter().flatten())
        .map(|clip| {
            (
                clip["time_map"]["type"].as_str().unwrap_or("forward"),
                clip["frame_interpolation"].as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert!(clips.contains(&("forward", Some("mix"))), "{clips:?}");
    assert!(
        clips
            .iter()
            .all(|(map, mix)| mix.is_none() || *map == "forward"),
        "{clips:?}"
    );

    let grouped = compile(&json!({
        "duration": 3,
        "body": {"type": "group", "children": [mixing]},
    }));
    let nodes = grouped["project"]["compositions"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|composition| composition["nodes"].as_array().into_iter().flatten())
        .filter(|node| node["op"]["type"] == "media")
        .map(|node| node["op"]["frame_interpolation"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(nodes, [Some("mix")]);

    let held = compile(&json!({ "body": {"type": "media", "path": "talk.mp4"} }));
    assert!(!held.to_string().contains("frame_interpolation"));
}

#[test]
fn a_group_refuses_what_one_picture_over_one_time_cannot_hold() {
    let late_video = compile_error(&json!({
        "duration": 4,
        "body": {"type": "group", "children": [{"type": "media", "path": "talk.mp4", "at": 1}]},
    }));
    assert!(late_video.contains("whole time"), "{late_video}");
    let transition = compile_error(&json!({
        "body": {"type": "group", "children": [{
            "type": "sequence",
            "transition": {"type": "crossfade", "duration": 0.5},
            "children": [
                {"type": "color", "color": "#ff0000", "duration": 1},
                {"type": "color", "color": "#0000ff", "duration": 1},
            ],
        }]},
    }));
    assert!(transition.contains("no transitions"), "{transition}");
    let unknown = compile_error(&json!({
        "duration": 1,
        "body": {"type": "group", "effects": [{"effect": "no-such-effect"}], "children": [
            {"type": "color", "color": "#ff0000"},
        ]},
    }));
    assert!(unknown.contains("not a built-in effect"), "{unknown}");
    let param = compile_error(&json!({
        "duration": 1,
        "body": {"type": "group", "effects": [{"effect": "gaussian-blur", "strength": 1}], "children": [
            {"type": "color", "color": "#ff0000"},
        ]},
    }));
    assert!(param.contains("radius"), "{param}");
    let range = compile_error(&json!({
        "duration": 1,
        "body": {"type": "group", "effects": [{"effect": "gaussian-blur", "radius": 4}], "children": [
            {"type": "color", "color": "#ff0000"},
        ]},
    }));
    assert!(range.contains("radius"), "{range}");
    let transition_effect = compile_error(&json!({
        "duration": 1,
        "body": {"type": "group", "effects": [{"effect": "alpha2.transition.fade"}], "children": [
            {"type": "color", "color": "#ff0000"},
        ]},
    }));
    assert!(
        transition_effect.contains("transition"),
        "{transition_effect}"
    );
}

#[test]
fn a_generator_node_is_a_generated_clip() {
    let compiled = compile(&json!({
        "canvas": "1080p",
        "duration": 4,
        "body": {"type": "stack", "children": [
            {"type": "generator", "generator": {
                "effect": "fractal-noise", "scale": 4, "kind": "turbulent",
                "evolution": {"from": 0, "to": 360},
            }},
            {"type": "generator", "inset": 100, "generator": {
                "effect": "studio.sparkle", "version": 3, "density": 2,
            }},
        ]},
    }));
    let project = &compiled["project"];
    alpha2_model::Project::from_json(&project.to_string()).expect("a valid project");
    let clips = tracks(&compiled)
        .iter()
        .flat_map(|track| track["clips"].as_array().expect("clips"))
        .collect::<Vec<_>>();
    let effect_of = |clip: &Value| {
        let source = project["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .find(|source| source["id"] == clip["source_id"])
            .expect("the clip's source");
        assert_eq!(source["kind"], "generated");
        assert_eq!(source["generator"]["type"], "effect");
        source["generator"]["effect"].clone()
    };
    assert_eq!(clips.len(), 2);
    let noise = effect_of(clips[0]);
    assert_eq!(
        (&noise["id"], &noise["version"]),
        (&json!("alpha2.generator.fractal-noise"), &json!(1))
    );
    assert_eq!(
        noise["params"]["scale"]["value"],
        json!({"type": "float", "value": 4.0})
    );
    assert_eq!(
        noise["params"]["kind"]["value"],
        json!({"type": "enum", "value": 1})
    );
    let evolution = noise["params"]["evolution"]["keyframes"]
        .as_array()
        .expect("a ramp over the node's time");
    assert_eq!(
        evolution
            .iter()
            .map(|key| (key["time"].as_i64(), key["value"]["value"].as_f64()))
            .collect::<Vec<_>>(),
        [(Some(0), Some(0.0)), (Some(4 * SECOND), Some(360.0))]
    );
    assert_eq!(
        clips[0]["source_range"],
        json!({"start": 0, "end": 4 * SECOND})
    );
    assert_eq!(
        clips[0]["visual"]["scale"]["value"],
        json!({"x": 1.0, "y": 1.0})
    );

    let sparkle = effect_of(clips[1]);
    assert_eq!(
        (&sparkle["id"], &sparkle["version"]),
        (&json!("studio.sparkle"), &json!(3))
    );
    assert_eq!(
        sparkle["params"]["density"]["value"],
        json!({"type": "float", "value": 2.0})
    );
    let scale = &clips[1]["visual"]["scale"]["value"];
    let near =
        |value: &Value, expected: f64| (value.as_f64().expect("a number") - expected).abs() < 1e-6;
    assert!(
        near(&scale["x"], 1720.0 / 1920.0) && near(&scale["y"], 880.0 / 1080.0),
        "{scale}"
    );
}

#[test]
fn a_generator_node_takes_a_generator_with_the_parameters_it_declares() {
    let refused = |generator: Value| {
        compile_error(&json!({
            "duration": 1,
            "body": {"type": "generator", "generator": generator},
        }))
    };
    let unknown = refused(json!({"effect": "gaussian-blur"}));
    assert!(unknown.contains("not a built-in generator"), "{unknown}");
    let effect = refused(json!({"effect": "alpha2.effect.invert"}));
    assert!(effect.contains("is not a generator"), "{effect}");
    let param = refused(json!({"effect": "grid", "speed": 1}));
    assert!(
        param.contains("grid has no parameter speed") && param.contains("line_width"),
        "{param}"
    );
    let range = refused(json!({"effect": "fractal-noise", "complexity": 20}));
    assert!(range.contains("complexity"), "{range}");
    let as_effect = compile_error(&json!({
        "duration": 1,
        "body": {"type": "group", "effects": [{"effect": "alpha2.generator.grid"}], "children": [
            {"type": "color", "color": "#ff0000"},
        ]},
    }));
    assert!(
        as_effect.contains("is a generator, not an effect"),
        "{as_effect}"
    );
}

#[test]
fn an_effect_takes_a_node_as_its_named_image_input() {
    let compiled = compile(&json!({
        "duration": 2,
        "body": {
            "type": "group",
            "effects": [{
                "effect": "displacement-map",
                "map": {"type": "color", "color": "#808080"},
                "amount_x": 0.01,
                "channel_x": "red",
            }],
            "children": [{"type": "media", "path": "logo.png"}],
        },
    }));
    let group = composition(&compiled, &tracks(&compiled)[0]["clips"][0]);
    let effect = group["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["op"]["type"] == "effect")
        .expect("the effect");
    assert_eq!(
        effect["op"]["effect"]["id"],
        "alpha2.effect.displacement-map"
    );
    assert!(effect["op"]["inputs"]["map"].is_string());
    assert_eq!(
        effect["op"]["effect"]["params"]["channel_x"]["value"]["type"],
        "enum"
    );
}

fn shape_items(node: &Value) -> Vec<Value> {
    let compiled = compile(&json!({
        "canvas": {"width": 1000, "height": 500},
        "theme": {"accent": "#ff0000", "text": "#ffffff"},
        "duration": 2,
        "body": node,
    }));
    compiled["project"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find_map(|source| source["generator"]["items"].as_array().cloned())
        .expect("a shapes source")
}

#[test]
fn a_shape_places_its_outlines_in_its_area_and_paints_them_from_the_theme() {
    let items = shape_items(&json!({
        "type": "shape",
        "inset": [100, 500, 100, 0],
        "shapes": [{"shape": "rect", "center": [0.5, 0.5], "size": [1, 0.5], "corner_radius": 0.1}],
    }));
    // The area is the left half, 100 px in from top and bottom: 500 x 300.
    let rect = &items[0];
    assert_eq!(rect["type"], "rectangle");
    assert_eq!(rect["center"]["value"], json!({"x": 0.25, "y": 0.5}));
    assert_eq!(rect["size"]["value"], json!({"x": 0.5, "y": 0.3}));
    // 0.1 of the area's 300 px shorter side is 30 px, 0.06 of the canvas's 500 px.
    let corner = rect["corner_radius"]["value"].as_f64().unwrap();
    assert!((corner - 0.06).abs() < 1e-6, "{corner}");
    // Without a stroke it fills with the theme's accent.
    let fill = items.last().expect("a fill");
    assert_eq!(fill["type"], "fill");
    assert_eq!(fill["paint"]["value"]["color"]["red"], 1.0);
}

#[test]
fn a_shape_strokes_trims_and_fills_with_gradients_and_paths() {
    let items = shape_items(&json!({
        "type": "shape",
        "shapes": [{"shape": "path", "d": "M0 0.5 L1 0.5"}],
        "stroke": {"paint": {"$theme": "text", "alpha": 0.5}, "width": 0.02, "dash": [0.1, 0.05]},
        "trim": {"end": {"from": 0, "to": 1}},
        "fill": {"linear": {"stops": [{"$theme": "accent"}, "#0000ff"], "angle": 90}},
    }));
    let kinds = items
        .iter()
        .map(|item| item["type"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(kinds, ["path", "trim", "stroke", "fill"]);
    assert_eq!(items[1]["end"]["mode"], "keyframes");
    assert_eq!(items[2]["paint"]["value"]["color"]["alpha"], 0.5);
    assert_eq!(items[2]["dash"]["pattern"].as_array().unwrap().len(), 2);
    let gradient = &items[3]["paint"]["value"];
    assert_eq!(gradient["type"], "linear_gradient");
    // 90 degrees runs left to right across the area's middle.
    let close = |point: &Value, [x, y]: [f64; 2]| {
        (point["x"].as_f64().unwrap() - x).abs() < 1e-5
            && (point["y"].as_f64().unwrap() - y).abs() < 1e-5
    };
    assert!(close(&gradient["start"], [0.0, 0.5]), "{gradient}");
    assert!(close(&gradient["end"], [1.0, 0.5]), "{gradient}");
    assert_eq!(gradient["stops"][1]["offset"], 1.0);
}

#[test]
fn shape_values_are_checked() {
    let error = |node: Value| compile_error(&json!({"duration": 1, "body": node}));
    assert!(error(json!({"type": "shape", "shapes": []})).contains("at least one"));
    assert!(
        error(json!({"type": "shape", "shapes": [{"shape": "polygon", "points": 2}]}))
            .contains("points")
    );
    assert!(
        error(json!({"type": "shape", "shapes": [{"shape": "path", "d": "Q"}]})).contains(".d")
    );
    assert!(
        error(json!({"type": "shape", "shapes": [{"shape": "ellipse"}], "fill": {"radial": {"stops": ["#fff"]}}}))
            .contains("stops")
    );
    assert!(
        error(json!({"type": "shape", "shapes": [{"shape": "rect", "size": [-1, 1]}]}))
            .contains("size")
    );
}

fn visual_clips(project: &Value) -> Vec<Value> {
    tracks(project)
        .iter()
        .filter(|track| track["kind"] == "video")
        .flat_map(|track| track["clips"].as_array().cloned().unwrap_or_default())
        .collect()
}

#[test]
fn a_matte_shows_its_content_through_its_by_pictures_alpha_or_luma() {
    let compiled = compile(&json!({
        "duration": 3,
        "body": {
            "type": "matte",
            "content": {"type": "media", "path": "talk.mp4"},
            "by": {"type": "text", "text": "WINDOW", "style": "title"},
        },
    }));
    let clips = visual_clips(&compiled);
    let shown = clips
        .iter()
        .find(|clip| !clip["matte"].is_null())
        .expect("a matted clip");
    let by = clips
        .iter()
        .find(|clip| clip["id"] == shown["matte"]["source"])
        .expect("the matte clip");
    assert_eq!(shown["matte"]["mode"], "alpha");
    assert_eq!(by["audio"]["muted"], true);
    let inverted = compile(&json!({
        "duration": 1,
        "body": {
            "type": "matte", "use": "luma", "invert": true,
            "content": {"type": "color", "color": "#ff0000"},
            "by": {"type": "media", "path": "logo.png"},
        },
    }));
    let matted = visual_clips(&inverted)
        .into_iter()
        .find(|clip| !clip["matte"].is_null())
        .expect("a matted clip");
    assert_eq!(matted["matte"]["mode"], "luma_inverted");
}

#[test]
fn a_mask_over_a_crossfading_slideshow_mattes_every_slide_by_one_masked_fill() {
    let compiled = compile(&json!({
        "body": {
            "type": "mask",
            "inset": 100,
            "shapes": [{"shape": "rect", "corner_radius": 0.1, "feather": 0.01}],
            "content": {
                "type": "slideshow",
                "items": ["slides/01.jpg", "slides/02.jpg", "slides/03.jpg"],
                "seconds": 2,
                "transition": {"type": "crossfade", "duration": 0.5},
            },
        },
    }));
    let clips = visual_clips(&compiled);
    let slides = clips
        .iter()
        .filter(|clip| !clip["matte"].is_null())
        .collect::<Vec<_>>();
    assert_eq!(slides.len(), 3);
    let source = &slides[0]["matte"]["source"];
    assert!(
        slides
            .iter()
            .all(|slide| &slide["matte"]["source"] == source)
    );
    let fill = clips
        .iter()
        .find(|clip| &clip["id"] == source)
        .expect("the masked fill");
    let mask = &fill["masks"][0];
    assert_eq!(mask["shape"]["type"], "rectangle");
    assert!(mask["feather"]["value"].as_f64().unwrap() > 0.0);
}

#[test]
fn a_matte_or_mask_isolates_layered_content_and_refuses_moving_transitions() {
    // Two layers at once are drawn as one picture first, then matted.
    let layered = compile(&json!({
        "duration": 2,
        "body": {
            "type": "mask",
            "shapes": [{"shape": "ellipse"}],
            "content": {"type": "stack", "children": [
                {"type": "color", "color": "#ff0000"},
                {"type": "text", "text": "Over"},
            ]},
        },
    }));
    let matted = visual_clips(&layered)
        .into_iter()
        .filter(|clip| !clip["matte"].is_null())
        .collect::<Vec<_>>();
    assert_eq!(matted.len(), 1);
    assert!(ops(composition(&layered, &matted[0])).contains(&"merge".to_owned()));
    // A mask over a matte nests by isolating the matte.
    let nested = compile(&json!({
        "duration": 2,
        "body": {
            "type": "mask",
            "shapes": [{"shape": "rect", "size": [0.5, 0.5]}],
            "content": {
                "type": "matte",
                "content": {"type": "media", "path": "logo.png"},
                "by": {"type": "text", "text": "IN"},
            },
        },
    }));
    let group = visual_clips(&nested)
        .into_iter()
        .find(|clip| !clip["matte"].is_null())
        .expect("the isolated matte");
    assert!(ops(composition(&nested, &group)).contains(&"matte".to_owned()));
    let masked = |transition: &str| {
        json!({
            "body": {
                "type": "mask",
                "shapes": [{"shape": "ellipse"}],
                "content": {
                    "type": "sequence",
                    "transition": {"type": transition, "duration": 0.5},
                    "children": [
                        {"type": "color", "color": "#ff0000", "duration": 1},
                        {"type": "color", "color": "#0000ff", "duration": 1},
                    ],
                },
            },
        })
    };
    let moving = compile_error(&masked("directional"));
    assert!(
        moving.contains("alpha2.transition.directional moves"),
        "{moving}"
    );
    // A wipe mixes in place, so each side takes the mask.
    let wiped = compile(&masked("wipe-left"));
    assert!(
        visual_clips(&wiped)
            .iter()
            .filter(|clip| clip["source_id"] != Value::Null)
            .count()
            >= 2
    );
}

fn faces(files: &[std::sync::Arc<[u8]>]) -> Vec<crate::TextFont> {
    crate::font_faces(files.iter().cloned()).expect("fonts")
}

fn compile_with_font(spec: &Value) -> Result<Value, String> {
    let font: std::sync::Arc<[u8]> =
        std::sync::Arc::from(&include_bytes!("../../../tests/fonts/Alpha2Fixture.ttf")[..]);
    compile_json(&spec.to_string(), &facts().to_string(), &faces(&[font]))
        .map(|text| serde_json::from_str(&text).expect("JSON"))
        .map_err(|error| error.to_string())
}

fn layout_roots(project: &Value) -> Vec<Value> {
    project["project"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .filter_map(|source| source["generator"].get("root").cloned())
        .collect()
}

#[test]
fn a_box_lays_out_text_shapes_and_colors_in_one_layout_in_its_area() {
    let compiled = compile(&json!({
        "canvas": {"width": 1000, "height": 500},
        "duration": 2,
        "body": {
            "type": "box",
            "inset": 50,
            "flex_direction": "column",
            "gap": "10px",
            "padding": "20px",
            "background": {"$theme": "surface"},
            "border_radius": "12px",
            "children": [
                {"box": {"flex_grow": 1}, "node": {"type": "text", "text": "Title", "font_size": 40}},
                {"box": {"height": "20px"}, "node": {"type": "shape", "shapes": [{"shape": "ellipse"}]}},
                {"box": {"height": "4px"}, "node": {"type": "color", "color": "#ff0000"}},
            ],
        },
    }));
    let roots = layout_roots(&compiled);
    assert_eq!(roots.len(), 1);
    let root = &roots[0];
    // The root's padding puts the box 50 px inside the canvas.
    assert_eq!(
        root["padding"]["value"]["top"], "50px",
        "{}",
        root["padding"]
    );
    let card = &root["children"][0];
    assert_eq!(card["flex_direction"], "column");
    assert!(card["background"].is_object());
    let kids = card["children"].as_array().unwrap();
    assert_eq!(kids[0]["text"]["value"], "Title");
    assert_eq!(kids[0]["flex_grow"]["value"], 1.0);
    assert!(kids[1]["shape"]["items"].is_array());
    assert!(kids[2]["background"].is_object());
}

#[test]
fn box_lengths_may_be_theme_lengths_and_colors_theme_colors() {
    let compiled = compile(&json!({
        "canvas": {"width": 1000, "height": 500},
        "duration": 2,
        "body": {
            "type": "box",
            "padding": {"$theme": "margin", "scale": 2},
            "children": [
                {"box": {"height": {"$theme": "title_size"}}, "node": {"type": "text", "text": "T", "color": {"$theme": "accent"}}},
            ],
        },
    }));
    let card = &layout_roots(&compiled)[0]["children"][0];
    let near = |value: &Value, want: f64| (value.as_f64().expect("a number") - want).abs() < 1e-6;
    assert!(near(&card["padding"]["value"]["top"], 0.08), "{card}");
    assert!(near(&card["children"][0]["height"]["value"], 0.1), "{card}");
    let wrong = compile_error(&json!({
        "duration": 1,
        "body": {"type": "box", "gap": {"$theme": "accent"}, "children": []},
    }));
    assert!(wrong.starts_with("spec.body.gap.$theme:"), "{wrong}");
}

#[test]
fn a_box_places_a_picture_in_its_measured_box_between_the_layout_under_and_over_it() {
    let compiled = compile_with_font(&json!({
        "canvas": {"width": 1000, "height": 500},
        "duration": 2,
        "body": {
            "type": "box",
            "flex_direction": "column",
            "padding": "20px",
            "background": "#202020",
            "children": [
                {"box": {"border_radius": "16px", "width": "200px", "height": "200px"}, "node": {"type": "media", "path": "logo.png", "fit": "cover"}},
                {"type": "text", "text": "Caption", "font_size": 30},
            ],
        },
    }))
    .expect("compiles");
    // The card's background under the picture, the caption over it.
    let roots = layout_roots(&compiled);
    assert_eq!(roots.len(), 2, "{roots:?}");
    let clips = visual_clips(&compiled);
    let picture = clips
        .iter()
        .find(|clip| {
            compiled["project"]["sources"]
                .as_array()
                .unwrap()
                .iter()
                .any(|source| source["id"] == clip["source_id"] && source["locator"] == "logo.png")
        })
        .expect("the picture");
    // Its rounded corners come from a masked matte.
    assert!(!picture["matte"].is_null());
    let position = &picture["visual"]["position"]["value"];
    assert!(
        (position["x"].as_f64().unwrap() - 0.12).abs() < 1e-3,
        "{position}"
    );
}

#[test]
fn a_boxed_picture_needs_fonts_only_beside_text_and_a_still_place() {
    let picture = json!({"type": "media", "path": "logo.png"});
    compile(&json!({"duration": 1, "body": {"type": "box", "children": [picture]}}));
    let beside_text = compile_error(&json!({
        "duration": 1,
        "body": {"type": "box", "children": [picture, {"type": "text", "text": "Hi"}]},
    }));
    assert!(beside_text.contains("fonts"), "{beside_text}");
    let moving = compile_with_font(&json!({
        "duration": 1,
        "body": {"type": "box", "padding": {"mode": "keyframes", "keyframes": [
            {"time": 0, "value": "0px", "interpolation": {"type": "linear"}},
            {"time": SECOND, "value": "40px", "interpolation": {"type": "linear"}},
        ]}, "children": [{"type": "media", "path": "logo.png"}]},
    }))
    .expect_err("a moving place");
    assert!(moving.contains("keeps still"), "{moving}");
    let own = compile_error(&json!({"duration": 1, "body": {"type": "box", "text": "x"}}));
    assert!(own.contains("sets `text` itself"), "{own}");
}

fn video_clips(fields: &Value) -> Result<Vec<Value>, String> {
    let mut node = json!({"type": "media", "path": "grid1.mp4"});
    node.as_object_mut()
        .expect("object")
        .extend(fields.as_object().expect("object").clone());
    compile_json(
        &json!({"body": node}).to_string(),
        &facts().to_string(),
        &[],
    )
    .map(|text| {
        let compiled: Value = serde_json::from_str(&text).expect("JSON");
        visual_clips(&compiled)
    })
    .map_err(|error| error.to_string())
}

#[test]
fn a_video_shorter_or_longer_than_its_node_does_what_it_says() {
    let span = |clip: &Value, field: &str| {
        clip[field]["end"].as_i64().unwrap() - clip[field]["start"].as_i64().unwrap()
    };
    // grid1.mp4 lasts 31 s.
    let frozen = video_clips(&json!({"duration": 40})).expect("compiles");
    assert_eq!(frozen.len(), 2);
    assert_eq!(frozen[1]["time_map"]["type"], "freeze");
    let looped = video_clips(&json!({"duration": 40, "when_short": "loop"})).expect("compiles");
    assert_eq!(looped[0]["time_map"]["type"], "loop");
    let slowed = video_clips(&json!({"duration": 40, "when_short": "stretch"})).expect("compiles");
    assert_eq!(slowed.len(), 1);
    assert_eq!(span(&slowed[0], "timeline_range"), 40 * SECOND);
    assert_eq!(span(&slowed[0], "source_range"), 31 * SECOND);
    let blank = video_clips(&json!({"duration": 40, "when_short": "blank"})).expect("compiles");
    assert_eq!(blank.len(), 2);
    assert_eq!(
        blank[0]["timeline_range"],
        json!({"start": 31 * SECOND, "end": 40 * SECOND}),
        "nothing is drawn to the end"
    );
    assert_eq!(span(&blank[1], "timeline_range"), 31 * SECOND);
    assert!(video_clips(&json!({"duration": 40, "when_short": "error"})).is_err());

    let trimmed = video_clips(&json!({"duration": 10})).expect("compiles");
    assert_eq!(span(&trimmed[0], "source_range"), 10 * SECOND);
    let hurried = video_clips(&json!({"duration": 10, "when_long": "stretch"})).expect("compiles");
    assert_eq!(span(&hurried[0], "source_range"), 31 * SECOND);
    let refused = video_clips(&json!({"duration": 10, "when_long": "error"})).expect_err("refused");
    assert!(refused.contains("longer"), "{refused}");
}

#[test]
fn a_looping_video_refuses_a_speed_other_than_one() {
    // grid1.mp4 lasts 31 s, grid4.mp4 34 s.
    for fields in [
        json!({"duration": 62, "loop": true, "speed": 2}),
        json!({"duration": 62, "when_short": "loop", "speed": 2}),
        json!({"loop": true, "speed": 2}),
    ] {
        let error = video_clips(&fields).expect_err("refused");
        assert!(error.starts_with("spec.body.speed: "), "{error}");
    }
    let grid = |speed: f64| {
        json!({"body": {"type": "grid", "length": "longest_loop", "children": [
            {"type": "media", "path": "grid1.mp4", "speed": speed},
            {"type": "media", "path": "grid4.mp4"},
        ]}})
    };
    let error = compile_error(&grid(2.0));
    assert!(
        error.starts_with("spec.body.children[0].speed: "),
        "{error}"
    );

    let looped = video_clips(&json!({"duration": 62, "loop": true})).expect("compiles");
    assert_eq!(looped[0]["time_map"]["type"], "loop");
    let faster = video_clips(&json!({"speed": 2})).expect("compiles");
    let span = |clip: &Value, field: &str| {
        clip[field]["end"].as_i64().unwrap() - clip[field]["start"].as_i64().unwrap()
    };
    assert_eq!(
        span(&faster[0], "source_range"),
        2 * span(&faster[0], "timeline_range")
    );
    // At half speed grid1.mp4 is the longest cell, so it plays once and does not loop.
    let slower = &visual_clips(&compile(&grid(0.5)))[0];
    assert_eq!(slower["time_map"]["type"], "forward");
    assert_eq!(
        span(slower, "timeline_range"),
        2 * span(slower, "source_range")
    );
}

fn curve_from(source_start: i64, points: &[(i64, f64)]) -> (Value, i64) {
    let points: Vec<alpha2_eval::SpeedPoint> = points
        .iter()
        .map(|&(time, speed)| alpha2_eval::SpeedPoint {
            time: alpha2_time::MediaTime::from_ticks(time),
            speed,
        })
        .collect();
    let (map, [_, reached]) = alpha2_eval::time_curve_from_speeds(
        alpha2_time::MediaTime::from_ticks(source_start),
        &points,
    )
    .expect("a curve");
    (serde_json::to_value(&map).expect("JSON"), reached.ticks())
}

fn keys(clip: &Value) -> Vec<(i64, i64)> {
    clip["time_map"]["keyframes"]
        .as_array()
        .expect("keyframes")
        .iter()
        .map(|key| {
            (
                key["time"].as_i64().unwrap(),
                key["source_time"].as_i64().unwrap(),
            )
        })
        .collect()
}

fn ticks(start: i64, end: i64) -> Value {
    json!({"start": start, "end": end})
}

#[test]
fn speed_points_play_a_video_along_the_curve_made_from_them() {
    let ramp = json!([{"at": 0, "speed": 1}, {"at": 4, "speed": 3}]);
    let clips = video_clips(&json!({"path": "wide.mp4", "speed_points": ramp})).expect("compiles");
    assert_eq!(clips.len(), 1);
    let (curve, reached) = curve_from(0, &[(0, 1.0), (4 * SECOND, 3.0), (560_000, 3.0)]);
    assert_eq!(reached, 10 * SECOND);
    assert_eq!(clips[0]["time_map"], curve);
    assert_eq!(clips[0]["timeline_range"], ticks(0, 560_000));
    assert_eq!(clips[0]["source_range"], ticks(0, 10 * SECOND));
    assert_eq!(clips[0]["audio"]["preserve_pitch"], true);
    let resampled =
        video_clips(&json!({"path": "wide.mp4", "speed_points": ramp, "preserve_pitch": false}))
            .expect("compiles");
    assert!(resampled[0]["audio"]["preserve_pitch"].is_null());

    let cut = video_clips(&json!({"path": "wide.mp4", "duration": 2, "speed_points": ramp}))
        .expect("compiles");
    assert_eq!(cut.len(), 1);
    let (curve, reached) = curve_from(0, &[(0, 1.0), (2 * SECOND, 2.0)]);
    assert_eq!(reached, 3 * SECOND);
    assert_eq!(cut[0]["time_map"], curve);
    assert_eq!(cut[0]["timeline_range"], ticks(0, 2 * SECOND));
    assert_eq!(cut[0]["source_range"], ticks(0, 3 * SECOND));

    let later = visual_clips(&compile(&json!({"body": {"type": "sequence", "children": [
        {"type": "color", "color": "#ff0000", "duration": 1},
        {"type": "media", "path": "wide.mp4", "trim_start": 2, "speed_points": [
            {"at": 0, "speed": 2},
        ]},
    ]}})));
    let later = later
        .iter()
        .find(|clip| clip["time_map"]["type"] == "curve")
        .expect("a curve clip");
    assert_eq!(later["timeline_range"], ticks(SECOND, 5 * SECOND));
    assert_eq!(later["source_range"], ticks(2 * SECOND, 10 * SECOND));
    assert_eq!(
        keys(later),
        [(SECOND, 2 * SECOND), (5 * SECOND, 10 * SECOND)]
    );
}

#[test]
fn two_speed_points_at_one_time_are_a_jump() {
    let jump = video_clips(&json!({"path": "wide.mp4", "speed_points": [
        {"at": 0, "speed": 1}, {"at": 2, "speed": 1}, {"at": 2, "speed": 3},
    ]}))
    .expect("compiles");
    assert_eq!(
        keys(&jump[0]),
        [(0, 0), (2 * SECOND, 2 * SECOND), (560_000, 10 * SECOND)]
    );
    let from_the_start = video_clips(&json!({"path": "wide.mp4", "speed_points": [
        {"at": 0, "speed": 5}, {"at": 0, "speed": 1},
    ]}))
    .expect("compiles");
    assert_eq!(
        keys(&from_the_start[0]),
        [(0, 0), (10 * SECOND, 10 * SECOND)]
    );
}

#[test]
fn a_video_with_speed_points_lasts_until_they_have_played_it() {
    let length = |fields: Value| {
        let clips = video_clips(&fields).expect("compiles");
        assert_eq!(clips.len(), 1);
        clips[0]["timeline_range"]["end"].as_i64().unwrap()
    };
    assert_eq!(
        length(json!({"path": "wide.mp4", "speed_points": [{"at": 0, "speed": 2}]})),
        5 * SECOND
    );
    assert_eq!(
        length(json!({"path": "wide.mp4", "speed_points": [{"at": 3, "speed": 0.5}]})),
        20 * SECOND
    );
    assert_eq!(
        length(json!({"path": "wide.mp4", "speed_points": [
            {"at": 0, "speed": 0}, {"at": 2, "speed": 0}, {"at": 2, "speed": 1},
        ]})),
        12 * SECOND
    );

    let ramp = video_clips(&json!({"speed_points": [
        {"at": 0, "speed": 1}, {"at": 20, "speed": 3},
    ]}))
    .expect("compiles");
    let end = ramp[0]["timeline_range"]["end"].as_i64().unwrap();
    #[expect(clippy::cast_precision_loss, reason = "ticks of a media time")]
    let played = |time: i64| time as f64 * (1.0 + time as f64 / (20 * SECOND) as f64);
    #[expect(clippy::cast_precision_loss, reason = "ticks of a media time")]
    let whole = (31 * SECOND) as f64;
    assert!(played(end) <= whole && whole < played(end + 1), "{end}");
    let last = *keys(&ramp[0]).last().unwrap();
    #[expect(clippy::cast_possible_truncation, reason = "a time inside the file")]
    let reached = played(end) as i64;
    assert_eq!(last, (end, reached));
    assert_eq!(ramp[0]["source_range"], ticks(0, reached));

    let held = video_clips(&json!({"duration": 40, "speed_points": [
        {"at": 0, "speed": 1}, {"at": 20, "speed": 3},
    ]}))
    .expect("compiles");
    assert_eq!(held.len(), 2);
    assert_eq!(
        held[1]["time_map"],
        json!({"type": "freeze", "source_time": 31 * SECOND - 4000})
    );
}

#[test]
fn speed_points_that_end_at_rest_end_the_video_there() {
    let stop = json!([{"at": 0, "speed": 1}, {"at": 2, "speed": 0}]);
    let alone = video_clips(&json!({"path": "wide.mp4", "speed_points": stop})).expect("compiles");
    assert_eq!(alone.len(), 1);
    assert_eq!(alone[0]["timeline_range"], ticks(0, 2 * SECOND));
    assert_eq!(alone[0]["source_range"], ticks(0, SECOND));

    let held = video_clips(&json!({"path": "wide.mp4", "duration": 5, "speed_points": stop}))
        .expect("compiles");
    assert_eq!(held.len(), 2);
    assert_eq!(held[1]["timeline_range"], ticks(2 * SECOND, 5 * SECOND));
    assert_eq!(
        held[1]["time_map"],
        json!({"type": "freeze", "source_time": SECOND})
    );

    let never = video_clips(&json!({"path": "wide.mp4", "speed_points": [{"at": 0, "speed": 0}]}))
        .expect_err("refused");
    assert!(
        never.starts_with("spec.body.speed_points: ") && never.contains("never plays"),
        "{never}"
    );
}

#[test]
fn speed_points_refuse_what_a_changing_speed_cannot_be() {
    let one = json!([{"at": 0, "speed": 2}]);
    let refused = |mut fields: Value, at: &str, says: &str| {
        let object = fields.as_object_mut().expect("object");
        object.entry("speed_points").or_insert_with(|| one.clone());
        let error = video_clips(&fields).expect_err("refused");
        assert!(
            error.starts_with(&format!("spec.body.{at}: ")) && error.contains(says),
            "{error}"
        );
    };
    refused(json!({"speed": 2}), "speed_points", "not both");
    refused(
        json!({"loop": true, "duration": 62}),
        "speed_points",
        "loops",
    );
    refused(
        json!({"when_short": "loop", "duration": 62}),
        "speed_points",
        "loops",
    );
    refused(json!({"when_short": "stretch"}), "speed_points", "stretch");
    refused(json!({"when_long": "stretch"}), "speed_points", "stretch");
    refused(json!({"reverse": true}), "reverse", "forward");
    refused(
        json!({"speed_points": [{"at": 0, "speed": -1}]}),
        "speed_points[0].speed",
        "0 or more",
    );
    refused(
        json!({"speed_points": [{"at": -1, "speed": 1}]}),
        "speed_points[0].at",
        "not a time",
    );
    refused(
        json!({"speed_points": [{"at": 2, "speed": 1}, {"at": 1, "speed": 1}]}),
        "speed_points[1].at",
        "before the point it follows",
    );
    let many = (0..alpha2_model::MAX_KEYFRAMES - 1)
        .map(|index| json!({"at": index, "speed": 1}))
        .collect::<Vec<_>>();
    refused(json!({"speed_points": many}), "speed_points", "more than");
    refused(
        json!({"speed_points": [{"at": 0, "speed": 1e9}]}),
        "speed_points",
        "less than one tick",
    );

    assert!(video_clips(&json!({"speed": 1, "speed_points": one})).is_ok());
    assert!(
        video_clips(&json!({"when_short": "loop", "duration": 10, "speed_points": one})).is_ok()
    );

    let grid = compile_error(
        &json!({"body": {"type": "grid", "length": "longest_loop", "children": [
            {"type": "media", "path": "grid1.mp4", "speed_points": one},
            {"type": "media", "path": "grid4.mp4"},
        ]}}),
    );
    assert!(
        grid.starts_with("spec.body.children[0].speed_points: "),
        "{grid}"
    );
    for field in ["speed_points", "reverse"] {
        let mut child = json!({"type": "media", "path": "talk.mp4"});
        child[field] = if field == "reverse" {
            json!(true)
        } else {
            one.clone()
        };
        let group = compile_error(&json!({
            "duration": 3,
            "body": {"type": "group", "children": [child]},
        }));
        assert!(group.contains("speed_points, reverse"), "{group}");
    }
}

#[test]
fn a_reversed_video_plays_from_its_end_to_its_start() {
    let whole = video_clips(&json!({"path": "wide.mp4", "reverse": true})).expect("compiles");
    assert_eq!(whole.len(), 1);
    assert_eq!(whole[0]["time_map"], json!({"type": "reverse"}));
    assert_eq!(whole[0]["timeline_range"], ticks(0, 10 * SECOND));
    assert_eq!(whole[0]["source_range"], ticks(0, 10 * SECOND));
    assert!(whole[0]["audio"]["preserve_pitch"].is_null());

    let faster =
        video_clips(&json!({"path": "wide.mp4", "reverse": true, "speed": 2})).expect("compiles");
    assert_eq!(faster[0]["time_map"], json!({"type": "reverse"}));
    assert_eq!(faster[0]["timeline_range"], ticks(0, 5 * SECOND));
    assert_eq!(faster[0]["source_range"], ticks(0, 10 * SECOND));
    assert_eq!(faster[0]["audio"]["preserve_pitch"], true);

    let cut = video_clips(&json!({"path": "wide.mp4", "reverse": true, "duration": 4}))
        .expect("compiles");
    assert_eq!(cut.len(), 1);
    assert_eq!(cut[0]["time_map"], json!({"type": "reverse"}));
    assert_eq!(cut[0]["source_range"], ticks(6 * SECOND, 10 * SECOND));

    let held = video_clips(&json!({
        "path": "wide.mp4", "reverse": true, "trim_start": 2, "trim_end": 6, "duration": 9,
    }))
    .expect("compiles");
    assert_eq!(held.len(), 2);
    assert_eq!(held[0]["time_map"], json!({"type": "reverse"}));
    assert_eq!(held[0]["timeline_range"], ticks(0, 4 * SECOND));
    assert_eq!(held[0]["source_range"], ticks(2 * SECOND, 6 * SECOND));
    assert_eq!(held[1]["timeline_range"], ticks(4 * SECOND, 9 * SECOND));
    assert_eq!(
        held[1]["time_map"],
        json!({"type": "freeze", "source_time": 2 * SECOND})
    );
    assert_eq!(
        held[1]["source_range"],
        ticks(2 * SECOND, 2 * SECOND + 4000)
    );

    let slowed = video_clips(&json!({
        "path": "wide.mp4", "reverse": true, "duration": 15, "when_short": "stretch",
    }))
    .expect("compiles");
    assert_eq!(slowed.len(), 1);
    assert_eq!(slowed[0]["time_map"], json!({"type": "reverse"}));
    assert_eq!(slowed[0]["timeline_range"], ticks(0, 15 * SECOND));
    assert_eq!(slowed[0]["source_range"], ticks(0, 10 * SECOND));

    for fields in [
        json!({"reverse": true, "loop": true, "duration": 62}),
        json!({"reverse": true, "when_short": "loop", "duration": 62}),
    ] {
        let error = video_clips(&fields).expect_err("refused");
        assert!(error.starts_with("spec.body.reverse: "), "{error}");
    }
}

#[test]
fn times_past_what_a_project_holds_are_refused_with_a_path() {
    let cases = [
        (
            json!({"body": {"type": "stack", "children": [
                {"type": "color", "at": 1e300, "duration": 1e300},
            ]}}),
            "spec.body.children[0].duration: ",
        ),
        (
            json!({"body": {"type": "stack", "children": [
                {"type": "color", "at": 1e14, "duration": 1e14},
            ]}}),
            "spec.body.children[0].duration: ",
        ),
        (
            json!({"duration": 1e11, "body": {"type": "color"}}),
            "spec.duration: ",
        ),
        // Each value fits; their sum does not.
        (
            json!({"body": {"type": "stack", "children": [
                {"type": "color", "at": 5e10, "duration": 5e10},
            ]}}),
            "spec.body.children[0]: it ends past the latest time a project holds",
        ),
        (
            json!({"body": {"type": "sequence", "children": [
                {"type": "color", "duration": 3e10},
                {"type": "color", "duration": 3e10},
                {"type": "color", "duration": 3e10},
            ]}}),
            "spec.body: it ends past the latest time a project holds",
        ),
        (
            json!({"duration": 1, "body": {"type": "media", "path": "logo.png",
                "zoom": {"from": 1, "to": 2, "at": 5e10, "duration": 3e10}}}),
            "spec.body.zoom: it ends past the latest time a project holds",
        ),
        // The key fits from the node's start, which is late on the timeline.
        (
            json!({"body": {"type": "stack", "children": [
                {"type": "media", "path": "logo.png", "at": 3e9, "duration": 1,
                    "zoom": {"from": 1, "to": 2, "at": 7e10, "duration": 3e9}},
            ]}}),
            "spec.body.children[0].zoom: it ends past the latest time a project holds",
        ),
        (
            json!({"theme": {"text_seconds": 1e11}, "body": {"type": "text", "text": "x"}}),
            "spec.theme: text_seconds is 100000000000 s, past the latest time",
        ),
        (
            json!({"body": {"type": "sequence", "transition": {"type": "wipe-left", "duration": 0.5},
            "children": [
                {"type": "media", "path": "logo.png", "duration": 4},
                {"type": "text", "text": "Mid", "duration": 2.333_333_333_333_333_3e38},
                {"type": "color", "duration": 2},
            ]}}),
            "spec.body.children[1].duration: ",
        ),
    ];
    for (spec, expected) in cases {
        let outcome =
            std::panic::catch_unwind(|| compile_json(&spec.to_string(), &facts().to_string(), &[]))
                .unwrap_or_else(|_| panic!("panicked: {spec}"));
        let error = outcome.expect_err("refused").to_string();
        assert!(error.starts_with(expected), "{error}");
    }
    // Entrance delays past the latest time are not added up: the spec is refused for its
    // track count, not lost to an overflow.
    let staggered = json!({"duration": 1, "body": {"type": "stack", "stagger": 7e10,
        "enter": {"type": "fade", "duration": 0.5},
        "children": vec![json!({"type": "color"}); 1100]}});
    assert!(std::panic::catch_unwind(|| compile_error(&staggered)).is_ok());
    let mut facts = facts();
    facts["media"]["wide.mp4"]["duration_ticks"] = json!(i64::MAX);
    let error = compile_json(
        &json!({"body": {"type": "media", "path": "wide.mp4"}}).to_string(),
        &facts.to_string(),
        &[],
    )
    .expect_err("refused")
    .to_string();
    assert!(
        error.starts_with("spec.body.path: the facts give \"wide.mp4\" a duration of"),
        "{error}"
    );
}

fn compile_without_a_length(file: &str, spec: &Value) -> Result<String, String> {
    let mut facts = facts();
    facts["media"][file]
        .as_object_mut()
        .expect("facts")
        .remove("duration_ticks");
    compile_json(&spec.to_string(), &facts.to_string(), &[]).map_err(|error| error.to_string())
}

#[test]
fn a_trimmed_video_needs_no_length() {
    for (file, body) in [
        ("wide.mp4", json!({"type": "media", "path": "wide.mp4"})),
        (
            "music.m4a",
            json!({"type": "stack", "children": [
                {"type": "color", "duration": 1},
                {"type": "audio", "path": "music.m4a"},
            ]}),
        ),
    ] {
        let mut spec = json!({"body": body});
        let error = compile_without_a_length(file, &spec).expect_err("an open end");
        assert!(
            error.ends_with(&format!(
                "\"{file}\" has no length that can be measured; give trim_end"
            )),
            "{error}"
        );
        let node = match file {
            "wide.mp4" => &mut spec["body"],
            _ => &mut spec["body"]["children"][1],
        };
        node["trim_end"] = json!(1);
        compile_without_a_length(file, &spec).expect("a trimmed file compiles");
    }
}

#[test]
fn a_fitted_slideshow_needs_the_length() {
    let mut spec = slideshow();
    spec["body"]
        .as_object_mut()
        .expect("body")
        .remove("seconds");
    spec["body"]["fit_to"] = json!("music.m4a");
    spec["audio"] = json!([{"type": "audio", "path": "music.m4a", "trim_end": 4}]);
    let error = compile_without_a_length("music.m4a", &spec).expect_err("no length to fit");
    assert_eq!(
        error,
        "spec.body.fit_to: \"music.m4a\" has no length that can be measured; give seconds"
    );
    compile(&spec);
    let error =
        compile_without_a_length("music.m4a", &slideshow()).expect_err("a bed plays it all");
    assert_eq!(
        error,
        "spec.audio[0].path: \"music.m4a\" has no length that can be measured; give it to an \
         audio node with trim_end"
    );
}

#[test]
fn canvas_presets_give_their_size_at_30_fps() {
    let settings = |canvas: Option<Value>| {
        let mut spec = json!({"duration": 1, "body": {"type": "color"}});
        if let Some(canvas) = canvas {
            spec["canvas"] = canvas;
        }
        let compiled = compile(&spec);
        let settings = &compiled["project"]["settings"];
        json!([
            settings["width"],
            settings["height"],
            settings["frame_rate"]["num"],
            settings["frame_rate"]["den"]
        ])
    };
    for (name, width, height) in [
        ("1080p", 1920, 1080),
        ("4k", 3840, 2160),
        ("720p", 1280, 720),
        ("vertical", 1080, 1920),
        ("square", 1080, 1080),
        ("portrait", 1080, 1350),
    ] {
        let expected = json!([width, height, 30, 1]);
        assert_eq!(settings(Some(json!(name))), expected, "{name}");
        assert_eq!(settings(Some(json!({"preset": name}))), expected, "{name}");
    }
    assert_eq!(settings(None), json!([1920, 1080, 30, 1]));
    assert_eq!(settings(Some(json!({}))), json!([1920, 1080, 30, 1]));
}

#[test]
fn an_unknown_canvas_preset_is_refused_with_the_known_ones() {
    for name in [
        "youtube-1080p",
        "youtube-4k",
        "youtube-720p",
        "shorts",
        "reels",
        "tiktok",
        "landscape",
    ] {
        let error =
            compile_error(&json!({"canvas": name, "duration": 1, "body": {"type": "color"}}));
        let expected = format!(
            "unknown canvas preset \"{name}\"; the presets are 1080p, 4k, 720p, vertical, square, portrait"
        );
        assert!(error.contains(&expected), "{error}");
    }
}

#[test]
fn a_zero_canvas_is_refused_before_anything_is_lowered() {
    for counter in [
        json!({"type": "counter", "start": 0, "end": 5, "duration": 1}),
        json!({"type": "counter", "start": 0, "end": 5, "duration": 1, "font_size": 40}),
        json!({"type": "color", "duration": 1}),
    ] {
        let spec = json!({"canvas": {"width": 0, "height": 0}, "body": counter});
        let outcome =
            std::panic::catch_unwind(|| compile_json(&spec.to_string(), &facts().to_string(), &[]))
                .unwrap_or_else(|_| panic!("panicked: {spec}"));
        let error = outcome.expect_err("refused").to_string();
        assert!(error.starts_with("spec.canvas: "), "{error}");
    }
}

#[test]
fn old_specs_compile_to_projects_that_load() {
    let golden = golden();
    let facts = golden["facts"].to_string();
    for case in golden["cases"].as_array().expect("cases") {
        let compiled: Value = serde_json::from_str(
            &compile_json(&case["spec"].to_string(), &facts, &[]).expect("compiles"),
        )
        .expect("JSON");
        alpha2_model::Project::from_json(&compiled["project"].to_string())
            .unwrap_or_else(|error| panic!("{error}: {}", case["spec"]));
    }
}

#[test]
fn a_counter_counts_over_at_most_its_frame_budget() {
    let counter = |duration: f64, rate: u32| {
        json!({"canvas": {"preset": "1080p", "frame_rate": rate},
            "body": {"type": "counter", "start": 0, "end": 1_000_000, "duration": duration}})
    };
    let started = std::time::Instant::now();
    let error = compile_error(&counter(1e9, 30));
    assert!(error.starts_with("spec.body: the count spans"), "{error}");
    let error = compile_error(&counter(7200.0, 60));
    assert!(error.contains("431999 frames"), "{error}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    compile(&counter(60.0, 60));
}

fn incoming_ramps_in_over(compiled: &Value, overlap: i64) {
    let lanes = tracks(compiled)
        .iter()
        .filter(|track| track["kind"] == "video")
        .collect::<Vec<_>>();
    assert_eq!(
        lanes.len(),
        2,
        "the incoming picture takes a lane of its own"
    );
    assert!(
        lanes
            .iter()
            .all(|lane| lane["transitions"].as_array().is_none_or(Vec::is_empty))
    );
    let clips = lanes[1]["clips"].as_array().expect("clips");
    let start = clips[0]["timeline_range"]["start"].as_i64().expect("ticks");
    // The ramp may run on across a played part into a held frame.
    let keys = clips
        .iter()
        .flat_map(|clip| {
            let opacity = &clip["visual"]["opacity"];
            keyframe_times(opacity)
                .into_iter()
                .zip(keyframe_values(opacity))
        })
        .collect::<Vec<_>>();
    assert_eq!(keys[0], (start, json!(0.0)));
    assert!(keys.contains(&(start + overlap, json!(1.0))), "{keys:?}");
}

#[test]
fn a_join_into_or_out_of_a_part_shorter_than_its_transition_is_of_its_kind() {
    // wide.mp4 lasts 10 s: in 10.5 s its held last frame lasts 0.5 s.
    let held_out = |transition: &str| {
        json!({"body": {"type": "sequence", "transition": {"type": transition, "duration": 1},
        "children": [
            {"type": "media", "path": "wide.mp4", "duration": 10.5},
            {"type": "media", "path": "slides/01.jpg", "duration": 3},
        ]}})
    };
    // Trimmed to 0.5 s, it plays 0.5 s and then holds its frame.
    let short_in = |transition: &str| {
        json!({"body": {"type": "sequence", "transition": {"type": transition, "duration": 1},
        "children": [
            {"type": "media", "path": "slides/01.jpg", "duration": 3},
            {"type": "media", "path": "wide.mp4", "trim_end": 0.5, "duration": 3},
        ]}})
    };
    incoming_ramps_in_over(&compile(&held_out("crossfade")), SECOND);
    incoming_ramps_in_over(&compile(&short_in("crossfade")), SECOND);
    for spec in [held_out("wipe-left"), short_in("wipe-left")] {
        let compiled = compile(&spec);
        assert_eq!(
            tracks(&compiled)[0]["transitions"][0]["effect"]["id"],
            "alpha2.transition.wipe-left"
        );
    }
    // Parts as long as the transition keep the engine transition.
    let covered = compile(&json!({"body": {"type": "sequence",
    "transition": {"type": "wipe-left", "duration": 1}, "children": [
        {"type": "media", "path": "wide.mp4", "duration": 11},
        {"type": "media", "path": "slides/01.jpg", "duration": 3},
    ]}}));
    assert_eq!(
        tracks(&covered)[0]["transitions"].as_array().map(Vec::len),
        Some(1)
    );
}

#[test]
fn a_middle_child_shorter_than_its_two_transitions_is_refused() {
    let error = compile_error(&json!({"body": {"type": "sequence",
    "transition": {"type": "crossfade", "duration": 0.5}, "children": [
        {"type": "media", "path": "slides/01.jpg", "duration": 0.8},
        {"type": "media", "path": "slides/02.jpg", "duration": 0.8},
        {"type": "media", "path": "slides/03.jpg", "duration": 0.8},
    ]}}));
    assert_eq!(
        error,
        "spec.body.children[1]: it lasts 0.8 s, shorter than the two 0.5 s transitions around it"
    );
    let error = compile_error(&json!({"body": {"type": "slideshow",
        "items": ["slides/01.jpg", "slides/02.jpg", "slides/03.jpg"],
        "seconds": 0.8, "transition": {"type": "crossfade", "duration": 0.5}}}));
    assert!(
        error.starts_with("spec.body.seconds: each slide lasts 0.8 s, shorter than the two 0.5 s"),
        "{error}"
    );
    let error = compile_error(&json!({"body": {"type": "slideshow",
        "items": ["slides/01.jpg", "slides/02.jpg", "slides/03.jpg"], "fit_to": "music.m4a",
        "transition": {"type": "crossfade", "duration": 30}}}));
    assert!(error.starts_with("spec.body.fit_to: "), "{error}");
    // Two slides have no middle one.
    compile(
        &json!({"body": {"type": "slideshow", "items": ["slides/01.jpg", "slides/02.jpg"],
        "seconds": 0.8, "transition": {"type": "crossfade", "duration": 0.5}}}),
    );
}

#[test]
fn a_zoom_runs_over_its_node_across_a_held_last_frame() {
    // grid1.mp4 lasts 31 s, so a 40 s node plays it and holds its last frame.
    for zoom in [
        json!({"from": 1, "to": 1.2}),
        json!({"from": 1, "to": 1.2, "ease": "ease-in-out"}),
        json!({"keys": [{"t": 0, "v": 1}, {"t": 35, "v": 1.3, "ease": "ease-in"}, {"t": 40, "v": 1.1}]}),
    ] {
        for inset in [0, 100] {
            let clips = video_clips(&json!({"duration": 40, "zoom": zoom, "inset": inset,
                "fit": "cover"}))
            .expect("compiles");
            assert_eq!(clips.len(), 2, "{zoom}");
            assert_eq!(clips[1]["time_map"]["type"], "freeze");
            let played = &clips[0]["visual"]["scale"];
            assert_eq!(played, &clips[1]["visual"]["scale"], "{zoom}");
            let times = keyframe_times(played);
            assert_eq!(times.first(), Some(&0), "{zoom}");
            assert_eq!(times.last(), Some(&(40 * SECOND)), "{zoom}");
            assert_eq!(clips[0]["masks"], clips[1]["masks"], "{zoom}");
            if inset > 0 {
                let times = keyframe_times(&clips[0]["masks"][0]["shape"]["size"]);
                assert_eq!(times.first(), Some(&0), "{zoom}");
                assert_eq!(times.last(), Some(&(40 * SECOND)), "{zoom}");
            }
        }
    }
    // A slideshow of videos longer than each video pans each node once.
    let compiled = compile(
        &json!({"body": {"type": "slideshow", "items": ["wide.mp4", "wide.mp4"],
        "seconds": 12, "ken_burns": 1.2, "transition": "cut"}}),
    );
    let clips = visual_clips(&compiled);
    assert_eq!(clips.len(), 4);
    for (index, clip) in clips.iter().enumerate() {
        let start = if index < 2 { 0 } else { 12 * SECOND };
        let times = keyframe_times(&clip["visual"]["scale"]);
        assert_eq!(times, [start, start + 12 * SECOND], "clip {index}");
    }
}

fn sound_fades(compiled: &Value) -> Vec<(i64, i64, [String; 2])> {
    tracks(compiled)
        .iter()
        .flat_map(|track| track["clips"].as_array().into_iter().flatten())
        .filter(|clip| clip["audio"]["muted"] != true && clip["time_map"]["type"] != "freeze")
        .map(|clip| {
            let audio = &clip["audio"];
            (
                audio["fade_in"].as_i64().expect("ticks"),
                audio["fade_out"].as_i64().expect("ticks"),
                ["fade_in_shape", "fade_out_shape"]
                    .map(|end| audio[end].as_str().expect("shape").to_owned()),
            )
        })
        .collect()
}

#[test]
fn the_sound_of_two_joined_clips_crosses_over_their_transition() {
    let joined = |transition: Value, second: Value| {
        compile(
            &json!({"body": {"type": "sequence", "transition": transition, "children": [
            {"type": "media", "path": "wide.mp4", "duration": 6}, second]}}),
        )
    };
    let talk = json!({"type": "media", "path": "talk.mp4", "duration": 6});
    let equal = ["equal_power", "equal_power"].map(str::to_owned);
    let linear = ["linear", "linear"].map(str::to_owned);
    for transition in [
        json!({"type": "crossfade", "duration": 1}),
        json!({"type": "wipe-left", "duration": 1}),
    ] {
        assert_eq!(
            sound_fades(&joined(transition, talk.clone())),
            [(0, SECOND, equal.clone()), (SECOND, 0, equal.clone())]
        );
    }
    let cut = sound_fades(&joined(json!("cut"), talk));
    assert_eq!(cut, [(0, 0, linear.clone()), (0, 0, linear.clone())]);
    let muted = joined(
        json!({"type": "crossfade", "duration": 1}),
        json!({"type": "media", "path": "talk.mp4", "duration": 6, "muted": true}),
    );
    let quiet = visual_clips(&muted)
        .into_iter()
        .find(|clip| clip["audio"]["muted"] == true)
        .expect("the muted clip");
    assert_eq!(quiet["audio"]["fade_in"], 0);
    // An audio node keeps its own longer fade and its linear shape.
    let sounds = compile(&json!({"body": {"type": "sequence",
    "transition": {"type": "crossfade", "duration": 1}, "children": [
        {"type": "audio", "path": "music.m4a", "duration": 5, "fade_out": 2},
        {"type": "audio", "path": "music.m4a", "duration": 5},
    ]}}));
    assert_eq!(
        sound_fades(&sounds),
        [(0, 2 * SECOND, linear), (SECOND, 0, equal)]
    );
}

#[test]
fn a_model_refusal_names_the_node_that_made_the_refused_object() {
    let id = |text: &str| alpha2_model::ClipId::new(text.to_owned()).expect("an id");
    let made_by = std::collections::HashMap::from([
        ("c3".to_owned(), "spec.body.children[1]".to_owned()),
        ("c7".to_owned(), "spec.overlays[0]".to_owned()),
    ]);
    let refusal = crate::compile::model_refusal(
        &alpha2_model::ModelError::InvalidVisualProperties { clip: id("c3") },
        &made_by,
    );
    assert_eq!(refusal.path, "spec.body.children[1]");
    assert!(
        refusal
            .message
            .starts_with("the compiled project is not valid: ")
    );
    let overlap = crate::compile::model_refusal(
        &alpha2_model::ModelError::OverlappingClips {
            track: alpha2_model::TrackId::new("t1".to_owned()).expect("an id"),
            first: id("c3"),
            second: id("c7"),
        },
        &made_by,
    );
    assert_eq!(overlap.path, "spec.overlays[0]");
    assert!(
        overlap
            .message
            .ends_with("the other clip is spec.body.children[1]'s"),
        "{overlap}"
    );
    let unknown = crate::compile::model_refusal(
        &alpha2_model::ModelError::InvalidVisualProperties { clip: id("c9") },
        &made_by,
    );
    assert_eq!(unknown.path, "spec");

    // A raw fragment's clip that names no source is reported at its overlay.
    let error = compile_error(&json!({"duration": 1, "body": {"type": "color"},
        "overlays": [{"type": "color", "duration": 1}, {"type": "raw", "tracks": [
            {"id": "raw-track", "name": "raw", "kind": "video", "clips": [{"id": "raw-clip",
                "source_id": "src-missing", "timeline_range": {"start": 0, "end": SECOND},
                "source_range": {"start": 0, "end": SECOND}}]}]}]}));
    assert!(
        error.starts_with("spec.overlays[1]: the compiled project is not valid"),
        "{error}"
    );
}

#[test]
fn a_raw_fragment_carries_a_time_offset_node_into_the_project() {
    let project = compile(&json!({"duration": 1, "body": {"type": "color"},
        "overlays": [{"type": "raw",
            "sources": [{"id": "src-dot", "kind": "generated", "generator": {"type": "fill",
                "paint": {"type": "solid", "color": {"red": 1, "green": 0, "blue": 0, "alpha": 1}}}}],
            "compositions": [{"id": "echo", "output": "both", "nodes": [
                {"id": "clip", "op": {"type": "clip"}},
                {"id": "earlier", "op": {"type": "time_offset", "input": "clip", "offset": -8000}},
                {"id": "both", "op": {"type": "merge", "layers": [{"input": "earlier"}, {"input": "clip"}]}}]}],
            "tracks": [{"id": "raw-track", "name": "raw", "kind": "video", "clips": [{"id": "raw-clip",
                "source_id": "src-dot", "timeline_range": {"start": 0, "end": SECOND},
                "source_range": {"start": 0, "end": SECOND}, "composition": {"id": "echo"}}]}]}]}));
    let echo = project["project"]["compositions"]
        .as_array()
        .expect("compositions")
        .iter()
        .find(|composition| composition["id"] == "echo")
        .expect("the fragment's composition");
    assert_eq!(
        echo["nodes"][1]["op"],
        json!({"type": "time_offset", "input": "clip", "offset": -8000})
    );
}

#[test]
fn limits_the_compiler_can_count_are_named_where_the_node_is() {
    let overlays = (0..300)
        .map(|index| json!({"type": "color", "at": index % 2, "duration": 1}))
        .collect::<Vec<_>>();
    let error =
        compile_error(&json!({"duration": 2, "body": {"type": "color"}, "overlays": overlays}));
    // The body takes the first track.
    assert!(
        error.starts_with(
            "spec.overlays[255]: the video needs 301 tracks, and a project holds at most 256"
        ),
        "{error}"
    );

    let colors = vec![json!({"type": "color"}); 40];
    let error =
        compile_error(&json!({"duration": 1, "body": {"type": "group", "children": colors}}));
    assert!(
        error.starts_with(
            "spec.body: it draws 40 pictures as layers, and a group merges at most 32"
        ),
        "{error}"
    );

    let stills = vec![json!("slides/01.jpg"); 5000];
    let error = compile_error(&json!({"body": {"type": "slideshow", "items": stills,
        "seconds": 1, "transition": "cut"}}));
    assert!(
        error.starts_with("spec.body: with child 4096 one of its tracks holds 4097 clips"),
        "{error}"
    );

    let cues = (0..5000)
        .map(|index| json!({"text": "x", "start": index, "end": index + 1}))
        .collect::<Vec<_>>();
    let compiled = compile(&json!({"body": {"type": "captions", "cues": cues}}));
    assert_eq!(tracks(&compiled).len(), 1);
    let together = vec![json!({"text": "x", "start": 0, "end": 1}); 300];
    let error = compile_error(&json!({"body": {"type": "captions", "cues": together}}));
    assert!(error.starts_with("spec.body: "), "{error}");

    let long = "x".repeat(5000);
    let error = compile_error(&json!({"duration": 1, "body": {"type": "text", "text": long}}));
    assert!(
        error.starts_with("spec.body.text: the text is 5000 bytes"),
        "{error}"
    );
    let error = compile_error(&json!({"body": {"type": "captions",
        "cues": [{"text": long, "start": 0, "end": 1}]}}));
    assert!(
        error.starts_with("spec.body.cues[0].text: the text is 5000 bytes"),
        "{error}"
    );

    let error = compile_error(
        &json!({"body": {"type": "sequence", "transition": "wipe-lft",
        "children": [{"type": "color", "duration": 2}, {"type": "color", "duration": 2}]}}),
    );
    assert!(
        error.starts_with("spec.body.transition: the transition \"wipe-lft\" (alpha2.transition.wipe-lft) is not a built-in"),
        "{error}"
    );

    let leaves = vec![json!({"text": {"mode": "constant", "value": "x"}}); 300];
    let error = compile_error(&json!({"duration": 1, "body": {"type": "layout",
        "root": {"children": leaves}}}));
    assert!(
        error.starts_with("spec.body.root.children: invalid length 257"),
        "{error}"
    );

    let boxed = |count: usize| {
        json!({"canvas": {"width": 1000, "height": 500}, "duration": 2,
            "body": {"type": "box", "background": "#202020", "children": vec![
                json!({"box": {"width": "20px", "height": "20px"},
                    "node": {"type": "color", "color": "#ff0000"}}); count]}})
    };
    let error = compile_error(&boxed(300));
    assert!(
        error.starts_with("spec.body.children: invalid length 257"),
        "{error}"
    );
}

fn box_with_leaves_after_a_picture(leaves: usize) -> Value {
    let mut children = vec![json!({"box": {"width": "200px"},
        "node": {"type": "media", "path": "wide.mp4", "muted": true}})];
    children.extend(std::iter::repeat_n(
        json!({"box": {"width": "20px", "height": "20px"},
                "node": {"type": "color", "color": "#ff0000"}}),
        leaves,
    ));
    json!({"canvas": {"width": 1000, "height": 500}, "duration": 2,
        "body": {"type": "box", "background": "#202020", "children": children}})
}

#[test]
fn a_box_with_a_picture_names_how_many_leaves_it_can_hide() {
    let most = alpha2_model::MAX_LAYOUT_ISOLATED - 1;
    compile(&box_with_leaves_after_a_picture(most));
    let error = compile_error(&box_with_leaves_after_a_picture(most + 1));
    assert_eq!(
        error,
        format!(
            "spec.body: a box with a picture hides the leaves on the other side of it, and holds \
             at most {most} of them"
        )
    );
}

fn latest_end(compiled: &Value) -> i64 {
    tracks(compiled)
        .iter()
        .flat_map(|track| track["clips"].as_array().into_iter().flatten())
        .map(|clip| clip["timeline_range"]["end"].as_i64().expect("ticks"))
        .max()
        .unwrap_or(0)
}

#[test]
fn a_spec_duration_is_the_project_length() {
    for body in [
        json!({"type": "sequence", "children": [{"type": "text", "text": "Hi", "duration": 3}]}),
        json!({"type": "stack", "children": [{"type": "media", "path": "logo.png", "duration": 3}]}),
    ] {
        let compiled = compile(&json!({"duration": 10, "body": body}));
        assert_eq!(latest_end(&compiled), 10 * SECOND, "{body}");
        let filler = &tracks(&compiled)[0]["clips"][0];
        assert_eq!(
            filler["timeline_range"],
            json!({"start": 3 * SECOND, "end": 10 * SECOND})
        );
    }
    // Content that already lasts the duration gets no extra track.
    let filled = compile(&json!({"duration": 10, "body": {"type": "color"}}));
    assert_eq!(tracks(&filled).len(), 1);
    // Without a duration the content's own length stands.
    let own = compile(&json!({"body": {"type": "sequence", "children": [
        {"type": "text", "text": "Hi", "duration": 3}]}}));
    assert_eq!(latest_end(&own), 3 * SECOND);
    assert_eq!(tracks(&own).len(), 1);
}

#[test]
fn a_video_needs_facts_that_say_whether_it_has_sound() {
    let mut facts = facts();
    facts["media"]["wide.mp4"]
        .as_object_mut()
        .expect("facts")
        .remove("has_audio");
    let run = |media: Value| {
        compile_json(&json!({"body": media}).to_string(), &facts.to_string(), &[])
            .map_err(|error| error.to_string())
    };
    let error = run(json!({"type": "media", "path": "wide.mp4"})).expect_err("refused");
    assert_eq!(
        error,
        "spec.body.path: no has_audio for \"wide.mp4\" in the facts; gather them for every file \
         `requirements` lists"
    );
    run(json!({"type": "media", "path": "wide.mp4", "muted": true})).expect("a muted video");

    let fingerprint = json!({"byte_length": 10, "duration_ticks": 5,
        "streams": {"video": {"width": 640, "height": 360}, "audio": {"channels": 2, "sample_rate": 48000}}});
    let made: Value = serde_json::from_str(
        &crate::media_facts_json(&fingerprint.to_string()).expect("a fingerprint"),
    )
    .expect("JSON");
    assert_eq!(
        made,
        json!({"width": 640, "height": 360, "duration_ticks": 5, "has_audio": true})
    );
}

#[test]
fn a_file_named_as_sound_and_then_as_a_picture_is_listed_once_as_the_picture() {
    let text = requirements_json(
        &json!({"body": {"type": "media", "path": "clip.mp4"},
            "audio": [{"type": "audio", "path": "clip.mp4"}, {"type": "audio", "path": "song.mp4"}]})
        .to_string(),
    )
    .expect("parses");
    let found: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(
        found["media"],
        json!([{"path": "clip.mp4", "kind": "video"}, {"path": "song.mp4", "kind": "audio"}])
    );
    let text = requirements_json(
        &json!({"body": {"type": "sequence", "children": [
            {"type": "audio", "path": "clip.mp4"}, {"type": "media", "path": "clip.mp4"}]}})
        .to_string(),
    )
    .expect("parses");
    let found: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(
        found["media"],
        json!([{"path": "clip.mp4", "kind": "video"}])
    );
}

fn clip_composition<'a>(project: &'a Value, clip: &Value) -> &'a Value {
    project["project"]["compositions"]
        .as_array()
        .expect("compositions")
        .iter()
        .find(|composition| composition["id"] == clip["composition"]["id"])
        .expect("the clip's composition")
}

fn source_of<'a>(project: &'a Value, clip: &Value) -> &'a Value {
    project["project"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["id"] == clip["source_id"])
        .expect("the clip's source")
}

#[test]
fn a_top_level_adjustment_is_an_adjustment_clip() {
    let compiled = compile(&json!({
        "canvas": "1080p",
        "duration": 4,
        "body": {"type": "media", "path": "wide.mp4"},
        "overlays": [
            {"type": "adjustment", "effects": [{"effect": "gaussian-blur", "radius": 0.05}],
             "opacity": 0.5, "blend": "screen", "at": 1, "duration": 2},
            {"type": "mask", "shapes": [{"shape": "ellipse"}],
             "content": {"type": "adjustment", "opacity": {"from": 0, "to": 1},
                         "effects": [{"effect": "invert"}]}},
        ],
    }));
    let tracks = tracks(&compiled);
    let adjustments = tracks
        .iter()
        .flat_map(|track| track["clips"].as_array().expect("clips"))
        .filter(|clip| source_of(&compiled, clip)["kind"] == "adjustment")
        .collect::<Vec<_>>();
    assert_eq!(adjustments.len(), 2);
    let [blurred, masked] = [adjustments[0], adjustments[1]];
    assert_eq!(source_of(&compiled, blurred)["locator"], "");
    assert_eq!(
        blurred["source_id"], masked["source_id"],
        "one source backs them all"
    );
    assert_eq!(blurred["blend_mode"], "screen");
    assert_eq!(
        blurred["timeline_range"],
        json!({"start": SECOND, "end": 3 * SECOND})
    );
    assert_eq!(blurred["visual"]["opacity"]["value"], 0.5);
    assert_eq!(
        ops(clip_composition(&compiled, blurred)),
        ["clip", "effect"]
    );
    assert!(blurred["matte"].is_null() && masked["matte"].is_null());
    assert_eq!(masked["masks"].as_array().expect("masks").len(), 1);
    assert_eq!(
        ops(clip_composition(&compiled, masked)),
        ["clip", "effect", "key_mix"],
        "keyed opacity mixes inside the composition"
    );
    let video = tracks
        .iter()
        .position(|track| source_of(&compiled, &track["clips"][0])["kind"] == "video")
        .expect("the video's track");
    let first = tracks
        .iter()
        .position(|track| track["clips"][0]["id"] == blurred["id"])
        .expect("the adjustment's track");
    assert!(video < first, "the adjustment sits above what it adjusts");

    let matted = compile_error(&json!({
        "body": {"type": "matte", "by": {"type": "color"},
                 "content": {"type": "adjustment", "effects": [{"effect": "invert"}]}},
    }));
    assert!(matted.contains("takes no matte"), "{matted}");
}

#[test]
fn an_adjustment_in_a_group_reaches_only_the_children_before_it() {
    let compiled = compile(&json!({
        "duration": 3,
        "body": {"type": "stack", "children": [
            {"type": "color"},
            {"type": "group", "children": [
                {"type": "media", "path": "logo.png"},
                {"type": "adjustment", "effects": [{"effect": "invert"}], "opacity": 0.75,
                 "blend": "multiply"},
                {"type": "text", "text": "Over"},
            ]},
        ]},
    }));
    let sources = compiled["project"]["sources"].as_array().expect("sources");
    assert!(
        sources.iter().all(|source| source["kind"] != "adjustment"),
        "a group's adjustment is a node, not a clip"
    );
    let group_clip = tracks(&compiled)
        .iter()
        .flat_map(|track| track["clips"].as_array().expect("clips"))
        .find(|clip| source_of(&compiled, clip)["kind"] == "composition")
        .expect("the group's clip");
    let group = composition(&compiled, group_clip);
    let nodes = group["nodes"].as_array().expect("nodes");
    let node = |id: &Value| {
        nodes
            .iter()
            .find(|node| &node["id"] == id)
            .unwrap_or_else(|| panic!("node {id}"))
    };
    let top = node(&group["output"]);
    let top = node(&top["op"]["input"]);
    let layers = top["op"]["layers"]
        .as_array()
        .expect("the children's merge");
    assert_eq!(layers.len(), 2, "the mix, then the text over it");
    let mix = node(&layers[0]["input"]);
    assert_eq!(mix["op"]["type"], "key_mix");
    assert_eq!(mix["op"]["opacity"]["value"], 0.75);
    let backdrop = node(&mix["op"]["backdrop"]);
    assert_eq!(backdrop["op"]["type"], "merge");
    assert_eq!(
        backdrop["op"]["layers"].as_array().expect("layers").len(),
        1,
        "only the picture before it"
    );
    let blended = node(&mix["op"]["input"]);
    assert_eq!(blended["op"]["layers"][1]["blend_mode"], "multiply");
    let inverted = node(&blended["op"]["layers"][1]["input"]);
    assert_eq!(inverted["op"]["effect"]["id"], "alpha2.effect.invert");
    assert_eq!(inverted["op"]["input"], mix["op"]["backdrop"]);

    let late = compile_error(&json!({
        "duration": 3,
        "body": {"type": "group", "children": [
            {"type": "media", "path": "logo.png"},
            {"type": "adjustment", "effects": [{"effect": "invert"}], "at": 1},
        ]},
    }));
    assert!(late.contains("starts with the group"), "{late}");
}

fn image_box_layout(inputs: &Value) -> Value {
    let length = |value: f64| json!({"mode": "constant", "value": value});
    json!({"duration": 2, "body": {"type": "layout", "inputs": inputs, "root": {"children": [
        {"width": length(0.4), "height": length(0.3), "border_radius": length(0.02),
         "overflow": "hidden", "image": {"input": "logo", "fit": "cover"}},
        {"width": length(0.4), "height": length(0.3), "image": {"input": "card"}}]}}})
}

#[test]
fn a_layout_shows_its_inputs_in_image_boxes_through_a_generator_node() {
    let compiled = compile(&image_box_layout(&json!({
        "logo": {"type": "media", "path": "logo.png"},
        "card": {"type": "text", "text": "Card", "duration": 2},
    })));
    let project = &compiled["project"];
    let clip = &project["timeline"]["tracks"][0]["clips"][0];
    let shown = project["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["id"] == clip["source_id"])
        .expect("the clip's source");
    assert_eq!(shown["kind"], "composition");
    let composition = project["compositions"]
        .as_array()
        .expect("compositions")
        .iter()
        .find(|composition| composition["id"] == shown["composition"])
        .expect("the layout's composition");
    let nodes = composition["nodes"].as_array().expect("nodes");
    let node = |id: &Value| {
        nodes
            .iter()
            .find(|node| &node["id"] == id)
            .expect("a node")
            .clone()
    };
    let layout = node(&composition["output"]);
    assert_eq!(layout["op"]["type"], "generator");
    assert_eq!(layout["op"]["generator"]["type"], "layout");
    let inputs = layout["op"]["inputs"].as_object().expect("inputs");
    assert_eq!(inputs.keys().collect::<Vec<_>>(), ["card", "logo"]);
    let logo = node(&inputs["logo"]);
    assert_eq!(logo["op"]["type"], "media");
    let image = project["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["id"] == logo["op"]["source_id"])
        .expect("the logo's source");
    assert_eq!(image["locator"], "logo.png");
    assert_eq!(
        image["fingerprint"],
        json!({"streams": {"video": {"width": 512, "height": 512}}})
    );
    assert_eq!(node(&inputs["card"])["op"]["type"], "merge");
    let id = image["id"].as_str().expect("an id");
    assert_eq!(compiled["assets"][id], "logo.png");
}

#[test]
fn a_layout_without_inputs_compiles_to_a_generated_source_as_before() {
    let compiled = compile(&json!({"duration": 1, "body": {"type": "layout",
        "root": {"children": [{"width": {"mode": "constant", "value": 0.5}}]}}}));
    let project = &compiled["project"];
    assert_eq!(project["sources"][0]["kind"], "generated");
    assert!(
        project
            .get("compositions")
            .is_none_or(|all| all == &json!([]))
    );
}

#[test]
fn image_boxes_refuse_inputs_they_do_not_match() {
    let error = compile_error(&image_box_layout(&json!({
        "logo": {"type": "media", "path": "logo.png"},
    })));
    assert!(
        error.starts_with(
            "spec.body.root: an image box shows \"card\", which `inputs` does not name"
        ),
        "{error}"
    );
    let error = compile_error(&image_box_layout(&json!({
        "logo": {"type": "media", "path": "logo.png"},
        "card": {"type": "color"},
        "spare": {"type": "color"},
    })));
    assert!(
        error.starts_with("spec.body.inputs.spare: no image box shows this input"),
        "{error}"
    );
    let error = compile_error(&json!({"body": {"type": "box", "image": {"input": "logo"}}}));
    assert!(
        error.starts_with("spec.body.image: a box shows a picture as a child node"),
        "{error}"
    );
}

#[test]
fn box_item_fields_refuse_children_and_content() {
    let refusal = |item: Value| {
        let spec = json!({"duration": 2, "body": {"type": "box", "children": [{
            "box": item,
            "node": {"type": "box", "children": [
                {"type": "stack", "children": [{"type": "color", "color": "#ff0000"}]},
            ]},
        }]}});
        std::panic::catch_unwind(|| compile_json(&spec.to_string(), &facts().to_string(), &[]))
            .expect("compile returns instead of panicking")
            .expect_err("not an item field")
    };
    let children = refusal(json!({"children": []}));
    assert!(
        children.path.starts_with("spec.body.children[0].box"),
        "{children}"
    );
    let text = refusal(json!({"text": "x"}));
    assert!(text.path.starts_with("spec.body.children[0].box"), "{text}");
}

#[test]
fn box_item_fields_that_place_the_child_compile_and_an_image_keeps_its_message() {
    let boxed = |item: Value| {
        json!({"duration": 2, "body": {"type": "box", "children": [{
            "box": item,
            "node": {"type": "color", "color": "#ff0000"},
        }]}})
    };
    compile(&boxed(json!({"width": 10, "margin": 4})));
    let error = compile_error(&boxed(json!({"image": {"input": "logo"}})));
    assert!(
        error.starts_with("spec.body.children[0].box.image: a box shows a picture as a child node"),
        "{error}"
    );
    for field in ["shape", "position", "inset", "type"] {
        let error = compile_error(&boxed(json!({ field: "x" })));
        assert!(
            error.starts_with(&format!("spec.body.children[0].box.{field}: ")),
            "{error}"
        );
    }
}

#[test]
fn a_sequence_transition_longer_than_a_first_stack_is_refused() {
    let inner = json!({"type": "sequence", "transition": {"type": "crossfade", "duration": 1},
    "children": [
        {"type": "stack", "duration": 0.5, "children": [{"type": "color", "color": "#0000ff"}]},
        {"type": "color", "color": "#00ff00", "duration": 3},
    ]});
    let nested = compile_json(
        &json!({"body": {"type": "sequence", "children": [
            {"type": "color", "color": "#ff0000", "duration": 3}, inner.clone()]}})
        .to_string(),
        &facts().to_string(),
        &[],
    );
    if let Ok(text) = nested {
        let project: Value = serde_json::from_str(&text).expect("JSON");
        let starts = tracks(&project)
            .iter()
            .flat_map(|track| track["clips"].as_array().expect("clips"))
            .map(|clip| clip["timeline_range"]["start"].as_i64().expect("start"))
            .collect::<Vec<_>>();
        assert!(
            starts
                .iter()
                .all(|start| *start == 0 || *start >= 3 * SECOND),
            "a clip of the inner sequence starts before it: {starts:?}"
        );
    }
    let error = compile_error(&json!({"body": inner}));
    assert!(error.contains("shorter than the 1 s transition"), "{error}");
}

#[test]
fn a_transition_named_by_kind_takes_only_the_theme_timing() {
    let spec = |kind: &str| {
        json!({
            "theme": {"transition": {"type": "circle-open", "duration": 0.6,
                "params": {"smoothness": {"mode": "constant", "value": {"type": "float", "value": 0.25}}}}},
            "body": {"type": "sequence", "transition": kind, "children": [
                {"type": "color", "color": "#ff0000", "duration": 3},
                {"type": "color", "color": "#0000ff", "duration": 3},
            ]},
        })
    };
    let wiped = compile_json(&spec("wipe-left").to_string(), &facts().to_string(), &[]);
    assert!(wiped.is_ok(), "{}", wiped.expect_err("refused"));
    let radial = compile(&spec("radial"));
    let transition = &tracks(&radial)[0]["transitions"][0];
    assert_eq!(
        transition["effect"]["id"], "alpha2.transition.radial",
        "{transition}"
    );
    assert!(
        transition["effect"]["params"].get("smoothness").is_none(),
        "{transition}"
    );
}

#[test]
fn a_first_stack_as_long_as_the_transition_starts_the_next_child_at_the_sequence_start() {
    let inner = json!({"type": "sequence", "transition": {"type": "crossfade", "duration": 1},
    "children": [
        {"type": "stack", "duration": 1, "children": [{"type": "color", "color": "#0000ff"}]},
        {"type": "color", "color": "#00ff00", "duration": 3},
    ]});
    let project = compile(&json!({"body": {"type": "sequence", "children": [
        {"type": "color", "color": "#ff0000", "duration": 3}, inner]}}));
    let mut starts = tracks(&project)
        .iter()
        .flat_map(|track| track["clips"].as_array().expect("clips"))
        .map(|clip| clip["timeline_range"]["start"].as_i64().expect("start"))
        .collect::<Vec<_>>();
    starts.sort_unstable();
    assert_eq!(starts, [0, 3 * SECOND, 3 * SECOND], "{starts:?}");
}

#[test]
fn a_sequence_child_shorter_than_the_transition_out_of_it_is_refused_at_its_own_path() {
    let error = compile_error(&json!({"body": {"type": "sequence",
    "transition": {"type": "crossfade", "duration": 1}, "children": [
        {"type": "media", "path": "slides/01.jpg", "duration": 0.5},
        {"type": "media", "path": "slides/02.jpg", "duration": 3},
    ]}}));
    assert_eq!(
        error,
        "spec.body.children[0]: it is shorter than the 1 s transition out of it"
    );
    let error = compile_error(&json!({"body": {"type": "sequence",
    "transition": {"type": "crossfade", "duration": 1}, "children": [
        {"type": "media", "path": "slides/01.jpg", "duration": 0.5},
        {"type": "media", "path": "slides/02.jpg", "duration": 0.75},
    ]}}));
    assert_eq!(
        error,
        "spec.body.children[0]: it is shorter than the 1 s transition out of it"
    );
    let error = compile_error(&json!({"body": {"type": "sequence",
    "transition": {"type": "crossfade", "duration": 1}, "children": [
        {"type": "media", "path": "slides/01.jpg", "duration": 3},
        {"type": "media", "path": "slides/02.jpg", "duration": 0.5},
    ]}}));
    assert_eq!(
        error,
        "spec.body.children[1]: it is shorter than the 1 s transition into it"
    );
}

#[test]
fn a_transition_named_as_the_themes_kind_takes_no_parameters_and_theme_keeps_them() {
    let spec = |kind: &str| {
        json!({
            "theme": {"transition": {"type": "circle-open", "duration": 0.6,
                "params": {"smoothness": {"mode": "constant", "value": {"type": "float", "value": 0.25}}}}},
            "body": {"type": "sequence", "transition": kind, "children": [
                {"type": "color", "color": "#ff0000", "duration": 3},
                {"type": "color", "color": "#0000ff", "duration": 3},
            ]},
        })
    };
    let named = compile(&spec("circle-open"));
    let transition = &tracks(&named)[0]["transitions"][0];
    assert_eq!(transition["effect"]["id"], "alpha2.transition.circle-open");
    assert!(
        transition["effect"]["params"].get("smoothness").is_none(),
        "{transition}"
    );
    let themed = compile(&spec("theme"));
    let transition = &tracks(&themed)[0]["transitions"][0];
    assert_eq!(
        transition["effect"]["params"]["smoothness"]["value"]["value"], 0.25,
        "{transition}"
    );
}

#[test]
fn a_picture_in_a_box_that_moves_and_returns_is_refused() {
    let pulse = json!({"mode": "keyframes", "keyframes": [
        {"time": 0, "value": "0px", "interpolation": {"type": "linear"}},
        {"time": SECOND, "value": "40px", "interpolation": {"type": "linear"}},
        {"time": 2 * SECOND, "value": "0px", "interpolation": {"type": "linear"}},
    ]});
    let error = compile_json(
        &json!({"duration": 2, "body": {"type": "box", "padding": pulse,
            "children": [{"type": "media", "path": "logo.png"}]}})
        .to_string(),
        &facts().to_string(),
        &[],
    )
    .expect_err("a moving place");
    assert!(error.to_string().contains("keeps still"), "{error}");
}

#[test]
fn a_box_leaf_refuses_or_warns_about_inset_and_motion_blur() {
    for field in [json!({"inset": 40}), json!({"motion_blur": true})] {
        let mut leaf = json!({"type": "text", "text": "Hi",
            "enter": {"type": "slide", "duration": 0.5}});
        leaf.as_object_mut()
            .expect("leaf")
            .extend(field.as_object().expect("field").clone());
        let name = field
            .as_object()
            .expect("field")
            .keys()
            .next()
            .expect("name")
            .clone();
        match compile_with_font(
            &json!({"duration": 2, "body": {"type": "box", "children": [leaf]}}),
        ) {
            Err(error) => assert!(error.contains(&name), "{error}"),
            Ok(compiled) => assert!(
                compiled["warnings"].to_string().contains(&name),
                "{name} is dropped without a warning: {}",
                compiled["warnings"]
            ),
        }
    }
}

fn keyed(keys: &[(i64, &str)], after: &str) -> Value {
    let mut keyed = json!({"mode": "keyframes", "keyframes": keys.iter().map(|(time, value)| json!(
        {"time": time, "value": value, "interpolation": {"type": "linear"}}
    )).collect::<Vec<_>>()});
    if after != "hold" {
        keyed["after"] = json!(after);
    }
    keyed
}

#[test]
fn a_picture_in_a_box_later_in_a_sequence_that_moves_and_returns_is_refused() {
    let pulse = keyed(&[(0, "0px"), (SECOND, "40px"), (2 * SECOND, "0px")], "hold");
    let error = compile_error(&json!({"body": {"type": "sequence", "children": [
        {"type": "color", "color": "#ff0000", "duration": 3},
        {"type": "box", "duration": 2, "padding": pulse,
            "children": [{"type": "media", "path": "logo.png"}]},
    ]}}));
    assert!(error.contains("keeps still"), "{error}");
}

#[test]
fn a_box_whose_layout_changes_over_too_many_frames_beside_a_picture_is_refused() {
    let picture = json!({"type": "media", "path": "logo.png"});
    let long = 600 * SECOND;
    for width in [
        keyed(
            &[(0, "100px"), (long / 2, "200px"), (long, "100px")],
            "hold",
        ),
        keyed(&[(0, "100px"), (SECOND, "200px")], "ping_pong"),
    ] {
        let started = std::time::Instant::now();
        let error = compile_error(
            &json!({"duration": 600, "canvas": {"preset": "1080p", "frame_rate": 60},
            "body": {"type": "box", "children": [
                {"type": "box", "width": width, "height": "10px"},
                picture,
            ]}}),
        );
        assert!(error.contains("more than 18000 frames"), "{error}");
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }
}

#[test]
fn a_box_change_repeating_between_frames_is_measured_over_the_whole_box() {
    let pulse = keyed(&[(199, "0px"), (200, "40px"), (399, "0px")], "repeat");
    let error = compile_error(
        &json!({"duration": 2, "body": {"type": "box", "padding": pulse,
        "children": [{"type": "media", "path": "logo.png"}]}}),
    );
    assert!(error.contains("keeps still"), "{error}");
}

#[test]
fn a_long_box_with_a_short_held_change_in_a_fixed_size_container_compiles() {
    let grow = keyed(&[(0, "100px"), (SECOND, "200px")], "hold");
    compile(
        &json!({"duration": 600, "canvas": {"preset": "1080p", "frame_rate": 60}, "body": {"type": "box", "children": [
            {"type": "box", "width": "300px", "height": "300px",
                "children": [{"type": "box", "width": grow, "height": "10px"}]},
            {"type": "media", "path": "logo.png"},
        ]}}),
    );
}

#[test]
fn a_box_with_a_picture_and_a_keyed_paint_field_compiles() {
    let radius = keyed(&[(0, "0px"), (SECOND, "40px"), (2 * SECOND, "0px")], "hold");
    compile(&json!({"duration": 2, "body": {"type": "box", "children": [
        {"type": "box", "border_radius": radius, "width": "100px", "height": "100px",
            "background": "#ff0000"},
        {"type": "media", "path": "logo.png"},
    ]}}));
}

#[test]
fn a_picture_beside_a_pulsing_font_size_in_a_fixed_size_box_compiles() {
    let pulse = keyed(
        &[(0, "20px"), (SECOND, "40px"), (2 * SECOND, "20px")],
        "hold",
    );
    compile_with_font(&json!({"duration": 2, "body": {"type": "box", "children": [
        {"type": "box", "width": "400px", "height": "200px", "children": [
            {"type": "box", "font_size": pulse, "children": [{"type": "text", "text": "Hi"}]},
        ]},
        {"type": "box", "width": "200px", "height": "200px",
            "children": [{"type": "media", "path": "logo.png"}]},
    ]}}))
    .expect("a still place");
}

#[test]
fn a_box_leaf_with_no_inset_and_no_motion_blur_compiles() {
    compile_with_font(&json!({"duration": 2, "body": {"type": "box", "children": [
        {"type": "text", "text": "Hi", "inset": 0, "motion_blur": false},
    ]}}))
    .expect("compiles");
}

#[test]
fn a_cue_speaker_and_a_dash_pattern_are_checked_where_written() {
    for (speaker, at) in [
        ("", "spec.body.cues[0].speaker"),
        (&*"x".repeat(65), "spec.body.cues[0].speaker"),
    ] {
        let error = compile_error(&json!({"body": {"type": "captions",
            "cues": [{"text": "hi", "start": 0, "end": 1, "speaker": speaker}]}}));
        assert!(error.starts_with(&format!("{at}: ")), "{error}");
    }
    for dash in [json!([0, 0]), json!(vec![0.1; 17])] {
        let error = compile_error(&json!({"duration": 1, "body": {"type": "shape",
            "shapes": [{"shape": "ellipse"}],
            "stroke": {"paint": "#ffffff", "width": 0.02, "dash": dash}}}));
        assert!(error.starts_with("spec.body.stroke.dash: "), "{error}");
    }
}

#[test]
fn a_word_speaker_is_checked_where_written_and_a_long_name_or_sparse_dash_compiles() {
    let words = |speaker: &str| {
        json!({"body": {"type": "captions",
            "words": [{"text": "hi", "start": 0, "end": 1, "speaker": speaker}]}})
    };
    let error = compile_error(&words(""));
    assert!(error.starts_with("spec.body.words[0].speaker: "), "{error}");
    compile(&words(&"x".repeat(64)));
    let mut sparse = vec![0.0; 16];
    sparse[3] = 0.1;
    for dash in [json!(sparse), json!([0, 1])] {
        compile(&json!({"duration": 1, "body": {"type": "shape",
            "shapes": [{"shape": "ellipse"}],
            "stroke": {"paint": "#ffffff", "width": 0.02, "dash": dash}}}));
    }
}

fn adjusted(effect: &Value) -> Result<Value, String> {
    compile_json(
        &json!({"duration": 2, "body": {"type": "group", "effects": [effect],
            "children": [{"type": "media", "path": "logo.png"}]}})
        .to_string(),
        &facts().to_string(),
        &[],
    )
    .map(|text| serde_json::from_str(&text).expect("JSON"))
    .map_err(|error| error.to_string())
}

fn effect_params(compiled: &Value) -> Value {
    let group = composition(compiled, &tracks(compiled)[0]["clips"][0]);
    group["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|node| node["op"]["type"] == "effect")
        .expect("an effect node")["op"]["effect"]["params"]
        .clone()
}

#[test]
fn an_enum_parameter_is_written_by_name() {
    let error = adjusted(&json!({"effect": "levels", "channel": 1})).expect_err("an index");
    assert!(
        error.starts_with("spec.body.effects[0].channel: channel is one of: all, red, green, blue"),
        "{error}"
    );
    let named = adjusted(&json!({"effect": "levels", "channel": "red"})).expect("a name");
    assert_eq!(
        effect_params(&named)["channel"],
        json!({"mode": "constant", "value": {"type": "enum", "value": 1}})
    );
}

#[test]
fn animated_discrete_parameters_hold_between_their_keys() {
    let holds = |params: &Value, name: &str| {
        let keyframes = params[name]["keyframes"].as_array().expect("keyframes");
        assert_eq!(keyframes.len(), 2, "{params}");
        assert!(
            keyframes
                .iter()
                .all(|key| key["interpolation"]["type"] == "hold"),
            "{params}"
        );
    };
    let effect = adjusted(
        &json!({"effect": "acme.glow", "on": {"from": true, "to": false},
        "strength": {"from": 0, "to": 1}}),
    )
    .expect("an animated flag");
    alpha2_model::Project::from_json(&effect["project"].to_string()).expect("a valid project");
    let params = effect_params(&effect);
    holds(&params, "on");
    assert_eq!(
        params["strength"]["keyframes"][0]["interpolation"]["type"],
        "linear"
    );
    let named = adjusted(&json!({"effect": "levels", "channel": {"from": "red", "to": "blue"}}))
        .expect("a ramp of names");
    alpha2_model::Project::from_json(&named["project"].to_string()).expect("a valid project");
    holds(&effect_params(&named), "channel");
    let generated = compile(
        &json!({"duration": 2, "body": {"type": "generator", "generator": {
        "effect": "acme.sparkle", "on": {"from": false, "to": true}}}}),
    );
    alpha2_model::Project::from_json(&generated["project"].to_string()).expect("a valid project");
    let source = generated["project"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["generator"]["type"] == "effect")
        .expect("the generator");
    holds(&source["generator"]["effect"]["params"], "on");
}

#[test]
fn groups_compile_in_time_linear_in_their_count() {
    alpha2_scaling_support::assert_linear_shared(
        "compiling groups",
        500,
        |groups| {
            let group = json!({"type": "group", "duration": 0.1, "children": [
                {"type": "color", "color": "#ff0000"}, {"type": "color", "color": "#00ff00"},
                {"type": "color", "color": "#0000ff"}, {"type": "color", "color": "#ffffff"}]});
            json!({"body": {"type": "sequence", "children": vec![group; groups]}}).to_string()
        },
        |spec| compile_json(spec, "{}", &[]).expect("compiles"),
    );
}

#[test]
fn joined_pictures_compile_in_time_linear_in_their_count() {
    alpha2_scaling_support::assert_linear_shared(
        "compiling pictures joined by crossfades",
        500,
        |pictures| {
            let picture = json!({"type": "color", "color": "#ff0000", "duration": 0.4});
            json!({"body": {"type": "sequence", "children": vec![picture; pictures],
                "transition": {"type": "crossfade", "duration": 0.1}}})
            .to_string()
        },
        |spec| compile_json(spec, "{}", &[]).expect("compiles"),
    );
}

fn seconds_the_matted_picture_shows(compiled: &Value) -> (f64, f64) {
    let clip = visual_clips(compiled)
        .into_iter()
        .find(|clip| !clip["matte"].is_null())
        .expect("a matted clip");
    let range = |side: &str| clip["timeline_range"][side].as_i64().expect("ticks");
    let project = &compiled["project"];
    let source = project["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["id"] == clip["source_id"])
        .expect("its source");
    let opacity = project["compositions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|composition| composition["id"] == source["composition"])
        .and_then(|composition| {
            composition["nodes"]
                .as_array()?
                .iter()
                .find(|node| node["op"]["type"] == "transform")
                .map(|node| node["op"]["transform"]["opacity"].clone())
        })
        .map(|opacity| {
            serde_json::from_value::<alpha2_model::Animated<f32>>(opacity).expect("an opacity")
        });
    let shown = (0..=20_i64)
        .map(|half| half * SECOND / 2)
        .filter(|time| (range("start")..range("end")).contains(time))
        .filter(|time| {
            opacity.as_ref().is_none_or(|opacity| {
                alpha2_eval::sample_scalar(
                    opacity,
                    alpha2_time::MediaTime::from_ticks(time - range("start")),
                    &alpha2_eval::SampleContext::NONE,
                ) > 0.0
            })
        })
        .collect::<Vec<_>>();
    #[allow(clippy::cast_precision_loss)]
    let seconds = |ticks: i64| ticks as f64 / SECOND as f64;
    (
        seconds(*shown.first().expect("it shows")),
        seconds(*shown.last().expect("it shows")) + 0.5,
    )
}

#[test]
fn the_content_of_a_mask_keeps_its_own_start_and_length() {
    let red = json!({"type": "color", "color": "#ff0000", "at": 1, "duration": 2});
    let two = json!({"type": "stack", "at": 1, "duration": 2, "children": [
        {"type": "color", "color": "#00ff00"}, {"type": "color", "color": "#ff0000"}]});
    let mask = |content: &Value| {
        seconds_the_matted_picture_shows(&compile(&json!({"duration": 4, "body": {"type": "mask",
            "shapes": [{"shape": "ellipse"}], "content": content}})))
    };
    assert_eq!(mask(&two), (1.0, 3.0), "two pictures, drawn as one first");
    assert_eq!(mask(&red), (1.0, 3.0), "one picture");
}

#[test]
fn a_rounded_place_in_a_box_starts_once() {
    let two = json!({"type": "stack", "at": 1, "children": [
        {"type": "color", "color": "#00ff00"}, {"type": "color", "color": "#ff0000"}]});
    let compiled = compile(&json!({"duration": 4, "body": {"type": "box", "children": [
        {"box": {"width": "300px", "height": "300px", "border_radius": "16px"}, "node": two}]}}));
    assert_eq!(seconds_the_matted_picture_shows(&compiled), (1.0, 4.0));
}

#[test]
fn every_place_a_node_can_stand_in_applies_its_start() {
    let red = json!({"type": "color", "color": "#ff0000", "at": 1, "duration": 1});
    let green = json!({"type": "color", "color": "#00ff00"});
    let over = |body: &Value| json!({"duration": 3, "body": body});
    let clip_range = |clip: &Value| {
        [
            &clip["timeline_range"]["start"],
            &clip["timeline_range"]["end"],
        ]
        .map(|ticks| ticks.as_i64().expect("ticks") / SECOND)
    };
    let red_clip = |spec: &Value| {
        let compiled = compile(spec);
        let red_source = compiled["project"]["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .find(|source| source["generator"]["paint"]["color"]["red"] == 1.0)
            .expect("the red color")
            .clone();
        let clip = visual_clips(&compiled)
            .into_iter()
            .find(|clip| clip["source_id"] == red_source["id"])
            .expect("the red clip");
        clip_range(&clip)
    };
    let shown = [1, 2];
    let stack = json!({"type": "stack", "children": [green, red]});
    assert_eq!(red_clip(&over(&stack)), shown, "control: a stack");
    assert_eq!(red_clip(&over(&red)), shown, "the body");
    assert_eq!(red_clip(&json!({"body": red})), shown, "the body alone");
    let overlaid = json!({"duration": 3, "body": green, "overlays": [red]});
    assert_eq!(red_clip(&overlaid), shown, "an overlay");
    let matte = json!({"type": "matte", "content": green, "by": red});
    assert_eq!(red_clip(&over(&matte)), shown, "a matte's `by`");

    let adjusted = compile(&over(&json!({"type": "stack", "children": [green,
        {"type": "mask", "shapes": [{"shape": "ellipse"}], "content":
            {"type": "adjustment", "at": 1, "duration": 1,
             "effects": [{"effect": "gaussian-blur", "radius": 0.01}]}}]})));
    let adjustment = visual_clips(&adjusted)
        .into_iter()
        .find(|clip| !clip["composition"].is_null())
        .expect("the adjustment");
    assert_eq!(clip_range(&adjustment), shown, "a masked adjustment");

    let effect = compile(&over(&json!({"type": "group", "children": [green],
        "effects": [{"effect": "displacement-map", "map": red}]})));
    let opacity = effect["project"]["compositions"][0]["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .filter(|node| node["op"]["type"] == "transform")
        .map(|node| node["op"]["transform"]["opacity"].clone())
        .find(|opacity| opacity["mode"] == "keyframes")
        .expect("the map shows for a part of the group");
    let opacity = serde_json::from_value::<alpha2_model::Animated<f32>>(opacity).expect("opacity");
    let visible = [0.5, 1.5, 2.5].map(|seconds| {
        alpha2_eval::sample_scalar(
            &opacity,
            alpha2_time::MediaTime::from_ticks(crate::lower::seconds_to_ticks(seconds)),
            &alpha2_eval::SampleContext::NONE,
        ) > 0.0
    });
    assert_eq!(visible, [false, true, false], "an effect's image input");
}

fn last_tick(compiled: &Value) -> i64 {
    tracks(compiled)
        .iter()
        .flat_map(|track| {
            let clips = track["clips"].as_array().into_iter().flatten();
            clips.chain(track["captions"]["cues"].as_array().into_iter().flatten())
        })
        .map(|placed| placed["timeline_range"]["end"].as_i64().expect("ticks"))
        .max()
        .expect("something is placed")
}

fn captioned_talk(video: &Value) -> Value {
    json!({"type": "captioned_video", "video": video, "captions": {"file": "talk.srt"}})
}

#[test]
fn a_captioned_video_ends_with_its_video() {
    let clip = json!({"type": "media", "path": "talk.mp4", "trim_end": 10});
    let compiled = compile(&json!({"body": captioned_talk(&clip)}));
    assert_eq!(compiled["warnings"], json!([]));
    assert_eq!(
        tracks(&compiled)[0]["clips"][0]["timeline_range"]["end"],
        10 * SECOND
    );
    assert_eq!(last_tick(&compiled), 10 * SECOND);
}

#[test]
fn the_scene_after_a_captioned_video_starts_at_its_end() {
    let red = json!({"type": "color", "color": "#ff0000", "duration": 1});
    let start = |captioned: Value| {
        let compiled =
            compile(&json!({"body": {"type": "sequence", "children": [captioned, red]}}));
        tracks(&compiled)[0]["clips"][1]["timeline_range"]["start"]
            .as_i64()
            .expect("ticks")
    };
    let clip = json!({"type": "media", "path": "talk.mp4", "trim_end": 10});
    assert_eq!(start(captioned_talk(&clip)), 10 * SECOND);
    let late = json!({"type": "captioned_video", "video": "wide.mp4",
        "captions": {"cues": [{"start": 8, "end": 10.3, "text": "Bye"}]}});
    assert_eq!(start(late), 10 * SECOND);
}

#[test]
fn a_grid_of_captioned_videos_is_as_short_as_its_shortest_video() {
    let clip =
        |end: u32| captioned_talk(&json!({"type": "media", "path": "talk.mp4", "trim_end": end}));
    let compiled = compile(&json!({"body": {"type": "grid", "children": [clip(10), clip(5)]}}));
    assert_eq!(last_tick(&compiled), 5 * SECOND);
}

#[test]
fn a_subtitle_file_of_overlapping_cues_is_one_caption_track() {
    let srt = "1\n00:00:00,500 --> 00:00:02,100\nWhere were you?\n\n\
               2\n00:00:02,000 --> 00:00:04,000\nAt home.\n\n\
               3\n00:00:04,000 --> 00:00:06,000\nOh.\n";
    let compiled = compile(
        &json!({"body": {"type": "color", "color": "#203040", "duration": 6},
        "overlays": [{"type": "captions", "srt": srt, "style": "boxed"}]}),
    );
    let cues = tracks(&compiled)
        .iter()
        .filter(|track| track["kind"] == "caption")
        .map(|track| {
            track["captions"]["cues"]
                .as_array()
                .expect("cues")
                .iter()
                .map(|cue| cue["timeline_range"].clone())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let range = |start: i64, end: i64| json!({"start": start * 12_000, "end": end * 12_000});
    assert_eq!(cues, [[range(5, 21), range(20, 40), range(40, 60)]]);
}

#[test]
fn a_captioned_still_or_loop_ends_with_its_captions() {
    let end = |video: &Value| last_tick(&compile(&json!({"body": captioned_talk(video)})));
    assert_eq!(end(&json!("talk.mp4")), 60 * SECOND);
    let still = json!({"type": "media", "path": "logo.png"});
    let looped = json!({"type": "media", "path": "wide.mp4", "loop": true});
    assert_eq!(end(&still), 119 * SECOND / 2);
    assert_eq!(end(&looped), 119 * SECOND / 2);
    let plain = |end: u32| json!({"type": "media", "path": "talk.mp4", "trim_end": end});
    let grid = json!({"body": {"type": "grid", "children": [plain(10), plain(5)]}});
    assert_eq!(last_tick(&compile(&grid)), 5 * SECOND);
}

#[test]
fn an_item_field_a_placed_picture_cannot_have_is_refused() {
    let compiled = |node: &Value, field: Option<(&str, Value)>| {
        let mut item = json!({"width": "300px", "height": "300px"});
        if let Some((name, value)) = field {
            item[name] = value;
        }
        let spec = json!({"duration": 1, "body": {"type": "box",
            "children": [{"box": item, "node": node}]}});
        compile_json(&spec.to_string(), &facts().to_string(), &[]).ok()
    };
    let fields = || {
        [
            ("opacity", json!(0.5)),
            ("rotation_degrees", json!(10)),
            ("translate", json!({"x": "100px", "y": "0px"})),
            ("scale", json!({"x": 0.5, "y": 0.5})),
            ("blend_mode", json!("multiply")),
            ("clip_path", a_clip_path_half_as_wide_and_high_as_its_box()),
            ("background", json!("#ff0000")),
            ("padding", json!("20px")),
            (
                "border",
                json!({"width": "4px", "paint": {"type": "solid",
                "color": {"red": 1.0, "green": 1.0, "blue": 1.0, "alpha": 1.0}}}),
            ),
        ]
    };
    let fields_without_effect_or_refusal = |node: &Value| {
        let plain = compiled(node, None);
        assert!(plain.is_some());
        fields()
            .into_iter()
            .filter(|(name, value)| compiled(node, Some((name, value.clone()))) == plain)
            .map(|(name, _)| name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        fields_without_effect_or_refusal(&json!({"type": "text", "text": "Hi"})),
        Vec::<&str>::new(),
        "control: a text"
    );
    assert_eq!(
        fields_without_effect_or_refusal(&json!({"type": "media", "path": "logo.png"})),
        Vec::<&str>::new(),
        "a picture"
    );
}

fn a_clip_path_half_as_wide_and_high_as_its_box() -> Value {
    json!({"shape": {"type": "ellipse", "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.5}},
        "size": {"mode": "constant", "value": {"x": 0.5, "y": 0.5}},
        "rotation_degrees": {"mode": "constant", "value": 0.0}}})
}

#[test]
fn a_box_around_a_picture_cuts_and_blends_it_or_is_refused() {
    let compiled = |node: &Value, field: Option<(&str, Value)>| {
        let mut around = json!({"type": "box", "children": [
            {"box": {"width": "300px", "height": "300px"}, "node": node}]});
        if let Some((name, value)) = field {
            around[name] = value;
        }
        let spec = json!({"duration": 1, "body": around});
        compile_json(&spec.to_string(), &facts().to_string(), &[]).ok()
    };
    let silent = |node: &Value| {
        let plain = compiled(node, None);
        assert!(plain.is_some());
        [
            ("opacity", json!(0.5)),
            ("rotation_degrees", json!(10)),
            ("blend_mode", json!("multiply")),
            ("clip_path", a_clip_path_half_as_wide_and_high_as_its_box()),
        ]
        .into_iter()
        .filter(|(name, value)| compiled(node, Some((name, value.clone()))) == plain)
        .map(|(name, _)| name)
        .collect::<Vec<_>>()
    };
    let none = Vec::<&str>::new();
    assert_eq!(
        silent(&json!({"type": "color", "color": "#ff0000"})),
        none,
        "control: a color"
    );
    assert_eq!(
        silent(&json!({"type": "media", "path": "logo.png"})),
        none,
        "a picture"
    );
}

#[test]
fn a_picture_is_clipped_inside_the_border_of_its_box() {
    let outline_width_height_radius_px = |border: Option<&str>| {
        let mut frame = json!({"type": "box", "overflow": "hidden", "border_radius": "20px",
            "children": [{"box": {"width": "400px", "height": "300px", "flex_shrink": 0},
                          "node": {"type": "media", "path": "logo.png", "fit": "cover"}}]});
        if let Some(width) = border {
            frame["border"] = json!({"width": width, "paint": "#ffffff"});
        }
        let compiled = compile(&json!({"duration": 1, "body": {"type": "box",
            "align_items": "center", "justify_content": "center",
            "children": [{"box": {"width": "400px", "height": "300px"}, "node": frame}]}}));
        let shape = visual_clips(&compiled)
            .iter()
            .find_map(|clip| {
                let masks = clip["masks"].as_array()?;
                masks
                    .iter()
                    .find(|mask| mask["mode"] == "intersect")
                    .cloned()
            })
            .expect("the box's outline")["shape"]
            .clone();
        [
            shape["size"]["value"]["x"].as_f64().expect("a width") * 1920.0,
            shape["size"]["value"]["y"].as_f64().expect("a height") * 1080.0,
            shape["corner_radius"]["value"].as_f64().expect("a radius") * 1080.0,
        ]
        .map(|pixels| (pixels * 10.0).round() / 10.0)
    };
    assert_eq!(
        outline_width_height_radius_px(None),
        [400.0, 300.0, 20.0],
        "control: no border"
    );
    assert_eq!(
        outline_width_height_radius_px(Some("4px")),
        [392.0, 292.0, 16.0],
        "a border of 4 px"
    );
}

#[test]
fn a_radius_rounds_a_placed_picture_in_every_form_it_is_written() {
    let radius = |written: Value| {
        let compiled = compile(&json!({"duration": 1, "body": {"type": "box", "children": [
            {"box": {"width": "300px", "border_radius": written},
             "node": {"type": "media", "path": "logo.png"}}]}}));
        visual_clips(&compiled)
            .iter()
            .find_map(|clip| clip["masks"][0]["shape"]["corner_radius"]["value"].as_f64())
            .map(|fraction| (fraction * 10_800.0).round() / 10.0)
    };
    assert_eq!(radius(json!("16px")), Some(16.0), "control: pixels");
    assert_eq!(radius(json!(0.02)), Some(21.6), "control: a fraction");
    assert_eq!(
        radius(json!({"mode": "constant", "value": "16px"})),
        Some(16.0),
        "a constant"
    );
    assert_eq!(radius(json!("0.02")), Some(21.6), "a fraction as a string");
}

#[test]
fn a_refused_item_field_of_a_placed_picture_is_named_where_it_is() {
    let error = compile_error(&json!({"duration": 1, "body": {"type": "box", "children": [
        {"box": {"opacity": 0.5}, "node": {"type": "media", "path": "logo.png"}}]}}));
    assert!(
        error.starts_with("spec.body.children[0].box.opacity"),
        "{error}"
    );
    assert!(error.contains("`group`"), "{error}");
}

#[test]
fn every_layout_field_places_a_picture_or_is_refused_for_one() {
    let shape: Value = serde_json::from_str(include_str!("compose-shape.json")).expect("a shape");
    let fields = shape["$defs"]["LayoutNode"]["properties"]
        .as_object()
        .expect("fields");
    let accepted = fields
        .keys()
        .filter(|field| {
            let spec = json!({"duration": 1, "body": {"type": "box", "children": [
                {"box": {(*field): null}, "node": {"type": "media", "path": "logo.png"}}]}});
            compile_json(&spec.to_string(), &facts().to_string(), &[]).is_ok()
        })
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert_eq!(
        accepted,
        [
            "align_self",
            "aspect_ratio",
            "border_radius",
            "flex_basis",
            "flex_grow",
            "flex_shrink",
            "grid_column",
            "grid_row",
            "height",
            "justify_self",
            "margin",
            "max_height",
            "max_width",
            "min_height",
            "min_width",
            "width",
        ]
    );
}

fn intersecting_outlines_px(compiled: &Value) -> Vec<[f64; 3]> {
    visual_clips(compiled)
        .iter()
        .flat_map(|clip| clip["masks"].as_array().cloned().unwrap_or_default())
        .filter(|mask| mask["mode"] == "intersect")
        .map(|mask| {
            let shape = &mask["shape"];
            let px = |value: &Value, side: f64| {
                (value.as_f64().expect("a number") * side * 10.0).round() / 10.0
            };
            [
                px(&shape["size"]["value"]["x"], 1920.0),
                px(&shape["size"]["value"]["y"], 1080.0),
                px(&shape["corner_radius"]["value"], 1080.0),
            ]
        })
        .collect()
}

#[test]
fn a_box_clips_a_picture_in_a_box_inside_it() {
    let picture = json!({"box": {"width": "400px", "height": "400px", "flex_shrink": 0},
        "node": {"type": "media", "path": "logo.png"}});
    let outer = |child: Value| {
        json!({"duration": 1, "body": {"type": "box", "children": [
            {"box": {"width": "200px", "height": "200px"}, "node":
                {"type": "box", "overflow": "hidden", "border_radius": "20px", "children": [child]}}]}})
    };
    let inner = json!({"box": {"width": "400px", "height": "400px", "flex_shrink": 0},
        "node": {"type": "box", "children": [picture]}});
    let clipped = [[200.0, 200.0, 20.0]];
    let direct = intersecting_outlines_px(&compile(&outer(picture)));
    assert_eq!(direct, clipped, "control: a direct child");
    assert_eq!(intersecting_outlines_px(&compile(&outer(inner))), clipped);
}

#[test]
fn an_item_field_of_a_box_in_a_box_clips_its_picture() {
    let compiled = compile(&json!({"duration": 1, "body": {"type": "box", "children": [
        {"box": {"width": "200px", "height": "200px", "overflow": "hidden",
                 "border_radius": "20px"},
         "node": {"type": "box", "children": [
            {"box": {"width": "400px", "height": "400px", "flex_shrink": 0},
             "node": {"type": "media", "path": "logo.png"}}]}}]}}));
    assert_eq!(intersecting_outlines_px(&compiled), [[200.0, 200.0, 20.0]]);
}

#[test]
fn an_item_field_never_replaces_what_its_node_writes() {
    let boxed = |item: &Value, node: &Value| json!({"duration": 3, "body": {"type": "box", "children": [{"box": item, "node": node}]}});
    let motion = |kind: &str| json!({"type": kind, "duration": 0.5});
    let text = |field: &str, value: Value| {
        let mut text = json!({"type": "text", "text": "Hi"});
        text[field] = value;
        text
    };
    let half = json!({"opacity": 0.5});
    let aside = json!({"translate": {"x": "10px", "y": "0px"}});
    for (item, node) in [
        (&half, text("enter", motion("fade"))),
        (&half, text("fade", json!(0.5))),
        (&half, text("opacity", json!(0.5))),
        (&half, text("at", json!(1))),
        (&aside, text("enter", motion("slide"))),
        (&aside, text("exit", motion("slide"))),
        (
            &json!({"scale": {"x": 2, "y": 2}}),
            text("enter", motion("scale")),
        ),
        (
            &json!({"fill": {"type": "solid", "color": "#ff0000"}}),
            text("color", json!("#00ff00")),
        ),
        (&json!({"font_size": "20px"}), text("font_size", json!(40))),
        (&json!({"text_align": "end"}), text("align", json!("left"))),
        (
            &json!({"background": "#ff0000"}),
            json!({"type": "color", "color": "#00ff00"}),
        ),
        (&half, json!({"type": "box", "opacity": 0.2})),
        (
            &json!({"background": "#ff0000"}),
            json!({"type": "box", "background": "#00ff00"}),
        ),
    ] {
        let field = item
            .as_object()
            .and_then(|item| item.keys().next())
            .expect("a field");
        let error = compile_error(&boxed(item, &node));
        assert!(
            error.starts_with(&format!(
                "spec.body.children[0].box.{field}: `{field}` would"
            )),
            "{item} on {node}: {error}"
        );
    }
}

#[test]
fn an_item_field_its_node_leaves_open_is_drawn() {
    let leaf = |item: Value, node: Value| {
        let compiled = compile(&json!({"duration": 3, "body": {"type": "box", "children": [
            {"box": item, "node": node}]}}));
        layout_roots(&compiled)[0]["children"][0]["children"][0].clone()
    };
    let text = json!({"type": "text", "text": "Hi"});
    let faded = leaf(json!({"opacity": 0.5}), text.clone());
    assert!(
        (opacity_at(&faded["opacity"], 0) - 0.5).abs() < 1e-6,
        "{faded}"
    );
    assert_eq!(
        leaf(json!({"text_align": "end"}), text)["text_align"],
        "end"
    );
    let sliding = json!({"type": "text", "text": "Hi",
        "enter": {"type": "slide", "duration": 0.5, "fade": false}});
    let both = leaf(json!({"opacity": 0.5}), sliding);
    assert!(both["translate"]["keyframes"].is_array(), "{both}");
    assert!(
        (opacity_at(&both["opacity"], SECOND) - 0.5).abs() < 1e-6,
        "{both}"
    );
}

#[test]
fn a_keyed_radius_of_a_placed_picture_or_a_box_that_cuts_it_is_refused() {
    let keyed = json!({"from": "0px", "to": "20px"});
    let refused = |outer: Value, item: Value| {
        let mut around = json!({"type": "box", "overflow": "hidden",
            "children": [{"box": item, "node": {"type": "media", "path": "logo.png"}}]});
        around
            .as_object_mut()
            .expect("a box")
            .extend(outer.as_object().expect("fields").clone());
        compile_error(&json!({"duration": 1, "body": around}))
    };
    for error in [
        refused(json!({}), json!({"border_radius": keyed})),
        refused(json!({"border_radius": keyed}), json!({})),
    ] {
        assert!(error.contains("corners"), "{error}");
    }
}

#[test]
fn a_music_bed_ducks_under_a_box_in_a_box_by_name() {
    let compiled = compile(&json!({
        "body": {"type": "box", "children": [
            {"type": "box", "id": "speaker", "children": [
                {"box": {"width": "400px"}, "node": {"type": "media", "path": "talk.mp4"}}]}]},
        "audio": [{"type": "music_bed", "path": "music.m4a", "duck_under": "speaker"}],
    }));
    let music = tracks(&compiled).last().expect("the music").clone();
    assert_eq!(music["audio"]["effects"][0]["type"], "ducker");
}

#[test]
fn a_labelled_comparison_grid_compiles_at_every_gap() {
    let compiles = |items: usize, gap: usize| {
        let spec = json!({"body": {"type": "comparison_grid", "gap": gap,
            "items": (0..items).map(|index| json!({
                "path": format!("grid{}.mp4", index % 4 + 1), "label": format!("Item {index}"),
            })).collect::<Vec<_>>()}});
        compile_json(&spec.to_string(), &facts().to_string(), &[])
            .map_err(|error| error.to_string())
    };
    let refused = |items: usize| {
        (0..=40)
            .filter_map(|gap| compiles(items, gap).err().map(|error| (gap, error)))
            .collect::<Vec<_>>()
    };
    assert_eq!(refused(4), [], "control: two columns");
    let six = refused(6);
    assert!(
        six.is_empty(),
        "3 columns on 1080p refuse the gaps {:?}: {}",
        six.iter().map(|(gap, _)| gap).collect::<Vec<_>>(),
        six[0].1
    );
}

#[test]
fn a_box_that_reaches_past_the_canvas_is_refused_at_its_inset() {
    let nodes = |inset: i32| {
        [
            json!({"type": "box", "inset": inset, "background": "#112233"}),
            json!({"type": "counter", "start": 0, "end": 10, "inset": inset}),
        ]
    };
    for node in nodes(0) {
        compile(&json!({"duration": 1, "body": node}));
    }
    for node in nodes(-50) {
        let error = compile_error(&json!({"duration": 1, "body": node}));
        assert!(
            error.starts_with("spec.body.inset: its area reaches 50 px"),
            "{error}"
        );
    }
}

#[test]
fn nested_masks_draw_their_content_once() {
    let nested = |depth: usize| {
        (0..depth).fold(
            json!({"type": "color", "color": "#ff0000"}),
            |content, _| json!({"type": "mask", "shapes": [{"shape": "ellipse"}], "content": content}),
        )
    };
    let counts = [1_usize, 2, 4, 8, 10].map(|depth| {
        let compiled = compile(&json!({"duration": 1, "body": nested(depth)}));
        let count = |field: &str| compiled["project"][field].as_array().map_or(0, Vec::len);
        (depth, count("sources"), count("compositions"))
    });
    for (depth, sources, compositions) in counts {
        assert!(
            sources <= 1 + 2 * depth && compositions <= depth,
            "(depth, sources, compositions): {counts:?}"
        );
    }
}

#[test]
fn content_drawn_as_one_picture_leaves_no_unused_source() {
    let layered = |mask: bool| {
        let stack = json!({"type": "stack", "children": [
            {"type": "color", "color": "#00ff00"}, {"type": "color", "color": "#ff0000"}]});
        let body = if mask {
            json!({"type": "mask", "shapes": [{"shape": "ellipse"}], "content": stack})
        } else {
            json!({"type": "group", "children": [stack]})
        };
        let compiled = compile(&json!({"duration": 1, "body": body}));
        let project = alpha2_model::Project::from_json(&compiled["project"].to_string())
            .expect("a valid project");
        project
            .lint()
            .iter()
            .filter(|issue| matches!(issue, alpha2_model::LintIssue::UnusedSource { .. }))
            .count()
    };
    assert_eq!(layered(false), 0, "control: a group");
    assert_eq!(layered(true), 0, "a mask over two overlapping pictures");
}

fn masks_through_groups(depth: usize) -> Value {
    let color = |color: &str| json!({"type": "color", "color": color});
    (0..depth).fold(color("#ff0000"), |content, _| {
        json!({"type": "mask", "shapes": [{"shape": "ellipse"}], "content":
            {"type": "stack", "children": [
                color("#00ff00"), {"type": "group", "children": [content]}]}})
    })
}

#[test]
fn coverages_inside_groups_compile_in_time_bounded_by_their_depth() {
    let compile_at = |depth: usize| {
        compile_json(
            &json!({"duration": 1, "body": masks_through_groups(depth)}).to_string(),
            "{}",
            &[],
        )
        .expect("compiles")
    };
    let sources = |depth: usize| {
        let compiled: Value = serde_json::from_str(&compile_at(depth)).expect("JSON");
        compiled["project"]["sources"]
            .as_array()
            .map_or(0, Vec::len)
    };
    let [four, eight, sixteen] = [4, 8, 16].map(sources);
    assert_eq!(sixteen - eight, 2 * (eight - four));
    let work = |depth: usize| {
        (0..5)
            .map(|_| {
                let start = std::time::Instant::now();
                compile_at(depth);
                start.elapsed()
            })
            .min()
            .expect("five runs")
    };
    let (small, large) = (work(4), work(16));
    assert!(
        large < small * 40,
        "depth 4: {small:?}, depth 16: {large:?}"
    );
}

#[test]
fn a_mask_over_a_joined_sequence_keeps_its_refusal() {
    let masked = |content: Value| json!({"type": "mask", "shapes": [{"shape": "ellipse"}], "content": content});
    let joined = json!({"type": "sequence", "transition": {"type": "directional", "duration": 0.5},
        "children": [{"type": "color", "color": "#ff0000", "duration": 1},
            {"type": "color", "color": "#0000ff", "duration": 1}]});
    let alone = compile_error(&json!({"body": masked(joined.clone())}));
    let nested = compile_error(&json!({"body": masked(masked(joined))}));
    let message = "a matte or mask over a sequence takes cuts and transitions that mix in place";
    assert!(
        alone.starts_with(&format!("spec.body: {message}")),
        "{alone}"
    );
    assert!(
        nested.starts_with(&format!("spec.body.content: {message}")),
        "{nested}"
    );
}

#[test]
fn a_warning_about_content_drawn_as_one_picture_is_given_once() {
    let compiled = compile(&json!({"duration": 1, "body": {"type": "mask",
        "shapes": [{"shape": "ellipse"}], "content": {"type": "stack", "children": [
            {"type": "color", "color": "#00ff00"},
            {"type": "color", "color": "#ff0000",
                "enter": {"type": "fade", "duration": 0.8}, "exit": {"type": "fade", "duration": 0.8}}]}}}));
    let warnings = compiled["warnings"].as_array().expect("warnings");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

#[test]
fn repeating_keys_repeat_wherever_they_are_written() {
    let pulse = |low: Value, high: Value| {
        json!({"keys": [{"t": 0, "v": low}, {"t": 0.5, "v": high}, {"t": 1, "v": low}],
               "after": "repeat"})
    };
    let grouped = compile(&json!({"body": {"type": "group", "duration": 10,
        "transform": {"rotation": pulse(json!(0), json!(10)), "scale": pulse(json!(1), json!(1.1)),
                      "position": pulse(json!([0, 0]), json!([50, 0]))},
        "children": [{"type": "color", "color": "#ff0000"}]}}));
    let transform = &grouped["project"]["compositions"][0]["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .rfind(|node| node["op"]["type"] == "transform")
        .expect("the group's transform")["op"]["transform"];
    assert_eq!(
        transform["rotation_degrees"]["after"], "repeat",
        "control: rotation"
    );
    let masked = compile(&json!({"body": {"type": "mask", "duration": 10,
        "shapes": [{"shape": "ellipse", "size": pulse(json!([0.5, 0.5]), json!([0.6, 0.6])),
                    "feather": pulse(json!(0), json!(0.1))}],
        "content": {"type": "color", "color": "#ff0000"}}}));
    let mask = visual_clips(&masked)
        .iter()
        .find_map(|clip| clip["masks"].get(0).cloned())
        .expect("the mask");
    let dropped = [
        ("group scale", &transform["scale"]),
        ("group position", &transform["position"]),
        ("mask size", &mask["shape"]["size"]),
        ("mask feather", &mask["feather"]),
    ]
    .into_iter()
    .filter(|(_, animation)| animation["after"] != "repeat")
    .map(|(name, _)| name)
    .collect::<Vec<_>>();
    assert_eq!(dropped, Vec::<&str>::new(), "`after: repeat` is dropped");
}

#[test]
fn an_inset_picture_fills_its_area_while_its_zoom_goes_to_and_fro() {
    let shown = |after: &str| {
        let clip = visual_clips(&compile(&json!({"body": {"type": "media",
            "path": "slides/01.jpg", "duration": 4, "inset": 100, "fit": "cover",
            "zoom": {"keys": [{"t": 0, "v": 1}, {"t": 1, "v": 1.2}], "after": after}}})))
        .remove(0);
        let sample = |animation: &Value, time: i64| {
            let animation: alpha2_model::Animated<alpha2_model::Vec2> =
                serde_json::from_value(animation.clone()).expect("a size");
            alpha2_eval::sample_vec2(
                &animation,
                alpha2_time::MediaTime::from_ticks(time),
                &alpha2_eval::SampleContext::NONE,
            )
            .x
        };
        [0, 60_000, 120_000, 180_000, 240_000].map(|time| {
            let width = sample(&clip["visual"]["scale"], time)
                * sample(&clip["masks"][0]["shape"]["size"], time);
            (width * 100.0).round() / 100.0
        })
    };
    let area = shown("hold");
    assert_eq!(
        area, [area[0]; 5],
        "control: a zoom that stays at its last key"
    );
    assert_eq!(
        shown("ping_pong"),
        area,
        "shown width at 0, 0.5, 1, 1.5 and 2 s"
    );
}

fn ticks_at(seconds: f64) -> i64 {
    #[expect(clippy::cast_possible_truncation, reason = "a few seconds of ticks")]
    let ticks = (seconds * 120_000.0) as i64;
    ticks
}

fn vec2_at(animation: &Value, seconds: f64) -> alpha2_model::Vec2 {
    let animation: alpha2_model::Animated<alpha2_model::Vec2> =
        serde_json::from_value(animation.clone()).expect("a size");
    alpha2_eval::sample_vec2(
        &animation,
        alpha2_time::MediaTime::from_ticks(ticks_at(seconds)),
        &alpha2_eval::SampleContext::NONE,
    )
}

#[test]
fn an_inset_picture_fills_its_area_while_its_zoom_grows_on() {
    let (area, unzoomed) = (1920.0 - 200.0, 880.0 * 2400.0 / 1600.0);
    let zoom_at = |zoom: &Value, seconds: f64| -> f32 {
        let animation: alpha2_model::Animated<f32> = serde_json::from_value(json!({
            "mode": "keyframes", "after": zoom["after"], "keyframes": zoom["keys"].as_array()
                .expect("keys").iter().map(|key| json!({
                    "time": ticks_at(key["t"].as_f64().expect("a time")), "value": key["v"],
                    "interpolation": {"type": "linear"},
                })).collect::<Vec<_>>()}))
        .expect("a zoom");
        let time = alpha2_time::MediaTime::from_ticks(ticks_at(seconds));
        alpha2_eval::sample_scalar(&animation, time, &alpha2_eval::SampleContext::NONE)
    };
    for after in ["linear", "repeat_offset"] {
        for (from, to) in [(1.0, 1.6), (0.5, 1.2)] {
            let zoom = json!({"keys": [{"t": 0, "v": from}, {"t": 1, "v": to}], "after": after});
            let clip = visual_clips(&compile(&json!({"body": {"type": "media",
                "path": "slides/01.jpg", "duration": 6, "inset": 100, "zoom": zoom}})))
            .remove(0);
            let widths = [0.5, 1.5, 2.75, 4.0, 5.9].map(|seconds| {
                let picture = vec2_at(&clip["visual"]["scale"], seconds).x;
                let shown = vec2_at(&clip["masks"][0]["shape"]["size"], seconds).x;
                (
                    picture * shown * 1920.0,
                    (zoom_at(&zoom, seconds) * unzoomed).min(area),
                )
            });
            for (shown, expected) in widths {
                assert!(
                    (shown - expected).abs() < 0.005 * expected,
                    "{after} from {from} to {to}: {widths:?}"
                );
            }
        }
    }
}

#[test]
fn a_zoom_in_steps_crops_in_steps() {
    let clip = visual_clips(&compile(
        &json!({"body": {"type": "media", "path": "slides/01.jpg",
        "duration": 4, "inset": 100, "fit": "cover",
        "zoom": {"from": 1, "to": 2, "ease": "steps(4)"}}}),
    ))
    .remove(0);
    let shown = [0.5, 0.99, 1.01, 1.99, 2.5, 3.99].map(|seconds| {
        let picture = vec2_at(&clip["visual"]["scale"], seconds).x;
        let mask = vec2_at(&clip["masks"][0]["shape"]["size"], seconds).x;
        (picture * mask * 1920.0).round()
    });
    assert_eq!(shown, [1720.0; 6]);
}

#[test]
fn a_zoom_that_cannot_be_cropped_or_falls_to_zero_is_refused_at_the_zoom() {
    let error = |zoom: Value| {
        compile_error(&json!({"body": {"type": "media", "path": "slides/01.jpg",
            "duration": 60, "inset": 100, "fit": "cover", "zoom": zoom}}))
    };
    let falling = error(json!({"keys": [{"t": 0, "v": 1}, {"t": 1, "v": 0.9}], "after": "linear"}));
    assert!(
        falling.starts_with("spec.body.zoom: it falls to -"),
        "{falling}"
    );
    let dense = error(json!({"keys": [{"t": 0, "v": 1}, {"t": 0.001, "v": 1.001}],
        "after": "repeat_offset"}));
    assert!(dense.starts_with("spec.body.zoom:"), "{dense}");
    assert!(dense.contains("keyframes"), "{dense}");
}

#[test]
fn every_captions_node_of_a_sequence_keeps_its_speaker_looks() {
    let node = |name: &str, color: &str| {
        json!({"type": "captions", "duration": 2, "speakers": {name: {"color": color}},
               "cues": [{"text": "Hi", "start": 0, "end": 1, "speaker": name}]})
    };
    let look = |compiled: &Value, name: &str, second: i64| {
        let captions = tracks(compiled)
            .iter()
            .map(|track| &track["captions"])
            .find(|captions| {
                captions["cues"].as_array().is_some_and(|cues| {
                    cues.iter()
                        .any(|cue| cue["timeline_range"]["start"] == second * SECOND)
                })
            })
            .expect("the cue's track");
        let fill = &captions["styles"][name]["fill"]["color"];
        [fill["red"].as_f64(), fill["blue"].as_f64()]
            .map(|channel| channel.map(|value| (value * 255.0).round()))
    };
    let (red, blue) = ([Some(255.0), Some(128.0)], [Some(128.0), Some(255.0)]);
    let both = compile(&json!({"body": {"type": "captions", "duration": 4,
        "speakers": {"Ann": {"color": "#ff8080"}, "Bob": {"color": "#8080ff"}},
        "cues": [{"text": "Hi", "start": 0, "end": 1, "speaker": "Ann"},
                 {"text": "Hi", "start": 2, "end": 3, "speaker": "Bob"}]}}));
    assert_eq!(look(&both, "Ann", 0), red, "control: one node");
    assert_eq!(look(&both, "Bob", 2), blue, "control: one node");
    for second in ["Bob", "Ann"] {
        let compiled = compile(&json!({"body": {"type": "sequence",
            "children": [node("Ann", "#ff8080"), node(second, "#8080ff")]}}));
        assert_eq!(
            look(&compiled, "Ann", 0),
            red,
            "the first node, then {second}"
        );
        assert_eq!(
            look(&compiled, second, 2),
            blue,
            "the second node's {second}"
        );
    }
}

#[test]
fn a_music_bed_ducks_under_a_video_wherever_it_stands() {
    let video = json!({"type": "media", "path": "talk.mp4", "id": "talk"});
    let compiles = |body: &Value| {
        ["body", "talk"].map(|under| {
            compile_json(
                &json!({"duration": 3, "body": body, "audio": [
                    {"type": "music_bed", "path": "music.m4a", "duck_under": under}]})
                .to_string(),
                &facts().to_string(),
                &[],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
        })
    };
    for (name, body) in [
        ("control: itself", video.clone()),
        (
            "control: a stack",
            json!({"type": "stack", "children": [video]}),
        ),
        (
            "control: a box",
            json!({"type": "box", "children": [video]}),
        ),
        (
            "control: a mask",
            json!({"type": "mask", "shapes": [{"shape": "ellipse"}], "content": video}),
        ),
        ("a group", json!({"type": "group", "children": [video]})),
    ] {
        assert_eq!(compiles(&body), [Ok(()), Ok(())], "{name}");
    }
}

#[test]
fn a_music_bed_ducks_under_all_it_names_or_is_refused() {
    let spec = json!({"body": {"type": "sequence", "children": [
            {"type": "media", "path": "talk.mp4", "duration": 3},
            {"type": "group", "duration": 3, "children": [{"type": "media", "path": "wide.mp4"}]},
        ]},
        "audio": [{"type": "music_bed", "path": "music.m4a", "duck_under": "body"}]});
    let Ok(text) = compile_json(&spec.to_string(), &facts().to_string(), &[]) else {
        return;
    };
    let compiled: Value = serde_json::from_str(&text).expect("JSON");
    let body_plays = |clip: &Value| {
        let file = &compiled["assets"][clip["source_id"].as_str().expect("a source")];
        clip["audio"]["muted"] == false && (file == "talk.mp4" || file == "wide.mp4")
    };
    let heard = tracks(&compiled)
        .iter()
        .filter(|track| {
            track["clips"]
                .as_array()
                .is_some_and(|clips| clips.iter().any(body_plays))
        })
        .map(|track| track["id"].clone())
        .collect::<Vec<_>>();
    let ducked_under = tracks(&compiled)
        .iter()
        .flat_map(|track| {
            track["audio"]["effects"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .map(|effect| effect["sidechain"]["track"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        ducked_under, heard,
        "the tracks ducked under, and those the body sounds on"
    );
}

fn heard_beside(compiled: &Value, track: &Value) -> Vec<String> {
    let clips = tracks(compiled)
        .iter()
        .find(|candidate| candidate["id"] == *track)
        .expect("the track")["clips"]
        .as_array()
        .expect("clips")
        .clone();
    clips
        .iter()
        .filter(|clip| clip["audio"]["muted"] == false)
        .map(|clip| {
            compiled["assets"][clip["source_id"].as_str().expect("a source")]
                .as_str()
                .expect("a file")
                .to_owned()
        })
        .collect()
}

fn files_ducked_under(spec: &Value) -> Vec<String> {
    let compiled = compile(spec);
    let sidechain = tracks(&compiled)
        .iter()
        .find_map(|track| track["audio"]["effects"][0]["sidechain"]["track"].as_str())
        .expect("a ducker");
    heard_beside(&compiled, &json!(sidechain))
}

fn talk_then_broll(transition: &Value) -> Value {
    json!({
        "body": {"type": "sequence", "transition": transition, "children": [
            {"type": "media", "id": "talk", "path": "talk.mp4", "trim_end": 4},
            {"type": "media", "path": "wide.mp4", "trim_end": 4},
            {"type": "media", "path": "wide.mp4", "trim_start": 4, "trim_end": 8},
        ]},
        "audio": [{"type": "music_bed", "path": "music.m4a", "duck_under": "talk"}],
    })
}

#[test]
fn a_music_bed_ducks_under_one_node_of_a_sequence_and_not_the_next() {
    for transition in [
        json!("cut"),
        json!({"type": "bounce", "duration": 0.5}),
        json!("crossfade"),
    ] {
        assert_eq!(
            files_ducked_under(&talk_then_broll(&transition)),
            ["talk.mp4"],
            "{transition}"
        );
    }
}

#[test]
fn a_transition_out_of_a_ducked_under_node_keeps_its_pictures_and_sound() {
    let mut spec = talk_then_broll(&json!({"type": "bounce", "duration": 0.5}));
    let apart = compile(&spec);
    spec["audio"][0]["duck_under"] = json!("body");
    let together = compile(&spec);
    let pictures = |compiled: &Value| {
        let track = tracks(compiled)[0].clone();
        assert_eq!(track["transitions"].as_array().map(Vec::len), Some(2));
        track["clips"]
            .as_array()
            .expect("clips")
            .iter()
            .map(|clip| (clip["timeline_range"].clone(), clip["visual"].clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(pictures(&apart), pictures(&together));
    let sounds = |compiled: &Value| {
        let mut sounds = tracks(compiled)
            .iter()
            .flat_map(|track| track["clips"].as_array().expect("clips").clone())
            .filter(|clip| clip["audio"]["muted"] == false)
            .map(|clip| {
                let file = &compiled["assets"][clip["source_id"].as_str().expect("a source")];
                json!([
                    file,
                    clip["timeline_range"],
                    clip["source_range"],
                    clip["audio"]
                ])
                .to_string()
            })
            .collect::<Vec<_>>();
        sounds.sort();
        sounds
    };
    assert_eq!(sounds(&apart), sounds(&together));
}

#[test]
fn only_a_ducked_under_sound_takes_a_track_of_its_own() {
    let video_tracks = |under: &str, second: Value| {
        let compiled = compile(&json!({
            "body": {"type": "sequence", "children": [
                {"type": "media", "id": "talk", "path": "talk.mp4", "trim_end": 4},
                second,
            ]},
            "audio": [{"type": "music_bed", "path": "music.m4a", "duck_under": under}],
        }));
        tracks(&compiled)
            .iter()
            .filter(|track| track["kind"] == "video")
            .count()
    };
    let broll = json!({"type": "media", "path": "wide.mp4"});
    let still = json!({"type": "media", "path": "logo.png", "duration": 2});
    assert_eq!(video_tracks("talk", broll.clone()), 2);
    assert_eq!(video_tracks("body", broll), 1);
    assert_eq!(video_tracks("talk", still), 1);
}

#[test]
fn the_children_of_an_entering_stack_move_as_one() {
    let offsets = |at: f64| {
        let compiled = compile(&json!({"body": {"type": "stack", "duration": 3,
            "enter": {"type": "slide", "duration": 1, "distance": 100,
                      "easing": "ease-in-out-cubic"},
            "children": [{"type": "color", "color": "#ff0000"},
                         {"type": "color", "color": "#00ff00", "at": at}]}}));
        visual_clips(&compiled)
            .iter()
            .map(|clip| {
                let position: alpha2_model::AnimatedPoint =
                    serde_json::from_value(clip["visual"]["position"].clone()).expect("a position");
                [75_000, 90_000].map(|time| {
                    let place = alpha2_eval::sample_point(
                        &position,
                        alpha2_time::MediaTime::from_ticks(time),
                        1.0,
                        &alpha2_eval::SampleContext::NONE,
                    );
                    (libm::hypotf((place.x - 0.5) * 19_200.0, (place.y - 0.5) * 10_800.0)).round()
                        / 10.0
                })
            })
            .collect::<Vec<_>>()
    };
    let together = offsets(0.0);
    assert_eq!(
        together[0], together[1],
        "control: both start with the stack"
    );
    let later = offsets(0.5);
    assert_eq!(together[0], later[0], "control: the first child");
    assert_eq!(later[0], later[1], "the child that starts at 0.5 s");
}

#[test]
fn an_entrance_leaves_the_zoom_after_it_alone() {
    let zoomed = |zoom: &Value, enter: Option<Value>| {
        let mut node = json!({"type": "media", "path": "slides/01.jpg", "duration": 6,
            "inset": 100, "fit": "cover", "zoom": zoom});
        if let Some(enter) = enter {
            node["enter"] = enter;
        }
        let clip = visual_clips(&compile(&json!({"body": node}))).remove(0);
        let sample = |animation: &Value, time: i64| {
            let animation: alpha2_model::Animated<alpha2_model::Vec2> =
                serde_json::from_value(animation.clone()).expect("a size");
            alpha2_eval::sample_vec2(
                &animation,
                alpha2_time::MediaTime::from_ticks(time),
                &alpha2_eval::SampleContext::NONE,
            )
            .x
        };
        [0.75, 1.5, 3.0, 4.5].map(|second: f64| {
            #[allow(clippy::cast_possible_truncation)]
            let time = (second * 120_000.0) as i64;
            let scale = sample(&clip["visual"]["scale"], time);
            let shown = scale * sample(&clip["masks"][0]["shape"]["size"], time);
            [scale, shown].map(|value| (value * 1000.0).round() / 1000.0)
        })
    };
    let scale_in = || json!({"type": "scale", "size": 0.8, "duration": 0.5});
    let eased = json!({"from": 1, "to": 1.5, "ease": "ease-in-out-cubic"});
    let linear = json!({"from": 1, "to": 1.5});
    assert_eq!(
        zoomed(&linear, Some(scale_in())),
        zoomed(&linear, None),
        "control: a linear zoom"
    );
    assert_eq!(
        zoomed(&eased, Some(json!({"type": "fade", "duration": 0.5}))),
        zoomed(&eased, None),
        "control: a fade"
    );
    assert_eq!(
        zoomed(&eased, Some(scale_in())),
        zoomed(&eased, None),
        "[scale, shown width] at 0.75, 1.5, 3 and 4.5 s, after a scale entrance of 0.5 s"
    );
}

#[test]
fn a_repeating_zoom_keeps_repeating_after_an_entrance() {
    let clip = |enter: bool| {
        let mut node = json!({"type": "media", "path": "slides/01.jpg", "duration": 6,
            "zoom": {"keys": [{"t": 0, "v": 1}, {"t": 1, "v": 1.2}], "after": "ping_pong"}});
        if enter {
            node["enter"] = json!({"type": "scale", "size": 0.8, "duration": 0.5});
        }
        visual_clips(&compile(&json!({"body": node}))).remove(0)
    };
    let at_two_seconds = |clip: &Value| {
        let scale: alpha2_model::Animated<alpha2_model::Vec2> =
            serde_json::from_value(clip["visual"]["scale"].clone()).expect("a scale");
        alpha2_eval::sample_vec2(
            &scale,
            alpha2_time::MediaTime::from_ticks(2 * SECOND),
            &alpha2_eval::SampleContext::NONE,
        )
        .x
    };
    let (alone, entering) = (at_two_seconds(&clip(false)), at_two_seconds(&clip(true)));
    assert!(
        (alone - entering).abs() < 1e-3,
        "the zoom at 2 s, back at its first key: {alone} alone, {entering} with an entrance"
    );
}

#[test]
fn a_clip_that_starts_or_ends_inside_a_motion_follows_the_whole_motion() {
    let named = |name: &str| alpha2_model::easing_presets::named(name).expect("a name");
    let steps = alpha2_model::Easing::Steps(alpha2_model::Steps {
        count: 4,
        position: alpha2_model::StepPosition::End,
    });
    let written_spring = json!({"type": "spring", "stiffness": 170, "damping": 12});
    let settling = alpha2_model::easing_presets::spring(
        alpha2_model::easing_presets::Spring {
            mass: 1.0,
            stiffness: 170.0,
            damping: 12.0,
            velocity: 0.0,
        },
        alpha2_model::easing_presets::PRESET_TOLERANCE,
        alpha2_model::easing_presets::PRESET_POINTS,
    )
    .expect("a spring")
    .easing;
    assert!(matches!(settling, alpha2_model::Easing::Points { .. }));
    for (written, easing) in [
        (json!("ease-in-out-cubic"), named("ease-in-out-cubic")),
        (written_spring, settling),
        (json!("steps(4)"), steps),
    ] {
        let progress = |time: i64, start: i64, length: i64| {
            #[expect(clippy::cast_precision_loss, reason = "a few seconds of ticks")]
            let linear = (time - start) as f64 / length as f64;
            easing.apply(linear).clamp(0.0, 1.0)
        };
        let frozen = compile(
            &json!({"body": {"type": "media", "path": "wide.mp4", "duration": 12,
            "exit": {"type": "fade", "duration": 4, "easing": written}}}),
        );
        let clips = visual_clips(&frozen);
        assert_eq!(clips.len(), 2);
        for time in [8.25, 9.0, 9.9, 10.0, 10.9, 11.75].map(ticks_at) {
            let clip = &clips[usize::from(time >= 10 * SECOND)];
            let expected = 1.0 - progress(time, 8 * SECOND, 4 * SECOND);
            let shown = opacity_at(&clip["visual"]["opacity"], time).clamp(0.0, 1.0);
            assert!(
                (shown - expected).abs() < 1e-3,
                "{written} at {time}: {shown}, not {expected}"
            );
        }
        let nested = compile(&json!({"body": {"type": "stack", "duration": 4,
            "enter": {"type": "fade", "duration": 2, "easing": written}, "children": [
                {"type": "color", "color": "#ff0000", "enter": {"type": "fade", "duration": 0.5}}]}}));
        for time in [0.75, 1.0, 1.4, 1.9, 3.0].map(ticks_at) {
            let expected = progress(time, 0, 2 * SECOND);
            let shown =
                opacity_at(&visual_clips(&nested)[0]["visual"]["opacity"], time).clamp(0.0, 1.0);
            assert!(
                (shown - expected).abs() < 1e-3,
                "{written} at {time} in a stack: {shown}, not {expected}"
            );
        }
    }
}

#[test]
fn a_held_zoom_under_an_entrance_jumps_where_it_is_keyed() {
    let clip = visual_clips(&compile(
        &json!({"body": {"type": "media", "path": "slides/01.jpg",
        "duration": 4, "enter": {"type": "scale", "size": 0.5, "duration": 2, "easing": "linear"},
        "zoom": {"keys": [{"t": 0, "v": 1, "ease": "steps(1)"}, {"t": 1, "v": 2}]}}}),
    ))
    .remove(0);
    let unzoomed = vec2_at(&clip["visual"]["scale"], 3.0).x / 2.0;
    for (seconds, expected) in [(0.5, 0.625), (0.999, 0.749_75), (1.0, 1.5), (1.5, 1.75)] {
        let shown = vec2_at(&clip["visual"]["scale"], seconds).x / unzoomed;
        assert!((shown - expected).abs() < 1e-3, "{shown} at {seconds}");
    }
}

#[test]
fn a_reveal_of_no_length_shows_the_text_at_once() {
    let animators = |theme_seconds: f64, reveal: Value| {
        let compiled = compile(&json!({"theme": {"fade_seconds": theme_seconds}, "body":
            {"type": "text", "text": "One two", "duration": 3, "reveal": reveal}}));
        compiled["project"]["sources"][0]["generator"]["style"]["animators"]
            .as_array()
            .map_or(0, Vec::len)
    };
    let by_word = || json!({"by": "word"});
    assert_eq!(animators(0.0, by_word()), 0);
    assert_eq!(animators(0.4, json!({"by": "word", "duration": 0})), 0);
    assert_eq!(animators(0.001, by_word()), 1, "control: a short reveal");
}

#[test]
fn a_motion_of_no_length_is_checked_and_does_nothing() {
    let body = |enter: Value| json!({"body": {"type": "color", "duration": 1, "color": "#ff0000", "enter": enter}});
    let still = compile(&body(json!({"type": "scale", "duration": 0})));
    assert_eq!(
        visual_clips(&still)[0]["visual"]["scale"]["mode"],
        "constant"
    );
    let rounded = compile(&body(json!({"type": "fade", "duration": 1e-7})));
    assert_eq!(
        visual_clips(&rounded)[0]["visual"]["opacity"]["mode"],
        "constant"
    );
    let wrong = compile_error(&body(json!({"type": "fade", "size": 2, "duration": 0})));
    assert!(wrong.starts_with("spec.body.enter.size"), "{wrong}");
}

#[test]
fn a_picture_enters_and_exits_in_every_preset() {
    let fades = json!({"type": "fade", "duration": 1});
    let photo = json!({"type": "media", "path": "slides/01.jpg", "enter": fades, "exit": fades});
    let mut lasting = photo.clone();
    lasting["duration"] = json!(4);
    let opacity = |body: Value| {
        visual_clips(&compile(&json!({"body": body})))[0]["visual"]["opacity"].clone()
    };
    let sequence = opacity(json!({"type": "sequence", "children": [lasting,
        {"type": "media", "path": "slides/02.jpg", "duration": 4}]}));
    assert_eq!(sequence["mode"], "keyframes", "control: a sequence");
    let video = json!({"type": "media", "path": "wide.mp4", "enter": fades});
    assert_eq!(
        opacity(video.clone())["mode"],
        "keyframes",
        "control: a video"
    );
    let silent = [
        (
            "slideshow",
            opacity(json!({"type": "slideshow", "seconds": 4, "items": [photo, "slides/02.jpg"]})),
        ),
        (
            "captioned_video",
            opacity(json!({"type": "captioned_video", "video": video,
                "captions": {"cues": [{"text": "Hi", "start": 0, "end": 1}]}})),
        ),
    ]
    .into_iter()
    .filter(|(_, opacity)| opacity["mode"] != "keyframes")
    .map(|(name, _)| name)
    .collect::<Vec<_>>();
    assert_eq!(silent, Vec::<&str>::new(), "`enter` does nothing");
}

#[test]
fn a_caption_bar_comes_in_with_its_video() {
    let shot = json!({"type": "captioned_video", "video": {"type": "media", "path": "wide.mp4"},
        "captions": {"style": "bar-bottom", "cues": [{"text": "Hi", "start": 0, "end": 9}]}});
    let compiled = compile(&json!({"body": {"type": "sequence",
        "transition": {"type": "crossfade", "duration": 1}, "children": [shot, shot]}}));
    let second = visual_clips(&compiled)
        .into_iter()
        .filter(|clip| clip["timeline_range"]["start"] == 9 * SECOND)
        .map(|clip| clip["visual"]["opacity"]["mode"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        second,
        ["keyframes", "keyframes"],
        "the video and the bar behind its captions"
    );
}

fn opacity_modes(compiled: &Value) -> Vec<String> {
    fn walk(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Object(fields) => {
                if let Some(mode) = fields
                    .get("opacity")
                    .and_then(|opacity| opacity.get("mode"))
                {
                    found.push(mode.as_str().expect("a mode").to_owned());
                }
                fields.values().for_each(|value| walk(value, found));
            }
            Value::Array(items) => items.iter().for_each(|value| walk(value, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(&compiled["project"], &mut found);
    found
}

fn with_fade_seconds(seconds: f64, node: &Value) -> Result<Value, String> {
    let spec = json!({"theme": {"fade_seconds": seconds}, "duration": 3,
        "body": {"type": "color", "color": "#000000"}, "overlays": [node]});
    compile_json(&spec.to_string(), &facts().to_string(), &[])
        .map(|text| serde_json::from_str(&text).expect("JSON"))
        .map_err(|error| error.to_string())
}

#[test]
fn a_theme_that_does_not_fade_compiles_every_component() {
    let mut refused = Vec::new();
    for node in [
        json!({"type": "title", "text": "Hi"}),
        json!({"type": "title_card", "text": "Hi"}),
        json!({"type": "lower_third", "text": "Hi"}),
        json!({"type": "end_card", "text": "Hi"}),
        json!({"type": "media", "path": "wide.mp4", "enter": {"type": "fade"}}),
        json!({"type": "media", "path": "wide.mp4", "exit": {"type": "rise"}}),
    ] {
        match with_fade_seconds(0.0, &node) {
            Ok(compiled) => assert!(
                opacity_modes(&compiled)
                    .iter()
                    .all(|mode| mode == "constant"),
                "{node}"
            ),
            Err(error) => refused.push(error),
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
}

#[test]
fn control_a_title_without_a_fade_is_constant_and_a_short_theme_fade_moves() {
    let still = with_fade_seconds(0.0, &json!({"type": "title", "text": "Hi", "fade": 0}));
    assert!(
        opacity_modes(&still.expect("compiles"))
            .iter()
            .all(|mode| mode == "constant")
    );
    let moving = with_fade_seconds(0.001, &json!({"type": "title", "text": "Hi"}));
    assert!(
        opacity_modes(&moving.expect("compiles"))
            .iter()
            .any(|mode| mode == "keyframes")
    );
}

#[test]
fn a_trim_past_the_end_leaves_when_short_to_work() {
    let video = |fields: Value| {
        let mut node = json!({"type": "media", "path": "wide.mp4", "duration": 20, "trim_end": 20});
        node.as_object_mut()
            .expect("a node")
            .extend(fields.as_object().expect("fields").clone());
        json!({ "body": node })
    };
    let refused = compile_error(&video(json!({"when_short": "error"})));
    assert!(refused.starts_with("spec.body"), "{refused}");
    let looped = compile(&video(json!({"when_short": "loop"})));
    let clip = &visual_clips(&looped)[0];
    assert_eq!(clip["time_map"]["type"], "loop");
    assert_eq!(clip["source_range"], ticks(0, 10 * SECOND));
    let stretched = compile(&video(json!({"when_short": "stretch"})));
    let clip = &visual_clips(&stretched)[0];
    assert_eq!(clip["timeline_range"], ticks(0, 20 * SECOND));
    assert_eq!(clip["source_range"], ticks(0, 10 * SECOND));
    for compiled in [looped, stretched] {
        let warnings = compiled["warnings"].as_array().expect("warnings");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let warning = warnings[0].as_str().expect("text");
        assert!(warning.starts_with("spec.body.trim_end:"), "{warning}");
    }
}

#[test]
fn a_trim_within_a_frame_of_the_end_is_not_told() {
    let compiled = compile(&json!({"body": {"type": "media", "path": "wide.mp4",
        "trim_end": 10.03}, "audio": [{"type": "audio", "path": "music.m4a", "trim_end": 70.03}]}));
    assert_eq!(compiled["warnings"], json!([]));
    assert_eq!(
        visual_clips(&compiled)[0]["source_range"],
        ticks(0, 10 * SECOND)
    );
}

#[test]
fn a_trim_past_the_end_of_a_file_is_told() {
    let told = |spec: &Value| {
        compile_json(&spec.to_string(), &facts().to_string(), &[]).map_or(true, |text| {
            let compiled: Value = serde_json::from_str(&text).expect("JSON");
            compiled["warnings"]
                .as_array()
                .is_some_and(|warnings| !warnings.is_empty())
        })
    };
    let video = |fields: Value| {
        let mut node = json!({"type": "media", "path": "wide.mp4"});
        for (name, value) in fields.as_object().expect("fields") {
            node[name] = value.clone();
        }
        json!({"body": node})
    };
    assert!(
        !told(&video(json!({"trim_end": 9}))),
        "control: inside the file"
    );
    assert!(
        told(&video(json!({"trim_start": 12}))),
        "control: a start past the end"
    );
    let refuses = json!({"duration": 20, "when_short": "error"});
    assert!(
        told(&video(refuses)),
        "control: a file shorter than its node"
    );
    let unsaid = [
        ("a video", video(json!({"trim_end": 20}))),
        (
            "a video that must fill its node",
            video(json!({"duration": 20, "when_short": "error", "trim_end": 20})),
        ),
        (
            "a sound",
            json!({"body": {"type": "color", "duration": 2}, "audio": [
            {"type": "audio", "path": "music.m4a", "trim_start": 69, "trim_end": 100}]}),
        ),
    ]
    .into_iter()
    .filter(|(_, spec)| !told(spec))
    .map(|(name, _)| name)
    .collect::<Vec<_>>();
    assert!(
        unsaid.is_empty(),
        "trimmed past the end of the file without a word: {unsaid:?}"
    );
}

fn unnoticed(cases: &[(&str, &str, Value)]) -> Vec<String> {
    let silent = |field: &str, spec: &Value| match compile_json(
        &spec.to_string(),
        &facts().to_string(),
        &[],
    ) {
        Ok(text) => {
            let compiled: Value = serde_json::from_str(&text).expect("JSON");
            compiled["warnings"].as_array().is_none_or(Vec::is_empty)
        }
        Err(error) => {
            assert!(error.path.contains(field), "another refusal: {error}");
            false
        }
    };
    cases
        .iter()
        .filter(|(_, field, spec)| silent(field, spec))
        .map(|(name, _, _)| (*name).to_owned())
        .collect()
}

fn captioned(captions: &Value, theme: &Value) -> Value {
    let mut spec = json!({"theme": theme, "body": {"type": "captioned_video", "video": "talk.mp4",
        "captions": {"file": "talk.srt"}}});
    let fields = spec["body"]["captions"].as_object_mut().expect("captions");
    fields.extend(captions.as_object().expect("fields").clone());
    spec
}

fn text_of(font_size: u32) -> Value {
    json!({"type": "text", "text": "Hi", "font_size": font_size})
}

fn grid_of_three(gap: u32) -> Value {
    let cells = [1, 2, 3].map(|cell| json!({"type": "media", "path": format!("grid{cell}.mp4")}));
    json!({"body": {"type": "grid", "columns": 3, "gap": gap, "children": cells}})
}

fn picture_with(inset: &Value) -> Value {
    json!({"duration": 1, "body": {"type": "media", "path": "logo.png", "inset": inset}})
}

#[test]
fn a_size_a_gap_or_an_inset_that_does_not_fit_is_refused_or_warned_about() {
    let silent = unnoticed(&[
        (
            "caption 400 px",
            "font_size",
            captioned(&json!({"font_size": 400}), &json!({})),
        ),
        (
            "bold-center caption 250 px",
            "font_size",
            captioned(
                &json!({"font_size": 250, "style": "bold-center"}),
                &json!({}),
            ),
        ),
        (
            "theme caption_size 0.3",
            "theme",
            captioned(&json!({}), &json!({"caption_size": 0.3})),
        ),
        (
            "text 2000 px",
            "font_size",
            json!({"duration": 1, "body": text_of(2000)}),
        ),
        ("grid gap 1000", "gap", grid_of_three(1000)),
        (
            "inset 1000 at both sides",
            "inset",
            picture_with(&json!([0, 1000, 0, 1000])),
        ),
    ]);
    assert!(silent.is_empty(), "changed without a word: {silent:#?}");
}

#[test]
fn control_a_text_too_large_for_the_canvas_is_refused_in_a_box_and_a_gap_below_zero_anywhere() {
    let boxed = json!({"duration": 1, "body": {"type": "box", "children": [text_of(2000)]}});
    let error = compile_error(&boxed);
    assert!(
        error.starts_with("spec.body.children[0].font_size: "),
        "{error}"
    );
    let mut grid = grid_of_three(0);
    grid["body"]["gap"] = json!(-20);
    assert!(compile_error(&grid).starts_with("spec.body.gap: "));
    let fine = [
        (
            "caption 270 px",
            "font_size",
            captioned(&json!({"font_size": 270}), &json!({})),
        ),
        (
            "text 1080 px",
            "font_size",
            json!({"duration": 1, "body": text_of(1080)}),
        ),
        ("grid gap 20", "gap", grid_of_three(20)),
        ("inset 100", "inset", picture_with(&json!(100))),
    ];
    assert_eq!(unnoticed(&fine).len(), fine.len());
}

#[test]
fn a_refused_size_gap_or_inset_is_named_with_its_limit() {
    let bold = json!({"font_size": 250, "style": "bold-center"});
    let cases = [
        (
            captioned(&json!({"font_size": 400}), &json!({})),
            "spec.body.captions.font_size: 400 px is over the 270 px",
        ),
        (
            captioned(&bold, &json!({})),
            "spec.body.captions.font_size: 250 px is over the 200 px",
        ),
        (
            captioned(&json!({}), &json!({"caption_size": 0.3})),
            "spec.theme.caption_size: 324 px is over the 270 px",
        ),
        (
            json!({"duration": 1, "body": text_of(2000)}),
            "spec.body.font_size: 2000 px is over the 1080 px",
        ),
        (
            json!({"duration": 1, "body": {"type": "text", "text": "Hi",
                "fit": {"min": 10, "max": 1500}}}),
            "spec.body.fit.max: 1500 px is over the 1080 px",
        ),
        (
            json!({"duration": 1, "body": {"type": "counter", "start": 0, "end": 9,
                "font_size": 1100}}),
            "spec.body.font_size: 1100 px is over the 1080 px",
        ),
        (grid_of_three(1000), "spec.body.gap: 3 x 1 cells"),
        (
            picture_with(&json!([0, 1000, 0, 1000])),
            "spec.body.inset: it leaves less than a pixel",
        ),
    ];
    for (spec, expected) in cases {
        let error = compile_error(&spec);
        assert!(error.starts_with(expected), "{error}");
    }
}

#[test]
fn every_component_compiles_on_a_small_and_a_tall_canvas() {
    let photo = json!({"type": "media", "path": "slides/01.jpg"});
    let mut bodies = vec![
        json!({"type": "title", "text": "Hi", "subtitle": "There"}),
        json!({"type": "title_card", "text": "Hi", "subtitle": "There"}),
        json!({"type": "lower_third", "text": "Hi", "subtitle": "There"}),
        json!({"type": "end_card", "text": "Hi", "logo": "logo.png"}),
        json!({"type": "logo", "path": "logo.png"}),
        json!({"type": "reframe", "video": "wide.mp4"}),
        json!({"type": "comparison_grid", "gap": 8, "items": [
            {"path": "grid1.mp4", "label": "A"}, {"path": "grid2.mp4", "label": "B"},
            {"path": "grid3.mp4", "label": "C"}]}),
        json!({"type": "alpha2/circle-reveal", "with": {"content": photo}}),
        json!({"type": "alpha2/wipe-reveal", "with": {"content": photo}}),
        json!({"type": "slideshow", "items": ["slides/01.jpg", "slides/02.jpg"]}),
        json!({"type": "counter", "start": 0, "end": 9}),
    ];
    bodies.extend(
        [
            "outline",
            "boxed",
            "bar-bottom",
            "bold-center",
            "bold",
            "karaoke",
            "pop",
        ]
        .map(|style| {
            json!({"type": "captioned_video", "video": "talk.mp4",
                "captions": {"file": "talk.srt", "style": style}})
        }),
    );
    for (width, height) in [(320, 240), (1080, 1920)] {
        for theme in crate::THEMES {
            for body in &bodies {
                compile(
                    &json!({"canvas": {"width": width, "height": height}, "theme": theme,
                    "duration": 3, "body": body}),
                );
            }
        }
    }
}

#[test]
fn a_picture_whose_place_has_no_width_compiles() {
    compile(&json!({"duration": 1, "body": {"type": "box", "children": [
        {"box": {"width": 0, "height": "100px", "border_radius": "10px"},
         "node": {"type": "media", "path": "logo.png"}}]}}));
}

fn node_fields() -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    let shape: Value = serde_json::from_str(include_str!("compose-shape.json")).expect("a shape");
    let definitions = &shape["$defs"];
    definitions["Node"]["oneOf"]
        .as_array()
        .expect("node types")
        .iter()
        .filter_map(|node| {
            let name = node["properties"]["type"]["const"].as_str()?.to_owned();
            let own = match node["$ref"].as_str() {
                Some(target) => {
                    let name = target.rsplit('/').next().expect("a name");
                    &definitions[name]["properties"]
                }
                None => &node["properties"],
            };
            let fields = own.as_object().expect("fields").keys().cloned();
            let exempt = ["type", "id", "kind"];
            Some((
                name,
                fields
                    .filter(|field| !exempt.contains(&field.as_str()))
                    .collect(),
            ))
        })
        .collect()
}

fn placement() -> Value {
    json!({"at": 1, "duration": 1.5, "enter": {"type": "fade", "duration": 0.5},
        "exit": {"type": "fade", "duration": 0.5}, "inset": 40})
}

fn template_fields() -> Value {
    let mut fields = placement();
    fields["version"] = json!(2);
    fields
}

#[expect(clippy::too_many_lines, reason = "a table with a row per node type")]
fn field_rows() -> Vec<(Value, Value)> {
    let photo = json!({"type": "media", "path": "slides/01.jpg"});
    let fade = json!({"type": "fade", "duration": 0.5});
    let red = json!({"type": "color", "color": "#ff0000", "duration": 2});
    let circle = json!([{"shape": "ellipse", "size": [0.5, 0.5]}]);
    let cue = json!([{"start": 0, "end": 2, "text": "Hi there"}]);
    let words =
        json!([{"start": 0, "end": 1, "text": "Hi"}, {"start": 1, "end": 2, "text": "all"}]);
    let blur = json!([{"effect": "gaussian-blur", "radius": 0.02}]);
    let strokes = json!([{"color": {"red": 1, "green": 0, "blue": 0,
        "alpha": 1}, "width": 0.1}]);
    let shadows = json!([{"color": {"red": 0, "green": 0, "blue": 0, "alpha": 1},
        "offset": {"x": 0, "y": 0.1}, "blur": 0.1}]);
    let title = json!({"text": "Other", "subtitle": "More", "fade": 0.5});
    let with = |base: Value, more: Value| {
        let mut base = base;
        base.as_object_mut()
            .expect("a row")
            .extend(more.as_object().expect("fields").clone());
        base
    };
    vec![
        (
            json!({"type": "sequence", "children": [photo, photo]}),
            with(
                json!({"at": 1, "duration": 1.5, "enter": {"type": "fade", "duration": 0.5}, "exit": {"type": "fade", "duration": 0.5}}),
                json!({"children": [red], "transition": {"type": "crossfade",
                "duration": 0.5}}),
            ),
        ),
        (
            json!({"type": "stack", "children": [photo, red]}),
            with(placement(), json!({"children": [red]})),
        ),
        (
            json!({"type": "grid", "columns": 2, "children": [{"type": "media", "path": "grid1.mp4",
                "trim_end": 2}, {"type": "media", "path": "grid2.mp4", "trim_end": 3}]}),
            with(
                placement(),
                json!({"children": [red], "columns": 1, "gap": 10,
                "length": "longest_freeze"}),
            ),
        ),
        (
            json!({"type": "media", "path": "talk.mp4", "trim_end": 4, "speed": 0.8}),
            with(
                placement(),
                json!({"align": "top", "blur": 0.1, "fade_in": 0.5, "fade_out": 0.5,
                "fit": "cover", "frame_interpolation": "mix", "motion_blur": true,
                "muted": true, "opacity": 0.5, "path": "grid1.mp4", "pitch_cents": 100,
                "preserve_pitch": false, "reverse": true, "speed": 2, "trim_end": 2,
                "trim_start": 2, "volume": 0.5,
                "zoom": 2}),
            ),
        ),
        (
            json!({"type": "media", "path": "wide.mp4", "duration": 3}),
            json!({"when_long": "stretch"}),
        ),
        (
            json!({"type": "media", "path": "wide.mp4", "duration": 20}),
            json!({"loop": true, "when_short": "loop",
"speed_points": [{"at": 0, "speed": 1}, {"at": 2, "speed": 2}]}),
        ),
        (
            json!({"type": "text", "text": "Hi", "duration": 3}),
            with(
                placement(),
                json!({"align": "top", "background": "#ff0000", "color": "#ff0000",
                "ellipsis": "...", "fade": 0.5, "fit": {"min": 20}, "font_family": "Serif",
                "font_size": 50, "max_lines": 2, "motion_blur": true, "opacity": 0.5,
                "reveal": {"by": "word"}, "shadows": shadows, "strokes": strokes,
                "style": "label", "text": "Other"}),
            ),
        ),
        (red.clone(), with(placement(), json!({"color": "#00ff00"}))),
        (
            json!({"type": "generator", "duration": 3, "generator": {"effect": "checkerboard"}}),
            with(
                placement(),
                json!({"generator": {"effect": "fractal-noise"}}),
            ),
        ),
        (
            json!({"type": "captions", "cues": cue}),
            json!({"at": 1, "duration": 1, "color": "#ff0000", "cues": words, "file": "talk.srt",
                "font_size": 50, "position": 0.3,
                "speakers": {"Ann": {"color": "#ff0000"}}, "srt": "1", "style": "bold",
                "vtt": "WEBVTT"}),
        ),
        (
            json!({"type": "layout", "duration": 3, "root": {"children": [{"width": {"mode": "constant", "value": 0.5}}]}}),
            with(
                placement(),
                json!({"align": "top", "inputs": {"a": photo},
                "root": {"children": [{"width": {"mode": "constant", "value": 0.4}}]}}),
            ),
        ),
        (
            json!({"type": "audio", "path": "music.m4a", "trim_end": 3}),
            json!({"at": 1, "duration": 1, "duck_under": "voice", "fade_in": 0.5,
                "fade_out": 0.5, "loop": true, "path": "wide.mp4", "trim_end": 1, "trim_start": 1,
                "volume": 0.5}),
        ),
        (
            json!({"type": "music_bed", "path": "beep.m4a"}),
            json!({"at": 1, "duration": 1, "duck_under": "voice", "fade_in": 0.5,
                "fade_out": 0.5, "loop": false, "path": "wide.mp4", "volume": 0.5}),
        ),
        (
            json!({"type": "stack", "enter": fade, "children": [photo, red]}),
            json!({"stagger": 0.5}),
        ),
        (
            json!({"type": "grid", "enter": fade, "children": [photo, red]}),
            json!({"stagger": 0.5}),
        ),
        (
            json!({"type": "audio", "path": "music.m4a", "duck_under": "voice"}),
            json!({"duck_depth_db": -6}),
        ),
        (
            json!({"type": "music_bed", "path": "music.m4a", "duck_under": "voice"}),
            json!({"duck_depth_db": -6}),
        ),
        (
            json!({"type": "captions", "style": "pop", "words": words}),
            json!({"highlight": "#ff0000", "max_chars": 2, "words": [words[0]]}),
        ),
        (
            json!({"type": "raw"}),
            json!({"assets": {"src-a": "wide.mp4"},
                "compositions": [{"id": "echo", "output": "clip", "nodes": [
                    {"id": "clip", "op": {"type": "clip"}}]}],
                "sources": [{"id": "src-dot", "kind": "generated", "generator": {"type": "fill",
                    "paint": {"type": "solid", "color": {"red": 1, "green": 0, "blue": 0,
                    "alpha": 1}}}}],
                "tracks": [{"id": "raw-track", "name": "raw", "kind": "video", "clips": []}]}),
        ),
        (
            json!({"type": "slideshow", "items": ["slides/01.jpg", "slides/02.jpg"]}),
            json!({"at": 1, "fit": "contain", "fit_to": "music.m4a", "items": ["slides/03.jpg"],
                "ken_burns": 1.2, "seconds": 2, "transition": "cut"}),
        ),
        (
            json!({"type": "captioned_video", "video": "talk.mp4", "captions": {"file": "talk.srt"}}),
            json!({"at": 1, "captions": {"cues": cue}, "fit": "contain", "video": "wide.mp4"}),
        ),
        (
            json!({"type": "counter", "start": 0, "end": 9, "duration": 3}),
            with(
                placement(),
                json!({"align": "top", "color": "#ff0000", "count_duration": 1,
                "easing": "ease-in", "end": 8, "font_family": "Serif", "font_size": 50,
                "format": {"prefix": "$"}, "opacity": 0.5, "shadows": shadows, "start": 1,
                "strokes": strokes, "style": "label"}),
            ),
        ),
        (
            json!({"type": "group", "duration": 3, "children": [photo]}),
            with(
                placement(),
                json!({"blend": "multiply", "children": [red], "effects": blur,
                "opacity": 0.5, "transform": {"rotation": 20}}),
            ),
        ),
        (
            json!({"type": "adjustment", "effects": blur}),
            json!({"at": 1, "duration": 1, "blend": "multiply", "opacity": 0.5,
                "effects": [{"effect": "gaussian-blur", "radius": 0.05}]}),
        ),
        (
            json!({"type": "shape", "duration": 3, "shapes": circle, "fill": "#ff0000"}),
            with(
                placement(),
                json!({"fill": "#00ff00", "opacity": 0.5,
                "shapes": [{"shape": "rect", "size": [0.5, 0.5]}],
                "stroke": {"paint": "#00ff00", "width": 0.02}, "trim": {"end": 0.5}}),
            ),
        ),
        (
            json!({"type": "matte", "duration": 3, "content": photo, "by": {"type": "text",
                "text": "Hi"}}),
            json!({"at": 1, "by": red, "content": red, "duration": 1, "inset": 40, "invert": true,
                "use": "luma"}),
        ),
        (
            json!({"type": "mask", "duration": 3, "content": photo, "shapes": circle}),
            json!({"at": 1, "content": red, "duration": 1, "inset": 40,
                "shapes": [{"shape": "rect", "size": [0.5, 0.5]}]}),
        ),
        (
            json!({"type": "box", "duration": 3, "width": "100%", "height": "100%", "children": [
                {"type": "text", "text": "Hi"}]}),
            json!({"at": 1, "background": "#ff0000", "border": {"width": 0.01, "paint": "#ff0000"},
                "children": [{"type": "text", "text": "Other"}], "duration": 1, "inset": 40}),
        ),
        (
            json!({"type": "alpha2/circle-reveal", "with": {"content": photo}}),
            with(template_fields(), json!({"with": {"content": red}})),
        ),
        (
            json!({"type": "alpha2/wipe-reveal", "with": {"content": photo}}),
            with(template_fields(), json!({"with": {"content": red}})),
        ),
        (
            json!({"type": "title", "text": "Hi", "duration": 3}),
            with(placement(), with(title.clone(), json!({"align": "top"}))),
        ),
        (
            json!({"type": "alpha2/title", "with": {"text": "Hi"}, "duration": 3}),
            with(template_fields(), json!({"with": {"text": "Other"}})),
        ),
        (
            json!({"type": "title_card", "text": "Hi", "duration": 3}),
            with(
                placement(),
                with(
                    title.clone(),
                    json!({"align": "top", "background": "#ff0000"}),
                ),
            ),
        ),
        (
            json!({"type": "alpha2/title-card", "with": {"text": "Hi"}, "duration": 3}),
            with(template_fields(), json!({"with": {"text": "Other"}})),
        ),
        (
            json!({"type": "lower_third", "text": "Hi", "duration": 3}),
            with(placement(), title.clone()),
        ),
        (
            json!({"type": "alpha2/lower-third", "with": {"text": "Hi"}, "duration": 3}),
            with(template_fields(), json!({"with": {"text": "Other"}})),
        ),
        (
            json!({"type": "end_card", "text": "Hi", "duration": 3}),
            with(
                placement(),
                with(title, json!({"background": "#ff0000", "logo": "logo.png"})),
            ),
        ),
        (
            json!({"type": "alpha2/end-card", "with": {"text": "Hi"}, "duration": 3}),
            with(template_fields(), json!({"with": {"text": "Other"}})),
        ),
        (
            json!({"type": "logo", "path": "logo.png", "duration": 3}),
            with(
                placement(),
                json!({"corner": "center", "margin": 0.2, "opacity": 0.5,
                "path": "slides/01.jpg", "size": 0.5}),
            ),
        ),
        (
            json!({"type": "alpha2/logo", "with": {"path": "logo.png"}, "duration": 3}),
            with(
                template_fields(),
                json!({"with": {"path": "slides/01.jpg"}}),
            ),
        ),
        (
            json!({"type": "reframe", "video": "wide.mp4"}),
            with(placement(), json!({"blur": 0.2, "video": "grid1.mp4"})),
        ),
        (
            json!({"type": "alpha2/reframe", "with": {"video": "wide.mp4"}}),
            with(template_fields(), json!({"with": {"video": "grid1.mp4"}})),
        ),
        (
            json!({"type": "comparison_grid", "items": [{"path": "grid1.mp4"},
                {"path": "grid2.mp4"}]}),
            with(
                placement(),
                json!({"columns": 1, "gap": 10, "items": [{"path": "grid3.mp4"}],
                "length": "longest_freeze"}),
            ),
        ),
        (
            json!({"type": "alpha2/comparison-grid", "with": {"items": [{"path": "grid1.mp4"}]}}),
            with(
                template_fields(),
                json!({"with": {"items": [{"path": "grid2.mp4"}]}}),
            ),
        ),
    ]
}

fn silent_and_refused_fields() -> (Vec<String>, Vec<String>) {
    let voice = json!({"type": "media", "id": "voice", "path": "talk.mp4"});
    let outcome = |node: &Value| {
        let spec = if node["type"] == "raw" {
            json!({"duration": 40, "body": voice, "overlays": [node]})
        } else {
            json!({"duration": 40, "body": {"type": "stack", "children": [voice, node]}})
        };
        compile_json(&spec.to_string(), &facts().to_string(), &[])
            .map(|text| serde_json::from_str::<Value>(&text).expect("JSON"))
    };
    let (mut silent, mut refused) = (Vec::new(), Vec::new());
    for (base, values) in field_rows() {
        let plain = outcome(&base).unwrap_or_else(|error| panic!("{base}: {error}"));
        for (field, value) in values.as_object().expect("values") {
            let name = format!("{}.{field}", base["type"].as_str().expect("a type"));
            let mut node = base.clone();
            node[field] = value.clone();
            match outcome(&node) {
                Ok(compiled) => {
                    let warnings = compiled["warnings"].as_array().expect("warnings");
                    let changed = ["project", "assets"]
                        .iter()
                        .any(|part| compiled[part] != plain[part]);
                    let told = warnings.iter().any(|told| {
                        let told = told.as_str().expect("text");
                        told.starts_with(&format!("spec.body.children[1].{field}:"))
                    });
                    if !changed && !told {
                        silent.push(name);
                    }
                }
                Err(error) => {
                    let one_of_the_texts = "captions take exactly one of";
                    let at = format!("spec.body.children[1].{field}");
                    assert!(
                        error.path.starts_with(&at) || error.message.starts_with(one_of_the_texts),
                        "{name}: {error}"
                    );
                    refused.push(name);
                }
            }
        }
    }
    (silent, refused)
}

#[test]
fn every_field_of_a_node_changes_the_project_or_is_told() {
    let mut rows = std::collections::BTreeMap::<_, std::collections::BTreeSet<_>>::new();
    for (base, values) in field_rows() {
        rows.entry(base["type"].as_str().expect("a type").to_owned())
            .or_default()
            .extend(values.as_object().expect("values").keys().cloned());
    }
    for (name, fields) in node_fields() {
        assert_eq!(rows.get(&name), Some(&fields), "{name}");
    }
    let (silent, refused) = silent_and_refused_fields();
    assert!(
        silent.is_empty(),
        "changed nothing without a word: {silent:#?}"
    );
    let refused: Vec<_> = refused
        .iter()
        .filter(|name| !name.ends_with(".version"))
        .collect();
    let expected = [
        "captions.file",
        "captions.srt",
        "captions.vtt",
        "layout.inputs",
    ];
    assert_eq!(refused, expected);
}

#[test]
fn a_video_field_on_a_still_is_told() {
    let fields = json!({"trim_start": 1, "trim_end": 2, "speed": 2,
        "speed_points": [{"at": 0, "speed": 1}, {"at": 2, "speed": 2}], "preserve_pitch": false,
        "pitch_cents": 100, "loop": true, "reverse": true, "frame_interpolation": "mix",
        "when_short": "loop", "when_long": "stretch", "volume": 0.5});
    let mut node = json!({"type": "media", "path": "logo.png", "duration": 2, "muted": true});
    node.as_object_mut()
        .expect("a node")
        .extend(fields.as_object().expect("fields").clone());
    let warnings = compile(&json!({"body": node}))["warnings"].clone();
    let mut told: Vec<_> = warnings
        .as_array()
        .expect("warnings")
        .iter()
        .map(|warning| {
            warning
                .as_str()
                .expect("text")
                .split(':')
                .next()
                .expect("a path")
        })
        .collect();
    told.sort_unstable();
    let expected: Vec<_> = fields
        .as_object()
        .expect("fields")
        .keys()
        .map(|field| format!("spec.body.{field}"))
        .collect();
    assert_eq!(told, expected);
}

#[test]
fn a_gradient_field_of_another_kind_is_refused() {
    for (kind, field, value) in [
        ("linear", "center", json!([0.5, 0.5])),
        ("linear", "radius", json!(0.5)),
        ("radial", "angle", json!(90)),
        ("conic", "radius", json!(0.5)),
    ] {
        let mut gradient = json!({"stops": ["#000000", "#ffffff"]});
        gradient[field] = value;
        let error = compile_error(&json!({"duration": 1, "body": {"type": "shape",
            "shapes": [{"shape": "ellipse", "size": [0.5, 0.5]}], "fill": {kind: gradient}}}));
        let at = format!("spec.body.fill.{kind}.{field}: ");
        assert!(error.starts_with(&at), "{error}");
    }
}

#[test]
fn a_field_that_needs_another_is_refused_without_it() {
    let cue = json!([{"start": 0, "end": 2, "text": "Hi there"}]);
    for (body, at) in [
        (
            json!({"type": "captions", "cues": cue, "max_chars": 9}),
            "spec.body.max_chars",
        ),
        (
            json!({"type": "captions", "cues": cue, "highlight": "#ff0000"}),
            "spec.body.highlight",
        ),
        (
            json!({"type": "slideshow", "items": ["slides/01.jpg"], "seconds": 2,
                "fit_to": "music.m4a"}),
            "spec.body.fit_to",
        ),
        (
            json!({"type": "stack", "stagger": 0.5, "children": [
                {"type": "color", "color": "#000000", "duration": 1}]}),
            "spec.body.stagger",
        ),
    ] {
        let error = compile_error(&json!({ "body": body }));
        assert!(error.starts_with(&format!("{at}: ")), "{error}");
    }
    let error = compile_error(
        &json!({"duration": 1, "body": {"type": "color", "color": "#000000"},
        "audio": [{"type": "music_bed", "path": "music.m4a", "duck_depth_db": -6}]}),
    );
    assert!(
        error.starts_with("spec.audio[0].duck_depth_db: "),
        "{error}"
    );
}

fn labeled_grid(labels: Option<[&str; 2]>) -> Value {
    let cell = |index: usize| {
        let mut cell = json!({"type": "media", "path": format!("grid{}.mp4", index + 1)});
        if let Some(labels) = labels {
            cell["label"] = json!(labels[index]);
        }
        cell
    };
    json!({"body": {"type": "grid", "columns": 2, "children": [cell(0), cell(1)]}})
}

#[test]
fn a_label_on_a_media_node_is_drawn_warned_about_or_refused() {
    let compiled = |spec: &Value| compile_json(&spec.to_string(), &facts().to_string(), &[]);
    let plain = compiled(&labeled_grid(None)).expect("compiles");
    if let Ok(labeled) = compiled(&labeled_grid(Some(["Before", "After"]))) {
        assert_ne!(labeled, plain, "the labels changed nothing");
    }
}

#[test]
fn control_a_label_of_a_comparison_grid_is_drawn() {
    let compiled = compile(&json!({"body": {"type": "comparison_grid", "items": [
        {"path": "grid1.mp4", "label": "Before"}, {"path": "grid2.mp4"}]}}));
    assert!(compiled.to_string().contains("Before"), "{compiled}");
}

#[test]
fn a_wrong_color_is_answered_with_the_forms_a_color_takes() {
    let forms = "write #rgb, #rgba, #rrggbb, or #rrggbbaa";
    let mut wrong = Vec::new();
    for (body, expected) in [
        (
            json!({"type": "text", "text": "Hi", "color": "red"}),
            format!("spec.body.color: invalid color \"red\": {forms}"),
        ),
        (
            json!({"type": "color", "color": "#ff00a"}),
            format!("spec.body.color: invalid color \"#ff00a\": {forms}"),
        ),
        (
            json!({"type": "shape", "shapes": [{"shape": "ellipse"}],
                "fill": {"linear": {"stops": ["#fff", "#00"]}}}),
            format!("spec.body.fill.linear.stops[1]: invalid color \"#00\": {forms}"),
        ),
    ] {
        let error = compile_error(&json!({"duration": 1, "body": body}));
        if error != expected {
            wrong.push((error, expected));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn control_a_wrong_theme_color_is_answered_with_the_forms_a_color_takes() {
    let spec =
        json!({"theme": {"text": "red"}, "duration": 1, "body": {"type": "text", "text": "Hi"}});
    assert_eq!(
        compile_error(&spec),
        "spec.theme.text: invalid color \"red\": write #rgb, #rgba, #rrggbb, or #rrggbbaa"
    );
}

fn error_place(spec: &Value) -> String {
    compile_json(&spec.to_string(), &facts().to_string(), &[])
        .expect_err("an error")
        .path
}

fn child_error_place(child: &Value) -> String {
    error_place(&json!({"duration": 1, "body": {"type": "box", "children": [child]}}))
}

#[test]
fn an_error_in_a_placed_box_child_names_its_node() {
    let mut wrong = Vec::new();
    for (node, expected) in [
        (
            json!({"type": "text", "text": "Hi", "opacity": 2}),
            "spec.body.children[0].node.opacity",
        ),
        (
            json!({"type": "text", "text": "Hi", "colour": "#fff"}),
            "spec.body.children[0].node.colour",
        ),
        (
            json!({"type": "text", "text": ""}),
            "spec.body.children[0].node.text",
        ),
        (
            json!({"type": "stack", "children": [{"type": "text", "text": "Hi", "opacity": 2}]}),
            "spec.body.children[0].node.children[0].opacity",
        ),
    ] {
        let place = child_error_place(&json!({"box": {"flex_grow": 1}, "node": node}));
        if place != expected {
            wrong.push((place, expected));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_error_in_the_easing_of_a_ramp_names_the_easing() {
    let ease = json!({"type": "spring", "stiffness": "x", "damping": 1});
    let place = error_place(&json!({"duration": 1, "body": {"type": "group",
        "children": [{"type": "text", "text": "Hi"}],
        "opacity": {"from": 0, "to": 1, "ease": ease}}}));
    assert_eq!(place, "spec.body.opacity.ease.stiffness");
}

#[test]
fn control_an_error_in_a_plain_box_child_names_the_child() {
    let text = json!({"type": "text", "text": "Hi", "opacity": 2});
    assert_eq!(child_error_place(&text), "spec.body.children[0].opacity");
    let text = json!({"type": "text", "text": "Hi", "colour": "#fff"});
    assert_eq!(child_error_place(&text), "spec.body.children[0].colour");
}

#[test]
fn no_refusal_names_a_rust_type() {
    let wrong = [
        json!(true),
        json!(7),
        json!("?"),
        json!([true]),
        json!({"?": 1}),
    ];
    let mut named = std::collections::BTreeSet::new();
    for (base, values) in field_rows() {
        for field in values.as_object().expect("values").keys() {
            for value in &wrong {
                let mut node = base.clone();
                node[field] = value.clone();
                let spec = json!({"duration": 2, "body": {"type": "stack", "children": [node]}});
                if let Err(error) = compile_json(&spec.to_string(), &facts().to_string(), &[])
                    && ["tagged enum", "did not match", "expected struct"]
                        .iter()
                        .any(|words| error.message.contains(words))
                {
                    named.insert(error.to_string());
                }
            }
        }
    }
    assert!(named.is_empty(), "{named:#?}");
}

#[test]
fn a_value_no_form_takes_is_answered_with_the_forms() {
    let text = |field: &str, value: Value| {
        let mut node = json!({"type": "text", "text": "Hi"});
        node[field] = value;
        json!({"duration": 1, "body": node})
    };
    for (spec, expected) in [
        (
            text("color", json!(7)),
            "spec.body.color: expected a color: CSS hex, a color object or a theme color, \
             not a number",
        ),
        (
            text("color", json!({"$theme": "txt"})),
            "spec.body.color.$theme: unknown variant `txt`",
        ),
        (
            text("font_size", json!("5")),
            "spec.body.font_size: expected pixels or a theme length, not a string",
        ),
        (
            text("ellipsis", json!(3)),
            "spec.body.ellipsis: expected true, false or a text, not a number",
        ),
        (
            json!({"duration": 1, "body": {"type": "shape", "shapes": [{"shape": "ellipse"}],
                "fill": 3}}),
            "spec.body.fill: expected a paint: CSS hex, a color object, a theme color or a \
             gradient, not a number",
        ),
        (
            json!({"duration": 1, "body": {"type": "shape", "shapes": [{"shape": "ellipse"}],
                "fill": {"radial": {"stops": ["#fff", {"color": "#fff", "ofset": 1}]}}}}),
            "spec.body.fill.radial.stops[1].ofset: unknown field `ofset`",
        ),
        (
            json!({"duration": 1, "body": {"type": "box", "border": {"width": true,
                "paint": "#fff"}, "children": []}}),
            "spec.body.border.width: expected a fraction of the picture's shorter side or \
             \"<n>px\", not a boolean",
        ),
    ] {
        let error = compile_error(&spec);
        assert!(error.starts_with(expected), "{error}");
    }
}

fn boxed_error_place(body: &Value) -> String {
    let spec = json!({"duration": 1, "body": body});
    compile_json(&spec.to_string(), &facts().to_string(), &[])
        .expect_err("an error")
        .path
}

#[test]
fn an_error_in_a_box_field_names_the_box_or_the_item_that_has_it() {
    let text = json!({"type": "text", "text": "Hi"});
    let change = json!({"from": 0, "to": 1, "ease": "nope"});
    let second =
        |item: Value| json!({"type": "box", "children": [text, {"box": item, "node": text}]});
    let mut wrong = Vec::new();
    for (body, expected) in [
        (
            json!({"type": "box", "gap": change, "children": [text, text]}),
            "spec.body.gap",
        ),
        (
            second(json!({"flex_grow": change})),
            "spec.body.children[1].box.flex_grow",
        ),
        (
            second(json!({"flex_grow": "x"})),
            "spec.body.children[1].box.flex_grow",
        ),
        (
            second(json!({"flex_grow": -1})),
            "spec.body.children[1].box.flex_grow",
        ),
        (
            json!({"type": "box", "children": [text,
                {"type": "box", "padding": "x", "children": [text]}]}),
            "spec.body.children[1].padding",
        ),
    ] {
        let place = boxed_error_place(&body);
        if !place.starts_with(expected) {
            wrong.push((place, expected));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn control_a_layout_field_and_a_refused_item_field_are_named_where_they_are() {
    let constant = |value: Value| json!({"mode": "constant", "value": value});
    let layout = |fields: Value| {
        let mut second = json!({"text": constant(json!("Hi"))});
        second
            .as_object_mut()
            .expect("a box")
            .extend(fields.as_object().expect("fields").clone());
        json!({"type": "layout", "root": {"children": [{"text": constant(json!("Hi"))}, second]}})
    };
    assert_eq!(
        boxed_error_place(&layout(json!({"flex_grow": constant(json!("x"))}))),
        "spec.body.root.children[1].flex_grow"
    );
    let text = json!({"type": "text", "text": "Hi"});
    let refused = json!({"type": "box", "children": [text,
        {"box": {"position": "absolute"}, "node": text}]});
    assert_eq!(
        boxed_error_place(&refused),
        "spec.body.children[1].box.position"
    );
}

#[test]
fn a_box_field_is_refused_with_its_problem_alone() {
    let text = json!({"type": "text", "text": "Hi"});
    let boxed = |item: Value, node: Value| json!({"type": "box", "children": [text, {"box": item, "node": node}]});
    let nested = json!({"type": "box", "gap": -1, "children": [text, text]});
    let keys = json!({"keys": [{"t": 0, "v": 0}, {"t": 1, "v": -1}]});
    for (body, expected) in [
        (
            boxed(json!({"flex_grow": -1}), text.clone()),
            "spec.body.children[1].box.flex_grow: has a value out of range",
        ),
        (
            boxed(json!({"flex_grow": keys}), text.clone()),
            "spec.body.children[1].box.flex_grow: has a value out of range",
        ),
        (
            boxed(json!({"flex_grow": {"from": 0}}), text.clone()),
            "spec.body.children[1].box.flex_grow: missing field `to`",
        ),
        (
            boxed(json!({"grid_row": "1 / 3"}), text.clone()),
            "spec.body.children[1].box.grid_row: sets grid_row, a grid item field, in a flex container",
        ),
        (
            boxed(json!({"flex_grow": 1}), nested),
            "spec.body.children[1].node.gap: has a value out of range",
        ),
        (
            json!({"type": "box", "border": {"width": -1, "paint": "#fff"}, "children": [text]}),
            "spec.body.border: has a value out of range",
        ),
        (
            json!({"type": "box", "children": vec![text.clone(); 300]}),
            "spec.body.children: ",
        ),
    ] {
        let error = compile_error(&json!({"duration": 1, "body": body}));
        assert!(error.starts_with(expected), "{error}");
    }
}

const REGULAR: &[u8] = include_bytes!("../../../tests/fonts/Alpha2FixtureStyles.ttf");
const BOLD: &[u8] = include_bytes!("../../../tests/fonts/Alpha2FixtureStylesBold.ttf");
const SANS: &[u8] = include_bytes!("../../../tests/fonts/Alpha2Fixture.ttf");

fn collection(fonts: &[&[u8]]) -> std::sync::Arc<[u8]> {
    let word = |value: usize| u32::try_from(value).expect("fits").to_be_bytes();
    let mut file = [b"ttcf".as_slice(), &[0, 1, 0, 0], &word(fonts.len())].concat();
    let mut start = file.len() + 4 * fonts.len();
    let mut faces = Vec::new();
    for font in fonts {
        let mut font = font.to_vec();
        font.resize(font.len().next_multiple_of(4), 0);
        for table in 0..usize::from(u16::from_be_bytes([font[4], font[5]])) {
            let at = 12 + 16 * table + 8;
            let offset = u32::from_be_bytes(font[at..at + 4].try_into().expect("four bytes"));
            font[at..at + 4].copy_from_slice(&word(offset as usize + start));
        }
        file.extend(word(start));
        start += font.len();
        faces.extend(font);
    }
    file.extend(faces);
    file.into()
}

fn picture_left_of(text: &Value, weight: u16, fonts: &[std::sync::Arc<[u8]>]) -> f64 {
    let spec = json!({
        "canvas": {"width": 1920, "height": 1080},
        "duration": 1,
        "body": {"type": "box", "flex_direction": "row", "font_weight": weight, "children": [
            text,
            {"box": {"width": "200px", "height": "200px", "flex_shrink": 0},
             "node": {"type": "media", "path": "logo.png"}},
        ]},
    });
    let compiled =
        compile_json(&spec.to_string(), &facts().to_string(), &faces(fonts)).expect("compiles");
    let compiled: Value = serde_json::from_str(&compiled).expect("JSON");
    let sources = compiled["project"]["sources"].as_array().expect("sources");
    let logo = sources
        .iter()
        .find(|source| source["locator"] == "logo.png")
        .expect("the picture's source");
    let clips = visual_clips(&compiled);
    let picture = clips
        .iter()
        .find(|clip| clip["source_id"] == logo["id"])
        .expect("the picture");
    let center = picture["visual"]["position"]["value"]["x"]
        .as_f64()
        .expect("a place");
    center * 1920.0 - 100.0
}

fn files(fonts: &[&[u8]]) -> Vec<std::sync::Arc<[u8]>> {
    fonts
        .iter()
        .map(|font| std::sync::Arc::from(*font))
        .collect()
}

#[test]
fn a_picture_beside_bold_text_is_placed_for_the_bold_face_of_a_collection() {
    let text = json!({"type": "text", "text": "TITLE", "font_size": 100});
    let expected = picture_left_of(&text, 700, &files(&[REGULAR, BOLD]));
    let placed = picture_left_of(&text, 700, &[collection(&[REGULAR, BOLD])]);
    assert!((placed - expected).abs() < 0.5, "{placed} for {expected}");
}

#[test]
fn a_picture_beside_text_is_placed_for_the_family_of_a_collection_it_names() {
    let text = json!({"type": "text", "text": "TITLE", "font_size": 100,
        "font_family": "Alpha2 Fixture Styles"});
    let expected = picture_left_of(&text, 400, &files(&[SANS, REGULAR]));
    let placed = picture_left_of(&text, 400, &[collection(&[SANS, REGULAR])]);
    assert!((placed - expected).abs() < 0.5, "{placed} for {expected}");
}

#[test]
fn control_a_picture_beside_text_in_the_first_face_of_a_collection_is_placed_for_it() {
    let text = json!({"type": "text", "text": "TITLE", "font_size": 100});
    let regular = picture_left_of(&text, 400, &files(&[REGULAR, BOLD]));
    let bold = picture_left_of(&text, 700, &files(&[REGULAR, BOLD]));
    assert!(bold - regular > 10.0, "{bold} and {regular}");
    let placed = picture_left_of(&text, 400, &[collection(&[REGULAR, BOLD])]);
    assert!((placed - regular).abs() < 0.5, "{placed} for {regular}");
}

#[test]
fn a_file_without_a_font_is_refused_at_the_fonts() {
    let error = crate::font_faces([std::sync::Arc::from(&b"wOF2...."[..])]).expect_err("no font");
    assert_eq!(error.path, "fonts");
}

#[test]
fn a_long_name_gives_a_project_id_that_a_document_takes() {
    let mut spec = slideshow();
    spec["name"] = json!(format!("{} b", "\u{e9}".repeat(127) + "a"));
    let project = compile(&spec)["project"].clone();
    assert_eq!(project["id"], json!("\u{e9}".repeat(127) + "a"));
    alpha2_model::Project::from_json(&project.to_string()).expect("the project loads");
}

#[test]
#[ignore = "a measurement"]
fn a_moving_bar_beside_a_picture_costs_a_layout_per_frame() {
    let spec = |seconds: i64, texts: usize, moving: bool| {
        let width = if moving {
            json!({"mode": "keyframes", "keyframes": [
                {"time": 0, "value": "0px", "interpolation": {"type": "linear"}},
                {"time": seconds * SECOND, "value": "400px", "interpolation": {"type": "linear"}}]})
        } else {
            json!("200px")
        };
        let mut children = vec![
            json!({"box": {"width": "400px", "height": "20px", "flex_shrink": 0},
                   "node": {"type": "box", "children": [{"box": {"width": width, "height": "20px"},
                            "node": {"type": "color", "color": "#ff0000"}}]}}),
            json!({"box": {"width": "300px", "height": "300px", "flex_shrink": 0},
                   "node": {"type": "media", "path": "logo.png"}}),
        ];
        children.extend((0..texts).map(|index| {
            json!({"box": {"width": "600px", "flex_shrink": 0}, "node": {"type": "text",
                   "text": format!("Line {index} of the card, long enough to wrap in its box")}})
        }));
        json!({"duration": seconds,
               "body": {"type": "box", "flex_direction": "column", "children": children}})
    };
    for (seconds, texts) in [(30, 1), (30, 5), (30, 20), (120, 5), (600, 5)] {
        let took = |moving: bool| {
            let spec = spec(seconds, texts, moving);
            let started = std::time::Instant::now();
            compile_with_font(&spec).expect("compiles");
            started.elapsed()
        };
        let (still, moving) = (took(false), took(true));
        eprintln!("{seconds} s, {texts} texts: still {still:?}, moving {moving:?}");
    }
}
