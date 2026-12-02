//! Which keyframes a keyed value is read from at a time, inside and outside its keyed range.

use alpha2_model::{
    Extrapolation, Interpolation, Keyframe, PointKeyframe, SegmentShape, ValueBezier,
};
use alpha2_time::MediaTime;

pub(crate) trait Key {
    fn time(&self) -> MediaTime;
    fn interpolation(&self) -> &Interpolation;
}

impl<T> Key for Keyframe<T> {
    fn time(&self) -> MediaTime {
        self.time
    }

    fn interpolation(&self) -> &Interpolation {
        &self.interpolation
    }
}

impl Key for PointKeyframe {
    fn time(&self) -> MediaTime {
        self.time
    }

    fn interpolation(&self) -> &Interpolation {
        &self.interpolation
    }
}

pub(crate) enum Segment<'a, K> {
    /// Before the first, after the last, or inside a held segment.
    At(&'a K),
    /// Inside an interpolated segment, this fraction of the way to the right.
    Between(&'a K, &'a K, f64),
    /// No keyframes; validation rejects this.
    Empty,
}

pub(crate) enum NumberSegment<'a, K> {
    Timed(Segment<'a, K>),
    Curve(&'a K, &'a K, ValueBezier, f64),
    Line {
        left: &'a K,
        right: &'a K,
        curve: ValueBezier,
        at_end: bool,
        outside: f64,
    },
}

impl<'a, K> NumberSegment<'a, K> {
    pub(crate) const fn timed(&self) -> Segment<'a, K> {
        match *self {
            Self::Timed(Segment::At(key)) => Segment::At(key),
            Self::Timed(Segment::Between(left, right, amount)) => {
                Segment::Between(left, right, amount)
            }
            Self::Timed(Segment::Empty) => Segment::Empty,
            Self::Curve(left, right, _, progress) => Segment::Between(left, right, progress),
            Self::Line {
                left,
                right,
                at_end,
                ..
            } => Segment::At(if at_end { right } else { left }),
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Placed {
    Inside { time: MediaTime, passes: i64 },
    Beyond { ticks: i128 },
}

pub(crate) fn placed(
    first: MediaTime,
    last: MediaTime,
    time: MediaTime,
    before: Extrapolation,
    after: Extrapolation,
) -> Placed {
    let (start, end, at) = (
        i128::from(first.ticks()),
        i128::from(last.ticks()),
        i128::from(time.ticks()),
    );
    let period = end - start;
    let inside = |time| Placed::Inside { time, passes: 0 };
    let side = if at < start {
        before
    } else if at > end || (at == end && wraps_at_the_last_keyframe(after)) {
        after
    } else {
        return inside(time);
    };
    if period <= 0 {
        return inside(if at < start { first } else { last });
    }
    let within =
        |offset: i128| MediaTime(i64::try_from(start + offset).unwrap_or_else(|_| last.ticks()));
    match side {
        Extrapolation::Hold => inside(if at < start { first } else { last }),
        Extrapolation::Linear => Placed::Beyond {
            ticks: at - if at < start { start } else { end },
        },
        Extrapolation::Repeat => inside(within(passes_and_offset(at - start, period).1)),
        Extrapolation::RepeatOffset => {
            let (passes, offset) = passes_and_offset(at - start, period);
            Placed::Inside {
                time: within(offset),
                passes: i64::try_from(passes).unwrap_or(if passes < 0 {
                    i64::MIN
                } else {
                    i64::MAX
                }),
            }
        }
        Extrapolation::PingPong => {
            let offset = passes_and_offset(at - start, 2 * period).1;
            inside(within(if offset <= period {
                offset
            } else {
                2 * period - offset
            }))
        }
    }
}

fn passes_and_offset(elapsed: i128, period: i128) -> (i128, i128) {
    match (i64::try_from(elapsed), i64::try_from(period)) {
        (Ok(elapsed), Ok(period)) => (
            i128::from(elapsed.div_euclid(period)),
            i128::from(elapsed.rem_euclid(period)),
        ),
        _ => (elapsed.div_euclid(period), elapsed.rem_euclid(period)),
    }
}

const fn wraps_at_the_last_keyframe(after: Extrapolation) -> bool {
    matches!(after, Extrapolation::Repeat | Extrapolation::RepeatOffset)
}

#[expect(
    clippy::inline_always,
    reason = "returned through memory, a segment costs an audio envelope more than its arithmetic"
)]
#[inline(always)]
pub(crate) fn read<K: Key>(
    keys: &[K],
    before: Extrapolation,
    after: Extrapolation,
    time: MediaTime,
) -> (NumberSegment<'_, K>, i64) {
    let [first, .., last] = keys else {
        return (inside(keys, time), 0);
    };
    if first.time() <= time && time < last.time() {
        return (inside(keys, time), 0);
    }
    match placed(first.time(), last.time(), time, before, after) {
        Placed::Inside { time, passes } => (inside(keys, time), passes),
        Placed::Beyond { ticks } => (beyond(keys, ticks), 0),
    }
}

