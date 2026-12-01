//! The texture pool: eviction to budget, reuse across sizes, and releasing idle memory.

use super::*;

#[test]
fn texture_pool_evicts_idle_targets_to_its_budget_once_no_recent_frame_used_them() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let input = rgba_texture(&renderer, [255; 4]);
    let view = input.create_view(&wgpu::TextureViewDescriptor::default());
    let layer = CompositeLayer {
        texture: &view,
        visual: visual([1.0, 1.0], 1.0),
        blend_mode: BlendMode::Normal,
    };
    let _output = renderer
        .render_layers(
            RenderSize::new(2, 2).expect("non-zero size"),
            &[layer, layer],
        )
        .expect("layer renders");
    let idle = renderer.texture_pool_stats();
    assert!(idle.available_bytes > 0);

    renderer.set_texture_budget_bytes(0);
    let recent = renderer.texture_pool_stats();
    assert_eq!(recent.budget_bytes, 0);
    assert_eq!(
        (recent.available, recent.available_bytes),
        (idle.available, idle.available_bytes),
        "the last frame's textures stay whatever the budget"
    );

    empty_frames(&renderer, crate::recent_use::RECENT_FRAMES);
    renderer.set_texture_budget_bytes(0);
    let stats = renderer.texture_pool_stats();
    assert_eq!(stats.available, 0);
    assert_eq!(stats.available_bytes, 0);
    assert_eq!(stats.evicted, 1);
}

/// Renders `count` solid targets of `size` at once, then releases them: one frame's working set.
fn solid_frame(renderer: &Renderer, size: RenderSize, count: usize) {
    let held = (0..count)
        .map(|_| {
            renderer
                .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
                .expect("solid target renders")
        })
        .collect::<Vec<_>>();
    drop(held);
}

#[test]
fn a_stale_descriptor_leaves_the_idle_pool_for_the_current_size() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    solid_frame(&renderer, RenderSize::new(64, 64).expect("size"), 4);
    renderer.set_texture_budget_bytes(renderer.texture_pool_stats().available_bytes);
    let before = renderer.texture_pool_stats();
    for _ in 0..100 {
        solid_frame(&renderer, RenderSize::new(32, 32).expect("size"), 1);
    }
    let after = renderer.texture_pool_stats();
    // One frame of hysteresis protects the stale textures once.
    assert!(
        after.created - before.created <= 2,
        "created {}",
        after.created - before.created
    );
    assert!(after.reused - before.reused >= 98);
}

#[test]
fn a_size_change_settles_into_reuse_within_the_budget() {
    // A preview size, then an export at twice the size that fits only once the preview textures
    // are gone.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let preview = RenderSize::new(32, 18).expect("size");
    let export = RenderSize::new(64, 36).expect("size");
    for _ in 0..3 {
        solid_frame(&renderer, preview, 3);
    }
    let preview_bytes = renderer.texture_pool_stats().available_bytes;
    renderer.set_texture_budget_bytes(preview_bytes * 4);
    for _ in 0..3 {
        solid_frame(&renderer, export, 3);
    }
    let settled = renderer.texture_pool_stats();
    for _ in 0..20 {
        solid_frame(&renderer, export, 3);
    }
    let after = renderer.texture_pool_stats();
    assert_eq!(
        after.created, settled.created,
        "export frames after warm-up"
    );
    assert!(after.available_bytes <= after.budget_bytes);
}

#[test]
fn alternating_sizes_over_budget_keep_one_of_them_instead_of_thrashing() {
    // Two sizes alternating with room for one: evicting the older each release would create a
    // texture every frame.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let first = RenderSize::new(16, 16).expect("size");
    let second = RenderSize::new(16, 8).expect("size");
    solid_frame(&renderer, first, 1);
    renderer.set_texture_budget_bytes(renderer.texture_pool_stats().available_bytes);
    let before = renderer.texture_pool_stats();
    for _ in 0..10 {
        solid_frame(&renderer, first, 1);
        solid_frame(&renderer, second, 1);
    }
    let after = renderer.texture_pool_stats();
    assert!(
        after.created - before.created <= 11,
        "created {}",
        after.created - before.created
    );
    assert!(after.reused - before.reused >= 9);
}

