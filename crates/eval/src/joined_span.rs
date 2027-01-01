use crate::joins::{KeyedSpan, place_in_loop, runs_of_joined};
use alpha2_model::{Clip, ClipId, TimeMap};
use alpha2_time::{MediaTime, TimeRange};

const ROUNDED_CUTS_TICKS: i128 = 32;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct JoinedSpan {
    pub(crate) first_clip: ClipId,
    pub(crate) timeline_range: TimeRange,
    pub(crate) source_range: TimeRange,
    pub(crate) time_map: TimeMap,
}

pub(crate) fn joined_spans(clips: &[&Clip]) -> Vec<JoinedSpan> {
    let mut spans: Vec<OpenSpan> = Vec::new();
    for run in runs_of_joined(clips) {
        let mut pieces = run.iter().flat_map(|at| passes_of(clips[*at]));
        spans.extend(pieces.next().map(OpenSpan::of));
        for piece in pieces {
            if !spans.last_mut().is_some_and(|span| span.take(&piece)) {
                spans.push(OpenSpan::of(piece));
            }
        }
    }
    spans.into_iter().map(OpenSpan::close).collect()
}

impl JoinedSpan {
    pub(crate) fn of(clip: &Clip) -> Self {
        Self {
            first_clip: clip.id.clone(),
            timeline_range: clip.timeline_range,
            source_range: clip.source_range,
            time_map: clip.time_map.clone(),
        }
    }
}

fn passes_of(clip: &Clip) -> impl Iterator<Item = JoinedSpan> {
    let whole = JoinedSpan::of(clip);
    let Some((passes, last)) = last_forward_pass(&whole) else {
        return [Some(whole), None].into_iter().flatten();
    };
    [passes, Some(last)].into_iter().flatten()
}

fn last_forward_pass(span: &JoinedSpan) -> Option<(Option<JoinedSpan>, JoinedSpan)> {
    let TimeMap::Loop { mode } = span.time_map else {
        return None;
    };
    let (played, pass) = (
        span.timeline_range.duration()?.ticks(),
        span.source_range.duration()?.ticks(),
    );
    if pass == 0 {
        return None;
    }
    let (into, backward) = place_in_loop(mode, played, pass);
    if into == 0 || backward {
        return None;
    }
    let (start, end) = (span.timeline_range.start(), span.timeline_range.end());
    let (source, wrap) = (span.source_range.start(), MediaTime(end.ticks() - into));
    let last = JoinedSpan {
        timeline_range: TimeRange::new(wrap, end).ok()?,
        source_range: TimeRange::new(source, MediaTime(source.ticks() + into)).ok()?,
        time_map: TimeMap::Forward,
        ..span.clone()
    };
    let passes = (start < wrap)
        .then(|| TimeRange::new(start, wrap).ok())
        .flatten()
        .map(|timeline_range| JoinedSpan {
            timeline_range,
            ..span.clone()
        });
    Some((passes, last))
}

pub(crate) struct OpenSpan {
    span: JoinedSpan,
    slopes: Slopes,
}

impl OpenSpan {
    pub(crate) fn of(span: JoinedSpan) -> Self {
        let mut slopes = Slopes::any();
        slopes.pass_by(run_over(span.timeline_range), run_over(span.source_range));
        Self { span, slopes }
    }

    pub(crate) fn close(self) -> JoinedSpan {
        self.span
    }

    pub(crate) fn take(&mut self, next: &JoinedSpan) -> bool {
        self.joined_with(next)
            .map(|(span, slopes)| *self = Self { span, slopes })
            .is_some()
    }

    fn joined_with(&self, later: &JoinedSpan) -> Option<(JoinedSpan, Slopes)> {
        let (first, next) = (self.span.source_range, later.source_range);
        let timeline_range =
            TimeRange::new(self.span.timeline_range.start(), later.timeline_range.end()).ok()?;
        let mut slopes = self.slopes;
        let (source_range, time_map) = match (&self.span.time_map, &later.time_map) {
            (TimeMap::Forward, TimeMap::Forward) => (
                TimeRange::new(first.start(), next.end()).ok()?,
                TimeMap::Forward,
            ),
            (TimeMap::Reverse, TimeMap::Reverse) => (
                TimeRange::new(next.start(), first.end()).ok()?,
                TimeMap::Reverse,
            ),
            (TimeMap::Curve { .. }, TimeMap::Curve { .. }) => (
                first,
                joined_curve((&self.span.time_map, self.span.timeline_range), later)?,
            ),
            (earlier, later) if earlier == later => (first, earlier.clone()),
            _ => return None,
        };
        if matches!(time_map, TimeMap::Forward | TimeMap::Reverse) {
            let (time, source) = (run_over(timeline_range), run_over(source_range));
            if !slopes.allow(time, source) {
                return None;
            }
            slopes.pass_by(time, source);
        }
        let span = JoinedSpan {
            first_clip: self.span.first_clip.clone(),
            timeline_range,
            source_range,
            time_map,
        };
        Some((span, slopes))
    }
}

fn run_over(range: TimeRange) -> i128 {
    i128::from(range.end().ticks()) - i128::from(range.start().ticks())
}

#[derive(Clone, Copy)]
struct Slopes {
    least: Option<(i128, i128)>,
    most: Option<(i128, i128)>,
}

impl Slopes {
    const fn any() -> Self {
        Self {
            least: None,
            most: None,
        }
    }

    fn allow(self, time: i128, source: i128) -> bool {
        self.least
            .is_none_or(|(rise, over)| rise * time <= source * over)
            && self
                .most
                .is_none_or(|(rise, over)| source * over <= rise * time)
    }

    fn pass_by(&mut self, time: i128, source: i128) {
        let (least, most) = (
            (source - ROUNDED_CUTS_TICKS, time),
            (source + ROUNDED_CUTS_TICKS, time),
        );
        if self
            .least
            .is_none_or(|(rise, over)| rise * least.1 < least.0 * over)
        {
            self.least = Some(least);
        }
        if self
            .most
            .is_none_or(|(rise, over)| most.0 * over < rise * most.1)
        {
            self.most = Some(most);
        }
    }
}

fn joined_curve((earlier, shown): (&TimeMap, TimeRange), later: &JoinedSpan) -> Option<TimeMap> {
    let earlier = KeyedSpan::of_curve(earlier, shown)?;
    let later = KeyedSpan::of_curve(&later.time_map, later.timeline_range)?;
    Some(TimeMap::Curve {
        keyframes: earlier.joined_keys(&later)?,
        before: earlier.ends.0,
        after: earlier.ends.1,
    })
}
