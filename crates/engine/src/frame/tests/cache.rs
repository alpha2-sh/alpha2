//! The result cache: pictures are kept only when sources are keyed, and cache intent is honoured.

use std::collections::BTreeMap;

use alpha2_eval::{ActiveClip, FrameDesc};
use alpha2_media::SourceId;
use alpha2_model::{CacheIntent, ClipBlendMode, ClipEffect, ClipId, EffectValue, TrackId, Vec2};
use alpha2_render::{CpuImage, CpuRenderer, RenderCacheKey, RenderSize, Renderer, SourceView};
use alpha2_time::MediaTime;

use super::super::{FrameProvider, FrameRenderer};
use super::text_look::{caption_track, fixture_texts};
use super::{
    CaptionFrames, chain, constant_params, gpu, gpu_test_lock, leak, read_rgba8, rgba_texture,
    runtime_tint_effect, visual,
};
use crate::text::TextUpload;

struct Source<'a> {
    id: SourceId,
    view: &'a wgpu::TextureView,
    keyed: bool,
}

impl FrameProvider for Source<'_> {
    fn texture_for(&self, source: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        (source == &self.id).then_some(SourceView::from_wgpu(self.view))
    }

    fn source_key(&self, source: &SourceId, time: MediaTime) -> Option<RenderCacheKey> {
        (self.keyed && source == &self.id)
            .then(|| RenderCacheKey::source(u64::try_from(time.ticks()).expect("non-negative") + 1))
    }
}

fn frame(source: &SourceId, cache: CacheIntent, opacity: f32) -> FrameDesc<'static> {
    FrameDesc {
        background: Some(alpha2_model::Rgb::BLACK),
        blend_space: alpha2_model::BlendSpace::LinearLight,
        canvas: None,
        time: MediaTime::ZERO,
        visual: vec![ActiveClip {
            adjustment: false,
            data: alpha2_eval::SampleContext::NONE,
            correction: None,
            motion: None,
            clip_id: leak(ClipId::new("clip").expect("valid ID")),
            source_id: leak(source.clone()),
            track_id: leak(TrackId::new("track").expect("valid ID")),
            source_time: MediaTime::ZERO,
            visual: Some(visual(Vec2::new(1.0, 1.0), opacity)),
            composition: chain(
                Vec::leak(vec![ClipEffect {
                    id: "test.tint".into(),
                    version: 1,
                    resources: BTreeMap::new(),
                    params: constant_params([("tint", EffectValue::Color([0.5, 1.0, 1.0, 1.0]))]),
                }]),
                MediaTime::ZERO,
            ),
            blend_mode: ClipBlendMode::Normal,
            cache,
            masks: &[],
            matte: None,
            is_matte: false,
            drawn: true,
            shown: true,
            covered: false,
            covers: false,
            generator: None,
            plan: None,
            source_composition: None,
            frame_interpolation: alpha2_model::FrameInterpolation::Hold,
        }],
        audio: Vec::new(),
        transitions: Vec::new(),
        captions: Vec::new(),
        shutter: None,
    }
}

