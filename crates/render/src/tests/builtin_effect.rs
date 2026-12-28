//! Built-in effects and transitions at their defaults and edge-case values.

use super::cpu_parity::Side;
use super::*;
use crate::EffectCatalog as _;

fn builtin_renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins compile");
    renderer
}

fn solid(size: RenderSize, pixel: [u8; 4]) -> Vec<u8> {
    pixel.repeat((size.width * size.height) as usize)
}

fn assert_same_pixels(actual: &[u8], expected: &[u8], what: &str) {
    let differing: Vec<_> = actual
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.as_chunks::<4>().0)
        .enumerate()
        .filter(|(_, (a, e))| a != e)
        .collect();
    assert!(
        differing.is_empty(),
        "{what}: {} of {} pixels differ, first {:?}",
        differing.len(),
        actual.len() / 4,
        differing.first()
    );
}

fn render_builtin_effect(
    renderer: &Renderer,
    id: &str,
    size: RenderSize,
    pixels: &[u8],
    params: &EffectParams,
) -> Vec<u8> {
    let source = rgba_image_texture(renderer, size, pixels);
    let target = renderer
        .render_effect(
            &crate::EffectId::new(id.into(), 1),
            &source.create_view(&wgpu::TextureViewDescriptor::default()),
            None,
            size,
            params,
            EffectRuntime {
                #[allow(clippy::cast_precision_loss)]
                ratio: size.width as f32 / size.height as f32,
                ..EffectRuntime::default()
            },
        )
        .expect("the effect renders");
    read_rgba8(renderer, &target)
}

fn column_alpha(pixels: &[u8], size: RenderSize, x: u32) -> Vec<u8> {
    (0..size.height)
        .map(|y| pixels[((y * size.width + x) * 4 + 3) as usize])
        .collect()
}

fn row_alpha(pixels: &[u8], size: RenderSize, y: u32) -> Vec<u8> {
    (0..size.width)
        .map(|x| pixels[((y * size.width + x) * 4 + 3) as usize])
        .collect()
}

fn render_builtin_transition(
    renderer: &Renderer,
    id: &str,
    size: RenderSize,
    (from, to): (&[u8], &[u8]),
    params: &EffectParams,
    progress: f32,
) -> RenderedTexture {
    let from = rgba_image_texture(renderer, size, from);
    let to = rgba_image_texture(renderer, size, to);
    renderer
        .render_effect(
            &crate::EffectId::new(id.into(), 1),
            &from.create_view(&wgpu::TextureViewDescriptor::default()),
            Some(&to.create_view(&wgpu::TextureViewDescriptor::default())),
            size,
            params,
            EffectRuntime {
                progress,
                #[allow(clippy::cast_precision_loss)]
                ratio: size.width as f32 / size.height as f32,
                ..EffectRuntime::default()
            },
        )
        .expect("the transition renders")
}

#[test]
fn directional_without_a_direction_slides_like_its_default() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(16, 16).expect("non-zero size");
    let red = solid(size, [255, 0, 0, 255]);
    let blue = solid(size, [0, 0, 255, 255]);
    let render = |direction: [f32; 2]| {
        let out = render_builtin_transition(
            &renderer,
            "alpha2.transition.directional",
            size,
            (&red, &blue),
            &EffectParams::new().with("direction", ParamValue::Vec2(direction)),
            0.5,
        );
        read_rgba8(&renderer, &out)
    };
    let default = render([0.0, 1.0]);
    let blue_pixels = default
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[2] > pixel[0])
        .count();
    assert_eq!(
        blue_pixels, 128,
        "half way, the default slide shows half of each clip"
    );
    // The schema admits (0, 0); every transition frame still has to mix both clips.
    assert_same_pixels(
        &render([0.0, 0.0]),
        &default,
        "a zero direction takes the default",
    );
}

#[test]
fn crop_feathers_only_the_edges_it_cuts() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(240, 135).expect("non-zero size");
    let grey = solid(size, [118, 118, 118, 255]);
    let crop = |params: EffectParams| {
        render_builtin_effect(&renderer, "alpha2.effect.crop", size, &grey, &params)
    };

    assert_same_pixels(&crop(EffectParams::new()), &grey, "default crop");

    let left = crop(EffectParams::new().with("top_left", ParamValue::Vec2([0.1, 0.0])));
    assert_eq!(row_alpha(&left, size, 67)[0], 0, "the cut part is gone");
    assert!(
        column_alpha(&left, size, size.width - 1)
            .iter()
            .all(|a| *a == 255),
        "the uncut right edge: {:?}",
        column_alpha(&left, size, size.width - 1)
    );
    assert!(
        row_alpha(&left, size, 0)[30..].iter().all(|a| *a == 255),
        "the uncut top edge"
    );
    let ramp = &row_alpha(&left, size, 67)[20..28];
    assert!(
        ramp.windows(2).all(|pair| pair[0] <= pair[1]) && ramp.iter().any(|a| *a > 0 && *a < 255),
        "the cut line is feathered: {ramp:?}"
    );

    let crossed = crop(
        EffectParams::new()
            .with("top_left", ParamValue::Vec2([0.6, 0.0]))
            .with("bottom_right", ParamValue::Vec2([0.5, 0.0]))
            .with("feather", ParamValue::Float(0.2)),
    );
    assert!(
        crossed.iter().all(|c| *c == 0),
        "a crossed crop keeps nothing"
    );
}

#[test]
fn window_blinds_keeps_alpha_and_color_valid_while_it_overshoots() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(16, 64).expect("non-zero size");
    let opaque = solid(size, [128, 128, 128, 255]);
    let clear = solid(size, [0; 4]);
    // Stripes run ahead of progress by half (gl-transitions' `t *= 1.5`), so their weight exceeds 1
    // between p = 2/3 and about 0.97.
    for progress in [0.7, 0.75, 0.8, 0.85, 0.9] {
        for (from, to, what) in [
            (&opaque, &clear, "opaque to transparent"),
            (&clear, &opaque, "transparent to opaque"),
        ] {
            let out = render_builtin_transition(
                &renderer,
                "alpha2.transition.window-blinds",
                size,
                (from, to),
                &EffectParams::new(),
                progress,
            );
            if out.format != wgpu::TextureFormat::Rgba16Float {
                // An 8-bit intermediate clamps every write; only half floats keep the overshoot.
                continue;
            }
            for pixel in read_rgba16f(&renderer, &out).as_chunks::<4>().0 {
                assert!(
                    (0.0..=1.0).contains(&pixel[3])
                        && pixel[..3].iter().all(|c| (0.0..=pixel[3]).contains(c)),
                    "{what} at p={progress}: {pixel:?} is not premultiplied color"
                );
            }
        }
    }
}

#[test]
fn sharpen_leaves_a_flat_color_alone_beside_transparency() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(12, 4).expect("non-zero size");
    // Transparent, half-covered grey, then opaque: a contained clip's border and a soft matte edge.
    let pixels: Vec<u8> = (0..size.height)
        .flat_map(|_| {
            (0..size.width).flat_map(|x| match x {
                0..4 => [0, 0, 0, 0],
                4 => [51, 51, 51, 128],
                _ => [102, 102, 102, 255],
            })
        })
        .collect();
    for amount in [0.6, 3.0] {
        let sharpened = render_builtin_effect(
            &renderer,
            "alpha2.effect.sharpen",
            size,
            &pixels,
            &EffectParams::new().with("amount", ParamValue::Float(amount)),
        );
        for (index, (out, source)) in sharpened
            .as_chunks::<4>()
            .0
            .iter()
            .zip(pixels.as_chunks::<4>().0)
            .enumerate()
        {
            assert!(
                out.iter().zip(source).all(|(o, s)| o.abs_diff(*s) <= 1),
                "amount {amount}, pixel {index}: {out:?} from {source:?}; a flat color has no detail to sharpen"
            );
        }
    }
}

