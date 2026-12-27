use std::ops::Range;

use crate::animated;
use crate::boxes;
use crate::coverage::Window;
use crate::gradient;
use crate::paint;
use crate::row_spans::RowSpans;
use crate::runs;
use crate::types::{TextBackground, TextFill, TextRasterRequest, TextStroke, caster_planes};

/// Max-combines a glyph's coverage into the mask so overlapping glyphs never erase each other.
pub(crate) fn place_glyph(
    mask: &mut [u8],
    width: u32,
    height: u32,
    origin_x: i64,
    origin_y: i64,
    glyph_width: usize,
    alpha: &[u8],
) {
    for (index, coverage) in alpha.iter().copied().enumerate() {
        let x = origin_x + i64::try_from(index % glyph_width.max(1)).unwrap_or(0);
        let y = origin_y + i64::try_from(index / glyph_width.max(1)).unwrap_or(0);
        if x < 0 || y < 0 || x >= i64::from(width) || y >= i64::from(height) {
            continue;
        }
        let pixel =
            u64::try_from(y).unwrap_or(0) * u64::from(width) + u64::try_from(x).unwrap_or(0);
        let slot = &mut mask[usize::try_from(pixel).unwrap_or(0)];
        *slot = (*slot).max(coverage);
    }
}

/// Composites a color glyph over the color layer; later glyphs go on top.
pub(crate) fn place_color_glyph(
    colors: &mut [u8],
    width: u32,
    height: u32,
    origin_x: i64,
    origin_y: i64,
    glyph_width: usize,
    rgba8: &[u8],
) {
    for (index, source) in rgba8.as_chunks::<4>().0.iter().enumerate() {
        let x = origin_x + i64::try_from(index % glyph_width.max(1)).unwrap_or(0);
        let y = origin_y + i64::try_from(index / glyph_width.max(1)).unwrap_or(0);
        if x < 0 || y < 0 || x >= i64::from(width) || y >= i64::from(height) || source[3] == 0 {
            continue;
        }
        let pixel =
            u64::try_from(y).unwrap_or(0) * u64::from(width) + u64::try_from(x).unwrap_or(0);
        let slot = &mut colors[usize::try_from(pixel).unwrap_or(0) * 4..][..4];
        let blended = over(
            std::array::from_fn(|channel| u32::from(source[channel])),
            std::array::from_fn(|channel| u32::from(slot[channel])),
        );
        for (byte, value) in slot.iter_mut().zip(blended) {
            *byte = u8::try_from(value.min(255)).unwrap_or(u8::MAX);
        }
    }
}

impl TextRasterRequest {
    /// Whole pixels the strokes or background reach past the layout box, horizontally and
    /// vertically. The texture margin ([`alpha2_media::TextTexture::layout_x`]) adds room for ink
    /// overflow to this.
    #[must_use]
    pub fn decoration_margin(&self) -> [u32; 2] {
        let (outline, padding) = decoration_extents(self);
        padding.map(|padding| outline.max(padding))
    }
}

/// Whole-pixel reach of the outermost stroke past the ink, and of the background past the box
/// horizontally and vertically.
pub(crate) fn decoration_extents(request: &TextRasterRequest) -> (u32, [u32; 2]) {
    let outline = stroke_radius(&request.strokes).map_or(0, disc_extent);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let padding = request
        .background
        .iter()
        .chain(request.highlight.as_ref().map(|highlight| &highlight.look))
        .fold([0; 2], |held, background| {
            let reach = background.reach().map(|side| side.ceil() as u32);
            [held[0].max(reach[0]), held[1].max(reach[1])]
        });
    (outline, padding)
}

/// Sum of stroke widths, in order; `None` without strokes.
pub(crate) fn stroke_radius(strokes: &[TextStroke]) -> Option<f32> {
    let mut radius = None;
    for stroke in strokes {
        radius = Some(radius.unwrap_or(0.0) + stroke.width);
    }
    radius
}

