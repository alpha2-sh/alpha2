//! CPU generator kernels against the GPU shaders, and what the generators' parameters mean.

use super::cpu_effects::{Params, float, params, size};
use super::cpu_parity::{Parity, Tolerance};
use crate::{CpuRenderer, EffectId, EffectRuntime, ParamValue, RenderGraph, RenderSize};

fn generator(name: &str) -> EffectId {
    EffectId::new(format!("alpha2.generator.{name}"), 1)
}

fn vec2(value: [f32; 2]) -> ParamValue {
    ParamValue::Vec2(value)
}

fn check_generator(name: &str, cases: &[(Params, Tolerance)]) {
    let parity = Parity::new();
    for (index, (values, tolerance)) in cases.iter().enumerate() {
        parity.check(
            &format!("generator-{name}-{index}"),
            size(),
            *tolerance,
            |graph, _| {
                Ok(graph.add_generator(generator(name), params(values), EffectRuntime::default()))
            },
        );
    }
}

fn drawn(name: &str, size: RenderSize, values: &Params) -> Vec<u8> {
    let renderer = CpuRenderer::new(1);
    let mut graph = RenderGraph::new(size);
    let output = graph.add_generator(generator(name), params(values), EffectRuntime::default());
    graph.set_output(output).expect("output");
    renderer.execute_graph(&graph).expect("draws").read_rgba8()
}

fn pixel(pixels: &[u8], size: RenderSize, x: u32, y: u32) -> [u8; 4] {
    let start = (y * size.width + x) as usize * 4;
    [
        pixels[start],
        pixels[start + 1],
        pixels[start + 2],
        pixels[start + 3],
    ]
}

#[test]
fn fractal_noise_matches() {
    let only = |name: &'static str, value: f32| vec![(name, float(value))];
    check_generator(
        "fractal-noise",
        &[
            (Vec::new(), Tolerance::Close),
            (
                vec![
                    ("kind", ParamValue::Enum(1)),
                    ("scale", float(3.0)),
                    ("stretch", vec2([2.0, 0.5])),
                    ("rotation", float(30.0)),
                    ("offset", vec2([0.25, -0.1])),
                    ("complexity", float(5.5)),
                    ("sub_influence", float(0.7)),
                    ("sub_scaling", float(0.4)),
                    ("evolution", float(123.4)),
                    ("contrast", float(1.6)),
                    ("brightness", float(-0.1)),
                    ("seed", float(7.0)),
                ],
                Tolerance::Close,
            ),
            (only("scale", 0.5), Tolerance::Close),
            (only("scale", 256.0), Tolerance::Close),
            (only("complexity", 1.0), Tolerance::Close),
            (
                vec![("complexity", float(8.0)), ("sub_scaling", float(0.25))],
                Tolerance::Close,
            ),
            (
                vec![("complexity", float(8.0)), ("sub_influence", float(1.0))],
                Tolerance::Close,
            ),
            (only("sub_influence", 0.0), Tolerance::Close),
            (
                vec![("sub_scaling", float(1.0)), ("stretch", vec2([0.05, 20.0]))],
                Tolerance::Close,
            ),
            (only("evolution", -7777.7), Tolerance::Close),
            (only("evolution", 360_000.0), Tolerance::Close),
            (only("rotation", -3600.0), Tolerance::Close),
            (
                vec![("contrast", float(10.0)), ("brightness", float(0.3))],
                Tolerance::Close,
            ),
            (
                vec![("contrast", float(0.0)), ("brightness", float(-0.3))],
                Tolerance::Close,
            ),
            (only("seed", 65535.0), Tolerance::Close),
        ],
    );
}