#[test]
fn texture_pool_tracks_shared_render_results_once() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(2, 2).expect("non-zero size");
    let texture = renderer
        .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
        .expect("solid target renders");
    let clone = texture.clone();
    let active = renderer.texture_pool_stats();
    assert_eq!(active.active, 1);
    assert_eq!(active.active_bytes, active.high_water_bytes);
    assert!(active.active_bytes > 0);

    drop(texture);
    assert_eq!(renderer.texture_pool_stats().active, 1);
    drop(clone);
    let idle = renderer.texture_pool_stats();
    assert_eq!(idle.active, 0);
    assert_eq!(idle.active_bytes, 0);
    assert_eq!(idle.available, 1);
}

#[test]
fn texture_pool_evicts_the_least_recently_released_descriptor() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let small = RenderSize::new(1, 1).expect("small size");
    let current = RenderSize::new(2, 1).expect("current size");
    drop(renderer.textures.acquire(
        renderer.gpu.device(),
        small,
        wgpu::TextureFormat::Rgba8Unorm,
        "old descriptor",
    ));
    drop(renderer.textures.acquire(
        renderer.gpu.device(),
        current,
        wgpu::TextureFormat::Rgba8Unorm,
        "current descriptor",
    ));

    empty_frames(&renderer, crate::recent_use::RECENT_FRAMES);
    renderer.set_texture_budget_bytes(8);
    let after_eviction = renderer.texture_pool_stats();
    assert_eq!(after_eviction.available, 1);
    assert_eq!(after_eviction.available_bytes, 8);
    assert_eq!(after_eviction.evicted, 1);

    let current_lease = renderer.textures.acquire(
        renderer.gpu.device(),
        current,
        wgpu::TextureFormat::Rgba8Unorm,
        "current descriptor",
    );
    let old_lease = renderer.textures.acquire(
        renderer.gpu.device(),
        small,
        wgpu::TextureFormat::Rgba8Unorm,
        "old descriptor",
    );
    let active = renderer.texture_pool_stats();
    assert_eq!(active.created, 3);
    assert_eq!(active.reused, 1);
    assert_eq!(active.active, 2);
    assert_eq!(active.active_bytes, 12);
    assert_eq!(active.high_water_bytes, 12);
    drop((current_lease, old_lease));
}

#[test]
fn releasing_idle_memory_keeps_what_is_held_and_drops_what_is_pooled() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(8, 4).expect("even size");
    let held = renderer
        .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
        .expect("solid target renders");
    let pooled = renderer
        .render_solid(size, Color::rgba(0.5, 0.5, 0.5, 1.0))
        .expect("second target renders");
    let planes = renderer
        .begin_yuv420p_readback(&pooled, centred(ColorMetadata::default()))
        .expect("readback submits")
        .wait()
        .expect("readback maps");
    drop(pooled);
    let before = renderer.texture_pool_stats();
    assert!(before.available_bytes > 0, "a released target is pooled");
    let readback = renderer.diagnostics().readback_buffers;
    assert!(
        readback.available_bytes > 0,
        "a finished readback buffer is pooled"
    );

    let released = renderer.release_idle_memory();
    assert!(released >= before.available_bytes + readback.available_bytes);
    let after = renderer.texture_pool_stats();
    assert_eq!(after.available_bytes, 0);
    assert_eq!(after.active_bytes, before.active_bytes, "held targets stay");
    assert_eq!(renderer.diagnostics().readback_buffers.available_bytes, 0);

    let again = renderer
        .begin_yuv420p_readback(&held, centred(ColorMetadata::default()))
        .expect("readback after release submits")
        .wait()
        .expect("readback after release maps");
    assert_eq!(again.y.len(), planes.y.len());
    assert!(renderer.release_idle_memory() > 0);
}

