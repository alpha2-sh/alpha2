//! Text animators rendered end to end.

use super::captions_and_text::text_project;
use super::*;

fn builtin_renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins compile");
    renderer
}

fn fixture_texts() -> crate::TextTextures {
    let mut texts = crate::TextTextures::new();
    texts
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    texts
}

/// A caption track with one project-long cue of `text` (JSON string or runs) in `style`.
fn caption_track(style: &str, text: &str) -> String {
    format!(
        r#", {{ "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {{
            "style": {style},
            "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }}, "text": {text} }} ] }} }}"#
    )
}

fn gpu_frame(
    renderer: &Renderer,
    texts: &mut crate::TextTextures,
    project: &crate::EngineProject,
    ticks: i64,
) -> Vec<u8> {
    let size = RenderSize::new(160, 90).expect("size");
    let frame = project.evaluate(MediaTime(ticks)).expect("frame");
    texts.prepare(renderer, &frame, size).expect("text");
    let output = renderer
        .render_frame(
            size,
            &frame,
            &crate::FramesWithText::new(&CaptionFrames(texts), texts),
        )
        .expect("frame renders");
    read_rgba8(renderer, &output.texture.expect("complete"))
}

/// Two timed words, each half a second; the said word turns red.
const KARAOKE: &str = r##"{ "font_size": 0.2, "position": { "x": 0.5, "y": 0.5 }, "anchor": { "x": 0.5, "y": 0.5 },
    "animators": [ { "selector": { "type": "timing", "state": "active" },
                     "properties": { "fill": { "mode": "constant", "value": "#ff0000" } } } ] }"##;
const KARAOKE_RUNS: &str = r#"[ { "text": "one ", "time": { "start": 0, "end": 60000 } },
                                 { "text": "two", "time": { "start": 60000, "end": 120000 } } ]"#;

fn red_centre(pixels: &[u8]) -> Option<f64> {
    let columns = pixels
        .chunks(4)
        .enumerate()
        .filter(|(_, pixel)| pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60)
        .map(|(index, _)| index % 160)
        .collect::<Vec<_>>();
    #[allow(clippy::cast_precision_loss)]
    (!columns.is_empty()).then(|| columns.iter().sum::<usize>() as f64 / columns.len() as f64)
}

#[test]
fn a_karaoke_cue_highlights_its_active_word() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let mut texts = fixture_texts();
    let project = text_project("", "", &caption_track(KARAOKE, KARAOKE_RUNS));
    let first = red_centre(&gpu_frame(&renderer, &mut texts, &project, 30_000)).expect("red");
    let second = red_centre(&gpu_frame(&renderer, &mut texts, &project, 90_000)).expect("red");
    assert!(first < 80.0 && second > 80.0, "{first} then {second}");
    assert_eq!(
        red_centre(&gpu_frame(&renderer, &mut texts, &project, 150_000)),
        None
    );
    let before = red_centre(&gpu_frame(&renderer, &mut texts, &project, 59_999)).expect("red");
    let after = red_centre(&gpu_frame(&renderer, &mut texts, &project, 60_000)).expect("red");
    assert!(before < 80.0 && after > 80.0, "{before} then {after}");
}

/// A title whose characters rise into place over the first second, then hold.
const RISE: &str = r##"{ "font_size": 0.2, "position": { "x": 0.5, "y": 0.5 }, "anchor": { "x": 0.5, "y": 0.5 },
    "strokes": [ { "color": "#000000", "width": 0.08 } ],
    "animators": [ { "selector": { "type": "range", "shape": "ramp_up",
                                   "offset": { "mode": "keyframes", "keyframes": [
                                       { "time": 0, "value": -100, "interpolation": { "type": "linear" } },
                                       { "time": 120000, "value": 100, "interpolation": { "type": "hold" } } ] } },
                     "properties": { "offset": { "mode": "constant", "value": { "x": 0, "y": 0.6 } },
                                     "opacity": { "mode": "constant", "value": 0 },
                                     "scale": { "mode": "constant", "value": { "x": 1.6, "y": 1.6 } } } } ] }"##;

