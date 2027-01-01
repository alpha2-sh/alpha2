//! Frame-rate measurement for fingerprints, identical on every host.
//!
//! Declared rates are unreliable (browser demuxers report none, and `FFmpeg` reports the base
//! rate, which is wrong for variable-rate media), so every host measures the presentation rate
//! near the start from packet timestamps alone. `tests/cases/media-evidence-corpus.json` pins the
//! expected results for all hosts.

use alpha2_time::FrameRate;

/// Measures a frame rate from picture presentation times, fed in storage order.
///
/// The times of the first [`Self::FRAMES`] pictures, and of more until they span
/// [`Self::MIN_SPAN_SECONDS`], are measured whatever order the file stores them in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameRateEvidence {
    waiting: Vec<f64>,
    measured: Vec<f64>,
}

/// The greatest `max_num_reorder_frames` of H.264 (E.2.1) and HEVC (7.4.3.2.1).
const MAX_REORDERED: usize = 16;

impl FrameRateEvidence {
    /// Minimum number of frames measured.
    pub const FRAMES: usize = 120;
    /// Minimum span measured, in seconds.
    pub const MIN_SPAN_SECONDS: f64 = 4.0;

    /// Creates an empty measurement.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            waiting: Vec::new(),
            measured: Vec::new(),
        }
    }

    /// Adds a picture's presentation time in seconds and returns whether more are wanted.
    pub fn push(&mut self, seconds: f64) -> bool {
        if seconds.is_finite() && self.wants_more() {
            let at = self.waiting.partition_point(|waiting| *waiting <= seconds);
            self.waiting.insert(at, seconds);
            if self.waiting.len() > MAX_REORDERED {
                self.measured.push(self.waiting.remove(0));
            }
        }
        self.wants_more()
    }

    fn wants_more(&self) -> bool {
        self.measured.len() < Self::FRAMES || span(&self.measured) < Self::MIN_SPAN_SECONDS
    }

    /// The measured rate, or `None` with fewer than two frames or a zero span.
    ///
    /// Evenly spaced pictures give the slope of a line through them, in which a missing picture or
    /// a first one shown at another time does not count. It is rounded as [`rational_rate`] does,
    /// with a tolerance as wide as rounded times make the slope uncertain. Other pictures give
    /// their number over the time they span.
    #[must_use]
    pub fn rate(&self) -> Option<FrameRate> {
        let mut whole = self.clone();
        for time in std::mem::take(&mut whole.waiting) {
            if whole.wants_more() {
                whole.measured.push(time);
            }
        }
        let times = whole.measured;
        if span(&times) <= 0.0 {
            return None;
        }
        match least_squares_interval(&times) {
            Some(fitted) => nearest_rate(
                1.0 / fitted.seconds,
                (STANDARD_ERRORS_ALLOWED * fitted.standard_error / fitted.seconds)
                    .max(RATE_MATCH_TOLERANCE),
            ),
            None => rational_rate(count(times.len() - 1) / span(&times)),
        }
    }
}

const STANDARD_ERRORS_ALLOWED: f64 = 3.0;
const MAX_IRREGULARITY: f64 = 0.25;
const MAX_IRREGULAR_SHARE: f64 = 0.25;

struct FittedInterval {
    seconds: f64,
    standard_error: f64,
}

fn least_squares_interval(times: &[f64]) -> Option<FittedInterval> {
    let intervals = times
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect::<Vec<_>>();
    let mut sorted = intervals.clone();
    sorted.sort_by(f64::total_cmp);
    let median = *sorted.get(sorted.len() / 2)?;
    let regular = |interval: f64| (interval - median).abs() <= median * MAX_IRREGULARITY;
    let after_first = &intervals[1..];
    let irregular = after_first
        .iter()
        .filter(|interval| !regular(**interval))
        .count();
    if median <= 0.0 || count(irregular) > count(after_first.len()) * MAX_IRREGULAR_SHARE {
        return None;
    }
    let runs = times
        .chunk_by(|a, b| regular(b - a))
        .map(Run::of)
        .collect::<Vec<_>>();
    let spread = runs.iter().map(|run| run.index_spread).sum::<f64>();
    let seconds = runs.iter().map(|run| run.covariance).sum::<f64>() / spread;
    let left = runs
        .iter()
        .map(|run| run.time_spread - seconds * run.covariance)
        .sum::<f64>()
        .max(0.0);
    let freedom = times.len().saturating_sub(runs.len() + 1);
    let standard_error = if freedom == 0 {
        0.0
    } else {
        (left / count(freedom) / spread).sqrt()
    };
    Some(FittedInterval {
        seconds,
        standard_error,
    })
}

struct Run {
    index_spread: f64,
    time_spread: f64,
    covariance: f64,
}

impl Run {
    fn of(times: &[f64]) -> Self {
        let frames = count(times.len());
        let middle = (frames - 1.0) / 2.0;
        let mean = times.iter().map(|time| time - times[0]).sum::<f64>() / frames;
        let mut run = Self {
            index_spread: 0.0,
            time_spread: 0.0,
            covariance: 0.0,
        };
        for (index, time) in times.iter().enumerate() {
            let index = count(index) - middle;
            let time = time - times[0] - mean;
            run.index_spread += index * index;
            run.time_spread += time * time;
            run.covariance += index * time;
        }
        run
    }
}

fn span(times: &[f64]) -> f64 {
    match times {
        [first, .., last] => last - first,
        _ => 0.0,
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a number of pictures is far below 2^52"
)]
fn count(pictures: usize) -> f64 {
    pictures as f64
}

const RATE_MATCH_TOLERANCE: f64 = 2.6e-4;

/// Rounds a stated rate to the rational a stream would declare.
///
/// NTSC and whole rates are matched within a relative difference of 2.6e-4, others are
/// rounded to a thousandth. Returns `None` for rates a project cannot hold, which only broken
/// timestamps produce.
#[must_use]
pub fn rational_rate(measured: f64) -> Option<FrameRate> {
    nearest_rate(measured, RATE_MATCH_TOLERANCE)
}

fn nearest_rate(measured: f64, tolerance: f64) -> Option<FrameRate> {
    if !measured.is_finite() || measured <= 0.0 {
        return None;
    }
    let (num, den) = [24.0, 30.0, 48.0, 60.0, 120.0]
        .map(|base| (base * 1_000.0, 1_001_u32))
        .into_iter()
        .chain([(measured.round(), 1)])
        .filter(|(num, _)| *num > 0.0)
        .map(|(num, den)| ((measured * f64::from(den) / num - 1.0).abs(), num, den))
        .filter(|(distance, ..)| *distance < tolerance)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or_else(
            || ((measured * 1_000.0).round(), 1_000),
            |(_, num, den)| (num, den),
        );
    whole(num).and_then(|num| FrameRate::new(num, den).ok())
}

fn whole(value: f64) -> Option<u32> {
    (value >= 0.0 && value <= f64::from(u32::MAX)).then(|| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // In range, and whole.
        let whole = value as u32;
        whole
    })
}
