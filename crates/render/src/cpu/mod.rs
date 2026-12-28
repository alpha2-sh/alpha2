//! A renderer that draws render graphs on the CPU with no GPU or driver, running native code
//! for every built-in pass over row bands on a thread pool.
//!
//! It executes the same [`crate::RenderGraph`] as the GPU renderer and keeps the same bits
//! between stages: premultiplied sRGB RGBA stored as half floats rounded toward zero. The only
//! modelled stage is the fixed-function premultiplied `over` blend of vector and quad passes,
//! computed in `f32` then stored; this is exact on software rasterizers and Metal and within 16
//! half-float steps (under a quarter code) on other GPUs. Output is identical for any thread
//! count and target.

mod blend;
mod composite;
mod curves;
pub mod decoded;
mod execute;
mod frames;
pub(crate) mod half;

mod image;
mod instructions;
mod kernels;
mod pack;
mod paint;
mod renderer;
mod source;
mod sum;
mod vector;
mod workers;

#[cfg(test)]
pub(crate) use image::{PixelBox, Pixels};
#[cfg(test)]
pub(crate) use instructions::Instructions;
#[cfg(test)]
pub(crate) use kernels::SAMPLE_TAPS;
#[cfg(test)]
pub(crate) use vector::{draw as draw_vector, over as premultiplied_over};

pub use image::CpuImage;
pub use renderer::{CpuRenderStats, CpuRenderer};
pub use source::{CpuSource, RgbaPixels, YuvPlanes};
pub use workers::{BandProgress, report_band_progress};
