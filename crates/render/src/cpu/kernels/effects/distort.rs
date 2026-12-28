//! The "Distort" group's kernels.

use super::{
    CpuKernel, KernelContext, KernelScratch, Rotation, aspect, centre, effect_row, grow, luminance,
    margin, rotate, sample_edge, sample_moved, saturate, seed, straight, wrap,
};
use crate::RenderSize;
use crate::cpu::image::{CpuImage, PixelBox};
use crate::cpu::kernels::{
    builtin_cell, builtin_hash, builtin_hash3, builtin_premultiply, builtin_unit,
    builtin_value_noise, fract, mix, quad, shade_row, smoothstep,
};
use libm::{atan2f, cosf, expf, sinf};
use std::f32::consts::{PI, TAU};

/// The kernel for the built-in `id` (version 1), if this module has it.
pub(super) fn kernel(id: &str) -> Option<&'static dyn CpuKernel> {
    Some(match id {
        "alpha2.effect.pixelate" => &Pixelate,
        "alpha2.effect.crop" => &Crop,
        "alpha2.effect.mirror" => &Mirror,
        "alpha2.effect.swirl" => &Swirl,
        "alpha2.effect.bulge" => &Bulge,
        "alpha2.effect.wave-warp" => &WaveWarp,
        "alpha2.effect.ripple" => &Ripple,
        "alpha2.effect.lens-distortion" => &LensDistortion,
        "alpha2.effect.polar-coordinates" => &PolarCoordinates,
        "alpha2.effect.offset" => &Offset,
        "alpha2.effect.corner-pin" => &CornerPin,
        "alpha2.effect.shake" => &Shake,
        "alpha2.effect.turbulent-displace" => &TurbulentDisplace,
        "alpha2.effect.displacement-map" => &DisplacementMap,
        "alpha2.effect.kaleidoscope" => &Kaleidoscope,
        "alpha2.effect.tile" => &Tile,
        "alpha2.effect.fracture" => &Fracture,
        _ => return None,
    })
}

/// pixelate.wgsl: each cell shows the sample at its centre.
struct Pixelate;

/// The hexagon shape's `1 / sqrt(3)` and `sqrt(3)`, as the shader writes them.
const HEX_ROW: f32 = 0.577_350_27;
const SQRT_3: f32 = 1.732_050_8;

impl Pixelate {
    fn cells(context: &KernelContext<'_>) -> [f32; 2] {
        let resolution = context.resolution();
        let aspect = resolution[0] / resolution[1];
        let blocks = context.float("blocks");
        [blocks.max(2.0), (blocks / aspect).max(2.0)]
    }

    /// The hexagon's size, centre to corner, in output heights.
    fn hexagon(context: &KernelContext<'_>) -> f32 {
        let resolution = context.resolution();
        let aspect = resolution[0] / resolution[1];
        aspect / context.float("blocks").max(2.0) / SQRT_3
    }
}

/// Centre in uv of the pointy-top hexagon of `size` output heights containing `uv`, by rounding
/// cube coordinates.
#[allow(clippy::many_single_char_names)]
fn hexagon_centre(uv: [f32; 2], aspect: f32, size: f32) -> [f32; 2] {
    let p = [(uv[0] - 0.5) * aspect / size, (uv[1] - 0.5) * 1.0 / size];
    let q = [p[0] * HEX_ROW - p[1] / 3.0, p[1] * 0.666_666_7];
    let cube = [q[0], q[1], -q[0] - q[1]];
    // WGSL `round` takes ties to even.
    let mut r = cube.map(f32::round_ties_even);
    let d = [0, 1, 2].map(|axis| (r[axis] - cube[axis]).abs());
    if d[0] > d[1] && d[0] > d[2] {
        r[0] = -r[1] - r[2];
    } else if d[1] > d[2] {
        r[1] = -r[0] - r[2];
    }
    let centre = [
        (SQRT_3 * r[0] + 0.866_025_4 * r[1]) * size,
        (1.5 * r[1]) * size,
    ];
    [centre[0] / aspect + 0.5, centre[1] / 1.0 + 0.5]
}

impl CpuKernel for Pixelate {
    // A pixel shows its cell's centre: at most half a cell away, or a hexagon's size.
    #[allow(clippy::cast_precision_loss)]
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let size = context.size;
        if context.choice("shape") != 0 {
            let reach = margin(Self::hexagon(context) * size.height as f32);
            return grow(context.source_a.bounds(), reach, reach, size);
        }
        let cells = Self::cells(context);
        grow(
            context.source_a.bounds(),
            margin(size.width as f32 / cells[0] * 0.5),
            margin(size.height as f32 / cells[1] * 0.5),
            size,
        )
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        if context.choice("shape") != 0 {
            let aspect = aspect(context)[0];
            let size = Self::hexagon(context);
            shade_row(context, y, x0, out, |_, uv| {
                context.sample_src(hexagon_centre(uv, aspect, size))
            });
            return;
        }
        let cells = Self::cells(context);
        shade_row(context, y, x0, out, |_, uv| {
            context.sample_src([
                ((uv[0] * cells[0]).floor() + 0.5) / cells[0],
                ((uv[1] * cells[1]).floor() + 0.5) / cells[1],
            ])
        });
    }
}