fn srgb_to_linear(code: u8) -> f64 {
    let encoded = f64::from(code) / 255.0;
    if encoded <= 0.04045 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn linear_to_srgb(linear: f64) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let encoded = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

#[test]
fn color_controls_grade_in_linear_light_around_middle_grey() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(2, 1).expect("non-zero size");
    // Middle grey (linear 0.18 is code 118) and pure red.
    let pixels = [118, 118, 118, 255, 255, 0, 0, 255];
    let grade = |params: EffectParams| {
        render_builtin_effect(
            &renderer,
            "alpha2.effect.color-controls",
            size,
            &pixels,
            &params,
        )
    };
    let grey = srgb_to_linear(118);
    let near = |actual: u8, expected: u8, what: &str| {
        assert!(
            actual.abs_diff(expected) <= 1,
            "{what}: {actual}, expected {expected}"
        );
    };

    let identity = grade(EffectParams::new());
    for (actual, expected) in identity.iter().zip(pixels) {
        near(*actual, expected, "the defaults");
    }
    for (stops, factor) in [(1.0, 2.0), (-1.0, 0.5)] {
        let out = grade(EffectParams::new().with("exposure", ParamValue::Float(stops)));
        near(
            out[0],
            linear_to_srgb(grey * factor),
            &format!("exposure {stops}"),
        );
    }
    for contrast in [0.5, 1.5, 2.0] {
        let out = grade(EffectParams::new().with("contrast", ParamValue::Float(contrast)));
        near(out[0], 118, &format!("contrast {contrast} at middle grey"));
    }
    // Without saturation, red keeps its luminance as light: 0.2126.
    let out = grade(EffectParams::new().with("saturation", ParamValue::Float(0.0)));
    let red_luminance = linear_to_srgb(0.2126);
    for channel in &out[4..7] {
        near(*channel, red_luminance, "red without saturation");
    }
}

#[test]
fn shadows_highlights_move_only_their_tonal_range_and_keep_hue() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(3, 1).expect("non-zero size");
    let pixels = [40, 40, 40, 255, 230, 230, 230, 255, 90, 30, 15, 255];
    let render = |shadows: f32, highlights: f32| {
        render_builtin_effect(
            &renderer,
            "alpha2.effect.shadows-highlights",
            size,
            &pixels,
            &EffectParams::new()
                .with("shadows", ParamValue::Float(shadows))
                .with("highlights", ParamValue::Float(highlights)),
        )
    };
    assert_eq!(render(0.0, 0.0), pixels, "zero amounts change nothing");
    let lifted = render(1.0, 0.0);
    assert!(lifted[0] > 55, "a dark grey is lifted: {lifted:?}");
    assert_eq!(&lifted[4..8], &pixels[4..8], "a bright grey is untouched");
    assert!(lifted[8] > 120, "a dark colour is lifted: {lifted:?}");
    let ratio = |pixel: &[u8]| f32::from(pixel[0]) / f32::from(pixel[1]);
    assert!(
        (ratio(&lifted[8..]) - 3.0).abs() < 0.1,
        "the hue is kept: {lifted:?}"
    );
    let recovered = render(0.0, -1.0);
    assert!(
        recovered[4] < 220,
        "a bright grey is darkened: {recovered:?}"
    );
    assert_eq!(&recovered[0..4], &pixels[0..4], "a dark grey is untouched");
    assert!(render(-1.0, 0.0)[0] < 30, "negative shadows darken");
}

#[test]
fn colour_distance_ramps_across_a_fixed_width_of_color_distance() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    // Black to grey 0..63 across the frame: colour distance grows by sqrt(3) codes per column.
    let size = RenderSize::new(64, 4).expect("non-zero size");
    let from = solid(size, [0, 0, 0, 255]);
    let to: Vec<u8> = (0..size.height)
        .flat_map(|_| (0..64_u8).flat_map(|code| [code, code, code, 255]))
        .collect();
    let (progress, power) = (0.2_f32, 5.0_f32);
    let out = render_builtin_transition(
        &renderer,
        "alpha2.transition.colour-distance",
        size,
        (&from, &to),
        &EffectParams::new().with("power", ParamValue::Float(power)),
        progress,
    );
    let out = read_rgba8(&renderer, &out);
    // The threshold is in colour space, not screen-space derivatives, which GPUs measure
    // differently.
    let smoothstep = |edge0: f32, edge1: f32, x: f32| {
        let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    for code in 0..64_u8 {
        let target = f32::from(code) / 255.0;
        let distance = target * 3.0_f32.sqrt();
        let mask = smoothstep(distance - 0.02, distance + 0.02, progress);
        let mixed = target * mask;
        let value = mixed + (target - mixed) * progress.powf(power);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let expected = (value * 255.0).round() as u8;
        for y in 0..size.height {
            let index = ((y * size.width + u32::from(code)) * 4) as usize;
            assert!(
                out[index].abs_diff(expected) <= 1,
                "code {code}, row {y}: {} where the ramp gives {expected}",
                out[index]
            );
        }
    }
}

#[test]
fn mirror_keeps_the_half_it_names_on_the_axis_it_names() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(4, 4).expect("non-zero size");
    let pixels: Vec<u8> = (0..4)
        .flat_map(|y| (0..4).flat_map(move |x| [40 + 60 * x, 40 + 60 * y, 128, 255]))
        .collect();
    let mirror = |axis: u32, keep_second_half: bool| {
        render_builtin_effect(
            &renderer,
            "alpha2.effect.mirror",
            size,
            &pixels,
            &EffectParams::new()
                .with("axis", ParamValue::Enum(axis))
                .with("keep_second_half", ParamValue::Bool(keep_second_half)),
        )
    };
    let red = |out: &[u8], x: u32| out[(x * 4) as usize];
    let green = |out: &[u8], y: u32| out[(y * 16 + 1) as usize];
    let first = mirror(0, false);
    assert_eq!(
        (0..4).map(|x| red(&first, x)).collect::<Vec<_>>(),
        [40, 100, 100, 40],
        "the left half, mirrored"
    );
    let second = mirror(0, true);
    assert_eq!(
        (0..4).map(|x| red(&second, x)).collect::<Vec<_>>(),
        [220, 160, 160, 220],
        "the right half, mirrored"
    );
    let top = mirror(1, false);
    assert_eq!(
        (0..4).map(|y| green(&top, y)).collect::<Vec<_>>(),
        [40, 100, 100, 40],
        "the top half, mirrored"
    );
    let bottom = mirror(1, true);
    assert_eq!(
        (0..4).map(|y| green(&bottom, y)).collect::<Vec<_>>(),
        [220, 160, 160, 220],
        "the bottom half, mirrored"
    );
}

#[test]
fn vignette_darkens_the_corners_and_leaves_the_centre() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(33, 33).expect("non-zero size");
    let grey = solid(size, [200, 200, 200, 255]);
    let out = render_builtin_effect(
        &renderer,
        "alpha2.effect.vignette",
        size,
        &grey,
        &EffectParams::new()
            .with("amount", ParamValue::Float(0.75))
            .with("radius", ParamValue::Float(0.4))
            .with("softness", ParamValue::Float(0.2)),
    );
    let at = |x: u32, y: u32| out[((y * size.width + x) * 4) as usize];
    assert_eq!(at(16, 16), 200, "the centre is untouched");
    // A corner is past radius + softness: shaded by the whole amount, alpha kept.
    for (x, y) in [(0, 0), (32, 0), (0, 32), (32, 32)] {
        assert!(
            at(x, y).abs_diff(50) <= 1,
            "corner ({x}, {y}): {}",
            at(x, y)
        );
        assert_eq!(out[((y * size.width + x) * 4 + 3) as usize], 255);
    }
    let diagonal: Vec<u8> = (0..=16).map(|d| at(16 + d, 16 + d)).collect();
    assert!(
        diagonal.windows(2).all(|pair| pair[1] <= pair[0]),
        "{diagonal:?}"
    );
}

