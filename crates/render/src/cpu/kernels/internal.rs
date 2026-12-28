//! The internal passes: the blur and glow passes, shape-mask combines, the track matte and the
//! key mixes.

use super::effects::{centre, effect_row, luminance, output, premultiplied, saturate, straight};
use super::{CpuKernel, KernelContext, builtin_smoothstep, mix4, transition_row};
use crate::builtins::{
    ENLARGE_ID, FOCUS_COMBINE_ID, GAUSSIAN_BLUR_PASS_ID, GLOW_COMBINE_ID, GLOW_THRESHOLD_ID,
    REDUCE_ID, SHADOW_COMBINE_ID, SHADOW_OFFSET_ID, UNSHARP_COMBINE_ID,
};
use crate::composite::PixelRect;
use crate::content_region::Resampling;
use crate::cpu::curves;
use crate::cpu::half;
use crate::cpu::image::{CpuImage, PixelBox, Pixels};
use crate::masking::{
    KEY_MIX_BACKDROP, KEY_MIX_EFFECT_ID, KEY_MIX_MASK, KEY_MIX_OPACITY, KEY_MIX_UNMASKED_EFFECT_ID,
    MASK_COMBINE_EFFECT_IDS, MASK_COMBINE_NAMES, MAX_SHAPE_MASKS, TRACK_MATTE_EFFECT_ID,
};

/// The kernel for the built-in `id` (version 1), if this module has it.
pub(super) fn kernel(id: &str) -> Option<&'static dyn CpuKernel> {
    Some(match id {
        GAUSSIAN_BLUR_PASS_ID => &BlurPass,
        REDUCE_ID => &Reduce,
        ENLARGE_ID => &Enlarge,
        GLOW_THRESHOLD_ID => &GlowThreshold,
        GLOW_COMBINE_ID => &GlowCombine,
        UNSHARP_COMBINE_ID => &UnsharpCombine,
        FOCUS_COMBINE_ID => &FocusCombine,
        SHADOW_OFFSET_ID => &ShadowOffset,
        SHADOW_COMBINE_ID => &ShadowCombine,
        TRACK_MATTE_EFFECT_ID => &TrackMatte,
        KEY_MIX_EFFECT_ID | KEY_MIX_UNMASKED_EFFECT_ID => &KeyMix,
        _ if MASK_COMBINE_EFFECT_IDS.contains(&id) => &MaskCombine,
        _ => return None,
    })
}

/// Taps a blur pass reads on either side at most (gaussian-blur.wgsl).
const PASS_REACH: i32 = 12;

/// One blur pass's reach and Gaussian weights, indexed by tap plus [`PASS_REACH`].
struct Taps {
    reach: i32,
    weights: [f32; 2 * PASS_REACH as usize + 1],
    sum: f32,
}

impl Taps {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss
    )]
    fn new(context: &KernelContext<'_>) -> Self {
        let sigma = context.float("sigma").max(0.0001);
        let budget = ((context.max_filter_samples() * 0.5).floor() as i32).max(1);
        let reach = ((sigma * 3.0).ceil() as i32).min(PASS_REACH.min(budget));
        let mut weights = [0.0; 2 * PASS_REACH as usize + 1];
        let mut sum = 0.0;
        // Summed in the shader's order, from -12 up.
        for index in -reach..=reach {
            let position = index as f32 / sigma;
            let weight = libm::expf(-0.5 * position * position);
            weights[(index + PASS_REACH) as usize] = weight;
            sum += weight;
        }
        Self {
            reach,
            weights,
            sum,
        }
    }

    fn weight(&self, index: i32) -> f32 {
        #[allow(clippy::cast_sign_loss)]
        self.weights[(index + PASS_REACH) as usize]
    }
}