#[test]
fn frames_are_kept_only_from_keyed_sources_and_as_clips_ask() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(runtime_tint_effect(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
    )))
    .expect("effect compiles");
    renderer.set_result_cache_budget(1 << 20);
    let texture = rgba_texture(&renderer, [200, 100, 50, 255]);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let id = SourceId::new("source").expect("valid ID");
    let size = RenderSize::new(4, 4).expect("size");
    let render = |provider: &Source<'_>, cache, opacity| {
        let nodes = renderer.diagnostics().graph_nodes;
        let output = renderer
            .render_frame(size, &frame(&id, cache, opacity), provider)
            .expect("renders")
            .texture
            .expect("complete");
        (
            read_rgba8(&renderer, &output),
            renderer.diagnostics().graph_nodes - nodes,
        )
    };

    let unkeyed = Source {
        id: id.clone(),
        view: &view,
        keyed: false,
    };
    let (live, _) = render(&unkeyed, CacheIntent::Auto, 1.0);
    let stats = renderer.result_cache_stats();
    assert_eq!(
        (stats.inserts, stats.ineligible),
        (0, 2),
        "clip picture and frame"
    );

    let keyed = Source {
        id: id.clone(),
        view: &view,
        keyed: true,
    };
    let (first, drawn) = render(&keyed, CacheIntent::Auto, 1.0);
    assert_eq!(first, live, "keys change nothing that renders");
    assert_eq!(drawn, 2);
    assert_eq!(renderer.result_cache_stats().inserts, 2);
    let (again, drawn) = render(&keyed, CacheIntent::Auto, 1.0);
    assert_eq!((again, drawn), (live.clone(), 0), "the frame is found");
    let (_, drawn) = render(&keyed, CacheIntent::Auto, 0.5);
    assert_eq!(drawn, 1);

    let hits = renderer.result_cache_stats().hits;
    let (bypassed, drawn) = render(&keyed, CacheIntent::Bypass, 1.0);
    assert_eq!((bypassed, drawn), (live, 2));
    assert_eq!(renderer.result_cache_stats().hits, hits);
}

struct Still<'a> {
    id: SourceId,
    view: &'a wgpu::TextureView,
}

impl FrameProvider for Still<'_> {
    fn texture_for(&self, source: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        (source == &self.id).then_some(SourceView::from_wgpu(self.view))
    }

    fn source_key(&self, source: &SourceId, _: MediaTime) -> Option<RenderCacheKey> {
        (source == &self.id).then_some(RenderCacheKey::source(1))
    }
}

fn frame_at(source: &SourceId, seconds: i64) -> FrameDesc<'static> {
    let time = MediaTime::from_ticks(seconds * alpha2_time::TICKS_PER_SECOND);
    let mut frame = frame(source, CacheIntent::Auto, 1.0);
    frame.time = time;
    frame.visual[0].composition = frame.visual[0]
        .composition
        .map(|composition| alpha2_eval::ActiveComposition::new(composition.plan(), time));
    frame
}

#[test]
fn a_still_under_an_effect_that_cannot_read_the_time_is_found_in_later_frames() {
    let _lock = gpu_test_lock();
    let id = SourceId::new("source").expect("valid ID");
    let size = RenderSize::new(4, 4).expect("size");
    // A body that reads `time`, `time_ticks` or their uniform, however indirectly, is drawn again
    // every frame.
    for (body, found) in [
        (
            "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
            true,
        ),
        (
            "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint * min(time(), 1.0); }",
            false,
        ),
        (
            "fn effect(_uv: vec2f, src: vec4f) -> vec4f { \
             return src * params.tint * min(runtime.resolution_time.z, 1.0); }",
            false,
        ),
        (
            "fn effect(_uv: vec2f, src: vec4f) -> vec4f { \
             return src * params.tint * f32(min(time_ticks().x, 1u)); }",
            false,
        ),
    ] {
        let renderer = Renderer::new(gpu());
        pollster::block_on(renderer.register_effect(runtime_tint_effect(body)))
            .expect("effect compiles");
        renderer.set_result_cache_budget(1 << 20);
        let texture = rgba_texture(&renderer, [200, 100, 50, 255]);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let still = Still {
            id: id.clone(),
            view: &view,
        };
        let render = |seconds| {
            let nodes = renderer.diagnostics().graph_nodes;
            let output = renderer
                .render_frame(size, &frame_at(&id, seconds), &still)
                .expect("renders")
                .texture
                .expect("complete");
            (
                read_rgba8(&renderer, &output),
                renderer.diagnostics().graph_nodes - nodes,
            )
        };
        let (first, drawn) = render(1);
        assert_eq!(drawn, 2, "{body}");
        let (later, drawn) = render(2);
        if found {
            assert_eq!((later, drawn), (first, 0), "{body}");
            assert_eq!(renderer.result_cache_stats().hits, 1, "{body}");
        } else {
            assert_eq!(drawn, 2, "{body}");
            assert_eq!(renderer.result_cache_stats().hits, 0, "{body}");
        }
    }
}

