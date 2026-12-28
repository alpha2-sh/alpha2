//! The composite node (composite.wesl): layers over a background in order, each result stored
//! as the intermediate holds it before the next layer reads it.
//!
//! Unrotated layers use per-column and per-row tap tables, since their derivatives are
//! constant, edge coverage is an x-y product, and bilinear sampling is separable. Rotated
//! layers run the shader's loop literally.

use std::ops::Range;
use std::sync::Arc;

use super::blend::composite as blend;
use super::curves::{linear_to_srgb, srgb_to_linear};
use super::frames::FramePool;
use super::half;
use super::image::{CpuImage, OpaqueRow, PixelBox, Texels};
use super::workers::Workers;
use crate::{BlendMode, BlendSpace, Color, LayerTransform, RenderError, RenderSize};

/// Alpha from which a normal-mode source pixel counts as nearly opaque when blending in encoded
/// space, where the shortcut's mix is the blend's own.
///
/// Edge coverage and the filter's average round in `f32` as the shader does, so a minified
/// opaque layer can arrive a few 1e-4 short of opaque.
const NEARLY_OPAQUE_ENCODED: f32 = 1.0 - 1.0 / 256.0;

/// Alpha from which a normal-mode source pixel counts as nearly opaque when blending in linear
/// light. The shortcut mixes the backdrop in encoded space; at most 2^-12 of it differs from the
/// linear-light mix by under 0.74 of an 8-bit code, the steepest sRGB slope being 12.92.
const NEARLY_OPAQUE_LINEAR: f32 = 1.0 - 1.0 / 4096.0;

pub(crate) struct LayerInput<'a> {
    pub(crate) image: &'a CpuImage,
    pub(crate) visual: LayerTransform,
    pub(crate) blend_mode: BlendMode,
}

#[derive(Copy, Clone)]
pub(crate) struct CompositeSettings {
    pub(crate) size: RenderSize,
    pub(crate) background: Option<Color>,
    pub(crate) blend_space: BlendSpace,
    pub(crate) max_filter_samples: u32,
}

/// Composites `layers` in order over the background.
///
/// # Errors
/// [`RenderError::InvalidVisual`] for an invalid layer transform or opacity.
pub(crate) fn composite(
    workers: &Workers,
    frames: &Arc<FramePool>,
    layers: &[LayerInput<'_>],
    settings: CompositeSettings,
) -> Result<CpuImage, RenderError> {
    let size = settings.size;
    let prepared = prepared_layers(layers, settings)?;
    let background =
        crate::composite::stored_background(settings.background, wgpu::TextureFormat::Rgba16Float);
    let bounds = if settings.background.is_some() {
        PixelBox::whole(size)
    } else {
        prepared
            .iter()
            .fold(PixelBox::EMPTY, |union, layer| union.union(layer.bounds))
    };
    if bounds.is_empty() {
        return Ok(CpuImage::transparent(size));
    }
    let fill = half::store4(background);
    let mut pixels = frames.take(bounds.pixels());
    let width = bounds.width as usize;
    let linear_light = settings.blend_space == BlendSpace::LinearLight;
    let new_caches = || {
        prepared
            .iter()
            .map(|_| RowCache::default())
            .collect::<Vec<_>>()
    };
    let row_work_pixels = width
        + prepared
            .iter()
            .map(PreparedLayer::row_work_pixels)
            .sum::<usize>();
    let draw_band = |caches: &mut Vec<RowCache>, first_row: usize, band: &mut [[u16; 4]]| {
        band.fill(fill);
        for cache in caches.iter_mut() {
            cache.reset();
        }
        for (index, line) in band.chunks_mut(width).enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let y = bounds.y + (first_row + index) as u32;
            let hidden = topmost_opaque(&prepared, y, bounds).map_or(0, |(index, row)| {
                row.copy_to(line);
                index + 1
            });
            for (layer, cache) in prepared.iter().zip(caches.iter_mut()).skip(hidden) {
                layer.draw_row(y, bounds, line, cache, linear_light);
            }
        }
    };
    workers.weighted_bands_with(&mut pixels, width, row_work_pixels, new_caches, draw_band);
    Ok(CpuImage::pooled(size, bounds, pixels, frames))
}

fn topmost_opaque<'a>(
    layers: &'a [PreparedLayer<'_>],
    y: u32,
    bounds: PixelBox,
) -> Option<(usize, OpaqueRow<'a>)> {
    let line = bounds.x..bounds.right();
    layers.iter().enumerate().rev().find_map(|(index, layer)| {
        let columns = layer.copied_columns()?;
        (columns == line).then(|| layer.opaque_row(y).map(|row| (index, row)))?
    })
}

pub(super) fn prepared_layers<'a>(
    layers: &[LayerInput<'a>],
    settings: CompositeSettings,
) -> Result<Vec<PreparedLayer<'a>>, RenderError> {
    for layer in layers {
        crate::composite::validate_visual(layer.visual)?;
    }
    Ok(layers
        .iter()
        .filter(|layer| {
            !crate::composite::is_degenerate(layer.visual)
                && !crate::composite::is_invisible(layer.visual)
        })
        .filter_map(|layer| {
            let bounds = crate::composite::layer_bounds(layer.visual, settings.size)?;
            let bounds = PixelBox {
                x: bounds.x,
                y: bounds.y,
                width: bounds.width,
                height: bounds.height,
            };
            let bounds = bounds.intersect(content_bounds(layer, settings.size)?);
            (!bounds.is_empty()).then(|| PreparedLayer::new(layer, bounds, settings))
        })
        .collect())
}