#[test]
fn a_settled_animation_hits_the_result_cache() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let mut texts = fixture_texts();
    let project = text_project("", "", &caption_track(RISE, r#""Rise""#));
    let size = RenderSize::new(160, 90).expect("size");
    let key_at = |texts: &mut crate::TextTextures, ticks: i64| {
        let frame = project.evaluate(MediaTime(ticks)).expect("frame");
        texts.prepare(&renderer, &frame, size).expect("text");
        let caption = &frame.captions[0];
        texts
            .get(alpha2_layout::animated_text_key(
                caption.text,
                caption.style,
                crate::text::picture(size),
                caption.local_time,
            ))
            .expect("prepared")
            .cache_key
    };
    // Once settled, every frame is one picture that the result cache finds again.
    let moving = [key_at(&mut texts, 30_000), key_at(&mut texts, 60_000)];
    assert_ne!(moving[0], moving[1]);
    let settled = [key_at(&mut texts, 150_000), key_at(&mut texts, 200_000)];
    assert_eq!(settled[0], settled[1]);
    assert_ne!(settled[0], moving[1]);
    // Settled, the text draws as the same style without animators.
    let still = text_project(
        "",
        "",
        &caption_track(
            r##"{ "font_size": 0.2, "position": { "x": 0.5, "y": 0.5 }, "anchor": { "x": 0.5, "y": 0.5 },
                  "strokes": [ { "color": "#000000", "width": 0.08 } ] }"##,
            r#""Rise""#,
        ),
    );
    assert_eq!(
        gpu_frame(&renderer, &mut texts, &project, 200_000),
        gpu_frame(&renderer, &mut fixture_texts(), &still, 200_000)
    );
}

