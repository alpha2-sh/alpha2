use super::*;

pub(super) struct TestPaint {
    kind: u32,
    a: [f32; 2],
    b: [f32; 2],
    spread: u32,
    stops: Vec<(f32, [f32; 4])>,
}

impl TestPaint {
    pub(super) fn gradient(
        kind: u32,
        a: [f32; 2],
        b: [f32; 2],
        spread: u32,
        stops: &[(f32, [f32; 4])],
    ) -> Self {
        Self {
            kind,
            a,
            b,
            spread,
            stops: stops.to_vec(),
        }
    }
}

fn with_paint(
    mut params: EffectParams<'static>,
    prefix: &str,
    paint: &TestPaint,
) -> EffectParams<'static> {
    let name = |field: &str| format!("{prefix}_{field}");
    let mut offsets = [0.0_f32; 8];
    for (index, (offset, color)) in paint.stops.iter().enumerate() {
        offsets[index] = *offset;
        params = params.with(name(&format!("c{index}")), ParamValue::Color(*color));
    }
    #[allow(clippy::cast_precision_loss)]
    let count = paint.stops.len() as f32;
    params
        .with(name("kind"), ParamValue::Enum(paint.kind))
        .with(name("a"), ParamValue::Vec2(paint.a))
        .with(name("b"), ParamValue::Vec2(paint.b))
        .with(name("spread"), ParamValue::Enum(paint.spread))
        .with(name("count"), ParamValue::Float(count))
        .with(
            name("offsets0"),
            ParamValue::Vec4([offsets[0], offsets[1], offsets[2], offsets[3]]),
        )
        .with(
            name("offsets1"),
            ParamValue::Vec4([offsets[4], offsets[5], offsets[6], offsets[7]]),
        )
}

pub(super) fn generated(renderer: &Renderer, size: RenderSize, paint: &TestPaint) -> Vec<u8> {
    let params = with_paint(EffectParams::new(), "fill", paint);
    let output = renderer
        .render_generator(
            &crate::EffectId::new(crate::GENERATOR_EFFECT_ID.to_owned(), 1),
            size,
            &params,
            EffectRuntime::default(),
        )
        .expect("the generator renders");
    read_rgba8(renderer, &output)
}

pub(super) fn generator_renderer() -> Renderer {
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(crate::generator_definition()))
        .expect("the generator compiles");
    renderer
}

fn srgb_to_linear(value: f64) -> f64 {
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f64) -> f64 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// A straight sRGB stop color, premultiplied in linear light.
fn premultiplied_linear(color: [f32; 4]) -> [f64; 4] {
    let alpha = f64::from(color[3]);
    [
        srgb_to_linear(f64::from(color[0])) * alpha,
        srgb_to_linear(f64::from(color[1])) * alpha,
        srgb_to_linear(f64::from(color[2])) * alpha,
        alpha,
    ]
}

/// Reference gradient: premultiplied linear interpolation, stored premultiplied sRGB.
fn reference_gradient(stops: &[(f32, [f32; 4])], t: f64) -> [f64; 4] {
    let color = if t <= f64::from(stops[0].0) {
        premultiplied_linear(stops[0].1)
    } else {
        stops
            .windows(2)
            .find(|pair| t <= f64::from(pair[1].0))
            .map_or_else(
                || premultiplied_linear(stops[stops.len() - 1].1),
                |pair| {
                    let (from, to) = (f64::from(pair[0].0), f64::from(pair[1].0));
                    let f = (t - from) / (to - from);
                    let (a, b) = (
                        premultiplied_linear(pair[0].1),
                        premultiplied_linear(pair[1].1),
                    );
                    std::array::from_fn(|channel| a[channel] + (b[channel] - a[channel]) * f)
                },
            )
    };
    if color[3] <= 0.0 {
        return [0.0; 4];
    }
    let store = |channel: f64| linear_to_srgb((channel / color[3]).clamp(0.0, 1.0)) * color[3];
    [store(color[0]), store(color[1]), store(color[2]), color[3]]
}

