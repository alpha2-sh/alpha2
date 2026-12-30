//! Runtime effects: registration, diagnostics, loop budgets, parameters, uniform limits, resources.

use super::*;

#[test]
fn runtime_effect_registration_compiles_author_wgsl_and_layout() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let definition = runtime_tint_effect(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
    );
    let id = pollster::block_on(renderer.register_effect(definition.clone()))
        .expect("valid runtime effect compiles");
    assert_eq!(id.as_str(), "test.tint");
    assert_eq!(id.version(), 1);
    assert_eq!(
        renderer.effect_definition(&id).as_deref(),
        Some(&definition)
    );
    assert_eq!(
        renderer
            .effect_uniform_layout(&id)
            .expect("layout exists")
            .size,
        16
    );
    assert!(renderer.is_effect_registered(&id));
    assert!(pollster::block_on(renderer.register_effect(definition)).is_err());
}

#[test]
fn effects_compiled_side_by_side_register_in_any_order_and_a_duplicate_is_refused_at_commit() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let tint = |id: &str| EffectDef {
        id: id.to_owned(),
        ..runtime_tint_effect(
            "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
        )
    };
    let first = renderer
        .compile_effect(tint("test.first"))
        .expect("compiles");
    let second = renderer
        .compile_effect(tint("test.second"))
        .expect("compiles");
    let again = renderer
        .compile_effect(tint("test.first"))
        .expect("not yet registered");
    let second = renderer
        .register_compiled(pollster::block_on(second.compiled()).expect("valid"))
        .expect("registers");
    let first = renderer
        .register_compiled(pollster::block_on(first.compiled()).expect("valid"))
        .expect("registers");
    assert!(renderer.is_effect_registered(&first) && renderer.is_effect_registered(&second));
    let refused = renderer
        .register_compiled(pollster::block_on(again.compiled()).expect("valid"))
        .expect_err("registered while it compiled");
    assert!(refused.messages[0].message.contains("already registered"));
    // A broken shader reports its own diagnostics, not the pipeline's error.
    let broken = renderer
        .compile_effect(EffectDef {
            id: "test.broken".into(),
            ..runtime_tint_effect(
                "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return no_such_value; }",
            )
        })
        .expect("the definition is valid");
    let diagnostics =
        pollster::block_on(broken.compiled()).expect_err("the shader does not compile");
    assert!(
        diagnostics
            .messages
            .iter()
            .any(|message| message.message.contains("no_such_value")),
        "{diagnostics:?}"
    );
    assert!(!renderer.is_effect_registered(&crate::EffectId::new("test.broken".to_owned(), 1)));
}

fn render_runtime_effect_pixel(body: &str) -> [u8; 4] {
    let renderer = Renderer::new(gpu());
    let id = pollster::block_on(renderer.register_effect(runtime_tint_effect(body)))
        .expect("a bounded loop compiles");
    let size = RenderSize::new(1, 1).expect("size");
    let source = rgba_image_texture(&renderer, size, &[0, 0, 0, 255]);
    let view = source.create_view(&wgpu::TextureViewDescriptor::default());
    let target = renderer
        .render_effect(
            &id,
            &view,
            None,
            size,
            &EffectParams::new(),
            EffectRuntime::default(),
        )
        .expect("the effect finishes");
    let pixel = read_rgba8(&renderer, &target);
    pixel[..4].try_into().expect("an RGBA8 pixel")
}

fn assert_counted(pixel: [u8; 4], count: f32) {
    let expected = quantize_unorm8(count);
    assert!(
        pixel[..3].iter().all(|value| value.abs_diff(expected) <= 1),
        "{pixel:?} != {expected}"
    );
}

#[test]
fn a_runtime_for_loop_that_never_ends_is_bounded() {
    // Unbounded, the driver would reset the GPU. The 1024-iteration budget counts in 1/2048 steps,
    // so 0.5, stored as 128.
    let _lock = gpu_test_lock();
    let pixel = render_runtime_effect_pixel(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f {
            var count = 0.0;
            // A loop with its own lower bound keeps it, and spends what it ran.
            for (var i = 0u; i < 3u; i++) { count += 1.0 / 256.0; }
            for (;;) { count += 1.0 / 2048.0; }
            return vec4f(count, count, count, 1.0);
        }",
    );
    assert_counted(pixel, 3.0 / 256.0 + 1021.0 / 2048.0);
}

