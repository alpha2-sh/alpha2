//! The timeline ranges an edit removes, and where the kept times move.

use alpha2_time::TimeRange;

type Ticks = (i64, i64);

#[derive(Clone, Debug, Default)]
pub(super) struct Removal {
    ranges: Vec<Ticks>,
    removed_before: Vec<i64>,
}

impl Removal {
    pub(super) fn new(mut ranges: Vec<Ticks>) -> Self {
        ranges.retain(|(start, end)| start < end);
        ranges.sort_unstable();
        let mut merged: Vec<Ticks> = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        let removed_before = merged
            .iter()
            .scan(0, |removed, (from, to)| {
                let before = *removed;
                *removed += to - from;
                Some(before)
            })
            .collect();
        Self {
            ranges: merged,
            removed_before,
        }
    }

    pub(super) fn ranges(&self) -> &[Ticks] {
        &self.ranges
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub(super) fn crossing(&self, start: i64, end: i64) -> &[Ticks] {
        let first = self.ranges.partition_point(|(_, to)| *to <= start);
        let count = self.ranges[first..].partition_point(|(from, _)| *from < end);
        &self.ranges[first..first + count]
    }

    pub(super) fn removes_between(&self, tick: i64, next: i64) -> bool {
        let after = self.ranges.partition_point(|(from, _)| *from <= tick);
        self.ranges.get(after).is_some_and(|(_, to)| *to <= next)
    }

    pub(super) fn shift_of(&self, tick: i64) -> i64 {
        let begun = self.ranges.partition_point(|(from, _)| *from < tick);
        begun.checked_sub(1).map_or(0, |last| {
            let (from, to) = self.ranges[last];
            self.removed_before[last] + to.min(tick) - from
        })
    }

    pub(super) fn new_time(&self, tick: i64) -> Option<i64> {
        let begun = self.ranges.partition_point(|(from, _)| *from <= tick);
        let removed = begun
            .checked_sub(1)
            .is_some_and(|last| tick < self.ranges[last].1);
        (!removed).then(|| tick - self.shift_of(tick))
    }

    pub(super) fn kept_windows(&self, range: TimeRange) -> Vec<Ticks> {
        self.kept_windows_ticks(range.start().ticks(), range.end().ticks())
    }

    pub(super) fn kept_windows_ticks(&self, start: i64, end: i64) -> Vec<Ticks> {
        let mut windows = Vec::new();
        let mut cursor = start;
        for (from, to) in self.crossing(start, end) {
            if *from > cursor {
                windows.push((cursor, *from));
            }
            cursor = *to;
        }
        if cursor < end {
            windows.push((cursor, end));
        }
        windows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_question_answers_as_a_walk_over_the_ranges_does() {
        let removal = Removal::new(vec![(12, 14), (3, 5), (5, 6), (9, 9), (20, 25), (13, 16)]);
        assert_eq!(removal.ranges(), [(3, 6), (12, 16), (20, 25)]);
        let removed = |tick: i64| {
            (3..6).contains(&tick) || (12..16).contains(&tick) || (20..25).contains(&tick)
        };
        for tick in -2..30 {
            let before =
                i64::try_from((0..tick).filter(|tick| removed(*tick)).count()).expect("few");
            assert_eq!(removal.shift_of(tick), before, "shift of {tick}");
            assert_eq!(
                removal.new_time(tick),
                (!removed(tick)).then_some(tick - before),
                "new time of {tick}"
            );
            for end in tick..30 {
                let kept = (tick..end)
                    .filter(|tick| !removed(*tick))
                    .collect::<Vec<_>>();
                let windows = removal.kept_windows_ticks(tick, end);
                assert!(windows.windows(2).all(|pair| pair[0].1 < pair[1].0));
                assert_eq!(
                    windows
                        .iter()
                        .flat_map(|(from, to)| *from..*to)
                        .collect::<Vec<_>>(),
                    kept,
                    "windows of {tick}..{end}"
                );
                assert_eq!(
                    removal.crossing(tick, end).is_empty(),
                    !removal
                        .ranges()
                        .iter()
                        .any(|(from, to)| *from < end && tick < *to),
                    "ranges crossing {tick}..{end}"
                );
                assert_eq!(
                    removal.removes_between(tick, end),
                    removal
                        .ranges()
                        .iter()
                        .any(|(from, to)| tick < *from && *to <= end),
                    "a range between {tick} and {end}"
                );
            }
        }
    }
}
