use std::sync::Arc;

use alpha2_render::{CpuImage, CpuRenderer, CpuSource, RenderCacheKey};
use serde_json::{Value, json};

use super::*;
use crate::{Following, FollowingFrame};

const SIZE: u32 = 8;
const FRAME_TICKS: i64 = 4_000;
const GREYS: [u8; 3] = [40, 200, 90];

struct Greys<'a> {
    frames: Vec<SourceView<'a>>,
}

impl Greys<'_> {
    fn presented(&self, time: MediaTime) -> usize {
        usize::try_from(time.ticks() / FRAME_TICKS)
            .expect("a source time")
            .min(self.frames.len() - 1)
    }

    fn pts(index: usize) -> MediaTime {
        MediaTime(i64::try_from(index).expect("a frame index") * FRAME_TICKS)
    }

    fn key(index: usize) -> RenderCacheKey {
        RenderCacheKey::source(index as u64)
    }
}

impl FrameProvider for Greys<'_> {
    fn texture_for(&self, _: &SourceId, time: MediaTime) -> Option<SourceView<'_>> {
        Some(self.frames[self.presented(time)])
    }

    fn source_key(&self, _: &SourceId, time: MediaTime) -> Option<RenderCacheKey> {
        Some(Self::key(self.presented(time)))
    }

    fn following_for(&self, _: &SourceId, time: MediaTime) -> Following<'_> {
        let presented = self.presented(time);
        match self.frames.get(presented + 1) {
            None => Following::Last,
            Some(view) => Following::Frame(FollowingFrame {
                view: *view,
                key: Some(Self::key(presented + 1)),
                pending: None,
                presented_at: Self::pts(presented),
                at: Self::pts(presented + 1),
            }),
        }
    }
}

fn project(blend_space: &str, clip: &Value, compositions: &Value) -> crate::EngineProject {
    let mut clip = clip.clone();
    clip["id"] = json!("c");
    clip["source_id"] = json!("v");
    clip["timeline_range"] = json!({ "start": 0, "end": 120_000 });
    clip["source_range"] = json!({ "start": 0, "end": 12_000 });
    let document = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": SIZE, "height": SIZE, "frame_rate": { "num": 30, "den": 1 },
                      "sample_rate": 48000, "blend_space": blend_space },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "compositions": compositions,
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [clip] }] }
    });
    let project = alpha2_model::Project::from_json(&document.to_string()).expect("project");
    crate::EngineProject::new(project).expect("indexed")
}

fn slowed(interpolation: &str) -> crate::EngineProject {
    project(
        "srgb_encoded",
        &json!({ "frame_interpolation": interpolation }),
        &json!([]),
    )
}

struct Drawn {
    nodes: usize,
    gpu: Vec<u8>,
    cpu: Vec<u8>,
}

fn draw(project: &crate::EngineProject, time: i64) -> Drawn {
    let frame = project.evaluate(MediaTime(time)).expect("frame");
    let size = RenderSize::new(SIZE, SIZE).expect("size");
    let renderer = Renderer::new(gpu());
    let textures = GREYS.map(|grey| {
        rgba_texture(&renderer, [grey, grey, grey, 255])
            .create_view(&wgpu::TextureViewDescriptor::default())
    });
    let on_gpu = Greys {
        frames: textures.iter().map(SourceView::from_wgpu).collect(),
    };
    let graph = renderer
        .build_frame_graph(size, &frame, &on_gpu)
        .expect("a graph")
        .graph
        .expect("complete");
    let nodes = graph.node_count();
    drop(graph);
    let target = renderer
        .render_frame(size, &frame, &on_gpu)
        .expect("frame renders")
        .texture
        .expect("complete");
    let gpu = read_rgba8(&renderer, &target);

    let pictures = GREYS.map(|grey| {
        CpuSource::image(Arc::new(
            CpuImage::from_premultiplied_rgba8(
                RenderSize::new(1, 1).expect("size"),
                &[grey, grey, grey, 255],
            )
            .expect("picture"),
        ))
    });
    let software = Greys {
        frames: pictures.iter().map(SourceView::cpu).collect(),
    };
    let cpu = CpuRenderer::new(2)
        .render_frame(size, &frame, &software)
        .expect("frame renders")
        .texture
        .expect("complete")
        .read_rgba8();
    Drawn { nodes, gpu, cpu }
}

