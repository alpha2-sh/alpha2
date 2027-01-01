//! The "Noise" group's kernels.

use std::f32::consts::TAU;

use super::{Pattern, cell_from};
use crate::builtins::{
    FRACTAL_LAYERS, PLACED_CELLULAR_NOISE_ID, PLACED_FRACTAL_NOISE_ID, fractal_origin_name,
};
use crate::cpu::kernels::effects::{saturate, seed};
use crate::cpu::kernels::{
    CpuKernel, KernelContext, KernelScratch, builtin_cell, builtin_hash, builtin_hash3,
    builtin_unit, fract, mix, pixel_uv, shade_row,
};

pub(super) fn kernel(id: &str) -> Option<&'static dyn CpuKernel> {
    Some(match id {
        PLACED_FRACTAL_NOISE_ID => &FractalNoise,
        PLACED_CELLULAR_NOISE_ID => &CellularNoise,
        _ => return None,
    })
}

/// Mirrors `fractal-noise.wgsl`.
struct FractalNoise;

/// Mirrors `fractal_plane`.
#[inline]
fn fractal_plane(cell: [u32; 2], plane: u32, w: [f32; 2]) -> f32 {
    let row = builtin_hash(cell[1] ^ plane);
    let next_row = builtin_hash(cell[1].wrapping_add(1) ^ plane);
    let corner = |column: u32, row: u32| builtin_unit(builtin_hash(column ^ row));
    let next_column = cell[0].wrapping_add(1);
    mix(
        mix(corner(cell[0], row), corner(next_column, row), w[0]),
        mix(
            corner(cell[0], next_row),
            corner(next_column, next_row),
            w[0],
        ),
        w[1],
    )
}

/// Mirrors `fractal_value_noise`; `mix(below, above, 0.0)` is `below`.
#[inline]
fn fractal_value_noise(p: [f32; 3], origin: [f32; 2], layer: u32) -> f32 {
    let cell = p.map(f32::floor);
    let w = [0, 1, 2].map(|axis| {
        let f = p[axis] - cell[axis];
        f * f * (3.0 - 2.0 * f)
    });
    let xy = [0, 1].map(|axis| cell_from(cell[axis], origin[axis]));
    let z = builtin_cell(cell[2]);
    let below = fractal_plane(xy, builtin_hash(z ^ layer), [w[0], w[1]]);
    if w[2] <= 0.0 {
        return below;
    }
    let above = fractal_plane(xy, builtin_hash(z.wrapping_add(1) ^ layer), [w[0], w[1]]);
    mix(below, above, w[2])
}

impl CpuKernel for FractalNoise {
    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let seed = seed(context.float("seed"));
        let pattern = Pattern::new(context);
        let stretch = context.vec2("stretch");
        let depth = context.float("evolution") * (1.0 / 360.0);
        let scale = context.float("scale");
        let complexity = context.float("complexity");
        let sub_scaling = context.float("sub_scaling");
        let sub_influence = context.float("sub_influence");
        let turbulent = context.choice("kind") == 1;
        let contrast = context.float("contrast");
        let brightness = context.float("brightness");
        let mut layers = [(0.0_f32, [0.0_f32; 4], 0_u32); FRACTAL_LAYERS as usize];
        for (octave, layer) in (0..FRACTAL_LAYERS).zip(&mut layers) {
            *layer = (
                f32::from(octave),
                context.vec4(fractal_origin_name(octave)),
                builtin_hash(seed.wrapping_add(u32::from(octave))),
            );
        }
        shade_row(context, y, x0, out, |_, uv| {
            let point = pattern.point(uv);
            let base = [point[0] / stretch[0], point[1] / stretch[1]];
            let mut frequency = scale;
            let mut amplitude = 1.0;
            let mut total = 0.0;
            let mut weight = 0.0;
            for (octave, origin, layer) in layers {
                let share = saturate(complexity - octave);
                if share <= 0.0 {
                    break;
                }
                let lattice = [
                    base[0] * frequency + origin[2],
                    base[1] * frequency + origin[3],
                    depth,
                ];
                let noise = fractal_value_noise(lattice, [origin[0], origin[1]], layer);
                let shaped = if turbulent {
                    (noise * 2.0 - 1.0).abs()
                } else {
                    noise
                };
                total += shaped * amplitude * share;
                weight += amplitude * share;
                frequency /= sub_scaling;
                amplitude *= sub_influence;
            }
            let value = saturate((total / weight - 0.5) * contrast + 0.5 + brightness);
            [value, value, value, 1.0]
        });
    }
}