/// crop.wgsl: each cut line feathered on both sides.
struct Crop;

impl Crop {
    /// `feather`, the low corner and the high corner, in uv.
    fn lines(context: &KernelContext<'_>) -> (f32, [f32; 2], [f32; 2]) {
        let feather = context.float("feather").max(0.0001);
        let low = context.vec2("top_left");
        let bottom_right = context.vec2("bottom_right");
        (feather, low, [1.0 - bottom_right[0], 1.0 - bottom_right[1]])
    }
}

/// `builtin_crop_edge`.
#[inline]
fn crop_edge(position: f32, line: f32, feather: f32, cut: bool) -> f32 {
    if !cut {
        return 1.0;
    }
    smoothstep(line - feather, line + feather, position)
}

impl CpuKernel for Crop {
    // The source's pixels, less what lies past a cut line's feather.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let (feather, low, high) = Self::lines(context);
        if high[0] <= low[0] || high[1] <= low[1] {
            return PixelBox::EMPTY;
        }
        let size = context.size;
        let extent = [size.width as f32, size.height as f32];
        let mut start = [0_u32; 2];
        let mut end = [size.width, size.height];
        for axis in 0..2 {
            // A pixel centre at or before `line - feather` keeps nothing; one pixel of slack covers
            // rounding.
            if low[axis] > 0.0 {
                let first = ((low[axis] - feather) * extent[axis] - 0.5).floor() - 1.0;
                start[axis] = first.max(0.0).min(extent[axis]) as u32;
            }
            if high[axis] < 1.0 {
                let last = ((high[axis] + feather) * extent[axis] + 0.5).ceil() + 1.0;
                end[axis] = last.max(0.0).min(extent[axis]) as u32;
            }
        }
        if end[0] <= start[0] || end[1] <= start[1] {
            return PixelBox::EMPTY;
        }
        context.source_a.bounds().intersect(PixelBox {
            x: start[0],
            y: start[1],
            width: end[0] - start[0],
            height: end[1] - start[1],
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
        let (feather, low, high) = Self::lines(context);
        if high[0] <= low[0] || high[1] <= low[1] {
            out.fill([0.0; 4]);
            return;
        }
        effect_row(context, y, x0, out, |_, uv, src| {
            let inside = crop_edge(uv[0], low[0], feather, low[0] > 0.0)
                * crop_edge(-uv[0], -high[0], feather, high[0] < 1.0)
                * crop_edge(uv[1], low[1], feather, low[1] > 0.0)
                * crop_edge(-uv[1], -high[1], feather, high[1] < 1.0);
            src.map(|value| value * inside)
        });
    }
}

/// mirror.wgsl: one half of the picture reflected onto the other.
struct Mirror;

impl CpuKernel for Mirror {
    // What it shows is the source or its reflection, read bilinearly.
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let size = context.size;
        let source = context.source_a.bounds();
        if source.is_empty() {
            return source;
        }
        let mut reflected = source;
        if context.choice("axis") == 0 {
            reflected.x = size.width - source.right();
        } else {
            reflected.y = size.height - source.bottom();
        }
        source.union(reflected).expand(2, size)
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let keep_first = !context.boolean("keep_second_half");
        let axis = usize::from(context.choice("axis") != 0);
        shade_row(context, y, x0, out, |_, uv| {
            let mut position = uv;
            let value = position[axis];
            position[axis] = if keep_first {
                value.min(1.0 - value)
            } else {
                value.max(1.0 - value)
            };
            context.sample_src(position)
        });
    }
}

/// Fills `out` with the source at `map(uv)` for pixels `x0..` of row `y`, edges per `mode`; the
/// shared shape of the distortions, using `fwidthFine` of the source position for edge coverage.
fn warp_row(
    context: &KernelContext<'_>,
    y: u32,
    x0: u32,
    out: &mut [[f32; 4]],
    mode: u32,
    map: impl Fn([f32; 2]) -> [f32; 2],
) {
    shade_row(context, y, x0, out, |x, _| {
        sample_moved(context, x, y, mode, &map)
    });
}

/// `length(v)`.
#[inline]
fn length(v: [f32; 2]) -> f32 {
    (v[0] * v[0] + v[1] * v[1]).sqrt()
}

const REPEAT: u32 = 2;

