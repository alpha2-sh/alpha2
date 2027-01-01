//! Where an audio stream's frames start when its container rounds their timestamps.

use crate::media_time::{MediaTime, TICKS_PER_SECOND, gcd, rounding_quantum};

/// Frame start samples of an audio stream, every `period` samples from `anchor`, inferred from
/// its first packet timestamps ([`audio_frame_grid`]).
///
/// Containers that round timestamps (Matroska and `WebM` to the millisecond) place a frame up to
/// half a unit (24 samples at 48 kHz) off its true start, and a seek and a straight decode are off
/// by different amounts. For fixed-length frames (AAC's 1024 samples, Opus's 20 ms) the first
/// timestamps together locate the grid far more precisely, so snapping to it makes a seek give
/// the same samples as a straight decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFrameGrid {
    /// A source sample at which a frame starts.
    pub anchor: i64,
    /// Samples per frame.
    pub period: i64,
    /// Farthest a frame timestamp, in samples, can be from its true start: half the rounding
    /// unit plus half a sample, rounded.
    pub start_tolerance: i64,
    /// Farthest the end of a trimmed frame (shorter than `period`, as after Opus pre-skip) can
    /// be from the grid. The trim is rounded again, so this is a full unit plus a sample.
    pub trimmed_tolerance: i64,
}

impl AudioFrameGrid {
    /// Start of a `frames`-sample frame whose timestamp says `at`: snapped to the grid when
    /// within tolerance, otherwise `at`.
    ///
    /// A frame shorter than [`Self::period`] is first tried as a trimmed frame ending on the grid.
    #[must_use]
    pub fn place(&self, at: i64, frames: i64) -> i64 {
        if (1..self.period).contains(&frames) {
            let end = at.saturating_add(frames);
            let shift = self.shift_onto(end);
            if shift.abs() <= self.trimmed_tolerance {
                return at.saturating_add(shift);
            }
        }
        let shift = self.shift_onto(at);
        if shift.abs() <= self.start_tolerance {
            return at.saturating_add(shift);
        }
        at
    }

    fn shift_onto(&self, position: i64) -> i64 {
        let offset =
            (i128::from(position) - i128::from(self.anchor)).rem_euclid(i128::from(self.period));
        let shift = if offset * 2 <= i128::from(self.period) {
            -offset
        } else {
            i128::from(self.period) - offset
        };
        i64::try_from(shift).unwrap_or(0)
    }
}

/// Most whole-sample periods [`audio_frame_grid`] tries: enough for a rounding unit of about 4,000
/// samples, far past any real stream's.
const MAX_GRID_CANDIDATES: i128 = 4_096;

fn is_rounding_unit(quantum: i64, num: i64, den: i128) -> Option<bool> {
    let over = i128::from(quantum.saturating_sub(1))
        .checked_mul(i128::from(num))?
        .checked_mul(1_000)?;
    Some(over <= den)
}

/// The frame grid shown by an audio stream's first packet timestamps (any order, in `num / den`
/// second units) at `sample_rate`, or `None`.
///
/// The rounding unit is [`rounding_quantum`], or one time-base unit when none shows. Every
/// timestamp must lie within half a unit of the grid. Among whole-sample periods that fit, the one
/// with the most slack wins (shortest on ties), and the anchor is the middle of its feasible range.
///
/// Returns `None` when half a unit is under a sample (timestamps are already exact), when the unit is
/// longer than a millisecond plus one time-base unit (uneven packets at exact times), when fewer
/// than three distinct timestamps are given or none fits (variable frame sizes, a missing packet),
/// when no period exceeds twice the trimmed tolerance, when an argument is not positive, when the
/// timestamps allow 4,096 periods or more, or when the arithmetic overflows.
#[must_use]
pub fn audio_frame_grid(
    timestamps: &[i64],
    num: i64,
    den: i64,
    sample_rate: u32,
) -> Option<AudioFrameGrid> {
    if num <= 0 || den <= 0 || sample_rate == 0 {
        return None;
    }
    let mut sorted = timestamps.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let (&first, &last) = (sorted.first()?, sorted.last()?);
    let count = i128::try_from(sorted.len()).ok()?;
    if count < 3 {
        return None;
    }
    let den = i128::from(den);
    let quantum = rounding_quantum(&sorted).max(1);
    if !is_rounding_unit(quantum, num, den)? {
        return None;
    }
    // Samples per time-base unit, times `den`.
    let unit = i128::from(num) * i128::from(sample_rate);
    // Rounding unit in samples, times `den`.
    let rounding = unit.checked_mul(i128::from(quantum))?;
    if rounding < 2 * den {
        return None;
    }
    // Twice the trimmed tolerance must stay under the period for a timestamp to name one frame.
    let trimmed_tolerance = rounding.checked_add(den)?.div_euclid(den);
    // The span is off by up to a unit at either end, which bounds the candidate periods.
    let span = (i128::from(last) - i128::from(first)).checked_mul(unit)?;
    let step = den.checked_mul(count - 1)?;
    let shortest = span
        .checked_sub(rounding)?
        .div_euclid(step)
        .max(trimmed_tolerance.checked_mul(2)?.checked_add(1)?);
    let longest = span
        .checked_add(rounding)?
        .div_euclid(step)
        .checked_add(1)?;
    if longest.checked_sub(shortest)? >= MAX_GRID_CANDIDATES {
        return None;
    }
    let mut best: Option<(i128, i128, i128)> = None;
    for period in shortest..=longest {
        if let Fit::Window(low, high) = fit(&sorted, unit, rounding, den, period)?
            && best.is_none_or(|(_, best_low, best_high)| high - low > best_high - best_low)
        {
            best = Some((period, low, high));
        }
    }
    let (period, low, high) = best?;
    let anchor = low
        .checked_add(high)?
        .checked_add(2 * den)?
        .div_euclid(4 * den);
    Some(AudioFrameGrid {
        anchor: i64::try_from(anchor).ok()?,
        period: i64::try_from(period).ok()?,
        start_tolerance: i64::try_from((rounding + 2 * den).div_euclid(2 * den)).ok()?,
        trimmed_tolerance: i64::try_from(trimmed_tolerance).ok()?,
    })
}