#[derive(Copy, Clone)]
enum Row<'a> {
    Empty,
    Half(u32, &'a [[u16; 4]]),
    Unorm8(u32, &'a [[u8; 4]]),
}

impl<'a> Row<'a> {
    fn of(image: &'a CpuImage, y: u32) -> Self {
        let bounds = image.bounds();
        if y < bounds.y || y >= bounds.bottom() {
            return Self::Empty;
        }
        let width = bounds.width as usize;
        let start = (y - bounds.y) as usize * width;
        match image.pixels() {
            Pixels::Half(pixels) => Self::Half(bounds.x, &pixels[start..start + width]),
            Pixels::Unorm8(pixels) => Self::Unorm8(bounds.x, &pixels[start..start + width]),
        }
    }

    /// Texels of columns `column..column + out.len()`, transparent outside the content.
    fn decode(self, column: u32, out: &mut [[f32; 4]]) {
        out.fill([0.0; 4]);
        let (first, length) = match self {
            Self::Empty => return,
            Self::Half(first, pixels) => (first, pixels.len()),
            Self::Unorm8(first, pixels) => (first, pixels.len()),
        };
        let from = first.max(column) as usize;
        let to = (first as usize + length).min(column as usize + out.len());
        if from >= to {
            return;
        }
        let out = &mut out[from - column as usize..to - column as usize];
        let start = from - first as usize;
        match self {
            Self::Empty => {}
            Self::Half(_, pixels) => {
                // `half` uses F16C where available; the conversion is exact either way.
                use ::half::slice::{HalfBitsSliceExt as _, HalfFloatSliceExt as _};
                let pixels: &[::half::f16] = pixels[start..start + out.len()]
                    .as_flattened()
                    .reinterpret_cast();
                pixels.convert_to_f32_slice(out.as_flattened_mut());
            }
            Self::Unorm8(_, pixels) => {
                for (out, pixel) in out.iter_mut().zip(&pixels[start..]) {
                    *out = pixel.map(half::unorm8_value);
                }
            }
        }
    }
}

/// Where tap `index` lands, `index * spacing` texels from the centre: whole texels before it and
/// the next texel's weight. Offsets clamp at `extent + 1`, which reads the same edge.
#[allow(clippy::cast_possible_truncation)]
fn tap_offset(spacing: f32, index: i32, extent: u32) -> (i64, f32) {
    let limit = i64::from(extent) + 1;
    let offset = f64::from(spacing) * f64::from(index);
    let whole = offset.floor();
    ((whole as i64).clamp(-limit, limit), (offset - whole) as f32)
}

#[inline]
fn add_weighted(sum: &mut [f32; 4], sample: [f32; 4], weight: f32) {
    for channel in 0..4 {
        sum[channel] += sample[channel] * weight;
    }
}

#[inline]
fn add_between(sum: &mut [f32; 4], a: [f32; 4], b: [f32; 4], t: f32, weight: f32) {
    for channel in 0..4 {
        sum[channel] += (a[channel] + (b[channel] - a[channel]) * t) * weight;
    }
}

/// gaussian-blur.wgsl: one axis of a Gaussian, taps `step` apart in uv.
///
/// Taps are bilinear with edge repeat and summed in the shader's order. Each lands exactly
/// `index * step` from the centre, as the sampler's fixed-point coordinates place it (not via an
/// `f32` uv round trip), so every pixel in a row reads the same two texels with the same weights.
struct BlurPass;

impl CpuKernel for BlurPass {
    #[allow(clippy::cast_precision_loss)]
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let reach = Taps::new(context).reach as f32;
        let step = context.vec2("step").map(|step| step.abs() * reach);
        resampled_bounds(context, step)
    }

    fn bounds_resample(&self) -> bool {
        true
    }

    #[allow(clippy::cast_precision_loss)]
    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let taps = Taps::new(context);
        let step = context.vec2("step");
        let (scale, origin) = (context.vec2("scale"), context.vec2("origin"));
        let from = context.source_a.size();
        match shifted_texels(context) {
            Some(shift) if step[1] == 0.0 => {
                let row = (i64::from(y) + shift[1]).clamp(0, i64::from(from.height) - 1);
                let first = i64::from(x0) + shift[0];
                horizontal(context, &taps, step[0] * from.width as f32, row, first, out);
            }
            Some(shift) if step[0] == 0.0 && shift[0] >= 0 => {
                let row = i64::from(y) + shift[1];
                let column = i64::from(x0) + shift[0];
                vertical(
                    context,
                    &taps,
                    step[1] * from.height as f32,
                    row,
                    column,
                    out,
                );
            }
            _ => super::shade_row(context, y, x0, out, |_, uv| {
                let uv = [0, 1].map(|axis| uv[axis] * scale[axis] + origin[axis]);
                let mut result = [0.0_f32; 4];
                for index in -taps.reach..=taps.reach {
                    let offset = index as f32;
                    let sample =
                        context.sample_src([uv[0] + step[0] * offset, uv[1] + step[1] * offset]);
                    add_weighted(&mut result, sample, taps.weight(index));
                }
                result.map(|value| value / taps.sum)
            }),
        }
    }
}