#[test]
fn an_upload_texture_larger_than_the_idle_budget_is_dropped_without_evicting_the_others() {
    // An upload the budget can never hold must not evict every idle upload first, or one huge EXR
    // frame per frame would churn every other source's planes.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let pool = &renderer.upload_textures;
    // RGBA8 rows of 8 pixels: 32 bytes a row.
    let rows = |height| RenderSize::new(8, height).expect("size");
    pool.set_budget_bytes(1024);
    for height in [2, 3] {
        drop(
            renderer
                .acquire_rgba8_upload_texture(rows(height))
                .expect("upload"),
        );
    }
    let idle = pool.stats();
    assert_eq!((idle.available, idle.available_bytes), (2, 64 + 96));
    // 2 KiB, over the 1 KiB budget regardless of what else is idle.
    drop(
        renderer
            .acquire_rgba8_upload_texture(rows(64))
            .expect("oversized upload"),
    );
    let after = pool.stats();
    assert_eq!(
        (after.available, after.available_bytes),
        (2, 64 + 96),
        "the idle uploads survive an upload the budget cannot hold"
    );
    assert_eq!(
        after.discarded,
        idle.discarded + 1,
        "the oversized one is dropped"
    );
    let reused = pool.stats().reused;
    drop(
        renderer
            .acquire_rgba8_upload_texture(rows(2))
            .expect("reuse"),
    );
    assert_eq!(pool.stats().reused, reused + 1);

    // Within the budget, the oldest idle uploads make room, first in first out.
    pool.set_budget_bytes(64 + 96 + 128);
    drop(
        renderer
            .acquire_rgba8_upload_texture(rows(4))
            .expect("upload"),
    );
    assert_eq!(pool.stats().available, 3, "128 more bytes fit exactly");
    drop(
        renderer
            .acquire_rgba8_upload_texture(rows(5))
            .expect("upload"),
    );
    let evicted = pool.stats();
    // The two oldest (96, then 64, which the reuse above put back last) leave.
    assert!(evicted.available_bytes <= 64 + 96 + 128, "{evicted:?}");
    assert_eq!(evicted.available, 2, "{evicted:?}");
    let reused = evicted.reused;
    drop(
        renderer
            .acquire_rgba8_upload_texture(rows(4))
            .expect("kept"),
    );
    drop(
        renderer
            .acquire_rgba8_upload_texture(rows(5))
            .expect("kept"),
    );
    assert_eq!(pool.stats().reused, reused + 2, "the newest two were kept");
}

/// With a known device memory budget, idle pools are capped at a quarter of it, lowering the
/// texture and upload budgets only when they exceed it.
#[test]
fn a_gpu_memory_budget_holds_the_idle_pools_to_a_quarter_of_it() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let mib = 1024 * 1024;
    renderer.set_texture_budget_bytes(512 * mib);
    let upload_default = renderer.upload_textures.stats().budget_bytes;
    assert_eq!(upload_default, 128 * mib);

    assert!(!renderer.set_gpu_memory_budget(None));
    assert_eq!(renderer.gpu_memory_budget(), None);
    assert_eq!(renderer.texture_pool_stats().budget_bytes, 512 * mib);

    // A roomy adapter: a quarter of 24 GiB holds both.
    assert!(!renderer.set_gpu_memory_budget(Some(24 * 1024 * mib)));
    assert_eq!(renderer.texture_pool_stats().budget_bytes, 512 * mib);
    assert_eq!(renderer.upload_textures.stats().budget_bytes, 128 * mib);

    // 1 GiB: the texture pool drops to 256 MiB, the upload pool's 128 MiB stays.
    assert!(renderer.set_gpu_memory_budget(Some(1024 * mib)));
    assert_eq!(renderer.gpu_memory_budget(), Some(1024 * mib));
    assert_eq!(renderer.texture_pool_stats().budget_bytes, 256 * mib);
    assert_eq!(renderer.upload_textures.stats().budget_bytes, 128 * mib);
    renderer.set_texture_budget_bytes(512 * mib);
    assert_eq!(renderer.texture_pool_stats().budget_bytes, 256 * mib);
    renderer.set_texture_budget_bytes(64 * mib);
    assert_eq!(renderer.texture_pool_stats().budget_bytes, 64 * mib);

    // 256 MiB: both pools at 64 MiB.
    renderer.set_texture_budget_bytes(512 * mib);
    assert!(renderer.set_gpu_memory_budget(Some(256 * mib)));
    assert_eq!(renderer.texture_pool_stats().budget_bytes, 64 * mib);
    assert_eq!(renderer.upload_textures.stats().budget_bytes, 64 * mib);
}

