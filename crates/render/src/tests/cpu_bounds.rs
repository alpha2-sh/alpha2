use std::sync::Arc;

use super::cpu_finite::{LUT, Values, bound_cases, edge_two_lut, params, resources};
use crate::cpu::{PixelBox, Pixels, SAMPLE_TAPS};
use crate::{
    CpuImage, CpuRenderer, CpuSource, EffectDef, EffectId, EffectInputs, EffectKind, EffectRuntime,
    ParamSpec, ParamType, ParamValue, RenderControls, RenderGraph, RenderSize, SourceView,
};

pub(super) struct Random(pub(super) u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 >> 8
    }

    fn below(&mut self, limit: u32) -> u32 {
        self.next() % limit
    }

    #[allow(clippy::cast_precision_loss)]
    fn unit(&mut self) -> f32 {
        self.below(1 << 20) as f32 / 1_048_575.0
    }
}

pub(super) struct Layer {
    pub(super) boxed: CpuSource,
    pub(super) padded: CpuSource,
    pub(super) bits: Vec<[u16; 4]>,
}

pub(super) fn layer(size: RenderSize, bounds: PixelBox, random: &mut Random) -> Layer {
    let half = |value: f32| half::f16::from_f32(value).to_bits();
    let pixels = (0..bounds.pixels())
        .map(|_| {
            let alpha = if random.below(3) == 0 {
                random.unit()
            } else {
                1.0
            };
            let mut channel = || half(random.unit() * alpha);
            [channel(), channel(), channel(), half(alpha)]
        })
        .collect::<Vec<_>>();
    let boxed = CpuImage::new(size, bounds, Pixels::Half(pixels));
    let bits = boxed.stored_bits();
    let padded = CpuImage::new(size, PixelBox::whole(size), Pixels::Half(bits.clone()));
    Layer {
        boxed: CpuSource::image(Arc::new(boxed)),
        padded: CpuSource::image(Arc::new(padded)),
        bits,
    }
}

fn random_box(size: RenderSize, random: &mut Random) -> PixelBox {
    let width = 1 + random.below(size.width / 3);
    let height = 1 + random.below(size.height / 3);
    let (right, bottom) = (size.width - width, size.height - height);
    let (x, y) = match random.below(6) {
        0 => (0, random.below(bottom + 1)),
        1 => (right, random.below(bottom + 1)),
        2 => (random.below(right + 1), 0),
        3 => (random.below(right + 1), bottom),
        _ => (random.below(right + 1), random.below(bottom + 1)),
    };
    PixelBox {
        x,
        y,
        width,
        height,
    }
}

const PROGRESSES: [f32; 6] = [0.0, 0.01, 0.4, 0.5, 0.99, 1.0];

fn random_value(spec: &ParamSpec, random: &mut Random) -> ParamValue {
    let (min, max) = (spec.min.unwrap_or(0.0), spec.max.unwrap_or(1.0));
    let mut within = || min + (max - min) * random.unit();
    match spec.param_type {
        ParamType::Float => ParamValue::Float(within()),
        ParamType::Vec2 => ParamValue::Vec2([within(), within()]),
        ParamType::Vec4 => ParamValue::Vec4([within(), within(), within(), within()]),
        ParamType::Color => ParamValue::Color([within(), within(), within(), within()]),
        ParamType::Bool => ParamValue::Bool(random.below(2) == 1),
        ParamType::Enum => ParamValue::Enum(
            random.below(u32::try_from(spec.enum_values.len()).expect("few choices")),
        ),
    }
}

fn random_values(definition: &EffectDef, random: &mut Random) -> Values {
    definition
        .params
        .iter()
        .map(|spec| (spec.name.clone(), random_value(spec, random)))
        .collect()
}

#[allow(clippy::cast_precision_loss)]
pub(super) fn drawn(
    renderer: &CpuRenderer,
    size: RenderSize,
    definition: &EffectDef,
    [from, to]: [&CpuSource; 2],
    values: &Values,
    progress: f32,
) -> Arc<CpuImage> {
    let mut graph = RenderGraph::new(size);
    let id = EffectId::new(definition.id.clone(), definition.version);
    let runtime = EffectRuntime {
        progress,
        ratio: size.width as f32 / size.height as f32,
        time: alpha2_time::MediaTime::from_ticks(150_000),
        ..Default::default()
    };
    let from = graph.add_source(SourceView::cpu(from));
    let to = graph.add_source(SourceView::cpu(to));
    let (params, resources) = (params(values), resources(definition));
    let node = if definition.kind == EffectKind::Transition {
        graph.add_transition_with_resources(id, from, to, params, resources, runtime)
    } else {
        let inputs = definition
            .inputs
            .iter()
            .fold(EffectInputs::new(), |inputs, spec| {
                inputs.with(spec.name.clone(), to)
            });
        graph.add_effect_with_inputs(id, from, inputs, params, resources, runtime)
    }
    .expect("node");
    graph.set_output(node).expect("output");
    renderer.execute_graph(&graph).expect("draws")
}

