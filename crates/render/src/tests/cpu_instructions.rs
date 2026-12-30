use super::cpu_bounds::{Random, drawn, layer, renderer};
use super::cpu_finite::{bound_cases, params, resources};
use crate::cpu::{Instructions, PixelBox};
use crate::{EffectDef, EffectId, EffectRuntime, RenderGraph, RenderSize};

fn catalog() -> Vec<EffectDef> {
    crate::builtin_effect_definitions()
        .into_iter()
        .chain(crate::builtin_transition_definitions())
        .collect()
}

#[test]
fn both_instruction_versions_store_the_same_bits() {
    if Instructions::detected() == Instructions::BASELINE {
        println!("this processor has the baseline's instructions only; nothing was compared");
        return;
    }
    let (wide, baseline) = (renderer(), renderer().with_baseline_instructions());
    let size = RenderSize::new(67, 41).expect("size");
    let mut random = Random(0xa2);
    let bounds = PixelBox {
        x: 9,
        y: 5,
        width: 37,
        height: 23,
    };
    let [from, to] = [(); 2].map(|()| layer(size, bounds, &mut random));
    for definition in catalog() {
        for values in bound_cases(&definition) {
            for sources in [[&from.boxed, &to.boxed], [&from.padded, &to.boxed]] {
                let draw = |renderer| {
                    drawn(renderer, size, &definition, sources, &values, 0.4).stored_bits()
                };
                assert!(
                    draw(&wide) == draw(&baseline),
                    "{} {values:?}",
                    definition.id
                );
            }
        }
    }
    for definition in crate::builtin_generator_definitions() {
        for values in bound_cases(&definition) {
            let mut graph = RenderGraph::new(size);
            let id = EffectId::new(definition.id.clone(), definition.version);
            let node = graph.add_generator_with_resources(
                id,
                params(&values),
                resources(&definition),
                EffectRuntime::default(),
            );
            graph.set_output(node).expect("output");
            let draw = |renderer: &crate::CpuRenderer| {
                let drawn = renderer.execute_graph(&graph).expect("draws");
                drawn.stored_bits()
            };
            assert!(
                draw(&wide) == draw(&baseline),
                "{} {values:?}",
                definition.id
            );
        }
    }
}
