//! Time offset nodes rendered end to end from project JSON.

use super::*;
use crate::{EngineProject, FramesWithText, TextTextures};
use alpha2_render::CpuRenderer;

const W: u32 = 160;
const H: u32 = 80;

fn renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("the built-ins compile");
    renderer
}

fn texts() -> TextTextures {
    let mut texts = TextTextures::new();
    texts
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    texts
}

fn constant(value: &str) -> String {
    format!(r#"{{ "mode": "constant", "value": {value} }}"#)
}

fn keyed(first: &str, second: &str, end: i64) -> String {
    format!(
        r#"{{ "mode": "keyframes", "keyframes": [
            {{ "time": 0, "value": {first}, "interpolation": {{ "type": "linear" }} }},
            {{ "time": {end}, "value": {second}, "interpolation": {{ "type": "hold" }} }} ] }}"#
    )
}

fn sliding(end: i64) -> String {
    keyed(
        r#"{ "x": 0.25, "y": 0.5 }"#,
        r#"{ "x": 0.75, "y": 0.5 }"#,
        end,
    )
}

const WHITE: &str =
    r#"{ "type": "solid", "color": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } }"#;

const SECOND: &str = r#""timeline_range": { "start": 60000, "end": 180000 },
    "source_range": { "start": 0, "end": 120000 }"#;

fn project(sources: &str, compositions: &str, clips: &str) -> EngineProject {
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": {W}, "height": {H}, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [
            {{ "id": "white", "kind": "generated", "generator": {{ "type": "fill", "paint": {WHITE} }} }},
            {{ "id": "square", "kind": "generated", "generator": {{ "type": "shapes", "items": [
                {{ "type": "rectangle", "center": {center}, "size": {size} }},
                {{ "type": "fill", "paint": {paint} }} ] }} }},
            {{ "id": "video", "kind": "video", "locator": "asset://video" }} {sources}
          ],
          "compositions": [ {compositions} ],
          "timeline": {{ "tracks": [
            {{ "id": "t1", "name": "V", "kind": "video", "clips": [ {clips} ] }}
          ] }}
        }}"#,
        center = sliding(120_000),
        size = constant(r#"{ "x": 0.0625, "y": 0.125 }"#),
        paint = constant(WHITE),
    );
    let project = alpha2_model::Project::from_json(&json).expect("a valid project");
    EngineProject::new(project).expect("indexed")
}

fn look(nodes: &[String], output: &str) -> String {
    format!(
        r#"{{ "id": "look", "nodes": [{}], "output": "{output}" }}"#,
        nodes.join(",")
    )
}

fn shows_look(source: &str, extra: &str) -> String {
    format!(
        r#"{{ "id": "c", "source_id": "{source}", {SECOND}, "composition": {{ "id": "look" }} {extra} }}"#
    )
}

fn clip_node() -> String {
    r#"{ "id": "clip", "op": { "type": "clip" } }"#.to_owned()
}

fn media(id: &str, source: &str, start: i64) -> String {
    format!(
        r#"{{ "id": "{id}", "op": {{ "type": "media", "source_id": "{source}", "start": {start} }} }}"#
    )
}

fn offset(id: &str, input: &str, ticks: i64) -> String {
    format!(
        r#"{{ "id": "{id}", "op": {{ "type": "time_offset", "input": "{input}", "offset": {ticks} }} }}"#
    )
}

fn effect(id: &str, input: &str, effect: &str) -> String {
    format!(
        r#"{{ "id": "{id}", "op": {{ "type": "effect", "input": "{input}",
              "effect": {{ "id": "{effect}", "version": 1 }} }} }}"#
    )
}