#[test]
fn film_grain_is_new_in_every_frame_of_a_long_timeline() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins compile");
    renderer.set_result_cache_budget(1 << 20);
    let texture = rgba_texture(&renderer, [128, 128, 128, 255]);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let id = SourceId::new("source").expect("valid ID");
    let still = Still {
        id: id.clone(),
        view: &view,
    };
    let size = RenderSize::new(4, 4).expect("size");
    let effects: &'static [ClipEffect] = Vec::leak(vec![ClipEffect {
        id: "alpha2.effect.film-grain".into(),
        version: 1,
        resources: BTreeMap::new(),
        params: constant_params([
            ("amount", EffectValue::Float(0.5)),
            ("size", EffectValue::Float(0.5)),
        ]),
    }]);
    // At 2^18 s (about 73 hours) f32 seconds are 1/32 s apart, so 60 fps frames would pair up.
    let start = (1_i64 << 18) * alpha2_time::TICKS_PER_SECOND;
    let frames = (0..5)
        .map(|index| {
            let time = MediaTime::from_ticks(start + index * alpha2_time::TICKS_PER_SECOND / 60);
            let mut frame = frame(&id, CacheIntent::Auto, 1.0);
            frame.time = time;
            frame.visual[0].composition = chain(effects, time);
            let output = renderer
                .render_frame(size, &frame, &still)
                .expect("renders")
                .texture
                .expect("complete");
            read_rgba8(&renderer, &output)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        renderer.result_cache_stats().hits,
        0,
        "no frame is another's"
    );
    for (index, pair) in frames.windows(2).enumerate() {
        assert_ne!(
            pair[0],
            pair[1],
            "frames {index} and {} draw new grain",
            index + 1
        );
    }
}

#[test]
fn a_held_caption_is_found_in_later_frames_until_its_text_or_fonts_change() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    renderer.set_result_cache_budget(1 << 24);
    let project = super::caption_project();
    let font = std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font");
    let mut captions = crate::TextTextures::new();
    captions
        .add_font("Alpha2 Fixture", font.clone(), 0)
        .expect("font");
    let size = RenderSize::new(160, 90).expect("size");
    let render = |captions: &mut crate::TextTextures, ticks: i64| {
        let frame = project
            .evaluate(MediaTime::from_ticks(ticks))
            .expect("frame");
        captions.prepare(&renderer, &frame, size).expect("captions");
        let nodes = renderer.diagnostics().graph_nodes;
        let output = renderer
            .render_frame(size, &frame, &super::CaptionFrames(captions))
            .expect("frame renders");
        (
            read_rgba8(&renderer, &output.texture.expect("complete")),
            renderer.diagnostics().graph_nodes - nodes,
        )
    };
    let (first, drawn) = render(&mut captions, 0);
    assert!(drawn > 0);
    assert_eq!(renderer.result_cache_stats().ineligible, 0);
    for ticks in [4_000, 116_000] {
        let (held, drawn) = render(&mut captions, ticks);
        assert_eq!((held == first, drawn), (true, 0), "at {ticks}");
    }
    let (second, drawn) = render(&mut captions, 120_000);
    assert!(drawn > 0);
    assert_ne!(second, first);
    let (_, again) = render(&mut captions, 124_000);
    assert_eq!(again, 0);
    // Another font set may draw other glyphs, so the frame is drawn again in full.
    captions
        .add_font("Alpha2 Fixture Again", font, 0)
        .expect("font");
    let (_, redrawn) = render(&mut captions, 124_000);
    assert_eq!(redrawn, drawn, "a new font set is drawn again");
}