fn assert_near(actual: &[u8], expected: [f64; 4], context: &str) {
    for channel in 0..4 {
        let want = expected[channel] * 255.0;
        assert!(
            (f64::from(actual[channel]) - want).abs() <= 1.0,
            "{context}: {actual:?} against {:?}",
            expected.map(|value| value * 255.0)
        );
    }
}

#[test]
fn gradients_interpolate_premultiplied_in_linear_light_and_spread_as_asked() {
    let _lock = gpu_test_lock();
    let renderer = generator_renderer();
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let size = RenderSize::new(64, 4).expect("size");
    // Opaque red to transparent blue: premultiplied, the middle is half-transparent red, never
    // purple.
    let stops = [
        (0.0, [1.0, 0.0, 0.0, 1.0]),
        (0.5, [0.0, 0.0, 1.0, 0.0]),
        (1.0, [1.0, 1.0, 1.0, 1.0]),
    ];
    for spread in 0..3 {
        let paint = TestPaint::gradient(2, [0.25, 0.5], [0.75, 0.5], spread, &stops);
        let pixels = generated(&renderer, size, &paint);
        for x in 0..64_usize {
            #[allow(clippy::cast_precision_loss)]
            let u = (x as f64 + 0.5) / 64.0;
            let t = (u - 0.25) / 0.5;
            let t = match spread {
                0 => t.clamp(0.0, 1.0),
                1 => t - t.floor(),
                _ => {
                    let m = t - 2.0 * (t * 0.5).floor();
                    if m > 1.0 { 2.0 - m } else { m }
                }
            };
            assert_near(
                &pixels[x * 4..x * 4 + 4],
                reference_gradient(&stops, t),
                &format!("spread {spread} at x {x}"),
            );
        }
    }
    assert!(pollster::block_on(scope.pop()).is_none());
}

#[test]
fn radial_and_conic_gradients_are_circular_and_turn_clockwise_from_up() {
    let _lock = gpu_test_lock();
    let renderer = generator_renderer();
    // The circle is round in pixels, its radius a fraction of the shorter side.
    let size = RenderSize::new(96, 48).expect("size");
    let at =
        |pixels: &[u8], x: usize, y: usize| pixels[(y * 96 + x) * 4..(y * 96 + x) * 4 + 4].to_vec();
    let black_to_white = [(0.0, [0.0, 0.0, 0.0, 1.0]), (1.0, [1.0, 1.0, 1.0, 1.0])];
    let radial = TestPaint::gradient(3, [0.5, 0.5], [0.5, 0.0], 0, &black_to_white);
    let pixels = generated(&renderer, size, &radial);
    // Pixel (x, 24) is |x + 0.5 - 48| px from the centre of a 24-px radius, same both ways.
    for (x, y) in [(60, 24), (48, 36), (36, 24), (70, 24), (90, 24)] {
        #[allow(clippy::cast_precision_loss)]
        let distance = ((x as f64 + 0.5 - 48.0).powi(2) + (y as f64 + 0.5 - 24.0).powi(2)).sqrt();
        assert_near(
            &at(&pixels, x, y),
            reference_gradient(&black_to_white, (distance / 24.0).min(1.0)),
            &format!("radial at ({x}, {y})"),
        );
    }

    // Red at 0, green a quarter turn on, blue half, white three quarters.
    let quarters = [
        (0.0, [1.0, 0.0, 0.0, 1.0]),
        (0.25, [0.0, 1.0, 0.0, 1.0]),
        (0.5, [0.0, 0.0, 1.0, 1.0]),
        (0.75, [1.0, 1.0, 1.0, 1.0]),
        (1.0, [1.0, 1.0, 1.0, 1.0]),
    ];
    let conic = TestPaint::gradient(4, [0.5, 0.5], [0.0, 0.0], 0, &quarters);
    let pixels = generated(&renderer, size, &conic);
    // Every pixel against the reference, away from the centre and the seam at straight up where
    // neighbours jump from last stop to first.
    for y in 0..48_usize {
        for x in 0..96_usize {
            #[allow(clippy::cast_precision_loss)]
            let (dx, dy) = (x as f64 + 0.5 - 48.0, y as f64 + 0.5 - 24.0);
            let turn = dx.atan2(-dy) / std::f64::consts::TAU;
            let t = turn - turn.floor();
            if dx.hypot(dy) < 3.0 || !(0.01..=0.99).contains(&t) {
                continue;
            }
            let pixel = at(&pixels, x, y);
            let want = reference_gradient(&quarters, t).map(|value| value * 255.0);
            assert!(
                (0..4).all(|channel| (f64::from(pixel[channel]) - want[channel]).abs() <= 2.0),
                "conic at ({x}, {y}), t {t}: {pixel:?} against {want:?}"
            );
        }
    }
    // A quarter turn of offset moves the colors a quarter turn clockwise.
    let turned = TestPaint::gradient(
        4,
        [0.5, 0.5],
        [std::f32::consts::FRAC_PI_2, 0.0],
        0,
        &quarters,
    );
    let pixels = generated(&renderer, size, &turned);
    let turn = 45.5_f64.atan2(-0.5) / std::f64::consts::TAU - 0.25;
    assert_near(
        &at(&pixels, 93, 24),
        reference_gradient(&quarters, turn),
        "a quarter turn on, right is where up was",
    );
}