const ROUNDED_REACH: MediaTime = MediaTime::from_ticks(2 * TICKS_PER_SECOND);

/// The length of the stretches of a stream's time whose packets place their sound together, when
/// its times are [`AudioTimes::Uneven`].
pub const AUDIO_STRETCH: MediaTime = MediaTime::from_ticks(2 * TICKS_PER_SECOND);

/// What the packet times of an audio stream say about where its samples are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioTimes {
    /// The times are used as they are: exact to the sample, or showing no rule.
    Exact,
    /// Rounded times of packets that start on a grid. A decode from the first packet puts every
    /// sample `early_by` samples before it.
    Grid {
        /// Where packets start.
        grid: AudioFrameGrid,
        /// 0 when the grid also places the first packet of the stream.
        early_by: i64,
    },
    /// Rounded times of packets of any length: several of them together tell the sample.
    Rounded(RoundedTimes),
    /// Times that run away from the count of samples, as of a recorder with an uneven clock. The
    /// packets of each [`AUDIO_STRETCH`] together tell the place of their sound.
    Uneven,
}

/// The rounding of a stream's packet times, and where a decode from its first packet puts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundedTimes {
    clock: Clock,
    first: i64,
    early_by: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Clock {
    den: i128,
    samples_per_unit_times_den: i128,
    samples_per_rounding_times_den: i128,
}

impl Clock {
    fn start_and_trimmed_tolerance(&self) -> Option<(i128, i128)> {
        let start = (self.samples_per_rounding_times_den + 2 * self.den).div_euclid(2 * self.den);
        Some((
            start,
            self.samples_per_rounding_times_den
                .checked_add(self.den)?
                .div_euclid(self.den),
        ))
    }

    fn new(num: i64, den: i64, sample_rate: u32) -> Option<Self> {
        if num <= 0 || den <= 0 || sample_rate == 0 {
            return None;
        }
        let unit = i128::from(num) * i128::from(sample_rate);
        Some(Self {
            den: i128::from(den),
            samples_per_unit_times_den: unit,
            samples_per_rounding_times_den: unit,
        })
    }

    fn rounded_as(mut self, packets: &[(i64, i64)], num: i64) -> Option<Self> {
        let first = packets.first()?.0;
        let quantum = packets.iter().fold(0_i128, |quantum, packet| {
            gcd(quantum, (i128::from(packet.0) - i128::from(first)).abs())
        });
        if let Some(quantum) = i64::try_from(quantum).ok().filter(|quantum| *quantum > 1)
            && is_rounding_unit(quantum, num, self.den)?
        {
            self.samples_per_rounding_times_den = self
                .samples_per_unit_times_den
                .checked_mul(i128::from(quantum))?;
        }
        Some(self)
    }

