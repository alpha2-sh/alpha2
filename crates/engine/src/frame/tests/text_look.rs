//! Text looks: gradient fills, stacked strokes and shadows.

use super::captions_and_text::text_project;
use super::*;

/// A caption track showing `text` in `style` for the whole project.
pub(super) fn caption_track(style: &str, text: &str) -> String {
    format!(
        r#", {{ "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {{
            "style": {style},
            "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }}, "text": "{text}" }} ] }} }}"#
    )
}

/// Every layer of a look: a box, hard and soft shadows, two strokes and a gradient fill. The hard
/// shadow sits a whole 9 pixels off, since fractional offsets differ across software rasterizers.
pub(super) const LOOK: &str = r##"{ "font_size": 0.25, "position": { "x": 0.5, "y": 0.55 }, "anchor": { "x": 0.5, "y": 0.5 },
    "fill": { "type": "linear_gradient", "start": { "x": 0, "y": 0 }, "end": { "x": 1, "y": 0 },
              "stops": [ { "offset": 0, "color": "#ff3020" }, { "offset": 1, "color": "#2040ff" } ] },
    "strokes": [ { "color": "#000000", "width": 0.06 }, { "color": "#ffffff", "width": 0.08 } ],
    "shadows": [ { "color": "#ff00ffff", "offset": { "x": 0.4, "y": 0.4 }, "blur": 0 },
                 { "color": "#000000c0", "offset": { "x": 0, "y": 0.2 }, "blur": 0.3 } ],
    "background": { "color": "#2040a060", "padding": 0.1 } }"##;

pub(super) fn fixture_texts() -> crate::TextTextures {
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

fn gpu_pixels(renderer: &Renderer, project: &crate::EngineProject, size: RenderSize) -> Vec<u8> {
    let mut texts = fixture_texts();
    texts
        .prepare_at(renderer, project, MediaTime::from_ticks(120_000), size)
        .expect("text");
    let frame = project
        .evaluate(MediaTime::from_ticks(120_000))
        .expect("frame");
    let output = renderer
        .render_frame(size, &frame, &CaptionFrames(&texts))
        .expect("frame renders");
    read_rgba8(renderer, &output.texture.expect("complete"))
}

fn cpu_pixels(
    renderer: &alpha2_render::CpuRenderer,
    project: &crate::EngineProject,
    size: RenderSize,
) -> Vec<u8> {
    let mut texts = fixture_texts();
    texts
        .prepare_at(renderer, project, MediaTime::from_ticks(120_000), size)
        .expect("text");
    let frame = project
        .evaluate(MediaTime::from_ticks(120_000))
        .expect("frame");
    renderer
        .render_frame(size, &frame, &CaptionFrames(&texts))
        .expect("frame renders")
        .texture
        .expect("complete")
        .read_rgba8()
}

pub(super) fn look_renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins compile");
    renderer
}

fn size() -> RenderSize {
    RenderSize::new(160, 90).expect("size")
}

fn at(pixels: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    pixels[(y * width + x) * 4..][..4]
        .try_into()
        .expect("a pixel")
}

#[test]
fn caption_look_draws_background_shadows_strokes_fill_in_order() {
    let _lock = gpu_test_lock();
    let renderer = look_renderer();
    let look = text_project("", "", &caption_track(LOOK, "Look"));
    // Invisible shadows take the same path, so only shadow pixels differ.
    let unshadowed = LOOK
        .replace("#ff00ffff", "#ff00ff00")
        .replace("#000000c0", "#00000000");
    assert_ne!(unshadowed, LOOK);
    let plain = text_project("", "", &caption_track(&unshadowed, "Look"));
    let (look, plain) = (
        gpu_pixels(&renderer, &look, size()),
        gpu_pixels(&renderer, &plain, size()),
    );
    // Shadows lie under strokes and fill: where the fill shows, both looks match; elsewhere near
    // the text the shadows show over the box.
    let saturated = |pixel: &[u8]| {
        let (high, low) = (pixel[..3].iter().max(), pixel[..3].iter().min());
        high.zip(low).is_some_and(|(high, low)| high - low > 90)
    };
    let (mut bright, mut changed, mut shadowed, mut magenta) = (0, 0, 0, 0);
    for (with, without) in look.chunks(4).zip(plain.chunks(4)) {
        if saturated(without) {
            bright += 1;
            if with.iter().zip(without).any(|(a, b)| a.abs_diff(*b) > 2) {
                changed += 1;
            }
        } else if with != without {
            shadowed += 1;
            if with[0] > 150 && with[2] > 150 && with[1] < 100 {
                magenta += 1;
            }
        }
    }
    assert!(bright > 60, "{bright} fill pixels");
    assert!(
        changed * 20 < bright,
        "{changed} of {bright} fill pixels show a shadow"
    );
    assert!(
        shadowed > 100 && magenta > 20,
        "{shadowed} shadowed, {magenta} magenta"
    );
    // Fractional placement makes edges bilinear samples; software rasterizers weight them
    // differently, up to 7 codes in green at the magenta shadow edge.
    assert_golden("caption_look", (160, 90), &look, 8);
}

