//! Pitch-preserving WSOLA time-stretching with deterministic segmented grain offsets.

use std::f32::consts::PI;

/// Grains whose offsets one chain decides.
pub const STRETCH_SEGMENT_GRAINS: i64 = 32;

/// Grains a segment's chain runs before its first, from offset zero.
pub const STRETCH_WARMUP_GRAINS: i64 = 8;

/// Grains over which a segment moves from the phase of the segment before it to its own chain.
pub const STRETCH_JOIN_GRAINS: i64 = 16;

const JOIN_SCORE_SHARE: f64 = 0.99;

/// What the grains of a segment are aligned on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchSignal {
    /// The mean of the channels.
    Mean,
    /// Half the difference of the first two channels, which carries what their mean cancels.
    HalfDifference,
}

/// WSOLA's grid at one sample rate.
#[derive(Clone, Debug)]
pub struct Stretch {
    hop: i64,
    tolerance: i64,
    window: Vec<f32>,
}

impl Stretch {
    /// A 20 ms hop, 40 ms window and 10 ms tolerance at `sample_rate`.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        #[allow(clippy::cast_possible_truncation)]
        let hop = ((rate * 0.020).round() as i64).max(1);
        #[allow(clippy::cast_possible_truncation)]
        let tolerance = (rate * 0.010).round() as i64;
        let length = 2 * hop;
        #[allow(clippy::cast_precision_loss)]
        let window = (0..length)
            .map(|index| {
                let value = libm::sinf(PI * index as f32 / length as f32);
                value * value
            })
            .collect();
        Self {
            hop,
            tolerance,
            window,
        }
    }

    /// Output samples between grains.
    #[must_use]
    pub const fn hop(&self) -> i64 {
        self.hop
    }

    /// How far, in samples, the search moves a grain from its position. Where segments join a grain
    /// may move twice as far.
    #[must_use]
    pub const fn tolerance(&self) -> i64 {
        self.tolerance
    }

    /// Samples one grain spans.
    #[must_use]
    pub const fn window(&self) -> i64 {
        2 * self.hop
    }

    /// The first and last grains whose windows touch output samples `[first, end)`.
    #[must_use]
    pub fn grains(&self, first: i64, end: i64) -> (i64, i64) {
        (
            first.div_euclid(self.hop) - 1,
            (end - 1).div_euclid(self.hop),
        )
    }

    /// The segment whose chain decides grain `grain`'s offset.
    #[must_use]
    pub const fn segment(grain: i64) -> i64 {
        grain.div_euclid(STRETCH_SEGMENT_GRAINS)
    }

    /// The inclusive range of grains the offsets of grains `low..=high` depend on: the chains of
    /// their segments, and the one before when `low` still joins it.
    #[must_use]
    pub const fn chains(low: i64, high: i64) -> (i64, i64) {
        let segment = Self::segment(low);
        let joins = low - segment * STRETCH_SEGMENT_GRAINS < STRETCH_JOIN_GRAINS;
        let first = if joins { segment - 1 } else { segment };
        (Self::chain(first).0, Self::chain(Self::segment(high)).1)
    }

    /// The inclusive grain range `segment`'s chain runs over, warm-up included.
    #[must_use]
    pub const fn chain(segment: i64) -> (i64, i64) {
        let first = segment * STRETCH_SEGMENT_GRAINS;
        (
            first - STRETCH_WARMUP_GRAINS,
            first + STRETCH_SEGMENT_GRAINS - 1,
        )
    }

    /// Calls `each` with the signal samples `[from, to)` each grain can touch when output samples
    /// `[first, end)` are read, over all [`Self::chains`], with grain `k` at `position(k)`. Windows
    /// that [`StretchReader::render`] asks for lie in one of them.
    pub fn reach_grains(
        &self,
        first: i64,
        end: i64,
        position: impl Fn(i64) -> i64,
        mut each: impl FnMut(i64, i64),
    ) {
        let (low, high) = self.grains(first, end);
        let (first, last) = Self::chains(low, high);
        for grain in first..=last {
            let at = position(grain);
            let continued = if grain < last { self.hop } else { 0 };
            let reach = self.tolerance + self.tolerance.max(continued);
            each(at - 2 * self.tolerance, at + self.window() + reach);
        }
    }

    fn chain_offsets(
        &self,
        segment: i64,
        position: impl Fn(i64) -> i64,
        mut mono: impl FnMut(i64, &mut [f32]),
    ) -> Vec<i64> {
        let (first, last) = Self::chain(segment);
        let own = segment * STRETCH_SEGMENT_GRAINS;
        let mut search = Search::new(self);
        let mut offsets = Vec::with_capacity(usize::try_from(STRETCH_SEGMENT_GRAINS).unwrap_or(0));
        let mut read = position(first);
        for grain in first + 1..=last {
            let at = position(grain);
            mono(read + self.hop, &mut search.reference);
            mono(at - self.tolerance, &mut search.candidates);
            let offset = search.best_offset();
            read = at + offset;
            if grain >= own {
                offsets.push(offset);
            }
        }
        offsets
    }

    fn louder(
        &self,
        segment: i64,
        position: impl Fn(i64) -> i64,
        mut search: impl FnMut(SearchSignal, i64, &mut [f32]),
    ) -> SearchSignal {
        let (first, last) = Self::chain(segment);
        let mut window = vec![0.0; self.window.len() + 2 * place(self.tolerance)];
        let mut energy = |signal| {
            let mut sum = 0.0_f64;
            for grain in first + 1..=last {
                search(signal, position(grain) - self.tolerance, &mut window);
                silence_non_finite(&mut window);
                for &sample in &window {
                    sum += f64::from(sample) * f64::from(sample);
                }
            }
            sum
        };
        if energy(SearchSignal::HalfDifference) > energy(SearchSignal::Mean) {
            SearchSignal::HalfDifference
        } else {
            SearchSignal::Mean
        }
    }

    fn join_shift(
        &self,
        segment: i64,
        (before, own): (i64, i64),
        position: impl Fn(i64) -> i64,
        mut mono: impl FnMut(i64, &mut [f32]),
    ) -> i64 {
        let grain = segment * STRETCH_SEGMENT_GRAINS;
        let mut search = Search::new(self);
        mono(
            position(grain - 1) + before + self.hop,
            &mut search.reference,
        );
        mono(position(grain) - self.tolerance, &mut search.candidates);
        search.offset_near(own) - own
    }
}

