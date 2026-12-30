//! Layout image boxes showing a generator node's inputs.

use super::*;
use crate::{EngineProject, FramesWithText, TextTextures};

const W: u32 = 320;
const H: u32 = 180;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

fn presented_square() -> Vec<u8> {
    let (left, side) = ((W - H) / 2, H);
    (0..H)
        .flat_map(|y| {
            (0..W).flat_map(move |x| {
                if x < left || x >= left + side {
                    return [0; 4];
                }
                match (x - left < side / 2, y < side / 2) {
                    (true, true) => RED,
                    (false, true) => GREEN,
                    (true, false) => BLUE,
                    (false, false) => WHITE,
                }
            })
        })
        .collect()
}

fn c(value: &str) -> String {
    format!(r#"{{ "mode": "constant", "value": {value} }}"#)
}

fn px(value: u32) -> String {
    c(&format!(r#""{value}px""#))
}

fn panel(image: &str, extra: &str) -> String {
    format!(
        r#"{{ "type": "layout", "root": {{ "children": [ {{
            "position": "absolute", "inset": {{ "left": {left}, "top": {top} }},
            "width": {width}, "height": {height},
            "image": {{ "input": "photo" {image} }} {extra} }} ] }} }}"#,
        left = px(20),
        top = px(20),
        width = px(160),
        height = px(80),
    )
}

fn project(generator: &str, media: &str, extra_sources: &str) -> EngineProject {
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": {W}, "height": {H}, "frame_rate": {{ "num": 30, "den": 1 }},
                         "sample_rate": 48000 }},
          "sources": [
            {{ "id": "grey", "kind": "generated", "generator": {{ "type": "fill", "paint": {{
               "type": "solid", "color": {{ "red": 0.4, "green": 0.4, "blue": 0.4, "alpha": 1 }} }} }} }},
            {{ "id": "photo", "kind": "image", "locator": "photo.png",
               "fingerprint": {{ "streams": {{ "video": {{ "width": 100, "height": 100 }} }} }} }},
            {{ "id": "card", "kind": "composition", "composition": "card" }} {extra_sources}
          ],
          "compositions": [ {{ "id": "card", "output": "panel", "nodes": [
            {{ "id": "photo", "op": {media} }},
            {{ "id": "panel", "op": {{ "type": "generator", "generator": {generator},
               "inputs": {{ "photo": "photo" }} }} }} ] }} ],
          "timeline": {{ "tracks": [
            {{ "id": "t0", "name": "Back", "kind": "video", "clips": [
              {{ "id": "back", "source_id": "grey", "timeline_range": {{ "start": 0, "end": 240000 }},
                 "source_range": {{ "start": 0, "end": 240000 }} }} ] }},
            {{ "id": "t1", "name": "Front", "kind": "video", "clips": [
              {{ "id": "front", "source_id": "card", "timeline_range": {{ "start": 0, "end": 240000 }},
                 "source_range": {{ "start": 0, "end": 240000 }} }} ] }}
          ] }}
        }}"#
    );
    let project = alpha2_model::Project::from_json(&json).expect("a valid project");
    let saved = serde_json::to_string(&project).expect("serializes");
    assert_eq!(
        alpha2_model::Project::from_json(&saved).expect("reloads"),
        project
    );
    EngineProject::new(project).expect("indexed")
}

const STILL: &str = r#"{ "type": "media", "source_id": "photo" }"#;

struct Cpu<'a>(&'a alpha2_render::CpuSource);

impl FrameProvider for Cpu<'_> {
    fn texture_for(&self, _: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        Some(SourceView::cpu(self.0))
    }
}

struct Gpu<'a>(&'a wgpu::TextureView);

impl FrameProvider for Gpu<'_> {
    fn texture_for(&self, _: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        Some(SourceView::from_wgpu(self.0))
    }
}

fn size() -> RenderSize {
    RenderSize::new(W, H).expect("size")
}