#[test]
fn cellular_noise_matches() {
    let kind = |kind: u32, mut rest: Params| {
        rest.push(("kind", ParamValue::Enum(kind)));
        rest
    };
    let placed = || {
        vec![
            ("scale", float(5.0)),
            ("jitter", float(0.6)),
            ("rotation", float(-40.0)),
            ("offset", vec2([0.3, 0.2])),
            ("evolution", float(77.0)),
            ("seed", float(3.0)),
        ]
    };
    check_generator(
        "cellular-noise",
        &[
            (Vec::new(), Tolerance::Close),
            (kind(0, placed()), Tolerance::Close),
            (kind(1, Vec::new()), Tolerance::Close),
            (kind(1, placed()), Tolerance::Close),
            (kind(2, Vec::new()), Tolerance::Steps),
            (
                kind(2, {
                    let mut values = placed();
                    values.push(("invert", ParamValue::Bool(true)));
                    values
                }),
                Tolerance::Steps,
            ),
            (kind(0, vec![("jitter", float(0.0))]), Tolerance::Close),
            (kind(1, vec![("jitter", float(0.0))]), Tolerance::Close),
            (kind(2, vec![("jitter", float(0.0))]), Tolerance::Steps),
            (kind(0, vec![("scale", float(0.5))]), Tolerance::Close),
            (kind(1, vec![("scale", float(256.0))]), Tolerance::Close),
            (
                kind(0, vec![("evolution", float(360_000.0))]),
                Tolerance::Close,
            ),
            (
                kind(1, vec![("evolution", float(-12_345.6))]),
                Tolerance::Close,
            ),
            (
                kind(0, vec![("invert", ParamValue::Bool(true))]),
                Tolerance::Close,
            ),
        ],
    );
}

#[test]
fn checkerboard_matches() {
    let board = |size, rotation, offset| {
        vec![
            ("size", float(size)),
            ("rotation", float(rotation)),
            ("offset", vec2(offset)),
            ("color_a", ParamValue::Color([0.9, 0.3, 0.1, 0.8])),
            ("color_b", ParamValue::Color([0.1, 0.2, 0.7, 0.3])),
        ]
    };
    check_generator(
        "checkerboard",
        &[
            (Vec::new(), Tolerance::Edges),
            (board(0.3, 30.0, [0.1, -0.2]), Tolerance::Edges),
            (board(0.11, 45.0, [0.0, 0.0]), Tolerance::Edges),
            (board(0.2, 90.0, [0.5, 0.5]), Tolerance::Edges),
            (board(0.001, 0.0, [0.0, 0.0]), Tolerance::Edges),
            (board(1.0, -3600.0, [0.25, 0.25]), Tolerance::Edges),
            (board(0.05, 3600.0, [-3.0, 7.0]), Tolerance::Edges),
        ],
    );
}

#[test]
fn grid_matches() {
    let grid = |size, line_width, rotation, offset| {
        vec![
            ("size", float(size)),
            ("line_width", float(line_width)),
            ("rotation", float(rotation)),
            ("offset", vec2(offset)),
            ("color", ParamValue::Color([0.2, 0.8, 1.0, 0.7])),
            ("background", ParamValue::Color([0.4, 0.1, 0.3, 0.6])),
        ]
    };
    check_generator(
        "grid",
        &[
            (Vec::new(), Tolerance::Edges),
            (grid(0.25, 0.03, 20.0, [0.1, 0.05]), Tolerance::Edges),
            (grid(0.1, 0.0, 0.0, [0.0, 0.0]), Tolerance::Edges),
            (grid(0.1, 1.0, 45.0, [0.0, 0.0]), Tolerance::Edges),
            (grid(0.001, 0.0005, 0.0, [0.0, 0.0]), Tolerance::Edges),
            (grid(1.0, 0.02, -3600.0, [0.5, 0.5]), Tolerance::Edges),
            (grid(0.07, 0.01, 90.0, [-2.0, 3.0]), Tolerance::Edges),
        ],
    );
}

fn far_away(mut rest: Params) -> Params {
    rest.push(("offset", vec2([10_000.0, 10_000.0])));
    rest.push(("rotation", float(3600.0)));
    rest
}

