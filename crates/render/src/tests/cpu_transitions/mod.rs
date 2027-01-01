//! Built-in transitions on the CPU against the GPU at five progress values, both directions,
//! with default and other parameters.

mod classic;
mod glitch;
mod shapes;
mod stylized;
mod three_d;
mod wipes;
mod zoom_blur;

use super::cpu_bounds::{Random, drawn, layer, renderer};
use super::cpu_parity::{Parity, Side, TestPicture, Tolerance, test_card};
use crate::{EffectId, EffectParams, EffectRuntime, ParamValue, RenderSize};

fn size() -> RenderSize {
    RenderSize::new(96, 64).expect("size")
}

/// A premultiplied picture unlike `test_card`: diagonal bands over a vertical ramp, a
/// translucent corner and a transparent patch.
pub(super) fn band_card(size: RenderSize) -> Vec<u8> {
    let palette = [
        [220_u32, 40, 60],
        [30, 190, 90],
        [40, 70, 230],
        [240, 220, 30],
    ];
    let mut pixels = Vec::with_capacity(size.width as usize * size.height as usize * 4);
    for y in 0..size.height {
        for x in 0..size.width {
            let band = palette[((x + 2 * y) / 7 % 4) as usize];
            let shade = 96 + 159 * (size.height - y) / size.height;
            let mut alpha = 255;
            if x < size.width / 4 && y < size.height / 2 {
                alpha = 64 + 128 * x / (size.width / 4);
            }
            if (40..52).contains(&x) && (44..56).contains(&y) {
                alpha = 0;
            }
            for channel in band {
                #[allow(clippy::cast_possible_truncation)]
                pixels.push((channel * shade / 255 * alpha / 255) as u8);
            }
            #[allow(clippy::cast_possible_truncation)]
            pixels.push(alpha as u8);
        }
    }
    pixels
}

const PROGRESS: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