/// A pass along x, taps `spacing` texels apart: every tap reads row `y`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
fn horizontal(
    context: &KernelContext<'_>,
    taps: &Taps,
    spacing: f32,
    row: i64,
    first: i64,
    out: &mut [[f32; 4]],
) {
    let columns = context.source_a.size().width;
    let width = columns as usize;
    let offsets = (-taps.reach..=taps.reach)
        .map(|index| tap_offset(spacing, index, columns))
        .collect::<Vec<_>>();
    // Edge texels repeated past both ends as far as any tap reads, so no tap needs clamping.
    let pad = offsets
        .iter()
        .map(|&(whole, _)| whole.unsigned_abs() as usize + 1)
        .max()
        .unwrap_or(1)
        + usize::from(first < 0) * first.unsigned_abs() as usize
        + (first.max(0) as usize + out.len()).saturating_sub(width);
    let mut line = vec![[0.0_f32; 4]; width + 2 * pad];
    Row::of(context.source_a, row as u32).decode(0, &mut line[pad..pad + width]);
    let (left, right) = (line[pad], line[pad + width - 1]);
    line[..pad].fill(left);
    line[pad + width..].fill(right);
    out.fill([0.0; 4]);
    for (index, &(whole, fraction)) in (-taps.reach..=taps.reach).zip(&offsets) {
        let weight = taps.weight(index);
        let first = (first + whole + pad as i64) as usize;
        let texels = &line[first..=first + out.len()];
        if fraction == 0.0 {
            for (sum, texel) in out.iter_mut().zip(texels) {
                add_weighted(sum, *texel, weight);
            }
        } else {
            for (sum, pair) in out.iter_mut().zip(texels.windows(2)) {
                add_between(sum, pair[0], pair[1], fraction, weight);
            }
        }
    }
    for pixel in out.iter_mut() {
        *pixel = pixel.map(|value| value / taps.sum);
    }
}

/// A pass along y, taps `spacing` rows apart, each reading one or two rows.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn vertical(
    context: &KernelContext<'_>,
    taps: &Taps,
    spacing: f32,
    row: i64,
    column: i64,
    out: &mut [[f32; 4]],
) {
    let image = context.source_a;
    let last = i64::from(image.size().height) - 1;
    let mut rows = vec![[0.0_f32; 4]; out.len() * 2];
    let (upper, lower) = rows.split_at_mut(out.len());
    out.fill([0.0; 4]);
    for index in -taps.reach..=taps.reach {
        let (whole, fraction) = tap_offset(spacing, index, image.size().height);
        let top = row + whole;
        let above = Row::of(image, top.clamp(0, last) as u32);
        let below = Row::of(image, (top + 1).clamp(0, last) as u32);
        let weight = taps.weight(index);
        if fraction == 0.0 {
            if matches!(above, Row::Empty) {
                continue;
            }
            above.decode(column as u32, upper);
            for (sum, texel) in out.as_flattened_mut().iter_mut().zip(upper.as_flattened()) {
                *sum += texel * weight;
            }
        } else {
            if matches!((above, below), (Row::Empty, Row::Empty)) {
                continue;
            }
            above.decode(column as u32, upper);
            below.decode(column as u32, lower);
            for ((sum, a), b) in out.iter_mut().zip(upper.iter()).zip(lower.iter()) {
                add_between(sum, *a, *b, fraction, weight);
            }
        }
    }
    for pixel in out.iter_mut() {
        *pixel = pixel.map(|value| value / taps.sum);
    }
}