// Clamping and mirroring are non-expansive maps, so they bring no sample farther from its pixel.
#[allow(clippy::cast_precision_loss)]
fn moved_bounds(context: &KernelContext<'_>, reach: [f32; 2]) -> PixelBox {
    if context.choice("edge") == REPEAT {
        return PixelBox::whole(context.size);
    }
    let height = context.size.height as f32;
    grow(
        context.source_a.bounds(),
        margin(reach[0] * height),
        margin(reach[1] * height),
        context.size,
    )
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn disc_bounds(context: &KernelContext<'_>, center: [f32; 2], radius: f32) -> PixelBox {
    let source = context.source_a.bounds();
    if source.is_empty() {
        return source;
    }
    let size = context.size;
    let extent = [size.width as f32, size.height as f32];
    let radius = radius * extent[1];
    let low = [0, 1].map(|axis| (center[axis] * extent[axis] - radius).clamp(0.0, extent[axis]));
    let high = [0, 1].map(|axis| (center[axis] * extent[axis] + radius).clamp(0.0, extent[axis]));
    let [left, top] = low.map(|value| value as u32);
    let disc = PixelBox {
        x: left,
        y: top,
        width: high[0].ceil() as u32 - left,
        height: high[1].ceil() as u32 - top,
    };
    source.union(disc).expand(2, size)
}

/// swirl.wgsl: a turn about the centre that fades to none at the radius.
struct Swirl;

impl CpuKernel for Swirl {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        disc_bounds(context, context.vec2("center"), context.float("radius"))
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let aspect = aspect(context);
        let center = context.vec2("center");
        let radius = context.float("radius").max(0.0001);
        let angle = context.float("angle").to_radians();
        warp_row(context, y, x0, out, context.choice("edge"), |uv| {
            let p = [
                (uv[0] - center[0]) * aspect[0],
                (uv[1] - center[1]) * aspect[1],
            ];
            let t = saturate(1.0 - length(p) / radius);
            let q = rotate(p, angle * t * t);
            [center[0] + q[0] / aspect[0], center[1] + q[1] / aspect[1]]
        });
    }
}

/// bulge.wgsl: a radial magnification or pinch inside the radius.
struct Bulge;

impl CpuKernel for Bulge {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        disc_bounds(context, context.vec2("center"), context.float("radius"))
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let aspect = aspect(context);
        let center = context.vec2("center");
        let radius = context.float("radius").max(0.0001);
        let strength = context.float("strength");
        warp_row(context, y, x0, out, context.choice("edge"), |uv| {
            let p = [
                (uv[0] - center[0]) * aspect[0],
                (uv[1] - center[1]) * aspect[1],
            ];
            let x = length(p) / radius;
            let f = (1.0 - x * x).max(0.0);
            let scale = 1.0 - strength * 0.75 * f * f;
            [
                center[0] + p[0] * scale / aspect[0],
                center[1] + p[1] * scale / aspect[1],
            ]
        });
    }
}

/// wave-warp.wgsl: a travelling sine wave displacing across its direction.
struct WaveWarp;

impl CpuKernel for WaveWarp {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let turn = context.float("angle").to_radians();
        let amplitude = context.float("amplitude");
        moved_bounds(context, [sinf(turn) * amplitude, cosf(turn) * amplitude])
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let aspect = aspect(context);
        let turn = context.float("angle").to_radians();
        let direction = [cosf(turn), -sinf(turn)];
        let normal = [-direction[1], direction[0]];
        let amplitude = context.float("amplitude");
        let wavelength = context.float("wavelength");
        let cycles = fract(context.float("speed") * context.time());
        let wave = context.choice("wave");
        if wave != 0 {
            let shape = WaveShape::new(context, wave, direction, wavelength);
            let phase = context.float("phase") / 360.0;
            return warp_row(context, y, x0, out, context.choice("edge"), |uv| {
                let p = [(uv[0] - 0.5) * aspect[0], (uv[1] - 0.5) * aspect[1]];
                let along = p[0] * direction[0] + p[1] * direction[1];
                let value = shape.at(along / wavelength - cycles + phase);
                let q = [
                    p[0] + normal[0] * amplitude * value,
                    p[1] + normal[1] * amplitude * value,
                ];
                [q[0] / aspect[0] + 0.5, q[1] / aspect[1] + 0.5]
            });
        }
        let phase_offset = context.float("phase").to_radians();
        warp_row(context, y, x0, out, context.choice("edge"), |uv| {
            let p = [(uv[0] - 0.5) * aspect[0], (uv[1] - 0.5) * aspect[1]];
            let along = p[0] * direction[0] + p[1] * direction[1];
            let phase = TAU * (along / wavelength - cycles) + phase_offset;
            let wave = sinf(phase);
            let q = [
                p[0] + normal[0] * amplitude * wave,
                p[1] + normal[1] * amplitude * wave,
            ];
            [q[0] / aspect[0] + 0.5, q[1] / aspect[1] + 0.5]
        });
    }
}

struct WaveShape {
    wave: u32,
    half: f32,
    travelled: u32,
}

impl WaveShape {
    fn new(context: &KernelContext<'_>, wave: u32, direction: [f32; 2], wavelength: f32) -> Self {
        let width =
            (direction[0].abs() + direction[1].abs()) / (context.resolution()[1] * wavelength);
        Self {
            wave,
            half: width.min(0.5) * 0.5,
            travelled: builtin_cell(context.float("speed") * context.time()),
        }
    }

    fn level(&self, band: f32) -> f32 {
        let local = builtin_cell(band);
        if self.wave == 1 {
            return if local & 1 == 0 { 1.0 } else { -1.0 };
        }
        builtin_unit(builtin_hash(
            local.wrapping_sub(self.travelled.wrapping_mul(2)),
        )) * 2.0
            - 1.0
    }

