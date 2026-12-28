use super::*;
use crate::composite::PixelRect;
use crate::{EffectId, RenderNodeId};
use alpha2_geometry::{CanvasSize, build_scene};

fn card(renderer: &Renderer, size: RenderSize) -> wgpu::Texture {
    let pixels = (0..size.height)
        .flat_map(|y| (0..size.width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let on = (x / 3 + y / 5) % 2 == 0 || x < 2 || y < 2;
            let alpha = if on {
                255
            } else {
                u8::try_from((x * 7 + y * 3) % 200).expect("small")
            };
            [alpha / 2, alpha, alpha / 3, alpha]
        })
        .collect::<Vec<_>>();
    rgba_image_texture(renderer, size, &pixels)
}

struct Case {
    canvas: [u32; 2],
    position: [f32; 2],
    scale: [f32; 2],
    turn: f32,
}

impl Case {
    fn size(&self) -> RenderSize {
        RenderSize::new(self.canvas[0], self.canvas[1]).expect("size")
    }

    fn placement(&self) -> LayerTransform {
        LayerTransform {
            position: self.position,
            scale: self.scale,
            rotation_degrees: self.turn,
            ..UNMOVED
        }
    }
}

const UNMOVED: LayerTransform = LayerTransform {
    position: [0.5, 0.5],
    anchor: [0.5, 0.5],
    scale: [1.0, 1.0],
    rotation_degrees: 0.0,
    opacity: 1.0,
};

const SHADOW: [f32; 4] = [0.1, 0.2, 0.4, 0.8];

fn layer(source: RenderNodeId, visual: LayerTransform) -> GraphLayer {
    GraphLayer {
        source,
        visual,
        blend_mode: BlendMode::Normal,
    }
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum Known {
    Region,
    WholeCanvas,
}

fn drawn<'a>(
    renderer: &Renderer,
    size: RenderSize,
    known: Known,
    content: impl FnOnce(&mut RenderGraph<'a>) -> RenderNodeId,
    look: impl FnOnce(&mut RenderGraph<'a>, RenderNodeId) -> RenderNodeId,
) -> (Vec<u8>, u64) {
    let mut graph = RenderGraph::new(size);
    let content = content(&mut graph);
    if known == Known::WholeCanvas {
        graph.content_regions[content.index] = PixelRect::whole(size);
    }
    let output = look(&mut graph, content);
    graph.set_output(output).expect("output");
    let pixels = graph.content_regions[content.index + 1..]
        .iter()
        .map(|region| region.area())
        .sum();
    let picture = renderer.execute_graph(&graph).expect("executes");
    (read_stored(renderer, &picture), pixels)
}

fn both<'a>(
    renderer: &Renderer,
    size: RenderSize,
    what: &str,
    content: impl Fn(&mut RenderGraph<'a>) -> RenderNodeId,
    look: impl Fn(&mut RenderGraph<'a>, RenderNodeId) -> RenderNodeId,
) -> (u64, u64) {
    let (bounded, bounded_pixels) = drawn(renderer, size, Known::Region, &content, &look);
    let (whole, whole_pixels) = drawn(renderer, size, Known::WholeCanvas, &content, &look);
    assert!(
        bounded == whole,
        "{what}: {} bytes differ",
        bounded.iter().zip(&whole).filter(|(a, b)| a != b).count()
    );
    (bounded_pixels, whole_pixels)
}

fn placed_card<'a>(
    view: &'a wgpu::TextureView,
    case: &Case,
) -> impl Fn(&mut RenderGraph<'a>) -> RenderNodeId {
    let placement = case.placement();
    move |graph| {
        let source = graph.add_source(SourceView::from_wgpu(view));
        graph
            .add_composite(vec![layer(source, placement)])
            .expect("composite")
    }
}

fn cards_shadow(
    view: &wgpu::TextureView,
    renderer: &Renderer,
    case: &Case,
    offset: [f32; 2],
    sigma: f32,
) -> (u64, u64) {
    both(
        renderer,
        case.size(),
        &format!(
            "{:?} at {:?} x{:?} turn {} offset {offset:?} sigma {sigma}",
            case.canvas, case.position, case.scale, case.turn
        ),
        placed_card(view, case),
        |graph, placed| {
            let shadow = graph
                .add_shadow(placed, offset, sigma, SHADOW)
                .expect("shadow");
            graph
                .add_composite(vec![layer(shadow, UNMOVED), layer(placed, UNMOVED)])
                .expect("composite")
        },
    )
}

const PLACES: [([f32; 2], [f32; 2], f32); 6] = [
    ([0.5, 0.5], [0.2, 0.1], 0.0),
    ([0.05, 0.93], [0.2, 0.15], 0.0),
    ([0.98, 0.02], [0.3, 0.1], 20.0),
    ([0.5, 0.5], [0.9, 0.1], -33.0),
    ([0.5, 0.5], [1.4, 0.2], 0.0),
    ([-0.2, 0.5], [0.2, 0.2], 0.0),
];

fn cases() -> Vec<Case> {
    [[320, 180], [321, 181], [97, 61]]
        .into_iter()
        .flat_map(|canvas| {
            PLACES.map(|(position, scale, turn)| Case {
                canvas,
                position,
                scale,
                turn,
            })
        })
        .collect()
}

#[test]
fn a_shadow_drawn_in_its_region_matches_the_whole_canvas_bit_for_bit() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins");
    let card = card(&renderer, RenderSize::new(60, 24).expect("size"));
    let view = card.create_view(&wgpu::TextureViewDescriptor::default());
    for case in cases() {
        for offset in [[0.0, 0.0], [4.5, 4.5], [-13.0, 7.25], [30.0, -22.0]] {
            for sigma in [0.0, 0.6, 3.0, 9.0, 40.0] {
                cards_shadow(&view, &renderer, &case, offset, sigma);
            }
        }
    }
}

#[test]
fn a_small_titles_shadow_draws_a_small_part_of_the_canvas() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins");
    let card = card(&renderer, RenderSize::new(600, 80).expect("size"));
    let view = card.create_view(&wgpu::TextureViewDescriptor::default());
    let title = Case {
        canvas: [1920, 1080],
        position: [0.5, 0.8],
        scale: [600.0 / 1920.0, 80.0 / 1080.0],
        turn: 0.0,
    };
    let (bounded, whole) = cards_shadow(&view, &renderer, &title, [4.5, 4.5], 9.0);
    assert!(bounded * 10 < whole, "{bounded} of {whole} pixels");
}

