//! Keyframes rewritten so that each holds a value inside a range, for a property whose range is
//! applied after its curve.

use super::{Cubic, coordinate, eased, narrow, part, span};
use alpha2_model::{Domain, Interpolation, Keyframe};
use alpha2_time::MediaTime;

#[derive(Copy, Clone, Eq, PartialEq)]
enum Side {
    Below,
    Inside,
    Above,
}

struct Segment<'a> {
    left: &'a Keyframe<f32>,
    right: &'a Keyframe<f32>,
}

impl Segment<'_> {
    fn progress(&self, tick: i64) -> f64 {
        crate::animation::interpolation_amount(self.left.time, self.right.time, MediaTime(tick))
    }

    fn value(&self, tick: i64) -> f32 {
        let (from, to) = (self.left.value, self.right.value);
        let progress = self.progress(tick);
        match self.left.interpolation {
            Interpolation::Hold => from,
            Interpolation::Linear => eased(from, to, progress, |progress| progress),
            Interpolation::CubicBezier(curve) => {
                eased(from, to, progress, |progress| curve.apply(progress))
            }
            Interpolation::ValueBezier(curve) => narrow(curve.value(from, to, progress)),
        }
    }

    fn turns(&self) -> Vec<i64> {
        let (start, end) = (self.left.time.ticks(), self.right.time.ticks());
        let length = span(self.left.time, self.right.time);
        let mut ticks: Vec<i64> = Cubic::of(self.left, self.right)
            .into_iter()
            .flat_map(|cubic| {
                cubic
                    .turns()
                    .map(|u| coordinate(self.left.time) + cubic.progress_at(u) * length)
                    .collect::<Vec<_>>()
            })
            .map(|time| {
                #[expect(clippy::cast_possible_truncation, reason = "a time inside the segment")]
                let tick = time.floor() as i64;
                tick.clamp(start, end)
            })
            .collect();
        ticks.push(end);
        ticks.sort_unstable();
        ticks.dedup();
        ticks
    }

    fn stretches(&self, from: i64, to: i64, domain: Domain, out: &mut Vec<(i64, Side)>) {
        let first = |passed: &dyn Fn(f32) -> bool| {
            let (mut low, mut high) = (from, to + 1);
            while low < high {
                let middle = low + (high - low) / 2;
                if passed(self.value(middle)) {
                    high = middle;
                } else {
                    low = middle + 1;
                }
            }
            low
        };
        let rising = self.value(from) <= self.value(to);
        let (enters, leaves, before, after) = if rising {
            (
                first(&|value| value >= domain.min),
                first(&|value| value > domain.max),
                Side::Below,
                Side::Above,
            )
        } else {
            (
                first(&|value| value <= domain.max),
                first(&|value| value < domain.min),
                Side::Above,
                Side::Below,
            )
        };
        for (start, side) in [(from, before), (enters, Side::Inside), (leaves, after)] {
            let end = match side {
                Side::Inside => leaves,
                _ if side == before => enters,
                _ => to + 1,
            };
            if start < end && out.last().is_none_or(|(_, last)| *last != side) {
                out.push((start, side));
            }
        }
    }
}

pub(crate) fn keys_within(keys: &[Keyframe<f32>], domain: Domain) -> Vec<Keyframe<f32>> {
    let inside = |value: f32| value >= domain.min && value <= domain.max;
    let key = |tick: i64, value: f32, interpolation: Interpolation| Keyframe {
        time: MediaTime(tick),
        value: domain.clamp(value),
        interpolation,
    };
    let mut out = Vec::with_capacity(keys.len());
    for (index, left) in keys.iter().enumerate() {
        let Some(right) = keys.get(index + 1) else {
            out.push(key(
                left.time.ticks(),
                left.value,
                left.interpolation.clone(),
            ));
            break;
        };
        if matches!(left.interpolation, Interpolation::Hold)
            || (inside(left.value) && inside(right.value))
        {
            out.push(key(
                left.time.ticks(),
                left.value,
                left.interpolation.clone(),
            ));
            continue;
        }
        let segment = Segment { left, right };
        let (start, end) = (left.time.ticks(), right.time.ticks());
        let mut stretches = Vec::new();
        let mut from = start;
        for turn in segment.turns() {
            if from <= turn {
                segment.stretches(from, turn, domain, &mut stretches);
                from = turn + 1;
            }
        }
        for (position, (first, side)) in stretches.iter().enumerate() {
            let last = stretches
                .get(position + 1)
                .map_or(end, |(next, _)| next - 1);
            if *first == end {
                continue;
            }
            if *side != Side::Inside || *first == last {
                out.push(key(*first, segment.value(*first), Interpolation::Hold));
                continue;
            }
            let (_, _, interpolation) = part(
                &left.interpolation,
                left.value,
                right.value,
                segment.progress(*first),
                segment.progress(last),
            );
            out.push(key(*first, segment.value(*first), interpolation));
            if last != end {
                out.push(key(last, segment.value(last), Interpolation::Hold));
            }
        }
    }
    out
}
