//! Ports of WGSL built-ins and the shared transition helpers (`helpers.wgsl`, `gl-entry.wgsl`),
//! with fine derivatives emulated on 2x2 quads exactly as WGSL defines them.

use super::KernelContext;
use crate::RenderSize;

/// The shader's `uv` at the center of pixel `(x, y)`: `(0, 0)` top-left.
#[inline]
#[allow(clippy::cast_precision_loss)]
pub(crate) fn pixel_uv(size: RenderSize, x: u32, y: u32) -> [f32; 2] {
    [
        (x as f32 + 0.5) / size.width as f32,
        (y as f32 + 0.5) / size.height as f32,
    ]
}

/// Fills `out` with `shade(x, uv)` for the pixels `x0..` of row `y`.
#[inline]
pub(crate) fn shade_row(
    context: &KernelContext<'_>,
    y: u32,
    x0: u32,
    out: &mut [[f32; 4]],
    shade: impl Fn(u32, [f32; 2]) -> [f32; 4],
) {
    for (offset, pixel) in out.iter_mut().enumerate() {
        #[allow(clippy::cast_possible_truncation)]
        let x = x0 + offset as u32;
        *pixel = shade(x, pixel_uv(context.size, x, y));
    }
}

pub(crate) trait QuadValue: Copy {
    fn width(self, across: Self, down: Self) -> Self;
}

impl QuadValue for f32 {
    #[inline]
    fn width(self, across: Self, down: Self) -> Self {
        (self - across).abs() + (self - down).abs()
    }
}

impl<T: QuadValue, const N: usize> QuadValue for [T; N] {
    #[inline]
    fn width(self, across: Self, down: Self) -> Self {
        std::array::from_fn(|index| self[index].width(across[index], down[index]))
    }
}

impl<A: QuadValue, B: QuadValue> QuadValue for (A, B) {
    #[inline]
    fn width(self, across: Self, down: Self) -> Self {
        (
            self.0.width(across.0, down.0),
            self.1.width(across.1, down.1),
        )
    }
}

/// `field` at the center of pixel `(x, y)` and its `fwidthFine` there. WGSL takes fine derivatives
/// between the pixels of one row or column of a 2x2 quad.
#[inline]
pub(crate) fn quad<T: QuadValue>(
    size: RenderSize,
    x: u32,
    y: u32,
    field: impl Fn([f32; 2]) -> T,
) -> (T, T) {
    let here = field(pixel_uv(size, x, y));
    let across = field(pixel_uv(size, x ^ 1, y));
    let down = field(pixel_uv(size, x, y ^ 1));
    (here, here.width(across, down))
}

/// `fwidthFine(field)` at pixel `(x, y)`.
#[inline]
pub(crate) fn fwidth_fine(
    size: RenderSize,
    x: u32,
    y: u32,
    field: impl Fn([f32; 2]) -> f32,
) -> f32 {
    quad(size, x, y, field).1
}

#[inline]
pub(crate) fn mix(a: f32, b: f32, t: f32) -> f32 {
    a * (1.0 - t) + b * t
}

#[inline]
pub(crate) fn mix4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        mix(a[0], b[0], t),
        mix(a[1], b[1], t),
        mix(a[2], b[2], t),
        mix(a[3], b[3], t),
    ]
}

/// WGSL `step(edge, x)`.
#[inline]
pub(crate) fn step(edge: f32, x: f32) -> f32 {
    if x >= edge { 1.0 } else { 0.0 }
}

/// WGSL `fract`.
#[inline]
pub(crate) fn fract(x: f32) -> f32 {
    x - x.floor()
}

/// WGSL `smoothstep` with ascending edges.
#[inline]
pub(crate) fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `builtin_smoothstep`: hard edges and descending ramps handled.
#[inline]
#[allow(clippy::float_cmp)]
pub(crate) fn builtin_smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if edge0 == edge1 {
        return step(edge0, x);
    }
    smoothstep(edge0, edge1, x)
}

/// `builtin_smoothstep4`.
#[inline]
pub(crate) fn builtin_smoothstep4(edge0: [f32; 4], edge1: [f32; 4], x: f32) -> [f32; 4] {
    [
        builtin_smoothstep(edge0[0], edge1[0], x),
        builtin_smoothstep(edge0[1], edge1[1], x),
        builtin_smoothstep(edge0[2], edge1[2], x),
        builtin_smoothstep(edge0[3], edge1[3], x),
    ]
}