pub(crate) fn dilation_taps(width: u64, height: u64, strokes: &[TextStroke]) -> u64 {
    let pixels = width.saturating_mul(height);
    let mut radius = 0.0;
    strokes.iter().fold(0, |taps: u64, stroke| {
        radius += stroke.width;
        taps.saturating_add(pixels.saturating_mul(2 * u64::from(disc_extent(radius)) + 1))
    })
}

/// Integer radius of the disc a band of radius `width` dilates by.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn disc_extent(width: f32) -> u32 {
    (width + 0.5).ceil() as u32
}

/// Premultiplies `color` by `coverage`, truncating each product to a byte. Pinned rasters
/// depend on this truncation.
pub(crate) fn premultiplied(color: [u8; 4], coverage: u8) -> [u32; 4] {
    let alpha = u32::from(coverage) * u32::from(color[3]) / 255;
    [
        u32::from(color[0]) * alpha / 255,
        u32::from(color[1]) * alpha / 255,
        u32::from(color[2]) * alpha / 255,
        alpha,
    ]
}

pub(crate) fn over(source: [u32; 4], destination: [u32; 4]) -> [u32; 4] {
    let keep = 255 - source[3];
    std::array::from_fn(|channel| source[channel] + (destination[channel] * keep + 127) / 255)
}

#[derive(Copy, Clone, Debug)]
pub(crate) enum GlyphLayer {
    Fill,
    Color,
    Band(usize),
}

pub(crate) trait PixelLook {
    /// Straight sRGB fill at `index`; `point` is the pixel center in the layout box.
    fn fill(&self, index: usize, point: [f32; 2]) -> [u8; 4];
    fn band(&self, stroke: usize, index: usize) -> [u8; 4];
    /// 8-bit opacity applied to the glyph layers together, of those in `caster` when given;
    /// `None` for opaque.
    fn fade(&self, _index: usize, _caster: Option<u8>) -> Option<u32> {
        None
    }
    fn color_alpha(&self, index: usize) -> u32;
    fn caster(&self, _layer: GlyphLayer, _index: usize) -> u8 {
        0
    }
    fn caster_of_every_layer(&self) -> Option<u8> {
        Some(0)
    }
}

pub(crate) struct RequestLook<'a> {
    pub(crate) foreground: [u8; 4],
    pub(crate) gradient: Option<gradient::PreparedGradient<'a>>,
    pub(crate) strokes: &'a [TextStroke],
}

impl<'a> RequestLook<'a> {
    pub(crate) fn of(request: &'a TextRasterRequest, layout_size: [f32; 2]) -> Self {
        Self::painting(&request.fill, &request.strokes, layout_size)
    }

    pub(crate) fn painting(
        fill: &'a TextFill,
        strokes: &'a [TextStroke],
        layout_size: [f32; 2],
    ) -> Self {
        Self {
            foreground: fill.foreground(),
            gradient: match fill {
                TextFill::Solid(_) => None,
                TextFill::Gradient(gradient) => Some(gradient.prepared(layout_size)),
            },
            strokes,
        }
    }
}

impl PixelLook for RequestLook<'_> {
    #[inline]
    fn fill(&self, _: usize, point: [f32; 2]) -> [u8; 4] {
        self.gradient
            .as_ref()
            .map_or(self.foreground, |gradient| gradient.rgba8_at(point))
    }

    #[inline]
    fn band(&self, stroke: usize, _: usize) -> [u8; 4] {
        self.strokes
            .get(stroke)
            .map_or([0; 4], |stroke| stroke.color)
    }

    fn color_alpha(&self, _: usize) -> u32 {
        u32::from(self.foreground[3])
    }
}