#[test]
fn a_counted_loop_stops_at_its_literal_count_however_its_counter_is_written() {
    let _lock = gpu_test_lock();
    for (header, write, iterations) in [
        ("var i = 0u; i < 8u; i++", "(i)--;", 8.0),
        ("var i = 0u; i < 8u; i++", "(i) -= 1u;", 8.0),
        ("var i = 0u; i < 8u; i++", "(i) = 0u;", 8.0),
        ("var i = 0u; i < 8u; i++", "*(&(i)) = 0u;", 8.0),
        ("var i = 0u; i < 8u; i++", "let p = &(i); *p = 0u;", 8.0),
        ("var i = 4294967295u; i <= 4294967295u; i++", "", 1.0),
        ("var i = 2147483647; i <= 2147483647; i++", "", 1.0),
    ] {
        let pixel = render_runtime_effect_pixel(&format!(
            "fn effect(_uv: vec2f, src: vec4f) -> vec4f {{
                var count = 0.0;
                for ({header}) {{ {write} count += 1.0 / 16.0; }}
                return vec4f(count, count, count, 1.0);
            }}"
        ));
        assert_counted(pixel, iterations / 16.0);
    }
}

#[test]
fn an_array_at_the_size_limit_registers_and_draws() {
    let _lock = gpu_test_lock();
    let pixel = render_runtime_effect_pixel(
        "fn effect(uv: vec2f, src: vec4f) -> vec4f {
            var table: array<vec4f, 128>;
            let i = u32(uv.x * 128.0) % 128u;
            table[i] = vec4f(0.5);
            return vec4f(table[(i * 7u + 1u) % 128u].rgb + table[i].rgb, 1.0);
        }",
    );
    assert_counted(pixel, 0.5);
}

#[test]
fn nested_loops_and_loops_in_called_functions_share_one_budget() {
    // A per-loop bound would run 1024 x 1024 iterations (white); the shared budget stops after one
    // outer and 1023 inner iterations.
    let _lock = gpu_test_lock();
    let nested = render_runtime_effect_pixel(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f {
            var count = 0.0;
            for (;;) { for (;;) { count += 1.0 / 2048.0; } }
            return vec4f(count, count, count, 1.0);
        }",
    );
    assert_counted(nested, 1023.0 / 2048.0);
    let called = render_runtime_effect_pixel(
        "fn taps() -> f32 {
            var count = 0.0;
            for (;;) { count += 1.0 / 2048.0; }
            return count;
        }
        fn effect(_uv: vec2f, src: vec4f) -> vec4f {
            var count = 0.0;
            for (var i = 0u; i < 4u; i++) { count += taps(); }
            return vec4f(count, count, count, 1.0);
        }",
    );
    assert_counted(called, 1023.0 / 2048.0);
}

#[test]
fn a_flat_operator_chain_fails_its_registration_not_the_process() {
    // naga lowers `x+x+...+x` recursively, and about 2,500 operands overflow a 1 MiB stack, so the
    // chain must be refused before naga.
    let _lock = gpu_test_lock();
    let chain = |operands: usize| {
        format!(
            "fn effect(_uv: vec2f, src: vec4f) -> vec4f {{ let x = src.r; return vec4f({}); }}",
            vec!["x"; operands].join("+")
        )
    };
    let register = |body: String, stack: usize| {
        std::thread::Builder::new()
            .stack_size(stack)
            .spawn(move || {
                let renderer = Renderer::new(gpu());
                pollster::block_on(renderer.register_effect(runtime_tint_effect(&body)))
                    .map(drop)
                    .map_err(|diagnostics| format!("{diagnostics:?}"))
            })
            .expect("the registering thread starts")
            .join()
            .expect("registration returns instead of overflowing the stack")
    };
    let error = register(chain(16_000), 1 << 20).expect_err("a 16,000-operand chain is refused");
    assert!(error.contains("operators"), "{error}");
    register(chain(256), 1 << 20).expect("a chain at the limit registers");
}

#[test]
fn an_else_if_chain_at_the_nesting_limit_registers_from_a_small_stack() {
    let _lock = gpu_test_lock();
    let body = format!(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f {{ let b = src.a > 2.0; var x = src.r; \
         if b {{ x += 1.0; }}{} return vec4f(x); }}",
        "else if b { x += 1.0; }".repeat(39)
    );
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let renderer = Renderer::new(gpu());
            pollster::block_on(renderer.register_effect(runtime_tint_effect(&body))).map(drop)
        })
        .expect("the registering thread starts")
        .join()
        .expect("registration returns instead of overflowing the stack")
        .expect("a 40-arm chain registers");
}

