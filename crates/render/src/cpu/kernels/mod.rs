//! Native ports of the built-in passes: one kernel per built-in effect, transition, generator and
//! internal pass, keyed by the identity and version of the [`EffectDef`] it ports.
//!
//! Kernels shade rows. [`KernelContext`] provides what the WGSL prelude (`registry.rs`
//! `build_shader`) gives a shader: bilinear clamp-to-edge inputs, parameters with defaults, and
//! runtime values.

use crate::cpu::image::{CpuImage, PixelBox, Texels};
use crate::cpu::instructions::Instructions;
use crate::runtime_effect::flush_subnormal;
use crate::{EffectDef, EffectParams, EffectRuntime, ParamValue, RenderSize};

mod effects;
mod generator;
mod generators;
mod internal;
mod prelude;
mod rows;
mod transitions;

#[allow(unused_imports)]
pub(crate) use prelude::*;
pub(crate) use rows::KernelScratch;
#[cfg(test)]
pub(crate) use rows::SAMPLE_TAPS;

/// A 3D LUT stored as the GPU texture stores it (half floats rounded to nearest).
#[derive(Clone, Debug)]
pub(crate) struct CpuLut {
    pub(crate) edge: u32,
    pub(crate) domain_min: [f32; 3],
    pub(crate) domain_max: [f32; 3],
    pub(crate) values: Vec<[f32; 3]>,
}

/// What one pass reads; the WGSL prelude's bindings.
pub(crate) struct KernelContext<'a> {
    pub(crate) size: RenderSize,
    pub(crate) definition: &'a EffectDef,
    pub(crate) params: &'a EffectParams<'a>,
    pub(crate) runtime: EffectRuntime,
    pub(crate) max_filter_samples: u32,
    /// The effect source or transition `from`; transparent for a generator.
    pub(crate) source_a: &'a CpuImage,
    /// A transition's `to`; the source again for anything else.
    pub(crate) source_b: &'a CpuImage,
    /// `source_a` and `source_b` resolved for sampling.
    pub(crate) texels: [Texels<'a>; 2],
    /// Named inputs, by the names the definition declares.
    pub(crate) inputs: &'a [(&'a str, &'a CpuImage)],
    /// Resources, by the names the definition declares.
    pub(crate) resources: &'a [(&'a str, &'a CpuLut)],
    pub(crate) instructions: Instructions,
}