/// Dilates coverage (including color glyph alpha) once per stroke, by the cumulative width.
pub(crate) fn stroke_bands(
    request: &TextRasterRequest,
    coverage: &[u8],
    colors: Option<&[u8]>,
    width: u32,
) -> Vec<Vec<u8>> {
    if request.strokes.is_empty() {
        return Vec::new();
    }
    let height = u32::try_from(coverage.len() / width.max(1) as usize).unwrap_or(0);
    let ink = colors.map(|colors| {
        coverage
            .iter()
            .zip(colors.as_chunks::<4>().0)
            .map(|(&text, color)| text.max(color[3]))
            .collect::<Vec<_>>()
    });
    let ink = ink.as_deref().unwrap_or(coverage);
    let mut radius = 0.0;
    request
        .strokes
        .iter()
        .map(|stroke| {
            radius += stroke.width;
            dilate(ink, width, height, radius)
        })
        .collect()
}

/// Boxes in raster pixels with the look they are painted in and each one's gradient.
pub(crate) type BoxLayer<'a> = (
    &'a TextBackground,
    Vec<boxes::LineBox>,
    Vec<gradient::PreparedGradient<'a>>,
);

#[expect(clippy::cast_precision_loss, reason = "margins are far below 2^24")]
pub(crate) fn bleed_boxes(
    request: &TextRasterRequest,
    margin: [u32; 2],
    line_boxes: &[(f32, f32, f32, f32)],
) -> Vec<[f32; 4]> {
    let Some(background) = request
        .background
        .as_ref()
        .filter(|background| background.bleeds())
    else {
        return Vec::new();
    };
    let [margin_x, margin_y] = margin.map(|margin| margin as f32);
    let padded = line_boxes
        .iter()
        .map(|&(left, width, top, height)| {
            let shape = boxes::LineBox::padded(
                background,
                [
                    margin_x + left,
                    margin_x + left + width,
                    margin_y + top,
                    margin_y + top + height,
                ],
            );
            [shape.left, shape.top, shape.right, shape.bottom]
        })
        .collect();
    boxes::merged(padded, background.bleed)
}

pub(crate) fn drawn_boxes(
    request: &TextRasterRequest,
    looks: &[runs::Look],
    fragments: &[paint::RunFragment],
    line_boxes: &[(f32, f32, f32, f32)],
    highlight: &[[f32; 4]],
) -> Vec<[f32; 4]> {
    let (background, highlight) = box_layers(request, [0, 0], line_boxes, highlight);
    background
        .iter()
        .chain(&highlight)
        .chain(&run_layers(looks, fragments, [0, 0]))
        .flat_map(|(_, boxes, _)| boxes)
        .map(|shape| [shape.left, shape.top, shape.right, shape.bottom])
        .chain(bleed_boxes(request, [0, 0], line_boxes))
        .collect()
}

/// The background boxes and the highlight boxes of `request`, padded and moved by `margin` into
/// raster pixels, each with its look.
#[expect(clippy::cast_precision_loss, reason = "margins are far below 2^24")]
pub(crate) fn box_layers<'a>(
    request: &'a TextRasterRequest,
    margin: [u32; 2],
    line_boxes: &[(f32, f32, f32, f32)],
    highlight: &[[f32; 4]],
) -> (Option<BoxLayer<'a>>, Option<BoxLayer<'a>>) {
    let [margin_x, margin_y] = margin.map(|margin| margin as f32);
    let background = request
        .background
        .as_ref()
        .filter(|background| !background.bleeds());
    let background = background.map(|background| {
        let boxes = line_boxes
            .iter()
            .map(|&(left, width, top, height)| {
                boxes::LineBox::padded(
                    background,
                    [
                        margin_x + left,
                        margin_x + left + width,
                        margin_y + top,
                        margin_y + top + height,
                    ],
                )
            })
            .collect::<Vec<_>>();
        let gradients = boxes
            .iter()
            .filter_map(|shape| shape.gradient(background))
            .collect();
        (background, boxes, gradients)
    });
    let highlight = request
        .highlight
        .as_ref()
        .filter(|_| !highlight.is_empty())
        .map(|request| {
            let boxes = highlight
                .iter()
                .map(|&[left, right, top, bottom]| {
                    boxes::LineBox::padded(
                        &request.look,
                        [
                            margin_x + left,
                            margin_x + right,
                            margin_y + top,
                            margin_y + bottom,
                        ],
                    )
                })
                .collect::<Vec<_>>();
            let gradients = boxes
                .iter()
                .filter_map(|shape| shape.gradient(&request.look))
                .collect();
            (&request.look, boxes, gradients)
        });
    (background, highlight)
}

