//! The internal passes: the blur and glow passes, shape-mask combines, the track matte and the
//! key mixes.

use std::f32::consts::TAU;

use super::effects::stylize::LargestAlpha;
use super::effects::{
    aspect, centre, effect_row, grow, luminance, margin, output, premultiplied, saturate, straight,
};
use super::rows::{
    AddBetween, AddWeighted, Divide, FixedTaps, KernelScratch, RowWindow, texel_offset,
};
use super::{CpuKernel, KernelContext, builtin_smoothstep, mix4, transition_row};
use crate::builtins::{
    ENLARGE_ID, FOCUS_COMBINE_ID, GAUSSIAN_BLUR_PASS_ID, GLOW_COMBINE_ID, GLOW_THRESHOLD_ID,
    OUTLINE_COMBINE_ID, OUTLINE_FILL_ID, REDUCE_ID, SHADOW_COMBINE_ID, SHADOW_OFFSET_ID,
    UNSHARP_COMBINE_ID,
};
use crate::composite::PixelRect;
use crate::content_region::Resampling;
use crate::cpu::curves;
use crate::cpu::image::{CpuImage, PixelBox};
use crate::masking::{
    KEY_MIX_BACKDROP, KEY_MIX_EFFECT_ID, KEY_MIX_MASK, KEY_MIX_OPACITY, KEY_MIX_UNMASKED_EFFECT_ID,
    MASK_COMBINE_EFFECT_IDS, MASK_COMBINE_NAMES, MAX_SHAPE_MASKS, TRACK_MATTE_EFFECT_ID,
};
use crate::outline::FILL_STEP_PARAMS;

/// The kernel for the built-in `id` (version 1), if this module has it.
pub(super) fn kernel(id: &str) -> Option<&'static dyn CpuKernel> {
    Some(match id {
        GAUSSIAN_BLUR_PASS_ID => &BlurPass,
        REDUCE_ID => &Reduce,
        ENLARGE_ID => &Enlarge,
        GLOW_THRESHOLD_ID => &GlowThreshold,
        GLOW_COMBINE_ID => &GlowCombine,
        UNSHARP_COMBINE_ID => &UnsharpCombine,
        OUTLINE_FILL_ID => &OutlineFill,
        OUTLINE_COMBINE_ID => &OutlineCombine,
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
    offsets: Vec<(i64, f32)>,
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
        let (step, from) = (context.vec2("step"), context.source_a.size());
        let (spacing, extent) = if step[1] == 0.0 {
            (step[0] * from.width as f32, from.width)
        } else {
            (step[1] * from.height as f32, from.height)
        };
        Self {
            reach,
            offsets: (-reach..=reach)
                .map(|index| texel_offset(f64::from(spacing) * f64::from(index), extent))
                .collect(),
            weights,
            sum,
        }
    }

    fn each(&self) -> impl Iterator<Item = ((i64, f32), f32)> {
        let weights = (-self.reach..=self.reach).map(|index| self.weight(index));
        self.offsets.iter().copied().zip(weights)
    }

    fn weight(&self, index: i32) -> f32 {
        #[allow(clippy::cast_sign_loss)]
        self.weights[(index + PASS_REACH) as usize]
    }
}

#[inline]
fn add_weighted(sum: &mut [f32; 4], sample: [f32; 4], weight: f32) {
    for channel in 0..4 {
        sum[channel] += sample[channel] * weight;
    }
}

/// gaussian-blur.wgsl: one axis of a Gaussian, taps `step` apart in uv.
///
/// Taps are bilinear with edge repeat and summed in the shader's order. Each lands exactly
/// `index * step` from the centre, as the sampler's fixed-point coordinates place it (not via an
/// `f32` uv round trip), so every pixel in a row reads the same two texels with the same weights.
struct BlurPass;

