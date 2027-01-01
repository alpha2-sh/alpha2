use crate::joined_sound::{JoinedSound, SoundRun};
use crate::retime::Placement;
use crate::{Mirror, TimeCurve};
use alpha2_model::{
    Clip, ClipId, Extrapolation, Keyframe, LoopMode, Project, TimeKeyframe, TimeMap,
};
use alpha2_time::{FrameRate, MediaTime, TimeRange};
use std::collections::HashMap;
use std::sync::Arc;

const ROUNDED_SOURCE_LENGTH_TICKS: i128 = 2;
const MAX_CLIPS_ENDING_TOGETHER: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Part {
    timeline_range: TimeRange,
    source_range: TimeRange,
    time_map: TimeMap,
    reads_down_to: MediaTime,
}

impl Part {
    const fn placement(&self) -> Placement<'_> {
        Placement {
            timeline: self.timeline_range,
            source: self.source_range,
            time_map: &self.time_map,
            reads_down_to: self.reads_down_to,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct JoinedClip {
    parts: Arc<[Part]>,
    at: usize,
}

impl PartialEq for JoinedClip {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at && (Arc::ptr_eq(&self.parts, &other.parts) || self.parts == other.parts)
    }
}

impl JoinedClip {
    pub(crate) fn placement(&self) -> Placement<'_> {
        self.parts[self.at].placement()
    }

    pub(crate) fn picture_time(&self, rate: FrameRate, time: MediaTime) -> Option<MediaTime> {
        let holding = self
            .parts
            .partition_point(|part| part.timeline_range.end() <= time);
        self.parts
            .get(holding)
            .filter(|part| part.timeline_range.contains(time))?
            .placement()
            .source_time(Mirror::frame(rate), time)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Joins {
    by_joined_clip: HashMap<ClipId, JoinedClip>,
    by_sounding_clip: HashMap<ClipId, SoundingClip>,
}

#[derive(Clone, Debug)]
pub(crate) struct SoundingClip {
    run: Arc<SoundRun>,
    at: usize,
}

impl SoundingClip {
    pub(crate) fn joined(&self) -> JoinedSound<'_> {
        JoinedSound::new(&self.run, self.at)
    }
}

impl Joins {
    pub(crate) fn of(project: &Project) -> Self {
        let mut joins = Self::default();
        for track in &project.timeline.tracks {
            let clips: Vec<&Clip> = track.clips.iter().collect();
            for run in runs_of_joined(&clips).filter(|run| run.len() > 1) {
                let clips: Vec<&Clip> = run.iter().map(|at| clips[*at]).collect();
                let parts = parts_of(&clips);
                joins
                    .by_joined_clip
                    .extend(clips.iter().enumerate().map(|(at, clip)| {
                        let parts = Arc::clone(&parts);
                        (clip.id.clone(), JoinedClip { parts, at })
                    }));
                for run in SoundRun::of_joined(&clips).into_iter().map(Arc::new) {
                    joins
                        .by_sounding_clip
                        .extend(run.clips().enumerate().map(|(at, clip)| {
                            let run = Arc::clone(&run);
                            (clip.clone(), SoundingClip { run, at })
                        }));
                }
            }
        }
        joins
    }

    pub(crate) fn sound(&self, clip: &ClipId) -> Option<&SoundingClip> {
        self.by_sounding_clip.get(clip)
    }

    pub(crate) fn get(&self, clip: &ClipId) -> Option<&JoinedClip> {
        self.by_joined_clip.get(clip)
    }