#[test]
fn vignette_round_off_centre_and_coloured() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(64, 32).expect("non-zero size");
    let grey = solid(size, [200, 200, 200, 255]);
    let render = |center: [f32; 2], roundness: f32, color: [f32; 4]| {
        render_builtin_effect(
            &renderer,
            "alpha2.effect.vignette",
            size,
            &grey,
            &EffectParams::new()
                .with("amount", ParamValue::Float(0.75))
                .with("radius", ParamValue::Float(0.4))
                .with("softness", ParamValue::Float(0.3))
                .with("center", ParamValue::Vec2(center))
                .with("roundness", ParamValue::Float(roundness))
                .with("color", ParamValue::Color(color)),
        )
    };
    let at = |out: &[u8], x: u32, y: u32| {
        let index = ((y * size.width + x) * 4) as usize;
        [out[index], out[index + 1], out[index + 2], out[index + 3]]
    };
    let black = [0.0, 0.0, 0.0, 1.0];
    let frame = render([0.5, 0.5], 0.0, black);
    let round = render([0.5, 0.5], 1.0, black);
    let (right, below) = ((44, 16), (32, 28));
    assert!(
        at(&frame, right.0, right.1)[0] > at(&frame, below.0, below.1)[0] + 10,
        "the frame's aspect shades less across a wide frame"
    );
    assert!(
        at(&round, right.0, right.1)[0].abs_diff(at(&round, below.0, below.1)[0]) <= 1,
        "a round vignette shades alike at the same distance in pixels"
    );
    let moved = render([0.0, 0.0], 0.0, black);
    assert_eq!(at(&moved, 0, 0)[0], 200, "the moved centre is untouched");
    assert!(at(&moved, 63, 31)[0] < 100, "the far corner is shaded");
    let red = render([0.5, 0.5], 0.0, [1.0, 0.0, 0.0, 1.0]);
    let corner = at(&red, 0, 0);
    assert!(
        corner[0] > 200 && corner[1] < 100 && corner[3] == 255,
        "a corner turns toward red, alpha kept: {corner:?}"
    );
    assert_eq!(
        at(&red, 32, 16),
        [200, 200, 200, 255],
        "the centre is untouched"
    );
}

#[test]
fn film_grain_colored_parts_the_channels_and_response_spares_the_ends() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(32, 1).expect("non-zero size");
    let pixels: Vec<u8> = (0..32)
        .flat_map(|x| match x / 8 {
            0 => [128, 128, 128, 255],
            1 => [0, 0, 0, 255],
            2 => [255, 255, 255, 255],
            _ => [100, 100, 100, 255],
        })
        .collect();
    let render = |colored: f32, response: f32| {
        render_builtin_effect(
            &renderer,
            "alpha2.effect.film-grain",
            size,
            &pixels,
            &EffectParams::new()
                .with("amount", ParamValue::Float(0.6))
                .with("size", ParamValue::Float(1.0))
                .with("colored", ParamValue::Float(colored))
                .with("response", ParamValue::Float(response)),
        )
    };
    let grey =
        |out: &[u8], x: usize| out[x * 4] == out[x * 4 + 1] && out[x * 4 + 1] == out[x * 4 + 2];
    let mono = render(0.0, 0.0);
    assert!((0..32).all(|x| grey(&mono, x)), "mono grain stays grey");
    let colored = render(1.0, 0.0);
    assert!(
        (0..8).filter(|&x| !grey(&colored, x)).count() >= 6,
        "coloured grain parts the channels: {colored:?}"
    );
    let midtones = render(0.0, 1.0);
    assert_eq!(
        &midtones[32..96],
        &pixels[32..96],
        "black and white keep no grain"
    );
    assert!(
        (0..8).any(|x| midtones[x * 4] != 128),
        "mid grey keeps its grain"
    );
}

#[test]
fn halftone_prints_ink_on_paper() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(32, 32).expect("non-zero size");
    let pixels: Vec<u8> = (0..32 * 32)
        .flat_map(|index| {
            if index % 32 < 16 {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            }
        })
        .collect();
    let out = render_builtin_effect(
        &renderer,
        "alpha2.effect.halftone",
        size,
        &pixels,
        &EffectParams::new()
            .with("cells", ParamValue::Float(10.0))
            .with("angle", ParamValue::Float(0.0))
            .with("ink", ParamValue::Color([1.0, 0.0, 0.0, 1.0]))
            .with("paper", ParamValue::Color([0.0, 0.0, 0.0, 0.0])),
    );
    let at = |x: u32, y: u32| {
        let index = ((y * 32 + x) * 4) as usize;
        [out[index], out[index + 1], out[index + 2], out[index + 3]]
    };
    let dark_cell_centre = at(4, 16);
    assert_eq!(
        dark_cell_centre,
        [255, 0, 0, 255],
        "ink prints where it is dark"
    );
    assert_eq!(
        at(27, 16),
        [0, 0, 0, 0],
        "transparent paper where it is light"
    );

    let transparent_white = render_builtin_effect(
        &renderer,
        "alpha2.effect.halftone",
        size,
        &pixels,
        &EffectParams::new()
            .with("cells", ParamValue::Float(10.0))
            .with("angle", ParamValue::Float(0.0))
            .with("ink", ParamValue::Color([1.0, 0.0, 0.0, 1.0]))
            .with("paper", ParamValue::Color([1.0, 1.0, 1.0, 0.0])),
    );
    for chunk in transparent_white.as_chunks::<4>().0 {
        if chunk[3] > 0 {
            assert_eq!(
                (chunk[1], chunk[2]),
                (0, 0),
                "transparent white paper must not tint dot edges: {chunk:?}"
            );
        }
    }
}

#[test]
fn wave_warp_square_and_noise_shift_whole_bands() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(64, 64).expect("non-zero size");
    let pixels: Vec<u8> = (0..64 * 64)
        .flat_map(|index| {
            let x = u8::try_from(index % 64).expect("a column");
            [x * 4, 0, 0, 255]
        })
        .collect();
    let render = |wave: u32| {
        render_builtin_effect(
            &renderer,
            "alpha2.effect.wave-warp",
            size,
            &pixels,
            &EffectParams::new()
                .with("wave", ParamValue::Enum(wave))
                .with("amplitude", ParamValue::Float(0.0625))
                .with("wavelength", ParamValue::Float(0.5))
                .with("angle", ParamValue::Float(90.0))
                .with("edge", ParamValue::Enum(1)),
        )
    };
    let row = |out: &[u8], y: usize| out[y * 256..(y + 1) * 256].to_vec();
    let square = render(1);
    assert_eq!(
        row(&square, 20),
        row(&square, 27),
        "rows of one band shift alike"
    );
    assert_eq!(
        row(&square, 36),
        row(&square, 43),
        "rows of one band shift alike"
    );
    assert_ne!(
        row(&square, 20),
        row(&square, 36),
        "neighbouring bands shift apart"
    );
    assert_eq!(
        square[20 * 256 + 32 * 4],
        4 * 36,
        "a band shifts by the full amplitude"
    );
    let noise = render(4);
    assert_eq!(
        row(&noise, 20),
        row(&noise, 27),
        "noise holds within a band"
    );
    assert_eq!(noise, render(4), "noise is the same every time");
}