#[test]
fn caption_look_draws_the_same_on_the_cpu() {
    let _lock = gpu_test_lock();
    let gpu = gpu_pixels(
        &look_renderer(),
        &text_project("", "", &caption_track(LOOK, "Look")),
        size(),
    );
    let cpu = cpu_pixels(
        &alpha2_render::CpuRenderer::new(2),
        &text_project("", "", &caption_track(LOOK, "Look")),
        size(),
    );
    let largest = gpu
        .iter()
        .zip(&cpu)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    // Tolerance for the CPU renderer's blur and resampling across devices.
    assert!(largest <= 8, "CPU and GPU looks differ by up to {largest}");
}

#[test]
fn a_shadow_scales_with_the_font_size() {
    let _lock = gpu_test_lock();
    let renderer = look_renderer();
    let style = r##"{ "font_size": 0.2, "position": { "x": 0.4, "y": 0.45 }, "anchor": { "x": 0.5, "y": 0.5 },
        "shadows": [ { "color": "#00ff00", "offset": { "x": 0.5, "y": 0.5 }, "blur": 0 } ] }"##;
    let project = text_project("", "", &caption_track(style, "II"));
    // Centroids of the white text and the green shadow at two sizes.
    let centroids = |pixels: &[u8], width: usize| {
        let (mut text, mut shadow) = (([0.0_f64; 2], 0.0), ([0.0_f64; 2], 0.0));
        for (index, pixel) in pixels.chunks(4).enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let point = [(index % width) as f64, (index / width) as f64];
            let target = if pixel[0] > 250 && pixel[1] > 250 && pixel[2] > 250 {
                &mut text
            } else if pixel[1] > 250 && pixel[0] < 10 {
                &mut shadow
            } else {
                continue;
            };
            target.0[0] += point[0];
            target.0[1] += point[1];
            target.1 += 1.0;
        }
        [0, 1].map(|axis| shadow.0[axis] / shadow.1 - text.0[axis] / text.1)
    };
    let small = centroids(&gpu_pixels(&renderer, &project, size()), 160);
    let large = centroids(
        &gpu_pixels(
            &renderer,
            &project,
            RenderSize::new(320, 180).expect("size"),
        ),
        320,
    );
    for axis in 0..2 {
        assert!(small[axis] > 5.0, "{small:?}");
        let ratio = large[axis] / small[axis];
        assert!(
            (ratio - 2.0).abs() < 0.15,
            "axis {axis}: {small:?} then {large:?}"
        );
    }
}

#[test]
fn text_gradient_matches_a_shape_gradient() {
    let _lock = gpu_test_lock();
    let renderer = look_renderer();
    let stops = [
        "#ff4040", "#f51a6f", "#da04a0", "#b001cd", "#8011ee", "#4f32fe", "#255ffb", "#0a90e5",
        "#00bfbf", "#0ae590", "#25fb5f", "#4ffe32", "#7fee11", "#b0cd01", "#daa004", "#f56f1a",
    ]
    .iter()
    .enumerate()
    .map(|(stop, color)| {
        let offset = f64::from(u8::try_from(stop).expect("sixteen")) / 15.0;
        format!(r#"{{ "offset": {offset}, "color": "{color}" }}"#)
    })
    .collect::<Vec<_>>()
    .join(", ");
    let gradient = format!(
        r#"{{ "type": "linear_gradient", "start": {{ "x": 0, "y": 0 }}, "end": {{ "x": 1, "y": 0 }},
        "stops": [ {stops} ] }}"#
    );
    // The layout box spans the canvas width, so its gradient matches the canvas gradient.
    let style = format!(
        r#"{{ "font_size": 0.8, "max_width": 1, "align": "start", "position": {{ "x": 0, "y": 0.5 }},
            "anchor": {{ "x": 0, "y": 0.5 }}, "fill": {gradient} }}"#
    );
    let text = gpu_pixels(
        &renderer,
        &text_project(
            &format!(
                r#"{{ "id": "title", "kind": "generated", "generator": {{ "type": "text",
                    "text": "IIIIII", "style": {style} }} }},"#
            ),
            "",
            r#", { "id": "titles", "name": "Titles", "kind": "video", "clips": [
                { "id": "t", "source_id": "title", "timeline_range": { "start": 0, "end": 240000 },
                  "source_range": { "start": 0, "end": 240000 } } ] }"#,
        ),
        size(),
    );
    let fill = gpu_pixels(
        &renderer,
        &text_project(
            &format!(
                r#"{{ "id": "paint", "kind": "generated", "generator": {{ "type": "fill", "paint": {gradient} }} }},"#
            ),
            "",
            r#", { "id": "painted", "name": "Painted", "kind": "video", "clips": [
                { "id": "p", "source_id": "paint", "timeline_range": { "start": 0, "end": 240000 },
                  "source_range": { "start": 0, "end": 240000 } } ] }"#,
        ),
        size(),
    );
    let grey = at(
        &gpu_pixels(&renderer, &text_project("", "", ""), size()),
        160,
        0,
        0,
    );
    // Pixels inside the stems, where the glyphs cover the pixel and its neighbours wholly.
    let mut compared = 0;
    for y in 1..89 {
        for x in 1..159 {
            let inside = (0..9).all(|n| {
                let pixel = at(&text, 160, x + n % 3 - 1, y + n / 3 - 1);
                pixel != grey && at(&fill, 160, x + n % 3 - 1, y + n / 3 - 1) != grey
            }) && (0..9).all(|n| {
                let (px, py) = (x + n % 3 - 1, y + n / 3 - 1);
                at(&text, 160, px, py)
                    .iter()
                    .zip(at(&fill, 160, px, py))
                    .all(|(a, b)| a.abs_diff(b) <= 40)
            });
            if !inside {
                continue;
            }
            compared += 1;
            let (a, b) = (at(&text, 160, x, y), at(&fill, 160, x, y));
            assert!(
                a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1),
                "({x}, {y}): text {a:?}, shape {b:?}"
            );
        }
    }
    assert!(compared > 100, "{compared} pixels compared");
}