    pub(crate) fn placement<'a>(&'a self, clip: &'a Clip) -> Placement<'a> {
        self.get(&clip.id)
            .map_or_else(|| Placement::of(clip), JoinedClip::placement)
    }
}

fn parts_of(clips: &[&Clip]) -> Arc<[Part]> {
    let mut parts: Vec<Part> = clips
        .iter()
        .map(|clip| Part {
            timeline_range: clip.timeline_range,
            source_range: clip.source_range,
            time_map: clip.time_map.clone(),
            reads_down_to: clip.source_range.start(),
        })
        .collect();
    let mut lowest = None;
    for part in parts.iter_mut().rev() {
        lowest = (part.time_map == TimeMap::Reverse)
            .then(|| lowest.unwrap_or(part.reads_down_to).min(part.reads_down_to));
        part.reads_down_to = lowest.unwrap_or(part.reads_down_to);
    }
    parts.into()
}

pub(crate) fn runs_of_joined(clips: &[&Clip]) -> impl Iterator<Item = Vec<usize>> {
    let sorted_by = |edge: fn(&TimeRange) -> MediaTime| {
        let mut positions: Vec<usize> = (0..clips.len()).collect();
        positions.sort_by_key(|at| edge(&clips[*at].timeline_range));
        positions
    };
    let by_end = sorted_by(|range| range.end());
    let mut next = vec![None; clips.len()];
    let mut continued = vec![false; clips.len()];
    let mut ending = by_end.as_slice();
    for later in sorted_by(|range| range.start()) {
        let cut = clips[later].timeline_range.start();
        let end_of = |at: &usize| clips[*at].timeline_range.end();
        ending = &ending[ending.partition_point(|at| end_of(at) < cut)..];
        let earlier = ending
            .iter()
            .take(MAX_CLIPS_ENDING_TOGETHER)
            .take_while(|at| end_of(at) == cut)
            .find(|at| next[**at].is_none() && continues(clips[**at], clips[later]));
        if let Some(earlier) = earlier {
            next[*earlier] = Some(later);
            continued[later] = true;
        }
    }
    (0..clips.len())
        .filter(move |at| !continued[*at])
        .map(move |first| std::iter::successors(Some(first), |at| next[*at]).collect())
}

fn ticks(range: TimeRange) -> (i64, i64) {
    (range.start().ticks(), range.end().ticks())
}

fn continues(earlier: &Clip, later: &Clip) -> bool {
    if earlier.source_id != later.source_id {
        return false;
    }
    let (from, to) = (ticks(earlier.source_range), ticks(later.source_range));
    let lengths = |clip: &Clip| {
        let (timeline, source) = (ticks(clip.timeline_range), ticks(clip.source_range));
        (timeline.1 - timeline.0, source.1 - source.0)
    };
    let as_recorded = |clip: &Clip| lengths(clip).0 == lengths(clip).1;
    let meets = |left: i64, entered: i64| (left - entered).abs() <= 1;
    match (&earlier.time_map, &later.time_map) {
        (TimeMap::Forward, TimeMap::Forward) => {
            meets(from.1, to.0) && same_speed(lengths(earlier), lengths(later))
        }
        (TimeMap::Reverse, TimeMap::Reverse) => {
            meets(from.0, to.1) && same_speed(lengths(earlier), lengths(later))
        }
        (TimeMap::Freeze { source_time: held }, TimeMap::Freeze { source_time }) => {
            held == source_time
        }
        (TimeMap::Curve { .. }, TimeMap::Curve { .. }) => {
            from == to && curves_agree(earlier, later)
        }
        (TimeMap::Loop { mode }, TimeMap::Loop { mode: next }) => {
            let (played, pass) = lengths(earlier);
            let (into, backward) = place_in_loop(*mode, played, pass);
            from == to && mode == next && into == 0 && !backward
        }
        (TimeMap::Loop { mode }, TimeMap::Forward) => {
            let (played, pass) = lengths(earlier);
            let (into, backward) = place_in_loop(*mode, played, pass);
            !backward && as_recorded(later) && to.0 == from.0 + into && to.1 <= from.1
        }
        (TimeMap::Loop { mode }, TimeMap::Reverse) => {
            let (played, pass) = lengths(earlier);
            let (into, backward) = place_in_loop(*mode, played, pass);
            backward && as_recorded(later) && to.1 == from.1 - into && to.0 >= from.0
        }
        (
            TimeMap::Forward,
            TimeMap::Loop {
                mode: LoopMode::Repeat,
            },
        ) => as_recorded(earlier) && from.1 == to.1 && from.0 >= to.0,
        (
            TimeMap::Reverse,
            TimeMap::Loop {
                mode: LoopMode::PingPong,
            },
        ) => as_recorded(earlier) && from.0 == to.0 && from.1 <= to.1,
        _ => false,
    }
}

pub(crate) const fn place_in_loop(mode: LoopMode, played: i64, pass: i64) -> (i64, bool) {
    let backward = matches!(mode, LoopMode::PingPong) && (played / pass) % 2 == 1;
    (played % pass, backward)
}

fn same_speed(earlier: (i64, i64), later: (i64, i64)) -> bool {
    let wide = |(timeline, source): (i64, i64)| (i128::from(timeline), i128::from(source));
    let ((played, read), (next_played, next_read)) = (wide(earlier), wide(later));
    (read * next_played - next_read * played).abs()
        <= ROUNDED_SOURCE_LENGTH_TICKS * (played + next_played)
}

fn curves_agree(earlier: &Clip, later: &Clip) -> bool {
    KeyedSpan::of_curve(&earlier.time_map, earlier.timeline_range)
        .zip(KeyedSpan::of_curve(&later.time_map, later.timeline_range))
        .is_some_and(|(earlier, later)| earlier.agreed_with(&later).is_some())
}

pub(crate) trait TimedKey: Clone {
    fn time(&self) -> MediaTime;
    fn says_same(&self, other: &Self) -> bool;
    fn leaves_same(&self, other: &Self) -> bool;
}

impl TimedKey for TimeKeyframe {
    fn time(&self) -> MediaTime {
        self.time
    }

