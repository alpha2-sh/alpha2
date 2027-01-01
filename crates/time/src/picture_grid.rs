//! Where a video stream's pictures start when its container rounds their timestamps.

use crate::frame_rate::FrameRate;
use crate::media_time::{
    MediaTime, TICKS_PER_SECOND, presentation_slack, rounding_quantum, whole_periods,
};

/// Frame starts of a stream whose container rounds its picture times, inferred from its first
/// presentation timestamps ([`picture_grid`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictureGrid {
    rate: FrameRate,
    phase: MediaTime,
    half_unit: MediaTime,
    lead: MediaTime,
    reach: MediaTime,
}

const PLACED_SLACK: MediaTime = MediaTime(2);

impl PictureGrid {
    /// The time of a picture whose stored time is `time`: its frame start when one is within
    /// half a rounding unit, otherwise the earliest time the rounding allows.
    #[must_use]
    pub fn place(&self, time: MediaTime) -> MediaTime {
        let center = time.0.saturating_add(self.lead.0);
        self.nearest_line(center)
            .filter(|line| line.abs_diff(center) <= self.reach.0.unsigned_abs())
            .map_or(
                MediaTime(center.saturating_sub(self.half_unit.0).saturating_add(1)),
                MediaTime,
            )
    }

    fn nearest_line(&self, center: i64) -> Option<i64> {
        let from_phase = MediaTime(center.checked_sub(self.phase.0)?);
        let before = self.rate.frame_at_or_before(from_phase)?;
        [before, before.checked_add(1)?]
            .into_iter()
            .filter_map(|frame| self.phase.0.checked_add(self.rate.frame_start(frame)?.0))
            .min_by_key(|line| line.abs_diff(center))
    }

    /// When the last picture of the stream, stored from `start` to `end`, stops being shown: one
    /// frame after [`Self::place`] puts it. An `end` that rounding does not explain stays, so a
    /// picture that is held longer, or cut, keeps its length; one not after `start` states none.
    #[must_use]
    pub fn last_end(&self, start: MediaTime, end: MediaTime) -> MediaTime {
        let shown = self.place(start);
        let Some(period_end) = self.next_start(shown) else {
            return end;
        };
        let explained = 3 * self.half_unit.0 + PLACED_SLACK.0;
        if end > start && end.0.abs_diff(period_end.0) > explained.unsigned_abs() {
            return end;
        }
        period_end
    }

    fn next_start(&self, shown: MediaTime) -> Option<MediaTime> {
        let from_phase = MediaTime(shown.0.checked_sub(self.phase.0)?);
        let frame = self.rate.frame_at_or_before(from_phase)?;
        let length = (self.rate.frame_start(frame.checked_add(1)?)?.0)
            .checked_sub(self.rate.frame_start(frame)?.0)?;
        shown.0.checked_add(length).map(MediaTime)
    }

    /// The frame rate the timestamps show.
    #[must_use]
    pub const fn rate(&self) -> FrameRate {
        self.rate
    }

    /// The start of one frame; the others are whole frames away.
    #[must_use]
    pub const fn phase(&self) -> MediaTime {
        self.phase
    }

    /// How much later than a source time a placed time may be and still be the picture shown
    /// there, in place of [`crate::presentation_slack`].
    #[must_use]
    pub const fn slack(&self) -> MediaTime {
        PLACED_SLACK
    }

    /// Half the rounding unit, rounded up to a tick.
    #[must_use]
    pub const fn half_unit(&self) -> MediaTime {
        self.half_unit
    }

    /// What [`Self::place`] adds to a stored time first: half a unit for a stream that rounds
    /// down, otherwise zero.
    #[must_use]
    pub const fn lead(&self) -> MediaTime {
        self.lead
    }

    /// Farthest a stored time plus [`Self::lead`] can be from its frame start. No stored time is
    /// later than its placed time by more than this.
    #[must_use]
    pub const fn reach(&self) -> MediaTime {
        self.reach
    }
}

/// How the picture times of a video stream are read, from its first timestamps: placed on its
/// [`PictureGrid`] when they show one, else as stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictureClock {
    grid: Option<PictureGrid>,
    slack: MediaTime,
}

impl PictureClock {
    /// The clock of a stream whose first presentation timestamps are `times` (any order, in
    /// `num / den` second units).
    #[must_use]
    pub fn of(times: &[i64], num: i64, den: i64) -> Self {
        let grid = picture_grid(times, num, den);
        let slack = grid.map_or_else(
            || presentation_slack(num, den, rounding_quantum(times)),
            |grid| grid.slack(),
        );
        Self { grid, slack }
    }

