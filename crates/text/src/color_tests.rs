use super::*;

const RED: Color = [1.0, 0.0, 0.0, 1.0];
const GREEN: Color = [0.0, 1.0, 0.0, 1.0];
const BLUE: Color = [0.0, 0.0, 1.0, 1.0];
const CLEAR: Color = [0.0; 4];

fn close(actual: Color, expected: Color) -> bool {
    actual
        .iter()
        .zip(expected)
        .all(|(actual, expected)| (actual - expected).abs() < 1e-5)
}

#[test]
fn porter_duff_operators_weigh_each_side_by_the_other_alpha() {
    let half_red = RED.map(|channel| channel * 0.5);
    for (mode, expected) in [
        (CompositeMode::Clear, CLEAR),
        (CompositeMode::Source, half_red),
        (CompositeMode::Destination, BLUE),
        (CompositeMode::SourceOver, [0.5, 0.0, 0.5, 1.0]),
        (CompositeMode::DestinationOver, BLUE),
        (CompositeMode::SourceIn, half_red),
        (CompositeMode::DestinationIn, [0.0, 0.0, 0.5, 0.5]),
        (CompositeMode::SourceOut, CLEAR),
        (CompositeMode::DestinationOut, [0.0, 0.0, 0.5, 0.5]),
        (CompositeMode::SourceAtop, [0.5, 0.0, 0.5, 1.0]),
        (CompositeMode::DestinationAtop, [0.0, 0.0, 0.5, 0.5]),
        (CompositeMode::Xor, [0.0, 0.0, 0.5, 0.5]),
        (CompositeMode::Plus, [0.5, 0.0, 1.0, 1.0]),
    ] {
        let actual = composite(mode, half_red, BLUE);
        assert!(close(actual, expected), "{mode:?}: {actual:?}");
    }
}

#[test]
fn blend_modes_mix_colors_where_both_have_ink() {
    let grey = [0.5, 0.5, 0.5, 1.0];
    for (mode, source, backdrop, expected) in [
        (CompositeMode::Multiply, RED, GREEN, [0.0, 0.0, 0.0, 1.0]),
        (CompositeMode::Screen, RED, GREEN, [1.0, 1.0, 0.0, 1.0]),
        (CompositeMode::Darken, grey, RED, [0.5, 0.0, 0.0, 1.0]),
        (CompositeMode::Lighten, grey, RED, [1.0, 0.5, 0.5, 1.0]),
        (CompositeMode::Difference, grey, RED, [0.5, 0.5, 0.5, 1.0]),
        (CompositeMode::Exclusion, grey, RED, [0.5, 0.5, 0.5, 1.0]),
        (CompositeMode::HardLight, RED, grey, [1.0, 0.0, 0.0, 1.0]),
        (CompositeMode::Overlay, grey, RED, [1.0, 0.0, 0.0, 1.0]),
        // Grey has no saturation to give, and the luminosity of red is 0.3; red lifted to grey's
        // 0.5 is (1.2, 0.2, 0.2), brought back into gamut about its luminosity.
        (CompositeMode::Saturation, grey, RED, [0.3, 0.3, 0.3, 1.0]),
        (
            CompositeMode::Luminosity,
            grey,
            RED,
            [1.0, 2.0 / 7.0, 2.0 / 7.0, 1.0],
        ),
        (
            CompositeMode::Color,
            RED,
            grey,
            [1.0, 2.0 / 7.0, 2.0 / 7.0, 1.0],
        ),
    ] {
        let actual = composite(mode, source, backdrop);
        assert!(close(actual, expected), "{mode:?}: {actual:?}");
    }
    // Over nothing, a blend mode is the source over.
    let actual = composite(CompositeMode::Multiply, RED, CLEAR);
    assert!(close(actual, RED), "{actual:?}");
}

fn line(extend: GradientExtend) -> ColorLine {
    ColorLine {
        stops: vec![(0.25, RED), (0.75, BLUE)],
        extend,
    }
}

