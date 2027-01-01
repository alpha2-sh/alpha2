use alpha2_model::{LoopMode, TimeMap};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};

/// Frame grid that reverse playback and ping-pong backward passes mirror by: frame `k` starts
/// at `floor(k * ticks / per)`, like project frames.
///
/// Pictures mirror by project frame, so a reversed clip shows the forward clip's frames in
/// reverse order at any rate and clip bounds. Sound mirrors by tick, the closest ticks get to the
/// mixer's per-sample mirror.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) struct Mirror {
    ticks: i128,
    per: i128,
}

impl Mirror {
    /// One tick.
    pub(crate) const TICK: Self = Self { ticks: 1, per: 1 };

    /// One frame at `rate`.
    pub(crate) fn frame(rate: FrameRate) -> Self {
        Self {
            ticks: i128::from(TICKS_PER_SECOND) * i128::from(rate.denominator()),
            per: i128::from(rate.numerator()),
        }
    }

    fn start_of(self, frame: i128) -> Option<i128> {
        Some(frame.checked_mul(self.ticks)?.div_euclid(self.per))
    }

    fn frame_of(self, tick: i128) -> Option<i128> {
        Some(
            tick.checked_add(1)?
                .checked_mul(self.per)?
                .checked_sub(1)?
                .div_euclid(self.ticks),
        )
    }

    /// The forward offset in ticks shown by the mirror of `elapsed` in a window of `length` ticks
    /// from `start`.
    ///
    /// With `k0`/`k1` the first/last frames starting in the window and `k` the frame containing
    /// `start + elapsed` (clamped to `k0`), it is `start_of(k0 + k1 - k)` minus the time into `k`,
    /// relative to the window start: below 0 in the window's last frame. A window with no frame
    /// start gives 0.
    fn offset(self, start: i128, length: i128, elapsed: i128) -> Option<i128> {
        let first = self.frame_of(start.checked_sub(1)?)?.checked_add(1)?;
        let last = self.frame_of(start.checked_add(length)?.checked_sub(1)?)?;
        if first > last {
            return Some(0);
        }
        let tick = start.checked_add(elapsed)?;
        let frame = self.frame_of(tick)?;
        let (frame, into) = if frame < first {
            (first, 0)
        } else {
            (frame, tick.checked_sub(self.start_of(frame)?)?)
        };
        self.start_of(first.checked_add(last)?.checked_sub(frame)?)?
            .checked_sub(into)?
            .checked_sub(start)
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Placement<'a> {
    pub(crate) timeline: TimeRange,
    pub(crate) source: TimeRange,
    pub(crate) time_map: &'a TimeMap,
    pub(crate) reads_down_to: MediaTime,
}

impl<'a> Placement<'a> {
    pub(crate) const fn alone(
        timeline: TimeRange,
        source: TimeRange,
        time_map: &'a TimeMap,
    ) -> Self {
        Self {
            timeline,
            source,
            time_map,
            reads_down_to: source.start(),
        }
    }

    pub(crate) const fn of(clip: &'a alpha2_model::Clip) -> Self {
        Self::alone(clip.timeline_range, clip.source_range, &clip.time_map)
    }

    pub(crate) fn picture_time(&self, rate: FrameRate, time: MediaTime) -> Option<MediaTime> {
        self.source_time(Mirror::frame(rate), time)
    }