/// A generated picture keeps one cache key across frames; over a fade only the frame is redrawn.
#[test]
fn a_generated_picture_is_found_in_later_frames() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    renderer.set_result_cache_budget(1 << 20);
    let project = alpha2_model::Project::from_json(
        r#"{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": { "width": 16, "height": 8, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
          "sources": [
            { "id": "backdrop", "kind": "generated", "generator": { "type": "fill", "paint": {
                "type": "linear_gradient", "start": { "x": 0, "y": 0.5 }, "end": { "x": 1, "y": 0.5 },
                "stops": [
                  { "offset": 0, "color": { "red": 0, "green": 0, "blue": 1, "alpha": 1 } },
                  { "offset": 1, "color": { "red": 1, "green": 1, "blue": 0, "alpha": 1 } }
                ] } } }
          ],
          "timeline": { "tracks": [
            { "id": "t", "name": "T", "kind": "video", "clips": [
              { "id": "c", "source_id": "backdrop", "timeline_range": { "start": 0, "end": 240000 },
                "source_range": { "start": 0, "end": 240000 },
                "visual": {
                  "position": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                  "anchor": { "x": 0.5, "y": 0.5 },
                  "scale": { "mode": "constant", "value": { "x": 1, "y": 1 } },
                  "rotation_degrees": { "mode": "constant", "value": 0 },
                  "opacity": { "mode": "keyframes", "keyframes": [
                    { "time": 0, "value": 0, "interpolation": { "type": "linear" } },
                    { "time": 120000, "value": 1, "interpolation": { "type": "hold" } } ] } } } ],
              "transitions": [] }
          ] }
        }"#,
    )
    .expect("a valid project");
    let project = crate::EngineProject::new(project).expect("indexed");
    let size = RenderSize::new(16, 8).expect("size");
    let render = |ticks: i64| {
        let frame = project
            .evaluate(MediaTime::from_ticks(ticks))
            .expect("evaluated");
        let nodes = renderer.diagnostics().graph_nodes;
        let output = renderer
            .render_frame(size, &frame, &super::MissingFrames)
            .expect("renders");
        assert!(output.report.is_complete(), "at {ticks}");
        (
            read_rgba8(&renderer, &output.texture.expect("complete")),
            renderer.diagnostics().graph_nodes - nodes,
        )
    };
    let (_, drawn) = render(4_000);
    assert_eq!(drawn, 2);
    assert_eq!(renderer.result_cache_stats().ineligible, 0);
    let (_, drawn) = render(8_000);
    assert_eq!(drawn, 1, "the generated picture is found a frame later");
    assert_eq!(renderer.result_cache_stats().hits, 1);
    let (opaque, drawn) = render(124_000);
    assert_eq!(drawn, 1);
    let (later, drawn) = render(236_000);
    assert_eq!((later, drawn), (opaque, 0), "the whole frame is found");
}

trait KeepsResults: FrameRenderer + TextUpload {
    fn keep(&self, bytes: u64);
    fn hits(&self) -> u64;
    fn drawn_nodes(&self) -> u64;
    fn pixels(&self, picture: &Self::Image) -> Vec<u8>;
}

impl KeepsResults for Renderer {
    fn keep(&self, bytes: u64) {
        self.set_result_cache_budget(bytes);
    }

    fn hits(&self) -> u64 {
        self.result_cache_stats().hits
    }

    fn drawn_nodes(&self) -> u64 {
        self.diagnostics().graph_nodes
    }

    fn pixels(&self, picture: &Self::Image) -> Vec<u8> {
        read_rgba8(self, picture)
    }
}

impl KeepsResults for CpuRenderer {
    fn keep(&self, bytes: u64) {
        self.set_result_cache_budget(bytes);
    }

    fn hits(&self) -> u64 {
        self.result_cache_stats().hits
    }

    fn drawn_nodes(&self) -> u64 {
        self.stats().nodes
    }

