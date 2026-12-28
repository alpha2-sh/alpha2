use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::cpu_parity::{Parity, Tolerance, test_card};
use super::{
    adapter_gpu, gpu, gpu_test_lock, gpus_by_intermediate, read_rgba16f, read_stored,
    rgba_image_texture,
};
use crate::composite::{COMPOSITE_BATCH_LAYERS, CompositeProgram, LayerTier, layer_bounds};
use crate::readback::read_rgba8;
use crate::sum::{SUM_UNIFORM_FLOATS, sum_bounds};
use crate::uniform::float_uniform_bytes;
use crate::{
    BlendMode, BlendSpace, Color, CpuImage, CpuRenderer, CpuSource, GraphError, GraphLayer,
    LayerTransform, MAX_SUM_PLACEMENTS, RenderError, RenderGraph, RenderNodeId, RenderSize,
    Renderer, SourceView,
};

const SPACES: [BlendSpace; 2] = [BlendSpace::LinearLight, BlendSpace::SrgbEncoded];

fn small_size() -> RenderSize {
    RenderSize::new(32, 24).expect("size")
}

fn whole_size() -> RenderSize {
    RenderSize::new(96, 64).expect("size")
}

fn placed(position: [f32; 2], scale: [f32; 2], rotation: f32, opacity: f32) -> LayerTransform {
    LayerTransform {
        position,
        anchor: [0.5, 0.5],
        scale,
        rotation_degrees: rotation,
        opacity,
    }
}

fn identity(opacity: f32) -> LayerTransform {
    placed([0.5, 0.5], [1.0, 1.0], 0.0, opacity)
}

fn soft_picture(size: RenderSize) -> Vec<u8> {
    (0..size.width * size.height)
        .flat_map(|index| {
            let (x, y) = (index % size.width, index / size.width);
            let ramp = |value: u32, over: u32| u8::try_from(value * 255 / over).expect("small");
            let alpha = ramp(x + 1, size.width).max(ramp(y, size.height) / 3);
            let color = [
                ramp((x + y) % size.width, size.width),
                ramp((y * 3) % size.height, size.height),
                ramp(size.width - 1 - x, size.width),
            ];
            let premultiplied = color
                .map(|value| u8::try_from(u16::from(value) * u16::from(alpha) / 255).expect("u8"));
            [premultiplied[0], premultiplied[1], premultiplied[2], alpha]
        })
        .collect()
}

#[derive(Copy, Clone, Debug)]
enum Picture {
    Small,
    Whole,
}

fn pictures(opaque: bool) -> [(RenderSize, Vec<u8>); 2] {
    [small_size(), whole_size()].map(|size| {
        let pixels = if opaque {
            test_card(size, true)
        } else {
            soft_picture(size)
        };
        (size, pixels)
    })
}

fn one_placement_cases() -> [(&'static str, Picture, LayerTransform); 9] {
    [
        (
            "offset",
            Picture::Small,
            placed([0.437, 0.52], [1.0 / 3.0, 0.375], 0.0, 1.0),
        ),
        (
            "whole offset",
            Picture::Whole,
            placed([0.437, 0.52], [1.0, 1.0], 0.0, 1.0),
        ),
        (
            "rotated",
            Picture::Small,
            placed([0.4, 0.55], [0.4, 0.45], 27.0, 1.0),
        ),
        (
            "whole rotated",
            Picture::Whole,
            placed([0.5, 0.5], [0.9, 0.8], -13.0, 1.0),
        ),
        (
            "magnified",
            Picture::Small,
            placed([0.5, 0.5], [2.3, 1.7], 0.0, 1.0),
        ),
        (
            "minified",
            Picture::Whole,
            placed([0.4, 0.6], [0.31, 0.27], 0.0, 1.0),
        ),
        (
            "minified rotated",
            Picture::Whole,
            placed([0.6, 0.4], [0.3, 0.25], 40.0, 0.8),
        ),
        (
            "translucent offset",
            Picture::Small,
            placed([0.437, 0.52], [1.0 / 3.0, 0.375], 0.0, 0.6),
        ),
        (
            "translucent whole rotated",
            Picture::Whole,
            placed([0.5, 0.5], [0.9, 0.8], -13.0, 0.35),
        ),
    ]
}

fn target_sizes() -> [RenderSize; 2] {
    [whole_size(), RenderSize::new(77, 51).expect("size")]
}

fn layer_alone(
    graph: &mut RenderGraph<'_>,
    source: RenderNodeId,
    visual: LayerTransform,
) -> RenderNodeId {
    graph
        .add_composite(vec![GraphLayer {
            source,
            visual,
            blend_mode: BlendMode::Normal,
        }])
        .expect("composite")
}

fn stored_step(format: wgpu::TextureFormat, left: &[u8], right: &[u8]) -> (usize, f32) {
    let values = |bytes: &[u8]| -> Vec<f32> {
        match format {
            wgpu::TextureFormat::Rgba16Float => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|half| half::f16::from_le_bytes(*half).to_f32() * 255.0)
                .collect(),
            _ => bytes.iter().map(|byte| f32::from(*byte)).collect(),
        }
    };
    values(left)
        .iter()
        .zip(values(right))
        .fold((0, 0.0), |(count, worst), (a, b)| {
            let step = (a - b).abs();
            (count + usize::from(step > 0.0), worst.max(step))
        })
}