#[test]
fn a_color_line_extends_past_its_stops_as_asked() {
    let mixed = |red: f32| [red, 0.0, 1.0 - red, 1.0];
    for (extend, offset, expected) in [
        (GradientExtend::Pad, 0.0, RED),
        (GradientExtend::Pad, 0.5, mixed(0.5)),
        (GradientExtend::Pad, 1.0, BLUE),
        // 0.8 is 1.1 spans along: 0.1 again, or 0.9 back.
        (GradientExtend::Repeat, 0.8, mixed(0.9)),
        (GradientExtend::Reflect, 0.8, mixed(0.1)),
        (GradientExtend::Repeat, 0.2, mixed(0.1)),
        (GradientExtend::Reflect, 0.2, mixed(0.9)),
    ] {
        let actual = line(extend).at(offset);
        assert!(
            close(actual, expected),
            "{extend:?} at {offset}: {actual:?}"
        );
    }
    // Stops at one offset are a hard edge, the later stop after it.
    let edge = ColorLine::of(std::iter::empty(), GradientExtend::Pad);
    assert_eq!(edge.at(0.5), CLEAR);
    let edge = ColorLine {
        stops: vec![(0.0, RED), (0.5, RED), (0.5, BLUE), (1.0, BLUE)],
        extend: GradientExtend::Pad,
    };
    assert_eq!(edge.at(0.49), RED);
    assert_eq!(edge.at(0.5), BLUE);
}

#[test]
fn gradients_run_where_the_table_places_them() {
    let pad = || line(GradientExtend::Pad);
    // p2 straight above p0 makes the color line horizontal, wherever p1 is above it.
    let linear = Fill::Linear {
        start: [0.0, 0.0],
        end: [100.0, 0.0],
        line: pad(),
    };
    assert!(close(linear.at([50.0, 77.0]), [0.5, 0.0, 0.5, 1.0]));
    let radial = Fill::Radial {
        start: [0.0, 0.0],
        start_radius: 0.0,
        end: [0.0, 0.0],
        end_radius: 100.0,
        line: pad(),
    };
    assert!(close(radial.at([0.0, -50.0]), [0.5, 0.0, 0.5, 1.0]));
    // Counter-clockwise from the x axis, y up: a quarter turn of a full sweep is a quarter along.
    let sweep = Fill::Sweep {
        center: [0.0, 0.0],
        start_angle: 0.0,
        end_angle: 360.0,
        line: pad(),
    };
    assert!(close(sweep.at([0.0, 10.0]), RED));
    assert!(close(sweep.at([-10.0, 0.0]), [0.5, 0.0, 0.5, 1.0]));
    assert!(close(sweep.at([0.0, -10.0]), BLUE));
}

#[test]
fn a_two_point_radial_takes_the_larger_circle_through_a_point() {
    // Circles from (0, 0) radius 10 to (100, 0) radius 10: a point on the second is at offset 1.
    assert_eq!(
        radial([0.0, 0.0], 10.0, [100.0, 0.0], 10.0, [100.0, 10.0]),
        Some(1.0)
    );
    // A cone from a point: nothing lies behind its apex.
    assert_eq!(
        radial([0.0, 0.0], 0.0, [100.0, 0.0], 50.0, [-10.0, 0.0]),
        None
    );
}

#[test]
fn a_solid_paint_is_premultiplied_and_a_transform_undoes() {
    let fill = Fill::of(&Paint::Solid(RgbaColor::new(255, 0, 0, 255)), &[]);
    assert!(matches!(fill, Fill::Solid(color) if color == RED));
    let transform = Transform {
        a: 2.0,
        b: 1.0,
        c: -1.0,
        d: 3.0,
        e: 5.0,
        f: -7.0,
    };
    let inverse = invert(transform).expect("invertible");
    let back = apply(inverse, apply(transform, [11.0, 13.0]));
    assert!((back[0] - 11.0).abs() < 1e-4 && (back[1] - 13.0).abs() < 1e-4);
}