    fn pixels(&self, picture: &Self::Image) -> Vec<u8> {
        let picture: &CpuImage = picture;
        picture.read_rgba8()
    }
}

pub(super) fn builtin_gpu_renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("the built-ins compile");
    renderer
}

const FRAME: RenderSize = RenderSize {
    width: 160,
    height: 90,
};

#[derive(Debug, Eq, PartialEq)]
struct FrameWork {
    hits: u64,
    drawn_nodes: u64,
}

fn work_per_frame<R: KeepsResults>(
    renderer: &R,
    project: &crate::EngineProject,
    budget: u64,
    frames: &[i64],
) -> (Vec<FrameWork>, Vec<Vec<u8>>) {
    renderer.keep(budget);
    let mut texts = fixture_texts();
    frames
        .iter()
        .map(|index| {
            let frame = project
                .evaluate(MediaTime::from_ticks(index * 4_000))
                .expect("frame");
            texts.prepare(renderer, &frame, FRAME).expect("texts");
            let before = (renderer.hits(), renderer.drawn_nodes());
            let output = renderer
                .render_frame(FRAME, &frame, &CaptionFrames(&texts))
                .expect("frame renders");
            (
                FrameWork {
                    hits: renderer.hits() - before.0,
                    drawn_nodes: renderer.drawn_nodes() - before.1,
                },
                renderer.pixels(&output.texture.expect("complete")),
            )
        })
        .unzip()
}

fn work_with_a_cache<R: KeepsResults>(
    renderer: &R,
    project: &crate::EngineProject,
) -> Vec<FrameWork> {
    let frames = [0, 1, 2, 3];
    let (work, kept) = work_per_frame(renderer, project, 1 << 24, &frames);
    let (_, live) = work_per_frame(renderer, project, 0, &frames);
    assert_ne!(live[0], live[1], "the picture under it moves");
    assert!(kept == live, "the cache changes a pixel");
    work
}

pub(super) fn over_a_moving_picture(clip: &str, tracks: &str) -> crate::EngineProject {
    let document = r##"{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": { "width": 160, "height": 90, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
          "sources": [ { "id": "back", "kind": "generated", "generator": { "type": "shapes", "items": [
              { "type": "rectangle", "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                "size": { "mode": "constant", "value": { "x": 1, "y": 1 } } },
              { "type": "fill", "paint": { "mode": "keyframes", "keyframes": [
                  { "time": 0, "value": "#204060", "interpolation": { "type": "linear" } },
                  { "time": 240000, "value": "#e0c0a0", "interpolation": { "type": "linear" } } ] } } ] } } ],
          "timeline": { "tracks": [ { "id": "v", "name": "V", "kind": "video", "clips": [
              { "id": "c", "source_id": "back", "timeline_range": { "start": 0, "end": 240000 },
                "source_range": { "start": 0, "end": 240000 } CLIP } ] } TRACKS ] }
        }"##
        .replace("CLIP", clip)
        .replace("TRACKS", tracks);
    let project = alpha2_model::Project::from_json(&document).expect("a valid project");
    crate::EngineProject::new(project).expect("indexed")
}

fn a_held_shadow_is_drawn_once<R: KeepsResults>(renderer: &R) {
    let caption = |shadows: &str| {
        over_a_moving_picture(
            "",
            &caption_track(
                &format!(
                    r#"{{ "font_size": 0.25, "position": {{ "x": 0.5, "y": 0.5 }}, "shadows": [ {shadows} ] }}"#
                ),
                "HH",
            ),
        )
    };
    let shadow = r##"{ "color": "#000000", "offset": { "x": 0.1, "y": 0.1 }, "blur": 0.3 }"##;
    let plain = work_with_a_cache(renderer, &caption(""));
    let shadowed = work_with_a_cache(renderer, &caption(shadow));
    for (plain, shadowed) in plain.iter().zip(&shadowed).skip(1) {
        assert_eq!(shadowed.hits, plain.hits + 1);
        assert_eq!(shadowed.drawn_nodes, plain.drawn_nodes);
    }
}