#[test]
fn a_diagnostic_counts_lines_in_the_effects_body() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let refusal = |params: usize, body: &str| {
        let mut definition = runtime_tint_effect(body);
        let tint = definition.params.remove(0);
        definition.params = (0..params)
            .map(|index| ParamSpec {
                name: format!("tint{index}"),
                ..tint.clone()
            })
            .collect();
        pollster::block_on(renderer.register_effect(definition)).expect_err("a refused body")
    };
    for params in [0, 4] {
        let refused = refusal(
            params,
            "fn effect(uv: vec2f, src: vec4f) -> vec4f {\n  for (var i = 0; i < 2; i++) { }\n  return \
             nonsense;\n}",
        );
        let [message] = &refused.messages[..] else {
            panic!("one error, told once: {refused:?}");
        };
        assert_eq!((message.line, message.column), (Some(3), Some(10)));
        let text = refused.to_string();
        assert!(text.starts_with("3:10: "), "{text}");
        assert!(text.contains("nonsense"), "{text}");
        assert!(
            text.contains(":3:10"),
            "the compiler's own position: {text}"
        );
    }
    let refused = refusal(0, "fn other() -> f32 { return 1.0; }");
    assert_eq!(refused.messages[0].line, None, "{refused:?}");
    assert!(refused.to_string().contains("effect"), "{refused}");
}

#[test]
fn a_body_cannot_hold_a_directive() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    for directive in [
        "enable f16;",
        "requires readonly_and_readwrite_storage_textures;",
        "diagnostic(off, derivative_uniformity);",
    ] {
        let definition = runtime_tint_effect(&format!(
            "{directive}\nfn effect(uv: vec2f, src: vec4f) -> vec4f {{ return src; }}"
        ));
        let refused = pollster::block_on(renderer.register_effect(definition))
            .expect_err("a directive is refused");
        assert!(refused.to_string().contains("is not allowed"), "{refused}");
    }
}

#[test]
fn runtime_effect_registration_returns_shader_diagnostics() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let definition = runtime_tint_effect(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return definitely_invalid(src); }",
    );
    let diagnostics = pollster::block_on(renderer.register_effect(definition))
        .expect_err("invalid WGSL is rejected");
    assert_ne!(diagnostics.messages, [] as [crate::ShaderDiagnostic; 0]);
    assert!(
        diagnostics
            .messages
            .iter()
            .any(|message| message.severity == crate::DiagnosticSeverity::Error)
    );
}

#[test]
fn registered_effect_executes_with_named_parameters() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let definition = runtime_tint_effect(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
    );
    let id = pollster::block_on(renderer.register_effect(definition))
        .expect("valid runtime effect compiles");
    renderer
        .warmup(std::slice::from_ref(&id))
        .expect("effect is warm");
    let source = rgba_texture(&renderer, [100, 50, 25, 255]);
    let source_view = source.create_view(&wgpu::TextureViewDescriptor::default());
    let params = EffectParams::new().with("tint", ParamValue::Color([0.5, 1.0, 1.0, 1.0]));
    let size = RenderSize::new(1, 1).expect("non-zero size");
    let target = renderer
        .render_effect(
            &id,
            &source_view,
            None,
            size,
            &params,
            EffectRuntime {
                time: alpha2_time::MediaTime::ZERO,
                progress: 0.0,
                ratio: 1.0,
                scale: 1.0,
            },
        )
        .expect("registered effect renders");
    assert_rgba8_golden("runtime_effect", size, &read_rgba8(&renderer, &target), 1);
}

#[test]
fn resource_backed_lut_effect_executes_from_a_cube_resource() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    let id = renderer
        .register_builtin_lut_3d()
        .expect("built-in LUT effect compiles");
    let data = crate::Lut3dData::from_cube(
        "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
    )
    .expect("identity LUT parses");
    renderer
        .register_lut3d("identity", &data)
        .expect("identity LUT uploads");
    let source = rgba_texture(&renderer, [100, 50, 25, 255]);
    let source_view = source.create_view(&wgpu::TextureViewDescriptor::default());
    let size = RenderSize::new(1, 1).expect("non-zero size");
    assert!(matches!(
        renderer.render_effect_with_resources(
            &id,
            &source_view,
            None,
            size,
            &EffectParams::new(),
            &crate::EffectResources::new(),
            EffectRuntime::default(),
        ),
        Err(RenderError::MissingEffectResource)
    ));
    let target = renderer
        .render_effect_with_resources(
            &id,
            &source_view,
            None,
            size,
            &EffectParams::new(),
            &crate::EffectResources::new().with("lut", "identity"),
            EffectRuntime::default(),
        )
        .expect("resource-backed LUT renders");
    let result = read_rgba8(&renderer, &target);
    for (actual, expected) in result.iter().zip([100_u8, 50, 25, 255]) {
        assert!(
            actual.abs_diff(expected) <= 2,
            "{actual} differs from {expected}"
        );
    }
}