// The sum and a layer alone are two programs, and Metal, D3D12 and GL compilers contract two
// programs differently, so the last stored bit can differ.
#[test]
fn a_sum_of_one_placement_stores_the_layer_alone_within_a_code() {
    let _lock = gpu_test_lock();
    for gpu in gpus_by_intermediate() {
        let mut renderer = Renderer::new(gpu);
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let format = renderer.intermediate_format();
        for opaque in [false, true] {
            let views = pictures(opaque).map(|(size, pixels)| {
                rgba_image_texture(&renderer, size, &pixels)
                    .create_view(&wgpu::TextureViewDescriptor::default())
            });
            for size in target_sizes() {
                for space in SPACES {
                    renderer.blend_space = space;
                    for (name, picture, placement) in one_placement_cases() {
                        let draw = |summed: bool| {
                            renderer.clear_texture_pool();
                            let mut graph = RenderGraph::new(size);
                            let source =
                                graph.add_source(SourceView::from_wgpu(&views[picture as usize]));
                            let output = if summed {
                                graph.add_sum(source, vec![placement]).expect("sum")
                            } else {
                                layer_alone(&mut graph, source, placement)
                            };
                            graph.set_output(output).expect("output");
                            read_stored(&renderer, &renderer.execute_graph(&graph).expect("draws"))
                        };
                        let (layer, sum) = (draw(false), draw(true));
                        assert!(layer.iter().any(|byte| *byte != 0), "{name} draws nothing");
                        let (differing, worst) = stored_step(format, &layer, &sum);
                        assert!(
                            worst <= 1.0,
                            "{format:?} {size:?} {space:?} {name}, opaque {opaque}: {differing} \
                             stored values differ, by up to {worst} codes"
                        );
                    }
                }
            }
        }
        assert!(pollster::block_on(scope.pop()).is_none());
    }
}

#[test]
fn a_cpu_sum_of_one_placement_stores_what_the_layer_alone_stores() {
    for opaque in [false, true] {
        let sources = pictures(opaque).map(|(size, pixels)| {
            CpuSource::image(Arc::new(
                CpuImage::from_premultiplied_rgba8(size, &pixels).expect("picture"),
            ))
        });
        for space in SPACES {
            let cpu = CpuRenderer::new(3).with_blend_space(space);
            for size in target_sizes() {
                for (name, picture, placement) in one_placement_cases() {
                    let draw = |summed: bool| {
                        let mut graph = RenderGraph::new(size);
                        let source = graph.add_source(SourceView::cpu(&sources[picture as usize]));
                        let output = if summed {
                            graph.add_sum(source, vec![placement]).expect("sum")
                        } else {
                            layer_alone(&mut graph, source, placement)
                        };
                        graph.set_output(output).expect("output");
                        cpu.execute_graph(&graph).expect("draws")
                    };
                    let (layer, sum) = (draw(false), draw(true));
                    assert!(!layer.bounds().is_empty(), "{name} draws nothing");
                    assert_eq!(layer.bounds(), sum.bounds(), "{size:?} {space:?} {name}");
                    let differing = layer
                        .stored_bits()
                        .iter()
                        .zip(sum.stored_bits())
                        .filter(|(a, b)| **a != *b)
                        .count();
                    assert_eq!(
                        differing, 0,
                        "{size:?} {space:?} {name}, opaque {opaque}: stored pixels differ"
                    );
                }
            }
        }
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a count of at most 64 placements"
)]
fn moving(count: usize, from: LayerTransform, to: LayerTransform) -> Vec<LayerTransform> {
    (0..count)
        .map(|index| {
            let along = (index as f32 + 0.5) / count as f32;
            let mix = |a: f32, b: f32| a + (b - a) * along;
            LayerTransform {
                position: [
                    mix(from.position[0], to.position[0]),
                    mix(from.position[1], to.position[1]),
                ],
                anchor: from.anchor,
                scale: [
                    mix(from.scale[0], to.scale[0]),
                    mix(from.scale[1], to.scale[1]),
                ],
                rotation_degrees: mix(from.rotation_degrees, to.rotation_degrees),
                opacity: mix(from.opacity, to.opacity) / count as f32,
            }
        })
        .collect()
}