/// Mirrors `cellular-noise.wgsl`.
struct CellularNoise;

const NEIGHBOURS_ACROSS: u8 = 5;
const NEIGHBOURS: usize = (NEIGHBOURS_ACROSS * NEIGHBOURS_ACROSS) as usize;

struct Neighbourhood {
    lattice: [u32; 2],
    anchors: [[f32; 2]; NEIGHBOURS],
    greys: [f32; NEIGHBOURS],
}

impl Neighbourhood {
    fn of(lattice: [u32; 2], seed: u32, turn: f32, jitter: f32) -> Self {
        let mut anchors = [[0.0; 2]; NEIGHBOURS];
        let mut greys = [0.0; NEIGHBOURS];
        for (index, (anchor, grey)) in (0_u8..).zip(anchors.iter_mut().zip(&mut greys)) {
            let neighbour = [
                f32::from(index % NEIGHBOURS_ACROSS) - 2.0,
                f32::from(index / NEIGHBOURS_ACROSS) - 2.0,
            ];
            let first = builtin_hash3(
                lattice[0].wrapping_add(builtin_cell(neighbour[0])),
                lattice[1].wrapping_add(builtin_cell(neighbour[1])),
                seed,
            );
            let other = builtin_hash(first);
            let phase = [builtin_unit(first), builtin_unit(other)];
            *anchor = [0, 1].map(|axis| {
                neighbour[axis] + 0.5 + 0.5 * jitter * libm::sinf(TAU * (phase[axis] + turn))
            });
            *grey = builtin_unit(builtin_hash(other));
        }
        Self {
            lattice,
            anchors,
            greys,
        }
    }
}

#[derive(Copy, Clone)]
struct Site {
    offset: [f32; 2],
    squared: f32,
    grey: f32,
}

impl CpuKernel for CellularNoise {
    fn row(
        &self,
        context: &KernelContext<'_>,
        _: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    ) {
        let seed = seed(context.float("seed"));
        let pattern = Pattern::new(context);
        let scale = context.float("scale");
        let jitter = context.float("jitter");
        let turn = fract(context.float("evolution") * (1.0 / 360.0));
        let kind = context.choice("kind");
        let invert = context.boolean("invert");
        let pixel = pattern.pixel() * scale;
        let origin = context.vec4("origin");
        let far = Site {
            offset: [0.0; 2],
            squared: 64.0,
            grey: 0.0,
        };
        let mut held: Option<Neighbourhood> = None;
        for (x, out) in (x0..).zip(out.iter_mut()) {
            let point = pattern.point(pixel_uv(context.size, x, y));
            let p = [point[0] * scale + origin[2], point[1] * scale + origin[3]];
            let cell = p.map(f32::floor);
            let within = [p[0] - cell[0], p[1] - cell[1]];
            let lattice = [0, 1].map(|axis| cell_from(cell[axis], origin[axis]));
            let around = match &mut held {
                Some(around) if around.lattice == lattice => around,
                slot => slot.insert(Neighbourhood::of(lattice, seed, turn, jitter)),
            };
            let (mut nearest, mut second) = (far, far);
            for (anchor, grey) in around.anchors.iter().zip(around.greys) {
                let offset = [anchor[0] - within[0], anchor[1] - within[1]];
                let site = Site {
                    offset,
                    squared: offset[0] * offset[0] + offset[1] * offset[1],
                    grey,
                };
                if site.squared < nearest.squared {
                    second = nearest;
                    nearest = site;
                } else if site.squared < second.squared {
                    second = site;
                }
            }
            let distance = nearest.squared.sqrt();
            let value = match kind {
                1 => second.squared.sqrt() - distance,
                2 => {
                    let between = [
                        second.offset[0] - nearest.offset[0],
                        second.offset[1] - nearest.offset[1],
                    ];
                    let apart = (between[0] * between[0] + between[1] * between[1])
                        .sqrt()
                        .max(0.000_000_1);
                    let to_border = (second.squared - nearest.squared) / (2.0 * apart);
                    mix(second.grey, nearest.grey, saturate(0.5 + to_border / pixel))
                }
                _ => distance,
            };
            let value = saturate(value);
            let value = if invert { 1.0 - value } else { value };
            *out = [value, value, value, 1.0];
        }
    }
}
