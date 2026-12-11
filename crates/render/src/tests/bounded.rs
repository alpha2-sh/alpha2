use std::sync::Arc;

use alpha2_geometry::IRect;

use super::cpu_parity::test_card;
use super::{assert_rgba8_near, gpu, gpu_test_lock, rgba_image_texture};
use crate::readback::read_rgba8;
use crate::{
    BlendMode, CpuImage, CpuRenderer, CpuSource, GraphError, GraphLayer, LayerTransform,
    RenderError, RenderGraph, RenderNodeId, RenderSize, Renderer, SourceView,
    gaussian_reach_pixels,
};

fn size() -> RenderSize {
    RenderSize::new(96, 64).expect("size")
}

fn identity() -> LayerTransform {
    LayerTransform {
        position: [0.5, 0.5],
        anchor: [0.5, 0.5],
        scale: [1.0, 1.0],
        rotation_degrees: 0.0,
        opacity: 1.0,
    }
}

fn turned() -> LayerTransform {
    LayerTransform {
        position: [0.45, 0.55],
        anchor: [0.4, 0.5],
        scale: [0.7, 1.3],
        rotation_degrees: 17.0,
        opacity: 0.8,
    }
}

fn layer(source: RenderNodeId, visual: LayerTransform) -> GraphLayer {
    GraphLayer {
        source,
        visual,
        blend_mode: BlendMode::Normal,
    }
}

const CONTENT: [u32; 4] = [16, 12, 64, 44];
const KEPT: IRect = IRect::new(12, 8, 68, 48);

fn framed_card() -> Vec<u8> {
    let size = size();
    let card = test_card(size, false);
    let [left, top, right, bottom] = CONTENT;
    (0..size.width * size.height)
        .flat_map(|index| {
            let (x, y) = (index % size.width, index / size.width);
            let inside = (left..right).contains(&x) && (top..bottom).contains(&y);
            let start = index as usize * 4;
            if inside {
                [
                    card[start],
                    card[start + 1],
                    card[start + 2],
                    card[start + 3],
                ]
            } else {
                [0; 4]
            }
        })
        .collect()
}

fn inside(rect: IRect, index: usize) -> bool {
    let width = size().width as usize;
    let at = |value: usize| i32::try_from(value).expect("a small picture");
    let (x, y) = (at(index / 4 % width), at(index / 4 / width));
    x >= rect.x0 && x < rect.x1 && y >= rect.y0 && y < rect.y1
}

fn composited(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
    visual: LayerTransform,
    bounded: bool,
) {
    let picture = graph
        .add_composite(vec![layer(source, identity())])
        .expect("picture");
    let picture = if bounded {
        graph.add_bounded(picture, KEPT).expect("bounded")
    } else {
        picture
    };
    let output = graph
        .add_composite(vec![layer(picture, visual)])
        .expect("composite");
    graph.set_output(output).expect("output");
}

#[test]
fn a_bounded_picture_composites_as_the_picture_on_the_gpu() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let texture = rgba_image_texture(&renderer, size(), &framed_card());
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    for visual in [identity(), turned()] {
        let draw = |bounded: bool| {
            let mut graph = RenderGraph::new(size());
            let source = graph.add_source(SourceView::from_wgpu(&view));
            composited(&mut graph, source, visual, bounded);
            read_rgba8(&renderer, &renderer.execute_graph(&graph).expect("draws"))
        };
        let (whole, kept) = (draw(false), draw(true));
        assert!(whole.iter().any(|byte| *byte != 0));
        assert_rgba8_near(&kept, &whole, 1);
    }
    assert!(pollster::block_on(scope.pop()).is_none());
}

