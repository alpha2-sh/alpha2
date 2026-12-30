//! How much smaller than the canvas each source's picture may be stored.

use crate::{ActiveIndex, IndexedClip, SampleContext, sample_scalar, sample_vec2};
use alpha2_media::SourceId;
use alpha2_model::{
    Animated, Extrapolation, Interpolation, Keyframe, Project, TrackKind, ValueBezier, Vec2,
};
use alpha2_time::MediaTime;
use std::collections::HashMap;

const LARGEST_REDUCTION: u32 = 16;

/// How many times smaller than the canvas, per axis, each source's picture may be stored: 1, 2,
/// 4, 8 or 16. One value per source for the whole project, whatever frame is drawn.
///
/// A source of plain clips keeps at least twice the pixels, per axis, that its largest clip draws
/// it with. A source that a composition reads, or whose clip has a composition, masks, a data
/// correction or mixed frames, is processed at canvas size and is not reduced, and neither is one
/// whose clip's scale follows data.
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
            let reduction = clip_reduction(entry, project, &context);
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

fn clip_reduction(entry: &IndexedClip, project: &Project, context: &SampleContext<'_>) -> u32 {
    let at_canvas_size = entry.composition.is_some()
        || !entry.masks.is_empty()
        || entry.visual.correction.is_some()
        || !entry.frame_interpolation.is_hold();
    if at_canvas_size {
        return 1;
    }
    let scale = largest_scale(entry, project, context);
    let mut reduction = LARGEST_REDUCTION;
    while reduction > 1 && f64::from(2 * reduction) * scale > 1.0 {
        reduction /= 2;
    }
    reduction
}

/// No less than the largest scale, on either axis, that the clip is drawn at.
fn largest_scale(entry: &IndexedClip, project: &Project, context: &SampleContext<'_>) -> f64 {
    let (before, after) = if entry.motion_blur {
        let settings = &project.settings;
        settings.shutter.reach(settings.frame_rate)
    } else {
        (0, 0)
    };
    let shown = Shown {
        first: entry.timeline_range.start().ticks().saturating_add(before),
        last: entry
            .timeline_range
            .end()
            .ticks()
            .saturating_sub(1)
            .saturating_add(after),
    };
    let scale = &entry.visual.scale;
    match scale {
        Animated::Constant { value } => larger_axis(*value),
        Animated::Data(_) => f64::INFINITY,
        Animated::Split { channels } => channels
            .iter()
            .map(|channel| largest_number(channel, shown, context))
            .fold(0.0, f64::max),
        Animated::Keyframes {
            keyframes,
            before,
            after,
        } => shown
            .extremes(keyframes, (*before, *after), |_, _, _| [None; 2])
            .map(|time| larger_axis(sample_vec2(scale, time, context)))
            .fold(0.0, f64::max),
    }
}

fn larger_axis(scale: Vec2) -> f64 {
    f64::from(scale.x.abs().max(scale.y.abs()))
}

fn largest_number(channel: &Animated<f32>, shown: Shown, context: &SampleContext<'_>) -> f64 {
    match channel {
        Animated::Constant { value } => f64::from(value.abs()),
        Animated::Data(_) | Animated::Split { .. } => f64::INFINITY,
        Animated::Keyframes {
            keyframes,
            before,
            after,
        } => shown
            .extremes(keyframes, (*before, *after), |curve, from, to| {
                curve.turns_between(f64::from(*from), f64::from(*to))
            })
            .map(|time| f64::from(sample_scalar(channel, time, context).abs()))
            .fold(0.0, f64::max),
    }
}

#[derive(Clone, Copy)]
struct Shown {
    first: i64,
    last: i64,
}

impl Shown {
    /// Times whose values reach as far, either way, as any that `keyframes` show from `first` to
    /// `last`: between two neighbours a value only rises or only falls.
    ///
    /// `turns` gives where a value curve between two values turns, in linear progress.
    fn extremes<T>(
        self,
        keyframes: &[Keyframe<T>],
        (before, after): (Extrapolation, Extrapolation),
        turns: impl Fn(&ValueBezier, &T, &T) -> [Option<f64>; 2],
    ) -> impl Iterator<Item = MediaTime> {
        let mut ticks = vec![self.first, self.last];
        if let [first, .., last] = keyframes {
            let keyed = first.time.ticks()..last.time.ticks();
            let bends = keyframes
                .array_windows()
                .flat_map(|[left, right]| bends_between(left, right, &turns))
                .chain([keyed.end]);
            let repeats = self.first < keyed.start && repeats(before)
                || self.last >= keyed.end && repeats(after);
            if repeats {
                let period = (i128::from(keyed.end) - i128::from(keyed.start)).max(1);
                let shifts = [self.first, self.last].map(|tick| {
                    let pass = (i128::from(tick) - i128::from(keyed.start)).div_euclid(period);
                    let side = if pass < 0 { before } else { after };
                    if side == Extrapolation::RepeatOffset {
                        pass * period
                    } else {
                        0
                    }
                });
                ticks.extend(
                    bends
                        .flat_map(|tick| shifts.map(|shift| i128::from(tick) + shift))
                        .filter_map(|tick| i64::try_from(tick).ok()),
                );
            } else {
                ticks.extend(bends.filter(|tick| (self.first..=self.last).contains(tick)));
            }
        }
        ticks.into_iter().map(MediaTime)
    }
}

const fn repeats(extrapolation: Extrapolation) -> bool {
    match extrapolation {
        Extrapolation::Hold | Extrapolation::Linear => false,
        Extrapolation::Repeat | Extrapolation::RepeatOffset | Extrapolation::PingPong => true,
    }
}

fn bends_between<T>(
    left: &Keyframe<T>,
    right: &Keyframe<T>,
    turns: impl Fn(&ValueBezier, &T, &T) -> [Option<f64>; 2],
) -> Vec<i64> {
    let (from, to) = (left.time.ticks(), right.time.ticks());
    let mut ticks = vec![from, to.saturating_sub(1)];
    let length = i128::from(to) - i128::from(from);
    let mut turn = |progress: f64| {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            reason = "a part of a segment in whole ticks"
        )]
        let elapsed = (progress * length as f64) as i128;
        let tick = i128::from(from) + elapsed;
        ticks.extend([tick, tick + 1].map(|tick| i64::try_from(tick).unwrap_or(to)));
    };
    match &left.interpolation {
        Interpolation::Hold | Interpolation::Linear | Interpolation::Steps(_) => {}
        Interpolation::CubicBezier(curve) => {
            curve.turns().into_iter().flatten().for_each(&mut turn);
        }
        Interpolation::ValueBezier(curve) => {
            let turns = turns(curve, &left.value, &right.value);
            turns.into_iter().flatten().for_each(&mut turn);
        }
        Interpolation::Points { points } => {
            points
                .iter()
                .map(|point| f64::from(point.x))
                .for_each(&mut turn);
        }
    }
    ticks
}