    fn nearest_sample(&self, time: i64) -> Option<i64> {
        let scaled = i128::from(time)
            .checked_mul(self.samples_per_unit_times_den)?
            .checked_mul(2)?;
        let rounded = (scaled.abs() + self.den) / (2 * self.den);
        i64::try_from(rounded * scaled.signum()).ok()
    }

    fn earliest_and_latest_start(&self, packets: &[(i64, i64)]) -> Option<(i64, i64)> {
        let (mut low, mut high) = (i128::MIN, i128::MAX);
        let mut before = 0_i128;
        for (index, &(time, samples)) in packets.iter().enumerate() {
            let center = i128::from(time)
                .checked_mul(2)?
                .checked_mul(self.samples_per_unit_times_den)?
                .checked_sub(before.checked_mul(2)?.checked_mul(self.den)?)?;
            low = low.max(center.checked_sub(self.samples_per_rounding_times_den)?);
            high = high.min(center.checked_add(self.samples_per_rounding_times_den)?);
            match packets.get(index + 1) {
                Some(&next) if !self.jumps(time, samples, next)? => {}
                _ => break,
            }
            before = before.checked_add(i128::from(samples))?;
        }
        let rounded_again_to_a_unit_and_a_sample = 2 * (self.samples_per_unit_times_den + self.den);
        if low.checked_sub(high)? > rounded_again_to_a_unit_and_a_sample {
            return None;
        }
        let sample = 2 * self.den;
        let (first, last) = (-(-low).div_euclid(sample), (high - 1).div_euclid(sample));
        if first > last {
            let nearest =
                i64::try_from((low.checked_add(high)?.checked_add(sample)?).div_euclid(2 * sample))
                    .ok()?;
            return Some((nearest, nearest));
        }
        Some((i64::try_from(first).ok()?, i64::try_from(last).ok()?))
    }

    fn jumps(&self, time: i64, samples: i64, next: (i64, i64)) -> Option<bool> {
        let step =
            (i128::from(next.0) - i128::from(time)).checked_mul(self.samples_per_unit_times_den)?;
        let length = i128::from(samples).checked_mul(self.den)?;
        let packet = i128::from(next.1).checked_mul(self.den)?;
        Some(step.checked_sub(length)?.abs() >= packet.max(2 * self.samples_per_rounding_times_den))
    }
}

fn most_spread(values: &mut [i128]) -> Option<i128> {
    values.sort_unstable();
    let strays = (values.len() / 8).max(1);
    let most = values.get(strays..values.len().saturating_sub(strays));
    match most {
        Some([first, .., last]) => last.checked_sub(*first),
        _ => Some(0),
    }
}

fn middle(first: i64, last: i64) -> i64 {
    first + (last - first) / 2
}

impl AudioTimes {
    /// Whether the unit `times` are rounded to, in `num / den` seconds, is two samples or more.
    /// Otherwise they are [`Self::Exact`], whatever the packets' lengths.
    #[must_use]
    pub fn may_round(times: &[i64], num: i64, den: i64, sample_rate: u32) -> bool {
        Clock::new(num, den, sample_rate)
            .and_then(|clock| {
                let quantum = Some(rounding_quantum(times))
                    .filter(|quantum| is_rounding_unit(*quantum, num, clock.den) == Some(true));
                clock
                    .samples_per_unit_times_den
                    .checked_mul(i128::from(quantum.unwrap_or(1).max(1)))
                    .map(|rounding| rounding >= 2 * clock.den)
            })
            .unwrap_or(false)
    }

    /// Whether `times` can be [`Self::Uneven`]: a step between two of them, the first and last one
    /// aside, is not the `packet` samples of one packet to within a unit and two samples. An unknown
    /// length, 0, says no.
    #[must_use]
    pub fn may_stray(times: &[i64], packet: i64, num: i64, den: i64, sample_rate: u32) -> bool {
        let Some(clock) = Clock::new(num, den, sample_rate).filter(|_| packet > 0) else {
            return false;
        };
        let allowed = clock.samples_per_unit_times_den + 2 * clock.den;
        let between = times.get(1..times.len().saturating_sub(1));
        between.unwrap_or_default().windows(2).any(|pair| {
            let step = (i128::from(pair[1]) - i128::from(pair[0]))
                .saturating_mul(clock.samples_per_unit_times_den);
            (step - i128::from(packet) * clock.den).abs() > allowed
        })
    }

