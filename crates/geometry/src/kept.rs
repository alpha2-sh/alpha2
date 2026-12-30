//! Outlines kept from one drawing of a tree to the next.

use crate::scene::{IRect, Outline, VectorScene};
use crate::tree::{EvaluatedGeometry, EvaluatedItem, Stopped, build_scene_keeping};
use crate::trim::TrimSpan;
use crate::{CanvasSize, DashBudget, StrokeStyle};
use alpha2_model::TrimMode;
use kurbo::{Affine, BezPath, Point, Vec2};
use std::cell::OnceCell;
use std::rc::Rc;
use std::sync::Arc;

/// The outlines one tree drew last on one canvas. Drawing the tree again at another time makes
/// only those whose geometry, transforms or strokes changed.
#[derive(Clone, Debug)]
pub struct KeptOutlines {
    size: CanvasSize,
    slots: Slots,
}

impl KeptOutlines {
    /// Nothing kept yet for a canvas of `size`.
    #[must_use]
    pub fn new(size: CanvasSize) -> Self {
        Self {
            size,
            slots: Slots::default(),
        }
    }

    /// The canvas the outlines are for.
    #[must_use]
    pub const fn size(&self) -> CanvasSize {
        self.size
    }

    /// The scene [`crate::build_scene_until`] builds, sharing what is kept.
    ///
    /// # Errors
    /// [`Stopped`] once `stop` answers true.
    pub fn build_scene_until(
        &mut self,
        items: &[EvaluatedItem],
        stop: &dyn Fn() -> bool,
    ) -> Result<VectorScene, Stopped> {
        self.build_within(items, &mut DashBudget::default(), stop)
    }

    fn build_within(
        &mut self,
        items: &[EvaluatedItem],
        dashes: &mut DashBudget,
        stop: &dyn Fn() -> bool,
    ) -> Result<VectorScene, Stopped> {
        self.slots.painted.next = 0;
        self.slots.cuts.next = 0;
        build_scene_keeping(items, self.size, &mut self.slots, dashes, stop)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Slots {
    pub(crate) painted: Slot<Painted>,
    pub(crate) cuts: Slot<Vec<(Arc<BezPath>, Affine)>>,
}

#[derive(Clone, Debug)]
pub(crate) struct Painted {
    pub(crate) outline: Arc<Outline>,
    pub(crate) bounds: IRect,
    pub(crate) coverage: f64,
    pub(crate) dashes_left: Option<f64>,
}

#[derive(Clone, Debug)]
pub(crate) struct Slot<T> {
    next: usize,
    kept: Vec<(Recipe, T)>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            next: 0,
            kept: Vec::new(),
        }
    }
}

impl<T: Clone> Slot<T> {
    pub(crate) fn kept_or_made(&mut self, recipe: Recipe, make: impl FnOnce() -> T) -> T {
        let at = self.next;
        self.next += 1;
        if let Some((_, value)) = self.kept.get(at).filter(|(kept, _)| *kept == recipe) {
            return value.clone();
        }
        let value = make();
        let entry = (recipe, value.clone());
        match self.kept.get_mut(at) {
            Some(kept) => *kept = entry,
            None => self.kept.push(entry),
        }
        value
    }
}

#[derive(Clone)]
pub(crate) struct Entry {
    source: PathSource,
    built: Rc<OnceCell<BezPath>>,
    pub(crate) relative: Affine,
}

#[derive(Clone, Debug)]
enum PathSource {
    Geometry(EvaluatedGeometry),
    Cut(Arc<BezPath>),
}

impl Entry {
    pub(crate) fn of_geometry(geometry: &EvaluatedGeometry) -> Self {
        Self::new(PathSource::Geometry(geometry.clone()), Affine::IDENTITY)
    }

    pub(crate) fn of_cut((path, relative): (Arc<BezPath>, Affine)) -> Self {
        Self::new(PathSource::Cut(path), relative)
    }

    fn new(source: PathSource, relative: Affine) -> Self {
        Self {
            source,
            built: Rc::default(),
            relative,
        }
    }