#[test]
fn a_turned_bounded_picture_cutting_opaque_content_clips_and_matches_inside() {
    let cut = IRect::new(20, 16, 60, 40);
    let card = framed_card();
    let gpu_pixels = {
        let _lock = gpu_test_lock();
        let renderer = Renderer::new(gpu());
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let texture = rgba_image_texture(&renderer, size(), &card);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut graph = RenderGraph::new(size());
        let source = graph.add_source(SourceView::from_wgpu(&view));
        let picture = graph
            .add_composite(vec![layer(source, identity())])
            .expect("picture");
        let kept = graph.add_bounded(picture, cut).expect("bounded");
        let output = graph
            .add_composite(vec![layer(kept, turned())])
            .expect("composite");
        graph.set_output(output).expect("output");
        let out = read_rgba8(&renderer, &renderer.execute_graph(&graph).expect("draws"));
        assert!(pollster::block_on(scope.pop()).is_none());
        out
    };
    let cpu_source = CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(size(), &card).expect("picture"),
    ));
    let cpu_pixels = {
        let mut graph = RenderGraph::new(size());
        let source = graph.add_source(SourceView::cpu(&cpu_source));
        let picture = graph
            .add_composite(vec![layer(source, identity())])
            .expect("picture");
        let kept = graph.add_bounded(picture, cut).expect("bounded");
        let output = graph
            .add_composite(vec![layer(kept, turned())])
            .expect("composite");
        graph.set_output(output).expect("output");
        CpuRenderer::new(2)
            .execute_graph(&graph)
            .expect("draws")
            .read_rgba8()
    };
    let unbounded_cpu = {
        let mut graph = RenderGraph::new(size());
        let source = graph.add_source(SourceView::cpu(&cpu_source));
        composited(&mut graph, source, turned(), false);
        CpuRenderer::new(2)
            .execute_graph(&graph)
            .expect("draws")
            .read_rgba8()
    };
    assert_ne!(cpu_pixels, unbounded_cpu);

    let (width, height) = (size().width as usize, size().height as usize);
    let alpha_at = |pixels: &[u8], x: usize, y: usize| pixels[(y * width + x) * 4 + 3];
    let uniform_neighborhood = |x: usize, y: usize, target: u8| {
        if x == 0 || y == 0 || x + 1 >= width || y + 1 >= height {
            return false;
        }
        (y - 1..=y + 1)
            .all(|ny| (x - 1..=x + 1).all(|nx| alpha_at(&cpu_pixels, nx, ny).abs_diff(target) <= 1))
    };

    let mut interior = 0_usize;
    let mut exterior = 0_usize;
    let mut edge_diffs = 0_usize;
    for y in 0..height {
        for x in 0..width {
            let offset = (y * width + x) * 4;
            let got = &gpu_pixels[offset..offset + 4];
            let expected = &cpu_pixels[offset..offset + 4];
            if uniform_neighborhood(x, y, 204) {
                interior += 1;
                for channel in 0..4 {
                    assert!(
                        got[channel].abs_diff(expected[channel]) <= 2,
                        "interior ({x}, {y}) channel {channel}: gpu {} vs cpu {}",
                        got[channel],
                        expected[channel]
                    );
                }
            } else if uniform_neighborhood(x, y, 0) {
                exterior += 1;
                assert_eq!(
                    got,
                    &[0, 0, 0, 0],
                    "exterior ({x}, {y}) must be transparent"
                );
            } else if got.iter().zip(expected).any(|(a, b)| a.abs_diff(*b) > 2) {
                edge_diffs += 1;
            }
        }
    }
    assert!(interior > 200, "interior pixels: {interior}");
    assert!(exterior > 2000, "exterior pixels: {exterior}");
    assert!(edge_diffs > 0, "cut edge shows clamp vs bilinear ramp");
}

#[test]
fn a_bounded_picture_composites_as_the_same_bits_on_the_cpu() {
    let source = CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(size(), &framed_card()).expect("picture"),
    ));
    let cpu = CpuRenderer::new(2);
    for visual in [identity(), turned()] {
        let draw = |bounded: bool| {
            let mut graph = RenderGraph::new(size());
            let node = graph.add_source(SourceView::cpu(&source));
            composited(&mut graph, node, visual, bounded);
            cpu.execute_graph(&graph).expect("draws").stored_bits()
        };
        assert_eq!(draw(true), draw(false));
    }
}

fn kept_card(graph: &mut RenderGraph<'_>, source: RenderNodeId, rect: IRect) {
    let picture = graph
        .add_composite(vec![layer(source, identity())])
        .expect("picture");
    let kept = graph.add_bounded(picture, rect).expect("bounded");
    graph.set_output(kept).expect("output");
}

#[test]
fn a_bounded_output_keeps_its_rectangle_and_clears_the_rest() {
    let card = test_card(size(), true);
    let rect = IRect::new(10, 6, 50, 40);
    let check = |pixels: &[u8], label: &str| {
        for (index, (&got, &card)) in pixels.iter().zip(&card).enumerate() {
            let expected = if inside(rect, index) { card } else { 0 };
            assert!(
                got.abs_diff(expected) <= 1,
                "{label}: byte {index} is {got}, not {expected}"
            );
        }
    };
    {
        let _lock = gpu_test_lock();
        let renderer = Renderer::new(gpu());
        let texture = rgba_image_texture(&renderer, size(), &card);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut graph = RenderGraph::new(size());
        let source = graph.add_source(SourceView::from_wgpu(&view));
        kept_card(&mut graph, source, rect);
        let output = renderer.execute_graph(&graph).expect("draws");
        assert_eq!(output.size(), size());
        check(&read_rgba8(&renderer, &output), "gpu");
    }
    let source = CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(size(), &card).expect("picture"),
    ));
    let mut graph = RenderGraph::new(size());
    let node = graph.add_source(SourceView::cpu(&source));
    kept_card(&mut graph, node, rect);
    let image = CpuRenderer::new(2).execute_graph(&graph).expect("draws");
    check(&image.read_rgba8(), "cpu");
}