fn merge(id: &str, layers: &[(&str, f32)]) -> String {
    let layers = layers
        .iter()
        .map(|(input, opacity)| {
            format!(
                r#"{{ "input": "{input}", "opacity": {} }}"#,
                constant(&opacity.to_string())
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(r#"{{ "id": "{id}", "op": {{ "type": "merge", "layers": [{layers}] }} }}"#)
}

fn size() -> RenderSize {
    RenderSize::new(W, H).expect("size")
}

fn on_gpu(renderer: &Renderer, project: &EngineProject, time: i64) -> Vec<u8> {
    let frame = project.evaluate(MediaTime(time)).expect("evaluates");
    let mut texts = texts();
    texts.prepare(renderer, &frame, size()).expect("prepared");
    let gpu = gpu();
    let scope = gpu.device().push_error_scope(wgpu::ErrorFilter::Validation);
    let output = renderer
        .render_frame(size(), &frame, &FramesWithText::new(&MissingFrames, &texts))
        .expect("frame renders");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    assert!(output.report.is_complete(), "{:?}", output.report);
    read_rgba8(renderer, &output.texture.expect("a complete frame"))
}

fn on_cpu(project: &EngineProject, time: i64) -> Vec<u8> {
    let renderer = CpuRenderer::new(2);
    let frame = project.evaluate(MediaTime(time)).expect("evaluates");
    let mut texts = texts();
    texts.prepare(&renderer, &frame, size()).expect("prepared");
    renderer
        .render_frame(size(), &frame, &FramesWithText::new(&MissingFrames, &texts))
        .expect("frame renders")
        .texture
        .expect("a complete frame")
        .read_rgba8()
}

fn lit(pixels: &[u8]) -> std::ops::Range<u32> {
    let row = H / 2;
    let lit: Vec<u32> = (0..W)
        .filter(|&x| pixels[((row * W + x) * 4) as usize] > 128)
        .collect();
    lit.first().copied().unwrap_or(0)..lit.last().map_or(0, |x| x + 1)
}

fn black() -> Vec<u8> {
    [0, 0, 0, 255].repeat((W * H) as usize)
}

fn assert_shows_the_other_time(
    renderer: &Renderer,
    shifted: &EngineProject,
    time: i64,
    plain: &EngineProject,
    plain_time: i64,
) {
    let expected = on_cpu(plain, plain_time);
    assert_eq!(on_cpu(shifted, time), expected, "CPU renderer");
    assert_ne!(on_cpu(plain, time), expected, "the picture moves");
    assert_eq!(
        on_gpu(renderer, shifted, time),
        on_gpu(renderer, plain, plain_time),
        "GPU renderer"
    );
}

#[test]
fn an_offset_shows_its_input_as_it_was() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let drawn = |nodes: &[String], output: &str, source: &str| {
        project("", &look(nodes, output), &shows_look(source, ""))
    };

    let generator = [
        media("dot", "square", 0),
        offset("earlier", "dot", -8_000),
        offset("later", "dot", 12_000),
    ];
    let plain = drawn(&generator, "dot", "white");
    assert_eq!(lit(&on_cpu(&plain, 60_000)), 35..45);
    let earlier = drawn(&generator, "earlier", "white");
    assert_shows_the_other_time(&renderer, &earlier, 120_000, &plain, 112_000);
    let later = drawn(&generator, "later", "white");
    assert_shows_the_other_time(&renderer, &later, 120_000, &plain, 132_000);

    let moved = format!(
        r#"{{ "id": "moved", "op": {{ "type": "transform", "input": "dot", "transform": {{
              "position": {}, "scale": {} }} }} }}"#,
        sliding(120_000),
        constant(r#"{ "x": 0.25, "y": 0.25 }"#)
    );
    let setting = [
        media("dot", "white", 0),
        moved,
        offset("earlier", "moved", -8_000),
    ];
    assert_shows_the_other_time(
        &renderer,
        &drawn(&setting, "earlier", "white"),
        120_000,
        &drawn(&setting, "moved", "white"),
        112_000,
    );

    let clip = [clip_node(), offset("earlier", "clip", -8_000)];
    assert_shows_the_other_time(
        &renderer,
        &drawn(&clip, "earlier", "square"),
        120_000,
        &drawn(&clip, "clip", "square"),
        112_000,
    );
}

