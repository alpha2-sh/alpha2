//! The "Blur & Sharpen" group's kernels.

use super::keying::tap_count;
use super::{
    CpuKernel, KernelContext, KernelScratch, aspect, effect_row, grow, margin, premultiplied,
    saturate, scaled_about,
};
use crate::cpu::image::PixelBox;
use crate::cpu::instructions::Loop;
use crate::cpu::kernels::rows::FixedTaps;
use crate::cpu::kernels::{fract, shade_row};

/// The kernel for the built-in `id` (version 1), if this module has it.
pub(super) fn kernel(id: &str) -> Option<&'static dyn CpuKernel> {
    Some(match id {
        "alpha2.effect.sharpen" => &Sharpen,
        "alpha2.effect.radial-blur" => &RadialBlur,
        "alpha2.effect.lens-blur" => &LensBlur,
        "alpha2.effect.surface-blur" => &SurfaceBlur,
        _ => return None,
    })
}

/// sharpen.wgsl: unsharp mask against the coverage-weighted ring of four neighbours, read
/// exactly one texel away (edge repeated).
struct Sharpen;

impl CpuKernel for Sharpen {
    // A transparent pixel is returned as it is.
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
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
        let amount = context.float("amount");
        let resolution = context.resolution();
        let scale = context.render_scale();
        let texel = [scale / resolution[0], scale / resolution[1]];
        let image = context.source_a;
        // Neighbours are whole texels away only at the project's size.
        let exact = image.size() == context.size && scale.to_bits() == 1.0_f32.to_bits();
        effect_row(context, y, x0, out, |x, uv, src| {
            if src[3] <= 0.0001 {
                return src;
            }
            let [right, left, below, above] = if exact {
                let (x, y) = (i64::from(x), i64::from(y));
                [
                    image.texel_clamped(x + 1, y),
                    image.texel_clamped(x - 1, y),
                    image.texel_clamped(x, y + 1),
                    image.texel_clamped(x, y - 1),
                ]
            } else {
                [
                    context.sample_src([uv[0] + texel[0], uv[1]]),
                    context.sample_src([uv[0] - texel[0], uv[1]]),
                    context.sample_src([uv[0], uv[1] + texel[1]]),
                    context.sample_src([uv[0], uv[1] - texel[1]]),
                ]
            };
            let mut ring_sum = [0.0_f32; 4];
            for channel in 0..4 {
                ring_sum[channel] =
                    right[channel] + left[channel] + below[channel] + above[channel];
            }
            let centre = [src[0] / src[3], src[1] / src[3], src[2] / src[3]];
            let ring = if ring_sum[3] > 0.0001 {
                [
                    ring_sum[0] / ring_sum[3],
                    ring_sum[1] / ring_sum[3],
                    ring_sum[2] / ring_sum[3],
                ]
            } else {
                centre
            };
            let rgb = [0, 1, 2].map(|c| saturate(centre[c] + (centre[c] - ring[c]) * amount));
            premultiplied(rgb, src[3])
        });
    }
}

/// The source's bounds grown by the `radius` parameter, in output heights.
#[allow(clippy::cast_precision_loss)]
fn grown_by_radius(context: &KernelContext<'_>) -> PixelBox {
    let reach = margin(context.float("radius") * context.size.height as f32);
    grow(context.source_a.bounds(), reach, reach, context.size)
}

/// radial-blur.wgsl: per-tap zoom or spin is the same for every pixel.
struct RadialBlur;

impl CpuKernel for RadialBlur {
    fn samples_per_pixel(&self, context: &KernelContext<'_>) -> usize {
        tap_count(context.max_filter_samples(), 1.0) as usize
    }

    #[allow(clippy::cast_precision_loss)]
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let source = context.source_a.bounds();
        let center = context.vec2("center");
        if context.choice("mode") != 1 {
            let half = context.float("amount") * 0.5;
            let scales = [1.0 / (1.0 + half), 1.0 / (1.0 - half)];
            return scaled_about(source, center, scales, context.size);
        }
        let from_center = |start: u32, end: u32, center: f32, extent: u32| {
            let center = center * extent as f32;
            (start as f32 - center)
                .abs()
                .max((end as f32 - center).abs())
        };
        let size = context.size;
        let farthest = [
            from_center(source.x, source.right(), center[0], size.width),
            from_center(source.y, source.bottom(), center[1], size.height),
        ];
        let radius = (farthest[0] * farthest[0] + farthest[1] * farthest[1]).sqrt() + 1.0;
        let chord = 2.0 * radius * libm::sinf(context.float("angle").to_radians().abs() * 0.25);
        grow(source, margin(chord), margin(chord), size)
    }

    #[allow(clippy::cast_precision_loss)]
    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let taps = tap_count(context.max_filter_samples(), 1.0);
        let aspect = aspect(context);
        let center = context.vec2("center");
        let amount = context.float("amount");
        let spin = context.float("angle").to_radians();
        let zoom = context.choice("mode") != 1;
        // Each tap as the matrix taking the pixel's offset to the tap's.
        let matrices = (0..taps)
            .map(|i| {
                let t = (i as f32 + 0.5) / taps as f32 - 0.5;
                if zoom {
                    let scale = 1.0 + amount * t;
                    [scale, 0.0, 0.0, scale]
                } else {
                    let (c, s) = (libm::cosf(spin * t), libm::sinf(spin * t));
                    [c, -s, s, c]
                }
            })
            .collect::<Vec<_>>();
        shade_row(context, y, x0, out, |_, uv| {
            let offset = [
                (uv[0] - center[0]) * aspect[0],
                (uv[1] - center[1]) * aspect[1],
            ];
            let mut sum = [0.0_f32; 4];
            for m in &matrices {
                let p = if zoom {
                    [offset[0] * m[0], offset[1] * m[3]]
                } else {
                    [
                        m[0] * offset[0] + m[1] * offset[1],
                        m[2] * offset[0] + m[3] * offset[1],
                    ]
                };
                let sample = context
                    .sample_src([center[0] + p[0] / aspect[0], center[1] + p[1] / aspect[1]]);
                for channel in 0..4 {
                    sum[channel] += sample[channel];
                }
            }
            sum.map(|value| value / taps as f32)
        });
    }
}