#[test]
fn a_settled_text_is_prepared_once() {
    const FADE: &str = r#"{ "font_size": 0.2, "position": { "x": 0.5, "y": 0.5 },
        "animators": [ { "selector": { "type": "timing", "state": "upcoming", "ramp": 12000 },
                         "properties": { "opacity": { "mode": "constant", "value": 0 } } } ] }"#;
    const RUNS: &str = r#"[ { "text": "one ", "time": { "start": 24000, "end": 48000 } },
                            { "text": "two", "time": { "start": 48000, "end": 96000 } } ]"#;
    const WIGGLE: &str = r#"{ "font_size": 0.2, "position": { "x": 0.5, "y": 0.5 },
        "animators": [ { "selector": { "type": "wiggly" },
                         "properties": { "opacity": { "mode": "constant", "value": 0 } } } ] }"#;
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(160, 90).expect("size");
    let prepared = |style: &str, runs: &str, times: &[i64]| {
        let project = text_project("", "", &caption_track(style, runs));
        let mut texts = fixture_texts();
        for time in times {
            let frame = project.evaluate(MediaTime(*time)).expect("frame");
            texts.prepare(&renderer, &frame, size).expect("text");
        }
        texts.held_texts()
    };
    assert_eq!(prepared(RISE, r#""Rise""#, &[130_000, 150_000, 200_000]), 1);
    assert_eq!(prepared(FADE, RUNS, &[108_000, 150_000, 200_000]), 1);
    assert_eq!(prepared(FADE, RUNS, &[0, 8_000, 23_999]), 1);
    assert_eq!(prepared(FADE, RUNS, &[0, 26_000, 30_000, 107_000]), 4);
    assert_eq!(prepared(WIGGLE, r#""Rise""#, &[130_000, 150_000]), 2);
}

#[test]
fn animated_text_draws_the_same_on_the_cpu() {
    let _lock = gpu_test_lock();
    let project = text_project("", "", &caption_track(RISE, r#""Rise""#));
    let size = RenderSize::new(160, 90).expect("size");
    let gpu = gpu_frame(&builtin_renderer(), &mut fixture_texts(), &project, 45_000);
    let cpu_renderer = alpha2_render::CpuRenderer::new(2);
    let mut texts = fixture_texts();
    let frame = project.evaluate(MediaTime(45_000)).expect("frame");
    texts.prepare(&cpu_renderer, &frame, size).expect("text");
    let cpu = cpu_renderer
        .render_frame(size, &frame, &CaptionFrames(&texts))
        .expect("frame renders")
        .texture
        .expect("complete")
        .read_rgba8();
    let largest = gpu
        .iter()
        .zip(&cpu)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(largest <= 2, "CPU and GPU differ by up to {largest}");
}

#[test]
fn text_animator_frames_golden() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let mut texts = fixture_texts();
    let project = text_project("", "", &caption_track(RISE, r#""Rise""#));
    let frames =
        [0, 40_000, 80_000, 120_000].map(|ticks| gpu_frame(&renderer, &mut texts, &project, ticks));
    let strip = (0..90)
        .flat_map(|row| {
            frames
                .iter()
                .flat_map(move |pixels| pixels[row * 640..(row + 1) * 640].iter().copied())
        })
        .collect::<Vec<_>>();
    assert_golden("text_animators", (640, 90), &strip, 2);
}

/// Three timed words; the said word pops to 1.5 about its baseline and pushes the others.
const PUSH: &str = r##"{ "font_size": 0.16, "position": { "x": 0.5, "y": 0.5 }, "anchor": { "x": 0.5, "y": 0.5 },
    "max_width": 0.95, "align": "center", "strokes": [ { "color": "#000000", "width": 0.08 } ],
    "animator_grouping": "word", "animator_pivot": { "x": 0.5, "y": 0.8 },
    "animators": [ { "selector": { "type": "timing", "state": "active", "ramp": 12000 },
                     "properties": { "scale": { "mode": "constant", "value": { "x": 1.5, "y": 1.5 } },
                                     "fill": { "mode": "constant", "value": "#ffd040" },
                                     "advance_follows_scale": true } } ] }"##;
const PUSH_RUNS: &str = r#"[ { "text": "one ", "time": { "start": 0, "end": 60000 } },
                              { "text": "two ", "time": { "start": 60000, "end": 120000 } },
                              { "text": "three", "time": { "start": 120000, "end": 180000 } } ]"#;

#[test]
fn a_pushed_word_draws_the_same_on_the_cpu() {
    let _lock = gpu_test_lock();
    let project = text_project("", "", &caption_track(PUSH, PUSH_RUNS));
    let size = RenderSize::new(160, 90).expect("size");
    let gpu = gpu_frame(&builtin_renderer(), &mut fixture_texts(), &project, 90_000);
    let cpu_renderer = alpha2_render::CpuRenderer::new(2);
    let mut texts = fixture_texts();
    let frame = project.evaluate(MediaTime(90_000)).expect("frame");
    texts.prepare(&cpu_renderer, &frame, size).expect("text");
    let cpu = cpu_renderer
        .render_frame(size, &frame, &CaptionFrames(&texts))
        .expect("frame renders")
        .texture
        .expect("complete")
        .read_rgba8();
    let largest = gpu
        .iter()
        .zip(&cpu)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(largest <= 2, "CPU and GPU differ by up to {largest}");
}

#[test]
fn text_animator_push_golden() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let mut texts = fixture_texts();
    let project = text_project("", "", &caption_track(PUSH, PUSH_RUNS));
    let frames =
        [30_000, 66_000, 150_000].map(|ticks| gpu_frame(&renderer, &mut texts, &project, ticks));
    let strip = (0..90)
        .flat_map(|row| {
            frames
                .iter()
                .flat_map(move |pixels| pixels[row * 640..(row + 1) * 640].iter().copied())
        })
        .collect::<Vec<_>>();
    assert_golden("text_animator_push", (480, 90), &strip, 2);
}

/// A line wiped in left to right over the first second, a blue shadow under it.
const REVEAL: &str = r##"{ "font_size": 0.2, "position": { "x": 0.5, "y": 0.5 }, "anchor": { "x": 0.5, "y": 0.5 },
    "shadows": [ { "color": "#0000ff", "offset": { "x": 0.08, "y": 0.08 }, "blur": 0 } ],
    "animator_grouping": "all",
    "animators": [ { "selector": { "type": "range" },
                     "properties": { "reveal": {
                         "progress": { "mode": "keyframes", "keyframes": [
                             { "time": 0, "value": 0, "interpolation": { "type": "linear" } },
                             { "time": 120000, "value": 1, "interpolation": { "type": "hold" } } ] },
                         "feather": { "mode": "constant", "value": 0.1 } } } } ] }"##;

fn blue_right(pixels: &[u8]) -> Option<usize> {
    pixels
        .chunks(4)
        .enumerate()
        .filter(|(_, pixel)| pixel[2] > 150 && pixel[0] < 60 && pixel[1] < 60)
        .map(|(index, _)| index % 160)
        .max()
}

#[test]
fn a_revealed_text_casts_its_shadow_from_the_revealed_glyphs() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let mut texts = fixture_texts();
    let project = text_project("", "", &caption_track(REVEAL, r#""Wiped""#));
    let half = blue_right(&gpu_frame(&renderer, &mut texts, &project, 60_000)).expect("shadow");
    let whole = blue_right(&gpu_frame(&renderer, &mut texts, &project, 150_000)).expect("shadow");
    assert!(
        half + 20 < whole,
        "the hidden half casts nothing: {half} vs {whole}"
    );
    assert_eq!(
        blue_right(&gpu_frame(&renderer, &mut texts, &project, 0)),
        None,
        "nothing shows at progress 0"
    );
}

#[test]
fn revealed_text_draws_the_same_on_the_cpu() {
    let _lock = gpu_test_lock();
    let project = text_project("", "", &caption_track(REVEAL, r#""Wiped""#));
    let size = RenderSize::new(160, 90).expect("size");
    let gpu = gpu_frame(&builtin_renderer(), &mut fixture_texts(), &project, 70_000);
    let cpu_renderer = alpha2_render::CpuRenderer::new(2);
    let mut texts = fixture_texts();
    let frame = project.evaluate(MediaTime(70_000)).expect("frame");
    texts.prepare(&cpu_renderer, &frame, size).expect("text");
    let cpu = cpu_renderer
        .render_frame(size, &frame, &CaptionFrames(&texts))
        .expect("frame renders")
        .texture
        .expect("complete")
        .read_rgba8();
    let largest = gpu
        .iter()
        .zip(&cpu)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(largest <= 2, "CPU and GPU differ by up to {largest}");
}

#[test]
fn text_animator_reveal_golden() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let mut texts = fixture_texts();
    let project = text_project("", "", &caption_track(REVEAL, r#""Wiped""#));
    let frames =
        [30_000, 60_000, 90_000].map(|ticks| gpu_frame(&renderer, &mut texts, &project, ticks));
    let strip = (0..90)
        .flat_map(|row| {
            frames
                .iter()
                .flat_map(move |pixels| pixels[row * 640..(row + 1) * 640].iter().copied())
        })
        .collect::<Vec<_>>();
    assert_golden("text_animator_reveal", (480, 90), &strip, 2);
}

/// A layout generator whose one text node has `animators`.
fn animated_layout(animators: &str) -> crate::EngineProject {
    layout_text(r#""Layout""#, animators)
}

fn layout_text(text: &str, animators: &str) -> crate::EngineProject {
    let source = format!(
        r##"{{ "id": "title", "kind": "generated", "generator": {{ "type": "layout", "root": {{
            "justify_content": "center", "align_items": "center", "fill": "#ffffff",
            "children": [ {{ "text": {{ "mode": "constant", "value": {text} }},
                             "font_size": {{ "mode": "constant", "value": 0.2 }},
                             "text_animators": {animators} }} ] }} }} }},"##
    );
    text_project(
        &source,
        "",
        r#", { "id": "titles", "name": "Titles", "kind": "video", "clips": [
            { "id": "t", "source_id": "title", "timeline_range": { "start": 0, "end": 240000 },
              "source_range": { "start": 0, "end": 240000 } } ] }"#,
    )
}