fn motions(opacity: f32) -> [(&'static str, Picture, LayerTransform, LayerTransform); 4] {
    [
        (
            "small pan",
            Picture::Small,
            placed([0.3, 0.4], [1.0 / 3.0, 0.375], 0.0, opacity),
            placed([0.47, 0.49], [1.0 / 3.0, 0.375], 0.0, opacity),
        ),
        (
            "small turn",
            Picture::Small,
            placed([0.55, 0.5], [0.4, 0.45], -10.0, opacity),
            placed([0.6, 0.45], [0.42, 0.45], 50.0, opacity),
        ),
        (
            "whole pan",
            Picture::Whole,
            placed([0.44, 0.5], [1.0, 1.0], 0.0, opacity),
            placed([0.57, 0.53], [1.0, 1.0], 0.0, opacity),
        ),
        (
            "whole turn",
            Picture::Whole,
            placed([0.5, 0.5], [0.9, 0.9], -8.0, opacity),
            placed([0.52, 0.5], [0.95, 0.9], 12.0, opacity),
        ),
    ]
}

fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

fn add_in_blend_space(total: &mut [f32], picture: &[f32], weight: f32, space: BlendSpace) {
    for (total, pixel) in total
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(picture.as_chunks::<4>().0)
    {
        let alpha = pixel[3];
        if alpha <= 0.0 {
            continue;
        }
        for channel in 0..3 {
            let straight = (pixel[channel] / alpha).clamp(0.0, 1.0);
            let straight = match space {
                BlendSpace::LinearLight => srgb_to_linear(straight),
                BlendSpace::SrgbEncoded => straight,
            };
            total[channel] += straight * alpha * weight;
        }
        total[3] += alpha * weight;
    }
}

fn sum_values(size: RenderSize) -> usize {
    usize::try_from(size.pixels()).expect("a small target") * 4
}

fn encoded(total: &[f32], space: BlendSpace) -> Vec<f32> {
    total
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|pixel| {
            let alpha = pixel[3].min(1.0);
            if alpha <= 0.000_001 {
                return [0.0; 4];
            }
            let channel = |value: f32| {
                let straight = (value.min(1.0) / alpha).clamp(0.0, 1.0);
                alpha
                    * match space {
                        BlendSpace::LinearLight => linear_to_srgb(straight),
                        BlendSpace::SrgbEncoded => straight,
                    }
            };
            [
                channel(pixel[0]),
                channel(pixel[1]),
                channel(pixel[2]),
                alpha,
            ]
        })
        .collect()
}

#[test]
fn a_sum_is_its_placements_drawn_alone_and_averaged_in_the_blend_space() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(adapter_gpu());
    if renderer.intermediate_format() != wgpu::TextureFormat::Rgba16Float {
        return;
    }
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let textures = [small_size(), whole_size()]
        .map(|size| rgba_image_texture(&renderer, size, &soft_picture(size)));
    let views =
        textures.map(|texture| texture.create_view(&wgpu::TextureViewDescriptor::default()));
    let size = whole_size();
    for space in SPACES {
        renderer.blend_space = space;
        for (name, picture, from, to) in motions(0.9) {
            for count in [2, 8, MAX_SUM_PLACEMENTS] {
                let placements = moving(count, from, to);
                let draw = |build: &dyn Fn(&mut RenderGraph<'_>, RenderNodeId) -> RenderNodeId| {
                    let mut graph = RenderGraph::new(size);
                    let source = graph.add_source(SourceView::from_wgpu(&views[picture as usize]));
                    let output = build(&mut graph, source);
                    graph.set_output(output).expect("output");
                    read_rgba16f(&renderer, &renderer.execute_graph(&graph).expect("draws"))
                };
                let mut total = vec![0.0_f32; sum_values(size)];
                for placement in &placements {
                    let alone = draw(&|graph, source| {
                        layer_alone(
                            graph,
                            source,
                            LayerTransform {
                                opacity: 1.0,
                                ..*placement
                            },
                        )
                    });
                    add_in_blend_space(&mut total, &alone, placement.opacity, space);
                }
                let reference = encoded(&total, space);
                let sum =
                    draw(&|graph, source| graph.add_sum(source, placements.clone()).expect("sum"));
                assert!(sum.iter().any(|value| *value > 0.5), "{name} draws nothing");
                let worst = sum
                    .iter()
                    .zip(&reference)
                    .map(|(a, b)| (a - b).abs() * 255.0)
                    .fold(0.0, f32::max);
                eprintln!(
                    "MEASURE sum against averaged layers, {space:?} {name} x{count}: {worst} codes"
                );
                assert!(worst <= 1.0, "{space:?} {name} x{count}: {worst} codes");
            }
        }
    }
    assert!(pollster::block_on(scope.pop()).is_none());
}