#[test]
fn glint_streaks_a_bright_point_along_its_arms_only() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(64, 64).expect("non-zero size");
    let mut pixels = solid(size, [0, 0, 0, 255]);
    for (x, y) in (31..33_u32).flat_map(|x| (31..33_u32).map(move |y| (x, y))) {
        let index = ((y * 64 + x) * 4) as usize;
        pixels[index..index + 3].copy_from_slice(&[255; 3]);
    }
    let glint = |arms: u32, angle: f32| {
        render_builtin_effect(
            &renderer,
            "alpha2.effect.glint",
            size,
            &pixels,
            &EffectParams::new()
                .with("threshold", ParamValue::Float(0.5))
                .with("arms", ParamValue::Enum(arms))
                .with("length", ParamValue::Float(0.2))
                .with("angle", ParamValue::Float(angle))
                .with("intensity", ParamValue::Float(10.0))
                .with("color", ParamValue::Color([1.0, 0.0, 0.0, 1.0])),
        )
    };
    let at = |out: &[u8], x: u32, y: u32| {
        let index = ((y * 64 + x) * 4) as usize;
        [out[index], out[index + 1], out[index + 2], out[index + 3]]
    };
    let two = glint(0, 0.0);
    assert!(at(&two, 40, 32)[0] > 0, "a streak to the right");
    assert!(at(&two, 23, 32)[0] > 0, "and one to the left");
    assert_eq!(at(&two, 32, 40), [0, 0, 0, 255], "none downward");
    assert_eq!(&at(&two, 40, 32)[1..3], [0, 0], "the streak takes the tint");
    let four = glint(1, 0.0);
    assert!(at(&four, 32, 40)[0] > 0, "four arms add a vertical pair");
    assert_eq!(at(&four, 40, 40), [0, 0, 0, 255], "but not the diagonals");
    let turned = glint(0, 90.0);
    assert!(
        at(&turned, 32, 40)[0] > 0,
        "90 degrees turns the pair upright"
    );
    assert_eq!(at(&turned, 40, 32), [0, 0, 0, 255], "leaving the row dark");
}

#[test]
fn pixelate_fills_each_square_block_with_its_centre() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(16, 8).expect("non-zero size");
    let pixels: Vec<u8> = (0..8_u8)
        .flat_map(|y| (0..16_u8).flat_map(move |x| [x * 15, y * 30, 0, 255]))
        .collect();
    let out = render_builtin_effect(
        &renderer,
        "alpha2.effect.pixelate",
        size,
        &pixels,
        &EffectParams::new().with("blocks", ParamValue::Float(4.0)),
    );
    for y in 0..8_u32 {
        for x in 0..16_u32 {
            let index = ((y * 16 + x) * 4) as usize;
            // The block centre falls between its middle two pixels, so bilinear sampling averages
            // them.
            let (bx, by) = (x / 4 * 4, y / 4 * 4);
            let expected = [
                (bx * 15 + (bx + 1) * 15 + 30) / 2,
                (by * 30 + (by + 1) * 30 + 60) / 2,
            ];
            assert!(
                u32::from(out[index]).abs_diff(expected[0]) <= 1
                    && u32::from(out[index + 1]).abs_diff(expected[1]) <= 1,
                "pixel ({x}, {y}): {:?}, block centre {expected:?}",
                &out[index..index + 4]
            );
        }
    }
}

#[test]
fn glow_spreads_light_alike_across_and_down_a_wide_frame() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(192, 64).expect("non-zero size");
    let mut pixels = solid(size, [0, 0, 0, 255]);
    for (dx, dy) in (0..3_usize).flat_map(|dx| (0..3).map(move |dy| (dx, dy))) {
        let index = ((31 + dy) * 192 + 95 + dx) * 4;
        pixels[index..index + 3].copy_from_slice(&[255, 255, 255]);
    }
    let dim = ((32 * 192 + 20) * 4) as usize;
    pixels[dim..dim + 3].copy_from_slice(&[100, 100, 100]);
    let out = render_builtin_effect(
        &renderer,
        "alpha2.effect.glow",
        size,
        &pixels,
        &EffectParams::new()
            .with("threshold", ParamValue::Float(0.6))
            .with("intensity", ParamValue::Float(3.0))
            .with("radius", ParamValue::Float(0.06)),
    );
    let at = |x: u32, y: u32| out[((y * 192 + x) * 4) as usize];
    // An 8-bit intermediate rounds each separable pass by a code or two.
    for distance in 2..=4 {
        let across = [at(96 + distance, 32), at(96 - distance, 32)];
        let down = [at(96, 32 + distance), at(96, 32 - distance)];
        assert!(across[0] > 0, "the halo reaches {distance} px");
        for value in across.into_iter().chain(down) {
            assert!(
                value.abs_diff(across[0]) <= 3,
                "{distance} px out: across {across:?}, down {down:?}"
            );
        }
    }
    assert_eq!(at(20, 32), 100, "below the threshold nothing glows");
    assert_eq!(at(19, 32), 0);
}

#[test]
fn glow_knee_lets_light_below_the_threshold_glow_and_color_tints_the_halo() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(64, 32).expect("non-zero size");
    let mut pixels = solid(size, [0, 0, 0, 255]);
    for (x, y, value) in (0..3_u32)
        .flat_map(|dx| (0..3_u32).map(move |dy| (dx, dy)))
        .flat_map(|(dx, dy)| [(15 + dx, 15 + dy, 255), (47 + dx, 15 + dy, 148)])
    {
        let index = ((y * 64 + x) * 4) as usize;
        pixels[index..index + 3].copy_from_slice(&[value; 3]);
    }
    let glow = |knee: f32, color: [f32; 4]| {
        render_builtin_effect(
            &renderer,
            "alpha2.effect.glow",
            size,
            &pixels,
            &EffectParams::new()
                .with("threshold", ParamValue::Float(0.6))
                .with("intensity", ParamValue::Float(3.0))
                .with("radius", ParamValue::Float(0.06))
                .with("knee", ParamValue::Float(knee))
                .with("color", ParamValue::Color(color)),
        )
    };
    let at = |out: &[u8], x: u32, y: u32| {
        let index = ((y * 64 + x) * 4) as usize;
        [out[index], out[index + 1], out[index + 2]]
    };
    let hard = glow(0.0, [1.0; 4]);
    assert_eq!(
        at(&hard, 48, 16),
        [148; 3],
        "below a hard threshold nothing glows"
    );
    let soft = glow(0.3, [1.0; 4]);
    assert!(at(&soft, 48, 16)[0] > 148, "the knee lets it glow a little");
    assert!(at(&soft, 50, 16)[0] > 0, "and spreads that glow");
    let red = glow(0.0, [1.0, 0.0, 0.0, 1.0]);
    let halo = at(&red, 19, 16);
    assert!(halo[0] > 0, "the halo is red: {halo:?}");
    assert_eq!(&halo[1..], [0, 0], "and only red: {halo:?}");
}

#[test]
fn sharpen_steepens_an_edge() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(8, 2).expect("non-zero size");
    let pixels: Vec<u8> = (0..2)
        .flat_map(|_| {
            (0..8).flat_map(|x| {
                if x < 4 {
                    [80, 80, 80, 255]
                } else {
                    [160, 160, 160, 255]
                }
            })
        })
        .collect();
    let out = render_builtin_effect(
        &renderer,
        "alpha2.effect.sharpen",
        size,
        &pixels,
        &EffectParams::new().with("amount", ParamValue::Float(1.0)),
    );
    let row: Vec<u8> = (0..8).map(|x| out[x * 4]).collect();
    // Each side of the step moves a quarter of the step away from the other: 80 - 20, 160 + 20.
    assert_eq!(row, [80, 80, 80, 60, 180, 160, 160, 160]);
}