impl CpuKernel for BlurPass {
    fn samples_per_pixel(&self, context: &KernelContext<'_>) -> usize {
        Taps::new(context).offsets.len()
    }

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
    fn row(
        &self,
        context: &KernelContext<'_>,
        scratch: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let step = context.vec2("step");
        let (scale, origin) = (context.vec2("scale"), context.vec2("origin"));
        let KernelScratch {
            constants,
            rows,
            line,
            ..
        } = scratch;
        let taps = constants.get(|| Taps::new(context));
        match shifted_texels(context) {
            Some(shift) if step[1] == 0.0 => {
                let last = i64::from(context.source_a.size().height) - 1;
                let row = (i64::from(y) + shift[1]).clamp(0, last);
                let first = i64::from(x0) + shift[0];
                horizontal(context, taps, line, row, first, out);
            }
            Some(shift) if step[0] == 0.0 && shift[0] >= 0 => {
                let row = i64::from(y) + shift[1];
                let first = i64::from(x0) + shift[0];
                vertical(context, taps, rows, row, first, out);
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

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
fn horizontal(
    context: &KernelContext<'_>,
    taps: &Taps,
    line: &mut Vec<[f32; 4]>,
    row: i64,
    first: i64,
    out: &mut [[f32; 4]],
) {
    let (image, instructions) = (context.source_a, context.instructions);
    let width = image.size().width as usize;
    // Edge texels repeated past both ends as far as any tap reads, so no tap needs clamping.
    let pad = taps
        .offsets
        .iter()
        .map(|&(whole, _)| whole.unsigned_abs() as usize + 1)
        .max()
        .unwrap_or(1)
        + usize::from(first < 0) * first.unsigned_abs() as usize
        + (first.max(0) as usize + out.len()).saturating_sub(width);
    line.resize(width + 2 * pad, [0.0; 4]);
    image.decode_row_repeated(row as u32, -(pad as i64), line);
    let count = out.len();
    let texels = |first: usize| &line[first..first + count];
    out.fill([0.0; 4]);
    for ((whole, fraction), weight) in taps.each() {
        let first = (first + whole + pad as i64) as usize;
        if fraction == 0.0 {
            instructions.run(AddWeighted {
                sums: out,
                texels: texels(first),
                weight,
            });
        } else {
            instructions.run(AddBetween {
                sums: out,
                texels: [texels(first), texels(first + 1)],
                between: fraction,
                weight,
            });
        }
    }
    instructions.run(Divide {
        values: out,
        by: taps.sum,
    });
}

fn vertical(
    context: &KernelContext<'_>,
    taps: &Taps,
    rows: &mut RowWindow,
    row: i64,
    first: i64,
    out: &mut [[f32; 4]],
) {
    let (image, instructions) = (context.source_a, context.instructions);
    let span = taps.offsets.last().map_or(0, |last| last.0)
        - taps.offsets.first().map_or(0, |first| first.0);
    rows.fit(image, first, out.len(), span.unsigned_abs() + 2);
    out.fill([0.0; 4]);
    for ((whole, fraction), weight) in taps.each() {
        let top = row + whole;
        if fraction == 0.0 {
            if let Some(texels) = rows.row(image, top) {
                instructions.run(AddWeighted {
                    sums: out,
                    texels,
                    weight,
                });
            }
        } else if let Some(texels) = rows.pair(image, top) {
            instructions.run(AddBetween {
                sums: out,
                texels,
                between: fraction,
                weight,
            });
        }
    }
    instructions.run(Divide {
        values: out,
        by: taps.sum,
    });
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
    fn samples_per_pixel(&self, context: &KernelContext<'_>) -> usize {
        usize::from(reducing_taps(context))
    }

    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        resampled_bounds(context, context.vec2("reach"))
    }

    fn bounds_resample(&self) -> bool {
        true
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        scratch: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let taps = reducing_taps(context);
        if let Some(texels) = ReducedTexels::of(context, taps) {
            return texels.row(context, scratch, y, x0, out);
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
            let step = whole(step).filter(|step| *step > 0)?;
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
    fn row(
        &self,
        context: &KernelContext<'_>,
        scratch: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let (source, instructions) = (context.source_a, context.instructions);
        let ([column, across], [row, down]) = (self.columns, self.rows);
        let top = row + i64::from(y) * down;
        let taps = || (0_i64..).zip(reducing_weights(self.taps));
        let weight_sum = taps().map(|(_, (_, weight))| weight).sum::<f32>();
        out.fill([0.0; 4]);
        if across == 1 {
            let rows = &mut scratch.rows;
            let first = column + i64::from(x0);
            rows.fit(source, first, out.len(), self.taps.into());
            for (by, (_, weight)) in taps() {
                if let Some(texels) = rows.row(source, top + by) {
                    instructions.run(AddWeighted {
                        sums: out,
                        texels,
                        weight,
                    });
                }
            }
        } else {
            let last_row = i64::from(source.size().height) - 1;
            let line = &mut scratch.line;
            let first = column + i64::from(x0) * across;
            let across = across as usize;
            line.resize((out.len() - 1) * across + usize::from(self.taps), [0.0; 4]);
            source.decode_row_repeated(top.clamp(0, last_row) as u32, first, line);
            for (first, total) in (0..).step_by(across).zip(out.iter_mut()) {
                for (texel, (_, weight)) in line[first..].iter().zip(reducing_weights(self.taps)) {
                    add_weighted(total, *texel, weight);
                }
            }
        }
        instructions.run(Divide {
            values: out,
            by: weight_sum,
        });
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

    fn row(
        &self,
        context: &KernelContext<'_>,
        scratch: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let source = context.source_a.size();
        let (scale, origin) = (context.vec2("scale"), context.vec2("origin"));
        let spline = |axis: usize, pixel: u32, pixels: u32, texels: u32| {
            let uv = (f64::from(pixel) + 0.5) / f64::from(pixels);
            SplineTaps::at(
                (uv * f64::from(scale[axis]) + f64::from(origin[axis])) * f64::from(texels),
                texels,
            )
        };
        let KernelScratch {
            constants,
            rows,
            line,
            ..
        } = scratch;
        let across = constants.get(|| {
            (x0..)
                .take(out.len())
                .map(|x| spline(0, x, context.size.width, source.width))
                .collect::<Vec<_>>()
        });
        rows.fit(context.source_a, 0, source.width as usize, 3);
        line.clear();
        line.resize(source.width as usize, [0.0; 4]);
        let down = spline(1, y, context.size.height, source.height);
        for (row, weight) in down.texels.into_iter().zip(down.weights) {
            if let Some(texels) = rows.row(context.source_a, i64::from(row)) {
                context.instructions.run(AddWeighted {
                    sums: line,
                    texels,
                    weight,
                });
            }
        }
        for (across, pixel) in across.iter().zip(out) {
            *pixel = [0.0; 4];
            for (column, weight) in across.texels.into_iter().zip(across.weights) {
                add_weighted(pixel, line[column as usize], weight);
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

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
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

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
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

fn outline_steps(context: &KernelContext<'_>, names: &[&str]) -> Vec<[f32; 2]> {
    names
        .iter()
        .map(|name| context.vec4(name))
        .flat_map(|[a, b, c, d]| [[a, b], [c, d]])
        .filter(|step| step.iter().any(|part| *part > 0.0))
        .flat_map(|[x, y]| [[x, y], [-y, x], [-x, -y], [y, -x]])
        .collect()
}

fn outline_steps_reach(steps: &[[f32; 2]]) -> u32 {
    steps.iter().map(|step| margin(step[0])).max().unwrap_or(0)
}

struct OutlineFill;

impl CpuKernel for OutlineFill {
    fn samples_per_pixel(&self, context: &KernelContext<'_>) -> usize {
        outline_steps(context, &FILL_STEP_PARAMS).len()
    }

    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let reach = outline_steps_reach(&outline_steps(context, &FILL_STEP_PARAMS));
        grow(context.source_a.bounds(), reach, reach, context.size)
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        scratch: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let KernelScratch {
            constants,
            rows,
            line,
            ..
        } = scratch;
        let taps = constants.get(|| {
            FixedTaps::whole_texels(context, &outline_steps(context, &FILL_STEP_PARAMS), 0)
        });
        line.resize(out.len(), [0.0; 4]);
        context.source_row(y, x0, out);
        let mut covers = out.iter().map(|src| src[3]).collect::<Vec<_>>();
        taps.each(context, rows, line, y, x0, |_, samples| {
            context.instructions.run(LargestAlpha {
                covers: &mut covers,
                samples,
            });
        });
        for (pixel, cover) in out.iter_mut().zip(covers) {
            *pixel = [0.0, 0.0, 0.0, cover];
        }
    }
}

struct OutlineCombine;

impl OutlineCombine {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "WGSL `u32()` of a clamped count"
    )]
    fn taps(context: &KernelContext<'_>) -> u32 {
        (context.max_filter_samples().clamp(8.0, 64.0) as u32).div_ceil(2)
    }
}

impl CpuKernel for OutlineCombine {
    fn samples_per_pixel(&self, context: &KernelContext<'_>) -> usize {
        Self::taps(context) as usize + outline_steps(context, &FILL_STEP_PARAMS[..2]).len()
    }

    #[expect(clippy::cast_precision_loss, reason = "a picture's height")]
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let reach = margin(context.float("width") * context.size.height as f32);
        let ring = grow(context.source_a.bounds(), reach, reach, context.size);
        let steps = outline_steps_reach(&outline_steps(context, &FILL_STEP_PARAMS[..2]));
        let fill = grow(context.source_b.bounds(), steps, steps, context.size);
        wrapped_bounds(context, ring.union(fill))
    }

    #[expect(clippy::cast_precision_loss, reason = "a few taps")]
    fn row(
        &self,
        context: &KernelContext<'_>,
        scratch: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let KernelScratch {
            constants,
            rows,
            to_rows,
            line,
        } = scratch;
        let (ring, steps) = constants.get(|| {
            let taps = Self::taps(context);
            let width = context.float("width");
            let reach = [width / aspect(context)[0], width];
            let step = TAU / taps as f32;
            let offsets = (0..taps)
                .map(|i| {
                    let angle = i as f32 * step;
                    [libm::cosf(angle) * reach[0], libm::sinf(angle) * reach[1]]
                })
                .collect();
            let steps = outline_steps(context, &FILL_STEP_PARAMS[..2]);
            (
                FixedTaps::new(context, offsets),
                FixedTaps::whole_texels(context, &steps, 1),
            )
        });
        let color = context.vec4("color");
        let stroke = [
            color[0] * color[3],
            color[1] * color[3],
            color[2] * color[3],
            color[3],
        ];
        line.resize(out.len(), [0.0; 4]);
        context.source_row(y, x0, out);
        let mut covers = (x0..)
            .zip(out.iter())
            .map(|(x, src)| src[3].max(context.to_here(x, y)[3]))
            .collect::<Vec<_>>();
        for (taps, rows) in [(ring, rows), (steps, to_rows)] {
            taps.each(context, rows, line, y, x0, |_, samples| {
                context.instructions.run(LargestAlpha {
                    covers: &mut covers,
                    samples,
                });
            });
        }
        for (pixel, cover) in out.iter_mut().zip(covers) {
            let gained = cover - pixel[3];
            *pixel = std::array::from_fn(|c| pixel[c] + stroke[c] * gained);
        }
    }
}

/// unsharp-combine.wgsl: the source pushed away from its blur.
struct UnsharpCombine;

impl CpuKernel for UnsharpCombine {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        wrapped_bounds(context, context.source_a.bounds())
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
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

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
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

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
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

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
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

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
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

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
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

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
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