/// Output pixels a layer's samples can reach: its content rect mapped as `layer_bounds` maps the
/// source, grown by the filter reach (two source texels at output scale). Outside, samples read
/// transparency. `None` when it misses the target.
fn content_bounds(layer: &LayerInput<'_>, size: RenderSize) -> Option<PixelBox> {
    let image = layer.image;
    let content = image.bounds();
    if content.is_empty() {
        return None;
    }
    let source = image.size();
    if content == PixelBox::whole(source) {
        return Some(PixelBox::whole(size));
    }
    let visual = layer.visual;
    let (width, height) = (f64::from(size.width), f64::from(size.height));
    let texel = (f64::from(visual.scale[0]).abs() * width / f64::from(source.width))
        .max(f64::from(visual.scale[1]).abs() * height / f64::from(source.height));
    let margin = 4.0 + 2.0 * texel.max(1.0);
    let (turn_sin, turn_cos) = libm::sincos(f64::from(visual.rotation_degrees).to_radians());
    let corner = |u: f64, v: f64| {
        let x = (u - f64::from(visual.anchor[0])) * f64::from(visual.scale[0]) * width;
        let y = (v - f64::from(visual.anchor[1])) * f64::from(visual.scale[1]) * height;
        (
            f64::from(visual.position[0]) * width + turn_cos * x - turn_sin * y,
            f64::from(visual.position[1]) * height + turn_sin * x + turn_cos * y,
        )
    };
    let (u0, u1) = (
        f64::from(content.x) / f64::from(source.width),
        f64::from(content.right()) / f64::from(source.width),
    );
    let (v0, v1) = (
        f64::from(content.y) / f64::from(source.height),
        f64::from(content.bottom()) / f64::from(source.height),
    );
    let corners = [
        corner(u0, v0),
        corner(u1, v0),
        corner(u0, v1),
        corner(u1, v1),
    ];
    let fold = |pick: fn(&(f64, f64)) -> f64, extreme: fn(f64, f64) -> f64, start: f64| {
        corners.iter().map(pick).fold(start, extreme)
    };
    let left = (fold(|c| c.0, f64::min, f64::INFINITY) - margin)
        .floor()
        .max(0.0);
    let top = (fold(|c| c.1, f64::min, f64::INFINITY) - margin)
        .floor()
        .max(0.0);
    let right = (fold(|c| c.0, f64::max, f64::NEG_INFINITY) + margin)
        .ceil()
        .min(width);
    let bottom = (fold(|c| c.1, f64::max, f64::NEG_INFINITY) + margin)
        .ceil()
        .min(height);
    if !(right > left && bottom > top) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(PixelBox {
        x: left as u32,
        y: top as u32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    })
}

/// One output column's or row's filter taps and weights, and whether coverage reaches it.
#[derive(Default)]
struct AxisTaps {
    /// Per output position, its range of `taps`; empty where coverage is zero.
    spans: Vec<(u32, u32)>,
    taps: Vec<(u32, f32)>,
    reach: Option<(u32, u32)>,
    run: Option<Run>,
}

#[derive(Copy, Clone)]
struct Run {
    position: usize,
    texel: u32,
    length: u32,
}

impl AxisTaps {
    fn taps(&self, position: usize) -> &[(u32, f32)] {
        let (start, end) = self.spans[position];
        &self.taps[start as usize..end as usize]
    }

    fn most_taps(&self) -> usize {
        self.spans
            .iter()
            .map(|(start, end)| (end - start) as usize)
            .max()
            .unwrap_or(0)
    }

    #[allow(clippy::float_cmp)]
    fn finished(mut self) -> Self {
        let texels = || self.taps.iter().map(|(texel, _)| *texel);
        self.reach = texels().min().zip(texels().max());
        let length = self.taps.len();
        let position = self.spans.iter().position(|(start, end)| start != end);
        self.run = position
            .zip(self.taps.first())
            .and_then(|(position, first)| {
                let spans = self.spans.get(position..position + length)?;
                let consecutive =
                    (0..)
                        .zip(spans.iter().zip(&self.taps))
                        .all(|(index, (span, tap))| {
                            *span == (index, index + 1) && *tap == (first.0 + index, 1.0)
                        });
                #[allow(clippy::cast_possible_truncation)]
                consecutive.then_some(Run {
                    position,
                    texel: first.0,
                    length: length as u32,
                })
            });
        self
    }
}

/// A layer's source rows filtered horizontally per output column, built on first read.
#[derive(Default)]
pub(super) struct RowCache {
    rows: Vec<(u32, Vec<[f32; 4]>)>,
    decoded: Vec<[f32; 4]>,
    /// Buffers of rows forgotten by [`Self::reset`], refilled by [`Self::ensure`].
    spare: Vec<Vec<[f32; 4]>>,
}

impl RowCache {
    /// Forgets every row, keeping the buffers.
    pub(super) fn reset(&mut self) {
        self.spare
            .extend(self.rows.drain(..).map(|(_, filtered)| filtered));
    }

    fn forget_rows_outside(&mut self, taps: &[(u32, f32)]) {
        let mut index = 0;
        while index < self.rows.len() {
            if taps.iter().any(|(row, _)| *row == self.rows[index].0) {
                index += 1;
            } else {
                self.spare.push(self.rows.swap_remove(index).1);
            }
        }
    }

    fn ensure(
        &mut self,
        row: u32,
        image: &CpuImage,
        columns: &AxisTaps,
        shared: Option<&mut DecodedRows>,
    ) {
        if self.rows.iter().any(|(held, _)| *held == row) {
            return;
        }
        let Some((first, last)) = columns.reach else {
            return;
        };
        let (decoded, decoded_from) = if let Some(shared) = shared {
            let decoded_from = shared.first;
            (shared.row(image, row), decoded_from)
        } else {
            self.decoded.resize((last - first + 1) as usize, [0.0; 4]);
            image.decode_row(row, first, &mut self.decoded);
            (self.decoded.as_slice(), first)
        };
        let mut filtered = self.spare.pop().unwrap_or_default();
        filtered.clear();
        if let Some(run) = columns.run {
            let texels = &decoded[(run.texel - decoded_from) as usize..][..run.length as usize];
            filtered.resize(run.position, [0.0; 4]);
            filtered.extend_from_slice(texels);
            filtered.resize(columns.spans.len(), [0.0; 4]);
        } else {
            filtered.extend((0..columns.spans.len()).map(|column| {
                let mut sum = [0.0_f32; 4];
                for &(texel, weight) in columns.taps(column) {
                    let value = decoded[(texel - decoded_from) as usize];
                    for channel in 0..4 {
                        sum[channel] += value[channel] * weight;
                    }
                }
                sum
            }));
        }
        self.rows.push((row, filtered));
    }

    fn row(&self, row: u32) -> &[[f32; 4]] {
        self.rows
            .iter()
            .find(|(held, _)| *held == row)
            .map_or(&[], |(_, filtered)| filtered.as_slice())
    }
}

const SHARED_DECODED_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct DecodedRows {
    first: u32,
    width: usize,
    most_rows: usize,
    rows: Vec<(u32, Vec<[f32; 4]>)>,
    oldest: usize,
}