#[test]
fn chroma_key_softens_its_edge_suppresses_spill_and_can_ignore_luma() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(3, 1).expect("non-zero size");
    let key = |pixels: &[u8], params: EffectParams| {
        render_builtin_effect(&renderer, "alpha2.effect.chroma-key", size, pixels, &params)
    };
    // Halfway through the soft edge: 0.2 from the key, threshold 0.1, softness 0.2.
    let edge = key(
        &[0, 255, 51, 255, 0, 255, 0, 255, 255, 0, 0, 255],
        EffectParams::new()
            .with("key_color", ParamValue::Color([0.0, 1.0, 0.0, 1.0]))
            .with("threshold", ParamValue::Float(0.1))
            .with("softness", ParamValue::Float(0.2))
            .with("spill_suppression", ParamValue::Float(1.0)),
    );
    // Half kept, and half way to its luminance (0.7296): (0.365, 0.865, 0.465) at alpha 0.5.
    for (actual, expected) in edge[..4].iter().zip([47_u8, 110, 59, 128]) {
        assert!(
            actual.abs_diff(expected) <= 1,
            "the soft edge: {:?}",
            &edge[..4]
        );
    }
    assert_eq!(&edge[4..8], [0; 4], "the key itself is gone");
    assert_eq!(
        &edge[8..],
        [255, 0, 0, 255],
        "red is far from green and stays"
    );

    // A lit and a shadowed screen differ by a gray: the same chroma.
    let screen = [77, 255, 77, 255, 0, 179, 0, 255, 255, 0, 0, 255];
    let params = |mode| {
        EffectParams::new()
            .with("key_color", ParamValue::Color([0.0, 0.7, 0.0, 1.0]))
            .with("threshold", ParamValue::Float(0.35))
            .with("softness", ParamValue::Float(0.1))
            .with("distance_mode", ParamValue::Enum(mode))
    };
    let rgb = key(&screen, params(0));
    assert_eq!(
        rgb[3], 255,
        "in RGB the lit screen is 0.52 away and stays: {rgb:?}"
    );
    assert_eq!(rgb[7], 0, "the shadowed screen is the key");
    let chroma = key(&screen, params(1));
    assert_eq!(
        chroma[3], 0,
        "by chroma alone the lit screen is the key too: {chroma:?}"
    );
    assert_eq!(chroma[7], 0);
    assert_eq!(&chroma[8..], [255, 0, 0, 255]);
}

/// 16x16 contact-sheet picture: gradients, a transparent left band, half-covered bottom rows.
fn effect_test_image(size: RenderSize) -> Vec<u8> {
    let mut pixels = transition_test_image(size, false);
    let width = size.width as usize;
    let height = size.height as usize;
    for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index % width, index / width);
        if x < 2 {
            *pixel = [0; 4];
        } else if y >= height - 4 {
            *pixel = [pixel[0] / 2, pixel[1] / 2, pixel[2] / 2, 128];
        }
    }
    pixels
}