    fn at(&self, x: f32) -> f32 {
        let half = self.half;
        match self.wave {
            2 => 4.0 * (fract(x - 0.25) - 0.5).abs() - 1.0,
            3 => (saw_integral(x + half) - saw_integral(x - half)) / (2.0 * half),
            _ => {
                let left = (2.0 * (x - half)).floor();
                let right = (2.0 * (x + half)).floor();
                let before = self.level(left);
                #[expect(clippy::float_cmp, reason = "the same band")]
                let within = left == right;
                if within {
                    before
                } else {
                    let share = (x + half - right * 0.5) / (2.0 * half);
                    mix(before, self.level(right), share)
                }
            }
        }
    }
}

fn saw_integral(x: f32) -> f32 {
    let g = fract(x + 0.5);
    g * g - g
}

/// ripple.wgsl: rings travelling out of the centre, fading with distance.
struct Ripple;

impl CpuKernel for Ripple {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        moved_bounds(context, [context.float("amplitude"); 2])
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let aspect = aspect(context);
        let center = context.vec2("center");
        let amplitude = context.float("amplitude");
        let wavelength = context.float("wavelength");
        let decay = context.float("decay");
        let cycles = fract(context.float("speed") * context.time());
        warp_row(context, y, x0, out, context.choice("edge"), |uv| {
            let p = [
                (uv[0] - center[0]) * aspect[0],
                (uv[1] - center[1]) * aspect[1],
            ];
            let r = length(p);
            let wave = sinf(TAU * (r / wavelength - cycles)) * expf(-decay * r);
            let away = r.max(0.000_001);
            let q = [
                p[0] + p[0] / away * amplitude * wave,
                p[1] + p[1] / away * amplitude * wave,
            ];
            [center[0] + q[0] / aspect[0], center[1] + q[1] / aspect[1]]
        });
    }
}

/// lens-distortion.wgsl: the Brown-Conrady radial model.
struct LensDistortion;

impl CpuKernel for LensDistortion {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let corner = 0.5 * length(aspect(context));
        let zoom = context.float("zoom");
        let bend = context.float("k1").abs() + context.float("k2").abs();
        moved_bounds(
            context,
            [corner * ((1.0 / zoom - 1.0).abs() + bend / zoom); 2],
        )
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let aspect = aspect(context);
        let corner = 0.5 * length(aspect);
        let k1 = context.float("k1");
        let k2 = context.float("k2");
        let zoom = context.float("zoom");
        warp_row(context, y, x0, out, context.choice("edge"), |uv| {
            let p = [
                (uv[0] - 0.5) * aspect[0] / corner,
                (uv[1] - 0.5) * aspect[1] / corner,
            ];
            let r2 = p[0] * p[0] + p[1] * p[1];
            let scale = 1.0 + k1 * r2 + k2 * r2 * r2;
            let q = [p[0] * scale / zoom, p[1] * scale / zoom];
            [
                q[0] * corner / aspect[0] + 0.5,
                q[1] * corner / aspect[1] + 0.5,
            ]
        });
    }
}

/// polar-coordinates.wgsl: the picture wrapped around the centre, or unwrapped.
struct PolarCoordinates;

impl PolarCoordinates {
    /// The source position, and the same with the angle cut at the top.
    fn rolled(uv: [f32; 2], amount: f32) -> ([f32; 2], [f32; 2]) {
        let c = [uv[0] - 0.5, uv[1] - 0.5];
        let radius = length(c) * 2.0;
        let around = [fract(atan2f(c[0], -c[1]) / TAU + 0.5), radius];
        let turned = [atan2f(-c[0], c[1]) / TAU, radius];
        (
            Self::toward(uv, around, amount),
            Self::toward(uv, turned, amount),
        )
    }

    fn unrolled(uv: [f32; 2], amount: f32) -> [f32; 2] {
        let angle = (uv[0] - 0.5) * TAU;
        let unwrapped = [
            0.5 + sinf(angle) * uv[1] * 0.5,
            0.5 + -cosf(angle) * uv[1] * 0.5,
        ];
        Self::toward(uv, unwrapped, amount)
    }

    fn toward(uv: [f32; 2], target: [f32; 2], amount: f32) -> [f32; 2] {
        [mix(uv[0], target[0], amount), mix(uv[1], target[1], amount)]
    }
}

impl CpuKernel for PolarCoordinates {
    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let unrolled = context.choice("mode") == 1;
        let amount = context.float("amount");
        let mode = context.choice("edge");
        let size = context.size;
        if mode != 0 || unrolled {
            return warp_row(context, y, x0, out, mode, |uv| {
                if unrolled {
                    Self::unrolled(uv, amount)
                } else {
                    Self::rolled(uv, amount).0
                }
            });
        }
        shade_row(context, y, x0, out, |x, _| {
            let ((source, _), (width, other)) = quad(size, x, y, |uv| Self::rolled(uv, amount));
            sample_edge(context, source, [width[0].min(other[0]), width[1]], mode)
        });
    }
}

/// offset.wgsl: the picture shifted, wrapped per the edge.
struct Offset;

impl CpuKernel for Offset {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let (shift, aspect) = (context.vec2("shift"), aspect(context));
        moved_bounds(context, [shift[0] * aspect[0], shift[1] * aspect[1]])
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let shift = context.vec2("shift");
        warp_row(context, y, x0, out, context.choice("edge"), |uv| {
            [uv[0] - shift[0], uv[1] - shift[1]]
        });
    }
}