pub(super) fn renderer() -> CpuRenderer {
    let renderer = CpuRenderer::new(1);
    renderer
        .register_lut3d(LUT, &edge_two_lut())
        .expect("edge-2 LUT");
    renderer
}

fn check_every_pixel_is_held(definition: &EffectDef, progresses: &[f32]) {
    let renderer = renderer();
    let mut random = Random(0x5eed);
    let sizes = [(64, 36), (45, 61)].map(|(w, h)| RenderSize::new(w, h).expect("size"));
    let mut cases = bound_cases(definition);
    cases.extend((0..12).map(|_| random_values(definition, &mut random)));
    if let Some(edge) = definition.params.iter().find(|spec| spec.name == "edge") {
        cases = cases
            .iter()
            .flat_map(|values| {
                (0..edge.enum_values.len()).map(|mode| {
                    let mode = ParamValue::Enum(u32::try_from(mode).expect("few modes"));
                    let mut values = values.clone();
                    values.retain(|(name, _)| name != "edge");
                    values.push(("edge".to_owned(), mode));
                    values
                })
            })
            .collect();
    }
    for (index, values) in cases.iter().enumerate() {
        let size = sizes[index % 2];
        for &progress in progresses {
            let bounds = [(); 2].map(|()| random_box(size, &mut random));
            let [from, to] = bounds.map(|bounds| layer(size, bounds, &mut random));
            let draw = |sources| drawn(&renderer, size, definition, sources, values, progress);
            let held = draw([&from.boxed, &to.boxed]);
            let whole = draw([&from.padded, &to.padded]);
            let missed = held
                .stored_bits()
                .iter()
                .zip(&whole.stored_bits())
                .position(|(held, whole)| held != whole);
            assert_eq!(
                missed,
                None,
                "{} {values:?} at {progress} on {size:?} from {bounds:?}: {:?} holds not all",
                definition.id,
                held.bounds(),
            );
        }
    }
}

#[test]
fn bounds_of_moving_effects_hold_every_pixel() {
    let warps = [
        "swirl",
        "bulge",
        "wave-warp",
        "ripple",
        "lens-distortion",
        "offset",
        "corner-pin",
        "shake",
        "turbulent-displace",
        "displacement-map",
        "fracture",
        "crt",
        "radial-blur",
    ]
    .map(|name| format!("alpha2.effect.{name}"));
    let definitions = crate::builtin_effect_definitions();
    for id in &warps {
        let definition = definitions.iter().find(|definition| definition.id == *id);
        check_every_pixel_is_held(definition.expect("a built-in"), &[0.5]);
    }
}

#[test]
fn transition_bounds_hold_every_pixel() {
    for definition in crate::builtin_transition_definitions() {
        check_every_pixel_is_held(&definition, &PROGRESSES);
    }
}

fn stored_and_shown(definition: &EffectDef, size: RenderSize) -> [PixelBox; 2] {
    let mut random = Random(3);
    let [from, to] = SMALL_LAYERS.map(|bounds| layer(size, bounds, &mut random));
    let sources = [&from.boxed, &to.boxed];
    let image = drawn(&renderer(), size, definition, sources, &Vec::new(), 0.4);
    let shown = (0..size.height)
        .flat_map(|y| (0..size.width).map(move |x| (x, y)))
        .filter(|(x, y)| image.texel(*x, *y)[3] != 0.0)
        .fold(PixelBox::EMPTY, |all, (x, y)| {
            all.union(PixelBox {
                x,
                y,
                width: 1,
                height: 1,
            })
        });
    [image.bounds(), shown]
}

const SMALL_LAYERS: [PixelBox; 2] = [
    PixelBox {
        x: 136,
        y: 84,
        width: 40,
        height: 12,
    },
    PixelBox {
        x: 150,
        y: 84,
        width: 40,
        height: 12,
    },
];