    /// What the first packets of a stream show: each one's time, in `num / den` second units, and
    /// its length in samples at `sample_rate`, in the order of the stream.
    #[must_use]
    pub fn of(packets: &[(i64, i64)], num: i64, den: i64, sample_rate: u32) -> Self {
        if Self::runs_away(packets, num, den, sample_rate) == Some(true) {
            return Self::Uneven;
        }
        let between = packets.get(1..packets.len().saturating_sub(1));
        let lengths = between.unwrap_or_default().iter().map(|packet| packet.1);
        if lengths
            .clone()
            .all(|length| Some(length) == lengths.clone().next())
        {
            let times = packets.iter().map(|packet| packet.0).collect::<Vec<_>>();
            return Self::of_starts(&times, num, den, sample_rate);
        }
        Self::uneven_lengths(packets, lengths, num, den, sample_rate).unwrap_or(Self::Exact)
    }

    /// As [`Self::of`], from times alone: a grid when the packets have one length, else
    /// [`Self::Exact`].
    #[must_use]
    pub fn of_starts(times: &[i64], num: i64, den: i64, sample_rate: u32) -> Self {
        audio_frame_grid(times, num, den, sample_rate)
            .map_or(Self::Exact, |grid| Self::Grid { grid, early_by: 0 })
    }

    fn runs_away(packets: &[(i64, i64)], num: i64, den: i64, sample_rate: u32) -> Option<bool> {
        let between = packets.get(1..packets.len().saturating_sub(1))?;
        let clock = Clock::new(num, den, sample_rate)?.rounded_as(packets, num)?;
        let allowed = clock.samples_per_rounding_times_den + 2 * clock.den;
        let mut run = Vec::new();
        let mut before = 0_i128;
        for (index, &(time, samples)) in between.iter().enumerate() {
            let ahead = i128::from(time)
                .checked_mul(clock.samples_per_unit_times_den)?
                .checked_sub(before.checked_mul(clock.den)?)?;
            run.push(ahead);
            before = before.checked_add(i128::from(samples))?;
            let goes_on = match between.get(index + 1) {
                Some(&next) => !clock.jumps(time, samples, next)?,
                None => false,
            };
            if !goes_on {
                if most_spread(&mut run)? > allowed {
                    return Some(true);
                }
                run.clear();
                before = 0;
            }
        }
        Some(false)
    }

    fn uneven_lengths(
        packets: &[(i64, i64)],
        lengths: impl Iterator<Item = i64>,
        num: i64,
        den: i64,
        sample_rate: u32,
    ) -> Option<Self> {
        let clock = Clock::new(num, den, sample_rate)?.rounded_as(packets, num)?;
        let exact = packets.windows(2).all(|pair| {
            let step = (i128::from(pair[1].0) - i128::from(pair[0].0))
                .checked_mul(clock.samples_per_unit_times_den);
            step.zip(i128::from(pair[0].1).checked_mul(clock.den))
                .and_then(|(step, length)| step.checked_sub(length))
                .is_some_and(|off| off.abs() <= clock.den)
        });
        if exact {
            return Some(Self::Exact);
        }
        if clock.samples_per_rounding_times_den < 2 * clock.den {
            return Some(Self::Exact);
        }
        let first = packets[0].0;
        let straight = clock.nearest_sample(first)?;
        let (earliest, latest) = clock.earliest_and_latest_start(packets)?;
        let start = middle(earliest, latest);
        let early_by = start.checked_sub(straight)?;
        let (start_tolerance, trimmed_tolerance) = clock.start_and_trimmed_tolerance()?;
        let period = lengths.fold(0, |period, length| gcd(period, i128::from(length)));
        if period > 2 * start_tolerance {
            let grid = AudioFrameGrid {
                anchor: start.checked_add(packets[0].1)?,
                period: i64::try_from(period).ok()?,
                start_tolerance: i64::try_from(start_tolerance).ok()?,
                trimmed_tolerance: i64::try_from(trimmed_tolerance).ok()?,
            };
            return Some(Self::Grid { grid, early_by });
        }
        Some(Self::Rounded(RoundedTimes {
            clock,
            first,
            early_by,
        }))
    }

    /// Start of a `frames`-sample frame whose timestamp says `at`, the first one after an open or a
    /// seek.
    #[must_use]
    pub fn place(&self, at: i64, frames: i64) -> i64 {
        match self {
            Self::Grid { grid, early_by } => grid.place(at, frames).saturating_sub(*early_by),
            Self::Exact | Self::Rounded(_) | Self::Uneven => at,
        }
    }

    /// How much sound before `target` a seek to it reads to find its place.
    #[must_use]
    pub fn seek_reach(&self, target: MediaTime) -> MediaTime {
        match self {
            Self::Rounded(_) => ROUNDED_REACH,
            Self::Uneven => {
                let stretch = AUDIO_STRETCH.ticks();
                MediaTime::from_ticks(stretch + target.ticks().rem_euclid(stretch))
            }
            Self::Exact | Self::Grid { .. } => MediaTime::ZERO,
        }
    }
}