#[derive(Clone, Debug)]
struct Segment {
    index: i64,
    signal: SearchSignal,
    offsets: Vec<i64>,
    shift: Option<i64>,
}

/// A [`Stretch`] that caches the last segments' offsets, so sequential reads search each once.
#[derive(Clone, Debug)]
pub struct StretchReader {
    stretch: Stretch,
    channels: usize,
    segments: Vec<Segment>,
}

impl StretchReader {
    /// An empty reader at `sample_rate` of a signal with `channels` channels.
    #[must_use]
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        Self {
            stretch: Stretch::new(sample_rate),
            channels,
            segments: Vec::new(),
        }
    }

    /// The grid.
    #[must_use]
    pub const fn stretch(&self) -> &Stretch {
        &self.stretch
    }

    /// Adds output samples from `first` into each of `outputs`, which should start silent.
    ///
    /// `channel(output, from, samples)` writes the signal of one output from index `from`, and
    /// `search(signal, from, samples)` a signal the offsets are searched on. Each segment is
    /// searched on the louder one; a single channel has no difference. Only the windows a read uses
    /// are asked for, each inside one of [`Stretch::reach_grains`]. Samples that are not finite are
    /// silent.
    pub fn render(
        &mut self,
        first: i64,
        outputs: &mut [&mut [f32]],
        position: impl Fn(i64) -> i64,
        mut channel: impl FnMut(usize, i64, &mut [f32]),
        mut search: impl FnMut(SearchSignal, i64, &mut [f32]),
    ) {
        let Some(length) = outputs.first().map(|output| output.len()) else {
            return;
        };
        if length == 0 {
            return;
        }
        let end = first + whole(length);
        let (low, high) = self.stretch.grains(first, end);
        let (first_read, last_read) = (Stretch::segment(low), Stretch::segment(high));
        self.segments
            .retain(|kept| (first_read - 1..=last_read).contains(&kept.index));
        for index in first_read..=last_read {
            let first_grain = low.max(index * STRETCH_SEGMENT_GRAINS);
            let own = self.searched(index, &position, &mut search);
            if self.segments[own].shift.is_none() && joining(first_grain) > 0 {
                let before = self.searched(index - 1, &position, &mut search);
                let last = self.segments[before].offsets.last().copied().unwrap_or(0);
                let first = self.segments[own].offsets.first().copied().unwrap_or(0);
                let signal = self.segments[own].signal;
                let shift =
                    self.stretch
                        .join_shift(index, (last, first), &position, |from, samples| {
                            search(signal, from, samples);
                        });
                self.segments[own].shift = Some(shift);
            }
        }
        let mut samples = vec![0.0; self.stretch.window.len()];
        for grain in low..=high {
            let start = grain * self.stretch.hop;
            let from = start.max(first);
            let to = (start + self.stretch.window()).min(end);
            if from >= to {
                continue;
            }
            let samples = &mut samples[..place(to - from)];
            let weights = &self.stretch.window[place(from - start)..];
            let read = position(grain) + self.offset(grain) + (from - start);
            for (index, output) in outputs.iter_mut().enumerate() {
                channel(index, read, samples);
                silence_non_finite(samples);
                let output = output[place(from - first)..].iter_mut();
                for ((output, weight), sample) in output.zip(weights).zip(&*samples) {
                    *output += weight * sample;
                }
            }
        }
    }

    fn searched(
        &mut self,
        index: i64,
        position: impl Fn(i64) -> i64,
        mut search: impl FnMut(SearchSignal, i64, &mut [f32]),
    ) -> usize {
        if let Some(at) = self.segments.iter().position(|kept| kept.index == index) {
            return at;
        }
        let signal = if self.channels > 1 {
            self.stretch.louder(index, &position, &mut search)
        } else {
            SearchSignal::Mean
        };
        let offsets = self
            .stretch
            .chain_offsets(index, position, |from, samples| {
                search(signal, from, samples);
            });
        self.segments.push(Segment {
            index,
            signal,
            offsets,
            shift: None,
        });
        self.segments.len() - 1
    }

    fn offset(&self, grain: i64) -> i64 {
        let index = Stretch::segment(grain);
        let Some(segment) = self.segments.iter().find(|kept| kept.index == index) else {
            return 0;
        };
        let own = segment.offsets[place(grain - index * STRETCH_SEGMENT_GRAINS)];
        let shift = segment.shift.unwrap_or(0) * joining(grain);
        let joined = own + (2 * shift + STRETCH_JOIN_GRAINS).div_euclid(2 * STRETCH_JOIN_GRAINS);
        joined.clamp(-2 * self.stretch.tolerance, 2 * self.stretch.tolerance)
    }
}