fn shifted_texels(context: &KernelContext<'_>) -> Option<[i64; 2]> {
    let (from, to) = (context.source_a.size(), context.size);
    let (scale, origin) = (context.vec2("scale"), context.vec2("origin"));
    let axis = |axis: usize, from: u32, to: u32| {
        let texels = f64::from(from);
        let same_scale = (f64::from(scale[axis]) * texels - f64::from(to)).abs() < 0.01;
        whole(f64::from(origin[axis]) * texels).filter(|_| same_scale)
    };
    Some([
        axis(0, from.width, to.width)?,
        axis(1, from.height, to.height)?,
    ])
}

fn resampled_bounds(context: &KernelContext<'_>, reach: [f32; 2]) -> PixelBox {
    let region = context.source_a.bounds();
    let reached = Resampling::placed(context.vec2("scale"), context.vec2("origin"), reach).reached(
        PixelRect {
            x: region.x,
            y: region.y,
            width: region.width,
            height: region.height,
        },
        context.source_a.size(),
        context.size,
    );
    PixelBox {
        x: reached.x,
        y: reached.y,
        width: reached.width,
        height: reached.height,
    }
}

struct Reduce;

impl CpuKernel for Reduce {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        resampled_bounds(context, context.vec2("reach"))
    }

    fn bounds_resample(&self) -> bool {
        true
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let taps = reducing_taps(context);
        if let Some(texels) = ReducedTexels::of(context, taps) {
            return texels.row(context.source_a, y, x0, out);
        }
        let (scale, origin) = (context.vec2("scale"), context.vec2("origin"));
        let reach = context.vec2("reach");
        super::shade_row(context, y, x0, out, |_, uv| {
            let mut total = [0.0_f32; 4];
            let mut weight_sum = 0.0;
            for (along, weight) in reducing_weights(taps) {
                let at =
                    [0, 1].map(|axis| uv[axis] * scale[axis] + origin[axis] + reach[axis] * along);
                add_weighted(&mut total, context.sample_src(at), weight);
                weight_sum += weight;
            }
            total.map(|value| value / weight_sum)
        });
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "one to sixteen"
)]
fn reducing_taps(context: &KernelContext<'_>) -> u8 {
    context
        .max_filter_samples()
        .clamp(1.0, context.float("taps")) as u8
}

fn reducing_weights(taps: u8) -> impl Iterator<Item = (f32, f32)> {
    (0..taps).map(move |index| {
        let along = (2.0 * f32::from(index) + 1.0) / f32::from(taps) - 1.0;
        (along, 1.0 - along.abs())
    })
}

struct ReducedTexels {
    columns: [i64; 2],
    rows: [i64; 2],
    taps: u8,
}

impl ReducedTexels {
    fn of(context: &KernelContext<'_>, taps: u8) -> Option<Self> {
        let source = context.source_a.size();
        let (scale, origin, reach) = (
            context.vec2("scale"),
            context.vec2("origin"),
            context.vec2("reach"),
        );
        let axis = |axis: usize, pixels: u32, texels: u32| {
            let step = f64::from(scale[axis]) * f64::from(texels) / f64::from(pixels);
            let first = f64::from(origin[axis]) * f64::from(texels) + step / 2.0;
            let reach = f64::from(reach[axis]) * f64::from(texels);
            let step = whole(step)?;
            if reach == 0.0 {
                return (step == 1).then_some([whole(first - 0.5)?, 1]);
            }
            (whole(reach * 2.0)? == i64::from(taps)).then_some([whole(first - reach)?, step])
        };
        let one_axis = (reach[0] == 0.0) != (reach[1] == 0.0);
        one_axis.then_some(Self {
            columns: axis(0, context.size.width, source.width)?,
            rows: axis(1, context.size.height, source.height)?,
            taps,
        })
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to the texels"
    )]
    fn row(&self, source: &CpuImage, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let size = source.size();
        let (last_column, last_row) = (i64::from(size.width) - 1, i64::from(size.height) - 1);
        let texels = |row: i64| Row::of(source, row.clamp(0, last_row) as u32);
        let mut line = vec![[0.0_f32; 4]; size.width as usize];
        let ([column, across], [row, down]) = (self.columns, self.rows);
        let top = row + i64::from(y) * down;
        let taps = || (0_i64..).zip(reducing_weights(self.taps));
        let weight_sum = taps().map(|(_, (_, weight))| weight).sum::<f32>();
        out.fill([0.0; 4]);
        if across == 1 {
            for (by, (_, weight)) in taps() {
                let row = texels(top + by);
                if matches!(row, Row::Empty) {
                    continue;
                }
                row.decode(0, &mut line);
                for (x, total) in (i64::from(x0)..).zip(out.iter_mut()) {
                    let from = (column + x).clamp(0, last_column);
                    add_weighted(total, line[from as usize], weight);
                }
            }
        } else {
            texels(top).decode(0, &mut line);
            for (x, total) in (i64::from(x0)..).zip(out.iter_mut()) {
                for (by, (_, weight)) in taps() {
                    let from = (column + x * across + by).clamp(0, last_column);
                    add_weighted(total, line[from as usize], weight);
                }
            }
        }
        for pixel in out {
            *pixel = pixel.map(|value| value / weight_sum);
        }
    }
}