impl RoundedTimes {
    /// How many samples later than its time says the packet at `time` starts. `packets` are the
    /// ones read since a seek, as [`AudioTimes::of`] takes them.
    #[must_use]
    pub fn shift(&self, packets: &[(i64, i64)], time: i64) -> i64 {
        self.shift_of(packets, time).unwrap_or(0)
    }

    fn shift_of(&self, packets: &[(i64, i64)], time: i64) -> Option<i64> {
        let &(first, _) = packets.first()?;
        let clock = &self.clock;
        let mut start = if first <= self.first {
            clock.nearest_sample(first)?
        } else {
            let (earliest, latest) = clock.earliest_and_latest_start(packets)?;
            middle(earliest, latest).checked_sub(self.early_by)?
        };
        for (index, &(at, samples)) in packets.iter().enumerate() {
            match packets.get(index + 1) {
                Some(&next) if next.0 <= time => {
                    if clock.jumps(at, samples, next)? {
                        return None;
                    }
                    start = start.checked_add(samples)?;
                }
                _ => return start.checked_sub(clock.nearest_sample(at)?),
            }
        }
        None
    }
}

/// Feasible first-frame starts of a period, in samples times `2 * den`.
enum Fit {
    Empty,
    Window(i128, i128),
}

/// The starts for a `period` grid within `rounding` of every timestamp; `None` on overflow.
fn fit(sorted: &[i64], unit: i128, rounding: i128, den: i128, period: i128) -> Option<Fit> {
    let (mut low, mut high) = (i128::MIN, i128::MAX);
    for (index, &timestamp) in sorted.iter().enumerate() {
        let index = i128::try_from(index).ok()?;
        let center = (2 * i128::from(timestamp))
            .checked_mul(unit)?
            .checked_sub((2 * index).checked_mul(period)?.checked_mul(den)?)?;
        low = low.max(center.checked_sub(rounding)?);
        high = high.min(center.checked_add(rounding)?);
    }
    Some(if low <= high {
        Fit::Window(low, high)
    } else {
        Fit::Empty
    })
}

#[cfg(test)]
mod tests {
    use super::{AudioFrameGrid, AudioTimes, audio_frame_grid};
    use crate::{MediaTime, TICKS_PER_SECOND};

    /// Frame timestamps rounded to `1 / den` s, half away from zero like `FFmpeg`'s `av_rescale_q`.
    fn rounded(start: i64, period: i64, rate: i64, den: i64, count: i64) -> Vec<i64> {
        (0..count)
            .map(|k| {
                let scaled = 2 * (start + k * period) * den;
                scaled.signum() * ((scaled.abs() + rate) / (2 * rate))
            })
            .collect()
    }

    #[test]
    fn rounded_timestamps_show_where_their_frames_start() {
        // AAC in Matroska with a priming frame at -1024; a straight decode would start at -1008.
        let aac = rounded(-1_024, 1_024, 48_000, 1_000, 64);
        assert_eq!(&aac[..5], [-21, 0, 21, 43, 64]);
        let grid = audio_frame_grid(&aac, 1, 1_000, 48_000).expect("a grid");
        assert_eq!(
            grid,
            AudioFrameGrid {
                anchor: -1_024,
                period: 1_024,
                start_tolerance: 25,
                trimmed_tolerance: 49,
            }
        );
        // Opus in WebM with libopus's 312-sample pre-skip.
        let opus = rounded(-312, 960, 48_000, 1_000, 64);
        assert_eq!(&opus[..3], [-7, 14, 34]);
        let grid = audio_frame_grid(&opus, 1, 1_000, 48_000).expect("a grid");
        assert_eq!((grid.anchor, grid.period), (-312, 960));
        // At 44.1 kHz a millisecond is 44.1 samples.
        let aac = rounded(-1_024, 1_024, 44_100, 1_000, 64);
        let grid = audio_frame_grid(&aac, 1, 1_000, 44_100).expect("a grid");
        assert_eq!((grid.anchor, grid.period), (-1_024, 1_024));
        assert_eq!((grid.start_tolerance, grid.trimmed_tolerance), (23, 45));
    }