#[expect(clippy::cast_precision_loss, reason = "margins are far below 2^24")]
pub(crate) fn run_layers<'a>(
    looks: &'a [runs::Look],
    fragments: &[paint::RunFragment],
    margin: [u32; 2],
) -> Vec<BoxLayer<'a>> {
    let [margin_x, margin_y] = margin.map(|margin| margin as f32);
    looks
        .iter()
        .enumerate()
        .filter_map(|(index, look)| {
            let background = look.run_box.as_ref()?;
            let mut boxes = fragments
                .iter()
                .filter(|fragment| usize::from(fragment.look) == index)
                .map(|fragment| {
                    let [left, right, top, bottom] = fragment.rect;
                    boxes::LineBox::padded(
                        background,
                        [
                            margin_x + left,
                            margin_x + right,
                            margin_y + top,
                            margin_y + bottom,
                        ],
                    )
                })
                .collect::<Vec<_>>();
            if boxes.is_empty() {
                return None;
            }
            boxes.sort_by(|a, b| a.top.total_cmp(&b.top));
            let gradients = boxes
                .iter()
                .filter_map(|shape| shape.gradient(background))
                .collect();
            Some((background, boxes, gradients))
        })
        .collect()
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "pixels of the raster"
)]
fn touched(
    [left, top, right, bottom]: [f32; 4],
    [margin_x, margin_y]: [f32; 2],
    canvas: Window,
) -> Window {
    Window {
        left: (margin_x + left).floor() as usize,
        top: (margin_y + top).floor() as usize,
        right: (margin_x + right).ceil() as usize,
        bottom: (margin_y + bottom).ceil() as usize,
    }
    .grown(1, canvas)
}

struct RowBoxes {
    first: usize,
    last: usize,
}

