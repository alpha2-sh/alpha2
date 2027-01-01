//! Draws one built-in effect over a full-frame picture with soft-edged shapes at 1080p and 4K,
//! waiting for the GPU every frame. Prints one `effect_frame` line per case; not gated.
//!
//! `EFFECT_FRAME_CASE` lists cases; the default is all of them.

use std::time::Instant;

use alpha2_gpu::GpuContext;
use alpha2_render::{
    EffectId, EffectParams, EffectRuntime, ParamValue, RenderGraph, RenderSize, Renderer,
    SourceView,
};

const WARMUP: u32 = 20;
const FRAMES: u32 = 200;

type Case = (&'static str, &'static str, &'static [(&'static str, f32)]);

const CASES: &[Case] = &[
    ("outline", "alpha2.effect.outline", &[]),
    (
        "outline-16px-at-1080p",
        "alpha2.effect.outline",
        &[("width", 0.015)],
    ),
    (
        "outline-widest",
        "alpha2.effect.outline",
        &[("width", 0.03)],
    ),
];

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a level of 0..=255"
)]
fn discs(size: RenderSize) -> Vec<u8> {
    (0..size.height)
        .flat_map(|y| (0..size.width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let [dx, dy] = [x, y].map(|along| f64::from(along % 240) - 119.5);
            let alpha = ((80.5 - libm::hypot(dx, dy)).clamp(0.0, 1.0) * 255.0) as u8;
            [alpha / 2, alpha, alpha / 3, alpha]
        })
        .collect()
}

fn main() {
    let gpu = pollster::block_on(GpuContext::request_product()).expect("GPU adapter");
    let adapter = gpu.capabilities();
    println!(
        "adapter: {} on {} ({} {})",
        adapter.adapter_name, adapter.backend, adapter.driver, adapter.driver_info
    );
    let mut renderer = Renderer::new(gpu.clone());
    renderer.register_builtins().expect("built-ins register");
    let chosen = std::env::var("EFFECT_FRAME_CASE").ok();
    for (width, height) in [(1_920, 1_080), (3_840, 2_160)] {
        let size = RenderSize::new(width, height).expect("size");
        let picture = renderer.upload_rgba8(size, &discs(size)).expect("upload");
        for (name, effect, values) in CASES {
            if chosen
                .as_ref()
                .is_some_and(|chosen| !chosen.split(',').any(|case| case == *name))
            {
                continue;
            }
            let params = values
                .iter()
                .fold(EffectParams::new(), |params, (name, value)| {
                    params.with(*name, ParamValue::Float(*value))
                });
            let draw = || {
                let mut graph = RenderGraph::new(size);
                let source = graph.add_source(SourceView::from(&picture));
                let drawn = graph
                    .add_effect(
                        EffectId::from_static(effect, 1),
                        source,
                        params.clone(),
                        EffectRuntime::default(),
                    )
                    .expect("effect");
                graph.set_output(drawn).expect("output");
                renderer.execute_graph(&graph).expect("draws");
                gpu.poll(wgpu::PollType::wait_indefinitely())
                    .expect("GPU idle");
            };
            for _ in 0..WARMUP {
                draw();
            }
            let mut times: Vec<f64> = (0..FRAMES)
                .map(|_| {
                    let start = Instant::now();
                    draw();
                    start.elapsed().as_secs_f64() * 1_000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!(
                "effect_frame case={name} size={width}x{height} median_ms={:.3} least_ms={:.3}",
                times[times.len() / 2],
                times[0]
            );
        }
    }
}