#[test]
fn registered_transition_executes_with_two_inputs() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let definition = EffectDef {
        id: "test.crossfade".into(),
        version: 1,
        kind: EffectKind::Transition,
        inputs: Vec::new(),
        params: Vec::new(),
            resources: Vec::new(),
        wgsl_body: "fn transition(uv: vec2f) -> vec4f { return mix(from_color(uv), to_color(uv), progress()); }".into(),
        time_scale: None,
        tier_min: CapabilityTier::TierB,
        license: Some("MIT".into()), description: None,
    };
    let id = pollster::block_on(renderer.register_effect(definition))
        .expect("valid runtime transition compiles");
    let from = rgba_texture(&renderer, [255, 0, 0, 255]);
    let to = rgba_texture(&renderer, [0, 0, 255, 255]);
    let from_view = from.create_view(&wgpu::TextureViewDescriptor::default());
    let to_view = to.create_view(&wgpu::TextureViewDescriptor::default());
    let size = RenderSize::new(1, 1).expect("non-zero size");
    let target = renderer
        .render_effect(
            &id,
            &from_view,
            Some(&to_view),
            size,
            &EffectParams::new(),
            EffectRuntime {
                time: alpha2_time::MediaTime::ZERO,
                progress: 0.25,
                ratio: 1.0,
                scale: 1.0,
            },
        )
        .expect("registered transition renders");
    assert_rgba8_golden(
        "runtime_transition",
        size,
        &read_rgba8(&renderer, &target),
        1,
    );
}

/// A device keeping the adapter's own smallest uniform offset alignment instead of WebGL2's 256,
/// as an embedder using `Limits::default().using_alignment(adapter.limits())` would.
fn gpu_with_the_adapters_uniform_alignment() -> GpuContext {
    // With only lavapipe's ICD, wgpu's preferred adapter is a GL driver that cannot open a device.
    let shared = gpu();
    let wanted = shared.capabilities();
    let _turn = alpha2_gpu::serialize_acquisition();
    let instance = wgpu::Instance::new(alpha2_gpu::instance_descriptor(wgpu::Backends::all()));
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
        .into_iter()
        .find(|adapter| {
            let info = adapter.get_info();
            info.name == wanted.adapter_name && format!("{:?}", info.backend) == wanted.backend
        })
        .expect("the shared adapter");
    let limits = adapter.limits();
    let required_limits = wgpu::Limits::downlevel_webgl2_defaults()
        .using_resolution(limits.clone())
        .using_alignment(limits);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("alpha2 small uniform alignment test device"),
        required_limits,
        ..wgpu::DeviceDescriptor::default()
    }))
    .expect("a device with the adapter's own alignment");
    GpuContext::from_parts(adapter, device, queue)
}

#[test]
fn every_uniform_a_graph_writes_fits_the_arena_at_the_adapters_own_alignment() {
    // At 256 bytes slot padding hides an overrun; at the 16-64 a Vulkan driver reports, it overruns
    // the arena and the capacity assertion panics.
    let _lock = gpu_test_lock();
    let gpu = gpu_with_the_adapters_uniform_alignment();
    let alignment = gpu.device().limits().min_uniform_buffer_offset_alignment;
    eprintln!("uniform offset alignment {alignment}");
    let renderer = Renderer::new(gpu);
    let effect = pollster::block_on(renderer.register_effect(runtime_tint_effect(
        "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
    )))
    .expect("tint compiles");
    let size = RenderSize::new(8, 8).expect("size");
    let colors = [
        [204, 51, 51],
        [51, 204, 51],
        [51, 51, 204],
        [153, 153, 51],
        [51, 153, 153],
        [153, 51, 153],
    ];
    let solids = colors
        .iter()
        .map(|[red, green, blue]| rgba_texture(&renderer, [*red, *green, *blue, 255]))
        .collect::<Vec<_>>();
    let views = solids
        .iter()
        .map(|solid| solid.create_view(&wgpu::TextureViewDescriptor::default()))
        .collect::<Vec<_>>();
    for count in 1..=views.len() {
        let scope = renderer
            .gpu
            .device()
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let mut graph = RenderGraph::new(size);
        let layers = views[..count]
            .iter()
            .map(|view| GraphLayer {
                source: graph.add_source(SourceView::from_wgpu(view)),
                visual: visual([1.0, 1.0], 1.0),
                blend_mode: BlendMode::Normal,
            })
            .collect::<Vec<_>>();
        let composite = graph.add_composite(layers).expect("composite");
        let graded = graph
            .add_effect(
                effect.clone(),
                composite,
                EffectParams::new(),
                EffectRuntime::default(),
            )
            .expect("effect");
        graph.set_output(graded).expect("output");
        let output = renderer.render_graph(&graph, &[]).expect("graph");
        let pixels = read_rgba8(&renderer, &output);
        assert!(pollster::block_on(scope.pop()).is_none(), "{count} layers");
        assert_rgb_close(
            &pixels,
            &[colors[count - 1]; 64],
            &format!("{count} layers"),
        );
    }
}