impl DecodedRows {
    pub(super) fn read_by(layers: &[PreparedLayer<'_>]) -> Option<Self> {
        let (first, last) = layers
            .iter()
            .filter_map(|layer| match &layer.sampler {
                Sampler::Separable { columns, .. } => columns.reach,
                Sampler::General(_) => None,
            })
            .reduce(|(first, last), (other_first, other_last)| {
                (first.min(other_first), last.max(other_last))
            })?;
        let width = (last - first + 1) as usize;
        Some(Self {
            first,
            width,
            most_rows: (SHARED_DECODED_BYTES / (width * size_of::<[f32; 4]>())).clamp(8, 256),
            rows: Vec::new(),
            oldest: 0,
        })
    }

    pub(super) fn reset(&mut self) {
        for (row, _) in &mut self.rows {
            *row = u32::MAX;
        }
    }

    fn row(&mut self, image: &CpuImage, row: u32) -> &[[f32; 4]] {
        let held = self.rows.iter().position(|(held, _)| *held == row);
        let index = held.unwrap_or_else(|| {
            let index = if self.rows.len() < self.most_rows {
                self.rows.push((row, vec![[0.0; 4]; self.width]));
                self.rows.len() - 1
            } else {
                let index = self.oldest;
                self.oldest = (self.oldest + 1) % self.most_rows;
                index
            };
            let (held, decoded) = &mut self.rows[index];
            *held = row;
            image.decode_row(row, self.first, decoded);
            index
        });
        &self.rows[index].1
    }
}

enum Sampler {
    /// An unrotated layer: tap tables for its columns and rows.
    Separable { columns: AxisTaps, rows: AxisTaps },
    /// A rotated layer, sampled as the shader samples it.
    General(General),
}

/// The shader's per-pixel mapping for a rotated layer.
struct General {
    position_y: f32,
    anchor: [f32; 2],
    scale: [f32; 2],
    cosine: f32,
    sine: f32,
    output: [f32; 2],
    gate_footprint: [f32; 2],
    footprint: [f32; 2],
    turned_columns: Vec<TurnedColumn>,
    sample_steps: Vec<SampleStep>,
    samples: f32,
}

#[derive(Copy, Clone)]
struct TurnedColumn {
    along_x: f32,
    along_y: f32,
}

#[derive(Copy, Clone)]
struct SampleStep {
    across_columns: [f32; 2],
    across_rows: [f32; 2],
}

pub(super) struct PreparedLayer<'a> {
    image: &'a CpuImage,
    texels: Texels<'a>,
    /// Every half float's value, for reading the backdrop.
    halves: &'static [f32; 65_536],
    blend_mode: BlendMode,
    opacity: f32,
    pub(super) bounds: PixelBox,
    sampler: Sampler,
}

const EDGE_ROUNDING: f32 = 0.001;

const TEXEL_ROUNDING: f32 = 1.0 / 1024.0;

/// composite.wesl's `rectangle_coverage` on one axis.
#[inline]
fn coverage(position: f32, footprint: f32) -> f32 {
    let width = footprint.max(0.000_000_1);
    let half_width = width * 0.5;
    let past_the_end = position + half_width - 1.0;
    let before_the_start = half_width - position;
    if past_the_end <= 0.0 && before_the_start <= 0.0 {
        return 1.0;
    }
    let share = (past_the_end.max(0.0) + before_the_start.max(0.0)) / width;
    if share < EDGE_ROUNDING {
        return 1.0;
    }
    (1.0 - share).clamp(0.0, 1.0)
}

const MOST_AXIS_SAMPLES: usize = 8;
const MOST_AXIS_TAPS: usize = 2 * MOST_AXIS_SAMPLES;

#[allow(clippy::cast_precision_loss)]
fn filter_grid(dx: [f32; 2], dy: [f32; 2], dimensions: [f32; 2], budget: u32) -> [f32; 2] {
    let length = |v: [f32; 2]| (v[0] * v[0] + v[1] * v[1]).sqrt();
    let wanted_x = (length([dx[0] * dimensions[0], dx[1] * dimensions[1]]) - 0.0001)
        .ceil()
        .clamp(1.0, MOST_AXIS_SAMPLES as f32);
    let wanted_y = (length([dy[0] * dimensions[0], dy[1] * dimensions[1]]) - 0.0001)
        .ceil()
        .clamp(1.0, MOST_AXIS_SAMPLES as f32);
    let budget = (budget as f32).clamp(1.0, 64.0);
    let nx = wanted_x.min(budget);
    let ny = wanted_y.min((budget / nx).floor().max(1.0));
    [nx, ny]
}

impl<'a> PreparedLayer<'a> {
    #[allow(clippy::cast_precision_loss)]
    fn new(layer: &LayerInput<'a>, bounds: PixelBox, settings: CompositeSettings) -> Self {
        let visual = axis_aligned(layer.visual);
        let output = [settings.size.width as f32, settings.size.height as f32];
        let dimensions = [
            layer.image.size().width as f32,
            layer.image.size().height as f32,
        ];
        let angle = visual.rotation_degrees.to_radians();
        let (sine, cosine) = (libm::sinf(angle), libm::cosf(angle));
        let scale = visual.scale;
        // The shader's affine mapping derivatives per output pixel.
        let dx = [cosine / output[0] / scale[0], -sine / output[1] / scale[1]];
        let dy = [sine / output[0] / scale[0], cosine / output[1] / scale[1]];
        let grid = filter_grid(dx, dy, dimensions, settings.max_filter_samples);
        let footprint = [
            dx[0].abs() / grid[0] + dy[0].abs() / grid[1],
            dx[1].abs() / grid[0] + dy[1].abs() / grid[1],
        ];
        let sampler = if sine == 0.0 {
            Sampler::Separable {
                columns: axis_taps(
                    bounds.x..bounds.right(),
                    output[0],
                    visual.position[0],
                    scale[0],
                    visual.anchor[0],
                    dx[0],
                    grid[0],
                    footprint[0],
                    dimensions[0],
                ),
                rows: axis_taps(
                    bounds.y..bounds.bottom(),
                    output[1],
                    visual.position[1],
                    scale[1],
                    visual.anchor[1],
                    dy[1],
                    grid[1],
                    footprint[1],
                    dimensions[1],
                ),
            }
        } else {
            Sampler::General(General::new(
                visual,
                (cosine, sine),
                output,
                [dx, dy],
                grid,
                footprint,
                bounds.x..bounds.right(),
            ))
        };
        Self {
            image: layer.image,
            texels: layer.image.texels(),
            halves: half::table(),
            blend_mode: layer.blend_mode,
            opacity: visual.opacity,
            bounds,
            sampler,
        }
    }

    /// Composites this layer into output row `y`, `line` holding the `bounds` columns.
    fn draw_row(
        &self,
        y: u32,
        bounds: PixelBox,
        line: &mut [[u16; 4]],
        cache: &mut RowCache,
        linear_light: bool,
    ) {
        if let Some((columns, row)) = self.copied_columns().zip(self.opaque_row(y)) {
            let columns = (columns.start - bounds.x) as usize..(columns.end - bounds.x) as usize;
            return row.copy_to(&mut line[columns]);
        }
        self.sample_row(y, cache, None, |x, color| {
            let out = &mut line[(x - bounds.x) as usize];
            *out = self.composite_source(*out, self.at_opacity(color), linear_light);
        });
    }