#[test]
fn a_layout_text_node_animates_its_characters() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let still = gpu_frame(
        &renderer,
        &mut fixture_texts(),
        &animated_layout("[]"),
        60_000,
    );
    // Animators move the text but not the layout.
    let moved = gpu_frame(
        &renderer,
        &mut fixture_texts(),
        &animated_layout(
            r#"[ { "selector": { "type": "range" },
                   "properties": { "offset": { "mode": "constant", "value": { "x": 0, "y": 0.4 } },
                                   "rotation_degrees": { "mode": "constant", "value": 10 } } } ]"#,
        ),
        60_000,
    );
    assert_ne!(moved, still);
    // A range that selects nothing draws the text as it is.
    let unselected = gpu_frame(
        &renderer,
        &mut fixture_texts(),
        &animated_layout(
            r#"[ { "selector": { "type": "range", "start": { "mode": "constant", "value": 50 },
                                 "end": { "mode": "constant", "value": 50 } },
                   "properties": { "opacity": { "mode": "constant", "value": 0 } } } ]"#,
        ),
        60_000,
    );
    assert_eq!(unselected, still);
}

#[test]
fn a_layout_text_node_takes_nth_wave_and_wiggly_selectors() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let frame = |animators: &str, ticks| {
        gpu_frame(
            &renderer,
            &mut fixture_texts(),
            &animated_layout(animators),
            ticks,
        )
    };
    let still = frame("[]", 60_000);
    let every_other = frame(
        r#"[ { "selector": { "type": "nth", "step": 2 },
               "properties": { "opacity": { "mode": "constant", "value": 0 } } } ]"#,
        60_000,
    );
    assert_ne!(every_other, still);
    let wave = frame(
        r#"[ { "selector": { "type": "wave", "wavelength": 3 },
               "properties": { "offset": { "mode": "constant", "value": { "x": 0, "y": 0.3 } } } } ]"#,
        60_000,
    );
    assert_ne!(wave, still);
    let wiggly = r#"[ { "selector": { "type": "wiggly", "wiggles_per_second": 3, "seed": 5 },
        "properties": { "offset": { "mode": "constant", "value": { "x": 0, "y": 0.4 } } } } ]"#;
    let early = frame(wiggly, 30_000);
    assert_ne!(early, still);
    assert_ne!(early, frame(wiggly, 150_000));
    assert_eq!(early, frame(wiggly, 30_000));
}