#[test]
fn a_color_line_gives_a_color_for_an_offset_past_float_range() {
    for (extend, offset, expected) in [
        (GradientExtend::Pad, f32::INFINITY, BLUE),
        (GradientExtend::Pad, f32::NEG_INFINITY, RED),
        (GradientExtend::Pad, f32::NAN, CLEAR),
        (GradientExtend::Repeat, f32::INFINITY, CLEAR),
        (GradientExtend::Repeat, f32::NEG_INFINITY, CLEAR),
        (GradientExtend::Repeat, f32::NAN, CLEAR),
        (GradientExtend::Reflect, f32::INFINITY, CLEAR),
        (GradientExtend::Reflect, f32::NEG_INFINITY, CLEAR),
        (GradientExtend::Reflect, f32::NAN, CLEAR),
    ] {
        let actual = std::panic::catch_unwind(|| line(extend).at(offset));
        assert!(
            actual.is_ok_and(|actual| close(actual, expected)),
            "{extend:?} at {offset}"
        );
    }
}

#[test]
fn a_color_line_whose_position_overflows_takes_the_pad_end_or_no_color() {
    for (extend, offset, expected) in [
        (GradientExtend::Pad, 2.0e38, BLUE),
        (GradientExtend::Pad, -2.0e38, RED),
        (GradientExtend::Repeat, 2.0e38, CLEAR),
        (GradientExtend::Repeat, -2.0e38, CLEAR),
        (GradientExtend::Reflect, 2.0e38, CLEAR),
        (GradientExtend::Reflect, -2.0e38, CLEAR),
    ] {
        assert_eq!(line(extend).at(offset), expected, "{extend:?} at {offset}");
    }
    for extend in [
        GradientExtend::Pad,
        GradientExtend::Repeat,
        GradientExtend::Reflect,
    ] {
        let single = ColorLine {
            stops: vec![(0.5, GREEN)],
            extend,
        };
        let pad = extend == GradientExtend::Pad;
        assert_eq!(single.at(f32::NAN), CLEAR, "{extend:?}");
        assert_eq!(
            single.at(f32::INFINITY),
            if pad { GREEN } else { CLEAR },
            "{extend:?}"
        );
        assert_eq!(
            single.at(f32::NEG_INFINITY),
            if pad { GREEN } else { CLEAR },
            "{extend:?}"
        );
        assert_eq!(single.at(0.7), GREEN, "{extend:?}");
    }
}

#[test]
fn a_repeating_line_at_a_large_finite_offset_takes_its_fraction() {
    let repeat = line(GradientExtend::Repeat);
    assert!(
        close(repeat.at(1.0e6), repeat.at(0.5)),
        "{:?}",
        repeat.at(1.0e6)
    );
}

fn repeating_fill(transform: Transform, extend: GradientExtend) -> Painting {
    Painting {
        outlines: Vec::new(),
        commands: vec![Command::Fill {
            shape: None,
            transform,
            fill: Fill::Linear {
                start: [0.0, 0.0],
                end: [0.0, 100.0],
                line: line(extend),
            },
        }],
        bounds: Some([0.0, -1000.0, 1000.0, 0.0]),
    }
}

const SIXTEEN_PIXELS: PixelBox = PixelBox {
    left: 0,
    top: 0,
    right: 16,
    bottom: 16,
};

#[test]
fn a_repeating_gradient_under_a_near_singular_scale_draws() {
    // COLR PaintScale takes an F2DOT14 scale, whose smallest step is 2^-14.
    let scale = Transform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0 / 16_384.0,
        e: 0.0,
        f: 0.0,
    };
    let transform = (0..9).fold(Transform::default(), |transform, _| {
        Transform::combine(transform, scale)
    });
    assert_eq!(transform.d, f32::MIN_POSITIVE);
    assert!(invert(transform).is_none());
    let painting = repeating_fill(transform, GradientExtend::Repeat);
    let drawn = std::panic::catch_unwind(|| painting.draw([0.0, 0.0], 0.016, SIXTEEN_PIXELS));
    assert!(drawn.is_ok(), "drawing the gradient panicked");
}