    /// The grid the timestamps show.
    #[must_use]
    pub const fn grid(&self) -> Option<&PictureGrid> {
        self.grid.as_ref()
    }

    /// When a picture stored at `time` is shown.
    #[must_use]
    pub fn place(&self, time: MediaTime) -> MediaTime {
        self.grid.map_or(time, |grid| grid.place(time))
    }

    /// When the last picture of the stream, stored from `start` to `end`, stops being shown
    /// ([`PictureGrid::last_end`]).
    #[must_use]
    pub fn last_end(&self, start: MediaTime, end: MediaTime) -> MediaTime {
        self.grid.map_or(end, |grid| grid.last_end(start, end))
    }

    /// How much later than a source time [`Self::place`] may put a picture and it still be the one
    /// shown there.
    #[must_use]
    pub const fn slack(&self) -> MediaTime {
        self.slack
    }

    /// The latest stored time of a picture shown at or before `time`. A picture stored at or before
    /// it can still be shown later than `time`.
    #[must_use]
    pub fn stored_until(&self, time: MediaTime) -> MediaTime {
        let reach = self.grid.map_or(0, |grid| grid.reach.0);
        MediaTime(time.0.saturating_add(reach))
    }
}

struct RoundedTimestamps {
    times: Vec<i64>,
    num: i128,
    den: i128,
    unit: i128,
    time_base_error_ticks: i64,
}

const MILLISECONDS_PER_SECOND: i128 = 1_000;

const UNITS_PER_MILLISECOND_AT_LEAST: i128 = 4;

fn rounded(sorted: Vec<i64>, num: i128, den: i128) -> Option<RoundedTimestamps> {
    let unit = i128::from(rounding_quantum(&sorted));
    if unit > 0 {
        return Some(RoundedTimestamps {
            times: sorted,
            num,
            den,
            unit,
            time_base_error_ticks: 0,
        });
    }
    let milli = MILLISECONDS_PER_SECOND.checked_mul(num)?;
    if milli.checked_mul(UNITS_PER_MILLISECOND_AT_LEAST)? > den {
        return None;
    }
    let times = sorted
        .iter()
        .map(|&time| {
            let scaled = i128::from(time).checked_mul(milli)?;
            let whole = (2 * scaled + den).div_euclid(2 * den);
            let error = (scaled - whole.checked_mul(den)?).abs();
            (2 * error <= milli)
                .then(|| i64::try_from(whole).ok())
                .flatten()
        })
        .collect::<Option<Vec<_>>>()?;
    let unit = i128::from(rounding_quantum(&times));
    let ticks_per_unit = i128::from(TICKS_PER_SECOND).checked_mul(num)?;
    (unit > 0).then_some(RoundedTimestamps {
        times,
        num: 1,
        den: MILLISECONDS_PER_SECOND,
        unit,
        time_base_error_ticks: i64::try_from((ticks_per_unit + 2 * den - 1).div_euclid(2 * den))
            .ok()?,
    })
}

fn is_variable(times: &[i64]) -> bool {
    let intervals = times
        .windows(2)
        .map(|pair| i128::from(pair[1]) - i128::from(pair[0]))
        .collect::<Vec<_>>();
    let mut sorted = intervals.clone();
    sorted.sort_unstable();
    let median = sorted[sorted.len() / 2];
    let unusual = intervals
        .iter()
        .filter(|&&interval| (interval - median).abs() * 4 > median)
        .count();
    unusual * 4 > intervals.len()
}

const MAX_RATE_CANDIDATES: i128 = 1_000;

/// The frame grid shown by a video stream's first presentation timestamps (any order, in
/// `num / den` second units), or `None`.
///
/// The rounding unit is [`rounding_quantum`], or one millisecond when every timestamp is a whole
/// one within the time base. Candidate rates are `n` and `n * 1000 / 1001` frames per second; one
/// fits when a single phase places every timestamp within half a unit of a frame start, and the
/// one with the most room wins. The grid passes through time zero when that fits, rounded to the
/// nearest unit or down to one, else as near the first timestamp as the others allow.
///
/// Returns `None` when the timestamps show no rounding of more than a tick either way, when the
/// rate is variable or none of the candidates, or when an argument is not positive.
#[must_use]
pub fn picture_grid(times: &[i64], num: i64, den: i64) -> Option<PictureGrid> {
    if num <= 0 || den <= 0 {
        return None;
    }
    let mut sorted = times.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let stream = rounded(sorted, i128::from(num), i128::from(den))?;
    let half_unit = i64::try_from(
        i128::from(TICKS_PER_SECOND / 2)
            .checked_mul(stream.num)?
            .checked_mul(stream.unit)?
            .checked_add(stream.den - 1)?
            .div_euclid(stream.den),
    )
    .ok()?;
    if half_unit <= 1 || is_variable(&stream.times) {
        return None;
    }
    let (rate, window) = best_rate(&stream)?;
    let (phase, rounds_down) = window.phase_and_rounds_down()?;
    Some(PictureGrid {
        rate,
        phase,
        half_unit: MediaTime(half_unit),
        lead: MediaTime(if rounds_down { half_unit } else { 0 }),
        reach: MediaTime(
            half_unit
                .checked_add(PLACED_SLACK.0)?
                .checked_add(stream.time_base_error_ticks)?,
        ),
    })
}