    #[test]
    fn a_first_frame_is_placed_on_the_grid() {
        let grid = audio_frame_grid(&rounded(-312, 960, 48_000, 1_000, 64), 1, 1_000, 48_000)
            .expect("a grid");
        assert_eq!(grid.place(34 * 48, 960), 1_608);
        // A post-seek frame trimmed by 312 samples: 393.5 ms + 6.5 ms, each rounded up, is 401 ms.
        assert_eq!(grid.place(401 * 48, 648), 19_200);
        assert_eq!(grid.place(0, 648), 0);
        // Beyond tolerance, the timestamp is used as is.
        assert_eq!(grid.place(1_608 + 26, 960), 1_634);
        assert_eq!(grid.place(19_200 + 50, 648), 19_250);
    }

    #[test]
    fn timestamps_that_place_frames_exactly_or_unevenly_show_no_grid() {
        // Sample-rate (MP4) and 1/90000 (MPEG-TS) time bases are exact to half a sample.
        let exact: Vec<i64> = (0..64).map(|k| k * 1_024).collect();
        assert_eq!(audio_frame_grid(&exact, 1, 48_000, 48_000), None);
        let ts: Vec<i64> = (0..64).map(|k| 126_000 + k * 1_920).collect();
        assert_eq!(audio_frame_grid(&ts, 1, 90_000, 48_000), None);
        // Vorbis in WebM: long and short blocks, 0, 3, 15, 36, 58 ms.
        assert_eq!(
            audio_frame_grid(&[0, 3, 15, 36, 58, 79, 100], 1, 1_000, 48_000),
            None
        );
        let mut gap = rounded(0, 1_024, 48_000, 1_000, 64);
        gap.remove(10);
        assert_eq!(audio_frame_grid(&gap, 1, 1_000, 48_000), None);
        assert_eq!(audio_frame_grid(&[0, 21], 1, 1_000, 48_000), None);
        assert_eq!(
            audio_frame_grid(&rounded(0, 1_024, 48_000, 50, 64), 1, 50, 48_000),
            None
        );
        assert_eq!(audio_frame_grid(&[0, 21, 43], 0, 1_000, 48_000), None);
        assert_eq!(audio_frame_grid(&[0, 21, 43], 1, 1_000, 0), None);
    }

    #[test]
    fn timestamps_that_keep_milliseconds_in_a_finer_time_base_show_their_grid() {
        // Matroska's milliseconds copied into a 1/48000 time base: multiples of 48.
        let copied: Vec<i64> = rounded(-1_024, 1_024, 48_000, 1_000, 64)
            .into_iter()
            .map(|ms| ms * 48)
            .collect();
        let grid = audio_frame_grid(&copied, 1, 48_000, 48_000).expect("a grid");
        assert_eq!((grid.anchor, grid.period), (-1_024, 1_024));
    }

    #[test]
    fn exact_starts_of_uneven_chunks_show_no_grid() {
        for lengths in [
            [24_576, 25_600, 25_600],
            [24_576, 25_600, 24_576],
            [2_048, 1_024, 2_048],
        ] {
            let starts = (0..64)
                .scan(0_i64, |at, k| {
                    let start = *at;
                    *at += lengths[k % 3];
                    Some(start)
                })
                .collect::<Vec<_>>();
            assert_eq!(
                audio_frame_grid(&starts, 1, 48_000, 48_000),
                None,
                "{lengths:?}"
            );
        }
    }

    #[test]
    fn timestamps_that_allow_too_many_periods_have_no_grid() {
        for q in [1_000_000_i64, 1_000_000_000, 1_000_000_000_000] {
            assert_eq!(
                audio_frame_grid(&[0, 3 * q, 7 * q], 1, 1_000, 48_000),
                None,
                "{q}"
            );
        }
        let regular = (0..64).map(|k| 3 * k).collect::<Vec<_>>();
        assert_eq!(audio_frame_grid(&regular, 10_000_000, 1, 48_000), None);
    }

    #[test]
    fn arithmetic_that_overflows_has_no_grid() {
        assert_eq!(
            audio_frame_grid(&[i64::MIN, 0, i64::MAX], i64::MAX, 1, u32::MAX),
            None
        );
    }

    fn stream(start: i64, lengths: &[i64], (rate, den): (i64, i64), seconds: i64) -> Stream {
        let (mut packets, mut counted) = (Vec::new(), Vec::new());
        let mut at = start;
        let first = rounded(start, 0, rate, den, 1)[0];
        let straight = rounded(first, 0, den, rate, 1)[0];
        for length in lengths.iter().cycle() {
            if at - start >= seconds * rate {
                break;
            }
            packets.push((rounded(at, 0, rate, den, 1)[0], *length));
            counted.push(straight + at - start);
            at += length;
        }
        Stream { packets, counted }
    }

