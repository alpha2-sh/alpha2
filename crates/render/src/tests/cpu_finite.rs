//! Built-in CPU kernels store finite halves at their parameter and progress bounds.

use std::sync::Arc;

use super::cpu_effects::out_of_range_linear_halves;
use super::cpu_parity::test_card;
use crate::{
    CpuImage, CpuRenderer, CpuSource, EffectDef, EffectId, EffectInputs, EffectKind, EffectParams,
    EffectResources, EffectRuntime, Lut3dData, ParamSpec, ParamType, ParamValue, RenderGraph,
    RenderSize, SourcePresentation, SourceView,
};

pub(super) const LUT: &str = "finite-sweep-lut";

const EDGE_PROGRESS: [f32; 9] = [
    0.0,
    f32::MIN_POSITIVE,
    1.0e-8,
    1.0e-7,
    1.0e-6,
    0.5,
    1.0 - f32::EPSILON,
    f32::from_bits(1.0_f32.to_bits() - 1),
    1.0,
];

pub(super) type Values = Vec<(String, ParamValue)>;

fn bound_values(spec: &ParamSpec) -> Vec<ParamValue> {
    let ends = || spec.min.into_iter().chain(spec.max);
    match spec.param_type {
        ParamType::Float => ends().map(ParamValue::Float).collect(),
        ParamType::Vec2 => ends()
            .flat_map(|low| ends().map(move |high| ParamValue::Vec2([low, high])))
            .collect(),
        ParamType::Vec4 => ends().map(|end| ParamValue::Vec4([end; 4])).collect(),
        ParamType::Color => vec![ParamValue::Color([0.0; 4]), ParamValue::Color([1.0; 4])],
        ParamType::Bool => vec![ParamValue::Bool(false), ParamValue::Bool(true)],
        ParamType::Enum => (0..spec.enum_values.len())
            .map(|index| ParamValue::Enum(u32::try_from(index).expect("enum index")))
            .collect(),
    }
}

pub(super) fn bound_cases(definition: &EffectDef) -> Vec<Values> {
    std::iter::once(Vec::new())
        .chain(definition.params.iter().flat_map(|spec| {
            bound_values(spec)
                .into_iter()
                .map(|value| vec![(spec.name.clone(), value)])
        }))
        .collect()
}

fn choice_cases(definition: &EffectDef) -> Vec<Values> {
    std::iter::once(Vec::new())
        .chain(
            definition
                .params
                .iter()
                .filter(|spec| matches!(spec.param_type, ParamType::Bool | ParamType::Enum))
                .flat_map(|spec| {
                    bound_values(spec)
                        .into_iter()
                        .map(|value| vec![(spec.name.clone(), value)])
                }),
        )
        .collect()
}

pub(super) fn params(values: &Values) -> EffectParams<'static> {
    values
        .iter()
        .fold(EffectParams::new(), |params, (name, value)| {
            params.with(name.clone(), value.clone())
        })
}

pub(super) fn resources(definition: &EffectDef) -> EffectResources {
    definition
        .resources
        .iter()
        .fold(EffectResources::new(), |resources, spec| {
            resources.with(spec.name.clone(), LUT)
        })
}

pub(super) fn edge_two_lut() -> Lut3dData {
    let values = (0..8_u8)
        .map(|corner| [corner & 1, (corner >> 1) & 1, corner >> 2].map(f32::from))
        .collect();
    Lut3dData {
        edge_length: 2,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
        values,
    }
}

struct Canvas {
    size: RenderSize,
    card: CpuSource,
    other: CpuSource,
    linear: CpuSource,
}

impl Canvas {
    fn new(renderer: &CpuRenderer, size: RenderSize) -> Self {
        let picture = |pixels: &[u8]| {
            CpuSource::image(Arc::new(
                CpuImage::from_premultiplied_rgba8(size, pixels).expect("picture"),
            ))
        };
        let card = test_card(size, false);
        let mut other = card.clone();
        other.reverse();
        let linear = renderer
            .present_linear_rgba16f(
                Arc::new(out_of_range_linear_halves(size)),
                size,
                0,
                SourcePresentation::identity(size),
            )
            .expect("linear frame");
        Self {
            size,
            card: picture(&card),
            other: picture(&other),
            linear,
        }
    }
}