pub(crate) fn held<K: Key>(
    keys: &[K],
    before: Extrapolation,
    after: Extrapolation,
    time: MediaTime,
) -> Option<&K> {
    let (first, last) = (keys.first()?, keys.last()?);
    let time = match placed(first.time(), last.time(), time, before, after) {
        Placed::Inside { time, .. } => time,
        Placed::Beyond { ticks } => return Some(if ticks < 0 { first } else { last }),
    };
    let next = keys.partition_point(|key| key.time() <= time);
    keys.get(next.saturating_sub(1))
}

#[expect(
    clippy::inline_always,
    reason = "returned through memory, a segment costs an audio envelope more than its arithmetic"
)]
#[inline(always)]
fn inside<K: Key>(keys: &[K], time: MediaTime) -> NumberSegment<'_, K> {
    let timed = NumberSegment::Timed;
    let next = keys.partition_point(|key| key.time() <= time);
    if next == 0 {
        return timed(keys.first().map_or(Segment::Empty, Segment::At));
    }
    let left = &keys[next - 1];
    let Some(right) = keys.get(next) else {
        return timed(Segment::At(left));
    };
    // On a keyframe the value is the authored one, whatever the curve.
    if time == left.time() {
        return timed(Segment::At(left));
    }
    if let Interpolation::Steps(steps) = left.interpolation() {
        let start = i128::from(left.time().ticks());
        let index = steps.index(
            i128::from(time.ticks()) - start,
            i128::from(right.time().ticks()) - start,
        );
        return timed(Segment::Between(left, right, steps.amount(index)));
    }
    let progress = crate::animation::interpolation_amount(left.time(), right.time(), time);
    match left.interpolation().shape(progress) {
        SegmentShape::Amount(amount) => timed(Segment::Between(left, right, amount)),
        SegmentShape::Value(curve) => NumberSegment::Curve(left, right, curve, progress),
        SegmentShape::Hold => timed(Segment::At(left)),
    }
}

fn beyond<K: Key>(keys: &[K], ticks: i128) -> NumberSegment<'_, K> {
    let at_end = ticks > 0;
    let (left, right) = if at_end {
        (&keys[keys.len() - 2], &keys[keys.len() - 1])
    } else {
        (&keys[0], &keys[1])
    };
    let length = i128::from(right.time().ticks()) - i128::from(left.time().ticks());
    #[expect(
        clippy::cast_precision_loss,
        reason = "a distance in ticks as a fraction of a segment"
    )]
    let outside = ticks as f64 / length as f64;
    let edge = if at_end { right } else { left };
    match left.interpolation() {
        Interpolation::ValueBezier(curve) => NumberSegment::Line {
            left,
            right,
            curve: *curve,
            at_end,
            outside,
        },
        timing => match timing.end_slope(at_end) {
            Some(slope) if slope != 0.0 => NumberSegment::Timed(Segment::Between(
                left,
                right,
                if at_end { 1.0 } else { 0.0 } + slope * outside,
            )),
            _ => NumberSegment::Timed(Segment::At(edge)),
        },
    }
}