/// Every public effect except the LUT, away from its defaults, as the contact sheet draws them.
#[allow(clippy::too_many_lines)]
fn contact_sheet_effects() -> Vec<(&'static str, EffectParams<'static>)> {
    vec![
        (
            "alpha2.effect.gaussian-blur",
            EffectParams::new().with("radius", ParamValue::Float(0.1)),
        ),
        (
            "alpha2.effect.chroma-key",
            EffectParams::new()
                .with("key_color", ParamValue::Color([0.5, 0.5, 0.5, 1.0]))
                .with("threshold", ParamValue::Float(0.3))
                .with("softness", ParamValue::Float(0.2))
                .with("spill_suppression", ParamValue::Float(0.5)),
        ),
        (
            "alpha2.effect.color-controls",
            EffectParams::new()
                .with("exposure", ParamValue::Float(0.5))
                .with("contrast", ParamValue::Float(1.3))
                .with("saturation", ParamValue::Float(1.5))
                .with("temperature", ParamValue::Float(0.3))
                .with("tint", ParamValue::Float(-0.2)),
        ),
        (
            "alpha2.effect.invert",
            EffectParams::new().with("amount", ParamValue::Float(0.8)),
        ),
        (
            "alpha2.effect.black-and-white",
            EffectParams::new()
                .with("red", ParamValue::Float(1.0))
                .with("green", ParamValue::Float(0.0))
                .with("blue", ParamValue::Float(0.0)),
        ),
        (
            "alpha2.effect.sepia",
            EffectParams::new().with("amount", ParamValue::Float(0.9)),
        ),
        (
            "alpha2.effect.duotone",
            EffectParams::new()
                .with("shadows", ParamValue::Color([0.3, 0.0, 0.4, 1.0]))
                .with("highlights", ParamValue::Color([0.4, 1.0, 0.8, 1.0])),
        ),
        (
            "alpha2.effect.gradient-map",
            EffectParams::new()
                .with("shadows", ParamValue::Color([0.0, 0.0, 0.5, 1.0]))
                .with("midtones", ParamValue::Color([0.9, 0.1, 0.2, 1.0]))
                .with("highlights", ParamValue::Color([1.0, 1.0, 0.2, 1.0])),
        ),
        (
            "alpha2.effect.posterize",
            EffectParams::new().with("levels", ParamValue::Float(3.0)),
        ),
        (
            "alpha2.effect.threshold",
            EffectParams::new()
                .with("level", ParamValue::Float(0.4))
                .with("softness", ParamValue::Float(0.1)),
        ),
        (
            "alpha2.effect.levels",
            EffectParams::new()
                .with("input_black", ParamValue::Float(0.2))
                .with("input_white", ParamValue::Float(0.8))
                .with("gamma", ParamValue::Float(1.6)),
        ),
        (
            "alpha2.effect.hue-saturation",
            EffectParams::new()
                .with("hue", ParamValue::Float(120.0))
                .with("saturation", ParamValue::Float(0.4)),
        ),
        (
            "alpha2.effect.vibrance",
            EffectParams::new().with("amount", ParamValue::Float(1.0)),
        ),
        (
            "alpha2.effect.channel-mixer",
            EffectParams::new()
                .with("red", ParamValue::Vec4([0.0, 0.0, 1.0, 0.0]))
                .with("blue", ParamValue::Vec4([1.0, 0.0, 0.0, 0.0])),
        ),
        (
            "alpha2.effect.lift-gamma-gain",
            EffectParams::new()
                .with("lift", ParamValue::Vec4([0.1, 0.0, -0.05, 0.0]))
                .with("gain", ParamValue::Vec4([-0.1, 0.0, 0.2, 0.0])),
        ),
        (
            "alpha2.effect.color-isolate",
            EffectParams::new()
                .with("hue", ParamValue::Float(0.0))
                .with("range", ParamValue::Float(40.0)),
        ),
        (
            "alpha2.effect.solarize",
            EffectParams::new().with("threshold", ParamValue::Float(0.4)),
        ),
        (
            "alpha2.effect.fill",
            EffectParams::new()
                .with("color", ParamValue::Color([1.0, 0.4, 0.0, 1.0]))
                .with("amount", ParamValue::Float(0.7)),
        ),
        (
            "alpha2.effect.vignette",
            EffectParams::new()
                .with("amount", ParamValue::Float(0.8))
                .with("radius", ParamValue::Float(0.5))
                .with("softness", ParamValue::Float(0.3)),
        ),
        (
            "alpha2.effect.sharpen",
            EffectParams::new().with("amount", ParamValue::Float(1.5)),
        ),
        (
            "alpha2.effect.pixelate",
            EffectParams::new().with("blocks", ParamValue::Float(4.0)),
        ),
        (
            "alpha2.effect.glow",
            EffectParams::new()
                .with("threshold", ParamValue::Float(0.4))
                .with("intensity", ParamValue::Float(1.5))
                .with("radius", ParamValue::Float(0.05)),
        ),
        (
            "alpha2.effect.film-grain",
            EffectParams::new()
                .with("amount", ParamValue::Float(0.5))
                .with("size", ParamValue::Float(1.0)),
        ),
        (
            "alpha2.effect.crop",
            EffectParams::new()
                .with("top_left", ParamValue::Vec2([0.1, 0.2]))
                .with("bottom_right", ParamValue::Vec2([0.25, 0.05]))
                .with("feather", ParamValue::Float(0.05)),
        ),
        (
            "alpha2.effect.mirror",
            EffectParams::new()
                .with("axis", ParamValue::Enum(1))
                .with("keep_second_half", ParamValue::Bool(true)),
        ),
        (
            "alpha2.effect.mirror",
            EffectParams::new().with("axis", ParamValue::Enum(0)),
        ),
        (
            "alpha2.effect.luma-key",
            EffectParams::new()
                .with("threshold", ParamValue::Float(0.3))
                .with("softness", ParamValue::Float(0.2)),
        ),
        (
            "alpha2.effect.spill-suppress",
            EffectParams::new()
                .with("screen", ParamValue::Enum(1))
                .with("amount", ParamValue::Float(0.8)),
        ),
        (
            "alpha2.effect.alpha-adjust",
            EffectParams::new()
                .with("black", ParamValue::Float(0.2))
                .with("white", ParamValue::Float(0.7))
                .with("gamma", ParamValue::Float(2.0)),
        ),
        (
            "alpha2.effect.matte-choker",
            EffectParams::new()
                .with("choke", ParamValue::Float(-0.8))
                .with("radius", ParamValue::Float(0.03)),
        ),
        (
            "alpha2.effect.set-matte",
            EffectParams::new().with("mode", ParamValue::Enum(1)),
        ),
        (
            "alpha2.effect.directional-blur",
            EffectParams::new()
                .with("length", ParamValue::Float(0.2))
                .with("angle", ParamValue::Float(30.0)),
        ),
        (
            "alpha2.effect.radial-blur",
            EffectParams::new().with("amount", ParamValue::Float(0.5)),
        ),
        (
            "alpha2.effect.unsharp-mask",
            EffectParams::new()
                .with("amount", ParamValue::Float(3.0))
                .with("radius", ParamValue::Float(0.05)),
        ),
        (
            "alpha2.effect.tilt-shift",
            EffectParams::new()
                .with("blur", ParamValue::Float(0.2))
                .with("focus", ParamValue::Float(0.1))
                .with("falloff", ParamValue::Float(0.2)),
        ),
        (
            "alpha2.effect.lens-blur",
            EffectParams::new()
                .with("radius", ParamValue::Float(0.02))
                .with("highlights", ParamValue::Float(5.0)),
        ),
        (
            "alpha2.effect.surface-blur",
            EffectParams::new()
                .with("radius", ParamValue::Float(0.02))
                .with("threshold", ParamValue::Float(0.3)),
        ),
        (
            "alpha2.effect.rgb-split",
            EffectParams::new()
                .with("amount", ParamValue::Float(0.05))
                .with("angle", ParamValue::Float(30.0)),
        ),
        (
            "alpha2.effect.glitch",
            EffectParams::new()
                .with("amount", ParamValue::Float(1.0))
                .with("block_size", ParamValue::Float(0.1))
                .with("color_split", ParamValue::Float(0.05)),
        ),
        (
            "alpha2.effect.crt",
            EffectParams::new()
                .with("curvature", ParamValue::Float(0.5))
                .with("scanlines", ParamValue::Float(0.8))
                .with("mask", ParamValue::Float(0.6)),
        ),
        (
            "alpha2.effect.vhs",
            EffectParams::new()
                .with("amount", ParamValue::Float(1.0))
                .with("noise", ParamValue::Float(0.4))
                .with("speed", ParamValue::Float(5.0)),
        ),
        (
            "alpha2.effect.halftone",
            EffectParams::new().with("cells", ParamValue::Float(10.0)),
        ),
        (
            "alpha2.effect.emboss",
            EffectParams::new()
                .with("distance", ParamValue::Float(0.01))
                .with("strength", ParamValue::Float(3.0)),
        ),
        (
            "alpha2.effect.edge-detect",
            EffectParams::new()
                .with("width", ParamValue::Float(0.01))
                .with("colored", ParamValue::Bool(true)),
        ),
        (
            "alpha2.effect.drop-shadow",
            EffectParams::new()
                .with("color", ParamValue::Color([0.1, 0.0, 0.4, 1.0]))
                .with("opacity", ParamValue::Float(1.0))
                .with("distance", ParamValue::Float(0.15))
                .with("softness", ParamValue::Float(0.05)),
        ),
        (
            "alpha2.effect.outline",
            EffectParams::new()
                .with("color", ParamValue::Color([1.0, 0.9, 0.0, 1.0]))
                .with("width", ParamValue::Float(0.03)),
        ),
        (
            "alpha2.effect.light-leak",
            EffectParams::new()
                .with("intensity", ParamValue::Float(1.5))
                .with("position", ParamValue::Vec2([0.3, 0.3]))
                .with("size", ParamValue::Float(0.4))
                .with("speed", ParamValue::Float(2.0)),
        ),
        (
            "alpha2.effect.letterbox",
            EffectParams::new()
                .with("aspect", ParamValue::Float(2.0))
                .with("color", ParamValue::Color([0.1, 0.1, 0.1, 1.0])),
        ),
        (
            "alpha2.effect.oil-paint",
            EffectParams::new().with("radius", ParamValue::Float(0.015)),
        ),
        (
            "alpha2.effect.pixelate",
            EffectParams::new()
                .with("blocks", ParamValue::Float(4.0))
                .with("shape", ParamValue::Enum(1)),
        ),
        (
            "alpha2.effect.swirl",
            EffectParams::new()
                .with("radius", ParamValue::Float(0.6))
                .with("angle", ParamValue::Float(360.0)),
        ),
        (
            "alpha2.effect.bulge",
            EffectParams::new()
                .with("radius", ParamValue::Float(0.6))
                .with("strength", ParamValue::Float(1.0)),
        ),
        (
            "alpha2.effect.wave-warp",
            EffectParams::new()
                .with("amplitude", ParamValue::Float(0.05))
                .with("wavelength", ParamValue::Float(0.3))
                .with("angle", ParamValue::Float(30.0))
                .with("speed", ParamValue::Float(1.0)),
        ),
        (
            "alpha2.effect.ripple",
            EffectParams::new()
                .with("amplitude", ParamValue::Float(0.03))
                .with("wavelength", ParamValue::Float(0.2))
                .with("decay", ParamValue::Float(1.0)),
        ),
        (
            "alpha2.effect.lens-distortion",
            EffectParams::new()
                .with("k1", ParamValue::Float(0.5))
                .with("k2", ParamValue::Float(0.2)),
        ),
        (
            "alpha2.effect.polar-coordinates",
            EffectParams::new().with("edge", ParamValue::Enum(1)),
        ),
        (
            "alpha2.effect.offset",
            EffectParams::new().with("shift", ParamValue::Vec2([0.25, 0.1])),
        ),
        (
            "alpha2.effect.corner-pin",
            EffectParams::new()
                .with("top_left", ParamValue::Vec2([0.2, 0.1]))
                .with("top_right", ParamValue::Vec2([0.8, 0.0]))
                .with("bottom_left", ParamValue::Vec2([0.0, 0.9])),
        ),
        (
            "alpha2.effect.shake",
            EffectParams::new()
                .with("amplitude", ParamValue::Float(0.1))
                .with("rotation", ParamValue::Float(10.0)),
        ),
        (
            "alpha2.effect.turbulent-displace",
            EffectParams::new()
                .with("amount", ParamValue::Float(0.08))
                .with("size", ParamValue::Float(0.3))
                .with("evolution", ParamValue::Float(1.0)),
        ),
        (
            "alpha2.effect.displacement-map",
            EffectParams::new()
                .with("amount_x", ParamValue::Float(0.1))
                .with("amount_y", ParamValue::Float(-0.1)),
        ),
        (
            "alpha2.effect.kaleidoscope",
            EffectParams::new()
                .with("segments", ParamValue::Float(5.0))
                .with("angle", ParamValue::Float(20.0)),
        ),
        (
            "alpha2.effect.tile",
            EffectParams::new()
                .with("tiles", ParamValue::Vec2([3.0, 2.0]))
                .with("mirror", ParamValue::Bool(true)),
        ),
        (
            "alpha2.effect.shadows-highlights",
            EffectParams::new()
                .with("shadows", ParamValue::Float(0.8))
                .with("highlights", ParamValue::Float(-0.7))
                .with("tonal_width", ParamValue::Float(0.6)),
        ),
    ]
}