impl RowBoxes {
    fn at(&mut self, boxes: &[boxes::LineBox], y: f32) -> Range<usize> {
        while self.first < boxes.len() && boxes[self.first].bottom <= y {
            self.first += 1;
        }
        self.last = self.last.max(self.first);
        while self.last < boxes.len() && boxes[self.last].top < y + 1.0 {
            self.last += 1;
        }
        self.first..self.last
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::too_many_arguments,
    clippy::too_many_lines
)]
pub(crate) fn compose(
    request: &TextRasterRequest,
    coverage: &[u8],
    colors: Option<&[u8]>,
    width: u32,
    margin: [u32; 2],
    line_boxes: &[(f32, f32, f32, f32)],
    (run_boxes, run_layers, pieces): (&[paint::RunBox], &[BoxLayer<'_>], &[animated::BoxPiece]),
    highlight: &[[f32; 4]],
    bands: &[Vec<u8>],
    windows_over_all_ink: Vec<Window>,
    look: &impl PixelLook,
) -> (Vec<u8>, Option<Vec<u8>>, Vec<Vec<u8>>) {
    #[cfg(test)]
    let expected = crate::tests::compose::every_pixel_while_comparing(
        request,
        coverage,
        colors,
        width,
        margin,
        line_boxes,
        (run_boxes, run_layers, pieces),
        highlight,
        bands,
        look,
    );
    let (background, highlight) = box_layers(request, margin, line_boxes, highlight);
    let split = request.split_background
        && (background.is_some()
            || !run_boxes.is_empty()
            || !run_layers.is_empty()
            || highlight.is_some());
    let mut split_plane = split.then(|| vec![0_u8; coverage.len() * 4]);
    let mut casters = vec![vec![0_u8; coverage.len() * 4]; caster_planes(request)];
    let only_caster = look.caster_of_every_layer();
    let mut layer_rows = run_layers
        .iter()
        .map(|_| RowBoxes { first: 0, last: 0 })
        .collect::<Vec<_>>();
    let mut background_rows = RowBoxes { first: 0, last: 0 };
    let margin = margin.map(|margin| margin as f32);
    let [margin_x, margin_y] = margin;
    let mut row_runs = Vec::<&paint::RunBox>::new();
    let mut row_pieces = Vec::<&animated::BoxPiece>::new();
    let mut row_layers = Vec::<(&BoxLayer<'_>, Range<usize>)>::new();
    let mut samples = Vec::new();
    let mut rgba8 = vec![0_u8; coverage.len() * 4];
    let width = width as usize;
    let canvas = Window::whole(width, coverage.len() / width.max(1));
    let layers = background
        .iter()
        .filter(|_| pieces.is_empty())
        .chain(run_layers)
        .chain(&highlight)
        .flat_map(|(_, shapes, _)| shapes)
        .map(|shape| {
            let shape = [shape.left, shape.top, shape.right, shape.bottom];
            touched(shape, [0.0; 2], canvas)
        });
    let moved = run_boxes
        .iter()
        .map(|run| [run.left, run.top, run.right, run.bottom])
        .chain(pieces.iter().map(|piece| piece.reach))
        .map(|reach| touched(reach, margin, canvas));
    let mut rows = RowSpans::of(
        windows_over_all_ink
            .into_iter()
            .chain(layers)
            .chain(moved)
            .collect(),
    );
    for row in 0..canvas.bottom {
        let y = row as f32;
        row_runs.clear();
        row_runs.extend(
            run_boxes
                .iter()
                .filter(|run| margin_y + run.top < y + 1.0 && margin_y + run.bottom > y),
        );
        row_pieces.clear();
        row_pieces.extend(
            pieces.iter().filter(|piece| {
                margin_y + piece.reach[1] < y + 1.0 && margin_y + piece.reach[3] > y
            }),
        );
        let in_this_row = background
            .as_ref()
            .map_or(0..0, |(_, boxes, _)| background_rows.at(boxes, y));
        row_layers.clear();
        row_layers.extend(
            run_layers
                .iter()
                .zip(&mut layer_rows)
                .map(|(layer, rows)| (layer, rows.at(&layer.1, y)))
                .filter(|(_, boxes)| !boxes.is_empty()),
        );
        let row_highlight = highlight.as_ref().filter(|(_, boxes, _)| {
            boxes
                .iter()
                .any(|shape| shape.top < y + 1.0 && shape.bottom > y)
        });
        let row_holds_boxes = !row_runs.is_empty()
            || !row_pieces.is_empty()
            || (pieces.is_empty() && !in_this_row.is_empty())
            || !row_layers.is_empty()
            || row_highlight.is_some();
        for column in rows.at_this_or_a_later_row(row).iter().cloned().flatten() {
            let index = row * width + column;
            let text = coverage[index];
            let inked = text > 0
                || bands.iter().any(|band| band[index] > 0)
                || colors.is_some_and(|colors| colors[index * 4 + 3] > 0);
            if !inked && !row_holds_boxes {
                continue;
            }
            let x = column as f32;
            let mut pixel = [0_u32; 4];
            if let Some((background, boxes, gradients)) = &background {
                if pieces.is_empty() {
                    let gradients = gradients.get(in_this_row.clone()).unwrap_or_default();
                    let boxes = &boxes[in_this_row.clone()];
                    pixel = boxes::paint(background, boxes, gradients, [x, y]);
                } else {
                    samples.clear();
                    samples.extend(
                        row_pieces
                            .iter()
                            .filter(|piece| {
                                margin_x + piece.reach[0] < x + 1.0 && margin_x + piece.reach[2] > x
                            })
                            .filter_map(|piece| piece.sample([x, y], margin)),
                    );
                    if !samples.is_empty() {
                        pixel = boxes::paint_pieces(background, boxes, gradients, &samples);
                    }
                }
            }
            if let Some(run) = run_cover(&row_runs, margin, [x, y]) {
                pixel = over(run, pixel);
            }
            for ((run_box, shapes, gradients), row_boxes) in &row_layers {
                let gradients = gradients.get(row_boxes.clone()).unwrap_or_default();
                let shapes = &shapes[row_boxes.clone()];
                let boxed = boxes::paint(run_box, shapes, gradients, [x, y]);
                if boxed[3] > 0 {
                    pixel = over(boxed, pixel);
                }
            }
            if let Some((look, boxes, gradients)) = row_highlight {
                let lit = boxes::paint(look, boxes, gradients, [x, y]);
                if lit[3] > 0 {
                    pixel = over(lit, pixel);
                }
            }
            if let Some(plane) = &mut split_plane {
                store(plane, index, pixel);
                pixel = [0; 4];
            }
            if !inked {
                store(&mut rgba8, index, pixel);
                continue;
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
                            std::array::from_fn(|channel| {
                                u32::from(color[channel]) * opacity / 255
                            }),
                            pixel,
                        );
                    }
                }
                pixel
            };
            let faded = |pixel: [u32; 4], fade: u32| pixel.map(|value| (value * fade + 127) / 255);
            let fade = look.fade(index, None);
            let alone = |caster: Option<u8>, fade: Option<u32>| {
                let pixel = glyphs([0; 4], caster);
                fade.map_or(pixel, |fade| faded(pixel, fade))
            };
            let mut all_alone = None;
            if let Some(caster) = only_caster {
                if let Some(plane) = casters.get_mut(usize::from(caster)) {
                    let pixel = alone(None, fade);
                    store(plane, index, pixel);
                    all_alone = Some(pixel);
                }
            } else {
                for (caster, plane) in casters.iter_mut().enumerate() {
                    let caster = u8::try_from(caster).ok();
                    store(plane, index, alone(caster, look.fade(index, caster)));
                }
            }
            if pixel == [0; 4] || fade.is_some() {
                let glyphs = all_alone.unwrap_or_else(|| alone(None, fade));
                pixel = if fade.is_some() {
                    over(glyphs, pixel)
                } else {
                    glyphs
                };
            } else {
                pixel = glyphs(pixel, None);
            }
            store(&mut rgba8, index, pixel);
        }
    }
    #[cfg(test)]
    if let Some(expected) = expected {
        let same = (&rgba8, &split_plane, &casters) == (&expected.0, &expected.1, &expected.2);
        assert!(same, "{request:?}");
    }
    (rgba8, split_plane, casters)
}

