use super::cpu_parity::{Parity, Side};
use crate::{EffectId, EffectParams, EffectRuntime, ParamValue, RenderSize};

const SIDES: [(&str, Side); 2] = [("GPU", Side::Gpu), ("CPU", Side::Cpu)];

fn white(size: RenderSize, alpha: impl Fn(f64, f64) -> f64) -> Vec<u8> {
    (0..size.height)
        .flat_map(|y| (0..size.width).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a level of 0..=255"
            )]
            let level = (alpha(f64::from(x) + 0.5, f64::from(y) + 0.5).clamp(0.0, 1.0) * 255.0)
                .round() as u8;
            [level; 4]
        })
        .collect()
}

fn outlined(
    parity: &Parity,
    side: Side,
    canvas: RenderSize,
    pixels: &[u8],
    width: f32,
    color: [f32; 4],
) -> Vec<u8> {
    let picture = parity.picture(canvas, pixels);
    parity.pixels(side, canvas, |graph, side| {
        let source = graph.add_source(picture.view(side));
        graph.add_effect(
            EffectId::from_static("alpha2.effect.outline", 1),
            source,
            EffectParams::new()
                .with("width", ParamValue::Float(width))
                .with("color", ParamValue::Color(color)),
            EffectRuntime::default(),
        )
    })
}

#[test]
fn an_outline_without_width_changes_nothing() {
    let parity = Parity::new();
    let size = RenderSize::new(256, 16).expect("size");
    let ramp = white(size, |x, _| 1.0 - (x - 0.5) / 255.0);
    for (name, side) in SIDES {
        let drawn = outlined(&parity, side, size, &ramp, 0.0, [1.0, 0.2, 0.1, 1.0]);
        assert_eq!(drawn, ramp, "{name}");
    }
}

#[test]
fn a_wide_outline_of_a_thin_line_has_no_holes() {
    let parity = Parity::new();
    for (width, height) in [(1920, 1080), (3840, 2160)] {
        let size = RenderSize::new(width, height).expect("size");
        let (w, h) = (f64::from(width), f64::from(height));
        for (from, to) in [
            ([w * 0.3 + 0.5, h * 0.2], [w * 0.3 + 0.5, h * 0.8]),
            ([w * 0.4, h * 0.2], [w * 0.6, h * 0.75]),
        ] {
            let along = [to[0] - from[0], to[1] - from[1]];
            let length = libm::hypot(along[0], along[1]);
            let distance = |x: f64, y: f64| {
                let part =
                    ((x - from[0]) * along[0] + (y - from[1]) * along[1]) / (length * length);
                let part = part.clamp(0.0, 1.0);
                libm::hypot(x - from[0] - along[0] * part, y - from[1] - along[1] * part)
            };
            let line = white(size, |x, y| 2.0 - distance(x, y));
            for (name, side) in SIDES {
                let drawn = outlined(&parity, side, size, &line, 0.03, [1.0; 4]);
                let solid = 1.5 + 0.03 * h - 4.0;
                let (pixels, _) = drawn.as_chunks::<4>();
                let hole = (0..height)
                    .flat_map(|y| (0..width).map(move |x| (x, y)))
                    .zip(pixels)
                    .find(|((x, y), pixel)| {
                        pixel[3] < 250 && distance(f64::from(*x) + 0.5, f64::from(*y) + 0.5) < solid
                    });
                assert_eq!(hole, None, "{name} at {width}x{height}, line to {to:?}");
            }
        }
    }
}

#[test]
fn the_default_outline_of_an_opaque_shape_is_two_rings_of_taps() {
    let parity = Parity::new();
    let size = RenderSize::new(480, 1080).expect("size");
    let (wide, high) = (480_i32, 1080_i32);
    let pictures = [
        white(size, |x, y| {
            f64::from((x - 240.0).abs() < 100.0 && (y - 300.0).abs() < 100.0)
        }),
        white(size, |x, y| 100.5 - libm::hypot(x - 240.0, y - 700.0)),
    ];
    for (shape, picture) in ["square", "disc"].iter().zip(&pictures) {
        let alpha = |x: i32, y: i32| {
            let (x, y) = (x.clamp(0, wide - 1), y.clamp(0, high - 1));
            let index = usize::try_from(y * wide + x).expect("inside") * 4 + 3;
            f64::from(picture[index])
        };
        #[expect(clippy::cast_possible_truncation, reason = "a few pixels")]
        let sampled = |x: f64, y: f64| {
            let (left, top) = (x.floor(), y.floor());
            let (across, down) = (x - left, y - top);
            let (left, top) = (left as i32, top as i32);
            let row = |y: i32| alpha(left, y) * (1.0 - across) + alpha(left + 1, y) * across;
            row(top) * (1.0 - down) + row(top + 1) * down
        };
        let reach = 0.004 * f64::from(high);
        let taps = parity.gpu.quality_controls().max_filter_samples;
        let expected = |x: i32, y: i32| {
            let own = alpha(x, y);
            let cover = (0..taps).fold(own, |cover, tap| {
                let angle = f64::from(tap) * std::f64::consts::TAU / f64::from(taps);
                let ring = if tap % 2 == 1 { 0.5 } else { 1.0 } * reach;
                cover.max(sampled(
                    f64::from(x) + libm::cos(angle) * ring,
                    f64::from(y) + libm::sin(angle) * ring,
                ))
            });
            own + cover * (1.0 - own / 255.0)
        };
        for (name, side) in SIDES {
            let drawn = outlined(&parity, side, size, picture, 0.004, [1.0; 4]);
            let (pixels, _) = drawn.as_chunks::<4>();
            for ((x, y), pixel) in (0..high)
                .flat_map(|y| (0..wide).map(move |x| (x, y)))
                .zip(pixels)
            {
                let (is, was) = (f64::from(pixel[3]), expected(x, y));
                assert!(
                    (is - was).abs() <= 2.5,
                    "{name} {shape} at {x}, {y}: {is} for {was}"
                );
            }
        }
    }
}
