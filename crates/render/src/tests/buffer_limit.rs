//! Readbacks on a device whose buffers are smaller than a frame.

use super::*;
use crate::{EffectId, RenderGraph};

const LIMIT: u64 = 1 << 20;

fn renderer_with_small_buffers() -> Renderer {
    let mut renderer = Renderer::new(gpu_with_limits(|adapter| wgpu::Limits {
        max_buffer_size: LIMIT,
        ..wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter)
    }));
    renderer.register_builtins().expect("built-ins");
    renderer
}

fn refused(error: &RenderError) -> Option<(u64, u64)> {
    match error {
        RenderError::ReadbackExceedsBufferLimit { needed, limit } => Some((*needed, *limit)),
        _ => None,
    }
}

#[test]
fn a_picture_past_the_buffer_limit_names_both_sizes_and_a_smaller_one_is_read() {
    let _lock = gpu_test_lock();
    let renderer = renderer_with_small_buffers();
    let solid = |width, height| {
        let size = RenderSize::new(width, height).expect("size");
        renderer
            .render_solid(size, Color::rgba(0.0, 1.0, 0.0, 1.0))
            .expect("solid")
    };
    let error = renderer
        .read_rgba8(&solid(1024, 1024))
        .expect_err("4 MiB of pixels");
    let (needed, limit) = refused(&error).unwrap_or_else(|| panic!("{error}"));
    assert!(needed > 4 * LIMIT, "{needed}");
    assert_eq!(limit, LIMIT);
    let pixels = renderer.read_rgba8(&solid(512, 511)).expect("fits");
    assert_eq!(pixels, [0, 255, 0, 255].repeat(512 * 511));
}

#[test]
fn a_frame_whose_planes_pass_the_buffer_limit_is_refused_before_it_is_drawn() {
    let _lock = gpu_test_lock();
    let renderer = renderer_with_small_buffers();
    let read = |width, height| {
        let size = RenderSize::new(width, height).expect("size");
        let mut graph = RenderGraph::new(size);
        let output = graph.add_generator(
            EffectId::from_static("alpha2.generator.checkerboard", 1),
            EffectParams::new(),
            EffectRuntime::default(),
        );
        graph.set_output(output).expect("output");
        let layout = alpha2_media::PixelLayout::from_ffmpeg_name("yuv444p").expect("layout");
        let encoding = centred(ColorMetadata::default());
        [
            renderer.render_graph_yuv420p(&graph, &[], encoding),
            renderer.render_graph_layout_readback(&graph, &[], encoding, layout, None),
        ]
    };
    for (readback, least) in read(1024, 1024).into_iter().zip([LIMIT * 3 / 2, LIMIT * 3]) {
        let error = readback.expect_err("more than 1 MiB of planes");
        let (needed, limit) = refused(&error).unwrap_or_else(|| panic!("{error}"));
        assert!(needed > least, "{needed}");
        assert_eq!(limit, LIMIT);
    }
    let drawn = renderer.diagnostics();
    assert_eq!((drawn.frame_submissions, drawn.textures.created), (0, 0));
    let [yuv420p, yuv444p] = read(512, 512);
    yuv420p.expect("fits").wait().expect("planes");
    drop(yuv444p.expect("fits"));
}