/// `builtin_straight`.
#[inline]
pub(crate) fn builtin_straight(color: [f32; 4]) -> [f32; 3] {
    if color[3] <= 0.000_001 {
        return [0.0; 3];
    }
    [
        color[0] / color[3],
        color[1] / color[3],
        color[2] / color[3],
    ]
}

/// `builtin_premultiply`.
#[inline]
pub(crate) fn builtin_premultiply(color: [f32; 4]) -> [f32; 4] {
    [
        color[0] * color[3],
        color[1] * color[3],
        color[2] * color[3],
        color[3],
    ]
}

/// `builtin_aa_step(edge, value)`; `width` is the `fwidthFine` of `value - edge`.
#[inline]
pub(crate) fn builtin_aa_step(edge: f32, value: f32, width: f32) -> f32 {
    let signed_distance = value - edge;
    if width <= 0.000_000_1 {
        return step(edge, value);
    }
    (0.5 + signed_distance / width).clamp(0.0, 1.0)
}

/// `builtin_aa_ramp`.
#[inline]
pub(crate) fn builtin_aa_ramp(edge0: f32, edge1: f32, value: f32, footprint: f32) -> f32 {
    let width = footprint.max(0.000_000_1);
    // The shader's arithmetic, not `midpoint`'s.
    #[allow(clippy::manual_midpoint)]
    let center = (edge0 + edge1) * 0.5;
    let half_span = (edge1 - edge0).abs().max(width) * 0.5;
    let ramp = builtin_smoothstep(center - half_span, center + half_span, value);
    if edge1 < edge0 { 1.0 - ramp } else { ramp }
}

/// `builtin_aa_smoothstep(edge0, edge1, value)`; `width` is the `fwidthFine` of `value`.
#[inline]
pub(crate) fn builtin_aa_smoothstep(edge0: f32, edge1: f32, value: f32, width: f32) -> f32 {
    builtin_aa_ramp(edge0, edge1, value, width)
}

/// `builtin_pulse_integral`.
#[inline]
pub(crate) fn builtin_pulse_integral(phase: f32, duty: f32) -> f32 {
    phase.floor() * duty + fract(phase).min(duty)
}

/// `builtin_aa_pulse`.
#[inline]
pub(crate) fn builtin_aa_pulse(phase: f32, duty: f32, width: f32) -> f32 {
    let span = width.max(0.000_000_1);
    let coverage = (builtin_pulse_integral(phase + span * 0.5, duty)
        - builtin_pulse_integral(phase - span * 0.5, duty))
        / span;
    coverage.clamp(0.0, 1.0)
}

/// `builtin_angle_width`.
#[inline]
pub(crate) fn builtin_angle_width(centered: [f32; 2], resolution: [f32; 2]) -> f32 {
    let squared_radius = (centered[0] * centered[0] + centered[1] * centered[1]).max(0.000_000_1);
    (centered[1].abs() * (1.0 / resolution[0]) + centered[0].abs() * (1.0 / resolution[1]))
        / squared_radius
}

/// `builtin_interval_coverage`.
#[inline]
pub(crate) fn builtin_interval_coverage(value: f32, width: f32) -> f32 {
    let span = width.max(0.000_000_1);
    let cut = (value + span * 0.5 - 1.0).max(0.0) + (span * 0.5 - value).max(0.0);
    (1.0 - cut / span).clamp(0.0, 1.0)
}

/// The gl-transitions coordinates of a shader `uv`: y up.
#[inline]
pub(crate) const fn gl_uv(uv: [f32; 2]) -> [f32; 2] {
    [uv[0], 1.0 - uv[1]]
}

/// `gl_from_color(uv)`, `uv` in gl-transitions coordinates.
#[inline]
pub(crate) fn gl_from_color(context: &KernelContext<'_>, uv: [f32; 2]) -> [f32; 4] {
    context.from_color(gl_uv(uv))
}

/// `gl_to_color(uv)`, `uv` in gl-transitions coordinates.
#[inline]
pub(crate) fn gl_to_color(context: &KernelContext<'_>, uv: [f32; 2]) -> [f32; 4] {
    context.to_color(gl_uv(uv))
}

/// The transition wrapper: `from` at progress <= 0, `to` at >= 1, the transition between.
#[inline]
pub(crate) fn transition_row(
    context: &KernelContext<'_>,
    y: u32,
    x0: u32,
    out: &mut [[f32; 4]],
    shade: impl Fn(u32, [f32; 2]) -> [f32; 4],
) {
    if context.progress() <= 0.0 {
        return shade_row(context, y, x0, out, |x, _| context.from_here(x, y));
    }
    if context.progress() >= 1.0 {
        return shade_row(context, y, x0, out, |x, _| context.to_here(x, y));
    }
    shade_row(context, y, x0, out, shade);
}