#[allow(clippy::cast_possible_truncation)]
fn store(plane: &mut [u8], index: usize, pixel: [u32; 4]) {
    for (byte, value) in plane[index * 4..index * 4 + 4].iter_mut().zip(pixel) {
        *byte = value.min(255) as u8;
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "coverage in [0, 1] to a byte"
)]
pub(crate) fn run_cover(
    runs: &[&paint::RunBox],
    [margin_x, margin_y]: [f32; 2],
    [x, y]: [f32; 2],
) -> Option<[u32; 4]> {
    let (mut best, mut color) = (0.0_f32, [0; 4]);
    for run in runs {
        let across =
            ((margin_x + run.right).min(x + 1.0) - (margin_x + run.left).max(x)).clamp(0.0, 1.0);
        let down =
            ((margin_y + run.bottom).min(y + 1.0) - (margin_y + run.top).max(y)).clamp(0.0, 1.0);
        let covered = across * down;
        if covered > 0.0 && covered >= best {
            (best, color) = (covered, run.color);
        }
    }
    (best > 0.0).then(|| premultiplied(color, (best * 255.0).round() as u8))
}

/// Dilates coverage by a disc of radius `width` (max over the disc, rim pixels weighted).
///
/// Only the ink bounds grown by the disc are visited. Each disc row's fully weighted taps form one
/// run, computed as a van Herk/Gil-Werman sliding maximum. Rim taps of one weight are weighted
/// once, at their maximum, as the weighting never decreases. The result is byte-identical to a
/// tap-by-tap pass.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap
)]
pub(crate) fn dilate(coverage: &[u8], width: u32, height: u32, radius: f32) -> Vec<u8> {
    let (width, height) = (width as usize, height as usize);
    let mut band = vec![0_u8; coverage.len()];
    let Some(ink) = ink_bounds(coverage, width, height) else {
        return band;
    };
    let disc = Disc::new(radius);
    let extent = disc.extent;
    let reach = Bounds {
        left: ink.left.saturating_sub(extent),
        top: ink.top.saturating_sub(extent),
        right: (ink.right + extent).min(width),
        bottom: (ink.bottom + extent).min(height),
    };
    // Compute each run half-width once per source row and apply it to every output row using it.
    let span = reach.right - reach.left;
    let mut window = WindowMax::default();
    let mut maxima = vec![0_u8; span];
    for (half, offsets) in &disc.runs {
        for source_y in ink.top..ink.bottom {
            let row = &coverage[source_y * width..(source_y + 1) * width];
            window.of(row, reach.left, span, *half, &mut maxima);
            for &offset in offsets {
                let Some(y) = source_y.checked_add_signed(-offset) else {
                    continue;
                };
                if y < reach.top || y >= reach.bottom {
                    continue;
                }
                let out = &mut band[y * width + reach.left..y * width + reach.right];
                for (pixel, highest) in out.iter_mut().zip(&maxima) {
                    *pixel = (*pixel).max(*highest);
                }
            }
        }
    }
    let mut highest = vec![0_u8; span];
    for (weight, taps) in &disc.rim {
        for y in reach.top..reach.bottom {
            highest.fill(0);
            let mut touched = false;
            for &(dx, dy) in taps {
                let Some(source_y) = y.checked_add_signed(dy) else {
                    continue;
                };
                if source_y < ink.top || source_y >= ink.bottom {
                    continue;
                }
                let first = reach
                    .left
                    .max(usize::try_from(ink.left as isize - dx).unwrap_or(0));
                let last = reach
                    .right
                    .min(usize::try_from(ink.right as isize - dx).unwrap_or(0));
                if first >= last {
                    continue;
                }
                touched = true;
                let from = (source_y * width + first) as isize + dx;
                let source = &coverage[from as usize..from as usize + (last - first)];
                for (held, value) in highest[first - reach.left..last - reach.left]
                    .iter_mut()
                    .zip(source)
                {
                    *held = (*held).max(*value);
                }
            }
            if !touched {
                continue;
            }
            let out = &mut band[y * width + reach.left..y * width + reach.right];
            for (pixel, value) in out.iter_mut().zip(&highest) {
                *pixel = (*pixel).max((u32::from(*value) * weight / 255) as u8);
            }
        }
    }
    band
}