/// corner-pin.wgsl: the inverse of the unit square's projective map onto
/// the quad (Heckbert 1989).
struct CornerPin;

/// Square-to-quad adjugate rows, determinant, and whether no quad sides are parallel.
struct Projection {
    quad: [[f32; 3]; 3],
    rows: [[f32; 3]; 3],
    weight: f32,
    degenerate: bool,
}

impl Projection {
    fn new(context: &KernelContext<'_>) -> Self {
        Self::onto(
            ["top_left", "top_right", "bottom_right", "bottom_left"].map(|c| context.vec2(c)),
        )
    }

    #[allow(clippy::many_single_char_names, clippy::similar_names)]
    fn onto([p0, p1, p2, p3]: [[f32; 2]; 4]) -> Self {
        let d1 = [p1[0] - p2[0], p1[1] - p2[1]];
        let d2 = [p3[0] - p2[0], p3[1] - p2[1]];
        let d3 = [p0[0] - p1[0] + p2[0] - p3[0], p0[1] - p1[1] + p2[1] - p3[1]];
        let det = d1[0] * d2[1] - d2[0] * d1[1];
        let degenerate = det.abs() < 1.0e-8;
        let safe = if degenerate { 1.0 } else { det };
        let g = (d3[0] * d2[1] - d2[0] * d3[1]) / safe;
        let h = (d1[0] * d3[1] - d3[0] * d1[1]) / safe;
        let a = p1[0] - p0[0] + g * p1[0];
        let b = p3[0] - p0[0] + h * p3[0];
        let c = p0[0];
        let d = p1[1] - p0[1] + g * p1[1];
        let e = p3[1] - p0[1] + h * p3[1];
        let f = p0[1];
        let ia = e - f * h;
        let ib = c * h - b;
        let ic = b * f - c * e;
        let id = f * g - d;
        let ie = a - c * g;
        let if_ = c * d - a * f;
        let ig = d * h - e * g;
        let ih = b * g - a * h;
        let ii = a * e - b * d;
        Self {
            quad: [[a, b, c], [d, e, f], [g, h, 1.0]],
            rows: [[ia, ib, ic], [id, ie, if_], [ig, ih, ii]],
            weight: a * ia + b * id + c * ig,
            degenerate,
        }
    }

    // A projective map's derivatives grow without bound near its horizon.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn drawn(&self, content: PixelBox, size: RenderSize) -> Option<PixelBox> {
        const MAX_MARGIN: f32 = 64.0;
        if self.degenerate {
            return None;
        }
        let extent = [size.width as f32, size.height as f32];
        let depth = self.rows[2].map(|value| value * self.weight.signum());
        let nearest = depth[0].min(0.0) + depth[1].min(0.0) + depth[2];
        let per_pixel = depth[0].abs() / extent[0] + depth[1].abs() / extent[1];
        if nearest.is_nan() || nearest <= 4.0 * per_pixel {
            return None;
        }
        let (left, right) = (content.x as f32 - 1.0, content.right() as f32 + 1.0);
        let (top, bottom) = (content.y as f32 - 1.0, content.bottom() as f32 + 1.0);
        let mut corners = [[left, top], [right, top], [right, bottom], [left, bottom]];
        for corner in &mut corners {
            let [u, v] = [corner[0] / extent[0], corner[1] / extent[1]];
            let mapped = self.quad.map(|row| row[0] * u + row[1] * v + row[2]);
            if mapped[2].is_nan() || mapped[2] <= 0.0 {
                return None;
            }
            *corner = [0, 1].map(|axis| mapped[axis] / mapped[2] * extent[axis]);
        }
        let mut spread = 1.0_f32;
        for index in 0..4 {
            let [before, at, after] = [index + 3, index, index + 1].map(|index| corners[index % 4]);
            let [p, q] = [before, after].map(|end| [end[0] - at[0], end[1] - at[1]]);
            let turn = (p[0] * q[1] - p[1] * q[0]).abs() / (length(p) * length(q));
            if turn.is_nan() || turn < 2.0 / MAX_MARGIN {
                return None;
            }
            spread = spread.max(2.0 / turn);
        }
        let edge = |axis: usize, value: f32| value.clamp(0.0, extent[axis]);
        let low = [0, 1].map(|axis| {
            let least = corners
                .iter()
                .fold(f32::MAX, |low, corner| low.min(corner[axis]));
            edge(axis, least - spread - 2.0) as u32
        });
        let high = [0, 1].map(|axis| {
            let most = corners
                .iter()
                .fold(f32::MIN, |high, corner| high.max(corner[axis]));
            edge(axis, (most + spread + 2.0).ceil()) as u32
        });
        Some(PixelBox {
            x: low[0],
            y: low[1],
            width: high[0] - low[0],
            height: high[1] - low[1],
        })
    }

    /// The source position of `uv`, and whether the map reaches it.
    fn source(&self, uv: [f32; 2]) -> ([f32; 2], bool) {
        let [x, y, w] = self.rows;
        let w = w[0] * uv[0] + w[1] * uv[1] + w[2];
        let front = w * self.weight > 0.0 && !self.degenerate;
        let divisor = if front { w } else { 1.0 };
        (
            [
                (x[0] * uv[0] + x[1] * uv[1] + x[2]) / divisor,
                (y[0] * uv[0] + y[1] * uv[1] + y[2]) / divisor,
            ],
            front,
        )
    }
}