#[test]
fn a_drop_shadow_drawn_in_its_region_matches_the_whole_canvas_bit_for_bit() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins");
    let card = card(&renderer, RenderSize::new(60, 24).expect("size"));
    let view = card.create_view(&wgpu::TextureViewDescriptor::default());
    for case in cases() {
        for (distance, softness) in [(0.0, 0.05), (0.08, 0.0), (0.2, 0.1)] {
            for shadow_only in [false, true] {
                let (bounded, whole) = both(
                    &renderer,
                    case.size(),
                    &format!(
                        "{:?} at {:?} distance {distance} softness {softness} only {shadow_only}",
                        case.canvas, case.position
                    ),
                    placed_card(&view, &case),
                    |graph, placed| {
                        graph
                            .add_effect(
                                EffectId::from_static(crate::builtins::DROP_SHADOW_ID, 1),
                                placed,
                                EffectParams::new()
                                    .with("distance", ParamValue::Float(distance))
                                    .with("softness", ParamValue::Float(softness))
                                    .with("shadow_only", ParamValue::Bool(shadow_only)),
                                EffectRuntime::default(),
                            )
                            .expect("drop shadow")
                    },
                );
                assert!(bounded <= whole);
            }
        }
    }
}

#[test]
fn a_feathered_shape_drawn_in_its_region_matches_the_whole_canvas_bit_for_bit() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins");
    for canvas in [[320, 180], [321, 181]] {
        let size = RenderSize::new(canvas[0], canvas[1]).expect("size");
        for center in [[0.5, 0.5], [0.02, 0.9], [-0.4, 0.5]] {
            for sigma in [0.6, 3.0, 9.0, 40.0] {
                let scene = Arc::new(build_scene(
                    &[
                        vector::rectangle(center[0], center[1], 0.2, 0.15),
                        vector::fill(vector::solid(1.0, 1.0, 1.0, 1.0)),
                    ],
                    CanvasSize::new(size.width, size.height),
                ));
                let (bounded, whole) = both(
                    &renderer,
                    size,
                    &format!("{canvas:?} at {center:?} sigma {sigma}"),
                    |graph| graph.add_vector(Arc::clone(&scene)),
                    |graph, shape| {
                        graph
                            .add_gaussian_pixels(shape, sigma, EffectRuntime::default())
                            .expect("feather")
                    },
                );
                assert!(sigma > 9.0 || bounded * 2 < whole, "{bounded} of {whole}");
            }
        }
    }
}
