//! Sound whose packet times run away from its sample count, placed by stretches of its own time.

use alpha2_time::{AUDIO_STRETCH, TICKS_PER_SECOND};

const FADES_PER_SECOND: u32 = 200;

/// Whether a `frames`-sample chunk whose timestamp says `at` continues the samples ending at
/// `expected` instead of leaving a gap or repeating samples.
///
/// It continues within a chunk length, 2 ms, or two time-base units (`unit`, in source samples
/// rounded up) of `expected`, since containers round timestamps (Matroska to the millisecond) and
/// the browser demuxer ignores sub-frame jumps.
#[must_use]
pub fn continues(at: i64, expected: i64, frames: i64, rate: u32, unit: i64) -> bool {
    let tolerance = u64::try_from(frames.max(0))
        .unwrap_or(0)
        .max(u64::from(rate).div_ceil(500))
        .max(u64::try_from(unit.max(0).saturating_mul(2)).unwrap_or(0));
    at.abs_diff(expected) < tolerance
}

/// Decoded samples with the time their packet states.
#[derive(Clone, Debug, PartialEq)]
pub struct TimedSound {
    /// The packet's time, in the stream's time base.
    pub time: i64,
    /// Samples already cut from the packet's start, which its time still counts.
    pub cut: i64,
    /// Samples per second.
    pub rate: u32,
    /// One plane per channel.
    pub planes: Vec<Vec<f32>>,
    /// Sound before these samples was lost.
    pub after_damage: bool,
}

/// Samples at their place in the source.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedSound {
    /// The place of the first sample, in samples at `rate`.
    pub at: i64,
    /// Samples per second.
    pub rate: u32,
    /// One plane per channel.
    pub planes: Vec<Vec<f32>>,
    /// Sound before these samples was lost.
    pub after_damage: bool,
}

#[derive(Clone, Copy, Debug)]
struct TimeBase {
    num: i128,
    den: i128,
}

impl TimeBase {
    fn new((num, den): (i64, i64)) -> Self {
        Self {
            num: i128::from(num.max(1)),
            den: i128::from(den.max(1)),
        }
    }

    fn samples_times_den(self, time: i64, rate: u32) -> i128 {
        i128::from(time) * self.num * i128::from(rate)
    }

    fn sample(self, time: i64, rate: u32) -> i64 {
        rounded(self.samples_times_den(time, rate), self.den)
    }

    fn unit_samples(self, rate: u32) -> i64 {
        saturated((self.num * i128::from(rate) + self.den - 1) / self.den)
    }

    fn stretch(self, time: i64) -> i64 {
        let ticks = i128::from(time) * self.num * i128::from(TICKS_PER_SECOND);
        let length = self.den * i128::from(AUDIO_STRETCH.ticks());
        let stretch = ticks.div_euclid(length);
        let holds_priming = stretch == -1;
        saturated(if holds_priming { 0 } else { stretch })
    }
}

fn rounded(numerator: i128, denominator: i128) -> i64 {
    saturated((2 * numerator + denominator).div_euclid(2 * denominator))
}

fn saturated(value: i128) -> i64 {
    i64::try_from(value).unwrap_or(if value < 0 { i64::MIN } else { i64::MAX })
}

fn length_of(planes: &[Vec<f32>]) -> i64 {
    i64::try_from(planes.first().map_or(0, Vec::len)).unwrap_or(i64::MAX)
}

struct Group {
    stretch: i64,
    rate: u32,
    joins: bool,
    after_damage: bool,
    packets: i128,
    starts_times_den: i128,
    planes: Vec<Vec<f32>>,
}

/// Places the sound of a stream with [`Uneven`](alpha2_time::AudioTimes::Uneven) times.
///
/// The packets of each [`AUDIO_STRETCH`] of the stream's time lie together, at the mean of what
/// their times say, so a decode that starts one stretch early places a stretch where a decode from
/// the start does. Where two stretches meet, the sound moves from one place to the other in a 5 ms
/// crossfade.
pub struct Stretches {
    time_base: TimeBase,
    group: Option<Group>,
    last: Option<(u32, i64)>,
    end: Option<i64>,
}

impl Stretches {
    /// For times counted in `time_base`, `num / den` seconds.
    #[must_use]
    pub fn new(time_base: (i64, i64)) -> Self {
        Self {
            time_base: TimeBase::new(time_base),
            group: None,
            last: None,
            end: None,
        }
    }

    /// Takes the next samples of the stream, and gives the stretch they complete.
    pub fn push(&mut self, sound: TimedSound) -> Option<PlacedSound> {
        let frames = length_of(&sound.planes);
        if frames == 0 {
            return None;
        }
        let TimedSound {
            time,
            cut,
            rate,
            planes,
            after_damage,
        } = sound;
        let base = self.time_base;
        let at = base.sample(time, rate).saturating_add(cut);
        let joins = self
            .last
            .replace((rate, at.saturating_add(frames)))
            .is_some_and(|(last_rate, expected)| {
                last_rate == rate
                    && !after_damage
                    && continues(at, expected, frames, rate, base.unit_samples(rate))
            });
        let stretch = base.stretch(time);
        let complete = self
            .group
            .as_ref()
            .is_some_and(|group| !joins || stretch > group.stretch);
        let placed = if complete { self.close() } else { None };
        let group = self.group.get_or_insert_with(|| Group {
            stretch,
            rate,
            joins,
            after_damage,
            packets: 0,
            starts_times_den: 0,
            planes: vec![Vec::new(); planes.len()],
        });
        let before = length_of(&group.planes);
        group.packets += 1;
        group.starts_times_den +=
            base.samples_times_den(time, rate) + (i128::from(cut) - i128::from(before)) * base.den;
        for (held, more) in group.planes.iter_mut().zip(planes) {
            held.extend(more);
        }
        placed
    }