fn failure(
    renderer: &CpuRenderer,
    definition: &EffectDef,
    canvas: &Canvas,
    source: &CpuSource,
    values: &Values,
    progress: f32,
) -> Option<String> {
    let mut graph = RenderGraph::new(canvas.size);
    let id = EffectId::new(definition.id.clone(), definition.version);
    let runtime = EffectRuntime {
        progress,
        ratio: 1.0,
        ..Default::default()
    };
    let output = match definition.kind {
        EffectKind::Generator => Ok(graph.add_generator_with_resources(
            id,
            params(values),
            resources(definition),
            runtime,
        )),
        EffectKind::Transition => {
            let from = graph.add_source(SourceView::cpu(source));
            let to = graph.add_source(SourceView::cpu(&canvas.other));
            graph.add_transition_with_resources(
                id,
                from,
                to,
                params(values),
                resources(definition),
                runtime,
            )
        }
        EffectKind::Effect => {
            let input = graph.add_source(SourceView::cpu(source));
            let inputs = definition
                .inputs
                .iter()
                .fold(EffectInputs::new(), |inputs, spec| {
                    let node = graph.add_source(SourceView::cpu(&canvas.other));
                    inputs.with(spec.name.clone(), node)
                });
            graph.add_effect_with_inputs(
                id,
                input,
                inputs,
                params(values),
                resources(definition),
                runtime,
            )
        }
    };
    let output = match output {
        Ok(output) => output,
        Err(error) => return Some(format!("refused to build: {error:?}")),
    };
    graph.set_output(output).expect("output");
    let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        renderer.execute_graph(&graph).map(|image| {
            image
                .stored_bits()
                .iter()
                .flatten()
                .filter(|bits| *bits & 0x7c00 == 0x7c00)
                .count()
        })
    }));
    match drawn {
        Ok(Ok(0)) => None,
        Ok(Ok(count)) => Some(format!("{count} stored halves not finite")),
        Ok(Err(error)) => Some(format!("refused to draw: {error:?}")),
        Err(panic) => Some(format!(
            "panicked: {}",
            panic.downcast_ref::<String>().cloned().unwrap_or_default()
        )),
    }
}

#[test]
fn every_builtin_kernel_stores_finite_halves_at_its_parameter_bounds() {
    let renderer = CpuRenderer::new(1);
    renderer
        .register_lut3d(LUT, &edge_two_lut())
        .expect("edge-2 LUT");
    let definitions = crate::builtin_effect_definitions()
        .into_iter()
        .chain(crate::builtin_transition_definitions())
        .chain(crate::builtin_generator_definitions())
        .collect::<Vec<_>>();
    let mut failures = Vec::new();
    for size in [
        RenderSize::new(16, 16).expect("size"),
        RenderSize::new(15, 15).expect("size"),
    ] {
        let canvas = Canvas::new(&renderer, size);
        for definition in &definitions {
            let mut check = |source: &CpuSource, what: &str, values: &Values, progress: f32| {
                if let Some(failure) =
                    failure(&renderer, definition, &canvas, source, values, progress)
                {
                    failures.push(format!(
                        "{} {}x{} {what} {values:?} progress {progress:e}: {failure}",
                        definition.id, size.width, size.height
                    ));
                }
            };
            for values in bound_cases(definition) {
                check(&canvas.card, "card", &values, 0.5);
            }
            match definition.kind {
                EffectKind::Transition => {
                    for values in choice_cases(definition) {
                        for progress in EDGE_PROGRESS {
                            check(&canvas.card, "card", &values, progress);
                        }
                    }
                }
                EffectKind::Effect => {
                    for values in choice_cases(definition) {
                        check(&canvas.linear, "linear", &values, 0.5);
                    }
                }
                EffectKind::Generator => {}
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