impl KernelContext<'_> {
    /// Parameter `name` as supplied, else its default, with subnormal floats as zero.
    pub(crate) fn param(&self, name: &str) -> ParamValue {
        let value = self.params.get(name).cloned().unwrap_or_else(|| {
            self.definition
                .params
                .iter()
                .find(|spec| spec.name == name)
                .map_or(ParamValue::Float(0.0), |spec| spec.default.clone())
        });
        match value {
            ParamValue::Float(value) => ParamValue::Float(flush_subnormal(value)),
            ParamValue::Vec2(values) => ParamValue::Vec2(values.map(flush_subnormal)),
            ParamValue::Vec4(values) => ParamValue::Vec4(values.map(flush_subnormal)),
            ParamValue::Color(values) => ParamValue::Color(values.map(flush_subnormal)),
            other => other,
        }
    }

    pub(crate) fn float(&self, name: &str) -> f32 {
        match self.param(name) {
            ParamValue::Float(value) => value,
            _ => 0.0,
        }
    }

    pub(crate) fn vec2(&self, name: &str) -> [f32; 2] {
        match self.param(name) {
            ParamValue::Vec2(value) => value,
            _ => [0.0; 2],
        }
    }

    /// A `vec4` or color parameter.
    pub(crate) fn vec4(&self, name: &str) -> [f32; 4] {
        match self.param(name) {
            ParamValue::Vec4(value) | ParamValue::Color(value) => value,
            _ => [0.0; 4],
        }
    }

    pub(crate) fn choice(&self, name: &str) -> u32 {
        match self.param(name) {
            ParamValue::Enum(value) => value,
            _ => 0,
        }
    }

    pub(crate) fn boolean(&self, name: &str) -> bool {
        matches!(self.param(name), ParamValue::Bool(true))
    }

    /// `resolution()`: the output size in pixels.
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn resolution(&self) -> [f32; 2] {
        [self.size.width as f32, self.size.height as f32]
    }

    /// `time_ticks()`: the time's ticks as two words, low first.
    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn time_ticks(&self) -> [u32; 2] {
        let ticks = self.runtime.time.ticks().cast_unsigned();
        [ticks as u32, (ticks >> 32) as u32]
    }

    /// `time()`: seconds rounded once from the exact quotient, as the runtime uniform holds it.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    pub(crate) fn time(&self) -> f32 {
        (self.runtime.time.ticks() as f64 / alpha2_time::TICKS_PER_SECOND as f64) as f32
    }

    pub(crate) const fn progress(&self) -> f32 {
        flush_subnormal(self.runtime.progress)
    }

    pub(crate) const fn ratio(&self) -> f32 {
        self.runtime.ratio
    }

    /// `render_scale()`.
    pub(crate) const fn render_scale(&self) -> f32 {
        self.runtime.scale
    }

    /// `render_scale_fixed()`: the render scale in 16.16 fixed point.
    pub(crate) fn render_scale_fixed(&self) -> u32 {
        crate::runtime_effect::render_scale_fixed(self.runtime.scale)
    }

    /// `max_filter_samples()`.
    #[allow(clippy::cast_precision_loss)]
    pub(crate) const fn max_filter_samples(&self) -> f32 {
        self.max_filter_samples as f32
    }

    /// `sample_src(uv)`.
    #[inline]
    pub(crate) fn sample_src(&self, uv: [f32; 2]) -> [f32; 4] {
        self.texels[0].sample(uv[0], uv[1])
    }

    /// `from_color(uv)`.
    #[inline]
    #[allow(clippy::wrong_self_convention)]
    pub(crate) fn from_color(&self, uv: [f32; 2]) -> [f32; 4] {
        self.texels[0].sample(uv[0], uv[1])
    }

    /// `to_color(uv)`.
    #[inline]
    pub(crate) fn to_color(&self, uv: [f32; 2]) -> [f32; 4] {
        self.texels[1].sample(uv[0], uv[1])
    }

    /// `sample_src(uv)` or `from_color(uv)` at the centre of pixel `(x, y)`: the texel itself at
    /// output size, as a GPU sampler's fixed-point coordinates land exactly on the centre.
    #[inline]
    #[allow(clippy::wrong_self_convention)]
    pub(crate) fn from_here(&self, x: u32, y: u32) -> [f32; 4] {
        self.here(self.source_a, 0, x, y)
    }

    pub(crate) fn source_row(&self, y: u32, x0: u32, out: &mut [[f32; 4]]) {
        if self.source_a.size() == self.size {
            return self.source_a.decode_row(y, x0, out);
        }
        for (x, pixel) in (x0..).zip(out) {
            *pixel = self.from_here(x, y);
        }
    }

    /// `to_color(uv)` at the centre of pixel `(x, y)`.
    #[inline]
    pub(crate) fn to_here(&self, x: u32, y: u32) -> [f32; 4] {
        self.here(self.source_b, 1, x, y)
    }

    #[inline]
    fn here(&self, image: &CpuImage, side: usize, x: u32, y: u32) -> [f32; 4] {
        if image.size() == self.size {
            return self.texels[side].texel(x, y);
        }
        let [u, v] = pixel_uv(self.size, x, y);
        self.texels[side].sample(u, v)
    }

    /// The lookup table bound as `name`.
    pub(crate) fn lut(&self, name: &str) -> Option<&CpuLut> {
        self.resources
            .iter()
            .find(|(resource, _)| *resource == name)
            .map(|(_, lut)| *lut)
    }
}

/// One built-in pass in native code.
pub(crate) trait CpuKernel: Sync + Send {
    /// Pixels the pass can make non-transparent; the whole picture unless a kernel knows better.
    fn bounds(&self, context: &KernelContext<'_>) -> PixelBox {
        PixelBox::whole(context.size)
    }

    fn bounds_resample(&self) -> bool {
        false
    }

    fn samples_per_pixel(&self, _: &KernelContext<'_>) -> usize {
        1
    }

    /// Shades pixels `x0..x0 + out.len()` of row `y` into `out`, before storage.
    fn row(
        &self,
        context: &KernelContext<'_>,
        scratch: &mut KernelScratch,
        y: u32,
        x0: u32,
        out: &mut [[f32; 4]],
    );
}

/// The kernel that draws the built-in `id` at `version`, if there is one.
pub(crate) fn kernel(id: &str, version: u32) -> Option<&'static dyn CpuKernel> {
    if version != 1 {
        return None;
    }
    effects::kernel(id)
        .or_else(|| transitions::kernel(id))
        .or_else(|| internal::kernel(id))
        .or_else(|| generator::kernel(id))
        .or_else(|| generators::kernel(id))
}