    fn says_same(&self, other: &Self) -> bool {
        self.time == other.time && self.source_time == other.source_time
    }

    fn leaves_same(&self, other: &Self) -> bool {
        self.interpolation == other.interpolation
    }
}

impl TimedKey for Keyframe<f32> {
    fn time(&self) -> MediaTime {
        self.time
    }

    fn says_same(&self, other: &Self) -> bool {
        self.time == other.time && self.value.to_bits() == other.value.to_bits()
    }

    fn leaves_same(&self, other: &Self) -> bool {
        self.interpolation == other.interpolation
    }
}

pub(crate) struct KeyedSpan<'a, K> {
    pub(crate) keys: &'a [K],
    pub(crate) ends: (Extrapolation, Extrapolation),
    pub(crate) shown: TimeRange,
}

impl<'a> KeyedSpan<'a, TimeKeyframe> {
    pub(crate) fn of_curve(map: &'a TimeMap, shown: TimeRange) -> Option<Self> {
        let curve = TimeCurve::of(map)?;
        Some(Self {
            keys: curve.keys,
            ends: (curve.before, curve.after),
            shown,
        })
    }
}

impl<'a, K: TimedKey> KeyedSpan<'a, K> {
    pub(crate) fn joined_keys(&self, later: &Self) -> Option<Vec<K>> {
        let (shared, shared_by_later) = self.agreed_with(later)?;
        let with_more_after = if self.keys.last()?.time() > later.keys.last()?.time() {
            (self, shared)
        } else {
            (later, shared_by_later)
        };
        let with_more_before = if self.keys[0].time() < later.keys[0].time() {
            (self, shared)
        } else {
            (later, shared_by_later)
        };
        let (before, span) = with_more_before;
        let head = &before.keys[..before
            .keys
            .partition_point(|key| key.time() < span[0].time())];
        let (after, span) = with_more_after;
        let tail = &after.keys[after
            .keys
            .partition_point(|key| key.time() < span[0].time())..];
        Some([head, tail].concat())
    }

    fn agreed_with(&self, later: &Self) -> Option<(&'a [K], &'a [K])> {
        if self.ends != later.ends {
            return None;
        }
        let (shared, shared_by_later) = (self.keys_within(later)?, later.keys_within(self)?);
        let twins = || shared.iter().zip(shared_by_later);
        let same = !shared.is_empty()
            && shared.len() == shared_by_later.len()
            && twins().all(|(key, twin)| key.says_same(twin))
            && twins()
                .take(shared.len() - 1)
                .all(|(key, twin)| key.leaves_same(twin));
        let first = self.keys.first()?.time().min(later.keys.first()?.time());
        let last = self.keys.last()?.time().max(later.keys.last()?.time());
        let count = self.keys.len() + later.keys.len() - shared.len();
        (same && self.decides(first, last, count) && later.decides(first, last, count))
            .then_some((shared, shared_by_later))
    }

    fn decides(&self, first: MediaTime, last: MediaTime, count: usize) -> bool {
        let (Some(own_first), Some(own_last)) = (self.keys.first(), self.keys.last()) else {
            return false;
        };
        let complete = self.keys.len() == count;
        let reaches_back = self.shown.start() < own_first.time();
        let reaches_on = self.shown.end() > own_last.time();
        (!reaches_back || own_first.time() == first && (complete || self.ends.0.is_hold()))
            && (!reaches_on || own_last.time() == last && (complete || self.ends.1.is_hold()))
    }

    fn keys_within(&self, other: &Self) -> Option<&'a [K]> {
        let (first, last) = (other.keys.first()?.time(), other.keys.last()?.time());
        let from = self.keys.partition_point(|key| key.time() < first);
        let to = self.keys.partition_point(|key| key.time() <= last);
        self.keys.get(from..to)
    }
}

#[cfg(test)]
#[path = "joins_tests.rs"]
mod tests;