#[test]
fn a_glow_on_a_small_layer_stays_near_it() {
    let size = RenderSize::new(320, 180).expect("size");
    let bounds = SMALL_LAYERS[0];
    let small = layer(size, bounds, &mut Random(5));
    let renderer = renderer();
    let sources = [&small.boxed, &small.boxed];
    for name in ["glow", "glint"] {
        let definition = crate::builtin_effect_definitions()
            .into_iter()
            .find(|definition| definition.id == format!("alpha2.effect.{name}"))
            .expect("a built-in");
        let draw = |sources| drawn(&renderer, size, &definition, sources, &Vec::new(), 0.5);
        let padded = draw([&small.padded, &small.padded]);
        assert!(
            draw(sources).stored_bits() == padded.stored_bits(),
            "{name}"
        );
    }
    let mut graph = RenderGraph::new(size);
    let source = graph.add_source(SourceView::cpu(&small.boxed));
    let threshold = EffectId::from_static(crate::builtins::GLOW_THRESHOLD_ID, 1);
    let bright = graph
        .add_effect(
            threshold,
            source,
            params(&Vec::new()),
            EffectRuntime::default(),
        )
        .expect("node");
    graph.set_output(bright).expect("output");
    let bright = renderer.execute_graph(&graph).expect("draws");
    assert_eq!(bright.bounds(), bounds);
}

#[test]
fn fixed_taps_read_what_the_sampler_reads() {
    let size = RenderSize::new(96, 64).expect("size");
    let boxes = [(0, 11, 40, 30), (60, 0, 36, 64), (20, 14, 50, 33)];
    let renderer = renderer();
    let mut random = Random(77);
    let layers = boxes.map(|(x, y, width, height)| {
        let bounds = PixelBox {
            x,
            y,
            width,
            height,
        };
        layer(size, bounds, &mut random)
    });
    let named = |name: &str| {
        crate::builtin_effect_definitions()
            .into_iter()
            .find(|definition| definition.id == format!("alpha2.effect.{name}"))
            .expect("a built-in")
    };
    for name in [
        "outline",
        "matte-choker",
        "lens-blur",
        "oil-paint",
        "surface-blur",
    ] {
        let definition = named(name);
        let mut largest = 0.0_f32;
        for samples in [4, 16, 64] {
            renderer.set_quality_controls(samples);
            for (values, layer) in bound_cases(&definition)
                .iter()
                .flat_map(|values| layers.iter().map(move |layer| (values, layer)))
            {
                let draw = |sampled: bool| {
                    SAMPLE_TAPS.set(sampled);
                    let picture = drawn(
                        &renderer,
                        size,
                        &definition,
                        [&layer.boxed, &layer.boxed],
                        values,
                        0.5,
                    );
                    SAMPLE_TAPS.set(false);
                    picture.stored_bits()
                };
                for (fixed, sampled) in draw(false).iter().zip(&draw(true)) {
                    for (fixed, sampled) in fixed.iter().zip(sampled) {
                        let value = |bits: u16| half::f16::from_bits(bits).to_f32();
                        largest = largest.max((value(*fixed) - value(*sampled)).abs());
                    }
                }
            }
        }
        assert!(largest <= 1.0 / 2048.0, "{name}: {largest:e}");
    }
}

const REPEATING_OR_UNROLLING_EFFECTS: [&str; 3] = [
    "alpha2.effect.kaleidoscope",
    "alpha2.effect.offset",
    "alpha2.effect.polar-coordinates",
];

#[test]
fn effects_on_a_small_layer_store_little_more_than_they_draw() {
    let size = RenderSize::new(320, 180).expect("size");
    let canvas = PixelBox::whole(size).pixels();
    let mut storing_the_canvas = crate::builtin_effect_definitions()
        .into_iter()
        .filter(|definition| {
            let [stored, shown] = stored_and_shown(definition, size);
            stored.pixels() * 10 > canvas * 9 && shown.pixels() * 4 < canvas
        })
        .map(|definition| definition.id)
        .collect::<Vec<_>>();
    storing_the_canvas.sort();
    assert_eq!(storing_the_canvas, REPEATING_OR_UNROLLING_EFFECTS);
}

const TRANSITIONS_THAT_MOVE_WITHIN_THE_LAYERS: [&str; 13] = [
    "cover",
    "edge",
    "fragment",
    "kaleidoscope",
    "morph",
    "page-peel",
    "ripple",
    "screen-melt",
    "split-slide-in-horizontal",
    "split-slide-in-vertical",
    "squeeze",
    "tiles-wave",
    "zoom-in-circles",
];

#[test]
fn a_transition_that_moves_nothing_stores_only_its_layers() {
    let size = RenderSize::new(320, 180).expect("size");
    let layers = SMALL_LAYERS[0].union(SMALL_LAYERS[1]);
    let mut storing_more = crate::builtin_transition_definitions()
        .into_iter()
        .filter(|definition| {
            let [stored, shown] = stored_and_shown(definition, size);
            stored != layers && layers.union(shown) == layers
        })
        .map(|definition| definition.id.replace("alpha2.transition.", ""))
        .collect::<Vec<_>>();
    storing_more.sort();
    assert_eq!(storing_more, TRANSITIONS_THAT_MOVE_WITHIN_THE_LAYERS);
}
