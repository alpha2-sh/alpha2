//! The "Patterns" group's kernels.

use std::f32::consts::TAU;

use super::{Pattern, footprint};
use crate::cpu::kernels::effects::{saturate, seed};
use crate::cpu::kernels::{
    CpuKernel, KernelContext, KernelScratch, builtin_aa_pulse, builtin_cell, builtin_hash,
    builtin_hash3, builtin_premultiply, builtin_unit, fract, mix4, shade_row,
};

pub(super) fn kernel(id: &str) -> Option<&'static dyn CpuKernel> {
    Some(match id {
        "alpha2.generator.checkerboard" => &Checkerboard,
        "alpha2.generator.grid" => &Grid,
        "alpha2.generator.radial-lines" => &RadialLines,
        _ => return None,
    })
}

/// Mirrors `checkerboard.wgsl`.
struct Checkerboard;

impl CpuKernel for Checkerboard {
    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let rotation = context.float("rotation");
        let pattern = Pattern::new(context, context.vec2("offset"), rotation);
        let size = context.float("size");
        let footprint = footprint(&pattern, rotation) / size * 0.5;
        let color_a = builtin_premultiply(context.vec4("color_a"));
        let color_b = builtin_premultiply(context.vec4("color_b"));
        shade_row(context, y, x0, out, |_, uv| {
            let point = pattern.point(uv);
            let p = [point[0] / size * 0.5, point[1] / size * 0.5];
            let even = p.map(|phase| builtin_aa_pulse(phase, 0.5, footprint));
            let alike = even[0] * even[1] + (1.0 - even[0]) * (1.0 - even[1]);
            mix4(color_b, color_a, alike)
        });
    }
}

/// Mirrors `grid.wgsl`.
struct Grid;

impl CpuKernel for Grid {
    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let rotation = context.float("rotation");
        let pattern = Pattern::new(context, context.vec2("offset"), rotation);
        let size = context.float("size");
        let footprint = footprint(&pattern, rotation) / size;
        let duty = saturate(context.float("line_width") / size);
        let color = builtin_premultiply(context.vec4("color"));
        let background = builtin_premultiply(context.vec4("background"));
        shade_row(context, y, x0, out, |_, uv| {
            let point = pattern.point(uv);
            let p = [point[0] / size, point[1] / size];
            let across = builtin_aa_pulse(p[0] + duty * 0.5, duty, footprint);
            let down = builtin_aa_pulse(p[1] + duty * 0.5, duty, footprint);
            let coverage = across + down - across * down;
            let lines = color.map(|channel| channel * coverage);
            let beneath = 1.0 - lines[3];
            [0, 1, 2, 3].map(|channel| lines[channel] + background[channel] * beneath)
        });
    }
}

struct RadialLines;

struct Lines {
    count: f32,
    wedge: f32,
    side: f32,
    generation: u32,
    seed: u32,
    density: f32,
    thickness: f32,
    inner_radius: f32,
    length_jitter: f32,
}

fn radial_lines_edge(distance: f32, across: [f32; 2]) -> f32 {
    let half = [0.5 * across[0], 0.5 * across[1]];
    let low = (half[0] - half[1]).abs();
    let high = half[0] + half[1];
    let reach = distance.abs();
    let corner = high - reach;
    let coverage = if reach >= high {
        1.0
    } else if reach > low {
        1.0 - corner * corner / (8.0 * half[0] * half[1]).max(0.000_000_000_001)
    } else {
        0.5 + reach / across[0].max(across[1])
    };
    if distance >= 0.0 {
        coverage
    } else {
        1.0 - coverage
    }
}

fn radial_lines_taper(beyond: f32, footprint: f32) -> f32 {
    let half = 0.5 * footprint;
    if beyond >= half {
        beyond
    } else if beyond > -half {
        (beyond + half) * (beyond + half) / (2.0 * footprint)
    } else {
        0.0
    }
}

impl Lines {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a line index wrapped into the count"
    )]
    fn coverage(&self, turn: f32, index: f32, radius: f32, across: [f32; 2]) -> f32 {
        let wrapped = index - self.count * (index / self.count).floor();
        let first = builtin_hash3(wrapped as u32, self.generation, self.seed);
        let second = builtin_hash(first);
        let third = builtin_hash(second);
        if builtin_unit(first) >= self.density {
            return 0.0;
        }
        let centre = index + 0.5 + (builtin_unit(second) - 0.5) * (1.0 - self.thickness);
        let inner = self.inner_radius + self.length_jitter * builtin_unit(third);
        let footprint = (across[0] + across[1]) / self.side;
        let half_width =
            0.5 * self.thickness * self.wedge * radial_lines_taper(radius - inner, footprint);
        let off = (turn - centre).abs() * self.wedge * radius;
        radial_lines_edge((half_width - off) * self.side, across)
            - radial_lines_edge((-half_width - off) * self.side, across)
    }
}

impl CpuKernel for RadialLines {
    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let resolution = context.resolution();
        let side = resolution[0].min(resolution[1]);
        let center = context.vec2("center");
        // WGSL `round` takes ties to even.
        let count = context.float("count").round_ties_even().clamp(4.0, 256.0);
        let lines = Lines {
            count,
            wedge: TAU / count,
            side,
            generation: builtin_cell(context.float("evolution") * (1.0 / 360.0)),
            seed: seed(context.float("seed")),
            density: context.float("density"),
            thickness: context.float("thickness"),
            inner_radius: context.float("inner_radius"),
            length_jitter: context.float("length_jitter"),
        };
        let turned = context.float("rotation").to_radians();
        let color = builtin_premultiply(context.vec4("color"));
        shade_row(context, y, x0, out, |_, uv| {
            let p = [
                (uv[0] - center[0]) * resolution[0] / side,
                (uv[1] - center[1]) * resolution[1] / side,
            ];
            let radius = (p[0] * p[0] + p[1] * p[1]).sqrt();
            if radius <= 0.000_001 {
                return [0.0; 4];
            }
            let across = [p[0].abs() / radius, p[1].abs() / radius];
            let angle = libm::atan2f(p[1], p[0]) - turned;
            let turn = fract(angle / TAU) * count;
            let index = turn.floor();
            let neighbour = if turn - index < 0.5 {
                index - 1.0
            } else {
                index + 1.0
            };
            let own = lines.coverage(turn, index, radius, across);
            let next = lines.coverage(turn, neighbour, radius, across);
            let coverage = own + next - own * next;
            color.map(|channel| channel * coverage)
        });
    }
}