    /// The source instant shown at timeline `time`, in whole ticks.
    ///
    /// With `e = time - timeline.start`, `T` the timeline duration, `S` the
    /// source duration, and `mirror` the frames reversing mirrors by:
    ///
    /// - forward: `source.start + floor(e * S / T)`;
    /// - reverse: the forward instant at the mirrored frame less the time into the frame
    ///   ([`Mirror`]), not below [`Self::reads_down_to`];
    /// - freeze: its instant;
    /// - a repeating loop: `source.start + (e mod S)`;
    /// - a ping-pong loop: the same on even passes, mirrored on odd ones;
    /// - a curve: the tick it names ([`crate::TimeCurve::shown`]), held inside the source range.
    ///
    /// Returns `None` for an empty range or a value that does not fit in ticks.
    pub(crate) fn source_time(&self, mirror: Mirror, time: MediaTime) -> Option<MediaTime> {
        let timeline_duration = i128::from(self.timeline.duration()?.ticks());
        let source_duration = i128::from(self.source.duration()?.ticks());
        if timeline_duration == 0 || source_duration == 0 {
            return None;
        }
        let start = i128::from(self.timeline.start().ticks());
        let source_start = i128::from(self.source.start().ticks());
        let elapsed = i128::from(time.ticks()) - start;
        let scaled = |offset: i128| {
            Some(
                offset
                    .checked_mul(source_duration)?
                    .div_euclid(timeline_duration),
            )
        };
        let mapped = match self.time_map {
            TimeMap::Forward => source_start.checked_add(scaled(elapsed)?)?,
            TimeMap::Reverse => source_start
                .checked_add(scaled(mirror.offset(start, timeline_duration, elapsed)?)?)?
                .max(i128::from(self.reads_down_to.ticks())),
            TimeMap::Freeze { source_time } => return Some(*source_time),
            TimeMap::Curve { .. } => {
                let shown = crate::TimeCurve::of(self.time_map)?.shown(time.ticks())?;
                let (first, last) = (self.source.start().ticks(), self.source.end().ticks() - 1);
                return Some(MediaTime(shown.clamp(first, last)));
            }
            TimeMap::Loop { mode } => {
                let within = elapsed.rem_euclid(source_duration);
                let pass = elapsed.div_euclid(source_duration);
                let offset = match mode {
                    LoopMode::PingPong if pass.rem_euclid(2) == 1 => mirror
                        .offset(
                            start.checked_add(pass.checked_mul(source_duration)?)?,
                            source_duration,
                            within,
                        )?
                        .max(0),
                    LoopMode::Repeat | LoopMode::PingPong => within,
                };
                source_start.checked_add(offset)?
            }
        };
        i64::try_from(mapped).ok().map(MediaTime::from_ticks)
    }
}

/// The source instant a clip's picture shows at timeline `time`, mirroring by project frames at
/// `frame_rate` exactly as evaluation draws it.
///
/// `tests/golden/time-rules-corpus.json` pins this for the TypeScript port.
///
/// Returns `None` for an empty range or a value that does not fit in ticks.
#[must_use]
pub fn picture_source_time(
    timeline: TimeRange,
    source: TimeRange,
    time_map: &TimeMap,
    frame_rate: FrameRate,
    time: MediaTime,
) -> Option<MediaTime> {
    Placement::alone(timeline, source, time_map).picture_time(frame_rate, time)
}

/// Which way the shown source time moves over a [`Stretch`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Direction {
    /// To later source times, or staying.
    Rising,
    /// To earlier source times, or staying.
    Falling,
    /// One source time throughout.
    Still,
}

/// A span of a clip's timeline over which the shown source time moves one way.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Stretch {
    /// Its first tick.
    pub from: i64,
    /// One past its last tick.
    pub to: i64,
    /// Which way the shown time moves.
    pub direction: Direction,
    /// The least source tick shown in it.
    pub low: i64,
    /// The greatest source tick shown in it.
    pub high: i64,
}

/// A clip's time map with its stretches worked out, for asking where it shows source times.
///
/// Built once per clip and asked many times: every question walks the stretches and searches
/// only those whose shown times can hold the answer.
#[derive(Clone, Debug)]
pub struct ClipTimes<'a> {
    placement: Placement<'a>,
    frame_rate: FrameRate,
    stretches: Vec<Stretch>,
    shown: (i64, i64),
}

pub(crate) const MAX_STRETCHES: usize = 1 << 22;

impl<'a> ClipTimes<'a> {
    /// The stretches of a clip of the two ranges under `time_map`, with pictures mirrored by
    /// project frames at `frame_rate`. `None` for a time beyond ticks or more stretches than a
    /// valid clip has.
    #[must_use]
    pub fn new(
        timeline: TimeRange,
        source: TimeRange,
        time_map: &'a TimeMap,
        frame_rate: FrameRate,
    ) -> Option<Self> {
        Self::placed(Placement::alone(timeline, source, time_map), frame_rate)
    }

    pub(crate) fn placed(placement: Placement<'a>, frame_rate: FrameRate) -> Option<Self> {
        let mut times = Self {
            placement,
            frame_rate,
            stretches: Vec::new(),
            shown: (i64::MAX, i64::MIN),
        };
        times.stretches = times.work_out()?;
        times.shown = times
            .stretches
            .iter()
            .fold(times.shown, |(low, high), stretch| {
                (low.min(stretch.low), high.max(stretch.high))
            });
        Some(times)
    }

    /// The stretches in timeline order; together they cover the clip.
    #[must_use]
    pub fn stretches(&self) -> &[Stretch] {
        &self.stretches
    }

    pub(crate) const fn shown_ends(&self) -> (i64, i64) {
        self.shown
    }

    fn shown(&self, tick: i64) -> i64 {
        self.placement
            .picture_time(self.frame_rate, MediaTime(tick))
            .map_or(i64::MIN, MediaTime::ticks)
    }

