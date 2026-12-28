//! How much smaller than the canvas each source's picture may be stored.

use crate::{ActiveIndex, IndexedClip, SampleContext, sample_vec2};
use alpha2_media::SourceId;
use alpha2_model::{Animated, Project, TrackKind, Vec2};
use alpha2_time::MediaTime;
use std::collections::HashMap;

const LARGEST_REDUCTION: u32 = 16;
const EVEN_STEPS: i64 = 32;

/// How many times smaller than the canvas, per axis, each source's picture may be stored: 1, 2,
/// 4, 8 or 16. One value per source for the whole project, whatever frame is drawn.
///
/// A source of plain clips keeps at least twice the pixels, per axis, that its largest clip draws
/// it with. A source that a composition reads, or whose clip has a composition, masks, a data
/// correction or mixed frames, is processed at canvas size and is not reduced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceReductions(HashMap<SourceId, u32>);

impl SourceReductions {
    /// The reduction of `source`: 1 for one that no clip draws small.
    #[must_use]
    pub fn of(&self, source: &SourceId) -> u32 {
        self.0.get(source).copied().unwrap_or(1)
    }

    /// The reduced sources of `self` that `next` stores larger, in no order.
    pub fn grown_in<'a>(&'a self, next: &'a Self) -> impl Iterator<Item = &'a SourceId> {
        self.0
            .iter()
            .filter(|(source, reduction)| next.of(source) < **reduction)
            .map(|(source, _)| source)
    }

    pub(crate) fn new(project: &Project, index: &ActiveIndex) -> Self {
        let context = index.sample_context(project);
        let mut found = HashMap::<&SourceId, u32>::new();
        for entry in index.entries() {
            if entry.track_kind != TrackKind::Video {
                continue;
            }
            let reduction = clip_reduction(entry, &context);
            found
                .entry(&entry.source_id)
                .and_modify(|smallest| *smallest = (*smallest).min(reduction))
                .or_insert(reduction);
        }
        for source in index.composition_sources() {
            found.insert(source, 1);
        }
        found.retain(|_, reduction| *reduction > 1);
        Self(
            found
                .into_iter()
                .map(|(source, reduction)| (source.clone(), reduction))
                .collect(),
        )
    }
}

fn clip_reduction(entry: &IndexedClip, context: &SampleContext<'_>) -> u32 {
    let at_canvas_size = entry.composition.is_some()
        || !entry.masks.is_empty()
        || entry.visual.correction.is_some()
        || !entry.frame_interpolation.is_hold();
    if at_canvas_size {
        return 1;
    }
    let scale = largest_scale(entry, context);
    let mut reduction = LARGEST_REDUCTION;
    while reduction > 1 && f64::from(2 * reduction) * scale > 1.0 {
        reduction /= 2;
    }
    reduction
}

fn largest_scale(entry: &IndexedClip, context: &SampleContext<'_>) -> f64 {
    let scale = &entry.visual.scale;
    let larger = |value: Vec2| f64::from(value.x.abs().max(value.y.abs()));
    if let Animated::Constant { value } = scale {
        return larger(*value);
    }
    let start = entry.timeline_range.start().ticks();
    let end = entry.timeline_range.end().ticks();
    let span = i128::from(end) - i128::from(start);
    let even = (0..=EVEN_STEPS).filter_map(|step| {
        let offset = span * i128::from(step) / i128::from(EVEN_STEPS);
        i64::try_from(i128::from(start) + offset).ok()
    });
    let mut times = keyframe_ticks(scale);
    times.retain(|ticks| (start..end).contains(ticks));
    even.chain(times)
        .map(|ticks| larger(sample_vec2(scale, MediaTime(ticks), context)))
        .fold(0.0, f64::max)
}

fn keyframe_ticks(scale: &Animated<Vec2>) -> Vec<i64> {
    match scale {
        Animated::Keyframes { keyframes, .. } => {
            keyframes.iter().map(|key| key.time.ticks()).collect()
        }
        Animated::Split { channels } => channels
            .iter()
            .filter_map(|channel| match channel {
                Animated::Keyframes { keyframes, .. } => Some(keyframes),
                _ => None,
            })
            .flatten()
            .map(|key| key.time.ticks())
            .collect(),
        Animated::Constant { .. } | Animated::Data(_) => Vec::new(),
    }
}