#[test]
fn offsets_merged_with_falling_opacity_are_an_echo() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let layers = [("earliest", 0.25), ("earlier", 0.5), ("dot", 1.0)];
    let echo = project(
        "",
        &look(
            &[
                media("dot", "square", 48_000),
                offset("earlier", "dot", -24_000),
                offset("earliest", "dot", -48_000),
                merge("all", &layers),
            ],
            "all",
        ),
        &shows_look("white", ""),
    );
    let reads = project(
        "",
        &look(
            &[
                media("dot", "square", 48_000),
                media("earlier", "square", 24_000),
                media("earliest", "square", 0),
                merge("all", &layers),
            ],
            "all",
        ),
        &shows_look("white", ""),
    );
    let drawn = on_cpu(&echo, 120_000);
    assert_eq!(drawn, on_cpu(&reads, 120_000));
    assert_eq!(
        on_gpu(&renderer, &echo, 120_000),
        on_gpu(&renderer, &reads, 120_000)
    );
    let red_at = |x: u32| drawn[(((H / 2) * W + x) * 4) as usize];
    let (earliest, earlier, latest) = (red_at(80), red_at(96), red_at(112));
    assert_eq!(latest, 255);
    assert!(
        earliest > 100 && earliest < earlier && earlier < latest,
        "{earliest} {earlier} {latest}"
    );
    assert_eq!(red_at(60), 0);
}

#[test]
fn a_shifted_clip_is_transparent_before_the_clip_starts() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let trailing = project(
        "",
        &look(&[clip_node(), offset("earlier", "clip", -8_000)], "earlier"),
        &shows_look("square", ""),
    );
    for time in [60_000, 64_000, 67_999] {
        assert_eq!(on_cpu(&trailing, time), black(), "{time}");
        assert_eq!(on_gpu(&renderer, &trailing, time), black(), "{time}");
    }
    assert_eq!(lit(&on_cpu(&trailing, 68_000)), 35..45);
    assert_eq!(lit(&on_gpu(&renderer, &trailing, 68_000)), 35..45);

    let leading = project(
        "",
        &look(&[clip_node(), offset("later", "clip", 8_000)], "later"),
        &shows_look("square", ""),
    );
    assert_ne!(on_cpu(&leading, 171_999), black());
    for time in [172_000, 179_999] {
        assert_eq!(on_cpu(&leading, time), black(), "{time}");
        assert_eq!(on_gpu(&renderer, &leading, time), black(), "{time}");
    }
}

struct FramesAt<'a> {
    frames: Vec<(i64, &'a wgpu::TextureView)>,
    asked: std::cell::RefCell<Vec<i64>>,
}

impl FrameProvider for FramesAt<'_> {
    fn texture_for(&self, source: &SourceId, time: MediaTime) -> Option<SourceView<'_>> {
        assert_eq!(source.as_str(), "video");
        self.asked.borrow_mut().push(time.ticks());
        self.frames
            .iter()
            .find(|(at, _)| *at == time.ticks())
            .map(|(_, view)| SourceView::from_wgpu(view))
    }
}