#[test]
fn drop_shadow_effect_is_unchanged_by_the_shared_shadow_pass() {
    // The drop-shadow effect shares the `add_shadow` passes; a sharp shadow of a square is the
    // square moved and tinted.
    let _lock = gpu_test_lock();
    let renderer = look_renderer();
    let size = RenderSize::new(16, 16).expect("size");
    let square = (0..16_u32)
        .flat_map(|y| {
            (0..16_u32).map(move |x| {
                if (4..8).contains(&x) && (4..8).contains(&y) {
                    [255_u8; 4]
                } else {
                    [0; 4]
                }
            })
        })
        .flatten()
        .collect::<Vec<_>>();
    let texture = rgba_image_texture(&renderer, size, &square);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut graph = alpha2_render::RenderGraph::new(size);
    let source = graph.add_source(SourceView::from_wgpu(&view));
    let shadow = graph
        .add_shadow(source, [3.0, 2.0], 0.0, [1.0, 0.0, 0.0, 1.0])
        .expect("a shadow");
    graph.set_output(shadow).expect("output");
    let output = renderer.render_graph(&graph, &[]).expect("renders");
    let pixels = read_rgba8(&renderer, &output);
    for y in 0..16 {
        for x in 0..16 {
            let inside = (7..11).contains(&x) && (6..10).contains(&y);
            let expected = if inside { [255, 0, 0, 255] } else { [0; 4] };
            assert_eq!(at(&pixels, 16, x, y), expected, "({x}, {y})");
        }
    }
}

#[test]
fn caption_speakers_golden() {
    let _lock = gpu_test_lock();
    let renderer = look_renderer();
    let track = r##", { "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {
        "style": { "font_size": 0.16, "position": { "x": 0.5, "y": 0.9 },
                   "strokes": [ { "color": "#000000", "width": 0.08 } ] },
        "styles": {
            "Ann": { "fill": "#ffd040", "position": { "x": 0.3, "y": 0.4 } },
            "boxed": { "fill": "#40e0ff", "align": "end", "position": { "x": 0.95, "y": 0.9 },
                       "anchor": { "x": 1, "y": 1 },
                       "background": { "color": "#102040c0", "padding": 0.2 } } },
        "cues": [
            { "timeline_range": { "start": 0, "end": 120000 }, "text": "Ann", "speaker": "Ann" },
            { "timeline_range": { "start": 120000, "end": 240000 }, "text": "Bob", "speaker": "Bob",
              "style": "boxed" } ] } }"##;
    let project = text_project("", "", track);
    let frame = |ticks: i64| {
        let mut texts = fixture_texts();
        let size = size();
        texts
            .prepare_at(&renderer, &project, MediaTime(ticks), size)
            .expect("text");
        let frame = project.evaluate(MediaTime(ticks)).expect("frame");
        let output = renderer
            .render_frame(size, &frame, &CaptionFrames(&texts))
            .expect("frame renders");
        read_rgba8(&renderer, &output.texture.expect("complete"))
    };
    let (ann, bob) = (frame(60_000), frame(180_000));
    let strip = (0..90)
        .flat_map(|row| {
            [&ann, &bob]
                .into_iter()
                .flat_map(move |pixels| pixels[row * 640..(row + 1) * 640].iter().copied())
        })
        .collect::<Vec<_>>();
    assert_golden("caption_speakers", (320, 90), &strip, 2);
}

