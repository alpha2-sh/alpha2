//! Measured motion paths, kept from one frame to the next.

use alpha2_geometry::kurbo::PathSeg;
use alpha2_geometry::spatial::PathMeasure;
use alpha2_model::MotionPath;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

const MAX_KEPT: usize = 1_024;

type Kept = HashMap<(usize, u64), Arc<PathMeasure>>;

#[derive(Clone, Debug, Default)]
pub(crate) struct PathMeasures(Arc<Mutex<Kept>>);

impl PathMeasures {
    pub(crate) fn of(
        &self,
        motion: &MotionPath,
        aspect: f64,
        segments: Vec<PathSeg>,
        closed: bool,
    ) -> Arc<PathMeasure> {
        let place = (std::ptr::from_ref(motion).addr(), aspect.to_bits());
        let kept = |measure: &&Arc<PathMeasure>| {
            measure.closed() == closed && measure.segments() == segments
        };
        let measures = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(measure) = measures().get(&place).filter(kept) {
            return Arc::clone(measure);
        }
        let measure = measured(segments, closed);
        let mut measures = measures();
        if measures.len() < MAX_KEPT || measures.contains_key(&place) {
            measures.insert(place, Arc::clone(&measure));
        }
        measure
    }
}

pub(crate) fn measured(segments: Vec<PathSeg>, closed: bool) -> Arc<PathMeasure> {
    #[cfg(test)]
    MEASURED.with(|count| count.set(count.get() + 1));
    Arc::new(PathMeasure::new(segments, closed))
}

#[cfg(test)]
thread_local! {
    pub(crate) static MEASURED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