#[test]
fn an_effect_registered_after_a_frame_is_prepared_never_overruns_its_uniform_arena() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let compiled = pollster::block_on(
        renderer
            .compile_effect(effect_with_float_params("test.registered-late", 64))
            .expect("valid")
            .compiled(),
    )
    .expect("compiles");
    let texture = rgba_texture(&renderer, [200, 100, 50, 255]);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut graph = RenderGraph::new(RenderSize::new(4, 4).expect("size"));
    let source = graph.add_source(SourceView::from_wgpu(&view));
    let effect = graph
        .add_effect(
            compiled.id().clone(),
            source,
            EffectParams::new(),
            EffectRuntime::default(),
        )
        .expect("effect");
    graph.set_output(effect).expect("output");
    let _held = renderer.frame_lock.hold();
    let mut encoder = renderer.command_encoder("late registration encoder");
    let start = renderer
        .prepare_graph(
            &encoder,
            &graph,
            &[],
            crate::prepared_frame::FramePack::Nothing,
        )
        .expect("the frame prepares");
    renderer.register_compiled(compiled).expect("registers");
    let frame = renderer.encode_graph(start, &graph, &mut encoder, &[], None);
    assert!(
        matches!(frame, Err(GraphError::Render(RenderError::UnknownEffect))),
        "{:?}",
        frame.err()
    );
}

#[test]
fn a_uniform_write_past_its_reservation_fails_and_leaves_the_renderer_usable() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let mut uniforms = renderer.uniform_buffers.acquire(renderer.gpu.device(), 16);
    assert!(uniforms.write(&[0; 16]).is_ok());
    assert_eq!(
        uniforms.write(&[0; 16]).map(|_| ()),
        Err(RenderError::UniformArenaOverrun)
    );
    drop(uniforms);
    let solid = renderer
        .render_solid(
            RenderSize::new(2, 2).expect("size"),
            Color::rgba(0.0, 0.0, 0.0, 1.0),
        )
        .expect("the renderer draws after a failed write");
    assert_eq!(read_rgba8(&renderer, &solid), [0, 0, 0, 255].repeat(4));
}

fn effect_with_float_params(id: &str, count: usize) -> EffectDef {
    EffectDef {
        id: id.into(),
        version: 1,
        kind: EffectKind::Effect,
        inputs: Vec::new(),
        params: (0..count)
            .map(|index| ParamSpec {
                name: format!("p{index}"),
                param_type: ParamType::Float,
                default: ParamValue::Float(0.0),
                min: None,
                max: None,
                step: None,
                unit: ParamUnit::Normalized,
                enum_values: Vec::new(),
                description: None,
            })
            .collect(),
        resources: Vec::new(),
        wgsl_body: "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src + vec4f(params.p0); }"
            .into(),
        time_scale: None,
        tier_min: CapabilityTier::TierB,
        license: None,
        description: None,
    }
}

#[test]
fn a_definition_past_the_webgl2_uniform_limit_is_refused_on_every_device() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let refused = pollster::block_on(
        renderer.register_effect(effect_with_float_params("test.webgl2-limit", 1025)),
    )
    .expect_err("1025 parameters are refused");
    assert!(
        refused
            .messages
            .iter()
            .any(|message| message.message.contains("at most 1024 parameters")),
        "{refused:?}"
    );
}

#[test]
fn an_effect_whose_parameters_overflow_the_uniform_binding_limit_is_refused_at_registration() {
    // Each parameter is a 16-byte slot (16 KiB on WebGL2 limits). Past the cap the pipeline
    // compiles but every bind group is invalid.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    assert!(renderer.limits().max_uniform_buffer_binding_size >= 16_384);
    let fitting = 16_384 / 16;
    let refused = pollster::block_on(
        renderer.register_effect(effect_with_float_params("test.too-many", fitting + 1)),
    )
    .expect_err("one parameter too many is refused");
    let message = refused
        .messages
        .iter()
        .map(|message| message.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        message.contains("16384-byte limit every alpha2 runtime binds")
            && message.contains(&fitting.to_string()),
        "{message}"
    );
    assert!(!renderer.is_effect_registered(&crate::EffectId::new("test.too-many".into(), 1)));
    let id = pollster::block_on(
        renderer.register_effect(effect_with_float_params("test.most", fitting)),
    )
    .expect("the most parameters that fit register");
    let size = RenderSize::new(2, 2).expect("size");
    let input = rgba_texture(&renderer, [153, 51, 204, 255]);
    let view = input.create_view(&wgpu::TextureViewDescriptor::default());
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let output = renderer
        .render_effect(
            &id,
            &view,
            None,
            size,
            &EffectParams::new(),
            EffectRuntime::default(),
        )
        .expect("the effect renders");
    let pixels = read_rgba8(&renderer, &output);
    assert!(pollster::block_on(scope.pop()).is_none());
    assert_rgb_close(&pixels, &[[153, 51, 204]; 4], "most parameters");
}