    fn stretch(&self, from: i64, to: i64, direction: Option<Direction>) -> Stretch {
        let (first, last) = (self.shown(from), self.shown(to - 1));
        Stretch {
            from,
            to,
            direction: direction.unwrap_or(match last.cmp(&first) {
                std::cmp::Ordering::Greater => Direction::Rising,
                std::cmp::Ordering::Less => Direction::Falling,
                std::cmp::Ordering::Equal => Direction::Still,
            }),
            low: first.min(last),
            high: first.max(last),
        }
    }

    fn work_out(&self) -> Option<Vec<Stretch>> {
        let (start, end) = (
            self.placement.timeline.start().ticks(),
            self.placement.timeline.end().ticks(),
        );
        let source_length = self.placement.source.duration()?.ticks();
        if start >= end || source_length <= 0 {
            return Some(Vec::new());
        }
        match self.placement.time_map {
            TimeMap::Forward => Some(vec![self.stretch(start, end, Some(Direction::Rising))]),
            TimeMap::Reverse => Some(vec![self.stretch(start, end, Some(Direction::Falling))]),
            TimeMap::Freeze { .. } => Some(vec![self.stretch(start, end, Some(Direction::Still))]),
            TimeMap::Loop { mode } => {
                let passes = (i128::from(end) - i128::from(start) - 1) / i128::from(source_length);
                let last_end = i128::from(start) + (passes + 1) * i128::from(source_length);
                i64::try_from(last_end).ok()?;
                let passes = usize::try_from(passes + 1)
                    .ok()
                    .filter(|passes| *passes <= MAX_STRETCHES)?;
                let mut stretches = Vec::with_capacity(passes);
                let mut from = start;
                for pass in 0..passes {
                    let to = from.saturating_add(source_length).min(end);
                    let direction = if *mode == LoopMode::PingPong && pass % 2 == 1 {
                        Direction::Falling
                    } else {
                        Direction::Rising
                    };
                    stretches.push(self.stretch(from, to, Some(direction)));
                    from = to;
                }
                Some(stretches)
            }
            TimeMap::Curve { .. } => {
                let cuts = crate::TimeCurve::of(self.placement.time_map)?.cuts(
                    start,
                    end,
                    MAX_STRETCHES,
                )?;
                let mut stretches: Vec<Stretch> = Vec::with_capacity(cuts.len());
                let ends = cuts.iter().skip(1).copied().chain([end]);
                for (from, to) in cuts.iter().copied().zip(ends) {
                    let leg = self.stretch(from, to, None);
                    match stretches.last_mut() {
                        Some(previous) if continues(previous, &leg) => {
                            if previous.direction == Direction::Still {
                                previous.direction = leg.direction;
                            }
                            previous.to = leg.to;
                            previous.low = previous.low.min(leg.low);
                            previous.high = previous.high.max(leg.high);
                        }
                        _ => stretches.push(leg),
                    }
                }
                Some(stretches)
            }
        }
    }

    pub(crate) fn line_breaks(&self, (start, end): (i64, i64), most: usize) -> Option<Vec<i64>> {
        let mut breaks = Vec::new();
        for stretch in &self.stretches {
            let (from, to) = (stretch.from, stretch.to);
            if to <= start || from >= end {
                continue;
            }
            let mut found = vec![from, to - 1];
            if stretch.direction == Direction::Falling {
                let (top, bottom) = (stretch.high, stretch.low);
                found.push(first_reached(from, to, |tick| self.shown(tick) < top) - 1);
                found.push(first_reached(from, to, |tick| self.shown(tick) <= bottom));
            }
            breaks.extend(found.into_iter().filter(|tick| (start..end).contains(tick)));
            if breaks.len() > most {
                return None;
            }
        }
        breaks.sort_unstable();
        breaks.dedup();
        Some(breaks)
    }

    /// The timeline ranges at which the clip's picture shows a source time in
    /// `[range_start, range_end)`, in timeline order and disjoint. `None` for a range beyond
    /// ticks.
    #[must_use]
    pub fn timeline_ranges(
        &self,
        range_start: MediaTime,
        range_end: MediaTime,
    ) -> Option<Vec<TimeRange>> {
        if range_start >= range_end {
            return Some(Vec::new());
        }
        let (low, high) = (range_start.ticks(), range_end.ticks());
        if covers_source(
            self.placement.time_map,
            self.placement.source,
            range_start,
            range_end,
        ) {
            return Some(if self.stretches.is_empty() {
                Vec::new()
            } else {
                vec![self.placement.timeline]
            });
        }
        let mut ranges: Vec<TimeRange> = Vec::new();
        if self.shown.1 < low || self.shown.0 >= high {
            return Some(ranges);
        }
        for stretch in &self.stretches {
            if stretch.high < low || stretch.low >= high {
                continue;
            }
            let (from, to) = (stretch.from, stretch.to);
            let (first, last) = match stretch.direction {
                Direction::Rising => (
                    first_reached(from, to, |tick| self.shown(tick) >= low),
                    first_reached(from, to, |tick| self.shown(tick) >= high),
                ),
                Direction::Falling => (
                    first_reached(from, to, |tick| self.shown(tick) < high),
                    first_reached(from, to, |tick| self.shown(tick) < low),
                ),
                Direction::Still => (from, to),
            };
            if first < last {
                let range = TimeRange::new(MediaTime(first), MediaTime(last)).ok()?;
                match ranges.last_mut() {
                    Some(previous) if previous.end() == range.start() => {
                        *previous = TimeRange::new(previous.start(), range.end()).ok()?;
                    }
                    _ => ranges.push(range),
                }
            }
        }
        Some(ranges)
    }

