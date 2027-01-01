use crate::retime::Placement;
use crate::{Mirror, TimeCurve};
use alpha2_model::{Clip, ClipId, LoopMode, Project, TimeKeyframe, TimeMap};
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
}

impl Joins {
    pub(crate) fn of(project: &Project) -> Self {
        let mut by_clip = HashMap::new();
        for track in &project.timeline.tracks {
            for run in joined_runs(&track.clips) {
                let parts = parts_of(run.iter().map(|at| &track.clips[*at]));
                by_clip.extend(run.iter().enumerate().map(|(at, clip)| {
                    let parts = Arc::clone(&parts);
                    (track.clips[*clip].id.clone(), JoinedClip { parts, at })
                }));
            }
        }
        Self {
            by_joined_clip: by_clip,
        }
    }

    pub(crate) fn get(&self, clip: &ClipId) -> Option<&JoinedClip> {
        self.by_joined_clip.get(clip)
    }

    pub(crate) fn placement<'a>(&'a self, clip: &'a Clip) -> Placement<'a> {
        self.get(&clip.id)
            .map_or_else(|| Placement::of(clip), JoinedClip::placement)
    }
}

fn parts_of<'a>(clips: impl Iterator<Item = &'a Clip>) -> Arc<[Part]> {
    let mut parts: Vec<Part> = clips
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

fn joined_runs(clips: &[Clip]) -> Vec<Vec<usize>> {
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
            .find(|at| next[**at].is_none() && continues(&clips[**at], &clips[later]));
        if let Some(earlier) = earlier {
            next[*earlier] = Some(later);
            continued[later] = true;
        }
    }
    (0..clips.len())
        .filter(|at| !continued[*at] && next[*at].is_some())
        .map(|first| std::iter::successors(Some(first), |at| next[*at]).collect())
        .collect()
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

const fn place_in_loop(mode: LoopMode, played: i64, pass: i64) -> (i64, bool) {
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
    let (Some(one), Some(other)) = (
        TimeCurve::of(&earlier.time_map),
        TimeCurve::of(&later.time_map),
    ) else {
        return false;
    };
    if one.before != other.before || one.after != other.after {
        return false;
    }
    let (Some(shared), Some(shared_by_other)) = (keys_within(one, other), keys_within(other, one))
    else {
        return false;
    };
    let same = shared.len() == shared_by_other.len()
        && shared
            .iter()
            .zip(shared_by_other)
            .all(|(key, twin)| key.time == twin.time && key.source_time == twin.source_time)
        && shared
            .iter()
            .zip(shared_by_other)
            .take(shared.len().saturating_sub(1))
            .all(|(key, twin)| key.interpolation == twin.interpolation);
    let first = one.first().time.min(other.first().time);
    let last = one.last().time.max(other.last().time);
    let count = one.keys.len() + other.keys.len() - shared.len();
    let decides = |curve: TimeCurve<'_>, shown: TimeRange| {
        let complete = curve.keys.len() == count;
        let reaches_back = shown.start() < curve.first().time;
        let reaches_on = shown.end() > curve.last().time;
        (!reaches_back || curve.first().time == first && (complete || curve.before.is_hold()))
            && (!reaches_on || curve.last().time == last && (complete || curve.after.is_hold()))
    };
    same && !shared.is_empty()
        && decides(one, earlier.timeline_range)
        && decides(other, later.timeline_range)
}

fn keys_within<'a>(curve: TimeCurve<'a>, other: TimeCurve<'_>) -> Option<&'a [TimeKeyframe]> {
    let from = curve
        .keys
        .partition_point(|key| key.time < other.first().time);
    let to = curve
        .keys
        .partition_point(|key| key.time <= other.last().time);
    curve.keys.get(from..to)
}

#[cfg(test)]
#[path = "joins_tests.rs"]
mod tests;