#[test]
fn a_generator_that_declares_a_resource_draws_with_the_resource_it_is_given() {
    // Generator resource slots are validated like an effect's, so the node must carry resources.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let id = pollster::block_on(renderer.register_effect(EffectDef {
        id: "test.graded-generator".into(),
        version: 1,
        kind: EffectKind::Generator,
        inputs: Vec::new(),
        params: Vec::new(),
        resources: vec![crate::ResourceSpec {
            name: "grade".into(),
            kind: crate::EffectResourceKind::Lut3d,
        }],
        wgsl_body: "fn generate(uv: vec2f) -> vec4f { return vec4f(sample_grade(vec3f(0.2, 0.4, 0.8)), 1.0); }"
            .into(),
        time_scale: None,
        tier_min: CapabilityTier::TierB,
        license: None, description: None,
    }))
    .expect("a generator with a resource registers");
    // An inverting LUT in .cube order (red fastest) and an identity one.
    let inverted = crate::Lut3dData::from_cube(
        "LUT_3D_SIZE 2\n1 1 1\n0 1 1\n1 0 1\n0 0 1\n1 1 0\n0 1 0\n1 0 0\n0 0 0\n",
    )
    .expect("inverted LUT parses");
    let identity = crate::Lut3dData::from_cube(
        "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
    )
    .expect("identity LUT parses");
    renderer
        .register_lut3d("inverted", &inverted)
        .expect("inverted LUT uploads");
    renderer
        .register_lut3d("identity", &identity)
        .expect("identity LUT uploads");
    let size = RenderSize::new(2, 2).expect("size");
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let drawn = |lut: &str| {
        let output = renderer
            .render_generator_with_resources(
                &id,
                size,
                &EffectParams::new(),
                &crate::EffectResources::new().with("grade", lut),
                EffectRuntime::default(),
            )
            .expect("the generator renders with its resource");
        read_rgba8(&renderer, &output)
    };
    assert_rgb_close(&drawn("inverted"), &[[204, 153, 51]; 4], "inverted");
    assert_rgb_close(&drawn("identity"), &[[51, 102, 204]; 4], "identity");
    let mut graph = RenderGraph::new(size);
    let first = graph.add_generator_with_resources(
        id.clone(),
        EffectParams::new(),
        crate::EffectResources::new().with("grade", "inverted"),
        EffectRuntime::default(),
    );
    let second = graph.add_generator_with_resources(
        id.clone(),
        EffectParams::new(),
        crate::EffectResources::new().with("grade", "identity"),
        EffectRuntime::default(),
    );
    assert_ne!(
        graph.cache_keys[first.index],
        graph.cache_keys[second.index]
    );
    graph.set_output(first).expect("output");
    let output = renderer.render_graph(&graph, &[]).expect("graph");
    assert_rgb_close(
        &read_rgba8(&renderer, &output),
        &[[204, 153, 51]; 4],
        "graph",
    );
    assert!(pollster::block_on(scope.pop()).is_none());
    assert_eq!(
        renderer
            .render_generator(&id, size, &EffectParams::new(), EffectRuntime::default())
            .map(|_| ()),
        Err(RenderError::MissingEffectResource)
    );
}

fn effect_with_inputs(id: &str, inputs: &[&str], wgsl_body: &str) -> EffectDef {
    EffectDef {
        id: id.into(),
        version: 1,
        kind: EffectKind::Effect,
        inputs: inputs
            .iter()
            .map(|name| crate::InputSpec {
                name: (*name).into(),
            })
            .collect(),
        params: Vec::new(),
        resources: Vec::new(),
        wgsl_body: wgsl_body.into(),
        time_scale: None,
        tier_min: CapabilityTier::TierB,
        license: None,
        description: None,
    }
}

/// Draws `effect` over a white 2x2 source with `inputs` of the given sizes and pixels.
fn draw_with_inputs(
    renderer: &Renderer,
    effect: &crate::EffectId,
    inputs: &[(&str, RenderSize, &[u8])],
) -> Result<Vec<u8>, GraphError> {
    let size = RenderSize::new(2, 2).expect("size");
    let source = rgba_texture(renderer, [255; 4]);
    let source_view = source.create_view(&wgpu::TextureViewDescriptor::default());
    let textures: Vec<wgpu::Texture> = inputs
        .iter()
        .map(|(_, size, pixels)| rgba_image_texture(renderer, *size, pixels))
        .collect();
    let views: Vec<wgpu::TextureView> = textures
        .iter()
        .map(|texture| texture.create_view(&wgpu::TextureViewDescriptor::default()))
        .collect();
    let mut graph = RenderGraph::new(size);
    let source = graph.add_source(SourceView::from_wgpu(&source_view));
    let mut named = crate::EffectInputs::new();
    for ((name, _, _), view) in inputs.iter().zip(&views) {
        named.insert(*name, graph.add_source(SourceView::from_wgpu(view)));
    }
    let output = graph.add_effect_with_inputs(
        effect.clone(),
        source,
        named,
        EffectParams::new(),
        crate::EffectResources::new(),
        EffectRuntime::default(),
    )?;
    graph.set_output(output)?;
    let result = renderer.execute_graph(&graph)?;
    Ok(read_rgba8(renderer, &result))
}

