//! CPU ports of the built-in transitions, one module per catalog group.
//!
//! Each kernel is a literal port of its shader in `alpha2-shaders/shaders/runtime/transitions`:
//! same operations in the same order, in gl-transitions' y-up coordinates (`gl_uv`). A
//! `fwidthFine` is the same expression evaluated at the pixel's 2x2 quad partners.

// The shaders' own conversions between f32, u32 and the pixel grid.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use core::f32::consts::{FRAC_PI_2, PI, SQRT_2, TAU};

use libm::{atan2f, cosf, powf, sinf};

use crate::cpu::image::{CpuImage, PixelBox};

use super::{
    CpuKernel, KernelContext, KernelScratch, QuadValue, builtin_aa_pulse, builtin_aa_ramp,
    builtin_aa_smoothstep, builtin_aa_step, builtin_angle_width, builtin_interval_coverage,
    builtin_premultiply, builtin_smoothstep, builtin_smoothstep4, builtin_straight, fract,
    fwidth_fine, gl_from_color, gl_to_color, gl_uv, mix, mix4, pcg, quad, smoothstep, step,
    transition_row,
};

mod classic;
mod glitch;
mod shapes;
mod stylized;
mod three_d;
mod wipes;
mod zoom_blur;

type Vec2 = [f32; 2];
type Rgba = [f32; 4];
type Row = fn(&KernelContext<'_>, u32, u32, &mut [Rgba]);

#[derive(Copy, Clone)]
enum Extent {
    Canvas,
    Inputs,
}

struct Transition {
    row: Row,
    extent: Extent,
}

impl Transition {
    const fn anywhere(row: Row) -> Self {
        let extent = Extent::Canvas;
        Self { row, extent }
    }

    const fn within_inputs(row: Row) -> Self {
        let extent = Extent::Inputs;
        Self { row, extent }
    }
}

impl CpuKernel for Transition {
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        let [from, to] = [context.source_a, context.source_b].map(CpuImage::bounds);
        match self.extent {
            _ if context.progress() <= 0.0 => from,
            _ if context.progress() >= 1.0 => to,
            Extent::Canvas => PixelBox::whole(context.size),
            Extent::Inputs => from.union(to),
        }
    }

    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [Rgba],
    ) {
        (self.row)(context, y, x0, out);
    }
}

/// Each group's kernels, by the names after `alpha2.transition.`.
static GROUPS: [&[(&str, Transition)]; 7] = [
    classic::KERNELS,
    wipes::KERNELS,
    stylized::KERNELS,
    shapes::KERNELS,
    three_d::KERNELS,
    zoom_blur::KERNELS,
    glitch::KERNELS,
];

/// The kernel for the built-in `id` (version 1), if this module has it.
pub(super) fn kernel(id: &str) -> Option<&'static dyn CpuKernel> {
    let name = id.strip_prefix("alpha2.transition.")?;
    GROUPS
        .iter()
        .flat_map(|kernels| kernels.iter())
        .find(|(kernel, _)| *kernel == name)
        .map(|(_, kernel)| kernel as &dyn CpuKernel)
}

/// [`quad`] over gl-transitions coordinates.
#[inline]
fn gl_quad<T: QuadValue>(
    context: &KernelContext<'_>,
    x: u32,
    y: u32,
    field: impl Fn(Vec2) -> T,
) -> (T, T) {
    quad(context.size, x, y, |uv| field(gl_uv(uv)))
}

/// `builtin_aa_step(edge, value)` at `(x, y)`, with `field` giving both from gl-transitions uv.
#[inline]
fn gl_aa_step(
    context: &KernelContext<'_>,
    x: u32,
    y: u32,
    field: impl Fn(Vec2) -> (f32, f32),
) -> f32 {
    let ([edge, value, _], [_, _, width]) = gl_quad(context, x, y, |uv| {
        let (edge, value) = field(uv);
        [edge, value, value - edge]
    });
    builtin_aa_step(edge, value, width)
}

/// `value` at `(x, y)` and its `builtin_aa_step` past each of `edges`.
#[inline]
fn gl_aa_steps<const N: usize>(
    context: &KernelContext<'_>,
    x: u32,
    y: u32,
    edges: [f32; N],
    value: impl Fn(Vec2) -> f32,
) -> [f32; N] {
    let ((value, _), (_, widths)) = gl_quad(context, x, y, |uv| {
        let value = value(uv);
        (value, edges.map(|edge| value - edge))
    });
    std::array::from_fn(|index| builtin_aa_step(edges[index], value, widths[index]))
}

#[inline]
fn add(a: Vec2, b: Vec2) -> Vec2 {
    [a[0] + b[0], a[1] + b[1]]
}

#[inline]
fn sub(a: Vec2, b: Vec2) -> Vec2 {
    [a[0] - b[0], a[1] - b[1]]
}

#[inline]
fn scale(a: Vec2, s: f32) -> Vec2 {
    [a[0] * s, a[1] * s]
}

#[inline]
fn dot(a: Vec2, b: Vec2) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

#[inline]
fn length(a: Vec2) -> f32 {
    dot(a, a).sqrt()
}

#[inline]
fn distance(a: Vec2, b: Vec2) -> f32 {
    length(sub(a, b))
}

#[inline]
fn normalize(a: Vec2) -> Vec2 {
    let length = length(a);
    [a[0] / length, a[1] / length]
}

/// WGSL `sign`: zero for zero, unlike `f32::signum`.
#[inline]
fn sign(x: f32) -> f32 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

#[inline]
fn add4(a: Rgba, b: Rgba) -> Rgba {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]]
}

#[inline]
const fn select(rejected: f32, accepted: f32, condition: bool) -> f32 {
    if condition { accepted } else { rejected }
}

/// `normalize(direction)` scaled to unit L1 length for the directional wipe and warp;
/// `fallback` for near-zero directions.
fn l1_direction(direction: Vec2, fallback: Vec2) -> Vec2 {
    let direction = if length(direction) < 0.000_001 {
        fallback
    } else {
        direction
    };
    let vector = normalize(direction);
    let l1 = vector[0].abs() + vector[1].abs();
    [vector[0] / l1, vector[1] / l1]
}

/// The `sin` of `crazy-parametric-fun.wgsl` and `directional-scaled.wgsl`: reduced to a quarter
/// turn and summed as a Taylor series to x^11, with the shaders' operations and literals.
#[allow(
    clippy::excessive_precision,
    clippy::many_single_char_names,
    clippy::unreadable_literal
)]
fn polynomial_sin(x: f32) -> f32 {
    let turns = x * 0.159154943091895;
    let r = (turns - turns.floor()) * TAU;
    let upper = r > PI;
    let h = if upper { r - PI } else { r };
    let t = if h > FRAC_PI_2 { PI - h } else { h };
    let t2 = t * t;
    let s = t
        * (1.0
            + t2 * (-0.166666666666667
                + t2 * (0.00833333333333333
                    + t2 * (-0.000198412698412698
                        + t2 * (0.00000275573192239859 - t2 * 0.0000000250521083854417)))));
    if upper { -s } else { s }
}
