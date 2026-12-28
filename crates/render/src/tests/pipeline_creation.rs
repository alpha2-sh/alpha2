use std::sync::atomic::Ordering;

use super::{gpu, gpu_test_lock, rgba_texture, runtime_tint_effect, visual};
use crate::readback::read_rgba8;
use crate::{
    BlendMode, CompositeLayer, EffectId, EffectParams, EffectRuntime, ParamValue, RenderError,
    RenderGraph, RenderSize, Renderer, SourceView,
};
use alpha2_gpu::GpuErrorKind;

fn composite(renderer: &Renderer, view: &wgpu::TextureView) -> Result<Vec<u8>, RenderError> {
    renderer
        .render_layers(
            RenderSize::new(16, 16).expect("size"),
            &[CompositeLayer {
                texture: view,
                visual: visual([1.0, 1.0], 1.0),
                blend_mode: BlendMode::Normal,
            }],
        )
        .map(|output| read_rgba8(renderer, &output))
}

fn assert_refused(error: Option<RenderError>, name: &str) {
    match error {
        Some(RenderError::PipelineCreation {
            pipeline,
            kind: GpuErrorKind::Validation,
            message,
        }) => assert!(
            pipeline.contains(name) && !message.is_empty(),
            "{pipeline}: {message}"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_composite_pipeline_that_fails_to_create_fails_one_frame() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let texture = rgba_texture(&renderer, [200, 100, 50, 255]);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    renderer.fail_next_pipeline.store(true, Ordering::Relaxed);
    assert_refused(composite(&renderer, &view).err(), "the layer composite");
    let drawn = composite(&renderer, &view).expect("the next frame creates the pipeline again");
    assert_eq!(drawn[..4], [200, 100, 50, 255]);
}

struct Tinted {
    renderer: Renderer,
    tint: EffectId,
    texture: wgpu::Texture,
}

impl Tinted {
    fn new() -> Self {
        let renderer = Renderer::new(gpu());
        let tint = renderer
            .register_lazily(runtime_tint_effect(
                "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
            ))
            .expect("registers");
        let texture = rgba_texture(&renderer, [200, 100, 50, 255]);
        Self {
            renderer,
            tint,
            texture,
        }
    }

    fn draw(&self, refused: bool) -> Result<Vec<u8>, RenderError> {
        self.renderer
            .fail_next_pipeline
            .store(refused, Ordering::Relaxed);
        let view = self
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut graph = RenderGraph::new(RenderSize::new(4, 4).expect("size"));
        let source = graph.add_source(SourceView::from_wgpu(&view));
        let tinted = graph
            .add_effect(
                self.tint.clone(),
                source,
                EffectParams::new().with("tint", ParamValue::Color([1.0, 0.5, 1.0, 1.0])),
                EffectRuntime::default(),
            )
            .expect("effect");
        graph.set_output(tinted).expect("output");
        self.renderer
            .execute_graph(&graph)
            .map(|output| read_rgba8(&self.renderer, &output))
            .map_err(crate::GraphError::into_render_error)
    }

    fn tries(&self) -> u64 {
        self.renderer.diagnostics().pipeline_creation.created
    }
}

#[test]
fn a_built_in_effect_pipeline_that_fails_to_create_fails_one_frame() {
    let _lock = gpu_test_lock();
    let tinted = Tinted::new();
    assert_refused(tinted.draw(true).err(), tinted.tint.as_str());
    let drawn = tinted
        .draw(false)
        .expect("the next frame creates the pipeline again");
    assert_eq!(drawn[..4], [200, 50, 50, 255]);
}

#[test]
fn a_pipeline_the_device_always_rejects_is_named_and_tried_twice() {
    let _lock = gpu_test_lock();
    let tinted = Tinted::new();
    let before = tinted.tries();
    let errors = (0..5)
        .map(|_| tinted.draw(true).expect_err("the device rejects it"))
        .collect::<Vec<_>>();
    assert!(errors.iter().all(|error| *error == errors[0]), "{errors:?}");
    assert!(
        errors[0].to_string().contains(tinted.tint.as_str()),
        "{}",
        errors[0]
    );
    assert_eq!(tinted.tries() - before, 2);
    assert_eq!(tinted.draw(false).err().as_ref(), Some(&errors[0]));
}

#[test]
fn warmup_reports_a_pipeline_that_fails_to_create() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let tint = renderer
        .register_lazily(runtime_tint_effect(
            "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
        ))
        .expect("registers");
    renderer.fail_next_pipeline.store(true, Ordering::Relaxed);
    assert!(renderer.warmup(std::slice::from_ref(&tint)).is_err());
    renderer
        .warmup(std::slice::from_ref(&tint))
        .expect("the next warmup creates it");
}

#[test]
fn a_prepared_effect_draws_without_creating_a_pipeline() {
    let _lock = gpu_test_lock();
    let tinted = Tinted::new();
    let before = tinted.tries();
    let pending = tinted.renderer.prepare_effect(&tinted.tint).expect("new");
    pollster::block_on(pending.settled());
    assert_eq!(tinted.tries() - before, 1);
    let drawn = tinted.draw(false).expect("draws");
    assert_eq!(drawn[..4], [200, 50, 50, 255]);
    assert_eq!(tinted.tries() - before, 1);
    assert!(tinted.renderer.prepare_effect(&tinted.tint).is_none());
}

#[test]
fn an_effect_that_fails_to_prepare_is_created_at_its_first_draw() {
    let _lock = gpu_test_lock();
    let tinted = Tinted::new();
    tinted
        .renderer
        .fail_next_pipeline
        .store(true, Ordering::Relaxed);
    let pending = tinted.renderer.prepare_effect(&tinted.tint).expect("new");
    pollster::block_on(pending.settled());
    let drawn = tinted.draw(false).expect("the draw creates it");
    assert_eq!(drawn[..4], [200, 50, 50, 255]);
}

#[test]
fn a_blur_is_prepared_with_its_passes() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins");
    let blur = EffectId::from_static(crate::GAUSSIAN_BLUR_ID, 1);
    let pending = renderer.prepare_effect(&blur).expect("new");
    pollster::block_on(pending.settled());
    let prepared = renderer.diagnostics().pipeline_creation.created;
    assert!(prepared > 1);
    renderer.warmup(&[blur]).expect("nothing is left");
    assert_eq!(renderer.diagnostics().pipeline_creation.created, prepared);
}