fn on_cpu(project: &EngineProject, ticks: i64) -> Vec<u8> {
    let renderer = alpha2_render::CpuRenderer::new(2);
    let source = alpha2_render::CpuSource::image(Arc::new(
        alpha2_render::CpuImage::from_premultiplied_rgba8(size(), &presented_square())
            .expect("picture"),
    ));
    let mut texts = TextTextures::new();
    let frame = project.evaluate(MediaTime(ticks)).expect("evaluates");
    texts.prepare(&renderer, &frame, size()).expect("prepared");
    renderer
        .render_frame(size(), &frame, &FramesWithText::new(&Cpu(&source), &texts))
        .expect("frame renders")
        .texture
        .expect("a complete frame")
        .read_rgba8()
}

fn on_gpu(renderer: &Renderer, project: &EngineProject, ticks: i64) -> Vec<u8> {
    let picture = rgba_image_texture(renderer, size(), &presented_square())
        .create_view(&wgpu::TextureViewDescriptor::default());
    let mut texts = TextTextures::new();
    let frame = project.evaluate(MediaTime(ticks)).expect("evaluates");
    texts.prepare(renderer, &frame, size()).expect("prepared");
    let gpu = gpu();
    let scope = gpu.device().push_error_scope(wgpu::ErrorFilter::Validation);
    let output = renderer
        .render_frame(size(), &frame, &FramesWithText::new(&Gpu(&picture), &texts))
        .expect("frame renders");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    read_rgba8(renderer, &output.texture.expect("a complete frame"))
}

fn gpu_renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("the built-ins compile");
    renderer
}

fn at(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let index = ((y * W + x) * 4) as usize;
    pixels[index..index + 4].try_into().expect("a pixel")
}

fn near(actual: [u8; 4], expected: [u8; 4]) -> bool {
    actual
        .iter()
        .zip(expected)
        .all(|(actual, expected)| actual.abs_diff(expected) <= 3)
}

type Expected = (u32, u32, Option<[u8; 4]>);

fn assert_colors(pixels: &[u8], expected: &[Expected], what: &str) {
    let backdrop = at(pixels, W - 4, H - 4);
    for &(x, y, color) in expected {
        let color = color.unwrap_or(backdrop);
        assert!(
            near(at(pixels, x, y), color),
            "{what}: ({x}, {y}) is {:?}, not {color:?}",
            at(pixels, x, y)
        );
    }
}

fn fits() -> Vec<(&'static str, Vec<Expected>)> {
    let outside = [(10, 10, None), (100, 110, None), (190, 60, None)];
    let with_outside =
        |inside: &[Expected]| inside.iter().chain(&outside).copied().collect::<Vec<_>>();
    vec![
        (
            r#", "fit": "fill""#,
            with_outside(&[
                (40, 30, Some(RED)),
                (160, 30, Some(GREEN)),
                (40, 90, Some(BLUE)),
                (160, 90, Some(WHITE)),
            ]),
        ),
        (
            r#", "fit": "contain""#,
            with_outside(&[
                (50, 60, None),
                (150, 60, None),
                (70, 30, Some(RED)),
                (130, 30, Some(GREEN)),
                (70, 90, Some(BLUE)),
                (130, 90, Some(WHITE)),
            ]),
        ),
        (
            r#", "fit": "cover""#,
            with_outside(&[
                (40, 30, Some(RED)),
                (160, 30, Some(GREEN)),
                (40, 90, Some(BLUE)),
                (160, 90, Some(WHITE)),
            ]),
        ),
        (
            r#", "fit": "none""#,
            with_outside(&[
                (40, 60, None),
                (160, 60, None),
                (60, 30, Some(RED)),
                (140, 30, Some(GREEN)),
                (60, 90, Some(BLUE)),
                (140, 90, Some(WHITE)),
            ]),
        ),
        (
            r#", "fit": "scale_down""#,
            with_outside(&[(50, 60, None), (70, 30, Some(RED)), (130, 90, Some(WHITE))]),
        ),
        (
            r#", "fit": "cover", "position": { "mode": "constant", "value": { "x": 0, "y": 0 } }"#,
            with_outside(&[(40, 90, Some(RED)), (160, 90, Some(GREEN))]),
        ),
        (
            r#", "fit": "contain", "position": { "mode": "constant", "value": { "x": 1, "y": 0.5 } }"#,
            with_outside(&[(90, 60, None), (110, 30, Some(RED)), (170, 90, Some(WHITE))]),
        ),
        (
            "",
            with_outside(&[(40, 30, Some(RED)), (160, 90, Some(WHITE))]),
        ),
    ]
}