#[test]
fn a_shifted_clip_reads_its_own_frame_and_the_frame_waits_for_it() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let fills_the_canvas = RenderSize::new(2, 1).expect("size");
    let frame_of = |pixel: [u8; 4]| {
        rgba_image_texture(&renderer, fills_the_canvas, &pixel.repeat(2))
            .create_view(&wgpu::TextureViewDescriptor::default())
    };
    let (red, blue) = (frame_of([255, 0, 0, 255]), frame_of([0, 0, 255, 255]));
    let video = r#"{ "id": "c", "source_id": "video", "timeline_range": { "start": 0, "end": 120000 },
        "source_range": { "start": 0, "end": 120000 }, "composition": { "id": "look" } }"#;
    let render = |output: &str, frames: Vec<(i64, &wgpu::TextureView)>| {
        let project = project(
            "",
            &look(
                &[
                    clip_node(),
                    offset("earlier", "clip", -4_000),
                    merge("both", &[("clip", 1.0), ("earlier", 0.25)]),
                ],
                output,
            ),
            video,
        );
        let frame = project.evaluate(MediaTime(8_000)).expect("evaluates");
        let provider = FramesAt {
            frames,
            asked: std::cell::RefCell::default(),
        };
        let output = renderer
            .render_frame(size(), &frame, &provider)
            .expect("frame renders");
        let mut asked = provider.asked.into_inner();
        asked.sort_unstable();
        asked.dedup();
        let centre = output.texture.map(|texture| {
            let pixels = read_rgba8(&renderer, &texture);
            let at = (((H / 2) * W + W / 2) * 4) as usize;
            [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
        });
        (output.report.missing_sources, asked, centre)
    };
    let video_id = || SourceId::new("video").expect("valid ID");

    let (missing, asked, centre) = render("earlier", vec![(8_000, &red)]);
    assert_eq!(missing, [video_id()]);
    assert_eq!(asked, [4_000]);
    assert_eq!(centre, None);

    let (missing, asked, centre) = render("earlier", vec![(4_000, &blue), (8_000, &red)]);
    assert_eq!(missing, Vec::<SourceId>::new());
    assert_eq!(asked, [4_000]);
    assert_eq!(centre, Some([0, 0, 255, 255]));

    let (missing, asked, centre) = render("both", vec![(8_000, &red)]);
    assert_eq!(missing, [video_id()]);
    assert_eq!(asked, [4_000, 8_000]);
    assert_eq!(centre, None);

    let (missing, _, centre) = render("both", vec![(4_000, &blue), (8_000, &red)]);
    assert_eq!(missing, Vec::<SourceId>::new());
    assert_rgba8_near(&centre.expect("a complete frame"), &[225, 0, 137, 255], 1);
}

#[test]
fn text_and_layout_pictures_shift_with_their_animators() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let rising = r#", { "id": "moving", "kind": "generated", "generator": { "type": "text", "text": "Rise",
        "style": { "font_size": 0.3, "position": { "x": 0.5, "y": 0.5 }, "anchor": { "x": 0.5, "y": 0.5 },
          "animators": [ { "selector": { "type": "range", "shape": "ramp_up",
                           "offset": { "mode": "keyframes", "keyframes": [
                             { "time": 0, "value": -100, "interpolation": { "type": "linear" } },
                             { "time": 120000, "value": 100, "interpolation": { "type": "hold" } } ] } },
                         "properties": { "offset": { "mode": "constant", "value": { "x": 0, "y": 0.6 } },
                                         "opacity": { "mode": "constant", "value": 0 } } } ] } } }"#;
    let card = format!(
        r#", {{ "id": "moving", "kind": "generated", "generator": {{ "type": "layout", "root": {{
              "children": [ {{ "width": {side}, "height": {side}, "background": {paint},
                               "translate": {slide} }} ] }} }} }}"#,
        side = constant("0.2"),
        paint = constant(WHITE),
        slide = keyed(
            r#"{ "x": 0, "y": 0 }"#,
            r#"{ "x": 0.5, "y": 0.2 }"#,
            120_000
        ),
    );
    for source in [rising, card.as_str()] {
        let drawn = |output: &str| {
            project(
                source,
                &look(&[clip_node(), offset("earlier", "clip", -8_000)], output),
                &shows_look("moving", ""),
            )
        };
        assert_shows_the_other_time(
            &renderer,
            &drawn("earlier"),
            120_000,
            &drawn("clip"),
            112_000,
        );
        assert_eq!(on_cpu(&drawn("earlier"), 64_000), black());
    }
}

#[test]
fn an_effect_that_reads_time_sees_the_shifted_time() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let nodes = [
        media("dot", "white", 0),
        effect("grain", "dot", "alpha2.effect.film-grain"),
        offset("earlier", "grain", -8_000),
    ];
    let drawn = |output: &str| project("", &look(&nodes, output), &shows_look("white", ""));
    assert_shows_the_other_time(
        &renderer,
        &drawn("earlier"),
        120_000,
        &drawn("grain"),
        112_000,
    );
}