#[test]
fn a_generator_moved_to_the_end_of_its_range_matches() {
    let turned = |mut rest: Params| {
        rest.push(("offset", vec2([-10_000.0, 9_999.999])));
        rest.push(("rotation", float(-3599.0)));
        rest
    };
    check_generator(
        "fractal-noise",
        &[
            (far_away(Vec::new()), Tolerance::Close),
            (far_away(vec![("scale", float(256.0))]), Tolerance::Close),
            (
                turned(vec![("stretch", vec2([0.05, 0.05]))]),
                Tolerance::Close,
            ),
        ],
    );
    check_generator(
        "cellular-noise",
        &[
            (far_away(Vec::new()), Tolerance::Close),
            (far_away(vec![("scale", float(256.0))]), Tolerance::Close),
            (turned(Vec::new()), Tolerance::Close),
        ],
    );
    for name in ["checkerboard", "grid"] {
        check_generator(
            name,
            &[
                (far_away(Vec::new()), Tolerance::Edges),
                (far_away(vec![("size", float(0.05))]), Tolerance::Edges),
                (turned(vec![("size", float(0.07))]), Tolerance::Edges),
            ],
        );
    }
}

#[test]
fn a_checkerboard_moved_by_whole_squares_and_turned_whole_turns_is_the_same() {
    let size = RenderSize::new(64, 32).expect("size");
    let board = |offset: [f32; 2], rotation: f32| {
        drawn(
            "checkerboard",
            size,
            &vec![
                ("size", float(0.125)),
                ("offset", vec2(offset)),
                ("rotation", float(rotation)),
            ],
        )
    };
    assert_eq!(board([10_000.0, -10_000.0], 3600.0), board([0.0, 0.0], 0.0));
}

#[test]
fn every_generator_has_a_kernel_and_is_a_project_effect() {
    use crate::EffectCatalog as _;
    let renderer = CpuRenderer::new(1);
    let unsupported = CpuRenderer::unsupported_builtins();
    let definitions = crate::builtin_generator_definitions();
    assert_eq!(definitions.len(), 5);
    for definition in definitions {
        assert!(
            renderer.project_effect_id(&definition.id, 1).is_some(),
            "{} is not a project effect",
            definition.id
        );
        assert!(
            !unsupported.iter().any(|(id, _)| *id == definition.id),
            "{} has no CPU kernel",
            definition.id
        );
    }
}

#[test]
fn a_checkerboard_has_color_a_below_and_right_of_an_origin_that_offset_moves() {
    let size = RenderSize::new(64, 32).expect("size");
    let red = ParamValue::Color([1.0, 0.0, 0.0, 1.0]);
    let blue = ParamValue::Color([0.0, 0.0, 1.0, 0.5]);
    let board = |offset: [f32; 2], rotation: f32| {
        drawn(
            "checkerboard",
            size,
            &vec![
                ("size", float(0.25)),
                ("color_a", red.clone()),
                ("color_b", blue.clone()),
                ("offset", vec2(offset)),
                ("rotation", float(rotation)),
            ],
        )
    };
    let (a, b) = ([255, 0, 0, 255], [0, 0, 128, 128]);
    let centred = board([0.0, 0.0], 0.0);
    assert_eq!(pixel(&centred, size, 35, 19), a);
    assert_eq!(pixel(&centred, size, 28, 19), b);
    assert_eq!(pixel(&centred, size, 28, 12), a);
    assert_eq!(pixel(&centred, size, 35, 12), b);
    assert_eq!(pixel(&centred, size, 43, 19), b, "a square is 8 pixels");
    let moved = board([0.25, 0.0], 0.0);
    assert_eq!(pixel(&moved, size, 43, 19), a, "the pattern moves right");
    assert_eq!(pixel(&moved, size, 35, 19), b);
    let quarter = board([0.0, 0.0], 90.0);
    assert_eq!(
        pixel(&quarter, size, 28, 19),
        a,
        "a quarter turn clockwise carries the square at the right of the origin below it"
    );
    assert_eq!(pixel(&quarter, size, 35, 19), b);
}