#[expect(clippy::too_many_lines, reason = "one list of cells")]
fn contact_sheet_extensions() -> Vec<(&'static str, &'static str, EffectParams<'static>)> {
    vec![
        (
            "alpha2.effect.glow knee color",
            "alpha2.effect.glow",
            EffectParams::new()
                .with("threshold", ParamValue::Float(0.4))
                .with("intensity", ParamValue::Float(1.5))
                .with("radius", ParamValue::Float(0.05))
                .with("knee", ParamValue::Float(0.4))
                .with("color", ParamValue::Color([1.0, 0.6, 0.2, 1.0])),
        ),
        (
            "alpha2.effect.vignette center roundness color",
            "alpha2.effect.vignette",
            EffectParams::new()
                .with("amount", ParamValue::Float(0.8))
                .with("radius", ParamValue::Float(0.3))
                .with("softness", ParamValue::Float(0.3))
                .with("center", ParamValue::Vec2([0.35, 0.6]))
                .with("roundness", ParamValue::Float(1.0))
                .with("color", ParamValue::Color([0.1, 0.2, 0.6, 1.0])),
        ),
        (
            "alpha2.effect.film-grain colored response",
            "alpha2.effect.film-grain",
            EffectParams::new()
                .with("amount", ParamValue::Float(0.5))
                .with("size", ParamValue::Float(1.0))
                .with("colored", ParamValue::Float(1.0))
                .with("response", ParamValue::Float(0.7)),
        ),
        (
            "alpha2.effect.halftone ink paper",
            "alpha2.effect.halftone",
            EffectParams::new()
                .with("cells", ParamValue::Float(10.0))
                .with("angle", ParamValue::Float(0.0))
                .with("ink", ParamValue::Color([0.1, 0.2, 0.7, 1.0]))
                .with("paper", ParamValue::Color([1.0, 0.9, 0.6, 1.0])),
        ),
        (
            "alpha2.effect.wave-warp square",
            "alpha2.effect.wave-warp",
            EffectParams::new()
                .with("wave", ParamValue::Enum(1))
                .with("amplitude", ParamValue::Float(0.05))
                .with("wavelength", ParamValue::Float(0.5))
                .with("angle", ParamValue::Float(90.0)),
        ),
        (
            "alpha2.effect.wave-warp triangle",
            "alpha2.effect.wave-warp",
            EffectParams::new()
                .with("wave", ParamValue::Enum(2))
                .with("amplitude", ParamValue::Float(0.05))
                .with("wavelength", ParamValue::Float(0.3))
                .with("angle", ParamValue::Float(30.0)),
        ),
        (
            "alpha2.effect.wave-warp sawtooth",
            "alpha2.effect.wave-warp",
            EffectParams::new()
                .with("wave", ParamValue::Enum(3))
                .with("amplitude", ParamValue::Float(0.05))
                .with("wavelength", ParamValue::Float(0.5))
                .with("angle", ParamValue::Float(0.0)),
        ),
        (
            "alpha2.effect.wave-warp noise",
            "alpha2.effect.wave-warp",
            EffectParams::new()
                .with("wave", ParamValue::Enum(4))
                .with("amplitude", ParamValue::Float(0.08))
                .with("wavelength", ParamValue::Float(0.25))
                .with("angle", ParamValue::Float(90.0)),
        ),
        (
            "alpha2.effect.glint",
            "alpha2.effect.glint",
            EffectParams::new()
                .with("threshold", ParamValue::Float(0.5))
                .with("arms", ParamValue::Enum(1))
                .with("length", ParamValue::Float(0.5))
                .with("angle", ParamValue::Float(30.0))
                .with("intensity", ParamValue::Float(6.0))
                .with("color", ParamValue::Color([1.0, 0.8, 0.5, 1.0])),
        ),
        (
            "alpha2.effect.lens-flare",
            "alpha2.effect.lens-flare",
            EffectParams::new()
                .with("center", ParamValue::Vec2([0.35, 0.4]))
                .with("intensity", ParamValue::Float(1.5))
                .with("size", ParamValue::Float(0.6))
                .with("streak", ParamValue::Float(0.8))
                .with("ghosts", ParamValue::Float(8.0)),
        ),
        (
            "alpha2.effect.light-sweep",
            "alpha2.effect.light-sweep",
            EffectParams::new()
                .with("width", ParamValue::Float(0.4))
                .with("shape", ParamValue::Enum(0))
                .with("edge_intensity", ParamValue::Float(3.0))
                .with("edge_thickness", ParamValue::Float(0.05))
                .with("color", ParamValue::Color([1.0, 0.8, 0.4, 1.0])),
        ),
        (
            "alpha2.effect.fracture",
            "alpha2.effect.fracture",
            EffectParams::new()
                .with("cells", ParamValue::Float(3.0))
                .with("displacement", ParamValue::Float(0.08))
                .with("shade", ParamValue::Float(0.5))
                .with("edge_width", ParamValue::Float(0.05))
                .with("edge_color", ParamValue::Color([0.1, 0.1, 0.1, 1.0]))
                .with("seed", ParamValue::Float(4.0)),
        ),
    ]
}

#[test]
fn every_builtin_effect_draws_its_reviewed_picture() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(16, 16).expect("non-zero size");
    let pixels = effect_test_image(size);
    let effects: Vec<_> = contact_sheet_effects()
        .into_iter()
        .map(|(id, params)| (id, id, params))
        .chain(contact_sheet_extensions())
        .collect();
    let catalog: Vec<String> = crate::builtin_effect_definitions()
        .into_iter()
        .map(|definition| definition.id)
        .filter(|id| id != crate::LUT_3D_ID)
        .collect();
    for id in &catalog {
        assert!(
            effects.iter().any(|(_, effect, _)| effect == id),
            "{id} is missing from the contact sheet"
        );
    }
    let frames: Vec<Vec<u8>> = effects
        .iter()
        .map(|(_, id, params)| render_builtin_effect(&renderer, id, size, &pixels, params))
        .collect();
    let row_bytes = size.width as usize * 4;
    let mut sheet = Vec::with_capacity(row_bytes * frames.len() * size.height as usize);
    for row in 0..size.height as usize {
        for frame in &frames {
            sheet.extend_from_slice(&frame[row * row_bytes..(row + 1) * row_bytes]);
        }
    }
    let labels: Vec<&str> = effects.iter().map(|(label, _, _)| *label).collect();
    let tolerance = if renderer.intermediate_format() == wgpu::TextureFormat::Rgba8Unorm {
        6
    } else {
        2
    };
    assert_rgba8_golden_tiles(
        // Thresholds (solarize, halftone, VHS) land on either side of a step on other GPUs: Metal
        // uses fast math, GL is a few levels off, and paravirtual Metal moves halftone dot edges.
        &[
            alpha2_golden_support::Variant::everywhere("builtin_effects"),
            super::golden::on_adapter("builtin_effects_lavapipe", "Vulkan", "llvmpipe"),
            super::golden::on_adapter("builtin_effects_radv", "Vulkan", "RADV"),
            super::golden::on_backend("builtin_effects_metal", "Metal"),
            super::golden::on_adapter("builtin_effects_paravirtual", "Metal", "Paravirtual"),
            super::golden::on_backend("builtin_effects_gl", "Gl"),
            super::golden::on_backend("builtin_effects_dx12", "Dx12"),
        ],
        RenderSize::new(
            size.width * u32::try_from(effects.len()).expect("a few tiles"),
            size.height,
        )
        .expect("non-zero size"),
        &labels,
        &sheet,
        tolerance,
    );
}