#[test]
fn a_cpu_sum_matches_the_gpus() {
    let parity = Parity::new();
    let pictures = [
        parity.picture(small_size(), &soft_picture(small_size())),
        parity.picture(whole_size(), &test_card(whole_size(), false)),
    ];
    for space in SPACES {
        for (name, picture, from, to) in motions(0.9) {
            let tolerance = if name.ends_with("turn") {
                Tolerance::Edges
            } else {
                Tolerance::Close
            };
            for count in [2, 8, MAX_SUM_PLACEMENTS] {
                let placements = moving(count, from, to);
                let label = format!("sum-{}-{count}-{space:?}", name.replace(' ', "-"));
                parity.check(&label, whole_size(), tolerance, |graph, side| {
                    graph.set_blend_space(space);
                    let source = graph.add_source(pictures[picture as usize].view(side));
                    graph.add_sum(source, placements.clone())
                });
                parity.check(
                    &format!("{label}-under-a-layer"),
                    whole_size(),
                    tolerance,
                    |graph, side| {
                        graph.set_blend_space(space);
                        let source = graph.add_source(pictures[picture as usize].view(side));
                        let sum = graph.add_sum(source, placements.clone())?;
                        graph.add_composite_over(
                            vec![GraphLayer {
                                source: sum,
                                visual: identity(0.8),
                                blend_mode: BlendMode::Normal,
                            }],
                            Color::rgba(0.2, 0.35, 0.6, 1.0),
                        )
                    },
                );
            }
        }
    }
}

#[test]
fn sixty_four_placements_stored_once_in_eight_bits_stay_within_a_code_of_half_floats() {
    let _lock = gpu_test_lock();
    let half = Renderer::new(adapter_gpu());
    if half.intermediate_format() != wgpu::TextureFormat::Rgba16Float {
        return;
    }
    let eight = Renderer::new(adapter_gpu().with_rgba8_intermediate());
    let scope = half
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let size = whole_size();
    for space in SPACES {
        for opacity in [1.0, 0.12] {
            for (name, picture, from, to) in motions(opacity) {
                let placements = moving(MAX_SUM_PLACEMENTS, from, to);
                let picture_size = match picture {
                    Picture::Small => small_size(),
                    Picture::Whole => whole_size(),
                };
                let draw = |renderer: &Renderer| {
                    let texture =
                        rgba_image_texture(renderer, picture_size, &test_card(picture_size, true));
                    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                    let mut graph = RenderGraph::new(size);
                    graph.set_blend_space(space);
                    let source = graph.add_source(SourceView::from_wgpu(&view));
                    let sum = graph.add_sum(source, placements.clone()).expect("sum");
                    graph.set_output(sum).expect("output");
                    read_rgba8(renderer, &renderer.execute_graph(&graph).expect("draws"))
                };
                let (wide, narrow) = (draw(&half), draw(&eight));
                assert!(wide.iter().any(|byte| *byte > 16), "{name} draws nothing");
                let mut histogram = [0_usize; 256];
                for (a, b) in wide.iter().zip(&narrow) {
                    histogram[usize::from(a.abs_diff(*b))] += 1;
                }
                let worst = histogram.iter().rposition(|count| *count > 0).unwrap_or(0);
                eprintln!(
                    "MEASURE 8-bit sum against half float, {space:?} {name} at opacity {opacity}: \
                     worst {worst} codes, {} of {} samples differ",
                    wide.len() - histogram[0],
                    wide.len()
                );
                assert!(
                    worst <= 1,
                    "{space:?} {name} at opacity {opacity}: {worst} codes"
                );
            }
        }
    }
    assert!(pollster::block_on(scope.pop()).is_none());
}