#[test]
fn a_grid_draws_lines_of_its_width_on_the_borders_of_its_squares() {
    let size = RenderSize::new(64, 32).expect("size");
    let pixels = drawn(
        "grid",
        size,
        &vec![("size", float(0.5)), ("line_width", float(0.125))],
    );
    let (line, clear) = ([255; 4], [0; 4]);
    for x in [30, 31, 32, 33, 14, 17, 46, 49] {
        assert_eq!(pixel(&pixels, size, x, 8), line, "column {x}");
    }
    for x in [29, 34, 13, 18, 22, 40] {
        assert_eq!(pixel(&pixels, size, x, 8), clear, "column {x}");
    }
    for y in [14, 15, 16, 17, 0, 1, 30, 31] {
        assert_eq!(pixel(&pixels, size, 24, y), line, "row {y}");
    }
    let filled = drawn(
        "grid",
        size,
        &vec![
            ("size", float(0.25)),
            ("line_width", float(0.25)),
            ("color", ParamValue::Color([0.0, 1.0, 0.0, 1.0])),
        ],
    );
    assert!(
        filled
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [0, 255, 0, 255])
    );
}

#[test]
fn fractal_noise_changes_with_each_parameter_and_only_then() {
    let size = RenderSize::new(64, 32).expect("size");
    let noise = |values: &Params| drawn("fractal-noise", size, values);
    let plain = noise(&Vec::new());
    assert_eq!(plain, noise(&Vec::new()));
    assert!(
        plain
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 255 && pixel[0] == pixel[1] && pixel[1] == pixel[2])
    );
    let levels = plain
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[0])
        .collect::<std::collections::BTreeSet<_>>();
    assert!(levels.len() > 32, "{} grey levels", levels.len());
    for values in [
        vec![("kind", ParamValue::Enum(1))],
        vec![("scale", float(9.0))],
        vec![("stretch", vec2([1.5, 1.0]))],
        vec![("rotation", float(10.0))],
        vec![("offset", vec2([0.1, 0.0]))],
        vec![("complexity", float(4.5))],
        vec![("sub_influence", float(0.6))],
        vec![("sub_scaling", float(0.45))],
        vec![("evolution", float(45.0))],
        vec![("contrast", float(1.2))],
        vec![("brightness", float(0.1))],
        vec![("seed", float(1.0))],
    ] {
        assert_ne!(noise(&values), plain, "{values:?}");
    }
    let flat = noise(&vec![("contrast", float(0.0)), ("brightness", float(0.1))]);
    assert!(
        flat.as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [153, 153, 153, 255])
    );
    let one_layer = noise(&vec![("complexity", float(1.0))]);
    assert_eq!(
        noise(&vec![
            ("complexity", float(6.0)),
            ("sub_influence", float(0.0))
        ]),
        one_layer,
        "layers without influence add nothing"
    );
    let detail = |sub_scaling: f32| {
        noise(&vec![
            ("scale", float(2.0)),
            ("sub_scaling", float(sub_scaling)),
        ])
        .as_chunks::<4>()
        .0
        .windows(2)
        .map(|pair| u32::from(pair[0][0].abs_diff(pair[1][0])))
        .sum::<u32>()
    };
    assert!(
        detail(1.0) < detail(0.5) && detail(0.5) < detail(0.25),
        "the smaller each layer is against the one before, the finer the detail"
    );
}