#[test]
fn a_held_captions_shadow_is_drawn_once_over_a_moving_picture() {
    let _lock = gpu_test_lock();
    a_held_shadow_is_drawn_once(&builtin_gpu_renderer());
    a_held_shadow_is_drawn_once(&CpuRenderer::new(2));
}

fn a_static_mask_is_blurred_once<R: KeepsResults>(renderer: &R) {
    let ellipse = |feather: &str| {
        format!(
            r#", "masks": [ {{ "shape": {{ "type": "ellipse",
                "center": {{ "mode": "constant", "value": {{ "x": 0.5, "y": 0.5 }} }},
                "size": {{ "mode": "constant", "value": {{ "x": 0.6, "y": 0.8 }} }} }},
                "feather": {{ "mode": "constant", "value": {feather} }} }} ]"#
        )
    };
    let sharp = work_with_a_cache(renderer, &over_a_moving_picture(&ellipse("0"), ""));
    let soft = work_with_a_cache(renderer, &over_a_moving_picture(&ellipse("0.2"), ""));
    for (sharp, soft) in sharp.iter().zip(&soft).skip(1) {
        assert_eq!(soft.hits, sharp.hits + 1);
        assert!(soft.drawn_nodes <= sharp.drawn_nodes);
    }
}

#[test]
fn a_static_feathered_mask_is_blurred_once_over_a_moving_picture() {
    let _lock = gpu_test_lock();
    a_static_mask_is_blurred_once(&builtin_gpu_renderer());
    a_static_mask_is_blurred_once(&CpuRenderer::new(2));
}