#[expect(clippy::cast_possible_truncation, reason = "texels of one picture")]
fn whole(value: f64) -> Option<i64> {
    let nearest = value.round();
    ((value - nearest).abs() < 0.01).then_some(nearest as i64)
}

struct Enlarge;

impl CpuKernel for Enlarge {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        resampled_bounds(context, context.vec2("texel"))
    }

    fn bounds_resample(&self) -> bool {
        true
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let source = context.source_a.size();
        let (scale, origin) = (context.vec2("scale"), context.vec2("origin"));
        let spline = |axis: usize, pixel: u32, pixels: u32, texels: u32| {
            let uv = (f64::from(pixel) + 0.5) / f64::from(pixels);
            SplineTaps::at(
                (uv * f64::from(scale[axis]) + f64::from(origin[axis])) * f64::from(texels),
                texels,
            )
        };
        let mut line = vec![[0.0_f32; 4]; source.width as usize];
        let mut mixed = line.clone();
        let down = spline(1, y, context.size.height, source.height);
        for (row, weight) in down.texels.into_iter().zip(down.weights) {
            Row::of(context.source_a, row).decode(0, &mut line);
            for (total, texel) in mixed.iter_mut().zip(&line) {
                add_weighted(total, *texel, weight);
            }
        }
        for (x, pixel) in (x0..).zip(out) {
            let across = spline(0, x, context.size.width, source.width);
            *pixel = [0.0; 4];
            for (column, weight) in across.texels.into_iter().zip(across.weights) {
                add_weighted(pixel, mixed[column as usize], weight);
            }
        }
    }
}

struct SplineTaps {
    texels: [u32; 3],
    weights: [f32; 3],
}

impl SplineTaps {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to the texels"
    )]
    fn at(position: f64, texels: u32) -> Self {
        let last = f64::from(texels - 1);
        let center = position.floor();
        let t = (position - center) as f32;
        let (before, after) = (0.5 * (1.0 - t) * (1.0 - t), 0.5 * t * t);
        Self {
            texels: [-1.0, 0.0, 1.0].map(|by| (center + by).clamp(0.0, last) as u32),
            weights: [before, 1.0 - before - after, after],
        }
    }
}

/// glow-threshold.wgsl: the glowing part of each pixel.
struct GlowThreshold;

impl CpuKernel for GlowThreshold {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let black_glows = context.float("threshold") < context.float("knee") * 0.5;
        if black_glows {
            return PixelBox::whole(context.size);
        }
        context.source_a.bounds()
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let threshold = context.float("threshold");
        let knee = context.float("knee");
        let hard = knee == 0.0;
        if hard {
            return effect_row(context, y, x0, out, |_, _, src| {
                let rgb = straight(src, 0.0001).map(|value| (value - threshold).max(0.0));
                [rgb[0], rgb[1], rgb[2], 0.0]
            });
        }
        let start = threshold - knee * 0.5;
        effect_row(context, y, x0, out, |_, _, src| {
            let rgb = straight(src, 0.0001).map(|value| {
                let ramp = (value - start).clamp(0.0, knee);
                (ramp * ramp / (2.0 * knee)).max(value - threshold)
            });
            [rgb[0], rgb[1], rgb[2], 0.0]
        });
    }
}

/// Pixels a two-input pass that keeps `from`'s alpha can draw through the transition wrapper.
fn wrapped_bounds(context: &KernelContext<'_>, body: PixelBox) -> PixelBox {
    if context.progress() <= 0.0 {
        context.source_a.bounds()
    } else if context.progress() >= 1.0 {
        context.source_b.bounds()
    } else {
        body
    }
}