    #[allow(clippy::cast_possible_truncation, clippy::float_cmp)]
    fn copied_columns(&self) -> Option<Range<u32>> {
        let Sampler::Separable { columns, .. } = &self.sampler else {
            return None;
        };
        let run = columns.run?;
        let first = self.bounds.x + run.position as u32;
        (self.blend_mode == BlendMode::Normal && self.opacity == 1.0)
            .then_some(first..first + run.length)
    }

    #[allow(clippy::float_cmp)]
    fn opaque_row(&self, y: u32) -> Option<OpaqueRow<'_>> {
        let Sampler::Separable { columns, rows } = &self.sampler else {
            return None;
        };
        if y < self.bounds.y || y >= self.bounds.bottom() {
            return None;
        }
        let run = columns.run?;
        match rows.taps((y - self.bounds.y) as usize) {
            [(row, 1.0)] => self
                .image
                .opaque_row(*row, run.texel..run.texel + run.length),
            _ => None,
        }
    }

    #[inline]
    pub(super) fn sample_row(
        &self,
        y: u32,
        cache: &mut RowCache,
        shared: Option<&mut DecodedRows>,
        put: impl FnMut(u32, [f32; 4]),
    ) {
        if y < self.bounds.y || y >= self.bounds.bottom() {
            return;
        }
        match &self.sampler {
            Sampler::Separable { columns, rows } => {
                self.sample_separable_row(columns, rows, y, cache, shared, put);
            }
            Sampler::General(general) => general.sample_row(&self.texels, self.bounds.x, y, put),
        }
    }

    #[inline]
    fn sample_separable_row(
        &self,
        columns: &AxisTaps,
        rows: &AxisTaps,
        y: u32,
        cache: &mut RowCache,
        mut shared: Option<&mut DecodedRows>,
        mut put: impl FnMut(u32, [f32; 4]),
    ) {
        let first = self.bounds.x;
        let row_taps = rows.taps((y - self.bounds.y) as usize);
        if row_taps.is_empty() {
            return;
        }
        cache.forget_rows_outside(row_taps);
        for &(row, _) in row_taps {
            cache.ensure(row, self.image, columns, shared.as_deref_mut());
        }
        let mut lines: [(&[[f32; 4]], f32); MOST_AXIS_TAPS] = [(&[], 0.0); MOST_AXIS_TAPS];
        for (slot, &(row, weight)) in lines.iter_mut().zip(row_taps) {
            *slot = (cache.row(row), weight);
        }
        let lines = &lines[..row_taps.len().min(MOST_AXIS_TAPS)];
        for x in first..self.bounds.right() {
            let column = (x - first) as usize;
            if columns.spans[column].0 == columns.spans[column].1 {
                continue;
            }
            let mut color = [0.0_f32; 4];
            for &(filtered, row_weight) in lines {
                let value = filtered[column];
                for channel in 0..4 {
                    color[channel] += value[channel] * row_weight;
                }
            }
            put(x, color);
        }
    }

    pub(super) fn row_work_pixels(&self) -> usize {
        let taps = match &self.sampler {
            Sampler::Separable { columns, rows } => {
                columns.most_taps().max(1) * rows.most_taps().max(1)
            }
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a filter grid of at most 8 by 8"
            )]
            Sampler::General(general) => general.samples as usize * 4,
        };
        self.bounds.width as usize * taps
    }

    #[inline]
    pub(super) fn at_opacity(&self, color: [f32; 4]) -> [f32; 4] {
        color.map(|value| value * self.opacity)
    }

    #[inline(always)]
    #[allow(clippy::inline_always)]
    pub(super) fn composite_source(
        &self,
        backdrop: [u16; 4],
        source: [f32; 4],
        linear_light: bool,
    ) -> [u16; 4] {
        // A transparent source leaves the backdrop (the curve round trip is identity up to `pow`).
        if source[3] <= 0.0 {
            return backdrop;
        }
        // Nearly opaque normal-mode source: the round trip is identity up to `pow`, so mix the
        // visible backdrop directly.
        let nearly_opaque = if linear_light {
            NEARLY_OPAQUE_LINEAR
        } else {
            NEARLY_OPAQUE_ENCODED
        };
        if self.blend_mode == BlendMode::Normal && source[3] >= nearly_opaque {
            let below = backdrop.map(|bits| self.halves[usize::from(bits)]);
            let rest = 1.0 - source[3].min(1.0);
            return [
                half::store_nearest((source[0] + below[0] * rest).clamp(0.0, 1.0)),
                half::store_nearest((source[1] + below[1] * rest).clamp(0.0, 1.0)),
                half::store_nearest((source[2] + below[2] * rest).clamp(0.0, 1.0)),
                half::store_nearest((source[3] + below[3] * rest).min(1.0)),
            ];
        }
        let opaque_backdrop = backdrop[3] == half::ONE;
        if self.blend_mode == BlendMode::Normal && (opaque_backdrop || !linear_light) {
            let below = backdrop.map(|bits| self.halves[usize::from(bits)].max(0.0));
            return half::store4_nearest(over(below, source, linear_light));
        }
        self.blend_pixel(backdrop, source, linear_light)
    }

    /// The full blend, out of line since most pixels take a shortcut.
    #[inline(never)]
    fn blend_pixel(&self, backdrop: [u16; 4], source: [f32; 4], linear_light: bool) -> [u16; 4] {
        half::store4_nearest(blend(
            backdrop.map(|bits| self.halves[usize::from(bits)]),
            source,
            self.blend_mode,
            linear_light,
        ))
    }
}

/// composite.wesl's `composite` for a normal blend whose backdrop needs no straight color: in
/// encoded space, or in linear light over an opaque backdrop.
#[inline]
fn over(below: [f32; 4], source: [f32; 4], linear_light: bool) -> [f32; 4] {
    let alpha = source[3].min(1.0);
    let rest = 1.0 - alpha;
    let unmixed = if linear_light {
        1.0 / alpha.max(0.000_001)
    } else {
        1.0
    };
    let mut out = [0.0, 0.0, 0.0, (alpha + below[3] * rest).min(1.0)];
    if out[3] <= 0.000_001 {
        return [0.0; 4];
    }
    for channel in 0..3 {
        let color = source[channel].max(0.0);
        let mixed = if linear_light {
            let above = srgb_to_linear((color * unmixed).min(1.0));
            linear_to_srgb(above * alpha + srgb_to_linear(below[channel]) * rest)
        } else {
            color.min(alpha) + below[channel].min(below[3]) * rest
        };
        out[channel] = mixed.min(1.0);
    }
    out
}