fn best_rate(stream: &RoundedTimestamps) -> Option<(FrameRate, PhaseWindow)> {
    let (&first, &last) = (stream.times.first()?, stream.times.last()?);
    let span = i128::from(last) - i128::from(first);
    let frames = whole_periods(&stream.times, stream.unit)?;
    let frames = frames.last()?.checked_mul(stream.den)?;
    let slowest = frames.div_euclid(span.checked_add(stream.unit)?.checked_mul(stream.num)?);
    let fastest = frames
        .checked_mul(1_001)?
        .div_euclid(
            (span - stream.unit)
                .checked_mul(stream.num)?
                .checked_mul(1_000)?,
        )
        .checked_add(1)?;
    if fastest - slowest >= MAX_RATE_CANDIDATES {
        return None;
    }
    let mut best: Option<(FrameRate, PhaseWindow)> = None;
    for whole in slowest.max(1)..=fastest {
        let whole = u32::try_from(whole).ok()?;
        for (numerator, denominator) in [(Some(whole), 1), (whole.checked_mul(1_000), 1_001)] {
            let Some(rate) = numerator.and_then(|num| FrameRate::new(num, denominator).ok()) else {
                continue;
            };
            let Some(window) = PhaseWindow::of(stream, rate) else {
                continue;
            };
            if best
                .as_ref()
                .is_none_or(|(_, best)| window.is_wider_than(best))
            {
                best = Some((rate, window));
            }
        }
    }
    best
}

struct PhaseWindow {
    first: i128,
    low: i128,
    high: i128,
    half_unit: i128,
    period: i128,
    scale: i128,
}

impl PhaseWindow {
    fn of(stream: &RoundedTimestamps, rate: FrameRate) -> Option<Self> {
        let (rate_num, rate_den) = (i128::from(rate.numerator()), i128::from(rate.denominator()));
        let unit = stream.num.checked_mul(rate_num)?;
        let period = stream.den.checked_mul(rate_den)?;
        let half_unit = stream.unit.checked_mul(unit)?;
        let origin = i128::from(stream.times[0]);
        let (mut low, mut high) = (i128::MIN, i128::MAX);
        for &time in &stream.times {
            let time = (i128::from(time) - origin).checked_mul(unit)?;
            let frame = time
                .checked_mul(2)?
                .checked_add(period)?
                .div_euclid(2 * period);
            let offset = (time - frame.checked_mul(period)?).checked_mul(2)?;
            low = low.max(offset.checked_sub(half_unit)?);
            high = high.min(offset.checked_add(half_unit)?);
        }
        let first = origin.checked_mul(unit)?.checked_mul(2)?;
        (low <= high).then_some(Self {
            first,
            low: first.checked_add(low)?,
            high: first.checked_add(high)?,
            half_unit,
            period: 2 * period,
            scale: stream.den.checked_mul(2)?.checked_mul(rate_num)?,
        })
    }

    fn is_wider_than(&self, other: &Self) -> bool {
        let (ours, theirs) = (self.high - self.low, other.high - other.low);
        match (
            ours.checked_mul(other.scale),
            theirs.checked_mul(self.scale),
        ) {
            (Some(ours), Some(theirs)) => ours > theirs,
            _ => false,
        }
    }

    fn phase_and_rounds_down(&self) -> Option<(MediaTime, bool)> {
        let holds_a_frame_start =
            |low: i128, high: i128| high.div_euclid(self.period) * self.period >= low;
        if holds_a_frame_start(self.low, self.high) {
            return Some((MediaTime::ZERO, false));
        }
        if holds_a_frame_start(
            self.low.checked_add(self.half_unit)?,
            self.high.checked_add(self.half_unit)?,
        ) {
            return Some((MediaTime::ZERO, true));
        }
        let ticks = self
            .first
            .clamp(self.low, self.high)
            .checked_mul(i128::from(TICKS_PER_SECOND))?;
        let nearest = (2 * ticks + self.scale).div_euclid(2 * self.scale);
        Some((MediaTime(i64::try_from(nearest).ok()?), false))
    }
}