#[test]
fn a_time_independent_input_under_any_offset_has_one_key() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    renderer.set_result_cache_budget(1 << 24);
    let under_offset = |effect_id: &str, ticks: i64| {
        project(
            "",
            &look(
                &[
                    media("dot", "white", 0),
                    effect("look", "dot", effect_id),
                    offset("earlier", "look", ticks),
                ],
                "earlier",
            ),
            &shows_look("white", ""),
        )
    };
    let drawn_nodes = |project: &EngineProject, time: i64| {
        let before = renderer.diagnostics().graph_nodes;
        on_gpu(&renderer, project, time);
        renderer.diagnostics().graph_nodes - before
    };

    let still = under_offset("alpha2.effect.invert", -8_000);
    assert!(drawn_nodes(&still, 120_000) > 0);
    let hits = renderer.result_cache_stats().hits;
    assert_eq!(drawn_nodes(&still, 124_000), 0, "another frame time");
    assert!(renderer.result_cache_stats().hits > hits);
    let other_offset = under_offset("alpha2.effect.invert", -16_000);
    assert_eq!(drawn_nodes(&other_offset, 120_000), 0, "another offset");

    let grain = under_offset("alpha2.effect.film-grain", -8_000);
    assert!(drawn_nodes(&grain, 120_000) > 0);
    assert!(
        drawn_nodes(&grain, 124_000) > 0,
        "an input that reads the time is another picture"
    );
}

#[test]
fn the_clips_masks_apply_at_the_frame_time() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mask = format!(
        r#", "masks": [ {{ "shape": {{ "type": "rectangle", "center": {}, "size": {} }} }} ]"#,
        sliding(240_000),
        constant(r#"{ "x": 0.25, "y": 1 }"#)
    );
    let drawn = |output: &str| {
        project(
            "",
            &look(&[clip_node(), offset("earlier", "clip", -8_000)], output),
            &shows_look("white", &mask),
        )
    };
    let masked_now = on_cpu(&drawn("clip"), 120_000);
    assert_eq!(on_cpu(&drawn("earlier"), 120_000), masked_now);
    assert_ne!(on_cpu(&drawn("clip"), 112_000), masked_now);
    assert_eq!(
        on_gpu(&renderer, &drawn("earlier"), 120_000),
        on_gpu(&renderer, &drawn("clip"), 120_000)
    );
}

#[test]
fn the_cpu_renderer_draws_offsets_as_the_gpu_does() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let echo = project(
        "",
        &look(
            &[
                clip_node(),
                effect("soft", "clip", "alpha2.effect.gaussian-blur"),
                offset("earlier", "soft", -24_000),
                offset("earliest", "clip", -48_000),
                merge("all", &[("earliest", 0.3), ("earlier", 0.6), ("clip", 1.0)]),
            ],
            "all",
        ),
        &shows_look("square", ""),
    );
    // An 8-bit intermediate rounds each pass.
    let tolerance = if rgba8_intermediate(&renderer) { 4 } else { 2 };
    for time in [60_000, 96_000, 150_000] {
        assert_rgba8_near(
            &on_gpu(&renderer, &echo, time),
            &on_cpu(&echo, time),
            tolerance,
        );
    }
}

#[test]
fn a_shifted_read_of_a_generator_effect_clip_shows_the_picture_of_the_earlier_time() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let board = |id: &str| {
        format!(
            r#", {{ "id": "board", "kind": "generated", "generator": {{ "type": "effect", "effect": {{
                  "id": "{id}", "version": 1, "params": {{
                    "size": {{ "mode": "constant", "value": {{ "type": "float", "value": 0.25 }} }},
                    "offset": {{ "mode": "keyframes", "keyframes": [
                      {{ "time": 0, "value": {{ "type": "vec2", "value": [0, 0] }},
                         "interpolation": {{ "type": "linear" }} }},
                      {{ "time": 120000, "value": {{ "type": "vec2", "value": [0.25, 0] }},
                         "interpolation": {{ "type": "hold" }} }} ] }} }} }} }} }}"#
        )
    };
    let drawn = |id: &str, output: &str| {
        project(
            &board(id),
            &look(&[clip_node(), offset("earlier", "clip", -8_000)], output),
            &shows_look("board", ""),
        )
    };
    let builtin = "alpha2.generator.checkerboard";
    assert_shows_the_other_time(
        &renderer,
        &drawn(builtin, "earlier"),
        120_000,
        &drawn(builtin, "clip"),
        112_000,
    );
    assert_eq!(on_cpu(&drawn(builtin, "earlier"), 64_000), black());

    let unregistered = drawn("test.board", "earlier");
    let frame = unregistered
        .evaluate(MediaTime(120_000))
        .expect("evaluates");
    assert!(matches!(
        crate::check_frame_effects(&renderer, &frame),
        Err(crate::EngineError::UnregisteredEffect { effect, version: 1 }) if effect == "test.board"
    ));
}