fn tagged(value: &str) -> String {
    format!(r#"{{ "mode": "constant", "value": {value} }}"#)
}

fn keyed_to(from: &str, to: &str, end: i64) -> String {
    format!(
        r#"{{ "mode": "keyframes", "keyframes": [
            {{ "time": 0, "value": {from}, "interpolation": {{ "type": "linear" }} }},
            {{ "time": {end}, "value": {to}, "interpolation": {{ "type": "linear" }} }} ] }}"#
    )
}

#[test]
fn a_look_written_with_tagged_constants_draws_the_same_pixels() {
    let renderer = alpha2_render::CpuRenderer::new(2);
    let tagged_look = LOOK
        .replace(
            r#""width": 0.06"#,
            &format!(r#""width": {}"#, tagged("0.06")),
        )
        .replace(
            r#""offset": { "x": 0, "y": 0.2 }"#,
            &format!(r#""offset": {}"#, tagged(r#"{ "x": 0, "y": 0.2 }"#)),
        )
        .replace(r#""blur": 0.3"#, &format!(r#""blur": {}"#, tagged("0.3")))
        .replace(
            r#""padding": 0.1"#,
            &format!(r#""padding": {}"#, tagged("0.1")),
        )
        .replace(
            r##""color": "#2040a060""##,
            &format!(r#""color": {}"#, tagged(r##""#2040a060""##)),
        );
    assert_eq!(tagged_look.matches(r#""mode": "constant""#).count(), 5);
    let bare = cpu_pixels(
        &renderer,
        &text_project("", "", &caption_track(LOOK, "Look")),
        size(),
    );
    let tagged = cpu_pixels(
        &renderer,
        &text_project("", "", &caption_track(&tagged_look, "Look")),
        size(),
    );
    assert!(bare == tagged, "a tagged constant draws other pixels");
}

#[test]
fn a_keyframed_look_draws_its_value_at_the_keyframe_time() {
    let renderer = alpha2_render::CpuRenderer::new(2);
    let keyed_look = LOOK
        .replace(
            r#""width": 0.06"#,
            &format!(r#""width": {}"#, keyed_to("0.01", "0.06", 120_000)),
        )
        .replace(
            r#""offset": { "x": 0, "y": 0.2 }"#,
            &format!(
                r#""offset": {}"#,
                keyed_to(
                    r#"{ "x": 0.3, "y": 0 }"#,
                    r#"{ "x": 0, "y": 0.2 }"#,
                    120_000
                )
            ),
        )
        .replace(
            r#""padding": 0.1"#,
            &format!(r#""padding": {}"#, keyed_to("0.4", "0.1", 120_000)),
        );
    assert_eq!(keyed_look.matches(r#""mode": "keyframes""#).count(), 3);
    let keyed = text_project("", "", &caption_track(&keyed_look, "Look"));
    let expected = cpu_pixels(
        &renderer,
        &text_project("", "", &caption_track(LOOK, "Look")),
        size(),
    );
    assert!(
        cpu_pixels(&renderer, &keyed, size()) == expected,
        "the last keyframe's look differs from the bare one"
    );
}

struct CountedUploads {
    renderer: alpha2_render::CpuRenderer,
    count: std::cell::Cell<usize>,
}

impl crate::TextUpload for CountedUploads {
    fn upload_text(
        &self,
        size: RenderSize,
        rgba8: &[u8],
    ) -> Result<crate::TextPixels, alpha2_render::RenderError> {
        self.count.set(self.count.get() + 1);
        self.renderer.upload_text(size, rgba8)
    }
}

#[test]
fn a_text_whose_only_keyframed_values_are_shadows_rasterizes_once() {
    let style = format!(
        r##"{{ "font_size": 0.25, "position": {{ "x": 0.5, "y": 0.5 }}, "anchor": {{ "x": 0.5, "y": 0.5 }},
            "shadows": [ {{ "color": "#000000c0", "offset": {offset}, "blur": {blur} }} ] }}"##,
        offset = keyed_to(
            r#"{ "x": 0, "y": 0 }"#,
            r#"{ "x": 0.2, "y": 0.4 }"#,
            240_000
        ),
        blur = keyed_to("0", "0.5", 240_000),
    );
    let project = text_project("", "", &caption_track(&style, "Look"));
    let uploads = CountedUploads {
        renderer: alpha2_render::CpuRenderer::new(2),
        count: std::cell::Cell::new(0),
    };
    let mut texts = fixture_texts();
    for ticks in [0, 60_000, 120_000, 180_000] {
        texts
            .prepare_at(&uploads, &project, MediaTime(ticks), size())
            .expect("text");
    }
    assert_eq!(uploads.count.get(), 1);
}

#[test]
fn splitting_a_highlighted_word_redraws_the_text() {
    let project = |words: &str| {
        text_project(
            "",
            "",
            &format!(
                r##", {{ "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {{
                    "style": {{ "font_size": 0.25, "position": {{ "x": 0.5, "y": 0.5 }},
                                "anchor": {{ "x": 0.5, "y": 0.5 }},
                                "highlight": {{ "color": "#ff0000" }} }},
                    "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }}, "text": [ {words} ] }} ] }} }}"##
            ),
        )
    };
    let word = |text: &str, start: i64, end: i64| {
        format!(r#"{{ "text": "{text}", "time": {{ "start": {start}, "end": {end} }} }}"#)
    };
    let whole = project(&[word("ab", 0, 120_000), word(" c", 120_000, 240_000)].join(","));
    let split = project(
        &[
            word("a", 0, 60_000),
            word("b", 60_000, 120_000),
            word(" c", 120_000, 240_000),
        ]
        .join(","),
    );
    let uploads = CountedUploads {
        renderer: alpha2_render::CpuRenderer::new(2),
        count: std::cell::Cell::new(0),
    };
    let draw = |texts: &mut crate::TextTextures, project: &crate::EngineProject| {
        texts
            .prepare_at(&uploads, project, MediaTime(10_000), size())
            .expect("text");
        let frame = project.evaluate(MediaTime(10_000)).expect("evaluates");
        uploads
            .renderer
            .render_frame(
                size(),
                &frame,
                &crate::FramesWithText::new(&MissingFrames, texts),
            )
            .expect("renders")
            .texture
            .expect("a frame")
            .read_rgba8()
    };
    let mut kept = fixture_texts();
    let before = draw(&mut kept, &whole);
    let edited = draw(&mut kept, &split);
    let fresh = draw(&mut fixture_texts(), &split);
    assert!(before != fresh, "control: the two splits are two pictures");
    assert!(edited == fresh, "the edit shows the picture before it");
}

#[test]
fn the_kept_frames_of_a_moving_text_are_bounded_in_bytes() {
    let held = |moving: bool| {
        let end = if moving { "100" } else { "0" };
        let style = format!(
            r##"{{ "font_size": 0.11, "position": {{ "x": 0.5, "y": 0.5 }}, "anchor": {{ "x": 0.5, "y": 0.5 }},
                "background": {{ "color": "#2040a0ff", "padding": 0.1 }},
                "shadows": [ {{ "color": "#000000c0", "offset": {{ "x": 0, "y": 0.2 }}, "blur": 0.3 }} ],
                "animators": [ {{ "selector": {{ "type": "range",
                    "start": {{ "mode": "constant", "value": 0 }}, "end": {end} }},
                    "properties": {{ "opacity": {{ "mode": "constant", "value": 0.2 }} }} }} ] }}"##,
            end = keyed_to("0", end, 240_000),
        );
        let paragraph = "every line of this caption moves ".repeat(12);
        let project = text_project("", "", &caption_track(&style, paragraph.trim()));
        let renderer = alpha2_render::CpuRenderer::new(2);
        let size = RenderSize::new(1920, 1080).expect("size");
        let mut texts = fixture_texts();
        for frame in 0..18 {
            texts
                .prepare_at(
                    &renderer,
                    &project,
                    MediaTime(120_000 + frame * 4_000),
                    size,
                )
                .expect("text");
        }
        (texts.held_text_bytes(), texts.held_texts())
    };
    let ((still_bytes, still_texts), (moving_bytes, moving_texts)) = (held(false), held(true));
    assert_eq!(
        still_texts, 16,
        "moments that share their pixels are all kept"
    );
    assert!(still_bytes < 64 << 20, "{still_bytes} bytes held");
    assert!((1..16).contains(&moving_texts), "{moving_texts} texts held");
    assert!(moving_bytes <= 64 << 20, "{moving_bytes} bytes held");
}

#[test]
fn the_texts_of_the_frame_stay_past_the_limit() {
    let cues = |text: &str| {
        let styled = |index: usize| {
            format!(
                r##", {{ "id": "subs{index}", "name": "Subtitles", "kind": "caption", "captions": {{
                    "style": {{ "font_size": 0.11, "position": {{ "x": 0.5, "y": 0.5 }},
                                "anchor": {{ "x": 0.5, "y": 0.5 }},
                                "background": {{ "color": "#2040a0ff", "padding": 0.1 }} }},
                    "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }},
                                 "text": "{index} {text}" }} ] }} }}"##
            )
        };
        (0..12).map(styled).collect::<String>()
    };
    let paragraph = "every line of this caption stays ".repeat(12);
    let project = text_project("", "", &cues(paragraph.trim()));
    let uploads = CountedUploads {
        renderer: alpha2_render::CpuRenderer::new(2),
        count: std::cell::Cell::new(0),
    };
    let size = RenderSize::new(1920, 1080).expect("size");
    let mut texts = fixture_texts();
    for frame in 0..3 {
        texts
            .prepare_at(&uploads, &project, MediaTime(frame * 4_000), size)
            .expect("text");
        assert!(texts.held_text_bytes() > 64 << 20);
        assert_eq!(texts.held_texts(), 12);
    }
    assert_eq!(uploads.count.get(), 12);
}

#[test]
fn an_animation_at_rest_is_laid_out_once() {
    let project = |text: &str, font_size: &str| {
        let style = format!(
            r#"{{ "font_size": {font_size}, "position": {{ "x": 0.5, "y": 0.5 }},
                "anchor": {{ "x": 0.5, "y": 0.5 }},
                "animators": [ {{ "selector": {{ "type": "range",
                    "start": {{ "mode": "constant", "value": 0 }}, "end": {} }},
                    "properties": {{ "opacity": {{ "mode": "constant", "value": 0 }} }} }} ] }}"#,
            keyed_to("100", "0", 60_000)
        );
        text_project("", "", &caption_track(&style, text))
    };
    let renderer = alpha2_render::CpuRenderer::new(2);
    let mut texts = fixture_texts();
    let layouts_after_30_frames = |texts: &mut crate::TextTextures, project| {
        for frame in 0..30 {
            texts
                .prepare_at(
                    &renderer,
                    project,
                    MediaTime(120_000 + frame * 4_000),
                    size(),
                )
                .expect("text");
        }
        texts.text_layouts()
    };
    let first = project("The intro ended a while ago", "0.1");
    assert_eq!(layouts_after_30_frames(&mut texts, &first), 1);
    let larger = project("The intro ended a while ago", "0.2");
    assert_eq!(layouts_after_30_frames(&mut texts, &larger), 2);
    let another = project("The outro has not begun", "0.2");
    assert_eq!(layouts_after_30_frames(&mut texts, &another), 3);
    let font = std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font");
    texts.add_font("Another", font, 0).expect("font");
    assert_eq!(layouts_after_30_frames(&mut texts, &another), 4);
}