#[cfg(test)]
mod tests {
    use super::{PictureClock, PictureGrid, picture_grid};
    use crate::{FrameRate, MediaTime, TICKS_PER_SECOND};

    const RATES: [(u32, u32); 8] = [
        (30, 1),
        (30_000, 1_001),
        (24_000, 1_001),
        (60_000, 1_001),
        (60, 1),
        (24, 1),
        (48, 1),
        (120, 1),
    ];
    const SCANNED: i64 = 64;
    const LATER: i64 = 3_000;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Rounding {
        Nearest,
        Down,
    }

    fn stored(rate: FrameRate, phase_us: i64, frame: i64, base: i64, rounding: Rounding) -> i64 {
        let (num, den) = (i128::from(rate.numerator()), i128::from(rate.denominator()));
        let scale = 1_000_000 * num;
        let time =
            (i128::from(phase_us) * num + i128::from(frame) * den * 1_000_000) * i128::from(base);
        i64::try_from(match rounding {
            Rounding::Nearest => (2 * time + scale).div_euclid(2 * scale),
            Rounding::Down => time.div_euclid(scale),
        })
        .expect("a time")
    }

    fn grid_of(rate: FrameRate, phase_us: i64, rounding: Rounding) -> Option<PictureGrid> {
        let times = (0..SCANNED)
            .map(|frame| stored(rate, phase_us, frame, 1_000, rounding))
            .collect::<Vec<_>>();
        picture_grid(&times, 1, 1_000)
    }