fn assert_grey(drawn: &Drawn, grey: u8) {
    let flat = [grey, grey, grey, 255].repeat((SIZE * SIZE) as usize);
    // 8-bit and float intermediates round a weighted sum one step apart on some GPUs.
    assert_rgba8_near(&drawn.gpu, &flat, 1);
    assert_rgba8_near(&drawn.cpu, &flat, 1);
}

#[test]
fn a_mix_between_frames_is_their_weighted_sum() {
    let _lock = gpu_test_lock();
    let mixed = slowed("mix");
    assert_grey(&draw(&mixed, 10_000), 80);
    assert_grey(&draw(&mixed, 24_000), 136);
    assert_grey(&draw(&mixed, 52_000), 167);
    assert_grey(&draw(&slowed("hold"), 24_000), 40);

    let linear = project(
        "linear_light",
        &json!({ "frame_interpolation": "mix" }),
        &json!([]),
    );
    assert_grey(&draw(&linear, 24_000), 161);
}

#[test]
fn a_mix_on_a_frame_is_that_frame() {
    let _lock = gpu_test_lock();
    for time in [0, 40_000, 80_000] {
        let held = draw(&slowed("hold"), time);
        let mixed = draw(&slowed("mix"), time);
        assert_eq!(mixed.nodes, held.nodes, "at {time}");
        assert_eq!(mixed.gpu, held.gpu, "at {time}");
        assert_eq!(mixed.cpu, held.cpu, "at {time}");
    }
    let between = draw(&slowed("mix"), 10_000);
    assert!(between.nodes > draw(&slowed("hold"), 10_000).nodes);
}

#[test]
fn the_last_frame_holds() {
    let _lock = gpu_test_lock();
    let held = draw(&slowed("hold"), 100_000);
    let mixed = draw(&slowed("mix"), 100_000);
    assert_eq!(mixed.nodes, held.nodes);
    assert_eq!(mixed.gpu, held.gpu);
    assert_eq!(mixed.cpu, held.cpu);
    assert_grey(&mixed, 90);
}

#[test]
fn a_reversed_mix_is_the_forward_mix() {
    let _lock = gpu_test_lock();
    let forward = slowed("mix");
    let reversed = project(
        "srgb_encoded",
        &json!({ "frame_interpolation": "mix", "time_map": { "type": "reverse" } }),
        &json!([]),
    );
    let source_time = |project: &crate::EngineProject, time: i64| {
        project.evaluate(MediaTime(time)).expect("frame").visual[0].source_time
    };
    let shown = source_time(&forward, 24_000);
    let time = (0..30)
        .map(|frame| frame * FRAME_TICKS)
        .find(|time| source_time(&reversed, *time) == shown)
        .expect("the reversed clip shows the same source time");
    let ahead = draw(&forward, 24_000);
    let back = draw(&reversed, time);
    assert_eq!(back.gpu, ahead.gpu);
    assert_eq!(back.cpu, ahead.cpu);
    assert_grey(&back, 136);
}

#[test]
fn a_media_node_mix_is_the_clips_mix() {
    let _lock = gpu_test_lock();
    let through_a_node = project(
        "srgb_encoded",
        &json!({ "composition": { "id": "look" } }),
        &json!([{ "id": "look", "output": "read", "nodes": [
            { "id": "read", "op": { "type": "media", "source_id": "v", "start": 1_200,
                                    "frame_interpolation": "mix" } }
        ] }]),
    );
    let needs = through_a_node.frame_needs(MediaTime(4_000)).expect("needs");
    assert_eq!(
        needs
            .iter()
            .map(|need| (need.media_time, need.following))
            .collect::<Vec<_>>(),
        [(MediaTime(5_200), true)]
    );
    let node = draw(&through_a_node, 4_000);
    let clip = draw(&slowed("mix"), 52_000);
    assert_eq!(node.gpu, clip.gpu);
    assert_eq!(node.cpu, clip.cpu);
    assert_grey(&node, 167);
}