impl CpuKernel for CornerPin {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let source = context.source_a.bounds();
        if source.is_empty() {
            return source;
        }
        Projection::new(context)
            .drawn(source, context.size)
            .unwrap_or(PixelBox::whole(context.size))
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let projection = Projection::new(context);
        shade_row(context, y, x0, out, |x, uv| {
            let width = quad(context.size, x, y, |uv| projection.source(uv).0).1;
            let (source, front) = projection.source(uv);
            if front {
                sample_edge(context, source, width, 0)
            } else {
                [0.0; 4]
            }
        });
    }
}

/// shake.wgsl: the whole frame moved, turned and zoomed by noise in time.
struct Shake;

impl CpuKernel for Shake {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let corner = 0.5 * length(aspect(context));
        let zoom = context.float("zoom");
        let turn = context.float("rotation").to_radians().abs();
        let turned = corner * 2.0 * sinf(turn.min(PI) * 0.5) / zoom;
        let zoomed = corner * (1.0 - 1.0 / zoom).abs();
        moved_bounds(context, [turned + zoomed + context.float("amplitude"); 2])
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let seed = seed(context.float("seed"));
        let t = context.time() * context.float("frequency");
        let shift = [
            builtin_value_noise([t, 0.5], seed) * 2.0 - 1.0,
            builtin_value_noise([t, 3.5], seed) * 2.0 - 1.0,
        ];
        let turn = (builtin_value_noise([t, 6.5], seed) * 2.0 - 1.0)
            * context.float("rotation").to_radians();
        let rotation = Rotation::new(-turn);
        let aspect = aspect(context);
        let zoom = context.float("zoom");
        let amplitude = context.float("amplitude");
        warp_row(context, y, x0, out, context.choice("edge"), |uv| {
            let turned = rotation.of([
                (uv[0] - 0.5) * aspect[0] / zoom,
                (uv[1] - 0.5) * aspect[1] / zoom,
            ]);
            let p = [
                turned[0] - shift[0] * amplitude,
                turned[1] - shift[1] * amplitude,
            ];
            [p[0] / aspect[0] + 0.5, p[1] / aspect[1] + 0.5]
        });
    }
}

/// turbulent-displace.wgsl: two fractal noise fields displacing the picture.
struct TurbulentDisplace;

/// `turbulent_fbm`, given the octave weights past the first.
fn turbulent_fbm(p: [f32; 2], seed: u32, weights: [f32; 3]) -> f32 {
    let octaves = [
        (2.03, [17.0, 3.0]),
        (4.01, [5.0, 29.0]),
        (7.97, [41.0, 11.0]),
    ];
    let mut sum = builtin_value_noise(p, seed);
    for (weight, (scale, shift)) in weights.into_iter().zip(octaves) {
        if weight > 0.0 {
            let at: [f32; 2] = [p[0] * scale + shift[0], p[1] * scale + shift[1]];
            sum += weight * builtin_value_noise(at, seed);
        }
    }
    sum / (1.0 + weights[0] + weights[1] + weights[2])
}

impl CpuKernel for TurbulentDisplace {
    fn samples_per_pixel(&self, _: &KernelContext<'_>) -> usize {
        8
    }

    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        moved_bounds(context, [context.float("amount"); 2])
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let seed = seed(context.float("seed"));
        let aspect = aspect(context);
        // WGSL `round` takes ties to even.
        let octaves = context.float("complexity").round_ties_even();
        let weights = [(2.0, 0.5), (3.0, 0.25), (4.0, 0.125)]
            .map(|(least, weight)| if octaves >= least { weight } else { 0.0 });
        let travel = context.time() * context.float("evolution");
        let drift = (travel - 100.0 * (travel * 0.01).floor()).max(0.0);
        let size = context.float("size");
        let amount = context.float("amount");
        warp_row(context, y, x0, out, context.choice("edge"), |uv| {
            let p = [
                (uv[0] - 0.5) * aspect[0] / size + drift,
                (uv[1] - 0.5) * aspect[1] / size + drift,
            ];
            let d = [
                turbulent_fbm(p, seed, weights) * 2.0 - 1.0,
                turbulent_fbm([p[0] + 31.7, p[1] + 47.3], seed.wrapping_add(1), weights) * 2.0
                    - 1.0,
            ];
            [
                uv[0] + d[0] * amount / aspect[0],
                uv[1] + d[1] * amount / aspect[1],
            ]
        });
    }
}

/// displacement-map.wgsl: the picture displaced by two channels of the `map` input.
struct DisplacementMap;

/// `displacement_channel`; a transparent map's color channel is neutral.
fn displacement_channel(c: [f32; 4], channel: u32) -> f32 {
    let rgb = straight(c, 0.0001);
    let color = match channel {
        0 => rgb[0],
        1 => rgb[1],
        2 => rgb[2],
        _ => luminance(rgb),
    };
    if channel == 3 {
        c[3]
    } else {
        mix(0.5, color, c[3])
    }
}