fn small_sum_placements() -> Vec<LayerTransform> {
    moving(
        8,
        placed([0.3, 0.4], [1.0 / 3.0, 0.375], 0.0, 0.9),
        placed([0.42, 0.46], [1.0 / 3.0, 0.375], 20.0, 0.9),
    )
}

fn small_layers_around_a_sum<'a>(
    graph: &mut RenderGraph<'a>,
    view: &'a wgpu::TextureView,
    over: BlendMode,
    background: Option<Color>,
) -> RenderNodeId {
    let source = graph.add_source(SourceView::from_wgpu(view));
    let sum = graph.add_sum(source, small_sum_placements()).expect("sum");
    let layers = vec![
        GraphLayer {
            source,
            visual: placed([0.7, 0.3], [0.3, 0.3], 10.0, 0.8),
            blend_mode: BlendMode::Normal,
        },
        GraphLayer {
            source: sum,
            visual: identity(0.7),
            blend_mode: over,
        },
        GraphLayer {
            source,
            visual: placed([0.4, 0.6], [0.25, 0.3], -20.0, 0.9),
            blend_mode: BlendMode::Screen,
        },
    ];
    let output = match background {
        Some(background) => graph.add_composite_over(layers, background),
        None => graph.add_composite(layers),
    }
    .expect("composite");
    graph.set_output(output).expect("output");
    output
}

#[test]
fn a_layer_over_a_sum_is_drawn_inside_the_sums_bounds_and_shares_a_pass_where_layers_do() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let texture = rgba_image_texture(&renderer, small_size(), &soft_picture(small_size()));
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let placements = small_sum_placements();
    for size in target_sizes() {
        let union = sum_bounds(&placements, size).expect("on the target");
        assert_eq!(LayerTier::of(union, size), LayerTier::Small);
        for space in SPACES {
            renderer.blend_space = space;
            for over in [BlendMode::Normal, BlendMode::Screen, BlendMode::PlusLighter] {
                for background in [None, Some(Color::rgba(0.2, 0.4, 0.6, 1.0))] {
                    let draw = |full_frame: bool| {
                        renderer
                            .full_frame_layers
                            .store(full_frame, Ordering::Relaxed);
                        renderer.clear_texture_pool();
                        let mut graph = RenderGraph::new(size);
                        let output = small_layers_around_a_sum(&mut graph, &view, over, background);
                        let plan = graph.compile().expect("compiles");
                        let prepared = renderer.prepare_frame(&graph, &plan.order);
                        let drawn = prepared.composite(output).expect("composite").drawn.clone();
                        let before = renderer.composite_pipelines.lock().expect("log").passes;
                        let stored =
                            read_stored(&renderer, &renderer.execute_graph(&graph).expect("draws"));
                        let passes =
                            renderer.composite_pipelines.lock().expect("log").passes - before;
                        (stored, drawn, passes)
                    };
                    for batch_limit in [COMPOSITE_BATCH_LAYERS, 0] {
                        renderer
                            .composite_batch_limit
                            .store(batch_limit, Ordering::Relaxed);
                        renderer
                            .composite_pipelines
                            .lock()
                            .expect("log")
                            .drawn
                            .clear();
                        let (bounded, drawn, passes) = draw(false);
                        assert_eq!(drawn[1], (1, union, LayerTier::Small));
                        if batch_limit == COMPOSITE_BATCH_LAYERS {
                            assert_eq!(passes, 1, "{size:?} {space:?} {over:?}");
                            assert!(
                                renderer
                                    .composite_pipelines
                                    .lock()
                                    .expect("log")
                                    .drawn
                                    .iter()
                                    .all(|(program, _, tier, several)| {
                                        (*program, *tier, *several)
                                            == (CompositeProgram::Loop, LayerTier::Small, true)
                                    })
                            );
                        }
                        let (full_frame, _, _) = draw(true);
                        assert!(bounded.iter().any(|byte| *byte != 0));
                        assert!(
                            bounded == full_frame,
                            "{size:?} {space:?} {over:?} over {background:?}, batches of \
                             {batch_limit}"
                        );
                    }
                }
            }
        }
    }
    renderer.full_frame_layers.store(false, Ordering::Relaxed);
    renderer.composite_batch_limit.store(0, Ordering::Relaxed);
    assert!(pollster::block_on(scope.pop()).is_none());
}