/// A rectangle of pixels, right and bottom exclusive.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct Bounds {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

fn ink_bounds(coverage: &[u8], width: usize, height: usize) -> Option<Bounds> {
    let mut bounds: Option<Bounds> = None;
    for y in 0..height {
        let row = &coverage[y * width..(y + 1) * width];
        let Some(left) = row.iter().position(|&value| value > 0) else {
            continue;
        };
        let right = row.iter().rposition(|&value| value > 0).unwrap_or(left) + 1;
        bounds = Some(bounds.map_or(
            Bounds {
                left,
                top: y,
                right,
                bottom: y + 1,
            },
            |bounds| Bounds {
                left: bounds.left.min(left),
                top: bounds.top,
                right: bounds.right.max(right),
                bottom: y + 1,
            },
        ));
    }
    bounds
}

/// Disc taps split into full-weight row runs and partially weighted rim taps.
struct Disc {
    extent: usize,
    /// Run half-width and the row offsets whose full taps are exactly `-half..=half`.
    runs: Vec<(usize, Vec<isize>)>,
    /// Taps weighted strictly between 0 and 255, `(dx, dy)` by weight.
    rim: Vec<(u32, Vec<(isize, isize)>)>,
}

impl Disc {
    /// A tap's weight is its area within `radius + 0.5` of the center, in 255ths.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        clippy::cast_possible_wrap
    )]
    fn new(radius: f32) -> Self {
        let extent = disc_extent(radius) as isize;
        let mut runs: Vec<(usize, Vec<isize>)> = Vec::new();
        let mut rim: Vec<(u32, Vec<(isize, isize)>)> = Vec::new();
        for dy in -extent..=extent {
            let mut half = None;
            for dx in -extent..=extent {
                let distance = ((dx * dx + dy * dy) as f32).sqrt();
                let weight = ((radius + 0.5 - distance).clamp(0.0, 1.0) * 255.0).round() as u32;
                match weight {
                    0 => {}
                    // Weight falls with distance, so a row's full taps form one centered run.
                    255 => half = Some(dx.unsigned_abs()),
                    _ => match rim.iter_mut().find(|(held, _)| *held == weight) {
                        Some((_, taps)) => taps.push((dx, dy)),
                        None => rim.push((weight, vec![(dx, dy)])),
                    },
                }
            }
            if let Some(half) = half {
                match runs.iter_mut().find(|(run, _)| *run == half) {
                    Some((_, offsets)) => offsets.push(dy),
                    None => runs.push((half, vec![dy])),
                }
            }
        }
        Self {
            extent: extent as usize,
            runs,
            rim,
        }
    }
}