#[test]
fn cellular_noise_draws_distances_borders_and_cells() {
    let size = RenderSize::new(64, 32).expect("size");
    let cells = |kind: u32, invert: bool| {
        drawn(
            "cellular-noise",
            size,
            &vec![
                ("kind", ParamValue::Enum(kind)),
                ("scale", float(2.0)),
                ("jitter", float(0.0)),
                ("invert", ParamValue::Bool(invert)),
            ],
        )
    };
    let grey = |pixels: &[u8], x: u32, y: u32| {
        let [red, green, blue, alpha] = pixel(pixels, size, x, y);
        assert_eq!((red, green, alpha), (blue, blue, 255));
        red
    };
    let distance = cells(0, false);
    assert!(
        grey(&distance, 40, 8) <= 12,
        "a point lies at a cell's centre"
    );
    assert!(grey(&distance, 39, 7) <= 12);
    let corner = grey(&distance, 32, 16);
    assert!((166..=172).contains(&corner), "{corner}");
    assert_eq!(
        grey(&cells(0, true), 32, 16),
        255 - corner,
        "inverted about white"
    );
    let borders = cells(1, false);
    assert!(grey(&borders, 32, 8) <= 20, "dark along a border");
    assert!(grey(&borders, 40, 8) >= 120, "light at a point");
    let flat = cells(2, false);
    let inside = grey(&flat, 36, 4);
    for (x, y) in [(40, 8), (44, 12), (34, 2), (46, 14)] {
        assert_eq!(grey(&flat, x, y), inside, "one grey per cell at {x}, {y}");
    }
    assert_ne!(grey(&flat, 24, 8), inside, "another cell, another grey");
}