#[test]
fn generated_pictures_match_their_golden() {
    let _lock = gpu_test_lock();
    let renderer = generator_renderer();
    let tile = RenderSize::new(48, 48).expect("size");
    let tiles = [
        generated(
            &renderer,
            tile,
            &TestPaint::gradient(2, [0.2, 0.2], [0.6, 0.7], 2, &SPECTRUM),
        ),
        generated(
            &renderer,
            tile,
            &TestPaint::gradient(3, [0.4, 0.6], [0.25, 0.0], 1, &SPECTRUM),
        ),
        generated(
            &renderer,
            tile,
            &TestPaint::gradient(4, [0.5, 0.5], [0.3, 0.0], 0, &SPECTRUM),
        ),
    ];
    let size = RenderSize::new(48 * 3, 48).expect("size");
    let mut pixels = Vec::with_capacity(48 * 3 * 48 * 4);
    for y in 0..48 {
        for tile in &tiles {
            pixels.extend_from_slice(&tile[y * 48 * 4..(y + 1) * 48 * 4]);
        }
    }
    assert_rgba8_golden("generated_sources", size, &pixels, 2);
}

pub(super) const SPECTRUM: [(f32, [f32; 4]); 4] = [
    (0.0, [0.95, 0.2, 0.2, 1.0]),
    (0.4, [0.95, 0.85, 0.2, 1.0]),
    (0.7, [0.2, 0.7, 0.95, 0.6]),
    (1.0, [0.5, 0.2, 0.9, 1.0]),
];

fn builtin_generator(name: &str) -> crate::EffectId {
    crate::EffectId::new(format!("alpha2.generator.{name}"), 1)
}

fn builtin_generators_renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins compile");
    renderer
}

fn drawn(
    renderer: &Renderer,
    name: &str,
    size: RenderSize,
    params: &EffectParams,
    runtime: EffectRuntime,
) -> Vec<u8> {
    let output = renderer
        .render_generator(&builtin_generator(name), size, params, runtime)
        .expect("the generator renders");
    read_rgba8(renderer, &output)
}