fn a_static_adjustment_mask_is_drawn_once<R: KeepsResults>(renderer: &R) {
    let project = |feather: &str| {
        let document = r##"{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": { "width": 160, "height": 90, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
          "sources": [ { "id": "back", "kind": "generated", "generator": { "type": "shapes", "items": [
              { "type": "rectangle", "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                "size": { "mode": "constant", "value": { "x": 1, "y": 1 } } },
              { "type": "fill", "paint": { "mode": "keyframes", "keyframes": [
                  { "time": 0, "value": "#204060", "interpolation": { "type": "linear" } },
                  { "time": 240000, "value": "#e0c0a0", "interpolation": { "type": "linear" } } ] } } ] } },
            { "id": "adjust", "kind": "adjustment" } ],
          "compositions": [ { "id": "grade", "output": "e", "nodes": [
              { "id": "clip", "op": { "type": "clip" } },
              { "id": "e", "op": { "type": "effect", "input": "clip", "effect": {
                  "id": "alpha2.effect.color-controls", "version": 1, "params": {
                    "exposure": { "mode": "constant", "value": { "type": "float", "value": 0.4 } } } } } } ] } ],
          "timeline": { "tracks": [
            { "id": "v", "name": "V", "kind": "video", "clips": [
              { "id": "c", "source_id": "back", "timeline_range": { "start": 0, "end": 240000 },
                "source_range": { "start": 0, "end": 240000 } } ] },
            { "id": "a", "name": "A", "kind": "video", "clips": [
              { "id": "g", "source_id": "adjust", "timeline_range": { "start": 0, "end": 240000 },
                "source_range": { "start": 0, "end": 240000 }, "composition": { "id": "grade" },
                "masks": [ { "shape": { "type": "ellipse",
                    "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                    "size": { "mode": "constant", "value": { "x": 0.6, "y": 0.8 } } },
                  "feather": { "mode": "constant", "value": FEATHER } } ] } ] } ] }
        }"##
            .replace("FEATHER", feather);
        let project = alpha2_model::Project::from_json(&document).expect("a valid project");
        crate::EngineProject::new(project).expect("indexed")
    };
    for feather in ["0", "0.2"] {
        let work = work_with_a_cache(renderer, &project(feather));
        for later in &work[1..] {
            assert_eq!(later.hits, 1, "feather {feather}");
            assert_eq!(later.drawn_nodes, 5, "feather {feather}");
        }
    }
}

#[test]
fn a_static_adjustment_mask_is_drawn_once_over_a_moving_picture() {
    let _lock = gpu_test_lock();
    a_static_adjustment_mask_is_drawn_once(&builtin_gpu_renderer());
    a_static_adjustment_mask_is_drawn_once(&CpuRenderer::new(2));
}

fn held_beside_moving(moving: usize, pinned: bool) -> crate::EngineProject {
    let fill = |paint: &str| {
        format!(
            r#"{{ "type": "shapes", "items": [
                {{ "type": "rectangle", "center": {{ "mode": "constant", "value": {{ "x": 0.5, "y": 0.5 }} }},
                   "size": {{ "mode": "constant", "value": {{ "x": 0.6, "y": 0.6 }} }} }},
                {{ "type": "fill", "paint": {paint} }} ] }}"#
        )
    };
    let effect = |id: &str, effect: &str, name: &str, value: f64| {
        format!(
            r#"{{ "id": "{id}", "output": "e", "nodes": [ {{ "id": "clip", "op": {{ "type": "clip" }} }},
                {{ "id": "e", "op": {{ "type": "effect", "input": "clip", "effect": {{ "id": "{effect}", "version": 1,
                    "params": {{ "{name}": {{ "mode": "constant", "value": {{ "type": "float", "value": {value} }} }} }} }} }} }} ] }}"#
        )
    };
    let track = |id: &str, composition: &str, more: &str| {
        format!(
            r#"{{ "id": "{id}", "name": "V", "kind": "video", "clips": [ {{ "id": "c-{id}", "source_id": "{id}",
                "timeline_range": {{ "start": 0, "end": 240000 }}, "source_range": {{ "start": 0, "end": 240000 }},
                "composition": {{ "id": "{composition}" }},
                "visual": {{ "opacity": {{ "mode": "constant", "value": 0.8 }} }}{more} }} ] }}"#
        )
    };
    let white = r##"{ "mode": "constant", "value": "#ffffff" }"##;
    let mut sources = vec![format!(
        r#"{{ "id": "held", "kind": "generated", "generator": {} }}"#,
        fill(white)
    )];
    let pin = if pinned { r#", "cache": "pin""# } else { "" };
    let mut tracks = vec![track("held", "blur", pin)];
    for index in 0..moving {
        let paint = format!(
            r##"{{ "mode": "keyframes", "keyframes": [
                {{ "time": 0, "value": "#20{index}060", "interpolation": {{ "type": "linear" }} }},
                {{ "time": 240000, "value": "#e0{index}0a0", "interpolation": {{ "type": "linear" }} }} ] }}"##
        );
        let id = format!("moving{index}");
        sources.push(format!(
            r#"{{ "id": "{id}", "kind": "generated", "generator": {} }}"#,
            fill(&paint)
        ));
        tracks.push(track(&id, "grade", ""));
    }
    let document = format!(
        r#"{{ "schema_version": 1, "id": "p", "name": "P",
            "settings": {{ "width": 160, "height": 90, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
            "sources": [ {} ], "compositions": [ {}, {} ], "timeline": {{ "tracks": [ {} ] }} }}"#,
        sources.join(", "),
        effect("blur", "alpha2.effect.gaussian-blur", "radius", 0.05),
        effect("grade", "alpha2.effect.color-controls", "exposure", 0.4),
        tracks.join(", ")
    );
    let project = alpha2_model::Project::from_json(&document).expect("a valid project");
    crate::EngineProject::new(project).expect("indexed")
}

const FOUR_HALF_FLOAT_FRAMES: u64 = 4 * 160 * 90 * 8;
const FOUR_FLOAT_FRAMES: u64 = 4 * 160 * 90 * 16;