fn displacement_map<'a>(context: &KernelContext<'a>) -> Option<&'a CpuImage> {
    context
        .inputs
        .iter()
        .find(|(name, _)| *name == "map")
        .map(|(_, image)| *image)
}

impl CpuKernel for DisplacementMap {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let source = context.source_a.bounds();
        if source == PixelBox::whole(context.size) {
            return source;
        }
        // `|channel - 0.5|` is at most 0.5 or `|color - 0.5 * alpha|`, premultiplied.
        let peak = displacement_map(context).map_or(0.0, CpuImage::largest_magnitude);
        let displaced = 2.0 * (1.5 * peak).max(0.5);
        let amount = [context.float("amount_x"), context.float("amount_y")];
        moved_bounds(context, amount.map(|amount| amount * displaced))
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let map = displacement_map(context);
        let channels = [context.choice("channel_x"), context.choice("channel_y")];
        let amount = [context.float("amount_x"), context.float("amount_y")];
        let aspect = aspect(context);
        let size = context.size;
        let resolution = context.resolution();
        // The map is per pixel, so its derivative is between quad neighbours; `source` takes the
        // pixel whose centre it is given.
        let source = |uv: [f32; 2]| {
            let (px, py) = pixel_of(uv, resolution);
            let m = map.map_or([0.0; 4], |image| centre(image, size, px, py));
            let d = [
                displacement_channel(m, channels[0]) - 0.5,
                displacement_channel(m, channels[1]) - 0.5,
            ];
            [
                uv[0] + d[0] * 2.0 * amount[0] / aspect[0],
                uv[1] + d[1] * 2.0 * amount[1] / aspect[1],
            ]
        };
        let mode = context.choice("edge");
        warp_row(context, y, x0, out, mode, source);
    }
}

/// The pixel whose centre is `uv` in a picture of `resolution`, or the edge pixel for a quad
/// neighbour past the last column or row, as `sample_map` clamps to the edge.
#[inline]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn pixel_of(uv: [f32; 2], resolution: [f32; 2]) -> (u32, u32) {
    (
        (uv[0] * resolution[0]).floor().min(resolution[0] - 1.0) as u32,
        (uv[1] * resolution[1]).floor().min(resolution[1] - 1.0) as u32,
    )
}

/// kaleidoscope.wgsl: mirrored wedges about the centre.
struct Kaleidoscope;

impl CpuKernel for Kaleidoscope {
    #[allow(clippy::many_single_char_names)]
    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let aspect = aspect(context);
        let center = context.vec2("center");
        // WGSL `round` takes ties to even.
        let segment = TAU / context.float("segments").round_ties_even().max(2.0);
        let turn = context.float("angle").to_radians();
        let rotation = Rotation::new(turn);
        warp_row(context, y, x0, out, context.choice("edge"), |uv| {
            let p = [
                (uv[0] - center[0]) * aspect[0],
                (uv[1] - center[1]) * aspect[1],
            ];
            let mut a = atan2f(p[1], p[0]) - turn;
            a -= segment * (a / segment).floor();
            a = a.min(segment - a);
            let r = length(p);
            let q = rotation.of([cosf(a) * r, sinf(a) * r]);
            [center[0] + q[0] / aspect[0], center[1] + q[1] / aspect[1]]
        });
    }
}

/// tile.wgsl: the picture repeated, or mirrored, about the centre.
struct Tile;

impl CpuKernel for Tile {
    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let tiles = context.vec2("tiles");
        let offset = context.vec2("offset");
        let mode = if context.boolean("mirror") { 3 } else { 2 };
        shade_row(context, y, x0, out, |_, uv| {
            let p = [
                (uv[0] - 0.5 - offset[0]) * tiles[0] + 0.5,
                (uv[1] - 0.5 - offset[1]) * tiles[1] + 0.5,
            ];
            context.sample_src(wrap(p, mode))
        });
    }
}

const FRACTURE_JITTER: f32 = 0.6;

#[derive(Copy, Clone)]
struct Shard {
    offset: [f32; 2],
    squared: f32,
    key: u32,
}

fn fracture_site(neighbour: [f32; 2], cell: [f32; 2], within: [f32; 2], seed: u32) -> Shard {
    let first = builtin_hash3(
        builtin_cell(cell[0] + neighbour[0]),
        builtin_cell(cell[1] + neighbour[1]),
        seed,
    );
    let second = builtin_hash(first);
    let jitter = [builtin_unit(first) - 0.5, builtin_unit(second) - 0.5];
    let offset =
        [0, 1].map(|axis| neighbour[axis] + 0.5 + jitter[axis] * FRACTURE_JITTER - within[axis]);
    Shard {
        offset,
        squared: offset[0] * offset[0] + offset[1] * offset[1],
        key: builtin_hash(second),
    }
}

struct Fracture;