#[expect(clippy::float_cmp, reason = "only an exact half turn is two flips")]
fn axis_aligned(mut visual: LayerTransform) -> LayerTransform {
    visual.rotation_degrees %= 360.0;
    if visual.rotation_degrees.abs() == 180.0 {
        visual.rotation_degrees = 0.0;
        visual.scale = visual.scale.map(|scale| -scale);
    }
    visual
}

/// Taps of every output position in `range` along one axis of an unrotated layer.
#[allow(clippy::too_many_arguments, clippy::cast_precision_loss)]
fn axis_taps(
    range: Range<u32>,
    output: f32,
    position: f32,
    scale: f32,
    anchor: f32,
    derivative: f32,
    grid: f32,
    footprint: f32,
    dimension: f32,
) -> AxisTaps {
    let mut taps = AxisTaps::default();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (samples, last) = (grid as u32, dimension as i64 - 1);
    let texel_per_pixel = ((derivative.abs() * dimension - 1.0).abs() * dimension) < TEXEL_ROUNDING;
    for pixel in range {
        #[allow(clippy::cast_possible_truncation)]
        let start = taps.taps.len() as u32;
        if texel_per_pixel {
            let uv = (f64::from(pixel) + 0.5) / f64::from(output);
            let source = (uv - f64::from(position)) / f64::from(scale) + f64::from(anchor);
            let texel = source * f64::from(dimension) - 0.5;
            let nearest = texel.round();
            if (texel - nearest).abs() < f64::from(TEXEL_ROUNDING) {
                #[allow(clippy::cast_possible_truncation)]
                let nearest = nearest as i64;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                if (0..=last).contains(&nearest) {
                    taps.taps.push((nearest as u32, 1.0));
                }
                #[allow(clippy::cast_possible_truncation)]
                taps.spans.push((start, taps.taps.len() as u32));
                continue;
            }
        }
        let uv = (pixel as f32 + 0.5) / output;
        let source = (uv - position) * output / output / scale + anchor;
        // The shader's coverage gate.
        if coverage(source, derivative.abs()) <= 0.0 {
            taps.spans.push((start, start));
            continue;
        }
        for sample in 0..samples {
            let offset = (sample as f32 + 0.5) / grid - 0.5;
            let point = source + derivative * offset;
            let weight = coverage(point, footprint) / grid;
            if weight <= 0.0 {
                continue;
            }
            let texel = point * dimension - 0.5;
            let origin = texel.floor();
            let fraction = texel - origin;
            #[allow(clippy::cast_possible_truncation)]
            let origin = origin as i64;
            for (index, tap_weight) in [(origin, 1.0 - fraction), (origin + 1, fraction)] {
                if tap_weight <= 0.0 {
                    continue;
                }
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let index = index.clamp(0, last) as u32;
                let weight = weight * tap_weight;
                match taps.taps[start as usize..]
                    .iter_mut()
                    .find(|(existing, _)| *existing == index)
                {
                    Some((_, existing)) => *existing += weight,
                    None => taps.taps.push((index, weight)),
                }
            }
        }
        #[allow(clippy::cast_possible_truncation)]
        taps.spans.push((start, taps.taps.len() as u32));
    }
    taps.finished()
}