/// Checks `alpha2.transition.<name>` with its defaults and each of `param_sets`.
fn check(name: &str, tolerance: Tolerance, param_sets: &[&[(&'static str, ParamValue)]]) {
    check_at(size(), name, tolerance, param_sets);
}

fn check_at(
    size: RenderSize,
    name: &str,
    tolerance: Tolerance,
    param_sets: &[&[(&'static str, ParamValue)]],
) {
    check_progress(size, name, tolerance, param_sets, &PROGRESS);
}

fn check_progress(
    size: RenderSize,
    name: &str,
    tolerance: Tolerance,
    param_sets: &[&[(&'static str, ParamValue)]],
    progresses: &[f32],
) {
    let parity = Parity::new();
    let cards = parity.picture(size, &test_card(size, false));
    let bands = parity.picture(size, &band_card(size));
    let id = EffectId::new(format!("alpha2.transition.{name}"), 1);
    #[allow(clippy::cast_precision_loss)]
    let ratio = size.width as f32 / size.height as f32;
    let defaults: &[(&'static str, ParamValue)] = &[];
    for (set, values) in std::iter::once(defaults)
        .chain(param_sets.iter().copied())
        .enumerate()
    {
        for &progress in progresses {
            for (order, (from, to)) in [(&cards, &bands), (&bands, &cards)].into_iter().enumerate()
            {
                parity.check(
                    &format!("transition-{name}-{set}-{progress}-{order}"),
                    size,
                    tolerance,
                    |graph, side: Side| {
                        let from = graph.add_source(from.view(side));
                        let to = graph.add_source(to.view(side));
                        let mut params = EffectParams::new();
                        for (param, value) in values {
                            params.insert(*param, value.clone());
                        }
                        graph.add_transition(
                            id.clone(),
                            from,
                            to,
                            params,
                            EffectRuntime {
                                progress,
                                ratio,
                                ..Default::default()
                            },
                        )
                    },
                );
            }
        }
    }
}

type Params = [(&'static str, ParamValue)];

struct Pair {
    parity: Parity,
    size: RenderSize,
    from: TestPicture,
    to: TestPicture,
}

impl Pair {
    fn of(size: RenderSize, from: &[u8], to: &[u8]) -> Self {
        let parity = Parity::new();
        Self {
            from: parity.picture(size, from),
            to: parity.picture(size, to),
            parity,
            size,
        }
    }

    fn white_to_black(size: RenderSize) -> Self {
        let pixels = size.width as usize * size.height as usize;
        Self::of(
            size,
            &[255].repeat(pixels * 4),
            &[0, 0, 0, 255].repeat(pixels),
        )
    }

    fn drawn(&self, side: Side, name: &str, values: &Params, progress: f32) -> Vec<u8> {
        self.parity.pixels(side, self.size, |graph, side| {
            let from = graph.add_source(self.from.view(side));
            let to = graph.add_source(self.to.view(side));
            let mut params = EffectParams::new();
            for (param, value) in values {
                params.insert(*param, value.clone());
            }
            #[allow(clippy::cast_precision_loss)]
            let ratio = self.size.width as f32 / self.size.height as f32;
            graph.add_transition(
                EffectId::new(format!("alpha2.transition.{name}"), 1),
                from,
                to,
                params,
                EffectRuntime {
                    progress,
                    ratio,
                    ..Default::default()
                },
            )
        })
    }

    fn blackness(&self, side: Side, name: &str, values: &Params, progress: f32) -> f64 {
        let pixels = self.drawn(side, name, values, progress);
        let (pixels, _) = pixels.as_chunks::<4>();
        let red: u64 = pixels.iter().map(|pixel| u64::from(pixel[0])).sum();
        #[allow(clippy::cast_precision_loss)]
        let white = red as f64 / (255 * pixels.len()) as f64;
        1.0 - white
    }
}

#[test]
fn fade_matches() {
    check("fade", Tolerance::Close, &[]);
}

#[test]
fn directional_matches() {
    // The shader takes one sample where seam coverage is exactly 0 or 1 and sixteen otherwise; that
    // choice turns on the last bit of uv and a division, so GPUs disagree at scattered pixels
    // except at power-of-two sizes, where both are exact.
    check_at(
        RenderSize::new(128, 64).expect("size"),
        "directional",
        Tolerance::Edges,
        &[
            &[("direction", ParamValue::Vec2([1.0, 0.0]))],
            &[("direction", ParamValue::Vec2([-0.4, 0.7]))],
            &[("direction", ParamValue::Vec2([0.0, 0.0]))],
        ],
    );
}

#[test]
fn circle_open_matches() {
    check(
        "circle-open",
        Tolerance::Edges,
        &[&[
            ("smoothness", ParamValue::Float(0.0)),
            ("opening", ParamValue::Bool(false)),
        ]],
    );
}

#[test]
fn angular_matches() {
    check(
        "angular",
        Tolerance::Edges,
        &[&[("starting_angle", ParamValue::Float(-135.0))]],
    );
}

#[test]
fn pixelize_matches() {
    check(
        "pixelize",
        Tolerance::Edges,
        &[
            &[
                ("squares_min", ParamValue::Vec2([12.0, 7.0])),
                ("steps", ParamValue::Float(7.0)),
            ],
            &[("steps", ParamValue::Float(0.0))],
        ],
    );
}

#[test]
fn directional_wipe_matches() {
    check(
        "directional-wipe",
        Tolerance::Edges,
        &[
            &[
                ("direction", ParamValue::Vec2([0.3, 1.0])),
                ("smoothness", ParamValue::Float(0.0)),
            ],
            &[("direction", ParamValue::Vec2([0.0, 0.0]))],
        ],
    );
}

#[test]
fn circle_matches() {
    check(
        "circle",
        Tolerance::Edges,
        &[&[
            ("center", ParamValue::Vec2([0.3, 0.65])),
            ("back_color", ParamValue::Color([0.8, 0.2, 0.1, 0.5])),
        ]],
    );
}

#[test]
fn cross_warp_matches() {
    check("cross-warp", Tolerance::Edges, &[]);
}

#[test]
fn dreamy_matches() {
    check("dreamy", Tolerance::Edges, &[]);
}

#[test]
fn radial_matches() {
    check(
        "radial",
        Tolerance::Edges,
        &[&[("smoothness", ParamValue::Float(0.05))]],
    );
}

#[test]
fn wipe_up_matches() {
    check("wipe-up", Tolerance::Edges, &[]);
}

#[test]
fn wipe_down_matches() {
    check("wipe-down", Tolerance::Edges, &[]);
}

#[test]
fn wipe_left_matches() {
    check("wipe-left", Tolerance::Edges, &[]);
}

#[test]
fn wipe_right_matches() {
    check("wipe-right", Tolerance::Edges, &[]);
}

#[test]
fn window_blinds_matches() {
    check("window-blinds", Tolerance::Edges, &[]);
}

#[test]
fn window_slice_matches() {
    check(
        "window-slice",
        Tolerance::Edges,
        &[&[
            ("count", ParamValue::Float(7.0)),
            ("smoothness", ParamValue::Float(0.0)),
        ]],
    );
}

#[test]
fn wind_matches() {
    check(
        "wind",
        Tolerance::Edges,
        &[&[
            ("size", ParamValue::Float(0.5)),
            ("reversed", ParamValue::Bool(true)),
        ]],
    );
}

#[test]
fn pinwheel_matches() {
    check(
        "pinwheel",
        Tolerance::Edges,
        &[&[("speed", ParamValue::Float(7.0))]],
    );
}

#[test]
fn heart_matches() {
    check("heart", Tolerance::Edges, &[]);
}

#[test]
fn heart_matches_at_a_tiny_progress() {
    check_progress(size(), "heart", Tolerance::Edges, &[], &[2.0e-7, 1.0e-6]);
}

#[test]
fn color_phase_matches() {
    check(
        "color-phase",
        Tolerance::Close,
        &[&[
            ("from_step", ParamValue::Vec4([0.1, 0.3, 0.5, 0.2])),
            ("to_step", ParamValue::Vec4([0.4, 0.6, 0.9, 0.7])),
        ]],
    );
}

#[test]
fn fade_color_matches() {
    check(
        "fade-color",
        Tolerance::Close,
        &[&[
            ("color", ParamValue::Color([0.9, 0.4, 0.1, 0.6])),
            ("color_phase", ParamValue::Float(0.7)),
        ]],
    );
}

#[test]
fn fade_grayscale_matches() {
    check(
        "fade-grayscale",
        Tolerance::Close,
        &[&[("intensity", ParamValue::Float(0.8))]],
    );
}

#[test]
fn morph_matches() {
    check(
        "morph",
        Tolerance::Edges,
        &[&[("strength", ParamValue::Float(0.5))]],
    );
}

#[test]
fn ripple_matches() {
    check(
        "ripple",
        Tolerance::Edges,
        &[&[
            ("amplitude", ParamValue::Float(40.0)),
            ("speed", ParamValue::Float(20.0)),
        ]],
    );
}

#[test]
fn squeeze_matches() {
    check(
        "squeeze",
        Tolerance::Edges,
        &[&[("color_separation", ParamValue::Float(0.2))]],
    );
}

#[test]
fn simple_zoom_matches() {
    check(
        "simple-zoom",
        Tolerance::Edges,
        &[&[("zoom_quickness", ParamValue::Float(0.4))]],
    );
}

#[test]
fn circle_crop_matches() {
    check(
        "circle-crop",
        Tolerance::Edges,
        &[&[("back_color", ParamValue::Color([0.2, 0.6, 0.9, 0.75]))]],
    );
}

#[test]
fn colour_distance_matches() {
    check(
        "colour-distance",
        Tolerance::Edges,
        &[&[("power", ParamValue::Float(1.5))]],
    );
}

#[test]
fn polka_dots_curtain_matches() {
    check(
        "polka-dots-curtain",
        Tolerance::Edges,
        &[&[
            ("dots", ParamValue::Float(7.0)),
            ("center", ParamValue::Vec2([0.4, 0.7])),
        ]],
    );
}

#[test]
fn directional_warp_matches() {
    check(
        "directional-warp",
        Tolerance::Edges,
        &[
            &[
                ("smoothness", ParamValue::Float(0.4)),
                ("direction", ParamValue::Vec2([0.5, -1.0])),
            ],
            &[("direction", ParamValue::Vec2([0.0, 0.0]))],
        ],
    );
}

#[test]
fn every_transition_has_a_kernel() {
    use crate::EffectCatalog as _;
    let renderer = crate::CpuRenderer::new(1);
    let unsupported = crate::CpuRenderer::unsupported_builtins();
    for definition in crate::builtin_transition_definitions() {
        assert!(
            renderer.project_effect_id(&definition.id, 1).is_some(),
            "{} is not a project effect",
            definition.id
        );
        assert!(
            !unsupported
                .iter()
                .any(|(missing, _)| *missing == definition.id),
            "{} has no CPU kernel",
            definition.id
        );
    }
}

fn noise_layers(seed: u32) -> [super::cpu_bounds::Layer; 2] {
    let mut random = Random(seed);
    [(); 2].map(|()| layer(size(), crate::cpu::PixelBox::whole(size()), &mut random))
}

#[test]
fn the_ends_of_every_transition_are_its_inputs() {
    let renderer = renderer();
    let [from, to] = noise_layers(11);
    for definition in crate::builtin_transition_definitions() {
        for (progress, end) in [(0.0, &from.bits), (1.0, &to.bits)] {
            let sources = [&from.boxed, &to.boxed];
            let picture = drawn(
                &renderer,
                size(),
                &definition,
                sources,
                &Vec::new(),
                progress,
            );
            assert!(
                picture.stored_bits() == *end,
                "{} at {progress}",
                definition.id
            );
        }
    }
}

#[test]
fn a_fade_mixes_the_pixels_themselves() {
    let [from, to] = noise_layers(12);
    let definitions = crate::builtin_transition_definitions();
    let fade = definitions
        .iter()
        .find(|definition| definition.id == "alpha2.transition.fade")
        .expect("a built-in");
    let progress = 0.37;
    let sources = [&from.boxed, &to.boxed];
    let picture = drawn(&renderer(), size(), fade, sources, &Vec::new(), progress);
    let mixed = from
        .bits
        .into_iter()
        .zip(to.bits)
        .map(|(from, to)| {
            let [from, to] = [from, to].map(crate::cpu::half::load4);
            let mix = |c: usize| from[c] * (1.0 - progress) + to[c] * progress;
            crate::cpu::half::store4_nearest([mix(0), mix(1), mix(2), mix(3)])
        })
        .collect::<Vec<_>>();
    let stored = picture.stored_bits();
    let differing = stored.iter().zip(&mixed).find(|(a, b)| a != b);
    assert_eq!(differing, None);
}

#[test]
fn transitions_that_divide_by_a_tiny_progress_draw_on_the_cpu() {
    let size = size();
    let renderer = crate::CpuRenderer::new(1);
    let picture = |rgba8: &[u8]| {
        crate::CpuSource::image(std::sync::Arc::new(
            crate::CpuImage::from_premultiplied_rgba8(size, rgba8).expect("picture"),
        ))
    };
    let (cards, bands) = (picture(&test_card(size, false)), picture(&band_card(size)));
    let slide_in: &[(&'static str, ParamValue)] = &[("slide_in", ParamValue::Bool(true))];
    for (name, values) in [("fold", &[][..]), ("cube", &[]), ("slides", slide_in)] {
        for progress in [1e-18, 1e-30, f32::MIN_POSITIVE] {
            let mut graph = crate::RenderGraph::new(size);
            let from = graph.add_source(crate::SourceView::cpu(&cards));
            let to = graph.add_source(crate::SourceView::cpu(&bands));
            let mut params = EffectParams::new();
            for (param, value) in values {
                params.insert(*param, value.clone());
            }
            let id = EffectId::new(format!("alpha2.transition.{name}"), 1);
            let runtime = EffectRuntime {
                progress,
                ratio: 1.5,
                ..Default::default()
            };
            let output = graph
                .add_transition(id, from, to, params, runtime)
                .expect("transition");
            graph.set_output(output).expect("output");
            let image = renderer.execute_graph(&graph).expect("drawn");
            assert_eq!(
                image.read_rgba8().len(),
                96 * 64 * 4,
                "{name} at {progress:e}"
            );
        }
    }
}

#[test]
fn a_sample_far_outside_the_picture_reads_the_edge_texel() {
    // Two texels side by side, red on the left and blue on the right.
    let size = RenderSize::new(2, 1).expect("size");
    let image = crate::CpuImage::from_premultiplied_rgba8(size, &[255, 0, 0, 255, 0, 0, 255, 255])
        .expect("picture");
    let (left, right) = (image.texel(0, 0), image.texel(1, 0));
    for (u, edge) in [(1e30, right), (f32::INFINITY, right), (-1e30, left)] {
        assert_eq!(image.sample(u, 0.5), edge, "u = {u:e}");
        assert_eq!(image.sample(0.25, u), image.sample(0.25, 0.5), "v = {u:e}");
    }
}

pub(super) fn stored_on_cpu(
    size: RenderSize,
    build: impl Fn(
        &mut crate::RenderGraph<'_>,
        crate::RenderNodeId,
        crate::RenderNodeId,
    ) -> Result<crate::RenderNodeId, crate::GraphError>,
) -> Vec<[u16; 4]> {
    let picture = |rgba: [u8; 4]| {
        crate::CpuSource::image(std::sync::Arc::new(
            crate::CpuImage::from_premultiplied_rgba8(
                size,
                &rgba.repeat((size.width * size.height) as usize),
            )
            .expect("picture"),
        ))
    };
    let (red, blue) = (picture([200, 30, 30, 255]), picture([30, 30, 200, 255]));
    let mut graph = crate::RenderGraph::new(size);
    let from = graph.add_source(crate::SourceView::cpu(&red));
    let to = graph.add_source(crate::SourceView::cpu(&blue));
    let output = build(&mut graph, from, to).expect("graph builds");
    graph.set_output(output).expect("output");
    crate::CpuRenderer::new(1)
        .execute_graph(&graph)
        .expect("draws")
        .stored_bits()
}

pub(super) fn drawn_on_cpu(
    size: RenderSize,
    build: impl Fn(
        &mut crate::RenderGraph<'_>,
        crate::RenderNodeId,
        crate::RenderNodeId,
    ) -> Result<crate::RenderNodeId, crate::GraphError>,
) -> (usize, Result<(), String>) {
    let picture = |rgba: [u8; 4]| {
        crate::CpuSource::image(std::sync::Arc::new(
            crate::CpuImage::from_premultiplied_rgba8(
                size,
                &rgba.repeat((size.width * size.height) as usize),
            )
            .expect("picture"),
        ))
    };
    let (red, blue) = (picture([200, 30, 30, 255]), picture([30, 30, 200, 255]));
    let renderer = crate::CpuRenderer::new(1);
    let graph = |composited: bool| {
        let mut graph = crate::RenderGraph::new(size);
        let from = graph.add_source(crate::SourceView::cpu(&red));
        let to = graph.add_source(crate::SourceView::cpu(&blue));
        let mut output = build(&mut graph, from, to).expect("graph builds");
        if composited {
            output = graph
                .add_composite_over(
                    vec![crate::GraphLayer {
                        source: output,
                        visual: crate::LayerTransform {
                            position: [0.5, 0.5],
                            anchor: [0.5, 0.5],
                            scale: [1.0, 1.0],
                            rotation_degrees: 0.0,
                            opacity: 0.5,
                        },
                        blend_mode: crate::BlendMode::Normal,
                    }],
                    crate::Color::rgba(1.0, 1.0, 1.0, 1.0),
                )
                .expect("composite");
        }
        graph.set_output(output).expect("output");
        graph
    };
    let non_finite = renderer
        .execute_graph(&graph(false))
        .expect("draws")
        .stored_bits()
        .iter()
        .flatten()
        .filter(|bits| *bits & 0x7c00 == 0x7c00)
        .count();
    let composited = graph(true);
    let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        renderer.execute_graph(&composited).map(drop)
    }));
    let drawn = match drawn {
        Ok(result) => result.map_err(|error| format!("{error:?}")),
        Err(panic) => Err(format!(
            "panicked: {}",
            panic.downcast_ref::<String>().cloned().unwrap_or_default()
        )),
    };
    (non_finite, drawn)
}

pub(super) fn transition_node(
    graph: &mut crate::RenderGraph<'_>,
    name: &str,
    nodes: (crate::RenderNodeId, crate::RenderNodeId),
    values: &[(&'static str, ParamValue)],
    progress: f32,
) -> Result<crate::RenderNodeId, crate::GraphError> {
    let mut params = EffectParams::new();
    for (param, value) in values {
        params.insert(*param, value.clone());
    }
    graph.add_transition(
        EffectId::new(format!("alpha2.transition.{name}"), 1),
        nodes.0,
        nodes.1,
        params,
        EffectRuntime {
            progress,
            ratio: 1.0,
            ..Default::default()
        },
    )
}