#[test]
fn a_frame_holding_more_than_the_idle_budget_reuses_its_textures() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(64, 36).expect("size");
    solid_frame(&renderer, size, 2);
    renderer.set_texture_budget_bytes(renderer.texture_pool_stats().available_bytes);
    for _ in 0..3 {
        solid_frame(&renderer, size, 3);
    }
    let settled = renderer.texture_pool_stats();
    for _ in 0..20 {
        solid_frame(&renderer, size, 3);
    }
    let after = renderer.texture_pool_stats();
    assert_eq!(
        after.created - settled.created,
        0,
        "textures created by 20 frames after warm-up"
    );
}

fn clip_frame(renderer: &Renderer, tint: &crate::EffectId, size: RenderSize, effects: usize) {
    let pixels = vec![128_u8; usize::try_from(size.width * size.height * 4).expect("small")];
    let stride = usize::try_from(size.width * 4).expect("small stride");
    let (source, pending) = renderer
        .prepare_rgba8_presented(
            plane(&pixels, stride),
            size,
            SourcePresentation::identity(size),
            crate::SourceAlpha::Straight,
        )
        .expect("source presents")
        .into_parts();
    let mut graph = RenderGraph::new(size);
    let mut node = graph.add_source(SourceView::from_wgpu(source.view()));
    for _ in 0..effects {
        node = graph
            .add_effect(
                tint.clone(),
                node,
                EffectParams::new().with("tint", ParamValue::Color([0.5, 1.0, 0.75, 1.0])),
                EffectRuntime::default(),
            )
            .expect("dependency exists");
    }
    let output = graph
        .add_composite(vec![GraphLayer {
            source: node,
            visual: visual([1.0, 1.0], 1.0),
            blend_mode: BlendMode::Normal,
        }])
        .expect("dependency exists");
    graph.set_output(output).expect("output exists");
    let sources = pending.iter().collect::<Vec<_>>();
    renderer
        .render_graph_yuv420p(&graph, &sources, centred(ColorMetadata::default()))
        .expect("frame submits")
        .wait()
        .expect("frame reads back");
}

fn tint_effect(renderer: &Renderer) -> crate::EffectId {
    pollster::block_on(renderer.register_effect(runtime_tint_effect(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
    )))
    .expect("tint effect compiles")
}

fn target_bytes(renderer: &Renderer, size: RenderSize) -> u64 {
    solid_frame(renderer, size, 1);
    let bytes = renderer.texture_pool_stats().available_bytes;
    renderer.clear_texture_pool();
    bytes
}

#[test]
fn a_warm_export_frame_creates_no_texture_when_its_targets_outgrow_the_idle_budget() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let tint = tint_effect(&renderer);
    let size = RenderSize::new(64, 32).expect("size");
    renderer.set_texture_budget_bytes(2 * target_bytes(&renderer, size));
    for _ in 0..3 {
        clip_frame(&renderer, &tint, size, 3);
    }
    let settled = renderer.texture_pool_stats();
    for _ in 0..8 {
        clip_frame(&renderer, &tint, size, 3);
    }
    let after = renderer.texture_pool_stats();
    assert_eq!(
        after.created - settled.created,
        0,
        "textures created by 8 frames after warm-up"
    );
}