#[test]
fn a_repeating_gradient_under_a_large_finite_inverse_draws() {
    let stretch = Transform {
        a: 16_384.0,
        b: 0.0,
        c: 0.0,
        d: 1.0 / 32_768.0,
        e: 0.0,
        f: 0.0,
    };
    let transform = (0..8).fold(Transform::default(), |transform, _| {
        Transform::combine(transform, stretch)
    });
    assert!(invert(transform).is_some());
    for extend in [GradientExtend::Repeat, GradientExtend::Reflect] {
        let painting = repeating_fill(transform, extend);
        let drawn = std::panic::catch_unwind(|| painting.draw([0.0, 0.0], 0.016, SIXTEEN_PIXELS));
        assert!(drawn.is_ok(), "drawing the {extend:?} gradient panicked");
    }
}

#[test]
fn a_transform_just_past_the_singular_tolerance_inverts() {
    let transform = Transform {
        a: 1.0 / 131_072.0,
        b: 0.0,
        c: 0.0,
        d: 1.0 / 262_144.0,
        e: 0.0,
        f: 0.0,
    };
    let inverse = invert(transform).expect("invertible");
    let back = apply(inverse, apply(transform, [11.0, 13.0]));
    assert!((back[0] - 11.0).abs() < 1e-4 && (back[1] - 13.0).abs() < 1e-4);
    let singular = Transform {
        d: 1.0 / 524_288.0,
        ..transform
    };
    assert!(invert(singular).is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn a_layered_and_clipped_painting_stays_within_the_counted_bytes() {
    crate::tests::run_alone("color::tests::layered_and_clipped_painting_peak_memory");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run alone in a child process by a_layered_and_clipped_painting_stays_within_the_counted_bytes"]
fn layered_and_clipped_painting_peak_memory() {
    let peak_kib = || {
        std::fs::read_to_string("/proc/self/status")
            .expect("status")
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|value| {
                value
                    .trim()
                    .trim_end_matches("kB")
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .expect("peak")
    };
    let side = 512_u16;
    let corners = [
        [0.0, 0.0],
        [f32::from(side), 0.0],
        [f32::from(side), f32::from(side)],
        [0.0, f32::from(side)],
    ];
    let square = Outline {
        segments: (0..4)
            .map(|index| Segment::Line(corners[index], corners[(index + 1) % 4]))
            .collect(),
        bounds: Some([0.0, 0.0, f32::from(side), f32::from(side)]),
        contours: vec![0],
    };
    let shape = Shape {
        outline: 0,
        transform: Transform::default(),
    };
    let fill = || Command::Fill {
        shape: None,
        transform: Transform::default(),
        fill: Fill::Solid([0.5, 0.0, 0.0, 0.5]),
    };
    let mut commands = Vec::new();
    for _ in 0..MAX_PAINT_LAYERS {
        commands.push(fill());
        commands.push(Command::PushLayer(CompositeMode::SourceOver));
    }
    commands.extend((0..40).map(|_| Command::PushClip(shape)));
    commands.push(fill());
    commands.extend((0..40).map(|_| Command::PopClip));
    commands.extend((0..MAX_PAINT_LAYERS).map(|_| Command::PopLayer));
    let painting = Painting {
        outlines: vec![square],
        commands,
        bounds: Some([0.0, 0.0, f32::from(side), f32::from(side)]),
    };
    let pixels = PixelBox {
        left: 0,
        top: 0,
        right: i64::from(side),
        bottom: i64::from(side),
    };
    let counted = u64::from(side) * u64::from(side) * painting.bytes_per_pixel();
    std::fs::write("/proc/self/clear_refs", "5").expect("peak reset");
    let before = peak_kib();
    let drawn = painting.draw([0.0, f32::from(side)], 1.0, pixels);
    let grown = (peak_kib().saturating_sub(before)) * 1024;
    assert!(drawn.iter().any(|byte| *byte != 0));
    assert!(
        grown <= 2 * counted,
        "the peak grew by {grown} bytes against {counted} counted"
    );
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a clamped channel is a byte"
)]
fn draw_over_the_whole_box(
    painting: &Painting,
    origin: [f32; 2],
    scale: f32,
    pixels: PixelBox,
) -> Vec<u8> {
    let place = Place::of(origin, scale, pixels);
    let count = place.width * place.height;
    let coverage = |shape: Shape| {
        let raster = painting.outlines[shape.outline].raster(place.width, place.height, |at| {
            place.pixel(apply(shape.transform, at))
        });
        let mut coverage = vec![0.0_f32; count];
        raster.read(|index, value| coverage[index] = value.min(1.0));
        coverage
    };
    let pop_layer = |layers: &mut Vec<(Vec<Color>, CompositeMode)>, clip: Option<&Vec<f32>>| {
        if layers.len() < 2 {
            return;
        }
        let (source, mode) = layers.pop().expect("two layers");
        let backdrop = &mut layers.last_mut().expect("one layer").0;
        for (index, (pixel, source)) in backdrop.iter_mut().zip(source).enumerate() {
            let mixed = composite(mode, source, *pixel);
            let within = clip.map_or(1.0, |clip| clip[index]);
            *pixel = if within >= 1.0 {
                mixed
            } else {
                std::array::from_fn(|channel| {
                    pixel[channel] + (mixed[channel] - pixel[channel]) * within
                })
            };
        }
    };
    let mut layers = vec![(vec![[0.0_f32; 4]; count], CompositeMode::SourceOver)];
    let mut clips = Vec::<Vec<f32>>::new();
    for command in &painting.commands {
        match command {
            Command::Fill {
                shape,
                transform,
                fill,
            } => {
                let Some(inverse) = invert(*transform) else {
                    continue;
                };
                let within = shape.map(coverage);
                let clip = clips.last();
                let layer = &mut layers.last_mut().expect("the base layer stays").0;
                for (index, pixel) in layer.iter_mut().enumerate() {
                    let mut covered = clip.map_or(1.0, |clip| clip[index]);
                    if let Some(within) = &within {
                        covered *= within[index];
                    }
                    if covered <= 0.0 {
                        continue;
                    }
                    let at = place.font_point(index % place.width, index / place.width);
                    *pixel = composite(
                        CompositeMode::SourceOver,
                        fill.at(apply(inverse, at)).map(|channel| channel * covered),
                        *pixel,
                    );
                }
            }
            Command::PushClip(shape) => {
                let mut coverage = coverage(*shape);
                if let Some(outer) = clips.last() {
                    for (value, outer) in coverage.iter_mut().zip(outer) {
                        *value *= outer;
                    }
                }
                clips.push(coverage);
            }
            Command::PopClip => {
                clips.pop();
            }
            Command::PushLayer(mode) => layers.push((vec![[0.0; 4]; count], *mode)),
            Command::PopLayer => pop_layer(&mut layers, clips.last()),
        }
    }
    while layers.len() > 1 {
        pop_layer(&mut layers, None);
    }
    layers[0]
        .0
        .iter()
        .flat_map(|color| color.map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8))
        .collect()
}

const EVERY_MODE: [CompositeMode; 28] = [
    CompositeMode::Clear,
    CompositeMode::Source,
    CompositeMode::Destination,
    CompositeMode::SourceOver,
    CompositeMode::DestinationOver,
    CompositeMode::SourceIn,
    CompositeMode::DestinationIn,
    CompositeMode::SourceOut,
    CompositeMode::DestinationOut,
    CompositeMode::SourceAtop,
    CompositeMode::DestinationAtop,
    CompositeMode::Xor,
    CompositeMode::Plus,
    CompositeMode::Screen,
    CompositeMode::Overlay,
    CompositeMode::Darken,
    CompositeMode::Lighten,
    CompositeMode::ColorDodge,
    CompositeMode::ColorBurn,
    CompositeMode::HardLight,
    CompositeMode::SoftLight,
    CompositeMode::Difference,
    CompositeMode::Exclusion,
    CompositeMode::Multiply,
    CompositeMode::Hue,
    CompositeMode::Saturation,
    CompositeMode::Color,
    CompositeMode::Luminosity,
];

#[test]
fn a_painting_draws_the_same_bytes_and_a_large_one_the_same_to_rounding() {
    let origin = [0.375, 40.25];
    let same = |painting: &Painting, scale: f32, what: &str| {
        let pixels = PixelBox::of(painting.bounds().expect("bounds"), origin, scale);
        let drawn = painting.draw(origin, scale, pixels);
        let whole = draw_over_the_whole_box(painting, origin, scale, pixels);
        let apart = drawn
            .iter()
            .zip(&whole)
            .filter(|(drawn, whole)| drawn != whole)
            .map(|(drawn, whole)| drawn.abs_diff(*whole))
            .collect::<Vec<_>>();
        let large = painting.commands.len() * drawn.len() / 4 > WHOLE_BOX_PIXELS;
        let allowed = if large { drawn.len() / 1_000 } else { 0 };
        assert!(
            apart.len() <= allowed && apart.iter().all(|apart| *apart == 1),
            "{what} at {scale}: {apart:?}"
        );
        large
    };
    let bytes = std::fs::read("../../tests/fonts/Alpha2FixtureEmojiColr.ttf").expect("fixture");
    let face = ttf_parser::Face::parse(&bytes, 0).expect("parses");
    let mut paintings = [0, 0];
    for glyph in 0..face.number_of_glyphs() {
        for (size, shear) in [(17.0, 0.25), (90.0, 0.0)] {
            if let Some(painting) = Painting::of(&face, glyph, [40, 80, 120, 255], shear) {
                let scale = size / f32::from(face.units_per_em());
                let large = same(&painting, scale, &format!("glyph {glyph}"));
                paintings[usize::from(large)] += 1;
            }
        }
    }
    assert!(paintings.iter().all(|count| *count > 4), "{paintings:?}");

    let square = |x: f32, y: f32, side: f32| {
        let corners = [[x, y], [x + side, y], [x + side, y + side], [x, y + side]];
        Outline {
            segments: (0..4)
                .map(|index| Segment::Line(corners[index], corners[(index + 1) % 4]))
                .collect(),
            bounds: Some([x, y, x + side, y + side]),
            contours: vec![0],
        }
    };
    let shape = |outline: usize| Shape {
        outline,
        transform: Transform {
            b: 0.125,
            ..Transform::default()
        },
    };
    let fill = |outline: usize, color: Color| Command::Fill {
        shape: Some(shape(outline)),
        transform: Transform::default(),
        fill: Fill::Solid(color),
    };
    for mode in EVERY_MODE {
        for clipped in [false, true] {
            let mut commands = vec![
                fill(0, [0.5, 0.25, 0.125, 0.75]),
                Command::PushLayer(CompositeMode::SourceOver),
                fill(1, [0.0, 0.5, 0.25, 0.5]),
                Command::PushLayer(mode),
                fill(2, [0.6, 0.1, 0.3, 0.8]),
            ];
            if clipped {
                commands.insert(4, Command::PushClip(shape(3)));
                commands.push(Command::PushClip(shape(1)));
            }
            commands.extend([
                Command::PopLayer,
                Command::PushLayer(mode),
                fill(3, [0.2, 0.2, 0.2, 0.4]),
            ]);
            let painting = Painting {
                outlines: vec![
                    square(0.0, 0.0, 40.0),
                    square(5.0, 5.0, 20.0),
                    square(15.0, 10.0, 24.0),
                    square(12.0, 2.0, 9.0),
                ],
                commands,
                bounds: Some([0.0, 0.0, 40.0, 45.0]),
            };
            for (scale, large) in [(0.9, false), (6.5, true)] {
                let what = format!("{mode:?}, clipped {clipped}");
                assert_eq!(same(&painting, scale, &what), large);
            }
        }
    }
}