#[test]
fn a_caption_style_patch_keys_its_values_on_the_cue_clock() {
    let renderer = alpha2_render::CpuRenderer::new(2);
    let track = |width: &str| {
        format!(
            r##", {{ "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {{
            "style": {LOOK},
            "styles": {{ "Ann": {{ "strokes": [ {{ "color": "#000000", "width": {width} }} ] }} }},
            "cues": [ {{ "timeline_range": {{ "start": 60000, "end": 240000 }}, "text": "Look",
                        "speaker": "Ann" }} ] }} }}"##
        )
    };
    let keyed = r#"{ "mode": "keyframes", "keyframes": [
        { "time": 60000, "value": 0.12, "interpolation": { "type": "linear" } },
        { "time": 120000, "value": 0.02, "interpolation": { "type": "linear" } } ] }"#;
    let pixels = |width: &str| cpu_pixels(&renderer, &text_project("", "", &track(width)), size());
    let at_cue_time = pixels("0.12");
    assert!(
        pixels(keyed) == at_cue_time,
        "the patch's keyframes are not on the cue clock"
    );
    assert_ne!(pixels("0.02"), at_cue_time);
}

fn run_look_project(boxed: bool) -> crate::EngineProject {
    let run_box = if boxed {
        r##", "background": { "color": "#0000ffff", "padding": 0.1 }"##
    } else {
        ""
    };
    let tracks = format!(
        r##", {{ "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {{
            "style": {{ "font_size": 0.2, "position": {{ "x": 0.5, "y": 0.4 }},
                        "anchor": {{ "x": 0.5, "y": 0.5 }}, "fill": "#ffffff" }},
            "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }}, "text": [
                {{ "text": "HH" }},
                {{ "text": "HH", "style": {{ "shadows": [
                    {{ "color": "#ff0000ff", "offset": {{ "x": 0, "y": 0.5 }} }} ]{run_box} }} }} ] }} ] }} }}"##
    );
    text_project("", "", &tracks)
}