/// The built-in shaders' PCG hash: one round of the PCG-RXS-M-XS 32-bit output function.
#[inline]
pub(crate) const fn pcg(value: u32) -> u32 {
    let state = value.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

/// `builtin_hash`: [`pcg`].
#[inline]
pub(crate) const fn builtin_hash(value: u32) -> u32 {
    pcg(value)
}

/// `builtin_hash3`.
#[inline]
pub(crate) const fn builtin_hash3(a: u32, b: u32, c: u32) -> u32 {
    pcg(a ^ pcg(b ^ pcg(c)))
}

/// `builtin_unit`: a hash's top 24 bits as an exact float in `[0, 1)`.
#[inline]
#[allow(clippy::cast_precision_loss)]
pub(crate) fn builtin_unit(hash: u32) -> f32 {
    (hash >> 8) as f32 / 16_777_216.0
}

/// `builtin_cell`: a signed lattice index as a hash input, clamped as WGSL clamps to `i32`
/// (2147483520 past 2^31, not `i32::MAX`).
#[inline]
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn builtin_cell(value: f32) -> u32 {
    (value.floor().clamp(-2_147_483_648.0, 2_147_483_520.0) as i32).cast_unsigned()
}

#[inline]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
pub(crate) fn builtin_grid_cell(size: RenderSize, uv: [f32; 2], count: [f32; 2]) -> [f32; 2] {
    let sides = [size.width, size.height];
    std::array::from_fn(|axis| {
        let pixel = (uv[axis] * sides[axis] as f32).floor().max(0.0) as u32;
        let doubled = 2 * pixel + 1;
        let steps = (count[axis].clamp(0.0, 65_535.0) * 256.0).round_ties_even() as u32;
        let cell = (doubled * (steps >> 8) + ((doubled * (steps & 255)) >> 8)) / (2 * sides[axis]);
        cell as f32
    })
}

/// `builtin_floor_mod`: GLSL's `mod`.
#[inline]
pub(crate) fn builtin_floor_mod(x: f32, y: f32) -> f32 {
    x - y * (x / y).floor()
}

/// `builtin_value_noise`: smooth value noise in `[0, 1]` on the integer lattice.
#[inline]
#[allow(clippy::many_single_char_names)]
pub(crate) fn builtin_value_noise(p: [f32; 2], seed: u32) -> f32 {
    let cell = [p[0].floor(), p[1].floor()];
    let f = [p[0] - cell[0], p[1] - cell[1]];
    let w = f.map(|f| f * f * (3.0 - 2.0 * f));
    let x = builtin_cell(cell[0]);
    let y = builtin_cell(cell[1]);
    let a = builtin_unit(builtin_hash3(x, y, seed));
    let b = builtin_unit(builtin_hash3(x.wrapping_add(1), y, seed));
    let c = builtin_unit(builtin_hash3(x, y.wrapping_add(1), seed));
    let d = builtin_unit(builtin_hash3(x.wrapping_add(1), y.wrapping_add(1), seed));
    mix(mix(a, b, w[0]), mix(c, d, w[0]), w[1])
}

/// `builtin_over(top, bottom)`, both premultiplied.
#[inline]
pub(crate) fn builtin_over(top: [f32; 4], bottom: [f32; 4]) -> [f32; 4] {
    let rest = 1.0 - top[3];
    [
        top[0] + bottom[0] * rest,
        top[1] + bottom[1] * rest,
        top[2] + bottom[2] * rest,
        top[3] + bottom[3] * rest,
    ]
}

/// `builtin_valid`: clamped to premultiplied range, NaN to 0 as GPUs clamp.
#[inline]
#[allow(clippy::manual_clamp)]
pub(crate) fn builtin_valid(color: [f32; 4]) -> [f32; 4] {
    let alpha = color[3].max(0.0).min(1.0);
    [
        color[0].max(0.0).min(alpha),
        color[1].max(0.0).min(alpha),
        color[2].max(0.0).min(alpha),
        alpha,
    ]
}

/// `builtin_rgb_to_hsv` (Smith 1978), hue in `[0, 1)`.
#[inline]
#[allow(clippy::float_cmp)]
pub(crate) fn builtin_rgb_to_hsv(c: [f32; 3]) -> [f32; 3] {
    let high = c[0].max(c[1].max(c[2]));
    let low = c[0].min(c[1].min(c[2]));
    let range = high - low;
    let mut hue = 0.0;
    if range > 0.0 {
        if high == c[0] {
            hue = (c[1] - c[2]) / range;
            if hue < 0.0 {
                hue += 6.0;
            }
        } else if high == c[1] {
            hue = (c[2] - c[0]) / range + 2.0;
        } else {
            hue = (c[0] - c[1]) / range + 4.0;
        }
    }
    let saturation = if high > 0.0 { range / high } else { 0.0 };
    [hue / 6.0, saturation, high]
}

/// `builtin_hsv_to_rgb`. WGSL `%` truncates, which matches Rust's for these positive operands.
#[inline]
pub(crate) fn builtin_hsv_to_rgb(hsv: [f32; 3]) -> [f32; 3] {
    let h = fract(hsv[0]) * 6.0;
    [5.0_f32, 3.0, 1.0].map(|n| {
        let k = hue_wheel(n + h);
        let ramp = k.min(4.0 - k).clamp(0.0, 1.0);
        hsv[2] - hsv[2] * hsv[1] * ramp
    })
}

#[inline]
fn hue_wheel(value: f32) -> f32 {
    if value >= 6.0 { value - 6.0 } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn fine_width(size: RenderSize, [x, y]: [u32; 2], field: impl Fn([f32; 2]) -> f32) -> f32 {
        let (left, top) = (x & !1, y & !1);
        let across = field(pixel_uv(size, left + 1, y)) - field(pixel_uv(size, left, y));
        let down = field(pixel_uv(size, x, top + 1)) - field(pixel_uv(size, x, top));
        across.abs() + down.abs()
    }

    #[test]
    fn the_hue_wheel_wraps_as_a_remainder() {
        for bits in (1.0_f32.to_bits()..12.0_f32.to_bits()).step_by(97) {
            let value = f32::from_bits(bits);
            assert_eq!(hue_wheel(value).to_bits(), (value % 6.0).to_bits());
        }
    }

    #[allow(clippy::cast_precision_loss)]
    #[test]
    fn a_grid_cell_is_the_exact_fraction_of_its_pixel() {
        let check = |width: u32, pixel: u32, parts: u32| {
            let size = RenderSize::new(width, 1).expect("size");
            let uv = pixel_uv(size, pixel, 0);
            let exact = u64::from(2 * pixel + 1) * u64::from(parts) / (512 * u64::from(width));
            let [across, _] = builtin_grid_cell(size, uv, [parts as f32 / 256.0, 1.0]);
            assert_eq!(across, exact as f32, "{width} {pixel} {parts}");
            let from_the_right = [1.0 - uv[0], uv[1]];
            let mirrored = u64::from(2 * (width - 1 - pixel) + 1) * u64::from(parts)
                / (512 * u64::from(width));
            let [across, _] = builtin_grid_cell(size, from_the_right, [parts as f32 / 256.0, 1.0]);
            assert_eq!(
                across, mirrored as f32,
                "{width} {pixel} {parts} from the right"
            );
        };
        for width in 2..=4096 {
            for count in 1..=1000 {
                check(width, pcg(width * 1000 + count) % width, count * 256);
            }
        }
        for width in [320, 480, 540, 854, 960] {
            for count in 1..=1000 {
                for pixel in 0..width {
                    check(width, pixel, count * 256);
                }
            }
        }
        for width in [180, 1081, 16_384] {
            for step in 0..200_000 {
                check(width, pcg(step) % width, pcg(!step) % (65_535 << 8));
            }
        }
    }

    #[test]
    fn a_quad_gives_the_pixel_and_the_same_width() {
        for (width, height) in [(1, 1), (7, 5), (64, 37), (1921, 1081)] {
            let size = RenderSize::new(width, height).expect("size");
            for step in 0..400_u32 {
                let (x, y) = (pcg(step) % width, pcg(step ^ 0x5eed) % height);
                let turn = builtin_unit(pcg(step + 7)) * 40.0;
                let field = |uv: [f32; 2]| {
                    [
                        libm::sinf(uv[0] * turn + uv[1] * 3.0),
                        (uv[0] * turn).floor() - uv[1],
                    ]
                };
                let evaluations = Cell::new(0);
                let (value, widths) = quad(size, x, y, |uv| {
                    evaluations.set(evaluations.get() + 1);
                    field(uv)
                });
                assert_eq!(evaluations.get(), 3);
                let expected = field(pixel_uv(size, x, y));
                assert_eq!(value.map(f32::to_bits), expected.map(f32::to_bits));
                let expected = [0, 1].map(|c| fine_width(size, [x, y], |uv| field(uv)[c]));
                assert_eq!(widths.map(f32::to_bits), expected.map(f32::to_bits));
            }
        }
    }
}