fn contact_sheet_generators() -> Vec<(&'static str, EffectParams<'static>)> {
    vec![
        ("fractal-noise", EffectParams::new()),
        (
            "fractal-noise",
            EffectParams::new()
                .with("kind", ParamValue::Enum(1))
                .with("scale", ParamValue::Float(4.0))
                .with("stretch", ParamValue::Vec2([2.0, 1.0]))
                .with("rotation", ParamValue::Float(25.0))
                .with("complexity", ParamValue::Float(5.5))
                .with("evolution", ParamValue::Float(130.0))
                .with("contrast", ParamValue::Float(1.5))
                .with("seed", ParamValue::Float(9.0)),
        ),
        ("cellular-noise", EffectParams::new()),
        (
            "cellular-noise",
            EffectParams::new()
                .with("kind", ParamValue::Enum(1))
                .with("scale", ParamValue::Float(5.0))
                .with("jitter", ParamValue::Float(0.8))
                .with("rotation", ParamValue::Float(-20.0))
                .with("evolution", ParamValue::Float(200.0)),
        ),
        (
            "cellular-noise",
            EffectParams::new()
                .with("kind", ParamValue::Enum(2))
                .with("scale", ParamValue::Float(6.0))
                .with("offset", ParamValue::Vec2([0.1, 0.2]))
                .with("invert", ParamValue::Bool(true)),
        ),
        ("checkerboard", EffectParams::new()),
        (
            "checkerboard",
            EffectParams::new()
                .with("size", ParamValue::Float(0.2))
                .with("color_a", ParamValue::Color([0.9, 0.3, 0.1, 0.8]))
                .with("color_b", ParamValue::Color([0.1, 0.2, 0.7, 0.3]))
                .with("offset", ParamValue::Vec2([0.1, 0.05]))
                .with("rotation", ParamValue::Float(30.0)),
        ),
        ("grid", EffectParams::new()),
        (
            "grid",
            EffectParams::new()
                .with("size", ParamValue::Float(0.3))
                .with("line_width", ParamValue::Float(0.04))
                .with("color", ParamValue::Color([0.2, 0.8, 1.0, 0.7]))
                .with("background", ParamValue::Color([0.4, 0.1, 0.3, 0.6]))
                .with("offset", ParamValue::Vec2([0.05, -0.1]))
                .with("rotation", ParamValue::Float(-15.0)),
        ),
        ("radial-lines", EffectParams::new()),
        (
            "radial-lines",
            EffectParams::new()
                .with("center", ParamValue::Vec2([0.3, 0.6]))
                .with("count", ParamValue::Float(20.0))
                .with("inner_radius", ParamValue::Float(0.1))
                .with("length_jitter", ParamValue::Float(0.4))
                .with("thickness", ParamValue::Float(0.6))
                .with("density", ParamValue::Float(0.8))
                .with("color", ParamValue::Color([1.0, 0.6, 0.2, 0.8]))
                .with("rotation", ParamValue::Float(12.0))
                .with("evolution", ParamValue::Float(720.0))
                .with("seed", ParamValue::Float(5.0)),
        ),
    ]
}

#[test]
fn no_builtin_generator_reads_the_time() {
    let _lock = gpu_test_lock();
    let renderer = builtin_generators_renderer();
    let size = RenderSize::new(32, 16).expect("size");
    for definition in crate::builtin_generator_definitions() {
        assert!(
            !crate::registry::body_reads_time(&definition.wgsl_body),
            "{}",
            definition.id
        );
        assert!(
            !renderer.effect_reads_time(&crate::EffectId::new(definition.id.clone(), 1)),
            "{}",
            definition.id
        );
    }
    for (name, params) in contact_sheet_generators() {
        let at = |ticks: i64| {
            drawn(
                &renderer,
                name,
                size,
                &params,
                EffectRuntime {
                    time: alpha2_time::MediaTime::from_ticks(ticks),
                    ..EffectRuntime::default()
                },
            )
        };
        assert_eq!(at(870_000), at(0), "{name}");
    }
}