#[test]
fn a_longer_chain_creates_no_more_textures_when_no_target_fits_the_idle_budget() {
    let _lock = gpu_test_lock();
    let created_per_frame = |effects: usize| {
        let renderer = Renderer::new(gpu());
        let tint = tint_effect(&renderer);
        let size = RenderSize::new(64, 32).expect("size");
        renderer.set_texture_budget_bytes(target_bytes(&renderer, size) - 1);
        for _ in 0..3 {
            clip_frame(&renderer, &tint, size, effects);
        }
        let settled = renderer.texture_pool_stats();
        clip_frame(&renderer, &tint, size, effects);
        renderer.texture_pool_stats().created - settled.created
    };
    assert_eq!(
        created_per_frame(8),
        created_per_frame(2),
        "textures a warm frame creates, eight effects against two"
    );
}

#[test]
fn a_texture_budget_the_gpu_memory_cap_lowers_is_reported() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let mib = 1024 * 1024;
    let reduced = |requested: u64, applied: u64| {
        vec![crate::CapabilityDiagnostic::TextureBudgetReduced { requested, applied }]
    };
    let texture_budget = || {
        renderer
            .diagnostics()
            .degradations
            .into_iter()
            .filter(|degradation| {
                matches!(
                    degradation,
                    crate::CapabilityDiagnostic::TextureBudgetReduced { .. }
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(texture_budget(), Vec::new());

    assert!(renderer.set_gpu_memory_budget(Some(512 * mib)));
    assert_eq!(
        texture_budget(),
        reduced(256 * mib, 128 * mib),
        "the default budget, lowered at start-up"
    );
    renderer.set_texture_budget_bytes(512 * mib);
    assert_eq!(
        texture_budget(),
        reduced(512 * mib, 128 * mib),
        "an export's budget"
    );
    renderer.set_texture_budget_bytes(64 * mib);
    assert_eq!(texture_budget(), Vec::new());
}

#[test]
fn a_frame_whose_textures_exceed_the_gpu_memory_budget_fails_before_it_draws() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let tint = pollster::block_on(renderer.register_effect(runtime_tint_effect(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
    )))
    .expect("tint compiles");
    let size = RenderSize::new(256, 128).expect("size");
    let source = rgba_texture(&renderer, [200, 100, 50, 255]);
    let view = source.create_view(&wgpu::TextureViewDescriptor::default());
    let mut graph = RenderGraph::new(size);
    let mut node = graph.add_source(SourceView::from_wgpu(&view));
    for _ in 0..3 {
        node = graph
            .add_effect(
                tint.clone(),
                node,
                EffectParams::new(),
                EffectRuntime::default(),
            )
            .expect("effect");
    }
    graph.set_output(node).expect("output");
    let texel_bytes = match renderer.intermediate_format() {
        wgpu::TextureFormat::Rgba16Float => 8,
        _ => 4,
    };
    let two_targets = 2 * size.pixels() * texel_bytes;
    renderer.set_gpu_memory_budget(Some(two_targets - 1));
    let created = renderer.texture_pool_stats().created;
    let refused = renderer.execute_graph(&graph).map(drop);
    assert_eq!(
        refused,
        Err(GraphError::Render(RenderError::FrameExceedsGpuMemory {
            needed: two_targets,
            budget: two_targets - 1,
        }))
    );
    assert_eq!(
        renderer.texture_pool_stats().created,
        created,
        "nothing drawn"
    );
    renderer.set_gpu_memory_budget(Some(two_targets));
    drop(renderer.execute_graph(&graph).expect("the frame fits now"));
}
