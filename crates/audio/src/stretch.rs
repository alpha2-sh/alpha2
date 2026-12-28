//! Pitch-preserving WSOLA time-stretching with deterministic segmented grain offsets.

use std::f32::consts::PI;

/// Grains whose offsets one chain decides.
pub const STRETCH_SEGMENT_GRAINS: i64 = 64;

/// Grains a segment's chain runs before its first, from offset zero.
pub const STRETCH_WARMUP_GRAINS: i64 = 8;

const REALIGN_GRAINS: i64 = 4;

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
    /// may move half as far again.
    #[must_use]
    pub const fn tolerance(&self) -> i64 {
        self.tolerance
    }

    const fn farthest(&self) -> i64 {
        self.tolerance + self.tolerance / 2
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
    /// their segments and of the one before, which the first joins.
    #[must_use]
    pub const fn chains(low: i64, high: i64) -> (i64, i64) {
        (
            Self::chain(Self::segment(low) - 1).0,
            Self::chain(Self::segment(high)).1,
        )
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

    /// Calls `each` with the signal samples `[from, to)` each of the grains `first..=last` can
    /// touch, with grain `k` at `position(k)`. Windows that [`StretchReader::render`] asks for lie
    /// in one of them for the grains of [`StretchReader::reads`], and those that
    /// [`StretchReader::search_segment`] asks for in one of its [`Self::chain`]'s.
    pub fn reach_grains(
        &self,
        (first, last): (i64, i64),
        position: impl Fn(i64) -> i64,
        mut each: impl FnMut(i64, i64),
    ) {
        for grain in first..=last {
            let at = position(grain);
            let continued = if grain < last { self.hop } else { 0 };
            let reach = self.farthest();
            each(at - reach, at + self.window() + reach + continued);
        }
    }

    fn extend_chain(
        &self,
        segment: &mut Segment,
        to: usize,
        position: impl Fn(i64) -> i64,
        mut mono: impl FnMut(i64, &mut [f32]),
    ) {
        if segment.offsets.len() >= to {
            return;
        }
        let own = segment.index * STRETCH_SEGMENT_GRAINS;
        let (mut before, mut offset) = match segment.offsets.last() {
            Some(&offset) => (own + whole(segment.offsets.len()) - 1, offset),
            None => (Self::chain(segment.index).0, 0),
        };
        let mut search = Search::new(self);
        while segment.offsets.len() < to {
            let grain = before + 1;
            mono(position(before) + offset + self.hop, &mut search.reference);
            mono(position(grain) - self.tolerance, &mut search.candidates);
            offset = search.best_offset();
            if grain >= own {
                segment.offsets.push(offset);
            }
            before = grain;
        }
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

    fn extend_joined(
        &self,
        segment: &mut Segment,
        before: i64,
        position: impl Fn(i64) -> i64,
        mut mono: impl FnMut(i64, &mut [f32]),
    ) {
        let first = segment.index * STRETCH_SEGMENT_GRAINS;
        let mut search = None;
        for at in segment.joined.len()..segment.offsets.len() {
            let grain = first + whole(at);
            let own = segment.offsets[at];
            let mut shift = segment.way.at(grain);
            let has_to = at == 0 || (own + shift).abs() > self.farthest();
            if has_to || (shift != 0 && whole(at) % REALIGN_GRAINS == 0) {
                let search = search.get_or_insert_with(|| Search::new(self));
                let last = segment.joined.last().copied().unwrap_or(before);
                mono(position(grain - 1) + last + self.hop, &mut search.reference);
                mono(position(grain) - self.tolerance, &mut search.candidates);
                let near = search.offset_near(own) - own;
                if has_to || 2 * near.abs() <= shift.abs() {
                    shift = near;
                    segment.way = WayBack {
                        shift,
                        from: grain,
                        to: first + STRETCH_SEGMENT_GRAINS - 1,
                    };
                }
            }
            segment.joined.push(own + shift);
        }
    }
}

#[derive(Clone, Debug)]
struct Segment {
    index: i64,
    signal: SearchSignal,
    offsets: Vec<i64>,
    joined: Vec<i64>,
    way: WayBack,
}

#[derive(Clone, Copy, Debug, Default)]
struct WayBack {
    shift: i64,
    from: i64,
    to: i64,
}

impl WayBack {
    fn at(self, grain: i64) -> i64 {
        let length = (self.to - self.from).max(1);
        (2 * self.shift * (self.to - grain) + length).div_euclid(2 * length)
    }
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

    /// The inclusive range of grains [`Self::render`] reads for output samples `[first, end)`: from
    /// the first it plays or has still to search to the end of the last one's [`Stretch::chain`].
    /// The warm-up of the next segment stays in it, so sequential reads never go back. An empty
    /// reader has all of [`Stretch::chains`] to read.
    #[must_use]
    pub fn reads(&self, first: i64, end: i64) -> (i64, i64) {
        let (low, high) = self.stretch.grains(first, end);
        let last_read = Stretch::segment(high);
        let mut from = low.min(Stretch::chain(last_read + 1).0);
        for index in Stretch::segment(low)..=last_read {
            let own = index * STRETCH_SEGMENT_GRAINS;
            let to = (high + 1 - own).min(STRETCH_SEGMENT_GRAINS);
            let joined = self.kept(index).map_or(0, |kept| whole(kept.joined.len()));
            if joined >= to {
                continue;
            }
            from = from.min(match self.kept(index) {
                Some(_) => own + joined - 1,
                None => Stretch::chain(index).0,
            });
            if !self.searched_whole(index - 1) {
                from = from.min(match self.kept(index - 1) {
                    Some(before) => own - STRETCH_SEGMENT_GRAINS + whole(before.offsets.len()) - 1,
                    None => Stretch::chain(index - 1).0,
                });
            }
        }
        (from, Stretch::chain(last_read).1)
    }

    /// The first segment that a [`Self::render`] of output samples `[first, end)` uses and that is
    /// not searched whole. After a [`Self::search_segment`] of each, one at a time, that render
    /// [reads](Self::reads) no more than one chain, where an empty reader reads up to three.
    #[must_use]
    pub fn segment_to_search(&self, first: i64, end: i64) -> Option<i64> {
        let (low, high) = self.stretch.grains(first, end);
        let (first_read, last_read) = (Stretch::segment(low), Stretch::segment(high));
        let to = (high + 1).min((first_read + 1) * STRETCH_SEGMENT_GRAINS);
        let joined = self.kept(first_read).is_some_and(|kept| {
            first_read * STRETCH_SEGMENT_GRAINS + whole(kept.joined.len()) >= to
        });
        let from = if joined { first_read } else { first_read - 1 };
        (from..=last_read).find(|&index| !self.searched_whole(index))
    }

    /// Searches the offsets of `segment` ahead of a [`Self::render`] that uses them, with the
    /// `position` and `search` of that render, reading its [`Stretch::chain`] only.
    pub fn search_segment(
        &mut self,
        segment: i64,
        position: impl Fn(i64) -> i64,
        mut search: impl FnMut(SearchSignal, i64, &mut [f32]),
    ) {
        self.segments
            .retain(|kept| (segment - 1..=segment + 1).contains(&kept.index));
        let all = place(STRETCH_SEGMENT_GRAINS);
        let own = self.searched(segment, all, &position, &mut search);
        if self.searched_whole(segment - 1) {
            self.join(own, &position, &mut search);
        }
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
            let to = high.min((index + 1) * STRETCH_SEGMENT_GRAINS - 1) + 1;
            let to = place(to - index * STRETCH_SEGMENT_GRAINS);
            let own = self.searched(index, to, &position, &mut search);
            if self.segments[own].joined.len() >= to {
                continue;
            }
            let all = place(STRETCH_SEGMENT_GRAINS);
            self.searched(index - 1, all, &position, &mut search);
            self.join(own, &position, &mut search);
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

    fn kept(&self, index: i64) -> Option<&Segment> {
        self.segments.iter().find(|kept| kept.index == index)
    }

    fn searched_whole(&self, index: i64) -> bool {
        self.kept(index)
            .is_some_and(|kept| whole(kept.offsets.len()) >= STRETCH_SEGMENT_GRAINS)
    }

    fn join(
        &mut self,
        own: usize,
        position: impl Fn(i64) -> i64,
        mut search: impl FnMut(SearchSignal, i64, &mut [f32]),
    ) {
        let last = self
            .kept(self.segments[own].index - 1)
            .and_then(|before| before.offsets.last().copied())
            .unwrap_or(0);
        let segment = &mut self.segments[own];
        let signal = segment.signal;
        self.stretch
            .extend_joined(segment, last, position, |from, samples| {
                search(signal, from, samples);
            });
    }

    fn searched(
        &mut self,
        index: i64,
        to: usize,
        position: impl Fn(i64) -> i64,
        mut search: impl FnMut(SearchSignal, i64, &mut [f32]),
    ) -> usize {
        let kept = self.segments.iter().position(|kept| kept.index == index);
        let at = kept.unwrap_or_else(|| {
            let signal = if self.channels > 1 {
                self.stretch.louder(index, &position, &mut search)
            } else {
                SearchSignal::Mean
            };
            self.segments.push(Segment {
                index,
                signal,
                offsets: Vec::new(),
                joined: Vec::new(),
                way: WayBack::default(),
            });
            self.segments.len() - 1
        });
        let segment = &mut self.segments[at];
        let signal = segment.signal;
        self.stretch
            .extend_chain(segment, to, position, |from, samples| {
                search(signal, from, samples);
            });
        at
    }

    fn offset(&self, grain: i64) -> i64 {
        let index = Stretch::segment(grain);
        let at = place(grain - index * STRETCH_SEGMENT_GRAINS);
        self.kept(index)
            .and_then(|segment| segment.joined.get(at).copied())
            .unwrap_or(0)
    }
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