    struct Stream {
        packets: Vec<(i64, i64)>,
        counted: Vec<i64>,
    }

    const FFMPEG_44100_TO_48000: [i64; 7] = [1_114, 1_115, 1_114, 1_115, 1_114, 1_115, 1_115];

    #[test]
    fn only_times_in_units_of_two_samples_or_more_round() {
        let steps = |step: i64| (0..20).map(|index| index * step).collect::<Vec<_>>();
        assert!(AudioTimes::may_round(&[0, 23, 46, 70], 1, 1_000, 48_000));
        assert!(AudioTimes::may_round(
            &[0, 23_000_000, 46_000_000, 70_000_000],
            1,
            1_000_000_000,
            48_000
        ));
        for step in [1_024, 2_048, 1_115] {
            assert!(!AudioTimes::may_round(&steps(step), 1, 48_000, 48_000));
        }
        assert!(!AudioTimes::may_round(&[], 1, 48_000, 48_000));
        assert!(!AudioTimes::may_round(&steps(1), 0, 1_000, 48_000));
    }

    #[test]
    fn a_seek_in_rounded_times_of_uneven_packets_lands_where_a_straight_decode_counts() {
        for (start, rate, den) in [
            (0, 48_000, 1_000),
            (1_234, 48_000, 1_000),
            (777, 44_100, 1_000),
            (0, 8_000, 1_000),
        ] {
            let lengths: &[i64] = match rate {
                48_000 => &FFMPEG_44100_TO_48000,
                44_100 => &[940, 941, 941, 941, 941],
                _ => &[185, 186, 186, 186, 186, 185, 186],
            };
            let Stream { packets, counted } = stream(start, lengths, (rate, den), 60);
            let open = packets.partition_point(|packet| packet.0 <= packets[0].0 + 2 * den);
            let clock = u32::try_from(rate).expect("rate");
            let times = AudioTimes::of(&packets[..open], 1, den, clock);
            let AudioTimes::Rounded(ref rule) = times else {
                panic!("{times:?}");
            };
            let reach = times.seek_reach(MediaTime::ZERO).ticks() * den / TICKS_PER_SECOND;
            assert_eq!(reach, 2 * den);
            let seeks = (0..200).map(|seek| packets.len() * seek / 200);
            let wrong = seeks
                .filter(|&target| {
                    let time = packets[target].0;
                    let landed = packets
                        .partition_point(|packet| packet.0 <= time - reach)
                        .saturating_sub(1);
                    let read = &packets[landed..=target];
                    [landed, target].into_iter().any(|placed| {
                        let time = packets[placed].0;
                        let shifted = rounded(time, 0, den, rate, 1)[0] + rule.shift(read, time);
                        shifted != counted[placed]
                    })
                })
                .count();
            assert_eq!(wrong, 0, "{rate} Hz from {start}");
        }
    }

    #[test]
    fn packets_of_several_lengths_show_the_grid_of_their_common_divisor() {
        for (lengths, period) in [
            (&[960, 480, 480, 960, 960][..], 480),
            (&[576, 128, 128, 576, 1_024, 1_024], 64),
        ] {
            let Stream { packets, counted } = stream(-312, lengths, (48_000, 1_000), 20);
            let times = AudioTimes::of(&packets[..64], 1, 1_000, 48_000);
            let AudioTimes::Grid { grid, .. } = times else {
                panic!("{times:?}");
            };
            assert_eq!(grid.period, period);
            for (packet, counted) in packets.iter().zip(&counted).skip(1) {
                let placed = times.place(packet.0 * 48, packet.1);
                assert_eq!(placed, *counted, "{packet:?}");
            }
        }
    }

    #[test]
    fn times_that_agree_with_the_lengths_are_exact() {
        let uneven = [24_576, 25_600, 25_600];
        let exact = stream(0, &uneven, (48_000, 48_000), 30).packets;
        assert_eq!(AudioTimes::of(&exact, 1, 48_000, 48_000), AudioTimes::Exact);
        let fine = stream(0, &FFMPEG_44100_TO_48000, (48_000, 90_000), 3).packets;
        assert_eq!(AudioTimes::of(&fine, 1, 90_000, 48_000), AudioTimes::Exact);
    }

    #[test]
    fn packets_of_one_length_show_the_grid_of_their_times() {
        let packets = stream(-1_024, &[1_024], (48_000, 1_000), 1).packets;
        let times = packets.iter().map(|packet| packet.0).collect::<Vec<_>>();
        let grid = audio_frame_grid(&times, 1, 1_000, 48_000).expect("a grid");
        assert_eq!(
            AudioTimes::of(&packets, 1, 1_000, 48_000),
            AudioTimes::Grid { grid, early_by: 0 }
        );
    }