fn red_columns(pixels: &[u8], width: usize) -> Vec<usize> {
    let mut columns = pixels
        .chunks(4)
        .enumerate()
        .filter(|(_, pixel)| pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60)
        .map(|(index, _)| index % width)
        .collect::<Vec<_>>();
    columns.sort_unstable();
    columns.dedup();
    columns
}

#[test]
fn a_run_casts_its_own_shadow_beneath_every_glyph() {
    let _lock = gpu_test_lock();
    let project = run_look_project(false);
    let cpu = cpu_pixels(&alpha2_render::CpuRenderer::new(2), &project, size());
    let gpu = gpu_pixels(&look_renderer(), &project, size());
    for pixels in [&cpu, &gpu] {
        let red = red_columns(pixels, 160);
        assert!(red.len() > 10, "the second run casts: {red:?}");
        assert!(
            red.iter().all(|column| *column >= 78),
            "only the second run casts: {red:?}"
        );
    }
    let largest = cpu
        .iter()
        .zip(&gpu)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(largest <= 8, "CPU and GPU differ by {largest}");
    let boxed = cpu_pixels(
        &alpha2_render::CpuRenderer::new(2),
        &run_look_project(true),
        size(),
    );
    let blue = boxed
        .chunks(4)
        .enumerate()
        .filter(|(_, pixel)| pixel[2] > 200 && pixel[0] < 60)
        .map(|(index, _)| index % 160)
        .collect::<Vec<_>>();
    assert!(!blue.is_empty() && blue.iter().all(|column| *column >= 70));
    let shadow_over_box = boxed
        .chunks(4)
        .zip(cpu.chunks(4))
        .filter(|(with, without)| without[0] > 200 && without[1] < 60 && with == without)
        .count();
    assert!(shadow_over_box > 10, "the shadow lies over the run box");
}

