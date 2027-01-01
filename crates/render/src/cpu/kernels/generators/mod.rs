//! CPU ports of the built-in generators in `crates/shaders/shaders/runtime/generators`.

use super::{CpuKernel, KernelContext, KernelScratch, builtin_cell};

mod noise;
mod patterns;

pub(super) fn kernel(id: &str) -> Option<&'static dyn CpuKernel> {
    if crate::placed_generator::placed_pass(id).is_some() {
        return Some(&DrawnAsAnInternalOne);
    }
    noise::kernel(id).or_else(|| patterns::kernel(id))
}

struct DrawnAsAnInternalOne;

impl CpuKernel for DrawnAsAnInternalOne {
    fn row(
        &self,
        _: &KernelContext<'_>,
        _: &mut KernelScratch,
        _: u32,
        _: u32,
        out: &mut [[f32; 4]],
    ) {
        out.fill([0.0; 4]);
    }
}

/// Mirrors `generator_point`, `generator_pixel` and `generator_footprint`.
struct Pattern {
    resolution: [f32; 2],
    side: f32,
    cos_sin: [f32; 2],
}

impl Pattern {
    fn new(context: &KernelContext<'_>) -> Self {
        let resolution = context.resolution();
        Self {
            resolution,
            side: resolution[0].min(resolution[1]),
            cos_sin: context.vec2("cos_sin"),
        }
    }

    #[inline]
    fn point(&self, uv: [f32; 2]) -> [f32; 2] {
        let v = [
            (uv[0] - 0.5) * self.resolution[0] / self.side,
            (uv[1] - 0.5) * self.resolution[1] / self.side,
        ];
        [
            self.cos_sin[0] * v[0] - self.cos_sin[1] * v[1],
            self.cos_sin[1] * v[0] + self.cos_sin[0] * v[1],
        ]
    }

    fn pixel(&self) -> f32 {
        1.0 / self.side
    }

    fn footprint(&self) -> f32 {
        self.pixel() * (self.cos_sin[0].abs() + self.cos_sin[1].abs())
    }
}

#[inline]
fn cell_from(cell: f32, origin: f32) -> u32 {
    builtin_cell(cell).wrapping_add(builtin_cell(origin))
}