impl Fracture {
    fn shard(
        context: &KernelContext<'_>,
        uv: [f32; 2],
        key: u32,
        reach: [f32; 2],
        width: [f32; 2],
        edge: u32,
        shade: f32,
    ) -> [f32; 4] {
        let first = builtin_hash(key);
        let second = builtin_hash(first);
        let third = builtin_hash(second);
        let turn = builtin_unit(first) * TAU;
        let amount = builtin_unit(second);
        let shift = [
            cosf(turn) * (amount * reach[0]),
            sinf(turn) * (amount * reach[1]),
        ];
        let picture = sample_edge(context, [uv[0] + shift[0], uv[1] + shift[1]], width, edge);
        let factor = 1.0 + (builtin_unit(third) * 2.0 - 1.0) * shade;
        [
            (picture[0] * factor).max(0.0).min(picture[3]),
            (picture[1] * factor).max(0.0).min(picture[3]),
            (picture[2] * factor).max(0.0).min(picture[3]),
            picture[3],
        ]
    }
}

impl CpuKernel for Fracture {
    fn samples_per_pixel(&self, _: &KernelContext<'_>) -> usize {
        8
    }

    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let inked = context.float("edge_width") > 0.0 && context.vec4("edge_color")[3] > 0.0;
        if inked {
            return PixelBox::whole(context.size);
        }
        moved_bounds(context, [context.float("displacement"); 2])
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let aspect = aspect(context);
        let resolution = context.resolution();
        let cells = context.float("cells");
        let scale = [cells, cells / aspect[0]];
        let seed = seed(context.float("seed"));
        let pixels_per_cell = resolution[0] / cells;
        let displacement = context.float("displacement");
        let reach = [displacement / aspect[0], displacement / aspect[1]];
        let width = [1.0 / resolution[0], 1.0 / resolution[1]];
        let edge = context.choice("edge");
        let shade = context.float("shade");
        let half_width = context.float("edge_width") * 0.5 * resolution[1];
        let ink = builtin_premultiply(context.vec4("edge_color"));
        shade_row(context, y, x0, out, |_, uv| {
            let q = [uv[0] * scale[0], uv[1] * scale[1]];
            let cell = q.map(f32::floor);
            let within = [q[0] - cell[0], q[1] - cell[1]];
            let far = Shard {
                offset: [0.0; 2],
                squared: 64.0,
                key: 0,
            };
            let (mut nearest, mut second) = (far, far);
            for row in [-1.0, 0.0, 1.0] {
                for column in [-1.0, 0.0, 1.0] {
                    let site = fracture_site([column, row], cell, within, seed);
                    if site.squared < nearest.squared {
                        second = nearest;
                        nearest = site;
                    } else if site.squared < second.squared {
                        second = site;
                    }
                }
            }
            let between = [
                second.offset[0] - nearest.offset[0],
                second.offset[1] - nearest.offset[1],
            ];
            let apart = (between[0] * between[0] + between[1] * between[1])
                .sqrt()
                .max(0.000_000_1);
            let to_border = (second.squared - nearest.squared) / (2.0 * apart);
            let border = to_border * pixels_per_cell;
            let near = Self::shard(context, uv, nearest.key, reach, width, edge, shade);
            let other = Self::shard(context, uv, second.key, reach, width, edge, shade);
            let weight = saturate(0.5 - border);
            let picture = [0, 1, 2, 3].map(|c| near[c] + (other[c] - near[c]) * weight);
            let line = saturate(half_width - border + 0.5) - saturate(-half_width - border + 0.5);
            let rest = 1.0 - ink[3] * line;
            [0, 1, 2, 3].map(|c| ink[c] * line + picture[c] * rest)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::kernels::effects::edge_coverage;
    use crate::cpu::kernels::pixel_uv;

    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn no_pixel_outside_the_box_of_a_projection_reads_the_content() {
        let mut state = 5_u32;
        let mut unit = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / 16_777_216.0
        };
        let size = RenderSize::new(96, 54).expect("size");
        let whole = PixelBox::whole(size);
        let card = PixelBox {
            x: 30,
            y: 20,
            width: 40,
            height: 9,
        };
        let mut smaller = 0;
        for index in 0..3_000 {
            let spread = 0.4 + 1.2 * unit();
            let corners = [[0.1, 0.1], [0.9, 0.1], [0.9, 0.9], [0.1, 0.9]]
                .map(|corner| corner.map(|value: f32| value + spread * (unit() - 0.5)));
            let projection = Projection::onto(corners);
            let content = if index % 2 == 0 { whole } else { card };
            let Some(drawn) = projection.drawn(content, size) else {
                continue;
            };
            smaller += u32::from(drawn != whole);
            for (x, y) in (0..size.height).flat_map(|y| (0..size.width).map(move |x| (x, y))) {
                let (source, front) = projection.source(pixel_uv(size, x, y));
                let width = quad(size, x, y, |uv| projection.source(uv).0).1;
                if drawn.contains(x, y) || !front || edge_coverage(source, width, 0) == 0.0 {
                    continue;
                }
                let texel = [source[0] * 96.0 - 0.5, source[1] * 54.0 - 0.5];
                let reads = |axis: usize, first: u32, end: u32| {
                    texel[axis] > first as f32 - 1.0 && texel[axis] < end as f32
                };
                assert!(
                    !(reads(0, content.x, content.right())
                        && reads(1, content.y, content.bottom())),
                    "({x}, {y}) reads {source:?} of {content:?} outside {drawn:?} for {corners:?}"
                );
            }
        }
        assert!(
            smaller > 1_000,
            "{smaller} boxes are smaller than the canvas"
        );
    }
}