const fn joining(grain: i64) -> i64 {
    let left = STRETCH_JOIN_GRAINS - grain.rem_euclid(STRETCH_SEGMENT_GRAINS);
    if left > 0 { left } else { 0 }
}

struct Search {
    tolerance: usize,
    reference: Vec<f32>,
    candidates: Vec<f32>,
    wide_reference: Vec<f64>,
    wide_candidates: Vec<f64>,
    scores: Vec<f64>,
}

impl Search {
    fn new(stretch: &Stretch) -> Self {
        let window = stretch.window.len();
        let tolerance = place(stretch.tolerance);
        Self {
            tolerance,
            reference: vec![0.0; window],
            candidates: vec![0.0; window + 2 * tolerance],
            wide_reference: Vec::with_capacity(window),
            wide_candidates: Vec::with_capacity(window + 2 * tolerance),
            scores: Vec::with_capacity(2 * tolerance + 1),
        }
    }

    fn best_offset(&mut self) -> i64 {
        let coarse = self.score_coarsely();
        let center = 4 * nearest_of_the_largest(&self.scores, -coarse);
        let low = self.score_around(center);
        nearest_of_the_largest(&self.scores, low)
    }

    fn offset_near(&mut self, own: i64) -> i64 {
        let coarse = self.score_coarsely();
        let best = self.scores.iter().copied().fold(0.0, f64::max);
        let Some(center) = (-coarse..)
            .zip(&self.scores)
            .filter(|&(_, &score)| score > 0.0 && score >= JOIN_SCORE_SHARE * best)
            .map(|(step, _)| 4 * step)
            .min_by_key(|center| ((center - own).abs(), *center))
        else {
            return own;
        };
        let low = self.score_around(center);
        own + nearest_of_the_largest(&self.scores, low - own)
    }