#[test]
fn a_layout_text_run_fill_keyed_in_picture_time_changes_with_it() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let project = layout_text(
        r##"[ { "text": "Re", "style": { "fill": { "mode": "keyframes", "keyframes": [
                { "time": 0, "value": "#ff0000", "interpolation": { "type": "hold" } },
                { "time": 120000, "value": "#0000ff", "interpolation": { "type": "hold" } } ] } } },
              { "text": "d" } ]"##,
        "[]",
    );
    let count = |pixels: &[u8], keep: fn(&[u8]) -> bool| {
        pixels.chunks(4).filter(|pixel| keep(pixel)).count()
    };
    let red = |pixel: &[u8]| pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60;
    let blue = |pixel: &[u8]| pixel[2] > 200 && pixel[0] < 60 && pixel[1] < 60;
    let early = gpu_frame(&renderer, &mut fixture_texts(), &project, 30_000);
    let late = gpu_frame(&renderer, &mut fixture_texts(), &project, 180_000);
    assert!(count(&early, red) > 20 && count(&early, blue) == 0);
    assert!(count(&late, blue) > 20 && count(&late, red) == 0);
}

#[test]
fn a_layout_run_box_casts_no_shadow_and_a_run_background_color_still_does() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let shadowed = |run: &str| {
        let source = format!(
            r##"{{ "id": "title", "kind": "generated", "generator": {{ "type": "layout", "root": {{
                "justify_content": "center", "align_items": "center", "fill": "#00000000",
                "shadows": [ {{ "color": "#ff0000", "offset": {{ "x": 0, "y": 0.4 }} }} ],
                "children": [ {{ "text": {{ "mode": "constant", "value": [
                    {{ "text": "a" }}, {{ "text": "    ", "style": {run} }}, {{ "text": "b" }} ] }},
                    "font_size": {{ "mode": "constant", "value": 0.2 }} }} ] }} }} }},"##
        );
        let project = text_project(
            &source,
            "",
            r#", { "id": "titles", "name": "Titles", "kind": "video", "clips": [
                { "id": "t", "source_id": "title", "timeline_range": { "start": 0, "end": 240000 },
                  "source_range": { "start": 0, "end": 240000 } } ] }"#,
        );
        let pixels = gpu_frame(&renderer, &mut fixture_texts(), &project, 60_000);
        let white = pixels
            .chunks(4)
            .filter(|pixel| pixel.iter().take(3).all(|channel| *channel > 200))
            .count();
        let red = pixels
            .chunks(4)
            .filter(|pixel| pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60)
            .count();
        (white, red)
    };
    let (white, red) = shadowed(r##"{ "background": { "color": "#ffffff" } }"##);
    assert!(white > 20 && red == 0, "{white} {red}");
    let (white, red) = shadowed(r##"{ "background_color": "#ffffff" }"##);
    assert!(white > 20 && red > 20, "{white} {red}");
}

/// A caption track `id` with one project-long cue "Rise" at height `y` over `background`,
/// animated as [`RISE`] (settled after one second) with an offset of `offset` when `animated`.
fn boxed_track(id: &str, y: f32, background: &str, animated: bool, offset: f32) -> String {
    let animators = if animated {
        format!(
            r#", "animators": [ {{ "selector": {{ "type": "range", "shape": "ramp_up",
               "offset": {{ "mode": "keyframes", "keyframes": [
                   {{ "time": 0, "value": -100, "interpolation": {{ "type": "linear" }} }},
                   {{ "time": 120000, "value": 100, "interpolation": {{ "type": "hold" }} }} ] }} }},
             "properties": {{ "offset": {{ "mode": "constant", "value": {{ "x": 0, "y": {offset} }} }},
                             "opacity": {{ "mode": "constant", "value": 0 }} }} }} ]"#
        )
    } else {
        String::new()
    };
    format!(
        r#", {{ "id": "{id}", "name": "{id}", "kind": "caption", "captions": {{
            "style": {{ "font_size": 0.16, "position": {{ "x": 0.5, "y": {y} }}, "anchor": {{ "x": 0.5, "y": 0.5 }}
                        {background} {animators} }},
            "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }}, "text": "Rise" }} ] }} }}"#
    )
}