/// glow-combine.wgsl: the source with its bloom added.
struct GlowCombine;

impl CpuKernel for GlowCombine {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        wrapped_bounds(context, context.source_a.bounds())
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let intensity = context.float("intensity");
        let color = context.vec4("color");
        let _ = context.size;
        #[expect(clippy::float_cmp, reason = "the defaults draw as before")]
        let white = color == [1.0; 4];
        if white {
            return transition_row(context, y, x0, out, |x, _| {
                let src = context.from_here(x, y);
                let bloom = context.to_here(x, y);
                let base = straight(src, 0.0001);
                let rgb = [0, 1, 2].map(|c| saturate(base[c] + bloom[c] * intensity));
                premultiplied(rgb, src[3])
            });
        }
        let strength = color[3] * intensity;
        let tint = [0, 1, 2].map(|c| color[c] * strength);
        transition_row(context, y, x0, out, |x, _| {
            let src = context.from_here(x, y);
            let bloom = context.to_here(x, y);
            let base = straight(src, 0.0001);
            let rgb = [0, 1, 2].map(|c| saturate(base[c] + bloom[c] * tint[c]));
            premultiplied(rgb, src[3])
        });
    }
}

/// unsharp-combine.wgsl: the source pushed away from its blur.
struct UnsharpCombine;

impl CpuKernel for UnsharpCombine {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        wrapped_bounds(context, context.source_a.bounds())
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let amount = context.float("amount");
        let threshold = context.float("threshold");
        let _ = context.size;
        transition_row(context, y, x0, out, |x, _| {
            let src = context.from_here(x, y);
            if src[3] <= 0.0001 {
                return src;
            }
            let blurred = context.to_here(x, y);
            let center = [src[0] / src[3], src[1] / src[3], src[2] / src[3]];
            let around = if blurred[3] > 0.0001 {
                [0, 1, 2].map(|c| blurred[c] / blurred[3])
            } else {
                center
            };
            let detail = [0, 1, 2].map(|c| center[c] - around[c]);
            let weight = builtin_smoothstep(0.0, threshold, luminance(detail).abs());
            output(
                [0, 1, 2].map(|c| center[c] + detail[c] * amount * weight),
                src[3],
            )
        });
    }
}

/// focus-combine.wgsl: the source and its two blurs mixed by distance from the band.
struct FocusCombine;

impl FocusCombine {
    fn input<'a>(context: &KernelContext<'a>, name: &str) -> Option<&'a CpuImage> {
        context
            .inputs
            .iter()
            .find(|(input, _)| *input == name)
            .map(|(_, image)| *image)
    }
}

impl CpuKernel for FocusCombine {
    // The blurs reach past the source.
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        ["soft", "blurred"]
            .into_iter()
            .filter_map(|name| Self::input(context, name))
            .fold(context.source_a.bounds(), |covered, image| {
                covered.union(image.bounds())
            })
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let resolution = context.resolution();
        let aspect = resolution[0] / resolution[1];
        let position = context.float("position");
        let angle = context.float("angle").to_radians();
        let normal = [libm::sinf(angle), libm::cosf(angle)];
        let focus = context.float("focus");
        let falloff = context.float("falloff");
        let (soft, blurred) = (
            Self::input(context, "soft"),
            Self::input(context, "blurred"),
        );
        let size = context.size;
        effect_row(context, y, x0, out, |x, uv, src| {
            let offset = [(uv[0] - 0.5) * aspect, uv[1] - position];
            let off_focus = (offset[0] * normal[0] + offset[1] * normal[1]).abs();
            let w = builtin_smoothstep(focus * 0.5, focus * 0.5 + falloff, off_focus);
            let soft = soft.map_or([0.0; 4], |image| centre(image, size, x, y));
            let blurred = blurred.map_or([0.0; 4], |image| centre(image, size, x, y));
            if w < 0.5 {
                mix4(src, soft, w * 2.0)
            } else {
                mix4(soft, blurred, w * 2.0 - 1.0)
            }
        });
    }
}

/// The track matte (masking.rs `track_matte_definition`).
struct TrackMatte;