    #[test]
    fn times_that_contradict_the_lengths_are_uneven() {
        let mut packets = stream(0, &FFMPEG_44100_TO_48000, (48_000, 1_000), 2).packets;
        for (index, packet) in packets.iter_mut().enumerate() {
            packet.0 += i64::try_from(index % 5).expect("small") * 4;
        }
        assert_eq!(
            AudioTimes::of(&packets, 1, 1_000, 48_000),
            AudioTimes::Uneven
        );
        let huge = [(i64::MIN, 1), (0, 2), (i64::MAX, i64::MAX), (5, 1)];
        assert_eq!(
            AudioTimes::of(&huge, i64::MAX, 1, u32::MAX),
            AudioTimes::Exact
        );
        assert_eq!(
            AudioTimes::of(&packets, 0, 1_000, 48_000),
            AudioTimes::Exact
        );
        assert_eq!(AudioTimes::of(&[], 1, 1_000, 48_000), AudioTimes::Exact);
    }

    #[test]
    fn a_pause_within_the_read_packets_ends_their_common_count() {
        let Stream { mut packets, .. } = stream(0, &FFMPEG_44100_TO_48000, (48_000, 1_000), 20);
        let open = AudioTimes::of(&packets[..90], 1, 1_000, 48_000);
        let AudioTimes::Rounded(rule) = open else {
            panic!("{open:?}");
        };
        for packet in &mut packets[500..] {
            packet.0 += 1_500;
        }
        let read = &packets[430..530];
        assert_eq!(rule.shift(read, packets[520].0), 0);
        let before = packets[430].0 * 48 + rule.shift(read, packets[430].0);
        assert_eq!(
            before,
            packets[..430].iter().map(|packet| packet.1).sum::<i64>()
        );
    }

    #[test]
    fn times_that_run_away_from_the_count_are_uneven() {
        let stream = |stated: &dyn Fn(i64) -> i64| {
            (0..64)
                .map(|index| (stated(index), 1_024))
                .collect::<Vec<_>>()
        };
        let jitter = |index: i64| index * 1_024 + index * 7_919 % 385 - 192;
        let slow = |index: i64| index * 1_024 * 1_004 / 1_000;
        let late = |index: i64| index * 1_024 + if index > 30 { 48_000 } else { 0 };
        let trimmed = |index: i64| if index == 0 { 312 } else { index * 1_024 };
        let stray = |index: i64| index * 1_024 + if index % 16 == 9 { 448 } else { 0 };
        let uneven = |stated: &dyn Fn(i64) -> i64, num, den| {
            AudioTimes::of(&stream(stated), num, den, 48_000) == AudioTimes::Uneven
        };
        assert!(uneven(&jitter, 1, 48_000));
        assert!(uneven(&slow, 1, 48_000));
        assert!(uneven(&|index| jitter(index) / 48, 1, 1_000));
        assert!(uneven(&|index| slow(index) / 48, 1, 1_000));
        assert!(!uneven(&|index| index * 1_024, 1, 48_000));
        assert!(!uneven(&|index| index * 1_024 / 48, 1, 1_000));
        assert!(!uneven(&|index| index * 1_024 / 48 * 1_000, 1, 1_000_000));
        assert!(!uneven(&late, 1, 48_000));
        assert!(!uneven(&trimmed, 1, 48_000));
        assert!(!uneven(&stray, 1, 48_000));
        let may_stray = |stated: &dyn Fn(i64) -> i64, packet| {
            let times = (0..64).map(stated).collect::<Vec<_>>();
            AudioTimes::may_stray(&times, packet, 1, 48_000, 48_000)
        };
        assert!(may_stray(&jitter, 1_024));
        assert!(may_stray(&slow, 1_024));
        assert!(!may_stray(&|index| index * 1_024, 1_024));
        assert!(!may_stray(&jitter, 0));
    }

    #[test]
    fn a_seek_in_uneven_times_starts_a_stretch_before_its_target() {
        let second = TICKS_PER_SECOND;
        for (target, reach) in [(0, 2), (1, 3), (2, 2), (5, 3)] {
            assert_eq!(
                AudioTimes::Uneven.seek_reach(MediaTime::from_ticks(target * second)),
                MediaTime::from_ticks(reach * second)
            );
        }
        assert_eq!(
            AudioTimes::Exact.seek_reach(MediaTime::from_ticks(5 * second)),
            MediaTime::ZERO
        );
    }
}