const BLUE_BOX: &str = r#", "background": { "color": { "red": 0, "green": 0, "blue": 1, "alpha": 1 }, "padding": 0.3 }"#;
const RED_BOX: &str = r#", "background": { "color": { "red": 1, "green": 0, "blue": 0, "alpha": 1 }, "padding": 0.3 }"#;
const WIDE_RED_BOX: &str = r#", "background": { "color": { "red": 1, "green": 0, "blue": 0, "alpha": 1 }, "padding": 0.9 }"#;

fn cpu_caption_frame(
    texts: &mut crate::TextTextures,
    project: &crate::EngineProject,
    ticks: i64,
) -> Vec<u8> {
    let size = RenderSize::new(160, 90).expect("size");
    let renderer = alpha2_render::CpuRenderer::new(2);
    let frame = project.evaluate(MediaTime(ticks)).expect("frame");
    texts.prepare(&renderer, &frame, size).expect("text");
    renderer
        .render_frame(size, &frame, &CaptionFrames(texts))
        .expect("frame renders")
        .texture
        .expect("complete")
        .read_rgba8()
}

/// Rows `rows` of a 160-pixel-wide picture.
fn rows(pixels: &[u8], rows: std::ops::Range<usize>) -> &[u8] {
    &pixels[rows.start * 640..rows.end * 640]
}

