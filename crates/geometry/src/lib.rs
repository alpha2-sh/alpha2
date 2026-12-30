//! Deterministic vector geometry and tile coverage rasterization for alpha2 shapes.
//!
//! Evaluates shape trees ([`EvaluatedItem`]) into [`VectorScene`]s and rasterizes paths via
//! [`raster::rasterize`] using scalar `f64`/`libm` math and fixed-order `f32` accumulation for
//! bit-identical coverage across targets.

pub mod affine;
pub mod arclen;
mod far;
mod hash;
mod kept;
#[doc(hidden)]
pub mod parity;
pub mod query;
pub mod raster;
mod scene;
pub mod shapes;
pub mod spatial;
mod stroke;
mod tree;
pub mod trim;

#[cfg(test)]
mod tests;

pub use far::{MAX_DEVICE, project_far};
pub use hash::StableHash;
pub use kept::KeptOutlines;
pub use kurbo;
pub use scene::{IRect, Outline, PaintKind, ScenePaint, SceneStop, VectorOp, VectorScene};
pub use stroke::{DashBudget, StrokeOutline, StrokeStyle, stroke_outline};
pub use tree::{
    EvaluatedGeometry, EvaluatedItem, EvaluatedPath, EvaluatedSubpath, EvaluatedTransform,
    EvaluatedVertex, ItemPath, Stopped, build_scene, build_scene_in, build_scene_until,
    build_scene_with_items, item_paths, place_ops, scene_paint,
};

/// The canvas size in device pixels. Normalized `(1, 1)` maps to `(width, height)`, and
/// normalized lengths are fractions of the shorter side.
#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub struct CanvasSize {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl CanvasSize {
    /// A canvas of `width` by `height` pixels.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// The scale from normalized coordinates to pixels, per axis.
    #[must_use]
    pub fn scale(self) -> kurbo::Vec2 {
        kurbo::Vec2::new(f64::from(self.width), f64::from(self.height))
    }

    /// The pixel length of a normalized length (a fraction of the shorter side).
    #[must_use]
    pub fn unit(self) -> f64 {
        f64::from(self.width.min(self.height))
    }

    /// The pixel point of a normalized point.
    #[must_use]
    pub fn point(self, x: f64, y: f64) -> kurbo::Point {
        kurbo::Point::new(x * f64::from(self.width), y * f64::from(self.height))
    }
}