const ONE: RenderSize = RenderSize {
    width: 1,
    height: 1,
};

#[test]
fn an_effect_samples_its_named_inputs_by_name() {
    // Declared `b` then `a`: each binds by name, not position.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let id = pollster::block_on(renderer.register_effect(effect_with_inputs(
        "test.two-inputs",
        &["b", "a"],
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return vec4f(sample_a(uv).r, src.g * 0.6, sample_b(uv).b, 1.0); }",
    )))
    .expect("an effect with named inputs registers");
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let pixels = draw_with_inputs(
        &renderer,
        &id,
        &[("b", ONE, &[0, 0, 255, 255]), ("a", ONE, &[255, 0, 0, 255])],
    )
    .expect("the effect draws");
    assert!(pollster::block_on(scope.pop()).is_none());
    assert_rgb_close(&pixels, &[[255, 153, 255]; 4], "named inputs");
}

#[test]
fn size_of_a_named_input_is_the_bound_textures() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let id = pollster::block_on(renderer.register_effect(effect_with_inputs(
        "test.input-size",
        &["x"],
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return vec4f(size_x() / 255.0, 0.0, 1.0); }",
    )))
    .expect("registers");
    let wide = RenderSize::new(3, 1).expect("size");
    let pixels = draw_with_inputs(&renderer, &id, &[("x", wide, &[255; 12])]).expect("draws");
    assert_rgb_close(&pixels, &[[3, 1, 0]; 4], "size_x");
}

#[test]
fn a_declared_input_left_unbound_fails_the_pass() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let id = pollster::block_on(renderer.register_effect(effect_with_inputs(
        "test.needs-map",
        &["map"],
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return sample_map(uv); }",
    )))
    .expect("registers");
    assert_eq!(
        draw_with_inputs(&renderer, &id, &[]).err(),
        Some(GraphError::Render(RenderError::MissingEffectInput))
    );
}

#[test]
fn an_undeclared_input_fails_the_pass() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let id = pollster::block_on(renderer.register_effect(effect_with_inputs(
        "test.needs-map",
        &["map"],
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return sample_map(uv); }",
    )))
    .expect("registers");
    let white: &[u8] = &[255; 4];
    assert_eq!(
        draw_with_inputs(&renderer, &id, &[("map", ONE, white), ("mask", ONE, white)]).err(),
        Some(GraphError::Render(RenderError::InvalidEffectParams))
    );
}

#[test]
fn an_effect_past_the_devices_texture_budget_is_refused_at_compilation() {
    // WebGL2 limits allow 16 sampled textures per stage, two for the source pair; eight resources
    // and six inputs fill it, and a seventh input is refused before reaching the device.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    assert_eq!(renderer.limits().max_sampled_textures_per_shader_stage, 16);
    let budget = |inputs: usize| EffectDef {
        resources: (0..8)
            .map(|index| crate::ResourceSpec {
                name: format!("lut{index}"),
                kind: crate::EffectResourceKind::Lut3d,
            })
            .collect(),
        ..effect_with_inputs(
            &format!("test.budget-{inputs}"),
            &(0..inputs)
                .map(|index| format!("in{index}"))
                .collect::<Vec<_>>()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            "fn effect(uv: vec2f, src: vec4f) -> vec4f { return sample_in0(uv) * vec4f(sample_lut0(src.rgb), 1.0); }",
        )
    };
    let Err(refused) = renderer.compile_effect(budget(7)) else {
        panic!("seventeen textures are refused");
    };
    let message = &refused.messages[0].message;
    assert!(
        message.contains("17 textures") && message.contains("16 per shader stage"),
        "{message}"
    );
    let id =
        pollster::block_on(renderer.register_effect(budget(6))).expect("sixteen textures register");
    let identity = crate::Lut3dData::from_cube(
        "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
    )
    .expect("identity LUT parses");
    for index in 0..8 {
        renderer
            .register_lut3d(format!("identity{index}"), &identity)
            .expect("LUT uploads");
    }
    let size = RenderSize::new(2, 2).expect("size");
    let source = rgba_texture(&renderer, [255; 4]);
    let source_view = source.create_view(&wgpu::TextureViewDescriptor::default());
    let map = rgba_texture(&renderer, [153, 51, 204, 255]);
    let map_view = map.create_view(&wgpu::TextureViewDescriptor::default());
    let mut graph = RenderGraph::new(size);
    let source = graph.add_source(SourceView::from_wgpu(&source_view));
    let map = graph.add_source(SourceView::from_wgpu(&map_view));
    let mut inputs = crate::EffectInputs::new();
    for index in 0..6 {
        inputs.insert(format!("in{index}"), map);
    }
    let resources = (0..8).fold(crate::EffectResources::new(), |resources, index| {
        resources.with(format!("lut{index}"), format!("identity{index}"))
    });
    let output = graph
        .add_effect_with_inputs(
            id,
            source,
            inputs,
            EffectParams::new(),
            resources,
            EffectRuntime::default(),
        )
        .expect("earlier nodes");
    graph.set_output(output).expect("known output");
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let result = renderer.execute_graph(&graph).expect("draws");
    let pixels = read_rgba8(&renderer, &result);
    assert!(pollster::block_on(scope.pop()).is_none());
    assert_rgb_close(&pixels, &[[153, 51, 204]; 4], "a full binding budget");
}