    pub(crate) fn within(self, group: Affine) -> Self {
        Self {
            relative: group * self.relative,
            ..self
        }
    }

    pub(crate) fn path(&self, size: CanvasSize) -> &BezPath {
        match &self.source {
            PathSource::Geometry(geometry) => self.built.get_or_init(|| {
                #[cfg(test)]
                BUILT.set(BUILT.get() + 1);
                geometry.to_path(size)
            }),
            PathSource::Cut(path) => path,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Recipe {
    words: Vec<u64>,
    paths_named_by_address: Vec<PathSource>,
}

impl PartialEq for Recipe {
    fn eq(&self, other: &Self) -> bool {
        self.words == other.words
    }
}

impl Recipe {
    pub(crate) fn of_paint(
        entries: &[Entry],
        to_device: Affine,
        stroke: Option<(&StrokeStyle, f64)>,
    ) -> Self {
        let mut recipe = Self::of_entries(entries, to_device);
        if let Some((style, dashes_left)) = stroke {
            let StrokeStyle {
                width,
                join,
                miter_limit,
                cap,
                dash,
                dash_offset,
            } = style;
            recipe.words.extend([*join as u64, *cap as u64]);
            recipe.numbers([*width, *miter_limit, *dash_offset]);
            if !dash.is_empty() {
                recipe.numbers([dashes_left]);
                recipe.numbers(dash.iter().copied());
            }
        }
        recipe
    }

    pub(crate) fn of_cut(
        entries: &[Entry],
        to_device: Affine,
        span: TrimSpan,
        mode: TrimMode,
    ) -> Self {
        let mut recipe = Self::of_entries(entries, to_device);
        let TrimSpan { start, end, offset } = span;
        recipe.words.push(mode as u64);
        recipe.numbers([start, end, offset]);
        recipe
    }

    fn of_entries(entries: &[Entry], to_device: Affine) -> Self {
        let mut recipe = Self::default();
        recipe.numbers(to_device.as_coeffs());
        recipe.words.push(entries.len() as u64);
        for entry in entries {
            recipe.numbers(entry.relative.as_coeffs());
            match &entry.source {
                PathSource::Geometry(geometry) => recipe.geometry(geometry),
                PathSource::Cut(path) => {
                    recipe.words.extend([0, Arc::as_ptr(path).addr() as u64]);
                }
            }
            recipe.paths_named_by_address.push(entry.source.clone());
        }
        recipe
    }

    fn geometry(&mut self, geometry: &EvaluatedGeometry) {
        match geometry {
            EvaluatedGeometry::Path(path) => {
                self.words.extend([1, Arc::as_ptr(path).addr() as u64]);
            }
            EvaluatedGeometry::Rectangle {
                center,
                size,
                corner_radius,
                rotation_degrees,
            } => {
                self.words.push(2);
                self.place(*center, *size);
                self.numbers([*corner_radius, *rotation_degrees]);
            }
            EvaluatedGeometry::Ellipse {
                center,
                size,
                rotation_degrees,
            } => {
                self.words.push(3);
                self.place(*center, *size);
                self.numbers([*rotation_degrees]);
            }
            EvaluatedGeometry::Polystar {
                kind,
                center,
                points,
                outer_radius,
                inner_radius,
                outer_roundness,
                inner_roundness,
                rotation_degrees,
            } => {
                self.words.extend([4, *kind as u64]);
                self.numbers([
                    center.x,
                    center.y,
                    *points,
                    *outer_radius,
                    *inner_radius,
                    *outer_roundness,
                    *inner_roundness,
                    *rotation_degrees,
                ]);
            }
        }
    }

    fn place(&mut self, center: Point, size: Vec2) {
        self.numbers([center.x, center.y, size.x, size.y]);
    }

    fn numbers(&mut self, values: impl IntoIterator<Item = f64>) {
        self.words.extend(values.into_iter().map(f64::to_bits));
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[path = "kept_tests.rs"]
mod tests;
