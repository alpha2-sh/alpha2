use std::cell::Cell;

use super::super::*;
use super::{identity_states, request};
use crate::raster::{BoxLayer, box_layers, run_cover};
use crate::types::caster_planes;

type Composed = (Vec<u8>, Option<Vec<u8>>, Vec<Vec<u8>>);

std::thread_local! {
    #[cfg_attr(
        target_os = "android",
        allow(
            clippy::missing_const_for_thread_local,
            reason = "clippy misreads the emulated-TLS expansion on Android"
        )
    )]
    static COMPARED: Cell<Option<usize>> = const { Cell::new(None) };
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn every_pixel_while_comparing(
    request: &TextRasterRequest,
    coverage: &[u8],
    colors: Option<&[u8]>,
    width: u32,
    margin: [u32; 2],
    line_boxes: &[(f32, f32, f32, f32)],
    boxes: (&[paint::RunBox], &[BoxLayer<'_>], &[animated::BoxPiece]),
    highlight: &[[f32; 4]],
    bands: &[Vec<u8>],
    look: &impl PixelLook,
) -> Option<Composed> {
    let compared = COMPARED.get()?;
    COMPARED.set(Some(compared + 1));
    Some(compose_every_pixel(
        request, coverage, colors, width, margin, line_boxes, boxes, highlight, bands, look,
    ))
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::too_many_arguments,
    clippy::too_many_lines
)]
fn compose_every_pixel(
    request: &TextRasterRequest,
    coverage: &[u8],
    colors: Option<&[u8]>,
    width: u32,
    margin: [u32; 2],
    line_boxes: &[(f32, f32, f32, f32)],
    (run_boxes, run_layers, pieces): (&[paint::RunBox], &[BoxLayer<'_>], &[animated::BoxPiece]),
    highlight: &[[f32; 4]],
    bands: &[Vec<u8>],
    look: &impl PixelLook,
) -> (Vec<u8>, Option<Vec<u8>>, Vec<Vec<u8>>) {
    let (background, highlight) = box_layers(request, margin, line_boxes, highlight);
    let split = request.split_background
        && (background.is_some()
            || !run_boxes.is_empty()
            || !run_layers.is_empty()
            || highlight.is_some());
    let mut split_plane = split.then(|| vec![0_u8; coverage.len() * 4]);
    let mut casters = vec![vec![0_u8; coverage.len() * 4]; caster_planes(request)];
    let mut windows = vec![(0, 0); run_layers.len()];
    let [margin_x, margin_y] = margin.map(|margin| margin as f32);
    let mut row_runs = Vec::<&paint::RunBox>::new();
    let mut row_pieces = Vec::<&animated::BoxPiece>::new();
    let mut samples = Vec::new();
    let mut rgba8 = vec![0_u8; coverage.len() * 4];
    let (mut first, mut last) = (0, 0);
    for (index, text) in coverage.iter().copied().enumerate() {
        let mut pixel = [0_u32; 4];
        let x = (index % width as usize) as f32;
        let y = (index / width as usize) as f32;
        if !run_boxes.is_empty() && index % width as usize == 0 {
            row_runs.clear();
            row_runs.extend(
                run_boxes
                    .iter()
                    .filter(|run| margin_y + run.top < y + 1.0 && margin_y + run.bottom > y),
            );
        }
        if let Some((background, boxes, gradients)) =
            background.as_ref().filter(|_| !pieces.is_empty())
        {
            if index % width as usize == 0 {
                row_pieces.clear();
                row_pieces.extend(pieces.iter().filter(|piece| {
                    margin_y + piece.reach[1] < y + 1.0 && margin_y + piece.reach[3] > y
                }));
            }
            samples.clear();
            samples.extend(
                row_pieces
                    .iter()
                    .filter(|piece| {
                        margin_x + piece.reach[0] < x + 1.0 && margin_x + piece.reach[2] > x
                    })
                    .filter_map(|piece| piece.sample([x, y], [margin_x, margin_y])),
            );
            if !samples.is_empty() {
                pixel = boxes::paint_pieces(background, boxes, gradients, &samples);
            }
        } else if let Some((background, boxes, gradients)) = &background {
            if index % width as usize == 0 {
                while first < boxes.len() && boxes[first].bottom <= y {
                    first += 1;
                }
                last = last.max(first);
                while last < boxes.len() && boxes[last].top < y + 1.0 {
                    last += 1;
                }
            }
            let gradients = gradients.get(first..last).unwrap_or_default();
            pixel = boxes::paint(background, &boxes[first..last], gradients, [x, y]);
        }
        if let Some(run) = run_cover(&row_runs, [margin_x, margin_y], [x, y]) {
            pixel = over(run, pixel);
        }
        for ((run_box, shapes, gradients), (first, last)) in run_layers.iter().zip(&mut windows) {
            if index % width as usize == 0 {
                while *first < shapes.len() && shapes[*first].bottom <= y {
                    *first += 1;
                }
                *last = (*last).max(*first);
                while *last < shapes.len() && shapes[*last].top < y + 1.0 {
                    *last += 1;
                }
            }
            if first < last {
                let gradients = gradients.get(*first..*last).unwrap_or_default();
                let boxed = boxes::paint(run_box, &shapes[*first..*last], gradients, [x, y]);
                if boxed[3] > 0 {
                    pixel = over(boxed, pixel);
                }
            }
        }
        if let Some((look, boxes, gradients)) = &highlight {
            let lit = boxes::paint(look, boxes, gradients, [x, y]);
            if lit[3] > 0 {
                pixel = over(lit, pixel);
            }
        }
        if let Some(plane) = &mut split_plane {
            for (channel, value) in pixel.iter().enumerate() {
                plane[index * 4 + channel] = (*value).min(255) as u8;
            }
            pixel = [0; 4];
        }
        let glyphs = |mut pixel: [u32; 4], caster: Option<u8>| {
            let takes = |layer| caster.is_none_or(|caster| look.caster(layer, index) == caster);
            for (stroke, band) in bands.iter().enumerate().rev() {
                if band[index] > 0 && takes(GlyphLayer::Band(stroke)) {
                    pixel = over(premultiplied(look.band(stroke, index), band[index]), pixel);
                }
            }
            if text > 0 && takes(GlyphLayer::Fill) {
                let fill = look.fill(index, [x + 0.5 - margin_x, y + 0.5 - margin_y]);
                pixel = over(premultiplied(fill, text), pixel);
            }
            if let Some(colors) = colors {
                let color = &colors[index * 4..][..4];
                if color[3] > 0 && takes(GlyphLayer::Color) {
                    let opacity = look.color_alpha(index);
                    pixel = over(
                        std::array::from_fn(|channel| u32::from(color[channel]) * opacity / 255),
                        pixel,
                    );
                }
            }
            pixel
        };
        for (caster, plane) in casters.iter_mut().enumerate() {
            let caster = u8::try_from(caster).ok();
            let mut alone = glyphs([0; 4], caster);
            if let Some(fade) = look.fade(index, caster) {
                alone = alone.map(|value| (value * fade + 127) / 255);
            }
            for (channel, value) in alone.iter().enumerate() {
                plane[index * 4 + channel] = (*value).min(255) as u8;
            }
        }
        let fade = look.fade(index, None);
        let boxes = pixel;
        if fade.is_some() {
            pixel = [0; 4];
        }
        pixel = glyphs(pixel, None);
        if let Some(fade) = fade {
            pixel = over(pixel.map(|value| (value * fade + 127) / 255), boxes);
        }
        for (channel, value) in pixel.iter().enumerate() {
            rgba8[index * 4 + channel] = (*value).min(255) as u8;
        }
    }
    (rgba8, split_plane, casters)
}

fn backgrounds() -> Vec<Option<TextBackground>> {
    let plain = TextBackground::padded([10, 20, 200, 200], 3.5);
    let gradient = gradient();
    vec![
        None,
        Some(plain.clone()),
        Some(TextBackground {
            radius: 6.0,
            border: Some(TextBoxBorder {
                width: 1.5,
                color: [250, 250, 0, 180],
                dash: Some(TextBoxDash {
                    pattern: vec![4.0, 2.0],
                    offset: 1.0,
                }),
            }),
            gradient: Some(gradient),
            offset: [4.0, -3.0],
            ..plain.clone()
        }),
        Some(TextBackground {
            extent: BoxExtent::Block,
            ..plain.clone()
        }),
        Some(TextBackground {
            follow: BoxFollow::Units,
            radius: 4.0,
            ..plain
        }),
    ]
}

fn gradient() -> TextGradient {
    let stop = |offset, color| TextGradientStop { offset, color };
    TextGradient {
        kind: TextGradientKind::Linear {
            start: [0.0, 0.0],
            end: [1.0, 1.0],
        },
        stops: vec![
            stop(0.0, [1.0, 0.2, 0.1, 0.9]),
            stop(1.0, [0.1, 0.3, 1.0, 0.4]),
        ],
        spread: TextSpread::Pad,
    }
}

fn spans(base: &TextRasterRequest, kind: usize) -> Vec<TextSpan> {
    let span = |bytes: Range<usize>, caster: u8| TextSpan {
        bytes,
        font_family: None,
        font_weight: 400,
        synthesize_bold: false,
        font_style: FontStyle::Normal,
        font_size: base.font_size,
        letter_spacing: 0.0,
        fill: TextFill::Solid([200, 30, 60, 170]),
        strokes: base.strokes.clone(),
        background_color: None,
        background: None,
        caster,
        underline: false,
        line_through: false,
    };
    let whole = 0..base.text.len();
    match kind {
        0 => Vec::new(),
        1 => vec![span(whole, 1)],
        _ => vec![
            TextSpan {
                background_color: Some([0, 90, 0, 120]),
                underline: true,
                ..span(0..2, 0)
            },
            TextSpan {
                background: Some(TextBackground {
                    radius: 3.0,
                    ..TextBackground::padded([90, 0, 90, 220], 2.0)
                }),
                ..span(3..whole.end, 2)
            },
        ],
    }
}

fn states(rasterizer: &TextRasterizer, request: &TextRasterRequest) -> Vec<ClusterState> {
    let mut states = identity_states(rasterizer, request);
    states[0].rotation = 0.3;
    states[1].opacity = 0.4;
    states[1].scale = [1.4, 0.8];
    states[2].offset = [9.0, -12.0];
    states[3].opacity = 0.0;
    states[4].opacity = 0.7;
    states[4].reveals[0] = Some(RevealEdge {
        direction: [1.0, 0.5],
        progress: 0.6,
        feather: 2.0,
    });
    states
}

#[test]
fn compose_matches_the_full_loop() {
    let font = |name: &str, family: &str| TextFont {
        family: family.into(),
        bytes: std::fs::read(format!("../../tests/fonts/{name}"))
            .expect("fixture")
            .into(),
        face_index: 0,
    };
    let mut rasterizer = TextRasterizer::new(vec![
        font("Alpha2Fixture.ttf", "Fixture"),
        font("Alpha2FixtureEmojiColr.ttf", "Emoji"),
    ])
    .expect("registers");
    let strokes = [([0, 0, 0, 255], 1.5), ([250, 120, 0, 130], 2.0)]
        .map(|(color, width)| TextStroke { color, width })
        .to_vec();
    let mut version = 1;
    COMPARED.set(Some(0));
    for background in backgrounds() {
        for choice in 0..24_usize {
            let base = TextRasterRequest {
                background: background.clone(),
                strokes: if choice % 2 == 0 {
                    Vec::new()
                } else {
                    strokes.clone()
                },
                split_background: choice % 4 < 2,
                highlight: (choice % 3 == 0).then(|| TextHighlightRequest {
                    look: TextBackground::padded([255, 255, 0, 150], 1.0),
                    steps: vec![(0..2, 1.0), (3..6, 0.4)],
                }),
                fill: match choice % 5 {
                    0 => TextFill::Gradient(gradient()),
                    1 => TextFill::Solid([255, 255, 255, 90]),
                    _ => TextFill::Solid([240, 240, 230, 255]),
                },
                max_width: if choice % 7 == 0 { 180.0 } else { 0.0 },
                ..request("ab cd\n\u{1f44d} e", 18.0)
            };
            for kind in 0..3 {
                version += 2;
                let mut request = TextRasterRequest {
                    spans: spans(&base, kind),
                    content_version: version,
                    ..base.clone()
                };
                let states = states(&rasterizer, &request);
                rasterizer.rasterize(&request).expect("draws");
                request.content_version += 1;
                rasterizer
                    .rasterize_animated(&request, &states)
                    .expect("draws");
            }
        }
    }
    assert_eq!(COMPARED.replace(None), Some(5 * 24 * 3 * 2));
}

#[test]
fn compose_costs_its_ink_not_its_box() {
    alpha2_scaling_support::assert_growth_below(
        "a word in a wider box",
        250,
        5,
        |width| (super::fixture(), width),
        |(rasterizer, width)| {
            #[expect(clippy::cast_precision_loss, reason = "at most 2,000")]
            let request = TextRasterRequest {
                max_width: *width as f32,
                ..super::painted_layers::next_request("Hello", 60.0)
            };
            drop(rasterizer.rasterize(&request).expect("draws"));
        },
    );
}