/// lens-blur.wgsl: Vogel's disc, the same taps for every pixel.
struct LensBlur;

impl CpuKernel for LensBlur {
    fn samples_per_pixel(&self, context: &KernelContext<'_>) -> usize {
        tap_count(context.max_filter_samples(), 1.0) as usize
    }

    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        grown_by_radius(context)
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
        let highlights = context.float("highlights");
        let KernelScratch {
            constants,
            rows,
            line,
            ..
        } = scratch;
        let taps = constants.get(|| {
            let taps = tap_count(context.max_filter_samples(), 1.0);
            let radius = context.float("radius");
            let aspect = aspect(context);
            let reach = [radius / aspect[0], radius / aspect[1]];
            let offsets = (0..taps)
                .map(|i| {
                    let r = ((i as f32 + 0.5) / taps as f32).sqrt();
                    let a = fract(i as f32 * 0.381_966_01) * std::f32::consts::TAU;
                    [libm::cosf(a) * r * reach[0], libm::sinf(a) * r * reach[1]]
                })
                .collect();
            FixedTaps::new(context, offsets)
        });
        line.resize(out.len(), [0.0; 4]);
        out.fill([0.0; 4]);
        let mut weights = vec![0.0_f32; out.len()];
        taps.each(context, rows, line, y, x0, |_, samples| {
            context.instructions.run(AddHighlighted {
                sums: out,
                weights: &mut weights,
                samples,
                highlights,
            });
        });
        for (pixel, weight) in out.iter_mut().zip(weights) {
            *pixel = pixel.map(|value| value / weight);
        }
    }
}

struct AddHighlighted<'a> {
    sums: &'a mut [[f32; 4]],
    weights: &'a mut [f32],
    samples: &'a [[f32; 4]],
    highlights: f32,
}

impl Loop for AddHighlighted<'_> {
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn run(self) {
        let sums = self.sums.iter_mut().zip(self.weights);
        for ((sum, weight), s) in sums.zip(self.samples) {
            let l = s[0] * 0.2126 + s[1] * 0.7152 + s[2] * 0.0722;
            let w = 1.0 + self.highlights * l * l * l * l;
            for channel in 0..4 {
                sum[channel] += s[channel] * w;
            }
            *weight += w;
        }
    }
}

/// surface-blur.wgsl: the odd tap grid and distance weights are shared by every pixel; only the
/// color weight varies.
struct SurfaceBlur;

impl CpuKernel for SurfaceBlur {
    fn samples_per_pixel(&self, context: &KernelContext<'_>) -> usize {
        tap_count(context.max_filter_samples(), 1.0) as usize
    }

    // Next to the content a transparent pixel's taps differ from it but are still averaged in.
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        grown_by_radius(context)
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss
    )]
    fn row(
        &self,
        context: &KernelContext<'_>,
        scratch: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let threshold = context.float("threshold");
        let inverse_range = 1.0 / (2.0 * threshold * threshold);
        let KernelScratch {
            constants,
            rows,
            line,
            ..
        } = scratch;
        let (taps, spatials) = constants.get(|| {
            let samples = context.max_filter_samples().clamp(1.0, 64.0);
            let full = (samples.sqrt() + 0.0001).floor();
            let side = 2.0 * ((full - 1.0) * 0.5).floor() + 1.0;
            let count = side as u32;
            let radius = context.float("radius");
            let aspect = aspect(context);
            let reach = [radius / aspect[0], radius / aspect[1]];
            // Mirrors surface-blur.wgsl's loop order.
            let (offsets, spatials) = (0..count)
                .flat_map(|ty| (0..count).map(move |tx| [tx, ty]))
                .map(|at| {
                    let o = at.map(|value| (value as f32 + 0.5) / side * 2.0 - 1.0);
                    let spatial = libm::expf(-(o[0] * o[0] + o[1] * o[1]) * 2.0);
                    ([o[0] * reach[0], o[1] * reach[1]], spatial)
                })
                .unzip::<_, _, Vec<_>, Vec<_>>();
            (FixedTaps::new(context, offsets), spatials)
        });
        line.resize(out.len(), [0.0; 4]);
        let mut sources = vec![[0.0_f32; 4]; out.len()];
        context.source_row(y, x0, &mut sources);
        let mut weights = vec![0.0_f32; out.len()];
        out.fill([0.0; 4]);
        taps.each(context, rows, line, y, x0, |tap, samples| {
            let spatial = spatials[tap];
            let sums = out.iter_mut().zip(&mut weights);
            for ((sum, weight), (s, src)) in sums.zip(samples.iter().zip(&sources)) {
                let d = [s[0] - src[0], s[1] - src[1], s[2] - src[2], s[3] - src[3]];
                let distance = d[0] * d[0] + d[1] * d[1] + d[2] * d[2] + d[3] * d[3];
                let w = spatial * libm::expf(-distance * inverse_range);
                for channel in 0..4 {
                    sum[channel] += s[channel] * w;
                }
                *weight += w;
            }
        });
        for (pixel, weight) in out.iter_mut().zip(weights) {
            let weight = weight.max(0.000_001);
            *pixel = pixel.map(|value| value / weight);
        }
    }
}