#[test]
fn a_rectangle_outside_the_graph_keeps_nothing() {
    let card = test_card(size(), true);
    let source = CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(size(), &card).expect("picture"),
    ));
    let mut graph = RenderGraph::new(size());
    let node = graph.add_source(SourceView::cpu(&source));
    kept_card(&mut graph, node, IRect::new(200, -40, 300, -1));
    let image = CpuRenderer::new(2).execute_graph(&graph).expect("draws");
    assert!(image.read_rgba8().iter().all(|byte| *byte == 0));
}

#[test]
fn a_source_or_a_foreign_node_cannot_be_bounded() {
    let card = test_card(size(), true);
    let source = CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(size(), &card).expect("picture"),
    ));
    let mut other = RenderGraph::new(size());
    let foreign = other.add_composite(Vec::new()).expect("an empty composite");
    let mut graph = RenderGraph::new(size());
    let node = graph.add_source(SourceView::cpu(&source));
    assert_eq!(graph.add_bounded(node, KEPT), Err(GraphError::SourceOutput));
    assert_eq!(
        graph.add_bounded(foreign, KEPT),
        Err(GraphError::InvalidDependency)
    );
}

fn needed_for_squares(renderer: &Renderer, view: &wgpu::TextureView, bounded: bool) -> u64 {
    let size = RenderSize::new(512, 256).expect("size");
    let mut graph = RenderGraph::new(size);
    let source = graph.add_source(SourceView::from_wgpu(view));
    let squares = (0..8_u16)
        .map(|index| {
            let left = 8 + index * 60;
            let visual = LayerTransform {
                position: [(f32::from(left) + 16.0) / 512.0, 32.0 / 256.0],
                anchor: [0.5, 0.5],
                scale: [32.0 / 512.0, 32.0 / 256.0],
                rotation_degrees: 0.0,
                opacity: 1.0,
            };
            let square = graph
                .add_composite(vec![layer(source, visual)])
                .expect("square");
            let square = if bounded {
                graph
                    .add_bounded(
                        square,
                        IRect::new(i32::from(left) - 4, 12, i32::from(left) + 36, 52),
                    )
                    .expect("bounded")
            } else {
                square
            };
            layer(square, identity())
        })
        .collect();
    let output = graph.add_composite(squares).expect("composite");
    graph.set_output(output).expect("output");
    match renderer.execute_graph(&graph) {
        Err(GraphError::Render(RenderError::FrameExceedsGpuMemory { needed, .. })) => needed,
        other => panic!("expected the memory refusal, got {other:?}"),
    }
}

#[test]
fn bounded_pictures_need_their_bounds_not_the_canvas() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let texture = rgba_image_texture(&renderer, RenderSize::new(8, 8).expect("size"), &[255; 256]);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    renderer.set_gpu_memory_budget(Some(1));
    let texel = match renderer.intermediate_format() {
        wgpu::TextureFormat::Rgba16Float => 8,
        _ => 4,
    };
    let canvas = 512 * 256 * texel;
    let whole = needed_for_squares(&renderer, &view, false);
    let kept = needed_for_squares(&renderer, &view, true);
    assert!(whole >= 9 * canvas, "{whole} {canvas}");
    assert!(kept <= 4 * canvas, "{kept} {canvas}");
}

#[test]
fn a_shadow_stays_within_its_reach() {
    let size = RenderSize::new(301, 301).expect("size");
    let mut dot = vec![0_u8; 301 * 301 * 4];
    let centre = (150 * 301 + 150) * 4;
    dot[centre..centre + 4].copy_from_slice(&[255; 4]);
    let source = CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(size, &dot).expect("picture"),
    ));
    let cpu = CpuRenderer::new(2);
    for sigma in [0.6_f32, 2.5, 7.0, 21.0] {
        let mut graph = RenderGraph::new(size);
        let node = graph.add_source(SourceView::cpu(&source));
        let picture = graph
            .add_composite(vec![layer(node, identity())])
            .expect("picture");
        let shadow = graph
            .add_shadow(picture, [0.0, 0.0], sigma, [1.0, 1.0, 1.0, 1.0])
            .expect("shadow");
        graph.set_output(shadow).expect("output");
        let pixels = cpu.execute_graph(&graph).expect("draws").stored_bits();
        let farthest = pixels
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel[3] != 0)
            .map(|(index, _)| {
                let (x, y) = (index % 301, index / 301);
                x.abs_diff(150).max(y.abs_diff(150))
            })
            .max()
            .expect("the shadow shows");
        let reach = gaussian_reach_pixels(sigma);
        assert!(
            f64::from(u32::try_from(farthest).expect("small")) <= f64::from(reach),
            "sigma {sigma}: {farthest} past {reach}"
        );
        assert!(
            reach <= 6.0 * sigma + 8.0,
            "sigma {sigma}: reach {reach} is loose"
        );
    }
}