#[test]
fn a_motion_blurred_transform_under_an_offset_is_sampled_around_the_shifted_time() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let drawn = |motion_blur: bool, output: &str| {
        let moved = format!(
            r#"{{ "id": "moved", "op": {{ "type": "transform", "input": "dot", "motion_blur": {motion_blur},
                  "transform": {{ "position": {}, "scale": {} }} }} }}"#,
            sliding(30_000),
            constant(r#"{ "x": 0.25, "y": 0.25 }"#)
        );
        project(
            "",
            &look(
                &[
                    media("dot", "white", 0),
                    moved,
                    offset("earlier", "moved", -8_000),
                ],
                output,
            ),
            &shows_look("white", ""),
        )
    };
    assert_shows_the_other_time(
        &renderer,
        &drawn(true, "earlier"),
        80_000,
        &drawn(true, "moved"),
        72_000,
    );
    assert_ne!(
        on_cpu(&drawn(true, "earlier"), 80_000),
        on_cpu(&drawn(false, "earlier"), 80_000),
        "the move is blurred"
    );
    assert_eq!(
        on_cpu(&drawn(true, "earlier"), 100_000),
        on_cpu(&drawn(false, "earlier"), 100_000),
        "still around the shifted time"
    );
}

fn board(id: &str, offset: &str) -> String {
    format!(
        r#"{{ "id": "{id}", "op": {{ "type": "generator", "generator": {{ "type": "effect", "effect": {{
              "id": "alpha2.generator.checkerboard", "version": 1, "params": {{
                "size": {}, "offset": {offset} }} }} }} }} }}"#,
        constant(r#"{ "type": "float", "value": 0.25 }"#),
    )
}

fn board_sliding_from(start: i64) -> String {
    format!(
        r#"{{ "mode": "keyframes", "keyframes": [
            {{ "time": {start}, "value": {{ "type": "vec2", "value": [0, 0] }},
               "interpolation": {{ "type": "linear" }} }},
            {{ "time": {}, "value": {{ "type": "vec2", "value": [0.25, 0] }},
               "interpolation": {{ "type": "hold" }} }} ] }}"#,
        start + 60_000
    )
}

fn moved(input: &str, motion_blur: bool) -> String {
    format!(
        r#"{{ "id": "moved", "op": {{ "type": "transform", "input": "{input}", "motion_blur": {motion_blur},
              "transform": {{ "position": {}, "scale": {} }} }} }}"#,
        sliding(30_000),
        constant(r#"{ "x": 0.25, "y": 0.25 }"#)
    )
}

#[test]
fn a_generator_node_under_a_blurred_transform_under_an_offset_is_drawn_as_it_was() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let drawn = |motion_blur: bool, output: &str| {
        project(
            "",
            &look(
                &[
                    board("board", &board_sliding_from(0)),
                    moved("board", motion_blur),
                    offset("board-earlier", "board", -8_000),
                    offset("earlier", "moved", -8_000),
                ],
                output,
            ),
            &shows_look("white", ""),
        )
    };
    assert_shows_the_other_time(
        &renderer,
        &drawn(false, "board-earlier"),
        80_000,
        &drawn(false, "board"),
        72_000,
    );
    assert_shows_the_other_time(
        &renderer,
        &drawn(true, "earlier"),
        80_000,
        &drawn(true, "moved"),
        72_000,
    );
    assert_ne!(
        on_cpu(&drawn(true, "earlier"), 80_000),
        on_cpu(&drawn(false, "earlier"), 80_000),
        "the move is blurred"
    );
}