    #[test]
    fn rounded_times_give_their_rate_and_every_later_frame_its_start() {
        for (num, den) in RATES {
            let rate = FrameRate::new(num, den).expect("rate");
            for phase_us in [0, 7_000, 123_457] {
                for rounding in [Rounding::Nearest, Rounding::Down] {
                    let case = format!("{num}/{den} from {phase_us} us, {rounding:?}");
                    let grid = grid_of(rate, phase_us, rounding).expect(&case);
                    assert_eq!(grid.rate(), rate, "{case}");
                    let allowed = match (phase_us, rounding) {
                        (0, _) | (7_000, Rounding::Nearest) => 1,
                        (_, Rounding::Nearest) => 60,
                        (_, Rounding::Down) => 121,
                    };
                    let first =
                        grid.place(MediaTime(stored(rate, phase_us, 0, 1_000, rounding) * 120));
                    for frame in 0..LATER {
                        let exact = MediaTime(
                            rate.frame_start(frame).expect("start").0 + phase_us * 12 / 100,
                        );
                        let time = stored(rate, phase_us, frame, 1_000, rounding) * 120;
                        let placed = grid.place(MediaTime(time));
                        assert!(
                            placed.0.abs_diff(exact.0) <= allowed,
                            "{case}, frame {frame}: {} for {}",
                            placed.0,
                            exact.0
                        );
                        let from_first = placed.0 - first.0 - rate.frame_start(frame).unwrap().0;
                        assert!(from_first.abs() <= 1, "{case}, frame {frame}: {from_first}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_coarse_time_base_and_milliseconds_in_a_finer_one_give_the_grid_too() {
        let rate = FrameRate::new(30_000, 1_001).expect("rate");
        let in_600 = (0..SCANNED)
            .map(|frame| stored(rate, 0, frame, 600, Rounding::Nearest))
            .collect::<Vec<_>>();
        let grid = picture_grid(&in_600, 1, 600).expect("1/600");
        assert_eq!((grid.rate(), grid.half_unit().0), (rate, 100));
        for (base, reach) in [(16_000, 62), (57_600, 64), (90_000, 62)] {
            let times = (0..LATER)
                .map(|frame| {
                    let ms = stored(rate, 0, frame, 1_000, Rounding::Nearest);
                    (2 * ms * base + 1_000) / 2_000
                })
                .collect::<Vec<_>>();
            let scanned = &times[..usize::try_from(SCANNED).expect("count")];
            let grid = picture_grid(scanned, 1, base).expect("copied milliseconds");
            assert_eq!((grid.rate(), grid.reach().0), (rate, reach), "1/{base}");
            for (frame, time) in (0..).zip(&times) {
                let placed = grid.place(MediaTime(time * TICKS_PER_SECOND / base));
                assert_eq!(Some(placed), rate.frame_start(frame), "1/{base} {frame}");
            }
        }
    }

    #[test]
    fn a_picture_shown_by_a_time_is_stored_by_the_time_the_clock_names() {
        let ntsc = FrameRate::new(30_000, 1_001).expect("rate");
        for rounding in [Rounding::Nearest, Rounding::Down] {
            let times = (0..LATER)
                .map(|frame| stored(ntsc, 0, frame, 1_000, rounding))
                .collect::<Vec<_>>();
            let clock = PictureClock::of(&times[..64], 1, 1_000);
            assert!(clock.grid().is_some());
            for &time in &times {
                let time = MediaTime(time * 120);
                assert!(time <= clock.stored_until(clock.place(time)), "{time:?}");
            }
        }
        let exact = (0..SCANNED).map(|frame| frame * 3_000).collect::<Vec<_>>();
        let clock = PictureClock::of(&exact, 1, 90_000);
        assert_eq!((clock.grid(), clock.slack()), (None, MediaTime(2)));
        assert_eq!(clock.place(MediaTime(4_001)), MediaTime(4_001));
        assert_eq!(clock.stored_until(MediaTime(4_001)), MediaTime(4_001));
    }

    #[test]
    fn a_stream_without_a_rounded_constant_rate_has_no_grid() {
        let times = |rate: FrameRate, base: i64| {
            (0..SCANNED)
                .map(|frame| stored(rate, 0, frame, base, Rounding::Nearest))
                .collect::<Vec<_>>()
        };
        let rate = |num, den| FrameRate::new(num, den).expect("rate");
        assert_eq!(picture_grid(&times(rate(25, 1), 1_000), 1, 1_000), None);
        assert_eq!(picture_grid(&times(rate(50, 1), 1_000), 1, 1_000), None);
        assert_eq!(picture_grid(&times(rate(25, 1), 90_000), 1, 90_000), None);
        assert_eq!(picture_grid(&times(rate(30, 1), 600), 1, 600), None);
        assert_eq!(
            picture_grid(&times(rate(2_398, 100), 1_000), 1, 1_000),
            None
        );
        assert_eq!(
            picture_grid(&times(rate(24_000, 1_001), 90_000), 1, 90_000),
            None
        );
        let sixty_then_thirty_then_sixty_fps = (0..60)
            .map(|index| match index {
                0..=20 => index,
                21..=40 => 20 + (index - 20) * 2,
                _ => index + 20,
            })
            .map(|line| stored(rate(60, 1), 0, line, 1_000, Rounding::Nearest))
            .collect::<Vec<_>>();
        assert!(crate::rounding_quantum(&sixty_then_thirty_then_sixty_fps) > 0);
        assert_eq!(
            picture_grid(&sixty_then_thirty_then_sixty_fps, 1, 1_000),
            None
        );
        for few in [&[][..], &[0], &[0, 33]] {
            assert_eq!(picture_grid(few, 1, 1_000), None);
        }
        assert_eq!(picture_grid(&[0, 33, 67], 0, 1_000), None);
        assert_eq!(picture_grid(&[0, 33, 67], 1, 0), None);
        assert_eq!(picture_grid(&[i64::MIN, 0, i64::MAX], i64::MAX, 1), None);
    }

    #[test]
    fn pictures_left_out_keep_the_grid_and_a_time_off_it_keeps_its_order() {
        let rate = FrameRate::new(30, 1).expect("rate");
        let times = (0..SCANNED)
            .filter(|frame| frame % 9 != 4)
            .map(|frame| stored(rate, 0, frame, 1_000, Rounding::Nearest))
            .collect::<Vec<_>>();
        let grid = picture_grid(&times, 1, 1_000).expect("a grid");
        assert_eq!((grid.rate(), grid.phase()), (rate, MediaTime::ZERO));
        assert_eq!(grid.place(MediaTime(33 * 120)), MediaTime(4_000));
        assert_eq!(grid.place(MediaTime(40 * 120)), MediaTime(4_741));
        for rounding in [Rounding::Nearest, Rounding::Down] {
            let grid = grid_of(rate, 0, rounding).expect("a grid");
            let placed = (-200..200)
                .map(|ms| (ms * 120, grid.place(MediaTime(ms * 120)).0))
                .collect::<Vec<_>>();
            assert!(placed.windows(2).all(|pair| pair[0].1 <= pair[1].1));
            for (time, placed) in placed {
                assert!(time - placed <= grid.reach().0, "{time} {placed}");
            }
        }
    }
}