fn radial_lines(values: &[(&'static str, f32)]) -> Params {
    values
        .iter()
        .map(|(name, value)| (*name, float(*value)))
        .collect()
}

#[test]
fn radial_lines_match() {
    let at = |center: [f32; 2], values: &[(&'static str, f32)]| {
        let mut values = radial_lines(values);
        values.push(("center", vec2(center)));
        values
    };
    check_generator(
        "radial-lines",
        &[
            (Vec::new(), Tolerance::Edges),
            (
                at(
                    [0.3, 0.6],
                    &[
                        ("count", 4.0),
                        ("inner_radius", 0.0),
                        ("length_jitter", 0.0),
                        ("thickness", 1.0),
                        ("density", 1.0),
                        ("rotation", 45.0),
                    ],
                ),
                Tolerance::Edges,
            ),
            (
                at(
                    [-1.0, 2.0],
                    &[
                        ("count", 256.0),
                        ("inner_radius", 2.0),
                        ("length_jitter", 1.0),
                        ("thickness", 0.0),
                        ("density", 0.0),
                    ],
                ),
                Tolerance::Exact,
            ),
            (
                at(
                    [0.5, 0.5],
                    &[
                        ("count", 96.0),
                        ("inner_radius", 0.1),
                        ("length_jitter", 0.5),
                        ("thickness", 0.6),
                        ("density", 0.8),
                        ("rotation", -3600.0),
                        ("evolution", 720.0),
                        ("seed", 65535.0),
                    ],
                ),
                Tolerance::Edges,
            ),
            (
                at(
                    [2.0, -1.0],
                    &[
                        ("count", 12.5),
                        ("inner_radius", 0.5),
                        ("thickness", 0.25),
                        ("density", 1.0),
                        ("rotation", 10.0),
                        ("evolution", -360_000.0),
                        ("seed", 3.0),
                    ],
                ),
                Tolerance::Edges,
            ),
        ],
    );
}

#[test]
fn radial_lines_converge_on_their_center_and_stop_short_of_it() {
    let size = RenderSize::new(96, 64).expect("size");
    let pixels = drawn(
        "radial-lines",
        size,
        &radial_lines(&[
            ("count", 24.0),
            ("inner_radius", 0.3),
            ("length_jitter", 0.0),
            ("thickness", 0.5),
            ("density", 1.0),
        ]),
    );
    let mut lit_outside = 0;
    for y in 0..size.height {
        for x in 0..size.width {
            let dx = f64::from(x) + 0.5 - 48.0;
            let dy = f64::from(y) + 0.5 - 32.0;
            let radius = (dx * dx + dy * dy).sqrt() / 64.0;
            let alpha = pixel(&pixels, size, x, y)[3];
            if radius < 0.3 - 1.0 / 64.0 {
                assert_eq!(alpha, 0, "inside the inner radius at ({x}, {y})");
            } else if radius > 0.45 && alpha == 255 {
                lit_outside += 1;
            }
        }
    }
    assert!(
        lit_outside > 200,
        "{lit_outside} lines pixels past the inner radius"
    );
}

#[test]
fn radial_lines_draw_the_density_share_of_their_wedges() {
    let size = RenderSize::new(128, 128).expect("size");
    let ring_share = |density: f32| {
        let pixels = drawn(
            "radial-lines",
            size,
            &radial_lines(&[
                ("count", 64.0),
                ("inner_radius", 0.0),
                ("length_jitter", 0.0),
                ("thickness", 1.0),
                ("density", density),
            ]),
        );
        let ring = (0..128_u32)
            .flat_map(|y| (0..128_u32).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let squared = (x * 2 + 1).abs_diff(128).pow(2) + (y * 2 + 1).abs_diff(128).pow(2);
                (108 * 108..=116 * 116).contains(&squared)
            })
            .map(|(x, y)| pixel(&pixels, size, x, y)[3])
            .collect::<Vec<_>>();
        ring.iter().filter(|&&alpha| alpha > 128).count() * 100 / ring.len()
    };
    assert!(ring_share(1.0) > 97, "{}", ring_share(1.0));
    assert_eq!(ring_share(0.0), 0);
    let half = ring_share(0.5);
    assert!((30..70).contains(&half), "{half}");
}

#[test]
fn radial_lines_redraw_with_each_turn_of_evolution_and_with_the_seed() {
    let size = RenderSize::new(64, 64).expect("size");
    let with = |evolution: f32, seed: f32| {
        drawn(
            "radial-lines",
            size,
            &radial_lines(&[("evolution", evolution), ("seed", seed)]),
        )
    };
    assert_eq!(with(0.0, 0.0), with(359.0, 0.0));
    assert_ne!(with(0.0, 0.0), with(360.0, 0.0));
    assert_ne!(with(-1.0, 0.0), with(0.0, 0.0));
    assert_ne!(with(0.0, 0.0), with(0.0, 1.0));
}

const OFFSET_GENERATORS: [&str; 4] = ["checkerboard", "grid", "fractal-noise", "cellular-noise"];

fn offset_params(name: &str, offset: [f32; 2]) -> Params {
    let mut values = vec![("offset", vec2(offset))];
    match name {
        "checkerboard" | "grid" => values.push(("size", float(0.001))),
        "fractal-noise" => {
            values.push(("scale", float(256.0)));
            values.push(("stretch", vec2([0.05, 0.05])));
        }
        _ => values.push(("scale", float(256.0))),
    }
    values
}

#[test]
fn generators_with_offset_refuse_values_past_the_range() {
    let size = RenderSize::new(16, 16).expect("size");
    let parity = Parity::new();
    for name in OFFSET_GENERATORS {
        for offset in [[-1.0e36, 0.0], [0.0, 10_000.5]] {
            let values = offset_params(name, offset);
            let mut graph = RenderGraph::new(size);
            let output =
                graph.add_generator(generator(name), params(&values), EffectRuntime::default());
            graph.set_output(output).expect("output");
            assert!(
                matches!(
                    parity.cpu.execute_graph(&graph),
                    Err(crate::GraphError::Render(
                        crate::RenderError::InvalidEffectParams
                    ))
                ),
                "{name} {offset:?} on the CPU"
            );
            assert!(
                matches!(
                    parity.gpu.execute_graph(&graph),
                    Err(crate::GraphError::Render(
                        crate::RenderError::InvalidEffectParams
                    ))
                ),
                "{name} {offset:?} on the GPU"
            );
        }
    }
}

#[test]
fn generators_at_the_offset_bound_draw_finite_pixels() {
    let size = RenderSize::new(16, 16).expect("size");
    for name in OFFSET_GENERATORS {
        let values = offset_params(name, [-10_000.0, 10_000.0]);
        let (non_finite, composited) = super::cpu_transitions::drawn_on_cpu(size, |graph, _, _| {
            Ok(graph.add_generator(generator(name), params(&values), EffectRuntime::default()))
        });
        assert!(
            non_finite == 0 && composited.is_ok(),
            "{name}: {non_finite} of {} stored halves not finite; composited {composited:?}",
            16 * 16 * 4
        );
    }
}