    /// Gives the last stretch. The samples pushed after it start anew.
    pub fn finish(&mut self) -> Option<PlacedSound> {
        let placed = self.close();
        self.restart();
        placed
    }

    /// Forgets every sample, as at a seek.
    pub fn restart(&mut self) {
        self.group = None;
        self.last = None;
        self.end = None;
    }

    fn close(&mut self) -> Option<PlacedSound> {
        let Group {
            rate,
            joins,
            after_damage,
            packets,
            starts_times_den,
            planes,
            ..
        } = self.group.take()?;
        let at = rounded(starts_times_den, packets * self.time_base.den);
        let before = self.end.replace(at.saturating_add(length_of(&planes)));
        let (at, planes) = match before.filter(|_| joins) {
            Some(end) => match shifted(&planes, at.saturating_sub(end), rate) {
                Some(planes) => (end, planes),
                None => (at, planes),
            },
            None => (at, planes),
        };
        Some(PlacedSound {
            at,
            rate,
            planes,
            after_damage,
        })
    }
}

/// `planes` moved by `by` samples in a 5 ms crossfade at their start: later, and longer by as many,
/// or earlier and shorter. `None` when they are no longer than that distance.
#[must_use]
pub fn shifted(planes: &[Vec<f32>], by: i64, rate: u32) -> Option<Vec<Vec<f32>>> {
    let length = planes.first().map_or(0, Vec::len);
    let distance = usize::try_from(by.unsigned_abs()).ok()?;
    let rest = length.checked_sub(distance)?;
    let fade = usize::try_from(rate / FADES_PER_SECOND).ok()?.min(rest);
    if fade == 0 {
        return None;
    }
    let (held, skipped) = if by > 0 { (distance, 0) } else { (0, distance) };
    Some(
        planes
            .iter()
            .map(|plane| {
                let mut out = Vec::with_capacity(rest + 2 * held);
                out.extend_from_slice(&plane[..held]);
                let crossing = plane[held..].iter().zip(&plane[skipped..]).take(fade);
                out.extend(crossing.enumerate().map(|(index, (old, new))| {
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "a fade is a few hundred samples"
                    )]
                    let share = (index as f32 + 0.5) / fade as f32;
                    old + (new - old) * share
                }));
                out.extend_from_slice(&plane[skipped + fade..]);
                out
            })
            .collect(),
    )
}

/// How far the times of a stream that is placed by its sample count have moved from that count.
///
/// It compares the two over each [`AUDIO_STRETCH`] of the stream's time and moves the sound when
/// the median of a stretch lies further off than the times' unit and two samples.
pub struct Drift {
    time_base: TimeBase,
    rate: u32,
    stretch: Option<i64>,
    ahead: Vec<i64>,
    due: i64,
}

impl Drift {
    /// For times counted in `time_base`, `num / den` seconds.
    #[must_use]
    pub fn new(time_base: (i64, i64)) -> Self {
        Self {
            time_base: TimeBase::new(time_base),
            rate: 0,
            stretch: None,
            ahead: Vec::new(),
            due: 0,
        }
    }

    /// Starts anew, as at a seek or after a gap.
    pub fn restart(&mut self) {
        self.stretch = None;
        self.ahead.clear();
        self.due = 0;
    }

    /// Takes the `frames` samples of the packet at `time`, which its time puts `ahead` samples
    /// after their count, and answers by how many samples [`shifted`] has to move them, often 0.
    pub fn due(&mut self, time: i64, ahead: i64, frames: usize, rate: u32) -> i64 {
        if std::mem::replace(&mut self.rate, rate) != rate {
            self.restart();
        }
        let stretch = self.time_base.stretch(time);
        let before = self.stretch.replace(stretch);
        if before.is_some_and(|before| before < stretch) && !self.ahead.is_empty() {
            let middle = self.ahead.len() / 2;
            let median = *self.ahead.select_nth_unstable(middle).1;
            let allowed = self.time_base.unit_samples(rate).saturating_add(2);
            self.due = if median.saturating_abs() > allowed {
                median
            } else {
                0
            };
            self.ahead.clear();
        }
        self.ahead.push(ahead);
        let millisecond = usize::try_from(rate / 1_000).unwrap_or(1).max(1);
        let distance = usize::try_from(self.due.unsigned_abs()).unwrap_or(usize::MAX);
        if distance.saturating_add(millisecond) > frames {
            return 0;
        }
        let due = std::mem::take(&mut self.due);
        for ahead in &mut self.ahead {
            *ahead = ahead.saturating_sub(due);
        }
        due
    }
}