#[test]
fn each_fit_sizes_and_places_the_picture_as_css_object_fit_does_on_the_cpu() {
    for (image, expected) in fits() {
        let pixels = on_cpu(&project(&panel(image, ""), STILL, ""), 0);
        assert_colors(&pixels, &expected, image);
    }
}

#[test]
fn each_fit_sizes_and_places_the_picture_as_css_object_fit_does_on_the_gpu() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    for (image, expected) in fits() {
        let pixels = on_gpu(&renderer, &project(&panel(image, ""), STILL, ""), 0);
        assert_colors(&pixels, &expected, image);
    }
}

#[test]
fn a_picture_follows_its_boxs_rounded_overflow_clip_path_and_opacity() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let rounded = format!(r#", "overflow": "hidden", "border_radius": {}"#, px(40));
    let clipped = r#", "clip_path": { "shape": { "type": "ellipse",
        "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
        "size": { "mode": "constant", "value": { "x": 1, "y": 1 } } } }"#;
    let faded = format!(r#", "opacity": {}"#, c("0.5"));
    for (extra, expected) in [
        (
            rounded.as_str(),
            vec![
                (22, 22, None),
                (178, 98, None),
                (40, 40, Some(RED)),
                (160, 80, Some(WHITE)),
            ],
        ),
        (
            clipped,
            vec![
                (25, 25, None),
                (175, 95, None),
                (60, 50, Some(RED)),
                (140, 70, Some(WHITE)),
            ],
        ),
    ] {
        let project = project(&panel(r#", "fit": "fill""#, extra), STILL, "");
        assert_colors(&on_cpu(&project, 0), &expected, extra);
        assert_colors(&on_gpu(&renderer, &project, 0), &expected, extra);
    }
    let project = project(&panel(r#", "fit": "fill""#, &faded), STILL, "");
    for pixels in [on_cpu(&project, 0), on_gpu(&renderer, &project, 0)] {
        let [backdrop, red] = [at(&pixels, W - 4, H - 4), at(&pixels, 40, 30)];
        assert!(
            (backdrop[0] + 40..230).contains(&red[0]) && (20..backdrop[1] - 10).contains(&red[1]),
            "{red:?} over {backdrop:?}"
        );
    }
}

struct Seconds {
    pictures: Vec<(i64, wgpu::TextureView)>,
    asked: std::cell::RefCell<Vec<i64>>,
}

impl Seconds {
    fn new(renderer: &Renderer, seconds: &[i64]) -> Self {
        let pictures = seconds
            .iter()
            .map(|&second| {
                let red = u8::try_from(second * 40).expect("a code");
                let view = rgba_image_texture(
                    renderer,
                    size(),
                    &[red, 0, 0, 255].repeat((W * H) as usize),
                )
                .create_view(&wgpu::TextureViewDescriptor::default());
                (second * 24_000, view)
            })
            .collect();
        Self {
            pictures,
            asked: std::cell::RefCell::default(),
        }
    }
}

impl FrameProvider for Seconds {
    fn texture_for(&self, source: &SourceId, time: MediaTime) -> Option<SourceView<'_>> {
        assert_eq!(source.as_str(), "video");
        self.asked.borrow_mut().push(time.ticks());
        self.pictures
            .iter()
            .find(|(at, _)| *at == time.ticks())
            .map(|(_, view)| SourceView::from_wgpu(view))
    }
}

#[test]
fn a_video_in_a_box_shows_the_frames_of_its_retimed_media_node() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let video = r#", { "id": "video", "kind": "video", "locator": "video.mp4" }"#;
    let reversed = r#"{ "type": "media", "source_id": "video", "time_map": { "keyframes": [
        { "time": 0, "source_time": 96000, "interpolation": { "type": "linear" } },
        { "time": 96000, "source_time": 0, "interpolation": { "type": "linear" } } ] } }"#;
    let in_box = project(&panel(r#", "fit": "cover""#, ""), reversed, video);
    let frames = Seconds::new(&renderer, &[0, 1, 2, 3, 4]);
    for (ticks, second) in [(0, 4), (24_000, 3), (48_000, 2), (96_000, 0)] {
        let size = size();
        let frame = in_box.evaluate(MediaTime(ticks)).expect("evaluates");
        let mut texts = TextTextures::new();
        texts.prepare(&renderer, &frame, size).expect("prepared");
        frames.asked.borrow_mut().clear();
        let output = renderer
            .render_frame(size, &frame, &FramesWithText::new(&frames, &texts))
            .expect("frame renders");
        let pixels = read_rgba8(&renderer, &output.texture.expect("a complete frame"));
        assert_eq!(*frames.asked.borrow(), [second * 24_000], "{ticks}");
        let red = u8::try_from(second * 40).expect("a code");
        assert_colors(
            &pixels,
            &[
                (100, 60, Some([red, 0, 0, 255])),
                (10, 10, None),
                (100, 110, None),
            ],
            &format!("{ticks}"),
        );
    }
}

#[test]
fn a_picture_shows_where_its_box_moves_to_however_large_its_group_is() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins compile");
    let group = |left: i32, width: u32, place: &str, more: &str| {
        let signed = |value: i32| c(&format!(r#""{value}px""#));
        format!(
            r#"{{ "type": "layout", "root": {{ "children": [ {{
                "position": "absolute", "inset": {{ "left": {left}, "top": {top} }},
                "width": {width}, "height": {height} {place}, "children": [
                  {{ "width": {width}, "height": {height}, "flex_shrink": {rigid},
                     "image": {{ "input": "photo", "fit": "fill" }} }} {more} ] }} ] }} }}"#,
            left = signed(left),
            top = px(40),
            width = px(width),
            height = px(100),
            rigid = c("0"),
        )
    };
    let moved = |left: i32| {
        format!(
            r#", "translate": {}"#,
            c(&format!(r#"{{ "x": "{left}px", "y": 0 }}"#))
        )
    };
    let small = format!(
        r#"{}, "scale": {}"#,
        moved(-10),
        c(r#"{ "x": 0.5, "y": 0.5 }"#)
    );
    let far = format!(
        r#", {{ "position": "absolute", "inset": {{ "left": {}, "top": {} }}, "width": {}, "height": {},
               "background": {} }}"#,
        px(0),
        px(500),
        px(10),
        px(10),
        c(r##""#ffffff""##),
    );
    for (what, reference, drawn) in [
        (
            "a wide picture panned",
            group(-500, 960, "", ""),
            group(0, 960, &moved(-500), ""),
        ),
        (
            "a picture in a tall group",
            group(20, 200, &small, ""),
            group(20, 200, &small, &far),
        ),
    ] {
        let [reference, drawn] = [reference, drawn].map(|generator| {
            let project = project(&generator, STILL, "");
            [on_gpu(&renderer, &project, 0), on_cpu(&project, 0)]
        });
        for (name, (reference, drawn)) in ["gpu", "cpu"].iter().zip(reference.iter().zip(&drawn)) {
            let apart = reference
                .iter()
                .zip(drawn)
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(apart <= Some(2), "{what}, {name}: {apart:?}");
            let colors = reference.as_chunks::<4>().0;
            assert!(colors.contains(&GREEN) && colors.contains(&WHITE), "{what}");
        }
    }
}