/// Scratch for van Herk/Gil-Werman sliding-window maxima.
#[derive(Default)]
struct WindowMax {
    padded: Vec<u8>,
    from_start: Vec<u8>,
    to_end: Vec<u8>,
}

impl WindowMax {
    /// `out[i]` = max of `row` over `left + i - half ..= left + i + half`, 0 outside the row.
    fn of(&mut self, row: &[u8], left: usize, count: usize, half: usize, out: &mut [u8]) {
        let window = 2 * half + 1;
        let length = count + 2 * half;
        self.padded.clear();
        self.padded.resize(length, 0);
        // Padded index i is column left - half + i.
        let first_column = left.saturating_sub(half);
        let last_column = (left + count + half).min(row.len());
        if first_column < last_column {
            let at = first_column + half - left;
            self.padded[at..at + last_column - first_column]
                .copy_from_slice(&row[first_column..last_column]);
        }
        self.from_start.clear();
        self.from_start.resize(length, 0);
        self.to_end.clear();
        self.to_end.resize(length, 0);
        for ((block, from_start), to_end) in self
            .padded
            .chunks(window)
            .zip(self.from_start.chunks_mut(window))
            .zip(self.to_end.chunks_mut(window))
        {
            let mut highest = 0;
            for (value, held) in block.iter().zip(from_start) {
                highest = highest.max(*value);
                *held = highest;
            }
            highest = 0;
            for (value, held) in block.iter().zip(to_end).rev() {
                highest = highest.max(*value);
                *held = highest;
            }
        }
        for ((value, end), start) in out[..count]
            .iter_mut()
            .zip(&self.to_end)
            .zip(&self.from_start[window - 1..])
        {
            *value = (*end).max(*start);
        }
    }
}