impl CpuKernel for TrackMatte {
    // Without inversion the matte's coverage is zero where it is transparent.
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let picture = context.source_a.bounds();
        let body = if context.boolean("inverted") {
            picture
        } else {
            picture.intersect(context.source_b.bounds())
        };
        wrapped_bounds(context, body)
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let luma = context.boolean("luma");
        let inverted = context.boolean("inverted");
        let _ = context.size;
        transition_row(context, y, x0, out, |x, _| {
            let picture = context.from_here(x, y);
            let matte = context.to_here(x, y);
            let mut coverage = matte[3];
            if luma {
                let alpha = matte[3].max(0.000_001);
                let linear = [0, 1, 2].map(|c| curves::srgb_to_linear(saturate(matte[c] / alpha)));
                coverage = luminance(linear) * matte[3];
            }
            if inverted {
                coverage = 1.0 - coverage;
            }
            let coverage = saturate(coverage);
            picture.map(|value| value * coverage)
        });
    }
}

/// Mirrors masking.rs `key_mix_definition`.
struct KeyMix;

impl KeyMix {
    fn input<'a>(context: &KernelContext<'a>, name: &str) -> Option<&'a CpuImage> {
        context
            .inputs
            .iter()
            .find(|(input, _)| *input == name)
            .map(|(_, image)| *image)
    }

    fn masked(context: &KernelContext<'_>) -> bool {
        context
            .definition
            .inputs
            .iter()
            .any(|input| input.name == KEY_MIX_MASK)
    }
}

/// Mirrors key-mix.wgsl `builtin_key_mix`.
#[inline]
fn key_mix(backdrop: [f32; 4], picture: [f32; 4], coverage: f32) -> [f32; 4] {
    let k = saturate(coverage);
    if k <= 0.0 {
        return backdrop;
    }
    if k >= 1.0 {
        return picture;
    }
    [0, 1, 2, 3].map(|channel| backdrop[channel] * (1.0 - k) + picture[channel] * k)
}

impl CpuKernel for KeyMix {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let backdrop =
            Self::input(context, KEY_MIX_BACKDROP).map_or(PixelBox::EMPTY, CpuImage::bounds);
        backdrop.union(context.source_a.bounds())
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let opacity = context.float(KEY_MIX_OPACITY);
        let backdrop = Self::input(context, KEY_MIX_BACKDROP);
        let mask = Self::masked(context).then(|| Self::input(context, KEY_MIX_MASK));
        let size = context.size;
        effect_row(context, y, x0, out, |x, _, src| {
            let behind = backdrop.map_or([0.0; 4], |image| centre(image, size, x, y));
            let coverage = match mask {
                None => opacity,
                Some(image) => opacity * image.map_or(0.0, |image| centre(image, size, x, y)[3]),
            };
            key_mix(behind, src, coverage)
        });
    }
}

/// The shape-mask combine for one to eight masks (masking.rs `mask_combine_definition`); the
/// count comes from the definition.
struct MaskCombine;

/// One mask's coverage picture (unbound samples transparent), inversion and mode.
#[derive(Copy, Clone)]
struct Mask<'a> {
    image: Option<&'a CpuImage>,
    invert: bool,
    mode: u32,
}

impl MaskCombine {
    fn masks<'a>(context: &KernelContext<'a>) -> ([Mask<'a>; MAX_SHAPE_MASKS], usize) {
        let count = context.definition.inputs.len().min(MAX_SHAPE_MASKS);
        let mut masks = [Mask {
            image: None,
            invert: false,
            mode: 0,
        }; MAX_SHAPE_MASKS];
        for (mask, names) in masks.iter_mut().zip(&MASK_COMBINE_NAMES[..count]) {
            *mask = Mask {
                image: context
                    .inputs
                    .iter()
                    .find(|(name, _)| *name == names.input)
                    .map(|(_, image)| *image),
                invert: context.boolean(names.invert),
                mode: context.choice(names.mode),
            };
        }
        (masks, count)
    }
}

/// `builtin_mask_step`.
#[inline]
fn mask_step(coverage: f32, mask: f32, invert: bool, mode: u32) -> f32 {
    let mut m = saturate(mask);
    if invert {
        m = 1.0 - m;
    }
    match mode {
        1 => coverage * (1.0 - m),
        2 => coverage * m,
        _ => coverage + m - coverage * m,
    }
}