    fn score_coarsely(&mut self) -> i64 {
        silence_non_finite(&mut self.reference);
        silence_non_finite(&mut self.candidates);

        let coarse = self.tolerance / 4;
        sums_of_four(&self.reference, &mut self.wide_reference);
        sums_of_four(
            &self.candidates[self.tolerance - 4 * coarse..],
            &mut self.wide_candidates,
        );
        self.correlate(2 * coarse + 1);
        whole(coarse)
    }

    fn score_around(&mut self, center: i64) -> i64 {
        let low = (center - 4).max(-whole(self.tolerance));
        let high = (center + 4).min(whole(self.tolerance));
        let count = place(high - low + 1);
        let from = place(low + whole(self.tolerance));
        let to = from + self.reference.len() + count - 1;
        widen(&self.reference, &mut self.wide_reference);
        widen(&self.candidates[from..to], &mut self.wide_candidates);
        self.correlate(count);
        low
    }

    fn correlate(&mut self, count: usize) {
        const LANES: usize = 8;
        self.scores.clear();
        for at in (0..count).step_by(LANES) {
            let lanes = (count - at).min(LANES);
            let mut dot = [0.0_f64; LANES];
            let mut energy = [0.0_f64; LANES];
            let candidates = &self.wide_candidates[at..];
            if lanes == LANES {
                for (x, y) in self.wide_reference.iter().zip(candidates.windows(LANES)) {
                    let Some(y) = y.first_chunk::<LANES>() else {
                        continue;
                    };
                    for lane in 0..LANES {
                        dot[lane] += x * y[lane];
                        energy[lane] += y[lane] * y[lane];
                    }
                }
            } else {
                for lane in 0..lanes {
                    for (x, y) in self.wide_reference.iter().zip(&candidates[lane..]) {
                        dot[lane] += x * y;
                        energy[lane] += y * y;
                    }
                }
            }
            self.scores
                .extend(dot.iter().zip(energy).take(lanes).map(|(dot, energy)| {
                    if energy > 0.0 {
                        dot / energy.sqrt()
                    } else {
                        0.0
                    }
                }));
        }
    }
}

fn silence_non_finite(samples: &mut [f32]) {
    for sample in samples {
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
}

fn sums_of_four(samples: &[f32], sums: &mut Vec<f64>) {
    sums.clear();
    sums.extend(samples.as_chunks::<4>().0.iter().map(|four| {
        let sum = ((four[0] + four[1]) + four[2]) + four[3];
        if sum.is_finite() { f64::from(sum) } else { 0.0 }
    }));
}

fn widen(samples: &[f32], wide: &mut Vec<f64>) {
    wide.clear();
    wide.extend(samples.iter().map(|&sample| f64::from(sample)));
}

fn nearest_of_the_largest(scores: &[f64], low: i64) -> i64 {
    let mut best = (0, f64::NEG_INFINITY);
    for (at, &score) in (low..).zip(scores) {
        let nearer = (at.abs(), at) < (i64::abs(best.0), best.0);
        if score > best.1 || (score >= best.1 && nearer) {
            best = (at, score);
        }
    }
    best.0
}

fn whole(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

fn place(index: i64) -> usize {
    usize::try_from(index).unwrap_or(0)
}

#[cfg(test)]
#[path = "stretch_tests.rs"]
mod tests;