#[test]
fn only_an_unmoved_layer_takes_the_bounds_of_what_it_shows() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let texture = rgba_image_texture(&renderer, small_size(), &soft_picture(small_size()));
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let size = whole_size();
    let placements = small_sum_placements();
    let mut graph = RenderGraph::new(size);
    let source = graph.add_source(SourceView::from_wgpu(&view));
    let sum = graph.add_sum(source, placements.clone()).expect("sum");
    let empty_sum = graph.add_sum(source, Vec::new()).expect("sum");
    let small_composite = layer_alone(&mut graph, source, placements[0]);
    let moved = placed([0.5, 0.52], [1.0, 1.0], 0.0, 1.0);
    let turned = placed([0.5, 0.5], [1.0, 1.0], 90.0, 1.0);
    let visuals = [
        (sum, identity(1.0)),
        (sum, identity(0.3)),
        (sum, moved),
        (sum, turned),
        (small_composite, identity(1.0)),
        (source, identity(1.0)),
        (empty_sum, identity(1.0)),
    ];
    let output = graph
        .add_composite(
            visuals
                .iter()
                .map(|(source, visual)| GraphLayer {
                    source: *source,
                    visual: *visual,
                    blend_mode: BlendMode::Normal,
                })
                .collect(),
        )
        .expect("composite");
    graph.set_output(output).expect("output");
    let plan = graph.compile().expect("compiles");
    let prepared = renderer.prepare_frame(&graph, &plan.order);
    let union = sum_bounds(&placements, size).expect("on the target");
    assert_eq!(LayerTier::of(union, size), LayerTier::Small);
    let bounds = prepared
        .composite(output)
        .expect("composite")
        .drawn
        .iter()
        .map(|(index, bounds, _)| (*index, *bounds))
        .collect::<Vec<_>>();
    let as_placed = |index: usize| {
        (
            index,
            layer_bounds(visuals[index].1, size).expect("reaches"),
        )
    };
    assert_eq!(
        bounds,
        [
            (0, union),
            (1, union),
            as_placed(2),
            as_placed(3),
            (4, layer_bounds(placements[0], size).expect("reaches"),),
            as_placed(5),
        ]
    );
    assert_eq!(prepared.sum(sum).expect("sum").region, union);
}

#[test]
fn placements_that_add_nothing_are_skipped_and_a_sum_of_none_is_transparent() {
    let _lock = gpu_test_lock();
    let size = whole_size();
    let picture = soft_picture(small_size());
    let cpu_source = CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(small_size(), &picture).expect("picture"),
    ));
    let cpu = CpuRenderer::new(2);
    let kept = small_sum_placements();
    let adds_nothing = [
        LayerTransform {
            opacity: 0.0,
            ..kept[0]
        },
        LayerTransform {
            scale: [0.0, 0.4],
            ..kept[1]
        },
        placed([3.0, 3.0], [0.2, 0.2], 0.0, 0.5),
    ];
    let mut padded = kept.clone();
    padded.insert(3, adds_nothing[0]);
    padded.insert(0, adds_nothing[1]);
    padded.push(adds_nothing[2]);
    for gpu in gpus_by_intermediate() {
        let renderer = Renderer::new(gpu);
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let texture = rgba_image_texture(&renderer, small_size(), &picture);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let draw = |placements: &[LayerTransform]| {
            renderer.clear_texture_pool();
            let mut graph = RenderGraph::new(size);
            let source = graph.add_source(SourceView::from_wgpu(&view));
            let sum = graph.add_sum(source, placements.to_vec()).expect("sum");
            graph.set_output(sum).expect("output");
            read_stored(&renderer, &renderer.execute_graph(&graph).expect("draws"))
        };
        let drawn = draw(&kept);
        assert!(drawn.iter().any(|byte| *byte != 0));
        assert!(
            drawn == draw(&padded),
            "placements that add nothing change the sum"
        );
        assert!(draw(&[]).iter().all(|byte| *byte == 0));
        assert!(draw(&adds_nothing).iter().all(|byte| *byte == 0));
        assert!(pollster::block_on(scope.pop()).is_none());
    }
    let draw = |placements: &[LayerTransform]| {
        let mut graph = RenderGraph::new(size);
        let source = graph.add_source(SourceView::cpu(&cpu_source));
        let sum = graph.add_sum(source, placements.to_vec()).expect("sum");
        graph.set_output(sum).expect("output");
        cpu.execute_graph(&graph).expect("draws")
    };
    assert_eq!(draw(&kept).stored_bits(), draw(&padded).stored_bits());
    assert!(draw(&kept).bounds().pixels() * 2 < sum_values(size) / 4);
    assert!(draw(&[]).bounds().is_empty());
    assert!(draw(&adds_nothing).bounds().is_empty());
}