impl CpuKernel for MaskCombine {
    // Coverage starting empty grows only where an added mask covers; subtract and intersect never
    // raise it.
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let source = context.source_a.bounds();
        if context.choice("mode0") != 0 {
            return source;
        }
        let (masks, count) = Self::masks(context);
        let mut covered = PixelBox::EMPTY;
        for mask in masks[..count].iter().filter(|mask| mask.mode == 0) {
            match mask.image {
                Some(image) if !mask.invert => covered = covered.union(image.bounds()),
                // An inverted added mask can cover everything.
                _ => return source,
            }
        }
        source.intersect(covered.expand(1, context.size))
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let (masks, count) = Self::masks(context);
        let masks = &masks[..count];
        let start = if context.choice("mode0") == 0 {
            0.0
        } else {
            1.0
        };
        let size = context.size;
        effect_row(context, y, x0, out, |x, _, src| {
            let mut coverage = start;
            for mask in masks {
                let value = mask.image.map_or(0.0, |image| centre(image, size, x, y)[3]);
                coverage = mask_step(coverage, value, mask.invert, mask.mode);
            }
            let coverage = saturate(coverage);
            src.map(|value| value * coverage)
        });
    }
}

/// shadow-offset.wgsl: the source's alpha moved by `offset`, in the shadow color.
struct ShadowOffset;

impl CpuKernel for ShadowOffset {
    // Offset source pixels plus room for the bilinear neighbour and rounding; a side on the canvas
    // edge still reaches it, as the sampler repeats the edge.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let source = context.source_a.bounds();
        let offset = context.vec2("offset");
        let size = context.size;
        if source.is_empty() {
            return source;
        }
        if context.source_a.size() != size || !offset.iter().all(|value| value.is_finite()) {
            return PixelBox::whole(size);
        }
        let extent = [size.width as f32, size.height as f32];
        let shift = [offset[0] * extent[0], offset[1] * extent[1]];
        let low = [
            source.x as f32 + shift[0] - 2.0,
            source.y as f32 + shift[1] - 2.0,
        ];
        let high = [
            source.right() as f32 + shift[0] + 2.0,
            source.bottom() as f32 + shift[1] + 2.0,
        ];
        let clamp = |value: f32, axis: usize| value.max(0.0).min(extent[axis]) as u32;
        let x = if source.x == 0 {
            0
        } else {
            clamp(low[0].floor(), 0)
        };
        let y = if source.y == 0 {
            0
        } else {
            clamp(low[1].floor(), 1)
        };
        let right = if source.right() == size.width {
            size.width
        } else {
            clamp(high[0].ceil(), 0)
        };
        let bottom = if source.bottom() == size.height {
            size.height
        } else {
            clamp(high[1].ceil(), 1)
        };
        if right <= x || bottom <= y {
            return PixelBox::EMPTY;
        }
        PixelBox {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let offset = context.vec2("offset");
        let color = context.vec4("color");
        let opacity = context.float("opacity");
        effect_row(context, y, x0, out, |_, uv, _| {
            let moved = context.sample_src([uv[0] - offset[0], uv[1] - offset[1]]);
            let coverage = moved[3] * opacity * color[3];
            [color[0], color[1], color[2], 1.0].map(|value| value * coverage)
        });
    }
}

/// shadow-combine.wgsl: the source over its softened shadow, or the shadow alone.
struct ShadowCombine;

impl CpuKernel for ShadowCombine {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let shadow = context.source_b.bounds();
        let body = if context.boolean("shadow_only") {
            shadow
        } else {
            shadow.union(context.source_a.bounds())
        };
        wrapped_bounds(context, body)
    }

    fn row(&self, context: &KernelContext<'_>, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        let shadow_only = context.boolean("shadow_only");
        let _ = context.size;
        transition_row(context, y, x0, out, |x, _| {
            let shadow = context.to_here(x, y);
            if shadow_only {
                return shadow;
            }
            let src = context.from_here(x, y);
            let rest = 1.0 - src[3];
            [0, 1, 2, 3].map(|c| src[c] + shadow[c] * rest)
        });
    }
}