#[test]
fn a_bleeding_box_runs_on_to_the_frame_edges_at_every_size() {
    let _lock = gpu_test_lock();
    let tracks = r##", { "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {
        "style": { "font_size": 0.1, "position": { "x": 0.5, "y": 0.5 },
                   "anchor": { "x": 0.5, "y": 0.5 }, "fill": "#ffffff",
                   "background": { "color": { "type": "linear_gradient",
                       "start": { "x": 0, "y": 0 }, "end": { "x": 0, "y": 1 },
                       "stops": [ { "offset": 0, "color": "#0000ff" }, { "offset": 1, "color": "#ff0000" } ] },
                     "padding": 0.1, "radius": 0.3, "extent": "block",
                     "bleed": { "left": true, "right": true, "bottom": true } } },
        "cues": [ { "timeline_range": { "start": 0, "end": 240000 }, "text": "HH" } ] } }"##;
    let project = text_project("", "", tracks);
    for size in [size(), RenderSize::new(320, 180).expect("size")] {
        let (width, height) = (size.width as usize, size.height as usize);
        let cpu = cpu_pixels(&alpha2_render::CpuRenderer::new(2), &project, size);
        let gpu = gpu_pixels(&look_renderer(), &project, size);
        for pixels in [&cpu, &gpu] {
            let grey = at(pixels, width, 0, 0);
            assert!(
                grey[0].abs_diff(77) <= 2 && grey[2].abs_diff(77) <= 2,
                "{grey:?}"
            );
            for x in [0, width - 1] {
                let bottom = at(pixels, width, x, height - 1);
                assert!(bottom[0] > 200 && bottom[2] < 60, "{width}: {bottom:?}");
            }
            let top = (0..height)
                .find(|&y| at(pixels, width, 0, y) != grey)
                .expect("the box reaches the left edge");
            assert!(top > height / 4 && top < height / 2, "{width}: top {top}");
            for x in [0, width / 2 - width / 4, width - 1] {
                let near = at(pixels, width, x, top + 1);
                assert!(near[2] > near[0] && near[2] > 150, "{width}: {x} {near:?}");
                let below = at(pixels, width, x, height - 2);
                assert!(below[0] > below[2], "{width}: {x} {below:?}");
            }
        }
        let largest = cpu
            .iter()
            .zip(&gpu)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(largest <= 8, "CPU and GPU differ by {largest}");
    }
}

fn dropping_project(follow: &str) -> crate::EngineProject {
    let tracks = format!(
        r##", {{ "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {{
            "style": {{ "font_size": 0.15, "position": {{ "x": 0.5, "y": 0.35 }},
                        "anchor": {{ "x": 0.5, "y": 0.5 }}, "fill": "#ffffff",
                        "background": {{ "color": "#0000ffff", "padding": 0.05, "follow": "{follow}" }},
                        "animators": [ {{ "selector": {{ "type": "range",
                            "start": {{ "mode": "constant", "value": 50 }} }},
                          "properties": {{ "offset": {{ "mode": "constant", "value": {{ "x": 0, "y": 1.5 }} }} }} }} ] }},
            "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }}, "text": "HHHH" }} ] }} }}"##
    );
    text_project("", "", &tracks)
}

fn blue_rows(pixels: &[u8], width: usize) -> Vec<usize> {
    let mut rows = pixels
        .chunks(4)
        .enumerate()
        .filter(|(_, pixel)| pixel[2] > 200 && pixel[0] < 60 && pixel[1] < 60)
        .map(|(index, _)| index / width)
        .collect::<Vec<_>>();
    rows.dedup();
    rows
}

#[test]
fn a_box_that_follows_units_drops_with_them() {
    let _lock = gpu_test_lock();
    let stays = cpu_pixels(
        &alpha2_render::CpuRenderer::new(2),
        &dropping_project("layout"),
        size(),
    );
    let units = dropping_project("units");
    let cpu = cpu_pixels(&alpha2_render::CpuRenderer::new(2), &units, size());
    let gpu = gpu_pixels(&look_renderer(), &units, size());
    let bottom = *blue_rows(&stays, 160).last().expect("a box");
    for pixels in [&cpu, &gpu] {
        let rows = blue_rows(pixels, 160);
        assert!(
            rows.iter().any(|row| *row > bottom + 10),
            "the dropped units' box lies below the line: {rows:?} under {bottom}"
        );
        assert!(
            rows.first() == blue_rows(&stays, 160).first(),
            "the rest stays"
        );
    }
    let largest = cpu
        .iter()
        .zip(&gpu)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(largest <= 8, "CPU and GPU differ by {largest}");
}