impl General {
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "pixel columns and a filter grid of at most 8 by 8"
    )]
    fn new(
        visual: LayerTransform,
        (cosine, sine): (f32, f32),
        output: [f32; 2],
        [dx, dy]: [[f32; 2]; 2],
        grid: [f32; 2],
        footprint: [f32; 2],
        columns: Range<u32>,
    ) -> Self {
        let turned_columns = columns
            .map(|x| {
                let u = (x as f32 + 0.5) / output[0];
                let pixel_offset = (u - visual.position[0]) * output[0];
                TurnedColumn {
                    along_x: cosine * pixel_offset,
                    along_y: -sine * pixel_offset,
                }
            })
            .collect();
        let (nx, ny) = (grid[0] as u32, grid[1] as u32);
        let sample_steps = (0..ny)
            .flat_map(|row| (0..nx).map(move |column| (column, row)))
            .map(|(column, row)| {
                let offset = [
                    (column as f32 + 0.5) / grid[0] - 0.5,
                    (row as f32 + 0.5) / grid[1] - 0.5,
                ];
                SampleStep {
                    across_columns: [dx[0] * offset[0], dx[1] * offset[0]],
                    across_rows: [dy[0] * offset[1], dy[1] * offset[1]],
                }
            })
            .collect();
        Self {
            position_y: visual.position[1],
            anchor: visual.anchor,
            scale: visual.scale,
            cosine,
            sine,
            output,
            gate_footprint: [dx[0].abs() + dy[0].abs(), dx[1].abs() + dy[1].abs()],
            footprint,
            turned_columns,
            sample_steps,
            samples: grid[0] * grid[1],
        }
    }

    #[inline]
    #[expect(clippy::cast_precision_loss, reason = "a pixel row")]
    fn sample_row(
        &self,
        image: &Texels<'_>,
        first_column: u32,
        y: u32,
        mut put: impl FnMut(u32, [f32; 4]),
    ) {
        let v = (y as f32 + 0.5) / self.output[1];
        let pixel_offset = (v - self.position_y) * self.output[1];
        let (across_x, across_y) = (self.sine * pixel_offset, self.cosine * pixel_offset);
        let one_sample = self.sample_steps.len() == 1;
        for (x, turned) in (first_column..).zip(&self.turned_columns) {
            let rotated = [turned.along_x + across_x, turned.along_y + across_y];
            let source = [
                rotated[0] / self.output[0] / self.scale[0] + self.anchor[0],
                rotated[1] / self.output[1] / self.scale[1] + self.anchor[1],
            ];
            let gate = coverage(source[0], self.gate_footprint[0])
                * coverage(source[1], self.gate_footprint[1]);
            if gate <= 0.0 {
                continue;
            }
            let mut color = [0.0_f32; 4];
            for step in &self.sample_steps {
                let point = [
                    source[0] + step.across_columns[0] + step.across_rows[0],
                    source[1] + step.across_columns[1] + step.across_rows[1],
                ];
                let weight =
                    coverage(point[0], self.footprint[0]) * coverage(point[1], self.footprint[1]);
                if weight <= 0.0 {
                    continue;
                }
                let sample = image.sample(point[0], point[1]);
                for channel in 0..4 {
                    color[channel] += sample[channel] * weight;
                }
            }
            put(
                x,
                if one_sample {
                    color
                } else {
                    color.map(|value| value / self.samples)
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CompositeSettings, LayerInput, PreparedLayer, RowCache, coverage, filter_grid, half,
    };
    use crate::cpu::image::{CpuImage, PixelBox, Pixels, Texels};
    use crate::cpu::kernels::builtin_interval_coverage;
    use crate::{BlendMode, BlendSpace, LayerTransform, RenderSize};

    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "pixel coordinates and a filter grid of at most 8 by 8"
    )]
    fn shader_loop_sample(
        image: &Texels<'_>,
        visual: LayerTransform,
        output: [f32; 2],
        dimensions: [f32; 2],
        budget: u32,
        (x, y): (u32, u32),
    ) -> Option<[f32; 4]> {
        let angle = visual.rotation_degrees.to_radians();
        let (sine, cosine) = (libm::sinf(angle), libm::cosf(angle));
        let scale = visual.scale;
        let dx = [cosine / output[0] / scale[0], -sine / output[1] / scale[1]];
        let dy = [sine / output[0] / scale[0], cosine / output[1] / scale[1]];
        let grid = filter_grid(dx, dy, dimensions, budget);
        let footprint = [
            dx[0].abs() / grid[0] + dy[0].abs() / grid[1],
            dx[1].abs() / grid[0] + dy[1].abs() / grid[1],
        ];
        let uv = [(x as f32 + 0.5) / output[0], (y as f32 + 0.5) / output[1]];
        let pixel_offset = [
            (uv[0] - visual.position[0]) * output[0],
            (uv[1] - visual.position[1]) * output[1],
        ];
        let rotated = [
            cosine * pixel_offset[0] + sine * pixel_offset[1],
            -sine * pixel_offset[0] + cosine * pixel_offset[1],
        ];
        let source = [
            rotated[0] / output[0] / scale[0] + visual.anchor[0],
            rotated[1] / output[1] / scale[1] + visual.anchor[1],
        ];
        let gate = coverage(source[0], dx[0].abs() + dy[0].abs())
            * coverage(source[1], dx[1].abs() + dy[1].abs());
        if gate <= 0.0 {
            return None;
        }
        let (nx, ny) = (grid[0] as u32, grid[1] as u32);
        let mut color = [0.0_f32; 4];
        for row in 0..ny {
            for column in 0..nx {
                let offset = [
                    (column as f32 + 0.5) / grid[0] - 0.5,
                    (row as f32 + 0.5) / grid[1] - 0.5,
                ];
                let point = [
                    source[0] + dx[0] * offset[0] + dy[0] * offset[1],
                    source[1] + dx[1] * offset[0] + dy[1] * offset[1],
                ];
                let weight = coverage(point[0], footprint[0]) * coverage(point[1], footprint[1]);
                if weight <= 0.0 {
                    continue;
                }
                let sample = image.sample(point[0], point[1]);
                for channel in 0..4 {
                    color[channel] += sample[channel] * weight;
                }
            }
        }
        let samples = grid[0] * grid[1];
        Some(color.map(|value| value / samples))
    }

    #[test]
    #[expect(clippy::cast_precision_loss, reason = "small picture sizes")]
    fn a_rotated_layers_rows_hold_the_shaders_per_pixel_loop_bit_for_bit() {
        let size = RenderSize::new(77, 51).expect("size");
        let picture = RenderSize::new(40, 28).expect("size");
        let pixels = (0..picture.width * picture.height)
            .flat_map(|index| {
                let (x, y) = (index % picture.width, index / picture.width);
                let alpha = u8::try_from(55 + (x * 5) % 200).expect("u8");
                let level = u8::try_from((x * 7 + y * 13) % 256).expect("u8");
                [level, 255 - level, u8::try_from(y * 9).expect("u8"), 255]
                    .map(|value| {
                        u8::try_from(u16::from(value) * u16::from(alpha) / 255).expect("u8")
                    })
                    .into_iter()
                    .take(3)
                    .chain([alpha])
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let image = CpuImage::from_premultiplied_rgba8(picture, &pixels).expect("picture");
        let texels = image.texels();
        let output = [size.width as f32, size.height as f32];
        let dimensions = [picture.width as f32, picture.height as f32];
        let turned = |position, scale, rotation_degrees| LayerTransform {
            position,
            anchor: [0.4, 0.55],
            scale,
            rotation_degrees,
            opacity: 1.0,
        };
        let visuals = [
            turned([0.5, 0.5], [1.0, 1.0], 17.0),
            turned([0.3, 0.6], [0.31, 0.27], -40.0),
            turned([0.7, 0.2], [0.07, 0.11], 123.0),
            turned([0.02, 0.95], [-0.6, 0.4], 200.0),
            turned([0.5, 0.5], [2.3, 1.7], 5.0),
            turned([0.5, 0.5], [0.5, 0.5], 90.0),
            turned([0.45, 0.5], [0.12, 0.9], 0.25),
        ];
        for visual in visuals {
            for budget in [1, 6, 16, 64] {
                let settings = CompositeSettings {
                    size,
                    background: None,
                    blend_space: BlendSpace::LinearLight,
                    max_filter_samples: budget,
                };
                let layer = LayerInput {
                    image: &image,
                    visual,
                    blend_mode: BlendMode::Normal,
                };
                let prepared = PreparedLayer::new(&layer, PixelBox::whole(size), settings);
                let mut sampled = 0;
                for y in 0..size.height {
                    let mut row = vec![None; size.width as usize];
                    prepared.sample_row(y, &mut RowCache::default(), None, |x, color| {
                        row[x as usize] = Some(color.map(f32::to_bits));
                    });
                    for x in 0..size.width {
                        let expected =
                            shader_loop_sample(&texels, visual, output, dimensions, budget, (x, y))
                                .map(|color| color.map(f32::to_bits));
                        assert_eq!(
                            row[x as usize], expected,
                            "{visual:?} x{budget} at {x}, {y}"
                        );
                        sampled += usize::from(expected.is_some());
                    }
                }
                assert!(sampled > 0, "{visual:?} reaches nothing");
            }
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn placed(picture: RenderSize, canvas: RenderSize, at: [f32; 2]) -> LayerTransform {
        let size = |size: RenderSize| [size.width as f32, size.height as f32];
        let (picture, canvas) = (size(picture), size(canvas));
        LayerTransform {
            position: [at[0] / canvas[0], at[1] / canvas[1]],
            anchor: [0.0, 0.0],
            scale: [picture[0] / canvas[0], picture[1] / canvas[1]],
            rotation_degrees: 0.0,
            opacity: 1.0,
        }
    }

    fn opaque(size: RenderSize, seed: u32) -> CpuImage {
        let pixels = (0..size.width * size.height)
            .flat_map(|index| {
                let [r, g, b, _] = (index ^ seed).wrapping_mul(0x9e37_79b1).to_le_bytes();
                [r, g, b, 255]
            })
            .collect::<Vec<_>>();
        CpuImage::from_premultiplied_rgba8(size, &pixels).expect("picture")
    }

    fn nearest_bits(image: &CpuImage) -> Vec<[u16; 4]> {
        let size = image.size();
        (0..size.height)
            .flat_map(|y| (0..size.width).map(move |x| half::store4_nearest(image.texel(x, y))))
            .collect()
    }

    fn half_floats(image: &CpuImage) -> CpuImage {
        let bounds = PixelBox::whole(image.size());
        CpuImage::new(image.size(), bounds, Pixels::Half(nearest_bits(image)))
    }

    fn drawn(canvas: RenderSize, layers: &[(&CpuImage, LayerTransform)]) -> Vec<[u16; 4]> {
        let layers = layers.iter().map(|&(image, visual)| LayerInput {
            image,
            visual,
            blend_mode: BlendMode::Normal,
        });
        let settings = CompositeSettings {
            size: canvas,
            background: Some(crate::Color::rgba(0.1, 0.9, 0.4, 1.0)),
            blend_space: BlendSpace::LinearLight,
            max_filter_samples: 16,
        };
        let (workers, frames) = (super::Workers::new(1), std::sync::Arc::default());
        super::composite(&workers, &frames, &layers.collect::<Vec<_>>(), settings)
            .expect("draws")
            .stored_bits()
    }

    #[test]
    fn an_unscaled_opaque_layer_is_its_source() {
        for (width, height) in [(1920, 1080), (1366, 768), (1078, 1918), (8192, 3)] {
            let size = RenderSize::new(width, height).expect("size");
            let picture = opaque(size, 1);
            let whole = LayerTransform {
                position: [0.5, 0.5],
                anchor: [0.5, 0.5],
                ..placed(size, size, [0.0, 0.0])
            };
            for picture in [&half_floats(&picture), &picture] {
                assert!(
                    drawn(size, &[(picture, whole)]) == nearest_bits(picture),
                    "{size:?}"
                );
            }
        }
        let canvas = RenderSize::new(1366, 768).expect("size");
        let picture = opaque(RenderSize::new(300, 200).expect("size"), 2);
        let alone = drawn(canvas, &[]);
        let bits = nearest_bits(&picture);
        let visual = placed(picture.size(), canvas, [701.0, 33.0]);
        for (index, pixel) in drawn(canvas, &[(&picture, visual)]).iter().enumerate() {
            let (x, y) = (index % 1366, index / 1366);
            let inside = (701..1001).contains(&x) && (33..233).contains(&y);
            let expected = if inside {
                bits[(y - 33) * 300 + x - 701]
            } else {
                alone[index]
            };
            assert_eq!(*pixel, expected, "{x}, {y}");
        }
    }

    #[test]
    fn a_covered_layer_does_not_show_and_is_not_drawn() {
        let canvas = RenderSize::new(90, 50).expect("size");
        let below = opaque(canvas, 3);
        let mut above = opaque(canvas, 4);
        let whole = placed(canvas, canvas, [0.0, 0.0]);
        assert_eq!(
            drawn(canvas, &[(&below, whole), (&above, whole)]),
            nearest_bits(&above)
        );
        let mut bits = nearest_bits(&above);
        bits[90 * 7 + 5] = [0, 0, 0, 0x3800];
        above = CpuImage::new(canvas, PixelBox::whole(canvas), Pixels::Half(bits));
        let layers = [&below, &above].map(|image| LayerInput {
            image,
            visual: whole,
            blend_mode: BlendMode::Normal,
        });
        let settings = CompositeSettings {
            size: canvas,
            background: None,
            blend_space: BlendSpace::LinearLight,
            max_filter_samples: 16,
        };
        let prepared = super::prepared_layers(&layers, settings).expect("layers");
        for y in 0..50 {
            let topmost = super::topmost_opaque(&prepared, y, PixelBox::whole(canvas));
            let expected = usize::from(y != 7);
            assert_eq!(topmost.map(|(index, _)| index), Some(expected), "row {y}");
        }
        let mixed = drawn(canvas, &[(&below, whole), (&above, whole)]);
        for (index, pixel) in mixed.iter().enumerate() {
            let shows_below = index == 90 * 7 + 5;
            assert_eq!(
                *pixel != nearest_bits(&above)[index],
                shows_below,
                "{index}"
            );
        }
    }

    #[test]
    fn a_layer_between_pixels_is_filtered() {
        let canvas = RenderSize::new(64, 48).expect("size");
        let picture = opaque(canvas, 5);
        for (shift, taps) in [(0.0, 1), (1.0 / 256.0, 2), (0.5, 2)] {
            let layer = LayerInput {
                image: &picture,
                visual: placed(canvas, canvas, [shift, 0.0]),
                blend_mode: BlendMode::Normal,
            };
            let settings = CompositeSettings {
                size: canvas,
                background: None,
                blend_space: BlendSpace::LinearLight,
                max_filter_samples: 16,
            };
            let prepared = PreparedLayer::new(&layer, PixelBox::whole(canvas), settings);
            let super::Sampler::Separable { columns, .. } = &prepared.sampler else {
                panic!("not turned");
            };
            assert_eq!(columns.taps(20).len(), taps, "{shift}");
            assert_eq!(prepared.copied_columns().is_some(), shift == 0.0);
        }
    }

    fn clipped_interval(position: f32, footprint: f32) -> f32 {
        let width = footprint.max(0.000_000_1);
        let lower = (position - width * 0.5).max(0.0);
        let upper = (position + width * 0.5).min(1.0);
        ((upper - lower) / width).clamp(0.0, 1.0)
    }

    #[test]
    fn coverage_is_one_inside_and_the_clipped_interval_at_power_of_two_sizes() {
        for side in [1_u16, 2, 4, 64, 256, 1024, 4096] {
            for scale in [0.125_f32, 0.25, 0.5, 1.0, 2.0, 8.0] {
                let footprint = 1.0 / f32::from(side) / scale;
                for step in 0..=side * 8 + 128 {
                    let position = (f32::from(step) - 64.0) / (8.0 * f32::from(side));
                    let expected = clipped_interval(position, footprint);
                    for actual in [
                        coverage(position, footprint),
                        builtin_interval_coverage(position, footprint),
                    ] {
                        assert_eq!(
                            actual.to_bits(),
                            expected.to_bits(),
                            "side {side}, scale {scale}, position {position}"
                        );
                    }
                }
            }
        }
        for side in [5_u16, 90, 160, 1080, 1920] {
            let footprint = 1.0 / f32::from(side);
            for pixel in 1..side - 1 {
                let position = (f32::from(pixel) + 0.5) / f32::from(side);
                assert_eq!(coverage(position, footprint), 1.0, "{pixel} of {side}");
                assert_eq!(builtin_interval_coverage(position, footprint), 1.0);
            }
        }
    }

    #[test]
    fn a_nearly_opaque_dark_layer_blends_in_linear_light() {
        let size = RenderSize::new(4, 4).expect("size");
        let black = [0_u8, 0, 0, 255].repeat(16);
        let image = CpuImage::from_premultiplied_rgba8(size, &black).expect("picture");
        let workers = super::Workers::new(1);
        let frames = std::sync::Arc::new(super::FramePool::default());
        for opacity in [0.997_f32, 0.999] {
            let layer = LayerInput {
                image: &image,
                visual: LayerTransform {
                    position: [0.5, 0.5],
                    anchor: [0.5, 0.5],
                    scale: [1.0, 1.0],
                    rotation_degrees: 0.0,
                    opacity,
                },
                blend_mode: BlendMode::Normal,
            };
            let settings = CompositeSettings {
                size,
                background: Some(crate::Color::rgba(1.0, 1.0, 1.0, 1.0)),
                blend_space: BlendSpace::LinearLight,
                max_filter_samples: 16,
            };
            let result = super::composite(&workers, &frames, &[layer], settings).expect("draws");
            let expected = super::half::load4(super::half::store4_nearest(super::blend(
                [1.0, 1.0, 1.0, 1.0],
                [0.0, 0.0, 0.0, opacity],
                BlendMode::Normal,
                true,
            )));
            let stored = super::half::load4(result.stored_bits()[5]);
            for channel in 0..3 {
                assert!(
                    (stored[channel] - expected[channel]).abs() * 255.0 <= 1.0,
                    "opacity {opacity}: stored {stored:?}, linear-light blend {expected:?}"
                );
            }
        }
    }

    fn composite_row(
        sources: &[u8],
        backdrop: f32,
        opacity: f32,
        blend_space: BlendSpace,
    ) -> Vec<[f32; 4]> {
        let width = u32::try_from(sources.len()).expect("width");
        let size = RenderSize::new(width, 1).expect("size");
        let pixels = sources
            .iter()
            .flat_map(|&code| [code, code, code, 255])
            .collect::<Vec<_>>();
        let image = CpuImage::from_premultiplied_rgba8(size, &pixels).expect("picture");
        let layer = LayerInput {
            image: &image,
            visual: LayerTransform {
                position: [0.5, 0.5],
                anchor: [0.5, 0.5],
                scale: [1.0, 1.0],
                rotation_degrees: 0.0,
                opacity,
            },
            blend_mode: BlendMode::Normal,
        };
        let settings = CompositeSettings {
            size,
            background: Some(crate::Color::rgba(
                f64::from(backdrop),
                f64::from(backdrop),
                f64::from(backdrop),
                1.0,
            )),
            blend_space,
            max_filter_samples: 16,
        };
        let workers = super::Workers::new(1);
        let frames = std::sync::Arc::new(super::FramePool::default());
        let result = super::composite(&workers, &frames, &[layer], settings).expect("draws");
        result
            .stored_bits()
            .iter()
            .map(|&bits| super::half::load4(bits))
            .collect()
    }

    #[test]
    fn the_short_blend_agrees_with_the_full_one() {
        let size = RenderSize::new(1, 1).expect("size");
        let image = CpuImage::from_premultiplied_rgba8(size, &[255; 4]).expect("picture");
        let layer = LayerInput {
            image: &image,
            visual: placed(size, size, [0.0, 0.0]),
            blend_mode: BlendMode::Normal,
        };
        let settings = CompositeSettings {
            size,
            background: None,
            blend_space: BlendSpace::LinearLight,
            max_filter_samples: 1,
        };
        let prepared = PreparedLayer::new(&layer, PixelBox::whole(size), settings);
        let mut state = 7_u32;
        let mut unit = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f32::from(u16::try_from(state >> 16).expect("16 bits")) / 65_535.0
        };
        let ends = [0.0, 1.0e-7, 1.0e-4, 0.5, 1.0];
        let edges = ends.iter().flat_map(|a| ends.map(|b| [*a, b]));
        let cases = edges.collect::<Vec<_>>();
        for index in 0..200_000 {
            let [source_alpha, backdrop_alpha] = match cases.get(index) {
                Some(case) => *case,
                None => [unit(), unit()],
            };
            for linear_light in [false, true] {
                let alpha = if linear_light { 1.0 } else { backdrop_alpha };
                let backdrop = [unit() * alpha, unit() * alpha, unit() * alpha, alpha];
                let backdrop = half::store4_nearest(backdrop);
                let source = [unit(), unit(), unit(), 1.0].map(|value| value * source_alpha);
                let short = prepared.composite_source(backdrop, source, linear_light);
                let full = prepared.blend_pixel(backdrop, source, linear_light);
                if source_alpha > 0.0 && source_alpha < super::NEARLY_OPAQUE_ENCODED {
                    for (short, full) in short.iter().zip(full) {
                        assert!(short.abs_diff(full) <= 1, "{source:?} over {backdrop:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_linear_light_shortcut_stays_within_a_code_of_the_blend() {
        let opacity = super::NEARLY_OPAQUE_LINEAR;
        let codes = (0..=16_u16)
            .map(|step| u8::try_from((step * 16).min(255)).expect("code"))
            .collect::<Vec<_>>();
        for &backdrop_code in &codes {
            let backdrop = f32::from(backdrop_code) / 255.0;
            let stored = composite_row(&codes, backdrop, opacity, BlendSpace::LinearLight);
            for (&code, stored) in codes.iter().zip(&stored) {
                let source = f32::from(code) / 255.0 * opacity;
                let expected = super::blend(
                    [backdrop, backdrop, backdrop, 1.0],
                    [source, source, source, opacity],
                    BlendMode::Normal,
                    true,
                );
                for channel in 0..3 {
                    assert!(
                        (stored[channel] - expected[channel]).abs() * 255.0 <= 1.0,
                        "source {code} over {backdrop_code}: {stored:?} vs {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_nearly_opaque_layer_in_encoded_space_mixes_the_backdrop_directly() {
        let opacity = 0.997_f32;
        let stored = composite_row(&[0], 1.0, opacity, BlendSpace::SrgbEncoded);
        let expected = 1.0 - opacity;
        for channel in 0..3 {
            assert!(
                (stored[0][channel] - expected).abs() < 1e-3,
                "{:?} vs {expected}",
                stored[0]
            );
        }
    }
}