#[test]
fn the_built_ins_leave_the_host_its_whole_share_of_the_registry() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    let builtins = renderer.register_builtins().expect("built-ins register");
    assert!(builtins.len() > 40, "{}", builtins.len());
    let host = |index: usize| EffectDef {
        id: format!("test.host-{index}"),
        version: 1,
        kind: EffectKind::Effect,
        inputs: Vec::new(),
        params: Vec::new(),
        resources: Vec::new(),
        wgsl_body: "fn effect(_uv: vec2f, src: vec4f) -> vec4f { return src; }".into(),
        time_scale: None,
        tier_min: CapabilityTier::TierB,
        license: None,
        description: None,
    };
    for index in 0..256 {
        pollster::block_on(renderer.register_effect(host(index)))
            .unwrap_or_else(|error| panic!("host effect {index}: {error:?}"));
    }
    let error = pollster::block_on(renderer.register_effect(host(256)))
        .expect_err("the host's share is full");
    assert!(format!("{error:?}").contains("full"), "{error:?}");
}

#[test]
fn sharpen_and_film_grain_are_sized_in_project_pixels() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins register");
    let run = |id: &str, size: RenderSize, pixels: &[u8], params: &EffectParams, scale| {
        let source = rgba_image_texture(&renderer, size, pixels);
        let view = source.create_view(&wgpu::TextureViewDescriptor::default());
        let target = renderer
            .render_effect(
                &crate::EffectId::new(id.to_owned(), 1),
                &view,
                None,
                size,
                params,
                EffectRuntime {
                    scale,
                    ..EffectRuntime::default()
                },
            )
            .expect("draws");
        read_rgba8(&renderer, &target)
    };
    // The project picture at full and at half scale.
    let mut sharpened = Vec::new();
    for (width, height, scale) in [(256_u32, 16_u32, 1.0), (128, 8, 0.5)] {
        let size = RenderSize::new(width, height).expect("size");
        let grey = [128, 128, 128, 255].repeat((width * height) as usize);
        let params = EffectParams::new()
            .with("amount", ParamValue::Float(1.0))
            .with("size", ParamValue::Float(4.0));
        let grain = run("alpha2.effect.film-grain", size, &grey, &params, scale);
        let row = grain[..(width * 4) as usize].chunks(4).collect::<Vec<_>>();
        let cells = 1 + row.windows(2).filter(|pair| pair[0] != pair[1]).count();
        assert_eq!(cells, 64, "{width} wide at scale {scale}");
        // A vertical edge halfway: the sharpening halo is a fixed share of the width.
        let edge = (0..height)
            .flat_map(|_| {
                (0..width).flat_map(|x| {
                    if x < width / 2 {
                        [64, 64, 64, 255]
                    } else {
                        [192, 192, 192, 255]
                    }
                })
            })
            .collect::<Vec<_>>();
        let amount = |value| EffectParams::new().with("amount", ParamValue::Float(value));
        let plain = run("alpha2.effect.sharpen", size, &edge, &amount(0.0), scale);
        let sharp = run("alpha2.effect.sharpen", size, &edge, &amount(2.0), scale);
        assert_ne!(plain, sharp);
        sharpened.push(
            sharp[..(width * 4) as usize]
                .chunks(4)
                .map(|pixel| pixel[0])
                .collect::<Vec<_>>(),
        );
    }
    // Half scale draws the halo the full picture shows, two columns averaged into one.
    let halved = sharpened[0]
        .chunks(2)
        .map(|pair| (u16::from(pair[0]) + u16::from(pair[1])).div_ceil(2))
        .collect::<Vec<_>>();
    for (column, (half, halved)) in sharpened[1].iter().zip(&halved).enumerate() {
        assert!(
            u16::from(*half).abs_diff(*halved) <= 1,
            "column {column}: half scale draws {half}, the full picture halved {halved}"
        );
    }
}