fn labelled_project(label_style: &str) -> crate::EngineProject {
    let tracks = format!(
        r##", {{ "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {{
            "speaker_label": {{ "style": {label_style} }},
            "style": {{ "font_size": 0.12, "position": {{ "x": 0.5, "y": 0.5 }},
                        "anchor": {{ "x": 0.5, "y": 0.5 }}, "fill": "#ffffff" }},
            "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }}, "text": "HHH",
                         "speaker": "Ada" }} ] }} }}"##
    );
    text_project("", "", &tracks)
}

fn columns(pixels: &[u8], width: usize, keep: impl Fn(&[u8]) -> bool) -> Option<(usize, usize)> {
    pixels
        .chunks(4)
        .enumerate()
        .filter(|(_, pixel)| keep(pixel))
        .map(|(index, _)| index % width)
        .fold(None, |span, x| {
            Some(span.map_or((x, x), |(low, high): (usize, usize)| {
                (low.min(x), high.max(x))
            }))
        })
}

#[test]
fn outlines_end_at_the_same_place_at_every_render_size() {
    let style = r##"{ "font_size": 0.25, "position": { "x": 0.5, "y": 0.5 }, "anchor": { "x": 0.5, "y": 0.5 },
        "fill": "#ffffff",
        "strokes": [ { "color": "#ff0000", "width": 0.25 }, { "color": "#00ff00", "width": 0.25 } ] }"##;
    let project = text_project("", "", &caption_track(style, "Hi"));
    let renderer = alpha2_render::CpuRenderer::new(4);
    let ends = [540_usize, 1080, 2160].map(|height| {
        let width = height * 16 / 9;
        let count = |value: usize| u32::try_from(value).expect("small");
        let size = RenderSize::new(count(width), count(height)).expect("size");
        let pixels = cpu_pixels(&renderer, &project, size);
        [0, 1].map(|channel| {
            let other = 1 - channel;
            let (low, high) = columns(&pixels, width, |pixel| {
                pixel[channel] > 200 && pixel[other] < 60 && pixel[2] < 60
            })
            .expect("an outline");
            [low, high + 1]
                .map(|column| f64::from(count(column)) * 540.0 / f64::from(count(height)))
        })
    });
    let [smallest, larger @ ..] = ends.map(|channels| channels.concat());
    for places in &larger {
        let apart = smallest.iter().zip(places).map(|(a, b)| (a - b).abs());
        assert!(
            apart.fold(0.0, f64::max) <= 1.0,
            "{places:?} for {smallest:?}"
        );
    }
}

#[test]
fn a_speaker_label_takes_its_own_box_and_shadows() {
    let _lock = gpu_test_lock();
    let style = r##"{ "background": { "color": "#0000ff", "padding": 0.05 },
                      "shadows": [ { "color": "#ff0000", "offset": { "x": 0.15, "y": 0.15 } } ] }"##;
    let project = labelled_project(style);
    let renderer = look_renderer();
    let cpu = cpu_pixels(&alpha2_render::CpuRenderer::new(2), &project, size());
    let gpu = gpu_pixels(&renderer, &project, size());
    let plain = cpu_pixels(
        &alpha2_render::CpuRenderer::new(2),
        &labelled_project("{}"),
        size(),
    );
    let blue = |pixel: &[u8]| pixel[2] > 200 && pixel[0] < 60 && pixel[1] < 60;
    let red = |pixel: &[u8]| pixel[0] > 150 && pixel[1] < 60;
    let white = |pixel: &[u8]| pixel[..3].iter().all(|channel| *channel > 200);
    assert_eq!(columns(&plain, 160, blue), None);
    assert_eq!(columns(&plain, 160, red), None);
    let (_, text_right) = columns(&plain, 160, white).expect("text");
    for pixels in [&cpu, &gpu] {
        let (box_left, box_right) = columns(pixels, 160, blue).expect("the label's box");
        let (shadow_left, _) = columns(pixels, 160, red).expect("the label's shadow");
        assert!(
            box_right + 10 < text_right,
            "the box holds the label, not the cue: {box_left}..{box_right} in ..{text_right}"
        );
        assert!(shadow_left > box_left, "{shadow_left} {box_left}");
    }
    let largest = cpu
        .iter()
        .zip(&gpu)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    let limit = if rgba8_intermediate(&renderer) { 10 } else { 8 };
    assert!(largest <= limit, "CPU and GPU differ by {largest}");
}