    /// The timeline times at which the clip's picture reaches source time `instant`: per
    /// stretch that passes it, the first tick at which the shown time has reached it in that
    /// stretch's direction. A still stretch passes nothing.
    #[must_use]
    pub fn timeline_times(&self, instant: MediaTime) -> Vec<MediaTime> {
        let at = instant.ticks();
        let mut times = Vec::new();
        if self.shown.1 < at || self.shown.0 > at {
            return times;
        }
        for stretch in &self.stretches {
            if stretch.high < at || stretch.low > at {
                continue;
            }
            let (from, to) = (stretch.from, stretch.to);
            let found = match stretch.direction {
                Direction::Rising => first_reached(from, to, |tick| self.shown(tick) >= at),
                Direction::Falling => first_reached(from, to, |tick| self.shown(tick) <= at),
                Direction::Still => to,
            };
            if found < to {
                times.push(MediaTime(found));
            }
        }
        times
    }
}

fn continues(previous: &Stretch, leg: &Stretch) -> bool {
    use Direction::{Falling, Rising, Still};
    match (previous.direction, leg.direction) {
        (Rising, Rising) => previous.high <= leg.low,
        (Falling, Falling) => previous.low >= leg.high,
        (Still | Rising, Still) | (Still, Rising) => previous.high == leg.low,
        (Falling, Still) | (Still, Falling) => previous.low == leg.high,
        (Rising, Falling) | (Falling, Rising) => false,
    }
}

/// The first tick in `from..to` at which `reached` holds, for a `reached` that never stops
/// holding once it does; `to` when it never holds.
pub(crate) fn first_reached(from: i64, to: i64, reached: impl Fn(i64) -> bool) -> i64 {
    let (mut low, mut high) = (from, to);
    while low < high {
        let middle = low + (high - low) / 2;
        if reached(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// The timeline ranges of a clip at which its picture shows a source time in
/// `[range_start, range_end)`, the full preimage of [`picture_source_time`].
///
/// Forward and stretched clips give one range, reversed clips one mirrored range, loops one per
/// pass that reaches the interval, a freeze the whole clip when its instant lies inside the
/// interval, and a curve one per stretch that reaches it. Ranges are in timeline order and
/// disjoint. `None` for a time beyond ticks. [`ClipTimes`] answers many of these for one clip.
#[must_use]
pub fn source_range_to_timeline(
    timeline: TimeRange,
    source: TimeRange,
    time_map: &TimeMap,
    frame_rate: FrameRate,
    range_start: MediaTime,
    range_end: MediaTime,
) -> Option<Vec<TimeRange>> {
    if range_start >= range_end {
        return Some(Vec::new());
    }
    if covers_source(time_map, source, range_start, range_end) {
        return Some(if timeline.is_empty() || source.is_empty() {
            Vec::new()
        } else {
            vec![timeline]
        });
    }
    ClipTimes::new(timeline, source, time_map, frame_rate)?.timeline_ranges(range_start, range_end)
}

fn covers_source(time_map: &TimeMap, source: TimeRange, start: MediaTime, end: MediaTime) -> bool {
    !matches!(time_map, TimeMap::Freeze { .. }) && start <= source.start() && end >= source.end()
}

/// The timeline times at which a clip's picture reaches source time `instant`: per stretch over
/// which the shown time moves one way, the first tick at which it has reached `instant` in that
/// stretch's direction, if the stretch passes it. A freeze passes nothing.
#[must_use]
pub fn source_instant_to_timeline(
    timeline: TimeRange,
    source: TimeRange,
    time_map: &TimeMap,
    frame_rate: FrameRate,
    instant: MediaTime,
) -> Option<Vec<MediaTime>> {
    Some(ClipTimes::new(timeline, source, time_map, frame_rate)?.timeline_times(instant))
}
