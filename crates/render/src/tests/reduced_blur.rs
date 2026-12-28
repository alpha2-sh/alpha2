#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::f32::consts::TAU;

use super::*;
use crate::builtins::{GLOW_ID, UNSHARP_MASK_ID};
use crate::{CpuImage, CpuRenderer, CpuSource, EffectId, RenderNodeId};

const NEAR: f32 = 0.6;

const HALF_FLOATS: f32 = 0.2;

type Rgb = [f32; 3];

struct Scene {
    size: RenderSize,
    texels: Vec<Rgb>,
    gpu: Renderer,
    texture: wgpu::Texture,
    cpu: CpuRenderer,
    picture: CpuSource,
}

fn lines_noise_and_shapes(size: RenderSize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_u32;
    (0..size.height)
        .flat_map(|y| (0..size.width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = state >> 24;
            let line =
                (x / 97 + y / 61) % 2 == 0 && x % 97 > 30 || x.is_multiple_of(53) || y % 71 < 2;
            let shape = (x as f32 * 0.021).sin() * (y as f32 * 0.017).cos() * 90.0 + 128.0;
            [
                if line { 255 } else { 0 },
                if noise > 127 { 255 } else { 0 },
                (shape as u32 + noise / 8).min(255) as u8,
                255,
            ]
        })
        .collect()
}

fn channels(pixels: &[u8]) -> Vec<Rgb> {
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|texel| [0, 1, 2].map(|at| f32::from(texel[at]) / 255.0))
        .collect()
}

fn cpu_picture(size: RenderSize, pixels: &[u8]) -> CpuSource {
    CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(size, pixels).expect("picture"),
    ))
}

impl Scene {
    fn show(&mut self, pixels: &[u8]) {
        self.texels = channels(pixels);
        self.texture = rgba_image_texture(&self.gpu, self.size, pixels);
        self.picture = cpu_picture(self.size, pixels);
    }

    fn new(width: u32, height: u32) -> Self {
        let size = RenderSize::new(width, height).expect("size");
        let pixels = lines_noise_and_shapes(size);
        let [gpu, _] = gpus_by_intermediate();
        let mut gpu = Renderer::new(gpu);
        gpu.register_builtins().expect("built-ins");
        Self {
            size,
            texels: channels(&pixels),
            texture: rgba_image_texture(&gpu, size, &pixels),
            gpu,
            cpu: CpuRenderer::new(4),
            picture: cpu_picture(size, &pixels),
        }
    }