#[test]
fn a_sum_refuses_a_placement_a_layer_would_refuse_on_both_renderers() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let picture = soft_picture(small_size());
    let texture = rgba_image_texture(&renderer, small_size(), &picture);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let cpu_source = CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(small_size(), &picture).expect("picture"),
    ));
    let cpu = CpuRenderer::new(1);
    for refused in [
        placed([0.5, 0.5], [1.0, 1.0], 0.0, 1.5),
        placed([f32::NAN, 0.5], [1.0, 1.0], 0.0, 0.5),
    ] {
        let placements = vec![identity(0.5), refused];
        let mut graph = RenderGraph::new(whole_size());
        let source = graph.add_source(SourceView::from_wgpu(&view));
        let sum = graph.add_sum(source, placements.clone()).expect("sum");
        graph.set_output(sum).expect("output");
        assert_eq!(
            renderer.execute_graph(&graph).err(),
            Some(GraphError::Render(RenderError::InvalidVisual))
        );
        let mut graph = RenderGraph::new(whole_size());
        let source = graph.add_source(SourceView::cpu(&cpu_source));
        let sum = graph.add_sum(source, placements).expect("sum");
        graph.set_output(sum).expect("output");
        assert_eq!(
            cpu.execute_graph(&graph).err(),
            Some(GraphError::Render(RenderError::InvalidVisual))
        );
    }
}

fn fnv(hash: u64, bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn cpu_sums_hash(cpu: &CpuRenderer) -> u64 {
    let canvas = RenderSize::new(240, 135).expect("size");
    let shown_within_the_canvas = {
        let (size, pixels) = &pictures(false)[0];
        let small = CpuSource::image(Arc::new(
            CpuImage::from_premultiplied_rgba8(*size, pixels).expect("picture"),
        ));
        let mut graph = RenderGraph::new(canvas);
        let source = graph.add_source(SourceView::cpu(&small));
        let shown = layer_alone(
            &mut graph,
            source,
            placed([0.5, 0.5], [0.84375, 1.0], 0.0, 1.0),
        );
        graph.set_output(shown).expect("output");
        CpuSource::image(cpu.execute_graph(&graph).expect("draws"))
    };
    let whole = CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(canvas, &test_card(canvas, false)).expect("picture"),
    ));
    let motions = [
        (
            placed([0.3, 0.2], [0.1, 0.1], 0.0, 0.9),
            placed([0.34, 0.2], [0.1, 0.1], 0.0, 0.9),
        ),
        (
            placed([0.6, 0.1], [0.1, 0.12], 0.0, 0.9),
            placed([0.62, 0.9], [0.14, 0.1], 0.0, 0.5),
        ),
        (
            placed([0.45, 0.5], [1.0, 1.0], 0.0, 1.0),
            placed([0.47, 0.51], [1.0, 1.0], 0.0, 1.0),
        ),
        (
            placed([0.5, 0.5], [1.0, 1.0], 10.0, 1.0),
            placed([0.5, 0.5], [1.0, 1.0], 40.0, 1.0),
        ),
        (
            placed([0.3, 0.6], [0.31, 0.27], -40.0, 0.8),
            placed([0.4, 0.5], [0.2, 0.3], 15.0, 0.8),
        ),
        (
            placed([0.5, 0.5], [-2.3, 1.7], 0.0, 1.0),
            placed([0.5, 0.5], [-2.0, 1.9], 0.0, 1.0),
        ),
    ];
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for source in [&shown_within_the_canvas, &whole] {
        for (from, to) in motions {
            for count in [2, 8, MAX_SUM_PLACEMENTS] {
                let mut graph = RenderGraph::new(canvas);
                let node = graph.add_source(SourceView::cpu(source));
                let sum = graph.add_sum(node, moving(count, from, to)).expect("sum");
                graph.set_output(sum).expect("output");
                let image = cpu.execute_graph(&graph).expect("draws");
                let bounds = image.bounds();
                hash = fnv(
                    hash,
                    [bounds.x, bounds.y, bounds.width, bounds.height]
                        .into_iter()
                        .flat_map(u32::to_le_bytes),
                );
                hash = fnv(
                    hash,
                    image
                        .stored_bits()
                        .into_iter()
                        .flatten()
                        .flat_map(u16::to_le_bytes),
                );
            }
        }
    }
    hash
}

