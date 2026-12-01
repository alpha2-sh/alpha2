//! CPU ports of the built-in generators in `crates/shaders/shaders/runtime/generators`.

use super::{CpuKernel, KernelContext};

mod noise;
mod patterns;

pub(super) fn kernel(id: &str) -> Option<&'static dyn CpuKernel> {
    noise::kernel(id).or_else(|| patterns::kernel(id))
}

/// Mirrors `generator_point` and `generator_pixel`.
struct Pattern {
    resolution: [f32; 2],
    side: f32,
    offset: [f32; 2],
    cos: f32,
    sin: f32,
}

impl Pattern {
    fn new(context: &KernelContext<'_>, offset: [f32; 2], degrees: f32) -> Self {
        let resolution = context.resolution();
        let turned = -degrees.to_radians();
        Self {
            resolution,
            side: resolution[0].min(resolution[1]),
            offset,
            cos: libm::cosf(turned),
            sin: libm::sinf(turned),
        }
    }

    #[inline]
    fn point(&self, uv: [f32; 2]) -> [f32; 2] {
        let v = [
            (uv[0] - 0.5) * self.resolution[0] / self.side - self.offset[0],
            (uv[1] - 0.5) * self.resolution[1] / self.side - self.offset[1],
        ];
        [
            self.cos * v[0] - self.sin * v[1],
            self.sin * v[0] + self.cos * v[1],
        ]
    }

    fn pixel(&self) -> f32 {
        1.0 / self.side
    }
}

/// Mirrors `generator_footprint`.
fn footprint(pattern: &Pattern, degrees: f32) -> f32 {
    let turned = degrees.to_radians();
    pattern.pixel() * (libm::cosf(turned).abs() + libm::sinf(turned).abs())
}