    fn drawn(
        &self,
        look: impl Fn(&mut RenderGraph<'_>, RenderNodeId) -> RenderNodeId,
    ) -> [(&'static str, Vec<Rgb>); 2] {
        let graph = |source| {
            let mut graph = RenderGraph::new(self.size);
            let source = graph.add_source(source);
            let placed = graph
                .add_composite(vec![GraphLayer {
                    source,
                    visual: visual([1.0, 1.0], 1.0),
                    blend_mode: BlendMode::Normal,
                }])
                .expect("composite");
            let output = look(&mut graph, placed);
            graph.set_output(output).expect("output");
            graph
        };
        let view = self
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let gpu = self
            .gpu
            .execute_graph(&graph(SourceView::from_wgpu(&view)))
            .expect("the GPU draws it");
        let cpu = self
            .cpu
            .execute_graph(&graph(SourceView::cpu(&self.picture)))
            .expect("the CPU draws it");
        let rgb = |values: Vec<f32>| {
            values
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&[red, green, blue, _]| [red, green, blue])
                .collect::<Vec<_>>()
        };
        let halves = cpu
            .stored_bits()
            .as_flattened()
            .iter()
            .map(|bits| half_to_f32(*bits))
            .collect();
        [
            ("GPU", rgb(read_rgba16f(&self.gpu, &gpu))),
            ("CPU", rgb(halves)),
        ]
    }

    fn inside(&self, sigma: f32) -> Vec<(u32, u32)> {
        let border = (sigma * 3.0).ceil() as u32 + 1;
        let columns = (border..self.size.width - border).step_by(13);
        columns
            .flat_map(|x| {
                (border..self.size.height - border)
                    .step_by(11)
                    .map(move |y| (x, y))
            })
            .collect()
    }

    fn exact(&self, texels: &[Rgb], sigma: f32, points: &[(u32, u32)]) -> Vec<Rgb> {
        let reach = (sigma * 4.5).ceil() as i32;
        let weights = (-reach..=reach)
            .map(|at| (-0.5 * (at as f32 / sigma).powi(2)).exp() / (sigma * TAU.sqrt()))
            .collect::<Vec<_>>();
        let (width, height) = (self.size.width as i32, self.size.height as i32);
        let sum = |texel: &dyn Fn(i32) -> Rgb| {
            (-reach..=reach)
                .zip(&weights)
                .fold([0.0_f32; 3], |total, (by, weight)| {
                    let texel = texel(by);
                    [0, 1, 2].map(|channel| total[channel] + texel[channel] * weight)
                })
        };
        let mut column = (u32::MAX, Vec::new());
        points
            .iter()
            .map(|&(x, y)| {
                if column.0 != x {
                    let rows = (0..height).map(|row| {
                        sum(&|by| {
                            let from = (x as i32 + by).clamp(0, width - 1);
                            texels[(row * width + from) as usize]
                        })
                    });
                    column = (x, rows.collect());
                }
                sum(&|by| column.1[(y as i32 + by).clamp(0, height - 1) as usize])
            })
            .collect()
    }

    fn farthest(&self, drawn: &[Rgb], points: &[(u32, u32)], expected: &[Rgb]) -> f32 {
        points
            .iter()
            .zip(expected)
            .flat_map(|(&(x, y), expected)| {
                let texel = drawn[(y * self.size.width + x) as usize];
                [0, 1, 2].map(|channel| (texel[channel] - expected[channel]).abs() * 255.0)
            })
            .fold(0.0, f32::max)
    }

    fn assert_near_the_full_size_one(
        &self,
        what: &str,
        sigma: f32,
        look: impl Fn(&mut RenderGraph<'_>, RenderNodeId) -> RenderNodeId,
        exact: impl Fn(&[(u32, u32)]) -> Vec<Rgb>,
    ) {
        let points = self.inside(sigma);
        let exact = exact(&points);
        let reduced = self.drawn(&look);
        let full = self.drawn(|graph, source| {
            graph.keep_blurs_at_full_size();
            look(graph, source)
        });
        for ((renderer, reduced), (_, full)) in reduced.iter().zip(&full) {
            let full_size = points
                .iter()
                .map(|(x, y)| full[(y * self.size.width + x) as usize])
                .collect::<Vec<_>>();
            let change = self.farthest(reduced, &points, &full_size);
            let error = self.farthest(reduced, &points, &exact);
            let full_error = self.farthest(full, &points, &exact);
            eprintln!(
                "{what} on the {renderer} at {:?}: {change:.2} steps from the full-size one, \
                 {error:.2} from the exact one, which that is {full_error:.2} from",
                self.size,
            );
            assert!(
                change <= NEAR + HALF_FLOATS,
                "{what} on the {renderer}: {change:.2} steps"
            );
            assert!(
                error <= full_error + HALF_FLOATS,
                "{what} on the {renderer}: {error:.2} steps, {full_error:.2} at full size"
            );
        }
    }
}

fn blur(graph: &mut RenderGraph<'_>, source: RenderNodeId, sigma: f32) -> RenderNodeId {
    graph
        .add_gaussian_pixels(source, sigma, EffectRuntime::default())
        .expect("the blur")
}

fn reduction_of(sigma: f32) -> u32 {
    let mut graph = RenderGraph::new(RenderSize::new(4096, 4096).expect("size"));
    let source = graph.add_composite(Vec::new()).expect("an empty composite");
    blur(&mut graph, source, sigma);
    4096 / graph
        .extents
        .iter()
        .map(|extent| extent.width)
        .min()
        .expect("nodes")
}

#[test]
fn a_reduced_blur_stays_near_the_full_size_one() {
    let _lock = gpu_test_lock();
    for (width, height) in [(1921, 1081)] {
        let scene = Scene::new(width, height);
        for (sigma, factor) in [
            (10.8, 2),
            (12.0, 2),
            (16.0, 2),
            (13.5, 2),
            (21.5, 2),
            (21.7, 4),
            (32.0, 4),
            (27.0, 4),
            (54.0, 8),
            (108.0, 8),
        ] {
            assert_eq!(reduction_of(sigma), factor, "sigma {sigma}");
            scene.assert_near_the_full_size_one(
                &format!("sigma {sigma}"),
                sigma,
                |graph, source| blur(graph, source, sigma),
                |points| scene.exact(&scene.texels, sigma, points),
            );
        }
    }
}

#[test]
fn every_blur_is_near_the_exact_gaussian() {
    let _lock = gpu_test_lock();
    let mut scene = Scene::new(960, 8);
    let bars = |x: u32| x % 53 < 4;
    let pixels = (0..8)
        .flat_map(|_| 0..960)
        .flat_map(|x| if bars(x) { [255; 4] } else { [0, 0, 0, 255] })
        .collect::<Vec<_>>();
    scene.show(&pixels);
    for half_steps in 7_u8..=180 {
        let sigma = f32::from(half_steps) / 2.0;
        let border = (sigma * 3.0).ceil() as u32 + 1;
        let points = (border..960 - border)
            .step_by(3)
            .map(|x| (x, 4))
            .collect::<Vec<_>>();
        let exact = scene.exact(&scene.texels, sigma, &points);
        for (renderer, drawn) in scene.drawn(|graph, source| blur(graph, source, sigma)) {
            let error = scene.farthest(&drawn, &points, &exact);
            assert!(
                error <= NEAR,
                "sigma {sigma} on the {renderer}: {error:.2} steps"
            );
        }
    }
}

#[test]
fn glow_and_unsharp_at_full_strength_stay_near_the_full_size_blur() {
    const THRESHOLD: f32 = 0.6;
    let _lock = gpu_test_lock();
    let scene = Scene::new(1280, 720);
    let bright = scene
        .texels
        .iter()
        .map(|texel| texel.map(|value| (value - THRESHOLD).max(0.0)))
        .collect::<Vec<_>>();
    let at = |&(x, y): &(u32, u32)| scene.texels[(y * scene.size.width + x) as usize];
    for sigma in [10.8, 16.0, 21.5] {
        let radius = ParamValue::Float(sigma * 2.0 / 720.0);
        scene.assert_near_the_full_size_one(
            &format!("glow of sigma {sigma}"),
            sigma,
            |graph, source| {
                graph
                    .add_effect(
                        EffectId::from_static(GLOW_ID, 1),
                        source,
                        EffectParams::new()
                            .with("threshold", ParamValue::Float(THRESHOLD))
                            .with("intensity", ParamValue::Float(3.0))
                            .with("radius", radius.clone()),
                        EffectRuntime::default(),
                    )
                    .expect("glow")
            },
            |points| {
                let bloom = scene.exact(&bright, sigma, points);
                points
                    .iter()
                    .zip(&bloom)
                    .map(|(point, bloom)| {
                        let source = at(point);
                        [0, 1, 2]
                            .map(|channel| (source[channel] + bloom[channel] * 3.0).clamp(0.0, 1.0))
                    })
                    .collect()
            },
        );
        scene.assert_near_the_full_size_one(
            &format!("unsharp mask of sigma {sigma}"),
            sigma,
            |graph, source| {
                graph
                    .add_effect(
                        EffectId::from_static(UNSHARP_MASK_ID, 1),
                        source,
                        EffectParams::new()
                            .with("amount", ParamValue::Float(5.0))
                            .with("radius", radius.clone()),
                        EffectRuntime::default(),
                    )
                    .expect("unsharp mask")
            },
            |points| {
                let around = scene.exact(&scene.texels, sigma, points);
                points
                    .iter()
                    .zip(&around)
                    .map(|(point, around)| {
                        let source = at(point);
                        [0, 1, 2].map(|channel| {
                            let detail = source[channel] - around[channel];
                            (source[channel] + detail * 5.0).clamp(0.0, 1.0)
                        })
                    })
                    .collect()
            },
        );
    }
}

fn planned_pixels(size: RenderSize, sigma: f32, full_size: bool) -> u64 {
    let mut graph = RenderGraph::new(size);
    if full_size {
        graph.keep_blurs_at_full_size();
    }
    let source = graph.add_composite(Vec::new()).expect("composite");
    graph.content_regions[source.index] = crate::composite::PixelRect::whole(size);
    blur(&mut graph, source, sigma);
    graph.content_regions[source.index + 1..]
        .iter()
        .map(|region| region.area())
        .sum()
}

#[test]
fn a_wide_blur_draws_fewer_pixels() {
    let size = RenderSize::new(1920, 1080).expect("size");
    let sigma = crate::blur_sigma_pixels(0.05, size);
    let (reduced, full) = (
        planned_pixels(size, sigma, false),
        planned_pixels(size, sigma, true),
    );
    assert!(reduced * 3 < full, "{reduced} of {full} pixels");
    assert_eq!(
        planned_pixels(size, 10.7, false),
        planned_pixels(size, 10.7, true)
    );
}

#[test]
fn a_blur_reaches_no_farther_than_it_says() {
    for sigma in [1.0, 5.0, 10.8, 21.6, 27.0, 54.0, 108.0, 300.0] {
        let size = RenderSize::new(4000, 4000).expect("size");
        let mut graph = RenderGraph::new(size);
        let source = graph.add_composite(Vec::new()).expect("composite");
        graph.content_regions[source.index] = crate::composite::PixelRect {
            x: 1999,
            y: 1999,
            width: 2,
            height: 2,
        };
        let blurred = blur(&mut graph, source, sigma);
        let region = graph.content_regions[blurred.index];
        let reach = 1999 - region.x;
        assert!(
            reach as f32 <= crate::gaussian_reach_pixels(sigma) + 1.0,
            "sigma {sigma}: {reach} pixels"
        );
    }
}