#[test]
fn a_generator_is_the_same_picture_at_half_the_render_size() {
    let _lock = gpu_test_lock();
    let renderer = builtin_generators_renderer();
    let full = RenderSize::new(192, 128).expect("size");
    let half = RenderSize::new(96, 64).expect("size");
    let cases = [
        (
            "fractal-noise",
            EffectParams::new()
                .with("scale", ParamValue::Float(2.0))
                .with("complexity", ParamValue::Float(2.0))
                .with("rotation", ParamValue::Float(20.0)),
        ),
        (
            "cellular-noise",
            EffectParams::new()
                .with("scale", ParamValue::Float(2.0))
                .with("offset", ParamValue::Vec2([0.1, 0.0])),
        ),
        (
            "checkerboard",
            EffectParams::new()
                .with("size", ParamValue::Float(0.23))
                .with("offset", ParamValue::Vec2([0.07, 0.11]))
                .with("color_a", ParamValue::Color([0.9, 0.9, 0.9, 1.0]))
                .with("color_b", ParamValue::Color([0.2, 0.2, 0.2, 1.0])),
        ),
        (
            "grid",
            EffectParams::new()
                .with("size", ParamValue::Float(0.3))
                .with("line_width", ParamValue::Float(0.05))
                .with("offset", ParamValue::Vec2([0.07, 0.11]))
                .with("color", ParamValue::Color([0.9, 0.9, 0.9, 1.0]))
                .with("background", ParamValue::Color([0.2, 0.2, 0.2, 1.0])),
        ),
        (
            "radial-lines",
            EffectParams::new()
                .with("count", ParamValue::Float(12.0))
                .with("thickness", ParamValue::Float(0.5))
                .with("density", ParamValue::Float(1.0)),
        ),
    ];
    for (name, params) in cases {
        let at = |size: RenderSize, scale: f32| {
            drawn(
                &renderer,
                name,
                size,
                &params,
                EffectRuntime {
                    scale,
                    ..EffectRuntime::default()
                },
            )
        };
        let large = at(full, 1.0);
        let averaged = (0..half.height)
            .flat_map(|y| (0..half.width).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let large = &large;
                (0..4).map(move |channel| {
                    let sample = |dx: u32, dy: u32| {
                        let index = ((y * 2 + dy) * full.width + x * 2 + dx) as usize * 4 + channel;
                        u32::from(large[index])
                    };
                    let sum = sample(0, 0) + sample(1, 0) + sample(0, 1) + sample(1, 1);
                    u8::try_from((sum + 2) / 4).expect("a mean of bytes")
                })
            })
            .collect::<Vec<_>>();
        super::cpu_parity::assert_close(
            &format!("generator-{name}-half-size"),
            half,
            super::cpu_parity::Tolerance::Edges,
            &averaged,
            &at(half, 0.5),
        );
    }
}

#[test]
fn every_builtin_generator_draws_its_reviewed_picture() {
    let _lock = gpu_test_lock();
    let renderer = builtin_generators_renderer();
    let tile = RenderSize::new(64, 48).expect("size");
    let generators = contact_sheet_generators();
    for definition in crate::builtin_generator_definitions() {
        assert!(
            generators
                .iter()
                .any(|(name, _)| builtin_generator(name).as_str() == definition.id),
            "{} is missing from the contact sheet",
            definition.id
        );
    }
    let tiles = generators
        .iter()
        .map(|(name, params)| drawn(&renderer, name, tile, params, EffectRuntime::default()))
        .collect::<Vec<_>>();
    let row_bytes = tile.width as usize * 4;
    let mut sheet = Vec::with_capacity(row_bytes * tiles.len() * tile.height as usize);
    for row in 0..tile.height as usize {
        for pixels in &tiles {
            sheet.extend_from_slice(&pixels[row * row_bytes..(row + 1) * row_bytes]);
        }
    }
    let labels = [
        "fractal-noise",
        "fractal-noise-turbulent",
        "cellular-noise",
        "cellular-noise-edges",
        "cellular-noise-cells",
        "checkerboard",
        "checkerboard-turned",
        "grid",
        "grid-turned",
        "radial-lines",
        "radial-lines-dense",
    ];
    assert_eq!(labels.len(), generators.len());
    assert_rgba8_golden_tiles(
        &[alpha2_golden_support::Variant::everywhere(
            "builtin_generators",
        )],
        RenderSize::new(
            tile.width * u32::try_from(tiles.len()).expect("a few tiles"),
            tile.height,
        )
        .expect("size"),
        &labels,
        &sheet,
        2,
    );
}