fn a_held_picture_stays_beside_moving_ones<R: KeepsResults>(renderer: impl Fn() -> R, budget: u64) {
    let hits = |moving, pinned, frames: &[i64]| {
        work_per_frame(
            &renderer(),
            &held_beside_moving(moving, pinned),
            budget,
            frames,
        )
        .0
        .iter()
        .map(|work| work.hits)
        .collect::<Vec<_>>()
    };
    let frames = [0, 1, 2, 3, 4, 5];
    for moving in 1..=6 {
        assert_eq!(hits(moving, true, &frames)[1..], [1; 5], "pinned, {moving}");
        assert_eq!(hits(moving, false, &frames)[2..], [1; 4], "{moving} moving");
    }
    assert_eq!(
        hits(2, false, &[0, 0, 1, 1, 2, 2]),
        [0, 1, 1, 1, 1, 1],
        "a picture shown for two frames is found once"
    );
}

#[test]
fn a_held_picture_stays_in_the_cache_beside_pictures_that_change_in_every_frame() {
    let _lock = gpu_test_lock();
    a_held_picture_stays_beside_moving_ones(builtin_gpu_renderer, FOUR_HALF_FLOAT_FRAMES);
    a_held_picture_stays_beside_moving_ones(|| CpuRenderer::new(2), FOUR_FLOAT_FRAMES);
}

fn a_still_effect_is_drawn_once<R: KeepsResults>(renderer: impl Fn() -> R) {
    for (effect, time_scale) in [
        ("wave-warp", "speed"),
        ("ripple", "speed"),
        ("turbulent-displace", "evolution"),
        ("glitch", "speed"),
        ("vhs", "speed"),
        ("light-leak", "speed"),
    ] {
        for (scale, held) in [(0.0, true), (1.0, false)] {
            let document = r##"{ "schema_version": 1, "id": "p", "name": "P",
              "settings": { "width": 160, "height": 90, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
              "sources": [ { "id": "s", "kind": "generated", "generator": { "type": "shapes", "items": [
                { "type": "rectangle", "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                  "size": { "mode": "constant", "value": { "x": 0.6, "y": 0.6 } } },
                { "type": "fill", "paint": { "mode": "constant", "value": "#e0c0a0" } } ] } } ],
              "compositions": [ { "id": "k", "output": "e", "nodes": [
                { "id": "clip", "op": { "type": "clip" } },
                { "id": "e", "op": { "type": "effect", "input": "clip", "effect": { "id": "alpha2.effect.EFFECT", "version": 1,
                    "params": { "PARAM": { "mode": "constant", "value": { "type": "float", "value": SCALE } } } } } } ] } ],
              "timeline": { "tracks": [ { "id": "v", "name": "V", "kind": "video", "clips": [
                { "id": "c", "source_id": "s", "timeline_range": { "start": 0, "end": 240000 },
                  "source_range": { "start": 0, "end": 240000 }, "composition": { "id": "k" } } ] } ] } }"##
                .replace("EFFECT", effect)
                .replace("PARAM", time_scale)
                .replace("SCALE", &format!("{scale:.1}"));
            let project = alpha2_model::Project::from_json(&document).expect("a valid project");
            let project = crate::EngineProject::new(project).expect("indexed");
            let (work, _) = work_per_frame(&renderer(), &project, 1 << 24, &[30, 31, 32]);
            for later in &work[1..] {
                assert_eq!(
                    later.drawn_nodes == 0,
                    held,
                    "{effect} at {scale}: {later:?}"
                );
            }
        }
    }
}

#[test]
fn a_still_under_an_effect_whose_motion_is_off_is_found_in_later_frames() {
    let _lock = gpu_test_lock();
    a_still_effect_is_drawn_once(builtin_gpu_renderer);
    a_still_effect_is_drawn_once(|| CpuRenderer::new(2));
}