const PINNED_CPU_SUMS: u64 = 2_722_666_520_309_920_100;

#[test]
fn cpu_sums_are_the_same_on_every_thread_count_and_band_height_and_stay_pinned() {
    let one_band = cpu_sums_hash(&CpuRenderer::with_band_rows(1, usize::MAX));
    for (threads, rows) in [(1, 3), (5, 1), (5, usize::MAX)] {
        assert_eq!(
            cpu_sums_hash(&CpuRenderer::with_band_rows(threads, rows)),
            one_band,
            "{threads} threads with bands of {rows} rows"
        );
    }
    for threads in [1, 3, 8, 24] {
        assert_eq!(
            cpu_sums_hash(&CpuRenderer::new(threads)),
            one_band,
            "{threads} threads"
        );
    }
    assert_eq!(one_band, PINNED_CPU_SUMS);
}

#[test]
fn each_composite_shader_has_the_slots_its_renderer_fills() {
    for (shader, slots) in [
        (alpha2_shaders::COMPOSITE_WGSL, COMPOSITE_BATCH_LAYERS),
        (alpha2_shaders::COMPOSITE_SUM_WGSL, MAX_SUM_PLACEMENTS),
    ] {
        assert!(
            shader.contains(&format!("const BATCH_LAYERS: u32 = {slots}u;")),
            "{slots}"
        );
    }
}

#[test]
fn a_sum_on_a_reused_target_leaves_nothing_of_the_frame_before_it() {
    let _lock = gpu_test_lock();
    for gpu in gpus_by_intermediate() {
        let renderer = Renderer::new(gpu);
        let size = whole_size();
        let card = rgba_image_texture(&renderer, size, &test_card(size, true))
            .create_view(&wgpu::TextureViewDescriptor::default());
        let small_sum = || {
            let mut graph = RenderGraph::new(size);
            let source = graph.add_source(SourceView::from_wgpu(&card));
            let sum = graph
                .add_sum(
                    source,
                    moving(
                        8,
                        placed([0.3, 0.3], [0.2, 0.2], 0.0, 1.0),
                        placed([0.4, 0.35], [0.2, 0.2], 0.0, 1.0),
                    ),
                )
                .expect("sum");
            graph.set_output(sum).expect("output");
            read_stored(&renderer, &renderer.execute_graph(&graph).expect("draws"))
        };
        renderer.clear_texture_pool();
        let fresh = small_sum();
        assert!(fresh.iter().any(|byte| *byte != 0));
        for _ in 0..4 {
            let mut graph = RenderGraph::new(size);
            let source = graph.add_source(SourceView::from_wgpu(&card));
            let once = layer_alone(&mut graph, source, identity(1.0));
            let twice = layer_alone(&mut graph, once, identity(1.0));
            graph.set_output(twice).expect("output");
            drop(renderer.execute_graph(&graph).expect("draws"));
            assert!(
                fresh == small_sum(),
                "a reused target shows the frame before it"
            );
        }
    }
}

#[test]
fn the_placements_of_one_pass_fit_the_smallest_uniform_binding_a_device_offers() {
    assert!(
        float_uniform_bytes(SUM_UNIFORM_FLOATS)
            <= wgpu::Limits::downlevel_webgl2_defaults().max_uniform_buffer_binding_size
    );
}

#[test]
fn warming_a_graph_with_a_sum_creates_the_sum_pipeline_once() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let texture = rgba_image_texture(&renderer, small_size(), &soft_picture(small_size()));
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut graph = RenderGraph::new(whole_size());
    let source = graph.add_source(SourceView::from_wgpu(&view));
    let sum = graph.add_sum(source, small_sum_placements()).expect("sum");
    graph.set_output(sum).expect("output");
    let before = renderer.pipeline_cache_stats().builtins;
    let report = renderer.warmup_graph(&graph).expect("warms");
    assert_eq!(report.builtins, 1);
    assert_eq!(renderer.pipeline_cache_stats().builtins, before + 1);
    drop(renderer.execute_graph(&graph).expect("draws"));
    assert_eq!(renderer.pipeline_cache_stats().builtins, before + 1);
    assert!(pollster::block_on(scope.pop()).is_none());
}