#[test]
fn an_effect_body_reads_the_time_only_through_the_names_that_reach_it() {
    use crate::registry::body_reads_time;
    for body in [
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src * time(); }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src * runtime.resolution_time.z; }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { let r = &runtime; return src * (*r).resolution_time.w; }",
        // A comment, parameter or local naming it counts; the answer may only err toward reading.
        "// time\nfn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src * params.time; }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { let time = 2.0; return src * time; }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src*time(); }",
    ] {
        assert!(body_reads_time(body), "{body}");
    }
    for body in [
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src * ratio() * progress(); }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { let time_scale = 2.0; return src * time_scale; }",
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src * f32(textureDimensions(source_a).x) / resolution().x; }",
        "fn runtime_like(x: f32) -> f32 { return x; } fn effect(uv: vec2f, src: vec4f) -> vec4f { return src * runtime_like(1.0); }",
    ] {
        assert!(!body_reads_time(body), "{body}");
    }
}

/// Built-ins whose bodies read frame time, so the result cache keys them by it.
const TIME_READING_BUILTINS: &[&str] = &[
    "alpha2.effect.film-grain",
    "alpha2.effect.glitch",
    "alpha2.effect.vhs",
    "alpha2.effect.light-leak",
    "alpha2.effect.wave-warp",
    "alpha2.effect.ripple",
    "alpha2.effect.shake",
    "alpha2.effect.turbulent-displace",
];

#[test]
fn only_the_listed_builtins_read_the_time() {
    let reading: Vec<String> = crate::builtin_effect_definitions()
        .into_iter()
        .chain(crate::builtin_transition_definitions())
        .chain(crate::builtin_generator_definitions())
        .chain(crate::builtins::internal_effect_definitions())
        .chain([crate::chroma_key_definition(), crate::lut_3d_definition()])
        .filter(|definition| crate::registry::body_reads_time(&definition.wgsl_body))
        .map(|definition| definition.id)
        .collect();
    assert_eq!(reading, TIME_READING_BUILTINS);
}

#[test]
fn builtins_that_do_not_read_the_time_draw_alike_at_any_time() {
    let _lock = gpu_test_lock();
    let renderer = builtin_renderer();
    let size = RenderSize::new(16, 16).expect("non-zero size");
    let pixels = effect_test_image(size);
    let source = rgba_image_texture(&renderer, size, &pixels);
    let view = source.create_view(&wgpu::TextureViewDescriptor::default());
    let at = |id: &str, params: &EffectParams, ticks: i64| {
        let target = renderer
            .render_effect(
                &crate::EffectId::new(id.into(), 1),
                &view,
                None,
                size,
                params,
                EffectRuntime {
                    time: alpha2_time::MediaTime::from_ticks(ticks),
                    ratio: 1.0,
                    ..EffectRuntime::default()
                },
            )
            .expect("the effect renders");
        read_rgba8(&renderer, &target)
    };
    for (id, params) in contact_sheet_effects() {
        let reads = renderer.effect_reads_time(&crate::EffectId::new(id.into(), 1));
        assert_eq!(reads, TIME_READING_BUILTINS.contains(&id), "{id}");
        let (first, later) = (at(id, &params, 0), at(id, &params, 870_000));
        if reads {
            assert_ne!(first, later, "{id} draws anew at a new time");
        } else {
            assert_same_pixels(&later, &first, id);
        }
    }
    let other = rgba_image_texture(&renderer, size, &solid(size, [0, 0, 255, 255]));
    let other = other.create_view(&wgpu::TextureViewDescriptor::default());
    for definition in crate::builtin_transition_definitions() {
        let id = crate::EffectId::new(definition.id.clone(), 1);
        assert!(!renderer.effect_reads_time(&id), "{}", definition.id);
        let at = |ticks: i64| {
            let target = renderer
                .render_effect(
                    &id,
                    &view,
                    Some(&other),
                    size,
                    &EffectParams::new(),
                    EffectRuntime {
                        time: alpha2_time::MediaTime::from_ticks(ticks),
                        progress: 0.4,
                        ratio: 1.0,
                        scale: 1.0,
                    },
                )
                .expect("the transition renders");
            read_rgba8(&renderer, &target)
        };
        assert_same_pixels(&at(870_000), &at(0), &definition.id);
    }
    // Expanded blurs and glows are judged by their passes, not the placeholder body; unknown
    // effects may read anything.
    assert!(!renderer.effect_reads_time(&crate::EffectId::new(crate::GLOW_ID.into(), 1)));
    assert!(!renderer.effect_reads_time(&crate::EffectId::new(crate::GAUSSIAN_BLUR_ID.into(), 1)));
    assert!(renderer.effect_reads_time(&crate::EffectId::new("test.unknown".into(), 1)));
}

#[test]
fn an_effect_whose_time_is_scaled_by_zero_draws_alike_at_any_time() {
    let parity = super::cpu_parity::Parity::new();
    let size = RenderSize::new(32, 32).expect("non-zero size");
    let picture = parity.picture(size, &effect_test_image(size));
    let mut scaled = Vec::new();
    for definition in crate::builtin_effect_definitions() {
        let Some(name) = &definition.time_scale else {
            continue;
        };
        scaled.push(definition.id.clone());
        let id = crate::EffectId::new(definition.id.clone(), 1);
        for (scale, moves) in [(0.0, false), (1.0, true)] {
            let params = EffectParams::new().with(name.as_str(), ParamValue::Float(scale));
            assert_eq!(parity.gpu.effect_moves(&id, &params), moves, "{id:?}");
            assert_eq!(parity.cpu.effect_moves(&id, &params), moves, "{id:?}");
            for side in [Side::Gpu, Side::Cpu] {
                let at = |ticks: i64| {
                    let mut graph = RenderGraph::new(size);
                    let source = graph.add_source(picture.view(side));
                    let node = graph
                        .add_effect(
                            id.clone(),
                            source,
                            params.clone(),
                            EffectRuntime {
                                time: alpha2_time::MediaTime::from_ticks(ticks),
                                ratio: 1.0,
                                ..EffectRuntime::default()
                            },
                        )
                        .expect("effect");
                    graph.set_output(node).expect("output");
                    match side {
                        Side::Gpu => read_rgba8(
                            &parity.gpu,
                            &parity.gpu.execute_graph(&graph).expect("GPU draws"),
                        ),
                        Side::Cpu => parity
                            .cpu
                            .execute_graph(&graph)
                            .expect("CPU draws")
                            .read_rgba8(),
                    }
                };
                assert_eq!(at(0) != at(870_000), moves, "{id:?} at {scale}");
            }
        }
    }
    assert_eq!(
        scaled,
        [
            "alpha2.effect.glitch",
            "alpha2.effect.vhs",
            "alpha2.effect.light-leak",
            "alpha2.effect.wave-warp",
            "alpha2.effect.ripple",
            "alpha2.effect.turbulent-displace",
        ]
    );
}