#[test]
fn a_blurred_transform_over_an_offset_places_the_earlier_picture_around_the_frame_time() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let over_the_offset = |motion_blur: bool| {
        project(
            "",
            &look(
                &[
                    board("board", &board_sliding_from(0)),
                    offset("board-earlier", "board", -8_000),
                    moved("board-earlier", motion_blur),
                ],
                "moved",
            ),
            &shows_look("white", ""),
        )
    };
    let over_a_later_board = project(
        "",
        &look(
            &[
                board("late-board", &board_sliding_from(8_000)),
                moved("late-board", true),
            ],
            "moved",
        ),
        &shows_look("white", ""),
    );
    let blurred = on_cpu(&over_the_offset(true), 80_000);
    assert_eq!(blurred, on_cpu(&over_a_later_board, 80_000));
    assert_ne!(blurred, on_cpu(&over_the_offset(false), 80_000));
    assert_eq!(
        on_gpu(&renderer, &over_the_offset(true), 80_000),
        on_gpu(&renderer, &over_a_later_board, 80_000)
    );
}

#[test]
fn a_still_generator_node_under_any_offset_has_one_key() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    renderer.set_result_cache_budget(1 << 24);
    let under_offset = |ticks: i64| {
        project(
            "",
            &look(
                &[
                    board(
                        "board",
                        &constant(r#"{ "type": "vec2", "value": [0.1, 0] }"#),
                    ),
                    offset("earlier", "board", ticks),
                ],
                "earlier",
            ),
            &shows_look("white", ""),
        )
    };
    let drawn_nodes = |project: &EngineProject, time: i64| {
        let before = renderer.diagnostics().graph_nodes;
        on_gpu(&renderer, project, time);
        renderer.diagnostics().graph_nodes - before
    };
    assert!(drawn_nodes(&under_offset(-8_000), 120_000) > 0);
    assert_eq!(
        drawn_nodes(&under_offset(-8_000), 124_000),
        0,
        "another frame time"
    );
    assert_eq!(
        drawn_nodes(&under_offset(-16_000), 120_000),
        0,
        "another offset"
    );
}

#[test]
fn a_clip_marked_for_motion_blur_blurs_what_its_composition_shows_from_its_motion_at_the_frame_time()
 {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let moving_until_116000 = format!(
        r#", "visual": {{ "position": {}, "scale": {} }}"#,
        sliding(116_000),
        constant(r#"{ "x": 0.5, "y": 0.5 }"#)
    );
    let clip = |motion_blur: bool| {
        format!(
            r#"{{ "id": "c", "source_id": "square", "timeline_range": {{ "start": 60000, "end": 180000 }},
                  "source_range": {{ "start": 8000, "end": 128000 }}, "composition": {{ "id": "look" }},
                  "motion_blur": {motion_blur} {moving_until_116000} }}"#
        )
    };
    let shifted = |motion_blur: bool| {
        project(
            "",
            &look(&[clip_node(), offset("earlier", "clip", -8_000)], "earlier"),
            &clip(motion_blur),
        )
    };
    let read_at_that_time = project(
        "",
        &look(&[media("earlier", "square", 0)], "earlier"),
        &clip(true),
    );
    for time in [80_000, 112_000] {
        let blurred = on_cpu(&shifted(true), time);
        assert_eq!(blurred, on_cpu(&read_at_that_time, time), "{time}");
        assert_ne!(blurred, on_cpu(&shifted(false), time), "{time}");
        assert_eq!(
            on_gpu(&renderer, &shifted(true), time),
            on_gpu(&renderer, &read_at_that_time, time),
            "{time}"
        );
    }
    assert_eq!(
        on_cpu(&shifted(true), 120_000),
        on_cpu(&shifted(false), 120_000),
        "the clip moved at the shifted time and is still at the frame time"
    );
}