#[test]
fn animated_texts_with_different_boxes_in_one_frame_draw_their_own() {
    for animated in [true, false] {
        let top_only = text_project("", "", &boxed_track("top", 0.25, BLUE_BOX, animated, 0.6));
        let bottom_only =
            text_project("", "", &boxed_track("bottom", 0.75, RED_BOX, animated, 0.6));
        let both = text_project(
            "",
            "",
            &format!(
                "{}{}",
                boxed_track("top", 0.25, BLUE_BOX, animated, 0.6),
                boxed_track("bottom", 0.75, RED_BOX, animated, 0.6)
            ),
        );
        for ticks in [45_000_i64, 150_000] {
            let top = cpu_caption_frame(&mut fixture_texts(), &top_only, ticks);
            let bottom = cpu_caption_frame(&mut fixture_texts(), &bottom_only, ticks);
            let combined = cpu_caption_frame(&mut fixture_texts(), &both, ticks);
            assert!(
                rows(&combined, 0..45) == rows(&top, 0..45),
                "animated {animated} at {ticks}: the top text"
            );
            assert!(
                rows(&combined, 45..90) == rows(&bottom, 45..90),
                "animated {animated} at {ticks}: the bottom text"
            );
        }
    }
}

#[test]
fn an_edited_box_or_animator_draws_like_a_new_store() {
    let edits = [
        (
            boxed_track("subs", 0.5, BLUE_BOX, true, 0.6),
            boxed_track("subs", 0.5, WIDE_RED_BOX, true, 0.6),
        ),
        (
            boxed_track("subs", 0.5, BLUE_BOX, false, 0.6),
            boxed_track("subs", 0.5, WIDE_RED_BOX, false, 0.6),
        ),
        (
            boxed_track("subs", 0.5, BLUE_BOX, true, 0.6),
            boxed_track("subs", 0.5, BLUE_BOX, true, 0.2),
        ),
    ];
    for (index, (before, after)) in edits.iter().enumerate() {
        let (before, after) = (text_project("", "", before), text_project("", "", after));
        // One store across the edit, as an editor's engine object keeps one.
        for ticks in [45_000_i64, 150_000] {
            let mut texts = fixture_texts();
            cpu_caption_frame(&mut texts, &before, ticks);
            let edited = cpu_caption_frame(&mut texts, &after, ticks);
            let fresh = cpu_caption_frame(&mut fixture_texts(), &after, ticks);
            assert!(edited == fresh, "edit {index} at {ticks}");
        }
    }
}

#[test]
fn a_character_moved_past_one_side_leaves_the_text_where_it_lands_unmoved() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let mut texts = fixture_texts();
    let moved = |down: f32| {
        let style = format!(
            r#"{{ "font_size": 0.2, "position": {{ "x": 0.5, "y": 0.5 }}, "anchor": {{ "x": 0.5, "y": 0.5 }},
            "animators": [ {{ "selector": {{ "type": "timing", "state": "active" }},
                             "properties": {{ "offset": {{ "mode": "constant", "value": {{ "x": 0, "y": {down} }} }} }} }} ] }}"#
        );
        text_project("", "", &caption_track(&style, KARAOKE_RUNS))
    };
    let left_half = |pixels: Vec<u8>| {
        pixels
            .chunks(160 * 4)
            .flat_map(|row| row[..70 * 4].to_vec())
            .collect::<Vec<_>>()
    };
    let still = gpu_frame(&renderer, &mut texts, &moved(0.0), 90_000);
    let lowered = gpu_frame(&renderer, &mut texts, &moved(1.5), 90_000);
    assert_ne!(still, lowered, "the second word moves");
    assert!(
        left_half(still.clone()).iter().any(|&value| value > 0),
        "the first word draws"
    );
    assert_eq!(left_half(still), left_half(lowered));
}
